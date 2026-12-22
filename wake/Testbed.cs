using System;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace AirDesk.Wake
{
    // The peer only selects a built-in check, a local profile name or a
    // bounded data fixture. No shell, path or user-provided arguments.
    internal static class Testbed
    {
        internal const string Prefix = "AirDesk test/1 ";
        const string Name = @"[a-z][a-z0-9-]{0,23}";
        const string Id = @"[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}";
        static readonly Regex Request = new Regex(@"\AAirDesk test/1 [0-9a-f]{32} (?:probe|self|profile " +
            Name + "|fixture (?:utf8|json|xml|sha256) " + Id + @" [a-f0-9]{64})\z", RegexOptions.CultureInvariant);

        internal static bool Valid(string instruction)
        {
            return instruction != null && instruction.Length <= 200 && Request.IsMatch(instruction);
        }

        internal static bool IsRequest(JobData j)
        {
            return j != null && j.kind == "task" && j.status == "pending" && Valid(j.instruction);
        }

        internal static bool Online(NodeStatus s, string expected, long now)
        {
            return s != null && (s.node == "a" || s.node == "b") && !s.loopback &&
                !String.IsNullOrEmpty(s.peer_ip) && (expected == null || expected == s.peer_ip) &&
                s.link != null && s.link.online && s.link.last_seen.HasValue &&
                s.link.last_seen.Value <= now + 2 && s.link.last_seen.Value >= now - 20;
        }

        static bool Same(JobData old, Entry current, string status)
        {
            return current != null && current.job.id == old.id && current.job.origin == old.origin &&
                current.job.kind == "task" && current.job.instruction == old.instruction &&
                current.job.status == status;
        }

        internal static async Task Receive(AirDeskClient client, JobData j, string node, Action<string> log, CancellationToken ct)
        {
            if (!IsRequest(j) || j.origin != (node == "a" ? "b" : "a")) return;
            var s = await client.Status(ct);
            if (s.node != node || !Online(s, null, DateTimeOffset.UtcNow.ToUnixTimeSeconds()) ||
                !Same(j, await client.Job(j.id, ct), "pending")) return;
            var parts = j.instruction.Split(' ');
            string token = parts[2], op = parts[3];
            log("시험 요청  " + op + "  " + j.id);
            if (!Same(j, await client.Accept(j.id, ct), "accepted") ||
                !Same(j, await client.Job(j.id, ct), "accepted")) return;
            bool ok = false;
            string detail = "expired";
            long age = DateTimeOffset.UtcNow.ToUnixTimeSeconds() - j.created;
            if (age >= -30 && age <= 60)
            {
                try
                {
                    switch (op)
                    {
                        case "probe":
                            detail = "wake=1.1.1 skill=" + SkillInstall.InstalledHash() +
                                " cli=" + SkillInstall.InstalledCliHash() +
                                " files=" + (s.link.files ? "yes" : "no") +
                                " profiles=" + String.Join(",", Profiles.List());
                            break;
                        case "self":
                            detail = await Task.Run(() => Diagnostic.Perform(token, node), ct);
                            break;
                        case "profile":
                            if (!Profiles.List().Contains(parts[4]))
                                throw new InvalidOperationException();
                            detail = await Profiles.Run(parts[4], ct);
                            break;
                        case "fixture":
                            if (!s.link.files) throw new InvalidOperationException();
                            detail = await Fixture.Validate(parts[4], parts[5], parts[6], ct);
                            break;
                        default: throw new InvalidOperationException();
                    }
                    ok = true;
                }
                catch (OperationCanceledException) { if (ct.IsCancellationRequested) throw; detail = "timeout"; }
                catch (Exception error) {
                    detail = op + " failed (" + error.GetType().Name + ")";
                }
            }
            var response = new JavaScriptSerializer().Serialize(new Receipt {
                token = token, node = node, op = op, detail = detail, ok = ok
            });
            if (!Same(j, await client.Job(j.id, ct), "accepted")) return;
            var done = await client.Finish(j.id, response, ok, ct);
            log("시험 회신  " + op + "  " + done.job.status + "  " + j.id);
        }

        internal sealed class Receipt
        {
            public string token { get; set; }
            public string node { get; set; }
            public string op { get; set; }
            public string detail { get; set; }
            public bool ok { get; set; }
        }

        internal static Receipt Check(Entry entry, string id, string instruction, string node)
        {
            var job = entry.job;
            if (entry.dirty || entry.delivery_error != null || job.id != id || job.origin != node ||
                job.kind != "task" || job.instruction != instruction || !Valid(instruction) ||
                (job.status != "succeeded" && job.status != "failed")) throw new InvalidDataException("Invalid job receipt");
            var parts = instruction.Split(' ');
            var result = new JavaScriptSerializer { RecursionLimit = 4, MaxJsonLength = 4096 }
                .Deserialize<Receipt>(job.result);
            if (result == null || result.node != (node == "a" ? "b" : "a") ||
                result.token != parts[2] || result.op != parts[3] || result.ok != (job.status == "succeeded") ||
                String.IsNullOrEmpty(result.detail) || result.detail.Length > 900 || result.detail.Any(Char.IsControl))
                throw new InvalidDataException("Unexpected test response");
            if (result.ok)
            {
                bool valid;
                switch (result.op)
                {
                    case "self": valid = Diagnostic.Valid(result.detail, result.token, result.node); break;
                    case "fixture":
                        valid = Regex.IsMatch(result.detail, @"\Akind=" + parts[4] +
                            @" bytes=[0-9]{1,7} sha256=" + parts[6] + @" deleted=true\z");
                        break;
                    case "profile": valid = Regex.IsMatch(result.detail, @"\Aprofile=" + parts[4] +
                            @" suite=(?:cargo|dotnet) exit=0 passed=[1-9][0-9]{0,9}\z"); break;
                    default: valid = Regex.IsMatch(result.detail, @"\Awake=1\.1\.1 skill=[0-9A-F]{64} cli=[0-9A-F]{64} files=(?:yes|no) profiles=(?:" +
                        Name + "(?:," + Name + @"){0,11})?\z"); break;
                }
                if (!valid) throw new InvalidDataException("Test evidence mismatch");
            }
            return result;
        }

        // A single local receipt allows a separate CLI caller to find the
        // reverse job. Never treat it as evidence without checking both jobs.
        internal static string LastReverse {
            get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                                      "AirDesk", "last-reverse.txt"); }
        }
        internal static void Remember(string parent, string id)
        {
            string file = LastReverse;
            string temp = file + "." + Guid.NewGuid().ToString("N");
            try {
                Directory.CreateDirectory(Path.GetDirectoryName(file));
                SkillInstall.CheckPath(Path.GetDirectoryName(file));
                using (var output = new StreamWriter(File.Open(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None)))
                    output.Write(parent + " " + id);
                if (File.Exists(file)) { SkillInstall.CheckPath(file); File.Replace(temp, file, null); }
                else File.Move(temp, file);
            } catch (IOException) { }
              catch (UnauthorizedAccessException) { }
            finally { try { if (File.Exists(temp)) File.Delete(temp); } catch (IOException) { } }
        }
    }
}
