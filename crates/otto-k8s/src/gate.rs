//! Clusters behind an access gate (Cloudflare Access) that use a sign-in
//! (otto-signin). kubectl cannot send the gate's cookie, so its kubeconfig
//! points at a relay in this process:
//!
//! * **HTTP** (the API server is published as a web address): a TLS relay on
//!   127.0.0.1 adds the cookie to each request and forwards it to the one server
//!   of the kubeconfig. It answers only a caller that asks for its random name
//!   in the TLS handshake ("tls-server-name" of the 0600 kubeconfig). A secret
//!   in the address would show in "ps", and a client certificate would turn the
//!   kubeconfig's own credential plugin off.
//! * **TCP** (published with "cloudflared access tcp"): a CONNECT proxy on
//!   127.0.0.1 carries kubectl's own TLS connection to the API server inside a
//!   WebSocket, the way cloudflared does (carrier/websocket.go). It takes a
//!   random password. cloudflared itself is not run: with an expired token it
//!   opens a browser sign-in the person did not ask for, and it keeps the token
//!   in a file.
//!
//! The cookie is asked for at every request, so a renewal needs no restart, and
//! a refused one is renewed once ([`signin::through`]). Neither relay follows a
//! redirect, and neither hands a cookie back. What stays open (k9s in a tunnel,
//! an exec, a log that is followed) closes when the session is over ([`Session`]).

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt, TryStreamExt};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::signin::{
    self, Answer, Gate, GateError, Session, SigninConsumer, SigninCookies, SigninSource, SigninUsed,
};
use otto_core::{Error, Id, Result};
use otto_state::K8sCluster;
use reqwest::Url;
use rustls::crypto::aws_lc_rs;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{connect_async_tls_with_config, Connector};

use crate::eks_token;

const DERIVE_TIMEOUT: Duration = Duration::from_secs(30);
/// The API server takes at most 3 MiB in one request.
const MAX_REQUEST: usize = 32 * 1024 * 1024;
const MAX_HEAD: usize = 16 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Who reads the kubeconfig: kubectl calls get the cached token, a long k9s
/// session keeps the credential plugin (see [`eks_token`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reader {
    Kubectl,
    K9s,
}

struct Entry {
    route: Route,
    relay: Relay,
    /// The kubeconfig written for each reader, and what it was made from.
    files: HashMap<Reader, (String, PathBuf)>,
}

/// Where a relay leads. A cluster whose route changes gets a new relay.
#[derive(Debug, Clone, PartialEq)]
struct Route {
    /// The kubeconfig's server.
    server: Url,
    /// The https address the gate protects.
    gated: Url,
    tcp: bool,
    /// A CA of the kubeconfig, trusted besides the public ones.
    ca_pem: Option<Vec<u8>>,
    /// The kubeconfig's own proxy.
    proxy: Option<String>,
}

/// A running relay; dropping it closes the port and its connections.
struct Relay {
    port: u16,
    access: Access,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

enum Access {
    Name { name: String, cert_pem: String },
    Password(String),
}

static ENTRIES: LazyLock<Mutex<HashMap<Id, Entry>>> = LazyLock::new(Default::default);
static LOCKS: KeyedLocks<Id> = KeyedLocks::new();

fn entries() -> std::sync::MutexGuard<'static, HashMap<Id, Entry>> {
    ENTRIES.lock().unwrap_or_else(|p| p.into_inner())
}

fn file_of(data_dir: &Path, id: &Id, reader: Reader) -> PathBuf {
    let safe: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    let suffix = match reader {
        Reader::Kubectl => "",
        Reader::K9s => "-k9s",
    };
    eks_token::token_dir(data_dir).join(format!("signin-{safe}{suffix}.json"))
}

/// Close the relay and remove its files (deleted, edited, no sign-in any more).
pub fn forget(id: &Id, data_dir: &Path) {
    entries().remove(id);
    for reader in [Reader::Kubectl, Reader::K9s] {
        let _ = std::fs::remove_file(file_of(data_dir, id, reader));
    }
}

