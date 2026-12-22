mod config;
mod jobs;
mod local;
mod mcp;
mod network;
mod service;
mod tls;
mod wan;
mod wire;

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use config::{Config, Side};
use jobs::{Book, Command, Kind};
use serde::Serialize;
use serde_json::{Value, json};
use std::{io::IsTerminal, net::Ipv4Addr, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{Mutex, Notify, watch};
use uuid::Uuid;
use wire::{Addresses, Resources};

#[derive(Clone, Serialize, Default)]
struct Link {
    online: bool,
    connected_at: Option<u64>,
    last_seen: Option<u64>,
    peer: Option<Addresses>,
    peer_resources: Option<Resources>,
    peer_changed_at: Option<u64>,
    revision: u64,
    error: Option<String>,
}
#[derive(Clone)]
struct Agent {
    dir: PathBuf,
    cfg: Arc<Config>,
    link: Arc<Mutex<Link>>,
    interfaces: watch::Receiver<Vec<String>>,
    wan: watch::Receiver<Vec<String>>,
    book: Arc<Mutex<Book>>,
    notify: Arc<Notify>,
}
impl Agent {
    fn addresses(&self) -> Addresses {
        Addresses {
            interfaces: self.interfaces.borrow().iter().take(256).cloned().collect(),
            wan: self.cfg.share_wan.then(|| self.wan.borrow().clone()),
        }
    }
    async fn command(&self, cmd: Command) -> Result<Value> {
        if let Command::Status = cmd {
            let link = self.link.lock().await.clone();
            let mut book = self.book.lock().await;
            book.expire()?;
            return Ok(json!({
                "node":self.cfg.side(), "local_ip":self.cfg.local_ip,"peer_ip":self.cfg.peer_ip,
                "addresses":self.addresses(), "resources":Resources::sample(), "link":link, "loopback":self.cfg.loopback,
                "unsent":book.records.values().filter(|e|e.dirty).count(),
                "inbox":book.records.values().filter(|e|e.job.origin!=self.cfg.side() && matches!(e.job.status,jobs::Status::Pending|jobs::Status::Accepted)).count()
            }));
        }
        let update = !matches!(cmd, Command::Inbox | Command::Job { .. });
        let result = self.book.lock().await.local(cmd)?;
        if update {
            self.notify.notify_one();
        }
        Ok(result)
    }
}

async fn run(
    dir: PathBuf,
    mut stop: watch::Receiver<bool>,
    ready: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let cfg = Config::read(&dir)?;
    match cfg.side() {
        Side::A => {
            tls::client(&dir)?;
        }
        Side::B => {
            tls::server(&dir)?;
        }
    }
    let data = dir.join("run");
    let lock = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.join("agent.lock"))?;
    lock.try_lock().context("agent already running")?;
    let (tx, interfaces) = watch::channel(Vec::new());
    let (wan_tx, wan) = watch::channel(Vec::new());
    let book = Book::open(data, cfg.side())?;
    let agent = Agent {
        dir,
        cfg: Arc::new(cfg),
        link: Default::default(),
        interfaces,
        wan,
        book: Arc::new(Mutex::new(book)),
        notify: Default::default(),
    };
    let pipe = local::open(&agent.cfg)?;
    ready()?;
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(network::watch(tx, stop.clone()));
    if agent.cfg.share_wan {
        tasks.spawn(wan::watch(wan_tx, stop.clone()));
    }
    let res = tokio::select! {
        _=stop.wait_for(|v|*v)=>Ok(()),
        r=local::listen(agent.clone(),pipe)=>r,
        r=wire::maintain(agent.clone())=>r,
    };
    tasks.shutdown().await;
    res
}

#[derive(Parser)]
#[command(
    version,
    about = "PC Control · Windows peer service for two paired Tailscale devices"
)]
struct Cli {
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Generate this PC's private identity and public device.pcpeer file.
    Init {
        #[arg(long)]
        local_ip: Ipv4Addr,
        #[arg(long)]
        operator_sid: String,
        #[arg(long, default_value_t = 47832)]
        port: u16,
        #[arg(long)]
        share_wan: bool,
        #[arg(long)]
        loopback: bool,
    },
    /// Pair using the other PC's trusted public .pcpeer file.
    Pair {
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        fingerprint: Option<String>,
    },
    /// Windows Service Control Manager entry point.
    Service,
    /// Foreground test worker (loopback only).
    Demo,
    /// Run a local MCP server on stdio.
    Mcp,
    Status,
    /// Print changes to the connection, addresses and queue counters.
    Watch,
    Inbox,
    Request {
        kind: Kind,
        instruction: String,
    },
    Job {
        id: Uuid,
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
        #[arg(long)]
        failed: bool,
    },
    Cancel {
        id: Uuid,
    },
    /// Interactive Windows OpenSSH terminal for the paired IP. Uses strict host-key checking.
    Ssh {
        user: String,
        #[arg(long)]
        identity: PathBuf,
        #[arg(long)]
        known_hosts: PathBuf,
    },
    /// Interactive SFTP to the paired PC using the same pinned SSH identity.
    Sftp {
        user: String,
        #[arg(long)]
        identity: PathBuf,
        #[arg(long)]
        known_hosts: PathBuf,
    },
    /// Print the embedded AI workflow instructions.
    Skill,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let dir = match cli.dir {
        Some(p) => p,
        None => PathBuf::from(std::env::var_os("ProgramData").context("missing ProgramData")?)
            .join("PCControl"),
    };
    match cli.action {
        Action::Init {
            local_ip,
            operator_sid,
            port,
            share_wan,
            loopback,
        } => {
            let cfg = Config {
                dial: None,
                peer_port: None,
                local_ip,
                peer_ip: None,
                operator_sid,
                port,
                share_wan,
                loopback,
                instance: Uuid::new_v4(),
            };
            println!("{}", cfg.init(&dir)?);
            Ok(())
        }
        Action::Pair { key, fingerprint } => config::pair(&dir, &key, fingerprint.as_deref()),
        Action::Service => service::dispatch(dir),
        Action::Skill => {
            print!("{}", include_str!("../skills/pc-control/SKILL.md"));
            Ok(())
        }
        Action::Ssh {
            user,
            identity,
            known_hosts,
        } => terminal(&Config::read(&dir)?, user, identity, known_hosts, false),
        Action::Sftp {
            user,
            identity,
            known_hosts,
        } => terminal(&Config::read(&dir)?, user, identity, known_hosts, true),
        action => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(execute(dir, action)),
    }
}

