//! Optional WAN observation. A netcheck result describes egress through the
//! current network and is never used to dial or authenticate the peer.

use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::ptr;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::{self, MissedTickBehavior};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFilesX64, SHGetKnownFolderPath};

const MAX_REPORT: u64 = 256 * 1024;

fn cli_path() -> Option<PathBuf> {
    // Use the machine's fixed x64 Program Files directory. Never search PATH,
    // the working directory, a user profile or a configurable command string.
    let mut raw = ptr::null_mut();
    // SAFETY: the output pointer is writable. Success returns a NUL-terminated
    // UTF-16 path that is copied before releasing the COM allocation.
    let root = unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_ProgramFilesX64, 0, ptr::null_mut(), &mut raw);
        if hr != 0 || raw.is_null() {
            CoTaskMemFree(raw.cast());
            return None;
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        PathBuf::from(path)
    };
    if !root.is_absolute() {
        return None;
    }
    let expected = root
        .canonicalize()
        .ok()?
        .join("Tailscale")
        .join("tailscale.exe");
    let actual = expected.canonicalize().ok()?;
    // Reject links or junctions that redirect the CLI outside its install path.
    actual
        .as_os_str()
        .eq_ignore_ascii_case(expected.as_os_str())
        .then_some(actual)
}

fn public_candidate(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_documentation()
                && !matches!(
                    v4.octets(),
                    [0 | 224..=255, ..] | [100, 64..=127, ..] | [192, 0, 0, _] | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(v6) => {
            // Global unicast, excluding documentation and benchmark prefixes.
            let [first, second, third, ..] = v6.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second, third),
                    (0x2001, 0xdb8, _) | (0x2001, 2, 0) | (0x3fff, 0..=0xfff, _)
                )
        }
    }
}

fn parse_report(bytes: &[u8]) -> Vec<String> {
    // Tailscale considers this schema unstable. Read just the two endpoint
    // fields and discard the ephemeral STUN ports, counters and diagnostics.
    let Ok(report) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    [("GlobalV4", true), ("GlobalV6", false)]
        .into_iter()
        .filter_map(|(key, v4)| {
            let addr = report.get(key)?.as_str()?.parse::<SocketAddr>().ok()?;
            let ip = addr.ip();
            (ip.is_ipv4() == v4 && public_candidate(ip)).then(|| ip.to_string())
        })
        .collect()
}

async fn sample() -> Option<Vec<String>> {
    let cli = cli_path()?;
    // Cancelling this future (timeout, shutdown or lost receiver) drops Child
    // and terminates the process, including while we are reading its stdout.
    let mut child = Command::new(&cli)
        .current_dir(cli.parent()?)
        .args(["netcheck", "--format=json"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut report = Vec::new();
    let mut stdout = child.stdout.take()?.take(MAX_REPORT + 1);
    let size = stdout.read_to_end(&mut report).await.ok()?;
    if size as u64 > MAX_REPORT || !child.wait().await.ok()?.success() {
        return None;
    }
    Some(parse_report(&report))
}

pub async fn watch(tx: watch::Sender<Vec<String>>, mut stop: watch::Receiver<bool>) {
    let mut poll = time::interval(Duration::from_secs(60));
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let result = tokio::select! {
            biased;
            _ = stop.wait_for(|v| *v) => return,
            _ = tx.closed() => return,
            result = async {
                poll.tick().await;
                time::timeout(Duration::from_secs(20), sample()).await
            } => result,
        };
        let addresses = result.ok().flatten().unwrap_or_default();
        tx.send_if_modified(|current| {
            if *current == addresses {
                return false;
            }
            *current = addresses;
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_global_endpoints_without_ports() {
        let a = br#"{
            "GlobalV4":"8.8.8.8:12345", "GlobalV6":"[2606:4700:4700::1111]:34567",
            "IPv4":true, "GlobalV4Counters":{"1.1.1.1:12345":1}, "UDP":true
        }"#;
        let b = br#"{"GlobalV4":"8.8.8.8:42","GlobalV6":"[2606:4700:4700::1111]:43"}"#;
        assert_eq!(parse_report(a), ["8.8.8.8", "2606:4700:4700::1111"]);
        assert_eq!(parse_report(a), parse_report(b));
    }

    #[test]
    fn malformed_or_missing_fields_do_not_produce_spurious_addresses() {
        assert!(parse_report(b"not JSON").is_empty());
        assert!(parse_report(br#"{"GlobalV4":"","GlobalV6":null}"#).is_empty());
        assert!(parse_report(br#"{"GlobalV4":"[2606:4700:4700::1111]:41"}"#).is_empty());
        assert!(
            parse_report(br#"{"GlobalV4":"100.64.0.2:42","GlobalV6":"[fd00::1]:43"}"#).is_empty()
        );
        assert_eq!(
            parse_report(br#"{"GlobalV4":"1.1.1.1:42","GlobalV6":false}"#),
            ["1.1.1.1"]
        );
    }
}
