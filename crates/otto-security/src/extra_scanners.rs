mod concurrent;

#[cfg(test)]
use crate::reachability::go::apply_govulncheck_reachability;
use crate::reachability::go::{
    add_govulncheck_findings, apply_govulncheck_reachability_for_module, parse_govulncheck_stream,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use otto_core::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::engine::{fresh, read_json, write_json, Engine, BASE_EXCLUDED_DIRS};
use crate::governor::cancelled;
use crate::relevance::RuntimeHints;
use crate::report::{
    extract_cve_ids, extract_cwe_ids, merge_advisory_ids, relative_path, sanitize_references, text,
    trimmed_non_empty, MAX_FINDINGS, MAX_REFERENCES,
};
use crate::service::ProgressTracker;
use crate::{
    Check, EngineNote, EngineRun, EngineVersion, Finding, FindingRelevance, ReachState,
    Reachability, ScanMetrics, ScanMode, ScanSettings, ScanStage, Severity,
};

const MAX_TOOL_TIMEOUT_SECS: u64 = 180;
const EXTRA_DIR_SEARCH_FALLBACKS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];
const GOVULNCHECK_PACKAGE: &str = "golang.org/x/vuln/cmd/govulncheck@latest";
const EXTRA_CACHE_VERSION: &str = "4";
const MAX_CACHED_GOVULN_BYTES: usize = 8 * 1024 * 1024;
const EXTRA_MULTI_CONCURRENCY: usize = 4;

fn extra_scanner_workers() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .clamp(2, 8)
}

#[derive(Serialize, Deserialize)]
struct CachedExtraFindings {
    key: String,
    findings: Vec<Finding>,
}

#[derive(Serialize, Deserialize)]
struct CachedGovulncheck {
    key: String,
    gzip_b64: String,
    #[serde(default)]
    module_fallback: bool,
}

fn extra_cache_path(toolchains: &Path, tool: &str, scope: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(tool.as_bytes());
    hasher.update(b"\0");
    hasher.update(scope.to_string_lossy().as_bytes());
    let name = format!("{}.json", hex::encode(hasher.finalize()));
    toolchains.join("security-extra-cache").join(name)
}

fn vuln_db_bucket_6h() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / (6 * 3600)
}

fn cargo_advisory_db_stamp() -> String {
    let Some(home) = std::env::var_os("HOME") else {
        return "none".into();
    };
    let git_dir = PathBuf::from(home)
        .join(".cargo")
        .join("advisory-db")
        .join(".git");
    for rel in ["FETCH_HEAD", "HEAD"] {
        let p = git_dir.join(rel);
        if let Ok(bytes) = std::fs::read(&p) {
            let mtime = std::fs::metadata(&p)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            return format!(
                "{rel}:{mtime}:{}",
                hex::encode(Sha256::digest(&bytes[..bytes.len().min(512)]))
            );
        }
    }
    "none".into()
}

fn git_head_stamp(root: &Path) -> String {
    let git_dir = root.join(".git");
    if !git_dir.exists() {
        return "no-git".into();
    }
    let mut hasher = Sha256::new();
    let head_path = git_dir.join("HEAD");
    if let Ok(head) = std::fs::read_to_string(&head_path) {
        hasher.update(head.as_bytes());
        if let Some(ref_rel) = head.trim().strip_prefix("ref:") {
            let ref_path = git_dir.join(ref_rel.trim());
            if let Ok(ref_val) = std::fs::read(&ref_path) {
                hasher.update(&ref_val);
            }
        }
    }
    if let Ok(meta) = std::fs::metadata(git_dir.join("packed-refs")) {
        if let Ok(mtime) = meta.modified() {
            if let Ok(d) = mtime.duration_since(std::time::UNIX_EPOCH) {
                hasher.update(d.as_nanos().to_le_bytes());
            }
        }
    }
    hex::encode(hasher.finalize())
}

fn go_mod_has_requires(mod_dir: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(mod_dir.join("go.mod")) else {
        return true;
    };
    raw.lines().any(|line| {
        let code = line.split("//").next().unwrap_or("").trim();
        code.starts_with("require ") || code.starts_with("require(")
    })
}

fn go_module_fingerprint(
    scan_root: &Path,
    mod_dir: &Path,
    root_index: Option<&crate::incremental::RootFileIndex>,
    cancel: &CancellationToken,
) -> Option<String> {
    let idx = root_index?;
    let (snapshot, _) = idx.snapshot_and_stamps(cancel)?;
    let prefix = if mod_dir == scan_root {
        String::new()
    } else {
        let rel = mod_dir.strip_prefix(scan_root).ok()?;
        let norm = crate::consensus::normalize_path(&rel.to_string_lossy());
        if norm.is_empty() {
            String::new()
        } else {
            format!("{norm}/")
        }
    };
    let mut hasher = Sha256::new();
    let mut matched = 0usize;
    for (rel, digest) in &snapshot {
        let norm = crate::consensus::normalize_path(rel);
        let under = if prefix.is_empty() {
            norm.as_str()
        } else {
            let Some(rest) = norm.strip_prefix(&prefix) else {
                continue;
            };
            rest
        };
        if under.ends_with(".go")
            || under == "go.mod"
            || under == "go.sum"
            || under.ends_with("/go.mod")
            || under.ends_with("/go.sum")
        {
            hasher.update(under.as_bytes());
            hasher.update(b"=");
            hasher.update(digest.as_bytes());
            hasher.update(b"\n");
            matched += 1;
        }
    }
    (matched > 0).then(|| hex::encode(hasher.finalize()))
}

fn root_snapshot_fingerprint(
    root_index: Option<&crate::incremental::RootFileIndex>,
    cancel: &CancellationToken,
) -> Option<String> {
    let idx = root_index?;
    let (snapshot, _) = idx.snapshot_and_stamps(cancel)?;
    let mut hasher = Sha256::new();
    for (rel, digest) in &snapshot {
        hasher.update(rel.as_bytes());
        hasher.update(b"=");
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }
    Some(hex::encode(hasher.finalize()))
}

fn lockfiles_fingerprint(
    root_index: Option<&crate::incremental::RootFileIndex>,
    cancel: &CancellationToken,
) -> Option<String> {
    let idx = root_index?;
    let (snapshot, _) = idx.snapshot_and_stamps(cancel)?;
    let mut hasher = Sha256::new();
    let mut paths: Vec<&str> = idx.lockfiles.iter().map(|(p, _)| p.as_str()).collect();
    paths.sort_unstable();
    for p in paths {
        hasher.update(p.as_bytes());
        hasher.update(b"=");
        if let Some(d) = snapshot.get(p) {
            hasher.update(d.as_bytes());
        }
        hasher.update(b"\n");
    }
    Some(hex::encode(hasher.finalize()))
}

fn cargo_files_fingerprint(
    root_index: Option<&crate::incremental::RootFileIndex>,
    cancel: &CancellationToken,
) -> Option<String> {
    let idx = root_index?;
    let (snapshot, _) = idx.snapshot_and_stamps(cancel)?;
    let lock = snapshot.get("Cargo.lock")?;
    let mut hasher = Sha256::new();
    hasher.update(b"Cargo.lock=");
    hasher.update(lock.as_bytes());
    if let Some(toml) = snapshot.get("Cargo.toml") {
        hasher.update(b"\nCargo.toml=");
        hasher.update(toml.as_bytes());
    }
    Some(hex::encode(hasher.finalize()))
}

fn encode_gzip_b64(raw: &[u8]) -> Option<String> {
    use base64::Engine as _;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw).ok()?;
    let compressed = enc.finish().ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(compressed))
}

fn decode_gzip_b64(encoded: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    use flate2::read::GzDecoder;
    use std::io::Read;
    let compressed = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let mut dec = GzDecoder::new(&compressed[..]);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).ok()?;
    Some(out)
}

async fn read_cached_findings(path: &Path, expected_key: &str) -> Option<Vec<Finding>> {
    let cached: CachedExtraFindings = read_json(path).await?;
    (cached.key == expected_key).then_some(cached.findings)
}

async fn write_cached_findings(path: &Path, key: String, findings: &[Finding]) {
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let entry = CachedExtraFindings {
        key,
        findings: findings.to_vec(),
    };
    let _ = write_json(path, &entry).await;
}

async fn read_cached_govulncheck(
    path: &Path,
    expected_key: &str,
) -> Option<crate::reachability::go::GovulncheckReport> {
    let cached: CachedGovulncheck = read_json(path).await?;
    if cached.key != expected_key {
        return None;
    }
    let raw = decode_gzip_b64(&cached.gzip_b64)?;
    if cached.module_fallback {
        let matches: Vec<crate::govulndb::GoVulnMatch> = serde_json::from_slice(&raw).ok()?;
        return Some(crate::reachability::go::GovulncheckReport::from_vulndb_fallback(&matches));
    }
    let report = parse_govulncheck_stream(&raw);
    report.complete.then_some(report)
}

