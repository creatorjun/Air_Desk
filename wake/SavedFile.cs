using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using Microsoft.Win32.SafeHandles;

namespace AirDesk.Wake
{
    // Local CLI only. No peer request can supply a path or launch an application.
    internal static class SavedFile
    {
        const int MaxText = 64 * 1024, MaxFile = 32 * 1024 * 1024;
        const uint OpenReparsePoint = 0x00200000, BackupSemantics = 0x02000000;
        const uint GenericRead = 0x80000000, ReadAttributes = 0x80;
        const string InvalidPath = "AirDesk 수신 폴더에 저장된 일반 로컬 파일의 전체 경로를 확인하세요.";
        const string Unavailable = "파일을 확인할 수 없습니다. 경로, 권한, 사용 중인 프로그램을 확인하세요.";
        static readonly UTF8Encoding Utf8 = new UTF8Encoding(false, true);
        static readonly Regex Device = new Regex(
            @"\A(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|CLOCK\$|(?:COM|LPT)[0-9¹²³])\z",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

        [StructLayout(LayoutKind.Sequential)]
        struct AttributeTagInfo { public FileAttributes Attributes; public uint Tag; }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
        static extern SafeFileHandle CreateFile(string name, uint access, FileShare share,
            IntPtr security, uint creation, uint flags, IntPtr template);

        [DllImport("kernel32.dll")]
        static extern bool GetFileInformationByHandleEx(SafeFileHandle file, int infoClass,
            out AttributeTagInfo attributes, uint size);

        static bool UnsafeCharacters(string value, bool text)
        {
            for (int i = 0; i < value.Length; i++) {
                if (text && (value[i] == '\r' || value[i] == '\n' || value[i] == '\t')) continue;
                UnicodeCategory category = CharUnicodeInfo.GetUnicodeCategory(value, i);
                if (category == UnicodeCategory.Control || category == UnicodeCategory.Format ||
                    category == UnicodeCategory.Surrogate || category == UnicodeCategory.LineSeparator ||
                    category == UnicodeCategory.ParagraphSeparator) return true;
                if (Char.IsHighSurrogate(value[i])) i++;
            }
            return false;
        }

        static string[] Components(string path)
        {
            if (String.IsNullOrEmpty(path) || !Regex.IsMatch(path, @"\A[A-Za-z]:\\") ||
                UnsafeCharacters(path, false)) throw new InvalidDataException(InvalidPath);
            string[] names = path.Substring(3).Split('\\');
            if (names.Length < 2 || !Regex.IsMatch(names[names.Length - 2],
                @"\AAirDesk-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\z"))
                throw new InvalidDataException(InvalidPath);
            char[] invalid = Path.GetInvalidFileNameChars();
            foreach (string name in names) {
                if (name.Length == 0 || name.Length > 255 || name.IndexOfAny(invalid) >= 0 ||
                    name.EndsWith(".", StringComparison.Ordinal) || name.EndsWith(" ", StringComparison.Ordinal) ||
                    Device.IsMatch(name.Split('.')[0].TrimEnd())) throw new InvalidDataException(InvalidPath);
            }
            DriveType type = new DriveInfo(path.Substring(0, 3)).DriveType;
            if ((type != DriveType.Fixed && type != DriveType.Removable && type != DriveType.Ram) ||
                Path.GetFullPath(path) != path) throw new InvalidDataException(InvalidPath);
            return names;
        }

        // Inspect the actual open handle. Pin ancestors against renaming and
        // reject junctions or symbolic links before opening the next segment.
        static SafeFileHandle Pin(string path, bool directory)
        {
            var handle = CreateFile(path, directory ? ReadAttributes : GenericRead,
                directory ? FileShare.ReadWrite : FileShare.Read, IntPtr.Zero, 3,
                OpenReparsePoint | (directory ? BackupSemantics : 0U), IntPtr.Zero);
            AttributeTagInfo info;
            if (handle.IsInvalid || !GetFileInformationByHandleEx(handle, 9, out info, 8) ||
                (info.Attributes & FileAttributes.ReparsePoint) != 0 ||
                ((info.Attributes & FileAttributes.Directory) != 0) != directory) {
                handle.Dispose();
                throw new InvalidDataException(Unavailable);
            }
            return handle;
        }

        static string Inspect(string action, string path, string expected, FileStream input)
        {
            bool asText = action == "read" || action == "open-text";
            if (input.Length > MaxFile || (asText && input.Length > MaxText))
                throw new InvalidDataException("검증은 32 MiB, 텍스트 읽기와 열기는 64 KiB까지 지원합니다.");
            // Decode exactly the bytes that were hashed, even if an older
            // memory mapping still has write access to the file.
            byte[] data = null;
            if (asText) {
                using (var reader = new BinaryReader(input, Utf8, true))
                    data = reader.ReadBytes((int)input.Length);
                if (data.Length != input.Length) throw new InvalidDataException(Unavailable);
            }
            string hash;
            using (var algorithm = SHA256.Create()) {
                var digest = data == null ? algorithm.ComputeHash(input) : algorithm.ComputeHash(data);
                hash = BitConverter.ToString(digest).Replace("-", "").ToLowerInvariant();
            }
            if (!String.Equals(expected, hash, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException("저장된 파일이 지정한 SHA-256과 다릅니다.");
            string receipt = " bytes=" + input.Length.ToString(CultureInfo.InvariantCulture) + " sha256=" + hash;
            if (action == "verify") return "verified=true" + receipt;

            string ext = Path.GetExtension(path).ToLowerInvariant();
            if (action == "open-approved") {
                // Only a local user can provision a digest. Neither the peer
                // nor the transfer protocol writes to the approval directory.
                if (ext != ".exe" || !Environment.UserInteractive) throw new InvalidDataException(InvalidPath);
                string approval = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                                               @".codex\air-desk-approved.sha256");
                SkillInstall.CheckPath(approval);
                using (var policy = File.OpenRead(approval))
                using (var reader = new StreamReader(policy, Utf8)) {
                    if (policy.Length > 4096 || !Array.Exists(reader.ReadToEnd().Split('\n'),
                        line => String.Equals(line.TrimEnd('\r'), hash, StringComparison.OrdinalIgnoreCase)))
                        throw new InvalidDataException("이 PC에 사전 등록된 SHA-256이 없습니다.");
                }
                using (var zone = Pin(path + ":Zone.Identifier", false))
                using (var stream = new FileStream(zone, FileAccess.Read))
                using (var reader = new StreamReader(stream, Utf8)) {
                    if (stream.Length > 512 || reader.ReadToEnd() != "[ZoneTransfer]\r\nZoneId=3\r\n")
                        throw new InvalidDataException("Windows 다운로드 표식을 확인하세요.");
                    var open = new ProcessStartInfo(path) { UseShellExecute = true, Verb = "open",
                                                            WorkingDirectory = Environment.SystemDirectory };
                    using (var launched = Process.Start(open)) {
                        if (launched == null) throw new InvalidDataException("실행 요청을 확인하지 못했습니다.");
                    }
                }
                return "requested=true" + receipt;
            }
            if (ext != ".txt" && ext != ".md" && ext != ".log" && ext != ".csv" &&
                ext != ".json" && ext != ".xml") throw new InvalidDataException("지원하지 않는 텍스트 형식입니다.");
            string text = Utf8.GetString(data);
            if (text.Length > 0 && text[0] == '\ufeff') text = text.Substring(1);
            if (UnsafeCharacters(text, true)) throw new InvalidDataException("텍스트에 허용되지 않는 제어 문자가 있습니다.");
            if (action == "read") return text;

            if (!Environment.UserInteractive || !Environment.Is64BitProcess)
                throw new InvalidDataException("로그인한 사용자의 64비트 Windows 세션에서 실행하세요.");
            var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "notepad.exe"),
                "\"" + path + "\"") { UseShellExecute = false, WorkingDirectory = Environment.SystemDirectory };
            using (var launched = Process.Start(start)) {
                if (launched == null) throw new InvalidDataException("메모장을 시작할 수 없습니다.");
            }
            return "requested=true" + receipt;
        }

