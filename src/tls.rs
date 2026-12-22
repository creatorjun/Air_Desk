use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use sha2::{Digest, Sha256};
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// Both roles use this SAN. The separately paired certificate identifies the device.
pub const SERVER_NAME: &str = "pc-control.local";

pub fn fingerprint(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
}

/// On Windows the configuration directory must have a private, inheritable ACL.
pub fn generate(dir: &Path) -> Result<String> {
    fs::create_dir_all(dir)?;
    let identity = rcgen::generate_simple_self_signed(vec![SERVER_NAME.to_owned()])?;
    let cert_path = dir.join("device.der");
    let key_path = dir.join("device.key");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut key = options
        .open(&key_path)
        .context("cannot create device.key")?;
    let mut cert = match options.open(&cert_path) {
        Ok(file) => file,
        Err(err) => {
            drop(key);
            let _ = fs::remove_file(key_path);
            return Err(err).context("cannot create device.der");
        }
    };
    let mut write_pair = || -> std::io::Result<()> {
        key.write_all(&identity.signing_key.serialize_der())?;
        key.sync_all()?;
        cert.write_all(identity.cert.der())?;
        cert.sync_all()
    };
    if let Err(err) = write_pair() {
        drop((key, cert));
        let _ = fs::remove_file(key_path);
        let _ = fs::remove_file(cert_path);
        return Err(err).context("cannot save device identity");
    }
    Ok(fingerprint(identity.cert.der()))
}

fn load(
    dir: &Path,
) -> Result<(
    CertificateDer<'static>,
    PrivateKeyDer<'static>,
    RootCertStore,
)> {
    let cert = fs::read(dir.join("device.der")).context("cannot read device.der")?;
    let peer = fs::read(dir.join("peer.der")).context("cannot read paired peer.der")?;
    ensure!(cert != peer, "the peer must have a different identity");
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(peer))
        .context("invalid peer.der")?;
    let key = fs::read(dir.join("device.key")).context("cannot read device.key")?;
    Ok((cert.into(), PrivatePkcs8KeyDer::from(key).into(), roots))
}

pub fn client(dir: &Path) -> Result<TlsConnector> {
    let (cert, key, roots) = load(dir)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_client_auth_cert(vec![cert], key)?;
    Ok(TlsConnector::from(Arc::new(config)))
}

pub fn server(dir: &Path) -> Result<TlsAcceptor> {
    let (cert, key, roots) = load(dir)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build()?;
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert], key)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Call on both ends after the TLS handshake, before reading or sending app data.
/// A chain signed by the paired key must not substitute for the paired leaf.
pub fn check_peer(dir: &Path, peer: Option<&[CertificateDer<'_>]>) -> Result<()> {
    let Some([leaf]) = peer else {
        anyhow::bail!("expected exactly one peer certificate");
    };
    let expected = fs::read(dir.join("peer.der")).context("cannot read paired peer.der")?;
    ensure!(leaf.as_ref() == expected, "peer certificate pin mismatch");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::ServerName;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[tokio::test]
    async fn paired_devices_authenticate_and_reject_other_pins() -> Result<()> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root =
            std::env::temp_dir().join(format!("pc-control-tls-{}-{nonce}", std::process::id()));
        fs::create_dir(&root)?;
        let a = root.join("a");
        let b = root.join("b");
        let pin = generate(&a)?;
        generate(&b)?;
        assert!(generate(&a).is_err());
        assert_eq!(pin, fingerprint(&fs::read(a.join("device.der"))?));
        fs::copy(a.join("device.der"), b.join("peer.der"))?;
        fs::copy(b.join("device.der"), a.join("peer.der"))?;
        let connector = client(&a)?;
        let acceptor = server(&b)?;
        let (x, y) = tokio::io::duplex(16 * 1024);
        let name = ServerName::try_from(SERVER_NAME)?;
        let (outgoing, incoming) =
            tokio::try_join!(connector.connect(name.clone(), x), acceptor.accept(y))?;
        check_peer(&a, outgoing.get_ref().1.peer_certificates())?;
        check_peer(&b, incoming.get_ref().1.peer_certificates())?;
        assert!(check_peer(&a, incoming.get_ref().1.peer_certificates()).is_err());
        assert!(check_peer(&b, None).is_err());

        let c = root.join("unpaired");
        generate(&c)?;
        fs::copy(b.join("device.der"), c.join("peer.der"))?;
        let unpaired = client(&c)?;
        let (x, y) = tokio::io::duplex(16 * 1024);
        let (_, rejected) = tokio::join!(unpaired.connect(name, x), acceptor.accept(y));
        assert!(rejected.is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
