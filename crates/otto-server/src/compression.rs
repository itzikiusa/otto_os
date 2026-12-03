//! Fast gzip compression middleware for bounded JSON, HTML, JS, CSS, and SVG
//! HTTP responses (`>= 1 KiB`), leaving SSE (`text/event-stream`), WebSockets,
//! and binary responses untouched.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::{to_bytes, Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use flate2::write::GzEncoder;
use flate2::Compression;
use futures_util::StreamExt;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

const MIN_COMPRESS_BYTES: u64 = 1_024;
const BLOCKING_COMPRESS_BYTES: usize = 64 * 1024;
const STREAM_COMPRESS_BYTES: u64 = 128 * 1024;
const MAX_COMPRESS_BYTES: usize = 32 * 1024 * 1024;
const STREAM_FLUSH_BYTES: usize = 16 * 1024;
const ETAG_CACHE_CAP: usize = 64;

fn stream_slots() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(Semaphore::new(4)))
}

fn etag_cache() -> &'static Mutex<HashMap<(String, usize), Bytes>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, usize), Bytes>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn accepts_gzip(req: &Request) -> bool {
    req.headers()
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|part| {
            let mut segs = part.trim().split(';');
            let Some(coding) = segs.next() else {
                return false;
            };
            if !coding.trim().eq_ignore_ascii_case("gzip") {
                return false;
            }
            !segs.any(|p| {
                p.trim()
                    .strip_prefix("q=")
                    .and_then(|q| q.trim().parse::<f32>().ok())
                    .is_some_and(|q| q <= 0.0)
            })
        })
}

fn is_compressible_mime(ct: &str) -> bool {
    let media = ct.split(';').next().unwrap_or("").trim();
    media.eq_ignore_ascii_case("application/json")
        || media.eq_ignore_ascii_case("application/problem+json")
        || media.eq_ignore_ascii_case("application/javascript")
        || media.eq_ignore_ascii_case("text/javascript")
        || media.eq_ignore_ascii_case("text/html")
        || media.eq_ignore_ascii_case("text/css")
        || media.eq_ignore_ascii_case("text/plain")
        || media.eq_ignore_ascii_case("image/svg+xml")
}

fn is_direct_loopback(req: &Request) -> bool {
    if [
        "x-forwarded-for",
        "cf-connecting-ip",
        "tailscale-user-login",
        "forwarded",
    ]
    .iter()
    .any(|h| req.headers().contains_key(*h))
    {
        return false;
    }
    let host_loopback = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| crate::host_guard::is_loopback_name(&crate::host_guard::host_cow(h)));
    match req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
    {
        Some(ci) => ci.0.ip().is_loopback() && host_loopback.unwrap_or(true),
        None => host_loopback.unwrap_or(false),
    }
}

