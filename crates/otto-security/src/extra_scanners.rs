use crate::reachability::go::{apply_govulncheck_reachability, parse_govulncheck_stream};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use otto_core::Result;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::engine::{fresh, read_json, write_json, Engine, BASE_EXCLUDED_DIRS};
use crate::governor::cancelled;
use crate::relevance::RuntimeHints;
use crate::report::{
    extract_cwe_ids, relative_path, sanitize_references, text, MAX_FINDINGS, MAX_REFERENCES,
};
use crate::service::ProgressTracker;
use crate::{
    Check, EngineNote, EngineRun, EngineVersion, Finding, FindingRelevance, ScanMetrics, ScanMode,
    ScanSettings, ScanStage, Severity,
};

const MAX_TOOL_TIMEOUT_SECS: u64 = 180;
const EXTRA_DIR_SEARCH_FALLBACKS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];
const GOVULNCHECK_PACKAGE: &str = "golang.org/x/vuln/cmd/govulncheck@latest";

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
            dirs.push(PathBuf::from(home).join("go").join("bin"));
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

fn engine_run_with_version(name: &str, version: EngineVersion, wall_ms: u64) -> EngineRun {
    EngineRun {
        name: name.to_owned(),
        version,
        metrics: ScanMetrics {
            wall_ms,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode: ScanMode::Full,
    }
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
fn discover_go_module_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    const MAX_DEPTH: usize = 4;
    const MAX_MODULES_PER_ROOT: usize = 32;

    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        if root_has_go_mod(root) && seen.insert(root.clone()) {
            found.push(root.clone());
            continue;
        }
        let mut count_for_root = 0usize;
        let mut builder = ignore::WalkBuilder::new(root);
        builder
            .hidden(false)
            .git_ignore(false)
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
                    let mod_path = mod_dir.to_path_buf();
                    if seen.insert(mod_path.clone()) {
                        found.push(mod_path);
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
        });
    }

    Ok(findings)
}

fn gosec_exclude_dirs(excludes: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = BASE_EXCLUDED_DIRS.iter().map(|s| (*s).to_owned()).collect();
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
        });
    }

    Ok(findings)
}

