//! Single full-duplex transport. Certificate order determines who dials, independent of the operator.
use crate::{
    Agent,
    config::Side,
    jobs::{Book, DeliveryError, Job, ReceiveError, Status, now},
    tls,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::mpsc,
    time::{interval, sleep, timeout},
};
use tokio_rustls::TlsStream;
use uuid::Uuid;
const LIMIT: usize = 64 * 1024;
const DEADLINE: Duration = Duration::from_secs(20);

pub async fn read<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R, limit: usize) -> Result<T> {
    let n = r.read_u32().await? as usize;
    ensure!((1..=limit).contains(&n), "invalid frame size");
    let mut buf = vec![0; n];
    r.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
pub async fn write<W: AsyncWrite + Unpin, T: Serialize>(
    w: &mut W,
    value: &T,
    limit: usize,
) -> Result<()> {
    let buf = serde_json::to_vec(value)?;
    ensure!(buf.len() <= limit, "frame too large");
    w.write_u32(buf.len() as u32).await?;
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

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
    },
    State(Addresses, Resources),
    Job(Job),
    Ack(Uuid, Status),
    Nack(Uuid, Status, DeliveryError),
}

fn job_reply(book: &mut Book, job: Job) -> Option<Packet> {
    let (id, status) = (job.id, job.status);
    match book.receive(job) {
        Ok(()) => Some(Packet::Ack(id, status)),
        Err(ReceiveError::Nack(reason)) => Some(Packet::Nack(id, status, reason)),
        // Withhold the receipt on temporary errors. The peer retains the
        // dirty record and resends it on the next heartbeat.
        Err(ReceiveError::Retry) => None,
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

async fn exchange(a: &Agent, mut stream: TlsStream<TcpStream>) -> Result<()> {
    let cfg = &a.cfg;
    timeout(Duration::from_secs(6),async{
        write(&mut stream,&Packet::Hello{version:1,side:cfg.side(),address:cfg.local_ip},LIMIT).await?;
        let p:Packet=read(&mut stream,LIMIT).await?;
        ensure!(matches!(p,Packet::Hello{version:1,side,address} if side!=cfg.side() && address==cfg.peer()),"unexpected protocol version, side or address");
        Ok::<_,anyhow::Error>(())
    }).await??;
    {
        let mut l = a.link.lock().await;
        l.online = true;
        l.connected_at = Some(now());
        l.last_seen = Some(now());
        l.error = None;
    }
    let (mut r, mut w) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel(256);
    // Never cancel a partially read length prefix to send a heartbeat.
    let reader = async {
        loop {
            let packet: Packet = timeout(DEADLINE, read(&mut r, LIMIT))
                .await
                .context("heartbeat timeout")??;
            a.link.lock().await.last_seen = Some(now());
            match packet {
                Packet::Hello { .. } => anyhow::bail!("duplicate hello"),
                Packet::State(info, resources) => {
                    info.validate()?;
                    let mut l = a.link.lock().await;
                    l.peer_resources = Some(resources);
                    if l.peer.as_ref() != Some(&info) {
                        l.peer = Some(info);
                        l.peer_changed_at = Some(now());
                        l.revision += 1;
                    }
                }
                Packet::Job(job) => {
                    let reply = job_reply(&mut *a.book.lock().await, job);
                    if let Some(reply) = reply {
                        tx.try_send(reply).context("ack queue full")?;
                    }
                }
                // A failed local commit leaves the record dirty and retryable.
                Packet::Ack(id, status) => {
                    let _ = a.book.lock().await.ack(id, status, None);
                }
                Packet::Nack(id, status, error) => {
                    let _ = a.book.lock().await.ack(id, status, Some(error));
                }
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let writer = async {
        let mut timer = interval(Duration::from_secs(5));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut interfaces = a.interfaces.clone();
        let mut wan = a.wan.clone();
        loop {
            let packet = tokio::select! {
                Some(ack)=rx.recv()=>Some(ack),
                _=timer.tick()=>None,
                Ok(())=interfaces.changed()=>Some(Packet::State(a.addresses(),Resources::sample())),
                Ok(())=wan.changed()=>Some(Packet::State(a.addresses(),Resources::sample())),
                _=a.notify.notified()=>None,
            };
            if let Some(p) = packet {
                timeout(DEADLINE, write(&mut w, &p, LIMIT)).await??;
            } else {
                timeout(
                    DEADLINE,
                    write(
                        &mut w,
                        &Packet::State(a.addresses(), Resources::sample()),
                        LIMIT,
                    ),
                )
                .await??;
                let pending = {
                    let mut book = a.book.lock().await;
                    // Retry failed housekeeping without sending expired work
                    // or dropping the link.
                    if book.expire().is_err() {
                        continue;
                    }
                    book.records
                        .values()
                        .filter(|e| e.dirty)
                        .map(|e| e.job.clone())
                        .collect::<Vec<_>>()
                };
                for job in pending {
                    timeout(DEADLINE, write(&mut w, &Packet::Job(job), LIMIT)).await??;
                }
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! { res=reader=>res,res=writer=>res }
}

pub async fn maintain(a: Agent) -> Result<()> {
    let mut delay = 1;
    let mut ips = a.interfaces.clone();
    loop {
        let result = match connect(&a).await {
            Ok(conn) => exchange(&a, conn).await,
            Err(e) => Err(e),
        };
        {
            let mut l = a.link.lock().await;
            if l.online {
                delay = 1
            }
            l.online = false;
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
    #[test]
    fn negative_receipt_is_per_job_and_storage_errors_remain_retryable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-created-yet");
        let mut main = Book::open(path.clone(), Side::A).unwrap();
        let mut job = Job {
            id: Uuid::new_v4(),
            origin: Side::A,
            kind: crate::jobs::Kind::Note,
            instruction: "read message".into(),
            created: now(),
            status: Status::Rejected,
            result: None,
        };
        let reply = job_reply(&mut main, job.clone()).unwrap();
        let encoded = serde_json::to_vec(&reply).unwrap();
        assert!(matches!(
            serde_json::from_slice::<Packet>(&encoded).unwrap(),
            Packet::Nack(id, Status::Rejected, DeliveryError::UnknownJob) if id == job.id
        ));
        job.id = Uuid::new_v4();
        job.origin = Side::B;
        job.status = Status::Pending;
        assert!(job_reply(&mut main, job.clone()).is_none());
        assert!(main.records.is_empty());
        std::fs::create_dir(path).unwrap();
        assert!(matches!(
            job_reply(&mut main, job.clone()),
            Some(Packet::Ack(id, Status::Pending)) if id == job.id
        ));
        assert_eq!(main.records[&job.id].job, job);
    }

    #[tokio::test]
    async fn limit_before_allocation() {
        assert!(
            read::<_, Packet>(&mut &u32::MAX.to_be_bytes()[..], LIMIT)
                .await
                .is_err()
        );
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
