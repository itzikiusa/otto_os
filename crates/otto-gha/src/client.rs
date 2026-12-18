//! The GitHub REST client every GitHub Actions request goes through.
//!
//! - Outbound rules are otto-netguard's [`Guard`]: public addresses only.
//!   (Only a test's stand-in API on loopback runs with `AllowLocal`.)
//! - The account's token is sent as `Bearer`, with GitHub's media type and
//!   API version; no cookies are kept.
//! - Redirects are followed within GitHub's API origin only. The log and
//!   artefact downloads answer with a redirect to GitHub's storage host:
//!   [`Gh::download`] follows that one hop itself, WITHOUT the token.
//! - Every GET revalidates with its `ETag` (`If-None-Match`): GitHub's
//!   `304` costs no rate limit, so a page that asks again and again while
//!   nothing changed costs nothing.
//! - The rate limit is read off every answer ([`Gh::rate`]).
//!
//! Errors are `otto_core::Error`s whose text says what to do next.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

use otto_core::{Error, Result};
use otto_netguard::Guard;
use reqwest::header::HeaderMap;
use reqwest::{Method, StatusCode, Url};
use serde::Serialize;
use serde_json::Value;

/// github.com's API.
pub const API: &str = "https://api.github.com/";
/// Largest JSON body read from GitHub.
pub const MAX_BODY: usize = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
/// Conditional-GET entries kept (all accounts); over it the map starts over.
const ETAGS_MAX: usize = 4096;

/// GitHub's rate limit for one account, as its last answer said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rate {
    pub remaining: u64,
    pub limit: u64,
    pub reset_at: String,
    /// Under 10 % or under 100 left: the page shows it.
    pub low: bool,
}

/// [`Gh::download`]'s error when GitHub's storage has no file there yet (a
/// job's log is released when the job ends).
pub const NOT_RELEASED: &str = "GitHub has not released this file yet: try again in a moment.";

static RATES: LazyLock<Mutex<HashMap<String, Rate>>> = LazyLock::new(Mutex::default);
type Etag = (String, std::sync::Arc<Value>);
static ETAGS: LazyLock<Mutex<HashMap<String, Etag>>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &'static LazyLock<Mutex<T>>) -> std::sync::MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// One account's client on one API root.
#[derive(Clone)]
pub struct Gh {
    http: reqwest::Client,
    base: Url,
    token: String,
    /// The git account's id: the rate limit and the ETags are per account.
    key: String,
    /// The git account's label, for the error texts.
    label: String,
}

/// The HTTP client of a guard (built once): redirects only within the
/// origin they started at, each hop re-checked; no credential in it.
fn http_client(guard: Guard) -> Result<reqwest::Client> {
    static STRICT: OnceLock<reqwest::Client> = OnceLock::new();
    static LOCAL: OnceLock<reqwest::Client> = OnceLock::new();
    let cell = if guard == Guard::AllowLocal {
        &LOCAL
    } else {
        &STRICT
    };
    if let Some(c) = cell.get() {
        return Ok(c.clone());
    }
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
    let c = if guard == Guard::AllowLocal {
        otto_netguard::allow_local_client_builder()
    } else {
        otto_netguard::guarded_client_builder()
    }
    .redirect(redirect)
    .user_agent("Otto-GitHubActions/1.0")
    .timeout(TIMEOUT)
    .connect_timeout(Duration::from_secs(10))
    .build()
    .map_err(|e| Error::Upstream(format!("Couldn't build the HTTP client ({e}).")))?;
    Ok(cell.get_or_init(|| c).clone())
}

/// A loopback API root (a test's stand-in): the only case that is not
/// strictly public.
fn guard_for(base: &Url) -> Guard {
    if matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
        Guard::AllowLocal
    } else {
        Guard::Strict
    }
}

/// `owner/name` with GitHub's characters only.
pub fn check_repo(repo: &str) -> Result<(&str, &str)> {
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    };
    match repo.split_once('/') {
        Some((o, n)) if ok(o) && ok(n) => Ok((o, n)),
        _ => Err(Error::Invalid(format!(
            "\"{repo}\" is not a repository: write it as owner/name."
        ))),
    }
}

impl Gh {
    pub fn new(base: &str, token: &str, key: &str, label: &str) -> Result<Self> {
        let base = Url::parse(base)
            .map_err(|e| Error::Internal(format!("GitHub API root {base}: {e}")))?;
        otto_netguard::require_tls_or_loopback(base.as_str()).map_err(Error::Invalid)?;
        Ok(Self {
            http: http_client(guard_for(&base))?,
            base,
            token: token.into(),
            key: key.into(),
            label: label.into(),
        })
    }

