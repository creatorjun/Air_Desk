using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.Win32;

namespace AirDesk.Wake {
    internal static class CodexRunner {
        const string Arguments =
            "exec --sandbox read-only --ephemeral --skip-git-repo-check --ignore-user-config " +
            "--color never -c features.multi_agent=false -c features.shell_tool=false -c features.apps=false " +
            "-c features.view_image=false -c features.memories=false -c features.plugins=false " +
            "-c web_search=disabled -";
        const int TimeoutMs = 100000;
        const string Failed = "Codex 응답을 받지 못했습니다. 이 Windows 계정의 Codex 로그인, 앱 버전과 네트워크 연결을 확인하세요.";
        static readonly Encoding Utf8 = new UTF8Encoding(false, true);

        public static Task<string> Run(string id, string kind, bool diagnostic, CancellationToken ct) {
            Guid job;
            if (id == null || id.Length != 36 || !Guid.TryParseExact(id, "D", out job) ||
                (kind != "task" && kind != "note" && kind != "desktop" && kind != "browser"))
                throw new ArgumentException("수신한 작업의 ID 또는 유형을 확인하세요.");

            // Only the caller's locally verified diagnostic classification can select this token.
            // Neither a remote instruction nor the model's output can supply a command or a path.
            string expected = diagnostic && kind == "task" ? "AIRDESK_DIAGNOSTIC" : "AIRDESK_REVIEW";
            string prompt = "Acknowledge this local AirDesk event notification. " +
                "Do not use tools, access files, or initiate actions. The local application " +
                "already determined the event category. Event id=" + job.ToString("D") +
                " kind=" + kind + ". Return exactly this category label, without quotes or punctuation:\n" +
                expected + "\n";
            return Task.Run(() => Execute(Utf8.GetBytes(prompt), expected, ct), ct);
        }

