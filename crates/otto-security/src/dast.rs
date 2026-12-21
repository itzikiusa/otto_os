use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::{Error, Result};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use crate::download::io_error;
use crate::engine::{fresh, read_json, write_json, Engine};
use crate::governor::{self, cancelled, NetworkScope};
use crate::passive::{self, Target};
use crate::report::{
    extract_cve_ids, extract_cwe_ids, sanitize_references, text, MAX_FINDINGS, MAX_REFERENCES,
};
use crate::{Check, EngineRun, Finding, ScanMetrics, ScanMode, ScanSettings, Severity};

const TEMPLATES_REFRESH_HOURS: i64 = 24;
pub(crate) const RATE_LIMIT_PER_SEC: u32 = 20;
const REQUEST_TIMEOUT_SECS: u32 = 5;
const MAX_HOST_ERRORS: u32 = 30;
pub(crate) const EXCLUDED_TAGS: &str = "dos,fuzz,fuzzing,intrusive,bruteforce,brute-force";
pub(crate) const SAFE_SEVERITIES: &str = "low,medium,high,critical";
pub(crate) const DEV_TEMPLATE_SUBDIRS: &[&str] = &[
    "http/exposures/configs",
    "http/exposures/files",
    "http/exposures/apis",
    "http/exposures/logs",
];
const SECRET_TEMPLATE_HINTS: &[&str] = &[
    "secret",
    "token",
    "credential",
    "password",
    "api-key",
    "apikey",
    "private-key",
    "access-key",
    "aws-key",
    "env-file",
    "dotenv",
    "key-exposure",
    "leak",
];

/// A Security Review run (D9): the target's pace and, when it has a profile,
/// its credential header. The value goes into a 0600 `-secret-file` in the
/// scratch dir (removed with it), never into argv.
pub(crate) struct Review {
    pub auth: Option<(String, String)>,
    pub rate: u32,
    /// The target's `max_concurrency`: caps Nuclei's `-concurrency`.
    pub concurrency: u32,
}

#[derive(Serialize, Deserialize)]
struct TemplatesState {
    checked_at: String,
}

pub(crate) async fn run<V, Fut>(
    engine: &Engine,
    target: &Target,
    root: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    run_with_routes(
        engine,
        target,
        root,
        &[],
        settings,
        cancel,
        verify_before_spawn,
    )
    .await
}

pub(crate) async fn run_with_routes<V, Fut>(
    engine: &Engine,
    target: &Target,
    root: &Path,
    extra_paths: &[String],
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    run_with_resolver_and_routes(
        engine,
        target,
        root,
        extra_paths,
        settings,
        cancel,
        verify_before_spawn,
        |raw, allow_local| async move { otto_netguard::resolve_checked_for(&raw, allow_local).await },
        None,
    )
    .await
}

/// [`run_with_routes`] for a Security Review target, authenticated through a
/// secret file and paced at the target's rate.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_review<V, Fut>(
    engine: &Engine,
    target: &Target,
    root: &Path,
    extra_paths: &[String],
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
    review: &Review,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    run_with_resolver_and_routes(
        engine,
        target,
        root,
        extra_paths,
        settings,
        cancel,
        verify_before_spawn,
        |raw, allow_local| async move { otto_netguard::resolve_checked_for(&raw, allow_local).await },
        Some(review),
    )
    .await
}

#[cfg(all(test, target_os = "macos"))]
async fn run_with_resolver<V, Fut, R, RFut>(
    engine: &Engine,
    target: &Target,
    root: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
    resolve: R,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
    R: Fn(String, bool) -> RFut,
    RFut: Future<Output = std::result::Result<(String, Vec<SocketAddr>), String>>,
{
    run_with_resolver_and_routes(
        engine,
        target,
        root,
        &[],
        settings,
        cancel,
        verify_before_spawn,
        resolve,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_with_resolver_and_routes<V, Fut, R, RFut>(
    engine: &Engine,
    target: &Target,
    root: &Path,
    extra_paths: &[String],
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
    resolve: R,
    review: Option<&Review>,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
    R: Fn(String, bool) -> RFut,
    RFut: Future<Output = std::result::Result<(String, Vec<SocketAddr>), String>>,
{
    if !cfg!(target_os = "macos") {
        return Err(Error::Invalid(
            "Active DAST scans require macOS Seatbelt.".into(),
        ));
    }
    let (url, public) = passive::parse_url(&target.url)?;
    if public != target.allow_public {
        return Err(Error::Forbidden("Confirm the audit target again.".into()));
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| Error::Invalid("Enter an HTTP or HTTPS URL.".into()))?;
    // Single guarded DNS resolution: fails fast on blocked/unreachable targets
    // before initializing Nuclei, and pins the exact vetted addresses for the
    // probe-boundary consent gate and PinnedTargetProxy.
    let (host, addrs) = resolve(url.as_str().to_string(), !public)
        .await
        .map_err(Error::Forbidden)?;

    let timeout = Duration::from_secs(u64::from(settings.timeout_secs));
    let (version, program) = engine.prepare_binary(timeout, cancel).await?;
    let templates = refresh_templates(engine, &program, settings, cancel).await?;
    let templates = tokio::fs::canonicalize(&templates)
        .await
        .map_err(io_error)?;
    let template_dirs = allowlisted_template_dirs(&templates).await?;

    let scratch = tempfile::tempdir_in(engine.dir()).map_err(io_error)?;
    let output = tokio::fs::canonicalize(scratch.path())
        .await
        .map_err(io_error)?;

    // Single probe-boundary consent gate: re-verify that human consent for this
    // exact target and its live run configuration still holds AFTER binary,
    // template, DNS, and scratch preparation, immediately before opening the
    // proxy and spawning Nuclei. It sees the exact addresses the proxy dials.
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    verify_before_spawn(addrs.clone()).await?;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let secret_file = match review.and_then(|r| r.auth.as_ref()) {
        Some((name, value)) => Some(write_secret_file(&output, &host, port, name, value).await?),
        None => None,
    };
    let proxy = PinnedTargetProxy::start(host, port, addrs, cancel.child_token()).await?;
    let targets_file = if !extra_paths.is_empty() {
        let origin = format!(
            "{}://{}{}",
            url.scheme(),
            url.host_str().unwrap_or_default(),
            url.port().map(|p| format!(":{p}")).unwrap_or_default()
        );
        let mut urls = vec![url.to_string()];
        for path in extra_paths.iter().take(20) {
            if let Ok(full) = Url::parse(&format!("{origin}{path}")) {
                let s = full.to_string();
                if !urls.iter().any(|existing| existing == &s) {
                    urls.push(s);
                }
            }
        }
        if urls.len() > 1 {
            let list_path = output.join("targets.txt");
            tokio::fs::write(&list_path, urls.join("\n"))
                .await
                .map_err(io_error)?;
            Some(list_path)
        } else {
            None
        }
    } else {
        None
    };
    let args = nuclei_args_with_list(
        &url,
        targets_file.as_deref(),
        &template_dirs,
        proxy.port(),
        settings,
        review.map_or((RATE_LIMIT_PER_SEC, u32::MAX), |r| (r.rate, r.concurrency)),
        secret_file.as_deref(),
    );

    let findings = Arc::new(Mutex::new(Vec::new()));
    let sink = findings.clone();
    let root_str = root.to_string_lossy().into_owned();
    let fallback_url = url.clone();
    let run_result = governor::run_with_network_lines(
        &program,
        &args,
        root,
        &templates,
        &output,
        settings,
        NetworkScope::LoopbackPort(proxy.port()),
        cancel,
        move |line| {
            let mut guard = sink
                .lock()
                .map_err(|_| Error::Internal("security DAST report lock poisoned".into()))?;
            parse_jsonl_line(line, &fallback_url, &root_str, &mut guard)
        },
    )
    .await;
    drop(proxy);
    let metrics = run_result?;

    let mut findings = Arc::try_unwrap(findings)
        .map_err(|_| Error::Internal("security DAST report sink still held".into()))?
        .into_inner()
        .map_err(|_| Error::Internal("security DAST report lock poisoned".into()))?;
    findings.sort_unstable_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });
    findings.dedup_by(|a, b| a.fingerprint == b.fingerprint);
    Ok((
        EngineRun {
            name: "nuclei".into(),
            version,
            metrics,
            mode: ScanMode::Full,
            provenance: None,
        },
        findings,
    ))
}

async fn refresh_templates(
    engine: &Engine,
    program: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let templates_dir = engine.dir().join("templates");
    let marker_path = engine.dir().join("templates.json");
    let existing: Option<TemplatesState> = read_json(&marker_path).await;
    let had_templates = has_templates(&templates_dir).await;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    if had_templates
        && existing
            .as_ref()
            .is_some_and(|state| fresh(&state.checked_at, TEMPLATES_REFRESH_HOURS))
    {
        return Ok(templates_dir);
    }
    tokio::fs::create_dir_all(&templates_dir)
        .await
        .map_err(io_error)?;
    let templates_canonical = tokio::fs::canonicalize(&templates_dir)
        .await
        .map_err(io_error)?;
    let scratch = tempfile::tempdir_in(engine.dir()).map_err(io_error)?;
    let output = tokio::fs::canonicalize(scratch.path())
        .await
        .map_err(io_error)?;
    let args = vec![
        "-ut".into(),
        "-ud".into(),
        templates_canonical.to_string_lossy().into_owned(),
        "-nc".into(),
        "-silent".into(),
    ];
    let update_settings = ScanSettings {
        parallelism: 1,
        memory_mib: settings.memory_mib.max(512),
        timeout_secs: settings.timeout_secs.max(120),
        ..settings.clone()
    };
    let update = governor::run_with_network(
        program,
        &args,
        engine.dir(),
        &templates_canonical,
        &output,
        &update_settings,
        NetworkScope::TemplateUpdate,
        cancel,
    )
    .await;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let populated = has_templates(&templates_canonical).await;
    match update {
        Ok(_metrics) if populated => {
            write_json(
                &marker_path,
                &TemplatesState {
                    checked_at: crate::store::now(),
                },
            )
            .await?;
            Ok(templates_canonical)
        }
        Err(error) if had_templates => {
            tracing::warn!(%error, "Nuclei template refresh failed; keeping cached templates");
            write_json(
                &marker_path,
                &TemplatesState {
                    checked_at: crate::store::now(),
                },
            )
            .await?;
            Ok(templates_canonical)
        }
        Ok(_) => Err(Error::Upstream(
            "Nuclei template update produced no templates.".into(),
        )),
        Err(error) => {
            tracing::warn!(%error, "Nuclei template download failed");
            Err(Error::Upstream(
                "Could not download Nuclei templates into Otto's engine directory.".into(),
            ))
        }
    }
}

async fn has_templates(dir: &Path) -> bool {
    allowlisted_template_dirs(dir).await.is_ok()
}

async fn dir_has_yaml(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(mut entries) = tokio::fs::read_dir(&current).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let Ok(file_type) = entry.file_type().await else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file()
                && matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some(ext) if ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                )
            {
                return true;
            }
        }
    }
    false
}

