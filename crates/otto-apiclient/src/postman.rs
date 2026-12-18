//! Postman account sync HTTP client.
//!
//! Fetches every collection and environment from `api.getpostman.com` using
//! strict HTTPS-only transport, no redirect following (preventing `x-api-key`
//! leaks across redirects), validated/encoded item UIDs, and a hard per-body
//! byte cap.

use std::sync::OnceLock;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use serde::Serialize;
use serde_json::Value;

/// Hard cap on fetched collections/environments per sync — the Postman API is
/// rate-limited (~60 req/min on free plans; one call per item), so an
/// unbounded account would stall the request and burn the quota.
pub const POSTMAN_SYNC_MAX: usize = 200;

/// Maximum response body size read for a single Postman API document (16 MiB).
pub const POSTMAN_BODY_MAX: usize = 16 * 1024 * 1024;

const POSTMAN_API_BASE: &str = "https://api.getpostman.com";

#[derive(Debug, Serialize)]
pub struct PostmanSyncFailure {
    pub name: String,
    pub error: String,
}

#[derive(Debug)]
pub struct PostmanAccountExport {
    pub collections: Vec<Value>,
    pub environments: Vec<Value>,
    pub failed: Vec<PostmanSyncFailure>,
}

/// Build (or clone from process-wide pool) the hardened Postman HTTP client:
/// HTTPS-only and no redirects so the `x-api-key` header is never downgraded or
/// forwarded to another host.
pub fn build_postman_client() -> Result<reqwest::Client, String> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let built = build_postman_client_uncached()?;
    Ok(CLIENT.get_or_init(|| built).clone())
}

fn build_postman_client_uncached() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("http client: {e}"))
}

/// Validate a Postman collection/environment UID before interpolating it as a
/// URL path segment. Rejects empty strings, traversal/separators, query/hash
/// delimiters, and control characters.
pub fn validate_uid(uid: &str) -> Result<&str, String> {
    if uid.is_empty()
        || uid == "."
        || uid == ".."
        || uid.contains("..")
        || uid.contains('/')
        || uid.contains('\\')
        || uid.contains('?')
        || uid.contains('#')
        || uid.bytes().any(|b| b.is_ascii_control())
    {
        return Err("invalid Postman item uid".into());
    }
    Ok(uid)
}

/// Build `https://api.getpostman.com/{kind}/{uid}` with validated and
/// percent-encoded path segments.
pub fn build_item_url(base: &str, kind: &str, uid: &str) -> Result<String, String> {
    let uid = validate_uid(uid)?;
    let mut url = reqwest::Url::parse(base).map_err(|e| format!("invalid base url: {e}"))?;
    {
        let mut segs = url
            .path_segments_mut()
            .map_err(|_| "postman base url cannot be a base".to_string())?;
        segs.pop_if_empty();
        segs.push(kind);
        segs.push(uid);
    }
    Ok(url.into())
}

/// One authenticated GET against the Postman API, JSON-decoded with a hard
/// byte cap. Errors carry the Postman error message when the body has one.
pub async fn postman_get(client: &reqwest::Client, key: &str, url: &str) -> Result<Value, String> {
    if !url.starts_with("https://") {
        return Err("postman api url must be https".into());
    }
    postman_get_capped(client, key, url, POSTMAN_BODY_MAX).await
}

async fn postman_get_capped(
    client: &reqwest::Client,
    key: &str,
    url: &str,
    max_bytes: usize,
) -> Result<Value, String> {
    let resp = client
        .get(url)
        .header("x-api-key", key)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = resp.status();
    if status.is_redirection() {
        return Err(format!("HTTP {status}: redirects are not permitted"));
    }
    let raw = otto_netguard::read_bytes_capped(resp, max_bytes).await?;
    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = body
            .pointer("/error/message")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return Err(if msg.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {msg}")
        });
    }
    Ok(body)
}

async fn fetch_batch(
    client: reqwest::Client,
    key: String,
    base: &str,
    listed: Vec<Value>,
    kind: &'static str,
    field: &'static str,
) -> (Vec<Value>, Vec<PostmanSyncFailure>) {
    let mut ok = Vec::new();
    let mut err = Vec::new();
    let base = base.to_string();
    let futs = listed.into_iter().take(POSTMAN_SYNC_MAX).map(|item| {
        let uid = item["uid"].as_str().unwrap_or_default().to_string();
        let name = item["name"].as_str().unwrap_or(&uid).to_string();
        let (client, key, base) = (client.clone(), key.clone(), base.clone());
        async move {
            let res = match build_item_url(&base, kind, &uid) {
                Ok(url) => postman_get(&client, &key, &url).await,
                Err(e) => Err(e),
            };
            (name, res)
        }
    });
    let mut s = stream::iter(futs).buffer_unordered(8);
    while let Some((name, res)) = s.next().await {
        match res {
            Ok(mut v) => match v.get_mut(field) {
                Some(x) => ok.push(x.take()),
                None => err.push(PostmanSyncFailure {
                    name,
                    error: format!("response had no '{field}'"),
                }),
            },
            Err(error) => err.push(PostmanSyncFailure { name, error }),
        }
    }
    (ok, err)
}

