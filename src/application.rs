//! Single owner for the job ledger. All observable replies follow the commit
//! that made them true. Slow storage never blocks a Tokio I/O worker.
use crate::jobs::{
    Book, Command, DeliveryError, Job, ReceiveError, Records, Side, Status, View, now,
};
use anyhow::{Context, Result};
use std::{sync::Arc, time::Duration};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use uuid::Uuid;

pub trait Store: Send + 'static {
    fn load(&self) -> Result<Records>;
    fn save(&mut self, records: &Records) -> Result<()>;
}

pub enum Update {
    Job(Job),
    Ack(Uuid, Status, Option<DeliveryError>),
}
#[derive(Debug, PartialEq, Eq)]
pub enum Receipt {
    Ack(Uuid, Status),
    Nack(Uuid, Status, DeliveryError),
}

enum Request {
    Local(Command),
    Remote(Vec<Update>),
    Pending,
}
enum Reply {
    Local(View),
    Receipts(Vec<Receipt>),
    Pending(Vec<Job>),
}
struct Call {
    request: Request,
    reply: oneshot::Sender<Result<Reply>>,
}

const CAPACITY: usize = 128;
const BATCH: usize = 64;
#[derive(Clone)]
pub struct Jobs {
    tx: mpsc::Sender<Call>,
    inbox: watch::Receiver<()>,
    pub outgoing: Arc<Notify>,
}

impl Jobs {
    pub fn start(mut store: impl Store, side: Side) -> Result<(Self, tokio::task::JoinHandle<()>)> {
        let mut book = Book::restore(side, store.load()?, now())?;
        let (tx, mut rx) = mpsc::channel(CAPACITY);
        let (changed, inbox) = watch::channel(());
        let outgoing = Arc::new(Notify::new());
        let signal = outgoing.clone();
        let handle = tokio::task::spawn_blocking(move || {
            let mut batch = Vec::with_capacity(BATCH);
            while rx.blocking_recv_many(&mut batch, BATCH) != 0 {
                process(&mut store, &mut book, &mut batch, now(), &signal, &changed);
            }
        });
        Ok((
            Self {
                tx,
                inbox,
                outgoing,
            },
            handle,
        ))
    }

    async fn ask(&self, request: Request) -> Result<Reply> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(Call { request, reply })
            .await
            .map_err(|_| anyhow::anyhow!("ledger stopped"))?;
        answer.await.context("ledger worker stopped")?
    }
    pub async fn local(&self, cmd: Command) -> Result<View> {
        let Reply::Local(view) = self.ask(Request::Local(cmd)).await? else {
            unreachable!()
        };
        Ok(view)
    }
    pub async fn remote(&self, updates: Vec<Update>) -> Result<Vec<Receipt>> {
        let Reply::Receipts(receipts) = self.ask(Request::Remote(updates)).await? else {
            unreachable!()
        };
        Ok(receipts)
    }
    pub async fn pending(&self) -> Result<Vec<Job>> {
        let Reply::Pending(jobs) = self.ask(Request::Pending).await? else {
            unreachable!()
        };
        Ok(jobs)
    }

    pub async fn wait(&self, duration: Duration) -> Result<View> {
        let deadline = tokio::time::Instant::now() + duration;
        let mut changes = self.inbox.clone();
        loop {
            // Subscribe before reading, including when a commit races the read.
            changes.borrow_and_update();
            let view = self.local(Command::Inbox).await?;
            if !matches!(&view, View::Inbox { jobs } if jobs.is_empty()) {
                return Ok(view);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Err(_) => return Ok(view),
                Ok(result) => result.context("ledger stopped")?,
            }
        }
    }
}

#[derive(Default)]
struct Changes {
    save: bool,
    outgoing: bool,
    incoming: bool,
}

impl Changes {
    fn apply(&mut self, book: &mut Book, request: Request, at: u64) -> Result<Reply> {
        match request {
            Request::Local(cmd) => {
                let write = cmd.writes();
                let view = book.local(cmd, at)?;
                self.save |= write;
                self.outgoing |= write;
                Ok(Reply::Local(view))
            }
            Request::Pending => Ok(Reply::Pending(book.pending())),
            Request::Remote(updates) => {
                let mut receipts = Vec::new();
                for update in updates {
                    match update {
                        Update::Job(job) => {
                            let (id, status) = (job.id, job.status);
                            match book.receive(job, at) {
                                Ok(modified) => {
                                    self.save |= modified;
                                    self.incoming |= modified && status == Status::Pending;
                                    receipts.push(Receipt::Ack(id, status));
                                }
                                Err(ReceiveError::Nack(reason)) => {
                                    receipts.push(Receipt::Nack(id, status, reason))
                                }
                                Err(ReceiveError::Retry) => {}
                            }
                        }
                        Update::Ack(id, status, reason) => {
                            self.save |= book.ack(id, status, reason)
                        }
                    }
                }
                Ok(Reply::Receipts(receipts))
            }
        }
    }
}