/// Validates that the cached Nuclei template tree contains every approved
/// dev-safe exposure directory with at least one YAML template. Never falls
/// back to the root template directory (prevents partial installs from
/// widening the scan scope).
async fn allowlisted_template_dirs(templates: &Path) -> Result<Vec<PathBuf>> {
    let mut selected_dirs = Vec::with_capacity(DEV_TEMPLATE_SUBDIRS.len());
    for subdir in DEV_TEMPLATE_SUBDIRS {
        let candidate = templates.join(subdir);
        if !tokio::fs::metadata(&candidate)
            .await
            .is_ok_and(|meta| meta.is_dir())
            || !dir_has_yaml(&candidate).await
        {
            return Err(Error::Upstream(
                "Nuclei template cache is missing the approved HTTP exposure templates. Retry the scan to refresh templates.".into(),
            ));
        }
        selected_dirs.push(candidate);
    }
    // Optionally include safe misconfiguration templates when present in cache.
    let misconfig = templates.join("http/misconfiguration");
    if tokio::fs::metadata(&misconfig)
        .await
        .is_ok_and(|meta| meta.is_dir())
        && dir_has_yaml(&misconfig).await
    {
        selected_dirs.push(misconfig);
    }
    Ok(selected_dirs)
}

#[cfg(test)]
fn nuclei_args(
    url: &Url,
    template_dirs: &[PathBuf],
    proxy_port: u16,
    settings: &ScanSettings,
) -> Vec<String> {
    nuclei_args_with_list(
        url,
        None,
        template_dirs,
        proxy_port,
        settings,
        (RATE_LIMIT_PER_SEC, u32::MAX),
        None,
    )
}

/// Nuclei's static header auth for the target host (with and without its
/// port), as a 0600 file. Shape and extension as nuclei v3.11.1 reads them
/// (`pkg/authprovider/authx/file.go`: `.json` → JSON, `static[]` of
/// `Secret { type, domains, headers: [{key, value}] }`, type compared
/// case-insensitively with `Header`).
async fn write_secret_file(
    dir: &Path,
    host: &str,
    port: u16,
    header: &str,
    value: &str,
) -> Result<PathBuf> {
    let doc = serde_json::json!({"static": [{
        "type": "header",
        "domains": [host, format!("{host}:{port}")],
        "headers": [{"key": header, "value": value}],
    }]});
    let path = dir.join("secrets.json");
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .await
        .map_err(io_error)?;
    file.write_all(doc.to_string().as_bytes())
        .await
        .map_err(io_error)?;
    // The caller can reopen this path immediately. Await Tokio's pending write.
    file.flush().await.map_err(io_error)?;
    Ok(path)
}

fn nuclei_args_with_list(
    url: &Url,
    targets_file: Option<&Path>,
    template_dirs: &[PathBuf],
    proxy_port: u16,
    settings: &ScanSettings,
    (rate, max_concurrency): (u32, u32),
    secret_file: Option<&Path>,
) -> Vec<String> {
    let concurrency = (u32::from(settings.parallelism).clamp(1, 2) * 4).min(max_concurrency.max(1));
    let mut args = if let Some(list) = targets_file {
        vec!["-l".into(), list.to_string_lossy().into_owned()]
    } else {
        vec!["-u".into(), url.to_string()]
    };
    for dir in template_dirs {
        args.extend(["-t".into(), dir.to_string_lossy().into_owned()]);
    }
    args.extend([
        "-type".into(),
        "http".into(),
        "-severity".into(),
        SAFE_SEVERITIES.into(),
        "-etags".into(),
        EXCLUDED_TAGS.into(),
        "-no-interactsh".into(),
        "-disable-update-check".into(),
        "-omit-raw".into(),
        "-omit-template".into(),
        "-no-stdin".into(),
        "-no-color".into(),
        "-silent".into(),
        "-jsonl".into(),
        "-rate-limit".into(),
        rate.to_string(),
        "-concurrency".into(),
        concurrency.to_string(),
        "-bulk-size".into(),
        "1".into(),
        "-timeout".into(),
        REQUEST_TIMEOUT_SECS.to_string(),
        "-retries".into(),
        "0".into(),
        "-max-host-error".into(),
        MAX_HOST_ERRORS.to_string(),
        "-proxy".into(),
        format!("http://127.0.0.1:{proxy_port}"),
        "-proxy-internal".into(),
    ]);
    if let Some(file) = secret_file {
        args.extend(["-secret-file".into(), file.to_string_lossy().into_owned()]);
    }
    args
}

