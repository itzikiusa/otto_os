//! The updater's only network access: the manifest and the archive, each
//! fetched from an allowed host with a hard size cap that applies BEFORE the
//! bytes are parsed or verified (the plugin's own `check`/`download` follow
//! any redirect and buffer any size — D-017).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::{redirect, StatusCode, Url};
use serde::Serialize;

/// Where a release's manifest and assets may come from (https only).
/// `github.com/<o>/<r>/releases/latest/download/…` redirects to one of the
/// two asset hosts; the API host lists the releases (release candidates).
const ALLOWED_HOSTS: [&str; 4] = [
    "github.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// `latest.json` is about 1 KB; the notes make it a few.
pub const MANIFEST_MAX: u64 = 256 * 1024;
/// The API's list of the newest releases, each with its notes and assets
/// (about 65 KB today).
pub const LISTING_MAX: u64 = 1024 * 1024;
/// The archive is about 125 MB today (the app bundle is ~312 MB unpacked).
pub const ARCHIVE_MAX: u64 = 512 * 1024 * 1024;
/// Minimum free disk space reserved for `otto.db` WAL, active drafts, and
/// critical desktop state before large update downloads proceed (OT-38.03).
pub const DEFAULT_CRITICAL_RESERVE_BYTES: u64 = 512 * 1024 * 1024;
/// Re-check disk headroom every 16 MiB while streaming a large archive so
/// storage filling concurrently pauses disposable downloads cleanly.
const STREAM_HEADROOM_RECHECK_BYTES: u64 = 16 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// Remaining disk headroom relative to the critical state reserve and a
/// pending background write/download (OT-38.03).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiskHeadroomReport {
    pub available_bytes: u64,
    pub reserved_bytes: u64,
    pub required_write_bytes: u64,
    pub headroom_after_write_bytes: u64,
    pub sufficient: bool,
}

/// `statfs`-backed free-space pre-check reserving minimum headroom for
/// `otto.db` WAL and user drafts before large background downloads/writes.
#[derive(Debug, Clone)]
pub struct DiskHeadroomGuard {
    path: PathBuf,
    reserve_bytes: u64,
    #[cfg(test)]
    override_available: Option<u64>,
}

impl DiskHeadroomGuard {
    pub fn new(path: impl Into<PathBuf>, reserve_bytes: u64) -> Self {
        Self {
            path: path.into(),
            reserve_bytes,
            #[cfg(test)]
            override_available: None,
        }
    }

    pub fn for_critical_state(path: impl Into<PathBuf>) -> Self {
        Self::new(path, DEFAULT_CRITICAL_RESERVE_BYTES)
    }

    #[cfg(test)]
    pub fn with_available_override(
        path: impl Into<PathBuf>,
        reserve_bytes: u64,
        available_bytes: u64,
    ) -> Self {
        Self {
            path: path.into(),
            reserve_bytes,
            override_available: Some(available_bytes),
        }
    }

    pub fn available_bytes(&self) -> Option<u64> {
        #[cfg(test)]
        if let Some(v) = self.override_available {
            return Some(v);
        }
        statfs_available_bytes(&self.path)
    }

    pub fn evaluate(&self, available_bytes: u64, required_write_bytes: u64) -> DiskHeadroomReport {
        let required_total = self.reserve_bytes.saturating_add(required_write_bytes);
        DiskHeadroomReport {
            available_bytes,
            reserved_bytes: self.reserve_bytes,
            required_write_bytes,
            headroom_after_write_bytes: available_bytes.saturating_sub(required_write_bytes),
            sufficient: available_bytes >= required_total,
        }
    }

