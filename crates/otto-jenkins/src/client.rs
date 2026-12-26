//! The REST client every controller request goes through.
//!
//! - Outbound rules are otto-netguard's [`Guard`]: `Strict` (public
//!   addresses only) by default, `AllowLocal` when the controller opted in to
//!   a loopback / LAN address. Cloud metadata and the daemon's own port are
//!   refused in both.
//! - Basic `user:token` is sent preemptively (Jenkins answers 403, not 401,
//!   to an anonymous request). Token requests are exempt from CSRF crumbs, so
//!   the client never fetches a crumb and keeps no cookies.
//! - Redirects are followed only within the controller's origin, so the
//!   Authorization header never leaves it.
//! - Bodies are read with a cap ([`MAX_BODY`] unless the call says less).
//!
//! Errors are [`JenkinsError`]s whose text says what to do next.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use otto_core::signin::{self, Gate, GateError};
use otto_netguard::Guard;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use serde::de::DeserializeOwned;

/// Largest body read from a controller (a long console log chunk, the GDSL).
pub const MAX_BODY: usize = 32 * 1024 * 1024;
/// Per-request timeout (connect + whole response).
const TIMEOUT: Duration = Duration::from_secs(30);
/// The same for a streamed artefact download, which may be hundreds of MiB.
const STREAM_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// A failed controller request, with the next step in its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JenkinsError {
    /// Refused before sending: bad URL, plain http to a non-loopback host,
    /// or an address the outbound guard blocks.
    Refused(String),
    /// No connection (DNS, refused, timeout, TLS).
    Unreachable(String),
    /// HTTP 401: Jenkins did not accept the username + API token.
    Auth(String),
    /// HTTP 403: the user lacks the permission for this call.
    Permission(String),
    /// HTTP 404.
    NotFound(String),
    /// A redirect to another origin (followed only within the controller).
    Redirected(String),
    /// The access gate in front of the controller wants its sign-in again.
    SignedOut(String),
    /// An access gate answered, and the controller has no sign-in chosen.
    Gated(String),
    /// The body exceeded the cap.
    TooLarge(String),
    /// Any other non-2xx answer, or a body that was not what we expected.
    Upstream(String),
}

impl JenkinsError {
    /// Stable snake_case kind for the wire (`JenkinsTestResp.problem`).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Refused(_) => "refused",
            Self::Unreachable(_) => "unreachable",
            Self::Auth(_) => "auth",
            Self::Permission(_) => "permission",
            Self::NotFound(_) => "not_found",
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
            | Self::Redirected(m)
            | Self::SignedOut(m)
            | Self::Gated(m)
            | Self::TooLarge(m)
            | Self::Upstream(m) => m,
        }
    }
}

impl std::fmt::Display for JenkinsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for JenkinsError {}

impl From<JenkinsError> for otto_core::Error {
    fn from(e: JenkinsError) -> Self {
        match e {
            JenkinsError::Refused(m) => otto_core::Error::Invalid(m),
            JenkinsError::NotFound(m) => otto_core::Error::NotFound(m),
            JenkinsError::TooLarge(m) => otto_core::Error::PayloadTooLarge(m),
            // Never `Unauthorized`: that is Otto's own 401 and logs the
            // person out of Otto.
            other => otto_core::Error::Upstream(other.message().to_string()),
        }
    }
}

pub type JResult<T> = std::result::Result<T, JenkinsError>;

/// Where and how a client connects.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// Controller base URL (any context path kept, e.g. `https://ci/jenkins/`).
    pub url: String,
    pub username: String,
    pub token: String,
    /// Loopback / LAN addresses allowed (per-controller opt-in).
    pub allow_private: bool,
}

/// A response that passed the status checks.
#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// Result of streaming a bounded tail (or post-offset suffix) of a text endpoint.
#[derive(Debug)]
pub struct TailReply {
    pub body: Vec<u8>,
    /// Total raw bytes consumed from the upstream body stream.
    pub total_bytes: u64,
    /// Complete lines discarded before `body` while maintaining the rolling tail window.
    pub dropped_lines: usize,
    /// `true` when earlier bytes were trimmed or the stream hit its byte/time budget.
    pub truncated: bool,
    /// `true` when `skip_bytes > 0` was skipped cleanly and `body` holds only bytes after it.
    pub incremental: bool,
}