async fn write_cached_govulncheck(path: &Path, key: String, raw_stdout: &[u8]) {
    if raw_stdout.len() > MAX_CACHED_GOVULN_BYTES {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if let Some(gzip_b64) = encode_gzip_b64(raw_stdout) {
        let entry = CachedGovulncheck {
            key,
            gzip_b64,
            module_fallback: false,
        };
        let _ = write_json(path, &entry).await;
    }
}

async fn write_cached_govulncheck_fallback(
    path: &Path,
    key: String,
    matches: &[crate::govulndb::GoVulnMatch],
) {
    let Ok(raw) = serde_json::to_vec(matches) else {
        return;
    };
    if raw.len() > MAX_CACHED_GOVULN_BYTES {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if let Some(gzip_b64) = encode_gzip_b64(&raw) {
        let entry = CachedGovulncheck {
            key,
            gzip_b64,
            module_fallback: true,
        };
        let _ = write_json(path, &entry).await;
    }
}

pub(crate) struct ExtraScannerEngines<'a> {
    pub(crate) gosec: &'a Engine,
    pub(crate) gitleaks: &'a Engine,
    pub(crate) toolchains: &'a Path,
}

struct ResolvedTool {
    binary: PathBuf,
    version: EngineVersion,
}

pub(crate) fn govulncheck_dir(toolchains: &Path) -> PathBuf {
    toolchains.join("security-govulncheck")
}

pub(crate) fn govulncheck_managed_binary(toolchains: &Path) -> PathBuf {
    govulncheck_dir(toolchains).join("bin").join("govulncheck")
}

pub(crate) async fn govulncheck_status(toolchains: &Path) -> Option<EngineVersion> {
    let bin = govulncheck_managed_binary(toolchains);
    if !is_executable_file(&bin) {
        return None;
    }
    read_json(&govulncheck_dir(toolchains).join("engine.json")).await
}

/// Discover an optional locally installed scanner binary across `$PATH`,
/// `$GOBIN`, `$GOPATH/bin`, `~/go/bin`, `/opt/homebrew/bin`, and `/usr/local/bin`.
pub(crate) fn find_binary(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(path_env) = std::env::var("PATH") {
        dirs.extend(std::env::split_paths(&path_env));
    }
    if let Ok(gobin) = std::env::var("GOBIN") {
        if !gobin.trim().is_empty() {
            dirs.push(PathBuf::from(gobin));
        }
    }
    if let Ok(gopath) = std::env::var("GOPATH") {
        for entry in std::env::split_paths(&gopath) {
            if !entry.as_os_str().is_empty() {
                dirs.push(entry.join("bin"));
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            let home_path = PathBuf::from(home);
            dirs.push(home_path.join("go").join("bin"));
            dirs.push(home_path.join(".cargo").join("bin"));
        }
    }
    for fallback in EXTRA_DIR_SEARCH_FALLBACKS {
        dirs.push(PathBuf::from(fallback));
    }

    let mut seen = HashSet::new();
    for dir in dirs {
        if !seen.insert(dir.clone()) {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn build_tool_path_env(root: &Path, hints: &RuntimeHints) -> Option<std::ffi::OsString> {
    let root_str = root.to_string_lossy();
    let go_root = hints
        .go_roots
        .get(root_str.as_ref())
        .or_else(|| hints.go_roots.get(""));
    let mut parts: Vec<PathBuf> = Vec::new();
    if let Some(go_root) = go_root {
        let bin = PathBuf::from(go_root).join("bin");
        if bin.is_dir() {
            parts.push(bin);
        }
    }
    if let Ok(existing) = std::env::var("PATH") {
        parts.extend(std::env::split_paths(&existing));
    }
    for fallback in EXTRA_DIR_SEARCH_FALLBACKS {
        let p = PathBuf::from(fallback);
        if !parts.contains(&p) {
            parts.push(p);
        }
    }
    std::env::join_paths(parts).ok()
}

struct CmdOutput {
    status_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    wall_ms: u64,
}

async fn run_command_bounded(
    program: &Path,
    args: &[String],
    cwd: &Path,
    path_env: Option<&std::ffi::OsStr>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<std::result::Result<CmdOutput, String>> {
    run_command_with_env(program, args, cwd, path_env, None, timeout, cancel).await
}

async fn run_command_with_env(
    program: &Path,
    args: &[String],
    cwd: &Path,
    path_env: Option<&std::ffi::OsStr>,
    extra_env: Option<(&str, &str)>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<std::result::Result<CmdOutput, String>> {
    match extra_env {
        Some(pair) => {
            run_command_with_envs(program, args, cwd, path_env, &[pair], timeout, cancel).await
        }
        None => run_command_with_envs(program, args, cwd, path_env, &[], timeout, cancel).await,
    }
}

async fn run_command_with_envs(
    program: &Path,
    args: &[String],
    cwd: &Path,
    path_env: Option<&std::ffi::OsStr>,
    extra_envs: &[(&str, &str)],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<std::result::Result<CmdOutput, String>> {
    let started = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(path) = path_env {
        cmd.env("PATH", path);
    }
    for (key, value) in extra_envs {
        cmd.env(key, value);
    }

    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return Ok(Err(format!("Failed to start scanner: {err}"))),
    };

    let output = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(cancelled()),
        _ = tokio::time::sleep(timeout) => {
            return Ok(Err(format!("Timed out after {}s.", timeout.as_secs())));
        }
        res = child.wait_with_output() => res,
    };

    match output {
        Ok(out) => Ok(Ok(CmdOutput {
            status_code: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
            wall_ms: started.elapsed().as_millis() as u64,
        })),
        Err(err) => Ok(Err(format!("Scanner execution error: {err}"))),
    }
}

fn engine_run_with_mode(
    name: &str,
    version: EngineVersion,
    wall_ms: u64,
    mode: ScanMode,
) -> EngineRun {
    EngineRun {
        name: name.to_owned(),
        version,
        metrics: ScanMetrics {
            wall_ms,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode,
    }
}

fn engine_run_with_version(name: &str, version: EngineVersion, wall_ms: u64) -> EngineRun {
    engine_run_with_mode(name, version, wall_ms, ScanMode::Full)
}

fn local_engine_version(version: &str) -> EngineVersion {
    let now = crate::store::now();
    EngineVersion {
        version: version.to_owned(),
        updated_at: now.clone(),
        checked_at: now,
    }
}

fn find_go_binary(roots: &[&PathBuf], hints: &RuntimeHints) -> Option<PathBuf> {
    for root in roots {
        let root_str = root.to_string_lossy();
        if let Some(go_root) = hints.go_roots.get(root_str.as_ref()) {
            let candidate = PathBuf::from(go_root).join("bin").join("go");
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    if let Some(go_root) = hints.go_roots.get("") {
        let candidate = PathBuf::from(go_root).join("bin").join("go");
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    find_binary("go")
}

fn parse_govulncheck_version_output(stdout: &[u8]) -> String {
    let text_out = String::from_utf8_lossy(stdout);
    for token in text_out.split_whitespace() {
        if let Some(rest) = token.strip_prefix("govulncheck@v") {
            let clean =
                rest.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-');
            if !clean.is_empty() {
                return clean.to_owned();
            }
        }
    }
    "managed".to_owned()
}

async fn resolve_managed_github_tool(
    engine: &Engine,
    local_name: &str,
    timeout: Duration,
    progress: Option<&ProgressTracker>,
    cancel: &CancellationToken,
) -> Result<std::result::Result<ResolvedTool, String>> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    if cfg!(all(target_os = "macos", not(test))) {
        if let Some(tracker) = progress {
            tracker.set_stage(
                ScanStage::Preparing,
                format!("Preparing {local_name} scanner"),
                Some(local_name),
                None,
            );
        }
        match engine
            .prepare_binary(timeout.min(Duration::from_secs(90)), cancel)
            .await
        {
            Ok((version, binary)) => return Ok(Ok(ResolvedTool { binary, version })),
            Err(_) if cancel.is_cancelled() => return Err(cancelled()),
            Err(err) => {
                tracing::warn!(scanner = local_name, %err, "auto-download failed; checking local PATH");
                if let Some(binary) = find_binary(local_name) {
                    return Ok(Ok(ResolvedTool {
                        binary,
                        version: local_engine_version("local"),
                    }));
                }
                return Ok(Err(format!(
                    "Auto-download failed ({err}) and {local_name} was not found locally."
                )));
            }
        }
    }
    if let Some(binary) = find_binary(local_name) {
        return Ok(Ok(ResolvedTool {
            binary,
            version: local_engine_version("local"),
        }));
    }
    Ok(Err(format!(
        "{local_name} is not available in this environment."
    )))
}

async fn resolve_govulncheck(
    toolchains: &Path,
    go_roots: &[&PathBuf],
    hints: &RuntimeHints,
    timeout: Duration,
    progress: Option<&ProgressTracker>,
    cancel: &CancellationToken,
) -> Result<std::result::Result<ResolvedTool, String>> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let managed_bin = govulncheck_managed_binary(toolchains);
    if is_executable_file(&managed_bin) {
        let version = govulncheck_status(toolchains)
            .await
            .unwrap_or_else(|| local_engine_version("managed"));
        return Ok(Ok(ResolvedTool {
            binary: managed_bin,
            version,
        }));
    }
    if let Some(binary) = find_binary("govulncheck") {
        return Ok(Ok(ResolvedTool {
            binary,
            version: local_engine_version("local"),
        }));
    }
    if cfg!(test) {
        return Ok(Err("govulncheck is not installed.".into()));
    }

    let Some(go_bin) = find_go_binary(go_roots, hints) else {
        return Ok(Err(
            "Go toolchain was not found; install Go so Otto can auto-install govulncheck.".into(),
        ));
    };

    let dir = govulncheck_dir(toolchains);
    let attempt_path = dir.join("install-attempt.json");
    if let Some(last_attempt) = read_json::<String>(&attempt_path).await {
        if fresh(&last_attempt, 1) {
            return Ok(Err(
                "Automatic govulncheck installation failed recently; will retry later or run `go install golang.org/x/vuln/cmd/govulncheck@latest`."
                    .into(),
            ));
        }
    }

    if let Some(tracker) = progress {
        tracker.set_stage(
            ScanStage::Preparing,
            "Installing govulncheck (Go reachability analyzer)",
            Some("govulncheck"),
            None,
        );
    }

    let bin_dir = dir.join("bin");
    if let Err(err) = tokio::fs::create_dir_all(&bin_dir).await {
        return Ok(Err(format!(
            "Could not create Otto toolchain directory for govulncheck: {err}"
        )));
    }

    let install_timeout = timeout.min(Duration::from_secs(90));
    let mut cmd = Command::new(&go_bin);
    cmd.args(["install", GOVULNCHECK_PACKAGE])
        .env("GOBIN", &bin_dir)
        .env("CGO_ENABLED", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(first_root) = go_roots.first() {
        if let Some(path_env) = build_tool_path_env(first_root, hints) {
            cmd.env("PATH", path_env);
        }
    }

    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            let _ = write_json(&attempt_path, &crate::store::now()).await;
            return Ok(Err(format!(
                "Could not run go install for govulncheck: {err}"
            )));
        }
    };

    let output = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(cancelled()),
        _ = tokio::time::sleep(install_timeout) => {
            let _ = write_json(&attempt_path, &crate::store::now()).await;
            return Ok(Err(format!("Auto-installing govulncheck timed out after {}s.", install_timeout.as_secs())));
        }
        res = child.wait_with_output() => res,
    };

    match output {
        Ok(out) if out.status.success() && is_executable_file(&managed_bin) => {
            let detected = match run_command_bounded(
                &managed_bin,
                &["-version".to_owned()],
                &dir,
                None,
                Duration::from_secs(5),
                cancel,
            )
            .await
            {
                Ok(Ok(ver_out)) => parse_govulncheck_version_output(&ver_out.stdout),
                _ => "managed".to_owned(),
            };
            let version = local_engine_version(&detected);
            let _ = write_json(&dir.join("engine.json"), &version).await;
            let _ = tokio::fs::remove_file(&attempt_path).await;
            Ok(Ok(ResolvedTool {
                binary: managed_bin,
                version,
            }))
        }
        Ok(out) => {
            let _ = write_json(&attempt_path, &crate::store::now()).await;
            let stderr_msg = text(String::from_utf8_lossy(&out.stderr).trim(), 200);
            Ok(Err(if stderr_msg.is_empty() {
                format!(
                    "Auto-installing govulncheck failed (exit {:?}).",
                    out.status.code()
                )
            } else {
                format!("Auto-installing govulncheck failed: {stderr_msg}")
            }))
        }
        Err(err) => {
            let _ = write_json(&attempt_path, &crate::store::now()).await;
            Ok(Err(format!("Auto-installing govulncheck failed: {err}")))
        }
    }
}

fn root_has_go_mod(root: &Path) -> bool {
    root.join("go.mod").is_file()
}

/// Discovers Go module directories under `roots` (top-level `go.mod` plus nested
/// monorepo modules up to depth 4, skipping excluded/vendored directories).
fn discover_go_module_roots(roots: &[PathBuf], settings: &ScanSettings) -> Vec<(PathBuf, PathBuf)> {
    const MAX_DEPTH: usize = 4;
    const MAX_MODULES_PER_ROOT: usize = 32;

    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        let exclude_set = crate::incremental::exclude_globs_for_patterns(
            &settings.effective_excludes_for_root(root),
        )
        .ok();
        let mut count_for_root = 0usize;
        if root_has_go_mod(root) && seen.insert(root.clone()) {
            found.push((root.clone(), root.clone()));
            count_for_root += 1;
        }
        let mut builder = ignore::WalkBuilder::new(root);
        builder
            .hidden(false)
            .git_ignore(true)
            .require_git(false)
            .parents(false)
            .git_global(false)
            .git_exclude(false)
            .max_depth(Some(MAX_DEPTH + 1))
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let Some(name) = entry.file_name().to_str() else {
                    return false;
                };
                if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    !name.starts_with('.')
                        && name != "vendor"
                        && name != "testdata"
                        && name != "fixtures"
                        && !BASE_EXCLUDED_DIRS.contains(&name)
                } else {
                    name == "go.mod"
                }
            });
        for entry in builder.build().flatten() {
            if count_for_root >= MAX_MODULES_PER_ROOT {
                break;
            }
            if entry.file_type().is_some_and(|ft| ft.is_file()) && entry.file_name() == "go.mod" {
                if let Some(mod_dir) = entry.path().parent() {
                    if let (Some(excludes), Ok(rel)) =
                        (exclude_set.as_ref(), entry.path().strip_prefix(root))
                    {
                        if excludes.is_match(rel) {
                            continue;
                        }
                    }
                    let mod_path = mod_dir.to_path_buf();
                    if seen.insert(mod_path.clone()) {
                        found.push((root.clone(), mod_path));
                        count_for_root += 1;
                    }
                }
            }
        }
    }
    found
}

fn repo_label(root: &Path) -> String {
    root.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| root.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------
// 1. govulncheck (Go call-graph reachability enrichment)
// ---------------------------------------------------------------------------

// 2. gosec (Go AST security linter)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GosecReport {
    #[serde(rename = "Issues", default)]
    issues: Vec<GosecIssue>,
}

#[derive(Deserialize)]
struct GosecIssue {
    #[serde(default)]
    severity: String,
    #[serde(default)]
    confidence: String,
    #[serde(default)]
    cwe: Option<GosecCwe>,
    #[serde(default)]
    rule_id: String,
    #[serde(default)]
    details: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    line: Value,
    // Intentionally omit `code` so source snippets are never deserialized or persisted.
}

#[derive(Deserialize)]
struct GosecCwe {
    #[serde(default)]
    id: String,
    #[serde(default)]
    url: String,
}

fn parse_line_range(value: &Value) -> (Option<u64>, Option<u64>) {
    match value {
        Value::Number(n) => (n.as_u64().filter(|&v| v > 0), None),
        Value::String(s) => {
            let trimmed = s.trim();
            if let Some((start, end)) = trimmed.split_once('-') {
                let start_line = start.trim().parse::<u64>().ok().filter(|&v| v > 0);
                let end_line = end.trim().parse::<u64>().ok().filter(|&v| v > 0);
                (start_line, end_line)
            } else {
                (trimmed.parse::<u64>().ok().filter(|&v| v > 0), None)
            }
        }
        _ => (None, None),
    }
}

/// Parse `gosec -fmt=json` output into normalized `Finding`s without storing code snippets.
pub(crate) fn parse_gosec_report(
    bytes: &[u8],
    root: &Path,
) -> std::result::Result<Vec<Finding>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let report: GosecReport = serde_json::from_slice(bytes)
        .map_err(|_| "gosec returned unreadable JSON output.".to_string())?;
    let root_str = root.to_string_lossy().into_owned();
    let mut findings = Vec::with_capacity(report.issues.len());

    for issue in report.issues {
        let Some(path) = relative_path(&issue.file, root) else {
            continue;
        };
        let rule = text(issue.rule_id.trim(), 120);
        if rule.is_empty() {
            continue;
        }
        let severity = match issue.severity.trim().to_ascii_uppercase().as_str() {
            "HIGH" => Severity::High,
            "MEDIUM" => Severity::Medium,
            "LOW" => Severity::Low,
            _ => Severity::Unknown,
        };
        let relevance = issue
            .confidence
            .trim()
            .eq_ignore_ascii_case("low")
            .then_some(FindingRelevance::LowConfidence);
        let (line, end_line) = parse_line_range(&issue.line);

        let mut cwe_ids = Vec::new();
        let mut raw_refs = Vec::new();
        if let Some(cwe) = &issue.cwe {
            let id_trimmed = cwe.id.trim();
            if !id_trimmed.is_empty() {
                let formatted = if id_trimmed.to_ascii_uppercase().starts_with("CWE-") {
                    id_trimmed.to_owned()
                } else {
                    format!("CWE-{id_trimmed}")
                };
                cwe_ids = extract_cwe_ids(&[&formatted]);
            }
            if !cwe.url.trim().is_empty() {
                raw_refs.push(cwe.url.clone());
            }
        }
        let references = sanitize_references(raw_refs, MAX_REFERENCES);

        let details = if issue.details.trim().is_empty() {
            format!("gosec rule {rule} reported a Go security issue.")
        } else {
            issue.details.trim().to_owned()
        };
        let identity = format!("gosec\0{root_str}\0{path}\0{rule}\0{line:?}");
        findings.push(Finding {
            fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
            engine: "gosec".into(),
            check: Check::Sast,
            severity,
            root: root_str.clone(),
            path,
            line,
            end_line,
            sarif_source: None,
            rule,
            title: text(&details, 240),
            description: text(&details, 900),
            fix: "Review the Go AST security finding and replace the unsafe construct with a hardened alternative.".into(),
            cve_ids: Vec::new(),
            cwe_ids,
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references,
            original_severity: None,
            relevance,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        });
    }

    Ok(findings)
}

fn gosec_exclude_dirs(excludes: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = BASE_EXCLUDED_DIRS
        .iter()
        .chain(["tests", "testdata", "testutil", "testhelpers"].iter())
        .map(|s| (*s).to_owned())
        .collect();
    for pattern in excludes {
        let trimmed = pattern
            .trim()
            .trim_start_matches("**/")
            .trim_end_matches("/**")
            .trim_end_matches('/');
        if !trimmed.is_empty()
            && !trimmed.contains('*')
            && !trimmed.contains('?')
            && !trimmed.contains('[')
            && !dirs.iter().any(|d| d == trimmed)
        {
            dirs.push(trimmed.to_owned());
        }
    }
    dirs
}

// ---------------------------------------------------------------------------
// 3. gitleaks (Secrets + Git history)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GitleaksEntry {
    #[serde(rename = "RuleID", default)]
    rule_id: String,
    #[serde(rename = "Description", default)]
    description: String,
    #[serde(rename = "File", default)]
    file: String,
    #[serde(rename = "StartLine", default)]
    start_line: u64,
    #[serde(rename = "EndLine", default)]
    end_line: u64,
    #[serde(rename = "Commit", default)]
    commit: String,
    // Intentionally omit `Secret`, `Match`, and `Email`/`Author` payload fields so
    // raw credentials are NEVER deserialized or persisted.
}

fn short_commit_hash(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() >= 7 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(trimmed.chars().take(8).collect())
    } else {
        None
    }
}

