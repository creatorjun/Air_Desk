//! Local CLI and MCP only. No TCP listener and no remote pipe access.
use crate::{
    Agent,
    config::Config,
    framing::{read, write},
    jobs::Command,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, mem, os::windows::io::AsRawHandle, path::Path, ptr, time::Duration};
use tokio::task::JoinSet;
use tokio::{
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    time::{sleep, timeout},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES,
    },
    System::Pipes::GetNamedPipeServerProcessId,
};

fn name(cfg: &Config) -> String {
    format!(r"\\.\pipe\AirDesk-{}", cfg.instance)
}
fn server(cfg: &Config, first: bool) -> Result<NamedPipeServer> {
    let sd = format!(
        "D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GRGW;;;{})\0",
        cfg.operator_sid
    )
    .encode_utf16()
    .collect::<Vec<_>>();
    let mut descriptor = ptr::null_mut();
    // SAFETY: config validates the numeric SID. The OS copies the DACL during creation.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sd.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let mut attr = SECURITY_ATTRIBUTES {
            nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let pipe = ServerOptions::new()
            .reject_remote_clients(true)
            .first_pipe_instance(first)
            .create_with_security_attributes_raw(name(cfg), ptr::from_mut(&mut attr).cast());
        LocalFree(descriptor);
        Ok(pipe?)
    }
}

pub fn open(cfg: &Config) -> Result<NamedPipeServer> {
    server(cfg, true)
}
#[derive(Serialize)]
#[serde(untagged)]
enum Response {
    Value { value: Value },
    Error { error: String },
}

const TIMEOUT: Duration = Duration::from_secs(8);
const WAIT_TIMEOUT: Duration = Duration::from_secs(28);
const MAX_REQUEST: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Control(Command),
    Transfer(TransferRequest),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TransferRequest {
    file: Value,
}

async fn handle(
    agent: Agent,
    mut pipe: NamedPipeServer,
    waits: std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<()> {
    let req = timeout(TIMEOUT, read::<_, Request>(&mut pipe, MAX_REQUEST)).await??;
    let result = match req {
        Request::Transfer(t) => timeout(TIMEOUT, agent.transfers.call(t.file)).await?,
        Request::Control(Command::Wait) => match waits.try_acquire() {
            Ok(_permit) => timeout(WAIT_TIMEOUT, agent.command(Command::Wait)).await?,
            Err(_) => Err(anyhow::anyhow!("too many active inbox waits")),
        },
        Request::Control(cmd) => timeout(TIMEOUT, agent.command(cmd)).await?,
    };
    let reply = match result {
        Ok(value) => Response::Value { value },
        Err(err) => Response::Error {
            error: err.to_string(),
        },
    };
    timeout(TIMEOUT, write(&mut pipe, &reply, MAX_RESPONSE)).await??;
    // Keep the pipe alive until the client has consumed the response.
    let _ = timeout(TIMEOUT, tokio::io::AsyncReadExt::read_u8(&mut pipe)).await;
    Ok(())
}

pub async fn listen(agent: Agent, mut next: NamedPipeServer) -> Result<()> {
    let mut clients = JoinSet::new();
    let waits = std::sync::Arc::new(tokio::sync::Semaphore::new(16));
    loop {
        while clients.try_join_next().is_some() {}
        if clients.len() >= 64 {
            clients.join_next().await;
        }
        next.connect().await?;
        let pipe = next;
        next = server(&agent.cfg, false)?;
        clients.spawn(handle(agent.clone(), pipe, waits.clone()));
    }
}

const MAX_RESPONSE: usize = 3 * 1024 * 1024;
fn verify_service(pipe: &tokio::net::windows::named_pipe::NamedPipeClient) -> Result<()> {
    use windows_service::{
        service::{ServiceAccess, ServiceState},
        service_manager::{ServiceManager, ServiceManagerAccess},
    };
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service("AirDesk", ServiceAccess::QUERY_STATUS)?;
    let status = service.query_status()?;
    let mut pid = 0;
    // SAFETY: the borrowed pipe handle remains open for the duration of this call.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        status.current_state == ServiceState::Running && status.process_id == Some(pid) && pid != 0,
        "unexpected local service identity"
    );
    Ok(())
}

pub async fn call(dir: &Path, request: Value) -> Result<Value> {
    let cfg = Config::read(dir)?;
    let deadline = if request["op"] == "wait" {
        WAIT_TIMEOUT
    } else {
        TIMEOUT
    };
    timeout(deadline, async {
        let mut pipe = loop {
            match ClientOptions::new().security_qos_flags(0).open(name(&cfg)) {
                Ok(p) => break p,
                Err(e) if e.raw_os_error() == Some(231) => sleep(Duration::from_millis(3)).await,
                Err(e) => return Err(e).context("AirDesk is not running or access denied"),
            }
        };
        if !cfg.loopback {
            verify_service(&pipe)?;
        }
        write(&mut pipe, &request, MAX_REQUEST).await?;
        let mut response: Value = read(&mut pipe, MAX_RESPONSE).await?;
        if let Some(e) = response["error"].as_str() {
            bail!("{e}")
        }
        response
            .get_mut("value")
            .map(Value::take)
            .context("invalid local response")
    })
    .await
    .context("local IPC timeout; check the job before retrying")?
}