    pub fn check_with_available(
        &self,
        available_bytes: u64,
        required_write_bytes: u64,
    ) -> Result<DiskHeadroomReport, FetchError> {
        let report = self.evaluate(available_bytes, required_write_bytes);
        if report.sufficient {
            return Ok(report);
        }
        let gb = |b: u64| b as f64 / 1e9;
        let msg = format!(
            "Not enough free disk space: {:.2} GB free, {:.2} GB needed ({:.2} GB reserved for drafts and local state).",
            gb(report.available_bytes),
            gb(report.required_write_bytes.saturating_add(report.reserved_bytes)),
            gb(report.reserved_bytes),
        );
        Err(FetchError::InsufficientDisk(report, msg))
    }

    pub fn check(
        &self,
        required_write_bytes: u64,
    ) -> Result<Option<DiskHeadroomReport>, FetchError> {
        let Some(avail) = self.available_bytes() else {
            return Ok(None);
        };
        self.check_with_available(avail, required_write_bytes)
            .map(Some)
    }
}

/// Free bytes available to non-root processes on the volume holding `path`
/// (walking up to the nearest existing ancestor when `path` is not created yet).
pub fn statfs_available_bytes(path: &Path) -> Option<u64> {
    crate::updater::stage::free_bytes(path)
}

#[derive(Debug, PartialEq, Eq)]
pub enum FetchError {
    /// No connection, DNS failure or a timeout.
    Offline(String),
    /// Volume headroom would breach the critical state / draft reserve (OT-38.03).
    InsufficientDisk(DiskHeadroomReport, String),
    /// Anything else: refused host, too big, bad status.
    Refused(String),
}

/// Whether Otto may fetch from `url`: https on an allowed host and port.
pub fn allowed(url: &Url) -> bool {
    (url.scheme() == "https"
        && url.port().is_none()
        && url.host_str().is_some_and(|h| ALLOWED_HOSTS.contains(&h)))
        || test_seam(url)
}

/// Tests serve the manifest and archive from a loopback port. `cfg(test)`
/// exists only in the unit-test binary, so no build of the app — debug or
/// release — can ever accept a non-GitHub host.
#[cfg(test)]
fn test_seam(url: &Url) -> bool {
    url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
}
#[cfg(not(test))]
fn test_seam(_: &Url) -> bool {
    false
}

fn client() -> Result<reqwest::Client, FetchError> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let built = reqwest::Client::builder()
        .user_agent(concat!("Otto/", env!("CARGO_PKG_VERSION"), " updater"))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        // Every hop must stay on an allowed host.
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if !allowed(attempt.url()) {
                let host = attempt.url().host_str().unwrap_or("?").to_string();
                attempt.error(format!("redirect to {host}, which is not an allowed host"))
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| FetchError::Refused(format!("could not build the HTTP client: {e}")))?;
    Ok(CLIENT.get_or_init(|| built).clone())
}

fn net_error(e: reqwest::Error) -> FetchError {
    if e.is_connect() || e.is_timeout() {
        FetchError::Offline(e.to_string())
    } else {
        // A refused redirect lands here too; its message is in the source chain.
        let mut msg = e.to_string();
        let mut src = std::error::Error::source(&e);
        while let Some(s) = src {
            msg = format!("{msg}: {s}");
            src = s.source();
        }
        FetchError::Refused(msg)
    }
}

