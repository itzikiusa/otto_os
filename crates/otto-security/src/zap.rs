//! OWASP ZAP non-destructive Baseline & Safe OpenAPI passive DAST scanner.
//!
//! Runs OWASP ZAP against a human-confirmed HTTP(S) target using either:
//! 1. Official OWASP ZAP Docker image (`ghcr.io/zaproxy/zaproxy:stable`) in
//!    strictly passive/safe mode (`zap-api-scan.py -S` when discovered OpenAPI
//!    routes are available, or `zap-baseline.py` otherwise), or
//! 2. Local `zap.sh` / `/Applications/ZAP.app/Contents/Java/zap.sh` driven by a
//!    passive-only Automation Framework YAML plan (`spider` + `openapi` +
//!    `passiveScan-wait` + `report`, never `activeScan`).

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use otto_core::{Error, Result};
use reqwest::Url;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::download::io_error;
use crate::engine::{fresh, read_json, write_json};
use crate::governor::cancelled;
use crate::passive::{self, Target};
use crate::report::{sanitize_references, text, MAX_FINDINGS, MAX_REFERENCES};
use crate::store::now;
use crate::{
    Check, EngineRun, EngineVersion, Finding, ScanMetrics, ScanMode, ScanSettings, Severity,
};

pub const ZAP_DOCKER_IMAGE: &str = "ghcr.io/zaproxy/zaproxy:stable";
const ZAP_REPORT_FILENAME: &str = "zap-report.json";
const ZAP_IMAGE_REFRESH_HOURS: i64 = 24;
const MAX_OPENAPI_PATHS_FOR_ZAP: usize = 200;

#[derive(serde::Serialize, Deserialize)]
struct ZapImageRefreshState {
    checked_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZapBackend {
    Docker,
    Local(PathBuf),
}

const ZAP_PROBE_TTL: Duration = Duration::from_secs(30);

type ZapProbeCacheEntry = Option<(Instant, Option<ZapBackend>)>;

/// Detect whether OWASP ZAP can run via local `zap.sh` or Docker (cached for 30s
/// so UI status polls don't re-probe sockets/subprocesses on every request).
pub async fn detect_backend() -> Option<ZapBackend> {
    static PROBE_CACHE: OnceLock<Mutex<ZapProbeCacheEntry>> = OnceLock::new();
    let cache = PROBE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((checked_at, ref backend)) = *guard {
            if checked_at.elapsed() < ZAP_PROBE_TTL {
                return backend.clone();
            }
        }
    }
    let detected = if let Some(local) = find_local_zap() {
        Some(ZapBackend::Local(local))
    } else if docker_daemon_ready().await {
        Some(ZapBackend::Docker)
    } else {
        None
    };
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), detected.clone()));
    }
    detected
}

/// Status badge for the IDE Security overview header and Settings panel.
pub async fn status() -> Option<EngineVersion> {
    let backend = detect_backend().await?;
    let sampled = now();
    let version = match backend {
        ZapBackend::Docker => format!("Docker ({ZAP_DOCKER_IMAGE})"),
        ZapBackend::Local(_) => "local zap.sh".into(),
    };
    Some(EngineVersion {
        version,
        checked_at: sampled.clone(),
        updated_at: sampled,
    })
}

fn find_local_zap() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("/Applications/ZAP.app/Contents/Java/zap.sh"),
        PathBuf::from("/Applications/OWASP ZAP.app/Contents/Java/zap.sh"),
        PathBuf::from("/opt/homebrew/bin/zap.sh"),
        PathBuf::from("/usr/local/bin/zap.sh"),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    which_in_path("zap.sh")
}

fn which_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_docker_bin() -> Option<PathBuf> {
    which_in_path("docker")
        .or_else(|| {
            let p = PathBuf::from("/usr/local/bin/docker");
            p.is_file().then_some(p)
        })
        .or_else(|| {
            let p = PathBuf::from("/opt/homebrew/bin/docker");
            p.is_file().then_some(p)
        })
}

#[cfg(unix)]
async fn ping_docker_unix_socket(socket_path: &Path) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    if tokio::fs::symlink_metadata(socket_path).await.is_err() {
        return false;
    }
    let ping = async {
        let mut stream = UnixStream::connect(socket_path).await.ok()?;
        stream
            .write_all(b"GET /_ping HTTP/1.0\r\nHost: localhost\r\n\r\n")
            .await
            .ok()?;
        let mut buf = [0u8; 256];
        let n = stream.read(&mut buf).await.ok()?;
        let head = std::str::from_utf8(&buf[..n]).ok()?;
        let status_line = head.lines().next()?;
        Some(status_line.starts_with("HTTP/1.") && status_line.contains(" 200"))
    };
    matches!(
        tokio::time::timeout(Duration::from_millis(150), ping).await,
        Ok(Some(true))
    )
}