fn process(
    store: &mut impl Store,
    book: &mut Book,
    batch: &mut Vec<Call>,
    at: u64,
    outgoing: &Notify,
    inbox: &watch::Sender<()>,
) {
    let expire = book.needs_expiry(at);
    let write = batch.iter().any(|call| match &call.request {
        Request::Local(cmd) => cmd.writes(),
        Request::Remote(_) => true,
        Request::Pending => false,
    });
    if !expire && !write {
        for call in batch.drain(..) {
            let _ = call
                .reply
                .send(Changes::default().apply(book, call.request, at));
        }
        return;
    }
    let mut staged = book.clone();
    if expire {
        staged.expire(at);
    }
    let mut changes = Changes {
        save: expire,
        ..Default::default()
    };
    let results: Vec<_> = batch
        .drain(..)
        .map(|call| (call.reply, changes.apply(&mut staged, call.request, at)))
        .collect();
    if changes.save {
        if let Err(err) = store.save(staged.records()) {
            // Discard all observations of the tentative state, including
            // duplicate receipts and queries following a failed mutation.
            for (reply, _) in results {
                let _ = reply.send(Err(anyhow::anyhow!("ledger commit failed: {err}")));
            }
            return;
        }
        *book = staged;
        if changes.outgoing {
            outgoing.notify_one();
        }
        if changes.incoming {
            inbox.send_replace(());
        }
    }
    for (reply, result) in results {
        let _ = reply.send(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::Kind;
    use crate::storage::JsonStore;
    use tokio::time::timeout;

    #[derive(Default)]
    struct Memory {
        writes: usize,
        fail: bool,
    }
    impl Store for Memory {
        fn load(&self) -> Result<Records> {
            Ok(Records::new())
        }
        fn save(&mut self, _: &Records) -> Result<()> {
            self.writes += 1;
            anyhow::ensure!(!self.fail, "simulated disk failure");
            Ok(())
        }
    }
    fn note() -> Job {
        Job {
            id: Uuid::new_v4(),
            origin: Side::B,
            kind: Kind::Note,
            instruction: "read".into(),
            created: now(),
            status: Status::Pending,
            result: None,
        }
    }
    fn execute(store: &mut Memory, book: &mut Book, commands: Vec<Request>) -> Vec<Result<Reply>> {
        let mut batch = vec![];
        let mut answers = vec![];
        for request in commands {
            let (reply, rx) = oneshot::channel();
            batch.push(Call { request, reply });
            answers.push(rx);
        }
        process(
            store,
            book,
            &mut batch,
            now(),
            &Notify::new(),
            &watch::channel(()).0,
        );
        answers
            .into_iter()
            .map(|mut answer| answer.try_recv().unwrap())
            .collect()
    }
    #[test]
    fn commit_once_and_discard_tentative_reads_and_receipts_on_failure() -> Result<()> {
        let mut store = Memory {
            fail: true,
            ..Default::default()
        };
        let mut book = Book::restore(Side::A, store.load()?, now())?;
        let job = note();
        let calls = || {
            vec![
                Request::Local(Command::Request {
                    kind: Kind::Task,
                    instruction: "outgoing".into(),
                }),
                Request::Remote(vec![Update::Job(job.clone()), Update::Job(job.clone())]),
                Request::Local(Command::Job { id: job.id }),
                Request::Pending,
            ]
        };
        let failed = execute(&mut store, &mut book, calls());
        assert!(failed.iter().all(Result::is_err));
        assert_eq!(store.writes, 1);
        assert!(book.records().is_empty());
        store.fail = false;
        let ok = execute(&mut store, &mut book, calls());
        assert!(ok.iter().all(Result::is_ok));
        assert!(matches!(&ok[1],Ok(Reply::Receipts(acks)) if acks.len()==2));
        assert_eq!(book.records().len(), 2);
        assert_eq!(store.writes, 2);
        let mut conflict = job.clone();
        conflict.instruction = "changed".into();
        let replay = execute(
            &mut store,
            &mut book,
            vec![Request::Remote(vec![
                Update::Job(job.clone()),
                Update::Job(conflict),
            ])],
        );
        assert!(
            matches!(&replay[0],Ok(Reply::Receipts(acks)) if *acks==[Receipt::Ack(job.id,Status::Pending), Receipt::Nack(job.id,Status::Pending,DeliveryError::IdentityConflict)])
        );
        assert_eq!(store.writes, 2);
        Ok(())
    }

    #[tokio::test]
    async fn waiters_observe_only_committed_inbox_entries() -> Result<()> {
        let (jobs, worker) = Jobs::start(Memory::default(), Side::A)?;
        assert!(matches!(jobs.wait(Duration::ZERO).await?,View::Inbox{jobs} if jobs.is_empty()));
        let a = jobs.wait(Duration::from_secs(10));
        let b = jobs.wait(Duration::from_secs(10));
        let job = note();
        let send = async {
            tokio::task::yield_now().await;
            jobs.remote(vec![Update::Job(job.clone())]).await
        };
        let (a, b, _) = timeout(Duration::from_secs(2), async {
            tokio::try_join!(a, b, send)
        })
        .await??;
        for view in [a, b] {
            assert!(matches!(view,View::Inbox{jobs} if jobs.len()==1 && jobs[0].job==job));
        }
        drop(jobs);
        worker.await?;
        Ok(())
    }

    #[tokio::test]
    async fn negative_receipts_and_exclusive_store_survive_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let open = || JsonStore::open(dir.path().into());
        let (jobs, worker) = Jobs::start(open()?, Side::A)?;
        assert!(open().is_err());
        let View::Entry(entry) = jobs
            .local(Command::Request {
                kind: Kind::Note,
                instruction: "sample".into(),
            })
            .await?
        else {
            unreachable!()
        };
        let id = entry.job.id;
        jobs.remote(vec![Update::Ack(
            id,
            Status::Pending,
            Some(DeliveryError::InvalidJob),
        )])
        .await?;
        drop(jobs);
        worker.await?;
        let (reopened, worker) = Jobs::start(open()?, Side::A)?;
        let View::Entry(entry) = reopened.local(Command::Job { id }).await? else {
            unreachable!()
        };
        assert_eq!(
            serde_json::to_value(entry)?["delivery_error"],
            "invalid_job"
        );
        assert!(reopened.pending().await?.is_empty());
        drop(reopened);
        worker.await?;
        Ok(())
    }
}
