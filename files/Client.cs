using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace AirDesk.Files
{
    internal sealed class Item
    {
        public string id { get; set; }
        public string name { get; set; }
        public string sha256 { get; set; }
        public string state { get; set; }
        public string path { get; set; }
        public long size { get; set; }
    }

    internal sealed class Snapshot
    {
        public Item incoming { get; set; }
        public Item outgoing { get; set; }
    }

    internal static class Client
    {
        static string Quote(string s)
        {
            if (String.IsNullOrEmpty(s) || s.Contains("\"") || s.Any(Char.IsControl))
                throw new ArgumentException("파일 경로나 전송 정보를 확인하세요.");
            // Windows doubles trailing backslashes before the closing quote.
            return "\"" + s + new string('\\', s.Length - s.TrimEnd('\\').Length) + "\"";
        }

        static Task<T> Invoke<T>(CancellationToken ct, params string[] args) where T : class
        {
            return Task.Run(async () =>
            {
                string binary = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                                             @"AirDesk\air-desk.exe");
                var info = new ProcessStartInfo(binary, "file " + String.Join(" ", args.Select(Quote))) {
                    WorkingDirectory = Path.GetDirectoryName(binary), CreateNoWindow = true,
                    UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
                    StandardOutputEncoding = new UTF8Encoding(false, true),
                    StandardErrorEncoding = Encoding.UTF8
                };
                info.EnvironmentVariables["ProgramData"] = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);
                using (var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct))
                using (var process = new Process { StartInfo = info })
                {
                    timeout.CancelAfter(args[0] == "list" ? 12000 : 900000);
                    ct.ThrowIfCancellationRequested();
                    process.Start();
                    using (timeout.Token.Register(() => {
                        try { if (!process.HasExited) process.Kill(); }
                        catch (InvalidOperationException) { }
                        catch (Win32Exception) { }
                    }))
                    {
                        var output = process.StandardOutput.ReadToEndAsync();
                        var errors = process.StandardError.ReadToEndAsync();
                        await Task.WhenAll(output, errors).ConfigureAwait(false);
                        process.WaitForExit();
                        ct.ThrowIfCancellationRequested();
                        if (timeout.IsCancellationRequested) throw new TimeoutException("전송 시간이 초과되었습니다. 두 PC의 상태를 확인하세요.");
                        if (process.ExitCode != 0)
                        {
                            if (args[0] == "list") throw new IOException("양쪽 PC의 AirDesk 0.3 이상과 연결 상태를 확인하세요.");
                            var reason = errors.Result.Split('\n')[0].Trim();
                            throw new IOException("파일 작업 실패   " + reason.Substring(0, Math.Min(180, reason.Length)));
                        }
                        if (typeof(T) == typeof(object)) return new object() as T;
                        var data = new JavaScriptSerializer { MaxJsonLength = 16384 }.Deserialize<T>(output.Result);
                        if (data == null) throw new IOException("파일 상태 정보가 없습니다.");
                        return data;
                    }
                }
            }, ct);
        }

        public static Task<Snapshot> List(CancellationToken ct) { return Invoke<Snapshot>(ct, "list"); }
        public static Task<Item> Send(string path, CancellationToken ct) { return Invoke<Item>(ct, "send", Path.GetFullPath(path)); }
        public static async Task<Item> Accept(Item item, string directory, CancellationToken ct)
        {
            var saved = await Invoke<Item>(ct, "accept", item.id, "--directory", Path.GetFullPath(directory), "--sha256", item.sha256);
            if (saved.id != item.id || saved.state != "saved" || saved.sha256 != item.sha256 ||
                saved.size != item.size || Path.GetFileName(saved.path) != item.name)
                throw new IOException("전송 제안과 저장한 파일의 정보가 일치하지 않습니다.");
            saved.name = item.name;
            return saved;
        }
        public static Task Decline(string id, CancellationToken ct) { return Invoke<object>(ct, "decline", id); }
        public static Task Cancel(string id, CancellationToken ct) { return Invoke<object>(ct, "cancel", id); }
    }
}