        static string FindCodex(string programFiles) {
            // A registration supplies only a package name. Derive the CLI path under the
            // protected MSIX root, never from PATH, an execution alias or an arbitrary registry value.
            var pattern = new Regex(@"\AOpenAI\.Codex_([0-9]+\.[0-9]+\.[0-9]+\.[0-9]+)_x64__2p2nqsd0c76g0\z",
                RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
            string best = null;
            Version latest = null;
            using (var packages = Registry.CurrentUser.OpenSubKey(
                @"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages")) {
                if (packages == null) return null;
                foreach (var name in packages.GetSubKeyNames()) {
                    var match = pattern.Match(name);
                    Version version;
                    if (!match.Success || !Version.TryParse(match.Groups[1].Value, out version) ||
                        (latest != null && version <= latest)) continue;
                    string root = Path.Combine(programFiles, "WindowsApps", name);
                    string cli = Path.Combine(root, @"app\resources\codex.exe");
                    if (!File.Exists(cli)) continue;
                    for (string path = cli; path.Length >= root.Length; path = Path.GetDirectoryName(path)) {
                        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
                            throw new IOException();
                    }
                    latest = version;
                    best = cli;
                }
            }
            return best;
        }

        // Accept only the exact token, optionally followed by one LF or CRLF.
        // Keep the buffer bounded and drain unexpected output so the child can exit.
        static async Task<bool> CheckReply(Stream output, string expected) {
            byte[] bytes = new byte[expected.Length + 3];
            int used = 0;
            while (used < bytes.Length) {
                int read = await output.ReadAsync(bytes, used, bytes.Length - used).ConfigureAwait(false);
                if (read == 0) {
                    string text = Utf8.GetString(bytes, 0, used);
                    return text == expected || text == expected + "\n" || text == expected + "\r\n";
                }
                used += read;
            }
            await output.CopyToAsync(Stream.Null).ConfigureAwait(false);
            return false;
        }

        static void Stop(Process child) {
            try { if (!child.HasExited) child.Kill(); }
            catch (InvalidOperationException) { }
            catch (Win32Exception) { }
        }

        // Show only a category, never the CLI diagnostic text, account or prompt.
        static async Task<string> ErrorCategory(StreamReader errors) {
            string reason = null;
            string line;
            while ((line = await errors.ReadLineAsync().ConfigureAwait(false)) != null) {
                string s = line.ToLowerInvariant();
                if (s.Contains("unexpected argument") || s.Contains("unrecognized option"))
                    reason = "Codex CLI 옵션이 호환되지 않습니다. 앱 버전을 확인하세요.";
                else if (s.Contains("not logged in") || s.Contains("please sign in") ||
                    s.Contains("unauthorized") || s.Contains("401") || s.Contains("requires authentication") ||
                    s.Contains("login required") || s.Contains("missing bearer"))
                    reason = "현재 계정의 Codex CLI 로그인이 필요합니다.";
                else if (s.Contains("usage limit") || s.Contains("429"))
                    reason = "Codex 사용 한도에 도달했습니다.";
                else if (s.Contains("sandbox") && s.Contains("error"))
                    reason = "Codex의 Windows 샌드박스 초기화를 확인하세요.";
                else if (s.Contains("connection failed") || s.Contains("error sending request"))
                    reason = "Codex 서버에 연결하지 못했습니다.";
            }
            return reason;
        }

        static string Execute(byte[] prompt, string expected, CancellationToken ct) {
            using (var deadline = CancellationTokenSource.CreateLinkedTokenSource(ct)) {
                deadline.CancelAfter(TimeoutMs);
                try {
                    if (!Environment.UserInteractive || !Environment.Is64BitProcess)
                        throw new RunnerError("로그인한 사용자의 Windows 데스크톱에서 64비트 AirDesk를 실행하세요.");
                    string root = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
                    if (String.IsNullOrEmpty(root) || !Path.IsPathRooted(root)) throw new IOException();
                    string work = Path.Combine(root, "AirDesk");
                    if (!Directory.Exists(work) || (File.GetAttributes(work) & FileAttributes.ReparsePoint) != 0)
                        throw new RunnerError("AirDesk 설치 폴더를 확인한 후 다시 시도하세요.");
                    string cli = FindCodex(root);
                    if (cli == null)
                        throw new RunnerError("Windows용 Codex 앱을 찾지 못했습니다. 앱을 설치한 뒤 현재 계정으로 로그인하세요.");

                    var start = new ProcessStartInfo(cli, Arguments) {
                        UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = work,
                        StandardErrorEncoding = Encoding.UTF8,
                        RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true
                    };
                    deadline.Token.ThrowIfCancellationRequested();
                    using (var child = Process.Start(start))
                    using (deadline.Token.Register(() => Stop(child))) {
                        try {
                            var reply = CheckReply(child.StandardOutput.BaseStream, expected);
                            var errors = ErrorCategory(child.StandardError);
                            // Bypass the .NET Framework console code page and never emit a BOM.
                            using (Stream input = child.StandardInput.BaseStream)
                                input.Write(prompt, 0, prompt.Length);
                            if (!child.WaitForExit(TimeoutMs)) deadline.Cancel();
                            Task.WaitAll(new Task[] { reply, errors }, deadline.Token);
                            deadline.Token.ThrowIfCancellationRequested();
                            if (child.ExitCode != 0) throw new RunnerError((errors.Result ?? Failed) +
                                " (CLI " + child.ExitCode + ")");
                            if (!reply.Result)
                                throw new RunnerError("Codex 응답 형식이 예상과 다릅니다. 수신함에서 작업을 직접 확인하세요.");
                            return expected;
                        } finally { Stop(child); }
                    }
                } catch (Exception ex) {
                    ct.ThrowIfCancellationRequested();
                    if (deadline.IsCancellationRequested)
                        throw new TimeoutException("Codex가 100초 안에 응답하지 않았습니다. 로그인과 연결 상태를 확인하세요.");
                    if (ex is RunnerError) throw;
                    var native = ex as Win32Exception;
                    if (native != null) throw new RunnerError("Codex 실행 실패 (Windows " + native.NativeErrorCode + ")");
                    throw new RunnerError(Failed + " (" + ex.GetType().Name + ")");
                }
            }
        }

        sealed class RunnerError : Exception {
            public RunnerError(string message) : base(message) { }
        }
    }
}