    /// `path` (slash-separated, each segment percent-encoded) under the
    /// API root, plus the non-empty `query` pairs.
    pub fn url(&self, path: &str, query: &[(&str, String)]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.pop_if_empty().extend(path.split('/'));
        }
        let pairs: Vec<_> = query.iter().filter(|(_, v)| !v.is_empty()).collect();
        if !pairs.is_empty() {
            url.query_pairs_mut().extend_pairs(pairs);
        }
        url
    }

    fn request(&self, method: Method, url: Url) -> reqwest::RequestBuilder {
        self.http
            .request(method, url)
            .bearer_auth(&self.token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    /// The account's rate limit as GitHub's last answer said.
    pub fn rate(&self) -> Option<Rate> {
        lock(&RATES).get(&self.key).cloned()
    }

    fn note_rate(&self, h: &HeaderMap) {
        let num = |n: &str| {
            h.get(n)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
        };
        let (Some(remaining), Some(limit), Some(reset)) = (
            num("x-ratelimit-remaining"),
            num("x-ratelimit-limit"),
            num("x-ratelimit-reset"),
        ) else {
            return;
        };
        let reset_at = chrono::DateTime::from_timestamp(reset as i64, 0)
            .unwrap_or_default()
            .to_rfc3339();
        let low = remaining < 100 || remaining.saturating_mul(10) < limit;
        lock(&RATES).insert(
            self.key.clone(),
            Rate {
                remaining,
                limit,
                reset_at,
                low,
            },
        );
    }

    async fn send_raw(&self, rb: reqwest::RequestBuilder, what: &str) -> Result<reqwest::Response> {
        let resp = rb.send().await.map_err(|e| {
            Error::Upstream(format!(
                "Couldn't reach GitHub for {what} ({e}). Check the network and try again."
            ))
        })?;
        self.note_rate(resp.headers());
        Ok(resp)
    }

    /// A GET, revalidated with its ETag: `304` gives the body kept from
    /// the last `200` (and costs no rate limit).
    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let url = self.url(path, query);
        let key = format!("{}\n{url}", self.key);
        let cached = lock(&ETAGS)
            .get(&key)
            .map(|(tag, body)| (tag.clone(), std::sync::Arc::clone(body)));
        let mut rb = self.request(Method::GET, url);
        if let Some((tag, _)) = &cached {
            rb = rb.header("If-None-Match", tag);
        }
        let resp = self.send_raw(rb, path).await?;
        if resp.status() == StatusCode::NOT_MODIFIED {
            if let Some((_, body_arc)) = cached {
                return Ok((*body_arc).clone());
            }
        }
        let tag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let status = resp.status();
        let err_headers = (!status.is_success()).then(|| resp.headers().clone());
        let bytes = read_capped(resp).await?;
        if let Some(headers) = err_headers {
            return Err(self.status_err(status, &headers, &bytes, path));
        }
        let body: Value = serde_json::from_slice(&bytes)
            .map_err(|e| Error::Upstream(format!("GitHub answered {path} with bad JSON ({e}).")))?;
        if let Some(tag) = tag {
            let shared = std::sync::Arc::new(body.clone());
            let mut map = lock(&ETAGS);
            if map.len() >= ETAGS_MAX && !map.contains_key(&key) {
                let evict_n = (ETAGS_MAX / 8).max(1);
                let doomed: Vec<_> = map.keys().take(evict_n).cloned().collect();
                for k in doomed {
                    map.remove(&k);
                }
            }
            map.insert(key, (tag, shared));
        }
        Ok(body)
    }

    /// A write: its status and JSON body (`Null` when it has none).
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value)> {
        let mut rb = self.request(method, self.url(path, &[]));
        if let Some(b) = body {
            rb = rb.json(b);
        }
        let resp = self.send_raw(rb, path).await?;
        let (status, headers) = (resp.status(), resp.headers().clone());
        let bytes = read_capped(resp).await?;
        if !status.is_success() {
            return Err(self.status_err(status, &headers, &bytes, path));
        }
        Ok((
            status.as_u16(),
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// A download GitHub answers with a redirect to its storage host (a job's
    /// log, an artefact): the API is asked with the token, the one redirect
    /// is followed WITHOUT it (the address is signed and short-lived).
    pub async fn download(&self, path: &str) -> Result<reqwest::Response> {
        let resp = self
            .send_raw(self.request(Method::GET, self.url(path, &[])), path)
            .await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let location = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let Some(loc) = location.filter(|_| status.is_redirection()) else {
            let headers = resp.headers().clone();
            let bytes = read_capped(resp).await?;
            return Err(self.status_err(status, &headers, &bytes, path));
        };
        let url = self.base.join(&loc).map_err(|e| {
            Error::Upstream(format!("GitHub redirected {path} to a bad address ({e})."))
        })?;
        let guard = guard_for(&self.base);
        if !guard.hop_allowed(&url) || otto_netguard::require_tls_or_loopback(url.as_str()).is_err()
        {
            return Err(Error::Upstream(format!(
                "GitHub redirected {path} to {}, which Otto does not fetch from.",
                url.host_str().unwrap_or("an unknown host")
            )));
        }
        let resp = self.http.get(url).send().await.map_err(|e| {
            Error::Upstream(format!(
                "Couldn't download {path} from GitHub's storage ({e})."
            ))
        })?;
        // A job's log is on the storage host only once the job has ended (and a
        // moment after): before that the signed address answers 404
        // `BlobNotFound` (XML, not GitHub's JSON) — a state, not an error.
        if resp.status() == StatusCode::NOT_FOUND {
            return Err(Error::Conflict(NOT_RELEASED.into()));
        }
        if !resp.status().is_success() {
            return Err(Error::Upstream(format!(
                "GitHub's storage answered {} for {path}. Try again in a moment.",
                resp.status().as_u16()
            )));
        }
        Ok(resp)
    }

    /// GitHub's answer as an error whose text says what to do next.
    fn status_err(&self, status: StatusCode, h: &HeaderMap, body: &[u8], what: &str) -> Error {
        let said = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        let header = |n: &str| h.get(n).and_then(|v| v.to_str().ok()).unwrap_or_default();
        let label = &self.label;
        match status.as_u16() {
            401 => Error::Upstream(format!(
                "GitHub did not accept the token of git account \"{label}\": replace it in Settings ▸ Git accounts."
            )),
            403 | 429 if header("x-ratelimit-remaining") == "0" => {
                let until = header("x-ratelimit-reset")
                    .parse::<i64>()
                    .ok()
                    .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                    .map(|t| t.format("%H:%M UTC").to_string())
                    .unwrap_or_else(|| "its reset".into());
                Error::Upstream(format!(
                    "GitHub's rate limit for git account \"{label}\" is used up until {until}."
                ))
            }
            403 | 429 if said.contains("secondary rate limit") || !header("retry-after").is_empty() => {
                Error::Upstream(format!(
                    "GitHub asked Otto to slow down (secondary rate limit): try again in a minute. ({said})"
                ))
            }
            403 => Error::Upstream(format!(
                "GitHub refused {what} for git account \"{label}\": its token lacks the permission (a fine-grained token needs Actions, Contents and Deployments access on the repository — write to act; a classic token needs repo and workflow). GitHub said: {said}"
            )),
            404 => Error::NotFound(format!(
                "GitHub has no {what}, or the token of git account \"{label}\" cannot see it."
            )),
            409 | 410 | 422 => Error::Conflict(if said.is_empty() {
                format!("GitHub refused {what} ({}).", status.as_u16())
            } else {
                format!("GitHub refused this: {said}")
            }),
            s => Error::Upstream(format!("GitHub answered {s} for {what}. {said}")),
        }
    }
}

/// The body, at most [`MAX_BODY`].
async fn read_capped(mut resp: reqwest::Response) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| Error::Upstream(format!("Reading GitHub's answer failed ({e}).")))?
    {
        if out.len() + chunk.len() > MAX_BODY {
            return Err(Error::PayloadTooLarge(
                "GitHub's answer is over 32 MiB.".into(),
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn note_rate_does_not_overflow_on_u64_max_remaining() {
        let gh = Gh::new("http://127.0.0.1:9/", "tok", "rate-overflow-test", "test").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-ratelimit-remaining",
            HeaderValue::from_str(&u64::MAX.to_string()).unwrap(),
        );
        headers.insert("x-ratelimit-limit", HeaderValue::from_static("5000"));
        headers.insert("x-ratelimit-reset", HeaderValue::from_static("1700000000"));
        gh.note_rate(&headers);
        let rate = gh.rate().expect("rate recorded");
        assert_eq!(rate.remaining, u64::MAX);
        assert!(!rate.low);
    }

    #[tokio::test]
    async fn get_304_resolves_from_held_arc_even_if_etags_cleared_mid_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // Request 1: 200 OK with ETag.
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s1.read(&mut buf).await;
            let body = r#"{"ok":true}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            s1.write_all(resp.as_bytes()).await.unwrap();

            // Request 2: clear ETAGS while the request is in flight, then reply 304.
            let (mut s2, _) = listener.accept().await.unwrap();
            let _ = s2.read(&mut buf).await;
            lock(&ETAGS).clear();
            let resp =
                "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            s2.write_all(resp.as_bytes()).await.unwrap();
        });

        let gh = Gh::new(
            &format!("http://{addr}/"),
            "tok",
            "etag-clear-mid-request-test",
            "test",
        )
        .unwrap();
        let first = gh.get("repos/a/b", &[]).await.unwrap();
        assert_eq!(first["ok"], true);
        let second = gh.get("repos/a/b", &[]).await.unwrap();
        assert_eq!(second["ok"], true);
        server.await.unwrap();
    }
}
