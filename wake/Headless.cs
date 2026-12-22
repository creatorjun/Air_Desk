using System;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Security.Principal;
using System.Web.Script.Serialization;
using AirDesk.Files;

namespace AirDesk.Wake
{
    internal static class Headless
    {
        static readonly AirDeskClient ClientApi = new AirDeskClient();
        static readonly JavaScriptSerializer Json = new JavaScriptSerializer();
        static string activeJob, transfer;

        static int Print(object value, int code = 0)
        {
            Console.WriteLine(Json.Serialize(value));
            return code;
        }
        public static int Main(string[] args)
        {
            Console.OutputEncoding = new UTF8Encoding(false);
            using (var stop = new CancellationTokenSource())
            using (var user = WindowsIdentity.GetCurrent())
            {
                Console.CancelKeyPress += (sender, e) => { e.Cancel = true; stop.Cancel(); };
                try {
                    if (user.IsSystem || new WindowsPrincipal(user).IsInRole(WindowsBuiltInRole.Administrator))
                        throw new InvalidOperationException("Run as the paired standard user.");
                    if (args.Length == 1 && args[0] == "listen") {
                        bool first;
                        using (var instance = new Mutex(true, @"Local\AirDesk-Wake-" + user.User.Value, out first)) {
                            if (!first) return Print(new { listening = false, reason = "already running" }, 2);
                            var monitor = new Monitor(s => Print(new { event_text = s }),
                                s => Print(new { status = s }), id => Print(new { review = id }));
                            monitor.Run(stop.Token).GetAwaiter().GetResult();
                            return 0;
                        }
                    }
                    return Run(args, stop.Token).GetAwaiter().GetResult();
                } catch (Exception e) {
                    return Print(new { success = false, id = activeJob, file_id = transfer, error = e.Message }, 1);
                }
            }
        }

        static async Task<int> Run(string[] args, CancellationToken ct)
        {
            if (args.Length == 0 || args[0] == "--help") return Print(new { usage = new[] {
                "check [peer-ip]", "probe", "self", "roundtrip", "profile NAME",
                "validate json|xml|utf8|sha256 PATH", "verify|read|open-text|open-approved PATH SHA256",
                "listen", "local-profiles", "Use air-desk.exe file --help for arbitrary file transfers; air-desk.exe mcp for jobs."
            }});
            string op = args[0];
            if (args.Length == 3 && (op == "verify" || op == "read" || op == "open-text" || op == "open-approved"))
                return Print(new { action = op, local = true, value = SavedFile.Use(op, args[1], args[2]) });
            if (args.Length == 1 && op == "local-profiles") return Print(new { profiles = Profiles.List() });

            var s = await ClientApi.Status(ct);
            bool online = Testbed.Online(s, op == "check" && args.Length == 2 ? args[1] : null,
                                          DateTimeOffset.UtcNow.ToUnixTimeSeconds());
            if (op == "check" && args.Length <= 2)
                return Print(new { reachable = online, node = s.node, peer = s.peer_ip,
                    files = online && s.link.files, unsent = s.unsent, last_seen = s.link.last_seen,
                    testbed = online ? "probe_before_testing" : "unavailable" }, online ? 0 : 2);
            if (!online) throw new InvalidOperationException("Peer not connected or stale heartbeat. No job submitted.");

            var token = Guid.NewGuid().ToString("N");
            string instruction = Testbed.Prefix + token + " ";
            Item offer = null;
            if (args.Length == 1 && (op == "probe" || op == "self")) instruction += op;
            else if (args.Length == 2 && op == "profile" && !args[1].Any(Char.IsWhiteSpace))
                instruction += "profile " + args[1];
            else if (args.Length == 1 && op == "roundtrip") instruction = Protocol.Begin(token);
            else if (args.Length == 3 && op == "validate") {
                var info = new FileInfo(args[2]);
                if (!s.link.files || !Fixture.Allowed(args[1], info.Name, info.Length))
                    throw new ArgumentException("Require a supported data file up to 1 MiB and a file-capable peer.");
                offer = await Client.Send(info.FullName, ct);
                transfer = offer.id;
                if (offer.state != "offered" || !Fixture.Allowed(args[1], offer.name, offer.size))
                    throw new InvalidDataException("File offer changed. Check file list.");
                instruction += "fixture " + args[1] + " " + offer.id + " " + offer.sha256;
            }
            else throw new ArgumentException("Invalid command. See --help.");
            if (op != "roundtrip" && !Testbed.Valid(instruction)) throw new ArgumentException("Invalid test request.");
            var created = await ClientApi.Request(instruction, ct);
            activeJob = created.job.id;
            if (created.job.origin != s.node || created.job.instruction != instruction)
                throw new InvalidDataException("Unexpected local job.");
            var done = await Wait(activeJob, op == "probe" ? 12 : 130, ct);
            if (op == "roundtrip") return await Reverse(s.node, token, done, ct);
            var result = Testbed.Check(done, activeJob, instruction, s.node);
            if (result.ok && offer != null) {
                var sent = (await Client.List(ct)).outgoing;
                if (sent == null || sent.id != offer.id || sent.sha256 != offer.sha256 ||
                    sent.state != "saved" || !result.detail.Contains(" bytes=" + offer.size + " "))
                    throw new InvalidDataException("File receipt mismatch.");
            }
            return Print(new { id = activeJob, file_id = transfer, peer = s.peer_ip, status = done.job.status,
                               receipt = result }, result.ok ? 0 : 1);
        }

