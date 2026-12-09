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

/// [`run`] with a Security Review credential header `(name, value)` (D10),
/// handed to ZAP as `ZAP_AUTH_HEADER*` environment variables — never argv.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_authenticated<V, Fut>(
    toolchains: &Path,
    target: &Target,
    root: &Path,
    openapi_spec: Option<&Value>,
    settings: &ScanSettings,
    cancel: &CancellationToken,
    verify_before_spawn: V,
    auth: Option<&(String, String)>,
) -> Result<(EngineRun, Vec<Finding>)>
where
    V: Fn(Vec<SocketAddr>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let (url, public) = passive::parse_url(&target.url)?;
    if public != target.allow_public {
        return Err(Error::Forbidden("Confirm the audit target again.".into()));
    }
    let (_host, addrs) = otto_netguard::resolve_checked_for(url.as_str(), !public)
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
    verify_before_spawn(addrs).await?;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let start = Instant::now();
    let scratch = tempfile::tempdir().map_err(io_error)?;
    let report_path = scratch.path().join(ZAP_REPORT_FILENAME);
    let env = auth_env(&url, auth);
    let timeout = Duration::from_secs(u64::from(settings.timeout_secs).max(180));

    let version_label = match backend {
        ZapBackend::Docker => {
            run_via_docker(
                toolchains,
                &url,
                scratch.path(),
                openapi_spec,
                &env,
                timeout,
                cancel,
            )
            .await?;
            format!("Docker ({ZAP_DOCKER_IMAGE})")
        }
        ZapBackend::Local(zap_bin) => {
            run_via_local_zap(
                &zap_bin,
                &url,
                scratch.path(),
                openapi_spec,
                &env,
                timeout,
                cancel,
            )
            .await?;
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
        },
        findings,
    ))
}

type Env = Vec<(&'static str, String)>;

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
fn docker_args(container_name: &str, mount: String, env: &Env) -> Vec<String> {
    let mut args = vec![
        "run".to_owned(),
        "--rm".to_owned(),
        "--name".to_owned(),
        container_name.to_owned(),
        "--add-host=host.docker.internal:host-gateway".to_owned(),
        "-v".to_owned(),
        mount,
    ];
    for (name, _) in env {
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
    env: &Env,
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
    let mut args = docker_args(&container_name, mount, env);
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

    let child = Command::new(&docker)
        .args(&args)
        .envs(env.iter().map(|(k, v)| (*k, v)))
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

async fn run_via_local_zap(
    zap_bin: &Path,
    url: &Url,
    scratch: &Path,
    openapi_spec: Option<&Value>,
    env: &Env,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut jobs = String::new();
    if let Some(spec) = openapi_spec.and_then(|s| prepare_openapi_for_zap(s, url)) {
        let spec_path = scratch.join("openapi.json");
        let spec_bytes = serde_json::to_vec_pretty(&spec)
            .map_err(|e| Error::Internal(format!("serialize OpenAPI spec for ZAP: {e}")))?;
        tokio::fs::write(&spec_path, spec_bytes)
            .await
            .map_err(io_error)?;
        jobs.push_str(&format!(
            "  - type: openapi\n    parameters:\n      apiFile: \"{}\"\n      targetUrl: \"{}\"\n",
            spec_path.to_string_lossy().replace('"', "\\\""),
            url.as_str().replace('"', "\\\"")
        ));
    } else {
        jobs.push_str(
            "  - type: spider\n    parameters:\n      maxDuration: 1\n      maxDepth: 2\n",
        );
    }
    jobs.push_str("  - type: passiveScan-wait\n    parameters:\n      maxDuration: 2\n");
    jobs.push_str(&format!(
        "  - type: report\n    parameters:\n      template: traditional-json\n      reportDir: \"{}\"\n      reportFile: \"{}\"\n",
        scratch.to_string_lossy().replace('"', "\\\""),
        ZAP_REPORT_FILENAME
    ));

    // Strictly passive Automation Framework plan (no activeScan job).
    let plan = format!(
        "env:\n  contexts:\n    - name: target\n      urls:\n        - \"{}\"\n  parameters:\n    failOnError: false\n    failOnWarning: false\njobs:\n{}",
        url.as_str().replace('"', "\\\""),
        jobs
    );
    let plan_path = scratch.join("plan.yaml");
    tokio::fs::write(&plan_path, plan).await.map_err(io_error)?;

    let child = Command::new(zap_bin)
        .args(["-cmd", "-autorun", &plan_path.to_string_lossy()])
        .envs(env.iter().map(|(k, v)| (*k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error::Upstream(format!("Could not start local OWASP ZAP: {e}")))?;

    let wait_result = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return Err(cancelled());
        }
        res = tokio::time::timeout(timeout, child.wait_with_output()) => res,
    };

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
        let args = docker_args("otto-zap-x", "/tmp/s:/zap/wrk:rw".into(), &env);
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
}
