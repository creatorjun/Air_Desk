using System;
using System.Reflection;
using System.Security.Principal;
using System.Threading;
using System.Windows.Forms;

[assembly: AssemblyTitle("AirDesk Wake")]
[assembly: AssemblyProduct("AirDesk")]
[assembly: AssemblyVersion("1.1.1.0")]

namespace AirDesk.Wake
{
    internal static class Program
    {
        [STAThread]
        public static int Main(string[] args)
        {
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            if (!Environment.UserInteractive || args.Length > 1 ||
                (args.Length == 1 && args[0] != "--roundtrip" && args[0] != "--install")) return 2;
            bool installOnly = args.Length == 1 && args[0] == "--install";
            using (var account = WindowsIdentity.GetCurrent())
            {
                if (account.IsSystem || new WindowsPrincipal(account).IsInRole(WindowsBuiltInRole.Administrator))
                {
                    if (!installOnly) MessageBox.Show("AirDesk를 사용하는 일반 권한의 Windows 세션에서 실행하세요.", "AirDesk Wake");
                    return 3;
                }
                try { SkillInstall.Install(); }
                catch (Exception e) {
                    if (!installOnly) MessageBox.Show(e.Message, "Air Desk 스킬을 설치하지 못했습니다.");
                    return 5;
                }
                if (installOnly) return 0;
                bool first;
                using (var instance = new Mutex(true, @"Local\AirDesk-Wake-" + account.User.Value, out first))
                {
                    if (!first) {
                        MessageBox.Show("이미 이 세션에서 요청을 기다리고 있습니다.", "AirDesk Wake");
                        return 4;
                    }
                    using (var window = new Window(args.Length == 1)) Application.Run(window);
                }
            }
            return 0;
        }
    }
}