/// `cluster` with the kubeconfig that leads through its sign-in, or as it is when
/// it uses none. Signed out is said here, before any kubectl runs.
pub async fn through_signin(
    source: Option<Arc<dyn SigninSource>>,
    program: &str,
    data_dir: &Path,
    cluster: &K8sCluster,
    env: &[(String, String)],
    reader: Reader,
) -> Result<K8sCluster> {
    let Some(source) = source else {
        return Ok(cluster.clone());
    };
    let gate = Gate::new(source, SigninConsumer::K8s, &cluster.id);
    let Some(used) = gate.used().await? else {
        if entries().contains_key(&cluster.id) {
            forget(&cluster.id, data_dir);
        }
        return Ok(cluster.clone());
    };
    let _one = LOCKS.lock(&cluster.id).await;
    let made_from = format!(
        "{}\u{1}{}\u{1}{}",
        eks_token::fingerprint(cluster),
        used.url,
        used.tcp
    );
    let ready = entries().get(&cluster.id).and_then(|e| {
        let (from, path) = e.files.get(&reader)?;
        (*from == made_from && path.is_file()).then(|| (e.route.gated.clone(), path.clone()))
    });
    let (gated, path) = match ready {
        Some(r) => r,
        None => {
            derive(
                &gate, &used, program, data_dir, cluster, env, reader, made_from,
            )
            .await?
        }
    };
    // Also one silent renewal when the pass has run out.
    gate.cookies(&gated).await?;
    let mut c = cluster.clone();
    c.kubeconfig_path = Some(path.to_string_lossy().into_owned());
    Ok(c)
}

#[allow(clippy::too_many_arguments)]
async fn derive(
    gate: &Gate,
    used: &SigninUsed,
    program: &str,
    data_dir: &Path,
    cluster: &K8sCluster,
    env: &[(String, String)],
    reader: Reader,
    made_from: String,
) -> Result<(Url, PathBuf)> {
    let mut cfg = eks_token::minified(program, cluster, env, DERIVE_TIMEOUT)
        .await
        .map_err(|e| Error::Invalid(format!("Couldn't read the cluster's kubeconfig: {e}")))?;
    otto_core::kubeconfig_policy::check_kubeconfig(&cfg, None).map_err(Error::Invalid)?;
    let route = route(&cfg, used)?;
    // The sign-in is for one address; say so now, not in a kubectl error.
    gate.cookies(&route.gated).await?;

    // A relay that runs stays in its place while the file is written: k9s may be
    // on it, and this request may go away or fail.
    let runs = match entries().get(&cluster.id).filter(|e| e.route == route) {
        Some(e) => {
            point_at(&mut cfg, &e.relay)?;
            true
        }
        None => false,
    };
    let mut made = None;
    if !runs {
        let relay = if route.tcp {
            tcp_relay(gate.clone(), &route).await
        } else {
            http_relay(gate.clone(), &route).await
        }
        .map_err(|e| Error::Internal(format!("sign-in relay: {e}")))?;
        point_at(&mut cfg, &relay)?;
        made = Some(Entry {
            relay,
            route: route.clone(),
            files: HashMap::new(),
        });
    }
    let path = file_of(data_dir, &cluster.id, reader);
    let (to, body) = (path.clone(), serde_json::to_vec(&cfg)?);
    tokio::task::spawn_blocking(move || eks_token::write_private(&to, &body))
        .await
        .map_err(|_| Error::Internal("write task".into()))?
        .map_err(|e| Error::Internal(format!("write kubeconfig: {e}")))?;
    let mut entries = entries();
    if let Some(entry) = made {
        entries.insert(cluster.id.clone(), entry);
    }
    let Some(entry) = entries.get_mut(&cluster.id) else {
        // Edited or deleted meanwhile (`forget`): the file leads nowhere.
        let _ = std::fs::remove_file(&path);
        return Err(Error::Conflict(
            "The cluster was changed at this moment. Try again.".into(),
        ));
    };
    entry.files.insert(reader, (made_from, path.clone()));
    Ok((route.gated, path))
}

