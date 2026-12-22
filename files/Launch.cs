using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows.Forms;
using Microsoft.Win32.SafeHandles;

namespace AirDesk.Files
{
    // Only reached by a click in the receiving user's non-elevated window.
    // No network message or CLI switch represents an invocation.
    internal static class Launch
    {
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern SafeFileHandle CreateFile(string name, uint access, uint share, IntPtr security,
            uint creation, uint flags, IntPtr template);

        static void CheckZone(string path)
        {
            // .NET Framework's legacy path parser can reject an ADS in a path.
            using (var handle = CreateFile(path + ":Zone.Identifier", 0x80000000, 1,
                                          IntPtr.Zero, 3, 0x00200000, IntPtr.Zero)) {
                if (!handle.IsInvalid) {
                    using (var data = new FileStream(handle, FileAccess.Read))
                    using (var reader = new StreamReader(data)) {
                        if (data.Length <= 512 && reader.ReadToEnd() == "[ZoneTransfer]\r\nZoneId=3\r\n") return;
                    }
                }
            }
            throw new IOException("다운로드 보안 표식을 확인할 수 없습니다.");
        }
        static void Check(Item file)
        {
            Guid id;
            if (file == null || file.state != "saved" || !Guid.TryParseExact(file.id, "D", out id) ||
                String.IsNullOrEmpty(file.path) || !Path.IsPathRooted(file.path) ||
                file.path.StartsWith("\\") || file.path.Substring(2).Contains(":") ||
                file.path.Contains("\"") || file.path != Path.GetFullPath(file.path) ||
                file.name != Path.GetFileName(file.path) ||
                !String.Equals(Path.GetFileName(Path.GetDirectoryName(file.path)), "AirDesk-" + id,
                    StringComparison.OrdinalIgnoreCase))
                throw new IOException("저장한 파일의 경로를 다시 확인하세요.");
            Upgrade.CheckPath(file.path);
        }

        public static void Show(Item file)
        {
            Check(file);
            var explorer = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe");
            Process.Start(new ProcessStartInfo(explorer, "/select,\"" + file.path + "\"") {
                WorkingDirectory = Environment.SystemDirectory, UseShellExecute = false
            }).Dispose();
        }

        public static void Open(Item file)
        {
            Check(file);
            string ext = Path.GetExtension(file.path).ToLowerInvariant();
            bool text = ext == ".txt" || ext == ".log" || ext == ".md" || ext == ".json" || ext == ".csv";
            bool app = ext == ".exe";
            if (!text && !app) {
                MessageBox.Show("이 형식은 탐색기에서 직접 검토하고 연결 프로그램을 선택하세요.", "AirDesk");
                Show(file);
                return;
            }
            string question = app ? "받은 프로그램을 이 PC에서 실행할까요?\r\n출처와 SHA-256을 별도로 확인한 경우에만 실행하세요."
                                  : "받은 파일을 이 PC의 메모장에서 열까요?";
            if (MessageBox.Show(question + "\r\n\r\n" + file.path + "\r\nSHA-256   " + file.sha256,
                "AirDesk   ·   수신 파일 확인", MessageBoxButtons.YesNo, MessageBoxIcon.Warning,
                MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
            Check(file);
            using (var data = File.Open(file.path, FileMode.Open, FileAccess.Read, FileShare.Read)) {
                if (data.Length != file.size || !String.Equals(Upgrade.Hash(data), file.sha256, StringComparison.OrdinalIgnoreCase))
                    throw new IOException("전송 후 파일이 변경되어 열지 않았습니다.");
                if (app) {
                    // Preserve Windows attachment checks, including the zone mark.
                    CheckZone(file.path);
                }
                var info = app ? new ProcessStartInfo(file.path) { UseShellExecute = true, Verb = "open" }
                    : new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "notepad.exe"), "\"" + file.path + "\"")
                        { UseShellExecute = false };
                info.WorkingDirectory = Environment.SystemDirectory;
                using (Process launched = Process.Start(info)) { }
            }
        }
    }
}