/// Parse `gitleaks detect --report-format json --redact=100` report JSON into
/// normalized secret `Finding`s, strictly discarding secret values and matches.
pub(crate) fn parse_gitleaks_report(
    bytes: &[u8],
    root: &Path,
) -> std::result::Result<Vec<Finding>, String> {
    let trimmed = std::str::from_utf8(bytes)
        .map_err(|_| "gitleaks returned non-UTF-8 report data.".to_string())?
        .trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let entries: Vec<GitleaksEntry> = serde_json::from_str(trimmed)
        .map_err(|_| "gitleaks returned unreadable JSON output.".to_string())?;
    let root_str = root.to_string_lossy().into_owned();
    let mut findings = Vec::with_capacity(entries.len());

    for entry in entries {
        let Some(path) = relative_path(&entry.file, root) else {
            continue;
        };
        let rule = text(
            if entry.rule_id.trim().is_empty() {
                "gitleaks-secret"
            } else {
                entry.rule_id.trim()
            },
            180,
        );
        let line = (entry.start_line > 0).then_some(entry.start_line);
        let end_line = (entry.end_line > 0).then_some(entry.end_line);
        let commit = short_commit_hash(&entry.commit);
        let commit_key = commit.as_deref().unwrap_or("");
        let identity = format!("gitleaks\0{root_str}\0{path}\0{rule}\0{line:?}\0{commit_key}");

        let title = if entry.description.trim().is_empty() {
            format!("Potential secret ({rule})")
        } else {
            text(entry.description.trim(), 240)
        };
        let description = match &commit {
            Some(short) => format!(
                "Gitleaks rule '{rule}' detected a potential secret in git history (commit {short}). Secret values are redacted and never persisted."
            ),
            None => format!(
                "Gitleaks rule '{rule}' detected a potential secret in the workspace. Secret values are redacted and never persisted."
            ),
        };
        let fix = if commit.is_some() {
            "Rotate the exposed credential immediately, remove it from source, and rewrite or purge the affected git history.".into()
        } else {
            "Remove the credential from the file, rotate it if real, and move it to a secret store."
                .into()
        };

        findings.push(Finding {
            fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
            engine: "gitleaks".into(),
            check: Check::Secret,
            severity: Severity::High,
            root: root_str.clone(),
            path,
            line,
            end_line,
            sarif_source: None,
            rule,
            title,
            description,
            fix,
            cve_ids: Vec::new(),
            cwe_ids: vec!["CWE-798".into()],
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        });
    }

    Ok(findings)
}

// ---------------------------------------------------------------------------
// 4. osv-scanner (Multi-ecosystem OSV/GHSA/RUSTSEC/PYSEC/GO/CVE SCA)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct OsvReport {
    #[serde(default)]
    results: Vec<OsvResult>,
}

#[derive(Deserialize)]
struct OsvResult {
    #[serde(default)]
    source: OsvSource,
    #[serde(default)]
    packages: Vec<OsvPackageEntry>,
}

#[derive(Default, Deserialize)]
struct OsvSource {
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
struct OsvPackageEntry {
    #[serde(default)]
    package: OsvPkgInfo,
    #[serde(default)]
    vulnerabilities: Vec<OsvVuln>,
    #[serde(default)]
    groups: Vec<OsvGroup>,
}

#[derive(Default, Deserialize)]
struct OsvPkgInfo {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
}

#[derive(Deserialize)]
struct OsvGroup {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    max_severity: String,
}

#[derive(Deserialize)]
struct OsvVuln {
    #[serde(default)]
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    details: String,
    #[serde(default)]
    database_specific: Option<OsvDbSpecific>,
    #[serde(default)]
    affected: Vec<OsvAffected>,
    #[serde(default)]
    references: Vec<OsvRef>,
}

#[derive(Deserialize)]
struct OsvDbSpecific {
    #[serde(default)]
    severity: String,
    #[serde(default)]
    cwe_ids: Vec<String>,
}

#[derive(Deserialize)]
struct OsvAffected {
    #[serde(default)]
    package: Option<OsvPkgInfo>,
    #[serde(default)]
    ranges: Vec<OsvRange>,
}

#[derive(Deserialize)]
struct OsvRange {
    #[serde(default)]
    events: Vec<OsvEvent>,
}

#[derive(Deserialize)]
struct OsvEvent {
    #[serde(default)]
    fixed: String,
}

#[derive(Deserialize)]
struct OsvRef {
    #[serde(default)]
    url: String,
}

fn severity_from_label(raw: &str) -> Severity {
    match raw.trim().to_ascii_uppercase().as_str() {
        "CRITICAL" => Severity::Critical,
        "HIGH" => Severity::High,
        "MEDIUM" | "MODERATE" => Severity::Medium,
        "LOW" | "NEGLIGIBLE" => Severity::Low,
        _ => Severity::Unknown,
    }
}

fn severity_from_cvss_score(score: f64) -> Severity {
    if score >= 9.0 {
        Severity::Critical
    } else if score >= 7.0 {
        Severity::High
    } else if score >= 4.0 {
        Severity::Medium
    } else if score > 0.0 {
        Severity::Low
    } else {
        Severity::Unknown
    }
}

/// Approximate CVSS v3.x severity from a vector string when a numeric score is absent.
fn severity_from_cvss_vector(vector: &str) -> Severity {
    let trimmed = vector.trim();
    if let Ok(score) = trimmed.parse::<f64>() {
        return severity_from_cvss_score(score);
    }
    if !trimmed.starts_with("CVSS:3") {
        return Severity::Unknown;
    }
    let has_net = trimmed.contains("AV:N");
    let has_high_impact =
        trimmed.contains("/C:H") || trimmed.contains("/I:H") || trimmed.contains("/A:H");
    let multi_high = [
        trimmed.contains("/C:H"),
        trimmed.contains("/I:H"),
        trimmed.contains("/A:H"),
    ]
    .into_iter()
    .filter(|&x| x)
    .count();
    let no_priv = trimmed.contains("PR:N") && trimmed.contains("UI:N");
    if has_net && no_priv && multi_high >= 2 {
        Severity::Critical
    } else if has_high_impact {
        Severity::High
    } else if trimmed.contains("/C:L") || trimmed.contains("/I:L") || trimmed.contains("/A:L") {
        Severity::Medium
    } else {
        Severity::Low
    }
}

fn extract_osv_fixed_version(vuln: &OsvVuln, pkg_name: &str) -> Option<String> {
    let mut matching_fixed: Vec<String> = Vec::new();
    let mut fallback_fixed: Vec<String> = Vec::new();
    for aff in &vuln.affected {
        let pkg_matches = aff
            .package
            .as_ref()
            .is_some_and(|p| p.name.eq_ignore_ascii_case(pkg_name));
        for range in &aff.ranges {
            for ev in &range.events {
                let f = ev.fixed.trim();
                if f.is_empty() {
                    continue;
                }
                if pkg_matches {
                    if !matching_fixed.iter().any(|x| x == f) {
                        matching_fixed.push(f.to_owned());
                    }
                } else if !fallback_fixed.iter().any(|x| x == f) {
                    fallback_fixed.push(f.to_owned());
                }
            }
        }
    }
    let chosen = if !matching_fixed.is_empty() {
        matching_fixed
    } else {
        fallback_fixed
    };
    (!chosen.is_empty()).then(|| text(&chosen.join(", "), 120))
}

/// Parse `osv-scanner scan --format json -r <root>` output into normalized SCA `Finding`s.
pub(crate) fn parse_osv_scanner_report(
    bytes: &[u8],
    root: &Path,
) -> std::result::Result<Vec<Finding>, String> {
    let trimmed = std::str::from_utf8(bytes)
        .map_err(|_| "osv-scanner returned non-UTF-8 output.".to_string())?
        .trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let report: OsvReport = serde_json::from_str(trimmed)
        .map_err(|_| "osv-scanner returned unreadable JSON output.".to_string())?;
    let root_str = root.to_string_lossy().into_owned();
    let mut findings = Vec::new();

    for res in report.results {
        let Some(path) = relative_path(&res.source.path, root) else {
            continue;
        };
        for pkg_entry in res.packages {
            let Some(pkg_name) = trimmed_non_empty(&pkg_entry.package.name, 180) else {
                continue;
            };
            let installed_version = trimmed_non_empty(&pkg_entry.package.version, 120);

            for vuln in pkg_entry.vulnerabilities {
                let vuln_id = vuln.id.trim();
                if vuln_id.is_empty() {
                    continue;
                }
                let mut cve_ids = extract_cve_ids(&[vuln_id]);
                for alias in &vuln.aliases {
                    for cve in extract_cve_ids(&[alias.as_str()]) {
                        if !cve_ids.iter().any(|k| k.eq_ignore_ascii_case(&cve)) {
                            cve_ids.push(cve);
                        }
                    }
                }
                merge_advisory_ids(
                    &mut cve_ids,
                    std::iter::once(vuln_id).chain(vuln.aliases.iter().map(String::as_str)),
                );

                let rule = text(cve_ids.first().map(String::as_str).unwrap_or(vuln_id), 180);
                let mut severity = vuln
                    .database_specific
                    .as_ref()
                    .map(|db| severity_from_label(&db.severity))
                    .unwrap_or(Severity::Unknown);
                if severity == Severity::Unknown {
                    for group in &pkg_entry.groups {
                        if group.ids.iter().any(|id| id.eq_ignore_ascii_case(vuln_id)) {
                            if let Ok(score) = group.max_severity.trim().parse::<f64>() {
                                severity = severity_from_cvss_score(score);
                                break;
                            }
                        }
                    }
                }

                let cwe_refs: Vec<&str> = vuln
                    .database_specific
                    .as_ref()
                    .map(|db| db.cwe_ids.iter().map(String::as_str).collect())
                    .unwrap_or_default();
                let cwe_ids = extract_cwe_ids(&cwe_refs);

                let fixed_version = extract_osv_fixed_version(&vuln, &pkg_name);
                let references = sanitize_references(
                    vuln.references.iter().map(|r| r.url.as_str()),
                    MAX_REFERENCES,
                );

                let summary = if !vuln.summary.trim().is_empty() {
                    vuln.summary.trim().to_owned()
                } else {
                    format!("{rule} in {pkg_name}")
                };
                let desc_body = if !vuln.details.trim().is_empty() {
                    vuln.details.trim()
                } else {
                    &summary
                };
                let ver_label = installed_version.as_deref().unwrap_or("");
                let description = text(&format!("{pkg_name} {ver_label}. {desc_body}"), 900);
                let fix = match &fixed_version {
                    Some(fv) => format!("Update {pkg_name} to {fv}."),
                    None => {
                        "Check for a patched version, a mitigation, or a replacement dependency."
                            .into()
                    }
                };

                let identity =
                    format!("osv-scanner\0{root_str}\0{path}\0{rule}\0{pkg_name}\0{ver_label}");
                findings.push(Finding {
                    sarif_source: None,
                    fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                    engine: "osv-scanner".into(),
                    check: Check::Vulnerability,
                    severity,
                    root: root_str.clone(),
                    path: path.clone(),
                    line: None,
                    end_line: None,
                    rule,
                    title: text(&summary, 240),
                    description,
                    fix,
                    cve_ids,
                    cwe_ids,
                    package_name: Some(pkg_name.clone()),
                    installed_version: installed_version.clone(),
                    fixed_version,
                    references,
                    original_severity: None,
                    relevance: None,
                    mitigation_reason: None,
                    reachability: Some(Reachability {
                        state: ReachState::DependencyOnly,
                        steps: Vec::new(),
                        truncated: false,
                    }),
                    suppressions: Vec::new(),
                });
            }
        }
    }

    Ok(findings)
}

// ---------------------------------------------------------------------------
// 5. cargo-audit (RustSec vulnerabilities + unsound/unmaintained/yanked)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CargoAuditReport {
    #[serde(default)]
    vulnerabilities: CargoAuditVulnSection,
    #[serde(default)]
    warnings: std::collections::BTreeMap<String, Vec<CargoAuditWarning>>,
}

#[derive(Default, Deserialize)]
struct CargoAuditVulnSection {
    #[serde(default)]
    list: Vec<CargoAuditVulnItem>,
}

#[derive(Deserialize)]
struct CargoAuditVulnItem {
    advisory: CargoAuditAdvisory,
    #[serde(default)]
    versions: CargoAuditVersions,
    package: CargoAuditPkg,
}

#[derive(Deserialize)]
struct CargoAuditWarning {
    #[serde(default)]
    kind: String,
    package: CargoAuditPkg,
    #[serde(default)]
    advisory: Option<CargoAuditAdvisory>,
    #[serde(default)]
    versions: Option<CargoAuditVersions>,
}

#[derive(Deserialize)]
struct CargoAuditAdvisory {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    cvss: Option<String>,
}

#[derive(Default, Deserialize)]
struct CargoAuditVersions {
    #[serde(default)]
    patched: Vec<String>,
}

#[derive(Deserialize)]
struct CargoAuditPkg {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
}