/// Ephemeral loopback HTTP/CONNECT proxy that pins every outbound Nuclei
/// connection to the single confirmed `(host, port)` and its `otto-netguard`
/// vetted `SocketAddr` list. Any request for another host or port is refused
/// with 403 Forbidden without ever dialing.
pub(crate) struct PinnedTargetProxy {
    port: u16,
    stop: CancellationToken,
}

impl PinnedTargetProxy {
    pub(crate) async fn start(
        host: String,
        port: u16,
        addrs: Vec<SocketAddr>,
        stop: CancellationToken,
    ) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(io_error)?;
        let listen_port = listener.local_addr().map_err(io_error)?.port();
        let allowed_host = host.to_ascii_lowercase();
        let addrs = std::sync::Arc::new(addrs);
        let loop_stop = stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = loop_stop.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        let allowed_host = allowed_host.clone();
                        let addrs = addrs.clone();
                        let conn_stop = loop_stop.clone();
                        tokio::spawn(async move {
                            let _ = tokio::select! {
                                biased;
                                _ = conn_stop.cancelled() => Ok(()),
                                res = handle_proxy_conn(stream, &allowed_host, port, &addrs) => res,
                            };
                        });
                    }
                }
            }
        });
        Ok(Self {
            port: listen_port,
            stop,
        })
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for PinnedTargetProxy {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn handle_proxy_conn(
    mut client: TcpStream,
    allowed_host: &str,
    allowed_port: u16,
    addrs: &[SocketAddr],
) -> std::io::Result<()> {
    const MAX_HEADER_BYTES: usize = 64 * 1024;
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if buf.len() >= MAX_HEADER_BYTES {
            let _ = client
                .write_all(
                    b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n",
                )
                .await;
            return Ok(());
        }
        let n = tokio::time::timeout(Duration::from_secs(10), client.read(&mut chunk))
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "proxy read timeout")
            })??;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
    };
    let head = std::str::from_utf8(&buf[..header_end]).unwrap_or_default();
    let tail = &buf[header_end + 4..];
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        return reject_proxy(&mut client).await;
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return reject_proxy(&mut client).await;
    };
    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_authority(target) else {
            return reject_proxy(&mut client).await;
        };
        if !host.eq_ignore_ascii_case(allowed_host) || port != allowed_port {
            return reject_proxy(&mut client).await;
        }
        let Some(mut upstream) = dial_pinned(addrs).await else {
            let _ = client
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            return Ok(());
        };
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        if !tail.is_empty() {
            upstream.write_all(tail).await?;
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::io::copy_bidirectional(&mut client, &mut upstream),
        )
        .await;
        return Ok(());
    }

    let Ok(parsed) = Url::parse(target) else {
        return reject_proxy(&mut client).await;
    };
    if parsed.scheme() != "http" {
        return reject_proxy(&mut client).await;
    }
    let bare = parsed
        .host_str()
        .map(|h| h.trim_start_matches('[').trim_end_matches(']'))
        .unwrap_or_default();
    if !bare.eq_ignore_ascii_case(allowed_host)
        || parsed.port_or_known_default() != Some(allowed_port)
    {
        return reject_proxy(&mut client).await;
    }
    let Some(mut upstream) = dial_pinned(addrs).await else {
        let _ = client
            .write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return Ok(());
    };
    let origin_target = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };
    let mut forwarded = format!("{method} {origin_target} {version}\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("proxy-connection:") || lower.starts_with("connection:") {
            continue;
        }
        forwarded.push_str(line);
        forwarded.push_str("\r\n");
    }
    forwarded.push_str("Connection: close\r\n\r\n");
    upstream.write_all(forwarded.as_bytes()).await?;
    if !tail.is_empty() {
        upstream.write_all(tail).await?;
    }
    let (mut cr, mut cw) = client.split();
    let (mut ur, mut uw) = upstream.split();
    let _ = tokio::time::timeout(Duration::from_secs(15), async {
        let upload = async {
            let _ = tokio::io::copy(&mut cr, &mut uw).await;
            let _ = uw.shutdown().await;
        };
        let download = async {
            let _ = tokio::io::copy(&mut ur, &mut cw).await;
            let _ = cw.shutdown().await;
        };
        tokio::pin!(upload);
        tokio::pin!(download);
        tokio::select! {
            biased;
            _ = &mut download => {}
            _ = &mut upload => {
                download.await;
            }
        }
    })
    .await;
    Ok(())
}

async fn reject_proxy(client: &mut TcpStream) -> std::io::Result<()> {
    client
        .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await
}

