use crate::config::Side;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
const DAY: u64 = 86400;
const MAX_PER_SIDE: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Task,
    Browser,
    Desktop,
    Note,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Accepted,
    Rejected,
    Succeeded,
    Failed,
    Cancelled,
    Expired,
}
use Status::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: Uuid,
    pub origin: Side,
    pub kind: Kind,
    pub instruction: String,
    pub created: u64,
    pub status: Status,
    pub result: Option<String>,
}
fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0')
}
impl Job {
    fn active(&self) -> bool {
        matches!(self.status, Pending | Accepted)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.id.get_version_num() == 4 && self.id.get_variant() == uuid::Variant::RFC4122,
            "bad job id"
        );
        ensure!(
            valid_text(&self.instruction) && self.created <= now() + 300,
            "bad instruction or timestamp"
        );
        ensure!(
            matches!(self.status, Succeeded | Failed) == self.result.is_some()
                && self.result.as_deref().is_none_or(valid_text),
            "bad job result"
        );
        Ok(())
    }
}

// Only these bounded codes can cross the wire. Storage errors and queue
// pressure are temporary; the sender will retry without receiving an ACK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryError {
    InvalidJob,
    InvalidTransition,
    IdentityConflict,
    UnknownJob,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiveError {
    Nack(DeliveryError),
    Retry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub job: Job,
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_error: Option<DeliveryError>,
}
type Records = BTreeMap<Uuid, Entry>;
pub struct Book {
    side: Side,
    file: PathBuf,
    pub records: Records,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Inbox,
    Job {
        id: Uuid,
    },
    Request {
        kind: Kind,
        instruction: String,
    },
    Decide {
        id: Uuid,
        accept: bool,
    },
    Approve {
        id: Uuid,
    },
    Reject {
        id: Uuid,
    },
    Finish {
        id: Uuid,
        result: String,
        success: bool,
    },
    Cancel {
        id: Uuid,
    },
}
impl Book {
    pub fn open(dir: PathBuf, side: Side) -> Result<Self> {
        let file = dir.join("state.json");
        let records = if file.try_exists()? {
            let records: Records = serde_json::from_slice(&fs::read(&file)?)?;
            ensure!(records.len() <= MAX_PER_SIDE * 2, "too many records");
            for (id, entry) in &records {
                entry.job.validate()?;
                ensure!(*id == entry.job.id, "corrupt record");
            }
            records
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            side,
            file,
            records,
        })
    }
    fn commit(&mut self, records: Records) -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(self.file.parent().unwrap())?;
        serde_json::to_writer(tmp.as_file_mut(), &records)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.file)?;
        self.records = records;
        Ok(())
    }
    pub fn expire(&mut self) -> Result<bool> {
        let now = now();
        if !self.records.values().any(|e| {
            e.job.created + DAY <= now && (e.job.active() || e.job.created + DAY * 2 <= now)
        }) {
            return Ok(false);
        }
        let mut all = self.records.clone();
        all.retain(|_, e| {
            if e.job.created + DAY <= now && e.job.active() {
                e.job.status = Expired;
                e.dirty = false;
            }
            e.job.created + DAY * 2 > now
        });
        self.commit(all)?;
        Ok(true)
    }
    fn check_limit(&self, origin: Side) -> Result<()> {
        ensure!(
            self.records
                .values()
                .filter(|e| e.job.origin == origin)
                .count()
                < MAX_PER_SIDE,
            "queue full (96 jobs per direction in 48h)"
        );
        Ok(())
    }
    pub fn local(&mut self, cmd: Command) -> Result<Value> {
        self.expire()?;
        let mut all = self.records.clone();
        let id = match cmd {
            Command::Status => bail!("status requires agent"),
            Command::Inbox => {
                let mut inbox: Vec<_> = all
                    .values()
                    .filter(|e| e.job.origin != self.side && e.job.active())
                    .map(|e| &e.job)
                    .collect();
                inbox.sort_by_key(|j| j.created);
                return Ok(json!({"jobs":inbox}));
            }
            Command::Job { id } => return Ok(json!(all.get(&id).context("job not found")?)),
            Command::Request { kind, instruction } => {
                self.check_limit(self.side)?;
                let id = Uuid::new_v4();
                let job = Job {
                    id,
                    origin: self.side,
                    kind,
                    instruction,
                    created: now(),
                    status: Pending,
                    result: None,
                };
                job.validate()?;
                all.insert(
                    id,
                    Entry {
                        job,
                        dirty: true,
                        delivery_error: None,
                    },
                );
                id
            }
            cmd => {
                let (id, action, user) = match cmd {
                    Command::Cancel { id } => (id, Cancelled, false),
                    Command::Approve { id } => (id, Accepted, true),
                    Command::Reject { id } => (id, Rejected, true),
                    Command::Decide { id, accept } => {
                        (id, if accept { Accepted } else { Rejected }, false)
                    }
                    Command::Finish { id, success, .. } => {
                        (id, if success { Succeeded } else { Failed }, false)
                    }
                    _ => unreachable!(),
                };
                let e = all.get_mut(&id).context("job not found")?;
                let j = &mut e.job;
                if action == Cancelled {
                    ensure!(
                        j.origin == self.side && j.active(),
                        "only active outgoing jobs can be cancelled"
                    );
                } else {
                    ensure!(
                        j.origin != self.side,
                        "cannot approve or finish your own request"
                    );
                    if let Command::Finish { result, .. } = cmd {
                        ensure!(j.status == Accepted, "job not accepted");
                        j.result = Some(result);
                    } else {
                        ensure!(j.status == Pending, "job not pending");
                        ensure!(
                            user || matches!(j.kind, Kind::Task | Kind::Note),
                            "target operator must approve or reject UI requests"
                        );
                    }
                }
                j.status = action;
                j.validate()?;
                e.dirty = true;
                e.delivery_error = None;
                id
            }
        };
        self.commit(all)?;
        Ok(json!(self.records[&id]))
    }
    // The origin owns the request and cancellation. Only the destination can
    // report acceptance and completion. A replay never reopens a closed job.
    pub fn receive(&mut self, job: Job) -> Result<(), ReceiveError> {
        use ReceiveError::{Nack, Retry};
        job.validate()
            .map_err(|_| Nack(DeliveryError::InvalidJob))?;
        let outgoing = job.origin == self.side;
        let allowed = if outgoing {
            matches!(job.status, Accepted | Rejected | Succeeded | Failed)
        } else {
            matches!(job.status, Pending | Cancelled)
        };
        if !allowed {
            return Err(Nack(DeliveryError::InvalidTransition));
        }
        // Requests stop being actionable after 24h. Completed work, rejection
        // and cancellation can still arrive during the 48h retention window.
        let at = now();
        if job.created + DAY * 2 <= at || (job.active() && job.created + DAY <= at) {
            return Ok(());
        }
        self.expire().map_err(|_| Retry)?;
        let mut all = self.records.clone();
        if let Some(e) = all.get_mut(&job.id) {
            let j = &e.job;
            if j.origin != job.origin
                || j.kind != job.kind
                || j.instruction != job.instruction
                || j.created != job.created
            {
                return Err(Nack(DeliveryError::IdentityConflict));
            }
            if *j == job || job.status == Pending {
                return Ok(());
            }
            // The destination's final decision wins a race with cancellation,
            // which in turn wins over acceptance. Never reopen expired work.
            match (j.status, job.status) {
                (Accepted, Rejected) => return Err(Nack(DeliveryError::InvalidTransition)),
                (Pending | Accepted, _) => {}
                (Expired | Cancelled, Succeeded | Failed | Rejected) => {}
                (Expired, Cancelled) => {}
                _ => return Ok(()),
            }
            e.job = job;
            e.dirty = false;
            e.delivery_error = None;
        } else {
            if outgoing {
                return Err(Nack(DeliveryError::UnknownJob));
            }
            self.check_limit(job.origin).map_err(|_| Retry)?;
            all.insert(
                job.id,
                Entry {
                    job,
                    dirty: false,
                    delivery_error: None,
                },
            );
        }
        self.commit(all).map_err(|_| Retry)
    }
    pub fn ack(&mut self, id: Uuid, status: Status, error: Option<DeliveryError>) -> Result<()> {
        // A delayed response to a previous state cannot clear a newer update.
        if self
            .records
            .get(&id)
            .is_some_and(|e| e.dirty && e.job.status == status)
        {
            let mut all = self.records.clone();
            let entry = all.get_mut(&id).unwrap();
            entry.dirty = false;
            entry.delivery_error = error;
            self.commit(all)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(book: &mut Book) -> Job {
        let entry = book
            .local(Command::Request {
                kind: Kind::Task,
                instruction: "test task".into(),
            })
            .unwrap();
        assert!(entry.get("delivery_error").is_none());
        serde_json::from_value(entry["job"].clone()).unwrap()
    }

    #[test]
    fn target_final_decision_wins_concurrent_cancellation() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let mut main = Book::open(a.path().into(), Side::A).unwrap();
        let mut sub = Book::open(b.path().into(), Side::B).unwrap();
        for status in [Succeeded, Failed, Rejected] {
            let job = request(&mut main);
            let id = job.id;
            sub.receive(job).unwrap();
            main.local(Command::Cancel { id }).unwrap();
            let cancel = main.records[&id].job.clone();
            if status == Rejected {
                sub.local(Command::Reject { id }).unwrap();
            } else {
                sub.local(Command::Approve { id }).unwrap();
                sub.local(Command::Finish {
                    id,
                    success: status == Succeeded,
                    result: "report".into(),
                })
                .unwrap();
            }
            sub.receive(cancel).unwrap();
            assert!(sub.records[&id].dirty);
            main.receive(sub.records[&id].job.clone()).unwrap();
            assert_eq!(main.records[&id].job, sub.records[&id].job);
            assert_eq!(main.records[&id].job.status, status);
        }
    }

    #[test]
    fn late_results_survive_expiry_but_not_retention() {
        let dir = tempfile::tempdir().unwrap();
        let mut main = Book::open(dir.path().into(), Side::A).unwrap();
        let mut reply = request(&mut main);
        let id = reply.id;
        reply.created = now() - DAY - 3600;
        main.records.get_mut(&id).unwrap().job.created = reply.created;
        main.expire().unwrap();
        assert_eq!(main.records[&id].job.status, Expired);
        reply.status = Accepted;
        main.receive(reply.clone()).unwrap();
        assert_eq!(main.records[&id].job.status, Expired);
        reply.status = Succeeded;
        reply.result = Some("completed before expiry".into());
        main.receive(reply.clone()).unwrap();
        let mut main = Book::open(dir.path().into(), Side::A).unwrap();
        assert_eq!(main.records[&id].job, reply);
        reply.created = now() - DAY * 2;
        main.records.get_mut(&id).unwrap().job.created = reply.created;
        main.expire().unwrap();
        main.receive(reply).unwrap();
        assert!(main.records.is_empty());
    }

    #[test]
    fn only_current_negative_receipts_stop_retries_and_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut main = Book::open(dir.path().into(), Side::A).unwrap();
        let job = request(&mut main);
        let id = job.id;
        main.local(Command::Cancel { id }).unwrap();
        main.ack(id, Pending, Some(DeliveryError::InvalidJob))
            .unwrap();
        assert!(main.records[&id].dirty);
        main.ack(id, Cancelled, Some(DeliveryError::IdentityConflict))
            .unwrap();
        main.ack(id, Cancelled, None).unwrap();
        let mut main = Book::open(dir.path().into(), Side::A).unwrap();
        let entry = main.local(Command::Job { id }).unwrap();
        assert_eq!(entry["job"]["status"], "cancelled");
        assert_eq!(entry["delivery_error"], "identity_conflict");
        assert_eq!(entry["dirty"], false);
    }

    #[test]
    fn durable_roundtrip() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let mut main = Book::open(a.path().into(), Side::A).unwrap();
        let mut sub = Book::open(b.path().into(), Side::B).unwrap();
        main.local(Command::Request {
            kind: Kind::Desktop,
            instruction: "check a window".into(),
        })
        .unwrap();
        let job = main.records.values().next().unwrap().job.clone();
        let id = job.id;
        assert!(main.local(Command::Approve { id }).is_err());
        sub.receive(job.clone()).unwrap();
        sub.receive(job.clone()).unwrap();
        assert_eq!(sub.records.len(), 1);
        assert!(sub.local(Command::Decide { id, accept: true }).is_err());
        sub.local(Command::Approve { id }).unwrap();
        sub.local(Command::Finish {
            id,
            success: true,
            result: "done".into(),
        })
        .unwrap();
        let mut sub = Book::open(b.path().into(), Side::B).unwrap();
        sub.receive(job.clone()).unwrap();
        sub.ack(id, Accepted, None).unwrap();
        assert!(sub.records[&id].dirty);
        main.receive(sub.records[&id].job.clone()).unwrap();
        assert_eq!(main.records[&id].job.status, Succeeded);
        let mut bad = job;
        bad.instruction = "changed".into();
        assert!(sub.receive(bad).is_err());
    }
    #[test]
    fn reject_forged_approval_expired_and_cancel() {
        let b = tempfile::tempdir().unwrap();
        let mut sub = Book::open(b.path().into(), Side::B).unwrap();
        let id = Uuid::new_v4();
        let mut j = Job {
            id,
            origin: Side::A,
            kind: Kind::Task,
            instruction: "a".into(),
            created: now() - DAY,
            status: Pending,
            result: None,
        };
        sub.receive(j.clone()).unwrap();
        assert!(sub.records.is_empty());
        j.created = now();
        j.status = Accepted;
        assert!(sub.receive(j.clone()).is_err());
        j.status = Cancelled;
        sub.receive(j.clone()).unwrap();
        j.status = Pending;
        sub.receive(j).unwrap();
        assert!(sub.local(Command::Approve { id }).is_err());
    }
}