/// Parse `cargo audit --json -f <root>/Cargo.lock` output into normalized SCA `Finding`s,
/// capturing BOTH vulnerabilities AND unsound / unmaintained / yanked advisories.
pub(crate) fn parse_cargo_audit_report(
    bytes: &[u8],
    root: &Path,
    lock_rel_path: &str,
) -> std::result::Result<Vec<Finding>, String> {
    let trimmed = std::str::from_utf8(bytes)
        .map_err(|_| "cargo-audit returned non-UTF-8 output.".to_string())?
        .trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let report: CargoAuditReport = serde_json::from_str(trimmed)
        .map_err(|_| "cargo-audit returned unreadable JSON output.".to_string())?;
    let root_str = root.to_string_lossy().into_owned();
    let mut findings = Vec::new();

    let mut push_advisory = |pkg: CargoAuditPkg,
                             adv: Option<CargoAuditAdvisory>,
                             versions: Option<CargoAuditVersions>,
                             warning_kind: Option<&str>| {
        let Some(pkg_name) = trimmed_non_empty(&pkg.name, 180) else {
            return;
        };
        let installed_version = trimmed_non_empty(&pkg.version, 120);
        let ver_label = installed_version.as_deref().unwrap_or("");
        let fixed_version = versions.and_then(|v| {
            let joined = v
                .patched
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            (!joined.is_empty()).then(|| text(&joined, 120))
        });

        let (rule, title, description, cve_ids, references, severity) = if let Some(adv) = adv {
            let adv_id = adv.id.trim().to_owned();
            let mut ids = extract_cve_ids(&[&adv_id]);
            for alias in &adv.aliases {
                for cve in extract_cve_ids(&[alias.as_str()]) {
                    if !ids.iter().any(|k| k.eq_ignore_ascii_case(&cve)) {
                        ids.push(cve);
                    }
                }
            }
            merge_advisory_ids(
                &mut ids,
                std::iter::once(adv_id.as_str()).chain(adv.aliases.iter().map(String::as_str)),
            );
            let rule = text(
                if !adv_id.is_empty() {
                    &adv_id
                } else {
                    ids.first().map(String::as_str).unwrap_or("RUSTSEC-UNKNOWN")
                },
                180,
            );
            let title_base = if adv.title.trim().is_empty() {
                format!("{rule} in {pkg_name}")
            } else {
                adv.title.trim().to_owned()
            };
            let title = match warning_kind {
                Some(kind) => text(&format!("[{kind}] {title_base}"), 240),
                None => text(&title_base, 240),
            };
            let desc_body = if !adv.description.trim().is_empty() {
                adv.description.trim()
            } else {
                &title_base
            };
            let description = text(&format!("{pkg_name} {ver_label}. {desc_body}"), 900);
            let refs = sanitize_references(adv.url, MAX_REFERENCES);
            let cvss_sev = adv
                .cvss
                .as_deref()
                .map(severity_from_cvss_vector)
                .unwrap_or(Severity::Unknown);
            let sev = if cvss_sev != Severity::Unknown {
                cvss_sev
            } else {
                match warning_kind {
                    None => Severity::High,
                    Some("unsound") => Severity::High,
                    Some("yanked") => Severity::Medium,
                    Some("unmaintained") | Some("notice") => Severity::Low,
                    Some(_) => Severity::Medium,
                }
            };
            (rule, title, description, ids, refs, sev)
        } else {
            let kind = warning_kind.unwrap_or("warning");
            let rule = format!("cargo-audit-{kind}");
            let title = format!("Crate {pkg_name}@{ver_label} is {kind}");
            let description = format!(
                "{pkg_name} {ver_label} was flagged as '{kind}' in Cargo.lock by cargo-audit."
            );
            let sev = match kind {
                "unsound" => Severity::High,
                "yanked" => Severity::Medium,
                _ => Severity::Low,
            };
            (rule, title, description, Vec::new(), Vec::new(), sev)
        };

        let fix = match &fixed_version {
            Some(fv) => format!("Update {pkg_name} to {fv}."),
            None => match warning_kind {
                Some("unmaintained") => {
                    format!("Replace unmaintained crate {pkg_name} with an actively maintained alternative.")
                }
                Some("yanked") => {
                    format!("Upgrade {pkg_name} away from the yanked version {ver_label}.")
                }
                _ => {
                    "Check for a patched version, a mitigation, or a replacement dependency.".into()
                }
            },
        };

        let identity =
            format!("cargo-audit\0{root_str}\0{lock_rel_path}\0{rule}\0{pkg_name}\0{ver_label}");
        findings.push(Finding {
            sarif_source: None,
            fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
            engine: "cargo-audit".into(),
            check: Check::Vulnerability,
            severity,
            root: root_str.clone(),
            path: lock_rel_path.to_owned(),
            line: None,
            end_line: None,
            rule,
            title,
            description,
            fix,
            cve_ids,
            cwe_ids: Vec::new(),
            package_name: Some(pkg_name),
            installed_version,
            fixed_version,
            references,
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: Some(Reachability {
                state: ReachState::DependencyOnly,
                steps: Vec::new(),
                truncated: false,
            }),
            suppressions: Vec::new(),
        });
    };

    for item in report.vulnerabilities.list {
        push_advisory(item.package, Some(item.advisory), Some(item.versions), None);
    }
    for (bucket_kind, list) in report.warnings {
        for warn in list {
            let kind = if !warn.kind.trim().is_empty() {
                warn.kind.trim().to_ascii_lowercase()
            } else {
                bucket_kind.to_ascii_lowercase()
            };
            push_advisory(warn.package, warn.advisory, warn.versions, Some(&kind));
        }
    }

    Ok(findings)
}

// ---------------------------------------------------------------------------
// 6. grype (Anchore Grype multi-ecosystem SCA)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GrypeReport {
    #[serde(default)]
    matches: Vec<GrypeMatch>,
}

#[derive(Deserialize)]
struct GrypeMatch {
    vulnerability: GrypeVuln,
    #[serde(rename = "relatedVulnerabilities", default)]
    related_vulnerabilities: Vec<GrypeRelatedVuln>,
    artifact: GrypeArtifact,
}

#[derive(Deserialize)]
struct GrypeVuln {
    #[serde(default)]
    id: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    description: String,
    #[serde(rename = "dataSource", default)]
    data_source: String,
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    fix: GrypeFix,
}

#[derive(Default, Deserialize)]
struct GrypeFix {
    #[serde(default)]
    versions: Vec<String>,
}

#[derive(Deserialize)]
struct GrypeRelatedVuln {
    #[serde(default)]
    id: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    urls: Vec<String>,
}

#[derive(Deserialize)]
struct GrypeArtifact {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    locations: Vec<GrypeLocation>,
}

#[derive(Deserialize)]
struct GrypeLocation {
    #[serde(default)]
    path: String,
}

/// Normalize a Grype artifact location path (`"/ui/package-lock.json"` or absolute path)
/// to a workspace-relative path under `root`.
fn grype_relative_path(raw: &str, root: &Path) -> Option<String> {
    if let Some(rel) = relative_path(raw, root) {
        return Some(rel);
    }
    let stripped = raw.trim().trim_start_matches('/');
    if !stripped.is_empty() {
        return relative_path(stripped, root);
    }
    None
}

/// Parse `grype dir:<root> -o json` output into normalized SCA `Finding`s.
pub(crate) fn parse_grype_report(
    bytes: &[u8],
    root: &Path,
) -> std::result::Result<Vec<Finding>, String> {
    let trimmed = std::str::from_utf8(bytes)
        .map_err(|_| "grype returned non-UTF-8 output.".to_string())?
        .trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let report: GrypeReport = serde_json::from_str(trimmed)
        .map_err(|_| "grype returned unreadable JSON output.".to_string())?;
    let root_str = root.to_string_lossy().into_owned();
    let mut findings = Vec::new();

    for m in report.matches {
        let Some(pkg_name) = trimmed_non_empty(&m.artifact.name, 180) else {
            continue;
        };
        let installed_version = trimmed_non_empty(&m.artifact.version, 120);
        let ver_label = installed_version.as_deref().unwrap_or("");

        let path = m
            .artifact
            .locations
            .iter()
            .find_map(|loc| grype_relative_path(&loc.path, root))
            .unwrap_or_else(|| pkg_name.clone());

        let vuln_id = m.vulnerability.id.trim();
        if vuln_id.is_empty() {
            continue;
        }
        let mut cve_ids = extract_cve_ids(&[vuln_id]);
        for rel_v in &m.related_vulnerabilities {
            for cve in extract_cve_ids(&[rel_v.id.as_str()]) {
                if !cve_ids.iter().any(|k| k.eq_ignore_ascii_case(&cve)) {
                    cve_ids.push(cve);
                }
            }
        }
        merge_advisory_ids(
            &mut cve_ids,
            std::iter::once(vuln_id).chain(m.related_vulnerabilities.iter().map(|r| r.id.as_str())),
        );

        let rule = text(cve_ids.first().map(String::as_str).unwrap_or(vuln_id), 180);
        let mut severity = severity_from_label(&m.vulnerability.severity);
        if severity == Severity::Unknown {
            for rel_v in &m.related_vulnerabilities {
                let s = severity_from_label(&rel_v.severity);
                if s != Severity::Unknown {
                    severity = s;
                    break;
                }
            }
        }

        let fixed_version = {
            let versions: Vec<String> = m
                .vulnerability
                .fix
                .versions
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            (!versions.is_empty()).then(|| text(&versions.join(", "), 120))
        };

        let desc_raw = if !m.vulnerability.description.trim().is_empty() {
            m.vulnerability.description.trim().to_owned()
        } else {
            m.related_vulnerabilities
                .iter()
                .find_map(|r| {
                    let d = r.description.trim();
                    (!d.is_empty()).then(|| d.to_owned())
                })
                .unwrap_or_else(|| format!("{rule} in {pkg_name}"))
        };
        let references = sanitize_references(
            std::iter::once(m.vulnerability.data_source.as_str())
                .chain(m.vulnerability.urls.iter().map(String::as_str))
                .chain(
                    m.related_vulnerabilities
                        .iter()
                        .flat_map(|r| r.urls.iter().map(String::as_str)),
                ),
            MAX_REFERENCES,
        );

        let title = text(&format!("{rule} in {pkg_name}"), 240);
        let description = text(&format!("{pkg_name} {ver_label}. {desc_raw}"), 900);
        let fix = match &fixed_version {
            Some(fv) => format!("Update {pkg_name} to {fv}."),
            None => {
                "Check for a patched version, a mitigation, or a replacement dependency.".into()
            }
        };

        let identity = format!("grype\0{root_str}\0{path}\0{rule}\0{pkg_name}\0{ver_label}");
        findings.push(Finding {
            sarif_source: None,
            fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
            engine: "grype".into(),
            check: Check::Vulnerability,
            severity,
            root: root_str.clone(),
            path,
            line: None,
            end_line: None,
            rule,
            title,
            description,
            fix,
            cve_ids,
            cwe_ids: Vec::new(),
            package_name: Some(pkg_name),
            installed_version,
            fixed_version,
            references,
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: Some(Reachability {
                state: ReachState::DependencyOnly,
                steps: Vec::new(),
                truncated: false,
            }),
            suppressions: Vec::new(),
        });
    }

    Ok(findings)
}

// ---------------------------------------------------------------------------
// Orchestration
// ---------------------------------------------------------------------------

struct ExtraScannerCtx<'a> {
    settings: &'a ScanSettings,
    hints: &'a RuntimeHints,
    timeout: Duration,
    findings: &'a mut Vec<Finding>,
    skipped: &'a mut Vec<EngineNote>,
    progress: Option<&'a ProgressTracker>,
    cancel: &'a CancellationToken,
    truncated: bool,
}

#[derive(Default)]
struct ToolRunStats {
    wall_ms: u64,
    any_ok: bool,
}

async fn run_gosec_for_root(
    bin: &Path,
    scan_root: &Path,
    mod_dir: &Path,
    ctx: &mut ExtraScannerCtx<'_>,
    stats: &mut ToolRunStats,
) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let root_str = scan_root.to_string_lossy().into_owned();
    let label = repo_label(mod_dir);
    if let Some(tracker) = ctx.progress {
        tracker.set_stage(
            ScanStage::Scanning,
            format!("Scanning {label} with gosec"),
            Some("gosec"),
            Some(&root_str),
        );
    }
    let effective_excludes = ctx.settings.effective_excludes_for_root(scan_root);
    let workers = extra_scanner_workers();
    let workers_str = workers.to_string();
    let mut args = vec![
        "-fmt=json".to_owned(),
        "-quiet".to_owned(),
        "-exclude-generated".to_owned(),
        format!("-concurrency={workers_str}"),
        // G701-G710 run full SSA taint analysis duplicating Otto's much faster Verifier +
        // go_cross + Opengrep while adding 10-20s on medium/large Go repositories.
        "-exclude=G701,G702,G703,G704,G705,G706,G707,G708,G709,G710".to_owned(),
        "-severity=medium".to_owned(),
        "-confidence=high".to_owned(),
        // `audit_notes::mark_gosec` always demotes `*_test.go` findings as test code; skipping
        // test compilation avoids loading heavy test-only dependencies (e.g. testcontainers).
        "-tests=false".to_owned(),
    ];
    for dir in gosec_exclude_dirs(&effective_excludes) {
        args.push(format!("-exclude-dir={dir}"));
    }
    args.push("./...".to_owned());

    let path_env = build_tool_path_env(mod_dir, ctx.hints);
    match run_command_with_envs(
        bin,
        &args,
        mod_dir,
        path_env.as_deref(),
        &[("GOMAXPROCS", workers_str.as_str())],
        ctx.timeout,
        ctx.cancel,
    )
    .await?
    {
        Ok(out) => {
            stats.wall_ms += out.wall_ms;
            match parse_gosec_report(&out.stdout, scan_root) {
                Ok(mut parsed) => {
                    stats.any_ok = true;
                    if let Ok(exclude_set) =
                        crate::incremental::exclude_globs_for_patterns(&effective_excludes)
                    {
                        parsed.retain(|f| !exclude_set.is_match(Path::new(&f.path)));
                    }
                    crate::relevance::evaluate_relevance(&mut parsed, ctx.hints);
                    let (root, mut marked) = (scan_root.to_path_buf(), parsed.clone());
                    let work = tokio::task::spawn_blocking(move || {
                        crate::audit_notes::mark_gosec(&root, &mut marked);
                        crate::audit_notes::record::mark(&mut marked);
                        marked
                    });
                    // If the worker stops, every finding stays in the normal list.
                    parsed = work.await.unwrap_or(parsed);
                    ctx.findings.append(&mut parsed);
                    if ctx.findings.len() > MAX_FINDINGS * 2 {
                        ctx.truncated |=
                            crate::report::sort_and_truncate_findings(ctx.findings, MAX_FINDINGS);
                    }
                }
                Err(err) => {
                    if out.status_code != Some(0) {
                        ctx.skipped.push(EngineNote {
                            engine: "gosec".into(),
                            reason: format!("gosec failed on {label}: {err}"),
                            failed: true,
                        });
                    }
                }
            }
        }
        Err(reason) => {
            ctx.skipped.push(EngineNote {
                engine: "gosec".into(),
                reason: format!("gosec on {label}: {reason}"),
                failed: true,
            });
        }
    }
    if let Some(tracker) = ctx.progress {
        tracker.record_extra_step_complete(ctx.findings);
    }
    Ok(())
}

