//! Identity of the opt-in 0.0.0.0 TLS listener. Discover addresses locally, with
//! no route probes. Never replace an operator's TLS files or change the key when
//! a Mac moves to a different LAN.

use std::fs;
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::Path;

use axum_server::tls_rustls::RustlsConfig;
use rcgen::{CertificateParams, DnType, KeyPair, SerialNumber};
use rustls::{client::verify_server_name, pki_types::ServerName, server::ParsedCertificate};
use sha2::{Digest, Sha256};
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

pub(crate) struct NetworkTls {
    pub config: RustlsConfig,
    pub identity: otto_server::transport::NetworkIdentity,
}

/// Read only active LAN addresses eligible for the daemon's IPv4 listener.
/// Ignore transient VPN, virtual bridge and peer addresses: connecting a VPN
/// must not invalidate an existing pairing.
#[cfg(unix)]
fn lan_ipv4_addresses() -> io::Result<Vec<Ipv4Addr>> {
    use std::ffi::CStr;
    let mut head = std::ptr::null_mut();
    // SAFETY: getifaddrs initializes head on success. Its linked list, names
    // and addresses stay valid until the matching freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut addresses = Vec::new();
    let mut next = head;
    while !next.is_null() {
        // SAFETY: next is a live entry in this list.
        let entry = unsafe { &*next };
        next = entry.ifa_next;
        let flags = entry.ifa_flags as libc::c_int;
        if entry.ifa_addr.is_null()
            || entry.ifa_name.is_null()
            || flags & libc::IFF_UP == 0
            || flags & libc::IFF_RUNNING == 0
            || flags & (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) != 0
        {
            continue;
        }
        // SAFETY: non-null name and address. AF_INET identifies sockaddr_in.
        let (name, addr) = unsafe {
            if i32::from((*entry.ifa_addr).sa_family) != libc::AF_INET {
                continue;
            }
            (
                CStr::from_ptr(entry.ifa_name).to_bytes(),
                &*entry.ifa_addr.cast::<libc::sockaddr_in>(),
            )
        };
        let ip = Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes());
        if eligible(name, ip) {
            addresses.push(ip);
        }
    }
    // SAFETY: free the same list returned by getifaddrs, exactly once.
    if !head.is_null() {
        unsafe { libc::freeifaddrs(head) };
    }
    addresses.sort_unstable();
    addresses.dedup();
    Ok(addresses)
}

#[cfg(unix)]
fn eligible(name: &[u8], ip: Ipv4Addr) -> bool {
    ip.is_private()
        && ![
            "utun",
            "tun",
            "tap",
            "ipsec",
            "awdl",
            "llw",
            "bridge",
            "veth",
            "vmnet",
            "vmenet",
            "docker",
            "br-",
            "wg",
            "tailscale",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix.as_bytes()))
}

#[cfg(not(unix))]
fn lan_ipv4_addresses() -> io::Result<Vec<Ipv4Addr>> {
    Ok(Vec::new())
}

fn issue(key: &KeyPair, addresses: &[Ipv4Addr]) -> Result<rcgen::Certificate, rcgen::Error> {
    let mut names = vec!["localhost".into(), "otto.local".into(), "127.0.0.1".into()];
    names.extend(addresses.iter().map(ToString::to_string));
    let mut params = CertificateParams::new(names)?;
    // An offline first boot uses the exact legacy template, so the same
    // migration will pick it up when a LAN is available.
    if !addresses.is_empty() {
        params
            .distinguished_name
            .push(DnType::CommonName, "Otto network listener");
        // rcgen's default serial is derived solely from the public key. Give
        // new SAN sets a new serial while retaining the same signing key.
        let mut hash = Sha256::new();
        hash.update(key.public_key_raw());
        for ip in addresses {
            hash.update(ip.octets());
        }
        params.serial_number = Some(SerialNumber::from_slice(&hash.finalize()[..16]));
    }
    params.self_signed(key)
}

