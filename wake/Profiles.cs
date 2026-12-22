using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace AirDesk.Wake
{
    // Only the receiving user can register a trusted project. The wire supplies
    // a dictionary key, never an executable, directory, argument or environment.
    internal static class Profiles
    {
        static readonly string Home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        static readonly string Config = Path.Combine(Home, @".codex\air-desk-tests.json");
        static readonly string Dotnet = Path.Combine(Environment.GetFolderPath(
            Environment.SpecialFolder.ProgramFiles), @"dotnet\dotnet.exe");
        static readonly string Cargo = Path.Combine(Home,
            @".rustup\toolchains\stable-x86_64-pc-windows-msvc\bin\cargo.exe");

        static bool Safe(string path)
        {
            if (String.IsNullOrEmpty(path) || !Regex.IsMatch(path, @"\A[A-Za-z]:\\[^\\]") ||
                path.Substring(2).IndexOfAny(new [] { ':', '~' }) >= 0 || path != Path.GetFullPath(path) ||
                new DriveInfo(path.Substring(0, 3)).DriveType != DriveType.Fixed) return false;
            string p = path.Substring(0, 3);
            foreach (string component in path.Substring(3).TrimEnd('\\').Split('\\'))
            {
                if (component.EndsWith(".") || component.EndsWith(" ") ||
                    Regex.IsMatch(component, @"\A\.?airdesk-[a-f0-9-]{32,36}\z",
                                  RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)) return false;
                p = Path.Combine(p, component);
                if ((File.GetAttributes(p) & FileAttributes.ReparsePoint) != 0) return false;
            }
            return true;
        }

        static bool SafeFile(string path) { return Safe(path) && File.Exists(path); }

        static ProcessStartInfo Plan(string directory, string suite)
        {
            if (!Safe(directory) || !Directory.Exists(directory)) return null;
            if (suite == "dotnet" && SafeFile(Dotnet))
            {
                var projects = Directory.EnumerateFiles(directory, "*.csproj").Take(2).ToArray();
                if (projects.Length != 1 || !SafeFile(projects[0]) ||
                    Directory.EnumerateFiles(directory, "*.sln*").Any()) return null;
                return new ProcessStartInfo(Dotnet, "test --no-build --no-restore --nologo --logger console;verbosity=minimal")
                    { WorkingDirectory = directory };
            }
            if (suite == "cargo" && SafeFile(Cargo) &&
                SafeFile(Path.Combine(Path.GetDirectoryName(Cargo), "rustc.exe")) &&
                SafeFile(Path.Combine(directory, "Cargo.toml")) && SafeFile(Path.Combine(directory, "Cargo.lock")))
                return new ProcessStartInfo(Cargo, "test --offline --locked --lib --color never")
                    { WorkingDirectory = directory };
            return null;
        }

        static Dictionary<string, ProcessStartInfo> Read(string file)
        {
            var result = new Dictionary<string, ProcessStartInfo>(StringComparer.Ordinal);
            try
            {
                if (!SafeFile(file)) return result;
                var parser = new JavaScriptSerializer { MaxJsonLength = 16384, RecursionLimit = 4 };
                Dictionary<string, object> entries;
                using (var stream = File.OpenRead(file))
                using (var reader = new StreamReader(stream, new UTF8Encoding(false, true), false))
                {
                    if (stream.Length > 16384) return result;
                    entries = parser.DeserializeObject(reader.ReadToEnd()) as Dictionary<string, object>;
                }
                if (entries == null) return result;
                foreach (var entry in entries.OrderBy(p => p.Key, StringComparer.Ordinal))
                {
                    if (!Regex.IsMatch(entry.Key, @"\A[a-z][a-z0-9-]{0,23}\z")) continue;
                    var fields = entry.Value as Dictionary<string, object>;
                    if (fields == null || fields.Count != 2 || !fields.ContainsKey("suite") ||
                        !fields.ContainsKey("directory")) continue;
                    try
                    {
                        var info = Plan(fields["directory"] as string, fields["suite"] as string);
                        if (info != null) result.Add(entry.Key, info);
                    }
                    catch (Exception) { continue; } // Missing or inaccessible project.
                    if (result.Count == 12) break;
                }
            }
            catch (Exception) { result.Clear(); }
            return result;
        }

        internal static string[] Names(string file) { return Read(file).Keys.ToArray(); }
        public static string[] List() { return Names(Config); }

        internal static int Passed(string suite, string line)
        {
            if (line == null || line.Length > 2048) return 0;
            string pattern = suite == "cargo" ? @"\Atest result: ok\. ([0-9]+) passed; 0 failed;" :
                @"\A\s*Passed!\s*-\s*Failed:\s*0,\s*Passed:\s*([0-9]+),";
            int total;
            return Int32.TryParse(Regex.Match(line, pattern).Groups[1].Value, out total) ? total : 0;
        }

        public static Task<string> Run(string name, CancellationToken ct)
        {
            return Task.Run(() =>
            {
                using (var user = WindowsIdentity.GetCurrent())
                    if (user.IsSystem || !Environment.UserInteractive ||
                        new WindowsPrincipal(user).IsInRole(WindowsBuiltInRole.Administrator))
                        throw new InvalidOperationException("A standard user session is required.");
                ProcessStartInfo info;
                if (name == null || !Read(Config).TryGetValue(name, out info))
                    throw new InvalidOperationException("Test profile unavailable.");
                string suite = info.FileName == Cargo ? "cargo" : "dotnet";
                int count;
                try { count = Execute(info, suite, ct); }
                catch (OperationCanceledException) { throw; }
                catch (TimeoutException) { throw; }
                catch (Exception) { throw new InvalidOperationException("Project test failed."); }
                if (count < 1) throw new InvalidOperationException("No passing test summary.");
                return "profile=" + name + " suite=" + suite + " exit=0 passed=" + count;
            }, ct);
        }

        // Bound the runner and its workers. No stdout, stderr, paths or environment
        // values are returned to the peer, including on process creation errors.
        [DllImport("kernel32.dll")] static extern IntPtr CreateJobObject(IntPtr attributes, string name);
        [DllImport("kernel32.dll")] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
        [DllImport("kernel32.dll")] static extern bool TerminateJobObject(IntPtr job, uint code);
        [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);

        static int Execute(ProcessStartInfo info, string suite, CancellationToken ct)
        {
            info.UseShellExecute = false;
            info.CreateNoWindow = true;
            info.RedirectStandardInput = info.RedirectStandardOutput = info.RedirectStandardError = true;
            var env = info.EnvironmentVariables;
            env.Clear();
            foreach (string key in new[] { "SystemRoot", "TEMP", "TMP", "USERPROFILE", "LOCALAPPDATA",
                "APPDATA", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "SystemDrive" })
                env[key] = Environment.GetEnvironmentVariable(key);
            env["PATH"] = Path.GetDirectoryName(info.FileName) + ";" + Environment.SystemDirectory;
            env["DOTNET_CLI_UI_LANGUAGE"] = "en-US";
            env["DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE"] = "true";
            env["DOTNET_CLI_TELEMETRY_OPTOUT"] = env["MSBUILDDISABLENODEREUSE"] = "1";
            env["CARGO_NET_OFFLINE"] = "true";
            ct.ThrowIfCancellationRequested();
            using (var child = new Process { StartInfo = info })
            {
                int count = 0;
                child.OutputDataReceived += (sender, e) => count += Passed(suite, e.Data);
                child.ErrorDataReceived += (sender, e) => { };
                IntPtr group = CreateJobObject(IntPtr.Zero, null);
                if (group == IntPtr.Zero) throw new IOException();
                try
                {
                    if (!child.Start()) throw new IOException();
                    if (!AssignProcessToJobObject(group, child.Handle))
                    {
                        if (!child.HasExited) child.Kill();
                        throw new IOException();
                    }
                    child.StandardInput.Close();
                    child.BeginOutputReadLine();
                    child.BeginErrorReadLine();
                    var time = Stopwatch.StartNew();
                    while (!child.WaitForExit(200))
                    {
                        ct.ThrowIfCancellationRequested();
                        if (time.Elapsed.TotalSeconds >= 90) throw new TimeoutException("Test timed out.");
                    }
                    if (child.ExitCode != 0) throw new IOException();
                    TerminateJobObject(group, 1);
                    child.WaitForExit(); // Drain asynchronous line callbacks after workers stop.
                    ct.ThrowIfCancellationRequested();
                    return count;
                }
                finally { TerminateJobObject(group, 1); CloseHandle(group); }
            }
        }
    }
}
