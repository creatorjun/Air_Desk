//! Single full-duplex transport. Certificate order determines who dials, independent of the operator.
use crate::{
    Agent,
    application::{Jobs, Receipt, Update},
    framing::{read, write, write_many},
    jobs::{DeliveryError, Job, Side, Status, now},
    tls,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::mpsc,
    time::{Instant, MissedTickBehavior, interval_at, sleep, timeout},
};
use tokio_rustls::TlsStream;
use uuid::Uuid;
const LIMIT: usize = 64 * 1024;
const DEADLINE: Duration = Duration::from_secs(20);
const HEARTBEAT: Duration = Duration::from_secs(5);
const BATCH: usize = 64;

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Addresses {
    pub interfaces: Vec<String>,
    pub wan: Option<Vec<String>>,
}
impl Addresses {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.interfaces.len() <= 256 && self.wan.as_ref().is_none_or(|v| v.len() <= 2),
            "too many IP addresses"
        );
        for s in self.interfaces.iter().chain(self.wan.iter().flatten()) {
            s.parse::<IpAddr>()?;
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    logical_cpus: usize,
    ram_mib: Option<u64>,
    available_mib: Option<u64>,
}
impl Resources {
    pub fn sample() -> Self {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: the caller supplies a writable, correctly sized structure.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
        Self {
            logical_cpus: std::thread::available_parallelism().map_or(1, usize::from),
            ram_mib: ok.then_some(status.ullTotalPhys >> 20),
            available_mib: ok.then_some(status.ullAvailPhys >> 20),
        }
    }
}
#[derive(Serialize, Deserialize)]
enum Packet {
    Hello {
        version: u8,
        side: Side,
        address: Ipv4Addr,
        #[serde(default)]
        files: bool,
    },
    State(Addresses, Resources),
    Job(Job),
    Ack(Uuid, Status),
    Nack(Uuid, Status, DeliveryError),
    File(crate::files::Frame),
}

impl From<Receipt> for Packet {
    fn from(receipt: Receipt) -> Self {
        match receipt {
            Receipt::Ack(id, status) => Self::Ack(id, status),
            Receipt::Nack(id, status, error) => Self::Nack(id, status, error),
        }
    }
}

// A job's payload is immutable within a status. Keep at most the current
// dirty snapshot and forget it on reconnect. The ledger owns all retries.
#[derive(Default)]
struct Sent(HashMap<Uuid, Status>);

impl Sent {
    fn select(&mut self, mut dirty: Vec<Job>, retry: bool) -> Vec<Job> {
        let current = dirty.iter().map(|j| (j.id, j.status)).collect();
        if !retry {
            dirty.retain(|j| self.0.get(&j.id) != Some(&j.status));
        }
        self.0 = current;
        dirty
    }
}

async fn connect(a: &Agent) -> Result<TlsStream<TcpStream>> {
    let c = &a.cfg;
    let tls = match c.side() {
        Side::A => {
            let socket = TcpSocket::new_v4()?;
            socket.bind((c.local_ip, 0).into())?;
            let tcp = timeout(
                Duration::from_secs(6),
                socket.connect((c.peer(), c.remote_port()).into()),
            )
            .await??;
            tcp.set_nodelay(true)?;
            let client = tls::client(&a.dir)?;
            let conn = timeout(
                Duration::from_secs(6),
                client.connect(tls::SERVER_NAME.try_into()?, tcp),
            )
            .await??;
            tls::check_peer(&a.dir, conn.get_ref().1.peer_certificates())?;
            TlsStream::Client(conn)
        }
        Side::B => {
            let auth = tls::server(&a.dir)?;
            let listener = TcpListener::bind((c.local_ip, c.port)).await?;
            loop {
                let (tcp, addr) = listener.accept().await?;
                if addr.ip() != c.peer() {
                    continue;
                }
                tcp.set_nodelay(true)?;
                let conn = timeout(Duration::from_secs(6), auth.accept(tcp)).await??;
                tls::check_peer(&a.dir, conn.get_ref().1.peer_certificates())?;
                break TlsStream::Server(conn);
            }
        }
    };
    Ok(tls)
}