fn route(cfg: &Value, used: &SigninUsed) -> Result<Route> {
    let cluster = cfg
        .pointer("/clusters/0/cluster")
        .ok_or_else(|| Error::Invalid("The kubeconfig context has no cluster.".into()))?;
    let text = |k: &str| {
        cluster
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let server = text("server")
        .and_then(|s| Url::parse(s).ok())
        .ok_or_else(|| Error::Invalid("The kubeconfig cluster has no server address.".into()))?;
    let gated = if used.tcp {
        let mut url = Url::parse(&used.url)
            .map_err(|_| Error::Invalid("The sign-in has no valid address.".into()))?;
        url.set_path("/");
        url.set_query(None);
        url
    } else {
        server.clone()
    };
    let user = cfg.pointer("/users/0/user").cloned().unwrap_or_default();
    if !used.tcp
        && user.get("client-certificate-data").is_some()
        && user.get("token").is_none()
        && user.get("exec").is_none()
    {
        return Err(Error::Invalid(
            "This cluster signs you in with a client certificate, which cannot pass an HTTP access gate. Publish its API server as TCP and turn on “Published as TCP”, or use a token in the kubeconfig."
                .into(),
        ));
    }
    Ok(Route {
        ca_pem: text("certificate-authority-data").and_then(|b| {
            base64::engine::general_purpose::STANDARD
                .decode(b.trim())
                .ok()
        }),
        proxy: text("proxy-url").map(str::to_string),
        tcp: used.tcp,
        server,
        gated,
    })
}

/// Make the minified kubeconfig lead to `relay`.
fn point_at(cfg: &mut Value, relay: &Relay) -> Result<()> {
    let cluster = cfg
        .pointer_mut("/clusters/0/cluster")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::Invalid("The kubeconfig context has no cluster.".into()))?;
    match &relay.access {
        Access::Name { name, cert_pem } => {
            let mut server = cluster
                .get("server")
                .and_then(Value::as_str)
                .and_then(|s| Url::parse(s).ok())
                .ok_or_else(|| Error::Invalid("The cluster has no server address.".into()))?;
            // The server's own path stays: Otto reads the API prefix from it.
            let _ = server.set_scheme("https");
            let _ = server.set_host(Some("127.0.0.1"));
            let _ = server.set_port(Some(relay.port));
            for k in [
                "insecure-skip-tls-verify",
                "proxy-url",
                "certificate-authority",
            ] {
                cluster.remove(k);
            }
            let server = server.as_str().trim_end_matches('/');
            cluster.insert("server".into(), json!(server));
            cluster.insert("tls-server-name".into(), json!(name));
            let pem = base64::engine::general_purpose::STANDARD.encode(cert_pem);
            cluster.insert("certificate-authority-data".into(), json!(pem));
        }
        Access::Password(password) => {
            cluster.insert(
                "proxy-url".into(),
                json!(format!("http://otto:{password}@127.0.0.1:{}", relay.port)),
            );
        }
    }
    Ok(())
}

// -- The HTTP relay ----------------------------------------------------------

type Body = UnsyncBoxBody<Bytes, reqwest::Error>;
type Anyhow = Box<dyn std::error::Error + Send + Sync>;

struct Upstream {
    gate: Gate,
    server: Url,
    http: reqwest::Client,
}

