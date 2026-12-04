//! Unix-socket HTTP/1.1 transport, bounded body reads, and NDJSON streaming.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper::Method;
use hyper_util::rt::TokioIo;
use otto_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::net::UnixStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{DockerClient, BACKGROUND_HEADER, KIRI_BACKGROUND_HEADER};

pub(super) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const PULL_TIMEOUT: Duration = Duration::from_secs(180);

pub(super) const MAX_JSON_BODY: usize = 16 * 1024 * 1024;
pub(super) const MAX_LOGS_BODY: usize = 4 * 1024 * 1024;
/// Hard ceiling on total bytes scanned from a single Docker logs response while
/// retaining only the newest `MAX_LOGS_BODY` of complete decoded records.
pub(super) const MAX_LOGS_SCAN_BYTES: usize = 64 * 1024 * 1024;
const MAX_NDJSON_LINE_BYTES: usize = 256 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

const MAX_IDLE_PER_SOCKET: usize = 8;
const MAX_IDLE_GLOBAL: usize = 32;
const IDLE_CONN_TTL: Duration = Duration::from_secs(60);
const MAX_INFLIGHT_PER_SOCKET: usize = 16;
const ADMISSION_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

struct PooledConn {
    sender: http1::SendRequest<Full<Bytes>>,
    idle_since: Instant,
}

static UNIX_POOL: LazyLock<StdMutex<HashMap<PathBuf, Vec<PooledConn>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

static SOCKET_ADMISSION: LazyLock<StdMutex<HashMap<PathBuf, Arc<Semaphore>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

fn admission_semaphore(socket_path: &Path) -> Arc<Semaphore> {
    let mut map = SOCKET_ADMISSION.lock().unwrap_or_else(|p| p.into_inner());
    map.entry(socket_path.to_path_buf())
        .or_insert_with(|| Arc::new(Semaphore::new(MAX_INFLIGHT_PER_SOCKET)))
        .clone()
}

async fn acquire_admission(socket_path: &Path, wait_cap: Duration) -> Result<OwnedSemaphorePermit> {
    let sem = admission_semaphore(socket_path);
    let budget = wait_cap.min(ADMISSION_WAIT_TIMEOUT);
    tokio::time::timeout(budget, sem.acquire_owned())
        .await
        .map_err(|_| {
            Error::Upstream(format!(
                "Docker daemon at {} is busy (concurrency limit {} reached after {}s)",
                socket_path.display(),
                MAX_INFLIGHT_PER_SOCKET,
                budget.as_secs()
            ))
        })?
        .map_err(|_| Error::Internal("Docker socket admission semaphore closed".into()))
}

/// Only safe, side-effect-free HTTP methods may reuse and auto-retry on a
/// broken pooled connection. Mutating requests (POST/DELETE/PUT/PATCH) must
/// never be replayed automatically after transmission starts.
pub(super) fn is_safe_retryable_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
}

/// Drop expired or closed idle connections across ALL socket paths and remove
/// empty buckets so inactive paths never retain stale sockets indefinitely.
fn sweep_pool(map: &mut HashMap<PathBuf, Vec<PooledConn>>) {
    map.retain(|_, list| {
        list.retain(|e| e.idle_since.elapsed() < IDLE_CONN_TTL && !e.sender.is_closed());
        !list.is_empty()
    });
}

fn total_idle(map: &HashMap<PathBuf, Vec<PooledConn>>) -> usize {
    map.values().map(Vec::len).sum()
}

/// Evict the single oldest idle connection across all socket paths.
fn evict_oldest_idle(map: &mut HashMap<PathBuf, Vec<PooledConn>>) {
    let oldest = map
        .iter()
        .filter_map(|(path, list)| {
            list.iter()
                .enumerate()
                .min_by_key(|(_, e)| e.idle_since)
                .map(|(idx, e)| (path.clone(), idx, e.idle_since))
        })
        .min_by_key(|(_, _, ts)| *ts);
    if let Some((path, idx, _)) = oldest {
        if let Some(list) = map.get_mut(&path) {
            list.swap_remove(idx);
            if list.is_empty() {
                map.remove(&path);
            }
        }
    }
}