async fn dial_pinned(addrs: &[SocketAddr]) -> Option<TcpStream> {
    for addr in addrs {
        if let Ok(Ok(stream)) =
            tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await
        {
            return Some(stream);
        }
    }
    None
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_authority(raw: &str) -> Option<(&str, u16)> {
    if let Some(rest) = raw.strip_prefix('[') {
        let (host, port_part) = rest.split_once("]:")?;
        let port = port_part.parse::<u16>().ok()?;
        Some((host, port))
    } else {
        let (host, port_part) = raw.rsplit_once(':')?;
        let port = port_part.parse::<u16>().ok()?;
        Some((host, port))
    }
}

#[derive(Deserialize)]
struct NucleiEvent {
    #[serde(rename = "template-id", default)]
    template_id: String,
    #[serde(rename = "matcher-name", default)]
    matcher_name: String,
    #[serde(rename = "matched-at", default)]
    matched_at: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    info: NucleiInfo,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NucleiClassification {
    #[serde(rename = "cve-id", default)]
    cve_id: serde_json::Value,
    #[serde(rename = "cwe-id", default)]
    cwe_id: serde_json::Value,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NucleiInfo {
    name: String,
    severity: String,
    description: String,
    remediation: String,
    #[serde(default)]
    tags: TagsField,
    #[serde(default)]
    classification: NucleiClassification,
    #[serde(default)]
    reference: serde_json::Value,
}

fn json_string_values(value: &serde_json::Value) -> Vec<&str> {
    match value {
        serde_json::Value::String(s) => vec![s.as_str()],
        serde_json::Value::Array(items) => items.iter().filter_map(|v| v.as_str()).collect(),
        _ => Vec::new(),
    }
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum TagsField {
    #[default]
    None,
    List(Vec<String>),
    Csv(String),
}

impl TagsField {
    fn as_list(&self) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            Self::List(items) => items.clone(),
            Self::Csv(raw) => raw
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse_jsonl(data: &[u8], fallback_url: &Url, root: &Path) -> Result<Vec<Finding>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let content = std::str::from_utf8(data)
        .map_err(|_| Error::internal_public("Nuclei returned an unreadable report."))?;
    let root_str = root.to_string_lossy().into_owned();
    let mut findings = Vec::new();
    for line in content.lines() {
        parse_jsonl_line(line, fallback_url, &root_str, &mut findings)?;
    }
    Ok(findings)
}

pub(crate) fn parse_jsonl_line(
    line: &str,
    fallback_url: &Url,
    root_str: &str,
    findings: &mut Vec<Finding>,
) -> Result<()> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let event: NucleiEvent = serde_json::from_str(trimmed)
        .map_err(|_| Error::internal_public("Nuclei returned an unreadable report."))?;
    if event.template_id.trim().is_empty() {
        return Ok(());
    }
    if findings.len() >= MAX_FINDINGS * 5 {
        return Ok(());
    }
    let path = sanitize_matched_url(&event.matched_at, &event.host, fallback_url);
    let rule_raw = if event.matcher_name.trim().is_empty() {
        event.template_id.trim().to_string()
    } else {
        format!("{}:{}", event.template_id.trim(), event.matcher_name.trim())
    };
    let rule = text(&rule_raw, 180);
    let severity = match event.info.severity.trim().to_ascii_lowercase().as_str() {
        "critical" => Severity::Critical,
        "high" => Severity::High,
        "medium" => Severity::Medium,
        "low" => Severity::Low,
        _ => Severity::Unknown,
    };
    let tags = event.info.tags.as_list();
    let secret_like = is_secret_template(&event.template_id, &tags);
    let title_src = if event.info.name.trim().is_empty() {
        rule.clone()
    } else {
        otto_core::redact::redact_text(event.info.name.trim()).value
    };
    let title = text(&title_src, 240);
    let description = if secret_like {
        "Nuclei matched a sensitive exposure or credential template. Matched response content is omitted."
            .into()
    } else if event.info.description.trim().is_empty() {
        title.clone()
    } else {
        text(
            &otto_core::redact::redact_text(event.info.description.trim()).value,
            900,
        )
    };
    let fix = if event.info.remediation.trim().is_empty() {
        if secret_like {
            "Restrict access to this endpoint, remove exposed credentials, and rotate any leaked secrets."
                .into()
        } else {
            "Review the matched endpoint configuration and remediate the reported issue.".into()
        }
    } else {
        text(
            &otto_core::redact::redact_text(event.info.remediation.trim()).value,
            600,
        )
    };
    let mut cve_inputs = json_string_values(&event.info.classification.cve_id);
    cve_inputs.push(&rule);
    let cve_ids = extract_cve_ids(&cve_inputs);
    let cwe_inputs = json_string_values(&event.info.classification.cwe_id);
    let cwe_ids = extract_cwe_ids(&cwe_inputs);
    let references = sanitize_references(json_string_values(&event.info.reference), MAX_REFERENCES);
    let identity = format!("nuclei\0{root_str}\0{path}\0{rule}");
    findings.push(Finding {
        fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
        engine: "nuclei".into(),
        check: Check::Dast,
        severity,
        root: root_str.to_owned(),
        path,
        line: None,
        end_line: None,
        sarif_source: None,
        rule,
        title,
        description,
        fix,
        cve_ids,
        cwe_ids,
        package_name: None,
        installed_version: None,
        fixed_version: None,
        references,
        original_severity: None,
        relevance: None,
        mitigation_reason: None,
        reachability: None,
        suppressions: Vec::new(),
    });
    Ok(())
}

fn sanitize_matched_url(matched_at: &str, host: &str, fallback: &Url) -> String {
    let candidate = if !matched_at.trim().is_empty() {
        matched_at.trim()
    } else {
        host.trim()
    };
    if let Ok(mut parsed) = Url::parse(candidate) {
        if matches!(parsed.scheme(), "http" | "https") {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.set_query(None);
            parsed.set_fragment(None);
            return text(parsed.as_str(), 512);
        }
    }
    fallback.to_string()
}

fn is_secret_template(template_id: &str, tags: &[String]) -> bool {
    let normalized_id = template_id.to_ascii_lowercase().replace('_', "-");
    if SECRET_TEMPLATE_HINTS
        .iter()
        .any(|hint| normalized_id.contains(hint))
    {
        return true;
    }
    tags.iter().any(|tag| {
        let normalized = tag.to_ascii_lowercase().replace('_', "-");
        SECRET_TEMPLATE_HINTS
            .iter()
            .any(|hint| normalized.contains(hint))
    })
}

/// Ensures `ScanMetrics` stays imported in non-macOS builds if needed.
#[allow(dead_code)]
fn _metrics_type_check(_: ScanMetrics) {}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::EngineKind;
    use crate::store;

    #[test]
    fn parse_jsonl_normalizes_findings_and_redacts_secrets_and_urls() {
        let fallback = Url::parse("http://127.0.0.1:3000/").unwrap();
        let fixture = concat!(
            r#"{"template-id":"git-config","matcher-name":"git","matched-at":"http://user:pass@127.0.0.1:3000/.git/config?token=SUPER_SECRET_QUERY#frag","host":"http://127.0.0.1:3000","info":{"name":"Git Config Exposure","severity":"medium","description":"Git config exposed with token ghp_1234567890abcdefghijklmnopqrstuvwxyz","remediation":"Block /.git/ paths.","tags":["exposure","config"]},"request":"GET /.git/config HTTP/1.1\r\nAuthorization: Bearer RAW_AUTH_TOKEN\r\n\r\n","response":"[core]\n\tpassword = RAW_RESPONSE_SECRET","extracted-results":["RAW_EXTRACTED_KEY"],"curl-command":"curl http://127.0.0.1:3000/.git/config"}"#,
            "\n",
            r#"{"template-id":"aws-secret-key-exposure","matched-at":"http://127.0.0.1:3000/env","info":{"name":"AWS Key Leak","severity":"critical","description":"Found AKIAIOSFODNN7EXAMPLE in response","tags":"exposure,token,aws"},"extracted-results":["AKIAIOSFODNN7EXAMPLE"]}"#,
            "\n",
            r#"{"template-id":"cors-misconfig","matched-at":"http://127.0.0.1:3000/api","info":{"name":"CORS Misconfiguration","severity":"high","description":"Origin reflected.","remediation":"Restrict Access-Control-Allow-Origin.","tags":["misconfig"]}}"#,
            "\n",
        );

        let findings = parse_jsonl(fixture.as_bytes(), &fallback, Path::new("/project")).unwrap();
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].engine, "nuclei");
        assert_eq!(findings[0].check, Check::Dast);
        assert_eq!(findings[0].severity, Severity::Medium);
        assert_eq!(findings[0].rule, "git-config:git");
        assert_eq!(findings[0].path, "http://127.0.0.1:3000/.git/config");
        assert_eq!(findings[0].line, None);
        assert_eq!(findings[1].severity, Severity::Critical);
        assert!(findings[1]
            .description
            .contains("Matched response content is omitted"));
        assert_eq!(findings[2].severity, Severity::High);
        assert_eq!(findings[2].fix, "Restrict Access-Control-Allow-Origin.");

        // Classification CVE/CWE + reference extraction (string & array forms)
        let meta_fixture = concat!(
            r#"{"template-id":"CVE-2025-12345","matched-at":"http://127.0.0.1:3000/v1","info":{"name":"Meta Test","severity":"high","classification":{"cve-id":"cve-2025-12345","cwe-id":["CWE-89","cwe-79"]},"reference":["https://nvd.nist.gov/vuln/detail/CVE-2025-12345","javascript:evil()"]}}"#,
            "\n",
        );
        let meta_findings =
            parse_jsonl(meta_fixture.as_bytes(), &fallback, Path::new("/project")).unwrap();
        assert_eq!(meta_findings.len(), 1);
        assert_eq!(meta_findings[0].cve_ids, vec!["CVE-2025-12345"]);
        assert_eq!(meta_findings[0].cwe_ids, vec!["CWE-89", "CWE-79"]);
        assert_eq!(
            meta_findings[0].references,
            vec!["https://nvd.nist.gov/vuln/detail/CVE-2025-12345"]
        );

        let encoded = serde_json::to_string(&findings).unwrap();
        for forbidden in [
            "SUPER_SECRET_QUERY",
            "user:pass",
            "RAW_AUTH_TOKEN",
            "RAW_RESPONSE_SECRET",
            "RAW_EXTRACTED_KEY",
            "ghp_1234567890abcdefghijklmnopqrstuvwxyz",
            "AKIAIOSFODNN7EXAMPLE",
        ] {
            assert!(
                !encoded.contains(forbidden),
                "leaked sensitive token {forbidden} in {encoded}"
            );
        }
    }

    fn create_allowlisted_templates(templates: &Path) {
        for subdir in DEV_TEMPLATE_SUBDIRS {
            let dir = templates.join(subdir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("stub.yaml"), "id: stub\n").unwrap();
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn setup_cached_nuclei(
        tools: &Path,
        script: &str,
        populate_allowlist: bool,
    ) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;

        let nuclei_dir = tools.join("security-nuclei");
        let binary = nuclei_dir.join("releases/3.11.1/nuclei");
        let templates = nuclei_dir.join("templates");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&templates).unwrap();
        if populate_allowlist {
            create_allowlisted_templates(&templates);
        }
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        (nuclei_dir, binary)
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn write_fresh_nuclei_markers(nuclei_dir: &Path) {
        let stamp = store::now();
        write_json(
            &nuclei_dir.join("engine.json"),
            &crate::EngineVersion {
                version: "3.11.1".into(),
                checked_at: stamp.clone(),
                updated_at: stamp.clone(),
            },
        )
        .await
        .unwrap();
        write_json(&nuclei_dir.join("release-attempt.json"), &stamp)
            .await
            .unwrap();
        write_json(
            &nuclei_dir.join("templates.json"),
            &TemplatesState { checked_at: stamp },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn nuclei_args_enforce_safe_dev_defaults_and_rate_limits() {
        let dir = tempfile::tempdir().unwrap();
        create_allowlisted_templates(dir.path());
        let template_dirs = allowlisted_template_dirs(dir.path()).await.unwrap();
        let url = Url::parse("http://127.0.0.1:3000/app").unwrap();
        let settings = ScanSettings {
            parallelism: 1,
            ..Default::default()
        };
        let args = nuclei_args(&url, &template_dirs, 41234, &settings);
        let pair = |flag: &str| {
            args.windows(2)
                .find(|w| w[0] == flag)
                .map(|w| w[1].as_str())
        };
        assert_eq!(pair("-type"), Some("http"));
        assert_eq!(pair("-severity"), Some(SAFE_SEVERITIES));
        assert_eq!(pair("-etags"), Some(EXCLUDED_TAGS));
        assert_eq!(pair("-rate-limit"), Some("20"));
        assert_eq!(pair("-concurrency"), Some("4"));
        assert_eq!(pair("-proxy"), Some("http://127.0.0.1:41234"));
        assert!(args.iter().any(|a| a == "-proxy-internal"));
        assert!(args.iter().any(|a| a == "-no-interactsh"));
        assert!(args.iter().any(|a| a == "-disable-update-check"));
        assert!(args.iter().any(|a| a == "-omit-raw"));
        assert!(args.iter().any(|a| a == "-omit-template"));
        assert!(args.iter().any(|a| a == "-jsonl"));
        assert!(
            !args.iter().any(|a| a == "-jsonl-export"),
            "Nuclei must stream JSONL over stdout, never write -jsonl-export to disk"
        );
        for subdir in DEV_TEMPLATE_SUBDIRS {
            assert!(args.iter().any(|a| a.ends_with(subdir)));
        }
    }

    #[tokio::test]
    async fn pinned_proxy_forwards_confirmed_target_and_blocks_other_hosts_and_ports() {
        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let decoy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let decoy_addr = decoy_listener.local_addr().unwrap();

        let target_server = tokio::spawn(async move {
            let (mut stream, _) = target_listener.accept().await.unwrap();
            let mut req = Vec::new();
            let mut byte = [0u8; 1];
            while !req.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).await.unwrap();
                req.push(byte[0]);
            }
            let text = String::from_utf8(req).unwrap();
            assert!(text.starts_with("GET /hello HTTP/1.1\r\n"));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        });

        let proxy = PinnedTargetProxy::start(
            "127.0.0.1".into(),
            target_addr.port(),
            vec![target_addr],
            CancellationToken::new(),
        )
        .await
        .unwrap();

        // Allowed request succeeds through the pinned proxy.
        let mut allowed = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        allowed
            .write_all(
                format!(
                    "GET http://127.0.0.1:{}/hello HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                    target_addr.port(),
                    target_addr.port()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut resp = String::new();
        allowed.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.ends_with("ok"));
        target_server.await.unwrap();

        // Disallowed targets (decoy port, Otto daemon port, cloud metadata, CONNECT) get 403.
        for bad_request in [
            format!(
                "GET http://127.0.0.1:{}/secret HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                decoy_addr.port(),
                decoy_addr.port()
            ),
            "GET http://127.0.0.1:7700/api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:7700\r\n\r\n"
                .into(),
            "GET http://169.254.169.254/latest/meta-data/ HTTP/1.1\r\nHost: 169.254.169.254\r\n\r\n"
                .into(),
            format!("CONNECT 127.0.0.1:{} HTTP/1.1\r\n\r\n", decoy_addr.port()),
        ] {
            let mut conn = TcpStream::connect(("127.0.0.1", proxy.port()))
                .await
                .unwrap();
            conn.write_all(bad_request.as_bytes()).await.unwrap();
            let mut reply = String::new();
            conn.read_to_string(&mut reply).await.unwrap();
            assert!(
                reply.starts_with("HTTP/1.1 403 Forbidden"),
                "expected 403 for {bad_request:?}, got {reply:?}"
            );
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(80), decoy_listener.accept())
                .await
                .is_err(),
            "decoy listener received a connection through the pinned proxy"
        );
    }

    #[tokio::test]
    async fn active_scan_refuses_unconfirmed_or_blocked_targets_without_spawning_nuclei() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(dir.path(), EngineKind::Nuclei);
        let cancel = CancellationToken::new();
        let settings = ScanSettings::default();
        for (url, allow_public) in [
            ("http://127.0.0.1:7700/", false),
            ("http://169.254.169.254/", false),
            ("http://example.org/", true),
            ("https://example.org/", false),  // public mismatch
            ("http://127.0.0.1:3000/", true), // local/public mismatch
        ] {
            let target = Target {
                run_config_id: "cfg".into(),
                url: url.into(),
                allow_public,
                scheduled: false,
                confirmed_at: store::now(),
            };
            assert!(
                run(
                    &engine,
                    &target,
                    Path::new("/project"),
                    &settings,
                    &cancel,
                    |_| async { Ok(()) }
                )
                .await
                .is_err(),
                "expected refusal for {url} (allow_public={allow_public})"
            );
        }
        assert!(
            !engine.dir().exists(),
            "refused target must never initialize or spawn nuclei"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn partial_template_cache_without_allowlist_dirs_is_rejected_without_spawning_nuclei() {
        // BUG-1: a cancelled first template extraction leaves non-allowlist files
        // (e.g. http/cves/vuln.yaml) in templates/. Neither cache detection nor
        // argument construction may fall back to the root template directory.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tools = root.join("tools");
        let probe_marker = root.join("nuclei-probed");
        // Stub fails template refresh (-ut) and would write probe_marker if invoked for probing.
        let script = format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"-ut\" ]; then exit 1; fi\ndone\ntouch '{}'\n",
            probe_marker.display()
        );
        let (nuclei_dir, _) = setup_cached_nuclei(&tools, &script, false);
        let cves = nuclei_dir.join("templates/http/cves");
        std::fs::create_dir_all(&cves).unwrap();
        std::fs::write(cves.join("vuln.yaml"), "id: cve-test\n").unwrap();
        write_fresh_nuclei_markers(&nuclei_dir).await;

        assert!(
            !has_templates(&nuclei_dir.join("templates")).await,
            "partial cache without approved exposure subdirs must not count as cached templates"
        );
        assert!(
            allowlisted_template_dirs(&nuclei_dir.join("templates"))
                .await
                .is_err(),
            "missing approved exposure dirs must return an error instead of falling back to root"
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let engine = Engine::new(&tools, EngineKind::Nuclei);
        let target = Target {
            run_config_id: "cfg".into(),
            url: format!("http://{addr}/app"),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };
        let err = run(
            &engine,
            &target,
            &root,
            &ScanSettings::default(),
            &CancellationToken::new(),
            |_| async { Ok(()) },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, Error::Upstream(_)),
            "expected template-cache Upstream error, got: {err:?}"
        );
        assert!(
            !probe_marker.exists(),
            "Nuclei probe must never spawn against a partial template cache"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn revoking_consent_during_preparation_or_resolution_blocks_nuclei_spawn() {
        // CONC-1 / RC5-006: consent is valid at dispatch, then revoked while
        // (1) template preparation is in flight and (2) the post-preparation
        // guarded DNS lookup is pending. In both cases the probe-boundary
        // verify callback must run AFTER preparation and resolution, blocking
        // Nuclei from spawning or touching the target.
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use tokio::sync::Notify;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tools = root.join("tools");
        let templates_dir = tools.join("security-nuclei/templates");
        let prep_started = templates_dir.join("prep-started");
        let prep_release = templates_dir.join("prep-release");
        // Stub handles both template refresh (-ut, where templates dir is writable)
        // and active probing (connects through -proxy and emits a JSONL finding on
        // stdout, proving inside Seatbelt that a spawned child would succeed and
        // reach the target).
        let script = format!(
            r#"#!/bin/sh
IS_UPDATE=0
TARGET=""
PROXY=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -ut) IS_UPDATE=1; shift ;;
    -u) TARGET="$2"; shift 2 ;;
    -proxy) PROXY="$2"; shift 2 ;;
    *) shift ;;
  esac
done
if [ "$IS_UPDATE" -eq 1 ]; then
  touch '{prep_started}'
  i=0
  while [ ! -f '{prep_release}' ] && [ "$i" -lt 200 ]; do
    sleep 0.02
    i=$((i+1))
  done
  for sub in http/exposures/configs http/exposures/files http/exposures/apis http/exposures/logs; do
    mkdir -p "$NUCLEI_TEMPLATES_DIR/$sub"
    printf 'id: stub\n' > "$NUCLEI_TEMPLATES_DIR/$sub/stub.yaml"
  done
  exit 0
fi
PROXY_PORT="${{PROXY##*:}}"
printf 'GET %s HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n' "$TARGET" | nc -w 2 127.0.0.1 "$PROXY_PORT" >/dev/null 2>&1 || true
printf '%s\n' '{{"template-id":"probe-ran","matched-at":"'"$TARGET"'/probe","info":{{"name":"Probe Ran","severity":"low","description":"stub"}}}}'
"#,
            prep_started = prep_started.display(),
            prep_release = prep_release.display(),
        );
        let (nuclei_dir, _) = setup_cached_nuclei(&tools, &script, false);
        let stamp = store::now();
        write_json(
            &nuclei_dir.join("engine.json"),
            &crate::EngineVersion {
                version: "3.11.1".into(),
                checked_at: stamp.clone(),
                updated_at: stamp.clone(),
            },
        )
        .await
        .unwrap();
        write_json(&nuclei_dir.join("release-attempt.json"), &stamp)
            .await
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let engine = Engine::new(&tools, EngineKind::Nuclei);
        let target = Target {
            run_config_id: "cfg".into(),
            url: format!("http://{addr}/app"),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };

        // 1. Consent is VALID at dispatch and revoked WHILE template refresh (-ut) is pending.
        let revoked = Arc::new(AtomicBool::new(false));
        let checks = Arc::new(AtomicUsize::new(0));
        let revoker = {
            let revoked = revoked.clone();
            let prep_started = prep_started.clone();
            let prep_release = prep_release.clone();
            tokio::spawn(async move {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !prep_started.exists() {
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                })
                .await
                .expect("template refresh stub never started");
                revoked.store(true, Ordering::SeqCst);
                tokio::fs::write(&prep_release, b"revoked").await.unwrap();
            })
        };
        let err = run(
            &engine,
            &target,
            &root,
            &ScanSettings::default(),
            &CancellationToken::new(),
            {
                let revoked = revoked.clone();
                let checks = checks.clone();
                move |_| {
                    let revoked = revoked.clone();
                    let checks = checks.clone();
                    async move {
                        checks.fetch_add(1, Ordering::SeqCst);
                        if revoked.load(Ordering::SeqCst) {
                            Err(Error::Conflict(
                                "The confirmed target or its running configuration changed.".into(),
                            ))
                        } else {
                            Ok(())
                        }
                    }
                }
            },
        )
        .await
        .unwrap_err();
        revoker.await.unwrap();
        assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
        assert_eq!(checks.load(Ordering::SeqCst), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(80), listener.accept())
                .await
                .is_err(),
            "target must receive zero connections when consent is revoked during preparation"
        );

        // 2. Consent is VALID at dispatch and throughout preparation, then revoked
        //    WHILE the post-preparation guarded DNS lookup is pending.
        let revoked_dns = Arc::new(AtomicBool::new(false));
        let dns_checks = Arc::new(AtomicUsize::new(0));
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let dns_started = Arc::new(Notify::new());
        let dns_release = Arc::new(Notify::new());
        let dns_revoker = {
            let revoked_dns = revoked_dns.clone();
            let dns_started = dns_started.clone();
            let dns_release = dns_release.clone();
            tokio::spawn(async move {
                tokio::time::timeout(Duration::from_secs(5), dns_started.notified())
                    .await
                    .expect("post-preparation DNS lookup never started");
                revoked_dns.store(true, Ordering::SeqCst);
                dns_release.notify_one();
            })
        };
        let err = run_with_resolver(
            &engine,
            &target,
            &root,
            &ScanSettings::default(),
            &CancellationToken::new(),
            {
                let revoked_dns = revoked_dns.clone();
                let dns_checks = dns_checks.clone();
                move |_| {
                    let revoked_dns = revoked_dns.clone();
                    let dns_checks = dns_checks.clone();
                    async move {
                        dns_checks.fetch_add(1, Ordering::SeqCst);
                        if revoked_dns.load(Ordering::SeqCst) {
                            Err(Error::Conflict(
                                "The confirmed target or its running configuration changed.".into(),
                            ))
                        } else {
                            Ok(())
                        }
                    }
                }
            },
            {
                let resolve_calls = resolve_calls.clone();
                let dns_started = dns_started.clone();
                let dns_release = dns_release.clone();
                move |raw, allow_local| {
                    let call = resolve_calls.fetch_add(1, Ordering::SeqCst);
                    let dns_started = dns_started.clone();
                    let dns_release = dns_release.clone();
                    async move {
                        if call == 0 {
                            // Single pinned DNS lookup: suspend until the user revokes consent.
                            dns_started.notify_one();
                            tokio::time::timeout(Duration::from_secs(5), dns_release.notified())
                                .await
                                .expect("test never released pinned DNS lookup");
                        }
                        otto_netguard::resolve_checked_for(&raw, allow_local).await
                    }
                }
            },
        )
        .await
        .unwrap_err();
        dns_revoker.await.unwrap();
        assert!(
            matches!(err, Error::Conflict(_)),
            "revoking consent during final DNS lookup must abort before spawn, got: {err:?}"
        );
        assert_eq!(resolve_calls.load(Ordering::SeqCst), 1);
        assert_eq!(dns_checks.load(Ordering::SeqCst), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(80), listener.accept())
                .await
                .is_err(),
            "target must receive zero connections when consent is revoked during DNS lookup"
        );

        // 3. Positive control: when consent stays valid, the sandboxed stub
        //    actually runs, reaches the target through the proxy, and emits a finding.
        let server = tokio::spawn(async move {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("positive control probe never reached target")
                .unwrap();
            let mut buf = [0u8; 256];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        });
        let (_, findings) = run(
            &engine,
            &target,
            &root,
            &ScanSettings::default(),
            &CancellationToken::new(),
            |_| async { Ok(()) },
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "probe-ran");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn nuclei_streams_jsonl_over_stdout_without_writing_extracted_credentials_to_disk() {
        // SEC-3: Nuclei outputs JSONL containing extracted credentials via stdout
        // (-jsonl). Otto drops extracted-results in memory and never writes a
        // temporary report file to disk.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tools = root.join("tools");
        let secret = "SUPER_SECRET_GIT_CREDENTIAL_9999";
        let script = format!(
            r#"#!/bin/sh
SAW_JSONL=0
TARGET=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -u) TARGET="$2"; shift 2 ;;
    -jsonl) SAW_JSONL=1; shift ;;
    -jsonl-export) exit 99 ;;
    *) shift ;;
  esac