async fn docker_info_fallback(docker: &Path) -> bool {
    let check = Command::new(docker)
        .args(["info", "--format", "{{.ServerVersion}}"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    matches!(
        tokio::time::timeout(Duration::from_secs(3), check).await,
        Ok(Ok(status)) if status.success()
    )
}

async fn docker_daemon_ready() -> bool {
    let Some(docker) = find_docker_bin() else {
        return false;
    };
    #[cfg(unix)]
    {
        if let Ok(host) = std::env::var("DOCKER_HOST") {
            let host = host.trim();
            if !host.is_empty() {
                if let Some(sock) = host.strip_prefix("unix://") {
                    return ping_docker_unix_socket(Path::new(sock)).await;
                }
                // Non-unix DOCKER_HOST (tcp://, ssh://, etc.): fall back to `docker info`.
                return docker_info_fallback(&docker).await;
            }
        }
        let mut candidates = vec![PathBuf::from("/var/run/docker.sock")];
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            candidates.push(home.join(".colima/default/docker.sock"));
            candidates.push(home.join(".orbstack/run/docker.sock"));
            candidates.push(home.join(".rd/docker.sock"));
            candidates.push(home.join(".docker/run/docker.sock"));
        }
        for sock in candidates {
            if ping_docker_unix_socket(&sock).await {
                return true;
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        docker_info_fallback(&docker).await
    }
}

/// Run OWASP ZAP Baseline / Safe API passive scan against a confirmed target.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run<V, Fut>(
    toolchains: &Path,
    target: &Target,
    root: &Path,
    openapi_spec: Option<&Value>,
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    run_authenticated(
        toolchains,
        target,
        root,
        openapi_spec,
        settings,
        cancel,
        verify_before_spawn,
        None,
    )
    .await
}

/// A Security Review ZAP run (D10): the primary profile's header, the
/// target's path globs ZAP must never request (excludes + logout paths) and
/// its pace.
pub(crate) struct Review {
    pub auth: Option<(String, String)>,
    pub excludes: Vec<String>,
    pub rate: u32,
}

/// [`run`] for a Security Review: the credential header goes to ZAP as
/// `ZAP_AUTH_HEADER*` environment variables (never argv), the excludes as
/// ZAP global exclusions and the rate as a ZAP rate-limit rule; local ZAP
/// also dials through the pinned proxy, in a throwaway home.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_authenticated<V, Fut>(
    toolchains: &Path,
    target: &Target,
    root: &Path,
    openapi_spec: Option<&Value>,
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
    review: Option<&Review>,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let (url, public) = passive::parse_url(&target.url)?;
    if public != target.allow_public {
        return Err(Error::Forbidden("Confirm the audit target again.".into()));
    }
    let (resolved_host, addrs) = otto_netguard::resolve_checked_for(url.as_str(), !public)
        .await
        .map_err(Error::Forbidden)?;

    let backend = detect_backend().await.ok_or_else(|| {
        Error::Upstream(
            "OWASP ZAP requires Docker running (pulls ghcr.io/zaproxy/zaproxy:stable automatically) or local ZAP (/Applications/ZAP.app).".into(),
        )
    })?;

    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    verify_before_spawn(addrs.clone()).await?;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let start = Instant::now();
    let scratch = tempfile::tempdir().map_err(io_error)?;
    let report_path = scratch.path().join(ZAP_REPORT_FILENAME);
    let auth = review.and_then(|r| r.auth.as_ref());
    let timeout = Duration::from_secs(u64::from(settings.timeout_secs).max(180));

    let version_label = match backend {
        ZapBackend::Docker => {
            // The site is the host ZAP sees (`host.docker.internal` for loopback).
            let launch = Launch {
                env: auth_env(&docker_target_url(&url), auth),
                add_hosts: docker_pins(&url, &addrs),
                zap_args: review.map_or_else(Vec::new, |r| {
                    review_config(r, docker_target_url(&url).host_str().unwrap_or_default())
                }),
            };
            run_via_docker(
                toolchains,
                &url,
                scratch.path(),
                openapi_spec,
                &launch,
                timeout,
                cancel,
            )
            .await?;
            format!("Docker ({ZAP_DOCKER_IMAGE})")
        }
        ZapBackend::Local(zap_bin) => {
            // A local JVM resolves the host itself: a review run dials through
            // the pinned proxy instead, from a throwaway ZAP home so none of
            // this lands in the person's own ZAP settings.
            let mut proxy = None;
            let mut zap_args = Vec::new();
            if let Some(r) = review {
                let host = resolved_host.clone();
                let port = url.port_or_known_default().unwrap_or(80);
                let pinned = crate::dast::PinnedTargetProxy::start(
                    host.clone(),
                    port,
                    addrs,
                    cancel.child_token(),
                )
                .await?;
                zap_args = review_config(r, &host);
                for kv in [
                    "network.connection.httpProxy.enabled=true".to_owned(),
                    "network.connection.httpProxy.host=127.0.0.1".to_owned(),
                    format!("network.connection.httpProxy.port={}", pinned.port()),
                ] {
                    zap_args.extend(["-config".to_owned(), kv]);
                }
                let home = scratch.path().join("zap-home");
                zap_args.extend(["-dir".to_owned(), home.to_string_lossy().into_owned()]);
                proxy = Some(pinned);
            }
            let launch = Launch {
                env: auth_env(&url, auth),
                add_hosts: Vec::new(),
                zap_args,
            };
            run_via_local_zap(
                &zap_bin,
                &url,
                scratch.path(),
                openapi_spec,
                &launch,
                timeout,
                cancel,
            )
            .await?;
            drop(proxy);
            "local zap.sh".into()
        }
    };

    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let raw = tokio::fs::read_to_string(&report_path).await.map_err(|_| {
        Error::Upstream(
            "OWASP ZAP finished without writing a JSON report. Verify the target is reachable and responding to HTTP requests.".into(),
        )
    })?;

    let root_str = root.to_string_lossy().into_owned();
    let findings = parse_zap_report(&raw, &url, &root_str)?;
    let sampled = now();

    Ok((
        EngineRun {
            name: "owasp-zap".into(),
            version: EngineVersion {
                version: version_label,
                checked_at: sampled.clone(),
                updated_at: sampled,
            },
            metrics: ScanMetrics {
                wall_ms: start.elapsed().as_millis() as u64,
                ..Default::default()
            },
            mode: ScanMode::Full,
            provenance: None,
        },
        findings,
    ))
}

type Env = Vec<(&'static str, String)>;

/// How one ZAP process starts: its environment, Docker `--add-host` pins and
/// extra ZAP arguments (Docker hands those over through `-z`).
struct Launch {
    env: Env,
    add_hosts: Vec<String>,
    zap_args: Vec<String>,
}

/// `--add-host` pins for a host name, so the container dials the addresses
/// the confirmation checked instead of resolving the name itself (loopback →
/// the Docker host). None for an IP literal or `localhost` (rewritten to
/// `host.docker.internal`).
fn docker_pins(url: &Url, addrs: &[SocketAddr]) -> Vec<String> {
    let host = url.host_str().unwrap_or_default();
    if host.starts_with('[')
        || host.parse::<std::net::IpAddr>().is_ok()
        || docker_target_url(url).host_str() != Some(host)
    {
        return Vec::new();
    }
    let mut pins: Vec<String> = addrs
        .iter()
        .map(|a| match a.ip() {
            ip if ip.is_loopback() => format!("--add-host={host}:host-gateway"),
            ip => format!("--add-host={host}:{ip}"),
        })
        .collect();
    pins.dedup();
    pins
}

/// ZAP `-config` pairs for a review: each exclude glob as an enabled global
/// exclusion (ZAP sends nothing that matches) and one rate-limit rule on
/// `host` at the target's pace (keys: zap-extensions network add-on,
/// `GlobalExclusionsOptions` / `RateLimitOptions`).
fn review_config(review: &Review, host: &str) -> Vec<String> {
    let mut pairs = Vec::new();
    for (i, glob) in review.excludes.iter().enumerate() {
        let key = format!("network.globalExclusions.exclusions.exclusion({i})");
        pairs.push(format!("{key}.name=otto-exclude-{i}"));
        pairs.push(format!("{key}.value={}", glob_regex(glob)));
        pairs.push(format!("{key}.enabled=true"));
    }
    let rule = "network.ratelimit.rules.rule(0)";
    pairs.extend([
        format!("{rule}.description=otto-review"),
        format!("{rule}.enabled=true"),
        format!("{rule}.matchStr={host}"),
        format!("{rule}.regex=false"),
        format!("{rule}.reqsPerSec={}", review.rate.max(1)),
        format!("{rule}.groupBy=RULE"),
    ]);
    pairs
        .into_iter()
        .flat_map(|kv| ["-config".to_owned(), kv])
        .collect()
}

/// A target path glob (case-insensitive, `*` crosses `/`) as a Java regex
/// over a whole request URL on any origin, query allowed.
fn glob_regex(glob: &str) -> String {
    let mut re = String::from("(?i)^https?://[^/]+");
    let mut braces = 0;
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            '[' if chars.peek() == Some(&'!') => {
                chars.next();
                re.push_str("[^");
            }
            '[' | ']' => re.push(c),
            '{' => {
                braces += 1;
                re.push_str("(?:");
            }
            '}' if braces > 0 => {
                braces -= 1;
                re.push(')');
            }
            ',' if braces > 0 => re.push('|'),
            ' ' => re.push_str("\\x20"),
            c if c.is_alphanumeric() || !c.is_ascii() || c == '/' => re.push(c),
            c => {
                re.push('\\');
                re.push(c);
            }
        }
    }
    re.push_str("(?:[?#].*)?$");
    re
}

