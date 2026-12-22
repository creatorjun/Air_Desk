// Compile with Build.ps1 using the x64 .NET Framework compiler (C# 5).
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.ServiceProcess;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows.Forms;

[assembly: AssemblyTitle("AirDesk Setup")]
[assembly: AssemblyProduct("AirDesk")]
[assembly: AssemblyFileVersion("0.3.0.1")]

[DataContract]
sealed class Node {
    [DataMember(IsRequired = true)] public string local_ip { get; set; }
    [DataMember(IsRequired = true)] public string operator_sid { get; set; }
    [DataMember] public string peer_ip { get; set; }
}

[DataContract]
sealed class Peer {
    [DataMember(IsRequired = true)] public int version { get; set; }
    [DataMember(IsRequired = true)] public string ip { get; set; }
    [DataMember(IsRequired = true)] public int port { get; set; }
    [DataMember(IsRequired = true)] public string role { get; set; }
    [DataMember(IsRequired = true)] public string der { get; set; }
    public string Pin { get; private set; }
    public byte[] Contents { get; private set; }

    public static bool Valid(IPAddress address) {
        if (address.AddressFamily != AddressFamily.InterNetwork) return false;
        byte[] b = address.GetAddressBytes();
        return b[0] != 0 && b[0] != 127 && b[0] < 224 && !(b[0] == 169 && b[1] == 254);
    }

    public static string Digest(Stream stream) {
        using (var hash = SHA256.Create())
            return BitConverter.ToString(hash.ComputeHash(stream)).Replace("-", "").ToLowerInvariant();
    }

    public static void CheckPath(string path) {
        if (!Regex.IsMatch(path, @"^[A-Za-z]:\\") || path.Substring(2).Contains(":") ||
            path != Path.GetFullPath(path))
            throw new IOException("로컬 드라이브의 일반 파일을 선택하세요.");
        for (string p = path; p != null; p = Path.GetDirectoryName(p))
            if ((File.GetAttributes(p) & FileAttributes.ReparsePoint) != 0)
                throw new IOException("바로 가기나 연결된 폴더를 사용할 수 없습니다.");
    }

    public static byte[] Read(string path) {
        CheckPath(path);
        using (var file = File.OpenRead(path)) {
            if (file.Length < 1 || file.Length > 33792) throw new IOException("파일 크기가 올바르지 않습니다.");
            using (var reader = new BinaryReader(file)) return reader.ReadBytes((int)file.Length);
        }
    }

    public static T Decode<T>(byte[] data) {
        using (var stream = new MemoryStream(data))
            return (T)new DataContractJsonSerializer(typeof(T)).ReadObject(stream);
    }

    public static Peer Load(string path) {
        if (!String.Equals(Path.GetExtension(path), ".pcpeer", StringComparison.OrdinalIgnoreCase))
            throw new IOException("상대 PC의 .pcpeer 공개 파일을 선택하세요.");
        byte[] data = Read(path);
        var p = Decode<Peer>(data);
        IPAddress addr;
        if (p == null || p.version != 2 || !IPAddress.TryParse(p.ip, out addr) || !Valid(addr) ||
            addr.ToString() != p.ip || p.port < 1024 || p.port > 65535 ||
            !new[] { "auto", "dial", "listen" }.Contains(p.role) ||
            String.IsNullOrEmpty(p.der) || p.der.Length > 32768 || p.der.Length % 2 != 0 ||
            !Regex.IsMatch(p.der, @"\A[0-9a-fA-F]+\z"))
            throw new IOException("AirDesk 버전 2 공개 파일 형식과 주소를 확인하세요.");
        byte[] cert = new byte[p.der.Length / 2];
        for (int i = 0; i < cert.Length; i++) cert[i] = Convert.ToByte(p.der.Substring(i * 2, 2), 16);
        using (var stream = new MemoryStream(cert)) p.Pin = Digest(stream);
        p.Contents = data;
        return p;
    }
}

static class Installer {
    static readonly string[] Files = {
        "air-desk.exe", "scripts/Setup.ps1", "scripts/Initialize-Node.ps1", "scripts/Install-Service.ps1"
    };

