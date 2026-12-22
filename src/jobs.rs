//! Domain model. Transitions are deterministic given a timestamp and a command.
//! No filesystem, network, async runtime, Windows API or JSON values here.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

const DAY: u64 = 86_400;
const MAX_PER_SIDE: usize = 96;

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    A,
    B,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

    fn validate(&self, at: u64) -> Result<()> {
        ensure!(
            self.id.get_version_num() == 4 && self.id.get_variant() == uuid::Variant::RFC4122,
            "bad job id"
        );
        ensure!(
            valid_text(&self.instruction) && self.created <= at.saturating_add(300),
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

// A staged transaction shares unchanged entries with the committed snapshot.
pub type Records = BTreeMap<Uuid, Arc<Entry>>;

#[derive(Clone)]
pub struct Book {
    side: Side,
    records: Records,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Inbox,
    Wait,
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

impl Command {
    pub fn writes(&self) -> bool {
        !matches!(
            self,
            Self::Status | Self::Inbox | Self::Job { .. } | Self::Wait
        )
    }
}

pub enum View {
    Counts { unsent: usize, inbox: usize },
    Inbox { jobs: Vec<Arc<Entry>> },
    Entry(Arc<Entry>),
}

impl Book {
    pub fn restore(side: Side, records: Records, at: u64) -> Result<Self> {
        for (id, entry) in &records {
            entry.job.validate(at)?;
            ensure!(*id == entry.job.id, "corrupt record");
        }
        for origin in [Side::A, Side::B] {
            ensure!(
                records.values().filter(|e| e.job.origin == origin).count() <= MAX_PER_SIDE,
                "too many records"
            );
        }
        Ok(Self { side, records })
    }
    pub fn records(&self) -> &Records {
        &self.records
    }
    pub fn pending(&self) -> Vec<Job> {
        self.records
            .values()
            .filter(|e| e.dirty)
            .map(|e| e.job.clone())
            .collect()
    }
    pub fn needs_expiry(&self, at: u64) -> bool {
        self.records.values().any(|e| {
            let age = at.saturating_sub(e.job.created);
            age >= DAY * 2 || (age >= DAY && e.job.active())
        })
    }
    pub fn expire(&mut self, at: u64) {
        self.records.retain(|_, e| {
            let age = at.saturating_sub(e.job.created);
            if age >= DAY && e.job.active() {
                let e = Arc::make_mut(e);
                e.job.status = Expired;
                e.dirty = false;
            }
            age < DAY * 2
        });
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
    pub fn local(&mut self, cmd: Command, at: u64) -> Result<View> {
        let incoming = |e: &&Arc<Entry>| e.job.origin != self.side && e.job.active();
        let job = match cmd {
            Command::Status => {
                return Ok(View::Counts {
                    unsent: self.records.values().filter(|e| e.dirty).count(),
                    inbox: self.records.values().filter(incoming).count(),
                });
            }
            Command::Wait | Command::Inbox => {
                let mut jobs: Vec<_> = self.records.values().filter(incoming).cloned().collect();
                jobs.sort_by_key(|e| e.job.created);
                return Ok(View::Inbox { jobs });
            }
            Command::Job { id } => {
                return Ok(View::Entry(
                    self.records.get(&id).context("job not found")?.clone(),
                ));
            }
            Command::Request { kind, instruction } => {
                self.check_limit(self.side)?;
                Job {
                    id: Uuid::new_v4(),
                    origin: self.side,
                    kind,
                    instruction,
                    created: at,
                    status: Pending,
                    result: None,
                }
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
                // Validate a candidate before insertion. An invalid command must
                // never leak a partial edit into another caller's commit.
                let mut j = self.records.get(&id).context("job not found")?.job.clone();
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
                j
            }
        };
        job.validate(at)?;
        let entry = Arc::new(Entry {
            job,
            dirty: true,
            delivery_error: None,
        });
        self.records.insert(entry.job.id, entry.clone());
        Ok(View::Entry(entry))
    }
    // The origin owns requests and cancellation. A destination's final
    // decision wins races with cancellation, which wins over acceptance.
    pub fn receive(&mut self, job: Job, at: u64) -> Result<bool, ReceiveError> {
        use ReceiveError::{Nack, Retry};
        job.validate(at)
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
        let age = at.saturating_sub(job.created);
        if age >= DAY * 2 || (job.active() && age >= DAY) {
            return Ok(false);
        }
        if let Some(e) = self.records.get(&job.id) {
            let j = &e.job;
            if j.origin != job.origin
                || j.kind != job.kind
                || j.instruction != job.instruction
                || j.created != job.created
            {
                return Err(Nack(DeliveryError::IdentityConflict));
            }
            if *j == job || job.status == Pending {
                return Ok(false);
            }
            match (j.status, job.status) {
                (Accepted, Rejected) => return Err(Nack(DeliveryError::InvalidTransition)),
                (Pending | Accepted, _) => {}
                (Expired | Cancelled, Succeeded | Failed | Rejected) => {}
                (Expired, Cancelled) => {}
                _ => return Ok(false),
            }
        } else {
            if outgoing {
                return Err(Nack(DeliveryError::UnknownJob));
            }
            self.check_limit(job.origin).map_err(|_| Retry)?;
        }
        self.records.insert(
            job.id,
            Arc::new(Entry {
                job,
                dirty: false,
                delivery_error: None,
            }),
        );
        Ok(true)
    }
    pub fn ack(&mut self, id: Uuid, status: Status, error: Option<DeliveryError>) -> bool {
        if let Some(entry) = self.records.get_mut(&id)
            && entry.dirty
            && entry.job.status == status
        {
            let entry = Arc::make_mut(entry);
            entry.dirty = false;
            entry.delivery_error = error;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests;
