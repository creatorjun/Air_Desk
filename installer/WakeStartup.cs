using System;
using System.IO;
using System.Runtime.InteropServices;

// UserSetup calls this only in the designated user's unelevated process.
// The two roots are Windows special folders, never installer command-line inputs.
internal static class WakeStartup {
    const string App = "AirDesk-Skill.exe";
    const string Link = "AirDesk Wake.lnk";

    static void EnsureFolder(string path) {
        if (!Directory.Exists(path)) {
            string parent = Path.GetDirectoryName(path);
            if (String.IsNullOrEmpty(parent)) throw new IOException("Windows 사용자 폴더를 확인하세요.");
            EnsureFolder(parent);
            Directory.CreateDirectory(path);
        }
        Peer.CheckPath(path);
    }

    static void VerifyApp(string path, string digest) {
        Peer.CheckPath(path);
        using (var input = File.OpenRead(path)) {
            if (Peer.Digest(input) != digest)
                throw new IOException("다른 버전이거나 변경된 Wake 파일을 보존했습니다. 파일을 확인하세요.\r\n" + path);
        }
    }

    static void WriteShortcut(dynamic shell, string path, string exe) {
        dynamic link = shell.CreateShortcut(path);
        try {
            link.TargetPath = exe;
            link.WorkingDirectory = Path.GetDirectoryName(exe);
            link.IconLocation = exe + ",0";
            link.Description = "AirDesk Wake";
            link.WindowStyle = 1;
            link.Save();
        } finally { Marshal.FinalReleaseComObject(link); }
    }

    static void VerifyShortcut(dynamic shell, string path, string exe) {
        Peer.CheckPath(path);
        // WshShortcut does not expose the Shell Link RunAsUser flag.
        using (var input = new BinaryReader(File.OpenRead(path))) {
            if (input.BaseStream.Length < 76 || input.ReadUInt32() != 76)
                throw new IOException("시작프로그램의 바로가기 형식을 확인하세요.\r\n" + path);
            input.BaseStream.Position = 20;
            if ((input.ReadUInt32() & 0x2000) != 0)
                throw new IOException("관리자 실행으로 설정된 바로가기를 보존했습니다.\r\n" + path);
        }
        dynamic link = shell.CreateShortcut(path);
        try {
            if (!String.Equals((string)link.TargetPath, exe, StringComparison.OrdinalIgnoreCase) ||
                !String.Equals((string)link.WorkingDirectory, Path.GetDirectoryName(exe), StringComparison.OrdinalIgnoreCase) ||
                !String.IsNullOrEmpty((string)link.Arguments) || (int)link.WindowStyle != 1)
                throw new IOException("설정이 다른 시작프로그램 바로가기를 보존했습니다. 대상을 확인하세요.\r\n" + path);
        } finally { Marshal.FinalReleaseComObject(link); }
    }

    internal static void Register(string localAppData, string startup, byte[] payload) {
        if (payload == null) return;
        if (payload.Length == 0 || String.IsNullOrEmpty(localAppData) || String.IsNullOrEmpty(startup))
            throw new IOException("Wake 설치 파일과 Windows 시작프로그램 폴더를 확인하세요.");

        string folder = Path.Combine(localAppData, "Programs", "AirDesk");
        string exe = Path.Combine(folder, App);
        string link = Path.Combine(startup, Link);
        string digest;
        using (var bytes = new MemoryStream(payload)) digest = Peer.Digest(bytes);

        EnsureFolder(folder);
        EnsureFolder(startup);
        if (Directory.Exists(exe) || Directory.Exists(link))
            throw new IOException("Wake 실행 파일이나 바로가기 위치에 같은 이름의 폴더가 있습니다.");
        if (File.Exists(exe)) VerifyApp(exe, digest);
        object shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
        string stage = Path.Combine(folder, Guid.NewGuid().ToString("N"));
        string stagedLink = stage + ".lnk";
        try {
            bool hasLink = File.Exists(link);
            if (hasLink) VerifyShortcut(shell, link, exe);
            if (!hasLink) {
                WriteShortcut(shell, stagedLink, exe);
                VerifyShortcut(shell, stagedLink, exe);
            }
            if (!File.Exists(exe)) {
                using (var file = File.Open(stage, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    file.Write(payload, 0, payload.Length);
                VerifyApp(stage, digest);
                File.Move(stage, exe);
            }
            VerifyApp(exe, digest);
            Peer.CheckPath(startup);
            if (!hasLink) File.Move(stagedLink, link);
            VerifyShortcut(shell, link, exe);
        } finally {
            Marshal.FinalReleaseComObject(shell);
            Peer.CheckPath(folder);
            if (File.Exists(stage)) { Peer.CheckPath(stage); File.Delete(stage); }
            if (File.Exists(stagedLink)) { Peer.CheckPath(stagedLink); File.Delete(stagedLink); }
        }
    }
}