/// Evict any idle keep-alive Unix socket connections cached for `socket_path`.
pub(crate) fn evict_socket_pool(socket_path: &Path) {
    {
        let mut map = UNIX_POOL.lock().unwrap_or_else(|p| p.into_inner());
        map.remove(socket_path);
    }
    let mut adm = SOCKET_ADMISSION.lock().unwrap_or_else(|p| p.into_inner());
    adm.retain(|path, sem| {
        path != socket_path
            || Arc::strong_count(sem) > 1
            || sem.available_permits() < MAX_INFLIGHT_PER_SOCKET
    });
}

fn checkout_pooled(socket_path: &Path) -> Option<http1::SendRequest<Full<Bytes>>> {
    let mut map = UNIX_POOL.lock().unwrap_or_else(|p| p.into_inner());
    sweep_pool(&mut map);
    let mut found = None;
    let remove = if let Some(list) = map.get_mut(socket_path) {
        while let Some(entry) = list.pop() {
            if entry.idle_since.elapsed() < IDLE_CONN_TTL && !entry.sender.is_closed() {
                found = Some(entry.sender);
                break;
            }
        }
        list.is_empty()
    } else {
        false
    };
    if remove {
        map.remove(socket_path);
    }
    found
}

fn checkin_pooled_capped(
    map: &mut HashMap<PathBuf, Vec<PooledConn>>,
    socket_path: &Path,
    sender: http1::SendRequest<Full<Bytes>>,
    max_per_socket: usize,
    max_global: usize,
) {
    if sender.is_closed() || max_per_socket == 0 || max_global == 0 {
        return;
    }
    sweep_pool(map);
    if map
        .get(socket_path)
        .is_some_and(|list| list.len() >= max_per_socket)
    {
        return;
    }
    while total_idle(map) >= max_global {
        evict_oldest_idle(map);
    }
    map.entry(socket_path.to_path_buf())
        .or_default()
        .push(PooledConn {
            sender,
            idle_since: Instant::now(),
        });
}

fn checkin_pooled(socket_path: &Path, sender: http1::SendRequest<Full<Bytes>>) {
    if sender.is_closed() {
        return;
    }
    let mut map = UNIX_POOL.lock().unwrap_or_else(|p| p.into_inner());
    checkin_pooled_capped(
        &mut map,
        socket_path,
        sender,
        MAX_IDLE_PER_SOCKET,
        MAX_IDLE_GLOBAL,
    );
}

async fn connect_unix(socket_path: &Path) -> Result<http1::SendRequest<Full<Bytes>>> {
    let stream = UnixStream::connect(socket_path).await.map_err(|e| {
        evict_socket_pool(socket_path);
        Error::Upstream(format!(
            "Docker daemon unreachable at {}: {e}",
            socket_path.display()
        ))
    })?;
    let (sender, conn) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| Error::Upstream(format!("Docker socket HTTP handshake failed: {e}")))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok(sender)
}

async fn acquire_sender(socket_path: &Path) -> Result<(http1::SendRequest<Full<Bytes>>, bool)> {
    while let Some(mut sender) = checkout_pooled(socket_path) {
        if sender.ready().await.is_ok() {
            return Ok((sender, true));
        }
    }
    Ok((connect_unix(socket_path).await?, false))
}

fn build_request(
    method: &Method,
    path_and_query: &str,
    body: Option<&Bytes>,
    background: bool,
) -> Result<hyper::Request<Full<Bytes>>> {
    let mut builder = hyper::Request::builder()
        .method(method.clone())
        .uri(path_and_query)
        .header(hyper::header::HOST, "localhost");
    if background {
        builder = builder
            .header(BACKGROUND_HEADER, "1")
            .header(KIRI_BACKGROUND_HEADER, "1");
    }
    if body.is_some() {
        builder = builder.header(hyper::header::CONTENT_TYPE, "application/json");
    }
    builder
        .body(Full::new(body.cloned().unwrap_or_default()))
        .map_err(|e| Error::Invalid(format!("build Docker request: {e}")))
}