async fn http_relay(gate: Gate, route: &Route) -> std::result::Result<Relay, Anyhow> {
    let mut http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // An exec or port-forward is an HTTP/1.1 Upgrade.
        .http1_only()
        // Bodies pass as they are.
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .connect_timeout(CONNECT_TIMEOUT);
    if let Some(pem) = &route.ca_pem {
        http = http.tls_certs_merge(reqwest::Certificate::from_pem_bundle(pem)?);
    }
    if let Some(proxy) = &route.proxy {
        http = http.proxy(reqwest::Proxy::all(proxy)?);
    }
    let up = Arc::new(Upstream {
        gate,
        server: route.server.clone(),
        http: http.build()?,
    });
    let (tls, access) = identity()?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(accept(listener, move |socket| {
        let (acceptor, up) = (acceptor.clone(), up.clone());
        async move {
            // Without the name there is no handshake (`ByName`).
            let shake = tokio::time::timeout(CONNECT_TIMEOUT, acceptor.accept(socket));
            let Ok(Ok(tls)) = shake.await else { return };
            let service = hyper::service::service_fn(move |req| {
                let up = up.clone();
                async move { Ok::<_, Infallible>(up.forward(req).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(tls), service)
                .with_upgrades()
                .await;
        }
    }));
    Ok(Relay { port, access, task })
}

async fn accept<F, Fut>(listener: TcpListener, serve: F)
where
    F: Fn(TcpStream) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            socket = listener.accept() => match socket {
                Ok((socket, _)) => {
                    let _ = socket.set_nodelay(true);
                    open.spawn(serve(socket));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some(_) = open.join_next() => {}
        }
    }
}

/// The name a caller must ask for in the TLS handshake. Without it the relay
/// shows no certificate and ends the handshake.
#[derive(Debug)]
struct ByName {
    name: String,
    cert: Arc<rustls::sign::CertifiedKey>,
}

impl rustls::server::ResolvesServerCert for ByName {
    fn resolve(
        &self,
        hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        same(hello.server_name()?, &self.name).then(|| self.cert.clone())
    }
}

fn random(bytes: usize) -> std::result::Result<String, Anyhow> {
    let mut secret = vec![0u8; bytes];
    aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut secret)
        .map_err(|_| "no random numbers")?;
    Ok(hex::encode(secret))
}

/// A certificate for a name nobody can guess, made for this relay alone.
fn identity() -> std::result::Result<(rustls::ServerConfig, Access), Anyhow> {
    // One DNS label holds 63 characters.
    let name = format!("{}.otto.invalid", random(24)?);
    let made = rcgen::generate_simple_self_signed(vec![name.clone()])?;
    let provider = Arc::new(aws_lc_rs::default_provider());
    let cert = rustls::sign::CertifiedKey::from_der(
        vec![made.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()).into(),
        &provider,
    )?;
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(ByName {
            name: name.clone(),
            cert: Arc::new(cert),
        }));
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let cert_pem = made.cert.pem();
    Ok((tls, Access::Name { name, cert_pem }))
}

/// Headers that belong to one connection (RFC 9110, 7.6.1).
static HOP: [HeaderName; 7] = [
    header::CONNECTION,
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

fn forwardable(mut headers: HeaderMap, upgrade: bool) -> HeaderMap {
    let kept = upgrade
        .then(|| headers.get(header::UPGRADE).cloned())
        .flatten();
    for name in &HOP {
        headers.remove(name);
    }
    if let Some(protocol) = kept {
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, protocol);
    }
    headers
}

impl Upstream {
    async fn forward(&self, mut req: Request<Incoming>) -> Response<Body> {
        let upgrade = req
            .headers()
            .contains_key(header::UPGRADE)
            .then(|| hyper::upgrade::on(&mut req));
        let (parts, body) = req.into_parts();
        // Only the path is the caller's: the host is always the kubeconfig's.
        let mut url = self.server.clone();
        url.set_path(parts.uri.path());
        url.set_query(parts.uri.query());
        let body = if upgrade.is_some() {
            Bytes::new()
        } else {
            match Limited::new(body, MAX_REQUEST).collect().await {
                Ok(b) => b.to_bytes(),
                Err(_) => return refuse("The request is too large."),
            }
        };
        let mut headers = forwardable(parts.headers, upgrade.is_some());
        for name in [header::HOST, header::CONTENT_LENGTH, header::COOKIE] {
            headers.remove(name);
        }
        let send = |cookie: Option<String>| {
            let mut headers = headers.clone();
            if let Some(mut v) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
                v.set_sensitive(true);
                headers.insert(header::COOKIE, v);
            }
            let req = self
                .http
                .request(parts.method.clone(), url.clone())
                .headers(headers);
            if body.is_empty() {
                req.send()
            } else {
                req.body(body.clone()).send()
            }
        };
        let session = Mutex::default();
        let who = |r: &reqwest::Response, used: Option<&SigninCookies>| {
            keep(&session, used);
            let answer = signin::who_answered(
                r.status().as_u16(),
                &url,
                r.url(),
                |n| r.headers().get(n)?.to_str().ok().map(str::to_string),
                used,
            );
            match answer {
                // kubectl gets a new token of its own after a 401: it must see it.
                Answer::LoggedOut if r.status() == StatusCode::UNAUTHORIZED => Answer::Service,
                a => a,
            }
        };
        let resp = match signin::through(Some(&self.gate), &url, who, send).await {
            Ok(r) => r,
            Err(GateError::SignedOut(m)) => return refuse(&m),
            Err(GateError::Refused(m)) => return refuse(&m),
            Err(GateError::NoSignin) => return refuse(signin::GATE_WITHOUT_SIGNIN),
            Err(GateError::Send(e)) => {
                return refuse(&unreachable(&url, &e.without_url()));
            }
        };
        let session = kept(session);
        let status = resp.status();
        let switching = status == StatusCode::SWITCHING_PROTOCOLS;
        let mut out: Response<Body> = Response::new(
            Full::<Bytes>::default()
                .map_err(|e| match e {})
                .boxed_unsync(),
        );
        *out.status_mut() = status;
        *out.headers_mut() = forwardable(resp.headers().clone(), switching);
        // The gate's cookies stay in Otto.
        out.headers_mut().remove(header::SET_COOKIE);
        match upgrade {
            Some(client) if switching => {
                tokio::spawn(async move {
                    let (Ok(mut server), Ok(client)) = (resp.upgrade().await, client.await) else {
                        return;
                    };
                    let mut client = TokioIo::new(client);
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut server, &mut client) => {}
                        () = session.over() => {}
                    }
                });
            }
            _ => {
                *out.body_mut() = StreamBody::new(
                    resp.bytes_stream()
                        .take_until(session.over())
                        .map_ok(Frame::data),
                )
                .boxed_unsync();
            }
        }
        out
    }
}