pub async fn gzip_responses(req: Request, next: Next) -> Response {
    let can_gzip = req.method() != Method::HEAD && !is_direct_loopback(&req) && accepts_gzip(&req);
    let res = next.run(req).await;
    if !can_gzip {
        return res;
    }
    let status = res.status();
    if status == StatusCode::SWITCHING_PROTOCOLS
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED
        || res.headers().contains_key(header::CONTENT_ENCODING)
    {
        return res;
    }
    let compressible = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(is_compressible_mime);
    if !compressible {
        return res;
    }
    let Some(upper) = res.body().size_hint().upper() else {
        return res;
    };
    if upper < MIN_COMPRESS_BYTES || upper > MAX_COMPRESS_BYTES as u64 {
        return res;
    }

    // Large bounded bodies stream through gzip under admission control instead
    // of buffering both the raw and compressed copies up to 32 MiB.
    if upper >= STREAM_COMPRESS_BYTES {
        let Ok(permit) = Arc::clone(stream_slots()).try_acquire_owned() else {
            return res;
        };
        let (mut parts, body) = res.into_parts();
        parts.headers.remove(header::CONTENT_LENGTH);
        parts
            .headers
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        parts
            .headers
            .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        return Response::from_parts(parts, stream_gzip(body, permit));
    }

    let (mut parts, body) = res.into_parts();
    let Ok(raw) = to_bytes(body, MAX_COMPRESS_BYTES).await else {
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.remove(header::CONTENT_ENCODING);
        parts.status = StatusCode::PAYLOAD_TOO_LARGE;
        return Response::from_parts(parts, Body::empty());
    };
    if (raw.len() as u64) < MIN_COMPRESS_BYTES {
        return Response::from_parts(parts, Body::from(raw));
    }

    let etag_key = parts
        .headers
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .map(|s| (s.to_owned(), raw.len()));
    let cached = etag_key
        .as_ref()
        .and_then(|k| etag_cache().lock().ok().and_then(|g| g.get(k).cloned()));

    let compressed = if let Some(hit) = cached {
        Some(hit)
    } else {
        let out = if raw.len() >= BLOCKING_COMPRESS_BYTES {
            let raw_for_task = raw.clone();
            tokio::task::spawn_blocking(move || gzip_bytes(&raw_for_task))
                .await
                .ok()
                .flatten()
                .map(Bytes::from)
        } else {
            gzip_bytes(&raw).map(Bytes::from)
        };
        if let (Some(key), Some(ref c)) = (etag_key, &out) {
            if c.len() < raw.len() {
                if let Ok(mut g) = etag_cache().lock() {
                    if g.len() >= ETAG_CACHE_CAP {
                        g.clear();
                    }
                    g.insert(key, c.clone());
                }
            }
        }
        out
    };
    let Some(compressed) = compressed else {
        return Response::from_parts(parts, Body::from(raw));
    };
    if compressed.len() >= raw.len() {
        return Response::from_parts(parts, Body::from(raw));
    }

    parts
        .headers
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    if let Ok(len_val) = HeaderValue::from_str(&compressed.len().to_string()) {
        parts.headers.insert(header::CONTENT_LENGTH, len_val);
    }
    parts
        .headers
        .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    Response::from_parts(parts, Body::from(compressed))
}

fn stream_gzip(body: Body, permit: OwnedSemaphorePermit) -> Body {
    let (in_tx, mut in_rx) = mpsc::channel::<std::result::Result<Bytes, String>>(2);
    let (out_tx, out_rx) = mpsc::channel::<std::result::Result<Bytes, std::io::Error>>(4);
    tokio::spawn(async move {
        let mut stream = body.into_data_stream();
        let mut total = 0usize;
        while let Some(item) = stream.next().await {
            match item {
                Ok(data) => {
                    if data.is_empty() {
                        continue;
                    }
                    total = total.saturating_add(data.len());
                    if total > MAX_COMPRESS_BYTES {
                        let _ = in_tx.send(Err("payload too large".into())).await;
                        return;
                    }
                    if in_tx.send(Ok(data)).await.is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = in_tx.send(Err(e.to_string())).await;
                    return;
                }
            }
        }
    });
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut encoder =
            GzEncoder::new(Vec::with_capacity(STREAM_FLUSH_BYTES), Compression::fast());
        while let Some(item) = in_rx.blocking_recv() {
            let chunk = match item {
                Ok(c) => c,
                Err(msg) => {
                    let _ = out_tx.blocking_send(Err(std::io::Error::other(msg)));
                    return;
                }
            };
            if let Err(e) = encoder.write_all(&chunk) {
                let _ = out_tx.blocking_send(Err(e));
                return;
            }
            if encoder.get_ref().len() >= STREAM_FLUSH_BYTES {
                let ready = std::mem::take(encoder.get_mut());
                if out_tx.blocking_send(Ok(Bytes::from(ready))).is_err() {
                    return;
                }
            }
        }
        match encoder.finish() {
            Ok(tail) if !tail.is_empty() => {
                let _ = out_tx.blocking_send(Ok(Bytes::from(tail)));
            }
            Ok(_) => {}
            Err(e) => {
                let _ = out_tx.blocking_send(Err(e));
            }
        }
    });
    Body::from_stream(futures_util::stream::unfold(out_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }))
}