// One reader owns the stream until the session ends. The queues only carry
// complete frames, so a pending ledger commit never interrupts a partial read.
async fn read_packets(
    mut r: impl AsyncRead + Unpin,
    link: &tokio::sync::Mutex<crate::Link>,
    updates: mpsc::Sender<Update>,
    transfers: Option<&crate::files::Transfers>,
) -> Result<()> {
    loop {
        let packet: Packet = timeout(DEADLINE, read(&mut r, LIMIT))
            .await
            .context("heartbeat timeout")??;
        let update = {
            let mut link = link.lock().await;
            link.last_seen = Some(now());
            match packet {
                Packet::Hello { .. } => anyhow::bail!("duplicate hello"),
                Packet::File(frame) => {
                    drop(link);
                    transfers
                        .context("file transfer not negotiated")?
                        .receive(frame)
                        .await?;
                    continue;
                }
                Packet::State(info, resources) => {
                    info.validate()?;
                    link.peer_resources = Some(resources);
                    if link.peer.as_ref() != Some(&info) {
                        link.peer = Some(info);
                        link.peer_changed_at = Some(now());
                        link.revision += 1;
                    }
                    continue;
                }
                Packet::Job(job) => Update::Job(job),
                Packet::Ack(id, status) => Update::Ack(id, status, None),
                Packet::Nack(id, status, error) => Update::Ack(id, status, Some(error)),
            }
        };
        updates.send(update).await.context("update queue closed")?;
    }
}

async fn apply_updates(
    book: &Jobs,
    mut updates: mpsc::Receiver<Update>,
    replies: mpsc::Sender<Vec<Receipt>>,
) -> Result<()> {
    loop {
        let mut batch = Vec::new();
        if updates.recv_many(&mut batch, BATCH).await == 0 {
            return Ok(());
        }
        // A failed commit produces no receipts. The sender keeps its dirty
        // records and retries at the next heartbeat or when it reconnects.
        if let Ok(receipts) = book.remote(batch).await
            && !receipts.is_empty()
        {
            replies
                .send(receipts)
                .await
                .context("receipt queue closed")?;
        }
    }
}

enum Wake {
    Heartbeat,
    Jobs,
    Addresses,
    Replies(Vec<Receipt>),
    File(crate::files::Frame),
}

