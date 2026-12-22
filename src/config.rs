use crate::{jobs::Side, tls};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Seek, Write},
    net::Ipv4Addr,
    path::Path,
};
use uuid::Uuid;

/// Connection initiation only. Both ends retain identical application permissions.
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Auto,
    Dial,
    Listen,
}

impl Role {
    // Only two automatic roles need the certificate ordering tie-breaker.
    fn direction(self, peer: Self) -> Result<Option<bool>> {
        use Role::*;
        match (self, peer) {
            (Auto, Auto) => Ok(None),
            (Dial, Auto | Listen) | (Auto, Listen) => Ok(Some(true)),
            (Listen, Auto | Dial) | (Auto, Dial) => Ok(Some(false)),
            (Dial, Dial) | (Listen, Listen) => bail!("incompatible connection roles"),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub local_ip: Ipv4Addr,
    pub port: u16,
    pub advertise_ip: Ipv4Addr,
    pub advertise_port: u16,
    pub role: Role,
    pub peer_ip: Option<Ipv4Addr>,
    pub peer_port: Option<u16>,
    pub peer_role: Option<Role>,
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
    role: Role,
    der: String,
}

const VERSION: u8 = 2;
const CERT_LIMIT: usize = 16 * 1024;
const EXCHANGE_LIMIT: u64 = (2 * CERT_LIMIT + 1024) as u64;

fn unicast(ip: Ipv4Addr) -> bool {
    !matches!(ip.octets()[0], 0 | 127 | 224..=255) && !ip.is_link_local()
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
        match (self.peer_ip, self.peer_port, self.peer_role, self.dial) {
            (None, None, None, None) => {}
            (Some(_), Some(_), Some(peer), Some(dial)) => {
                ensure!(
                    self.role
                        .direction(peer)?
                        .is_none_or(|expected| expected == dial),
                    "connection direction disagrees with paired roles"
                );
            }
            _ => bail!("incomplete pairing configuration"),
        }
        ensure!(
            self.port >= 1024
                && self.advertise_port >= 1024
                && self.peer_port.is_none_or(|p| p >= 1024),
            "use a dedicated non-privileged port (1024..65535)"
        );
        if self.loopback {
            ensure!(
                self.local_ip == Ipv4Addr::LOCALHOST
                    && self.advertise_ip == Ipv4Addr::LOCALHOST
                    && self.peer_ip.is_none_or(|ip| ip == Ipv4Addr::LOCALHOST)
                    && !self.share_wan,
                "test mode is loopback-only"
            );
        } else {
            ensure!(
                unicast(self.local_ip)
                    && unicast(self.advertise_ip)
                    && self.peer_ip.is_none_or(|ip| unicast(ip)
                        && ip != self.local_ip
                        && ip != self.advertise_ip),
                "use unicast IPv4 addresses and a distinct peer address"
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
            ip: self.advertise_ip,
            port: self.advertise_port,
            role: self.role,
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
    let mut file = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join("config.json"))?;
    file.try_lock().context("pairing already in progress")?;
    let mut original = Vec::new();
    file.read_to_end(&mut original)?;
    let mut cfg: Config = serde_json::from_slice(&original)?;
    cfg.validate()?;
    // Auto/auto compares the same two fixed-width SHA-256 strings on both PCs.
    let dial = cfg.role.direction(entry.role)?.unwrap_or(local < remote);
    let path = dir.join("peer.der");
    if cfg.dial.is_some() {
        ensure!(
            cfg.peer() == entry.ip
                && cfg.remote_port() == entry.port
                && cfg.peer_role == Some(entry.role)
                && cfg.dial == Some(dial)
                && fs::read(&path)? == bytes,
            "already paired with a different endpoint, role or certificate"
        );
        return Ok(());
    }
    cfg.peer_ip = Some(entry.ip);
    cfg.peer_port = Some(entry.port);
    cfg.peer_role = Some(entry.role);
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
            advertise_ip: ip,
            advertise_port: port,
            role: Role::Auto,
            peer_ip: None,
            port,
            peer_port: None,
            peer_role: None,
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
    fn explicit_roles_are_complementary() -> Result<()> {
        use Role::*;
        assert_eq!(Auto.direction(Auto)?, None);
        for (left, right) in [(Dial, Listen), (Dial, Auto), (Auto, Listen)] {
            assert_eq!(left.direction(right)?, Some(true));
            assert_eq!(right.direction(left)?, Some(false));
        }
        assert!(Dial.direction(Dial).is_err());
        assert!(Listen.direction(Listen).is_err());
        Ok(())
    }

    #[test]
    fn public_export_uses_advertised_endpoint_and_pins_role() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let (a, b) = (a.path(), b.path());
        let mut listener = unpaired("192.168.2.1".parse()?, 47832);
        listener.advertise_ip = "203.0.113.1".parse()?;
        listener.advertise_port = 51234;
        listener.role = Role::Listen;
        let mut client = unpaired("10.0.0.2".parse()?, 47833);
        client.advertise_ip = "198.51.100.2".parse()?;
        let listener_fp = listener.init(a)?;
        let client_fp = client.init(b)?;
        let export = a.join("device.pcpeer");
        let mut public: serde_json::Value = serde_json::from_slice(&fs::read(&export)?)?;
        assert_eq!(public["version"], 2);
        assert_eq!(public["ip"], "203.0.113.1");
        assert_eq!(public["port"], 51234);
        assert_eq!(public["role"], "listen");
        assert_eq!(public.as_object().unwrap().len(), 5);

        let peer = b.join("device.pcpeer");
        let mut changed: Exchange = serde_json::from_slice(&fs::read(&peer)?)?;
        let altered = b.join("changed.pcpeer");
        changed.role = Role::Listen;
        fs::write(&altered, serde_json::to_vec(&changed)?)?;
        assert!(pair(a, &altered, Some(&client_fp)).is_err());
        assert!(!a.join("peer.der").exists());
        changed.role = Role::Auto;
        changed.ip = listener.advertise_ip;
        fs::write(&altered, serde_json::to_vec(&changed)?)?;
        assert!(pair(a, &altered, Some(&client_fp)).is_err());

        pair(a, &peer, Some(&client_fp))?;
        pair(b, &export, Some(&listener_fp))?;
        let mut first = Config::read(a)?;
        let second = Config::read(b)?;
        assert_eq!(first.local_ip, listener.local_ip);
        assert_eq!(first.port, 47832);
        assert_eq!(first.peer(), client.advertise_ip);
        assert_eq!(first.side(), Side::B);
        assert_eq!(second.peer(), listener.advertise_ip);
        assert_eq!(second.remote_port(), 51234);
        assert_eq!(second.side(), Side::A);
        first.dial = Some(true);
        assert!(first.validate().is_err());
        first.dial = Some(false);
        first.peer_role = None;
        assert!(first.validate().is_err());

        // A silent change from auto to dial would preserve the direction.
        changed.ip = client.advertise_ip;
        changed.role = Role::Dial;
        fs::write(&altered, serde_json::to_vec(&changed)?)?;
        assert!(pair(a, &altered, Some(&client_fp)).is_err());
        assert_eq!(Config::read(a)?.peer_role, Some(Role::Auto));
        public["ip"] = serde_json::json!("192.168.2.1");
        fs::write(&altered, serde_json::to_vec(&public)?)?;
        assert!(pair(b, &altered, Some(&listener_fp)).is_err());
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
            ("version", serde_json::json!(1)),
            ("version", serde_json::json!(3)),
            ("role", serde_json::json!("other")),
            ("ip", serde_json::json!(local)),
            ("ip", serde_json::json!("127.0.0.1")),
            ("ip", serde_json::json!("169.254.0.1")),
            ("ip", serde_json::json!("224.0.0.1")),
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
        let mut legacy = public.clone();
        legacy["version"] = serde_json::json!(1);
        legacy.as_object_mut().unwrap().remove("role");
        fs::write(&changed, serde_json::to_vec(&legacy)?)?;
        assert!(pair(a.path(), &changed, None).is_err());
        assert!(!a.path().join("peer.der").exists());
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
    fn production_addresses_and_ports() -> Result<()> {
        for ip in [
            "100.64.0.1",
            "100.127.255.254",
            "192.168.0.1",
            "10.0.0.1",
            "172.16.2.3",
            "1.1.1.1",
            "223.1.2.3",
        ] {
            unpaired(ip.parse()?, 1024).validate()?;
        }
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.0.0.2",
            "169.254.0.1",
            "224.0.0.1",
            "240.1.1.1",
            "255.255.255.255",
        ] {
            let mut cfg = unpaired("10.0.0.1".parse()?, 47832);
            cfg.advertise_ip = ip.parse()?;
            assert!(cfg.validate().is_err());
            cfg.advertise_ip = cfg.local_ip;
            cfg.local_ip = ip.parse()?;
            assert!(cfg.validate().is_err());
        }
        let mut cfg = unpaired("10.1.2.3".parse()?, 1023);
        assert!(cfg.validate().is_err());
        cfg.port = 65535;
        assert!(cfg.validate().is_err());
        cfg.advertise_port = 1024;
        cfg.validate()?;
        cfg.loopback = true;
        assert!(cfg.validate().is_err());
        cfg.local_ip = Ipv4Addr::LOCALHOST;
        assert!(cfg.validate().is_err());
        cfg.advertise_ip = Ipv4Addr::LOCALHOST;
        cfg.share_wan = true;
        assert!(cfg.validate().is_err());
        Ok(())
    }
}