fn wants_close(resp: &hyper::Response<hyper::body::Incoming>) -> bool {
    resp.headers()
        .get_all(hyper::header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("close")))
}

/// Raw HTTP response collected from the Docker daemon Unix socket.
#[derive(Debug)]
pub(super) struct RawResp {
    pub status: u16,
    pub body: Vec<u8>,
    pub truncated: bool,
}

impl DockerClient {
    async fn send_unix_request(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Vec<u8>>,
        background: bool,
    ) -> Result<(
        http1::SendRequest<Full<Bytes>>,
        hyper::Response<hyper::body::Incoming>,
    )> {
        let body_bytes = body.map(Bytes::from);
        let safe_retryable = is_safe_retryable_method(&method);
        // Safe reads reuse pooled keep-alive sockets and may auto-retry once if
        // the idle socket was closed by the daemon. Mutations always open a
        // fresh Unix socket and NEVER auto-retry after sending, preventing
        // duplicate creates/restarts/prunes on ambiguous connection errors.
        let (mut sender, reused) = if safe_retryable {
            acquire_sender(&self.socket_path).await?
        } else {
            (connect_unix(&self.socket_path).await?, false)
        };
        let req = build_request(&method, path_and_query, body_bytes.as_ref(), background)?;

        match sender.send_request(req).await {
            Ok(resp) => Ok((sender, resp)),
            Err(err)
                if reused
                    && safe_retryable
                    && (err.is_closed() || err.is_canceled() || err.is_incomplete_message()) =>
            {
                let mut fresh = connect_unix(&self.socket_path).await?;
                let retry_req =
                    build_request(&method, path_and_query, body_bytes.as_ref(), background)?;
                let resp = fresh
                    .send_request(retry_req)
                    .await
                    .map_err(|e| Error::Upstream(format!("Docker daemon request failed: {e}")))?;
                Ok((fresh, resp))
            }
            Err(e) => Err(Error::Upstream(format!(
                "Docker daemon request failed: {e}"
            ))),
        }
    }

    pub(super) async fn request(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Vec<u8>>,
        background: bool,
        timeout: Duration,
        max_body: usize,
    ) -> Result<RawResp> {
        tokio::time::timeout(
            timeout,
            self.request_inner(method, path_and_query, body, background, timeout, max_body),
        )
        .await
        .map_err(|_| {
            Error::Upstream(format!(
                "Docker daemon request timed out after {}s ({})",
                timeout.as_secs(),
                self.socket_path.display()
            ))
        })?
    }

    async fn request_inner(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Vec<u8>>,
        background: bool,
        timeout: Duration,
        max_body: usize,
    ) -> Result<RawResp> {
        let _permit = acquire_admission(&self.socket_path, timeout).await?;
        let (sender, resp) = self
            .send_unix_request(method, path_and_query, body, background)
            .await?;
        let close_after = wants_close(&resp);
        let status = resp.status().as_u16();
        let content_len = resp
            .headers()
            .get(hyper::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<usize>().ok())
            .map(|n| n.min(max_body))
            .unwrap_or(0);
        let mut incoming = resp.into_body();
        let mut buf = Vec::with_capacity(content_len);
        let mut truncated = false;
        while let Some(frame) = incoming.frame().await {
            let frame =
                frame.map_err(|e| Error::Upstream(format!("read Docker response body: {e}")))?;
            if let Some(chunk) = frame.data_ref() {
                let remaining = max_body.saturating_sub(buf.len());
                if chunk.len() > remaining {
                    buf.extend_from_slice(&chunk[..remaining]);
                    truncated = true;
                    break;
                }
                buf.extend_from_slice(chunk);
            }
        }
        if !truncated && !close_after {
            checkin_pooled(&self.socket_path, sender);
        }
        Ok(RawResp {
            status,
            body: buf,
            truncated,
        })
    }

