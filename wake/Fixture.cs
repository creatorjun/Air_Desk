using System;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Xml;
using AirDesk.Files;
using Microsoft.Win32.SafeHandles;

namespace AirDesk.Wake
{
    // A paired test request identifies one offer. It cannot choose a local path,
    // supply a program or retrieve any of the file's contents.
    internal static class Fixture
    {
        const int Limit = 1024 * 1024;
        const int MaxDepth = 64;
        static readonly UTF8Encoding Utf8 = new UTF8Encoding(false, true);

        internal static bool Allowed(string kind, string name, long size)
        {
            if (size < 0 || size > Limit || String.IsNullOrEmpty(name) || name.Length > 255 ||
                name[0] == ' ' || name.Contains(" .") ||
                !Regex.IsMatch(name, @"\A[\p{L}\p{N} ._+()\[\]{}@!#$%&,'=~-]+\z") ||
                Regex.IsMatch(name, @"\A(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|CLOCK\$|(?:COM|LPT)[0-9¹²³])\.",
                    RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)) return false;
            string extension = Path.GetExtension(name).ToLowerInvariant();
            if (kind == "json") return extension == ".json";
            if (kind == "xml") return extension == ".xml";
            return (kind == "utf8" || kind == "sha256") &&
                (extension == ".txt" || extension == ".csv" || extension == ".json" ||
                 extension == ".xml" || extension == ".md" || extension == ".log");
        }

        public static async Task<string> Validate(string kind, string id, string sha256, CancellationToken ct)
        {
            var list = await Client.List(ct).ConfigureAwait(false);
            // Control traffic can precede the offer on a busy connection. Only
            // repeat a read, and never wait for a different active offer to change.
            using (var wait = CancellationTokenSource.CreateLinkedTokenSource(ct))
            {
                wait.CancelAfter(2000);
                for (int attempt = 0; attempt < 4; attempt++)
                {
                    var current = list.incoming;
                    if (current != null && (current.id == id || current.state == "offered" ||
                        current.state == "transferring" || current.state == "ready")) break;
                    await Task.Delay(200, wait.Token).ConfigureAwait(false);
                    list = await Client.List(wait.Token).ConfigureAwait(false);
                }
            }
            return await Receive(kind, id, sha256, list.incoming, Client.Accept, ct).ConfigureAwait(false);
        }

        internal static async Task<string> Receive(string kind, string id, string sha256, Item offer,
            Func<Item, string, CancellationToken, Task<Item>> accept, CancellationToken ct)
        {
            Guid transfer;
            if (!Guid.TryParseExact(id, "D", out transfer) || transfer == Guid.Empty ||
                id != transfer.ToString("D") || sha256 == null || !Regex.IsMatch(sha256, @"\A[0-9a-f]{64}\z") ||
                offer == null || offer.state != "offered" || offer.id != id || offer.sha256 != sha256 ||
                !Allowed(kind, offer.name, offer.size))
                throw new InvalidDataException("No matching test data offer.");
            ct.ThrowIfCancellationRequested();
            string parent = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (String.IsNullOrEmpty(parent) || !Regex.IsMatch(parent, @"\A[A-Za-z]:\\") ||
                new DriveInfo(parent).DriveType != DriveType.Fixed)
                throw new IOException("Local test storage required.");
            for (var p = new DirectoryInfo(parent); p != null; p = p.Parent)
                if ((p.Attributes & FileAttributes.ReparsePoint) != 0) throw new IOException("Linked path.");

            string work = Path.Combine(parent, "AirDesk-Test-" + Guid.NewGuid().ToString("N"));
            string folder = Path.Combine(work, "AirDesk-" + id);
            string path = Path.Combine(folder, offer.name);
            if (path.Length >= 260 || !CreateDirectory(work, IntPtr.Zero))
                throw new IOException("Cannot create temporary test folder.");
            byte[] data = null;
            try
            {
                using (var root = Pin(work))
                {
                    try
                    {
                        var saved = await accept(offer, work, ct).ConfigureAwait(false);
                        if (saved == null || saved.state != "saved" || saved.id != id ||
                            saved.sha256 != sha256 || saved.size != offer.size ||
                            !String.Equals(saved.path, path, StringComparison.OrdinalIgnoreCase))
                            throw new InvalidDataException("Unexpected test receipt.");
                    }
                    finally
                    {
                        // Publication may have succeeded even when its ACK was lost.
                        if (Directory.Exists(folder))
                        {
                            using (var child = Pin(folder))
                                if (File.Exists(path)) data = ReadAndRemove(path, offer.size, sha256);
                            Directory.Delete(folder, false);
                        }
                    }
                }
            }
            finally { Directory.Delete(work, false); }
            if (data == null || Directory.Exists(work)) throw new IOException("Test cleanup failed.");
            ct.ThrowIfCancellationRequested();
            CheckContent(kind, data);
            return "kind=" + kind + " bytes=" + data.Length.ToString(CultureInfo.InvariantCulture) +
                   " sha256=" + sha256 + " deleted=true";
        }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
        static extern bool CreateDirectory(string path, IntPtr security);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
        static extern SafeFileHandle CreateFile(string path, uint access, uint share, IntPtr security,
            uint creation, uint flags, IntPtr template);
        [DllImport("kernel32.dll")]
        static extern bool SetFileInformationByHandle(SafeFileHandle file, int infoClass, ref byte data, uint size);

