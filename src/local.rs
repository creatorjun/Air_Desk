//! Local CLI and MCP only. No TCP listener and no remote pipe access.
use crate::{
    Agent,
    config::Config,
    jobs::Command,
    wire::{read, write},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{io, mem, os::windows::io::AsRawHandle, path::Path, ptr, time::Duration};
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
    format!(r"\\.\pipe\PCControl-{}", cfg.instance)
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
pub async fn listen(agent: Agent, mut next: NamedPipeServer) -> Result<()> {
    loop {
        next.connect().await?;
        let mut pipe = next;
        next = server(&agent.cfg, false)?;
        let a = agent.clone();
        tokio::spawn(async move {
            let _ = timeout(Duration::from_secs(8), async {
                let req = read::<_, Command>(&mut pipe, 32 * 1024).await?;
                let reply = match a.command(req).await {
                    Ok(value) => json!({"value":value}),
                    Err(err) => json!({"error":err.to_string()}),
                };
                write(&mut pipe, &reply, MAX_RESPONSE).await?;
                // Keep the pipe open until the client has actually read the response.
                let _ = tokio::io::AsyncReadExt::read_u8(&mut pipe).await;
                Ok::<(), anyhow::Error>(())
            })
            .await;
        });
    }
}

const MAX_RESPONSE: usize = 3 * 1024 * 1024;
fn verify_service(pipe: &tokio::net::windows::named_pipe::NamedPipeClient) -> Result<()> {
    use windows_service::{
        service::{ServiceAccess, ServiceState},
        service_manager::{ServiceManager, ServiceManagerAccess},
    };
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service("PCControl", ServiceAccess::QUERY_STATUS)?;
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
    timeout(Duration::from_secs(8), async {
        let mut pipe = loop {
            match ClientOptions::new().security_qos_flags(0).open(name(&cfg)) {
                Ok(p) => break p,
                Err(e) if e.raw_os_error() == Some(231) => sleep(Duration::from_millis(40)).await,
                Err(e) => return Err(e).context("PC Control is not running or access denied"),
            }
        };
        if !cfg.loopback {
            verify_service(&pipe)?;
        }
        write(&mut pipe, &request, 32 * 1024).await?;
        let response: Value = read(&mut pipe, MAX_RESPONSE).await?;
        if let Some(e) = response["error"].as_str() {
            bail!("{e}")
        }
        response
            .get("value")
            .cloned()
            .context("invalid local response")
    })
    .await
    .context("local IPC timeout; check the job before retrying")?
}