impl Reply {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    /// Zero-copy conversion to `String` when the response body is valid UTF-8.
    pub fn into_text(self) -> String {
        String::from_utf8(self.body)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// One controller's client. Keep it for a burst of calls (a page load, a
/// log poller): its connection pool is reused across them.
#[derive(Clone)]
pub struct JenkinsClient {
    http: reqwest::Client,
    base: Url,
    username: String,
    token: String,
    /// The sign-in that passes the access gate in front of the controller.
    gate: Option<Gate>,
    /// Whose answers these are (base, user, a hash of the token): the key
    /// prefix of [`Self::shared`], so no answer crosses a credential.
    scope: Arc<str>,
}

/// Normalise a controller URL: http(s), a host, no credentials / query /
/// fragment, a trailing `/`. The transport rule is checked separately.
pub fn normalize_url(raw: &str) -> JResult<Url> {
    let mut url = Url::parse(raw.trim())
        .map_err(|e| JenkinsError::Refused(format!("\"{}\" is not a URL ({e}). Enter the address you open Jenkins at, e.g. https://ci.example.com/", raw.trim())))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(JenkinsError::Refused(format!(
            "Jenkins is reached over http or https, not {}.",
            url.scheme()
        )));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(JenkinsError::Refused("The URL has no host.".into()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(JenkinsError::Refused(
            "Put the username in its own field and the API token in the token field, not in the URL."
                .into(),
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

/// The guard a controller's requests run under.
pub fn guard_for(target: &Target) -> Guard {
    Guard::for_fetch(false, target.allow_private)
}

/// The DNS-free checks every request repeats before sending: transport (TLS
/// unless loopback) and the guard's literal check.
pub fn precheck(url: &Url, target: &Target) -> JResult<()> {
    otto_netguard::require_tls_or_loopback(url.as_str())
        .map_err(|e| JenkinsError::Refused(format!("{e}. Use the controller's https address.")))?;
    if target.allow_private {
        otto_netguard::precheck_url_allow_local(url.as_str()).map_err(JenkinsError::Refused)
    } else if otto_netguard::check_url_literal(url) {
        Ok(())
    } else {
        Err(JenkinsError::Refused(private_hint(url)))
    }
}

/// The refusal text of a Strict-mode block, with the opt-in named when it
/// would help (a private / loopback address, not metadata or the daemon).
fn private_hint(url: &Url) -> String {
    if otto_netguard::check_url_literal_allow_local(url) {
        format!(
            "{} is a private or local address. Turn on \"Allow a private or local address\" for this controller.",
            url.host_str().unwrap_or("The host")
        )
    } else {
        format!(
            "{} is always blocked (cloud metadata or Otto's own port).",
            url.host_str().unwrap_or("The host")
        )
    }
}

/// Same-origin redirects only, each hop re-checked by the guard.
fn redirect_policy(guard: Guard) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > otto_netguard::MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let same_origin = attempt
            .previous()
            .first()
            .is_some_and(|first| first.origin() == attempt.url().origin());
        if same_origin && guard.hop_allowed(attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// The HTTP client of a guard. It holds no credential and no cookie store.
/// Its pool is bound to the runtime that first used it.
fn http_client(guard: Guard) -> JResult<reqwest::Client> {
    if guard == Guard::AllowLocal {
        otto_netguard::allow_local_client_builder()
    } else {
        otto_netguard::guarded_client_builder()
    }
    .redirect(redirect_policy(guard))
    .user_agent("Otto-Jenkins/1.0")
    .timeout(TIMEOUT)
    .connect_timeout(Duration::from_secs(10))
    // Keep set-up connections across an idle few minutes (reqwest's default
    // drops them after 90 s); keep-alive probes notice a dead one.
    .pool_idle_timeout(Duration::from_secs(5 * 60))
    .tcp_keepalive(Duration::from_secs(30))
    .build()
    .map_err(|e| JenkinsError::Unreachable(format!("Couldn't build the HTTP client ({e}).")))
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

impl JenkinsClient {
    /// A client for `target` (URL normalised and pre-checked, no DNS).
    pub fn new(target: &Target) -> JResult<Self> {
        Self::with_http(target, None)
    }

    /// [`Self::new`] on `http`, a client [`Self::http`] handed out for the
    /// same guard (its open connections are reused), or a new one.
    pub fn with_http(target: &Target, http: Option<reqwest::Client>) -> JResult<Self> {
        let base = normalize_url(&target.url)?;
        precheck(&base, target)?;
        Ok(Self {
            http: match http {
                Some(h) => h,
                None => http_client(guard_for(target))?,
            },
            scope: format!("{base}\n{}\n{}", target.username, {
                use sha2::Digest;
                hex::encode(&sha2::Sha256::digest(target.token.as_bytes())[..8])
            })
            .into(),
            base,
            username: target.username.clone(),
            token: target.token.clone(),
            gate: None,
        })
    }

    /// The sign-in this controller uses, if any.
    pub fn with_gate(mut self, gate: Option<Gate>) -> Self {
        self.gate = gate;
        self
    }

    /// Whose answers these are (controller URL, user, a hash of the token).
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// [`Self::scope`]-prefixed key of `path` (a build's markers use it too).
    pub fn key(&self, path: &str) -> String {
        format!("{}\n{path}", self.scope)
    }

    /// `key`'s answer, shared: identical reads in flight wait for one
    /// `fetch`, and a successful answer is reused for `ttl` (from when it
    /// was asked; [`Duration::ZERO`] = in-flight only, [`FOREVER`] = until
    /// evicted). A failure is never kept. Bounded by [`MEMO_MAX_BYTES`].
    ///
    /// Past that an immutable saved copy ([`crate::kept`], a finished
    /// build's) answers every read but a [`Reading::Fresh`] one; any other
    /// copy only a [`Reading::Kept`] one, at once, with a refresh behind it.
    /// Every answer is saved for the next read, in this run or after a restart.
    pub async fn shared<F, Fut>(&self, key: &str, ttl: Duration, fetch: F) -> JResult<Arc<Vec<u8>>>
    where
        F: FnOnce(JenkinsClient) -> Fut,
        Fut: Future<Output = JResult<Vec<u8>>> + Send + 'static,
    {
        let full = self.key(key);
        let ready = memo()
            .slots
            .get(&full)
            .filter(|s| s.at.elapsed() < s.ttl)
            .and_then(|s| s.flight.peek().cloned());
        if let Some(answer) = ready {
            return answer;
        }
        let reading = Reading::now();
        if reading != Reading::Fresh {
            if let Some(k) = crate::kept::get(self, key).await {
                if k.immutable {
                    return Ok(Arc::new(k.body));
                }
                if reading == Reading::Kept {
                    drop(self.flight(full, key, ttl, fetch));
                    refreshing();
                    return Ok(Arc::new(k.body));
                }
            }
        }
        self.flight(full, key, ttl, fetch).await
    }

    /// The memo's flight of `full` (joined, or started and driven to its
    /// end even when every caller hung up: kept and saved, or dropped).
    fn flight<F, Fut>(&self, full: String, key: &str, ttl: Duration, fetch: F) -> Flight
    where
        F: FnOnce(JenkinsClient) -> Fut,
        Fut: Future<Output = JResult<Vec<u8>>> + Send + 'static,
    {
        let mut m = memo();
        if let Some(s) = m.slots.get(&full) {
            if s.flight.peek().is_none() || s.at.elapsed() < s.ttl {
                return s.flight.clone();
            }
        }
        let fut = fetch(self.clone());
        let flight = async move { fut.await.map(Arc::new) }.boxed().shared();
        let at = Instant::now();
        m.slots.insert(
            full.clone(),
            Slot {
                flight: flight.clone(),
                at,
                ttl,
                bytes: 0,
            },
        );
        let (f, c, key) = (flight.clone(), self.clone(), key.to_string());
        tokio::spawn(async move {
            let res = f.await;
            {
                let mut m = memo();
                if m.slots.get(&full).is_some_and(|s| s.at == at) {
                    match &res {
                        Ok(body) => m.settle(&full, body.len()),
                        Err(_) => {
                            m.slots.remove(&full);
                        }
                    }
                }
            }
            if let Ok(body) = res {
                crate::kept::put(&c, &key, &body, ttl == FOREVER).await;
            }
        });
        flight
    }

    /// GET `path` through [`Self::shared`].
    pub async fn get_shared(&self, path: &str, ttl: Duration) -> JResult<Arc<Vec<u8>>> {
        let p = path.to_string();
        self.shared(path, ttl, |c| async move { Ok(c.get(&p).await?.body) })
            .await
    }

    /// [`Self::get_json`] through [`Self::shared`].
    pub async fn get_json_shared<T: DeserializeOwned>(
        &self,
        path: &str,
        ttl: Duration,
    ) -> JResult<T> {
        let body = self.get_shared(path, ttl).await?;
        serde_json::from_slice(&body).map_err(|e| {
            JenkinsError::Upstream(format!(
                "Jenkins answered {path} with unexpected JSON ({e})."
            ))
        })
    }

    /// The HTTP client (no credential in it) for [`Self::with_http`].
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn base(&self) -> &Url {
        &self.base
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    /// `path` relative to the controller base (no leading `/`).
    pub fn url(&self, path: &str) -> JResult<Url> {
        self.base
            .join(path.trim_start_matches('/'))
            .map_err(|e| JenkinsError::Refused(format!("bad Jenkins path {path}: {e}")))
    }

    /// Send one request and read its body (capped at `cap` bytes). Any
    /// non-2xx answer becomes a [`JenkinsError`]; so does a 3xx that was not
    /// followed (a redirect to another origin).
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        form: Option<&[(String, String)]>,
        cap: usize,
    ) -> JResult<Reply> {
        Ok(self.read(method, path, form, cap, false).await?.0)
    }

    /// GET `path` reading at most `cap` body bytes; the rest is left
    /// unread (the connection is dropped) and the flag is `true`. For a
    /// bounded slice of a console log that may be hundreds of MiB.
    pub async fn get_prefix(&self, path: &str, cap: usize) -> JResult<(Reply, bool)> {
        self.read(Method::GET, path, None, cap, true).await
    }

    /// Stream `path` while keeping at most `keep_bytes` of tail bytes in memory,
    /// discarding the first `skip_bytes` without buffering. An initial tail
    /// reads through EOF within `timeout`; a follow also caps new bytes at
    /// `max_read_bytes`.
    pub async fn get_tail(
        &self,
        path: &str,
        skip_bytes: u64,
        keep_bytes: usize,
        max_read_bytes: usize,
        timeout: Duration,
    ) -> JResult<TailReply> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut resp = self.begin(Method::GET, path, None, timeout).await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.chunk().await.ok().flatten().unwrap_or_default();
            return Err(self.status_error(status, path, &body));
        }

        let keep = keep_bytes.max(1024);
        let cap_hint = resp
            .content_length()
            .map(|n| (n.saturating_sub(skip_bytes) as usize).min(keep))
            .unwrap_or(0);
        let mut buf = Vec::with_capacity(cap_hint);
        // Offset into the log reached so far (skipped + kept bytes).
        let mut total_bytes: u64 = 0;
        // Bytes past `skip_bytes` read so far: the only ones `max_read_bytes`
        // budgets. Skipped bytes are never buffered (the timeout bounds them),
        // so a live follow past 8 MiB keeps advancing instead of stalling at
        // the read cap.
        let mut read_after_skip: u64 = 0;
        let mut skip_remaining = skip_bytes;
        let mut dropped_lines: usize = 0;
        let mut truncated = false;
        let read_cap = if skip_bytes == 0 {
            u64::MAX
        } else {
            max_read_bytes as u64
        };

        loop {
            let chunk_res = match tokio::time::timeout_at(deadline, resp.chunk()).await {
                Ok(res) => res,
                Err(_) => {
                    if total_bytes == 0 || skip_remaining > 0 {
                        return Err(JenkinsError::Unreachable(format!(
                            "Timed out reading {path} from Jenkins."
                        )));
                    }
                    truncated = true;
                    break;
                }
            };
            let Some(chunk) = chunk_res.map_err(|e| self.transport_error(&e))? else {
                break;
            };
            if chunk.is_empty() {
                continue;
            }
            // Split the chunk into the part still inside the skipped prefix and
            // the part that is budgeted.
            let skipped_here = (chunk.len() as u64).min(skip_remaining);
            skip_remaining -= skipped_here;
            total_bytes += skipped_here;
            let rest = &chunk[skipped_here as usize..];
            if rest.is_empty() {
                continue;
            }
            let remaining_read = read_cap.saturating_sub(read_after_skip);
            if remaining_read == 0 {
                truncated = true;
                break;
            }
            let hit_read_cap = (rest.len() as u64) > remaining_read;
            let slice = if hit_read_cap {
                &rest[..remaining_read as usize]
            } else {
                rest
            };
            total_bytes += slice.len() as u64;
            read_after_skip += slice.len() as u64;
            buf.extend_from_slice(slice);

            if buf.len() > keep {
                let excess = buf.len().saturating_sub(keep);
                if let Some(rel) = buf[excess..].iter().position(|&b| b == b'\n') {
                    let cut = excess + rel + 1;
                    dropped_lines += buf[..cut].iter().filter(|&&b| b == b'\n').count();
                    buf.drain(..cut);
                } else {
                    buf.drain(..excess);
                }
                truncated = true;
            }

            if hit_read_cap {
                truncated = true;
                break;
            }
        }

        let incremental = skip_bytes > 0 && skip_remaining == 0;
        Ok(TailReply {
            body: buf,
            total_bytes,
            dropped_lines,
            truncated,
            incremental,
        })
    }

    /// GET `path` with its body left to the caller to stream (an artefact of
    /// any size): the status checks of [`Self::send`], a 30 min timeout.
    pub async fn get_stream(&self, path: &str) -> JResult<reqwest::Response> {
        let mut resp = self.begin(Method::GET, path, None, STREAM_TIMEOUT).await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        // An error page: its first chunk carries the reason.
        let body = resp.chunk().await.ok().flatten().unwrap_or_default();
        Err(self.status_error(status, path, &body))
    }

    /// Send one request; a 3xx that was not followed (another origin) is
    /// [`JenkinsError::Redirected`].
    async fn begin(
        &self,
        method: Method,
        path: &str,
        form: Option<&[(String, String)]>,
        timeout: Duration,
    ) -> JResult<reqwest::Response> {
        let resp = self.pass(method, path, form, timeout).await?;
        if resp.status().is_redirection() {
            let to = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("another address");
            return Err(JenkinsError::Redirected(format!(
                "Jenkins redirected {path} to {to}, outside {}. If the controller moved, edit its URL to the new address.",
                self.origin()
            )));
        }
        Ok(resp)
    }

    /// One request, past the access gate in front of the controller. A gate's
    /// answer is never a Jenkins one: a caller that takes a redirect for
    /// success must not see it.
    async fn pass(
        &self,
        method: Method,
        path: &str,
        form: Option<&[(String, String)]>,
        timeout: Duration,
    ) -> JResult<reqwest::Response> {
        let url = self.url(path)?;
        let send = |cookie: Option<String>| {
            let mut req = self
                .http
                .request(method.clone(), url.clone())
                .timeout(timeout)
                .basic_auth(&self.username, Some(&self.token));
            if let Some(cookie) = cookie.and_then(|c| cookie_header(&c)) {
                req = req.header(reqwest::header::COOKIE, cookie);
            }
            if let Some(form) = form {
                req = req.form(form);
            }
            req.send()
        };
        let who = |r: &_, used: Option<&_>| who_answered(&url, r, used);
        signin::through(self.gate.as_ref(), &url, who, send)
            .await
            .map_err(|e| match e {
                GateError::Send(e) => self.transport_error(&e),
                GateError::NoSignin => JenkinsError::Gated(signin::GATE_WITHOUT_SIGNIN.into()),
                GateError::SignedOut(m) => JenkinsError::SignedOut(m),
                GateError::Refused(m) => JenkinsError::Refused(m),
            })
    }

    /// [`Self::send`]; with `cut_at_cap` a body over `cap` is cut there
    /// instead of failing [`JenkinsError::TooLarge`].
    async fn read(
        &self,
        method: Method,
        path: &str,
        form: Option<&[(String, String)]>,
        cap: usize,
        cut_at_cap: bool,
    ) -> JResult<(Reply, bool)> {
        let mut resp = self.begin(method, path, form, TIMEOUT).await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let cap_hint = resp
            .content_length()
            .map(|n| (n as usize).min(cap))
            .unwrap_or(0);
        let mut body = Vec::with_capacity(cap_hint);
        let mut cut = false;
        while let Some(chunk) = resp.chunk().await.map_err(|e| self.transport_error(&e))? {
            if body.len().saturating_add(chunk.len()) > cap && cut_at_cap {
                let take = cap.saturating_sub(body.len()).min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
                cut = true;
                break;
            }
            if body.len().saturating_add(chunk.len()) > cap {
                return Err(JenkinsError::TooLarge(format!(
                    "Jenkins answered {path} with more than {} MiB; Otto reads at most that.",
                    cap / (1024 * 1024)
                )));
            }
            body.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            return Err(self.status_error(status, path, &body));
        }
        Ok((
            Reply {
                status,
                headers,
                body,
            },
            cut,
        ))
    }

    /// The HTTP status of a GET of `path` (body discarded): for permission
    /// probes such as `GET {job}/build` (405 = may build, 403 = may not).
    /// Only a failed connection is an error.
    pub async fn probe_status(&self, path: &str) -> JResult<StatusCode> {
        Ok(self.pass(Method::GET, path, None, TIMEOUT).await?.status())
    }

    /// GET a JSON document.
    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> JResult<T> {
        let reply = self.send(Method::GET, path, None, MAX_BODY).await?;
        serde_json::from_slice(&reply.body).map_err(|e| {
            JenkinsError::Upstream(format!(
                "Jenkins answered {path} with unexpected JSON ({e})."
            ))
        })
    }

    /// GET a body as text plus its headers.
    pub async fn get(&self, path: &str) -> JResult<Reply> {
        self.send(Method::GET, path, None, MAX_BODY).await
    }

    /// POST a urlencoded form (an empty one when `form` is empty).
    pub async fn post_form(&self, path: &str, form: &[(String, String)]) -> JResult<Reply> {
        self.send(Method::POST, path, Some(form), MAX_BODY).await
    }

    /// [`Self::post_form`] with an owned path (for retrying closures).
    pub async fn post_form_owned(&self, path: String, form: &[(String, String)]) -> JResult<Reply> {
        self.post_form(&path, form).await
    }

    fn origin(&self) -> String {
        self.base.origin().ascii_serialization()
    }

    fn transport_error(&self, e: &reqwest::Error) -> JenkinsError {
        // The whole source chain: reqwest's own text is just "error sending request".
        let mut detail = e.to_string();
        let mut src = std::error::Error::source(e);
        while let Some(s) = src {
            detail.push_str(": ");
            detail.push_str(&s.to_string());
            src = s.source();
        }
        if detail.contains("SSRF guard") || detail.contains("blocked address") {
            return JenkinsError::Refused(format!("{detail}. Turn on \"Allow a private or local address\" only if this controller really is on your network."));
        }
        let hint = if e.is_timeout() {
            "Jenkins did not answer in time. Check that it is running and reachable from this Mac."
        } else if detail.contains("certificate") || detail.contains("tls") || detail.contains("TLS")
        {
            "The TLS handshake failed. Check the controller's certificate (an internal CA must be trusted by macOS)."
        } else {
            "Check the URL and that the controller is running and reachable from this Mac."
        };
        JenkinsError::Unreachable(format!(
            "Couldn't reach Jenkins at {} ({detail}). {hint}",
            self.origin()
        ))
    }

    fn status_error(&self, status: StatusCode, path: &str, body: &[u8]) -> JenkinsError {
        let user = &self.username;
        match status {
            StatusCode::UNAUTHORIZED => JenkinsError::Auth(format!(
                "Jenkins did not accept the API token for \"{user}\" (HTTP 401). Check the username, create a new token in Jenkins (your name → Security → API Token) and edit this controller."
            )),
            StatusCode::FORBIDDEN => JenkinsError::Permission(format!(
                "\"{user}\" may not do this on Jenkins (HTTP 403 on {path}). Ask a Jenkins admin for the permission, or use a user that has it."
            )),
            StatusCode::NOT_FOUND => JenkinsError::NotFound(format!(
                "Jenkins has nothing at {path} (HTTP 404): the job or build may be gone, or \"{user}\" cannot see it."
            )),
            _ => {
                let text = String::from_utf8_lossy(body);
                // Jetty / Jenkins error pages carry the reason in <title>.
                let text = match (text.find("<title>"), text.find("</title>")) {
                    (Some(a), Some(b)) if b > a => text[a + "<title>".len()..b].to_string(),
                    _ => text.into_owned(),
                };
                let snippet: String = text.trim().chars().take(300).collect();
                JenkinsError::Upstream(format!(
                    "Jenkins answered {path} with HTTP {}{}",
                    status.as_u16(),
                    if snippet.is_empty() { String::new() } else { format!(": {snippet}") }
                ))
            }
        }
    }
}

/// [`JenkinsClient::shared`]'s TTL for an answer that cannot change (a
/// finished build's).
pub const FOREVER: Duration = Duration::MAX;
/// Bytes of answers [`JenkinsClient::shared`] keeps at most; past it the oldest go.
pub const MEMO_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Answers it keeps at most.
const MEMO_MAX_SLOTS: usize = 4096;

type Flight = Shared<BoxFuture<'static, JResult<Arc<Vec<u8>>>>>;

struct Slot {
    flight: Flight,
    at: Instant,
    ttl: Duration,
    bytes: usize,
}

#[derive(Default)]
struct Memo {
    slots: HashMap<String, Slot>,
}

static MEMO: LazyLock<Mutex<Memo>> = LazyLock::new(Mutex::default);

fn memo() -> std::sync::MutexGuard<'static, Memo> {
    MEMO.lock().unwrap_or_else(|p| p.into_inner())
}

impl Memo {
    /// `key` answered `bytes`: drop what expired, then the oldest past the caps.
    fn settle(&mut self, key: &str, bytes: usize) {
        if let Some(s) = self.slots.get_mut(key) {
            s.bytes = bytes;
        }
        let done = |s: &Slot| s.flight.peek().is_some();
        self.slots.retain(|_, s| !done(s) || s.at.elapsed() < s.ttl);
        let mut total: usize = self.slots.values().map(|s| s.bytes).sum();
        while total > MEMO_MAX_BYTES || self.slots.len() > MEMO_MAX_SLOTS {
            let Some(old) = self
                .slots
                .iter()
                .filter(|(_, s)| done(s))
                .min_by_key(|(_, s)| s.at)
                .map(|(k, _)| k.clone())
            else {
                return;
            };
            total -= self.slots.remove(&old).map_or(0, |s| s.bytes);
        }
    }
}

tokio::task_local! {
    /// How one route call reads ([`with_kept`]).
    static READ: Read;
}

struct Read {
    reading: Reading,
    refreshing: AtomicBool,
}

/// What a read may answer with. A saved copy that may be old goes only to a
/// client that asks for it (`kept=1`): agents, workflows and scripts read
/// plainly and get Jenkins' answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reading {
    /// No flag (0.7.15): the memo, else Jenkins; a finished build's
    /// immutable copy, which cannot be old.
    #[default]
    Live,
    /// `kept=1`: any saved copy at once, refreshed behind
    /// (`X-Otto-Refreshing: 1`).
    Kept,
    /// `fresh=1` (wins over `kept=1`): wait for Jenkins, joining a refresh
    /// in flight.
    Fresh,
}

impl Reading {
    /// The reading a request's query asks for (the Jenkins routes, History,
    /// Environments and sources all decide by this).
    pub fn of(query: Option<&str>) -> Self {
        let has = |p: &str| query.is_some_and(|q| q.split('&').any(|x| x == p));
        if has("fresh=1") {
            Self::Fresh
        } else if has("kept=1") {
            Self::Kept
        } else {
            Self::Live
        }
    }

    /// This route call's reading ([`with_kept`]); [`Reading::Live`] outside one.
    pub fn now() -> Self {
        READ.try_with(|r| r.reading).unwrap_or_default()
    }
}

/// This route call answers a saved copy with a refresh behind it.
pub(crate) fn refreshing() {
    let _ = READ.try_with(|r| r.refreshing.store(true, Ordering::Relaxed));
}

/// Run one route call with `reading` ([`Reading`]). The flag is `true`
/// when an answer was a saved copy with a refresh behind it (the route
/// answers `X-Otto-Refreshing: 1`).
pub async fn with_kept<F: Future>(reading: Reading, f: F) -> (F::Output, bool) {
    let read = Read {
        reading,
        refreshing: AtomicBool::new(false),
    };
    READ.scope(read, async {
        let out = f.await;
        (out, READ.with(|r| r.refreshing.load(Ordering::Relaxed)))
    })
    .await
}

/// Forget every answer held in memory (what a daemon restart does; tests).
pub fn forget_all() {
    memo().slots.clear();
}

/// Forget every answer held under `prefix` (a [`JenkinsClient::key`]).
pub fn forget_under(prefix: &str) {
    memo().slots.retain(|k, _| !k.starts_with(prefix));
}

/// Forget the answers kept under `prefix` (a [`JenkinsClient::key`]) that
/// were not [`FOREVER`] ones: a build that just finished is read again.
pub fn forget_changing(prefix: &str) {
    memo()
        .slots
        .retain(|k, s| s.ttl == FOREVER || !k.starts_with(prefix));
}

/// `team/svc/main` → `job/team/job/svc/job/main/` (each name
/// percent-encoded; a multibranch branch name such as `feature%2Fx` is
/// encoded again, as Jenkins expects).
pub fn job_path(full_name: &str) -> String {
    let mut out = String::new();
    for seg in full_name.split('/').filter(|s| !s.is_empty()) {
        out.push_str("job/");
        out.push_str(&encode_segment(seg));
        out.push('/');
    }
    out
}

/// Percent-encode one URL path segment (RFC 3986 unreserved kept).
pub fn encode_segment(seg: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(url: &str, allow_private: bool) -> Target {
        Target {
            url: url.into(),
            username: "u".into(),
            token: "t".into(),
            allow_private,
        }
    }

    #[test]
    fn urls_are_normalised_and_credentials_refused() {
        assert_eq!(
            normalize_url(" https://ci.example.com/jenkins ")
                .unwrap()
                .as_str(),
            "https://ci.example.com/jenkins/"
        );
        assert_eq!(
            normalize_url("https://ci.example.com/?x=1#f")
                .unwrap()
                .as_str(),
            "https://ci.example.com/"
        );
        assert!(matches!(
            normalize_url("https://u:p@ci.example.com/"),
            Err(JenkinsError::Refused(_))
        ));
        assert!(matches!(
            normalize_url("ftp://ci.example.com/"),
            Err(JenkinsError::Refused(_))
        ));
        assert!(matches!(
            normalize_url("ci.example.com"),
            Err(JenkinsError::Refused(_))
        ));
    }

    #[test]
    fn plain_http_is_loopback_only_and_private_needs_the_opt_in() {
        // Loopback over http: needs allow_private (Strict refuses loopback).
        let e = JenkinsClient::new(&target("http://127.0.0.1:18080", false))
            .err()
            .unwrap();
        assert!(
            e.message().contains("Allow a private or local address"),
            "{e}"
        );
        assert!(JenkinsClient::new(&target("http://127.0.0.1:18080", true)).is_ok());
        // LAN over plain http: refused even with the opt-in (token in clear).
        let e = JenkinsClient::new(&target("http://192.168.1.20:8080", true))
            .err()
            .unwrap();
        assert!(e.message().contains("https address"), "{e}");
        // LAN over https: only with the opt-in.
        assert!(JenkinsClient::new(&target("https://192.168.1.20/", false)).is_err());
        assert!(JenkinsClient::new(&target("https://192.168.1.20/", true)).is_ok());
        // Cloud metadata: never, even with the opt-in.
        assert!(JenkinsClient::new(&target("http://169.254.169.254/", true)).is_err());
    }

    /// A tiny HTTP server on loopback answering every request with
    /// `reply(request head)`; returns its port and how many requests it got.
    async fn serve(
        reply: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (seen, reply) = (hits.clone(), std::sync::Arc::new(reply));
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let (seen, reply) = (seen.clone(), reply.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    let mut n = 0;
                    while !String::from_utf8_lossy(&buf[..n]).contains("\r\n\r\n") {
                        match s.read(&mut buf[n..]).await {
                            Ok(0) | Err(_) => return,
                            Ok(k) => n += k,
                        }
                    }
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let out = reply(&head);
                    let _ = s.write_all(out.as_bytes()).await;
                });
            }
        });
        (port, hits)
    }

    fn redirect_to(location: &str) -> String {
        format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }

    /// The Basic header stays on the controller's origin: a redirect to
    /// another port is refused before anything is sent there; one within the
    /// origin is followed.
    #[tokio::test]
    async fn redirects_are_followed_only_within_the_origin() {
        let (other, other_hits) =
            serve(|_| "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into()).await;
        let (port, _) = serve(move |line| {
            if line.starts_with("GET /away ") {
                redirect_to(&format!("http://127.0.0.1:{other}/steal"))
            } else if line.starts_with("GET /hop ") {
                redirect_to("/ok")
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into()
            }
        })
        .await;
        let c = JenkinsClient::new(&target(&format!("http://127.0.0.1:{port}/"), true)).unwrap();
        let e = c.get("away").await.unwrap_err();
        assert!(matches!(e, JenkinsError::Redirected(_)), "{e:?}");
        assert_eq!(other_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(c.get("hop").await.unwrap().text(), "ok");
    }

    /// Hands out pass 1; a renewal gives pass 2.
    struct Passes;

    fn pass(generation: u64) -> signin::SigninCookies {
        signin::SigninCookies::new(
            format!("CF_Authorization=pass{generation}"),
            generation,
            "s1".into(),
            "CI".into(),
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
            Box::pin(async { Ok(Some(pass(1))) })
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

    const GATE: &str = "https://team.cloudflareaccess.com/cdn-cgi/access/login/ci.example.com";

    /// The pass opens Jenkins; a refused one is renewed once; no other host
    /// ever gets it.
    #[tokio::test]
    async fn a_controller_behind_an_access_gate_uses_its_sign_in() {
        let (other, other_hits) =
            serve(|_| "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into()).await;
        let (port, hits) = serve(move |head| {
            if head.starts_with("GET /away ") {
                redirect_to(&format!("http://127.0.0.1:{other}/steal"))
            } else if head
                .to_ascii_lowercase()
                .contains("cookie: cf_authorization=pass2")
            {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into()
            } else {
                redirect_to(GATE)
            }
        })
        .await;
        let gate = Gate::new(
            std::sync::Arc::new(Passes),
            signin::SigninConsumer::Jenkins,
            "c1",
        );
        let c = JenkinsClient::new(&target(&format!("http://127.0.0.1:{port}/"), true))
            .unwrap()
            .with_gate(Some(gate));
        assert_eq!(c.get("api/json").await.unwrap().text(), "ok");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        let e = c.get("away").await.unwrap_err();
        assert!(matches!(e, JenkinsError::Redirected(_)), "{e:?}");
        assert_eq!(other_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// A sign-in without Cloudflare: its pass is the session of Jenkins itself.
    struct OwnSession;

    impl signin::SigninSource for OwnSession {
        fn cookies<'a>(
            &'a self,
            _: signin::SigninConsumer,
            _: &'a str,
            _: &'a Url,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Option<signin::SigninCookies>>>
        {
            Box::pin(async {
                let mut own =
                    signin::SigninCookies::new("JSESSIONID=x".into(), 1, "s1".into(), "CI".into());
                own.identity_hosts = ["127.0.0.1".to_string()].into();
                Ok(Some(own))
            })
        }
        fn renew<'a>(
            &'a self,
            _: signin::SigninConsumer,
            _: &'a str,
            _: &'a Url,
            _: u64,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<signin::SigninCookies>> {
            panic!("nothing here came from a gate")
        }
        fn used<'a>(
            &'a self,
            _: signin::SigninConsumer,
            _: &'a str,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Option<signin::SigninUsed>>> {
            Box::pin(async { Ok(None) })
        }
    }

    /// Without a gate in front, Jenkins itself says that the session ended; a
    /// build it may have started is not started again.
    #[tokio::test]
    async fn an_ended_session_of_jenkins_itself_reads_signed_out() {
        let (port, hits) = serve(move |head| {
            if head.starts_with("GET /login") {
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nform".into()
            } else if head.starts_with("GET ") {
                redirect_to("/login?from=%2Fapi")
            } else if head.starts_with("POST /moved ") {
                // Its root URL has another port: not the gate, not repeated.
                redirect_to("http://127.0.0.1:9/job/a/")
            } else {
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
            }
        })
        .await;
        let gate = Gate::new(
            std::sync::Arc::new(OwnSession),
            signin::SigninConsumer::Jenkins,
            "c1",
        );
        let c = JenkinsClient::new(&target(&format!("http://127.0.0.1:{port}/"), true))
            .unwrap()
            .with_gate(Some(gate));
        let e = c.get("api/json").await.unwrap_err();
        assert_eq!(e.kind(), "signed_out", "{e:?}");
        let before = hits.load(std::sync::atomic::Ordering::SeqCst);
        let e = c.post_form("job/a/build", &[]).await.unwrap_err();
        assert_eq!(e.kind(), "signed_out", "{e:?}");
        let e = c.post_form("moved", &[]).await.unwrap_err();
        assert_eq!(e.kind(), "redirected", "{e:?}");
        let after = hits.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(after - before, 2, "each sent once");
    }

    /// Several actions take a redirect as Jenkins' "done". The gate's redirect
    /// must never pass for one.
    #[tokio::test]
    async fn the_gates_redirect_is_never_a_successful_action() {
        let (port, _) = serve(|_| redirect_to(GATE)).await;
        let c = JenkinsClient::new(&target(&format!("http://127.0.0.1:{port}/"), true)).unwrap();
        let e = c.post_form("job/a/1/stop", &[]).await.unwrap_err();
        assert_eq!(e.kind(), "gated", "{e:?}");
        assert!(c.probe_status("me").await.is_err());

        let gate = Gate::new(
            std::sync::Arc::new(Passes),
            signin::SigninConsumer::Jenkins,
            "c1",
        );
        let e = c
            .with_gate(Some(gate))
            .post_form("job/a/1/stop", &[])
            .await
            .unwrap_err();
        assert_eq!(e.kind(), "signed_out", "{e:?}");
        assert_eq!(otto_core::Error::from(e).code(), "signed_out");
    }

    /// A 11 MB stage log: a live follow from past the old 8 MiB read cap keeps
    /// advancing to the end (skipped bytes are not budgeted), and a fresh tail
    /// read ends at the real last line instead of at the 8 MiB mark.
    #[tokio::test]
    async fn get_tail_budgets_bytes_after_the_skip_not_the_offset() {
        let log: String = (0..1_100_000u32).map(|i| format!("{i:09}\n")).collect();
        let total = log.len() as u64;
        let (port, _) = serve(move |_| {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{log}",
                log.len()
            )
        })
        .await;
        let c = JenkinsClient::new(&target(&format!("http://127.0.0.1:{port}/"), true)).unwrap();
        let cap = 8 * 1024 * 1024;
        let t = Duration::from_secs(20);

        let follow = c
            .get_tail("log", 9 * 1024 * 1024, 4096, cap, t)
            .await
            .unwrap();
        assert!(follow.incremental);
        assert_eq!(
            follow.total_bytes, total,
            "offset must reach the end of the log"
        );
        assert!(String::from_utf8_lossy(&follow.body).ends_with("001099999\n"));

        let fresh = c.get_tail("log", 0, 4096, cap, t).await.unwrap();
        assert_eq!(fresh.total_bytes, total);
        assert!(String::from_utf8_lossy(&fresh.body).ends_with("001099999\n"));
        assert!(fresh.truncated, "the kept window dropped older lines");
    }

    #[test]
    fn job_paths_nest_and_encode() {
        assert_eq!(
            job_path("team/svc/feature%2Fx"),
            "job/team/job/svc/job/feature%252Fx/"
        );
        assert_eq!(job_path("my job"), "job/my%20job/");
        assert_eq!(job_path(""), "");
    }

    #[test]
    fn errors_say_what_to_do_and_never_become_ottos_401() {
        let c = JenkinsClient::new(&target("https://ci.example.com", false)).unwrap();
        let e = c.status_error(StatusCode::UNAUTHORIZED, "api/json", b"");
        assert_eq!(e.kind(), "auth");
        assert!(e.message().contains("API Token"));
        assert!(matches!(
            otto_core::Error::from(e),
            otto_core::Error::Upstream(_)
        ));
        let e = c.status_error(StatusCode::FORBIDDEN, "job/x/build", b"");
        assert!(e.message().contains("Ask a Jenkins admin"));
    }
}
