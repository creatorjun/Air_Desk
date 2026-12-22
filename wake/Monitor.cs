using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;

namespace AirDesk.Wake
{
    // Run processes requests serially. Only the UI host calls Begin. AirDesk's
    // ledger serializes acceptance with concurrent clients on the same PC.
    internal sealed class Monitor
    {
        readonly AirDeskClient client = new AirDeskClient();
        readonly Action<string> log, status, review;
        readonly HashSet<string> observed = new HashSet<string>();
        readonly Queue<DateTime> recent = new Queue<DateTime>();
        readonly Dictionary<string, string> tracking = new Dictionary<string, string>();
        readonly Dictionary<string, string> expected = new Dictionary<string, string>();
        bool submitting;
        DateTime lastStart = DateTime.MinValue;

        public Monitor(Action<string> log, Action<string> status, Action<string> reviewId)
        {
            this.log = log;
            this.status = status;
            review = reviewId;
        }

        async Task<string> Online(CancellationToken ct)
        {
            var s = await client.Status(ct);
            if (s.loopback || !s.link.online)
                throw new InvalidOperationException("상대 PC와 연결될 때까지 기다립니다.");
            return s.node;
        }

        public async Task Begin(CancellationToken ct)
        {
            if (submitting || expected.Count != 0 || (DateTime.UtcNow - lastStart).TotalSeconds < 30)
            {
                log("이미 시작한 진단의 응답을 확인하세요.");
                return;
            }
            submitting = true;
            try
            {
                await Online(ct);
                var token = Guid.NewGuid().ToString("N");
                lastStart = DateTime.UtcNow;
                var sent = await client.Request(Protocol.Begin(token), ct);
                expected.Add(sent.job.id, token);
                tracking.Add(sent.job.id, token);
                log("진단 발신  " + sent.job.id);
            }
            finally { submitting = false; }
        }

        public async Task Run(CancellationToken ct)
        {
            bool wait = false;
            string lastError = null;
            while (!ct.IsCancellationRequested)
            {
                try
                {
                    string node = await Online(ct);
                    status("PC " + node.ToUpperInvariant() + "   ·   연결됨   ·   요청 대기 중");
                    await VerifyReplies(node, ct);
                    var entries = await client.Inbox(wait && tracking.Count == 0, ct);
                    wait = entries.Length == 0;
                    observed.IntersectWith(entries.Select(x => x.job.id));
                    foreach (var item in entries)
                    {
                        ct.ThrowIfCancellationRequested();
                        var job = item.job;
                        if (job.status != "pending" || job.origin == node || observed.Contains(job.id)) continue;
                        if (Testbed.IsRequest(job))
                        {
                            observed.Add(job.id);
                            try { await Testbed.Receive(client, job, node, log, ct); }
                            catch (OperationCanceledException) { throw; }
                            catch (Exception) { log("시험 상태 확인 필요  " + job.id); review(job.id); }
                            continue;
                        }
                        if (!BudgetAvailable()) {
                            status("Codex 호출 한도에 따라 대기 중");
                            continue;
                        }
                        observed.Add(job.id);
                        try { await Handle(job, node, ct); }
                        catch (OperationCanceledException) { throw; }
                        catch (Exception ex)
                        {
                            log(job.id + "   " + ex.Message);
                            review(job.id);
                        }
                    }
                    if (expected.Count > 0 && (DateTime.UtcNow - lastStart).TotalMinutes >= 15)
                    {
                        expected.Clear();
                        log("역방향 요청 대기 시간이 지났습니다. 기존 ID를 확인하세요.");
                    }
                    lastError = null;
                    // pc_wait returns immediately if any job still awaits operator review.
                    if (!wait || tracking.Count != 0) await Task.Delay(3000, ct);
                }
                catch (OperationCanceledException) { throw; }
                catch (Exception ex)
                {
                    status("연결 및 서비스 확인 중");
                    if (lastError != ex.Message) log(ex.Message);
                    lastError = ex.Message;
                }
                if (lastError != null) await Task.Delay(6000, ct);
            }
        }

        bool BudgetAvailable()
        {
            DateTime now = DateTime.UtcNow;
            while (recent.Count > 0 && now - recent.Peek() >= TimeSpan.FromHours(1)) recent.Dequeue();
            return recent.Count < 24 && recent.Count(t => now - t < TimeSpan.FromMinutes(1)) < 4;
        }

