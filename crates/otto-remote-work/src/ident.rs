//! Who is on the other end: the two certificate pins, the code both screens
//! show, and a client that talks to one certificate only.
//!
//! The listener's certificate is self-signed, and Otto issues it again *for
//! the same key* when the Mac's addresses change. So a computer is known by its
//! key: a handshake passes when the certificate or its public key is the pinned
//! one, and the handshake's signature proves the other side holds that key.
//! Names and dates in the certificate decide nothing.
//!
//! The code is a commitment scheme. The asking side sends the hash of its nonce
//! first, the asked side answers with its own nonce, then the first nonce is
//! shown. Someone in the middle must fix both nonces before seeing the ones
//! they have to match, so the two codes agree by luck only (one in a million),
//! and the code covers the key each side sees.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::peer::is_tailnet_ip;
use otto_core::{Error, Result};
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{self, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

/// Prefix of a worker token. No other part of Otto accepts it.
pub const TOKEN_PREFIX: &str = "otto_wrk_";

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn random_hex() -> String {
    let mut buf = [0u8; 32];
    UnwrapErr(SysRng).fill_bytes(&mut buf);
    hex::encode(buf)
}

/// A new worker token: 220 random bits, 64 characters.
pub fn new_token() -> String {
    let mut token = format!("{TOKEN_PREFIX}{}", random_hex());
    token.truncate(64);
    token
}

/// Compare two hashes without a shortcut.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && std::hint::black_box(a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y))) == 0
}

/// SHA-256 of a certificate and of its public key, in lower-case hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pins {
    pub cert: String,
    pub key: String,
}

impl Pins {
    pub fn of_der(der: &[u8]) -> Option<Self> {
        let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
        Some(Self {
            cert: sha256_hex(der),
            key: sha256_hex(cert.public_key().raw),
        })
    }

    pub fn of_pem(pem: &str) -> Option<Self> {
        use base64::Engine;
        let body: String = pem
            .lines()
            .map(str::trim)
            .skip_while(|l| !l.starts_with("-----BEGIN"))
            .skip(1)
            .take_while(|l| !l.starts_with("-----END"))
            .collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(body)
            .ok()?;
        Self::of_der(&der)
    }
}

/// A fingerprint as people write it (`AB:CD:…`) in the stored form.
pub fn clean_fingerprint(raw: &str) -> Result<String> {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':')
        .collect::<String>()
        .to_ascii_lowercase();
    if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(s)
    } else {
        Err(Error::Invalid(
            "a fingerprint has 64 characters (0-9, A-F)".into(),
        ))
    }
}

/// The six digits both screens show.
pub fn code(key_pin: &str, asking_nonce: &str, asked_nonce: &str) -> String {
    let digest = Sha256::digest(
        format!("otto-remote-work-pair-v1|{key_pin}|{asking_nonce}|{asked_nonce}").as_bytes(),
    );
    let mut n = [0u8; 8];
    n.copy_from_slice(&digest[..8]);
    format!("{:06}", u64::from_be_bytes(n) % 1_000_000)
}

/// `https://host:port` of what a person typed (`studio.local`, `100.64.1.2`,
/// `https://studio.local:7701`). The port is the network listener's default.
pub fn clean_address(raw: &str) -> Result<String> {
    let bad = || {
        Error::Invalid(
            "enter the other Mac's address, for example studio.local or https://192.168.1.20:7701"
                .into(),
        )
    };
    let raw = raw.trim().trim_end_matches('/');
    let with_scheme = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    let url = reqwest::Url::parse(&with_scheme).map_err(|_| bad())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(bad)?;
    // `https://host:443` parses to no port: read it off what was typed.
    let typed_port = with_scheme
        .rsplit(':')
        .next()
        .and_then(|p| p.parse::<u16>().ok());
    let port = url.port().or(typed_port).unwrap_or(DEFAULT_PORT);
    if port == 0 {
        return Err(bad());
    }
    Ok(format!("https://{host}:{port}"))
}

/// The network listener's usual port.
pub const DEFAULT_PORT: u16 = 7701;

/// Addresses kept of one computer, beside the one a person gave.
pub const MAX_ADDRESSES: usize = 8;

/// Whether `ip` is on this network, or in this person's tailnet. Not this Mac.
fn is_near(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    is_tailnet_ip(ip)
        || match ip {
            IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
        }
}

