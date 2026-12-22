using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace AirDesk.Files
{
    internal sealed class Window : AirDeskForm
    {
        const long MaxBytes = 32L * 1024 * 1024;
        static readonly Color Ink = Color.FromArgb(24, 42, 68);
        static readonly Color Muted = Color.FromArgb(78, 96, 119);
        static readonly Color Blue = Color.FromArgb(29, 83, 192);
        static readonly Color Teal = Color.FromArgb(0, 112, 98);
        static readonly Color Alert = Color.FromArgb(159, 63, 26);
        static readonly Color Canvas = Color.FromArgb(241, 245, 250);

        readonly CancellationTokenSource stop = new CancellationTokenSource();
        readonly System.Windows.Forms.Timer timer = new System.Windows.Forms.Timer();
        readonly Queue<string> entries = new Queue<string>();
        readonly Transfer inbox = new Transfer(true), outbox = new Transfer(false);
        readonly Button send, refresh, reveal, open;
        readonly Label sync, lastFile;
        readonly TextBox path, history;
        Item saved, accepting;
        bool online, polling, sending, dialog;
        int revision;
        string lastError;

        public Window()
        {
            SuspendLayout();
            Text = "AirDesk Files  ·  양방향 파일 전송";
            AutoScaleDimensions = new SizeF(96, 96);
            AutoScaleMode = AutoScaleMode.Dpi;
            StartPosition = FormStartPosition.CenterScreen;
            Font = FontOf(10);
            BackColor = Canvas;
            ForeColor = Ink;
            MinimumSize = new Size(740, 586);
            ClientSize = new Size(836, 650);

            var page = Grid(new[] { 0 }, 76, 0);
            var header = Grid(new[] { 0, 150 }, 0);
            header.Padding = new Padding(24, 9, 24, 9);
            header.BackColor = Color.White;
            var heading = Grid(new[] { 0 }, 34, 0);
            heading.Controls.Add(Title("AirDesk Files", 17, Ink, true), 0, 0);
            heading.Controls.Add(Title("양방향 파일 전송   ·   방향별 한 건씩   ·   파일당 최대 32 MiB", 9.5F, Muted), 0, 1);
            header.Controls.Add(heading, 0, 0);
            send = Action("파일 보내기…", 142, true);
            send.Click += SendFile;
            header.Controls.Add(send, 1, 0);
            page.Controls.Add(header, 0, 0);

            var body = Grid(new[] { 0 }, 154, 154, 80, 44, 0, 30);
            body.Padding = new Padding(20, 13, 20, 4);
            body.Controls.Add(inbox.Panel, 0, 0);
            body.Controls.Add(outbox.Panel, 0, 1);
            inbox.Allow.Click += AcceptFile;
            inbox.Stop.Click += async delegate { await StopTransfer(inbox); };
            outbox.Stop.Click += async delegate { await StopTransfer(outbox); };

            var recent = Grid(new[] { 0, 138, 124 }, 0);
            recent.BackColor = Color.White;
            recent.Padding = new Padding(16, 9, 16, 9);
            var destination = Grid(new[] { 0 }, 30, 0);
            lastFile = Title("마지막으로 저장한 파일", 10, Ink, true);
            destination.Controls.Add(lastFile, 0, 0);
            path = Field("저장한 파일 경로", false);
            path.Text = "이 창에서 직접 저장한 파일이 여기에 표시됩니다.";
            destination.Controls.Add(path, 0, 1);
            recent.Controls.Add(destination, 0, 0);
            reveal = Action("폴더에서 보기", 128, false);
            open = Action("열기 / 실행", 114, false);
            reveal.Click += delegate { UseSaved(false); };
            open.Click += delegate { UseSaved(true); };
            recent.Controls.Add(reveal, 1, 0);
            recent.Controls.Add(open, 2, 0);
            body.Controls.Add(recent, 0, 2);

            var activity = Grid(new[] { 122, 0, 110 }, 0);
            activity.Controls.Add(Title("최근 기록", 11, Ink, true), 0, 0);
            sync = Title("전송 상태 확인 중", 9, Muted);
            sync.TextAlign = ContentAlignment.MiddleRight;
            activity.Controls.Add(sync, 1, 0);
            refresh = Action("새로 고침", 98, false);
            refresh.Height = 30;
            refresh.Click += async delegate { await Poll(); };
            activity.Controls.Add(refresh, 2, 0);
            body.Controls.Add(activity, 0, 3);
            var logBox = new Panel {
                BackColor = Color.White, Dock = DockStyle.Fill,
                Padding = new Padding(14, 9, 5, 9), Margin = Padding.Empty
            };
            history = new TextBox {
                AccessibleName = "최근 기록", Multiline = true, ReadOnly = true,
                BackColor = Color.White, ForeColor = Ink, BorderStyle = BorderStyle.None,
                Dock = DockStyle.Fill, ScrollBars = ScrollBars.Vertical, Font = FontOf(9.5F)
            };
            logBox.Controls.Add(history);
            body.Controls.Add(logBox, 0, 4);
            body.Controls.Add(Title("저장 전에 파일 이름과 SHA-256을 대조하세요. 출처를 신뢰하는 파일만 열어 주세요.", 9, Muted), 0, 5);
            page.Controls.Add(body, 0, 1);
            Controls.Add(page);
            timer.Tick += async delegate { await Poll(); };
            Shown += async delegate { await Poll(); };
            Render();
            ResumeLayout(true);
        }

        static Font FontOf(float points, bool bold = false)
        {
            return new Font("Malgun Gothic", points, bold ? FontStyle.Bold : FontStyle.Regular);
        }

        static TableLayoutPanel Grid(int[] columns, params int[] rows)
        {
            var grid = new TableLayoutPanel {
                Dock = DockStyle.Fill, Margin = Padding.Empty,
                ColumnCount = columns.Length, RowCount = rows.Length
            };
            foreach (int width in columns)
                grid.ColumnStyles.Add(width == 0 ? new ColumnStyle(SizeType.Percent, 100) :
                    new ColumnStyle(SizeType.Absolute, width));
            foreach (int height in rows)
                grid.RowStyles.Add(height == 0 ? new RowStyle(SizeType.Percent, 100) :
                    new RowStyle(SizeType.Absolute, height));
            return grid;
        }

        static Label Title(string text, float points, Color color, bool bold = false)
        {
            return new Label {
                Text = text, Font = FontOf(points, bold), ForeColor = color,
                Dock = DockStyle.Fill, Margin = Padding.Empty,
                TextAlign = ContentAlignment.MiddleLeft, AutoEllipsis = true, UseMnemonic = false
            };
        }

        static TextBox Field(string name, bool digest)
        {
            return new TextBox {
                AccessibleName = name, ReadOnly = true, BorderStyle = BorderStyle.None,
                BackColor = Color.White, ForeColor = digest ? Muted : Ink,
                Font = digest ? new Font("Consolas", 10F) : FontOf(10),
                Anchor = AnchorStyles.Left | AnchorStyles.Right, Margin = Padding.Empty
            };
        }

        static Button Action(string text, int width, bool primary)
        {
            var button = new Button {
                Text = text, Size = new Size(width, 36), Anchor = AnchorStyles.Right,
                Font = FontOf(9.5F, true), Margin = Padding.Empty, Cursor = Cursors.Hand,
                FlatStyle = FlatStyle.Flat, UseVisualStyleBackColor = false,
                BackColor = primary ? Blue : Color.White, ForeColor = primary ? Color.White : Blue
            };
            button.FlatAppearance.BorderSize = primary ? 0 : 1;
            button.FlatAppearance.BorderColor = Color.FromArgb(179, 197, 221);
            button.FlatAppearance.MouseOverBackColor = primary ? Color.FromArgb(20, 65, 157) : Canvas;
            if (primary) button.EnabledChanged += delegate {
                button.BackColor = button.Enabled ? Blue : Color.FromArgb(227, 233, 243);
            };
            return button;
        }

        static bool IsInProgress(Item item)
        {
            return item != null && (item.state == "loading" || item.state == "offered" ||
                item.state == "transferring" || item.state == "ready");
        }

        static string StateName(string state)
        {
            switch (state) {
                case "loading": return "파일 준비 중";
                case "offered": return "저장 허용 대기";
                case "transferring": return "전송 중";
                case "ready": return "저장 준비 완료";
                case "saved": return "저장 완료";
                case "declined": return "거절됨";
                case "cancelled": return "취소됨";
                case "failed": return "전송 실패";
                default: return "확인 필요";
            }
        }

        static string SizeText(long size)
        {
            string bytes = size.ToString("N0") + " 바이트";
            return size < 1048576 ? bytes : (size / 1048576.0).ToString("0.##") + " MiB  ·  " + bytes;
        }

        sealed class Transfer
        {
            public readonly TableLayoutPanel Panel;
            public readonly Button Allow, Stop;
            public readonly bool Incoming;
            public Item Current;
            public bool Stopping;
            readonly Label state, size, hint;
            readonly TextBox name, digest;

            public Transfer(bool incoming)
            {
                Incoming = incoming;
                string direction = incoming ? "받는 파일" : "보내는 파일";
                Panel = Grid(new[] { 0 }, 28, 28, 24, 0);
                Panel.Margin = new Padding(0, 0, 0, 10);
                Panel.Padding = new Padding(16, 9, 16, 9);
                Panel.BackColor = Color.White;
                var top = Grid(new[] { 0, 185 }, 0);
                top.Controls.Add(Title(direction, 11, Ink, true), 0, 0);
                state = Title("", 10, Muted, true);
                state.TextAlign = ContentAlignment.MiddleRight;
                top.Controls.Add(state, 1, 0);
                Panel.Controls.Add(top, 0, 0);
                var file = Grid(new[] { 0, 242 }, 0);
                name = Field(direction + " 이름", false);
                size = Title("", 9.5F, Muted);
                size.TextAlign = ContentAlignment.MiddleRight;
                file.Controls.Add(name, 0, 0);
                file.Controls.Add(size, 1, 0);
                Panel.Controls.Add(file, 0, 1);
                var hash = Grid(new[] { 82, 0 }, 0);
                hash.Controls.Add(Title("SHA-256", 9, Muted, true), 0, 0);
                digest = Field(direction + " SHA-256", true);
                hash.Controls.Add(digest, 1, 0);
                Panel.Controls.Add(hash, 0, 2);
                var actions = Grid(incoming ? new[] { 0, 106, 122 } : new[] { 0, 106 }, 0);
                hint = Title("", 9, Muted);
                actions.Controls.Add(hint, 0, 0);
                Stop = Action(incoming ? "거절" : "전송 취소", 98, false);
                actions.Controls.Add(Stop, 1, 0);
                if (incoming) {
                    Allow = Action("저장 허용…", 114, true);
                    actions.Controls.Add(Allow, 2, 0);
                }
                Panel.Controls.Add(actions, 0, 3);
            }

            public void Render(bool available, bool busy)
            {
                var item = Current;
                string phase = item == null ? null : item.state;
                bool offered = phase == "offered";
                bool moving = phase == "transferring" || phase == "ready";
                state.Text = Stopping ? "처리 중" : busy ? (Incoming ? "수신 및 검증 중" : "발신 준비 중") :
                    item == null ? "대기" : StateName(phase);
                state.ForeColor = phase == "failed" ? Alert : busy || IsInProgress(item) ? Blue :
                    phase == "saved" ? Teal : Muted;
                name.Text = item != null ? item.name :
                    Incoming ? "상대 PC가 파일을 보내면 여기에 표시됩니다." : "선택한 파일이 없습니다.";
                size.Text = item == null ? "" : SizeText(item.size);
                digest.Text = item == null || String.IsNullOrEmpty(item.sha256) ? "—" : item.sha256;
                if (Incoming) {
                    Allow.Text = phase == "ready" && !busy ? "다시 저장…" : "저장 허용…";
                    Allow.Enabled = available && (offered || phase == "ready") && !busy && !Stopping;
                    Stop.Text = moving || busy ? "수신 취소" : "거절";
                    Stop.Enabled = available && !Stopping && (moving || (offered && !busy));
                    hint.Text = busy ? "저장이 끝날 때까지 이 창을 열어 두세요." :
                        phase == "ready" ? "수신이 끝났습니다. 다시 저장을 눌러 폴더를 선택하세요." :
                        moving ? "전송이 끝나면 저장할 폴더를 선택할 수 있습니다." :
                        offered ? "파일을 확인한 뒤 저장할 폴더를 직접 선택하세요." :
                        "파일을 자동으로 저장하거나 실행하지 않습니다.";
                } else {
                    Stop.Enabled = available && !Stopping && !busy && (offered || moving);
                    hint.Text = offered ? "상대 PC에서 저장을 허용하면 전송을 시작합니다." :
                        moving ? "상대 PC가 파일을 검증하고 저장할 때까지 기다려 주세요." :
                        "상단의 파일 보내기에서 한 번에 파일 하나를 선택하세요.";
                }
            }
        }

        void Render()
        {
            if (stop.IsCancellationRequested) return;
            send.Enabled = online && !sending && !outbox.Stopping && !IsInProgress(outbox.Current);
            refresh.Enabled = !polling;
            reveal.Enabled = open.Enabled = saved != null && accepting == null;
            inbox.Render(online, accepting != null);
            outbox.Render(online, sending);
        }

        void Log(string text)
        {
            if (stop.IsCancellationRequested) return;
            entries.Enqueue(DateTime.Now.ToString("HH:mm:ss") + "    " + text);
            if (entries.Count > 80) entries.Dequeue();
            history.Lines = entries.ToArray();
            history.Select(history.TextLength, 0);
            history.ScrollToCaret();
        }

        void UpdateItem(Transfer view, Item item)
        {
            var prior = view.Current;
            view.Current = item;
            if (item != null && (prior == null || prior.id != item.id || prior.state != item.state))
                Log((view.Incoming ? "수신" : "발신") + "  ·  " + StateName(item.state) + "  ·  " + item.name);
        }

        async Task Poll()
        {
            if (polling || dialog || stop.IsCancellationRequested) return;
            int stamp = revision;
            polling = true;
            refresh.Enabled = false;
            try {
                var data = await Client.List(stop.Token);
                if (stamp != revision || dialog || stop.IsCancellationRequested) return;
                if (!online) Log("서비스에서 최신 전송 상태를 확인했습니다.");
                online = true;
                lastError = null;
                sync.Text = "마지막 확인   " + DateTime.Now.ToString("HH:mm:ss");
                sync.ForeColor = Muted;
                if (!inbox.Stopping && (accepting == null ||
                    (data.incoming != null && data.incoming.id == accepting.id)))
                    UpdateItem(inbox, data.incoming);
                if (!outbox.Stopping && !sending) UpdateItem(outbox, data.outgoing);
            } catch (Exception ex) {
                if (stamp != revision || stop.IsCancellationRequested) return;
                online = false;
                sync.Text = "상태 확인 실패   ·   자동 재시도 중";
                sync.ForeColor = Alert;
                if (lastError != ex.Message) Log(ex.Message);
                lastError = ex.Message;
            } finally {
                polling = false;
                if (!stop.IsCancellationRequested) {
                    Render();
                    timer.Interval = accepting != null || sending || IsInProgress(inbox.Current) ||
                        IsInProgress(outbox.Current) ? 2500 : 5000;
                    timer.Start();
                }
            }
        }

        // Invalidate any snapshot requested before a user action. Modal dialogs
        // run a nested message loop, so freeze both visible targets while open.
        DialogResult Confirm(Func<DialogResult> show)
        {
            revision++;
            dialog = true;
            try { return show(); }
            finally { dialog = false; }
        }

        async void RefreshAfterAction()
        {
            revision++;
            if (stop.IsCancellationRequested) return;
            Render();
            await Poll();
        }

        async void SendFile(object sender, EventArgs args)
        {
            if (!send.Enabled || dialog) return;
            try {
                string source;
                using (var picker = new OpenFileDialog {
                    Title = "상대 PC에 보낼 파일 선택  ·  최대 32 MiB",
                    Filter = "모든 파일 (*.*)|*.*", CheckFileExists = true, CheckPathExists = true,
                    Multiselect = false, RestoreDirectory = true, DereferenceLinks = false
                }) {
                    if (Confirm(() => picker.ShowDialog(this)) != DialogResult.OK) return;
                    source = picker.FileName;
                }
                if (new FileInfo(source).Length > MaxBytes)
                    throw new IOException("32 MiB 이하인 파일을 선택하세요.");
                sending = true;
                Render();
                timer.Interval = 2500;
                var item = await Client.Send(source, stop.Token);
                if (!stop.IsCancellationRequested) UpdateItem(outbox, item);
            } catch (Exception ex) { Log(ex.Message); }
            finally {
                sending = false;
                RefreshAfterAction();
            }
        }

        async void AcceptFile(object sender, EventArgs args)
        {
            var offer = inbox.Current;
            if (!inbox.Allow.Enabled || dialog || offer == null ||
                (offer.state != "offered" && offer.state != "ready")) return;
            try {
                string directory;
                using (var picker = new FolderBrowserDialog {
                    Description = "이 파일을 저장할 폴더를 선택하세요.\r\n" + offer.name +
                        "  ·  " + SizeText(offer.size),
                    ShowNewFolderButton = true
                }) {
                    if (Confirm(() => picker.ShowDialog(this)) != DialogResult.OK) return;
                    directory = picker.SelectedPath;
                }
                accepting = offer;
                Render();
                var item = await Client.Accept(offer, directory, stop.Token);
                if (stop.IsCancellationRequested) return;
                // Never derive a launch target from a snapshot or from the peer's file name.
                saved = item;
                lastFile.Text = "최근 저장   ·   " + item.name;
                path.Text = item.path;
                path.Select(path.TextLength, 0);
                path.ScrollToCaret();
                UpdateItem(inbox, item);
            } catch (Exception ex) { Log(ex.Message); }
            finally {
                accepting = null;
                RefreshAfterAction();
            }
        }

        async Task StopTransfer(Transfer view)
        {
            var target = view.Current;
            if (!view.Stop.Enabled || dialog || target == null) return;
            bool decline = view.Incoming && target.state == "offered";
            string action = decline ? "수신 거절" : "전송 취소";
            try {
                string question = decline ? "이 파일을 거절하시겠습니까?" : "이 파일의 전송을 취소하시겠습니까?";
                if (Confirm(() => MessageBox.Show(this, target.name + "\r\n\r\n" + question,
                    action, MessageBoxButtons.YesNo, MessageBoxIcon.Question, MessageBoxDefaultButton.Button2))
                    != DialogResult.Yes) return;
                view.Stopping = true;
                Render();
                if (decline) await Client.Decline(target.id, stop.Token);
                else await Client.Cancel(target.id, stop.Token);
                Log(action + " 요청을 전달했습니다.");
            } catch (Exception ex) { Log(ex.Message); }
            finally {
                view.Stopping = false;
                RefreshAfterAction();
            }
        }

        void UseSaved(bool launch)
        {
            Item selected = saved;
            if (selected == null || accepting != null || dialog || stop.IsCancellationRequested) return;
            try {
                if (launch) Launch.Open(selected);
                else Launch.Show(selected);
            } catch (Exception ex) { Log(ex.Message); }
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            base.OnFormClosing(e);
            if (!e.Cancel) {
                timer.Stop();
                stop.Cancel();
            }
        }

        protected override void OnFormClosed(FormClosedEventArgs e)
        {
            timer.Dispose();
            stop.Dispose();
            base.OnFormClosed(e);
        }
    }
}