        public static string Use(string action, string absolutePath, string sha256)
        {
            if (action != "verify" && action != "read" && action != "open-text" && action != "open-approved")
                throw new ArgumentException("지원하지 않는 파일 작업입니다.");
            if (sha256 == null || !Regex.IsMatch(sha256, @"\A[0-9a-fA-F]{64}\z"))
                throw new ArgumentException("SHA-256은 64자리 16진수여야 합니다.");
            var parents = new Stack<SafeFileHandle>();
            try {
                string[] names = Components(absolutePath);
                string directory = absolutePath.Substring(0, 3);
                for (int i = 0; i < names.Length - 1; i++) {
                    directory = Path.Combine(directory, names[i]);
                    parents.Push(Pin(directory, true));
                }
                using (var handle = Pin(absolutePath, false))
                using (var input = new FileStream(handle, FileAccess.Read))
                    return Inspect(action, absolutePath, sha256, input);
            }
            catch (DecoderFallbackException) { throw new InvalidDataException("UTF-8 텍스트가 아닙니다."); }
            catch (ArgumentException) { throw new InvalidDataException(InvalidPath); }
            catch (UnauthorizedAccessException) { throw new InvalidDataException(Unavailable); }
            catch (IOException) { throw new InvalidDataException(Unavailable); }
            catch (Win32Exception) { throw new InvalidDataException("Windows 열기 요청이 취소되거나 거부됐습니다."); }
            finally { while (parents.Count != 0) parents.Pop().Dispose(); }
        }
    }
}