/// Only reissue a single self-signed leaf matching Otto's exact template and
/// private key. Reconstruct the signed bytes (the ECDSA signature is random).
/// The legacy template had exactly localhost, otto.local and 127.0.0.1.
fn refreshed(pem: &[u8], key_pem: &[u8], addresses: &[Ipv4Addr]) -> Option<Vec<u8>> {
    if addresses.is_empty() {
        return None;
    }
    let (rustls_pemfile::Item::X509Certificate(der), trailing) =
        rustls_pemfile::read_one_from_slice(pem).ok()??
    else {
        return None;
    };
    if !trailing.trim_ascii().is_empty() || !pem.starts_with(b"-----BEGIN CERTIFICATE-----") {
        return None;
    }
    let (rest, cert) = X509Certificate::from_der(&der).ok()?;
    if !rest.is_empty() {
        return None;
    }
    let mut previous = Vec::new();
    let sans = cert.subject_alternative_name().ok()??;
    for name in &sans.value.general_names {
        if let GeneralName::IPAddress(bytes) = name {
            let ip = Ipv4Addr::from(<[u8; 4]>::try_from(*bytes).ok()?);
            if ip.is_private() {
                previous.push(ip);
            }
        }
    }
    if previous == addresses {
        return None;
    }
    cert.verify_signature(None).ok()?;
    let key = KeyPair::from_pem(std::str::from_utf8(key_pem).ok()?).ok()?;
    let expected = issue(&key, &previous).ok()?;
    let (_, model) = X509Certificate::from_der(expected.der()).ok()?;
    if cert.tbs_certificate.as_ref() != model.tbs_certificate.as_ref() {
        return None;
    }
    Some(issue(&key, addresses).ok()?.pem().into_bytes())
}

/// New private keys are mode 0600 at creation. An existing path, including a
/// symlink or a partial operator installation, must never be truncated.
pub(super) fn write_new_file_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn material(dir: &Path, addresses: &[Ipv4Addr]) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    let linked = dir.is_symlink() || cert_path.is_symlink() || key_path.is_symlink();
    if !linked && !cert_path.try_exists()? && !key_path.try_exists()? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        let key = KeyPair::generate().map_err(io::Error::other)?;
        let cert = issue(&key, addresses)
            .map_err(io::Error::other)?
            .pem()
            .into_bytes();
        let key = key.serialize_pem().into_bytes();
        write_new_file_0600(&key_path, &key)?;
        write_new_file_0600(&cert_path, &cert)?;
        return Ok((cert, key));
    }
    let cert = fs::read(&cert_path)?;
    let key = fs::read(&key_path)?;
    if !linked {
        if let Some(replacement) = refreshed(&cert, &key, addresses) {
            let next = dir.join(format!(".cert-{}.tmp", std::process::id()));
            write_new_file_0600(&next, &replacement)?;
            // Keep the current certificate intact until the replacement is
            // complete. Recheck ownership before replacing it.
            let installed = (|| {
                if fs::read(&cert_path)? != cert || fs::read(&key_path)? != key {
                    return Err(io::Error::other("TLS files changed during startup"));
                }
                fs::rename(&next, &cert_path)
            })();
            if installed.is_err() {
                let _ = fs::remove_file(&next);
            }
            installed?;
            return Ok((replacement, key));
        }
    }
    Ok((cert, key))
}