async fn run_gitleaks_for_root(
    bin: &Path,
    root: &Path,
    ctx: &mut ExtraScannerCtx<'_>,
    stats: &mut ToolRunStats,
) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let root_str = root.to_string_lossy().into_owned();
    let label = repo_label(root);
    if let Some(tracker) = ctx.progress {
        tracker.set_stage(
            ScanStage::Scanning,
            format!("Scanning {label} with gitleaks"),
            Some("gitleaks"),
            Some(&root_str),
        );
    }
    let Ok(tmp) = tempfile::tempdir() else {
        ctx.skipped.push(EngineNote {
            engine: "gitleaks".into(),
            reason: format!("gitleaks on {label}: could not create temporary report dir."),
            failed: true,
        });
        if let Some(tracker) = ctx.progress {
            tracker.record_extra_step_complete(ctx.findings);
        }
        return Ok(());
    };
    let report_path = tmp.path().join("gitleaks-report.json");
    let mut args = vec![
        "detect".to_owned(),
        "--source".to_owned(),
        root_str.clone(),
        "--report-format".to_owned(),
        "json".to_owned(),
        "--report-path".to_owned(),
        report_path.to_string_lossy().into_owned(),
        "--redact=100".to_owned(),
        "--no-banner".to_owned(),
        "--exit-code".to_owned(),
        "0".to_owned(),
    ];
    if !root.join(".git").exists() {
        args.push("--no-git".to_owned());
    } else {
        // Bound git-history walk so multi-year monorepos finish in <1s instead of
        // scanning thousands of archived commits on every cold scan.
        args.push("--log-opts=-n 100".to_owned());
    }

    let path_env = build_tool_path_env(root, ctx.hints);
    match run_command_bounded(
        bin,
        &args,
        root,
        path_env.as_deref(),
        ctx.timeout,
        ctx.cancel,
    )
    .await?
    {
        Ok(out) => {
            stats.wall_ms += out.wall_ms;
            let report_bytes = tokio::fs::read(&report_path).await.unwrap_or_default();
            match parse_gitleaks_report(&report_bytes, root) {
                Ok(mut parsed) => {
                    stats.any_ok = true;
                    let effective_excludes = ctx.settings.effective_excludes_for_root(root);
                    let mut all_excludes: Vec<String> = BASE_EXCLUDED_DIRS
                        .iter()
                        .map(|d| format!("**/{d}/**"))
                        .collect();
                    all_excludes.extend(effective_excludes);
                    if let Ok(exclude_set) =
                        crate::incremental::exclude_globs_for_patterns(&all_excludes)
                    {
                        parsed.retain(|f| !exclude_set.is_match(Path::new(&f.path)));
                    }
                    crate::relevance::evaluate_relevance(&mut parsed, ctx.hints);
                    ctx.findings.append(&mut parsed);
                    if ctx.findings.len() > MAX_FINDINGS * 2 {
                        ctx.truncated |=
                            crate::report::sort_and_truncate_findings(ctx.findings, MAX_FINDINGS);
                    }
                }
                Err(err) => {
                    ctx.skipped.push(EngineNote {
                        engine: "gitleaks".into(),
                        reason: format!("gitleaks failed on {label}: {err}"),
                        failed: true,
                    });
                }
            }
        }
        Err(reason) => {
            ctx.skipped.push(EngineNote {
                engine: "gitleaks".into(),
                reason: format!("gitleaks on {label}: {reason}"),
                failed: true,
            });
        }
    }
    if let Some(tracker) = ctx.progress {
        tracker.record_extra_step_complete(ctx.findings);
    }
    Ok(())
}

async fn run_osv_scanner_for_root(
    bin: &Path,
    root: &Path,
    ctx: &mut ExtraScannerCtx<'_>,
    stats: &mut ToolRunStats,
) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let root_str = root.to_string_lossy().into_owned();
    let label = repo_label(root);
    if let Some(tracker) = ctx.progress {
        tracker.set_stage(
            ScanStage::Scanning,
            format!("Scanning {label} dependencies with osv-scanner"),
            Some("osv-scanner"),
            Some(&root_str),
        );
    }
    let args = vec![
        "scan".to_owned(),
        "--format".to_owned(),
        "json".to_owned(),
        "-r".to_owned(),
        root_str.clone(),
    ];
    let path_env = build_tool_path_env(root, ctx.hints);
    match run_command_bounded(
        bin,
        &args,
        root,
        path_env.as_deref(),
        ctx.timeout,
        ctx.cancel,
    )
    .await?
    {
        Ok(out) => {
            stats.wall_ms += out.wall_ms;
            if out.status_code == Some(128) && out.stdout.is_empty() {
                // Exit 128 in osv-scanner means no supported lockfiles were found.
                stats.any_ok = true;
            } else {
                match parse_osv_scanner_report(&out.stdout, root) {
                    Ok(mut parsed) => {
                        stats.any_ok = true;
                        let effective_excludes = ctx.settings.effective_excludes_for_root(root);
                        if let Ok(exclude_set) =
                            crate::incremental::exclude_globs_for_patterns(&effective_excludes)
                        {
                            parsed.retain(|f| !exclude_set.is_match(Path::new(&f.path)));
                        }
                        crate::relevance::evaluate_relevance(&mut parsed, ctx.hints);
                        ctx.findings.append(&mut parsed);
                        if ctx.findings.len() > MAX_FINDINGS * 2 {
                            ctx.truncated |= crate::report::sort_and_truncate_findings(
                                ctx.findings,
                                MAX_FINDINGS,
                            );
                        }
                    }
                    Err(err) => {
                        if !matches!(out.status_code, Some(0) | Some(128)) {
                            ctx.skipped.push(EngineNote {
                                engine: "osv-scanner".into(),
                                reason: format!("osv-scanner failed on {label}: {err}"),
                                failed: true,
                            });
                        }
                    }
                }
            }
        }
        Err(reason) => {
            ctx.skipped.push(EngineNote {
                engine: "osv-scanner".into(),
                reason: format!("osv-scanner on {label}: {reason}"),
                failed: true,
            });
        }
    }
    if let Some(tracker) = ctx.progress {
        tracker.record_extra_step_complete(ctx.findings);
    }
    Ok(())
}

fn cargo_audit_db_is_fresh() -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    let db_dir = PathBuf::from(home).join(".cargo").join("advisory-db");
    let git_dir = db_dir.join(".git");
    if !git_dir.is_dir() {
        return false;
    }
    let stamp = git_dir.join("FETCH_HEAD");
    let meta = std::fs::metadata(&stamp).or_else(|_| std::fs::metadata(&git_dir));
    meta.ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(6 * 3600))
}

async fn run_cargo_audit_for_root(
    bin: &Path,
    root: &Path,
    ctx: &mut ExtraScannerCtx<'_>,
    stats: &mut ToolRunStats,
) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let root_str = root.to_string_lossy().into_owned();
    let label = repo_label(root);
    if let Some(tracker) = ctx.progress {
        tracker.set_stage(
            ScanStage::Scanning,
            format!("Auditing {label} Cargo.lock with cargo-audit"),
            Some("cargo-audit"),
            Some(&root_str),
        );
    }
    let lockfile = root.join("Cargo.lock");
    let mut args = vec!["audit".to_owned(), "--json".to_owned()];
    if cargo_audit_db_is_fresh() {
        args.push("--no-fetch".to_owned());
        args.push("--stale".to_owned());
    }
    args.push("-f".to_owned());
    args.push(lockfile.to_string_lossy().into_owned());
    let path_env = build_tool_path_env(root, ctx.hints);
    match run_command_bounded(
        bin,
        &args,
        root,
        path_env.as_deref(),
        ctx.timeout,
        ctx.cancel,
    )
    .await?
    {
        Ok(out) => {
            stats.wall_ms += out.wall_ms;
            match parse_cargo_audit_report(&out.stdout, root, "Cargo.lock") {
                Ok(mut parsed) => {
                    stats.any_ok = true;
                    if !ctx.settings.include_tests {
                        if let Ok(root_canon) = std::fs::canonicalize(root) {
                            if let Some(graph) = crate::sca_graph::load_lockfile_graph(
                                &root_canon,
                                "Cargo.lock",
                                &lockfile,
                                crate::sca_graph::LockfileEcosystem::Cargo,
                            ) {
                                parsed.retain(|f| {
                                    let Some(pkg) = f.package_name.as_deref() else {
                                        return true;
                                    };
                                    let key = pkg.to_ascii_lowercase().replace('_', "-");
                                    let matching: Vec<_> = graph
                                        .nodes
                                        .iter()
                                        .filter(|n| {
                                            !n.is_root
                                                && n.name.to_ascii_lowercase().replace('_', "-")
                                                    == key
                                        })
                                        .collect();
                                    matching.is_empty() || matching.iter().any(|n| !n.is_dev)
                                });
                            }
                        }
                    }
                    crate::relevance::evaluate_relevance(&mut parsed, ctx.hints);
                    ctx.findings.append(&mut parsed);
                    if ctx.findings.len() > MAX_FINDINGS * 2 {
                        ctx.truncated |=
                            crate::report::sort_and_truncate_findings(ctx.findings, MAX_FINDINGS);
                    }
                }
                Err(err) => {
                    if out.status_code != Some(0) {
                        ctx.skipped.push(EngineNote {
                            engine: "cargo-audit".into(),
                            reason: format!("cargo-audit failed on {label}: {err}"),
                            failed: true,
                        });
                    }
                }
            }
        }
        Err(reason) => {
            ctx.skipped.push(EngineNote {
                engine: "cargo-audit".into(),
                reason: format!("cargo-audit on {label}: {reason}"),
                failed: true,
            });
        }
    }
    if let Some(tracker) = ctx.progress {
        tracker.record_extra_step_complete(ctx.findings);
    }
    Ok(())
}

async fn run_grype_for_root(
    bin: &Path,
    root: &Path,
    ctx: &mut ExtraScannerCtx<'_>,
    stats: &mut ToolRunStats,
) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let root_str = root.to_string_lossy().into_owned();
    let label = repo_label(root);
    if let Some(tracker) = ctx.progress {
        tracker.set_stage(
            ScanStage::Scanning,
            format!("Scanning {label} dependencies with grype"),
            Some("grype"),
            Some(&root_str),
        );
    }
    let args = vec![
        format!("dir:{root_str}"),
        "-o".to_owned(),
        "json".to_owned(),
    ];
    let path_env = build_tool_path_env(root, ctx.hints);
    match run_command_bounded(
        bin,
        &args,
        root,
        path_env.as_deref(),
        ctx.timeout,
        ctx.cancel,
    )
    .await?
    {
        Ok(out) => {
            stats.wall_ms += out.wall_ms;
            match parse_grype_report(&out.stdout, root) {
                Ok(mut parsed) => {
                    stats.any_ok = true;
                    let effective_excludes = ctx.settings.effective_excludes_for_root(root);
                    if let Ok(exclude_set) =
                        crate::incremental::exclude_globs_for_patterns(&effective_excludes)
                    {
                        parsed.retain(|f| !exclude_set.is_match(Path::new(&f.path)));
                    }
                    crate::relevance::evaluate_relevance(&mut parsed, ctx.hints);
                    ctx.findings.append(&mut parsed);
                    if ctx.findings.len() > MAX_FINDINGS * 2 {
                        ctx.truncated |=
                            crate::report::sort_and_truncate_findings(ctx.findings, MAX_FINDINGS);
                    }
                }
                Err(err) => {
                    if out.status_code != Some(0) {
                        ctx.skipped.push(EngineNote {
                            engine: "grype".into(),
                            reason: format!("grype failed on {label}: {err}"),
                            failed: true,
                        });
                    }
                }
            }
        }
        Err(reason) => {
            ctx.skipped.push(EngineNote {
                engine: "grype".into(),
                reason: format!("grype on {label}: {reason}"),
                failed: true,
            });
        }
    }
    if let Some(tracker) = ctx.progress {
        tracker.record_extra_step_complete(ctx.findings);
    }
    Ok(())
}

async fn run_govulncheck_for_root(
    bin: &Path,
    args: &[String],
    scan_root: &Path,
    mod_dir: &Path,
    ctx: &mut ExtraScannerCtx<'_>,
    stats: &mut ToolRunStats,
) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let root_str = scan_root.to_string_lossy().into_owned();
    let label = repo_label(mod_dir);
    if let Some(tracker) = ctx.progress {
        tracker.set_stage(
            ScanStage::Scanning,
            format!("Checking Go reachability in {label} with govulncheck"),
            Some("govulncheck"),
            Some(&root_str),
        );
    }
    let path_env = build_tool_path_env(mod_dir, ctx.hints);
    // The report covers one build. A service that only compiles for Linux, or whose tests
    // don't compile, still gets an answer for the build that does load.
    let without_tests: Vec<String> = args.iter().filter(|a| *a != "-test").cloned().collect();
    let (mut tests, mut linux) = (without_tests.len() < args.len(), false);
    let mut failure = None;
    loop {
        let build_args = if tests { args } else { &without_tests };
        let target = linux.then_some(("GOOS", "linux"));
        match run_command_with_env(
            bin,
            build_args,
            mod_dir,
            path_env.as_deref(),
            target,
            ctx.timeout,
            ctx.cancel,
        )
        .await?
        {
            Ok(out) => {
                stats.wall_ms += out.wall_ms;
                let report = parse_govulncheck_stream(&out.stdout);
                if out.status_code == Some(0) && report.complete {
                    stats.any_ok = true;
                    failure = None;
                    let downgraded = apply_govulncheck_reachability_for_module(
                        ctx.findings,
                        scan_root,
                        mod_dir,
                        &report,
                    );
                    let added = add_govulncheck_findings(ctx.findings, scan_root, mod_dir, &report);
                    tracing::debug!(
                        root = %root_str,
                        module = %mod_dir.display(),
                        downgraded,
                        added,
                        "govulncheck reachability enrichment finished"
                    );
                    break;
                }
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stderr_msg = text(stderr.trim(), 200);
                failure.get_or_insert(if stderr_msg.is_empty() {
                    format!(
                        "govulncheck failed on {label} (exit {:?}).",
                        out.status_code
                    )
                } else {
                    format!("govulncheck failed on {label}: {stderr_msg}")
                });
                // A C library this machine doesn't have is missing from every build.
                if out.status_code == Some(0)
                    || stderr.contains("pkg-config")
                    || stderr.contains("missing go.sum entry")
                    || stderr.contains("no required module provides package")
                {
                    break;
                }
                if tests && (linux || stderr.contains("_test.go")) {
                    tests = false;
                } else if !linux {
                    linux = true;
                } else {
                    break;
                }
            }
            // It didn't start or ran out of time: another build would do the same.
            Err(reason) => {
                failure.get_or_insert(format!("govulncheck on {label}: {reason}"));
                break;
            }
        }
    }
    if let Some(reason) = failure {
        ctx.skipped.push(EngineNote {
            engine: "govulncheck".into(),
            reason,
            failed: true,
        });
    }
    if let Some(tracker) = ctx.progress {
        tracker.record_extra_step_complete(ctx.findings);
    }
    Ok(())
}

/// Collected results from running optional extra scanners concurrently with primary engines.
/// `govulncheck_reports` are held separately so their enrichment runs AFTER all SCA findings
/// (Trivy, `otto-advisories`, `osv-scanner`, `grype`) have merged.
#[derive(Default)]
pub(crate) struct ExtraScannersOutcome {
    pub(crate) runs: Vec<EngineRun>,
    pub(crate) findings: Vec<Finding>,
    pub(crate) skipped: Vec<EngineNote>,
    pub(crate) govulncheck_reports:
        Vec<(PathBuf, PathBuf, crate::reachability::go::GovulncheckReport)>,
    pub(crate) truncated: bool,
}