        static async Task<Entry> Wait(string id, int seconds, CancellationToken ct)
        {
            var timer = System.Diagnostics.Stopwatch.StartNew();
            Entry last = null;
            do {
                await Task.Delay(450, ct);
                last = await ClientApi.Job(id, ct);
                if (last.delivery_error != null) throw new IOException("Delivery rejected.");
                if (!last.dirty && last.job.status != "pending" && last.job.status != "accepted") return last;
            } while (timer.Elapsed.TotalSeconds < seconds);
            if (last.job.status == "pending" && id == activeJob)
                await ClientApi.Cancel(id, ct);
            throw new TimeoutException("Timeout. Check this ID before retrying. An accepted test may still be running.");
        }

        static async Task<int> Reverse(string node, string token, Entry done, CancellationToken ct)
        {
            string other = node == "a" ? "b" : "a";
            if (done.job.id != activeJob || done.job.status != "succeeded" || done.job.origin != node ||
                done.job.instruction != Protocol.Begin(token) || !Diagnostic.Valid(done.job.result, token, other))
                throw new InvalidDataException("Initial diagnostic mismatch.");
            for (int i = 0; i < 260; i++) {
                await Task.Delay(500, ct);
                if (!File.Exists(Testbed.LastReverse)) continue;
                SkillInstall.CheckPath(Testbed.LastReverse);
                if (new FileInfo(Testbed.LastReverse).Length != 73) continue;
                string[] parts = File.ReadAllText(Testbed.LastReverse).Split(' ');
                if (parts.Length != 2 || parts[0] != activeJob) continue;
                Guid reverseId;
                if (!Guid.TryParseExact(parts[1], "D", out reverseId) || reverseId.ToString("D") != parts[1])
                    throw new InvalidDataException("Invalid reverse job ID.");
                var back = (await Wait(parts[1], 8, ct)).job;
                if (!Diagnostic.ValidReverse(back, activeJob, parts[1], token, node))
                    throw new InvalidDataException("Reverse diagnostic mismatch.");
                return Print(new { id = activeJob, reverse = back.id, remote = done.job.result,
                                   local = back.result, acknowledged = true });
            }
            throw new TimeoutException("Reverse receipt missing. Check Wake 1.1 on both PCs.");
        }
    }
}
