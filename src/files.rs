//! Ephemeral, consent-gated transfers. Only the local client touches the filesystem.
use crate::file_cli::validate_name;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex, Notify, mpsc},
    task::JoinHandle,
    time::{Instant, sleep_until},
};
use uuid::Uuid;

const MAX_SIZE: usize = 32 * 1024 * 1024;
const CHUNK: usize = 24 * 1024;
const LIFETIME: Duration = Duration::from_secs(15 * 60);
const CONTROL_LIMIT: usize = 16;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Frame {
    Offer {
        id: Uuid,
        name: String,
        size: usize,
        sha256: String,
    },
    Accept {
        id: Uuid,
    },
    Decline {
        id: Uuid,
    },
    Data {
        id: Uuid,
        offset: usize,
        data: String,
    },
    Saved {
        id: Uuid,
        sha256: String,
    },
    Cancel {
        id: Uuid,
    },
    Failed {
        id: Uuid,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Begin {
        name: String,
        size: usize,
        sha256: String,
    },
    Push {
        id: Uuid,
        offset: usize,
        data: String,
    },
    List {},
    Accept {
        id: Uuid,
    },
    Decline {
        id: Uuid,
    },
    Pull {
        id: Uuid,
        offset: usize,
    },
    Saved {
        id: Uuid,
    },
    Cancel {
        id: Uuid,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Loading,
    Offered,
    Transferring,
    Ready,
    Saved,
    Declined,
    Cancelled,
    Failed,
}
use Stage::*;

#[derive(Serialize)]
struct Item {
    id: Uuid,
    name: String,
    size: usize,
    sha256: String,
    state: Stage,
}

struct Transfer {
    item: Item,
    bytes: Vec<u8>,
    hash: Sha256,
    // Next offset to send (outgoing) or pull (incoming). None also distinguishes
    // an empty file waiting to send its one, zero-byte frame.
    cursor: Option<usize>,
    deadline: Instant,
}

impl Transfer {
    fn new(id: Uuid, name: String, size: usize, sha256: String, state: Stage) -> Result<Self> {
        ensure!(
            id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122,
            "invalid transfer ID"
        );
        validate_name(&name)?;
        ensure!(size <= MAX_SIZE, "file exceeds 32 MiB");
        ensure!(
            sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "expected lowercase SHA-256"
        );
        Ok(Self {
            item: Item {
                id,
                name,
                size,
                sha256,
                state,
            },
            bytes: Vec::new(),
            hash: Sha256::new(),
            cursor: None,
            deadline: Instant::now() + LIFETIME,
        })
    }

    fn active(&self) -> bool {
        matches!(self.item.state, Loading | Offered | Transferring | Ready)
    }

    fn finish(&mut self, state: Stage) {
        self.item.state = state;
        self.bytes = Vec::new();
        self.hash = Sha256::new();
    }

    // Both local pushes and remote data are checked against the declared digest.
    fn append(&mut self, offset: usize, data: &str) -> Result<bool> {
        ensure!(offset == self.bytes.len(), "out-of-order file chunk");
        let left = self.item.size - offset;
        ensure!(
            data.len() <= left.min(CHUNK) * 2 && (left == 0 || !data.is_empty()),
            "invalid chunk size"
        );
        let chunk = hex::decode(data).context("invalid file chunk encoding")?;
        self.bytes.extend_from_slice(&chunk);
        self.hash.update(&chunk);
        if self.bytes.len() != self.item.size {
            return Ok(false);
        }
        ensure!(
            hex::encode(self.hash.finalize_reset()) == self.item.sha256,
            "SHA-256 mismatch"
        );
        Ok(true)
    }

    fn chunk(&mut self, start: usize) -> String {
        let end = (start + CHUNK).min(self.item.size);
        self.cursor = Some(self.cursor.unwrap_or(0).max(end));
        hex::encode(&self.bytes[start..end])
    }
}

struct Session {
    incoming: Option<Transfer>,
    outgoing: Option<Transfer>,
    controls: VecDeque<Frame>,
    wake: Arc<Notify>,
    worker: JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

fn find(slot: &mut Option<Transfer>, id: Uuid, stage: Stage) -> Result<&mut Transfer> {
    slot.as_mut()
        .filter(|t| t.item.id == id && t.item.state == stage)
        .context("unexpected transfer ID or state")
}

impl Session {
    fn occupied(&self, id: Uuid) -> bool {
        self.incoming
            .iter()
            .chain(&self.outgoing)
            .any(|t| t.item.id == id)
    }

    fn expire(&mut self) {
        let now = Instant::now();
        for t in self.incoming.iter_mut().chain(&mut self.outgoing) {
            if t.active() && now >= t.deadline {
                if t.item.state != Loading && self.controls.len() < CONTROL_LIMIT {
                    self.controls.push_back(Frame::Failed { id: t.item.id });
                }
                t.finish(Failed);
            }
        }
    }

    fn command(&mut self, cmd: Command) -> Result<Value> {
        self.expire();
        if !matches!(
            cmd,
            Command::List {} | Command::Pull { .. } | Command::Cancel { .. }
        ) {
            ensure!(self.controls.len() < CONTROL_LIMIT, "file channel busy");
        }
        match cmd {
            Command::List {} => {
                return Ok(json!({
                    "incoming": self.incoming.as_ref().map(|t| &t.item),
                    "outgoing": self.outgoing.as_ref().map(|t| &t.item),
                }));
            }
            Command::Begin { name, size, sha256 } => {
                ensure!(
                    !self.outgoing.as_ref().is_some_and(Transfer::active),
                    "already sending a file"
                );
                let id = Uuid::new_v4();
                ensure!(!self.occupied(id), "transfer ID conflict");
                let mut t = Transfer::new(id, name, size, sha256, Loading)?;
                t.bytes.try_reserve_exact(size)?;
                self.outgoing = Some(t);
                return Ok(json!({"id":id}));
            }
            Command::Push { id, offset, data } => {
                let t = find(&mut self.outgoing, id, Loading)?;
                let done = t.append(offset, &data).inspect_err(|_| t.finish(Failed))?;
                if done {
                    t.item.state = Offered;
                    self.controls.push_back(Frame::Offer {
                        id,
                        name: t.item.name.clone(),
                        size: t.item.size,
                        sha256: t.item.sha256.clone(),
                    });
                }
            }
            Command::Accept { id } => {
                let t = find(&mut self.incoming, id, Offered)?;
                t.bytes.try_reserve_exact(t.item.size)?;
                t.item.state = Transferring;
                self.controls.push_back(Frame::Accept { id });
            }
            Command::Decline { id } => {
                find(&mut self.incoming, id, Offered)?.finish(Declined);
                self.controls.push_back(Frame::Decline { id });
            }
            Command::Pull { id, offset } => {
                let t = find(&mut self.incoming, id, Ready)?;
                // A failed local save can restart from zero while the same
                // verified file remains ready. Never permit holes in a read.
                ensure!(
                    offset.is_multiple_of(CHUNK)
                        && offset <= t.cursor.unwrap_or(0)
                        && (offset < t.item.size || t.item.size == 0),
                    "invalid pull offset"
                );
                let data = t.chunk(offset);
                return Ok(json!({"data":data}));
            }
            Command::Saved { id } => {
                let t = find(&mut self.incoming, id, Ready)?;
                ensure!(
                    t.cursor.unwrap_or(0) == t.item.size,
                    "file has not been fully read"
                );
                t.finish(Saved);
                self.controls.push_back(Frame::Saved {
                    id,
                    sha256: t.item.sha256.clone(),
                });
            }
            Command::Cancel { id } => {
                let t = self
                    .incoming
                    .iter_mut()
                    .chain(&mut self.outgoing)
                    .find(|t| t.item.id == id && t.active())
                    .context("no such active transfer")?;
                if t.item.state != Loading && self.controls.len() < CONTROL_LIMIT {
                    self.controls.push_back(Frame::Cancel { id });
                }
                t.finish(Cancelled);
            }
        }
        Ok(json!({"ok":true}))
    }

    // Reject bad file traffic within this transfer. A stale frame must never
    // invalidate a different file, a completed receipt, or the job connection.
    fn receive(&mut self, frame: Frame) {
        self.expire();
        match frame {
            Frame::Offer {
                id,
                name,
                size,
                sha256,
            } => {
                if self.occupied(id) {
                    return;
                }
                if !self.incoming.as_ref().is_some_and(Transfer::active)
                    && let Ok(t) = Transfer::new(id, name, size, sha256, Offered)
                {
                    self.incoming = Some(t);
                } else if self.controls.len() < CONTROL_LIMIT {
                    self.controls.push_back(Frame::Failed { id });
                }
            }
            Frame::Accept { id } => {
                if let Ok(t) = find(&mut self.outgoing, id, Offered) {
                    t.item.state = Transferring;
                }
            }
            Frame::Decline { id } => {
                if let Ok(t) = find(&mut self.outgoing, id, Offered) {
                    t.finish(Declined);
                }
            }
            Frame::Data { id, offset, data } => {
                if let Ok(t) = find(&mut self.incoming, id, Transferring) {
                    match t.append(offset, &data) {
                        Ok(true) => t.item.state = Ready,
                        Ok(false) => {}
                        Err(_) => {
                            t.finish(Failed);
                            if self.controls.len() < CONTROL_LIMIT {
                                self.controls.push_back(Frame::Failed { id });
                            }
                        }
                    }
                }
            }
            Frame::Saved { id, sha256 } => {
                if let Ok(t) = find(&mut self.outgoing, id, Transferring)
                    && t.cursor == Some(t.item.size)
                    && sha256 == t.item.sha256
                {
                    t.finish(Saved);
                }
            }
            Frame::Cancel { id } | Frame::Failed { id } => {
                for t in self.incoming.iter_mut().chain(&mut self.outgoing) {
                    if t.item.id == id && t.active() && t.item.state != Loading {
                        t.finish(if matches!(frame, Frame::Cancel { .. }) {
                            Cancelled
                        } else {
                            Failed
                        });
                    }
                }
            }
        }
    }

    fn sending(&self) -> bool {
        self.outgoing
            .as_ref()
            .is_some_and(|t| t.item.state == Transferring && t.cursor != Some(t.item.size))
    }

    fn next(&mut self) -> Option<Frame> {
        if let Some(control) = self.controls.pop_front() {
            return Some(control);
        }
        if !self.sending() {
            return None;
        }
        let t = self.outgoing.as_mut()?;
        let offset = t.cursor.unwrap_or(0);
        let data = t.chunk(offset);
        if t.cursor == Some(t.item.size) {
            t.bytes = Vec::new();
        }
        Some(Frame::Data {
            id: t.item.id,
            offset,
            data,
        })
    }
}

// One sender per TLS session. Never await a write permit with the state locked,
// never clone the file, and keep expiry active even under network backpressure.
async fn pump(state: Weak<Mutex<Option<Session>>>, wake: Arc<Notify>, tx: mpsc::Sender<Frame>) {
    let mut permit: Option<mpsc::Permit<'_, Frame>> = None;
    loop {
        let (busy, deadline) = {
            let Some(state) = state.upgrade() else { return };
            let mut guard = state.lock().await;
            let Some(s) = guard.as_mut().filter(|s| Arc::ptr_eq(&wake, &s.wake)) else {
                return;
            };
            s.expire();
            if let Some(slot) = permit.take()
                && let Some(frame) = s.next()
            {
                slot.send(frame);
            }
            let deadline = s
                .incoming
                .iter()
                .chain(&s.outgoing)
                .filter(|t| t.active())
                .map(|t| t.deadline)
                .min()
                .unwrap_or_else(|| Instant::now() + LIFETIME);
            (!s.controls.is_empty() || s.sending(), deadline)
        };
        tokio::select! {
            _ = tx.closed() => return,
            _ = wake.notified() => {},
            _ = sleep_until(deadline) => {},
            slot = tx.reserve(), if busy => {
                let Ok(slot) = slot else { return };
                permit = Some(slot);
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct Transfers(Arc<Mutex<Option<Session>>>);

impl Transfers {
    pub async fn session(&self) -> mpsc::Receiver<Frame> {
        let (tx, rx) = mpsc::channel(4);
        let mut state = self.0.lock().await;
        let wake = Arc::new(Notify::new());
        let worker = tokio::spawn(pump(Arc::downgrade(&self.0), wake.clone(), tx));
        *state = Some(Session {
            incoming: None,
            outgoing: None,
            controls: VecDeque::new(),
            wake,
            worker,
        });
        rx
    }

    pub async fn disconnect(&self) {
        *self.0.lock().await = None;
    }

    pub async fn receive(&self, frame: Frame) -> Result<()> {
        if let Some(s) = self.0.lock().await.as_mut() {
            s.receive(frame);
            s.wake.notify_one();
        }
        Ok(())
    }

    pub async fn call(&self, cmd: Value) -> Result<Value> {
        let cmd = serde_json::from_value(cmd)?;
        let mut state = self.0.lock().await;
        let s = state
            .as_mut()
            .filter(|s| !s.worker.is_finished())
            .context("file transfer requires an active peer connection")?;
        let result = s.command(cmd);
        s.wake.notify_one();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    fn hash(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    async fn stage(files: &Transfers, bytes: &[u8]) -> Result<Uuid> {
        let reply = files
            .call(json!({
                "op":"begin", "name":"보고서.bin", "size":bytes.len(), "sha256":hash(bytes)
            }))
            .await?;
        let id = serde_json::from_value(reply["id"].clone())?;
        for offset in (0..bytes.len().max(1)).step_by(CHUNK) {
            let data = hex::encode(&bytes[offset..(offset + CHUNK).min(bytes.len())]);
            files
                .call(json!({"op":"push","id":id,"offset":offset,"data":data}))
                .await?;
        }
        Ok(id)
    }

    async fn forward(rx: &mut mpsc::Receiver<Frame>, target: &Transfers) -> Result<()> {
        let frame = timeout(Duration::from_secs(2), rx.recv())
            .await?
            .context("closed")?;
        let bytes = serde_json::to_vec(&frame)?;
        assert!(bytes.len() + 32 < 64 * 1024);
        target.receive(serde_json::from_slice(&bytes)?).await
    }

    #[tokio::test]
    async fn consent_then_hash_then_explicit_save_for_empty_and_chunked_files() -> Result<()> {
        let (a, b) = (Transfers::default(), Transfers::default());
        let (mut ab, mut ba) = (a.session().await, b.session().await);
        for bytes in [Vec::new(), vec![0xa3; CHUNK * 6 + 1]] {
            let id = stage(&a, &bytes).await?;
            forward(&mut ab, &b).await?;
            assert!(ab.try_recv().is_err());
            assert!(
                b.call(json!({"op":"pull","id":id,"offset":0}))
                    .await
                    .is_err()
            );
            let offered = b.call(json!({"op":"list"})).await?;
            assert_eq!(offered["incoming"]["state"], "offered");
            b.call(json!({"op":"accept","id":id})).await?;
            forward(&mut ba, &a).await?;
            for _ in (0..bytes.len().max(1)).step_by(CHUNK) {
                forward(&mut ab, &b).await?;
            }
            assert_eq!(
                b.call(json!({"op":"list"})).await?["incoming"]["state"],
                "ready"
            );
            if !bytes.is_empty() {
                assert!(b.call(json!({"op":"saved","id":id})).await.is_err());
                assert!(
                    b.call(json!({"op":"pull","id":id,"offset":CHUNK}))
                        .await
                        .is_err()
                );
                let _first = b.call(json!({"op":"pull","id":id,"offset":0})).await?;
            }
            let mut received = Vec::new();
            for offset in (0..bytes.len().max(1)).step_by(CHUNK) {
                let result = b.call(json!({"op":"pull","id":id,"offset":offset})).await?;
                received.extend(hex::decode(result["data"].as_str().unwrap())?);
            }
            assert_eq!(received, bytes);
            assert_eq!(
                a.call(json!({"op":"list"})).await?["outgoing"]["state"],
                "transferring"
            );
            b.call(json!({"op":"saved","id":id})).await?;
            forward(&mut ba, &a).await?;
            assert_eq!(
                a.call(json!({"op":"list"})).await?["outgoing"]["state"],
                "saved"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn decline_cancel_and_reconnect_isolate_both_directions() -> Result<()> {
        let (a, b) = (Transfers::default(), Transfers::default());
        let (mut ab, mut ba) = (a.session().await, b.session().await);
        let aid = stage(&a, b"left").await?;
        let bid = stage(&b, b"right").await?;
        forward(&mut ab, &b).await?;
        forward(&mut ba, &a).await?;
        assert!(stage(&a, b"second").await.is_err());
        a.call(json!({"op":"decline","id":bid})).await?;
        b.call(json!({"op":"cancel","id":aid})).await?;
        forward(&mut ab, &b).await?;
        forward(&mut ba, &a).await?;
        assert_eq!(
            a.call(json!({"op":"list"})).await?["outgoing"]["state"],
            "cancelled"
        );
        assert_eq!(
            b.call(json!({"op":"list"})).await?["outgoing"]["state"],
            "declined"
        );
        let stale = stage(&a, b"old").await?;
        a.disconnect().await;
        assert!(stage(&a, b"offline").await.is_err());
        let _fresh = a.session().await;
        a.receive(Frame::Accept { id: stale }).await?;
        assert_eq!(
            a.call(json!({"op":"list"})).await?,
            json!({"incoming":null,"outgoing":null})
        );
        Ok(())
    }

    #[tokio::test]
    async fn validate_ids_sizes_names_offsets_and_hashes_before_exposing_bytes() -> Result<()> {
        let files = Transfers::default();
        let mut rx = files.session().await;
        for (name, size, digest) in [
            ("../file.txt", 0, hash(b"")),
            ("x", MAX_SIZE + 1, hash(b"")),
            ("x", 0, hash(b"").to_uppercase()),
        ] {
            assert!(
                files
                    .call(json!({"op":"begin","name":name,"size":size,"sha256":digest}))
                    .await
                    .is_err()
            );
        }
        let bad = files
            .call(json!({"op":"begin","name":"x.bin","size":1,"sha256":hash(b"x")}))
            .await?;
        assert!(
            files
                .call(json!({"op":"push","id":bad["id"],"offset":0,"data":"00"}))
                .await
                .is_err()
        );
        assert!(rx.try_recv().is_err());
        let outgoing = stage(&files, b"x").await?;
        files
            .receive(Frame::Offer {
                id: outgoing,
                name: "test.bin".into(),
                size: 1,
                sha256: hash(b"x"),
            })
            .await?;
        assert!(files.call(json!({"op":"list"})).await?["incoming"].is_null());
        for (offset, data) in [(1, "78"), (0, "zz"), (0, "00"), (0, "7878"), (0, "")] {
            let id = Uuid::new_v4();
            files
                .receive(Frame::Offer {
                    id,
                    name: "test.bin".into(),
                    size: 1,
                    sha256: hash(b"x"),
                })
                .await?;
            files.call(json!({"op":"accept","id":id})).await?;
            files
                .receive(Frame::Data {
                    id,
                    offset,
                    data: data.into(),
                })
                .await?;
            assert_eq!(
                files.call(json!({"op":"list"})).await?["incoming"]["state"],
                "failed"
            );
            assert!(
                files
                    .call(json!({"op":"pull","id":id,"offset":0}))
                    .await
                    .is_err()
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn expiry_removes_payload_without_waiting_for_a_full_channel() -> Result<()> {
        let files = Transfers::default();
        let rx = files.session().await;
        let id = stage(&files, &vec![0; CHUNK * 8]).await?;
        files.receive(Frame::Accept { id }).await?;
        timeout(Duration::from_secs(2), async {
            while rx.len() < rx.max_capacity() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let mut state = files.0.lock().await;
        let session = state.as_mut().unwrap();
        session.outgoing.as_mut().unwrap().deadline = Instant::now();
        session.expire();
        let t = session.outgoing.as_ref().unwrap();
        assert!(t.item.state == Failed && t.bytes.capacity() == 0);
        assert!(!session.sending());
        Ok(())
    }
}