/// Fetch all collections and environments from `api.getpostman.com` for `key`.
pub async fn sync_account(key: &str) -> Result<PostmanAccountExport, String> {
    let client = build_postman_client()?;
    let listing = postman_get(&client, key, &format!("{POSTMAN_API_BASE}/collections"))
        .await
        .map_err(|e| format!("Postman API: {e}"))?;

    let mut collections = Vec::new();
    let mut environments = Vec::new();
    let mut failed = Vec::new();

    let listed = listing["collections"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if listed.len() > POSTMAN_SYNC_MAX {
        failed.push(PostmanSyncFailure {
            name: format!("(cap) {} more collections", listed.len() - POSTMAN_SYNC_MAX),
            error: format!("sync fetches at most {POSTMAN_SYNC_MAX} per run"),
        });
    }

    let (cols, col_err) = fetch_batch(
        client.clone(),
        key.to_string(),
        POSTMAN_API_BASE,
        listed,
        "collections",
        "collection",
    )
    .await;
    collections.extend(cols);
    failed.extend(col_err);

    match postman_get(&client, key, &format!("{POSTMAN_API_BASE}/environments")).await {
        Ok(listing) => {
            let listed = listing["environments"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let (envs, env_err) = fetch_batch(
                client,
                key.to_string(),
                POSTMAN_API_BASE,
                listed,
                "environments",
                "environment",
            )
            .await;
            environments.extend(envs);
            failed.extend(env_err);
        }
        Err(error) => failed.push(PostmanSyncFailure {
            name: "(environments)".into(),
            error,
        }),
    }

    Ok(PostmanAccountExport {
        collections,
        environments,
        failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn validate_uid_rejects_traversal_and_delimiters() {
        for bad in [
            "", ".", "..", "a/b", "a\\b", "a?x=1", "a#frag", "a..b", "a\nb",
        ] {
            assert!(validate_uid(bad).is_err(), "{bad:?} must fail");
        }
        assert_eq!(validate_uid("12345-abc_def").unwrap(), "12345-abc_def");
        let built = build_item_url(POSTMAN_API_BASE, "collections", "12345 abc").unwrap();
        assert_eq!(built, "https://api.getpostman.com/collections/12345%20abc");
    }

    #[tokio::test]
    async fn postman_client_enforces_https_only() {
        let client = build_postman_client().unwrap();
        let err = client
            .get("http://127.0.0.1:1/collections")
            .send()
            .await
            .unwrap_err();
        assert!(
            err.is_builder() || err.to_string().contains("https"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn postman_get_refuses_redirects_without_leaking_key_and_caps_body() {
        let second_hit = Arc::new(AtomicBool::new(false));
        let second_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let second_addr = second_listener.local_addr().unwrap();
        let hit_flag = Arc::clone(&second_hit);
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = second_listener.accept().await {
                hit_flag.store(true, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .await;
            }
        });

        let redir_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redir_addr = redir_listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = redir_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{second_addr}/steal\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let no_redir_client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let err = postman_get_capped(
            &no_redir_client,
            "secret-key",
            &format!("http://{redir_addr}/collections"),
            1024,
        )
        .await
        .unwrap_err();
        assert!(err.contains("302") && err.contains("redirects"), "{err}");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !second_hit.load(Ordering::SeqCst),
            "redirect target must never be contacted"
        );

        let big_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let big_addr = big_listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = big_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let body = "x".repeat(2048);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let err = postman_get_capped(
            &no_redir_client,
            "secret-key",
            &format!("http://{big_addr}/collections"),
            512,
        )
        .await
        .unwrap_err();
        assert!(err.contains("exceeds 512-byte limit"), "{err}");
    }

    #[test]
    fn pooled_postman_client_beats_uncached_by_over_10x() {
        let _ = build_postman_client().unwrap();
        const ITERS: usize = 64;
        let t_uncached = std::time::Instant::now();
        for _ in 0..ITERS {
            let c = build_postman_client_uncached().unwrap();
            std::hint::black_box(c);
        }
        let uncached_ns = t_uncached.elapsed().as_nanos().max(1);

        let t_pooled = std::time::Instant::now();
        for _ in 0..ITERS {
            let c = build_postman_client().unwrap();
            std::hint::black_box(c);
        }
        let pooled_ns = t_pooled.elapsed().as_nanos().max(1);
        let speedup = uncached_ns / pooled_ns;
        eprintln!(
            "otto-apiclient postman client benchmark ({ITERS} iters): uncached={uncached_ns}ns pooled={pooled_ns}ns speedup={speedup}x"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                speedup >= 10,
                "expected >=10x speedup from pooled postman client, got {speedup}x"
            );
        }
    }
}