    /// Stream raw response body chunks with bounded total scan bytes so tail
    /// log reads keep the newest complete records without holding the whole
    /// stream in memory. Returns `Ok(true)` when EOF was reached cleanly, or
    /// `Ok(false)` if `max_scan_bytes` was hit before EOF.
    pub(super) async fn stream_bytes<F>(
        &self,
        method: Method,
        path_and_query: &str,
        background: bool,
        timeout: Duration,
        max_scan_bytes: usize,
        mut on_chunk: F,
    ) -> Result<bool>
    where
        F: FnMut(&[u8]) -> Result<()>,
    {
        tokio::time::timeout(timeout, async move {
            let _permit = acquire_admission(&self.socket_path, timeout).await?;
            let (sender, resp) = self
                .send_unix_request(method, path_and_query, None, background)
                .await?;
            let close_after = wants_close(&resp);
            let status = resp.status().as_u16();
            let mut incoming = resp.into_body();

            if !(200..300).contains(&status) {
                let mut err_buf = Vec::new();
                while let Some(frame) = incoming.frame().await {
                    let frame = frame
                        .map_err(|e| Error::Upstream(format!("read Docker error body: {e}")))?;
                    if let Some(chunk) = frame.data_ref() {
                        let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(err_buf.len());
                        err_buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                        if err_buf.len() >= MAX_ERROR_BODY_BYTES {
                            break;
                        }
                    }
                }
                check_status(&RawResp {
                    status,
                    body: err_buf,
                    truncated: false,
                })?;
                return Ok(true);
            }

            let mut scanned = 0usize;
            let mut eof_reached = true;
            while let Some(frame) = incoming.frame().await {
                let frame = frame
                    .map_err(|e| Error::Upstream(format!("read Docker response stream: {e}")))?;
                if let Some(chunk) = frame.data_ref() {
                    let remaining = max_scan_bytes.saturating_sub(scanned);
                    if chunk.len() > remaining {
                        if remaining > 0 {
                            on_chunk(&chunk[..remaining])?;
                        }
                        eof_reached = false;
                        break;
                    }
                    scanned += chunk.len();
                    on_chunk(chunk)?;
                }
            }
            if eof_reached && !close_after {
                checkin_pooled(&self.socket_path, sender);
            }
            Ok(eof_reached)
        })
        .await
        .map_err(|_| {
            Error::Upstream(format!(
                "Docker daemon request timed out after {}s ({})",
                timeout.as_secs(),
                self.socket_path.display()
            ))
        })?
    }

