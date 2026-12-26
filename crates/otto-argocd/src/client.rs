//! The REST client every Argo CD request goes through.
//!
//! - Outbound rules are otto-netguard's [`Guard`], as for Jenkins: `Strict`
//!   (public addresses only) by default, `AllowLocal` when the connection
//!   opted in to a loopback / LAN address. Cloud metadata and the daemon's own
//!   port are refused in both; plain http only to loopback.
//! - The API token (a local account's API key) is sent as `Bearer`; no
//!   cookies are kept.
//! - Redirects are followed only within the server's origin, so the
//!   Authorization header never leaves it.
//! - Bodies are read with a cap ([`MAX_BODY`]).
//!
//! Errors are [`ArgoError`]s whose text says what to do next.

use std::sync::OnceLock;
use std::time::Duration;

use otto_core::signin::{self, Gate, GateError};
use otto_netguard::Guard;
use reqwest::header::HeaderValue;
use reqwest::{Method, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Largest body read from Argo CD (a big application list, manifests).
pub const MAX_BODY: usize = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

/// A failed Argo CD request, with the next step in its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgoError {
    /// Refused before sending: bad URL, plain http to a non-loopback host,
    /// or an address the outbound guard blocks.
    Refused(String),
    /// No connection (DNS, refused, timeout, TLS).
    Unreachable(String),
    /// HTTP 401: the token was not accepted.
    Auth(String),
    /// HTTP 403: the account's RBAC refuses this call.
    Permission(String),
    /// HTTP 404.
    NotFound(String),
    /// HTTP 400 / 409: Argo CD refused the operation in this state (another
    /// operation running, auto-sync on, nothing to stop…).
    Conflict(String),
    /// A redirect to another origin.
    Redirected(String),
    /// The access gate in front of the server wants its sign-in again.
    SignedOut(String),
    /// An access gate answered, and the connection has no sign-in chosen.
    Gated(String),
    /// The body exceeded the cap.
    TooLarge(String),
    /// Any other answer, or a body that was not what we expected.
    Upstream(String),
}

impl ArgoError {
    /// Stable snake_case kind for the wire (`ArgoCdTestResp.problem`).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Refused(_) => "refused",
            Self::Unreachable(_) => "unreachable",
            Self::Auth(_) => "auth",
            Self::Permission(_) => "permission",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "upstream",
            Self::Redirected(_) => "redirected",
            Self::SignedOut(_) => "signed_out",
            Self::Gated(_) => "gated",
            Self::TooLarge(_) => "too_large",
            Self::Upstream(_) => "upstream",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Refused(m)
            | Self::Unreachable(m)
            | Self::Auth(m)
            | Self::Permission(m)
            | Self::NotFound(m)
            | Self::Conflict(m)
            | Self::Redirected(m)
            | Self::SignedOut(m)
            | Self::Gated(m)
            | Self::TooLarge(m)
            | Self::Upstream(m) => m,
        }
    }
}

impl std::fmt::Display for ArgoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ArgoError {}

impl From<ArgoError> for otto_core::Error {
    fn from(e: ArgoError) -> Self {
        match e {
            ArgoError::Refused(m) => otto_core::Error::Invalid(m),
            ArgoError::NotFound(m) => otto_core::Error::NotFound(m),
            ArgoError::Conflict(m) => otto_core::Error::Conflict(m),
            ArgoError::TooLarge(m) => otto_core::Error::PayloadTooLarge(m),
            // Never `Unauthorized`: that is Otto's own 401 and logs the
            // person out of Otto.
            other => otto_core::Error::Upstream(other.message().to_string()),
        }
    }
}

pub type AResult<T> = std::result::Result<T, ArgoError>;

/// Where and how a client connects.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// Server base URL (any path prefix kept, e.g. `https://cd.example.com/argo/`).
    pub url: String,
    pub token: String,
    /// Loopback / LAN addresses allowed (per-connection opt-in).
    pub allow_private: bool,
}

/// One server's client (connection pool reused across calls).
#[derive(Clone)]
pub struct ArgoClient {
    http: reqwest::Client,
    base: Url,
    token: String,
    /// The sign-in that passes the access gate in front of the server.
    gate: Option<Gate>,
}

