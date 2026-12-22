using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Management;
using System.Reflection;
using System.Security.Cryptography;
using System.Security.Principal;
using System.ServiceProcess;
using System.Threading;
using System.Windows.Forms;

[assembly: AssemblyTitle("AirDesk Files")]
[assembly: AssemblyProduct("AirDesk")]
[assembly: AssemblyVersion("0.3.0.0")]

namespace AirDesk.Files
{
    internal static class Upgrade
    {
        const string Previous = "E3DA739B6BDD939EB4F589636AB955F39ABAC63002F0766D36B664050FA7F145";
        // The first 0.3.0 build has the same file protocol and no shell icon.
        const string Original030 = "3F64CA0FD7AB864F0FBE8BE0524A690586044404ECC9E9D13526315D1A94643B";
        // The icon release differs from the current server only in its embedded skill text.
        const string Icon030 = "E29D01063D1E24A4E69ED91DFEB59FA8FAD36538178D89EBC6E79CDE7B2A0D94";
        public static readonly string Binary = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), @"AirDesk\air-desk.exe");

        public static string Hash(Stream source)
        {
            using (SHA256 algorithm = SHA256.Create())
                return BitConverter.ToString(algorithm.ComputeHash(source)).Replace("-", "");
        }

        public static void CheckPath(string path)
        {
            for (string p = Path.GetFullPath(path); !String.IsNullOrEmpty(p); p = Path.GetDirectoryName(p))
                if ((File.GetAttributes(p) & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("바로 가기나 연결 폴더는 사용할 수 없습니다.");
        }

        static string Digest(string path)
        {
            CheckPath(path);
            using (var input = File.OpenRead(path)) return Hash(input);
        }

        static void Start(ServiceController service)
        {
            service.Refresh();
            if (service.Status == ServiceControllerStatus.Stopped) service.Start();
            service.WaitForStatus(ServiceControllerStatus.Running, TimeSpan.FromSeconds(25));
        }

        static void Stop(ServiceController service)
        {
            service.Refresh();
            if (service.Status == ServiceControllerStatus.Running) service.Stop();
            service.WaitForStatus(ServiceControllerStatus.Stopped, TimeSpan.FromSeconds(25));
        }

        static void Apply()
        {
            // Only replace the verified previous release at its fixed location.
            // Do not accept a source binary, target directory or service from arguments.
            using (var installed = new ManagementObject("Win32_Service.Name='AirDesk'"))
            {
                string data = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),"AirDesk");
                string expected = "\"" + Binary + "\" --dir \"" + data + "\" service";
                if (!String.Equals((string)installed["PathName"], expected, StringComparison.OrdinalIgnoreCase) ||
                    !String.Equals((string)installed["StartName"], @"NT AUTHORITY\LocalService", StringComparison.OrdinalIgnoreCase))
                    throw new IOException("기본 설치 경로와 서비스 계정을 확인하세요.");
            }
            if (Digest(Binary) == Payload.Sha256) return;
            if (Digest(Binary) != Previous) throw new IOException("0.2.0 기존 배포본만 자동 업데이트할 수 있습니다.");
            string temp = Binary + "." + Guid.NewGuid().ToString("N");
            string backup = temp + ".previous";
            using (var service = new ServiceController("AirDesk"))
            {
                if (service.Status != ServiceControllerStatus.Running)
                    throw new IOException("AirDesk 서비스가 실행 중인 상태에서 업데이트하세요.");
                bool replaced = false;
                try {
                    using (Stream source = Assembly.GetExecutingAssembly().GetManifestResourceStream("AirDesk.Binary"))
                    using (var stage = File.Open(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    {
                        source.CopyTo(stage);
                        stage.Flush(true);
                    }
                    if (Digest(temp) != Payload.Sha256) throw new IOException("내장 AirDesk 해시가 일치하지 않습니다.");
                    Stop(service);
                    try {
                        File.Replace(temp, Binary, backup, false);
                        replaced = true;
                        if (Digest(Binary) != Payload.Sha256) throw new IOException("교체한 실행 파일이 올바르지 않습니다.");
                        Start(service);
                        Thread.Sleep(750);
                        service.Refresh();
                        if (service.Status != ServiceControllerStatus.Running)
                            throw new IOException("새 서비스가 시작 직후 중단되었습니다.");
                    }
                    catch {
                        if (replaced && Digest(backup) == Previous) {
                            Stop(service);
                            File.Replace(backup, Binary, null, false);
                        }
                        Start(service);
                        throw;
                    }
                    try { File.Delete(backup); }
                    catch (IOException) { MessageBox.Show("서비스가 업데이트되었습니다. 기존 실행 파일의 백업이 사용 중입니다.\r\n" + backup); }
                }
                finally { if (File.Exists(temp)) File.Delete(temp); }
            }
        }

        static void UpdateStockSkill()
        {
            // Only the interactive user's unmodified 0.2.0 skill can be replaced.
            string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                                       @".codex\skills\air-desk\SKILL.md");
            if (!File.Exists(path)) return;
            CheckPath(path);
            string digest = Digest(path);
            if (digest != "C4057DA510CEDF42C1708654AE416FDF287962BAFCAD50C0B0891C16CEE955B5" &&
                digest != "AB47C085DB774821EBC4E30EE8BD8DF50380EFC389ECC0D3325A399FB2BEDE9E") return;
            string temp = path + "." + Guid.NewGuid().ToString("N");
            try {
                using (var data = Assembly.GetExecutingAssembly().GetManifestResourceStream("AirDesk.Skill"))
                using (var dest = File.Open(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    data.CopyTo(dest);
                if (Digest(path) == digest) File.Replace(temp, path, null, false);
            }
            finally { if (File.Exists(temp)) File.Delete(temp); }
        }

        [STAThread]
        public static int Main(string[] args)
        {
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            try {
                if (!Environment.UserInteractive) return 2;
                bool elevated;
                using (var user = WindowsIdentity.GetCurrent())
                    elevated = new WindowsPrincipal(user).IsInRole(WindowsBuiltInRole.Administrator);
                if (elevated && args.Length == 1 && args[0] == "--upgrade") {
                    Apply();
                    return 0;
                }
                if (elevated || args.Length != 0) throw new IOException("일반 사용자 권한으로 AirDesk Files를 여세요.");
                if (!File.Exists(Binary)) throw new IOException("AirDesk를 설치하고 상대 PC를 먼저 등록하세요.");
                string current = Digest(Binary);
                if (current != Payload.Sha256 && current != Original030 && current != Icon030)
                {
                    if (current != Previous) throw new IOException("설치된 AirDesk와 이 배포본이 다릅니다. 해당 버전의 도우미를 사용하세요.");
                    if (MessageBox.Show("파일 전송을 위해 AirDesk 서비스를 0.3.0으로 업데이트할까요?\r\n" +
                        "잠시 연결이 끊어졌다가 복구됩니다. 기존 장치 키와 작업 기록은 유지합니다.",
                        "AirDesk Files", MessageBoxButtons.YesNo, MessageBoxIcon.Question) != DialogResult.Yes) return 2;
                    using (var child = Process.Start(new ProcessStartInfo(Application.ExecutablePath, "--upgrade") {
                        WorkingDirectory = Environment.SystemDirectory, UseShellExecute = true, Verb = "runas"
                    })) {
                        child.WaitForExit();
                        if (child.ExitCode != 0) return 1;
                    }
                    if (Digest(Binary) != Payload.Sha256) throw new IOException("설치 결과를 확인할 수 없습니다.");
                }
                try { UpdateStockSkill(); }
                catch (Exception) { MessageBox.Show("기존 스킬은 유지했습니다. 파일 전송 창은 계속 사용할 수 있습니다.", "AirDesk Files"); }
                using (var window = new Window()) Application.Run(window);
                return 0;
            }
            catch (Win32Exception ex) { if (ex.NativeErrorCode != 1223) MessageBox.Show(ex.Message, "AirDesk Files"); }
            catch (Exception ex) { MessageBox.Show(ex.GetBaseException().Message, "AirDesk Files", MessageBoxButtons.OK, MessageBoxIcon.Error); }
            return 1;
        }
    }
}
