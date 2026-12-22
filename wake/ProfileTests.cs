using System;
using System.IO;
using System.Linq;
using System.Text;
using System.Web.Script.Serialization;

namespace AirDesk.Wake
{
    internal static class ProfileTests
    {
        static void Check(bool condition)
        {
            if (!condition) throw new Exception("AirDesk profile assertion failed.");
        }

        public static void Run()
        {
            Check(Profiles.Passed("dotnet", "Passed!  - Failed:  0, Passed:   12, Skipped: 1") == 12);
            Check(Profiles.Passed("dotnet", "Passed!  - Failed:  1, Passed:    1, Skipped: 0") == 0);
            Check(Profiles.Passed("cargo", "test result: ok. 3 passed; 0 failed; 0 ignored;") == 3);
            Check(Profiles.Passed("cargo", "test result: ok. 0 passed; 0 failed;") == 0);
            Check(Profiles.Passed("cargo", "test result: FAILED. 1 passed; 1 failed;") == 0);
            string root = Path.Combine(Path.GetTempPath(), "ProfileTests-" + Guid.NewGuid().ToString("N"));
            string config = Path.Combine(root, "profiles.json");
            string manifest = Path.Combine(root, "Tests.csproj");
            var json = new JavaScriptSerializer();
            Directory.CreateDirectory(root);
            try
            {
                Check(Profiles.Names(config).Length == 0);
                File.WriteAllText(manifest, "<Project/>");
                File.WriteAllText(config, "{", Encoding.UTF8);
                Check(Profiles.Names(config).Length == 0);
                var valid = new { suite = "dotnet", directory = root };
                var data = new System.Collections.Generic.Dictionary<string, object> {
                    { "case", new { suite = "dotnet", directory = root, args = "test" } },
                    { "shell", new { suite = "cmd", directory = root } },
                    { "relative", new { suite = "dotnet", directory = "." } },
                    { "invalid\n", valid }, { "Upper", valid }, { "a b", valid },
                    { "a;b", valid }, { new string('a', 25), valid }
                };
                File.WriteAllText(config, json.Serialize(data));
                Check(Profiles.Names(config).Length == 0);
                for (int i = 0; i < 14; i++) data.Add("project-" + i, valid);
                File.WriteAllText(config, json.Serialize(data));
                var names = Profiles.Names(config);
                string dotnet = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                    @"dotnet\dotnet.exe");
                if (File.Exists(dotnet) && !root.Contains("~"))
                    Check(names.Length == 12 && names.All(n => n.StartsWith("project-")));
                else Check(names.Length == 0);
                File.Delete(manifest);
                Check(Profiles.Names(config).Length == 0);
            }
            finally
            {
                File.Delete(config);
                File.Delete(manifest);
                Directory.Delete(root, false);
            }
        }
    }
}