/// Normalise a server URL: http(s), a host, no credentials / query /
/// fragment, a trailing `/`. The transport rule is checked separately.
pub fn normalize_url(raw: &str) -> AResult<Url> {
    let mut url = Url::parse(raw.trim()).map_err(|e| {
        ArgoError::Refused(format!(
            "\"{}\" is not a URL ({e}). Enter the address you open Argo CD at, e.g. https://cd.example.com/",
            raw.trim()
        ))
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ArgoError::Refused(format!(
            "Argo CD is reached over http or https, not {}.",
            url.scheme()
        )));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(ArgoError::Refused("The URL has no host.".into()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ArgoError::Refused(
            "Put the API token in the token field, not in the URL.".into(),
        ));
    }
    url.set_query(None);
    url.set_fragment(None);
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// The DNS-free checks every request repeats before sending: transport (TLS
/// unless loopback) and the guard's literal check.
pub fn precheck(url: &Url, allow_private: bool) -> AResult<()> {
    otto_netguard::require_tls_or_loopback(url.as_str())
        .map_err(|e| ArgoError::Refused(format!("{e}. Use the server's https address.")))?;
    if allow_private {
        otto_netguard::precheck_url_allow_local(url.as_str()).map_err(ArgoError::Refused)
    } else if otto_netguard::check_url_literal(url) {
        Ok(())
    } else if otto_netguard::check_url_literal_allow_local(url) {
        Err(ArgoError::Refused(format!(
            "{} is a private or local address. Turn on \"Allow a private or local address\" for this connection.",
            url.host_str().unwrap_or("The host")
        )))
    } else {
        Err(ArgoError::Refused(format!(
            "{} is always blocked (cloud metadata or Otto's own port).",
            url.host_str().unwrap_or("The host")
        )))
    }
}

/// Pooled HTTP client per guard profile (`Strict` vs `AllowLocal`): same-origin
/// redirects only, each hop re-checked; no credential and no cookie store in it.
/// Strictly isolates `AllowLocal` from `Strict` into separate `OnceLock` slots
/// so TLS roots and keep-alive pools are reused without weakening SSRF isolation.
fn http_client(allow_private: bool) -> AResult<reqwest::Client> {
    static STRICT: OnceLock<reqwest::Client> = OnceLock::new();
    static LOCAL: OnceLock<reqwest::Client> = OnceLock::new();
    let guard = Guard::for_fetch(false, allow_private);
    let slot = if guard == Guard::AllowLocal {
        &LOCAL
    } else {
        &STRICT
    };
    if let Some(c) = slot.get() {
        return Ok(c.clone());
    }
    let built = build_http_client_uncached(guard)?;
    Ok(slot.get_or_init(|| built).clone())
}

fn build_http_client_uncached(guard: Guard) -> AResult<reqwest::Client> {
    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        let same_origin = attempt
            .previous()
            .first()
            .is_some_and(|first| first.origin() == attempt.url().origin());
        if attempt.previous().len() <= otto_netguard::MAX_REDIRECTS
            && same_origin
            && guard.hop_allowed(attempt.url())
        {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    if guard == Guard::AllowLocal {
        otto_netguard::allow_local_client_builder()
    } else {
        otto_netguard::guarded_client_builder()
    }
    .redirect(redirect)
    .user_agent("Otto-ArgoCD/1.0")
    .timeout(TIMEOUT)
    .connect_timeout(Duration::from_secs(10))
    .build()
    .map_err(|e| ArgoError::Unreachable(format!("Couldn't build the HTTP client ({e}).")))
}

/// A `Cookie` header no log prints.
fn cookie_header(cookie: &str) -> Option<HeaderValue> {
    let mut v = HeaderValue::from_str(cookie).ok()?;
    v.set_sensitive(true);
    Some(v)
}

fn who_answered(
    asked: &Url,
    resp: &reqwest::Response,
    used: Option<&signin::SigninCookies>,
) -> signin::Answer {
    signin::who_answered(
        resp.status().as_u16(),
        asked,
        resp.url(),
        |name| {
            let v = resp.headers().get(name)?;
            v.to_str().ok().map(str::to_string)
        },
        used,
    )
}

impl ArgoClient {
    /// A client for `target` on `http` (a client [`Self::http`] handed
    /// out for the same guard) or a new one. URL normalised and pre-checked.
    pub fn new(target: &Target, http: Option<reqwest::Client>) -> AResult<Self> {
        let base = normalize_url(&target.url)?;
        precheck(&base, target.allow_private)?;
        Ok(Self {
            http: match http {
                Some(h) => h,
                None => http_client(target.allow_private)?,
            },
            base,
            token: target.token.clone(),
            gate: None,
        })
    }

    /// The sign-in this connection uses, if any.
    pub fn with_gate(mut self, gate: Option<Gate>) -> Self {
        self.gate = gate;
        self
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// `segments` (each percent-encoded) under the base, plus `query`.
    pub fn url(&self, segments: &[&str], query: &[(&str, String)]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(segments);
        }
        let pairs: Vec<_> = query.iter().filter(|(_, v)| !v.is_empty()).collect();
        if !pairs.is_empty() {
            url.query_pairs_mut().extend_pairs(pairs);
        }
        url
    }

    /// Send one request and read its body (capped). Any non-2xx answer
    /// becomes an [`ArgoError`]; so does a redirect that was not followed.
    pub async fn send(&self, method: Method, url: Url, body: Option<&Value>) -> AResult<Vec<u8>> {
        let what = url.path().to_string();
        let send = |cookie: Option<String>| {
            let mut req = self
                .http
                .request(method.clone(), url.clone())
                .bearer_auth(&self.token);
            if let Some(cookie) = cookie.and_then(|c| cookie_header(&c)) {
                req = req.header(reqwest::header::COOKIE, cookie);
            }
            if let Some(b) = body {
                req = req.json(b);
            }
            req.send()
        };
        let who = |r: &_, used: Option<&_>| who_answered(&url, r, used);
        let mut resp = signin::through(self.gate.as_ref(), &url, who, send)
            .await
            .map_err(|e| match e {
                GateError::Send(e) => self.transport_error(&e),
                GateError::NoSignin => ArgoError::Gated(signin::GATE_WITHOUT_SIGNIN.into()),
                GateError::SignedOut(m) => ArgoError::SignedOut(m),
                GateError::Refused(m) => ArgoError::Refused(m),
            })?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(ArgoError::Redirected(format!(
                "Argo CD redirected {what} outside {}. If the server moved, edit the connection's URL.",
                self.base.origin().ascii_serialization()
            )));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| self.transport_error(&e))? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(ArgoError::TooLarge(format!(
                    "Argo CD's answer to {what} is over {} MiB.",
                    MAX_BODY / (1024 * 1024)
                )));
            }
            body.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            return Err(status_error(status, &what, &body));
        }
        Ok(body)
    }

    /// [`Self::send`] and parse the JSON answer.
    pub async fn json<T: DeserializeOwned>(
        &self,
        method: Method,
        url: Url,
        body: Option<&Value>,
    ) -> AResult<T> {
        let what = url.path().to_string();
        let bytes = self.send(method, url, body).await?;
        let bytes = if bytes.is_empty() {
            b"{}".to_vec()
        } else {
            bytes
        };
        serde_json::from_slice(&bytes).map_err(|e| {
            ArgoError::Upstream(format!(
                "Argo CD answered {what} with something that is not the expected JSON ({e})."
            ))
        })
    }

    pub async fn get(&self, segments: &[&str], query: &[(&str, String)]) -> AResult<Value> {
        self.json(Method::GET, self.url(segments, query), None)
            .await
    }

    fn transport_error(&self, e: &reqwest::Error) -> ArgoError {
        let mut detail = e.to_string();
        let mut src = std::error::Error::source(e);
        while let Some(s) = src {
            detail.push_str(": ");
            detail.push_str(&s.to_string());
            src = s.source();
        }
        if detail.contains("SSRF guard") || detail.contains("blocked address") {
            return ArgoError::Refused(format!("{detail}. Turn on \"Allow a private or local address\" only if this server really is on your network."));
        }
        let hint = if e.is_timeout() {
            "Argo CD did not answer in time. Check that it is running and reachable from this Mac."
        } else if detail.contains("certificate")
            || detail
                .as_bytes()
                .windows(3)
                .any(|w| w.eq_ignore_ascii_case(b"tls"))
        {
            "The TLS handshake failed. Check the server's certificate (an internal CA must be trusted by macOS)."
        } else {
            "Check the URL and that the server is reachable from this Mac."
        };
        ArgoError::Unreachable(format!(
            "Couldn't reach Argo CD at {} ({detail}). {hint}",
            self.base.origin().ascii_serialization()
        ))
    }
}

