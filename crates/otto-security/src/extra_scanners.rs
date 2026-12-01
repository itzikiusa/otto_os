use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use otto_core::Result;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::engine::BASE_EXCLUDED_DIRS;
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

fn engine_run_local(name: &str, version: &str, wall_ms: u64) -> EngineRun {
    let now = crate::store::now();
    EngineRun {
        name: name.to_owned(),
        version: EngineVersion {
            version: version.to_owned(),
            updated_at: now.clone(),
            checked_at: now,
        },
        metrics: ScanMetrics {
            wall_ms,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode: ScanMode::Full,
    }
}

fn root_has_go_mod(root: &Path) -> bool {
    root.join("go.mod").is_file()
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

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct GovulncheckReport {
    /// Uppercased IDs (`GO-*`, `CVE-*`, `GHSA-*`) with a symbol-level (`function`) trace.
    pub(crate) called_ids: HashSet<String>,
    /// Uppercased IDs present in `osv` or module/package-only traces without any symbol call.
    pub(crate) unreachable_ids: HashSet<String>,
    /// Whether `govulncheck` emitted at least one valid JSON stream object.
    pub(crate) parsed_any: bool,
}

/// Parse the concatenated JSON object stream emitted by `govulncheck -json ./...`.
pub(crate) fn parse_govulncheck_stream(bytes: &[u8]) -> GovulncheckReport {
    let mut report = GovulncheckReport::default();
    let mut aliases_by_osv: HashMap<String, Vec<String>> = HashMap::new();
    let mut called_osvs: HashSet<String> = HashSet::new();
    let mut module_osvs: HashSet<String> = HashSet::new();

    let stream = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    for item in stream {
        let Ok(value) = item else {
            break;
        };
        report.parsed_any = true;

        if let Some(osv) = value.get("osv").and_then(Value::as_object) {
            if let Some(id) = osv.get("id").and_then(Value::as_str) {
                let norm_id = id.trim().to_ascii_uppercase();
                if !norm_id.is_empty() {
                    let entry = aliases_by_osv.entry(norm_id.clone()).or_default();
                    if !entry.contains(&norm_id) {
                        entry.push(norm_id.clone());
                    }
                    if let Some(aliases) = osv.get("aliases").and_then(Value::as_array) {
                        for alias in aliases.iter().filter_map(Value::as_str) {
                            let norm_alias = alias.trim().to_ascii_uppercase();
                            if !norm_alias.is_empty() && !entry.contains(&norm_alias) {
                                entry.push(norm_alias);
                            }
                        }
                    }
                    module_osvs.insert(norm_id);
                }
            }
        }

        if let Some(finding) = value.get("finding").and_then(Value::as_object) {
            if let Some(osv_id) = finding.get("osv").and_then(Value::as_str) {
                let norm_osv = osv_id.trim().to_ascii_uppercase();
                if !norm_osv.is_empty() {
                    let symbol_called =
                        finding
                            .get("trace")
                            .and_then(Value::as_array)
                            .is_some_and(|frames| {
                                frames.iter().any(|frame| {
                                    frame
                                        .get("function")
                                        .and_then(Value::as_str)
                                        .is_some_and(|func| !func.trim().is_empty())
                                })
                            });
                    if symbol_called {
                        called_osvs.insert(norm_osv);
                    } else {
                        module_osvs.insert(norm_osv);
                    }
                }
            }
        }
    }

    for osv_id in &called_osvs {
        report.called_ids.insert(osv_id.clone());
        if let Some(aliases) = aliases_by_osv.get(osv_id) {
            for alias in aliases {
                report.called_ids.insert(alias.clone());
            }
        }
    }

    for osv_id in &module_osvs {
        if called_osvs.contains(osv_id) {
            continue;
        }
        if !report.called_ids.contains(osv_id) {
            report.unreachable_ids.insert(osv_id.clone());
        }
        if let Some(aliases) = aliases_by_osv.get(osv_id) {
            for alias in aliases {
                if !report.called_ids.contains(alias) {
                    report.unreachable_ids.insert(alias.clone());
                }
            }
        }
    }

    report
}

fn is_go_vulnerability_finding(finding: &Finding) -> bool {
    if finding.check != Check::Vulnerability {
        return false;
    }
    let file_name = Path::new(&finding.path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    matches!(file_name, "go.mod" | "go.sum")
        || finding
            .package_name
            .as_deref()
            .is_some_and(|pkg| pkg == "stdlib" || pkg == "toolchain")
}

/// Apply `govulncheck` reachability verdicts to Trivy Go vulnerability findings
/// belonging to `root`. Returns the count of findings downgraded to `Unreachable`.
pub(crate) fn apply_govulncheck_reachability(
    findings: &mut [Finding],
    root: &Path,
    report: &GovulncheckReport,
) -> usize {
    if !report.parsed_any || report.unreachable_ids.is_empty() {
        return 0;
    }
    let root_str = root.to_string_lossy();
    let mut downgraded = 0usize;

    for finding in findings.iter_mut() {
        if finding.root != root_str.as_ref() || !is_go_vulnerability_finding(finding) {
            continue;
        }
        if finding.relevance == Some(FindingRelevance::RuntimeMitigated) {
            continue;
        }

        let rule_upper = finding.rule.trim().to_ascii_uppercase();
        let is_called = report.called_ids.contains(&rule_upper)
            || finding
                .cve_ids
                .iter()
                .any(|id| report.called_ids.contains(&id.to_ascii_uppercase()));
        if is_called {
            continue;
        }

        let confirmed_unreachable = report.unreachable_ids.contains(&rule_upper)
            || finding
                .cve_ids
                .iter()
                .any(|id| report.unreachable_ids.contains(&id.to_ascii_uppercase()));
        if confirmed_unreachable {
            if finding.original_severity.is_none() {
                finding.original_severity = Some(finding.severity);
            }
            if finding.severity < Severity::Low {
                finding.severity = Severity::Low;
            }
            finding.relevance = Some(FindingRelevance::Unreachable);
            finding.mitigation_reason = Some(
                "Unreachable: govulncheck confirmed your code does not call the vulnerable symbol"
                    .into(),
            );
            downgraded += 1;
        }
    }

    downgraded
}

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
        });
    }

    Ok(findings)
}