        static SafeFileHandle Pin(string directory)
        {
            // OPEN_REPARSE_POINT | BACKUP_SEMANTICS. Withhold delete sharing.
            var handle = CreateFile(directory, 0x80, 3, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
            try
            {
                if (handle.IsInvalid || (File.GetAttributes(directory) & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("Invalid temporary test folder.");
                return handle;
            }
            catch { handle.Dispose(); throw; }
        }

        static byte[] ReadAndRemove(string path, long size, string expected)
        {
            // Mark the exact handle we verified for deletion, never a second open by name.
            using (var handle = CreateFile(path, 0x80010000, 0, IntPtr.Zero, 3, 0x00200000, IntPtr.Zero))
            {
                if (handle.IsInvalid || (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("Invalid test file.");
                using (var stream = new FileStream(handle, FileAccess.Read))
                using (var hash = SHA256.Create())
                {
                    if (stream.Length != size || size > Limit) throw new InvalidDataException("Unexpected size.");
                    byte[] data = new byte[(int)size];
                    for (int p = 0; p < data.Length;)
                    {
                        int n = stream.Read(data, p, data.Length - p);
                        if (n == 0) throw new EndOfStreamException();
                        p += n;
                    }
                    if (BitConverter.ToString(hash.ComputeHash(data)).Replace("-", "").ToLowerInvariant() != expected)
                        throw new InvalidDataException("Unexpected SHA-256.");
                    byte delete = 1;
                    if (!SetFileInformationByHandle(handle, 4, ref delete, 1))
                        throw new IOException("Cannot remove test file.");
                    return data;
                }
            }
        }

        internal static void CheckContent(string kind, byte[] data)
        {
            if (data == null || data.Length > Limit) throw new InvalidDataException("Invalid data length.");
            if (kind == "sha256") return;
            string text;
            try { text = Utf8.GetString(data); }
            catch (DecoderFallbackException) { throw new InvalidDataException("Invalid UTF-8."); }
            if (text.Length > 0 && text[0] == '\uFEFF') text = text.Substring(1);
            if (kind == "utf8") return;
            if (kind == "json") { new JsonSyntax(text).Check(); return; }
            if (kind != "xml") throw new InvalidDataException("Unknown check.");
            var settings = new XmlReaderSettings {
                DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null, MaxCharactersInDocument = Limit
            };
            try
            {
                using (var reader = XmlReader.Create(new StringReader(text), settings))
                    while (reader.Read())
                    {
                        string encoding = reader.NodeType == XmlNodeType.XmlDeclaration ? reader["encoding"] : null;
                        if (reader.Depth > MaxDepth || (encoding != null &&
                            !String.Equals(encoding, "utf-8", StringComparison.OrdinalIgnoreCase)))
                            throw new InvalidDataException("Unsupported XML depth or encoding.");
                    }
            }
            catch (XmlException) { throw new InvalidDataException("Invalid XML."); }
        }

        // Validate grammar only. Framework object deserializers may accept JS
        // extensions, interpret type names or materialize unbounded object trees.
        sealed class JsonSyntax
        {
            readonly string text;
            int pos;
            public JsonSyntax(string text) { this.text = text; }
            static void Need(bool valid) { if (!valid) throw new InvalidDataException("Invalid JSON."); }
            bool Eat(char c)
            {
                if (pos == text.Length || text[pos] != c) return false;
                pos++;
                return true;
            }
            void Space() { while (pos < text.Length && " \n\r\t".IndexOf(text[pos]) >= 0) pos++; }
            public void Check() { Value(0); Space(); Need(pos == text.Length); }
            void Quoted()
            {
                Need(Eat('"'));
                while (!Eat('"'))
                {
                    Need(pos < text.Length && text[pos] >= ' ');
                    if (!Eat('\\')) { pos++; continue; }
                    if (Eat('u'))
                    {
                        for (int i = 0; i < 4; i++) Need(pos < text.Length && Uri.IsHexDigit(text[pos++]));
                    }
                    else Need(pos < text.Length && "\"\\/bfnrt".IndexOf(text[pos++]) >= 0);
                }
            }
            void Digits()
            {
                int start = pos;
                while (pos < text.Length && text[pos] >= '0' && text[pos] <= '9') pos++;
                Need(start != pos);
            }
            void Value(int depth)
            {
                Space();
                Need(depth <= MaxDepth && pos < text.Length);
                char c = text[pos];
                if (c == '"') { Quoted(); return; }
                if (Eat('{') || Eat('['))
                {
                    char end = c == '{' ? '}' : ']';
                    Space();
                    if (Eat(end)) return;
                    do
                    {
                        if (c == '{') { Space(); Quoted(); Space(); Need(Eat(':')); }
                        Value(depth + 1);
                        Space();
                    } while (Eat(','));
                    Need(Eat(end));
                    return;
                }
                if (c == 't' || c == 'f' || c == 'n')
                {
                    foreach (char ch in c == 't' ? "true" : c == 'f' ? "false" : "null") Need(Eat(ch));
                    return;
                }
                Eat('-');
                if (!Eat('0')) Digits();
                if (Eat('.')) Digits();
                if (Eat('e') || Eat('E')) { if (!Eat('-')) Eat('+'); Digits(); }
            }
        }
    }
}