impl ExtraScannersOutcome {
    /// Apply pre-collected `govulncheck` reachability & finding additions onto merged SCA findings.
    pub(crate) fn apply_govulncheck_reports(self, findings: &mut Vec<Finding>) {
        for (scan_root, mod_dir, report) in self.govulncheck_reports {
            let downgraded =
                apply_govulncheck_reachability_for_module(findings, &scan_root, &mod_dir, &report);
            let added = add_govulncheck_findings(findings, &scan_root, &mod_dir, &report);
            tracing::debug!(
                root = %scan_root.display(),
                module = %mod_dir.display(),
                downgraded,
                added,
                "govulncheck reachability enrichment finished"
            );
        }
    }
}

/// Execute all applicable extra scanners (`gosec`, `gitleaks`, `osv-scanner`, `cargo-audit`,
/// `grype`, `govulncheck`) concurrently without touching `findings` yet, so callers can overlap
/// them directly with Trivy & Opengrep.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_extra_scanners_concurrent(
    engines: &ExtraScannerEngines<'_>,
    roots: &[PathBuf],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    cancel: &CancellationToken,
) -> Result<ExtraScannersOutcome> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let timeout = Duration::from_secs(u64::from(settings.timeout_secs).min(MAX_TOOL_TIMEOUT_SECS));
    let discovered_go_modules: Vec<(PathBuf, PathBuf)> = match index {
        Some(idx) => {
            let mut mods = Vec::new();
            for root in roots {
                if let Some(root_idx) = idx.get(root) {
                    for mod_dir in &root_idx.go_module_dirs {
                        mods.push((root.clone(), mod_dir.clone()));
                    }
                }
            }
            mods
        }
        None => discover_go_module_roots(roots, settings),
    };
    let go_mod_dirs: Vec<&PathBuf> = discovered_go_modules.iter().map(|(_, m)| m).collect();
    let want_govulncheck =
        settings.checks.contains(&Check::Vulnerability) && !go_mod_dirs.is_empty();
    let want_gosec = settings.checks.contains(&Check::Sast) && !go_mod_dirs.is_empty();
    let want_gitleaks = settings.checks.contains(&Check::Secret) && !roots.is_empty();
    let cargo_audit_roots: Vec<&PathBuf> = if settings.checks.contains(&Check::Vulnerability) {
        roots
            .iter()
            .filter(|r| {
                index
                    .and_then(|idx| idx.get(r))
                    .map_or_else(|| r.join("Cargo.lock").is_file(), |ri| ri.has_cargo_lock)
            })
            .collect()
    } else {
        Vec::new()
    };
    let osv_scanner_bin = if settings.checks.contains(&Check::Vulnerability) && !roots.is_empty() {
        find_binary("osv-scanner")
    } else {
        None
    };
    let cargo_audit_bin = if !cargo_audit_roots.is_empty() {
        find_binary("cargo-audit")
    } else {
        None
    };
    let grype_bin = if settings.checks.contains(&Check::Vulnerability) && !roots.is_empty() {
        find_binary("grype")
    } else {
        None
    };

    // Resolve managed tools concurrently instead of serially.
    let (govuln_res, gosec_res, gitleaks_res) = tokio::join!(
        async {
            if want_govulncheck {
                resolve_govulncheck(
                    engines.toolchains,
                    &go_mod_dirs,
                    hints,
                    timeout,
                    None,
                    cancel,
                )
                .await
                .map(Some)
            } else {
                Ok(None)
            }
        },
        async {
            if want_gosec {
                resolve_managed_github_tool(engines.gosec, "gosec", timeout, None, cancel)
                    .await
                    .map(Some)
            } else {
                Ok(None)
            }
        },
        async {
            if want_gitleaks {
                resolve_managed_github_tool(engines.gitleaks, "gitleaks", timeout, None, cancel)
                    .await
                    .map(Some)
            } else {
                Ok(None)
            }
        },
    );

    let mut outcome = ExtraScannersOutcome::default();
    let govulncheck_tool = match govuln_res? {
        Some(Ok(tool)) => Some(tool),
        Some(Err(reason)) => {
            outcome.skipped.push(EngineNote {
                engine: "govulncheck".into(),
                reason,
                failed: false,
            });
            None
        }
        None => None,
    };
    let gosec_tool = match gosec_res? {
        Some(Ok(tool)) => Some(tool),
        Some(Err(reason)) => {
            outcome.skipped.push(EngineNote {
                engine: "gosec".into(),
                reason,
                failed: false,
            });
            None
        }
        None => None,
    };
    let gitleaks_tool = match gitleaks_res? {
        Some(Ok(tool)) => Some(tool),
        Some(Err(reason)) => {
            outcome.skipped.push(EngineNote {
                engine: "gitleaks".into(),
                reason,
                failed: false,
            });
            None
        }
        None => None,
    };

    let toolchains = engines.toolchains;
    let db_bucket = vuln_db_bucket_6h();

    // Execute all 6 extra scanner families concurrently, with per-module / per-root result
    // caching and bounded multi-root/multi-module parallelism.
    let (gosec_out, gitleaks_out, osv_out, cargo_out, grype_out, govuln_out) = tokio::join!(
        concurrent::run_gosec_batch(
            gosec_tool,
            &discovered_go_modules,
            settings,
            hints,
            index,
            toolchains,
            timeout,
            cancel,
        ),
        concurrent::run_gitleaks_batch(
            gitleaks_tool,
            roots,
            settings,
            hints,
            index,
            toolchains,
            timeout,
            cancel,
        ),
        concurrent::run_osv_batch(
            osv_scanner_bin,
            roots,
            settings,
            hints,
            index,
            toolchains,
            db_bucket,
            timeout,
            cancel,
        ),
        concurrent::run_cargo_audit_batch(
            cargo_audit_bin,
            &cargo_audit_roots,
            settings,
            hints,
            index,
            toolchains,
            timeout,
            cancel,
        ),
        concurrent::run_grype_batch(
            grype_bin, roots, settings, hints, index, toolchains, db_bucket, timeout, cancel,
        ),
        concurrent::run_govuln_batch(
            govulncheck_tool,
            &discovered_go_modules,
            settings,
            hints,
            index,
            toolchains,
            db_bucket,
            timeout,
            cancel,
        ),
    );

    for res in [gosec_out, gitleaks_out, osv_out, cargo_out, grype_out] {
        let (run, mut f, mut s, t) = res?;
        if let Some(r) = run {
            outcome.runs.push(r);
        }
        outcome.findings.append(&mut f);
        outcome.skipped.append(&mut s);
        outcome.truncated |= t;
    }
    let (govuln_run, govuln_reports, mut govuln_skipped) = govuln_out?;
    if let Some(r) = govuln_run {
        outcome.runs.push(r);
    }
    outcome.govulncheck_reports = govuln_reports;
    outcome.skipped.append(&mut govuln_skipped);

    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
async fn collect_govulncheck_for_module(
    bin: &Path,
    args: &[String],
    mod_dir: &Path,
    hints: &RuntimeHints,
    skip_module_probe: bool,
    timeout: Duration,
    cancel: &CancellationToken,
    skipped: &mut Vec<EngineNote>,
    stats: &mut ToolRunStats,
) -> Result<Option<(crate::reachability::go::GovulncheckReport, Vec<u8>)>> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let label = repo_label(mod_dir);
    let path_env = build_tool_path_env(mod_dir, hints);
    let workers_str = extra_scanner_workers().to_string();
    // Fast 75ms module-level pre-check when the static Go VulnDB index wasn't available:
    // if govulncheck reports zero advisories for `go.mod` + Go stdlib, skip the 10-20s
    // full SSA symbol build completely.
    // Note: `govulncheck -scan=module` rejects package patterns (`./...`) with exit 2.
    if !cfg!(test) && !skip_module_probe {
        let probe_args = vec!["-scan=module".to_owned(), "-json".to_owned()];
        if let Ok(Ok(probe)) = run_command_with_envs(
            bin,
            &probe_args,
            mod_dir,
            path_env.as_deref(),
            &[("GOMAXPROCS", workers_str.as_str())],
            timeout.min(Duration::from_secs(20)),
            cancel,
        )
        .await
        {
            if probe.status_code == Some(0) {
                let mut saw_module_cfg = false;
                let mut saw_finding = false;
                let mut valid = true;
                for item in serde_json::Deserializer::from_slice(&probe.stdout).into_iter::<Value>()
                {
                    let Ok(v) = item else {
                        valid = false;
                        break;
                    };
                    if let Some(cfg) = v.get("config") {
                        saw_module_cfg = cfg["scan_level"] == "module";
                    } else if v.get("finding").is_some() {
                        saw_finding = true;
                        break;
                    }
                }
                if valid && saw_module_cfg && !saw_finding {
                    stats.wall_ms += probe.wall_ms;
                    stats.any_ok = true;
                    const EMPTY_SYMBOL: &[u8] =
                        br#"{"config":{"scan_mode":"source","scan_level":"symbol"}}"#;
                    return Ok(Some((
                        parse_govulncheck_stream(EMPTY_SYMBOL),
                        EMPTY_SYMBOL.to_vec(),
                    )));
                }
            }
        }
    }
    let without_tests: Vec<String> = args.iter().filter(|a| *a != "-test").cloned().collect();
    let (mut tests, mut linux) = (without_tests.len() < args.len(), false);
    let mut failure = None;
    loop {
        let build_args = if tests { args } else { &without_tests };
        let mut envs: Vec<(&str, &str)> = vec![("GOMAXPROCS", workers_str.as_str())];
        if linux {
            envs.push(("GOOS", "linux"));
        }
        match run_command_with_envs(
            bin,
            build_args,
            mod_dir,
            path_env.as_deref(),
            &envs,
            timeout,
            cancel,
        )
        .await?
        {
            Ok(out) => {
                stats.wall_ms += out.wall_ms;
                let report = parse_govulncheck_stream(&out.stdout);
                if out.status_code == Some(0) && report.complete {
                    stats.any_ok = true;
                    return Ok(Some((report, out.stdout)));
                }
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stderr_msg = text(stderr.trim(), 200);
                failure.get_or_insert(if stderr_msg.is_empty() {
                    format!(
                        "govulncheck failed on {label} (exit {:?}).",
                        out.status_code
                    )
                } else {
                    format!("govulncheck failed on {label}: {stderr_msg}")
                });
                if out.status_code == Some(0)
                    || stderr.contains("pkg-config")
                    || stderr.contains("missing go.sum entry")
                    || stderr.contains("no required module provides package")
                {
                    break;
                }
                if tests && (linux || stderr.contains("_test.go")) {
                    tests = false;
                } else if !linux {
                    linux = true;
                } else {
                    break;
                }
            }
            Err(reason) => {
                failure.get_or_insert(format!("govulncheck on {label}: {reason}"));
                break;
            }
        }
    }
    if let Some(reason) = failure {
        skipped.push(EngineNote {
            engine: "govulncheck".into(),
            reason,
            failed: true,
        });
    }
    Ok(None)
}