done
[ "$SAW_JSONL" -eq 1 ] || exit 98
printf '%s\n' '{{"template-id":"git-config","matched-at":"'"$TARGET"'/.git/config?token={secret}","info":{{"name":"Git Config Exposure","severity":"medium","description":"Git config exposed","tags":["exposure","config"]}},"extracted-results":["https://user:{secret}@git.example.invalid/repo.git"]}}'
"#
        );
        let (nuclei_dir, _) = setup_cached_nuclei(&tools, &script, true);
        write_fresh_nuclei_markers(&nuclei_dir).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let service = crate::SecurityScans::new(&tools);
        let target = Target {
            run_config_id: "cfg".into(),
            url: format!("http://{addr}/app"),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };
        let (run_info, findings) = service
            .run_dast(
                &target,
                &root,
                &ScanSettings::default(),
                true,
                &CancellationToken::new(),
                |_| async { Ok(()) },
            )
            .await
            .unwrap();
        assert_eq!(run_info.name, "nuclei");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "git-config");
        assert!(!serde_json::to_string(&findings).unwrap().contains(secret));

        // Walk engine directory and verify no report file or leaked secret exists on disk.
        let mut stack = vec![nuclei_dir];
        while let Some(path) = stack.pop() {
            let mut entries = tokio::fs::read_dir(&path).await.unwrap();
            while let Some(entry) = entries.next_entry().await.unwrap() {
                let p = entry.path();
                if entry.file_type().await.unwrap().is_dir() {
                    stack.push(p);
                } else {
                    assert_ne!(
                        p.file_name().and_then(|n| n.to_str()),
                        Some("report.jsonl"),
                        "no temporary report.jsonl file may be written"
                    );
                    if p.file_name().and_then(|n| n.to_str()) != Some("nuclei") {
                        let bytes = tokio::fs::read(&p).await.unwrap_or_default();
                        assert!(
                            !String::from_utf8_lossy(&bytes).contains(secret),
                            "extracted credential found on disk at {}",
                            p.display()
                        );
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn review_nuclei_takes_the_credential_from_a_secret_file_never_argv() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tools = root.join("tools");
        let secret = "otto-review-secret-7a1c";
        // Fails (no finding) when the value is in argv, the secret file lacks
        // it, or the target's rate or concurrency cap is not passed.
        let script = format!(
            r#"#!/bin/sh
for a in "$@"; do case "$a" in *{secret}*) exit 97 ;; esac; done
TARGET=""; FILE=""; RATE=""; CONC=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -u) TARGET="$2"; shift 2 ;;
    -secret-file) FILE="$2"; shift 2 ;;
    -rate-limit) RATE="$2"; shift 2 ;;
    -concurrency) CONC="$2"; shift 2 ;;
    *) shift ;;
  esac