/// reqwest's own text is only "error sending request".
fn causes(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut next = e.source();
    while let Some(e) = next {
        text = format!("{text}: {e}");
        next = e.source();
    }
    text
}

/// How a relay's "no connection" starts; `classify_failure` finds it in what
/// kubectl printed.
pub(crate) const UNREACHABLE: &str = "Couldn't reach the cluster: ";

fn unreachable(url: &Url, e: &(dyn std::error::Error + 'static)) -> String {
    let Some(cert) = certificate_error(e) else {
        return format!("{UNREACHABLE}{}", causes(e));
    };
    use rustls::CertificateError as C;
    let host = url.host_str().unwrap_or_default();
    let (why, untrusted) = match cert {
        C::UnknownIssuer => ("this Mac does not trust who issued it".into(), true),
        C::NotValidForName | C::NotValidForNameContext { .. } => {
            ("it is for another name".into(), false)
        }
        // macOS' words, in the language of the Mac, then its code (not trusted).
        other => {
            let text = other.to_string();
            let untrusted = text.contains("-67843");
            (text, untrusted)
        }
    };
    let next = if untrusted {
        " If your company inspects web traffic, add its root certificate to the Keychain and set it to Always Trust, then try again."
    } else {
        ""
    };
    format!("{UNREACHABLE}the certificate of {host} was refused ({why}).{next}")
}

/// The refused certificate behind an error, wherever a library wrapped it.
fn certificate_error<'a>(
    e: &'a (dyn std::error::Error + 'static),
) -> Option<&'a rustls::CertificateError> {
    if let Some(rustls::Error::InvalidCertificate(c)) = e.downcast_ref() {
        return Some(c);
    }
    // An io::Error leaves the error it holds out of `source`.
    let held = e
        .downcast_ref::<std::io::Error>()
        .and_then(|io| io.get_ref())
        .and_then(|inner| certificate_error(inner));
    held.or_else(|| certificate_error(e.source()?))
}

/// Plain text with 403 is the one refusal whose words kubectl prints as they are;
/// for a 503 or a JSON body it prints its own (checked with kubectl 1.30).
fn refuse(message: &str) -> Response<Body> {
    let body = Full::new(Bytes::from(message.to_string()));
    let mut r = Response::new(body.map_err(|e| match e {}).boxed_unsync());
    *r.status_mut() = StatusCode::FORBIDDEN;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    r
}

// -- The TCP relay -----------------------------------------------------------

struct Tunnel {
    gate: Gate,
    /// The https address of the published TCP service.
    gated: Url,
    /// The only target kubectl may name: the kubeconfig's server.
    target: String,
    /// `Basic …`
    authorization: String,
    tls: Arc<rustls::ClientConfig>,
}