// ---------------------------------------------------------------------------
// Orchestration
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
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
    let discovered_go_roots = discover_go_module_roots(roots);
    let go_roots: Vec<&PathBuf> = discovered_go_roots.iter().collect();
    let want_govulncheck = settings.checks.contains(&Check::Vulnerability) && !go_roots.is_empty();
    let want_gosec = settings.checks.contains(&Check::Sast) && !go_roots.is_empty();
    let want_gitleaks = settings.checks.contains(&Check::Secret) && !roots.is_empty();

    let govulncheck_tool = if want_govulncheck {
        match resolve_govulncheck(
            engines.toolchains,
            &go_roots,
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
        go_roots.len()
    } else {
        0
    }) + (if gosec_tool.is_some() {
        go_roots.len()
    } else {
        0
    }) + (if gitleaks_tool.is_some() {
        roots.len()
    } else {
        0
    });
    if let Some(tracker) = progress {
        if extra_steps > 0 {
            tracker.add_extra_steps(extra_steps as u32);
        }
    }

    let mut truncated = false;

    // 1. govulncheck reachability enrichment
    if let Some(tool) = govulncheck_tool {
        let bin = tool.binary;
        let version = tool.version;
        let mut total_wall_ms = 0u64;
        let mut any_ok = false;
        let mut args = vec!["-json".to_owned()];
        if settings.include_tests {
            args.push("-test".to_owned());
        }
        args.push("./...".to_owned());

        for root in &go_roots {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            let root_str = root.to_string_lossy().into_owned();
            let label = repo_label(root);
            if let Some(tracker) = progress {
                tracker.set_stage(
                    ScanStage::Scanning,
                    format!("Checking Go reachability in {label} with govulncheck"),
                    Some("govulncheck"),
                    Some(&root_str),
                );
            }
            let path_env = build_tool_path_env(root, hints);
            match run_command_bounded(&bin, &args, root, path_env.as_deref(), timeout, cancel)
                .await?
            {
                Ok(out) => {
                    total_wall_ms += out.wall_ms;
                    let report = parse_govulncheck_stream(&out.stdout);
                    if out.status_code == Some(0) && report.complete {
                        any_ok = true;
                        let downgraded = apply_govulncheck_reachability(findings, root, &report);
                        tracing::debug!(
                            root = %root_str,
                            downgraded,
                            "govulncheck reachability enrichment finished"
                        );
                    } else {
                        let stderr_msg = text(String::from_utf8_lossy(&out.stderr).trim(), 200);
                        skipped.push(EngineNote {
                            engine: "govulncheck".into(),
                            reason: if stderr_msg.is_empty() {
                                format!(
                                    "govulncheck failed on {label} (exit {:?}).",
                                    out.status_code
                                )
                            } else {
                                format!("govulncheck failed on {label}: {stderr_msg}")
                            },
                            failed: true,
                        });
                    }
                }
                Err(reason) => {
                    skipped.push(EngineNote {
                        engine: "govulncheck".into(),
                        reason: format!("govulncheck on {label}: {reason}"),
                        failed: true,
                    });
                }
            }
            if let Some(tracker) = progress {
                tracker.record_extra_step_complete(findings);
            }
        }
        if any_ok {
            runs.push(engine_run_with_version(
                "govulncheck",
                version,
                total_wall_ms,
            ));
        }
    }

    // 2. gosec Go AST security scanner
    if let Some(tool) = gosec_tool {
        let bin = tool.binary;
        let version = tool.version;
        let mut total_wall_ms = 0u64;
        let mut any_ok = false;

        for root in &go_roots {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            let root_str = root.to_string_lossy().into_owned();
            let label = repo_label(root);
            if let Some(tracker) = progress {
                tracker.set_stage(
                    ScanStage::Scanning,
                    format!("Scanning {label} with gosec"),
                    Some("gosec"),
                    Some(&root_str),
                );
            }
            let effective_excludes = settings.effective_excludes_for_root(root);
            let mut args = vec![
                "-fmt=json".to_owned(),
                "-quiet".to_owned(),
                "-severity=medium".to_owned(),
                "-confidence=high".to_owned(),
            ];
            if !settings.include_tests {
                args.push("-tests=false".to_owned());
            }
            for dir in gosec_exclude_dirs(&effective_excludes) {
                args.push(format!("-exclude-dir={dir}"));
            }
            args.push("./...".to_owned());

            let path_env = build_tool_path_env(root, hints);
            match run_command_bounded(&bin, &args, root, path_env.as_deref(), timeout, cancel)
                .await?
            {
                Ok(out) => {
                    total_wall_ms += out.wall_ms;
                    match parse_gosec_report(&out.stdout, root) {
                        Ok(mut parsed) => {
                            any_ok = true;
                            if let Ok(exclude_set) =
                                crate::incremental::exclude_globs_for_patterns(&effective_excludes)
                            {
                                parsed.retain(|f| !exclude_set.is_match(Path::new(&f.path)));
                            }
                            crate::relevance::evaluate_relevance(&mut parsed, hints);
                            findings.append(&mut parsed);
                            if findings.len() > MAX_FINDINGS * 2 {
                                truncated |= crate::report::sort_and_truncate_findings(
                                    findings,
                                    MAX_FINDINGS,
                                );
                            }
                        }
                        Err(err) => {
                            if out.status_code != Some(0) {
                                skipped.push(EngineNote {
                                    engine: "gosec".into(),
                                    reason: format!("gosec failed on {label}: {err}"),
                                    failed: true,
                                });
                            }
                        }
                    }
                }
                Err(reason) => {
                    skipped.push(EngineNote {
                        engine: "gosec".into(),
                        reason: format!("gosec on {label}: {reason}"),
                        failed: true,
                    });
                }
            }
            if let Some(tracker) = progress {
                tracker.record_extra_step_complete(findings);
            }
        }
        if any_ok {
            runs.push(engine_run_with_version("gosec", version, total_wall_ms));
        }
    }

    // 3. gitleaks secrets + git history scanner
    if let Some(tool) = gitleaks_tool {
        let bin = tool.binary;
        let version = tool.version;
        let mut total_wall_ms = 0u64;
        let mut any_ok = false;

        for root in roots {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            let root_str = root.to_string_lossy().into_owned();
            let label = repo_label(root);
            if let Some(tracker) = progress {
                tracker.set_stage(
                    ScanStage::Scanning,
                    format!("Scanning {label} with gitleaks"),
                    Some("gitleaks"),
                    Some(&root_str),
                );
            }
            let Ok(tmp) = tempfile::tempdir() else {
                skipped.push(EngineNote {
                    engine: "gitleaks".into(),
                    reason: format!("gitleaks on {label}: could not create temporary report dir."),
                    failed: true,
                });
                if let Some(tracker) = progress {
                    tracker.record_extra_step_complete(findings);
                }
                continue;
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
            }

            let path_env = build_tool_path_env(root, hints);
            match run_command_bounded(&bin, &args, root, path_env.as_deref(), timeout, cancel)
                .await?
            {
                Ok(out) => {
                    total_wall_ms += out.wall_ms;
                    let report_bytes = tokio::fs::read(&report_path).await.unwrap_or_default();
                    match parse_gitleaks_report(&report_bytes, root) {
                        Ok(mut parsed) => {
                            any_ok = true;
                            let effective_excludes = settings.effective_excludes_for_root(root);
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
                            crate::relevance::evaluate_relevance(&mut parsed, hints);
                            findings.append(&mut parsed);
                            if findings.len() > MAX_FINDINGS * 2 {
                                truncated |= crate::report::sort_and_truncate_findings(
                                    findings,
                                    MAX_FINDINGS,
                                );
                            }
                        }
                        Err(err) => {
                            skipped.push(EngineNote {
                                engine: "gitleaks".into(),
                                reason: format!("gitleaks failed on {label}: {err}"),
                                failed: true,
                            });
                        }
                    }
                }
                Err(reason) => {
                    skipped.push(EngineNote {
                        engine: "gitleaks".into(),
                        reason: format!("gitleaks on {label}: {reason}"),
                        failed: true,
                    });
                }
            }
            if let Some(tracker) = progress {
                tracker.record_extra_step_complete(findings);
            }
        }
        if any_ok {
            runs.push(engine_run_with_version("gitleaks", version, total_wall_ms));
        }
    }

    if settings.checks.contains(&Check::Vulnerability) && !cfg!(test) {
        run_extra_sca_enrichment(
            roots,
            settings.include_tests,
            hints,
            timeout,
            findings,
            runs,
            cancel,
        )
        .await?;
    }

    Ok(truncated)
}