async fn execute(dir: PathBuf, action: Action) -> Result<()> {
    let request = match action {
        Action::Mcp => return mcp::serve(dir).await,
        Action::Demo => {
            ensure!(
                Config::read(&dir)?.loopback,
                "demo requires --loopback initialization"
            );
            let (tx, stop) = watch::channel(false);
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                let _ = tx.send(true);
            });
            return run(dir, stop, || Ok(())).await;
        }
        Action::Watch => {
            let mut prev = Value::Null;
            loop {
                let mut v = local::call(&dir, json!({"op":"status"})).await?;
                if let Some(l) = v["link"].as_object_mut() {
                    l.remove("last_seen");
                    l.remove("peer_resources");
                }
                if let Some(map) = v.as_object_mut() {
                    map.remove("resources");
                }
                if v != prev {
                    println!("{v}");
                    prev = v;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        Action::Status => json!({"op":"status"}),
        Action::Inbox => json!({"op":"inbox"}),
        Action::Job { id } => json!({"op":"job","id":id}),
        Action::Request { kind, instruction } => {
            json!({"op":"request","kind":kind,"instruction":instruction})
        }
        Action::Approve { id } => {
            ensure!(
                std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
                "approval requires an interactive terminal"
            );
            let pending = local::call(&dir, json!({"op":"job","id":id})).await?;
            ensure!(pending["job"]["status"] == "pending", "request not pending");
            println!(
                "Untrusted peer request\n{}\nAccept this request? Type YES to confirm.",
                serde_json::to_string_pretty(&pending["job"])?
            );
            let mut s = String::new();
            std::io::stdin().read_line(&mut s)?;
            ensure!(s.trim() == "YES", "not approved");
            json!({"op":"approve","id":id})
        }
        Action::Reject { id } => json!({"op":"reject","id":id}),
        Action::Finish { id, result, failed } => {
            json!({"op":"finish","id":id,"result":result,"success":!failed})
        }
        Action::Cancel { id } => json!({"op":"cancel","id":id}),
        _ => unreachable!(),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&local::call(&dir, request).await?)?
    );
    Ok(())
}

fn terminal(
    cfg: &Config,
    user: String,
    identity: PathBuf,
    known_hosts: PathBuf,
    sftp: bool,
) -> Result<()> {
    ensure!(
        !cfg.loopback && std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "SSH requires an operator terminal"
    );
    ensure!(
        !user.is_empty()
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "invalid user"
    );
    let known = std::path::absolute(known_hosts)?;
    let key = std::path::absolute(identity)?;
    ensure!(
        known.is_file() && key.is_file(),
        "provide an existing private key and previously verified known_hosts"
    );
    let hosts = known
        .to_str()
        .context("known_hosts path")?
        .replace('\\', "/");
    ensure!(
        !hosts.contains(['"', '%', '$', '\n', '\r']),
        "unsupported known_hosts path"
    );
    let ssh = PathBuf::from(std::env::var_os("SystemRoot").context("missing SystemRoot")?).join(
        if sftp {
            "System32/OpenSSH/sftp.exe"
        } else {
            "System32/OpenSSH/ssh.exe"
        },
    );
    let status = std::process::Command::new(ssh)
        .args([
            "-F",
            "NUL",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "GlobalKnownHostsFile=NUL",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "PreferredAuthentications=publickey",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "ConnectTimeout=10",
        ])
        .arg("-o")
        .arg(format!("UserKnownHostsFile=\"{hosts}\""))
        .arg("-i")
        .arg(key)
        .arg("-o")
        .arg(format!("BindAddress={}", cfg.local_ip))
        .arg("-o")
        .arg(format!("User={user}"))
        .arg(cfg.peer().to_string())
        .status()?;
    if !status.success() {
        bail!("OpenSSH exited with {status}")
    }
    Ok(())
}