/// A name only this network or Tailscale answers for.
fn is_near_name(host: &str) -> bool {
    [".local", ".ts.net"]
        .iter()
        .any(|end| host.strip_suffix(end).is_some_and(|h| !h.is_empty()))
}

/// The host of a clean address, without the brackets of an IPv6 one.
fn host_of(address: &str) -> Option<String> {
    let url = reqwest::Url::parse(address).ok()?;
    let host = url.host_str()?;
    Some(host.trim_matches(['[', ']']).to_ascii_lowercase())
}

/// Whether another Mac may name this address as one of its own. It must not be
/// able to make this one call whatever it likes.
pub fn may_be_told(address: &str) -> bool {
    host_of(address).is_some_and(|h| match h.parse::<IpAddr>() {
        Ok(ip) => is_near(ip),
        Err(_) => is_near_name(&h),
    })
}

/// The usable ones of the addresses a computer says it has.
pub fn told_addresses(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in raw.iter().take(100).filter(|a| a.len() <= 300) {
        let Ok(a) = clean_address(a) else { continue };
        if may_be_told(&a) && !out.contains(&a) && out.len() < MAX_ADDRESSES {
            out.push(a);
        }
    }
    out
}

/// What a computer's addresses are after it told them again. The one that works
/// stays, and so does what a person typed. The way through Tailscale stays when
/// it names none now: Tailscale may only be off there for a moment.
pub fn merge_addresses(
    given: &str,
    last: Option<&str>,
    had: &[String],
    told: &[String],
) -> Vec<String> {
    let in_tailnet = |a: &String| {
        host_of(a)
            .is_some_and(|h| h.ends_with(".ts.net") || h.parse::<IpAddr>().is_ok_and(is_tailnet_ip))
    };
    let told = told_addresses(told);
    let off = !told.iter().any(in_tailnet);
    let stays = had
        .iter()
        .filter(|a| !may_be_told(a) || (off && in_tailnet(a)));
    let last = had.iter().filter(|a| Some(a.as_str()) == last);
    let mut out: Vec<String> = Vec::new();
    for a in last.chain(&told).chain(stays) {
        if a != given && !out.contains(a) && out.len() < MAX_ADDRESSES {
            out.push(a.clone());
        }
    }
    out
}

/// What the client saw in its last handshake.
pub type Seen = Arc<Mutex<Option<Pins>>>;

/// Whom a client accepts.
#[derive(Debug, Clone)]
pub enum Trust {
    /// Exactly the paired computer: the one with this key.
    Pinned(String),
    /// A computer not known yet (pairing). With a fingerprint, only that
    /// certificate. All handshakes of one client must show the same key.
    Learn(Option<String>),
}

#[derive(Debug)]
struct Verifier {
    trust: Trust,
    seen: Seen,
    provider: Arc<CryptoProvider>,
}