        async Task VerifyReplies(string node, CancellationToken ct)
        {
            foreach (var pair in tracking.ToArray())
            {
                var entry = await client.Job(pair.Key, ct);
                var job = entry.job;
                if (entry.delivery_error == null && (job.status == "pending" || job.status == "accepted"))
                    continue;
                bool ok = entry.delivery_error == null && job.status == "succeeded" && job.origin == node &&
                    Diagnostic.Valid(job.result, pair.Value, node == "a" ? "b" : "a");
                log((ok ? "상대 결과 검증 완료  " : "결과 확인 필요  ") + pair.Key + "  " + job.status);
                if (!ok) expected.Remove(pair.Key);
                tracking.Remove(pair.Key);
            }
        }

        async Task Handle(JobData job, string node, CancellationToken ct)
        {
            string token, parent, known;
            var age = DateTimeOffset.UtcNow.ToUnixTimeSeconds() - job.created;
            bool diagnostic = Protocol.Parse(job, out token, out parent) && age >= -300 && age <= 900;
            if (diagnostic && parent != null)
            {
                // A restart may have cleared the volatile record. Rebuild the
                // association only from an authenticated, completed local request.
                diagnostic = !expected.TryGetValue(parent, out known) || known == token;
                if (diagnostic)
                {
                    var first = await client.Job(parent, ct);
                    long elapsed = DateTimeOffset.UtcNow.ToUnixTimeSeconds() - first.job.created;
                    diagnostic = elapsed >= -300 && elapsed <= 900 && first.job.id == parent &&
                        first.job.origin == node && first.job.kind == "task" && first.job.status == "succeeded" &&
                        first.job.instruction == Protocol.Begin(token) &&
                        Diagnostic.Valid(first.job.result, token, job.origin);
                }
            }
            status("Codex 호출 중   ·   " + job.kind);
            log("수신  " + job.id);
            recent.Enqueue(DateTime.UtcNow);
            // Wake is a notification, never an authority. A paired local
            // self-check does not need an available cloud model.
            bool acknowledged = false;
            try {
                string route = await CodexRunner.Run(job.id, job.kind, diagnostic, ct);
                acknowledged = route == "AIRDESK_DIAGNOSTIC";
                log("Codex 응답  " + route);
            }
            catch (OperationCanceledException) { throw; }
            catch (Exception ex) {
                if (!diagnostic) throw;
                log("Codex 호출 실패   ·   " + ex.Message);
                log("AirDesk 내장 진단만 진행합니다.");
            }
            var current = (await client.Job(job.id, ct)).job;
            if (current.status != "pending" || current.origin != job.origin ||
                current.kind != job.kind || current.instruction != job.instruction) return;
            if (!diagnostic)
            {
                review(job.id);
                return;
            }
            if (await Online(ct) != node) throw new InvalidOperationException("PC 등록이 변경되었습니다.");
            var accepted = await client.Accept(job.id, ct);
            if (accepted.job.status != "accepted") return;
            current = (await client.Job(job.id, ct)).job;
            if (current.status != "accepted" || current.origin != job.origin ||
                current.instruction != job.instruction || current.kind != "task") return;
            if (parent != null) expected.Remove(parent);
            status("서비스 및 임시 파일 검증 중");
            string result;
            bool success;
            try
            {
                result = await Task.Run(() => Diagnostic.Perform(token, node), ct);
                result += acknowledged ? " codex=ack" : " codex=unavailable";
                success = true;
            }
            catch (OperationCanceledException) { throw; }
            catch (Exception)
            {
                result = "Local service, executable or file self-check failed.";
                success = false;
            }
            // A lost reply to a mutation is ambiguous. Never repeat a file operation
            // or send another request on an exception.
            var saved = await client.Finish(job.id, result, success, ct);
            if (!success || saved.job.status != "succeeded")
            {
                log("로컬 진단 실패  " + job.id);
                return;
            }
            log("로컬 검증 완료   ·   37바이트 읽기 일치 및 삭제   ·   " + job.id);
            for (int i = 0; saved.dirty && i < 20; i++)
            {
                await Task.Delay(400, ct);
                saved = await client.Job(job.id, ct);
            }
            if (saved.dirty || saved.delivery_error != null || saved.job.status != "succeeded")
            {
                log("상대의 결과 수신이 확인되지 않았습니다. " + job.id);
                return;
            }
            log("상대가 결과 수신을 확인했습니다.  " + job.id);
            if (parent != null) Testbed.Remember(parent, job.id);
            if (parent != null || await Online(ct) != node) return;
            var reverse = await client.Request(Protocol.Return(token, job.id), ct);
            tracking.Add(reverse.job.id, token);
            log("역방향 진단 발신  " + reverse.job.id);
        }
    }
}
