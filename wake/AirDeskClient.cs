using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace AirDesk.Wake
{
    internal sealed class NodeStatus
    {
        public string node { get; set; }
        public string peer_ip { get; set; }
        public bool loopback { get; set; }
        public Link link { get; set; }
        public int unsent { get; set; }
    }

    internal sealed class Link
    {
        public bool online { get; set; }
        public bool files { get; set; }
        public long? last_seen { get; set; }
    }

    internal sealed class Entry
    {
        public JobData job { get; set; }
        public bool dirty { get; set; }
        public string delivery_error { get; set; }
    }

    internal sealed class JobData
    {
        public string id { get; set; }
        public string origin { get; set; }
        public string kind { get; set; }
        public string instruction { get; set; }
        public string status { get; set; }
        public string result { get; set; }
        public long created { get; set; }
    }

    // The installed CLI owns service PID checks, pipe authorization and policy.
    // Never put task or result text on a process command line or retry a mutation.
    internal sealed class AirDeskClient
    {
        const string Protocol = "2025-11-25";
        static readonly UTF8Encoding Utf8 = new UTF8Encoding(false, true);

        sealed class InboxData { public JobData[] jobs { get; set; } }
        sealed class Message { public string message { get; set; } }
        sealed class TextItem
        {
            public string type { get; set; }
            public string text { get; set; }
        }
        sealed class Result
        {
            public string protocolVersion { get; set; }
            public TextItem[] content { get; set; }
            public bool? isError { get; set; }
        }
        sealed class Reply
        {
            public string jsonrpc { get; set; }
            public int id { get; set; }
            public Message error { get; set; }
            public Result result { get; set; }
        }

        public async Task<NodeStatus> Status(CancellationToken ct)
        {
            var value = await Call<NodeStatus>("pc_status", new object(), ct).ConfigureAwait(false);
            if (value.link == null || (value.node != "a" && value.node != "b"))
                throw new InvalidDataException("AirDesk 상태 응답이 올바르지 않습니다.");
            return value;
        }

        public async Task<Entry[]> Inbox(bool wait, CancellationToken ct)
        {
            var data = await Call<InboxData>(wait ? "pc_wait" : "pc_inbox", new object(), ct).ConfigureAwait(false);
            if (data.jobs == null || data.jobs.Any(j => j == null || String.IsNullOrEmpty(j.id)))
                throw new InvalidDataException("AirDesk 수신함 응답이 올바르지 않습니다.");
            // The inbox contains bare jobs. Use Job(id) for delivery metadata.
            return data.jobs.Select(j => new Entry { job = j }).ToArray();
        }

        public Task<Entry> Job(string id, CancellationToken ct)
        {
            return Call<Entry>("pc_job", new { id }, ct);
        }

        public Task<Entry> Accept(string id, CancellationToken ct)
        {
            return Call<Entry>("pc_decide", new { id, accept = true }, ct);
        }

        public Task<Entry> Finish(string id, string result, bool success, CancellationToken ct)
        {
            return Call<Entry>("pc_finish", new { id, result, success }, ct);
        }

        public Task<Entry> Request(string instruction, CancellationToken ct)
        {
            return Call<Entry>("pc_request", new { kind = "task", instruction }, ct);
        }

        public Task<Entry> Cancel(string id, CancellationToken ct)
        {
            return Call<Entry>("pc_cancel", new { id }, ct);
        }

        static Task<T> Call<T>(string name, object args, CancellationToken ct) where T : class
        {
            // Process.Start and WaitForExit must never occupy the WinForms thread.
            return Task.Run(() => Run<T>(name, args, ct), ct);
        }

        static void Stop(Process child)
        {
            try { if (!child.HasExited) child.Kill(); }
            catch (InvalidOperationException) { }
            catch (Win32Exception) { }
        }

        static async Task<T> Run<T>(string name, object args, CancellationToken ct) where T : class
        {
            string exe = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                                      @"AirDesk\air-desk.exe");
            if (!File.Exists(exe)) throw new FileNotFoundException("AirDesk 설치와 사용자 권한을 확인하세요.", exe);
            var start = new ProcessStartInfo(exe, "mcp") {
                UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = Path.GetDirectoryName(exe),
                RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
                StandardOutputEncoding = Utf8
            };
            start.EnvironmentVariables["ProgramData"] =
                Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);
            using (var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct))
            using (var child = new Process { StartInfo = start })
            {
                // The service has an 8 s IPC deadline, increased to 28 s for pc_wait.
                timeout.CancelAfter(name == "pc_wait" ? 35000 : 15000);
                ct.ThrowIfCancellationRequested();
                if (!child.Start()) throw new IOException("AirDesk MCP를 시작하지 못했습니다.");
                using (timeout.Token.Register(() => Stop(child)))
                {
                    try
                    {
                        // Drain diagnostics concurrently. They may contain private details.
                        var errors = child.StandardError.BaseStream.CopyToAsync(Stream.Null);
                        var value = await Exchange<T>(child, name, args, timeout.Token).ConfigureAwait(false);
                        await errors.ConfigureAwait(false);
                        if (!child.WaitForExit(2000) || child.ExitCode != 0)
                            throw new IOException("AirDesk MCP가 정상 종료되지 않았습니다.");
                        timeout.Token.ThrowIfCancellationRequested();
                        return value;
                    }
                    catch (Exception ex)
                    {
                        ct.ThrowIfCancellationRequested();
                        if (timeout.IsCancellationRequested)
                            throw new TimeoutException("AirDesk 응답 시간이 초과됐습니다. 다시 요청하기 전에 작업 상태를 확인하세요.", ex);
                        throw;
                    }
                    finally
                    {
                        if (!child.HasExited) { Stop(child); child.WaitForExit(1000); }
                    }
                }
            }
        }

        static async Task<Result> Read(StreamReader output, JavaScriptSerializer json, int id)
        {
            string line = await output.ReadLineAsync().ConfigureAwait(false);
            if (line == null) throw new EndOfStreamException("AirDesk MCP 응답이 중단됐습니다.");
            var reply = json.Deserialize<Reply>(line);
            if (reply == null || reply.jsonrpc != "2.0" || reply.id != id)
                throw new InvalidDataException("AirDesk MCP 응답 ID가 일치하지 않습니다.");
            if (reply.error != null) throw new IOException("AirDesk MCP: " + reply.error.message);
            if (reply.result == null) throw new InvalidDataException("AirDesk MCP 결과가 없습니다.");
            return reply.result;
        }

        static async Task<T> Exchange<T>(Process child, string name, object args, CancellationToken ct) where T : class
        {
            // Allow for escaped JSON inside the MCP text result (3 MiB local IPC limit).
            var json = new JavaScriptSerializer { MaxJsonLength = 8 * 1024 * 1024, RecursionLimit = 24 };
            var output = child.StandardOutput;
            using (var input = child.StandardInput.BaseStream)
            {
                var init = new { jsonrpc = "2.0", id = 1, method = "initialize",
                    @params = new { protocolVersion = Protocol, capabilities = new object(),
                                    clientInfo = new { name = "air-desk-wake", version = "1" } } };
                byte[] first = Utf8.GetBytes(json.Serialize(init) + "\n");
                await input.WriteAsync(first, 0, first.Length, ct).ConfigureAwait(false);
                await input.FlushAsync(ct).ConfigureAwait(false);
                var hello = await Read(output, json, 1).ConfigureAwait(false);
                if (hello.protocolVersion != Protocol) throw new InvalidDataException("호환되지 않는 AirDesk MCP 버전입니다.");
                var ready = new { jsonrpc = "2.0", method = "notifications/initialized" };
                var call = new { jsonrpc = "2.0", id = 2, method = "tools/call",
                                 @params = new { name, arguments = args } };
                byte[] request = Utf8.GetBytes(json.Serialize(ready) + "\n" + json.Serialize(call) + "\n");
                await input.WriteAsync(request, 0, request.Length, ct).ConfigureAwait(false);
                await input.FlushAsync(ct).ConfigureAwait(false);
            } // EOF lets the CLI drain this call and exit.
            var result = await Read(output, json, 2).ConfigureAwait(false);
            if (result.isError == null || result.content == null || result.content.Length != 1 ||
                result.content[0] == null || result.content[0].type != "text" || result.content[0].text == null)
                throw new InvalidDataException("AirDesk MCP 결과 형식이 올바르지 않습니다.");
            string text = result.content[0].text;
            if (result.isError.Value) throw new IOException("AirDesk " + name + ": " + text);
            T value = json.Deserialize<T>(text);
            var entry = value as Entry;
            if (value == null || (entry != null && (entry.job == null || String.IsNullOrEmpty(entry.job.id))))
                throw new InvalidDataException("AirDesk 작업 응답이 올바르지 않습니다.");
            return value;
        }
    }
}