async fn run_extra_sca_enrichment(
    roots: &[PathBuf],
    include_tests: bool,
    hints: &RuntimeHints,
    timeout: Duration,
    findings: &mut Vec<Finding>,
    runs: &mut Vec<EngineRun>,
    cancel: &CancellationToken,
) -> Result<()> {
    let cargo_locks = discover_manifest_files(roots, "Cargo.lock");
    if !cargo_locks.is_empty() {
        run_cargo_audit_enrichment(&cargo_locks, hints, timeout, findings, runs, cancel).await?;
    }
    let maven_poms = discover_manifest_files(roots, "pom.xml");
    if !maven_poms.is_empty() {
        run_osv_pom_enrichment(
            &maven_poms,
            include_tests,
            hints,
            timeout,
            findings,
            runs,
            cancel,
        )
        .await?;
    }
    Ok(())
}

async fn run_cargo_audit_enrichment(
    cargo_locks: &[(PathBuf, PathBuf)],
    hints: &RuntimeHints,
    timeout: Duration,
    findings: &mut Vec<Finding>,
    runs: &mut Vec<EngineRun>,
    cancel: &CancellationToken,
) -> Result<()> {
    let Some(bin) = find_binary("cargo-audit") else {
        return Ok(());
    };
    let mut total_wall_ms = 0u64;
    let mut any_ok = false;
    for (root, lock_path) in cargo_locks {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let args = vec![
            "audit".to_owned(),
            "--json".to_owned(),
            "-f".to_owned(),
            lock_path.to_string_lossy().into_owned(),
        ];
        let path_env = build_tool_path_env(root, hints);
        if let Ok(out) =
            run_command_bounded(&bin, &args, root, path_env.as_deref(), timeout, cancel).await?
        {
            total_wall_ms += out.wall_ms;
            if let Ok(parsed) = parse_cargo_audit_report(&out.stdout, root, lock_path) {
                any_ok = true;
                merge_deduplicated_vuln_findings(findings, parsed);
            }
        }
    }
    if any_ok {
        runs.push(engine_run_with_version(
            "cargo-audit",
            local_engine_version("local"),
            total_wall_ms,
        ));
    }
    Ok(())
}