/// TLS to the published address. The Mac's own trust store decides, as for every
/// other request of the daemon (reqwest), so a company's inspection CA works here
/// too; `more` is trusted besides. The kubeconfig's CA is not: it vouches for the
/// API server, whose TLS runs inside this one and which kubectl checks itself. The
/// provider is named: with both of rustls' linked, a default one is a panic.
fn dial_tls(
    more: Vec<rustls::pki_types::CertificateDer<'static>>,
) -> std::result::Result<Arc<rustls::ClientConfig>, Anyhow> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let verifier =
        rustls_platform_verifier::Verifier::new_with_extra_roots(more, provider.clone())?;
    Ok(Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth(),
    ))
}

async fn tcp_relay(gate: Gate, route: &Route) -> std::result::Result<Relay, Anyhow> {
    tcp_relay_over(gate, route, dial_tls(Vec::new())?).await
}

async fn tcp_relay_over(
    gate: Gate,
    route: &Route,
    tls: Arc<rustls::ClientConfig>,
) -> std::result::Result<Relay, Anyhow> {
    let password = random(32)?;
    let host = route.server.host_str().ok_or("the server has no host")?;
    let port = route
        .server
        .port_or_known_default()
        .ok_or("the server has no port")?;
    let tunnel = Arc::new(Tunnel {
        gate,
        gated: route.gated.clone(),
        target: format!("{host}:{port}"),
        authorization: format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("otto:{password}"))
        ),
        tls,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(accept(listener, move |socket| {
        let tunnel = tunnel.clone();
        async move { tunnel.serve(socket).await }
    }));
    Ok(Relay {
        port,
        access: Access::Password(password),
        task,
    })
}

/// The session of the cookies an answer came with. The last answer counts.
fn keep(session: &Mutex<Session>, used: Option<&SigninCookies>) {
    let of = used.map(|c| c.session.clone()).unwrap_or_default();
    *session.lock().unwrap_or_else(|p| p.into_inner()) = of;
}