/// `args` as one POSIX-shell string (`zap-baseline.py -z` splits it with
/// `shlex`).
fn shell_words(args: &[String]) -> String {
    args.iter()
        .map(|a| format!("'{}'", a.replace('\'', "'\"'\"'")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// ZAP's header-auth variables for `url`'s host (empty without `auth`).
fn auth_env(url: &Url, auth: Option<&(String, String)>) -> Env {
    auth.map(|(name, value)| {
        vec![
            ("ZAP_AUTH_HEADER", name.clone()),
            ("ZAP_AUTH_HEADER_VALUE", value.clone()),
            (
                "ZAP_AUTH_HEADER_SITE",
                url.host_str().unwrap_or_default().into(),
            ),
        ]
    })
    .unwrap_or_default()
}

/// `docker run` up to the image: each variable of `env` by name only
/// (`-e NAME`), so Docker copies the value from its own environment.
fn docker_args(container_name: &str, mount: String, launch: &Launch) -> Vec<String> {
    let mut args = vec![
        "run".to_owned(),
        "--rm".to_owned(),
        "--name".to_owned(),
        container_name.to_owned(),
        "--add-host=host.docker.internal:host-gateway".to_owned(),
    ];
    args.extend(launch.add_hosts.iter().cloned());
    args.extend(["-v".to_owned(), mount]);
    for (name, _) in &launch.env {
        args.extend(["-e".to_owned(), (*name).to_owned()]);
    }
    args.push(ZAP_DOCKER_IMAGE.to_owned());
    args
}

/// Rewrite `localhost` / `127.0.0.1` / `[::1]` to `host.docker.internal` so
/// a container on macOS Docker Desktop/OrbStack/Colima reaches the host service.
pub(crate) fn docker_target_url(url: &Url) -> Url {
    let mut mapped = url.clone();
    if let Some(host) = url.host_str() {
        let lower = host.to_ascii_lowercase();
        if lower == "localhost" || lower == "127.0.0.1" || lower == "::1" || lower == "[::1]" {
            let _ = mapped.set_host(Some("host.docker.internal"));
        }
    }
    mapped
}

/// Prepare a ZAP-ready OpenAPI 3.0.3 spec capped to safe size with `servers` pointed at `target_url`.
fn prepare_openapi_for_zap(spec: &Value, target_url: &Url) -> Option<Value> {
    let paths = spec.get("paths")?.as_object()?;
    if paths.is_empty() {
        return None;
    }
    let mut trimmed_paths = serde_json::Map::new();
    for (path, item) in paths.iter().take(MAX_OPENAPI_PATHS_FOR_ZAP) {
        trimmed_paths.insert(path.clone(), item.clone());
    }
    let base = format!(
        "{}://{}{}",
        target_url.scheme(),
        target_url.host_str().unwrap_or("localhost"),
        target_url
            .port()
            .map(|p| format!(":{p}"))
            .unwrap_or_default()
    );
    let mut cloned = spec.clone();
    if let Some(obj) = cloned.as_object_mut() {
        obj.insert("servers".into(), serde_json::json!([{ "url": base }]));
        obj.insert("paths".into(), Value::Object(trimmed_paths));
    }
    Some(cloned)
}

async fn refresh_docker_image_if_stale(
    docker: &Path,
    toolchains: &Path,
    cancel: &CancellationToken,
) {
    let zap_dir = toolchains.join("security-zap");
    let stamp_path = zap_dir.join("image-refresh.json");
    if let Some(state) = read_json::<ZapImageRefreshState>(&stamp_path).await {
        if fresh(&state.checked_at, ZAP_IMAGE_REFRESH_HOURS) {
            return;
        }
    }
    if cancel.is_cancelled() {
        return;
    }
    let pull = Command::new(docker)
        .args(["pull", ZAP_DOCKER_IMAGE])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status();
    let pulled = tokio::select! {
        biased;
        _ = cancel.cancelled() => return,
        res = tokio::time::timeout(Duration::from_secs(120), pull) => {
            matches!(res, Ok(Ok(s)) if s.success())
        }
    };
    if pulled {
        let _ = tokio::fs::create_dir_all(&zap_dir).await;
        let _ = write_json(&stamp_path, &ZapImageRefreshState { checked_at: now() }).await;
    }
}

async fn run_via_docker(
    toolchains: &Path,
    url: &Url,
    scratch: &Path,
    openapi_spec: Option<&Value>,
    launch: &Launch,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<()> {
    let docker =
        find_docker_bin().ok_or_else(|| Error::Upstream("Docker CLI not found.".into()))?;

    // Refresh the OWASP ZAP :stable image every 24h so OWASP passive/API rules stay up to date
    // (best-effort: falls back to any locally cached image if offline).
    refresh_docker_image_if_stale(&docker, toolchains, cancel).await;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let docker_url = docker_target_url(url);
    let container_name = format!(
        "otto-zap-{}",
        hex::encode(&Sha256::digest(format!("{}{}", url, now()).as_bytes())[..6])
    );

    let use_api_scan =
        if let Some(spec) = openapi_spec.and_then(|s| prepare_openapi_for_zap(s, &docker_url)) {
            let spec_bytes = serde_json::to_vec_pretty(&spec)
                .map_err(|e| Error::Internal(format!("serialize OpenAPI spec for ZAP: {e}")))?;
            tokio::fs::write(scratch.join("openapi.json"), spec_bytes)
                .await
                .map_err(io_error)?;
            true
        } else {
            false
        };

    let mount = format!("{}:/zap/wrk:rw", scratch.to_string_lossy());
    let mut args = docker_args(&container_name, mount, launch);
    if use_api_scan {
        // `-S`: Safe mode — passive OWASP API audit only, NO active attack payloads.
        // `-I`: Do not return failure exit code on warnings.
        args.extend([
            "zap-api-scan.py".to_owned(),
            "-t".to_owned(),
            "/zap/wrk/openapi.json".to_owned(),
            "-f".to_owned(),
            "openapi".to_owned(),
            "-S".to_owned(),
            "-J".to_owned(),
            ZAP_REPORT_FILENAME.to_owned(),
            "-I".to_owned(),
        ]);
    } else {
        // `zap-baseline.py`: Strictly passive spider + passive OWASP scan (max 2 min spider).
        args.extend([
            "zap-baseline.py".to_owned(),
            "-t".to_owned(),
            docker_url.to_string(),
            "-J".to_owned(),
            ZAP_REPORT_FILENAME.to_owned(),
            "-I".to_owned(),
            "-m".to_owned(),
            "2".to_owned(),
        ]);
    }
    if !launch.zap_args.is_empty() {
        args.extend(["-z".to_owned(), shell_words(&launch.zap_args)]);
    }

    let child = Command::new(&docker)
        .args(&args)
        .envs(launch.env.iter().map(|(k, v)| (*k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error::Upstream(format!("Could not start OWASP ZAP container: {e}")))?;

    let wait_result = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            let _ = Command::new(&docker).args(["rm", "-f", &container_name]).status().await;
            return Err(cancelled());
        }
        res = tokio::time::timeout(timeout, child.wait_with_output()) => res,
    };

    match wait_result {
        Ok(Ok(output)) => {
            // ZAP baseline/api-scan returns 0 (clean), 1 (FAIL alerts), or 2 (WARN alerts).
            // All three produce a valid JSON report; exit 3+ indicates invocation/runtime error.
            let code = output.status.code().unwrap_or(3);
            if code > 2 && !scratch.join(ZAP_REPORT_FILENAME).is_file() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let snippet = text(stderr.trim(), 320);
                return Err(Error::Upstream(format!(
                    "OWASP ZAP failed (exit {code}): {snippet}"
                )));
            }
            Ok(())
        }
        Ok(Err(e)) => Err(Error::Upstream(format!("OWASP ZAP execution error: {e}"))),
        Err(_) => {
            let _ = Command::new(&docker)
                .args(["rm", "-f", &container_name])
                .status()
                .await;
            Err(Error::Upstream(
                "OWASP ZAP baseline scan reached its time limit.".into(),
            ))
        }
    }
}

fn yaml_double_quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

#[cfg(unix)]
struct KillGroup(Option<u32>);

#[cfg(unix)]
impl KillGroup {
    fn new(pid: Option<u32>) -> Self {
        Self(pid)
    }

    fn kill_now(&mut self) {
        if let Some(pid) = self.0.take() {
            if let Ok(pgid) = i32::try_from(pid) {
                if pgid > 0 {
                    // SAFETY: child was spawned with `process_group(0)` so `pgid == child_pid`.
                    unsafe {
                        libc::killpg(pgid, libc::SIGKILL);
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
impl Drop for KillGroup {
    fn drop(&mut self) {
        self.kill_now();
    }
}

#[cfg(not(unix))]
struct KillGroup;

#[cfg(not(unix))]
impl KillGroup {
    fn new(_pid: Option<u32>) -> Self {
        Self
    }

    fn kill_now(&mut self) {}
}

fn build_local_zap_plan(url: &Url, scratch: &Path, spec_path: Option<&Path>) -> String {
    let mut jobs = String::new();
    if let Some(spec_path) = spec_path {
        jobs.push_str(&format!(
            "  - type: openapi\n    parameters:\n      apiFile: {}\n      targetUrl: {}\n",
            yaml_double_quoted(&spec_path.to_string_lossy()),
            yaml_double_quoted(url.as_str())
        ));
    } else {
        jobs.push_str(
            "  - type: spider\n    parameters:\n      maxDuration: 1\n      maxDepth: 2\n",
        );
    }
    jobs.push_str("  - type: passiveScan-wait\n    parameters:\n      maxDuration: 2\n");
    jobs.push_str(&format!(
        "  - type: report\n    parameters:\n      template: traditional-json\n      reportDir: {}\n      reportFile: {}\n",
        yaml_double_quoted(&scratch.to_string_lossy()),
        yaml_double_quoted(ZAP_REPORT_FILENAME)
    ));

    // Strictly passive Automation Framework plan (no activeScan job).
    format!(
        "env:\n  contexts:\n    - name: target\n      urls:\n        - {}\n  parameters:\n    failOnError: false\n    failOnWarning: false\njobs:\n{}",
        yaml_double_quoted(url.as_str()),
        jobs
    )
}

async fn run_via_local_zap(
    zap_bin: &Path,
    url: &Url,
    scratch: &Path,
    openapi_spec: Option<&Value>,
    launch: &Launch,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<()> {
    let spec_path = if let Some(spec) = openapi_spec.and_then(|s| prepare_openapi_for_zap(s, url)) {
        let spec_path = scratch.join("openapi.json");
        let spec_bytes = serde_json::to_vec_pretty(&spec)
            .map_err(|e| Error::Internal(format!("serialize OpenAPI spec for ZAP: {e}")))?;
        tokio::fs::write(&spec_path, spec_bytes)
            .await
            .map_err(io_error)?;
        Some(spec_path)
    } else {
        None
    };

    let plan = build_local_zap_plan(url, scratch, spec_path.as_deref());
    let plan_path = scratch.join("plan.yaml");
    tokio::fs::write(&plan_path, plan).await.map_err(io_error)?;

    let mut cmd = Command::new(zap_bin);
    cmd.args(["-cmd", "-autorun", &plan_path.to_string_lossy()])
        .args(&launch.zap_args)
        .envs(launch.env.iter().map(|(k, v)| (*k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd
        .spawn()
        .map_err(|e| Error::Upstream(format!("Could not start local OWASP ZAP: {e}")))?;
    let mut pg = KillGroup::new(child.id());

    let wait_result = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            pg.kill_now();
            return Err(cancelled());
        }
        res = tokio::time::timeout(timeout, child.wait_with_output()) => res,
    };
    pg.kill_now();

    match wait_result {
        Ok(Ok(output)) => {
            if !scratch.join(ZAP_REPORT_FILENAME).is_file() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(Error::Upstream(format!(
                    "Local OWASP ZAP exited without a report: {}",
                    text(stderr.trim(), 320)
                )));
            }
            Ok(())
        }
        Ok(Err(e)) => Err(Error::Upstream(format!("Local OWASP ZAP failed: {e}"))),
        Err(_) => Err(Error::Upstream(
            "Local OWASP ZAP scan reached its time limit.".into(),
        )),
    }
}

#[derive(Deserialize)]
struct ZapReport {
    #[serde(default)]
    site: Vec<ZapSite>,
}

#[derive(Deserialize)]
struct ZapSite {
    #[serde(default)]
    alerts: Vec<ZapAlert>,
}

#[derive(Deserialize)]
struct ZapAlert {
    #[serde(default)]
    pluginid: String,
    #[serde(default, rename = "alertRef")]
    alert_ref: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    riskcode: String,
    #[serde(default)]
    desc: String,
    #[serde(default)]
    solution: String,
    #[serde(default)]
    reference: String,
    #[serde(default)]
    cweid: String,
    #[serde(default)]
    instances: Vec<ZapInstance>,
}

#[derive(Deserialize)]
struct ZapInstance {
    #[serde(default)]
    uri: String,
}

/// Strip simple HTML tags ZAP includes in `desc`, `solution`, and `reference`.
fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn zap_severity(riskcode: &str) -> Severity {
    match riskcode.trim() {
        "3" => Severity::High,
        "2" => Severity::Medium,
        "1" => Severity::Low,
        _ => Severity::Unknown,
    }
}

pub(crate) fn parse_zap_report(
    raw: &str,
    fallback_url: &Url,
    root_str: &str,
) -> Result<Vec<Finding>> {
    let parsed: ZapReport = serde_json::from_str(raw)
        .map_err(|e| Error::Upstream(format!("Could not parse OWASP ZAP JSON report: {e}")))?;

    let mut findings = Vec::new();
    for site in parsed.site {
        for alert in site.alerts {
            if findings.len() >= MAX_FINDINGS {
                break;
            }
            let rule_id = if !alert.alert_ref.trim().is_empty() {
                alert.alert_ref.trim()
            } else if !alert.pluginid.trim().is_empty() {
                alert.pluginid.trim()
            } else {
                "zap-alert"
            };
            let rule = format!("zap.{rule_id}");
            let severity = zap_severity(&alert.riskcode);
            let title = text(&alert.name, 200);
            let description = text(&strip_html_tags(&alert.desc), 800);
            let fix = text(&strip_html_tags(&alert.solution), 600);
            let cwe_ids = match alert.cweid.trim().parse::<u32>() {
                Ok(id) if id > 0 => vec![format!("CWE-{id}")],
                _ => Vec::new(),
            };
            let ref_urls: Vec<String> = strip_html_tags(&alert.reference)
                .split_whitespace()
                .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                .take(MAX_REFERENCES)
                .map(str::to_owned)
                .collect();
            let references = sanitize_references(ref_urls, MAX_REFERENCES);

            let uris: Vec<String> = if alert.instances.is_empty() {
                vec![fallback_url.to_string()]
            } else {
                let mut unique = Vec::new();
                for inst in alert.instances.iter().take(5) {
                    let u = inst.uri.trim();
                    if !u.is_empty() && !unique.iter().any(|x| x == u) {
                        unique.push(u.to_owned());
                    }
                }
                if unique.is_empty() {
                    unique.push(fallback_url.to_string());
                }
                unique
            };

            for uri in uris {
                if findings.len() >= MAX_FINDINGS {
                    break;
                }
                // Normalize Docker host rewriting back to the user's confirmed host for display.
                let display_uri = uri.replace(
                    "host.docker.internal",
                    fallback_url.host_str().unwrap_or("localhost"),
                );
                let identity = format!("owasp-zap\0{root_str}\0{display_uri}\0{rule}");
                findings.push(Finding {
                    fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                    engine: "owasp-zap".into(),
                    check: Check::Dast,
                    severity,
                    root: root_str.to_owned(),
                    path: display_uri,
                    line: None,
                    end_line: None,
                    sarif_source: None,
                    rule: rule.clone(),
                    title: if title.is_empty() {
                        rule.clone()
                    } else {
                        title.clone()
                    },
                    description: description.clone(),
                    fix: fix.clone(),
                    cve_ids: Vec::new(),
                    cwe_ids: cwe_ids.clone(),
                    package_name: None,
                    installed_version: None,
                    fixed_version: None,
                    references: references.clone(),
                    original_severity: None,
                    relevance: None,
                    mitigation_reason: None,
                    reachability: None,
                    suppressions: Vec::new(),
                });
            }
        }
    }

    findings.sort_unstable_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });
    findings.dedup_by(|a, b| a.fingerprint == b.fingerprint);
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_auth_reaches_zap_through_the_environment_never_argv() {
        let url = Url::parse("https://cbo2gw.example.com/").unwrap();
        let auth = ("jwt-auth".to_string(), "otto-zap-secret-51".to_string());
        let env = auth_env(&url, Some(&auth));
        let launch = Launch {
            env: env.clone(),
            add_hosts: Vec::new(),
            zap_args: Vec::new(),
        };
        let args = docker_args("otto-zap-x", "/tmp/s:/zap/wrk:rw".into(), &launch);
        assert!(
            !args.iter().any(|a| a.contains("otto-zap-secret-51")),
            "{args:?}"
        );
        for name in [
            "ZAP_AUTH_HEADER",
            "ZAP_AUTH_HEADER_VALUE",
            "ZAP_AUTH_HEADER_SITE",
        ] {
            assert!(
                args.windows(2).any(|w| w[0] == "-e" && w[1] == name),
                "{name}"
            );
        }
        assert_eq!(args.last().map(String::as_str), Some(ZAP_DOCKER_IMAGE));
        let get = |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ZAP_AUTH_HEADER_VALUE"), Some("otto-zap-secret-51"));
        assert_eq!(get("ZAP_AUTH_HEADER"), Some("jwt-auth"));
        assert_eq!(get("ZAP_AUTH_HEADER_SITE"), Some("cbo2gw.example.com"));
        assert!(auth_env(&url, None).is_empty());
    }

    #[test]
    fn docker_zap_dials_the_confirmed_addresses_never_its_own_lookup() {
        let addrs: Vec<SocketAddr> = vec![
            "203.0.113.7:443".parse().unwrap(),
            "[2001:db8::5]:443".parse().unwrap(),
            "127.0.0.1:443".parse().unwrap(),
        ];
        let url = Url::parse("https://api.example.test/v1").unwrap();
        let launch = Launch {
            env: Vec::new(),
            add_hosts: docker_pins(&url, &addrs),
            zap_args: Vec::new(),
        };
        let args = docker_args("otto-zap-x", "/tmp/s:/zap/wrk:rw".into(), &launch);
        let image = args.iter().position(|a| a == ZAP_DOCKER_IMAGE).unwrap();
        let pins: Vec<&str> = args[..image]
            .iter()
            .filter(|a| a.starts_with("--add-host=api.example.test:"))
            .map(String::as_str)
            .collect();
        assert_eq!(
            pins,
            [
                "--add-host=api.example.test:203.0.113.7",
                "--add-host=api.example.test:2001:db8::5",
                "--add-host=api.example.test:host-gateway",
            ]
        );
        // Nothing to resolve: an IP literal, or localhost (rewritten).
        for raw in [
            "https://203.0.113.7/",
            "http://[::1]:8080/",
            "http://localhost:8080/",
        ] {
            assert!(
                docker_pins(&Url::parse(raw).unwrap(), &addrs).is_empty(),
                "{raw}"
            );
        }
    }

    #[test]
    fn review_zap_never_requests_excludes_or_logout_paths_and_keeps_the_pace() {
        let review = Review {
            auth: None,
            excludes: vec!["*/logout*".into(), "/api/{a,b}/x?y".into(), "/a b".into()],
            rate: 3,
        };
        let args = review_config(&review, "host.docker.internal");
        assert!(args.chunks(2).all(|p| p[0] == "-config"), "{args:?}");
        let pairs: Vec<&str> = args.chunks(2).map(|p| p[1].as_str()).collect();
        let base = "network.globalExclusions.exclusions.exclusion";
        assert_eq!(
            &pairs[..6],
            [
                format!("{base}(0).name=otto-exclude-0"),
                format!("{base}(0).value=(?i)^https?://[^/]+.*/logout.*(?:[?#].*)?$"),
                format!("{base}(0).enabled=true"),
                format!("{base}(1).name=otto-exclude-1"),
                format!("{base}(1).value=(?i)^https?://[^/]+/api/(?:a|b)/x.y(?:[?#].*)?$"),
                format!("{base}(1).enabled=true"),
            ]
        );
        assert_eq!(
            pairs[7],
            format!("{base}(2).value=(?i)^https?://[^/]+/a\\x20b(?:[?#].*)?$")
        );
        assert_eq!(
            &pairs[9..],
            [
                "network.ratelimit.rules.rule(0).description=otto-review",
                "network.ratelimit.rules.rule(0).enabled=true",
                "network.ratelimit.rules.rule(0).matchStr=host.docker.internal",
                "network.ratelimit.rules.rule(0).regex=false",
                "network.ratelimit.rules.rule(0).reqsPerSec=3",
                "network.ratelimit.rules.rule(0).groupBy=RULE",
            ]
        );
        // `-z` is shlex-split by zap-baseline.py: one word per argument, with
        // the regex backslashes kept.
        let words = shell_words(&["-config".into(), "k=a\\x20'b".into()]);
        assert_eq!(words, r#"'-config' 'k=a\x20'"'"'b'"#);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "runs the real ZAP Docker image against a local throwaway HTTP server"]
    async fn live_docker_zap_skips_excluded_paths_and_keeps_the_rate() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(Mutex::new(Vec::<(Instant, String)>::new()));
        let log = seen.clone();
        let authed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let auth_log = authed.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let log = log.clone();
                let auth_log = auth_log.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    if req
                        .to_ascii_lowercase()
                        .contains("\r\nx-otto-review: live-zap-secret\r\n")
                    {
                        auth_log.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    log.lock().unwrap().push((Instant::now(), path));
                    let body = "<html><body><a href=\"/ok\">ok</a> <a href=\"/api/logout\">out</a> <a href=\"/account/delete\">del</a> <a href=\"/more?x=1\">more</a></body></html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let target = Target {
            run_config_id: "live-zap".into(),
            url: format!("http://{addr}/"),
            allow_public: false,
            scheduled: false,
            confirmed_at: now(),
        };
        let review = Review {
            auth: Some(("x-otto-review".into(), "live-zap-secret".into())),
            excludes: vec!["*/delete*".into(), "/api/logout".into()],
            rate: 2,
        };
        let result = run_authenticated(
            &dir.path().join("tools"),
            &target,
            dir.path(),
            None,
            &ScanSettings::default(),
            &CancellationToken::new(),
            |_| async { Ok(()) },
            Some(&review),
        )
        .await;
        server.abort();
        let seen = seen.lock().unwrap().clone();
        let paths: Vec<&str> = seen.iter().map(|(_, p)| p.as_str()).collect();
        println!("ZAP result ok={} requests={paths:?}", result.is_ok());
        assert!(
            paths.contains(&"/ok"),
            "ZAP never crawled: {paths:?} {result:?}"
        );
        assert_eq!(
            authed.load(std::sync::atomic::Ordering::SeqCst),
            paths.len(),
            "a request went out without the review header: {paths:?}"
        );
        assert!(
            !paths
                .iter()
                .any(|p| p.contains("logout") || p.contains("delete")),
            "an excluded path was requested: {paths:?}"
        );
        for (i, (at, _)) in seen.iter().enumerate() {
            let in_window = seen[i..]
                .iter()
                .take_while(|(t, _)| t.duration_since(*at) < Duration::from_secs(1))
                .count();
            assert!(
                in_window <= 3,
                "more than the rate within a second: {paths:?}"
            );
        }
    }

    #[test]
    fn maps_localhost_to_host_docker_internal_for_docker_zap() {
        let local = Url::parse("http://127.0.0.1:8080/api").unwrap();
        assert_eq!(
            docker_target_url(&local).as_str(),
            "http://host.docker.internal:8080/api"
        );
        let remote = Url::parse("https://staging.example.com/api").unwrap();
        assert_eq!(
            docker_target_url(&remote).as_str(),
            "https://staging.example.com/api"
        );
    }

    #[test]
    fn parses_owasp_zap_json_report_into_normalized_findings() {
        let raw = r#"{
          "site": [{
            "@name": "http://host.docker.internal:8080",
            "alerts": [
              {
                "pluginid": "10038",
                "alertRef": "10038-1",
                "name": "Content Security Policy (CSP) Header Not Set",
                "riskcode": "2",
                "desc": "<p>Content Security Policy (CSP) is an added layer of security.</p>",
                "solution": "<p>Ensure that your web server sets the Content-Security-Policy header.</p>",
                "reference": "<p>https://developer.mozilla.org/en-US/docs/Web/HTTP/CSP</p>",
                "cweid": "693",
                "instances": [
                  { "uri": "http://host.docker.internal:8080/gateway/bonus/v1/validate" }
                ]
              },
              {
                "pluginid": "10021",
                "alertRef": "10021",
                "name": "X-Content-Type-Options Header Missing",
                "riskcode": "1",
                "desc": "<p>The Anti-MIME-Sniffing header X-Content-Type-Options was not set.</p>",
                "solution": "<p>Set X-Content-Type-Options to nosniff.</p>",
                "reference": "",
                "cweid": "693",
                "instances": [
                  { "uri": "http://host.docker.internal:8080/gateway/health" }
                ]
              }
            ]
          }]
        }"#;
        let fallback = Url::parse("http://localhost:8080/").unwrap();
        let findings = parse_zap_report(raw, &fallback, "/repo/go_gateway").unwrap();
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].engine, "owasp-zap");
        assert_eq!(findings[0].check, Check::Dast);
        assert_eq!(findings[0].severity, Severity::Medium);
        assert_eq!(findings[0].rule, "zap.10038-1");
        assert_eq!(findings[0].cwe_ids, vec!["CWE-693"]);
        assert_eq!(
            findings[0].path,
            "http://localhost:8080/gateway/bonus/v1/validate"
        );
        assert!(!findings[0].description.contains("<p>"));
        assert_eq!(findings[1].severity, Severity::Low);
    }

    #[test]
    fn zap_plan_escapes_backslashes_quotes_and_newlines_as_valid_yaml() {
        let url = Url::parse("http://localhost:8080/a%22b").unwrap();
        let scratch = Path::new("/tmp/dir\\with\"quote\nand_newline");
        let spec = scratch.join("open\\api\"1.json");
        let plan = build_local_zap_plan(&url, scratch, Some(&spec));
        let parsed: serde_yaml::Value =
            serde_yaml::from_str(&plan).expect("plan.yaml must remain valid YAML");
        let report_dir = parsed["jobs"][2]["parameters"]["reportDir"]
            .as_str()
            .expect("reportDir string");
        assert_eq!(report_dir, scratch.to_string_lossy());
        let api_file = parsed["jobs"][0]["parameters"]["apiFile"]
            .as_str()
            .expect("apiFile string");
        assert_eq!(api_file, spec.to_string_lossy());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_local_zap_kills_grandchild_process_group() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("jvm.pid");
        let fake_zap = dir.path().join("zap.sh");
        std::fs::write(
            &fake_zap,
            format!(
                "#!/bin/sh\nsleep 30 >/dev/null 2>&1 &\necho $! > '{}'\nexec sleep 30\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_zap, std::fs::Permissions::from_mode(0o755)).unwrap();

        let url = Url::parse("http://127.0.0.1:8080/").unwrap();
        let launch = Launch {
            env: Vec::new(),
            add_hosts: Vec::new(),
            zap_args: Vec::new(),
        };
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        let pf = pid_file.clone();
        tokio::spawn(async move {
            for _ in 0..40 {
                if pf.is_file() && std::fs::metadata(&pf).is_ok_and(|m| m.len() > 0) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            c2.cancel();
        });

        let res = run_via_local_zap(
            &fake_zap,
            &url,
            dir.path(),
            None,
            &launch,
            Duration::from_secs(10),
            &cancel,
        )
        .await;
        assert!(res.is_err());

        let child_pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("grandchild pid written")
            .trim()
            .parse()
            .expect("numeric pid");
        let mut dead = false;
        for _ in 0..40 {
            // SAFETY: signal 0 only checks whether the process still exists.
            if unsafe { libc::kill(child_pid, 0) } == -1 {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(dead, "ZAP grandchild pid {child_pid} survived cancellation");
    }
}