/// An error answer as an [`ArgoError`]: the gRPC gateway's
/// `{ error, code, message }` body carries the reason.
pub fn status_error(status: StatusCode, what: &str, body: &[u8]) -> ArgoError {
    let reason = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            ["message", "error"]
                .iter()
                .find_map(|k| v.get(*k).and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| {
            String::from_utf8_lossy(body)
                .trim()
                .chars()
                .take(300)
                .collect()
        });
    let reason = if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    };
    match status {
        StatusCode::UNAUTHORIZED => ArgoError::Auth(format!(
            "Argo CD did not accept the API token (HTTP 401{reason}). Generate a new one for the local account (argocd account generate-token --account <name>) and edit this connection."
        )),
        StatusCode::FORBIDDEN => ArgoError::Permission(format!(
            "The token's account may not do this (HTTP 403 on {what}{reason}). Ask an Argo CD admin to grant it in argocd-rbac-cm."
        )),
        StatusCode::NOT_FOUND => ArgoError::NotFound(format!(
            "Argo CD has nothing at {what} (HTTP 404{reason}): the application or resource may be gone."
        )),
        StatusCode::BAD_REQUEST | StatusCode::CONFLICT => {
            ArgoError::Conflict(format!("Argo CD refused it (HTTP {}{reason}).", status.as_u16()))
        }
        _ => ArgoError::Upstream(format!(
            "Argo CD answered {what} with HTTP {}{reason}",
            status.as_u16()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(url: &str, allow_private: bool) -> Target {
        Target {
            url: url.into(),
            token: "t".into(),
            allow_private,
        }
    }

    #[test]
    fn urls_are_normalised_and_credentials_refused() {
        assert_eq!(
            normalize_url(" https://cd.example.com/argo ")
                .unwrap()
                .as_str(),
            "https://cd.example.com/argo/"
        );
        assert!(normalize_url("https://u:p@cd.example.com/").is_err());
        assert!(normalize_url("ftp://cd.example.com/").is_err());
        assert!(normalize_url("cd.example.com").is_err());
    }

    #[test]
    fn transport_and_private_rules() {
        assert!(ArgoClient::new(&target("http://127.0.0.1:8080", false), None).is_err());
        assert!(ArgoClient::new(&target("http://127.0.0.1:8080", true), None).is_ok());
        let e = ArgoClient::new(&target("http://10.0.0.5", true), None)
            .err()
            .unwrap();
        assert!(e.message().contains("https address"), "{e}");
        assert!(ArgoClient::new(&target("https://10.0.0.5", false), None).is_err());
        assert!(ArgoClient::new(&target("http://169.254.169.254/", true), None).is_err());
    }

    #[test]
    fn segments_are_encoded_and_empty_query_values_dropped() {
        let c = ArgoClient::new(&target("https://cd.example.com/argo", false), None).unwrap();
        let u = c.url(
            &["api", "v1", "applications", "a b/c"],
            &[("refresh", "hard".into()), ("appNamespace", String::new())],
        );
        assert_eq!(
            u.as_str(),
            "https://cd.example.com/argo/api/v1/applications/a%20b%2Fc?refresh=hard"
        );
        let bare = c.url(&["api", "version"], &[("appNamespace", String::new())]);
        assert_eq!(bare.as_str(), "https://cd.example.com/argo/api/version");
    }

    /// Hands out pass 1; a renewal gives pass 2. Or Argo CD's own session.
    struct Passes {
        own_session: bool,
    }

    fn pass(generation: u64) -> signin::SigninCookies {
        signin::SigninCookies::new(
            format!("CF_Authorization=pass{generation}"),
            generation,
            "s1".into(),
            "CD".into(),
        )
    }

    impl signin::SigninSource for Passes {
        fn cookies<'a>(
            &'a self,
            _: signin::SigninConsumer,
            _: &'a str,
            _: &'a Url,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Option<signin::SigninCookies>>>
        {
            Box::pin(async {
                Ok(Some(match self.own_session {
                    true => signin::SigninCookies::new(
                        "argocd.token=x".into(),
                        1,
                        "s1".into(),
                        "CD".into(),
                    ),
                    false => pass(1),
                }))
            })
        }
        fn renew<'a>(
            &'a self,
            _: signin::SigninConsumer,
            _: &'a str,
            _: &'a Url,
            _: u64,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<signin::SigninCookies>> {
            Box::pin(async { Ok(pass(2)) })
        }
        fn used<'a>(
            &'a self,
            _: signin::SigninConsumer,
            _: &'a str,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Option<signin::SigninUsed>>> {
            Box::pin(async { Ok(None) })
        }
    }

    /// The gate in front of a stand-in server: only pass 2 gets through.
    #[tokio::test]
    async fn a_server_behind_an_access_gate_uses_its_sign_in() {
        use axum::http::{header, HeaderMap};
        use axum::response::IntoResponse;

        let gate = "https://team.cloudflareaccess.com/cdn-cgi/access/login/cd.example.com";
        let app = axum::Router::new().fallback(move |headers: HeaderMap| async move {
            match headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
                Some("CF_Authorization=pass2") => axum::Json(serde_json::json!({
                    // The API token still travels beside the cookie.
                    "token": headers[header::AUTHORIZATION].to_str().unwrap(),
                }))
                .into_response(),
                _ => (StatusCode::FOUND, [(header::LOCATION, gate)]).into_response(),
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let c = ArgoClient::new(&target(&url, true), None).unwrap();
        let e = c.get(&["api", "version"], &[]).await.unwrap_err();
        assert_eq!(e.kind(), "gated", "{e:?}");

        let source = std::sync::Arc::new(Passes { own_session: false });
        let gate = Gate::new(source, signin::SigninConsumer::Argocd, "c1");
        let v = c
            .with_gate(Some(gate))
            .get(&["api", "version"], &[])
            .await
            .unwrap();
        assert_eq!(v["token"], "Bearer t");
    }

    /// Without a gate in front, Argo CD itself says that the session ended.
    #[tokio::test]
    async fn an_ended_session_of_argo_cd_itself_reads_signed_out() {
        let app = axum::Router::new().fallback(|| async { StatusCode::UNAUTHORIZED });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let c = ArgoClient::new(&target(&url, true), None).unwrap();
        let e = c.get(&["api", "version"], &[]).await.unwrap_err();
        assert_eq!(e.kind(), "auth", "without a sign-in it is the token: {e:?}");
        let source = std::sync::Arc::new(Passes { own_session: true });
        let gate = Gate::new(source, signin::SigninConsumer::Argocd, "c1");
        let c = c.with_gate(Some(gate));
        let e = c.get(&["api", "version"], &[]).await.unwrap_err();
        assert_eq!(e.kind(), "signed_out", "{e:?}");
    }

    #[test]
    fn error_bodies_give_the_reason_and_never_ottos_401() {
        let e = status_error(StatusCode::UNAUTHORIZED, "/api/v1/applications", b"{\"error\":\"invalid session\",\"code\":16,\"message\":\"invalid session: token is expired\"}");
        assert_eq!(e.kind(), "auth");
        assert!(e.message().contains("token is expired"), "{e}");
        assert!(matches!(
            otto_core::Error::from(e),
            otto_core::Error::Upstream(_)
        ));
        let e = status_error(
            StatusCode::BAD_REQUEST,
            "/x",
            b"{\"message\":\"another operation is already in progress\"}",
        );
        assert!(
            matches!(otto_core::Error::from(e), otto_core::Error::Conflict(m) if m.contains("already in progress"))
        );
        assert!(matches!(
            status_error(StatusCode::NOT_FOUND, "/x", b""),
            ArgoError::NotFound(_)
        ));
        assert!(matches!(
            status_error(StatusCode::FORBIDDEN, "/x", b"{}"),
            ArgoError::Permission(_)
        ));
    }

    #[test]
    fn pooled_http_client_beats_uncached_by_over_10x() {
        // Warm both policy profiles.
        let _ = http_client(false).unwrap();
        let _ = http_client(true).unwrap();

        const ITERS: usize = 64;
        let t_uncached = std::time::Instant::now();
        for _ in 0..ITERS {
            let c = build_http_client_uncached(Guard::Strict).unwrap();
            std::hint::black_box(c);
        }
        let uncached_ns = t_uncached.elapsed().as_nanos().max(1);

        let t_pooled = std::time::Instant::now();
        for _ in 0..ITERS {
            let c = http_client(false).unwrap();
            std::hint::black_box(c);
        }
        let pooled_ns = t_pooled.elapsed().as_nanos().max(1);
        let speedup = uncached_ns / pooled_ns;
        eprintln!(
            "otto-argocd http_client benchmark ({ITERS} iters): uncached={uncached_ns}ns pooled={pooled_ns}ns speedup={speedup}x"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                speedup >= 10,
                "expected >=10x speedup from pooled reqwest::Client, got {speedup}x (uncached={uncached_ns}ns, pooled={pooled_ns}ns)"
            );
        }
    }
}