fn gzip_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::with_capacity(raw.len() / 4), Compression::fast());
    encoder.write_all(raw).ok()?;
    encoder.finish().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::Router;
    use flate2::read::GzDecoder;
    use std::io::Read;
    use tower::ServiceExt;

    #[tokio::test]
    async fn compresses_small_and_large_json_and_leaves_tiny_uncompressed() {
        let app = Router::new()
            .route(
                "/tiny",
                get(|| async { ([("content-type", "application/json")], "{\"ok\":true}") }),
            )
            .route(
                "/medium",
                get(|| async {
                    let body = format!("{{\"items\":\"{}\"}}", "abcd".repeat(1_024));
                    ([("content-type", "application/json")], body)
                }),
            )
            .route(
                "/large",
                get(|| async {
                    let body = format!("{{\"items\":\"{}\"}}", "abcdefgh".repeat(16_384));
                    ([("content-type", "application/json")], body)
                }),
            )
            .layer(axum::middleware::from_fn(gzip_responses));

        let tiny = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/tiny")
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(tiny.headers().get(header::CONTENT_ENCODING).is_none());

        for uri in ["/medium", "/large"] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header(header::ACCEPT_ENCODING, "gzip")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            assert_eq!(
                res.headers()
                    .get(header::CONTENT_ENCODING)
                    .and_then(|v| v.to_str().ok()),
                Some("gzip")
            );
            let bytes = to_bytes(res.into_body(), MAX_COMPRESS_BYTES).await.unwrap();
            let mut decoded = String::new();
            GzDecoder::new(&bytes[..])
                .read_to_string(&mut decoded)
                .unwrap();
            assert!(decoded.starts_with("{\"items\":\""));
        }
    }

    #[tokio::test]
    async fn body_read_failure_clears_content_length_and_sets_error_status() {
        let app = Router::new()
            .route(
                "/broken",
                get(|| async {
                    let failing = http_body_util::Limited::new(
                        http_body_util::Full::new(axum::body::Bytes::from(vec![b'x'; 4_096])),
                        1_024,
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .header(header::CONTENT_LENGTH, "4096")
                        .body(Body::new(failing))
                        .unwrap()
                }),
            )
            .layer(axum::middleware::from_fn(gzip_responses));

        let res = app
            .oneshot(
                Request::builder()
                    .uri("/broken")
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(res
            .headers()
            .get(header::CONTENT_LENGTH)
            .is_none_or(|v| v == "0"));
        assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
    }

    #[tokio::test]
    async fn skips_gzip_for_direct_loopback_and_compresses_remote_or_proxied() {
        use axum::extract::ConnectInfo;
        use std::net::SocketAddr;
        let app = Router::new()
            .route(
                "/medium",
                get(|| async {
                    (
                        [("content-type", "application/json")],
                        format!("{{\"items\":\"{}\"}}", "abcd".repeat(1_024)),
                    )
                }),
            )
            .layer(axum::middleware::from_fn(gzip_responses));

        // Direct loopback peer: skip gzip.
        let mut loopback_req = Request::builder()
            .uri("/medium")
            .header(header::HOST, "127.0.0.1:7700")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        loopback_req.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:54321".parse::<SocketAddr>().unwrap(),
        ));
        let res = app.clone().oneshot(loopback_req).await.unwrap();
        assert!(res.headers().get(header::CONTENT_ENCODING).is_none());

        // Proxied loopback (X-Forwarded-For): still compress.
        let mut proxied_req = Request::builder()
            .uri("/medium")
            .header(header::HOST, "127.0.0.1:7700")
            .header("x-forwarded-for", "203.0.113.1")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        proxied_req.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:54322".parse::<SocketAddr>().unwrap(),
        ));
        let res = app.clone().oneshot(proxied_req).await.unwrap();
        assert_eq!(
            res.headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );

        // Remote LAN/Tailscale peer: still compress.
        let mut remote_req = Request::builder()
            .uri("/medium")
            .header(header::HOST, "100.64.0.1:7443")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        remote_req.extensions_mut().insert(ConnectInfo(
            "100.64.0.2:54323".parse::<SocketAddr>().unwrap(),
        ));
        let res = app.oneshot(remote_req).await.unwrap();
        assert_eq!(
            res.headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
    }
}
