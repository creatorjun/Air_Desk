use crate::tls;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Seek, Write},
    net::Ipv4Addr,
    path::Path,
};
use uuid::Uuid;

// These identifiers only distinguish the two ends of the wire and job ledger.
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub enum Side {
    #[serde(rename = "a")]
    A,
    #[serde(rename = "b")]
    B,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub local_ip: Ipv4Addr,
    pub peer_ip: Option<Ipv4Addr>,
    pub port: u16,
    pub peer_port: Option<u16>,
    pub dial: Option<bool>,
    pub operator_sid: String,
    pub share_wan: bool,
    pub instance: Uuid,
    pub loopback: bool,
}

// A public export is deliberately independent of the private node configuration.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    version: u8,
    ip: Ipv4Addr,
    port: u16,
    der: String,
}

const VERSION: u8 = 1;
const CERT_LIMIT: usize = 16 * 1024;
const EXCHANGE_LIMIT: u64 = (2 * CERT_LIMIT + 1024) as u64;

pub fn tail(ip: Ipv4Addr) -> bool {
    u32::from(ip) >> 22 == u32::from(Ipv4Addr::new(100, 64, 0, 0)) >> 22
}

impl Config {
    pub fn side(&self) -> Side {
        if self.dial.expect("paired configuration required") {
            Side::A
        } else {
            Side::B
        }
    }

    pub fn peer(&self) -> Ipv4Addr {
        self.peer_ip.expect("paired configuration required")
    }

    pub fn remote_port(&self) -> u16 {
        self.peer_port.expect("paired configuration required")
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.peer_ip.is_some() == self.dial.is_some()
                && self.peer_port.is_some() == self.dial.is_some(),
            "incomplete pairing configuration"
        );
        ensure!(
            self.port >= 1024 && self.peer_port.is_none_or(|p| p >= 1024),
            "use a dedicated non-privileged port (1024..65535)"
        );
        if self.loopback {
            ensure!(
                self.local_ip == Ipv4Addr::LOCALHOST
                    && self.peer_ip.is_none_or(|ip| ip == Ipv4Addr::LOCALHOST)
                    && !self.share_wan,
                "test mode is loopback-only"
            );
        } else {
            ensure!(
                tail(self.local_ip)
                    && self
                        .peer_ip
                        .is_none_or(|ip| tail(ip) && ip != self.local_ip),
                "two distinct Tailscale IPv4 addresses required"
            );
        }
        ensure!(
            self.operator_sid.starts_with("S-1-5-")
                && self.operator_sid.len() < 128
                && self.operator_sid[2..]
                    .split('-')
                    .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())),
            "invalid operator SID"
        );
        Ok(())
    }

    pub fn read(dir: &Path) -> Result<Self> {
        // The operator can read this file but has no access to service secrets.
        let cfg: Self = serde_json::from_slice(
            &fs::read(dir.join("config.json")).context("cannot open config.json")?,
        )?;
        cfg.validate()?;
        ensure!(
            cfg.dial.is_some(),
            "pair with the other PC's .pcpeer file first"
        );
        Ok(cfg)
    }

    pub fn init(&self, dir: &Path) -> Result<String> {
        self.validate()?;
        ensure!(
            self.dial.is_none(),
            "init requires an unpaired configuration"
        );
        for name in [
            "config.json",
            "device.pcpeer",
            "device.key",
            "device.der",
            "peer.der",
        ] {
            ensure!(!dir.join(name).try_exists()?, "{name} already exists");
        }
        fs::create_dir_all(dir.join("run"))?;
        let fp = tls::generate(dir)?;
        let exchange = Exchange {
            version: VERSION,
            ip: self.local_ip,
            port: self.port,
            der: hex::encode(fs::read(dir.join("device.der"))?),
        };
        new_file(
            &dir.join("device.pcpeer"),
            &serde_json::to_vec_pretty(&exchange)?,
        )?;
        new_file(&dir.join("config.json"), &serde_json::to_vec_pretty(self)?)?;
        Ok(fp)
    }
}

fn new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err.into());
    }
    Ok(())
}