pub(super) async fn load_or_make_tls_config(data_dir: &Path) -> Result<NetworkTls, String> {
    let dir = data_dir.join("tls");
    let (cert, key, addresses) = tokio::task::spawn_blocking(move || {
        let addresses = lan_ipv4_addresses().unwrap_or_else(|e| {
            tracing::warn!("could not enumerate LAN addresses: {e}");
            Vec::new()
        });
        material(&dir, &addresses).map(|(cert, key)| (cert, key, addresses))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("prepare TLS cert/key: {e}"))?;
    configure(cert, key, addresses).await
}

/// Both ring and aws-lc-rs are linked, so rustls cannot choose: every client that
/// asks for its default (Slack's socket, a WebSocket dial) panics until one is
/// installed. Calling it again changes nothing.
pub(crate) fn install_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

async fn configure(
    cert: Vec<u8>,
    key: Vec<u8>,
    mut addresses: Vec<Ipv4Addr>,
) -> Result<NetworkTls, String> {
    install_crypto_provider();
    let leaf = rustls_pemfile::certs(&mut cert.as_slice())
        .next()
        .ok_or("missing TLS certificate")?
        .map_err(|e| e.to_string())?;
    let parsed = ParsedCertificate::try_from(&leaf).map_err(|e| e.to_string())?;
    addresses.retain(|ip| verify_server_name(&parsed, &ServerName::from(*ip)).is_ok());
    let identity = otto_server::transport::NetworkIdentity::from_leaf(&leaf, addresses);
    let config = RustlsConfig::from_pem(cert, key)
        .await
        .map_err(|e| format!("load TLS cert/key: {e}"))?;
    tracing::info!(
        "network TLS: SHA-256 certificate fingerprint {}",
        identity.fingerprint
    );
    Ok(NetworkTls { config, identity })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wss dial (Slack's socket, a cluster published as TCP) asks rustls for
    /// its default provider and panics when nobody named one.
    #[test]
    fn a_tls_client_works_without_the_network_listener() {
        install_crypto_provider();
        install_crypto_provider();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
        // First thing in main, before any runtime.
        let main = include_str!("main.rs");
        let installed = main.find("network_tls::install_crypto_provider();");
        let runtime = main.find("tokio::runtime::Builder");
        assert!(installed.is_some() && installed < runtime);
    }

    const WIFI: Ipv4Addr = Ipv4Addr::new(192, 168, 60, 96);
    const WIRED: Ipv4Addr = Ipv4Addr::new(10, 20, 30, 40);

    #[allow(clippy::disallowed_methods)] // Only removes the new private test directory.
    fn with_dir(test: impl FnOnce(&Path)) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "otto-tls-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        test(&dir);
        fs::remove_dir_all(dir).unwrap();
    }

    fn check_names(mut pem: &[u8], valid: &[&str], invalid: &[&str]) {
        use rustls::{
            client::{danger::ServerCertVerifier, WebPkiServerVerifier},
            pki_types::UnixTime,
            RootCertStore,
        };

        let der = rustls_pemfile::certs(&mut pem).next().unwrap().unwrap();
        // Verify trust, signature and validity as a paired rustls client
        // would, including exact IP SAN matching. No network connection.
        let mut roots = RootCertStore::empty();
        roots.add(der.clone()).unwrap();
        let provider = rustls::crypto::aws_lc_rs::default_provider().into();
        let verifier = WebPkiServerVerifier::builder_with_provider(roots.into(), provider)
            .build()
            .unwrap();
        let check = |name: &str| {
            verifier.verify_server_cert(
                &der,
                &[],
                &ServerName::try_from(name).unwrap(),
                &[],
                UnixTime::now(),
            )
        };
        for name in valid {
            check(name).unwrap();
        }
        for name in invalid {
            assert!(check(name).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn excludes_non_lan_and_transient_addresses() {
        assert!(eligible(b"en0", WIFI));
        assert!(eligible(b"eth0", WIRED));
        assert!(eligible(b"en1", Ipv4Addr::new(172, 31, 0, 23)));
        for name in [
            "utun3",
            "ipsec0",
            "bridge100",
            "awdl0",
            "docker0",
            "vmenet1",
            "wg0",
        ] {
            assert!(!eligible(name.as_bytes(), WIFI));
        }
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "169.254.21.1",
            "100.64.0.2",
            "172.32.0.1",
            "224.0.0.1",
        ] {
            assert!(!eligible(b"en0", ip.parse().unwrap()));
        }
    }

    #[test]
    fn first_boot_persists_one_identity_across_restarts_and_disconnection() {
        with_dir(|dir| {
            let first = material(dir, &[WIRED, WIFI]).unwrap();
            check_names(
                &first.0,
                &[
                    "localhost",
                    "otto.local",
                    "127.0.0.1",
                    "192.168.60.96",
                    "10.20.30.40",
                ],
                &["192.168.60.95", "0.0.0.0", "unrelated.local"],
            );
            assert_eq!(first, material(dir, &[WIRED, WIFI]).unwrap());
            assert_eq!(first, material(dir, &[]).unwrap());
        });
    }

    #[test]
    fn migrates_existing_legacy_cert_and_reissues_after_dhcp_without_changing_key() {
        with_dir(|dir| {
            let legacy = rcgen::generate_simple_self_signed(vec![
                "localhost".into(),
                "otto.local".into(),
                "127.0.0.1".into(),
            ])
            .unwrap();
            let old = legacy.cert.pem();
            let key = legacy.signing_key.serialize_pem();
            write_new_file_0600(&dir.join("key.pem"), key.as_bytes()).unwrap();
            write_new_file_0600(&dir.join("cert.pem"), old.as_bytes()).unwrap();
            check_names(old.as_bytes(), &["localhost"], &["192.168.60.96"]);
            let first = material(dir, &[WIFI]).unwrap();
            assert_eq!(first.1, key.as_bytes());
            check_names(
                &first.0,
                &["localhost", "otto.local", "127.0.0.1", "192.168.60.96"],
                &["10.20.30.40"],
            );
            let next = material(dir, &[WIRED]).unwrap();
            assert_eq!(next.1, key.as_bytes());
            check_names(&next.0, &["10.20.30.40"], &["192.168.60.96"]);
            assert_eq!(next, material(dir, &[WIRED]).unwrap());
            assert_eq!(fs::read(dir.join("cert.pem")).unwrap(), next.0);
            assert_eq!(fs::read(dir.join("key.pem")).unwrap(), next.1);
        });
    }

    #[test]
    fn does_not_replace_custom_or_incomplete_material() {
        with_dir(|dir| {
            let key = KeyPair::generate().unwrap();
            let key_pem = key.serialize_pem();
            let mut params = CertificateParams::new(vec![
                "localhost".into(),
                "otto.local".into(),
                "127.0.0.1".into(),
            ])
            .unwrap();
            params
                .distinguished_name
                .push(DnType::CommonName, "Operator");
            let custom = params.self_signed(&key).unwrap().pem();
            let cert_path = dir.join("cert.pem");
            let key_path = dir.join("key.pem");
            write_new_file_0600(&cert_path, custom.as_bytes()).unwrap();
            assert!(material(dir, &[WIFI]).is_err());
            assert!(!key_path.exists());
            write_new_file_0600(&key_path, key_pem.as_bytes()).unwrap();
            assert_eq!(material(dir, &[WIFI]).unwrap().0, custom.as_bytes());
            assert_eq!(fs::read(&cert_path).unwrap(), custom.as_bytes());
            fs::remove_file(&cert_path).unwrap();
            assert!(material(dir, &[WIFI]).is_err());
            assert!(!cert_path.exists());
            assert_eq!(fs::read(&key_path).unwrap(), key_pem.as_bytes());
        });
    }

    #[test]
    fn does_not_refresh_chains_mismatched_keys_or_malformed_pem() {
        let key = KeyPair::generate().unwrap();
        let pem = issue(&key, &[]).unwrap().pem();
        let key_pem = key.serialize_pem();
        let other = KeyPair::generate().unwrap().serialize_pem();
        assert!(refreshed(pem.as_bytes(), other.as_bytes(), &[WIFI]).is_none());
        assert!(refreshed(pem.repeat(2).as_bytes(), key_pem.as_bytes(), &[WIFI]).is_none());
        assert!(refreshed(b"bad PEM", key_pem.as_bytes(), &[WIFI]).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn never_replaces_links_to_managed_files() {
        with_dir(|dir| {
            let first = material(dir, &[]).unwrap();
            let cert = dir.join("cert.pem");
            let target = dir.join("external.pem");
            fs::rename(&cert, &target).unwrap();
            std::os::unix::fs::symlink(&target, &cert).unwrap();
            assert_eq!(first, material(dir, &[WIFI]).unwrap());
            assert!(cert.is_symlink());
            assert_eq!(fs::read(target).unwrap(), first.0);
        });
    }

    #[tokio::test]
    async fn advertises_actual_leaf_fingerprint_and_only_matching_addresses() {
        let custom = rcgen::generate_simple_self_signed(vec![WIFI.to_string()]).unwrap();
        let extra = rcgen::generate_simple_self_signed(vec!["other.local".into()]).unwrap();
        let tls = configure(
            format!("{}{}", custom.cert.pem(), extra.cert.pem()).into_bytes(),
            custom.signing_key.serialize_pem().into_bytes(),
            vec![WIRED, WIFI],
        )
        .await
        .unwrap();
        assert_eq!(tls.identity.addresses, vec![WIFI]);
        assert_eq!(tls.identity.fingerprint.len(), 64);
        let expected: String = Sha256::digest(custom.cert.der())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(tls.identity.fingerprint, expected);
        let pem = tls.identity.certificate_pem;
        let (item, trailing) = rustls_pemfile::read_one_from_slice(pem.as_bytes())
            .unwrap()
            .unwrap();
        let rustls_pemfile::Item::X509Certificate(exported) = item else {
            panic!("expected a single public certificate");
        };
        assert_eq!(&exported, custom.cert.der());
        assert!(trailing.trim_ascii().is_empty());
        assert!(!pem.contains("PRIVATE KEY"));
        assert!(configure(Vec::new(), Vec::new(), vec![WIFI]).await.is_err());
    }
}
