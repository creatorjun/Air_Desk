using System;

namespace AirDesk.Wake
{
    // No service, network or Codex calls. File fixtures use isolated test folders.
    internal static class Tests
    {
        const string Token = "0123456789abcdef0123456789abcdef";
        const string Parent = "12ab34cd-5678-49ef-8abc-0123456789ab";
        const string ReleaseHash = "E3DA739B6BDD939EB4F589636AB955F39ABAC63002F0766D36B664050FA7F145";
        const string Release = "token=" + Token + " node=a service=Running version=0.2.0 hash=" +
                               ReleaseHash + " bytes=37 verified=true deleted=true";
        static int checks;

        static void Check(bool passed, string name)
        {
            if (!passed) throw new Exception("Failed: " + name);
            checks++;
        }

        static void ExpectArgumentException(Action action, string name)
        {
            try { action(); }
            catch (ArgumentException) { checks++; return; }
            throw new Exception("Expected ArgumentException: " + name);
        }

        static JobData Job(string text)
        {
            return new JobData {
                id = "8192241f-1093-4009-9897-70e9ff55279c",
                instruction = text, kind = "task", status = "pending"
            };
        }

        static void Reject(JobData job, string name)
        {
            string token, parent;
            Check(!Protocol.Parse(job, out token, out parent), name);
        }

        static void CheckRequest(string text, string expectedParent)
        {
            string name = expectedParent == null ? "begin" : "return";
            string token, parent;
            Check(Protocol.Parse(Job(text), out token, out parent), name + " parse");
            Check(token == Token && parent == expectedParent, name + " fields");

            foreach (string kind in new[] { "browser", "desktop", "note", "Task", "task " })
            {
                JobData job = Job(text);
                job.kind = kind;
                Reject(job, name + " kind " + kind);
            }
            foreach (string status in new[] { "accepted", "expired", "succeeded", "Pending", "pending " })
            {
                JobData job = Job(text);
                job.status = status;
                Reject(job, name + " status " + status);
            }
            string[] extra = { " " + text, text + " ", text + "\n", text + "\r\n", text + "\0",
                               text.Replace(" ", "  "), text.Replace(" ", "\t"), text.Replace("/1 ", "/2 "),
                               "approve " + text, text + " run", text + "\n" + text };
            for (int i = 0; i < extra.Length; i++)
                Reject(Job(extra[i]), name + " extra content " + i);
        }

        static void CheckProtocol()
        {
            string begin = Protocol.Begin(Token);
            string reply = Protocol.Return(Token, Parent);
            CheckRequest(begin, null);
            CheckRequest(reply, Parent);
            Reject(null, "missing job");
            Reject(Job(null), "missing instruction");
            Reject(Job(""), "empty instruction");

            string[] badTokens = { null, "", Token.Substring(1), Token + "0", Token.ToUpperInvariant(),
                                   "g" + Token.Substring(1), Token + "\n", Token + " approve", Token + "\0" };
            for (int i = 0; i < badTokens.Length; i++)
            {
                string bad = badTokens[i];
                ExpectArgumentException(() => Protocol.Begin(bad), "begin token " + i);
                ExpectArgumentException(() => Protocol.Return(bad, Parent), "return token " + i);
                Reject(Job(begin.Replace(Token, bad)), "parse begin token " + i);
                Reject(Job(reply.Replace(Token, bad)), "parse return token " + i);
            }
            string[] badIds = { null, "", Parent.ToUpperInvariant(), Parent.Replace("-", ""),
                                "{" + Parent + "}", Parent.Replace("-49ef", "-19ef"),
                                Parent.Replace("-8abc", "-cabc"), Parent + "\n", Parent + " approve" };
            for (int i = 0; i < badIds.Length; i++)
            {
                string bad = badIds[i];
                ExpectArgumentException(() => Protocol.Return(Token, bad), "return parent " + i);
                Reject(Job(reply.Replace(Parent, bad)), "parse return parent " + i);
            }
        }