async fn run_osv_pom_enrichment(
    maven_poms: &[(PathBuf, PathBuf)],
    include_tests: bool,
    hints: &RuntimeHints,
    timeout: Duration,
    findings: &mut Vec<Finding>,
    runs: &mut Vec<EngineRun>,
    cancel: &CancellationToken,
) -> Result<()> {
    let Some(bin) = find_binary("osv-scanner") else {
        return Ok(());
    };
    let mut total_wall_ms = 0u64;
    let mut any_ok = false;
    for (root, pom_path) in maven_poms {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let args = vec![
            "scan".to_owned(),
            "source".to_owned(),
            "--format=json".to_owned(),
            format!("--lockfile=pom.xml:{}", pom_path.to_string_lossy()),
        ];
        let path_env = build_tool_path_env(root, hints);
        if let Ok(out) =
            run_command_bounded(&bin, &args, root, path_env.as_deref(), timeout, cancel).await?
        {
            total_wall_ms += out.wall_ms;
            if let Ok(parsed) = parse_osv_pom_report(&out.stdout, root, pom_path, include_tests) {
                any_ok = true;
                merge_deduplicated_vuln_findings(findings, parsed);
            }
        }
    }
    if any_ok {
        runs.push(engine_run_with_version(
            "osv-scanner",
            local_engine_version("local"),
            total_wall_ms,
        ));
    }
    Ok(())
}

fn discover_manifest_files(roots: &[PathBuf], file_name: &'static str) -> Vec<(PathBuf, PathBuf)> {
    const MAX_DEPTH: usize = 3;
    const MAX_PER_ROOT: usize = 16;

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        let mut count = 0usize;
        let mut builder = ignore::WalkBuilder::new(root);
        builder
            .hidden(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .max_depth(Some(MAX_DEPTH + 1))
            .filter_entry(move |entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let Some(name) = entry.file_name().to_str() else {
                    return false;
                };
                if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    !name.starts_with('.')
                        && name != "vendor"
                        && !BASE_EXCLUDED_DIRS.contains(&name)
                } else {
                    name == file_name
                }
            });
        for entry in builder.build().flatten() {
            if count >= MAX_PER_ROOT {
                break;
            }
            if entry.file_type().is_some_and(|ft| ft.is_file()) && entry.file_name() == file_name {
                let p = entry.path().to_path_buf();
                if seen.insert(p.clone()) {
                    out.push((root.clone(), p));
                    count += 1;
                }
            }
        }
    }
    out
}

fn severity_from_cvss_score(cvss: &str) -> Severity {
    if let Ok(score) = cvss.trim().parse::<f32>() {
        return match score {
            s if s >= 9.0 => Severity::Critical,
            s if s >= 7.0 => Severity::High,
            s if s >= 4.0 => Severity::Medium,
            _ => Severity::Low,
        };
    }
    match cvss.trim().to_ascii_uppercase().as_str() {
        "CRITICAL" => Severity::Critical,
        "HIGH" => Severity::High,
        "MEDIUM" | "MODERATE" => Severity::Medium,
        "LOW" => Severity::Low,
        _ => Severity::High,
    }
}