fn kept(session: Mutex<Session>) -> Session {
    session.into_inner().unwrap_or_else(|p| p.into_inner())
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

enum Dialled {
    Open(Box<Ws>),
    Answer(u16, HeaderMap),
}

/// Equal, in a time that says nothing about where they differ.
fn same(a: &str, b: &str) -> bool {
    use sha2::{Digest, Sha256};
    Sha256::digest(a) == Sha256::digest(b)
}

impl Tunnel {
    async fn serve(&self, mut socket: TcpStream) {
        let head = tokio::time::timeout(CONNECT_TIMEOUT, read_head(&mut socket));
        let Ok(Some(head)) = head.await else { return };
        let mut lines = head.split("\r\n");
        let mut request = lines.next().unwrap_or_default().split(' ');
        let (method, target) = (request.next(), request.next().unwrap_or_default());
        let authorized = lines
            .filter_map(|l| l.split_once(':'))
            .find(|(n, _)| n.eq_ignore_ascii_case("proxy-authorization"))
            .is_some_and(|(_, v)| same(v.trim(), &self.authorization));
        let refusal = if !authorized {
            Some("407 Proxy Authentication Required".to_string())
        } else if method != Some("CONNECT") || !target.eq_ignore_ascii_case(&self.target) {
            Some("403 Only the cluster's own address is reached here".to_string())
        } else {
            None
        };
        let opened = match refusal {
            Some(r) => Err(r),
            None => self.dial().await.map_err(|m| format!("503 {m}")),
        };
        let (ws, session) = match opened {
            Ok(opened) => opened,
            Err(line) => {
                // kubectl prints the reason phrase.
                let line = line.replace(['\r', '\n'], " ");
                let answer =
                    format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = socket.write_all(answer.as_bytes()).await;
                return;
            }
        };
        if socket
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .is_ok()
        {
            tokio::select! {
                () = bridge(socket, ws) => {}
                // The gate asked once, at the start: signed out ends it here.
                () = session.over() => {}
            }
        }
    }

    async fn dial(&self) -> std::result::Result<(Ws, Session), String> {
        let mut ws_url = self.gated.clone();
        let scheme = if ws_url.scheme() == "http" {
            "ws"
        } else {
            "wss"
        };
        ws_url
            .set_scheme(scheme)
            .map_err(|()| "The sign-in has no web address.".to_string())?;
        let send = |cookie: Option<String>| {
            let url = ws_url.clone();
            async move { self.dial_once(&url, cookie).await }
        };
        let session = Mutex::default();
        let who = |d: &Dialled, used: Option<&SigninCookies>| {
            keep(&session, used);
            match d {
                Dialled::Open(_) => Answer::Service,
                Dialled::Answer(status, headers) => signin::who_answered(
                    *status,
                    &self.gated,
                    &self.gated,
                    |n| headers.get(n)?.to_str().ok().map(str::to_string),
                    used,
                ),
            }
        };
        match signin::through(Some(&self.gate), &self.gated, who, send).await {
            Ok(Dialled::Open(ws)) => Ok((*ws, kept(session))),
            Ok(Dialled::Answer(status, _)) => Err(format!(
                "The cluster's address answered HTTP {status}, not a TCP tunnel. Is it published as TCP?"
            )),
            Err(GateError::SignedOut(m) | GateError::Refused(m) | GateError::Send(m)) => Err(m),
            Err(GateError::NoSignin) => Err(signin::GATE_WITHOUT_SIGNIN.into()),
        }
    }

    async fn dial_once(
        &self,
        url: &Url,
        cookie: Option<String>,
    ) -> std::result::Result<Dialled, String> {
        let mut req = url
            .as_str()
            .into_client_request()
            .map_err(|_| "The sign-in has no web address.".to_string())?;
        if let Some(cookie) = cookie {
            // cloudflared sends the token in this header.
            let token = cookie
                .split("; ")
                .find_map(|c| c.strip_prefix("CF_Authorization="));
            for (name, value) in [("cf-access-token", token), ("cookie", Some(&*cookie))] {
                if let Some(mut v) = value.and_then(|v| HeaderValue::from_str(v).ok()) {
                    v.set_sensitive(true);
                    req.headers_mut().insert(name, v);
                }
            }
        }
        let tls = Connector::Rustls(self.tls.clone());
        let dial = connect_async_tls_with_config(req, None, false, Some(tls));
        match tokio::time::timeout(CONNECT_TIMEOUT, dial).await {
            Ok(Ok((ws, _))) => Ok(Dialled::Open(Box::new(ws))),
            Ok(Err(tungstenite::Error::Http(r))) => {
                Ok(Dialled::Answer(r.status().as_u16(), r.headers().clone()))
            }
            Ok(Err(e)) => Err(unreachable(url, &e)),
            Err(_) => Err("The cluster did not answer in time.".into()),
        }
    }
}

/// One request head, read byte by byte so that nothing after it is taken.
async fn read_head(socket: &mut TcpStream) -> Option<String> {
    let mut head = Vec::with_capacity(512);
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD {
            return None;
        }
        head.push(socket.read_u8().await.ok()?);
    }
    String::from_utf8(head).ok()
}

/// Bytes one way, binary messages the other, until either side ends.
async fn bridge(socket: TcpStream, ws: Ws) {
    let (mut from_kubectl, mut to_kubectl) = socket.into_split();
    let (mut to_cluster, mut from_cluster) = ws.split();
    let up = async {
        let mut buf = vec![0u8; 32 * 1024];
        while let Ok(n) = from_kubectl.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let chunk = Message::Binary(Bytes::copy_from_slice(&buf[..n]));
            if to_cluster.send(chunk).await.is_err() {
                break;
            }
        }
        let _ = to_cluster.close().await;
    };
    let down = async {
        while let Some(Ok(message)) = from_cluster.next().await {
            let bytes = match message {
                Message::Binary(b) => b,
                Message::Text(t) => Bytes::copy_from_slice(t.as_bytes()),
                Message::Close(_) => break,
                _ => continue,
            };
            if to_kubectl.write_all(&bytes).await.is_err() {
                break;
            }
        }
    };
    tokio::select! { () = up => {}, () = down => {} }
}

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
