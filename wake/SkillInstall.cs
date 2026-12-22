using System;
using System.IO;
using System.Security.Cryptography;
using System.Reflection;
using System.Linq;

namespace AirDesk.Wake
{
    internal static class SkillInstall
    {
        static readonly string Root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                                                   @".codex\skills\air-desk");
        internal static void CheckPath(string path)
        {
            for (string p = Path.GetFullPath(path); !String.IsNullOrEmpty(p); p = Path.GetDirectoryName(p))
                if ((File.GetAttributes(p) & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("연결 폴더나 파일은 사용할 수 없습니다.");
        }
        static string Hash(Stream data)
        {
            using (var hash = SHA256.Create()) return BitConverter.ToString(hash.ComputeHash(data)).Replace("-", "");
        }
        static string Digest(string path)
        {
            CheckPath(path);
            using (var input = File.OpenRead(path)) return Hash(input);
        }
        internal static string InstalledHash()
        {
            return Digest(Path.Combine(Root, "SKILL.md"));
        }
        internal static string InstalledCliHash()
        {
            return Digest(Path.Combine(Root, @"scripts\AirDeskAI.exe"));
        }
        static void EnsureDirectory(string path)
        {
            if (!Directory.Exists(path)) {
                EnsureDirectory(Path.GetDirectoryName(path));
                Directory.CreateDirectory(path);
            }
            CheckPath(path);
        }
        static Stream Resource(string name)
        {
            var data = Assembly.GetExecutingAssembly().GetManifestResourceStream("AirDesk." + name);
            if (data == null) throw new IOException("스킬 리소스를 찾지 못했습니다.");
            return data;
        }

        // Preflight every target before replacing anything. Preserve unrelated files
        // and reject unknown versions, including locally edited instructions.
        internal static string Install()
        {
            string[] names = { "SKILL.md", @"agents\openai.yaml", @"scripts\AirDeskAI.exe" };
            string[][] known = {
                new[] { "C4057DA510CEDF42C1708654AE416FDF287962BAFCAD50C0B0891C16CEE955B5",
                        "AB47C085DB774821EBC4E30EE8BD8DF50380EFC389ECC0D3325A399FB2BEDE9E",
                        "963FA6EC342F8BD5A26D6CEDBEED825E94B305B13DF62142B0344CFD44D61140",
                        "33A6A58962C13F991E2402F6A13D6D5B5E7B66AB004A0A295C5101E20A97AA00",
                        "2A65848ABB78447FA8A5CC03A2A791EDB4B8312568BE66FB02870CCE374ED128" },
                new[] { "B6D77DABB622029DD481066BE23B3175A41367DBD54758D3A00286E73FF793B6" },
                new[] { "26F0444CD09FD74C668FA67C16B12EB86591BF1653CEA3FCC3BF994EF46B08DE",
                        "8C7C2A4C43C88FD50011988316B4E512629FCABBC6C02C6E9E4694CC704D5133",
                        "A73EBC9958B28FF9200D511FB43A441F53A4FE4DF86A5A9C7C42D5F9845F6186",
                        "9EF214EA0A85E67CE10C15F33663AA140DEB6CE4932960BC3E1854AF441A0FE6" }
            };
            var before = new string[names.Length];
            var after = new string[names.Length];
            for (int i = 0; i < names.Length; i++)
            {
                string file = Path.Combine(Root, names[i]);
                EnsureDirectory(Path.GetDirectoryName(file));
                using (var source = Resource(Path.GetFileName(file))) after[i] = Hash(source);
                if (!File.Exists(file)) continue;
                before[i] = Digest(file);
                if (before[i] != after[i] && !known[i].Contains(before[i]))
                    throw new IOException("사용자가 변경한 파일을 보존했습니다. " + names[i]);
            }
            for (int i = names.Length - 1; i >= 0; i--)
            {
                if (before[i] == after[i]) continue;
                string file = Path.Combine(Root, names[i]);
                string stage = file + "." + Guid.NewGuid().ToString("N");
                try {
                    using (var source = Resource(Path.GetFileName(file)))
                    using (var output = File.Open(stage, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                        source.CopyTo(output);
                    if (Digest(stage) != after[i]) throw new IOException("스킬 복사 검증 실패");
                    if (before[i] == null) File.Move(stage, file);
                    else {
                        if (Digest(file) != before[i]) throw new IOException("설치 중 파일이 변경되었습니다.");
                        File.Replace(stage, file, null);
                    }
                }
                finally { if (File.Exists(stage)) File.Delete(stage); }
            }
            for (int i = 0; i < names.Length; i++)
                if (Digest(Path.Combine(Root, names[i])) != after[i]) throw new IOException("스킬 설치 검증 실패");
            return after[0];
        }
    }
}