    /// Stream an NDJSON response line-by-line with bounded per-line memory so
    /// large multi-layer image pulls never fail or falsely succeed on truncation.
    pub(super) async fn stream_ndjson<F>(
        &self,
        method: Method,
        path_and_query: &str,
        background: bool,
        timeout: Duration,
        mut on_line: F,
    ) -> Result<()>
    where
        F: FnMut(&str) -> Result<()>,
    {
        tokio::time::timeout(timeout, async move {
            let _permit = acquire_admission(&self.socket_path, timeout).await?;
            let (sender, resp) = self
                .send_unix_request(method, path_and_query, None, background)
                .await?;
            let close_after = wants_close(&resp);
            let status = resp.status().as_u16();
            let mut incoming = resp.into_body();

            if !(200..300).contains(&status) {
                let mut err_buf = Vec::new();
                while let Some(frame) = incoming.frame().await {
                    let frame = frame
                        .map_err(|e| Error::Upstream(format!("read Docker error body: {e}")))?;
                    if let Some(chunk) = frame.data_ref() {
                        let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(err_buf.len());
                        err_buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                        if err_buf.len() >= MAX_ERROR_BODY_BYTES {
                            break;
                        }
                    }
                }
                return check_status(&RawResp {
                    status,
                    body: err_buf,
                    truncated: false,
                });
            }

            let mut line_buf: Vec<u8> = Vec::new();
            while let Some(frame) = incoming.frame().await {
                let frame = frame
                    .map_err(|e| Error::Upstream(format!("read Docker NDJSON stream: {e}")))?;
                let Some(chunk) = frame.data_ref() else {
                    continue;
                };
                let mut slice = chunk.as_ref();
                while let Some(nl) = slice.iter().position(|&b| b == b'\n') {
                    let piece = &slice[..nl];
                    if line_buf.len().saturating_add(piece.len()) > MAX_NDJSON_LINE_BYTES {
                        return Err(Error::Upstream(
                            "Docker NDJSON progress line exceeded 256 KiB safety limit".into(),
                        ));
                    }
                    line_buf.extend_from_slice(piece);
                    let line = String::from_utf8_lossy(&line_buf);
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        on_line(trimmed)?;
                    }
                    line_buf.clear();
                    slice = &slice[nl + 1..];
                }
                if !slice.is_empty() {
                    if line_buf.len().saturating_add(slice.len()) > MAX_NDJSON_LINE_BYTES {
                        return Err(Error::Upstream(
                            "Docker NDJSON progress line exceeded 256 KiB safety limit".into(),
                        ));
                    }
                    line_buf.extend_from_slice(slice);
                }
            }
            if !line_buf.is_empty() {
                let line = String::from_utf8_lossy(&line_buf);
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    on_line(trimmed)?;
                }
            }
            if !close_after {
                checkin_pooled(&self.socket_path, sender);
            }
            Ok(())
        })
        .await
        .map_err(|_| {
            Error::Upstream(format!(
                "Docker daemon request timed out after {}s ({})",
                timeout.as_secs(),
                self.socket_path.display()
            ))
        })?
    }

    pub(super) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        background: bool,
        timeout: Duration,
    ) -> Result<T> {
        let resp = self
            .request(Method::GET, path, None, background, timeout, MAX_JSON_BODY)
            .await?;
        check_status(&resp)?;
        if resp.truncated {
            return Err(Error::PayloadTooLarge(format!(
                "Docker JSON response from {path} exceeded {} MiB safety limit",
                MAX_JSON_BODY / (1024 * 1024)
            )));
        }
        serde_json::from_slice(&resp.body)
            .map_err(|e| Error::Upstream(format!("parse Docker JSON from {path}: {e}")))
    }
}

pub(super) fn check_status(resp: &RawResp) -> Result<()> {
    if (200..300).contains(&resp.status) {
        return Ok(());
    }
    let msg = extract_docker_error(&resp.body)
        .unwrap_or_else(|| format!("Docker daemon returned HTTP {}", resp.status));
    match resp.status {
        400 => Err(Error::Invalid(msg)),
        404 => Err(Error::NotFound(msg)),
        409 => Err(Error::Conflict(msg)),
        _ => Err(Error::Upstream(msg)),
    }
}

fn extract_docker_error(body: &[u8]) -> Option<String> {
    if let Ok(v) = serde_json::from_slice::<Value>(body) {
        if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
            let trimmed = msg.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    let s = String::from_utf8_lossy(body);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(400).collect())
    }
}