    // UAC may run this process under a different account from the desktop user.
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    [DllImport("wtsapi32.dll", CharSet = CharSet.Unicode)]
    static extern bool WTSQuerySessionInformation(IntPtr server, int session, int info, out IntPtr value, out int size);
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    [DllImport("wtsapi32.dll")]
    static extern void WTSFreeMemory(IntPtr memory);

    static string SessionField(int info) {
        IntPtr value;
        int size;
        if (!WTSQuerySessionInformation(IntPtr.Zero, -1, info, out value, out size)) return "";
        try { return Marshal.PtrToStringUni(value) ?? ""; }
        finally { WTSFreeMemory(value); }
    }

    public static string DesktopUser() {
        string user = SessionField(5), domain = SessionField(7);
        return user.Length == 0 || domain.Length == 0 ? "" : domain + "\\" + user;
    }

    public static string Sid(string account) {
        var sid = new NTAccount(account).Translate(typeof(SecurityIdentifier)).Value;
        if (!Regex.IsMatch(sid, @"\AS-1-5-21-(\d+-){3}\d+\z"))
            throw new InvalidOperationException("로컬 또는 도메인 사용자 계정이 필요합니다.");
        return sid;
    }

    static string Quote(string value) {
        if (String.IsNullOrEmpty(value) || value.IndexOfAny(new[] {'"', '\r', '\n', '\0'}) >= 0 || value.EndsWith("\\"))
            throw new ArgumentException("잘못된 설치 인수입니다.");
        return "\"" + value + "\"";
    }

    static void Extract(string work) {
        using (var resource = Assembly.GetExecutingAssembly().GetManifestResourceStream("AirDesk.Payload"))
        using (var zip = new ZipArchive(resource, ZipArchiveMode.Read)) {
            string[] hashes;
            using (var reader = new StreamReader(zip.GetEntry("SHA256SUMS.txt").Open()))
                hashes = reader.ReadToEnd().Split(new[] {'\r','\n'}, StringSplitOptions.RemoveEmptyEntries);
            // Only fixed paths are extracted. ZIP entry names never become filesystem paths.
            foreach (var name in Files) {
                var entry = zip.Entries.Single(e => e.FullName.Replace('\\', '/') == name);
                var path = Path.Combine(work, name);
                using (var source = entry.Open())
                using (var target = File.Open(path, FileMode.CreateNew, FileAccess.Write)) source.CopyTo(target);
                using (var file = File.OpenRead(path))
                    if (!hashes.Contains(Peer.Digest(file) + "  " + name)) throw new IOException("설치 파일 손상: " + name);
            }
        }
    }