fn overwrite(file: &mut fs::File, bytes: &[u8]) -> std::io::Result<()> {
    file.rewind()?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

pub fn pair(dir: &Path, key: &Path, fingerprint: Option<&str>) -> Result<()> {
    ensure!(
        key.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pcpeer")),
        "expected a .pcpeer file"
    );
    let mut data = Vec::new();
    fs::File::open(key)?
        .take(EXCHANGE_LIMIT + 1)
        .read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= EXCHANGE_LIMIT,
        "oversized .pcpeer file"
    );
    let entry: Exchange = serde_json::from_slice(&data).context("invalid .pcpeer file")?;
    ensure!(entry.version == VERSION, "unsupported .pcpeer version");
    ensure!(entry.der.len() <= 2 * CERT_LIMIT, "oversized certificate");
    let bytes = hex::decode(entry.der).context("invalid certificate encoding")?;
    let remote = tls::fingerprint(&bytes);
    ensure!(
        fingerprint.is_none_or(|fp| remote.eq_ignore_ascii_case(fp)),
        "peer fingerprint mismatch"
    );
    rustls::RootCertStore::empty()
        .add(rustls::pki_types::CertificateDer::from(bytes.as_slice()))?;
    let local = tls::fingerprint(&fs::read(dir.join("device.der"))?);
    ensure!(local != remote, "cannot pair with self");
    // Both endpoints compare the same two fixed-width SHA-256 hex strings.
    let dial = local < remote;

    let mut file = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join("config.json"))?;
    file.try_lock().context("pairing already in progress")?;
    let mut original = Vec::new();
    file.read_to_end(&mut original)?;
    let mut cfg: Config = serde_json::from_slice(&original)?;
    cfg.validate()?;
    let path = dir.join("peer.der");
    if cfg.dial.is_some() {
        ensure!(
            cfg.peer() == entry.ip
                && cfg.remote_port() == entry.port
                && cfg.dial == Some(dial)
                && fs::read(&path)? == bytes,
            "already paired with a different endpoint or certificate"
        );
        return Ok(());
    }
    cfg.peer_ip = Some(entry.ip);
    cfg.peer_port = Some(entry.port);
    cfg.dial = Some(dial);
    cfg.validate()?;
    let updated = serde_json::to_vec_pretty(&cfg)?;
    new_file(&path, &bytes)
        .context("cannot create peer.der, refusing to replace an existing pin")?;
    // Update the original file handle so its operator-specific Windows ACL survives.
    if let Err(err) = overwrite(&mut file, &updated) {
        overwrite(&mut file, &original).context("failed to restore unpaired configuration")?;
        fs::remove_file(path).context("failed to roll back peer.der")?;
        return Err(err).context("cannot save paired configuration");
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn unpaired(ip: Ipv4Addr, port: u16) -> Config {
        Config {
            local_ip: ip,
            peer_ip: None,
            port,
            peer_port: None,
            dial: None,
            operator_sid: "S-1-5-21-1-2-3-1001".to_owned(),
            share_wan: false,
            instance: Uuid::new_v4(),
            loopback: ip == Ipv4Addr::LOCALHOST,
        }
    }

    #[test]
    fn same_program_pairs_both_ways_with_distinct_ports() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let a = a.path();
        let b = b.path();
        let first = unpaired(Ipv4Addr::LOCALHOST, 47832);
        let left = first.init(a)?;
        let right = unpaired(Ipv4Addr::LOCALHOST, 47833).init(b)?;
        assert!(first.init(a).is_err());
        assert!(Config::read(a).is_err());
        let export = a.join("device.pcpeer");
        let public: Exchange = serde_json::from_slice(&fs::read(&export)?)?;
        assert_eq!(hex::decode(public.der)?, fs::read(a.join("device.der"))?);
        assert_eq!(left, tls::fingerprint(&fs::read(a.join("device.der"))?));
        assert!(pair(a, &export, None).is_err());
        let key = b.join("device.pcpeer");
        assert!(pair(a, &key, Some(&left)).is_err());
        assert!(!a.join("peer.der").exists());
        pair(a, &key, None)?;
        pair(b, &export, Some(&left.to_ascii_uppercase()))?;
        pair(a, &key, Some(&right))?;
        let ac = Config::read(a)?;
        let bc = Config::read(b)?;
        assert_eq!(ac.dial, Some(left < right));
        assert_ne!(ac.side(), bc.side());
        assert_eq!(ac.remote_port(), bc.port);
        assert_eq!(bc.remote_port(), ac.port);
        assert_eq!(ac.peer(), Ipv4Addr::LOCALHOST);
        assert_eq!(serde_json::to_value(Side::A)?, "a");
        assert_eq!(serde_json::to_value(Side::B)?, "b");
        Ok(())
    }

    #[test]
    fn invalid_exchange_cannot_create_or_replace_a_pair() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let c = tempfile::tempdir()?;
        let local = Ipv4Addr::new(100, 64, 0, 1);
        let remote = Ipv4Addr::new(100, 64, 0, 2);
        unpaired(local, 47832).init(a.path())?;
        unpaired(remote, 47832).init(b.path())?;
        unpaired(remote, 47832).init(c.path())?;
        let original = b.path().join("device.pcpeer");
        let changed = b.path().join("changed.pcpeer");
        let public: serde_json::Value = serde_json::from_slice(&fs::read(&original)?)?;
        for (field, value) in [
            ("version", serde_json::json!(2)),
            ("ip", serde_json::json!(local)),
            ("ip", serde_json::json!("127.0.0.1")),
            ("ip", serde_json::json!("192.168.2.1")),
            ("port", serde_json::json!(80)),
            ("der", serde_json::json!("00")),
            ("dial", serde_json::json!(true)),
        ] {
            let mut invalid = public.clone();
            invalid[field] = value;
            fs::write(&changed, serde_json::to_vec(&invalid)?)?;
            assert!(pair(a.path(), &changed, None).is_err());
            assert!(!a.path().join("peer.der").exists());
        }
        pair(a.path(), &original, None)?;
        assert!(pair(a.path(), &c.path().join("device.pcpeer"), None).is_err());
        let mut moved = public;
        moved["port"] = serde_json::json!(47833);
        fs::write(&changed, serde_json::to_vec(&moved)?)?;
        assert!(pair(a.path(), &changed, None).is_err());
        assert_eq!(Config::read(a.path())?.remote_port(), 47832);
        assert_eq!(
            fs::read(a.path().join("peer.der"))?,
            fs::read(b.path().join("device.der"))?
        );
        Ok(())
    }

    #[test]
    fn check_addresses() {
        for ip in ["100.64.0.1", "100.127.255.254"] {
            assert!(tail(ip.parse().unwrap()))
        }
        for ip in [
            "100.63.255.255",
            "100.128.0.0",
            "127.0.0.1",
            "0.0.0.0",
            "192.168.0.1",
        ] {
            assert!(!tail(ip.parse().unwrap()))
        }
    }
}
