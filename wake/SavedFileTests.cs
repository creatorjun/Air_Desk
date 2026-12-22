using System;
using System.IO;
using System.Security.Cryptography;
using System.Text;

namespace AirDesk.Wake
{
    internal static class SavedFileTests
    {
        static string Write(string path, byte[] bytes)
        {
            File.WriteAllBytes(path, bytes);
            using (var sha = SHA256.Create())
                return BitConverter.ToString(sha.ComputeHash(bytes)).Replace("-", "");
        }

        static void Reject(string action, string path, string hash)
        {
            try { SavedFile.Use(action, path, hash); }
            catch (InvalidDataException error) {
                if (error.Message.Contains(Path.GetTempPath())) throw new Exception("Local path in error.");
                return;
            }
            catch (ArgumentException) { return; }
            throw new Exception("Accepted invalid saved file.");
        }

        public static void Run()
        {
            string folder = Path.Combine(Path.GetTempPath(), "AirDesk-" + Guid.NewGuid().ToString("D"));
            string file = Path.Combine(folder, "한글 검사 (1).txt");
            string binary = Path.Combine(folder, "data.bin");
            Directory.CreateDirectory(folder);
            try {
                const string value = "한글\r\nAirDesk\t📄";
                string hash = Write(file, Encoding.UTF8.GetBytes("\ufeff" + value));
                string receipt = SavedFile.Use("verify", file, hash);
                if (!receipt.EndsWith(" sha256=" + hash.ToLowerInvariant(), StringComparison.Ordinal) ||
                    SavedFile.Use("read", file, hash.ToLowerInvariant()) != value)
                    throw new Exception("File digest or UTF-8 text mismatch.");
                Reject("execute", file, hash);
                Reject("open-approved", file, hash);
                Reject("verify", file, null);
                Reject("verify", file, hash + "\n");
                Reject("read", file, new string('a', 64));
                using (File.Open(file, FileMode.Open, FileAccess.Write, FileShare.ReadWrite))
                    Reject("verify", file, hash);

                foreach (string path in new[] {
                    null, "", "file.txt", @"\\server\share\file.txt", @"\\?\C:\data",
                    file + ":Zone.Identifier", file + " ", file + ".", file + "\0",
                    file.Replace("AirDesk-", "xAirDesk-"), file.Replace("AirDesk-", "AirDesk-\u202e"),
                    file.Replace("한글", @".\한글"), file.Replace("한글", "한글\u0001"),
                    Path.Combine(folder, "NUL.txt"), Path.Combine(folder, "COM¹.log")
                }) Reject("verify", path, hash);

                string binaryHash = Write(binary, Encoding.UTF8.GetBytes("plain"));
                SavedFile.Use("verify", binary, binaryHash);
                Reject("read", binary, binaryHash);
                foreach (byte[] invalid in new[] {
                    new byte[] { 0xc0, 0x80 }, new byte[] { 0xff, 0xfe, 0x41, 0x00 },
                    Encoding.UTF8.GetBytes("x\0y"), Encoding.UTF8.GetBytes("\u001b[0m"),
                    Encoding.UTF8.GetBytes("x\u202ey"), Encoding.UTF8.GetBytes("\u2067")
                }) Reject("read", file, Write(file, invalid));

                var limit = new string('x', 65536);
                if (SavedFile.Use("read", file, Write(file, Encoding.UTF8.GetBytes(limit))) != limit)
                    throw new Exception("64 KiB UTF-8 limit failed.");
                hash = Write(file, Encoding.UTF8.GetBytes(limit + "x"));
                Reject("read", file, hash);
                SavedFile.Use("verify", file, hash);
                if (SavedFile.Use("read", file, Write(file, new byte[0])) != "")
                    throw new Exception("Empty text failed.");
            }
            finally {
                File.Delete(file);
                File.Delete(binary);
                Directory.Delete(folder, false);
            }
        }
    }
}