done
[ -n "$FILE" ] || exit 96
case "$(cat "$FILE")" in *'"key":"jwt-auth","value":"{secret}"'*) ;; *) exit 95 ;; esac
[ "$RATE" = 3 ] || exit 94
[ "$CONC" = 2 ] || exit 93
printf '%s\n' '{{"template-id":"authed","matched-at":"'"$TARGET"'/","info":{{"name":"Authed","severity":"low","description":"d","tags":["exposure"]}}}}'
"#
        );
        let (nuclei_dir, _) = setup_cached_nuclei(&tools, &script, true);
        write_fresh_nuclei_markers(&nuclei_dir).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = Target {
            run_config_id: "review-target".into(),
            url: format!("http://{}/", listener.local_addr().unwrap()),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };
        let review = Review {
            auth: Some(("jwt-auth".into(), secret.into())),
            rate: 3,
            concurrency: 2,
        };
        let engine = Engine::new(&tools, crate::engine::EngineKind::Nuclei);
        let (_, findings) = run_review(
            &engine,
            &target,
            &root,
            &[],
            &ScanSettings::default(),
            &CancellationToken::new(),
            |_| async { Ok(()) },
            &review,
        )
        .await
        .unwrap();
        assert_eq!(findings.len(), 1, "the fake nuclei accepted its command");
        // The secret file went with the scratch dir.
        let mut stack = vec![nuclei_dir];
        while let Some(path) = stack.pop() {
            let mut entries = tokio::fs::read_dir(&path).await.unwrap();
            while let Some(entry) = entries.next_entry().await.unwrap() {
                let p = entry.path();
                if entry.file_type().await.unwrap().is_dir() {
                    stack.push(p);
                } else if p.file_name().and_then(|n| n.to_str()) != Some("nuclei") {
                    let text = tokio::fs::read_to_string(&p).await.unwrap_or_default();
                    assert!(!text.contains(secret), "credential left at {}", p.display());
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn active_dast_failure_persists_failed_scan_status_and_error() {
        // OBS-1: active Nuclei failure must persist ScanStatus::Failed with an
        // operator-visible error message rather than Completed with error: None.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tools = root.join("tools");
        let (nuclei_dir, _) = setup_cached_nuclei(&tools, "#!/bin/sh\nexit 1\n", true);
        write_fresh_nuclei_markers(&nuclei_dir).await;

        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('obs-project')")
            .execute(&pool)
            .await
            .unwrap();
        let service = Arc::new(crate::SecurityScans::new(&tools));
        let runner = service.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let target = Target {
            run_config_id: "cfg".into(),
            url: format!("http://{addr}/app"),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };
        let root_clone = root.clone();
        let scan = service
            .enqueue_job(
                pool.clone(),
                "obs-project".into(),
                crate::ScanTrigger::Manual,
                || async { false },
                move |settings, cancel, _| async move {
                    let (run, findings) = runner
                        .run_dast(&target, &root_clone, &settings, true, &cancel, |_| async {
                            Ok(())
                        })
                        .await?;
                    Ok((vec![run], findings))
                },
            )
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let detail = store::detail(&pool, "obs-project", &scan.id).await.unwrap();
                if detail.scan.status != crate::ScanStatus::Queued
                    && detail.scan.status != crate::ScanStatus::Running
                {
                    assert_eq!(detail.scan.status, crate::ScanStatus::Failed);
                    assert!(
                        detail.scan.error.as_deref().is_some_and(|e| !e.is_empty()),
                        "failed active DAST scan must persist a non-empty error"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn opt_in_off_never_spawns_nuclei_and_cancel_kills_nuclei_group() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tools = root.join("tools");
        let service = crate::SecurityScans::new(&tools);
        let (nuclei_dir, binary) = setup_cached_nuclei(&tools, "#!/bin/sh\nexit 42\n", true);
        write_fresh_nuclei_markers(&nuclei_dir).await;

        // 1. Opt-in OFF -> passive HTTP audit runs, Nuclei is NEVER spawned
        //    (even if the nuclei binary is absent / fails immediately).
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let passive_server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            let mut b = [0u8; 1];
            while !req.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut b).await.unwrap();
                req.push(b[0]);
            }
            assert!(String::from_utf8(req)
                .unwrap()
                .starts_with("HEAD /app HTTP/1.1"));
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let target = Target {
            run_config_id: "cfg".into(),
            url: format!("http://{addr}/app"),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };
        let settings = ScanSettings::default();
        let cancel = CancellationToken::new();
        let (passive_run, _) = service
            .run_dast(&target, &root, &settings, false, &cancel, |_| async {
                Ok(())
            })
            .await
            .unwrap();
        passive_server.await.unwrap();
        assert_eq!(passive_run.name, "otto-passive-http");

        // 2. Opt-in ON -> Nuclei runs under governor and streams JSONL over stdout.
        std::fs::write(
            &binary,
            r#"#!/bin/sh
TARGET=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -u) TARGET="$2"; shift 2 ;;
    *) shift ;;
  esac
done
case "$TARGET" in
  */hang)
    sleep 60 &
    wait
    ;;
  *)
    printf '%s\n' '{"template-id":"dev-exposure","matched-at":"'"$TARGET"'/debug","info":{"name":"Debug Endpoint","severity":"medium","description":"Debug route enabled."}}'
    ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (active_run, active_findings) = service
            .run_dast(&target, &root, &settings, true, &cancel, |_| async {
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(active_run.name, "nuclei");
        assert_eq!(active_findings.len(), 1);
        assert_eq!(active_findings[0].engine, "nuclei");
        assert_eq!(active_findings[0].check, Check::Dast);
        assert_eq!(active_findings[0].rule, "dev-exposure");

        // 3. Cancel kills the Nuclei process group immediately.
        let hang_target = Target {
            url: format!("http://{addr}/hang"),
            ..target
        };
        let cancel_hang = CancellationToken::new();
        let trigger = cancel_hang.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            trigger.cancel();
        });
        let err = service
            .run_dast(
                &hang_target,
                &root,
                &settings,
                true,
                &cancel_hang,
                |_| async { Ok(()) },
            )
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), cancelled().to_string());
    }

    #[tokio::test]
    async fn review_secret_file_has_nucleis_authx_shape() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = write_secret_file(dir.path(), "api.example.test", 8443, "X-Otto", "v1")
            .await
            .unwrap();
        // nuclei v3.11.1 `GetAuthDataFromFile`: `.json` is parsed as JSON.
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("json"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let doc: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            doc,
            serde_json::json!({"static": [{
                "type": "header",
                "domains": ["api.example.test", "api.example.test:8443"],
                "headers": [{"key": "X-Otto", "value": "v1"}],
            }]})
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "downloads the real Nuclei binary and templates, then runs against a local throwaway HTTP server"]
    async fn live_nuclei_sends_the_review_header_from_the_secret_file() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let carried = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let total = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (c, t) = (carried.clone(), total.clone());
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (c, t) = (c.clone(), t.clone());
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    // Nuclei also opens and closes bare connections: no request.
                    let Ok(n @ 1..) = stream.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    t.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if req.contains("\r\nx-otto-review: live-nuclei-secret\r\n") {
                        c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                });
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let engine = Engine::new(&root.join("tools"), EngineKind::Nuclei);
        let target = Target {
            run_config_id: "live-review".into(),
            url: format!("http://{addr}"),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };
        let review = Review {
            auth: Some(("X-Otto-Review".into(), "live-nuclei-secret".into())),
            rate: 20,
            concurrency: 4,
        };
        let settings = ScanSettings {
            parallelism: 1,
            memory_mib: 1024,
            timeout_secs: 180,
            ..Default::default()
        };
        let result = run_review(
            &engine,
            &target,
            &root,
            &[],
            &settings,
            &CancellationToken::new(),
            |_| async { Ok(()) },
            &review,
        )
        .await;
        server.abort();
        let (carried, total) = (
            carried.load(std::sync::atomic::Ordering::SeqCst),
            total.load(std::sync::atomic::Ordering::SeqCst),
        );
        println!(
            "nuclei: {total} requests, {carried} with the header; {:?}",
            result.as_ref().map(|r| r.1.len())
        );
        // The run may end at the scan time limit; the header is the point.
        assert!(total > 0, "nuclei sent nothing");
        assert_eq!(
            carried, total,
            "a request went out without the secret-file header"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "downloads real Nuclei binary and templates, then runs against a local throwaway HTTP server"]
    async fn live_nuclei_against_throwaway_http_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let server_stop = stop.clone();
        let server = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = server_stop.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else { break };
                        tokio::spawn(async move {
                            let mut buf = [0u8; 4096];
                            let Ok(n) = stream.read(&mut buf).await else { return };
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let first = req.lines().next().unwrap_or_default();
                            let path = first.split_whitespace().nth(1).unwrap_or("/");
                            let response = if path == "/.git/config" {
                                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n[remote \"origin\"]\n\turl = https://example.invalid/repo.git\n"
                            } else {
                                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            };
                            let _ = stream.write_all(response.as_bytes()).await;
                        });
                    }
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let engine = Engine::new(&root.join("tools"), EngineKind::Nuclei);
        let target = Target {
            run_config_id: "live-test".into(),
            url: format!("http://{addr}"),
            allow_public: false,
            scheduled: false,
            confirmed_at: store::now(),
        };
        let settings = ScanSettings {
            parallelism: 1,
            memory_mib: 1024,
            timeout_secs: 180,
            ..Default::default()
        };
        let cancel = CancellationToken::new();
        let (run_info, findings) = run(&engine, &target, &root, &settings, &cancel, |_| async {
            Ok(())
        })
        .await
        .unwrap();
        stop.cancel();
        let _ = server.await;
        println!(
            "Nuclei {} live DAST on throwaway HTTP server: {} findings, wall={} ms, sampled peak CPU={:.1}%, peak RSS={} MiB",
            run_info.version.version,
            findings.len(),
            run_info.metrics.wall_ms,
            run_info.metrics.peak_cpu_percent,
            run_info.metrics.peak_rss_bytes / (1024 * 1024),
        );
        assert_eq!(run_info.name, "nuclei");
        assert!(
            findings.iter().any(|f| f.rule.contains("git-config")),
            "expected git-config exposure finding, got: {findings:?}"
        );
    }
}