    public static void Run(string ip, string sid, string export, Peer peer) {
        var parent = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        Peer.CheckPath(parent);
        string work = Path.Combine(parent, "AirDesk-Setup-" + Guid.NewGuid().ToString("N"));
        if (Directory.Exists(work) || File.Exists(work)) throw new IOException("새 설치 폴더가 필요합니다.");
        var security = new DirectorySecurity();
        security.SetSecurityDescriptorSddlForm("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
        Directory.CreateDirectory(work, security);
        try {
            Directory.CreateDirectory(Path.Combine(work, "scripts"));
            Extract(work);
            string args = "-NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File " +
                Quote(Path.Combine(work, @"scripts\Setup.ps1"));
            if (peer != null) {
                // Pin the exact bytes shown in the confirmation dialog, including the endpoint.
                var input = Path.Combine(work, "peer.pcpeer");
                using (var file = File.Open(input, FileMode.CreateNew, FileAccess.Write))
                    file.Write(peer.Contents, 0, peer.Contents.Length);
                args += " -PeerKey " + Quote(input) + " -Fingerprint " + Quote(peer.Pin);
                export = Path.Combine(work, "own.pcpeer");
            } else {
                args += " -LocalIp " + Quote(ip) + " -OperatorSid " + Quote(sid);
            }
            args += " -ExportPath " + Quote(export);
            string ps = Path.Combine(Environment.SystemDirectory, @"WindowsPowerShell\v1.0");
            var start = new ProcessStartInfo(Path.Combine(ps, "powershell.exe"), args) {
                UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = work,
                RedirectStandardOutput = true, RedirectStandardError = true
            };
            start.EnvironmentVariables["PSModulePath"] = Path.Combine(ps, "Modules");
            start.EnvironmentVariables["PATH"] = Environment.SystemDirectory + ";" + ps;
            using (var proc = Process.Start(start)) {
                var stdout = proc.StandardOutput.ReadToEndAsync();
                var stderr = proc.StandardError.ReadToEndAsync();
                proc.WaitForExit();
                Task.WaitAll(stdout, stderr);
                if (proc.ExitCode != 0) throw new InvalidOperationException(
                    "설치 스크립트 오류 (" + proc.ExitCode + ")\r\n" + stderr.Result + "\r\n" + stdout.Result);
            }
        } finally {
            // Never recurse into unexpected contents of the staging directory.
            Peer.CheckPath(work);
            string scripts = Path.Combine(work, "scripts");
            if (Directory.Exists(scripts)) Peer.CheckPath(scripts);
            foreach (var file in Files.Concat(new[] {"peer.pcpeer", "own.pcpeer"}))
                File.Delete(Path.Combine(work, file));
            if (Directory.Exists(scripts)) Directory.Delete(scripts);
            Directory.Delete(work);
        }
    }
}

[DataContract]
sealed class McpServer {
    [DataMember(IsRequired = true)] public string name { get; set; }
}

static class UserSetup {
    static string FindCodex() {
        // Resolve the installed OpenAI MSIX package. Never search the working directory.
        var root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "WindowsApps");
        var package = new Regex(@"\AOpenAI\.Codex_\d+\.\d+\.\d+\.\d+_x64__2p2nqsd0c76g0\z", RegexOptions.IgnoreCase);
        using (var key = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(
                @"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages")) {
            if (key != null) {
                foreach (string name in key.GetSubKeyNames().Where(n => package.IsMatch(n))) {
                    string cli = Path.Combine(root, name, @"app\resources\codex.exe");
                    if (File.Exists(cli)) return cli;
                }
            }
        }
        foreach (var proc in Process.GetProcessesByName("codex")) {
            using (proc) {
                try {
                    var path = proc.MainModule.FileName;
                    if (!path.StartsWith(root + "\\", StringComparison.OrdinalIgnoreCase)) continue;
                    string name = path.Substring(root.Length + 1).Split('\\')[0];
                    if (!package.IsMatch(name)) continue;
                    string cli = Path.Combine(root, name, @"app\resources\codex.exe");
                    if (File.Exists(cli)) return cli;
                } catch (Win32Exception) { }
                  catch (InvalidOperationException) { }
            }
        }
        var alias = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            @"Microsoft\WindowsApps\OpenAI.Codex_2p2nqsd0c76g0\codex.exe");
        if (File.Exists(alias) && (File.GetAttributes(alias) & FileAttributes.ReparsePoint) != 0) return alias;
        throw new IOException("Codex CLI를 찾지 못했습니다. Windows용 Codex 앱을 설치하고 실행한 후 다시 시도하세요.");
    }

    static string Cli(string exe, string args) {
        var start = new ProcessStartInfo(exe, args) {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true,
            WorkingDirectory = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            RedirectStandardOutput = true, RedirectStandardError = true, StandardOutputEncoding = Encoding.UTF8
        };
        using (var child = Process.Start(start)) {
            child.StandardInput.Close();
            var output = child.StandardOutput.ReadToEndAsync();
            var errors = child.StandardError.ReadToEndAsync();
            if (!child.WaitForExit(30000)) throw new IOException("Codex 응답이 늦어지고 있습니다. MCP 등록 상태를 확인하세요.");
            Task.WaitAll(output, errors);
            // Never display configuration or environment values from the CLI.
            if (child.ExitCode != 0) throw new IOException("Codex MCP 설정을 확인할 수 없습니다. Codex 앱 설정을 확인한 후 다시 시도하세요.");
            return output.Result;
        }
    }

    static bool Registered(string cli) {
        var data = Encoding.UTF8.GetBytes(Cli(cli, "mcp list --json"));
        return Peer.Decode<McpServer[]>(data).Any(server => String.Equals(server.name, "air-desk", StringComparison.OrdinalIgnoreCase));
    }

    static byte[] Resource(ZipArchive zip, string name, string[] hashes) {
        var entry = zip.Entries.Single(e => e.FullName.Replace('\\','/') == name);
        using (var source = entry.Open())
        using (var bytes = new MemoryStream()) {
            source.CopyTo(bytes);
            bytes.Position = 0;
            if (bytes.Length == 0 || !hashes.Contains(Peer.Digest(bytes) + "  " + name))
                throw new IOException("설치 파일이 손상되었습니다. " + name);
            return bytes.ToArray();
        }
    }

    static bool SameSkillFile(string path, byte[] expected) {
        if (!File.Exists(path)) return false;
        Peer.CheckPath(path);
        // Peer.Read's 33 KiB limit applies to public device files, not the CLI.
        using (var file = File.OpenRead(path))
        using (var bytes = new MemoryStream(expected))
            return file.Length == bytes.Length && Peer.Digest(file) == Peer.Digest(bytes);
    }

    // These two earlier 0.3.0 services also speak the current file and job protocols.
    // As with AirDesk Files, accept only their exact digests. Never replace the service here.
    static bool CompatibleService(string digest, string[] hashes) {
        return hashes.Contains(digest + "  air-desk.exe") ||
            digest == "3f64ca0fd7ab864f0fbe8be0524a690586044404ecc9e9d13526315d1a94643b" ||
            digest == "e29d01063d1e24a4e69ed91dfeb59fa8fad36538178d89ebc6e79cde7b2a0d94";
    }

    static byte[] Skill(string home, string exe, bool includeWake) {
        var folder = Path.Combine(home, "skills", "air-desk");
        string[] names = { "SKILL.md", "agents/openai.yaml", "scripts/AirDeskAI.exe" };
        byte[][] files;
        byte[] wake;
        using (var resource = Assembly.GetExecutingAssembly().GetManifestResourceStream("AirDesk.Payload"))
        using (var zip = new ZipArchive(resource, ZipArchiveMode.Read)) {
            string[] hashes;
            using (var reader = new StreamReader(zip.GetEntry("SHA256SUMS.txt").Open()))
                hashes = reader.ReadToEnd().Split(new[] {'\r','\n'}, StringSplitOptions.RemoveEmptyEntries);
            using (var file = File.OpenRead(exe))
                if (!CompatibleService(Peer.Digest(file), hashes))
                    throw new IOException("설치된 AirDesk 버전에 맞는 설치 파일을 사용하세요.");
            files = names.Select(n => Resource(zip, "skills/air-desk/" + n, hashes)).ToArray();
            wake = includeWake ? Resource(zip, "AirDesk-Skill.exe", hashes) : null;
        }
        if (Directory.Exists(folder)) {
            for (int i = 0; i < names.Length; i++) {
                string target = Path.Combine(folder, names[i].Replace('/', '\\'));
                if (!SameSkillFile(target, files[i]))
                    throw new IOException("기존 스킬을 보존했습니다. 이전 배포본은 AirDesk-Skill.exe로 업데이트한 후 다시 시도하세요.\r\n" + folder);
            }
            return wake;
        }
        Directory.CreateDirectory(home);
        Peer.CheckPath(home);
        Directory.CreateDirectory(Path.GetDirectoryName(folder));
        Peer.CheckPath(Path.GetDirectoryName(folder));
        string stage = Path.Combine(home, ".air-desk-" + Guid.NewGuid().ToString("N"));
        if (Directory.Exists(stage) || File.Exists(stage)) throw new IOException("새 스킬 설치 폴더가 필요합니다.");
        int created = 0;
        Directory.CreateDirectory(stage);
        try {
            Peer.CheckPath(stage);
            for (int i = 0; i < names.Length; i++) {
                string target = Path.Combine(stage, names[i].Replace('/', '\\'));
                string dir = Path.GetDirectoryName(target);
                Directory.CreateDirectory(dir);
                Peer.CheckPath(dir);
                using (var file = File.Open(target, FileMode.CreateNew, FileAccess.Write)) {
                    created++;
                    file.Write(files[i], 0, files[i].Length);
                }
                if (!SameSkillFile(target, files[i])) throw new IOException("저장한 스킬 파일이 원본과 다릅니다.");
            }
            Peer.CheckPath(Path.GetDirectoryName(folder));
            Directory.Move(stage, folder); // Never merge into a competing installation.
        } catch {
            // Only touch the known staging files. Do not recurse or follow links.
            Peer.CheckPath(stage);
            foreach (var name in names.Take(created)) {
                string target = Path.Combine(stage, name.Replace('/', '\\'));
                if (File.Exists(target)) { Peer.CheckPath(target); File.Delete(target); }
            }
            foreach (var sub in new[] { "agents", "scripts" }) {
                string dir = Path.Combine(stage, sub);
                if (Directory.Exists(dir)) { Peer.CheckPath(dir); Directory.Delete(dir); }
            }
            Directory.Delete(stage);
            throw;
        }
        return wake;
    }

    public static string Install(bool startAtLogin) {
        if (Elevated()) throw new IOException("설치 프로그램을 관리자 권한 없이 다시 여세요.");
        string exe = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), @"AirDesk\air-desk.exe");
        string config = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), @"AirDesk\config.json");
        if (!File.Exists(exe)) throw new IOException("먼저 1번에서 AirDesk를 설치하고 지정한 Windows 계정으로 로그인하세요.");
        Peer.CheckPath(exe);
        try {
            using (var file = File.OpenRead(config)) {
                if (file.Length > 16384) throw new IOException("AirDesk 설치 설정을 확인하세요.");
                var node = (Node)new DataContractJsonSerializer(typeof(Node)).ReadObject(file);
                if (node.operator_sid != WindowsIdentity.GetCurrent().User.Value) throw new UnauthorizedAccessException();
            }
        } catch (UnauthorizedAccessException) {
            throw new IOException("AirDesk를 사용할 계정으로 지정한 Windows 사용자로 로그인한 후 다시 여세요.");
        }
        string home = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".codex");
        var custom = Environment.GetEnvironmentVariable("CODEX_HOME");
        if (!String.IsNullOrWhiteSpace(custom) && !String.Equals(Path.GetFullPath(custom).TrimEnd('\\'), home, StringComparison.OrdinalIgnoreCase))
            throw new IOException("다른 CODEX_HOME을 사용 중입니다. 기본 Codex 프로필에서 다시 시도하세요.");
        string cli = FindCodex();
        bool exists = Registered(cli);
        byte[] wake = Skill(home, exe, startAtLogin);
        if (!exists) {
            Cli(cli, "mcp add air-desk -- \"" + exe + "\" mcp");
            if (!Registered(cli)) throw new IOException("스킬은 설치됐지만 air-desk MCP 등록을 확인하지 못했습니다.");
        }
        string status = exists ? "기존 air-desk MCP 등록을 유지했습니다." : "air-desk MCP를 등록했습니다.";
        if (startAtLogin) {
            try {
                WakeStartup.Register(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    Environment.GetFolderPath(Environment.SpecialFolder.Startup, Environment.SpecialFolderOption.DoNotVerify), wake);
            } catch (Exception ex) {
                throw new IOException(status + "\r\n스킬을 설치했지만 Wake 자동 실행을 설정하지 못했습니다.\r\n" + ex.Message, ex);
            }
            status += "\r\n이 계정의 시작프로그램에 AirDesk Wake를 등록했습니다." +
                "\r\n다음 로그인부터 실행됩니다. Windows 설정에서 꺼 둔 경우 시작 앱에서 다시 켜세요.";
        } else {
            status += "\r\nWake 자동 실행 설정은 변경하지 않았습니다.";
        }
        return status + "\r\nCodex를 다시 시작하고 새 대화에서 $air-desk를 사용하세요.";
    }

    public static bool Elevated() {
        return new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
    }
}