fn parse_cargo_audit_report(
    bytes: &[u8],
    root: &Path,
    lock_path: &Path,
) -> std::result::Result<Vec<Finding>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let doc: Value = serde_json::from_slice(bytes).map_err(|e| format!("invalid json: {e}"))?;
    let list = doc
        .pointer("/vulnerabilities/list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let root_str = root.to_string_lossy().into_owned();
    let rel_lock = lock_path
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| "Cargo.lock".to_owned());

    let mut out = Vec::new();
    for item in list {
        let Some(adv) = item.get("advisory") else {
            continue;
        };
        let Some(id) = adv.get("id").and_then(Value::as_str) else {
            continue;
        };
        let pkg_name = item
            .pointer("/package/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let pkg_ver = item
            .pointer("/package/version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if pkg_name.is_empty() {
            continue;
        }
        let mut cve_ids: Vec<String> = vec![id.to_owned()];
        if let Some(aliases) = adv.get("aliases").and_then(Value::as_array) {
            for a in aliases.iter().filter_map(Value::as_str) {
                if !cve_ids.iter().any(|x| x == a) {
                    cve_ids.push(a.to_owned());
                }
            }
        }
        let fixed_version = item
            .pointer("/versions/patched")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let title = adv
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned();
        let description = adv
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(&title);
        let severity = adv
            .get("cvss")
            .and_then(Value::as_str)
            .map(severity_from_cvss_score)
            .unwrap_or(Severity::High);
        let refs: Vec<&str> = adv.get("url").and_then(Value::as_str).into_iter().collect();
        let identity = format!("cargo-audit\0{root_str}\0{rel_lock}\0{pkg_name}\0{pkg_ver}\0{id}");
        out.push(Finding {
            fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
            engine: "cargo-audit".into(),
            check: Check::Vulnerability,
            severity,
            root: root_str.clone(),
            path: rel_lock.clone(),
            line: None,
            end_line: None,
            sarif_source: None,
            rule: id.to_owned(),
            title: text(&title, 200),
            description: text(description, 900),
            fix: match &fixed_version {
                Some(v) => format!("Upgrade {pkg_name} to {v} or later."),
                None => format!("Review advisory {id} for {pkg_name}."),
            },
            cve_ids,
            cwe_ids: Vec::new(),
            package_name: Some(pkg_name),
            installed_version: (!pkg_ver.is_empty()).then_some(pkg_ver),
            fixed_version,
            references: sanitize_references(refs, MAX_REFERENCES),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
        });
    }
    Ok(out)
}

fn parse_osv_pom_report(
    bytes: &[u8],
    root: &Path,
    pom_path: &Path,
    include_tests: bool,
) -> std::result::Result<Vec<Finding>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let doc: Value = serde_json::from_slice(bytes).map_err(|e| format!("invalid json: {e}"))?;
    let results = doc
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let root_str = root.to_string_lossy().into_owned();
    let rel_pom = pom_path
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| "pom.xml".to_owned());

    let mut out = Vec::new();
    for res in results {
        let Some(packages) = res.get("packages").and_then(Value::as_array) else {
            continue;
        };
        for pkg in packages {
            if !include_tests {
                let is_test_group = pkg
                    .pointer("/groups")
                    .and_then(Value::as_array)
                    .is_some_and(|gs| {
                        gs.iter().any(|g| {
                            g.get("ids").is_none()
                                && g.as_str().is_some_and(|s| s.eq_ignore_ascii_case("test"))
                        })
                    })
                    || pkg
                        .pointer("/package/dep_groups")
                        .and_then(Value::as_array)
                        .is_some_and(|gs| {
                            gs.iter()
                                .filter_map(Value::as_str)
                                .any(|s| s.eq_ignore_ascii_case("test"))
                        });
                if is_test_group {
                    continue;
                }
            }
            let pkg_name = pkg
                .pointer("/package/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let pkg_ver = pkg
                .pointer("/package/version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if pkg_name.is_empty() {
                continue;
            }
            let Some(vulns) = pkg.get("vulnerabilities").and_then(Value::as_array) else {
                continue;
            };
            for vuln in vulns {
                let Some(id) = vuln.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let mut cve_ids = vec![id.to_owned()];
                if let Some(aliases) = vuln.get("aliases").and_then(Value::as_array) {
                    for a in aliases.iter().filter_map(Value::as_str) {
                        if !cve_ids.iter().any(|x| x == a) {
                            cve_ids.push(a.to_owned());
                        }
                    }
                }
                let severity = vuln
                    .pointer("/database_specific/severity")
                    .and_then(Value::as_str)
                    .map(severity_from_cvss_score)
                    .unwrap_or(Severity::High);
                let summary = vuln.get("summary").and_then(Value::as_str).unwrap_or(id);
                let details = vuln
                    .get("details")
                    .and_then(Value::as_str)
                    .unwrap_or(summary);
                let fixed_version =
                    vuln.get("affected")
                        .and_then(Value::as_array)
                        .and_then(|aff| {
                            aff.iter().find_map(|a| {
                                a.get("ranges")?.as_array()?.iter().find_map(|r| {
                                    r.get("events")?.as_array()?.iter().find_map(|ev| {
                                        ev.get("fixed")
                                            .and_then(Value::as_str)
                                            .map(ToOwned::to_owned)
                                    })
                                })
                            })
                        });
                let identity =
                    format!("osv-scanner\0{root_str}\0{rel_pom}\0{pkg_name}\0{pkg_ver}\0{id}");
                out.push(Finding {
                    fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                    engine: "osv-scanner".into(),
                    check: Check::Vulnerability,
                    severity,
                    root: root_str.clone(),
                    path: rel_pom.clone(),
                    line: None,
                    end_line: None,
                    sarif_source: None,
                    rule: id.to_owned(),
                    title: text(summary, 200),
                    description: text(details, 900),
                    fix: match &fixed_version {
                        Some(v) => format!("Upgrade {pkg_name} to {v} or later."),
                        None => format!("Review advisory {id} for {pkg_name}."),
                    },
                    cve_ids,
                    cwe_ids: Vec::new(),
                    package_name: Some(pkg_name.clone()),
                    installed_version: (!pkg_ver.is_empty()).then_some(pkg_ver.clone()),
                    fixed_version,
                    references: Vec::new(),
                    original_severity: None,
                    relevance: None,
                    mitigation_reason: None,
                    reachability: None,
                });
            }
        }
    }
    Ok(out)
}

