using System;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using AirDesk.Files;

namespace AirDesk.Wake
{
    internal static class FixtureTests
    {
        static int checks;
        static void Check(bool value)
        {
            if (!value) throw new Exception("Fixture check " + (checks + 1) + " failed.");
            checks++;
        }
        static void Reject(Action action)
        {
            try { action(); }
            catch (InvalidDataException) { checks++; return; }
            throw new Exception("Invalid test fixture accepted.");
        }

        // The mock publishes only bytes created here. No service, peer or installed client is used.
        static void Receipt(string text, bool loseAck, bool valid)
        {
            byte[] bytes = Encoding.UTF8.GetBytes(text);
            string digest;
            using (var hash = SHA256.Create())
                digest = BitConverter.ToString(hash.ComputeHash(bytes)).Replace("-", "").ToLowerInvariant();
            var offer = new Item { id = Guid.NewGuid().ToString("D"), name = "fixture.json",
                size = bytes.Length, sha256 = digest, state = "offered" };
            string work = null;
            Func<Item, string, CancellationToken, Task<Item>> publish = (item, parent, ct) =>
            {
                work = parent;
                string folder = Directory.CreateDirectory(Path.Combine(work, "AirDesk-" + item.id)).FullName;
                string path = Path.Combine(folder, item.name);
                using (var output = File.Open(path, FileMode.CreateNew)) output.Write(bytes, 0, bytes.Length);
                if (loseAck) throw new InvalidDataException("Lost test ACK.");
                return Task.FromResult(new Item { id = item.id, path = path, sha256 = digest,
                    size = bytes.Length, state = "saved" });
            };
            Func<string, string, string> receive = (id, sha) =>
                Fixture.Receive("json", id, sha, offer, publish, CancellationToken.None).GetAwaiter().GetResult();
            Reject(() => receive(Guid.NewGuid().ToString("D"), digest));
            Reject(() => receive(offer.id, new string('a', 64)));
            offer.state = "ready";
            Reject(() => receive(offer.id, digest));
            offer.state = "offered";
            Check(work == null);
            if (valid)
                Check(receive(offer.id, digest) == "kind=json bytes=" + bytes.Length +
                      " sha256=" + digest + " deleted=true");
            else Reject(() => receive(offer.id, digest));
            Check(work != null && !Directory.Exists(work));
        }

        public static void Run()
        {
            checks = 0;
            Check(Fixture.Allowed("json", "자료 1.JSON", 1048576));
            Check(Fixture.Allowed("xml", "test.xml", 1));
            Check(Fixture.Allowed("utf8", "a.csv", 0));
            Check(Fixture.Allowed("sha256", "x.log", 0));
            Check(!Fixture.Allowed("json", "test.xml", 1));
            Check(!Fixture.Allowed("shell", "test.txt", 0));
            Check(!Fixture.Allowed("sha256", "a.txt", 1048577));
            Check(!Fixture.Allowed("sha256", "a.txt", -1));
            foreach (string name in new[] { null, "", "..\\a.txt", "../b.txt", "a:b.txt", "c:\\a.txt",
                "a.txt.exe", "a.txt ", "CON.txt", "lpt².log", "a.cmd", "x\n.json", "x\u202E.txt" })
                Check(!Fixture.Allowed("utf8", name, 3));

            foreach (string valid in new[] { "null", "\uFEFF{\"한글\":[123.4e-1,true,false,{},[]]}",
                "\"\\t\\\"\\\\\\u0021\"", "-0", " [1,2,3] " })
            {
                Fixture.CheckContent("json", Encoding.UTF8.GetBytes(valid));
                checks++;
            }
            foreach (string invalid in new[] { "", "undefined", "NaN", "-00", ".5", "1.", "1e+",
                "[1,]", "{a:1}", "{'a':2}", "{\"x\":}", "\"\\z\"", "\"\\u123\"", "\"\n\"",
                "/* comment */[]", "{} {}", new string('[', 200) + new string(']', 200) })
                Reject(() => Fixture.CheckContent("json", Encoding.UTF8.GetBytes(invalid)));

            Fixture.CheckContent("xml", Encoding.UTF8.GetBytes("<?xml version=\"1.0\" encoding=\"UTF-8\"?><r>한글</r>"));
            Reject(() => Fixture.CheckContent("xml", Encoding.UTF8.GetBytes("<r>")));
            Reject(() => Fixture.CheckContent("xml", Encoding.UTF8.GetBytes("<!DOCTYPE r><r/>")));
            Reject(() => Fixture.CheckContent("xml", Encoding.UTF8.GetBytes(
                "<?xml version=\"1.0\" encoding=\"utf-16\"?><r/>")));
            Reject(() => Fixture.CheckContent("utf8", new byte[] { 0xC0, 0x80 }));
            Reject(() => Fixture.CheckContent("sha256", new byte[1048577]));
            Receipt("{\"test\":true}", false, true);
            Receipt("{", false, false);
            Receipt("{}", true, false);
            Console.WriteLine("Passed {0} AirDesk fixture checks.", checks);
        }
    }
}