sealed class Launcher : AirDeskForm {
    public Launcher() {
        Text = "AirDesk 설치 도우미";
        Font = new Font("Malgun Gothic", 10);
        BackColor = Color.White;
        StartPosition = FormStartPosition.CenterScreen;
        ClientSize = new Size(550, 304);
        AutoScaleDimensions = new SizeF(96, 96);
        AutoScaleMode = AutoScaleMode.Dpi;
        FormBorderStyle = FormBorderStyle.FixedDialog;
        MaximizeBox = false;
        var heading = new Label { Text = "AirDesk   설치 및 Codex 연결", AutoSize = true,
            Font = new Font(Font.FontFamily, 15, FontStyle.Bold), Left = 22, Top = 18 };
        var first = new Button { Text = "1    AirDesk 설치 및 두 PC 연결   (관리자 승인)", Left = 24, Top = 66, Width = 500, Height = 47 };
        var login = new CheckBox { Text = "로그인할 때 AirDesk Wake 자동 실행", Checked = true,
            AutoSize = true, Left = 28, Top = 130, Name = "startAtLogin" };
        var second = new Button { Text = "2    현재 계정에 Codex 스킬·MCP 및 선택한 설정 적용", Left = 24, Top = 163, Width = 500, Height = 47 };
        var help = new Label { Left = 24, Top = 224, Width = 500, Height = 72,
            Text = "1번을 마친 뒤 지정한 Windows 계정에서 2번을 실행하세요.\r\n선택을 해제하면 기존 자동 실행 설정은 그대로 유지됩니다." };
        Controls.AddRange(new Control[] {heading, first, login, second, help});
        first.Click += async delegate {
            Enabled = false;
            try {
                using (var proc = Process.Start(new ProcessStartInfo(Application.ExecutablePath, "--install")
                        { UseShellExecute = true, Verb = "runas" })) await Task.Run(() => proc.WaitForExit());
            } catch (Exception ex) { MessageBox.Show(ex.Message, Text); }
            finally { Enabled = true; Activate(); }
        };
        second.Click += async delegate {
            bool startAtLogin = login.Checked;
            Enabled = false;
            try { MessageBox.Show(await Task.Run(() => UserSetup.Install(startAtLogin)), Text); }
            catch (Exception ex) { MessageBox.Show(ex.Message, Text); }
            finally { Enabled = true; Activate(); }
        };
    }
}

