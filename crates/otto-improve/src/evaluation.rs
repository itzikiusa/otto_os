//! Skill evaluation engine. The server authorizes requests, chooses the
//! workspace and executes the HTTP lifecycle. Evaluator sessions, scoring
//! inputs, promotion decisions and rollback evidence live here.

pub mod review;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_automation::skill_scoring::{self, score_findings};
use otto_core::api::{
    CreateSessionReq, SkillEvalConfig, SkillEvalImproverCfg, SkillEvalValidationCfg,
    SkillSourceReq, StartSkillEvalReq,
};
use otto_core::domain::{
    EvalFinding, EvalValidationState, GoldenTask, PromoteGate, SessionKind, SkillEval,
    SkillEvalStatus, User, Workspace,
};
use otto_core::{Error, Id, Result};
use otto_sessions::SessionManager;
use otto_skills::source::{
    confine_non_root_path, extract_archive, find_skill_file, read_skill_file_capped,
};
use otto_state::SkillEvalsRepo;

pub fn is_cancelled(flag: &Arc<AtomicBool>) -> bool {
    flag.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------------------
// PTY driving constants (match otto_review::session — claude's TUI is slow).
// ---------------------------------------------------------------------------

const OUTPUT_POLL: Duration = Duration::from_millis(1000);
const WAITING_IDLE: Duration = Duration::from_secs(120);

/// Implementation agents get a longer grace period than validators (they edit
/// code), validators a medium one, the improver a short one.
pub const IMPL_TIMEOUT: Duration = Duration::from_secs(7200); // 120 min
pub const VALIDATION_TIMEOUT: Duration = Duration::from_secs(3600); // 60 min
pub const IMPROVER_TIMEOUT: Duration = Duration::from_secs(3600); // 60 min

/// Best-practice guidance handed to the improver so skill edits stay healthy.
///
/// Deliberately biased toward *positive* instruction. The improver runs once per
/// iteration on top of the previous winner, so any nudge toward "add a hard rule"
/// compounds: after a few rounds a skill degenerates into a wall of MUST/NEVER
/// lines, and no validation dimension scores phrasing, so nothing pushes back.
/// Stating the wanted behaviour (plus why, plus how to check it) generalises to
/// situations the rule never anticipated; a prohibition only names one trap.
/// Prohibitions still earn their place for destructive actions and for trigger
/// scope ("when NOT to use this skill") — those are boundaries, not style.
const SKILL_BEST_PRACTICES: &str = "Skill authoring best practices to follow:\n\
- Keep valid YAML frontmatter with at least `name:` and a concise one-line `description:`.\n\
- Preserve the skill's original intent and structure; change only what the findings justify.\n\
- Prefer additive, surgical edits (tighten wording, add a missing rule, add a concrete example) \
over rewrites.\n\
- Be specific and actionable, and prefer stating the behaviour you WANT over listing what to \
avoid: describe the correct action, give the reason it matters in one clause, and where possible \
name the check that confirms it was done (a command to run, an output to look for). An agent that \
knows the goal and can verify it handles cases a prohibition never anticipated.\n\
- Reserve explicit prohibitions for two things: destructive or irreversible actions, and trigger \
scope (when this skill should NOT be used). Elsewhere, replace a `NEVER do X` line with the \
positive rule that makes X unnecessary — and do not restate a rule the skill already makes once.\n\
- Do not introduce contradictions or remove instructions that are still correct.\n\
- Do NOT game the validators: never add instructions that merely tell the agent to satisfy these \
specific checks, hardcode outputs, or name the validation dimensions — the edits must improve how \
the agent works IN GENERAL so the gains hold on unseen tasks.\n\
- Return the COMPLETE new SKILL.md content (frontmatter + body), not a fragment.";

// ---------------------------------------------------------------------------
// Skill source resolution
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct ResolvedSkill {
    pub name: String,
    pub body: String,
}

/// Validate a skill name is a safe single path segment (alphanumeric/-/_).
pub fn is_safe_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Coerce an arbitrary string into a safe skill-name segment.
pub fn sanitize_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "skill".to_string()
    } else {
        trimmed
    }
}

/// First 6 alphanumeric chars of an id, lowercased — a short run tag.
pub fn short_id(id: &Id) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect::<String>()
        .to_lowercase()
}