/// RFC 3986 percent-encoding for URL query/path components (zero extra deps).
pub fn encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(*b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    async fn live_sender() -> (http1::SendRequest<Full<Bytes>>, tokio::net::UnixStream) {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let (sender, conn) = http1::handshake(TokioIo::new(a)).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        (sender, b)
    }

    #[tokio::test]
    async fn pool_enforces_global_cap_and_sweeps_expired_across_paths() {
        let mut map: HashMap<PathBuf, Vec<PooledConn>> = HashMap::new();
        let mut peers = Vec::new();

        // Seed an expired entry on an inactive path.
        let (s_old, p_old) = live_sender().await;
        peers.push(p_old);
        map.insert(
            PathBuf::from("/tmp/inactive.sock"),
            vec![PooledConn {
                sender: s_old,
                idle_since: Instant::now() - IDLE_CONN_TTL - Duration::from_secs(1),
            }],
        );

        // Checking in on another path sweeps the expired inactive path too.
        let (s1, p1) = live_sender().await;
        peers.push(p1);
        checkin_pooled_capped(&mut map, Path::new("/tmp/a.sock"), s1, 4, 2);
        assert!(
            !map.contains_key(Path::new("/tmp/inactive.sock")),
            "expired sockets on other paths must be swept"
        );
        assert_eq!(total_idle(&map), 1);

        // Fill up to global cap (2) across distinct socket paths.
        map.get_mut(Path::new("/tmp/a.sock")).unwrap()[0].idle_since =
            Instant::now() - Duration::from_secs(10);
        let (s2, p2) = live_sender().await;
        peers.push(p2);
        checkin_pooled_capped(&mut map, Path::new("/tmp/b.sock"), s2, 4, 2);
        assert_eq!(total_idle(&map), 2);

        // Adding a 3rd connection evicts the globally oldest entry (/tmp/a.sock).
        let (s3, p3) = live_sender().await;
        peers.push(p3);
        checkin_pooled_capped(&mut map, Path::new("/tmp/c.sock"), s3, 4, 2);
        assert_eq!(total_idle(&map), 2);
        assert!(!map.contains_key(Path::new("/tmp/a.sock")));
        assert!(map.contains_key(Path::new("/tmp/b.sock")));
        assert!(map.contains_key(Path::new("/tmp/c.sock")));
        drop(peers);
    }

    #[tokio::test]
    async fn post_mutation_is_never_replayed_on_broken_response_while_get_retries_stale_pool() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("retry-safety.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let post_hits = Arc::new(AtomicUsize::new(0));
        let get_hits = Arc::new(AtomicUsize::new(0));
        let post_srv = post_hits.clone();
        let get_srv = get_hits.clone();

        let srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let p_cnt = post_srv.clone();
                let g_cnt = get_srv.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let head = String::from_utf8_lossy(&buf[..n]);
                    let first = head.lines().next().unwrap_or("");
                    if first.starts_with("POST ") {
                        p_cnt.fetch_add(1, Ordering::SeqCst);
                        // Drop immediately after receiving POST to simulate incomplete response.
                        drop(stream);
                    } else if first.starts_with("GET ") {
                        let attempt = g_cnt.fetch_add(1, Ordering::SeqCst);
                        if attempt == 0 {
                            // First GET returns 200 keep-alive so it enters the pool, then server
                            // closes the socket right after sending the first response.
                            let _ = stream
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
                                .await;
                            drop(stream);
                        } else {
                            let _ = stream
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                                )
                                .await;
                        }
                    }
                });
            }
        });

        let client = DockerClient::new(sock.clone());
        // Seed the idle pool with a keep-alive GET whose server peer immediately closes.
        let r1 = client
            .request(Method::GET, "/v1.47/_ping", None, true, DEFAULT_TIMEOUT, 64)
            .await
            .unwrap();
        assert_eq!(r1.status, 200);
        // Yield so server peer drop propagates.
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Second GET safely recovers via fresh connection.
        let r2 = client
            .request(Method::GET, "/v1.47/_ping", None, true, DEFAULT_TIMEOUT, 64)
            .await
            .unwrap();
        assert_eq!(r2.status, 200);

        // POST whose response drops MUST fail without replaying a second POST.
        let err = client
            .request(
                Method::POST,
                "/v1.47/containers/create",
                Some(b"{}".to_vec()),
                false,
                DEFAULT_TIMEOUT,
                64,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Docker daemon"), "{err}");
        assert_eq!(
            post_hits.load(Ordering::SeqCst),
            1,
            "POST mutation must never be replayed on ambiguous connection failure"
        );
        evict_socket_pool(&sock);
        srv.abort();
    }
}