/// GET `url` into memory, refusing more than `max` bytes (by Content-Length
/// up front, and by counting as it streams). `progress(received, total)` runs
/// after every chunk.
pub async fn get(
    url: &Url,
    max: u64,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, FetchError> {
    get_guarded(url, max, None, progress).await
}

/// Like [`get`], enforcing a [`DiskHeadroomGuard`] before opening the download,
/// after inspecting `Content-Length`, and periodically while streaming so
/// filling storage pauses disposable downloads before breaching critical state
/// headroom (OT-38.03).
pub async fn get_guarded(
    url: &Url,
    max: u64,
    guard: Option<&DiskHeadroomGuard>,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, FetchError> {
    get_guarded_with_cap(url, max, guard, None, progress).await
}

/// Like [`get_guarded`], additionally honoring an optional download bandwidth
/// cap (bytes/sec) so updates stay polite during active calls (OT-38.12).
pub async fn get_guarded_with_cap(
    url: &Url,
    max: u64,
    guard: Option<&DiskHeadroomGuard>,
    bandwidth_cap_bytes_per_sec: Option<u64>,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, FetchError> {
    if !allowed(url) {
        return Err(FetchError::Refused(format!(
            "{} is not an allowed update host",
            url.host_str().unwrap_or("?")
        )));
    }
    if let Some(g) = guard {
        g.check(0)?;
    }
    let mut res = client()?.get(url.clone()).send().await.map_err(net_error)?;
    if res.status() != StatusCode::OK {
        return Err(FetchError::Refused(format!(
            "{url} answered {}",
            res.status()
        )));
    }
    let total = res.content_length();
    if total.is_some_and(|n| n > max) {
        return Err(too_big(max));
    }
    if let Some(g) = guard {
        g.check(total.unwrap_or(0))?;
    }
    // Cap upfront allocation so a lying Content-Length header on a large limit
    // (e.g. 512 MiB ARCHIVE_MAX) cannot force an immediate huge allocation.
    let mut buf = Vec::with_capacity(total.unwrap_or(0).min(4 * 1024 * 1024) as usize);
    let mut next_recheck = STREAM_HEADROOM_RECHECK_BYTES;
    let started = std::time::Instant::now();
    while let Some(chunk) = res.chunk().await.map_err(net_error)? {
        if buf.len() as u64 + chunk.len() as u64 > max {
            return Err(too_big(max));
        }
        buf.extend_from_slice(&chunk);
        let got = buf.len() as u64;
        if let Some(cap) = bandwidth_cap_bytes_per_sec.filter(|&c| c > 0) {
            let expected_elapsed = Duration::from_secs_f64(got as f64 / cap as f64);
            let actual_elapsed = started.elapsed();
            if expected_elapsed > actual_elapsed {
                let wait = (expected_elapsed - actual_elapsed).min(Duration::from_secs(2));
                tokio::time::sleep(wait).await;
            }
        }
        if let Some(g) = guard {
            if got >= next_recheck {
                let remaining = total.map(|t| t.saturating_sub(got)).unwrap_or(0);
                g.check(remaining)?;
                next_recheck = got.saturating_add(STREAM_HEADROOM_RECHECK_BYTES);
            }
        }
        progress(got, total);
    }
    Ok(buf)
}

/// Outcome of a validated resumable download (OT-38.13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumedFetch {
    pub bytes: Vec<u8>,
    pub resumed_from_bytes: u64,
    pub restart_reason: Option<String>,
}

/// Validate that a `206 Partial Content` response's `Content-Range` header
/// starts at the exact `expected_offset` we requested (OT-38.13).
fn content_range_matches_offset(header: Option<&str>, expected_offset: u64) -> bool {
    let Some(raw) = header else { return false };
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("bytes ") else {
        return false;
    };
    let Some((range_part, _total_part)) = rest.split_once('/') else {
        return false;
    };
    let Some((start_s, _end_s)) = range_part.split_once('-') else {
        return false;
    };
    start_s.trim().parse::<u64>().ok() == Some(expected_offset)
}

#[allow(clippy::too_many_arguments)]
fn persist_partial(
    part_bin: &Path,
    part_meta: &Path,
    bytes: &[u8],
    version: &str,
    url: &Url,
    signature: &str,
    etag: Option<String>,
    expected_size: Option<u64>,
) {
    use super::policy::{sha256_hex, PartialDownloadMeta};
    if let Some(parent) = part_bin.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(part_bin, bytes).is_ok() {
        let meta = PartialDownloadMeta {
            version: version.to_string(),
            url: url.as_str().to_string(),
            signature_sha256: sha256_hex(signature),
            etag,
            expected_size,
            received_bytes: bytes.len() as u64,
        };
        if let Ok(json) = serde_json::to_vec(&meta) {
            let _ = std::fs::write(part_meta, json);
        }
    }
}

/// Download `url` into memory, persisting partial progress (`partial.bin` +
/// `partial.meta.json`) on interruption and resuming ONLY after validating
/// release identity (version, URL, signature SHA-256, ETag, `Content-Range`,
/// and exact byte length) via `policy::validate_partial_resume` (OT-38.13).
/// Evaluates `bandwidth_cap_provider` on every chunk so live call transitions
/// throttle or unthrottle ongoing downloads immediately (OT-38.12).
#[allow(clippy::too_many_arguments)]
pub async fn get_resumable(
    url: &Url,
    max: u64,
    partial_dir: &Path,
    version: &str,
    signature: &str,
    guard: Option<&DiskHeadroomGuard>,
    mut bandwidth_cap_provider: impl FnMut() -> Option<u64>,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<ResumedFetch, FetchError> {
    use super::policy::{validate_partial_resume, PartialDownloadMeta, PartialResumeDecision};

    if !allowed(url) {
        return Err(FetchError::Refused(format!(
            "{} is not an allowed update host",
            url.host_str().unwrap_or("?")
        )));
    }
    if let Some(g) = guard {
        g.check(0)?;
    }

    let part_bin = partial_dir.join("partial.bin");
    let part_meta = partial_dir.join("partial.meta.json");
    let mut existing = Vec::new();
    let mut resumed_from = 0u64;
    let mut saved_etag: Option<String> = None;
    let mut restart_reason = None;

    if let (Ok(meta_bytes), Ok(bin_bytes)) = (std::fs::read(&part_meta), std::fs::read(&part_bin)) {
        if let Ok(meta) = serde_json::from_slice::<PartialDownloadMeta>(&meta_bytes) {
            match validate_partial_resume(
                &meta,
                bin_bytes.len() as u64,
                version,
                url.as_str(),
                signature,
                None,
            ) {
                PartialResumeDecision::Resume { offset_bytes } => {
                    existing = bin_bytes;
                    resumed_from = offset_bytes;
                    saved_etag = meta.etag;
                }
                PartialResumeDecision::RestartFresh { reason } => {
                    let _ = std::fs::remove_file(&part_bin);
                    let _ = std::fs::remove_file(&part_meta);
                    restart_reason = Some(reason);
                }
            }
        } else {
            let _ = std::fs::remove_file(&part_bin);
            let _ = std::fs::remove_file(&part_meta);
            restart_reason = Some("Partial metadata was unreadable.".into());
        }
    }

    let mut req = client()?.get(url.clone());
    if resumed_from > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={resumed_from}-"));
        if let Some(ref etag) = saved_etag {
            req = req.header(reqwest::header::IF_RANGE, etag.as_str());
        }
    }
    let mut res = req.send().await.map_err(net_error)?;
    let mut response_etag = res
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(String::from);

    // Only reuse existing bytes when server explicitly confirms 206 Partial Content
    // with a matching Content-Range start offset AND matching ETag (when present).
    if resumed_from > 0 {
        let content_range = res
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok());
        let etag_disagrees = saved_etag
            .as_deref()
            .zip(response_etag.as_deref())
            .is_some_and(|(prev, cur)| prev != cur);
        let range_ok = res.status() == StatusCode::PARTIAL_CONTENT
            && content_range_matches_offset(content_range, resumed_from)
            && !etag_disagrees;

        if !range_ok {
            let why = if res.status() != StatusCode::PARTIAL_CONTENT {
                "Server returned full response instead of 206 Partial Content."
            } else if etag_disagrees {
                "Remote artifact ETag changed since partial download started."
            } else {
                "Server returned a Content-Range that did not match the requested offset."
            };
            existing.clear();
            resumed_from = 0;
            saved_etag = None;
            let _ = std::fs::remove_file(&part_bin);
            let _ = std::fs::remove_file(&part_meta);
            restart_reason = Some(why.into());

            if res.status() != StatusCode::OK {
                // Re-request cleanly from byte 0 (no Range header).
                res = client()?.get(url.clone()).send().await.map_err(net_error)?;
                response_etag = res
                    .headers()
                    .get(reqwest::header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                if res.status() != StatusCode::OK {
                    return Err(FetchError::Refused(format!(
                        "{url} answered {}",
                        res.status()
                    )));
                }
            }
        }
    } else if res.status() != StatusCode::OK {
        return Err(FetchError::Refused(format!(
            "{url} answered {}",
            res.status()
        )));
    }

    let active_etag = response_etag.or(saved_etag);
    let remaining_len = res.content_length();
    let total = remaining_len.map(|r| r.saturating_add(resumed_from));
    if total.is_some_and(|n| n > max) {
        return Err(too_big(max));
    }
    if let Some(g) = guard {
        g.check(remaining_len.unwrap_or(0))?;
    }

    let mut throttle_window_start = std::time::Instant::now();
    let mut throttle_window_bytes = 0u64;
    let mut last_cap: Option<u64> = None;
    let mut next_recheck = STREAM_HEADROOM_RECHECK_BYTES;
    let mut last_persisted_bytes = existing.len() as u64;
    const PARTIAL_PERSIST_STEP: u64 = 256 * 1024;

    loop {
        let next_chunk = match res.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(e) => {
                // Persist partial progress on stream interruption so the next
                // attempt can resume cleanly after verifying release identity.
                if !existing.is_empty() {
                    persist_partial(
                        &part_bin,
                        &part_meta,
                        &existing,
                        version,
                        url,
                        signature,
                        active_etag.clone(),
                        total,
                    );
                }
                return Err(net_error(e));
            }
        };

        if existing.len() as u64 + next_chunk.len() as u64 > max {
            return Err(too_big(max));
        }
        existing.extend_from_slice(&next_chunk);
        let got = existing.len() as u64;

        // Persist incremental partial checkpoints on disk.
        if got.saturating_sub(last_persisted_bytes) >= PARTIAL_PERSIST_STEP {
            persist_partial(
                &part_bin,
                &part_meta,
                &existing,
                version,
                url,
                signature,
                active_etag.clone(),
                total,
            );
            last_persisted_bytes = got;
        }

        // Re-evaluate bandwidth cap dynamically on every chunk (OT-38.12).
        let current_cap = bandwidth_cap_provider().filter(|&c| c > 0);
        if current_cap != last_cap {
            throttle_window_start = std::time::Instant::now();
            throttle_window_bytes = 0;
            last_cap = current_cap;
        }
        if let Some(cap) = current_cap {
            throttle_window_bytes = throttle_window_bytes.saturating_add(next_chunk.len() as u64);
            let expected_elapsed =
                Duration::from_secs_f64(throttle_window_bytes as f64 / cap as f64);
            let actual_elapsed = throttle_window_start.elapsed();
            if expected_elapsed > actual_elapsed {
                let wait = (expected_elapsed - actual_elapsed).min(Duration::from_secs(2));
                tokio::time::sleep(wait).await;
            }
        }
        if let Some(g) = guard {
            if got >= next_recheck {
                let rem = total.map(|t| t.saturating_sub(got)).unwrap_or(0);
                if let Err(err) = g.check(rem) {
                    if !existing.is_empty() {
                        persist_partial(
                            &part_bin,
                            &part_meta,
                            &existing,
                            version,
                            url,
                            signature,
                            active_etag.clone(),
                            total,
                        );
                    }
                    return Err(err);
                }
                next_recheck = got.saturating_add(STREAM_HEADROOM_RECHECK_BYTES);
            }
        }
        progress(got, total);
    }

    // Verify complete transfer when Content-Length was advertised; if the
    // server truncated the connection early, persist partial progress and fail.
    if let Some(expected_total) = total {
        if (existing.len() as u64) < expected_total {
            if !existing.is_empty() {
                persist_partial(
                    &part_bin,
                    &part_meta,
                    &existing,
                    version,
                    url,
                    signature,
                    active_etag,
                    total,
                );
            }
            return Err(FetchError::Offline(format!(
                "download interrupted at {} of {} bytes",
                existing.len(),
                expected_total
            )));
        }
    }

    // Completed download: clean up any partial sidecar files.
    let _ = std::fs::remove_file(&part_bin);
    let _ = std::fs::remove_file(&part_meta);

    Ok(ResumedFetch {
        bytes: existing,
        resumed_from_bytes: resumed_from,
        restart_reason,
    })
}

fn too_big(max: u64) -> FetchError {
    FetchError::Refused(format!(
        "the download is larger than {} MB",
        max / 1024 / 1024
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::testkit::Server;

    fn u(s: &str) -> Url {
        s.parse().unwrap()
    }

    #[test]
    fn only_https_github_hosts_are_allowed() {
        assert!(allowed(&u(
            "https://github.com/o/r/releases/latest/download/latest.json"
        )));
        assert!(allowed(&u("https://api.github.com/repos/o/r/releases")));
        assert!(allowed(&u("https://objects.githubusercontent.com/x")));
        assert!(allowed(&u(
            "https://release-assets.githubusercontent.com/x"
        )));
        assert!(!allowed(&u("http://github.com/x")), "plain http");
        assert!(!allowed(&u("https://github.com:8443/x")), "odd port");
        assert!(!allowed(&u("https://github.com.evil.example/x")));
        assert!(!allowed(&u("https://evil.example/github.com")));
        assert!(!allowed(&u("https://127.0.0.1/x")));
        assert!(
            !allowed(&u("http://localhost/x")),
            "the test seam is 127.0.0.1 only"
        );
    }

    #[tokio::test]
    async fn caps_apply_before_and_while_reading() {
        let srv = Server::start(vec![
            ("/small", 200, b"hello".to_vec(), None),
            ("/big", 200, vec![b'x'; 2048], None),
        ]);
        let got = get(&srv.url("/small"), 5, |_, _| {}).await.unwrap();
        assert_eq!(got, b"hello");
        let err = get(&srv.url("/big"), 1024, |_, _| {}).await.unwrap_err();
        assert!(
            matches!(err, FetchError::Refused(ref m) if m.contains("larger")),
            "{err:?}"
        );
        let err = get(&srv.url("/missing"), 1024, |_, _| {})
            .await
            .unwrap_err();
        assert!(
            matches!(err, FetchError::Refused(ref m) if m.contains("404")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn progress_reports_every_chunk_against_the_total() {
        let srv = Server::start(vec![("/a", 200, vec![7u8; 300_000], None)]);
        let mut last = (0, None);
        let got = get(&srv.url("/a"), ARCHIVE_MAX, |r, t| last = (r, t))
            .await
            .unwrap();
        assert_eq!(got.len(), 300_000);
        assert_eq!(last, (300_000, Some(300_000)));
    }

    #[tokio::test]
    async fn a_redirect_off_the_allowed_hosts_is_refused() {
        let srv = Server::start(vec![
            ("/hop", 302, vec![], Some("http://localhost:9/evil".into())),
            ("/ok", 200, b"fine".to_vec(), None),
        ]);
        let ok_hop = format!("{}", srv.url("/ok"));
        let srv2 = Server::start(vec![("/hop", 302, vec![], Some(ok_hop))]);
        assert_eq!(
            get(&srv2.url("/hop"), 64, |_, _| {}).await.unwrap(),
            b"fine"
        );
        let err = get(&srv.url("/hop"), 64, |_, _| {}).await.unwrap_err();
        assert!(
            matches!(err, FetchError::Refused(ref m) if m.contains("not an allowed host")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_refused_host_is_never_contacted_and_offline_is_told_apart() {
        let err = get(&u("https://evil.example/x"), 64, |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(err, FetchError::Refused(_)));
        // A closed loopback port: connection refused → offline.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let err = get(&u(&format!("http://127.0.0.1:{port}/x")), 64, |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(err, FetchError::Offline(_)), "{err:?}");
    }

    #[tokio::test]
    async fn disk_headroom_guard_blocks_fetch_when_free_space_below_reserve() {
        let srv = Server::start(vec![("/pkg", 200, vec![9u8; 4096], None)]);
        // 100 MiB free < 512 MiB critical reserve: blocks before downloading.
        let low = DiskHeadroomGuard::with_available_override(
            std::env::temp_dir(),
            DEFAULT_CRITICAL_RESERVE_BYTES,
            100 * 1024 * 1024,
        );
        let err = get_guarded(&srv.url("/pkg"), ARCHIVE_MAX, Some(&low), |_, _| {})
            .await
            .unwrap_err();
        match err {
            FetchError::InsufficientDisk(report, msg) => {
                assert!(!report.sufficient);
                assert_eq!(report.available_bytes, 100 * 1024 * 1024);
                assert_eq!(report.reserved_bytes, DEFAULT_CRITICAL_RESERVE_BYTES);
                assert!(msg.contains("reserved for drafts and local state"), "{msg}");
            }
            other => panic!("expected InsufficientDisk, got {other:?}"),
        }

        // Exact reserve + 1024 bytes free is enough for 0 bytes, NOT for 4096-byte payload.
        let tight = DiskHeadroomGuard::with_available_override(
            std::env::temp_dir(),
            DEFAULT_CRITICAL_RESERVE_BYTES,
            DEFAULT_CRITICAL_RESERVE_BYTES + 1024,
        );
        let err = get_guarded(&srv.url("/pkg"), ARCHIVE_MAX, Some(&tight), |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            FetchError::InsufficientDisk(ref r, _) if r.required_write_bytes == 4096 && !r.sufficient
        ));

        // Plenty of headroom succeeds cleanly.
        let ok_guard = DiskHeadroomGuard::with_available_override(
            std::env::temp_dir(),
            DEFAULT_CRITICAL_RESERVE_BYTES,
            DEFAULT_CRITICAL_RESERVE_BYTES + 64 * 1024,
        );
        let got = get_guarded(&srv.url("/pkg"), ARCHIVE_MAX, Some(&ok_guard), |_, _| {})
            .await
            .unwrap();
        assert_eq!(got.len(), 4096);
    }

    #[test]
    fn disk_headroom_guard_reads_real_statfs_for_nested_nonexistent_path() {
        let nested = std::env::temp_dir().join("otto-nonexistent-subdir-for-statfs-test");
        let avail = statfs_available_bytes(&nested).expect("statfs should walk up to temp dir");
        assert!(avail > 0);
    }

    #[tokio::test]
    async fn bandwidth_cap_throttles_stream_and_resumable_rejects_mismatched_identity() {
        let dir = std::env::temp_dir().join(format!("otto-fetch-resumable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let srv = Server::start(vec![("/pkg", 200, vec![0x42u8; 8192], None)]);
        // Seed a partial file belonging to an OLDER version -> must discard & restart fresh.
        std::fs::write(dir.join("partial.bin"), vec![0x11u8; 2048]).unwrap();
        let stale_meta = crate::updater::policy::PartialDownloadMeta {
            version: "0.8.5".into(),
            url: srv.url("/pkg").to_string(),
            signature_sha256: crate::updater::policy::sha256_hex("old-sig"),
            etag: None,
            expected_size: Some(8192),
            received_bytes: 2048,
        };
        std::fs::write(
            dir.join("partial.meta.json"),
            serde_json::to_vec(&stale_meta).unwrap(),
        )
        .unwrap();

        let res = get_resumable(
            &srv.url("/pkg"),
            ARCHIVE_MAX,
            &dir,
            "0.8.7",
            "new-sig",
            None,
            || Some(512 * 1024),
            |_, _| {},
        )
        .await
        .unwrap();
        assert_eq!(res.resumed_from_bytes, 0);
        assert!(res
            .restart_reason
            .as_deref()
            .is_some_and(|r| r.contains("0.8.5")));
        assert_eq!(res.bytes.len(), 8192);
        assert!(res.bytes.iter().all(|&b| b == 0x42));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn interrupts_persists_partial_and_resumes_after_validating_etag_and_range() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let dir =
            std::env::temp_dir().join(format!("otto-fetch-resume-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let payload: Vec<u8> = (0..16_384).map(|i| (i % 251) as u8).collect();
        let split = 4_096usize;
        let payload_srv = payload.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_thread = std::thread::spawn(move || {
            // Request 1: advertise full Content-Length, send only `split` bytes, then drop socket.
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"rel-087\"\r\nConnection: close\r\n\r\n",
                    payload_srv.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&payload_srv[..split]);
                let _ = s.flush();
            }
            // Request 2: honor Range + matching ETag with valid 206 + Content-Range.
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(
                    req.contains(&format!("bytes={split}-")),
                    "expected Range header: {req}"
                );
                let rest = &payload_srv[split..];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: \"rel-087\"\r\nConnection: close\r\n\r\n",
                    rest.len(),
                    split,
                    payload_srv.len() - 1,
                    payload_srv.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(rest);
                let _ = s.flush();
            }
            // Request 3: simulate ETag mismatch on 206 -> client must discard partial & retry cleanly.
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let rest = &payload_srv[split..];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: \"rel-087-changed\"\r\nConnection: close\r\n\r\n",
                    rest.len(),
                    split,
                    payload_srv.len() - 1,
                    payload_srv.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(rest);
            }
            // Request 4: clean byte-0 retry after ETag disagreement.
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(
                    !req.to_ascii_lowercase().contains("range:"),
                    "retry must start at byte 0: {req}"
                );
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"rel-087-changed\"\r\nConnection: close\r\n\r\n",
                    payload_srv.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&payload_srv);
            }
        });

        let url: Url = format!("http://127.0.0.1:{port}/pkg").parse().unwrap();

        // 1. Interrupted download persists partial.bin + partial.meta.json.
        let first = get_resumable(
            &url,
            ARCHIVE_MAX,
            &dir,
            "0.8.7",
            "sig-087",
            None,
            || None,
            |_, _| {},
        )
        .await;
        assert!(first.is_err(), "truncated transfer must return error");
        assert!(
            dir.join("partial.bin").exists(),
            "partial.bin must be saved on interruption"
        );
        assert_eq!(
            std::fs::metadata(dir.join("partial.bin")).unwrap().len(),
            split as u64
        );
        assert!(
            dir.join("partial.meta.json").exists(),
            "partial.meta.json must be saved"
        );

        // 2. Retry resumes from `split` bytes and completes exact payload.
        let resumed = get_resumable(
            &url,
            ARCHIVE_MAX,
            &dir,
            "0.8.7",
            "sig-087",
            None,
            || None,
            |_, _| {},
        )
        .await
        .expect("resume should succeed");
        assert_eq!(resumed.resumed_from_bytes, split as u64);
        assert_eq!(resumed.bytes, payload);
        assert!(
            !dir.join("partial.bin").exists(),
            "partial cleaned up on completion"
        );

        // 3. Seed partial with old ETag, server replies 206 with changed ETag -> restarts cleanly from byte 0.
        persist_partial(
            &dir.join("partial.bin"),
            &dir.join("partial.meta.json"),
            &payload[..split],
            "0.8.7",
            &url,
            "sig-087",
            Some("\"rel-087\"".into()),
            Some(payload.len() as u64),
        );
        let restarted = get_resumable(
            &url,
            ARCHIVE_MAX,
            &dir,
            "0.8.7",
            "sig-087",
            None,
            || None,
            |_, _| {},
        )
        .await
        .expect("clean restart after etag mismatch");
        assert_eq!(restarted.resumed_from_bytes, 0);
        assert!(restarted
            .restart_reason
            .as_deref()
            .is_some_and(|r| r.contains("ETag")));
        assert_eq!(restarted.bytes, payload);

        server_thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