impl Verifier {
    fn accepts(&self, pins: &Pins) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let ok = match &self.trust {
            Trust::Pinned(key) => same(key, &pins.key),
            Trust::Learn(expected) => {
                expected.as_ref().is_none_or(|e| same(e, &pins.cert))
                    && seen.as_ref().is_none_or(|s| same(&s.key, &pins.key))
            }
        };
        if ok {
            *seen = Some(pins.clone());
        }
        ok
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let pins = Pins::of_der(leaf.as_ref()).ok_or(rustls::Error::InvalidCertificate(
            CertificateError::BadEncoding,
        ))?;
        if self.accepts(&pins) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    // The signatures prove the other side has the key of that certificate.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// An HTTPS client for one computer: no proxy, no redirect, and no silent
/// second attempt (a repeated request must be a decision).
pub fn client(trust: Trust) -> Result<(reqwest::Client, Seen)> {
    build(trust, None)
}

/// The same for a computer with several addresses. A name it told is only
/// followed to where such a name can lead; `given` is the person's own choice.
pub fn client_near(trust: Trust, given: &str) -> Result<reqwest::Client> {
    let given = host_of(given).unwrap_or_default();
    build(trust, Some(Near { given })).map(|(http, _)| http)
}

struct Near {
    given: String,
}

impl Near {
    fn allows(&self, host: &str, ip: IpAddr) -> bool {
        host == self.given || !is_near_name(host) || is_near(ip)
    }
}

impl Resolve for Near {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_ascii_lowercase();
        let near = Self {
            given: self.given.clone(),
        };
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|a| near.allows(&host, a.ip()))
                .collect();
            if found.is_empty() {
                return Err("the name leads to no computer on this network".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// Whose certificate answers at `at`. Only a handshake: nothing is sent.
pub async fn look(at: SocketAddr, wait: Duration) -> Option<Pins> {
    let (tls, seen) = tls(Trust::Learn(None)).ok()?;
    let hands = async {
        let stream = tokio::net::TcpStream::connect(at).await.ok()?;
        let name = ServerName::from(at.ip());
        let tls = tokio_rustls::TlsConnector::from(Arc::new(tls));
        tls.connect(name, stream).await.ok()
    };
    tokio::time::timeout(wait, hands).await.ok()??;
    let pins = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    pins
}

fn tls(trust: Trust) -> Result<(rustls::ClientConfig, Seen)> {
    let provider = Arc::new(crypto::aws_lc_rs::default_provider());
    let seen: Seen = Arc::default();
    let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Internal(format!("tls: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Verifier {
            trust,
            seen: seen.clone(),
            provider,
        }))
        .with_no_client_auth();
    Ok((tls, seen))
}

fn build(trust: Trust, names: Option<Near>) -> Result<(reqwest::Client, Seen)> {
    let (tls, seen) = tls(trust)?;
    let mut http = reqwest::Client::builder();
    if let Some(names) = names {
        http = http.dns_resolver(Arc::new(names));
    }
    let http = http
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| Error::Internal(format!("http client: {e}")))?;
    Ok((http, seen))
}

/// Those of `ips` this Mac has.
pub fn present(ips: impl Iterator<Item = IpAddr>) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for ip in ips.filter(IpAddr::is_ipv4) {
        let text = ip.to_string();
        if !all.contains(&text) && std::net::UdpSocket::bind((ip, 0)).is_ok() {
            all.push(text);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cert() -> (Vec<u8>, Vec<u8>) {
        // The same key, issued twice for other names.
        let key = rcgen::KeyPair::generate().unwrap();
        let issue = |name: &str| {
            rcgen::CertificateParams::new(vec![name.to_string()])
                .unwrap()
                .self_signed(&key)
                .unwrap()
                .der()
                .to_vec()
        };
        (issue("one.local"), issue("two.local"))
    }

    fn accepts(trust: Trust, seen: Option<Pins>, pins: &Pins) -> bool {
        Verifier {
            trust,
            seen: Arc::new(Mutex::new(seen)),
            provider: Arc::new(crypto::aws_lc_rs::default_provider()),
        }
        .accepts(pins)
    }

    #[test]
    fn a_certificate_issued_again_for_the_same_key_is_the_same_computer() {
        let (one, two) = cert();
        let (one, two) = (Pins::of_der(&one).unwrap(), Pins::of_der(&two).unwrap());
        assert_ne!(one.cert, two.cert);
        assert_eq!(one.key, two.key);
        assert!(accepts(Trust::Pinned(one.key.clone()), None, &two));
        let stranger = Pins::of_der(&cert().0).unwrap();
        assert!(!accepts(Trust::Pinned(one.key.clone()), None, &stranger));
        // Pairing: the fingerprint a person already checked must match, and the
        // key may not change between two requests of one pairing.
        assert!(accepts(Trust::Learn(Some(one.cert.clone())), None, &one));
        assert!(!accepts(
            Trust::Learn(Some(one.cert.clone())),
            None,
            &stranger
        ));
        assert!(accepts(Trust::Learn(None), None, &stranger));
        assert!(!accepts(Trust::Learn(None), Some(one), &stranger));
    }

    #[test]
    fn the_code_covers_the_key_and_both_nonces() {
        let base = code("key", "a", "b");
        assert_eq!(base.len(), 6);
        assert!(base.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(base, code("key", "a", "b"));
        for other in [
            code("kex", "a", "b"),
            code("key", "c", "b"),
            code("key", "a", "c"),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn tokens_are_of_their_own_kind() {
        let t = new_token();
        assert_eq!(t.len(), 64);
        assert!(t.starts_with(TOKEN_PREFIX));
        assert_ne!(t, new_token());
        assert!(!otto_rbac::devices::is_device_token(&t));
        assert!(same("ab", "ab") && !same("ab", "ac") && !same("ab", "abc"));
    }

    #[test]
    fn addresses_are_origins() {
        for (raw, want) in [
            ("studio.local", "https://studio.local:7701"),
            (" 192.168.1.20 ", "https://192.168.1.20:7701"),
            ("https://studio.local:9000/", "https://studio.local:9000"),
            ("https://studio.local:443", "https://studio.local:443"),
            ("100.64.1.2:7701", "https://100.64.1.2:7701"),
        ] {
            assert_eq!(clean_address(raw).unwrap(), want, "{raw}");
        }
        for bad in [
            "",
            "http://studio.local:7701",
            "https://user:pw@studio.local",
            "https://studio.local/path",
            "https://studio.local/?a=1",
            "file:///etc/passwd",
        ] {
            assert!(clean_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn fingerprints_are_read_as_people_copy_them() {
        let hex = "ab".repeat(32);
        let shown = ["AB"; 32].join(":");
        assert_eq!(clean_fingerprint(&shown).unwrap(), hex);
        assert!(clean_fingerprint("AB:CD").is_err());
        assert!(clean_fingerprint(&"zz".repeat(32)).is_err());
    }

    #[test]
    fn only_addresses_of_this_network_or_the_tailnet_are_taken() {
        let told = |all: &[&str]| {
            let all: Vec<String> = all.iter().map(|a| a.to_string()).collect();
            told_addresses(&all)
        };
        for good in [
            "https://192.168.1.4:7701",
            "https://10.0.0.4:7701",
            "https://172.16.0.4:7701",
            "https://169.254.3.4:7701",
            "https://100.64.0.2:7701",
            "https://[fd7a:115c:a1e0::2]:7701",
            "https://[fe80::1]:7701",
            "https://studio.local:7701",
            "https://studio.tail1.ts.net:7701",
        ] {
            assert_eq!(told(&[good]), [good]);
        }
        for bad in [
            "https://8.8.8.8:7701",
            "https://100.128.0.1:7701",
            "https://172.32.0.1:7701",
            "https://127.0.0.1:7701",
            "https://localhost:7701",
            "https://0.0.0.0:7701",
            "https://[::1]:7701",
            "https://[::ffff:8.8.8.8]:7701",
            "https://[2001:db8::1]:7701",
            "https://example.com:7701",
            "https://studio.local.example.com:7701",
            "https://ts.net:7701",
            "https://evil-ts.net:7701",
            "https://2130706433:7701",
            "https://user@studio.local:7701",
            "https://studio.local:7701/path",
            "http://studio.local:7701",
            "",
        ] {
            assert!(told(&[bad]).is_empty(), "{bad}");
        }
        let many: Vec<String> = (0..50).map(|n| format!("https://10.0.0.{n}:1")).collect();
        assert_eq!(told_addresses(&many).len(), MAX_ADDRESSES);
        assert_eq!(told(&["https://a.local:1", "https://A.local:1"]).len(), 1);
    }

    #[test]
    fn a_told_name_leads_to_no_other_place() {
        let near = Near {
            given: "given.ts.net".into(),
        };
        let allows = |host: &str, ip: &str| near.allows(host, ip.parse().unwrap());
        assert!(allows("studio.local", "192.168.1.4"));
        assert!(allows("studio.tail1.ts.net", "100.64.0.2"));
        for ip in [
            "8.8.8.8",
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "2001:db8::1",
        ] {
            assert!(!allows("studio.tail1.ts.net", ip), "{ip}");
            assert!(allows("given.ts.net", ip), "the person's own choice");
        }
    }

    #[test]
    fn the_address_that_works_outlives_a_new_list() {
        let list = |all: &[&str]| -> Vec<String> { all.iter().map(|a| a.to_string()).collect() };
        let had = list(&["https://10.0.0.4:1", "https://10.0.0.5:1"]);
        let many: Vec<String> = (0..9).map(|n| format!("https://192.168.0.{n}:1")).collect();
        let next = merge_addresses(
            "https://192.168.0.0:1",
            Some("https://10.0.0.5:1"),
            &had,
            &many,
        );
        assert_eq!(next[0], "https://10.0.0.5:1");
        assert_eq!(next.len(), MAX_ADDRESSES);
        assert!(!next.contains(&had[0]), "it has that one no more");
        assert!(!next.contains(&many[0]), "the given one is not named twice");
    }

    #[test]
    fn only_addresses_this_mac_has_now_are_told() {
        // 192.0.2.0/24 is for documentation: no Mac has one.
        let ips = ["192.0.2.7", "127.0.0.1", "::1", "127.0.0.1"];
        let ips = ips.iter().map(|ip| ip.parse().unwrap());
        assert_eq!(present(ips), ["127.0.0.1"]);
    }
}
