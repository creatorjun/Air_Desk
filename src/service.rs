//! Service Control Manager entry point for the same worker used by the CLI.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use tokio::sync::watch;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
use windows_service::{define_windows_service, service_dispatcher};

const NAME: &str = "AirDesk";
static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

pub fn dispatch(dir: PathBuf) -> Result<()> {
    // SCM calls service_main on a different thread with its own start arguments.
    ensure!(DIRECTORY.set(dir).is_ok(), "service already dispatched");
    service_dispatcher::start(NAME, ffi_service_main).context("connect to Windows SCM")
}

fn status(state: ServiceState, exit_code: ServiceExitCode) -> ServiceStatus {
    let pending = matches!(
        state,
        ServiceState::StartPending | ServiceState::StopPending
    );
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code,
        checkpoint: u32::from(pending),
        wait_hint: if pending {
            Duration::from_secs(20)
        } else {
            Duration::ZERO
        },
        process_id: None,
    }
}

fn service_main(_: Vec<OsString>) {
    let Some(dir) = DIRECTORY.get() else { return };
    let (tx, stop) = watch::channel(false);
    let handler = move |event| match event {
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = tx.send(true);
            ServiceControlHandlerResult::NoError
        }
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let scm = match service_control_handler::register(NAME, handler) {
        Ok(scm) => scm,
        Err(err) => {
            let _ = record_error(
                dir,
                &anyhow::Error::new(err).context("register SCM handler"),
            );
            return;
        }
    };
    // Never propagate a panic from the worker across the Windows entry point.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve(dir, scm, stop)))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("service worker panicked")));
    let code = if let Err(err) = result {
        let _ = record_error(dir, &err);
        ServiceExitCode::ServiceSpecific(1)
    } else {
        ServiceExitCode::NO_ERROR
    };
    let _ = scm.set_service_status(status(ServiceState::Stopped, code));
}

fn serve(dir: &Path, scm: ServiceStatusHandle, mut stop: watch::Receiver<bool>) -> Result<()> {
    scm.set_service_status(status(
        ServiceState::StartPending,
        ServiceExitCode::NO_ERROR,
    ))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("initialize service runtime")?;
    let result = runtime.block_on(async {
        let worker = crate::run(dir.to_owned(), stop.clone(), || {
            scm.set_service_status(status(ServiceState::Running, ServiceExitCode::NO_ERROR))?;
            Ok(())
        });
        tokio::pin!(worker);
        tokio::select! {
            biased;
            _ = stop.wait_for(|v| *v) => {
                scm.set_service_status(status(ServiceState::StopPending, ServiceExitCode::NO_ERROR))?;
                tokio::time::timeout(Duration::from_secs(15), worker)
                    .await.context("service shutdown timed out")?
            }
            result = &mut worker => result,
        }
    });
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}

// Keep only the last failure. Never write arbitrary error chains, arguments,
// network payloads, credential material or panic messages to the run directory.
fn record_error(dir: &Path, err: &anyhow::Error) -> std::io::Result<()> {
    let run = dir.join("run");
    std::fs::create_dir_all(&run)?;
    let mut file = tempfile::NamedTempFile::new_in(&run)?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let label = err
        .downcast_ref::<&'static str>()
        .copied()
        .unwrap_or("service failure");
    write!(file, "{time} {label}")?;
    if let Some(io) = err.downcast_ref::<std::io::Error>() {
        write!(file, " io={:?} os={:?}", io.kind(), io.raw_os_error())?;
    } else if let Some(json) = err.downcast_ref::<serde_json::Error>() {
        write!(file, " json line={} column={}", json.line(), json.column())?;
    }
    writeln!(file)?;
    file.persist(run.join("service-error.txt"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_stop_only_when_running() {
        let running = status(ServiceState::Running, ServiceExitCode::NO_ERROR);
        assert!(
            running
                .controls_accepted
                .contains(ServiceControlAccept::STOP)
        );
        assert_eq!(running.checkpoint, 0);
        let stopping = status(ServiceState::StopPending, ServiceExitCode::NO_ERROR);
        assert!(stopping.controls_accepted.is_empty());
        assert!(stopping.wait_hint > Duration::from_secs(15));
    }

    #[test]
    fn diagnostic_replaces_previous_failure_without_dynamic_error_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let err = anyhow::Error::new(std::io::Error::from_raw_os_error(5));
        record_error(dir.path(), &err)?;
        let path = dir.path().join("run/service-error.txt");
        assert!(std::fs::read_to_string(&path)?.contains("os=Some(5)"));
        let dynamic = anyhow::Error::msg(String::from("private payload"));
        record_error(dir.path(), &dynamic.context("read configuration"))?;
        let latest = std::fs::read_to_string(path)?;
        assert!(latest.contains("read configuration"));
        assert!(!latest.contains("private payload"));
        assert!(!latest.contains("os=Some(5)"));
        Ok(())
    }
}