sealed class SetupWindow : AirDeskForm {
    readonly string data = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), "AirDesk");
    readonly TableLayoutPanel layout = new TableLayoutPanel { Dock = DockStyle.Top, AutoSize = true, ColumnCount = 1 };
    readonly TextBox account = new TextBox();
    readonly ComboBox network = new ComboBox { DropDownStyle = ComboBoxStyle.DropDownList };
    readonly Button create = new Button(), pair = new Button(), refresh = new Button();
    readonly TextBox pin = new TextBox { ReadOnly = true, Font = new Font("Consolas", 10) };
    readonly TextBox details = new TextBox { ReadOnly = true, Multiline = true, Height = 84, ScrollBars = ScrollBars.Vertical };
    readonly Label status = new Label { AutoSize = true, ForeColor = Color.FromArgb(13, 104, 87) };
    Node node;
    bool busy;

    [STAThread]
    static void Main(string[] args) {
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        if (args.Length == 1 && args[0] == "--install" && UserSetup.Elevated()) Application.Run(new SetupWindow());
        else Application.Run(new Launcher());
    }

    void Add(Control control) {
        control.Dock = DockStyle.Top;
        control.Margin = new Padding(0, 3, 0, 4);
        layout.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        layout.Controls.Add(control, 0, layout.RowCount++);
    }

    void Title(string text, int size) {
        Add(new Label { Text = text, AutoSize = true, Font = new Font(Font.FontFamily, size, FontStyle.Bold) });
    }

    void ActionButton(Button button, string text, EventHandler click) {
        button.Text = text;
        button.FlatStyle = FlatStyle.Flat;
        button.FlatAppearance.BorderSize = 0;
        button.BackColor = Color.FromArgb(30, 73, 172);
        button.ForeColor = Color.White;
        button.Height = 38;
        button.Click += click;
        Add(button);
    }

    SetupWindow() {
        Text = "AirDesk 설치";
        Font = new Font("Malgun Gothic", 10);
        BackColor = Color.White;
        ForeColor = Color.FromArgb(24, 43, 72);
        StartPosition = FormStartPosition.CenterScreen;
        ClientSize = new Size(680, 624);
        MinimumSize = new Size(520, 400);
        AutoScaleDimensions = new SizeF(96, 96);
        AutoScaleMode = AutoScaleMode.Dpi;
        AutoScroll = true;
        Padding = new Padding(24, 16, 24, 16);
        layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        Controls.Add(layout);
        Title("AirDesk    두 PC 연결", 17);
        Add(status);
        Title("1   이 PC의 공개 파일 만들기", 12);
        Add(new Label { AutoSize = true, Text = "AirDesk를 사용할 Windows 계정   (컴퓨터명\\사용자 또는 도메인\\사용자)" });
        Add(account);
        Add(new Label { AutoSize = true, Text = "상대와 통신할 IPv4를 선택하세요. 새 설치는 TCP 47832, 자동 방향을 사용합니다." });
        Add(network);
        ActionButton(create, "공개 파일 저장…", Export);
        Add(new Label { AutoSize = true, Text = "이 PC의 SHA-256 지문   ·   상대에게 .pcpeer 파일만 보내고 지문은 따로 알려 주세요." });
        Add(pin);
        Title("2   상대 PC 등록 및 서비스 설치", 12);
        Add(new Label { AutoSize = true, Text = "상대 PC에서도 1단계를 마친 뒤 그 PC에서 받은 공개 파일을 선택하세요." });
        ActionButton(pair, "상대 공개 파일 선택 및 확인…", Import);
        Add(details);
        ActionButton(refresh, "설치 상태 및 네트워크 새로 고침", delegate { Inspect(); });
        refresh.BackColor = Color.FromArgb(232, 239, 252);
        refresh.ForeColor = ForeColor;
        Shown += delegate { Inspect(); };
        FormClosing += delegate(object sender, FormClosingEventArgs e) {
            if (busy && e.CloseReason == CloseReason.UserClosing) e.Cancel = true;
        };
    }

    static string ServiceState() {
        try {
            using (var service = new ServiceController("AirDesk"))
                return service.Status == ServiceControllerStatus.Running ? "실행 중" : service.Status.ToString();
        } catch (InvalidOperationException ex) {
            var cause = ex.InnerException as Win32Exception;
            if (cause != null && cause.NativeErrorCode == 1060) return null;
            throw;
        }
    }

    void Inspect() {
        create.Enabled = pair.Enabled = false;
        pin.Clear();
        details.Clear();
        try {
            var service = ServiceState();
            string config = Path.Combine(data, "config.json");
            node = File.Exists(config) ? Peer.Decode<Node>(Peer.Read(config)) : null;
            if (node == null && service != null) throw new IOException("기존 AirDesk 서비스의 설정을 확인할 수 없습니다.");
            var addresses = (from nic in NetworkInterface.GetAllNetworkInterfaces()
                where nic.OperationalStatus == OperationalStatus.Up
                from ip in nic.GetIPProperties().UnicastAddresses
                where Peer.Valid(ip.Address) && ip.DuplicateAddressDetectionState == DuplicateAddressDetectionState.Preferred
                select new { Address = ip.Address.ToString(), Caption = ip.Address + "     " + nic.Name }).ToList();
            network.DisplayMember = "Caption";
            network.ValueMember = "Address";
            network.DataSource = addresses;
            account.ReadOnly = node != null;
            network.Enabled = node == null;
            if (node == null) {
                account.Text = Installer.DesktopUser();
                network.SelectedIndex = addresses.Count == 1 ? 0 : -1;
                status.Text = "양쪽 PC에서 같은 순서로 진행하세요. 1단계에서는 서비스가 시작되지 않습니다.";
            } else {
                network.SelectedValue = node.local_ip;
                var sid = new SecurityIdentifier(node.operator_sid);
                account.Text = sid.Translate(typeof(NTAccount)).Value;
                pin.Text = Peer.Load(Path.Combine(data, "device.pcpeer")).Pin;
                status.Text = "이 PC " + node.local_ip + "   ·   " +
                    (service == null ? "서비스 설치 전" : "서비스 " + service) +
                    (node.peer_ip == null ? "" : "   ·   등록된 상대 " + node.peer_ip);
                create.Text = "기존 공개 파일을 새 위치에 저장…";
                pair.Enabled = service == null;
            }
            create.Enabled = true;
            if (addresses.Count == 0 || (node != null && network.SelectedIndex < 0)) {
                create.Enabled = pair.Enabled = false;
                details.Text = "사용 가능한 IPv4를 찾지 못했습니다. 네트워크를 연결하고 새로 고침을 누르세요.";
            }
        } catch (Exception ex) {
            status.Text = "설치 상태를 확인하지 못했습니다.";
            details.Text = ex.Message;
        }
    }

    void Report(Exception error) {
        details.Text = error.Message;
        MessageBox.Show(this, error.Message, Text, MessageBoxButtons.OK, MessageBoxIcon.Error);
    }

    async Task Apply(string ip, string sid, string path, Peer peer) {
        busy = true;
        layout.Enabled = false;
        details.Text = peer == null ? "공개 파일을 준비하고 있습니다…" : "상대 등록과 서비스 설치를 진행합니다…";
        try {
            await Task.Run(() => Installer.Run(ip, sid, path, peer));
            Inspect();
            if (pin.TextLength != 0)
                details.Text = peer == null ? "공개 파일을 저장했습니다.\r\n" + path :
                    "서비스 설치를 마쳤습니다. 상대 PC에서도 등록을 완료한 후 연결 상태를 확인하세요.";
        } catch {
            Inspect();
            throw;
        } finally {
            layout.Enabled = true;
            busy = false;
        }
    }

    async void Export(object sender, EventArgs e) {
        try {
            string ip = network.SelectedValue as string;
            if (String.IsNullOrEmpty(ip)) throw new InvalidOperationException("이 PC의 IPv4를 선택하세요.");
            string sid = node == null ? Installer.Sid(account.Text.Trim()) : node.operator_sid;
            bool current = sid == WindowsIdentity.GetCurrent().User.Value;
            var folder = current ? Environment.SpecialFolder.DesktopDirectory : Environment.SpecialFolder.CommonDocuments;
            using (var save = new SaveFileDialog { Filter = "AirDesk 공개 파일|*.pcpeer",
                    FileName = "AirDesk-" + ip + ".pcpeer", InitialDirectory = Environment.GetFolderPath(folder),
                    OverwritePrompt = false, RestoreDirectory = true, DereferenceLinks = false }) {
                if (save.ShowDialog(this) != DialogResult.OK) return;
                if (File.Exists(save.FileName)) throw new IOException("기존 파일을 덮어쓸 수 없습니다. 새 이름을 선택하세요.");
                Peer.CheckPath(Path.GetDirectoryName(save.FileName));
                await Apply(ip, sid, save.FileName, null);
            }
        } catch (Exception ex) { Report(ex); }
    }

    async void Import(object sender, EventArgs e) {
        try {
            using (var open = new OpenFileDialog { Filter = "AirDesk 공개 파일|*.pcpeer", CheckFileExists = true,
                    RestoreDirectory = true, DereferenceLinks = false }) {
                if (open.ShowDialog(this) != DialogResult.OK) return;
                var peer = Peer.Load(open.FileName);
                if (peer.Pin == pin.Text || peer.ip == node.local_ip)
                    throw new IOException("이 PC와 다른 상대 PC의 공개 파일을 선택하세요.");
                string review = "상대 PC에서 따로 확인한 주소와 지문이 아래 내용과 일치하는지 확인하세요.\r\n\r\n" +
                    "상대 주소   " + peer.ip + ":" + peer.port + "    (" + peer.role + ")\r\nSHA-256\r\n" +
                    peer.Pin.Substring(0, 32) + "\r\n" + peer.Pin.Substring(32) +
                    "\r\n\r\n이 PC에 자동 시작 서비스를 설치하고 수신이 필요하면 상대 주소만 방화벽에 허용합니다.\r\n" +
                    "주소와 지문을 확인했고 이 PC를 등록하시겠습니까?";
                if (MessageBox.Show(this, review, "상대 PC 등록 확인", MessageBoxButtons.YesNo,
                        MessageBoxIcon.Question, MessageBoxDefaultButton.Button2) == DialogResult.Yes)
                    await Apply(null, null, null, peer);
            }
        } catch (Exception ex) { Report(ex); }
    }
}