async fn write_packets(
    a: &Agent,
    mut w: impl AsyncWrite + Unpin,
    mut replies: mpsc::Receiver<Vec<Receipt>>,
    mut files: Option<mpsc::Receiver<crate::files::Frame>>,
) -> Result<()> {
    let mut timer = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut interfaces = a.interfaces.clone();
    let mut wan = a.wan.clone();
    let mut sent = Sent::default();
    let mut event = Wake::Heartbeat;
    loop {
        if matches!(event, Wake::Heartbeat | Wake::Addresses) {
            let state = Packet::State(a.addresses(), Resources::sample());
            timeout(DEADLINE, write(&mut w, &state, LIMIT)).await??;
        }
        match event {
            Wake::File(frame) => {
                timeout(DEADLINE, write(&mut w, &Packet::File(frame), LIMIT)).await??;
            }
            Wake::Replies(receipts) => {
                let packets = receipts.into_iter().map(Packet::from);
                timeout(DEADLINE, write_many(&mut w, packets, LIMIT)).await??;
            }
            Wake::Heartbeat | Wake::Jobs => {
                if let Ok(dirty) = a.book.pending().await {
                    let jobs = sent.select(dirty, matches!(event, Wake::Heartbeat));
                    if !jobs.is_empty() {
                        let packets = jobs.into_iter().map(Packet::Job);
                        timeout(DEADLINE, write_many(&mut w, packets, LIMIT)).await??;
                    }
                }
            }
            Wake::Addresses => {}
        }
        event = tokio::select! {
            Some(frame) = async {
                match &mut files {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => Wake::File(frame),
            Some(batch) = replies.recv() => Wake::Replies(batch),
            _ = timer.tick() => Wake::Heartbeat,
            Ok(()) = interfaces.changed() => Wake::Addresses,
            Ok(()) = wan.changed() => Wake::Addresses,
            _ = a.book.outgoing.notified() => Wake::Jobs,
        };
    }
}

async fn exchange(a: &Agent, mut stream: TlsStream<TcpStream>) -> Result<()> {
    let cfg = &a.cfg;
    let enabled = timeout(Duration::from_secs(6), async {
        let hello = Packet::Hello {
            version: 1,
            side: cfg.side(),
            address: cfg.advertise_ip,
            files: true,
        };
        write(&mut stream, &hello, LIMIT).await?;
        let peer: Packet = read(&mut stream, LIMIT).await?;
        match peer {
            Packet::Hello {
                version: 1,
                side,
                address,
                files,
            } if side != cfg.side() && address == cfg.peer() => Ok(files),
            _ => anyhow::bail!("unexpected protocol version, side or address"),
        }
    })
    .await??;
    let files = if enabled {
        Some(a.transfers.session().await)
    } else {
        None
    };
    {
        let mut link = a.link.lock().await;
        link.online = true;
        link.files = enabled;
        link.connected_at = Some(now());
        link.last_seen = Some(now());
        link.error = None;
    }
    let (r, w) = tokio::io::split(stream);
    let (tx, updates) = mpsc::channel(BATCH);
    let (replies, rx) = mpsc::channel(4);
    // Backpressure is local to this connection. No tasks outlive a reconnect.
    tokio::try_join!(
        read_packets(r, &a.link, tx, enabled.then_some(&a.transfers)),
        apply_updates(&a.book, updates, replies),
        write_packets(a, w, rx, files),
    )?;
    Ok(())
}

pub async fn maintain(a: Agent) -> Result<()> {
    let mut delay = 1;
    let mut ips = a.interfaces.clone();
    loop {
        let result = match connect(&a).await {
            Ok(conn) => exchange(&a, conn).await,
            Err(e) => Err(e),
        };
        a.transfers.disconnect().await;
        {
            let mut l = a.link.lock().await;
            if l.online {
                delay = 1
            }
            l.online = false;
            l.files = false;
            l.error = result
                .err()
                .map(|e| e.to_string().chars().take(240).collect());
        }
        tokio::select! {
            _=sleep(Duration::from_secs(delay))=>{delay=(delay*2).min(10);},
            Ok(())=ips.changed()=>{delay=1;},
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn notifications_send_changes_heartbeat_and_reconnect_retry_all() {
        let mut sent = Sent::default();
        let mut a = Job {
            id: Uuid::new_v4(),
            origin: Side::A,
            kind: crate::jobs::Kind::Note,
            instruction: "read message".into(),
            created: now(),
            status: Status::Pending,
            result: None,
        };
        let b = Job {
            id: Uuid::new_v4(),
            ..a.clone()
        };
        assert_eq!(sent.select(vec![a.clone()], false), [a.clone()]);
        assert_eq!(
            sent.select(vec![a.clone(), b.clone()], false),
            std::slice::from_ref(&b)
        );
        assert!(sent.select(vec![a.clone(), b.clone()], false).is_empty());
        a.status = Status::Cancelled;
        let dirty = vec![a.clone(), b];
        assert_eq!(sent.select(dirty.clone(), false), [a]);
        assert_eq!(sent.select(dirty.clone(), true), dirty);
        assert_eq!(Sent::default().select(dirty.clone(), false), dirty);
        sent.select(Vec::new(), false);
        assert!(sent.0.is_empty());
    }

    #[tokio::test]
    async fn partial_prefix_and_full_queue_preserve_receipt_order() -> Result<()> {
        let (mut client, server) = tokio::io::duplex(4096);
        let (tx, mut rx) = mpsc::channel(1);
        let id = Uuid::new_v4();
        let link = tokio::sync::Mutex::default();
        let reader = read_packets(server, &link, tx, None);
        let exercise = async {
            let ack = Packet::from(Receipt::Ack(id, Status::Pending));
            let nack = Packet::from(Receipt::Nack(
                id,
                Status::Cancelled,
                DeliveryError::IdentityConflict,
            ));
            let mut next = Vec::new();
            write_many(&mut next, [&nack, &ack, &nack], LIMIT).await?;
            write(&mut client, &ack, LIMIT).await?;
            client.write_all(&next[..2]).await?;
            assert!(
                matches!(rx.recv().await, Some(Update::Ack(i, Status::Pending, None)) if i == id)
            );
            // The reader now owns an incomplete length prefix. Finish it and
            // overfill a one-slot channel without dropping any receipts.
            client.write_all(&next[2..]).await?;
            for negative in [true, false, true] {
                let Some(Update::Ack(i, status, error)) = rx.recv().await else {
                    anyhow::bail!("expected a receipt");
                };
                assert_eq!(i, id);
                if negative {
                    assert_eq!(status, Status::Cancelled);
                    assert_eq!(error, Some(DeliveryError::IdentityConflict));
                } else {
                    assert_eq!(status, Status::Pending);
                    assert_eq!(error, None);
                }
            }
            Ok(())
        };
        tokio::select! {
            result = reader => result,
            result = timeout(Duration::from_secs(2), exercise) => result?,
        }
    }

    #[test]
    fn untrusted_address_is_not_text() {
        assert!(
            Addresses {
                interfaces: vec!["not an address".into()],
                wan: None
            }
            .validate()
            .is_err()
        );
    }
}
