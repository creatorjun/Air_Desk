using System;
using System.IO;
using System.Security.Cryptography;
using System.ServiceProcess;
using System.Text;
using System.Text.RegularExpressions;

namespace AirDesk.Wake
{
    internal static class Diagnostic
    {
        const string ReleaseHash = "E3DA739B6BDD939EB4F589636AB955F39ABAC63002F0766D36B664050FA7F145";
        const string FilesHash = "3F64CA0FD7AB864F0FBE8BE0524A690586044404ECC9E9D13526315D1A94643B";
        const string IconHash = "E29D01063D1E24A4E69ED91DFEB59FA8FAD36538178D89EBC6E79CDE7B2A0D94";
        const string PairedSkillHash = "CBD8EC72506018AC52667390833AAF6447F577C42231F58CC281472A5E49B213";

        static bool ValidInput(string token, string node)
        {
            return (node == "a" || node == "b") && token != null && token.Length == 32 &&
                   Regex.IsMatch(token, @"\A[0-9a-f]{32}\z");
        }

        static string Format(string token, string node, string hash)
        {
            string version = hash == ReleaseHash ? "0.2.0" :
                hash == FilesHash || hash == IconHash || hash == PairedSkillHash ? "0.3.0" : "other";
            // ASCII "AD-" + 32 hex digits + "-" + one node letter is exactly 37 bytes.
            return "token=" + token + " node=" + node + " service=Running version=" + version +
                   " hash=" + hash + " bytes=37 verified=true deleted=true";
        }

        public static bool Valid(string result, string token, string node)
        {
            if (!ValidInput(token, node) || result == null || result.Length > 256) return false;
            var hash = Regex.Match(result, @" hash=([0-9A-F]{64}) ");
            if (!hash.Success) return false;
            string expected = Format(token, node, hash.Groups[1].Value);
            return result == expected || result == expected + " codex=ack" || result == expected + " codex=unavailable";
        }

        public static bool ValidReverse(JobData back, string parentId, string reverseId, string token, string node)
        {
            // The reverse job has its own ID but its instruction refers to the initial job.
            return back != null && parentId != reverseId && back.id == reverseId && back.kind == "task" &&
                   back.origin == (node == "a" ? "b" : "a") && back.status == "succeeded" &&
                   back.instruction == Protocol.Return(token, parentId) && Valid(back.result, token, node);
        }

        public static string Perform(string token, string node)
        {
            if (!ValidInput(token, node)) throw new ArgumentException("Invalid diagnostic token or node.");
            using (var service = new ServiceController("AirDesk"))
            {
                if (service.Status != ServiceControllerStatus.Running)
                    throw new InvalidOperationException("AirDesk service is not running.");
            }

            string exe = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                                      @"AirDesk\air-desk.exe");
            string hash;
            using (var sha = SHA256.Create())
            using (var file = File.OpenRead(exe))
                hash = BitConverter.ToString(sha.ComputeHash(file)).Replace("-", "");

            string path = Path.Combine(Path.GetTempPath(), "AirDesk-" + Guid.NewGuid().ToString("N") + ".tmp");
            byte[] bytes = Encoding.ASCII.GetBytes("AD-" + token + "-" + node);
            using (var file = new FileStream(path, FileMode.CreateNew, FileAccess.ReadWrite,
                                             FileShare.None, 4096, FileOptions.DeleteOnClose))
            {
                file.Write(bytes, 0, bytes.Length);
                file.Flush(true);
                file.Position = 0;
                foreach (byte expected in bytes)
                    if (file.ReadByte() != expected) throw new IOException("Diagnostic readback failed.");
                if (file.ReadByte() != -1) throw new IOException("Unexpected diagnostic file length.");
            }

            // File.Exists also returns false on access errors. Require an explicit missing file.
            try { File.GetAttributes(path); }
            catch (FileNotFoundException) { return Format(token, node, hash); }
            throw new IOException("Diagnostic file deletion could not be confirmed.");
        }
    }
}