fn merge_deduplicated_vuln_findings(existing: &mut Vec<Finding>, incoming: Vec<Finding>) {
    for candidate in incoming {
        let dup = existing.iter().any(|e| {
            e.check == Check::Vulnerability
                && e.package_name == candidate.package_name
                && e.installed_version == candidate.installed_version
                && (e.rule == candidate.rule
                    || candidate
                        .cve_ids
                        .iter()
                        .any(|id| e.rule == *id || e.cve_ids.iter().any(|eid| eid == id)))
        });
        if !dup {
            existing.push(candidate);
        }
    }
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
      { "module": "golang.org/x/net", "version": "v0.10.0" }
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
    fn cargo_audit_and_osv_pom_parsers_extract_structured_ids_and_deduplicate() {
        let root = Path::new("/project");
        let cargo_json = br#"{
          "vulnerabilities": {
            "list": [{
              "advisory": {
                "id": "RUSTSEC-2024-0336",
                "title": "rustls infinite loop",
                "description": "Details",
                "url": "https://rustsec.org/advisories/RUSTSEC-2024-0336",
                "aliases": ["CVE-2024-32650", "GHSA-6g7w-8wpp-frhj"],
                "cvss": "7.5"
              },
              "versions": { "patched": [">=0.23.5"] },
              "package": { "name": "rustls", "version": "0.23.4" }
            }]
          }
        }"#;
        let rust_findings =
            parse_cargo_audit_report(cargo_json, root, &root.join("Cargo.lock")).unwrap();
        assert_eq!(rust_findings.len(), 1);
        assert_eq!(rust_findings[0].engine, "cargo-audit");
        assert_eq!(rust_findings[0].severity, Severity::High);
        assert!(rust_findings[0]
            .cve_ids
            .contains(&"RUSTSEC-2024-0336".into()));
        assert!(rust_findings[0].cve_ids.contains(&"CVE-2024-32650".into()));

        // Deduplication skips duplicate CVE already reported by Trivy on same package+version.
        let mut combined = vec![Finding {
            engine: "trivy".into(),
            rule: "CVE-2024-32650".into(),
            cve_ids: vec!["CVE-2024-32650".into()],
            ..rust_findings[0].clone()
        }];
        merge_deduplicated_vuln_findings(&mut combined, rust_findings);
        assert_eq!(combined.len(), 1);

        // OSV-Scanner Maven pom.xml parser respects include_tests flag.
        let osv_json = br#"{
          "results": [{
            "packages": [{
              "package": { "name": "junit:junit", "version": "4.12", "dep_groups": ["test"] },
              "vulnerabilities": [{
                "id": "GHSA-269g-pwp5-87pp",
                "aliases": ["CVE-2020-15250"],
                "summary": "JUnit temp folder vuln",
                "database_specific": { "severity": "MODERATE" },
                "affected": [{ "ranges": [{ "events": [{ "fixed": "4.13.1" }] }] }]
              }]
            }]
          }]
        }"#;
        let excluded = parse_osv_pom_report(osv_json, root, &root.join("pom.xml"), false).unwrap();
        assert!(excluded.is_empty());
        let included = parse_osv_pom_report(osv_json, root, &root.join("pom.xml"), true).unwrap();
        assert_eq!(included.len(), 1);
        assert_eq!(included[0].fixed_version.as_deref(), Some("4.13.1"));
        assert_eq!(included[0].severity, Severity::Medium);
    }
}