// ---------------------------------------------------------------------------
// Orchestration
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_extra_scanners(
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
    let go_roots: Vec<&PathBuf> = roots.iter().filter(|r| root_has_go_mod(r)).collect();
    let want_govulncheck = settings.checks.contains(&Check::Vulnerability) && !go_roots.is_empty();
    let want_gosec = settings.checks.contains(&Check::Sast) && !go_roots.is_empty();
    let want_gitleaks = settings.checks.contains(&Check::Secret) && !roots.is_empty();

    let govulncheck_bin = if want_govulncheck {
        find_binary("govulncheck")
    } else {
        None
    };
    let gosec_bin = if want_gosec {
        find_binary("gosec")
    } else {
        None
    };
    let gitleaks_bin = if want_gitleaks {
        find_binary("gitleaks")
    } else {
        None
    };

    if want_govulncheck && govulncheck_bin.is_none() {
        skipped.push(EngineNote {
            engine: "govulncheck".into(),
            reason: "Install govulncheck (go install golang.org/x/vuln/cmd/govulncheck@latest) to enable Go call-graph reachability filtering.".into(),
            failed: false,
        });
    }
    if want_gosec && gosec_bin.is_none() {
        skipped.push(EngineNote {
            engine: "gosec".into(),
            reason: "Install gosec (go install github.com/securego/gosec/v2/cmd/gosec@latest) to enable Go AST security linting.".into(),
            failed: false,
        });
    }
    if want_gitleaks && gitleaks_bin.is_none() {
        skipped.push(EngineNote {
            engine: "gitleaks".into(),
            reason: "Install gitleaks (brew install gitleaks) to enable deep secret & git-history scanning.".into(),
            failed: false,
        });
    }

    let extra_steps = (if govulncheck_bin.is_some() {
        go_roots.len()
    } else {
        0
    }) + (if gosec_bin.is_some() {
        go_roots.len()
    } else {
        0
    }) + (if gitleaks_bin.is_some() {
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
    if let Some(bin) = govulncheck_bin {
        let mut total_wall_ms = 0u64;
        let mut any_ok = false;
        let args = vec!["-json".to_owned(), "./...".to_owned()];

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
                    if report.parsed_any {
                        any_ok = true;
                        let downgraded = apply_govulncheck_reachability(findings, root, &report);
                        tracing::debug!(
                            root = %root_str,
                            downgraded,
                            "govulncheck reachability enrichment finished"
                        );
                    } else if out.status_code != Some(0) {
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
            runs.push(engine_run_local("govulncheck", "local", total_wall_ms));
        }
    }

    // 2. gosec Go AST security scanner
    if let Some(bin) = gosec_bin {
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
            let mut args = vec!["-fmt=json".to_owned(), "-quiet".to_owned()];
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
            runs.push(engine_run_local("gosec", "local", total_wall_ms));
        }
    }

    // 3. gitleaks secrets + git history scanner
    if let Some(bin) = gitleaks_bin {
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
            runs.push(engine_run_local("gitleaks", "local", total_wall_ms));
        }
    }

    Ok(truncated)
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
        }
    }

    #[test]
    fn govulncheck_downgrades_unreachable_go_cves_and_preserves_called_and_mitigated() {
        let stream = br#"
{
  "config": { "protocol_version": "v1.0.0", "scanner_name": "govulncheck" }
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
        assert!(report.parsed_any);
        assert!(report.unreachable_ids.contains("CVE-2023-45288"));
        assert!(report.called_ids.contains("CVE-2024-9999"));
        assert!(!report.unreachable_ids.contains("CVE-2024-9999"));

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

        // Unreachable CVE downgraded from Critical -> Low with original_severity preserved.
        assert_eq!(findings[0].severity, Severity::Low);
        assert_eq!(findings[0].original_severity, Some(Severity::Critical));
        assert_eq!(findings[0].relevance, Some(FindingRelevance::Unreachable));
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
}