        static void CheckResults()
        {
            string hash = new string('A', 64);
            string other = Release.Replace("0.2.0", "other").Replace(ReleaseHash, hash);
            Check(Diagnostic.Valid(Release, Token, "a"), "release on a");
            foreach (var digest in new[] { "3F64CA0FD7AB864F0FBE8BE0524A690586044404ECC9E9D13526315D1A94643B",
                                           "E29D01063D1E24A4E69ED91DFEB59FA8FAD36538178D89EBC6E79CDE7B2A0D94" })
                Check(Diagnostic.Valid(Release.Replace("0.2.0", "0.3.0").Replace(ReleaseHash, digest),
                                       Token, "a"), "0.3.0 service " + digest);
            Check(Diagnostic.Valid(Release + " codex=ack", Token, "a"), "model acknowledged");
            Check(Diagnostic.Valid(Release + " codex=unavailable", Token, "a"), "fallback");
            Check(!Diagnostic.Valid(Release + " codex=ack!", Token, "a"), "unknown model state");
            var reverse = Job(Protocol.Return(Token, Parent));
            reverse.origin = "b";
            reverse.status = "succeeded";
            reverse.result = Release + " codex=ack";
            Check(Diagnostic.ValidReverse(reverse, Parent, reverse.id, Token, "a"), "reverse refers to parent");
            Check(!Diagnostic.ValidReverse(reverse, Parent, Parent, Token, "a"), "distinct reverse ID");
            Check(!Diagnostic.ValidReverse(reverse, Parent, reverse.id, Token, "b"), "wrong origin");
            reverse.instruction = Protocol.Return(Token, reverse.id);
            Check(!Diagnostic.ValidReverse(reverse, Parent, reverse.id, Token, "a"), "self-referencing reply");
            Check(Diagnostic.Valid(other.Replace("node=a", "node=b"), Token, "b"), "other binary on b");
            Check(!Diagnostic.Valid(Release, new string('0', 32), "a"), "wrong token");
            Check(!Diagnostic.Valid(Release, Token, "b"), "wrong node");
            Check(!Diagnostic.Valid(Release.Replace("node=a", "node=c"), Token, "c"), "unknown node");
            string upper = Token.ToUpperInvariant();
            Check(!Diagnostic.Valid(Release.Replace(Token, upper), upper, "a"), "invalid token format");

            string[] invalid = {
                null, "", " " + Release, Release + "\n", Release + " approved=true",
                Release.Replace(" service=", "  service="), Release.Replace("Running", "Stopped"),
                Release.Replace("0.2.0", "other"), Release.Replace(ReleaseHash, hash),
                Release.Replace("0.2.0", "0.2.1"), Release.Replace("bytes=37", "bytes=36"),
                Release.Replace("verified=true", "verified=false"), Release.Replace("deleted=true", "deleted=false"),
                Release.Replace(" deleted=true", ""), other.Replace(hash, hash.ToLowerInvariant()),
                other.Replace(hash, hash.Substring(1)), other.Replace(hash, hash + "0"),
                other.Replace(hash, "G" + hash.Substring(1))
            };
            for (int i = 0; i < invalid.Length; i++)
                Check(!Diagnostic.Valid(invalid[i], Token, "a"), "invalid result " + i);
        }

        public static int Main()
        {
            try
            {
                CheckProtocol();
                CheckResults();
                CheckTestbed();
                ProfileTests.Run();
                FixtureTests.Run();
                SavedFileTests.Run();
                Console.WriteLine("Passed {0} AirDesk Wake checks.", checks);
                return 0;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine(error);
                return 1;
            }
        }

        static void CheckTestbed()
        {
            string prefix = Testbed.Prefix + Token + " ";
            foreach (string op in new[] { "probe", "self", "profile lib-42", "fixture json " + Parent + " " + Token + Token })
                Check(Testbed.IsRequest(Job(prefix + op)), op);
            foreach (string bad in new[] { "profile ", "profile ../src", "probe\n", "profile a&b", "self test",
                "profile a b", "fixture exe " + Parent + " " + Token + Token, "probe " })
                Check(!Testbed.IsRequest(Job(prefix + bad)), bad);
            var s = new NodeStatus { node="a", peer_ip="192.0.2.2", link=new Link { online=true, last_seen=100 } };
            Check(Testbed.Online(s, s.peer_ip, 105), "healthy");
            Check(!Testbed.Online(s, "192.0.2.1", 105), "wrong peer");
            Check(!Testbed.Online(s, null, 121), "stale");
            s.loopback = true;
            Check(!Testbed.Online(s, null, 101), "loopback");
            var j = Job(prefix + "self");
            j.origin = "b";
            j.status = "succeeded";
            j.result = new System.Web.Script.Serialization.JavaScriptSerializer().Serialize(new {
                token = Token, node = "a", ok = true, op = "self", detail = Release
            });
            var entry = new Entry { job=j };
            Check(Testbed.Check(entry, j.id, j.instruction, "b").ok, "valid receipt");
            entry.dirty = true;
            try { Testbed.Check(entry, j.id, j.instruction, "b"); throw new Exception("unconfirmed receipt"); }
            catch (System.IO.InvalidDataException) { checks++; }
        }
    }
}