#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) async fn run_extra_scanners(
    engines: &ExtraScannerEngines<'_>,
    roots: &[PathBuf],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    findings: &mut Vec<Finding>,
    runs: &mut Vec<EngineRun>,
    skipped: &mut Vec<EngineNote>,
    progress: Option<&ProgressTracker>,
    cancel: &CancellationToken,
) -> Result<bool> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let timeout = Duration::from_secs(u64::from(settings.timeout_secs).min(MAX_TOOL_TIMEOUT_SECS));
    let discovered_go_modules = discover_go_module_roots(roots, settings);
    let go_mod_dirs: Vec<&PathBuf> = discovered_go_modules.iter().map(|(_, m)| m).collect();
    // Both `govulncheck` and `gosec` operate across top-level AND nested monorepo
    // `**/go.mod` modules (each `govulncheck` run is strictly scoped to its own
    // module directory so unrelated modules cannot interfere).
    let want_govulncheck =
        settings.checks.contains(&Check::Vulnerability) && !go_mod_dirs.is_empty();
    let want_gosec = settings.checks.contains(&Check::Sast) && !go_mod_dirs.is_empty();
    let want_gitleaks = settings.checks.contains(&Check::Secret) && !roots.is_empty();
    let cargo_audit_roots: Vec<&PathBuf> = if settings.checks.contains(&Check::Vulnerability) {
        roots
            .iter()
            .filter(|r| r.join("Cargo.lock").is_file())
            .collect()
    } else {
        Vec::new()
    };
    let osv_scanner_bin = if settings.checks.contains(&Check::Vulnerability) && !roots.is_empty() {
        find_binary("osv-scanner")
    } else {
        None
    };
    let cargo_audit_bin = if !cargo_audit_roots.is_empty() {
        find_binary("cargo-audit")
    } else {
        None
    };
    let grype_bin = if settings.checks.contains(&Check::Vulnerability) && !roots.is_empty() {
        find_binary("grype")
    } else {
        None
    };

    let govulncheck_tool = if want_govulncheck {
        match resolve_govulncheck(
            engines.toolchains,
            &go_mod_dirs,
            hints,
            timeout,
            progress,
            cancel,
        )
        .await?
        {
            Ok(tool) => Some(tool),
            Err(reason) => {
                skipped.push(EngineNote {
                    engine: "govulncheck".into(),
                    reason,
                    failed: false,
                });
                None
            }
        }
    } else {
        None
    };

    let gosec_tool = if want_gosec {
        match resolve_managed_github_tool(engines.gosec, "gosec", timeout, progress, cancel).await?
        {
            Ok(tool) => Some(tool),
            Err(reason) => {
                skipped.push(EngineNote {
                    engine: "gosec".into(),
                    reason,
                    failed: false,
                });
                None
            }
        }
    } else {
        None
    };

    let gitleaks_tool = if want_gitleaks {
        match resolve_managed_github_tool(engines.gitleaks, "gitleaks", timeout, progress, cancel)
            .await?
        {
            Ok(tool) => Some(tool),
            Err(reason) => {
                skipped.push(EngineNote {
                    engine: "gitleaks".into(),
                    reason,
                    failed: false,
                });
                None
            }
        }
    } else {
        None
    };

    let extra_steps = (if govulncheck_tool.is_some() {
        discovered_go_modules.len()
    } else {
        0
    }) + (if gosec_tool.is_some() {
        go_mod_dirs.len()
    } else {
        0
    }) + (if gitleaks_tool.is_some() {
        roots.len()
    } else {
        0
    }) + (if osv_scanner_bin.is_some() {
        roots.len()
    } else {
        0
    }) + (if cargo_audit_bin.is_some() {
        cargo_audit_roots.len()
    } else {
        0
    }) + (if grype_bin.is_some() { roots.len() } else { 0 });
    if let Some(tracker) = progress {
        if extra_steps > 0 {
            tracker.add_extra_steps(extra_steps as u32);
        }
    }

    let mut ctx = ExtraScannerCtx {
        settings,
        hints,
        timeout,
        findings,
        skipped,
        progress,
        cancel,
        truncated: false,
    };

    // 1. gosec Go AST security scanner (govulncheck runs AFTER osv-scanner & grype so
    //    it enriches Go findings from Trivy, OSV-Scanner, Grype, and govulncheck alike)
    if let Some(tool) = gosec_tool {
        let mut stats = ToolRunStats::default();
        for (scan_root, mod_dir) in &discovered_go_modules {
            run_gosec_for_root(&tool.binary, scan_root, mod_dir, &mut ctx, &mut stats).await?;
        }
        if stats.any_ok {
            runs.push(engine_run_with_version(
                "gosec",
                tool.version,
                stats.wall_ms,
            ));
        }
    }

    // 3. gitleaks secrets + git history scanner
    if let Some(tool) = gitleaks_tool {
        let mut stats = ToolRunStats::default();
        for root in roots {
            run_gitleaks_for_root(&tool.binary, root, &mut ctx, &mut stats).await?;
        }
        if stats.any_ok {
            runs.push(engine_run_with_version(
                "gitleaks",
                tool.version,
                stats.wall_ms,
            ));
        }
    }

    // 4. osv-scanner (optional local SCA binary)
    if let Some(bin) = osv_scanner_bin {
        let mut stats = ToolRunStats::default();
        for root in roots {
            run_osv_scanner_for_root(&bin, root, &mut ctx, &mut stats).await?;
        }
        if stats.any_ok {
            runs.push(engine_run_with_version(
                "osv-scanner",
                local_engine_version("local"),
                stats.wall_ms,
            ));
        }
    }

    // 5. cargo-audit (optional local RustSec scanner, only when Cargo.lock exists)
    if let Some(bin) = cargo_audit_bin {
        let mut stats = ToolRunStats::default();
        for root in &cargo_audit_roots {
            run_cargo_audit_for_root(&bin, root, &mut ctx, &mut stats).await?;
        }
        if stats.any_ok {
            runs.push(engine_run_with_version(
                "cargo-audit",
                local_engine_version("local"),
                stats.wall_ms,
            ));
        }
    }

    // 6. grype (optional local Anchore Grype SCA scanner)
    if let Some(bin) = grype_bin {
        let mut stats = ToolRunStats::default();
        for root in roots {
            run_grype_for_root(&bin, root, &mut ctx, &mut stats).await?;
        }
        if stats.any_ok {
            runs.push(engine_run_with_version(
                "grype",
                local_engine_version("local"),
                stats.wall_ms,
            ));
        }
    }

    // 7. govulncheck reachability enrichment (top-level + nested monorepo `**/go.mod`,
    //    enriching findings from Trivy, OSV-Scanner, Grype, and govulncheck alike)
    if let Some(tool) = govulncheck_tool {
        let mut stats = ToolRunStats::default();
        let mut args = vec!["-json".to_owned()];
        if ctx.settings.include_tests {
            args.push("-test".to_owned());
        }
        args.push("./...".to_owned());

        for (scan_root, mod_dir) in &discovered_go_modules {
            run_govulncheck_for_root(
                &tool.binary,
                &args,
                scan_root,
                mod_dir,
                &mut ctx,
                &mut stats,
            )
            .await?;
        }
        if stats.any_ok {
            runs.push(engine_run_with_version(
                "govulncheck",
                tool.version,
                stats.wall_ms,
            ));
        }
    }

    Ok(ctx.truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_go_vuln(
        root: &str,
        rule: &str,
        severity: Severity,
        relevance: Option<FindingRelevance>,
    ) -> Finding {
        Finding {
            fingerprint: format!("fp-{rule}"),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity,
            root: root.into(),
            path: "go.mod".into(),
            line: None,
            end_line: None,
            sarif_source: None,
            rule: rule.into(),
            title: format!("Vuln {rule}"),
            description: "Go dependency vulnerability".into(),
            fix: "Upgrade module".into(),
            cve_ids: vec![rule.into()],
            cwe_ids: Vec::new(),
            package_name: Some("golang.org/x/net".into()),
            installed_version: Some("v0.10.0".into()),
            fixed_version: Some("v0.23.0".into()),
            references: Vec::new(),
            original_severity: None,
            relevance,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    #[test]
    fn govulncheck_lowers_uncalled_one_level_and_preserves_called_and_mitigated() {
        let stream = br#"
{
  "config": { "protocol_version": "v1.0.0", "scan_level":"symbol", "scan_mode":"source" }
}
{
  "osv": {
    "id": "GO-2024-2687",
    "aliases": ["CVE-2023-45288", "GHSA-4v7x-pqxf-cx7m"]
  }
}
{
  "osv": {
    "id": "GO-2024-3000",
    "aliases": ["CVE-2024-9999"]
  }
}
{
  "osv": {
    "id": "GO-2024-3001",
    "aliases": ["CVE-2024-8888"]
  }
}
{
  "finding": {
    "osv": "GO-2024-2687",
    "trace": [
      { "module": "golang.org/x/net", "version": "v0.10.0", "package": "golang.org/x/net/http2" }
    ]
  }
}
{
  "finding": {
    "osv": "GO-2024-3000",
    "trace": [
      { "module": "golang.org/x/net", "version": "v0.10.0" }
    ]
  }
}
{
  "finding": {
    "osv": "GO-2024-3000",
    "trace": [
      { "module": "golang.org/x/net", "package": "golang.org/x/net/http2", "function": "Server.ServeConn" }
    ]
  }
}
{
  "finding": {
    "osv": "GO-2024-3001",
    "trace": [
      { "module": "golang.org/x/net", "version": "v0.10.0" }
    ]
  }
}
"#;
        let report = parse_govulncheck_stream(stream);
        assert!(report.complete);

        let root = Path::new("/ws/api");
        let mut findings = vec![
            sample_go_vuln(
                "/ws/api",
                "CVE-2023-45288",
                Severity::Critical,
                Some(FindingRelevance::Applicable),
            ),
            sample_go_vuln(
                "/ws/api",
                "CVE-2024-9999",
                Severity::High,
                Some(FindingRelevance::Applicable),
            ),
            sample_go_vuln(
                "/ws/api",
                "CVE-2024-8888",
                Severity::Low,
                Some(FindingRelevance::RuntimeMitigated),
            ),
        ];

        let downgraded = apply_govulncheck_reachability(&mut findings, root, &report);
        assert_eq!(downgraded, 1);

        // Still actionable: absence in one build is not proof of unreachability.
        assert_eq!(findings[0].severity, Severity::High);
        assert_eq!(findings[0].original_severity, Some(Severity::Critical));
        assert_eq!(findings[0].relevance, Some(FindingRelevance::Applicable));
        assert_eq!(
            findings[0].reachability.as_ref().unwrap().state,
            crate::ReachState::NoCallFound
        );
        assert_eq!(
            findings[1].reachability.as_ref().unwrap().state,
            crate::ReachState::Called
        );
        assert!(findings[0]
            .mitigation_reason
            .as_deref()
            .unwrap()
            .contains("govulncheck"));

        // Symbol-called CVE remains High & Applicable.
        assert_eq!(findings[1].severity, Severity::High);
        assert_eq!(findings[1].original_severity, None);
        assert_eq!(findings[1].relevance, Some(FindingRelevance::Applicable));

        // RuntimeMitigated finding is NOT overwritten.
        assert_eq!(
            findings[2].relevance,
            Some(FindingRelevance::RuntimeMitigated)
        );

        // A subsequent NoCallFound report must NEVER downgrade an already-Called finding.
        let no_call_stream = br#"{"config":{"protocol_version":"v1.0.0","scanner_name":"govulncheck","scanner_version":"v1.1.4","scan_level":"symbol","scan_mode":"source"}}
{"osv":{"id":"GO-2024-2222","aliases":["CVE-2024-2222"]}}
{"finding":{"osv":"GO-2024-2222","trace":[{"module":"github.com/example/called","version":"v2.0.0"}]}}"#;
        let no_call_report = parse_govulncheck_stream(no_call_stream);
        let downgraded2 = apply_govulncheck_reachability(&mut findings, root, &no_call_report);
        assert_eq!(downgraded2, 0);
        assert_eq!(
            findings[1].reachability.as_ref().unwrap().state,
            crate::ReachState::Called,
            "NoCallFound must never overwrite Called"
        );
        assert_eq!(findings[1].severity, Severity::High);
        assert_eq!(findings[1].original_severity, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn govulncheck_retries_a_build_that_only_loads_for_linux_or_without_tests() {
        use std::os::unix::fs::PermissionsExt;
        let run = |script: &'static str| async move {
            let dir = tempfile::tempdir().unwrap();
            let bin = dir.path().join("govulncheck");
            std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let settings = ScanSettings::default();
            let hints = RuntimeHints::default();
            let cancel = CancellationToken::new();
            let (mut findings, mut skipped) = (Vec::new(), Vec::new());
            let mut ctx = ExtraScannerCtx {
                settings: &settings,
                hints: &hints,
                timeout: Duration::from_secs(60),
                findings: &mut findings,
                skipped: &mut skipped,
                progress: None,
                cancel: &cancel,
                truncated: false,
            };
            let mut stats = ToolRunStats::default();
            let args = ["-json".to_owned(), "-test".to_owned(), "./...".to_owned()];
            run_govulncheck_for_root(&bin, &args, dir.path(), dir.path(), &mut ctx, &mut stats)
                .await
                .unwrap();
            (stats.any_ok, skipped.len())
        };
        const REPORT: &str =
            r#"echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'; exit 0"#;
        let ok = (true, 0);
        assert_eq!(run(REPORT).await, ok);
        assert_eq!(
            run(
                r#"[ "$GOOS" = linux ] || { echo "undefined: linux.ProcFS" >&2; exit 1; }
echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'"#
            )
            .await,
            ok
        );
        assert_eq!(
            run(r#"for a in "$@"; do [ "$a" = -test ] && { echo "a_test.go: undefined: Set" >&2; exit 1; }; done
echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'"#)
            .await,
            ok
        );
        // Still broken: one note, not one per attempt.
        assert_eq!(run("echo broken >&2; exit 1").await, (false, 1));
        // A missing C library fails every build, so nothing else is tried: a second run would pass.
        assert_eq!(
            run(r##"[ -e ran ] && { echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'; exit 0; }
        touch ran; echo "# [pkg-config --cflags -- vips]" >&2; exit 1"##)
            .await,
            (false, 1)
        );
        // Only the tests are broken: the next build drops them instead of changing the target.
        assert_eq!(
            run(
                r#"[ "$GOOS" = linux ] && touch linux; [ -e linux ] && exit 1
for a in "$@"; do [ "$a" = -test ] && { echo "a_test.go: undefined: Set" >&2; exit 1; }; done
echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'"#
            )
            .await,
            ok
        );
    }

    #[test]
    fn discover_go_module_roots_finds_nested_modules_and_honors_excludes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("go.mod"), "module root\n").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored_mod/\n").unwrap();
        for sub in [
            "services/api",
            "testdata/fixture",
            "ignored_mod",
            "excluded_mod",
        ] {
            let p = root.join(sub);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("go.mod"), format!("module {sub}\n")).unwrap();
        }
        let settings = ScanSettings {
            excludes: vec!["excluded_mod/**".into()],
            ..Default::default()
        };
        let discovered = discover_go_module_roots(&[root.to_path_buf()], &settings);
        let mod_rels: Vec<String> = discovered
            .iter()
            .map(|(r, m)| {
                assert_eq!(r, root);
                m.strip_prefix(r)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert!(
            mod_rels.contains(&String::new()),
            "root module missing: {mod_rels:?}"
        );
        assert!(
            mod_rels.contains(&"services/api".to_owned()),
            "nested module missing: {mod_rels:?}"
        );
        assert!(!mod_rels.iter().any(|p| p.contains("testdata")));
        assert!(!mod_rels.iter().any(|p| p.contains("ignored_mod")));
        assert!(!mod_rels.iter().any(|p| p.contains("excluded_mod")));
    }

    #[test]
    fn gosec_parses_issues_maps_cwe_confidence_and_never_persists_code_snippets() {
        let json = br#"{
          "Issues": [
            {
              "severity": "HIGH",
              "confidence": "HIGH",
              "cwe": { "id": "89", "url": "https://cwe.mitre.org/data/definitions/89.html" },
              "rule_id": "G201",
              "details": "SQL string formatting",
              "file": "/ws/api/internal/dao/user.go",
              "code": "db.Query(\"SELECT * FROM users WHERE name = \" + secretSqlToken)",
              "line": "42-45",
              "column": "10"
            },
            {
              "severity": "MEDIUM",
              "confidence": "LOW",
              "cwe": { "id": "CWE-327", "url": "javascript:alert(1)" },
              "rule_id": "G401",
              "details": "Use of weak cryptographic primitive",
              "file": "/ws/api/internal/crypto/hash.go",
              "code": "md5.New()",
              "line": "18"
            },
            {
              "severity": "HIGH",
              "confidence": "HIGH",
              "rule_id": "G101",
              "details": "Outside root",
              "file": "/other/repo/leak.go",
              "line": "1"
            }
          ]
        }"#;

        let findings = parse_gosec_report(json, Path::new("/ws/api")).unwrap();
        assert_eq!(findings.len(), 2);

        assert_eq!(findings[0].engine, "gosec");
        assert_eq!(findings[0].check, Check::Sast);
        assert_eq!(findings[0].rule, "G201");
        assert_eq!(findings[0].severity, Severity::High);
        assert_eq!(findings[0].path, "internal/dao/user.go");
        assert_eq!(findings[0].line, Some(42));
        assert_eq!(findings[0].end_line, Some(45));
        assert_eq!(findings[0].cwe_ids, vec!["CWE-89"]);
        assert_eq!(findings[0].relevance, None);
        assert_eq!(
            findings[0].references,
            vec!["https://cwe.mitre.org/data/definitions/89.html"]
        );
        let serialized = serde_json::to_string(&findings).unwrap();
        assert!(!serialized.contains("secretSqlToken"));
        assert!(!serialized.contains("md5.New"));

        assert_eq!(findings[1].rule, "G401");
        assert_eq!(findings[1].cwe_ids, vec!["CWE-327"]);
        assert_eq!(findings[1].relevance, Some(FindingRelevance::LowConfidence));
        assert!(findings[1].references.is_empty());
    }

    #[test]
    fn gitleaks_parses_workspace_and_history_findings_and_never_persists_secrets() {
        let json = br#"[
          {
            "RuleID": "aws-access-token",
            "Description": "AWS Access Token",
            "File": "config/prod.env",
            "StartLine": 12,
            "EndLine": 12,
            "Secret": "AKIAIOSFODNN7EXAMPLE_SUPER_SECRET",
            "Match": "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE_SUPER_SECRET",
            "Commit": "a1b2c3d4e5f6789012345678901234567890abcd"
          },
          {
            "RuleID": "generic-api-key",
            "Description": "Generic API Key",
            "File": "src/client.go",
            "StartLine": 7,
            "EndLine": 7,
            "Secret": "sk_live_never_persist_this_token",
            "Match": "apiKey := \"sk_live_never_persist_this_token\"",
            "Commit": ""
          }
        ]"#;

        let findings = parse_gitleaks_report(json, Path::new("/ws/api")).unwrap();
        assert_eq!(findings.len(), 2);

        assert_eq!(findings[0].engine, "gitleaks");
        assert_eq!(findings[0].check, Check::Secret);
        assert_eq!(findings[0].severity, Severity::High);
        assert_eq!(findings[0].rule, "aws-access-token");
        assert_eq!(findings[0].path, "config/prod.env");
        assert_eq!(findings[0].line, Some(12));
        assert!(findings[0].description.contains("commit a1b2c3d4"));

        assert_eq!(findings[1].rule, "generic-api-key");
        assert!(findings[1].description.contains("workspace"));

        let serialized = serde_json::to_string(&findings).unwrap();
        assert!(!serialized.contains("AKIAIOSFODNN7EXAMPLE_SUPER_SECRET"));
        assert!(!serialized.contains("sk_live_never_persist_this_token"));
    }

    #[test]
    fn parse_govulncheck_version_extracts_semver_or_falls_back() {
        let out = b"Go: go1.23.4\nScanner: govulncheck@v1.1.4\nDB: https://vuln.go.dev\n";
        assert_eq!(parse_govulncheck_version_output(out), "1.1.4");
        assert_eq!(parse_govulncheck_version_output(b""), "managed");
    }

    #[tokio::test]
    async fn govulncheck_status_reads_managed_engine_json_when_binary_is_executable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(govulncheck_status(dir.path()).await.is_none());

        let bin = govulncheck_managed_binary(dir.path());
        tokio::fs::create_dir_all(bin.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&bin, b"#!/bin/sh\nexit 0\n")
            .await
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))
                .await
                .unwrap();
        }
        let expected = local_engine_version("1.1.4");
        write_json(&govulncheck_dir(dir.path()).join("engine.json"), &expected)
            .await
            .unwrap();

        let status = govulncheck_status(dir.path()).await.expect("status");
        assert_eq!(status.version, "1.1.4");
    }

    #[test]
    fn gosec_and_gitleaks_engine_kinds_use_expected_macos_tarballs() {
        let tools = tempfile::tempdir().unwrap();
        let gosec = Engine::new(tools.path(), crate::engine::EngineKind::Gosec);
        let gitleaks = Engine::new(tools.path(), crate::engine::EngineKind::Gitleaks);
        assert!(gosec.dir().ends_with("security-gosec"));
        assert!(gitleaks.dir().ends_with("security-gitleaks"));
        assert_eq!(crate::engine::EngineKind::Gosec.name(), "gosec");
        assert_eq!(crate::engine::EngineKind::Gitleaks.name(), "gitleaks");
    }

    #[test]
    fn discover_go_module_roots_includes_top_level_and_nested_monorepo_modules() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("top");
        let nested_only = dir.path().join("monorepo");
        std::fs::create_dir_all(&top).unwrap();
        std::fs::create_dir_all(nested_only.join("services/api")).unwrap();
        std::fs::write(top.join("go.mod"), "module example.com/top\n").unwrap();
        std::fs::write(
            nested_only.join("services/api/go.mod"),
            "module example.com/api\n",
        )
        .unwrap();

        let roots = vec![top.clone(), nested_only.clone()];
        // Both govulncheck and gosec discover top-level AND nested monorepo `**/go.mod` modules.
        let discovered = discover_go_module_roots(&roots, &ScanSettings::default());
        assert!(discovered.iter().any(|(r, m)| r == &top && m == &top));
        assert!(discovered
            .iter()
            .any(|(r, m)| r == &nested_only && m == &nested_only.join("services/api")));
    }

    #[test]
    fn parse_osv_scanner_report_extracts_aliases_fixed_version_and_severity() {
        let json = br#"{
          "results": [
            {
              "source": { "path": "/repo/ui/package-lock.json", "type": "lockfile" },
              "packages": [
                {
                  "package": { "name": "fflate", "version": "0.8.3", "ecosystem": "npm" },
                  "vulnerabilities": [
                    {
                      "id": "GHSA-9999-aaaa-bbbb",
                      "aliases": ["CVE-2025-1234"],
                      "summary": "Denial of service in fflate",
                      "details": "Crafted archive causes excessive memory allocation.",
                      "database_specific": {
                        "severity": "HIGH",
                        "cwe_ids": ["CWE-400"]
                      },
                      "affected": [
                        {
                          "package": { "name": "fflate", "ecosystem": "npm" },
                          "ranges": [
                            { "events": [{ "introduced": "0" }, { "fixed": "0.8.4" }] }
                          ]
                        }
                      ],
                      "references": [
                        { "url": "https://github.com/advisories/GHSA-9999-aaaa-bbbb" }
                      ]
                    }
                  ],
                  "groups": [
                    { "ids": ["GHSA-9999-aaaa-bbbb"], "max_severity": "7.5" }
                  ]
                }
              ]
            }
          ]
        }"#;

        let findings = parse_osv_scanner_report(json, Path::new("/repo")).unwrap();
        assert_eq!(findings.len(), 1);
        let f = &findings[0];
        assert_eq!(f.engine, "osv-scanner");
        assert_eq!(f.check, Check::Vulnerability);
        assert_eq!(f.severity, Severity::High);
        assert_eq!(f.path, "ui/package-lock.json");
        assert_eq!(f.rule, "CVE-2025-1234");
        assert_eq!(f.cve_ids, vec!["CVE-2025-1234", "GHSA-9999-aaaa-bbbb"]);
        assert_eq!(f.cwe_ids, vec!["CWE-400"]);
        assert_eq!(f.package_name.as_deref(), Some("fflate"));
        assert_eq!(f.installed_version.as_deref(), Some("0.8.3"));
        assert_eq!(f.fixed_version.as_deref(), Some("0.8.4"));
        assert_eq!(f.references.len(), 1);
    }

    #[test]
    fn parse_cargo_audit_report_extracts_vulns_and_unsound_unmaintained_yanked() {
        let json = br#"{
          "vulnerabilities": {
            "found": true,
            "count": 1,
            "list": [
              {
                "advisory": {
                  "id": "RUSTSEC-2024-0336",
                  "title": "rustls infinite loop on malformed message",
                  "description": "Peer can trigger infinite loop during handshake.",
                  "url": "https://rustsec.org/advisories/RUSTSEC-2024-0336",
                  "aliases": ["CVE-2024-32650", "GHSA-6g7w-8wpp-frhj"],
                  "cvss": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:H"
                },
                "versions": { "patched": [">=0.23.5", ">=0.22.4"] },
                "package": { "name": "rustls", "version": "0.22.3" }
              }
            ]
          },
          "warnings": {
            "unsound": [
              {
                "kind": "unsound",
                "package": { "name": "bad-crate", "version": "0.1.0" },
                "advisory": {
                  "id": "RUSTSEC-2025-0001",
                  "title": "Memory unsoundness in bad-crate",
                  "description": "Use-after-free in safe API.",
                  "aliases": []
                },
                "versions": { "patched": [">=0.2.0"] }
              }
            ],
            "unmaintained": [
              {
                "kind": "unmaintained",
                "package": { "name": "serde_yaml", "version": "0.9.34" },
                "advisory": {
                  "id": "RUSTSEC-2024-0320",
                  "title": "serde_yaml is deprecated",
                  "description": "No longer maintained.",
                  "aliases": []
                }
              }
            ],
            "yanked": [
              {
                "kind": "yanked",
                "package": { "name": "yanked-lib", "version": "1.0.1" },
                "advisory": null
              }
            ]
          }
        }"#;

        let findings = parse_cargo_audit_report(json, Path::new("/repo"), "Cargo.lock").unwrap();
        assert_eq!(findings.len(), 4);

        let vuln = findings
            .iter()
            .find(|f| f.rule == "RUSTSEC-2024-0336")
            .expect("rustls vuln");
        assert_eq!(vuln.engine, "cargo-audit");
        assert_eq!(vuln.severity, Severity::High);
        assert_eq!(
            vuln.cve_ids,
            vec!["CVE-2024-32650", "RUSTSEC-2024-0336", "GHSA-6g7w-8wpp-frhj"]
        );
        assert_eq!(vuln.fixed_version.as_deref(), Some(">=0.23.5, >=0.22.4"));

        let unsound = findings
            .iter()
            .find(|f| f.rule == "RUSTSEC-2025-0001")
            .expect("unsound warning");
        assert_eq!(unsound.severity, Severity::High);
        assert!(unsound.title.contains("[unsound]"));

        let unmaint = findings
            .iter()
            .find(|f| f.rule == "RUSTSEC-2024-0320")
            .expect("unmaintained warning");
        assert_eq!(unmaint.severity, Severity::Low);

        let yanked = findings
            .iter()
            .find(|f| f.package_name.as_deref() == Some("yanked-lib"))
            .expect("yanked warning");
        assert_eq!(yanked.severity, Severity::Medium);
        assert_eq!(yanked.rule, "cargo-audit-yanked");
    }

    #[test]
    fn parse_grype_report_extracts_related_cves_fix_versions_and_locations() {
        let json = br#"{
          "matches": [
            {
              "vulnerability": {
                "id": "GHSA-6g7w-8wpp-frhj",
                "severity": "High",
                "description": "rustls handshake DoS",
                "dataSource": "https://github.com/advisories/GHSA-6g7w-8wpp-frhj",
                "urls": ["https://nvd.nist.gov/vuln/detail/CVE-2024-32650"],
                "fix": { "versions": ["0.23.5"], "state": "fixed" }
              },
              "relatedVulnerabilities": [
                {
                  "id": "CVE-2024-32650",
                  "severity": "High",
                  "description": "NVD description",
                  "urls": []
                }
              ],
              "artifact": {
                "name": "rustls",
                "version": "0.22.3",
                "locations": [{ "path": "/Cargo.lock" }]
              }
            }
          ]
        }"#;

        let findings = parse_grype_report(json, Path::new("/repo")).unwrap();
        assert_eq!(findings.len(), 1);
        let f = &findings[0];
        assert_eq!(f.engine, "grype");
        assert_eq!(f.check, Check::Vulnerability);
        assert_eq!(f.severity, Severity::High);
        assert_eq!(f.path, "Cargo.lock");
        assert_eq!(f.rule, "CVE-2024-32650");
        assert_eq!(f.cve_ids, vec!["CVE-2024-32650", "GHSA-6g7w-8wpp-frhj"]);
        assert_eq!(f.package_name.as_deref(), Some("rustls"));
        assert_eq!(f.installed_version.as_deref(), Some("0.22.3"));
        assert_eq!(f.fixed_version.as_deref(), Some("0.23.5"));
    }

    #[tokio::test]
    async fn extra_scanner_cache_roundtrips_findings_and_govulncheck_and_invalidates_on_key_change()
    {
        let dir = tempfile::tempdir().unwrap();
        let tc = dir.path();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let findings_path = extra_cache_path(tc, "gosec", &repo);
        assert!(read_cached_findings(&findings_path, "k1").await.is_none());
        let sample = vec![Finding {
            sarif_source: None,
            fingerprint: "fp1".into(),
            engine: "gosec".into(),
            check: Check::Sast,
            severity: Severity::High,
            root: repo.to_string_lossy().into_owned(),
            path: "main.go".into(),
            line: Some(10),
            end_line: None,
            rule: "G402".into(),
            title: "TLS InsecureSkipVerify".into(),
            description: "desc".into(),
            fix: "fix".into(),
            cve_ids: Vec::new(),
            cwe_ids: vec!["CWE-295".into()],
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }];
        write_cached_findings(&findings_path, "k1".into(), &sample).await;
        let hit = read_cached_findings(&findings_path, "k1")
            .await
            .expect("cache hit");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].rule, "G402");
        assert!(read_cached_findings(&findings_path, "k2").await.is_none());

        let gov_path = extra_cache_path(tc, "govulncheck", &repo);
        let raw = br#"{"config":{"scan_mode":"source","scan_level":"symbol"}}"#;
        write_cached_govulncheck(&gov_path, "gk1".into(), raw).await;
        let rep = read_cached_govulncheck(&gov_path, "gk1")
            .await
            .expect("govulncheck cache hit");
        assert!(rep.complete);
        assert!(read_cached_govulncheck(&gov_path, "gk2").await.is_none());

        // Fallback cache roundtrips both non-empty and empty match lists (without setting `complete`).
        let fb_path = extra_cache_path(tc, "govulncheck-fb", &repo);
        write_cached_govulncheck_fallback(&fb_path, "fb1".into(), &[]).await;
        let fb_empty = read_cached_govulncheck(&fb_path, "fb1")
            .await
            .expect("empty fallback cache hit");
        assert!(!fb_empty.complete);
        assert!(read_cached_govulncheck(&fb_path, "fb2").await.is_none());
    }

    #[test]
    fn discover_go_module_roots_skips_nested_fixtures_and_detects_requires() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("e2e/fixtures/go-orders")).unwrap();
        std::fs::write(
            root.join("e2e/fixtures/go-orders/go.mod"),
            "module example.com/orders\n\nrequire github.com/foo/bar v1.0.0\n",
        )
        .unwrap();
        let discovered = discover_go_module_roots(&[root.to_path_buf()], &ScanSettings::default());
        assert!(
            discovered.is_empty(),
            "nested fixtures go.mod must be skipped: {discovered:?}"
        );

        let stdlib_only = root.join("stdlib_mod");
        std::fs::create_dir_all(&stdlib_only).unwrap();
        std::fs::write(
            stdlib_only.join("go.mod"),
            "module example.com/std\n\ngo 1.24\n",
        )
        .unwrap();
        assert!(!go_mod_has_requires(&stdlib_only));
        assert!(go_mod_has_requires(&root.join("e2e/fixtures/go-orders")));
    }
}