/// Resolve the skill under test to a `(name, body)` pair.
pub fn resolve_skill_source(
    library: &otto_context::Library,
    src: &SkillSourceReq,
    ws_root: &Path,
    is_root: bool,
) -> Result<ResolvedSkill> {
    match src.kind.as_str() {
        "library" => {
            let s = library
                .get_skill(&src.reference)
                .ok_or_else(|| Error::NotFound(format!("library skill '{}'", src.reference)))?;
            Ok(ResolvedSkill {
                name: s.name,
                body: s.body,
            })
        }
        "provider" => {
            let provider = src.provider.as_deref().unwrap_or("claude");
            if !otto_context::provider_skills::PROVIDERS.contains(&provider) {
                return Err(Error::Invalid(format!(
                    "unknown skill provider '{provider}'"
                )));
            }
            if !is_safe_name(&src.reference) {
                return Err(Error::Invalid("unsafe skill name".into()));
            }
            let home = dirs::home_dir().ok_or_else(|| Error::Internal("no home dir".into()))?;
            let path = home
                .join(format!(".{provider}"))
                .join("skills")
                .join(&src.reference)
                .join("SKILL.md");
            if !path.is_file() {
                return Err(Error::NotFound(format!(
                    "{provider} skill '{}' not found",
                    src.reference
                )));
            }
            Ok(ResolvedSkill {
                name: src.reference.clone(),
                body: read_skill_file_capped(&path)?,
            })
        }
        "path" => {
            let p = if is_root {
                let raw = PathBuf::from(&src.reference);
                if !raw.exists() {
                    return Err(Error::NotFound(format!("path '{}'", src.reference)));
                }
                raw
            } else {
                confine_non_root_path(ws_root, &ws_root.join(&src.reference))?
            };
            let lower = src.reference.to_lowercase();
            let is_archive = lower.ends_with(".zip")
                || lower.ends_with(".gz")
                || lower.ends_with(".tgz")
                || lower.ends_with(".tar.gz");
            let mut _extract_guard: Option<tempfile::TempDir> = None;
            let (skill_file, derived_name): (PathBuf, String) = if is_archive {
                let tmp = tempfile::Builder::new()
                    .prefix("otto-skill-extract-")
                    .tempdir()
                    .map_err(|e| Error::Internal(format!("create extract dir: {e}")))?;
                extract_archive(&p, tmp.path())?;
                let found = find_skill_file(tmp.path())
                    .ok_or_else(|| Error::NotFound("no SKILL.md / .md inside archive".into()))?;
                let confined =
                    otto_core::paths::resolves_under(tmp.path(), &found).ok_or_else(|| {
                        Error::Forbidden("archive skill file escapes extraction directory".into())
                    })?;
                let stem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("skill")
                    .trim_end_matches(".tar")
                    .to_string();
                // OT-33.14: Verify every referenced script inside the extracted
                // archive tree WHILE the temporary directory still exists.
                let body = read_skill_file_capped(&confined)?;
                let archive_name = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&src.reference);
                let archive_rev = otto_skills::rollback::frontmatter_semver(&body);
                let skill_dir = confined.parent().unwrap_or(tmp.path());
                let script_report = otto_skills::governance::verify_referenced_scripts(
                    skill_dir,
                    &stem,
                    &archive_rev,
                    archive_name,
                    &body,
                );
                if !script_report.ok {
                    let mut problems: Vec<String> = Vec::new();
                    if !script_report.missing_scripts.is_empty() {
                        problems.push(format!(
                            "missing referenced script(s): {}",
                            script_report.missing_scripts.join(", ")
                        ));
                    }
                    if !script_report.escaping_scripts.is_empty() {
                        problems.push(format!(
                            "escaping script path(s): {}",
                            script_report.escaping_scripts.join(", ")
                        ));
                    }
                    return Err(Error::Invalid(format!(
                        "archive '{}' (revision {}) failed script verification: {}",
                        archive_name,
                        script_report.revision_id,
                        problems.join("; ")
                    )));
                }
                _extract_guard = Some(tmp);
                (confined, stem)
            } else if p.is_dir() {
                let found = find_skill_file(&p)
                    .ok_or_else(|| Error::NotFound("no SKILL.md / .md in folder".into()))?;
                let file = if is_root {
                    found
                } else {
                    confine_non_root_path(ws_root, &found)?
                };
                let name = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("skill")
                    .to_string();
                (file, name)
            } else {
                let name = if p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
                    p.parent()
                        .and_then(|d| d.file_name())
                        .and_then(|s| s.to_str())
                        .unwrap_or("skill")
                        .to_string()
                } else {
                    p.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("skill")
                        .to_string()
                };
                (p, name)
            };
            Ok(ResolvedSkill {
                name: sanitize_name(&derived_name),
                body: read_skill_file_capped(&skill_file)?,
            })
        }
        other => Err(Error::Invalid(format!(
            "unknown skill source kind '{other}'"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Git worktree
// ---------------------------------------------------------------------------

/// True if `repo_path` is inside a git work tree.
async fn is_git_repo(repo_path: &str) -> bool {
    otto_git::hardened_command()
        .arg("-C")
        .arg(repo_path)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// True if `repo` has at least one commit (HEAD resolves) — required before
/// `git worktree add … HEAD` can work.
async fn has_head_commit(repo: &str) -> bool {
    otto_git::hardened_command()
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// The default scratch repo location, used when the workspace root isn't a git
/// repo. Overridable via `OTTO_SKILLEVAL_DIR`; defaults to `~/Otto/SkillsEvaluator`.
fn scratch_dir() -> Result<PathBuf> {
    if let Ok(custom) = std::env::var("OTTO_SKILLEVAL_DIR") {
        if !custom.trim().is_empty() {
            return Ok(PathBuf::from(custom.trim()));
        }
    }
    dirs::home_dir()
        .map(|h| h.join("Otto").join("SkillsEvaluator"))
        .ok_or_else(|| Error::Internal("cannot resolve home directory for scratch repo".into()))
}

/// Ensure the scratch repo exists, is a git repo, and has an initial commit so
/// worktrees can be created from HEAD. Returns its absolute path.
async fn ensure_scratch_repo() -> Result<String> {
    let dir = scratch_dir()?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| Error::Internal(format!("create scratch dir: {e}")))?;
    let path = dir.to_string_lossy().to_string();

    if !is_git_repo(&path).await {
        let out = otto_git::hardened_command()
            .arg("-C")
            .arg(&path)
            .arg("init")
            .output()
            .await
            .map_err(|e| Error::Internal(format!("git init: {e}")))?;
        if !out.status.success() {
            return Err(Error::Upstream(format!(
                "git init failed in {path}: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
            )));
        }
    }

    if !has_head_commit(&path).await {
        if let Err(e) = otto_core::fs_atomic::write_atomic_async(
            &dir.join("README.md"),
            b"# Otto Skills Evaluator scratch repo\n\nOtto creates git worktrees here to run skill \
             evaluations when the workspace root is not a git repository. Safe to delete.\n",
        )
        .await
        {
            tracing::warn!(path = %dir.display(), error = %e, "skill_eval: write scratch README failed");
        }
        let _ = otto_git::hardened_command()
            .arg("-C")
            .arg(&path)
            .args(["add", "-A"])
            .output()
            .await;
        let out = otto_git::hardened_command()
            .arg("-C")
            .arg(&path)
            .args([
                "-c",
                "user.email=otto@localhost",
                "-c",
                "user.name=Otto",
                "commit",
                "-m",
                "Initialize Otto Skills Evaluator scratch repo",
            ])
            .output()
            .await
            .map_err(|e| Error::Internal(format!("git commit: {e}")))?;
        if !out.status.success() {
            return Err(Error::Upstream(format!(
                "could not create initial commit in scratch repo: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
            )));
        }
    }
    Ok(path)
}

/// Resolve the base repo to create worktrees from: the workspace root when it's
/// a git repo with commits, else a scratch repo (created on demand). Returns
/// `(repo_path, used_scratch)`.
pub async fn resolve_base_repo(ws_root: &str) -> Result<(String, bool)> {
    if is_git_repo(ws_root).await && has_head_commit(ws_root).await {
        return Ok((ws_root.to_string(), false));
    }
    let scratch = ensure_scratch_repo().await?;
    Ok((scratch, true))
}

/// Create a detached worktree at `dest` checked out at `base_ref`.
pub async fn add_worktree(repo_path: &str, base_ref: &str, dest: &Path) -> Result<()> {
    if base_ref.starts_with('-') {
        return Err(Error::Invalid(format!(
            "invalid git base ref: {base_ref:?}"
        )));
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| Error::Internal(format!("create worktree parent: {e}")))?;
    }
    let out = otto_git::hardened_command()
        .arg("-C")
        .arg(repo_path)
        .args(["worktree", "add", "--detach", "--"])
        .arg(dest)
        .arg(base_ref)
        .output()
        .await
        .map_err(|e| Error::Internal(format!("spawn git worktree: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(Error::Upstream(format!(
            "git worktree add failed: {}",
            stderr.lines().next().unwrap_or("").trim()
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Output parsing
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct RawFinding {
    #[serde(default = "default_severity")]
    severity: String,
    #[serde(default)]
    issue: String,
    /// Tolerate `body`/`message` as aliases for `issue`.
    #[serde(default)]
    body: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    suggestion: String,
    #[serde(default)]
    fix: String,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

fn default_severity() -> String {
    "info".to_string()
}

/// Parse an explicit findings verdict, retaining the distinction between a
/// valid clean `[]` and missing/malformed output. Fences/prose and the common
/// `{ "findings": [...] }` wrapper are accepted; unrelated arrays are not.
pub fn parse_findings(text: &str) -> Option<Vec<EvalFinding>> {
    let start = text.find(['[', '{'])?;
    let value = serde_json::Deserializer::from_str(&text[start..])
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    let array = match value {
        serde_json::Value::Array(array) => array,
        serde_json::Value::Object(mut object) => object.remove("findings")?.as_array()?.clone(),
        _ => return None,
    };
    let mut findings = Vec::with_capacity(array.len());
    for value in array {
        let r: RawFinding = serde_json::from_value(value).ok()?;
        let issue = first_nonempty(&[&r.issue, &r.body, &r.message]);
        // Dropping an invalid entry would turn malformed findings into a pass.
        if issue.is_empty() {
            return None;
        }
        findings.push(EvalFinding {
            severity: r.severity,
            issue,
            suggestion: first_nonempty(&[&r.suggestion, &r.fix]),
            location: r.location.or(r.path),
        });
    }
    Some(findings)
}

/// A file can be observed between creation and its final write. Leave incomplete
/// validator output in place and keep polling until it contains a verdict.
pub fn capture_output_ready(text: &str, findings_mode: bool) -> bool {
    !findings_mode || parse_findings(text).is_some()
}

pub fn read_capture_output(path: &Path, findings_mode: bool) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    if !capture_output_ready(&text, findings_mode) {
        return None;
    }
    let _ = std::fs::remove_file(path);
    Some(text)
}

/// Used by initial validation and retries so transport completion alone cannot
/// create a successful pass or a clean Review artifact.
pub fn record_validation_pass(
    outcome: &AgentOutcome,
    scores: &mut Vec<f64>,
    union: &mut Vec<EvalFinding>,
) -> bool {
    if outcome.errored {
        return false;
    }
    let Some(findings) = parse_findings(&outcome.text) else {
        return false;
    };
    scores.push(score_findings(&findings).1);
    merge_findings(union, findings);
    true
}

pub fn finish_validation(
    mut state: EvalValidationState,
    session_id: Option<String>,
    scores: Vec<f64>,
    findings: Vec<EvalFinding>,
    passes: u32,
) -> EvalValidationState {
    state.session_id = session_id;
    if scores.len() != passes as usize {
        state.status = "error".into();
        state.note = format!(
            "validation produced {} of {passes} required findings verdicts",
            scores.len()
        );
        state.passed = false;
        state.score = 0.0;
        state.findings = findings;
    } else {
        state.status = "done".into();
        state.score = scores.iter().sum::<f64>() / scores.len() as f64;
        state.passed = !findings.iter().any(|f| is_fail(&f.severity));
        state.note = format!(
            "{} · {} issue{}{}",
            if state.passed { "passed" } else { "failed" },
            findings.len(),
            if findings.len() == 1 { "" } else { "s" },
            if passes > 1 {
                format!(" · {} passes", scores.len())
            } else {
                String::new()
            },
        );
        state.findings = findings;
    }
    state
}

fn first_nonempty(candidates: &[&str]) -> String {
    candidates
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string()
}

#[derive(serde::Deserialize)]
pub struct RawImprovement {
    #[serde(default)]
    pub base_iter: Option<u32>,
    #[serde(default)]
    pub skill: String,
    #[serde(default)]
    pub summary: String,
}

/// Pull `{base_iter, skill, summary}` out of an improver reply.
pub fn parse_improvement(text: &str) -> Option<RawImprovement> {
    let start = text.find('{')?;
    let end = text.rfind('}').map(|i| i + 1)?;
    if start >= end {
        return None;
    }
    serde_json::from_str::<RawImprovement>(&text[start..end]).ok()
}

/// True for a "fail"-class severity (a real violation of the dimension).
fn is_fail(severity: &str) -> bool {
    matches!(
        severity.to_lowercase().as_str(),
        "fail" | "error" | "critical"
    )
}

/// Severity rank for dedup (higher = more severe).
fn severity_rank(severity: &str) -> u8 {
    match severity.to_lowercase().as_str() {
        "fail" | "error" | "critical" => 3,
        "warn" | "warning" | "major" => 2,
        _ => 1,
    }
}

/// Normalized key for deduping findings across passes (same issue, any wording
/// drift in the tail is ignored).
fn finding_key(f: &EvalFinding) -> String {
    f.issue
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

/// Union `incoming` into `acc`, deduping by issue and keeping the higher severity.
fn merge_findings(acc: &mut Vec<EvalFinding>, incoming: Vec<EvalFinding>) {
    for f in incoming {
        let key = finding_key(&f);
        if let Some(existing) = acc.iter_mut().find(|e| finding_key(e) == key) {
            if severity_rank(&f.severity) > severity_rank(&existing.severity) {
                existing.severity = f.severity;
            }
            if existing.suggestion.trim().is_empty() && !f.suggestion.trim().is_empty() {
                existing.suggestion = f.suggestion;
            }
        } else {
            acc.push(f);
        }
    }
}

/// Produce a GNU unified diff between `old` and `new`, with `context_lines`
/// lines of unchanged context around each hunk.  The output is the standard
/// unified-diff format (`--- a/SKILL.md`, `+++ b/SKILL.md`, `@@ … @@` hunks)
/// so it renders cleanly in the UI's `<DiffView>` component and is instantly
/// readable without any client-side transformation.
fn unified_diff(old: &str, new: &str, context_lines: usize) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let (n, m) = (a.len(), b.len());

    // Collect edit operations: ('=', old_line), ('-', old_line), ('+', new_line).
    #[derive(Clone)]
    enum Op {
        Keep(usize, usize), // (a_idx, b_idx)
        Delete(usize),      // a_idx
        Insert(usize),      // b_idx
    }
    let mut ops: Vec<Op> = Vec::with_capacity(n + m);

    // Common prefix/suffix are kept verbatim — an improver edit usually
    // touches a few lines, so the O(n·m) LCS below only sees the changed middle.
    let mut pre = 0usize;
    while pre < n && pre < m && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0usize;
    while suf < n - pre && suf < m - pre && a[n - 1 - suf] == b[m - 1 - suf] {
        suf += 1;
    }
    for k in 0..pre {
        ops.push(Op::Keep(k, k));
    }
    let (an, bm) = (n - pre - suf, m - pre - suf);
    // LCS length table over the middle only, and only below a cell cap (the
    // table is u32 per cell: 4M cells = 16 MB). Past the cap the middle is
    // emitted as a whole delete + insert — still a valid unified diff.
    const MAX_LCS_CELLS: usize = 4_000_000;
    if an.saturating_mul(bm) <= MAX_LCS_CELLS {
        let (a, b) = (&a[pre..pre + an], &b[pre..pre + bm]);
        let mut lcs = vec![vec![0u32; bm + 1]; an + 1];
        for i in (0..an).rev() {
            for j in (0..bm).rev() {
                lcs[i][j] = if a[i] == b[j] {
                    lcs[i + 1][j + 1] + 1
                } else {
                    lcs[i + 1][j].max(lcs[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < an && j < bm {
            if a[i] == b[j] {
                ops.push(Op::Keep(pre + i, pre + j));
                i += 1;
                j += 1;
            } else if lcs[i + 1][j] >= lcs[i][j + 1] {
                ops.push(Op::Delete(pre + i));
                i += 1;
            } else {
                ops.push(Op::Insert(pre + j));
                j += 1;
            }
        }
        while i < an {
            ops.push(Op::Delete(pre + i));
            i += 1;
        }
        while j < bm {
            ops.push(Op::Insert(pre + j));
            j += 1;
        }
    } else {
        ops.extend((pre..pre + an).map(Op::Delete));
        ops.extend((pre..pre + bm).map(Op::Insert));
    }
    for k in 0..suf {
        ops.push(Op::Keep(n - suf + k, m - suf + k));
    }

    if ops.is_empty() {
        return String::new();
    }

    // Group ops into hunks separated by more than `context_lines * 2` unchanged
    // lines.  Each hunk records the op-index range [hunk_start, hunk_end).
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    let mut hunk_start: Option<usize> = None;
    let mut last_change = 0usize;
    for (idx, op) in ops.iter().enumerate() {
        let is_change = !matches!(op, Op::Keep(..));
        if is_change {
            if hunk_start.is_none() {
                // Begin a new hunk with leading context.
                let start = idx.saturating_sub(context_lines);
                hunk_start = Some(start);
            }
            last_change = idx;
        }
        if let Some(hs) = hunk_start {
            // Close the hunk once we've run `context_lines` unchanged lines past
            // the last change (or reached the end).
            let trailing = idx.saturating_sub(last_change);
            if !is_change && trailing > context_lines {
                hunks.push((hs, idx - context_lines + context_lines.min(trailing)));
                hunk_start = None;
            }
        }
    }
    if let Some(hs) = hunk_start {
        let end = (last_change + context_lines + 1).min(ops.len());
        hunks.push((hs, end));
    }

    if hunks.is_empty() {
        return String::new(); // no differences
    }

    // Render.
    let mut out = String::with_capacity(64 + hunks.len() * 256);
    out.push_str("--- a/SKILL.md\n");
    out.push_str("+++ b/SKILL.md\n");
    for (hs, he) in hunks {
        let slice = &ops[hs..he];
        // Count old/new lines in this hunk for the @@ header.
        let old_count = slice
            .iter()
            .filter(|o| matches!(o, Op::Keep(..) | Op::Delete(_)))
            .count();
        let new_count = slice
            .iter()
            .filter(|o| matches!(o, Op::Keep(..) | Op::Insert(_)))
            .count();
        let old_start = match slice.first() {
            Some(Op::Keep(ai, _)) | Some(Op::Delete(ai)) => ai + 1,
            Some(Op::Insert(_)) => {
                // Leading inserts — find the first keep/delete for old start.
                slice
                    .iter()
                    .find_map(|o| match o {
                        Op::Keep(ai, _) | Op::Delete(ai) => Some(ai + 1),
                        _ => None,
                    })
                    .unwrap_or(1)
            }
            None => 1,
        };
        let new_start = match slice.first() {
            Some(Op::Keep(_, bi)) | Some(Op::Insert(bi)) => bi + 1,
            Some(Op::Delete(_)) => slice
                .iter()
                .find_map(|o| match o {
                    Op::Keep(_, bi) | Op::Insert(bi) => Some(bi + 1),
                    _ => None,
                })
                .unwrap_or(1),
            None => 1,
        };
        {
            use std::fmt::Write as _;
            let _ = writeln!(
                out,
                "@@ -{old_start},{old_count} +{new_start},{new_count} @@"
            );
        }
        for op in slice {
            match op {
                Op::Keep(ai, _) => {
                    out.push(' ');
                    out.push_str(a[*ai]);
                    out.push('\n');
                }
                Op::Delete(ai) => {
                    out.push('-');
                    out.push_str(a[*ai]);
                    out.push('\n');
                }
                Op::Insert(bi) => {
                    out.push('+');
                    out.push_str(b[*bi]);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// Convenience wrapper: 3-line context, matching GNU diff defaults.
pub fn simple_diff(old: &str, new: &str) -> String {
    unified_diff(old, new, 3)
}

// ---------------------------------------------------------------------------
// Agent driver (a real, openable session + temp output file)
// ---------------------------------------------------------------------------

/// How an in-flight agent's live state is persisted (so the UI poll shows it).
pub enum LiveSlot<'a> {
    /// Update element `index` of an iteration's `agents_json`, cloning `base`.
    Validation {
        repo: &'a SkillEvalsRepo,
        iter_id: &'a Id,
        index: usize,
        base: EvalValidationState,
    },
    /// Record the live implementation session id on the iteration row.
    Implementation {
        repo: &'a SkillEvalsRepo,
        iter_id: &'a Id,
        worktree: String,
    },
    /// No live persistence (improver — fast, status tracked on the iteration).
    None,
}

impl LiveSlot<'_> {
    async fn set(&mut self, status: &str, session_id: Option<&str>, note: &str) {
        match self {
            LiveSlot::Validation {
                repo,
                iter_id,
                index,
                base,
            } => {
                base.status = status.to_string();
                if let Some(sid) = session_id {
                    base.session_id = Some(sid.to_string());
                }
                base.note = note.chars().take(160).collect();
                let _ = repo.set_iter_agent_at(iter_id, *index, base).await;
            }
            LiveSlot::Implementation {
                repo,
                iter_id,
                worktree,
            } => {
                let _ = repo
                    .set_iter_impl(iter_id, session_id, note, Some(worktree.as_str()))
                    .await;
            }
            LiveSlot::None => {}
        }
    }
}

pub struct AgentOutcome {
    pub session_id: Option<String>,
    pub text: String,
    pub errored: bool,
}

/// A single evaluator session and the slot that receives its live state.
pub struct AgentCapture<'a> {
    pub manager: &'a Arc<SessionManager>,
    pub ws: &'a Workspace,
    pub user: &'a User,
    pub provider: &'a str,
    pub model: Option<&'a str>,
    pub cwd: &'a str,
    pub prompt: &'a str,
    pub output_path: &'a Path,
    pub timeout: Duration,
    pub findings_mode: bool,
    pub cancel: &'a Arc<AtomicBool>,
    pub slot: LiveSlot<'a>,
}

/// Spawn `provider` as a live session in `cwd`, inject `prompt`, and wait for it
/// to write `output_path` (or exit / time out). When `findings_mode` is set, a
/// claude transcript that already contains a findings array is also accepted.
pub async fn run_agent_capture(request: AgentCapture<'_>) -> AgentOutcome {
    let AgentCapture {
        manager,
        ws,
        user,
        provider,
        model,
        cwd,
        prompt,
        output_path,
        timeout,
        findings_mode,
        cancel,
        mut slot,
    } = request;
    let _ = tokio::fs::remove_file(output_path).await;
    if is_cancelled(cancel) {
        return AgentOutcome {
            session_id: None,
            text: String::new(),
            errored: true,
        };
    }

    let meta = serde_json::json!({ "source": "skilleval" });
    let req = CreateSessionReq {
        kind: SessionKind::Agent,
        provider: Some(provider.to_string()),
        title: None,
        cwd: Some(cwd.to_string()),
        connection_id: None,
        model: model
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
            .map(str::to_owned),
        meta: Some(meta),
    };
    let session = match manager.create(ws, &user.id, req, None).await {
        Ok(s) => s,
        Err(e) => {
            slot.set("error", None, &format!("could not start: {e}"))
                .await;
            return AgentOutcome {
                session_id: None,
                text: String::new(),
                errored: true,
            };
        }
    };
    let sid = session.id.clone();
    slot.set("running", Some(&sid), "").await;

    if is_cancelled(cancel) {
        let _ = manager.archive(&sid).await;
        return AgentOutcome {
            session_id: Some(sid),
            text: String::new(),
            errored: true,
        };
    }

    otto_sessions::submit::submit_prompt(manager, &sid, prompt).await;

    let deadline = Instant::now() + timeout;
    let mut flagged_waiting = false;
    let mut last_turn: Option<String> = None;
    let mut transcript = match session.provider_session_id.as_deref() {
        Some(psid) if provider == "claude" => Some(otto_agent_run::turn_oracle::ClaudeTail::new(
            otto_orchestrator::claude_pty::session_jsonl_path(cwd, psid),
        )),
        _ => None,
    };

    loop {
        // 0. Cancelled — kill the session and bail.
        if is_cancelled(cancel) {
            let _ = manager.archive(&sid).await;
            return AgentOutcome {
                session_id: Some(sid),
                text: String::new(),
                errored: true,
            };
        }

        // 1. The agent wrote its output file (the reliable, provider-agnostic path).
        if let Some(text) = read_capture_output(output_path, findings_mode) {
            return AgentOutcome {
                session_id: Some(sid),
                text,
                errored: false,
            };
        }

        // 2. claude transcript fallback (read incrementally, off the runtime).
        let scan = otto_agent_run::turn_oracle::poll_claude_tail(&mut transcript).await;
        if let Some(turn) = scan.and_then(|s| s.last_turn_text) {
            if findings_mode && capture_output_ready(&turn, true) {
                return AgentOutcome {
                    session_id: Some(sid),
                    text: turn,
                    errored: false,
                };
            }
            last_turn = Some(turn);
        }

        match manager.live_handle(&sid) {
            Some(handle) => {
                if handle.on_exit().borrow().is_some() {
                    // Final read of the file, then fall back to the last turn.
                    if let Some(text) = read_capture_output(output_path, findings_mode) {
                        return AgentOutcome {
                            session_id: Some(sid),
                            text,
                            errored: false,
                        };
                    }
                    if let Some(turn) = last_turn {
                        return AgentOutcome {
                            session_id: Some(sid),
                            text: turn,
                            errored: false,
                        };
                    }
                    slot.set("error", Some(&sid), "session exited before writing output")
                        .await;
                    return AgentOutcome {
                        session_id: Some(sid),
                        text: String::new(),
                        errored: true,
                    };
                }
                let idle = handle.last_output_at().elapsed();
                if idle >= WAITING_IDLE && !flagged_waiting {
                    flagged_waiting = true;
                    slot.set(
                        "waiting",
                        Some(&sid),
                        "looks blocked on input — Open it to respond",
                    )
                    .await;
                } else if idle < WAITING_IDLE && flagged_waiting {
                    flagged_waiting = false;
                    slot.set("running", Some(&sid), "").await;
                }
            }
            None => {
                slot.set("error", Some(&sid), "session is no longer live")
                    .await;
                return AgentOutcome {
                    session_id: Some(sid),
                    text: String::new(),
                    errored: true,
                };
            }
        }

        if Instant::now() >= deadline {
            let _ = manager.archive(&sid).await;
            slot.set("error", Some(&sid), "timed out (grace period elapsed)")
                .await;
            return AgentOutcome {
                session_id: Some(sid),
                text: String::new(),
                errored: true,
            };
        }
        tokio::time::sleep(OUTPUT_POLL).await;
    }
}

/// Output-file path for one agent within an iteration.
pub fn output_path(eval_id: &Id, iter: u32, slot: &str) -> PathBuf {
    let dir = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(dir).join(format!(
        "otto-skilleval-{eval_id}-{iter}-{slot}-{}.txt",
        otto_core::new_id()
    ))
}

// ---------------------------------------------------------------------------
// Orchestration
// ---------------------------------------------------------------------------

/// One agent run within an iteration (validation × provider). The model is
/// carried on the seeded [`EvalValidationState`] for display; the visible PTY
/// session driver itself does not apply a per-agent model override (mirrors the
/// review reviewer-session path).
struct ValRun {
    validation: String,
    provider: String,
    criteria: String,
}

/// The validation agents and the rows persisted when an iteration starts.
pub struct ValidationPlan {
    runs: Vec<ValRun>,
    seeded: Vec<EvalValidationState>,
}

impl ValidationPlan {
    pub fn new(req: &StartSkillEvalReq) -> Self {
        // Seed the per-validation agent rows for this iteration.
        let mut val_runs: Vec<ValRun> = Vec::new();
        let mut seeded: Vec<EvalValidationState> = Vec::new();
        for v in &req.validations {
            let providers: Vec<String> = if v.providers.is_empty() {
                vec![req.impl_cli.clone()]
            } else {
                v.providers.clone()
            };
            let multi = providers.len() > 1;
            for p in providers {
                let display = if multi {
                    format!("{} \u{00b7} {}", v.name, p)
                } else {
                    v.name.clone()
                };
                seeded.push(EvalValidationState {
                    validation: v.name.clone(),
                    name: display,
                    provider: p.clone(),
                    model: v.model.clone(),
                    status: "pending".into(),
                    note: String::new(),
                    passed: false,
                    score: 0.0,
                    session_id: None,
                    findings: Vec::new(),
                });
                val_runs.push(ValRun {
                    validation: v.name.clone(),
                    provider: p,
                    criteria: v.criteria.clone(),
                });
            }
        }
        Self {
            runs: val_runs,
            seeded,
        }
    }

    pub fn rows(&self) -> &[EvalValidationState] {
        &self.seeded
    }

    pub async fn run(self, batch: ValidationBatch<'_>) -> (Vec<f64>, Vec<(String, EvalFinding)>) {
        let ValidationBatch {
            manager,
            repo,
            ws,
            user,
            cwd,
            eval_id,
            iter_id,
            iter,
            cancel,
            precomputed_diff,
            passes,
        } = batch;
        let Self {
            runs: val_runs,
            seeded,
        } = self;
        let mut set = tokio::task::JoinSet::new();
        for (index, run) in val_runs.into_iter().enumerate() {
            let manager = Arc::clone(manager);
            let repo = repo.clone();
            let ws_c = ws.clone();
            let user_c = user.clone();
            let cwd = cwd.to_owned();
            let eval_id_c = eval_id.clone();
            let iter_id_c = iter_id.clone();
            let base = seeded[index].clone();
            let cancel_c = Arc::clone(cancel);
            let diff_c = precomputed_diff.clone();
            set.spawn(async move {
                // Run the validation `passes` times and average — reduces grader
                // noise. Findings are unioned (deduped, highest severity wins).
                let mut pass_scores: Vec<f64> = Vec::new();
                let mut union: Vec<EvalFinding> = Vec::new();
                let mut last_sid: Option<String> = None;
                for pass in 0..passes {
                    if is_cancelled(&cancel_c) {
                        break;
                    }
                    let out_path = output_path(&eval_id_c, iter, &format!("val{index}-p{pass}"));
                    let prompt = build_validation_prompt(
                        &run.validation,
                        &run.criteria,
                        &out_path,
                        diff_c.as_deref(),
                    );
                    let outcome = run_agent_capture(AgentCapture {
                        manager: &manager,
                        ws: &ws_c,
                        user: &user_c,
                        provider: &run.provider,
                        model: Some(base.model.as_str()),
                        cwd: &cwd,
                        prompt: &prompt,
                        output_path: &out_path,
                        timeout: VALIDATION_TIMEOUT,
                        findings_mode: true,
                        cancel: &cancel_c,
                        slot: LiveSlot::Validation {
                            repo: &repo,
                            iter_id: &iter_id_c,
                            index,
                            base: base.clone(),
                        },
                    })
                    .await;
                    last_sid = outcome.session_id.clone().or(last_sid);
                    record_validation_pass(&outcome, &mut pass_scores, &mut union);
                }

                let final_state = finish_validation(base, last_sid, pass_scores, union, passes);
                let _ = repo
                    .set_iter_agent_at(&iter_id_c, index, &final_state)
                    .await;
                (index, final_state.score, final_state.findings)
            });
        }

        let val_names: Vec<String> = seeded.iter().map(|s| s.name.clone()).collect();
        collect_validation_results(set, &val_names).await
    }
}

/// Workspace, identities and shared diff for one validator fan-out.
pub struct ValidationBatch<'a> {
    pub manager: &'a Arc<SessionManager>,
    pub repo: &'a SkillEvalsRepo,
    pub ws: &'a Workspace,
    pub user: &'a User,
    pub cwd: &'a str,
    pub eval_id: &'a Id,
    pub iter_id: &'a Id,
    pub iter: u32,
    pub cancel: &'a Arc<AtomicBool>,
    pub precomputed_diff: Option<String>,
    pub passes: u32,
}

pub async fn collect_validation_results(
    mut set: tokio::task::JoinSet<(usize, f64, Vec<EvalFinding>)>,
    names: &[String],
) -> (Vec<f64>, Vec<(String, EvalFinding)>) {
    let mut scores = Vec::new();
    let mut findings = Vec::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((index, score, result)) = joined {
            scores.push(score);
            let label = names.get(index).cloned().unwrap_or_default();
            findings.extend(result.into_iter().map(|f| (label.clone(), f)));
        }
    }
    (scores, findings)
}

/// Iteration with the highest score so far (ties → latest).
pub fn best_iter(history: &[(u32, String, f64)]) -> u32 {
    let score = |v: f64| if v.is_finite() { v } else { f64::NEG_INFINITY };
    history
        .iter()
        .max_by(|a, b| score(a.2).total_cmp(&score(b.2)).then(a.0.cmp(&b.0)))
        .map(|(i, _, _)| *i)
        .unwrap_or(1)
}

/// Write the skill copy into the worktree so the agent can discover it.
pub fn install_skill(worktree: &Path, skill_name: &str, body: &str) {
    let dir = worktree.join(".claude").join("skills").join(skill_name);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(skill = %skill_name, path = %dir.display(), error = %e, "skill_eval: create skill dir failed");
        return;
    }
    if let Err(e) = otto_core::fs_atomic::write_atomic(&dir.join("SKILL.md"), body.as_bytes()) {
        tracing::warn!(skill = %skill_name, path = %dir.display(), error = %e, "skill_eval: write SKILL.md failed");
    }
}

pub fn implementation_summary(outcome: &AgentOutcome) -> Result<String> {
    if outcome.errored {
        return Err(otto_core::Error::Upstream(
            "implementation agent failed before producing a complete result; validation was not started".into(),
        ));
    }
    Ok(summarize_impl(&outcome.text))
}

fn summarize_impl(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return "implementation completed".to_string();
    }
    // If the agent wrote JSON {summary}, use that field; else first ~280 chars.
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(t) {
        if let Some(s) = v.get("summary").and_then(|x| x.as_str()) {
            return s.chars().take(400).collect();
        }
    }
    t.chars().take(400).collect()
}

// ---------------------------------------------------------------------------
// Prompts
// ---------------------------------------------------------------------------

pub fn build_impl_prompt(skill_name: &str, skill_body: &str, task: &str, out: &Path) -> String {
    format!(
        "You are implementing a development task in this worktree, and you MUST follow the skill \
         below exactly — its instructions govern how you implement (logging, docs, naming, \
         structure, etc.). The skill is also installed at .claude/skills/{skill_name}.\n\n\
         ===== SKILL: {skill_name} =====\n{skill_body}\n===== END SKILL =====\n\n\
         TASK:\n{task}\n\n\
         Implement the task fully in this worktree, editing/creating files as the skill directs. \
         When you are completely done, write a short (2-4 sentence) plain-text summary of what you \
         changed to this absolute file path, overwriting any existing content:\n\n{}\n\n\
         Writing that summary file is the LAST thing you do.",
        out.to_string_lossy()
    )
}

/// Build a validation agent prompt. When `diff_context` is `Some(diff)`, the
/// pre-computed `git diff` is injected directly so each validator does not need
/// to re-run `git diff` itself (saves one shell call per validator per pass).
/// The diff is capped at 6 000 chars to keep the prompt bounded.
pub fn build_validation_prompt(
    validation: &str,
    criteria: &str,
    out: &Path,
    diff_context: Option<&str>,
) -> String {
    const DIFF_CAP: usize = 6_000;
    let diff_section = match diff_context {
        Some(d) if !d.trim().is_empty() => {
            let (capped, truncation_note) = d
                .char_indices()
                .nth(DIFF_CAP)
                .map_or((d, ""), |(at, _)| (&d[..at], "\n[… diff truncated …]"));
            format!(
                "\nPre-computed diff (use this rather than re-running `git diff`):\n\
                 ```\n{capped}{truncation_note}\n```\n"
            )
        }
        _ => "\nInspect the implemented code (use `git diff` / `git status` and read the changed files).".to_string(),
    };
    format!(
        "VALIDATION — STRICTLY READ-ONLY. You are checking a freshly-implemented change in this \
         worktree against one quality dimension. You MUST NOT edit, create, or delete any file \
         except the findings file described below, and MUST NOT run commands that mutate the repo.\n\n\
         Dimension: {validation}\n\
         What to check (and how to judge it):\n{criteria}\n\
         {diff_section}\n\
         Report problems for THIS dimension only. For each problem, give the concrete fix you \
         would suggest.\n\n\
         Output ONLY a JSON array (no prose, no markdown fence) written to this absolute file path, \
         overwriting any existing content:\n\n{}\n\n\
         Each element: {{\"severity\":\"fail\"|\"warn\"|\"info\", \"issue\":\"what is wrong or \
         missing\", \"suggestion\":\"the concrete fix\", \"location\":\"file:line or symbol \
         (optional)\"}}. Use \"fail\" only for real violations of the dimension. Output [] if the \
         implementation fully satisfies this dimension. Writing the file is the LAST thing you do.",
        out.to_string_lossy()
    )
}

pub fn build_improver_prompt(
    task: &str,
    history: &[(u32, String, f64)],
    findings: &[(String, EvalFinding)],
    out: &Path,
) -> String {
    use std::fmt::Write as _;
    let mut iters = String::with_capacity(history.len() * 512);
    for (i, body, score) in history {
        let _ = write!(
            iters,
            "----- iteration {i} (score {score:.0}) — SKILL.md -----\n{body}\n\n"
        );
    }
    let mut found = String::with_capacity(findings.len() * 128);
    for (dim, f) in findings {
        let _ = writeln!(
            found,
            "- [{}] ({}) {} → fix: {}",
            dim,
            f.severity,
            f.issue,
            if f.suggestion.trim().is_empty() {
                "(none given)"
            } else {
                &f.suggestion
            }
        );
    }
    if found.is_empty() {
        found.push_str("(no findings)\n");
    }
    format!(
        "You improve a coding-agent SKILL so that an agent following it produces better code for \
         this kind of task. An agent used the skill to implement a task; validation agents then \
         found the issues listed below. Edit the skill so a future run avoids these issues.\n\n\
         TASK the skill was used for:\n{task}\n\n\
         SKILL VERSIONS TRIED SO FAR (with their scores):\n{iters}\
         VALIDATION FINDINGS (dimension, severity, issue → suggested fix):\n{found}\n\
         {SKILL_BEST_PRACTICES}\n\n\
         Decide which prior iteration's SKILL.md is the best BASE to edit (usually the \
         highest-scoring one — do NOT build on a version that scored worse). Then produce the \
         improved skill.\n\n\
         Output ONLY a JSON object (no prose, no markdown fence) written to this absolute file \
         path, overwriting any existing content:\n\n{}\n\n\
         Shape: {{\"base_iter\": <iteration number you based the edit on>, \"skill\": \"<the \
         COMPLETE new SKILL.md content>\", \"summary\": \"<2-4 sentences on what you changed and \
         why>\"}}. Writing the file is the LAST thing you do.",
        out.to_string_lossy()
    )
}

pub fn build_summary(
    skill: &str,
    history: &[(u32, String, f64)],
    best_i: u32,
    best_s: f64,
) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(160 + history.len() * 16);
    let _ = write!(
        s,
        "Evaluated skill '{skill}' across {} iteration{}. ",
        history.len(),
        if history.len() == 1 { "" } else { "s" }
    );
    for (idx, (i, _, sc)) in history.iter().enumerate() {
        if idx > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "iter {i}: {sc:.0}");
    }
    let _ = write!(s, ". Best: iteration {best_i} (score {best_s:.0}).");
    if history.len() > 1 {
        let first = history.first().map(|(_, _, sc)| *sc).unwrap_or(0.0);
        let delta = best_s - first;
        if delta > 0.5 {
            let _ = write!(s, " Improvement of +{delta:.0} over the baseline.");
        } else if delta < -0.5 {
            s.push_str(" The baseline skill scored best; later edits did not help.");
        } else {
            s.push_str(" Edits did not materially change the score.");
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Config (settings key `skill_eval`)
// ---------------------------------------------------------------------------

pub fn default_skill_eval_config(default_provider: &str) -> SkillEvalConfig {
    let mk = |name: &str, criteria: &str| SkillEvalValidationCfg {
        name: name.to_string(),
        criteria: criteria.to_string(),
        providers: vec![default_provider.to_string()],
        model: String::new(),
    };
    SkillEvalConfig {
        validations: vec![
            mk(
                "logging",
                "Logging follows the skill's conventions: context-aware/structured logging is \
                 used, log levels are appropriate, and no sensitive data or noisy logs leak in.",
            ),
            mk(
                "documentation",
                "Public functions/types and the feature are documented as the skill requires \
                 (doc comments, README/OpenAPI updates where applicable). Docs match the code.",
            ),
            mk(
                "properties-config",
                "Any new properties/config/system-parameters the feature needs are actually added \
                 and wired in (not just referenced), following the skill's configuration patterns.",
            ),
            mk(
                "variable-naming",
                "Variable and parameter names are clear, consistent, and follow the skill's and \
                 language's naming conventions; no cryptic or misleading names.",
            ),
            mk(
                "type-naming",
                "Class/struct/receiver/interface names follow the skill's and language's \
                 conventions and accurately describe their responsibility.",
            ),
        ],
        improver: SkillEvalImproverCfg {
            provider: default_provider.to_string(),
            model: String::new(),
        },
        iterations: 2,
        validator_passes: 1,
        weights: otto_core::domain::ScoreWeights::default(),
        promote_min_score: 80.0,
        require_proof_pass: true,
        default_test_cmd: String::new(),
        default_lint_cmd: String::new(),
    }
}

pub async fn probe_command_version(bin: &str, arg: &str) -> Option<String> {
    let trimmed = bin.trim();
    if trimmed.is_empty() || trimmed == "score_only" || trimmed == "fixture" {
        return None;
    }
    let fut = tokio::process::Command::new(trimmed)
        .arg(arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output();
    let out = tokio::time::timeout(Duration::from_millis(1200), fut)
        .await
        .ok()?
        .ok()?;
    let raw = if !out.stdout.is_empty() {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let line = raw.lines().next()?.trim();
    if line.is_empty() {
        None
    } else {
        Some(line.chars().take(120).collect())
    }
}

pub async fn resolve_git_env(
    ws_root: &str,
    requested_ref: Option<&str>,
) -> (Option<String>, Option<bool>) {
    let git_ref = requested_ref
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD");
    let commit = tokio::time::timeout(
        Duration::from_millis(1500),
        otto_git::hardened_command()
            .args(["rev-parse", "--verify", git_ref])
            .current_dir(ws_root)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()
    .and_then(|r| r.ok())
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .filter(|s| !s.is_empty());

    let dirty = if commit.is_some() {
        tokio::time::timeout(
            Duration::from_millis(1500),
            otto_git::hardened_command()
                .args(["status", "--porcelain"])
                .current_dir(ws_root)
                .stdin(std::process::Stdio::null())
                .output(),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .filter(|o| o.status.success())
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
    } else {
        None
    };

    (commit, dirty)
}

pub async fn detected_tool_versions() -> std::collections::BTreeMap<String, String> {
    let (git, node, rustc, python3) = tokio::join!(
        probe_command_version("git", "--version"),
        probe_command_version("node", "--version"),
        probe_command_version("rustc", "--version"),
        probe_command_version("python3", "--version"),
    );
    let mut map = std::collections::BTreeMap::new();
    for (name, ver) in [
        ("git", git),
        ("node", node),
        ("rustc", rustc),
        ("python3", python3),
    ] {
        if let Some(v) = ver {
            map.insert(name.to_string(), v);
        }
    }
    map
}

pub fn infer_language_and_task_type(
    language: Option<&str>,
    task_type: Option<&str>,
    golden: Option<&GoldenTask>,
    mode: &str,
) -> (String, String) {
    let known_langs = [
        "rust",
        "typescript",
        "javascript",
        "python",
        "go",
        "java",
        "c#",
        "csharp",
        "cpp",
        "sql",
        "swift",
        "kotlin",
    ];
    let known_tasks = [
        "bugfix",
        "refactor",
        "feature",
        "review",
        "test",
        "migration",
        "docs",
        "security",
        "perf",
    ];
    let lang = language
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            golden.and_then(|g| {
                g.tags.iter().find_map(|t| {
                    let low = t.trim().to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("lang:") {
                        return Some(v.to_string());
                    }
                    known_langs
                        .iter()
                        .find(|&&k| k == low)
                        .map(|s| (*s).to_string())
                })
            })
        })
        .unwrap_or_else(|| "unknown".to_string());

    let task_type = task_type
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            golden.and_then(|g| {
                g.tags.iter().find_map(|t| {
                    let low = t.trim().to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("type:") {
                        return Some(v.to_string());
                    }
                    known_tasks
                        .iter()
                        .find(|&&k| k == low)
                        .map(|s| (*s).to_string())
                })
            })
        })
        .unwrap_or_else(|| {
            if mode.trim().is_empty() {
                "eval".to_string()
            } else {
                mode.trim().to_string()
            }
        });
    (lang, task_type)
}

pub fn build_criteria_snapshot(
    weights: otto_core::domain::ScoreWeights,
    rubric: String,
    test_cmd: String,
    lint_cmd: String,
    required_checks: Vec<String>,
) -> skill_scoring::ScoringCriteriaSnapshot {
    skill_scoring::ScoringCriteriaSnapshot {
        weights,
        rubric,
        test_cmd,
        lint_cmd,
        required_checks,
    }
}

pub fn required_check_labels_from_json(arr: &[serde_json::Value]) -> Vec<String> {
    arr.iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            if let Some(cmd) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                Some(format!("fixture-{}: {cmd}", idx + 1))
            } else if let Some(obj) = item.as_object() {
                let cmd = obj.get("cmd").and_then(|v| v.as_str()).map(str::trim)?;
                if cmd.is_empty() {
                    return None;
                }
                let name = obj
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("fixture");
                Some(format!("{name}: {cmd}"))
            } else {
                None
            }
        })
        .collect()
}

/// Upper bound on queued implementation/validation/improvement steps.
pub fn eval_work_units(req: &StartSkillEvalReq) -> Result<usize> {
    let mut expanded = 0usize;
    let mut names = std::collections::HashSet::new();
    for validation in &req.validations {
        if validation.name.trim().is_empty() || !names.insert(validation.name.trim()) {
            return Err(Error::Invalid(
                "validation names must be non-empty and unique".into(),
            ));
        }
        let mut providers = std::collections::HashSet::new();
        for provider in &validation.providers {
            if provider.trim().is_empty() || !providers.insert(provider.trim()) {
                return Err(Error::Invalid(
                    "validation providers must be non-empty and unique".into(),
                ));
            }
        }
        expanded = expanded.saturating_add(validation.providers.len().max(1));
    }
    if req.iterations > 10 || expanded > 16 {
        return Err(Error::Invalid(
            "an evaluation allows at most 10 iterations and 16 expanded validators".into(),
        ));
    }
    if req.mode.trim() == "score_only" {
        return Ok(1);
    }
    Ok(req.iterations.max(1) as usize * (2 + expanded * req.validator_passes.clamp(1, 3) as usize))
}

pub fn is_held_out_tag(tag: &str) -> bool {
    matches!(
        tag.trim().to_ascii_lowercase().as_str(),
        "held-out" | "held_out" | "holdout" | "heldout"
    )
}

fn push_unique_reason(reasons: &mut Vec<String>, msg: String) {
    if !reasons.iter().any(|r| r == &msg) {
        reasons.push(msg);
    }
}

/// Evaluate promotion readiness for a specific candidate (`source = "tested" |
/// "improved"`) including deterministic check enforcement and held-out task
/// split verification (OT-33.01).
pub async fn iteration_gate_for_candidate(
    cfg: &SkillEvalConfig,
    golden_tasks_store: &otto_state::GoldenTasksRepo,
    skill_evals_store: &SkillEvalsRepo,
    eval: &SkillEval,
    it: &otto_core::domain::EvalIteration,
    source: &str,
    target_name: Option<&str>,
) -> PromoteGate {
    let ready = eval.status == SkillEvalStatus::Done
        && it.status == "done"
        && it.agents.iter().all(|a| a.status == "done");
    let valid_scoring = it.scoring.as_ref().filter(|s| s.proof_status != "pending");
    let composite = ready.then(|| valid_scoring.map(|s| s.composite)).flatten();
    let proof_status = valid_scoring.map(|s| s.proof_status.as_str()).unwrap_or("");
    let mut gate = otto_core::eval_score::promote_gate(
        composite,
        proof_status,
        cfg.promote_min_score,
        cfg.require_proof_pass,
    );

    let candidate_body = match source {
        "improved" => it.skill_after.as_deref(),
        _ => Some(it.skill_before.as_str()),
    };
    let baseline_body = eval
        .iterations
        .iter()
        .find(|i| i.iter == 1)
        .map(|i| i.skill_before.as_str());
    let is_agent_edited = source == "improved"
        || it.base_iter.is_some()
        || baseline_body.is_some_and(|base| candidate_body.is_some_and(|cand| cand != base))
        || eval.config.get("agent_edited").and_then(|v| v.as_bool()) == Some(true);

    let has_explicit_required_checks = eval
        .config
        .get("required_checks")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty());
    let enforce_deterministic = cfg.require_proof_pass
        || is_agent_edited
        || has_explicit_required_checks
        || eval.golden_task_id.is_some();

    let candidate_sha = candidate_body.map(otto_skills::rollback::skill_content_sha256);

    // Load workspace evals once when we need to verify an untested improver edit
    // or held-out task coverage.
    let golden_tasks = golden_tasks_store
        .list(&eval.workspace_id, None)
        .await
        .unwrap_or_default();
    let explicit_held_out: std::collections::HashSet<String> = eval
        .config
        .get("held_out_task_ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let skill_matches = |g_skill: &str| {
        let s = g_skill.trim();
        !s.is_empty()
            && (s == eval.source_skill
                || target_name.is_some_and(|t| !t.trim().is_empty() && s == t.trim()))
    };
    let required_held_out: Vec<&GoldenTask> = golden_tasks
        .iter()
        .filter(|g| g.enabled)
        .filter(|g| {
            explicit_held_out.contains(&g.id)
                || (g.tags.iter().any(|t| is_held_out_tag(t)) && skill_matches(&g.skill))
        })
        .collect();
    let required_held_out_ids: std::collections::HashSet<&str> =
        required_held_out.iter().map(|g| g.id.as_str()).collect();

    let need_ws_evals = is_agent_edited || !required_held_out.is_empty();
    let ws_evals = if need_ws_evals {
        skill_evals_store
            .list_for_workspace(&eval.workspace_id)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    // Helper: did a completed evaluation iteration pass deterministic checks?
    let iter_det_ok = |ev: &SkillEval, iter: &otto_core::domain::EvalIteration| -> bool {
        ev.status == SkillEvalStatus::Done
            && iter.status == "done"
            && iter.scoring.as_ref().is_some_and(|s| {
                s.proof_status != "pending"
                    && s.tests.ran
                    && s.tests.score >= 100.0
                    && (!s.lint.ran || s.lint.score >= 100.0)
            })
    };

    // Helper: does `other_ev` test the SAME source run / required checks scope
    // as `eval` (as opposed to a separate held-out task with different checks)?
    let same_source_scope = |other_ev: &SkillEval| -> bool {
        if other_ev.id == eval.id {
            return true;
        }
        // A separate held-out task run must NEVER satisfy or mask the source
        // run's own required checks (OT-33.01).
        if let Some(gid) = other_ev.golden_task_id.as_deref() {
            if required_held_out_ids.contains(gid) && eval.golden_task_id.as_deref() != Some(gid) {
                return false;
            }
        }
        if eval.golden_task_id.is_some() {
            other_ev.golden_task_id == eval.golden_task_id
        } else {
            other_ev.task.trim() == eval.task.trim()
                && other_ev.config.get("test_cmd") == eval.config.get("test_cmd")
                && other_ev.config.get("required_checks") == eval.config.get("required_checks")
        }
    };

    // 1 & 2. Candidate-specific deterministic check enforcement (OT-33.01):
    // Always evaluate the EXACT candidate being promoted against the SOURCE
    // run's required checks — never let iteration 1's pass or a separate
    // held-out task's pass mask candidate B's failing required fixture!
    if source == "improved" {
        let Some(sha) = candidate_sha.as_deref() else {
            gate.proof_ok = false;
            gate.allowed = false;
            push_unique_reason(
                &mut gate.reasons,
                "improved skill body is missing for this iteration".to_string(),
            );
            return gate;
        };
        // Collect all iterations that actually tested `candidate_sha` on the
        // source run's own task/checks (starting with `eval` itself, e.g. iter 2).
        let mut source_runs: Vec<(&SkillEval, &otto_core::domain::EvalIteration)> = Vec::new();
        for iter in &eval.iterations {
            if otto_skills::rollback::skill_content_sha256(&iter.skill_before) == sha {
                source_runs.push((eval, iter));
            }
        }
        for ev in &ws_evals {
            if ev.id == eval.id || !same_source_scope(ev) {
                continue;
            }
            for iter in &ev.iterations {
                if otto_skills::rollback::skill_content_sha256(&iter.skill_before) == sha {
                    source_runs.push((ev, iter));
                }
            }
        }
        if source_runs.is_empty() {
            gate.proof_ok = false;
            gate.allowed = false;
            push_unique_reason(
                &mut gate.reasons,
                "deterministic check not executed: improver-edited skill has not been run against the source run's required checks".to_string(),
            );
        } else {
            // Check whether ANY source-scope run of this candidate failed
            // deterministic checks — a failing required fixture blocks promotion
            // and names the exact failing check!
            let mut failed_reasons: Vec<String> = Vec::new();
            let mut has_passing_source_run = false;
            for (ev, iter) in &source_runs {
                if iter_det_ok(ev, iter) {
                    has_passing_source_run = true;
                } else if let Some(sc) = iter
                    .scoring
                    .as_ref()
                    .filter(|s| s.proof_status != "pending")
                {
                    let f = skill_scoring::deterministic_check_failures(sc);
                    if !f.is_empty() {
                        failed_reasons.extend(f);
                    }
                }
            }
            if !failed_reasons.is_empty() {
                gate.proof_ok = false;
                gate.allowed = false;
                for f in failed_reasons {
                    push_unique_reason(&mut gate.reasons, f);
                }
            } else if !has_passing_source_run {
                gate.proof_ok = false;
                gate.allowed = false;
                push_unique_reason(
                    &mut gate.reasons,
                    "deterministic check not executed: improver-edited skill has not passed the source run's required checks".to_string(),
                );
            }
        }
    } else {
        // `source == "tested"`: evaluate `it`'s own deterministic checks.
        if enforce_deterministic {
            if let Some(scoring) = valid_scoring {
                let failures = skill_scoring::deterministic_check_failures(scoring);
                if !failures.is_empty() {
                    gate.proof_ok = false;
                    gate.allowed = false;
                    for f in failures {
                        push_unique_reason(&mut gate.reasons, f);
                    }
                }
            }
        }
        if is_agent_edited {
            let det_ran_and_passed = valid_scoring.is_some_and(|s| {
                s.tests.ran && s.tests.score >= 100.0 && (!s.lint.ran || s.lint.score >= 100.0)
            });
            if !det_ran_and_passed {
                gate.proof_ok = false;
                gate.allowed = false;
                if valid_scoring.is_none_or(|s| !s.tests.ran) {
                    push_unique_reason(
                        &mut gate.reasons,
                        "deterministic check not executed: agent-edited skill requires passing deterministic checks before promotion".to_string(),
                    );
                }
            }
        }
    }

    // 3. Held-out task split enforcement:
    // Every enabled held-out task for this skill must have been executed and
    // passed against this exact candidate skill revision. In addition, an
    // agent-edited skill cannot be promoted without at least one passing
    // held-out task (unless explicitly waived in eval.config).
    if let Some(sha) = candidate_sha.as_deref() {
        for task in &required_held_out {
            // A held-out task used as the training task of a multi-iteration
            // improver loop is contaminated; require a separate held-out run.
            let mut matched_evals: Vec<(&SkillEval, &otto_core::domain::EvalIteration)> =
                Vec::new();
            for ev in &ws_evals {
                if ev.golden_task_id.as_deref() != Some(task.id.as_str()) {
                    continue;
                }
                for iter in &ev.iterations {
                    // Only count iterations where the candidate was actually tested
                    // as `skill_before` (not an untested `skill_after`).
                    if otto_skills::rollback::skill_content_sha256(&iter.skill_before) == sha {
                        // Exclude an optimization loop's own training iteration if
                        // the improver saw this task while producing the candidate.
                        let contaminated =
                            is_agent_edited && ev.id == eval.id && iter.base_iter.is_some();
                        if !contaminated {
                            matched_evals.push((ev, iter));
                        }
                    }
                }
            }
            if matched_evals.is_empty() {
                gate.proof_ok = false;
                gate.allowed = false;
                push_unique_reason(
                    &mut gate.reasons,
                    format!(
                        "held-out task '{}' was not executed against this candidate revision",
                        task.name
                    ),
                );
            } else if !matched_evals.iter().any(|(ev, iter)| iter_det_ok(ev, iter)) {
                gate.proof_ok = false;
                gate.allowed = false;
                let failure_detail = matched_evals
                    .iter()
                    .find_map(|(_, iter)| {
                        iter.scoring.as_ref().and_then(|s| {
                            skill_scoring::deterministic_check_failures(s)
                                .into_iter()
                                .next()
                        })
                    })
                    .unwrap_or_else(|| "deterministic checks did not pass".to_string());
                push_unique_reason(
                    &mut gate.reasons,
                    format!("held-out task '{}' failed: {failure_detail}", task.name),
                );
            }
        }

        let held_out_waived =
            eval.config.get("held_out_waived").and_then(|v| v.as_bool()) == Some(true);
        if is_agent_edited && required_held_out.is_empty() && !held_out_waived {
            // Allow if an independent held-out evaluation ran on a distinct task
            // against this exact candidate body and passed deterministic checks.
            let independent_pass = ws_evals.iter().any(|ev| {
                ev.id != eval.id
                    && ev.task.trim() != eval.task.trim()
                    && ev.iterations.iter().any(|iter| {
                        otto_skills::rollback::skill_content_sha256(&iter.skill_before) == sha
                            && iter_det_ok(ev, iter)
                    })
            });
            if !independent_pass {
                gate.proof_ok = false;
                gate.allowed = false;
                push_unique_reason(
                    &mut gate.reasons,
                    "held-out task not executed: agent-edited skills require at least one passing held-out task (golden task tagged 'held-out' or independent task run)".to_string(),
                );
            }
        }
    }

    gate
}

pub fn cmp_finite_score(a: f64, b: f64) -> std::cmp::Ordering {
    let f = |x: f64| if x.is_finite() { x } else { f64::NEG_INFINITY };
    f(a).total_cmp(&f(b))
}

/// The named iteration, or the run's best, or the highest-composite one.
pub fn pick_iteration<'a>(
    eval: &'a SkillEval,
    iteration_id: Option<&str>,
) -> Option<&'a otto_core::domain::EvalIteration> {
    if let Some(id) = iteration_id {
        return eval.iterations.iter().find(|i| i.id == id);
    }
    if let Some(b) = eval.best_iteration {
        if let Some(it) = eval.iterations.iter().find(|i| i.iter == b) {
            return Some(it);
        }
    }
    eval.iterations.iter().max_by(|a, b| {
        let sa = a.scoring.as_ref().map(|s| s.composite).unwrap_or(a.score);
        let sb = b.scoring.as_ref().map(|s| s.composite).unwrap_or(b.score);
        cmp_finite_score(sa, sb)
    })
}

// ---------------------------------------------------------------------------
// Versioned shared skill rollback + affected run discovery (OT-33.02)
// ---------------------------------------------------------------------------

/// Identify active and completed skill evaluations, PTY sessions, and
/// structured Thread turns that executed under a withdrawn library skill
/// revision (matched by exact content SHA-256 or active-window skill usage).
pub async fn find_affected_runs_for_skill(
    pool: &otto_state::DbPool,
    skill_name: &str,
    withdrawn_sha256: &str,
    withdrawn_since: &str,
) -> Vec<otto_skills::rollback::AffectedRun> {
    use otto_core::agent_runtime::{TurnItem, TurnItemKind};
    use otto_skills::rollback::{skill_content_sha256, AffectedRun};
    use sqlx::Row;

    let mut out: Vec<AffectedRun> = Vec::new();
    let slash_pat = format!("/{skill_name}");
    let dollar_pat = format!("${skill_name}");
    // Strip trailing `Z` for SQL string bounds so fractional-second RFC-3339
    // values in the same second (`...01.123Z`) compare >= `...01` (`'.' < 'Z'`).
    let sql_since = withdrawn_since.trim_end_matches('Z');
    let withdrawn_since_dt = chrono::DateTime::parse_from_rfc3339(withdrawn_since)
        .ok()
        .map(|d| d.with_timezone(&chrono::Utc));

    // 1. Skill evaluations (`skill_evals` + `skill_eval_iterations`).
    if let Ok(eval_rows) = sqlx::query(
        "SELECT id, workspace_id, source_skill, task, status, created_at \
         FROM skill_evals \
         WHERE source_skill = ? OR dim_skill = ? \
         ORDER BY created_at DESC LIMIT 200",
    )
    .bind(skill_name)
    .bind(skill_name)
    .fetch_all(pool)
    .await
    {
        for r in eval_rows {
            let eval_id: String = r.get("id");
            let ws_id: String = r.get("workspace_id");
            let task: String = r.get("task");
            let status: String = r.get("status");
            let created_at: String = r.get("created_at");

            let iter_rows = sqlx::query(
                "SELECT id, skill_before, skill_after, status FROM skill_eval_iterations \
                 WHERE eval_id = ? ORDER BY iter",
            )
            .bind(&eval_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

            let mut matched_iters = Vec::new();
            let mut has_hash_match = false;
            for ir in &iter_rows {
                let iter_id: String = ir.get("id");
                let before: String = ir.get("skill_before");
                let after: Option<String> = ir.get("skill_after");
                let matches_hash = (!withdrawn_sha256.is_empty()
                    && skill_content_sha256(&before) == withdrawn_sha256)
                    || after.as_deref().is_some_and(|a| {
                        !withdrawn_sha256.is_empty() && skill_content_sha256(a) == withdrawn_sha256
                    });
                if matches_hash {
                    has_hash_match = true;
                    matched_iters.push(iter_id);
                }
            }
            let in_window = created_at.as_str() >= sql_since || status == "running";
            if has_hash_match || in_window {
                let state = if status == "running" {
                    "active"
                } else {
                    "completed"
                };
                out.push(AffectedRun {
                    kind: "skill_eval".to_string(),
                    id: eval_id,
                    workspace_id: ws_id,
                    status,
                    state: state.to_string(),
                    title: task,
                    matched_by: if has_hash_match {
                        "content_hash".to_string()
                    } else {
                        "active_window".to_string()
                    },
                    turn_ids: matched_iters,
                    timestamp: created_at,
                });
            }
        }
    }

    // 2. PTY sessions (`sessions` + `agent_trail`): bound the ACTUAL trail
    // invocation timestamp `t.ts` to the withdrawn revision window and require
    // exact skill names or exact slash/dollar tokens (never `/deploy` matching
    // `/deploy-helper`, OT-33.02).
    if let Ok(sess_rows) = sqlx::query(
        "SELECT s.id, s.workspace_id, s.title, s.status, s.archived, s.last_active_at, \
                t.kind AS trail_kind, t.summary AS trail_summary, t.ts AS trail_ts \
         FROM sessions s \
         JOIN agent_trail t ON t.session_id = s.id \
         WHERE t.ts >= ? \
           AND ((t.kind = 'skill' AND t.summary = ?) \
                OR t.summary LIKE ? OR t.summary LIKE ?) \
         ORDER BY t.ts DESC LIMIT 400",
    )
    .bind(sql_since)
    .bind(skill_name)
    .bind(format!("%{slash_pat}%"))
    .bind(format!("%{dollar_pat}%"))
    .fetch_all(pool)
    .await
    {
        let mut by_session: std::collections::HashMap<String, AffectedRun> =
            std::collections::HashMap::new();
        for r in sess_rows {
            let trail_kind: String = r.get("trail_kind");
            let trail_summary: String = r.get("trail_summary");
            let confirmed = trail_kind == "skill" && trail_summary.trim() == skill_name;
            let token_hit = !confirmed
                && otto_skills::governance::find_explicit_skill_token(&trail_summary, skill_name)
                    .is_some();
            if !confirmed && !token_hit {
                continue;
            }
            let sid: String = r.get("id");
            let status: String = r.get("status");
            let archived: i64 = r.get("archived");
            let active = archived == 0 && matches!(status.as_str(), "running" | "working" | "idle");
            let matched_by = if confirmed {
                "confirmed_skill_trail".to_string()
            } else {
                "possible_slash_mention".to_string()
            };
            let trail_ts: String = r.get("trail_ts");
            match by_session.get_mut(&sid) {
                Some(existing) => {
                    if confirmed && existing.matched_by != "confirmed_skill_trail" {
                        existing.matched_by = matched_by;
                    }
                }
                None => {
                    by_session.insert(
                        sid.clone(),
                        AffectedRun {
                            kind: "session".to_string(),
                            id: sid,
                            workspace_id: r.get("workspace_id"),
                            status,
                            state: if active { "active" } else { "completed" }.to_string(),
                            title: r.get("title"),
                            matched_by,
                            turn_ids: Vec::new(),
                            timestamp: trail_ts,
                        },
                    );
                }
            }
        }
        let mut sess_affected: Vec<AffectedRun> = by_session.into_values().collect();
        sess_affected.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        out.extend(sess_affected);
    }

    // 3. Structured Threads (`agent_runtime_sessions` + `agent_runtime_entities`).
    if let Ok(thread_rows) = sqlx::query(
        "SELECT id, workspace_id, title, closed, last_active_at, last_turn_status \
         FROM agent_runtime_sessions \
         WHERE last_active_at >= ? OR closed = 0 \
         ORDER BY last_active_at DESC LIMIT 250",
    )
    .bind(sql_since)
    .fetch_all(pool)
    .await
    {
        let runtime_repo = otto_state::AgentRuntimeRepo::new(pool.clone());
        for r in thread_rows {
            let thread_id: String = r.get("id");
            let ws_id: String = r.get("workspace_id");
            let title: String = r.get("title");
            let closed: i64 = r.get("closed");
            let last_active_at: String = r.get("last_active_at");
            let last_turn_status: Option<String> = r.get("last_turn_status");

            let Ok(entities) = runtime_repo.raw_entities(&thread_id).await else {
                continue;
            };
            // Combine matches by `(state, turn_id)` preferring confirmed tool
            // evidence over user-mention evidence so a turn containing `/deploy`
            // followed by its `Skill` tool call is NEVER double-counted (OT-33.02).
            let mut active_turns: std::collections::BTreeMap<String, bool> =
                std::collections::BTreeMap::new();
            let mut completed_turns: std::collections::BTreeMap<String, bool> =
                std::collections::BTreeMap::new();
            let mut open_turn_ids: std::collections::HashSet<String> =
                std::collections::HashSet::new();

            for row in &entities {
                if row.kind == "turn" {
                    if let Ok(turn) = serde_json::from_str::<otto_core::agent_runtime::ProviderTurn>(
                        &row.payload_json,
                    ) {
                        if matches!(
                            turn.status,
                            otto_core::agent_runtime::ProviderTurnStatus::Pending
                                | otto_core::agent_runtime::ProviderTurnStatus::Running
                        ) {
                            open_turn_ids.insert(turn.id);
                        }
                    }
                }
            }

            for row in &entities {
                if row.kind != "turn_item" {
                    continue;
                }
                let Ok(item) = serde_json::from_str::<TurnItem>(&row.payload_json) else {
                    continue;
                };
                let item_ts = item.completed_at.unwrap_or(item.updated_at);
                let item_active = item.status.is_open()
                    || item
                        .turn_id
                        .as_deref()
                        .is_some_and(|tid| open_turn_ids.contains(tid));
                // Strictly bound invocation time to the withdrawn revision window.
                if withdrawn_since_dt.is_some_and(|cutoff| item_ts < cutoff) {
                    continue;
                }
                let match_kind = match &item.kind {
                    TurnItemKind::DynamicTool {
                        tool_name, input, ..
                    } if tool_name == "Skill"
                        && input.get("skill").and_then(|v| v.as_str()) == Some(skill_name) =>
                    {
                        Some(true) // confirmed tool execution
                    }
                    TurnItemKind::UserMessage { text, .. }
                        if otto_skills::governance::find_explicit_skill_token(text, skill_name)
                            .is_some() =>
                    {
                        Some(false) // possible mention
                    }
                    _ => None,
                };
                if let Some(confirmed) = match_kind {
                    let turn_ref = item.turn_id.unwrap_or(item.id);
                    let target_map = if item_active {
                        &mut active_turns
                    } else {
                        &mut completed_turns
                    };
                    target_map
                        .entry(turn_ref)
                        .and_modify(|was_confirmed| {
                            if confirmed {
                                *was_confirmed = true;
                            }
                        })
                        .or_insert(confirmed);
                }
            }

            let push_thread = |out: &mut Vec<AffectedRun>,
                               turns_map: std::collections::BTreeMap<String, bool>,
                               state: &str| {
                if turns_map.is_empty() {
                    return;
                }
                let any_confirmed = turns_map.values().any(|&c| c);
                let matched_by = if any_confirmed {
                    "confirmed_turn_tool"
                } else {
                    "possible_user_mention"
                };
                let turns: Vec<String> = turns_map.into_keys().collect();
                out.push(AffectedRun {
                    kind: "runtime_thread".to_string(),
                    id: thread_id.clone(),
                    workspace_id: ws_id.clone(),
                    status: if state == "active" {
                        if closed == 0 {
                            "running".to_string()
                        } else {
                            "closed".to_string()
                        }
                    } else {
                        last_turn_status.clone().unwrap_or_else(|| {
                            if closed != 0 {
                                "closed".to_string()
                            } else {
                                "completed".to_string()
                            }
                        })
                    },
                    state: state.to_string(),
                    title: title.clone(),
                    matched_by: matched_by.to_string(),
                    turn_ids: turns,
                    timestamp: last_active_at.clone(),
                });
            };
            push_thread(&mut out, active_turns, "active");
            push_thread(&mut out, completed_turns, "completed");
        }
    }

    out
}

#[derive(Debug, serde::Deserialize)]
struct RawBlindedJudgment {
    score_x: f64,
    score_y: f64,
    #[serde(default)]
    winner: String,
    #[serde(default)]
    rationale: String,
}

/// Build a judge prompt that hides candidate names/revisions behind opaque
/// masked labels (`Candidate X` and `Candidate Y`).
pub fn build_blinded_judge_prompt(
    task: &str,
    criteria: &str,
    masked_x_id: &str,
    output_x: &str,
    masked_y_id: &str,
    output_y: &str,
    out: &Path,
) -> String {
    let criteria_block = if criteria.trim().is_empty() {
        "Judge correctness, adherence to requirements, safety, and clarity."
    } else {
        criteria.trim()
    };
    format!(
        "You are an impartial blinded evaluator comparing two anonymized implementations for the same task.\n\
         Do NOT assume which candidate is newer or preferred. Evaluate strictly on merit.\n\n\
         Task:\n{task}\n\n\
         Criteria:\n{criteria_block}\n\n\
         === Candidate X ({masked_x_id}) ===\n{output_x}\n\n\
         === Candidate Y ({masked_y_id}) ===\n{output_y}\n\n\
         Write ONLY a JSON object to `{}` with shape:\n\
         {{\"score_x\": 0-100, \"score_y\": 0-100, \"winner\": \"x\" | \"y\" | \"tie\", \"rationale\": \"concise explanation\"}}",
        out.display()
    )
}

pub fn parse_blinded_judgment(text: &str) -> Option<skill_scoring::BlindedJudgmentInput> {
    let trimmed = text.trim();
    let candidate = if let (Some(lo), Some(hi)) = (trimmed.find('{'), trimmed.rfind('}')) {
        &trimmed[lo..=hi]
    } else {
        trimmed
    };
    let parsed: RawBlindedJudgment = serde_json::from_str(candidate).ok()?;
    Some(skill_scoring::BlindedJudgmentInput {
        score_x: parsed.score_x,
        score_y: parsed.score_y,
        winner: parsed.winner,
        rationale: parsed.rationale,
    })
}
