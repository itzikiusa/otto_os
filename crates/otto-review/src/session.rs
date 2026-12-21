//! Run a PR-review agent as a real, openable [`SessionManager`] session so the
//! user can watch it live and type into it to unblock it.
//!
//! Each agent is spawned as a normal agent session (tagged `meta.source =
//! "review"`), the review prompt is injected into its PTY (like the channel
//! bridge does), and it is told to write its findings to a temp file we then
//! read. Provider-agnostic: codex/agy write no transcript, so the file is the
//! reliable capture path; claude's JSONL transcript is a fallback.
//!
//! Resilience: each agent is independent — one that never starts, errors, or
//! gets stuck does NOT abort the others. While it runs we persist its live
//! state (running → waiting → done/error) so the UI's poll surfaces progress;
//! "waiting" means it looks blocked on input and the user should Open it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::api::CreateSessionReq;
use otto_core::domain::{
    ReviewAgentState, ReviewFinding, SessionKind, SessionStatus, User, Workspace,
};
use otto_sessions::submit::submit_prompt;
use otto_sessions::SessionManager;
use otto_state::ReviewsRepo;
use tokio::sync::Mutex;

use otto_agent_run::agent_run::{
    run_with_recovery_until, watch_for_result_guarded, FailReason, RunOutcome, WatchGuard,
    WatchStatus,
};

const FINDINGS_POLL: Duration = Duration::from_millis(1000);
/// After this much silence with no findings yet, assume the agent may be
/// blocked on a prompt the guard couldn't auto-accept and flag it "waiting".
pub const WAITING_IDLE: Duration = Duration::from_secs(120);
/// After this much TOTAL silence with no findings, treat the agent as stuck and
/// fail fast so the recovery wrapper can kill + retry it — instead of waiting out
/// the full grace `timeout`. Well past `WAITING_IDLE`, so a watching human still
/// has a window to Open + respond before auto-retry kicks in.
const STUCK_IDLE: Duration = Duration::from_secs(900);
/// Total attempts (initial + retries) for a review agent before giving up.
const MAX_REVIEW_ATTEMPTS: u32 = 3;
/// Backoff before each review-agent retry.
const REVIEW_RETRY_BACKOFF: Duration = Duration::from_secs(3);

/// Effective max attempts: config override or the compiled-in default.
pub fn effective_max_attempts(max_attempts: Option<u32>) -> u32 {
    max_attempts.unwrap_or(MAX_REVIEW_ATTEMPTS)
}

/// Directory every review artifact (findings, per-lens files, prompts) lives
/// in — `$TMPDIR`, `/tmp` when unset.
fn findings_dir() -> PathBuf {
    PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string()))
}

/// Absolute temp path an agent writes its findings JSON to (unique per run).
pub fn findings_path(review_id: &str, agent_index: usize) -> PathBuf {
    findings_path_in(&findings_dir(), review_id, agent_index)
}

/// [`findings_path`] rooted at an explicit directory (tests hand it a tempdir
/// instead of mutating the process-wide `TMPDIR`).
pub fn findings_path_in(dir: &Path, review_id: &str, agent_index: usize) -> PathBuf {
    dir.join(format!("otto-review-{review_id}-{agent_index}.json"))
}

/// Absolute temp path ONE LENS of an orchestrator reviewer writes to. Distinct
/// from [`findings_path`] (which is the MERGED array the reviewer writes last)
/// by the extra `-<slug>` segment, so the glob below never eats the merged file.
pub fn lens_findings_path(review_id: &str, agent_index: usize, slug: &str) -> PathBuf {
    lens_findings_path_in(&findings_dir(), review_id, agent_index, slug)
}

/// [`lens_findings_path`] rooted at an explicit directory.
pub fn lens_findings_path_in(
    dir: &Path,
    review_id: &str,
    agent_index: usize,
    slug: &str,
) -> PathBuf {
    dir.join(format!("otto-review-{review_id}-{agent_index}-{slug}.json"))
}

/// Delete every per-lens file of one orchestrator run. Called before each
/// attempt (which does not know the lens slugs — hence the prefix scan) and
/// once the review is summarized.
pub fn remove_lens_findings_files(review_id: &str, agent_index: usize) {
    remove_lens_findings_files_in(&findings_dir(), review_id, agent_index);
}

/// Async single-scan cleanup of ALL per-lens files for a review across all
/// agents (`otto-review-{review_id}-*.json`), offloaded to `spawn_blocking`.
#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub async fn remove_all_lens_findings_files_async(review_id: String) {
    let dir = findings_dir();
    let _ = tokio::task::spawn_blocking(move || {
        let prefix = format!("otto-review-{review_id}-");
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return;
        };
        let prefix_bytes = prefix.as_bytes();
        for entry in rd.flatten() {
            let name = entry.file_name();
            let nb = name.as_encoded_bytes();
            if nb.starts_with(prefix_bytes) && nb.ends_with(b".json") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    })
    .await;
}

/// Async cleanup of one agent's per-lens files offloaded to `spawn_blocking`.
pub async fn remove_lens_findings_files_async(review_id: String, agent_index: usize) {
    let _ = tokio::task::spawn_blocking(move || {
        remove_lens_findings_files(&review_id, agent_index);
    })
    .await;
}

/// Async cleanup of one agent's primary findings file and all per-lens files
/// in a single `spawn_blocking` call.
#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub async fn clear_agent_findings_async(review_id: String, agent_index: usize) {
    let _ = tokio::task::spawn_blocking(move || {
        let path = findings_path(&review_id, agent_index);
        let _ = std::fs::remove_file(&path);
        remove_lens_findings_files(&review_id, agent_index);
    })
    .await;
}

/// [`remove_lens_findings_files`] rooted at an explicit directory.
#[allow(clippy::disallowed_methods)] // pre-existing sync fs reached from async code without offload (perf2 N3 follow-up)
pub fn remove_lens_findings_files_in(dir: &Path, review_id: &str, agent_index: usize) {
    let prefix = format!("otto-review-{review_id}-{agent_index}-");
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix_bytes = prefix.as_bytes();
    for entry in rd.flatten() {
        let name = entry.file_name();
        let nb = name.as_encoded_bytes();
        if nb.starts_with(prefix_bytes) && nb.ends_with(b".json") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Sanitize a lens name into a `[a-z0-9-]{0,40}` slug safe to use as a path
/// component and as the `lens` label on a finding. Empty when nothing survives
/// (callers substitute a positional fallback).
pub fn sanitize_lens_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(40));
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

/// Absolute temp path the (already-built) prompt for one agent is saved to, so
/// a per-agent Retry can re-run exactly that agent without rebuilding it.
pub fn prompt_path(review_id: &str, agent_index: usize) -> PathBuf {
    let dir = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(dir).join(format!("otto-review-{review_id}-{agent_index}.prompt"))
}

/// What is typed into a reviewer's terminal: the augmented prompt itself, or —
/// when it is too long to paste reliably — a pointer to `prompt_file` holding
/// it ([`crate::handoff`]), repeating where the findings go. The pointer holds
/// no JSON, so the watch can never take it for an answer; the result protocol
/// (findings file, or claude's last message as a JSON array) is unchanged.
pub fn typed_reviewer_prompt(
    base_prompt: &str,
    findings_path: &str,
    prompt_file: Option<&Path>,
) -> String {
    let full = augment_prompt(base_prompt, findings_path);
    let Some(file) = prompt_file else {
        return full;
    };
    let tail = format!(
        "\n\nWhen you have finished, write ONLY the findings array that file describes to \
         {findings_path} (the complete array to a sibling temporary file first, then rename it \
         to that path as your final action)."
    );
    crate::handoff::typed_prompt(&full, file, &tail)
}

/// Append the "write findings to this file" instruction to a reviewer prompt.
pub fn augment_prompt(base_prompt: &str, findings_path: &str) -> String {
    format!(
        "{base_prompt}\n\n---\nWhen you have finished reviewing, write your findings as a JSON \
         array (the exact schema described above) {}\n\n{findings_path}\n\nWrite ONLY the JSON \
         array (no prose, no markdown fence). Write the complete array to a sibling temporary \
         file, then atomically rename it to the path above as your final action.",
        otto_core::finding::FINDINGS_PATH_INTRO
    )
}

/// One finding as an agent actually emits it. Agents are TOLD to emit
/// `{path, line, severity: info|warn|bug, body}`, but review-lens skills (and
/// the models themselves) routinely use their own vocabulary — `file` for the
/// path, `summary`/`description`/`message` for the body, `blocker`/`major`/
/// `minor` severities. Silently defaulting those to `null`/`""` destroyed
/// whole runs (45 real findings → empty husks → the summarizer correctly
/// answered `[]` → 0 comments, no error). Every alternate key is captured
/// explicitly (NOT `#[serde(alias)]` — an object carrying both the canonical
/// and the alias key would then fail the WHOLE array as a duplicate field).
#[derive(serde::Deserialize)]
struct RawFinding {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    line_end: Option<u32>,
    #[serde(default)]
    end_line: Option<u32>,
    #[serde(default = "default_severity")]
    severity: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    issue: Option<String>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    details: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    failure_scenario: Option<String>,
    #[serde(default)]
    suggested_fix: Option<String>,
    #[serde(default)]
    fix: Option<String>,
    /// Lens slug, written by orchestrator-mode sub-agents into their per-lens
    /// file and kept through the parent's merge. Absent for fan-out reviewers.
    #[serde(default)]
    lens: Option<String>,
    /// Structured diff side (`"old"`/`"left"` | `"new"`/`"right"`) carried from
    /// raw reviewer claims without requiring text tags (OT-15.21).
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    diff_side: Option<String>,
    /// Structured reviewed commit SHA for this claim (OT-15.21 / OT-15.24).
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    reviewed_revision: Option<String>,
    /// Structured ingestion / report timestamp (OT-15.06).
    #[serde(default)]
    reported_at: Option<String>,
    /// Optional explicit report sequence (OT-15.06).
    #[serde(default)]
    report_order: Option<u32>,
    /// Structured triggering condition separate from title (OT-15.05).
    #[serde(default)]
    trigger_condition: Option<String>,
}

/// Structured per-claim metadata preserved alongside [`ReviewFinding`] without
/// altering `otto-core` domain structs (OT-15.05, OT-15.06, OT-15.21).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RawClaimMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_order: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_condition: Option<String>,
}

fn normalize_raw_side(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim().to_ascii_lowercase();
    match s.as_str() {
        "old" | "left" | "base" | "del" | "deleted" | "deletion" => Some("old".to_string()),
        "new" | "right" | "head" | "add" | "added" | "addition" => Some("new".to_string()),
        _ => None,
    }
}

fn default_severity() -> String {
    "info".to_string()
}

/// Map agent severity vocabularies onto the engine's `info|warn|bug` scale.
/// Unknown labels pass through unchanged (the UI renders them as text).
fn normalize_severity(raw: &str) -> String {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("blocker")
        || t.eq_ignore_ascii_case("critical")
        || t.eq_ignore_ascii_case("bug")
        || t.eq_ignore_ascii_case("error")
        || t.eq_ignore_ascii_case("high")
    {
        "bug".to_string()
    } else if t.eq_ignore_ascii_case("major")
        || t.eq_ignore_ascii_case("warn")
        || t.eq_ignore_ascii_case("warning")
        || t.eq_ignore_ascii_case("medium")
    {
        "warn".to_string()
    } else if t.eq_ignore_ascii_case("minor")
        || t.eq_ignore_ascii_case("nit")
        || t.eq_ignore_ascii_case("suggestion")
        || t.eq_ignore_ascii_case("low")
        || t.eq_ignore_ascii_case("info")
        || t.eq_ignore_ascii_case("note")
    {
        "info".to_string()
    } else {
        raw.to_string()
    }
}

impl RawFinding {
    fn into_finding_and_meta(self) -> (ReviewFinding, RawClaimMeta) {
        let meta = RawClaimMeta {
            diff_side: normalize_raw_side(self.diff_side.as_deref().or(self.side.as_deref())),
            reviewed_revision: self
                .reviewed_revision
                .or(self.revision)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            reported_at: self
                .reported_at
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            report_order: self.report_order,
            trigger_condition: self
                .trigger_condition
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        };
        // Read before `self` is partially moved below; a slug that sanitizes to
        // nothing carries no information, so it reads as absent.
        let lens = self
            .lens
            .as_deref()
            .map(sanitize_lens_slug)
            .filter(|l| !l.is_empty());
        let mut body = if self.body.trim().is_empty() {
            // Longest-form candidates first; `title` (a one-liner) is the floor.
            [
                self.summary,
                self.description,
                self.message,
                self.comment,
                self.issue,
                self.details,
                self.detail,
                self.title,
            ]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default()
        } else {
            self.body
        };
        // Fold the auxiliary detail fields in so their substance survives the
        // summarizer (which only ever sees `body`).
        if let Some(fs) = self.failure_scenario.filter(|s| !s.trim().is_empty()) {
            body = format!("{body}\n\nFailure scenario: {fs}");
        }
        if let Some(fx) = self
            .suggested_fix
            .or(self.fix)
            .filter(|s| !s.trim().is_empty())
        {
            body = format!("{body}\n\nSuggested fix: {fx}");
        }
        let finding = ReviewFinding {
            path: self.path.or(self.file).filter(|s| !s.trim().is_empty()),
            line: self.line,
            line_end: self.line_end.or(self.end_line),
            severity: normalize_severity(&self.severity),
            body,
            lens,
        };
        (finding, meta)
    }
}

/// Extract the JSON array of findings from arbitrary agent output (tolerates
/// ```` ```json ```` fences + surrounding prose). Returns `[]` on any failure.
pub fn parse_findings(text: &str) -> Vec<ReviewFinding> {
    parse_findings_array(text).unwrap_or_default()
}

/// Like [`parse_findings`] but distinguishes "no JSON findings array at all"
/// (`None`) from a well-formed EMPTY array (`Some(vec![])`). The watch loop
/// needs the difference: a reviewer whose completed turn is `[]` is DONE with
/// zero findings, not still working — treating it like garbage left a clean
/// reviewer idling at its prompt until the stuck trip killed and respawned it,
/// three times over.
pub fn parse_findings_array(text: &str) -> Option<Vec<ReviewFinding>> {
    read_findings(text).map(|(findings, _)| findings)
}

/// [`parse_findings_array`] plus how many elements could not be read as a
/// finding at all (not an object, or unreadable after coercion) — the row's
/// note reports them instead of the findings silently shrinking.
pub fn read_findings(text: &str) -> Option<(Vec<ReviewFinding>, usize)> {
    read_findings_with_metadata(text).map(|(findings, _, unreadable)| (findings, unreadable))
}

/// Parse raw reviewer findings AND their structured side/revision/report-time
/// metadata (`RawClaimMeta`, 1:1 aligned with the returned findings) so
/// opposite-side or distinct-revision claims never rely on magic text tags
/// (OT-15.05, OT-15.06, OT-15.21).
pub fn read_findings_with_metadata(
    text: &str,
) -> Option<(Vec<ReviewFinding>, Vec<RawClaimMeta>, usize)> {
    let stripped = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    // A scope plan written as the bare object, without its one-element
    // transport array: carried as that one element. Read naively, the first
    // `[` is the plan's own `lenses` array and every lens became a husk.
    if let Some(plan) = bare_scope_plan(stripped) {
        let body = ReviewFinding {
            path: None,
            line: None,
            line_end: None,
            severity: default_severity(),
            body: plan,
            lens: None,
        };
        return Some((vec![body], vec![RawClaimMeta::default()], 0));
    }
    let start = stripped.find('[')?;
    let end = stripped.rfind(']').map(|i| i + 1)?;
    if start >= end {
        return None;
    }
    // Element-wise and lenient: one finding with `"line": "42-45"` or
    // `"severity": null` used to fail the WHOLE array, discarding every other
    // finding the reviewer wrote. Only an element that cannot be read as a
    // finding object at all is skipped.
    let items = serde_json::from_str::<Vec<serde_json::Value>>(&stripped[start..end]).ok()?;
    let mut unreadable = 0;
    let mut findings = Vec::with_capacity(items.len());
    let mut metas = Vec::with_capacity(items.len());
    for v in items {
        // The lens's own score rides in the same array; it is not a finding.
        if v.get(LENS_SCORE_KEY).is_some() {
            continue;
        }
        match coerce_finding_value(v)
            .and_then(|v| serde_json::from_value::<RawFinding>(v).ok())
            .map(RawFinding::into_finding_and_meta)
        {
            Some((f, m)) => {
                findings.push(f);
                metas.push(m);
            }
            None => unreadable += 1,
        }
    }
    Some((findings, metas, unreadable))
}

/// Key only a scope plan carries (see [`crate::contract::SCOPE_PLAN_EXAMPLE`]).
const SCOPE_PLAN_KEY: &str = "lenses";

/// `text` as one compact JSON scope-plan object, when that is what it is: an
/// object (after any leading prose) holding a `lenses` array.
fn bare_scope_plan(text: &str) -> Option<String> {
    let open = text.find('{')?;
    if text.find('[').is_some_and(|bracket| bracket < open) {
        return None;
    }
    let close = text.rfind('}')?;
    let value: serde_json::Value = serde_json::from_str(text.get(open..=close)?).ok()?;
    value
        .get(SCOPE_PLAN_KEY)
        .is_some_and(serde_json::Value::is_array)
        .then(|| value.to_string())
}

/// The row note once a reviewer's answer is read: the count note, plus the
/// elements that could not be read when there were any.
pub fn with_unreadable(note: String, unreadable: usize) -> String {
    match unreadable {
        0 => note,
        1 => format!("{note} · 1 item could not be read"),
        n => format!("{note} · {n} items could not be read"),
    }
}

/// Key of the one array element carrying the lens's 0–10 score:
/// `{"lens_score": 7, "score_reason": "…"}`.
pub const LENS_SCORE_KEY: &str = "lens_score";

/// The `{"lens_score": n, "score_reason": "…"}` element of a reviewer's (or
/// the summarizer's) JSON array, clamped to 0–10. A number or numeric string
/// is accepted ("7", "7/10", 7.5 → 7); None when the agent gave no score.
pub fn parse_lens_score(text: &str) -> Option<(u8, String)> {
    let stripped = text.trim();
    let start = stripped.find('[')?;
    let end = stripped.rfind(']').map(|i| i + 1)?;
    if start >= end {
        return None;
    }
    let items = serde_json::from_str::<Vec<serde_json::Value>>(&stripped[start..end]).ok()?;
    items.iter().find_map(|v| {
        let raw = v.get(LENS_SCORE_KEY)?;
        let n = match raw {
            serde_json::Value::Number(n) => n.as_f64()?,
            serde_json::Value::String(s) => numeric_prefix(s)? as f64,
            _ => return None,
        };
        if !n.is_finite() {
            return None;
        }
        let reason = v
            .get("score_reason")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        Some((n.clamp(0.0, 10.0) as u8, reason))
    })
}

/// Leading unsigned integer of `s`/// Leading unsigned integer of `s` (`"42"`, `"42-45"`, `" L42 "` → 42).
fn numeric_prefix(s: &str) -> Option<u32> {
    let t = s.trim().trim_start_matches(['L', 'l', '#']);
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Normalize one raw finding element into the shape [`RawFinding`] reads:
/// line numbers from a number OR a numeric-prefix string (a `"42-45"` range
/// also yields `line_end` 45 when none was given), severity from any scalar
/// (null ⇒ default), and every other text field dropped when it is not a
/// string. `None` ⇒ not an object at all.
fn coerce_finding_value(v: serde_json::Value) -> Option<serde_json::Value> {
    use serde_json::Value;
    let Value::Object(mut map) = v else {
        return None;
    };
    // The scope plan object as the transport element itself, instead of its
    // string encoding: the element's body is the plan.
    if map.get(SCOPE_PLAN_KEY).is_some_and(Value::is_array) && !map.contains_key("body") {
        let plan = Value::Object(map).to_string();
        return Some(serde_json::json!({ "body": plan, "severity": "info" }));
    }
    let as_line = |v: &Value| -> Option<u32> {
        match v {
            Value::Number(n) => n
                .as_u64()
                .or_else(|| {
                    n.as_f64()
                        .filter(|f| {
                            f.is_finite()
                                && *f >= 0.0
                                && f.fract() == 0.0
                                && *f <= f64::from(u32::MAX)
                        })
                        .map(|f| f as u64)
                })
                .and_then(|n| u32::try_from(n).ok()),
            Value::String(s) => numeric_prefix(s),
            _ => None,
        }
    };
    // A "42-45" range string carries its own end.
    let range_end = match map.get("line") {
        Some(Value::String(s)) => s
            .split_once(['-', '–', ':'])
            .and_then(|(_, e)| numeric_prefix(e)),
        _ => None,
    };
    for key in ["line", "line_end", "end_line"] {
        if let Some(raw) = map.remove(key) {
            if let Some(n) = as_line(&raw) {
                map.insert(key.into(), Value::from(n));
            }
        }
    }
    if let Some(end) = range_end {
        if !map.contains_key("line_end") && !map.contains_key("end_line") {
            map.insert("line_end".into(), Value::from(end));
        }
    }
    match map.remove("severity") {
        Some(Value::String(s)) => {
            map.insert("severity".into(), Value::String(s));
        }
        Some(Value::Number(n)) => {
            map.insert("severity".into(), Value::String(n.to_string()));
        }
        Some(Value::Bool(b)) => {
            map.insert("severity".into(), Value::String(b.to_string()));
        }
        _ => {} // null / object / array ⇒ default
    }
    for key in [
        "path",
        "file",
        "body",
        "summary",
        "description",
        "message",
        "comment",
        "issue",
        "detail",
        "details",
        "title",
        "failure_scenario",
        "suggested_fix",
        "fix",
        "lens",
    ] {
        match map.get(key) {
            Some(Value::String(_)) => {}
            Some(Value::Number(n)) => {
                let s = n.to_string();
                map.insert(key.into(), Value::String(s));
            }
            Some(_) => {
                map.remove(key);
            }
            None => {}
        }
    }
    Some(Value::Object(map))
}

/// Outcome of one review agent run (fed to the summarizer).
pub struct AgentRunResult {
    pub findings: Vec<ReviewFinding>,
    pub errored: bool,
    /// Why an errored run failed (or was skipped) — the same text persisted
    /// as the row's `note`; `None` for a run that finished.
    pub reason: Option<String>,
}

/// Shared, persisted live state for all agents in a review.
pub type SharedStates = Arc<Mutex<Vec<ReviewAgentState>>>;

/// The `extra_dirs` value (→ `--add-dir=<bundle>`) that registers the staged
/// review-lens skills as FIRST-CLASS skills for `provider`, or `None` when the
/// bundle must NOT be wired.
///
/// This is a CLAUDE-ONLY mechanism: only claude loads skills from an added dir's
/// `.claude/skills` (the layout `stage_review_skills` writes). codex has no
/// first-class out-of-tree skills — and, spawned with `--search`, it would
/// scavenge the add-dir'd bundle and run the WRONG skill (the reported bug). agy
/// loads `.agents/skills`, not this bundle's claude layout, so it gets nothing
/// from it either. For non-claude providers the lens method is delivered inline
/// in the prompt (see `compose_review_lens_prompt` / `run_review_core`), so the
/// bundle is pure downside and is withheld. An empty/None dir ⇒ `None`.
pub fn review_skills_extra_dirs(
    provider: &str,
    skills_add_dir: Option<&str>,
) -> Option<serde_json::Value> {
    let dir = skills_add_dir.filter(|d| !d.is_empty())?;
    (provider == "claude").then(|| serde_json::json!([dir]))
}

/// Session meta every reviewer spawns with. A reviewer reads code an outsider
/// may have written (a fork PR's checkout), so it is ALWAYS a confined,
/// read-only session: `read_only` forces the Seatbelt profile whatever the
/// `process_sandbox` setting says (writes only in the checkout + temp), removes
/// claude's shell, and refuses Otto's mutating tools at the daemon;
/// `project_settings: false` keeps the checkout's `.claude/settings*.json`
/// (SessionStart / PreToolUse hooks, MCP servers) from ever loading. An
/// orchestrator reviewer (`subagents`) keeps its sub-agent tool.
pub fn review_session_meta(
    review_id: &str,
    agent_index: usize,
    subagents: bool,
) -> serde_json::Value {
    let mut meta = serde_json::json!({
        "source": "review",
        "review_id": review_id,
        "agent_index": agent_index,
        "read_only": true,
        "project_settings": false,
    });
    if subagents {
        meta["allow_subagents"] = serde_json::json!(true);
    }
    meta
}

/// Spawn `provider` as a live session in the repo, inject the (augmented)
/// review prompt, and wait until it writes its findings file (or `timeout`
/// elapses / it exits). Updates + persists this agent's state throughout so the
/// UI shows live progress; archives the session when done.
#[allow(clippy::too_many_arguments)]
pub async fn run_agent_session(
    manager: &Arc<SessionManager>,
    reviews: &ReviewsRepo,
    states: &SharedStates,
    ws: &Workspace,
    user: &User,
    provider: &str,
    // Per-reviewer model (e.g. a specific claude/codex model). Empty → the
    // provider's default. Carried into meta so SessionManager injects
    // `--model <name>` for providers that support it — mirrors the summarizer,
    // which already honours its configured model via `model_opt`.
    model: &str,
    // Working directory for the agent (the repo path — where the diff lives).
    cwd: &str,
    review_id: &str,
    agent_index: usize,
    base_prompt: &str,
    timeout: Duration,
    // Shared out-of-tree skills bundle (`<dir>/.claude/skills/<lens>/`) to load
    // as first-class skills via `--add-dir` — CLAUDE-ONLY (see
    // `review_skills_extra_dirs`). codex/agy can't load it and rely on the lens
    // method inlined in the prompt. None → inline only.
    skills_add_dir: Option<&str>,
    // Orchestrator mode: the lens slugs this reviewer delegates to sub-agents,
    // each writing its own per-lens file. Empty for fan-out (one lens, no
    // sub-agents) — which also leaves the watch guard's note on today's text.
    lens_slugs: &[String],
    // Where a prompt too long to paste goes (owned by the recovery wrapper so
    // it outlives every attempt); None → always pasted whole.
    prompt_file: Option<&Path>,
    // Set when this attempt's prompt never reached the agent, cleared
    // otherwise: the row's error note names the paste, not the model.
    prompt_refused: &std::sync::atomic::AtomicBool,
) -> RunOutcome {
    prompt_refused.store(false, std::sync::atomic::Ordering::Relaxed);
    let path = findings_path(review_id, agent_index);
    // Clear any stale primary file and per-lens files a previous attempt left
    // behind (the orchestrator merges every file it finds) off the async worker.
    clear_agent_findings_async(review_id.to_string(), agent_index).await;
    let prompt = typed_reviewer_prompt(base_prompt, &path.to_string_lossy(), prompt_file);

    let mut meta = review_session_meta(review_id, agent_index, !lens_slugs.is_empty());
    // `extra_dirs` becomes `--add-dir=<bundle>` on spawn (and resume), registering
    // the lens skills as first-class — but ONLY for claude, which is the only CLI
    // that loads `.claude/skills` from an added dir. Wiring it for codex (which
    // would scavenge the bundle and run the wrong skill) or agy (which loads
    // `.agents/skills`) is the propagation bug; they get the lens method inline.
    // A custom slug (`claudework`) rides its CLI family.
    if let Some(dirs) = review_skills_extra_dirs(&manager.cli_family(provider), skills_add_dir) {
        meta["extra_dirs"] = dirs;
    }
    if !model.trim().is_empty() {
        meta["model"] = serde_json::json!(model.trim());
    }
    // Titled after its row ("Scope assessment", "Correctness review"): an
    // untitled session got a random name, and once the scope row is replaced
    // by the lens rows only the session title identifies it.
    let title = states.lock().await.get(agent_index).map(|s| s.name.clone());
    let req = CreateSessionReq {
        kind: SessionKind::Agent,
        provider: Some(provider.to_string()),
        title,
        cwd: Some(cwd.to_string()),
        connection_id: None,
        model: None,
        meta: Some(meta),
    };
    let session = match manager.create(ws, &user.id, req, None).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("review_session: create session ({provider}): {e}");
            return RunOutcome::failed(None, FailReason::CreateFailed);
        }
    };
    let sid = session.id.clone();
    // Persist running + session_id immediately so the UI shows it live + Open
    // works. Terminal (done/error) + findings persistence happens in the recovery
    // wrapper, so intermediate failed attempts aren't recorded as terminal.
    persist_agent(states, reviews, review_id, agent_index, {
        let sid = sid.clone();
        move |s: &mut ReviewAgentState| {
            s.status = "running".into();
            s.session_id = Some(sid);
            s.note = String::new();
        }
    })
    .await;

    // Inject the prompt once the TUI has drawn + settled, then confirm it
    // dispatched (re-sending Enter once if the first submit was dropped).
    if !submit_prompt(manager, &sid, &prompt).await {
        // R5.3: a TUI that drew nothing in TUI_STARTUP_WAIT never received the
        // prompt — fail this attempt so `run_agent_session_with_recovery` kills
        // the session and retries, instead of watching a promptless session
        // until the 15-min stuck trip.
        tracing::warn!("review_session: agent TUI never drew in session {sid} — failing attempt");
        prompt_refused.store(true, std::sync::atomic::Ordering::Relaxed);
        return RunOutcome::failed(Some(sid), FailReason::Exited);
    }

    // Watch via the shared runner (out-file / claude transcript; exit / stuck /
    // timeout). It persists the waiting↔running transition; we never kill the
    // session here so it stays openable. The guard is armed for EVERY reviewer:
    // a findings file written while the agent still has sub-agents in flight is
    // a partial result, whatever mode produced it.
    let guard = WatchGuard {
        pending_aware: true,
        result_ok: Some(|text| parse_findings_array(text).is_some()),
        lens_files: lens_slugs
            .iter()
            .map(|slug| {
                (
                    slug.clone(),
                    lens_findings_path(review_id, agent_index, slug),
                )
            })
            .collect(),
    };
    watch_for_result_guarded(
        manager,
        &sid,
        provider,
        session.provider_session_id.as_deref(),
        cwd,
        &path,
        timeout,
        WAITING_IDLE,
        STUCK_IDLE,
        Some(|t| parse_findings_array(t).is_some()),
        guard,
        |st| async move {
            let (status, note) = match st {
                WatchStatus::Waiting => (
                    "waiting",
                    "looks blocked on input — Open it to respond".to_string(),
                ),
                WatchStatus::Resumed => ("running", String::new()),
            };
            persist_agent(
                states,
                reviews,
                review_id,
                agent_index,
                move |s: &mut ReviewAgentState| {
                    s.status = status.into();
                    s.note = note;
                },
            )
            .await;
        },
        |note: String| async move {
            // Progress only — never touches `status`, so a "waiting" row set by
            // the hook above keeps its state while the note advances.
            persist_agent(
                states,
                reviews,
                review_id,
                agent_index,
                move |s: &mut ReviewAgentState| {
                    s.note = note;
                },
            )
            .await;
        },
    )
    .await
}

/// Mutate this agent's state element then persist ONLY that element (never the
/// whole array — concurrent agents each persist their own, and rewriting the full
/// array would let a stale snapshot revert other rows to "pending").
async fn persist_agent<F: FnOnce(&mut ReviewAgentState)>(
    states: &SharedStates,
    reviews: &ReviewsRepo,
    review_id: &str,
    agent_index: usize,
    f: F,
) {
    let row = {
        let mut g = states.lock().await;
        g.get_mut(agent_index).map(|s| {
            f(s);
            s.clone()
        })
    };
    if let Some(row) = row {
        let _ = reviews
            .set_agent_at(&review_id.to_string(), agent_index, &row)
            .await;
    }
}

/// Union the per-lens files of an orchestrator run into its merged findings.
/// A lens the merge already carries (by `lens` label) is trusted as merged;
/// any other lens's file is added, skipping exact duplicates. Returns the
/// slugs with neither a readable file nor a finding in the merge — lenses that
/// had not finished when the result was adopted.
pub fn merge_lens_files(
    findings: &mut Vec<ReviewFinding>,
    lens_files: &[(String, PathBuf)],
) -> Vec<String> {
    let mut merged_lenses: std::collections::HashSet<String> =
        findings.iter().filter_map(|f| f.lens.clone()).collect();
    let mut seen_keys: std::collections::HashSet<(Option<String>, Option<u32>, String)> = findings
        .iter()
        .map(|f| (f.path.clone(), f.line, f.body.trim().to_owned()))
        .collect();
    let mut missing = Vec::new();
    for (slug, path) in lens_files {
        if merged_lenses.contains(slug.as_str()) {
            continue;
        }
        let extra = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| parse_findings_array(&t));
        match extra {
            Some(extra) => {
                for mut f in extra {
                    if f.lens.is_none() {
                        f.lens = Some(slug.clone());
                    }
                    let key = (f.path.clone(), f.line, f.body.trim().to_owned());
                    if seen_keys.insert(key) {
                        if let Some(lens) = &f.lens {
                            merged_lenses.insert(lens.clone());
                        }
                        findings.push(f);
                    }
                }
            }
            None => missing.push(slug.clone()),
        }
    }
    missing
}

/// The reviewer row's terminal note: `N findings`, or — when lenses were still
/// running at adoption — a note starting with `partial` (which
/// [`crate::engine::review_run_complete`] keys on) naming them.
pub fn partial_or_count_note(count: usize, missing: &[String]) -> String {
    let plural = if count == 1 { "" } else { "s" };
    if missing.is_empty() {
        format!("{count} finding{plural}")
    } else {
        format!(
            "partial — {count} finding{plural}; lens{} not finished: {}",
            if missing.len() == 1 { "" } else { "es" },
            missing.join(", ")
        )
    }
}

/// The row note when the last attempt's prompt never reached the agent (its
/// TUI did not draw, or the paste was not taken). Distinct from an agent that
/// ran and exited: the 2026-11-12 scope failures were logged as the model's.
pub const PROMPT_REFUSED_NOTE: &str =
    "the prompt never reached the agent (its terminal did not start or refused the paste)";

/// Map a run failure reason to the human note shown on the review agent row.
fn review_error_note(reason: Option<FailReason>) -> String {
    match reason {
        Some(FailReason::Stuck) => {
            return format!("stuck — no output for {}m", STUCK_IDLE.as_secs() / 60);
        }
        Some(FailReason::Timeout) => "timed out (grace period elapsed and the agent went quiet)",
        Some(FailReason::Exited) => "session exited before writing findings",
        Some(FailReason::SessionGone) => "session is no longer live",
        Some(FailReason::CreateFailed) => "could not start",
        Some(FailReason::Stopped) => "stopped by user",
        Some(FailReason::Superseded) => {
            "skipped — this lens was already covered by a sibling reviewer"
        }
        None => "unknown error",
    }
    .to_string()
}

/// A sibling row (same non-empty `lens`, different index) that has finished
/// successfully — the provider name of the first one found. Used to skip the
/// remaining retries of a failed reviewer whose lens is already covered: the
/// second provider is redundancy, not a requirement, so burning another
/// 3 × 30 min on it only delays the summarizer.
pub fn lens_covered_by(states: &[ReviewAgentState], agent_index: usize) -> Option<String> {
    let me = states.get(agent_index)?;
    if me.lens.is_empty() {
        return None;
    }
    states
        .iter()
        .enumerate()
        .find(|(i, s)| *i != agent_index && s.lens == me.lens && s.status == "done")
        .map(|(_, s)| s.provider.clone())
}

/// Run a review agent with bounded auto-recovery: up to `max_attempts`
/// (defaults to `MAX_REVIEW_ATTEMPTS`) total attempts, killing the prior
/// stuck/failed session and backing off between tries. Returns the first
/// successful result, or the last failure. (PR review agents are autonomous
/// — unlike interactive chat sessions, which must NOT be auto-retried.)
#[allow(clippy::too_many_arguments)]
pub async fn run_agent_session_with_recovery(
    manager: &Arc<SessionManager>,
    reviews: &ReviewsRepo,
    states: &SharedStates,
    ws: &Workspace,
    user: &User,
    provider: &str,
    // Per-reviewer model (empty → provider default); threaded into each attempt.
    model: &str,
    cwd: &str,
    review_id: &str,
    agent_index: usize,
    base_prompt: &str,
    timeout: Duration,
    max_attempts: Option<u32>,
    cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
    // Shared out-of-tree skills bundle for `--add-dir` (see `run_agent_session`).
    skills_add_dir: Option<&str>,
    // Orchestrator lens slugs (see `run_agent_session`); empty for fan-out.
    lens_slugs: &[String],
    // The review's thread runner; `None` = the terminal path (frozen).
    threads: Option<&crate::thread_run::Threads>,
) -> AgentRunResult {
    let attempts = effective_max_attempts(max_attempts);
    let threads = threads.filter(|t| (t.has_driver)(provider));
    // Shared retry loop (kills the prior session + backs off between attempts).
    // The `cancel` flag, when set by a Cancel-review request, short-circuits the
    // loop with `Stopped` and is not retried.
    // Between attempts, give up (status "skipped", not "error") once a sibling
    // reviewer — the same lens on another provider — has finished: its findings
    // already cover the lens, so another fresh session buys nothing.
    let give_up = || async {
        let g = states.lock().await;
        lens_covered_by(&g, agent_index).is_some()
    };
    // One instructions file for every attempt, removed when this run returns
    // (or its future is dropped). Without one the prompt is pasted whole.
    let prompt_file = crate::handoff::PromptFile::new()
        .map_err(|e| tracing::warn!("review_session: no prompt file, pasting inline: {e}"))
        .ok();
    let prompt_path = prompt_file.as_ref().map(|f| f.path());
    let prompt_refused = std::sync::atomic::AtomicBool::new(false);
    // A thread attempt's failure in the runner's words (the row note names it).
    let failure = std::sync::Mutex::new(None::<String>);
    let outcome = run_with_recovery_until(
        manager,
        attempts,
        &[REVIEW_RETRY_BACKOFF],
        cancel,
        give_up,
        |_attempt| async {
            let Some(threads) = threads else {
                return run_agent_session(
                    manager,
                    reviews,
                    states,
                    ws,
                    user,
                    provider,
                    model,
                    cwd,
                    review_id,
                    agent_index,
                    base_prompt,
                    timeout,
                    skills_add_dir,
                    lens_slugs,
                    prompt_path.as_deref(),
                    &prompt_refused,
                )
                .await;
            };
            let dirs = review_skills_extra_dirs(&manager.cli_family(provider), skills_add_dir);
            crate::thread_run::run_agent_thread(
                threads,
                reviews,
                states,
                ws,
                user,
                provider,
                model,
                cwd,
                review_id,
                agent_index,
                base_prompt,
                timeout,
                dirs,
                lens_slugs,
                prompt_path.as_deref(),
                cancel,
                &failure,
            )
            .await
        },
    )
    .await;
    drop(prompt_file);
    let refused = prompt_refused.load(std::sync::atomic::Ordering::Relaxed);
    let failure = failure.into_inner().unwrap_or_default();
    let (refused, failure) = (refused, failure.as_deref());
    settle_run(
        states,
        reviews,
        review_id,
        agent_index,
        lens_slugs,
        outcome,
        refused,
        failure,
    )
    .await
}

/// Persist an agent row's terminal state ONCE from its final attempt
/// (findings, note, score; `skipped` for a covered lens; `error` with the
/// reason). `refused`: the last attempt's prompt never reached the agent.
#[allow(clippy::too_many_arguments)]
pub async fn settle_run(
    states: &SharedStates,
    reviews: &ReviewsRepo,
    review_id: &str,
    agent_index: usize,
    lens_slugs: &[String],
    outcome: RunOutcome,
    refused: bool,
    // The thread runner's own words for the last attempt's failure.
    failure: Option<&str>,
) -> AgentRunResult {
    // Persist terminal state ONCE (parse findings from the final raw result).
    if let Some(raw) = outcome.raw.as_deref() {
        let (mut findings, unreadable) = read_findings(raw).unwrap_or_default();
        // Orchestrator: top the merged result up from the per-lens files. At
        // the hold cap the watch adopts the parent's merge while sub-agents are
        // still running, and the lens files are deleted after the summarizer —
        // so a lens that finished after the merge was silently lost. Lenses
        // with neither a file nor a finding in the merge are reported, and the
        // row is marked `partial` so the run can't resolve their findings.
        let missing = if lens_slugs.is_empty() {
            Vec::new()
        } else {
            let files: Vec<(String, PathBuf)> = lens_slugs
                .iter()
                .map(|slug| {
                    (
                        slug.clone(),
                        lens_findings_path(review_id, agent_index, slug),
                    )
                })
                .collect();
            merge_lens_files(&mut findings, &files)
        };
        let count = findings.len();
        let persisted = findings.clone();
        let score = parse_lens_score(raw);
        persist_agent(states, reviews, review_id, agent_index, move |s| {
            s.status = "done".into();
            s.note = with_unreadable(partial_or_count_note(count, &missing), unreadable);
            s.comment_count = count as u32;
            s.findings = persisted;
            if let Some((n, why)) = score {
                s.score = Some(n);
                s.score_reason = why;
            }
        })
        .await;
        AgentRunResult {
            findings,
            errored: false,
            reason: None,
        }
    } else if outcome.reason == Some(FailReason::Superseded) {
        let by = {
            let g = states.lock().await;
            lens_covered_by(&g, agent_index).unwrap_or_default()
        };
        let note = format!("skipped — {} already covered this lens", by);
        let reason = Some(note.clone());
        persist_agent(states, reviews, review_id, agent_index, move |s| {
            s.status = "skipped".into();
            s.note = note;
        })
        .await;
        AgentRunResult {
            findings: Vec::new(),
            errored: true,
            reason,
        }
    } else {
        let note = match failure {
            _ if refused && outcome.reason == Some(FailReason::Exited) => {
                PROMPT_REFUSED_NOTE.to_string()
            }
            Some(why) if outcome.reason != Some(FailReason::Stopped) => {
                format!("{}: {why}", review_error_note(outcome.reason))
            }
            _ => review_error_note(outcome.reason),
        };
        let reason = Some(note.clone());
        persist_agent(states, reviews, review_id, agent_index, move |s| {
            s.status = "error".into();
            s.note = note;
        })
        .await;
        AgentRunResult {
            findings: Vec::new(),
            errored: true,
            reason,
        }
    }
}

/// How long an injected claude prompt gets to LAND in the transcript before the
/// caller re-injects (first window) or fails the attempt (second window).
pub const PROMPT_LAND_WAIT: Duration = Duration::from_secs(120);

/// Byte length of claude's transcript for (cwd, provider session id) — 0 when
/// the file doesn't exist yet. Callers capture this BEFORE injecting so
/// [`claude_prompt_landed`] only scans what THIS turn appended (a reused agent
/// session already has older user records).
pub fn transcript_len(cwd: &str, psid: &str) -> u64 {
    std::fs::metadata(otto_orchestrator::claude_pty::session_jsonl_path(cwd, psid))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// Wait until the injected prompt actually LANDED in claude's transcript — a
/// `"type":"user"` record appended past `offset`. TUI output alone is redraw
/// noise: a paste can be swallowed (or the Enter ignored) while the terminal
/// keeps repainting, leaving a LIVE session that was never told to do anything
/// (the operator had to stop it by hand). The provider session id is re-read
/// each poll — fresh sessions only adopt it once claude writes the file.
pub async fn claude_prompt_landed(
    manager: &Arc<SessionManager>,
    sid: &otto_core::Id,
    cwd: &str,
    offset: u64,
    wait: Duration,
) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if let Ok(s) = manager.get(sid).await {
            if let Some(psid) = s.provider_session_id.as_deref() {
                let path = otto_orchestrator::claude_pty::session_jsonl_path(cwd, psid);
                // Only THIS turn's bytes (past `offset`), read off the runtime:
                // a reused session's transcript can be tens of MB.
                if otto_agent_run::offload::blocking(move || user_record_after(&path, offset)).await
                {
                    return true;
                }
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(FINDINGS_POLL).await;
    }
}

/// Whether a `"type":"user"` record was appended to `path` past byte
/// `offset` (a file shorter than `offset` has none). Reads only the tail.
fn user_record_after(path: &std::path::Path, offset: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    const NEEDLE: &[u8] = b"\"type\":\"user\"";
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len <= offset || f.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    let mut tail = Vec::with_capacity((len - offset) as usize);
    if f.take(len - offset).read_to_end(&mut tail).is_err() {
        return false;
    }
    tail.windows(NEEDLE.len()).any(|w| w == NEEDLE)
}

/// Which teardown a finished reviewer's session gets: `suspend` when the
/// provider can resume the transcript later (so "Open session" on a finished
/// review still replays it), `kill` otherwise. Pure so the mapping is testable.
pub fn stop_action(supports_resume: bool) -> &'static str {
    if supports_resume {
        "suspend"
    } else {
        "kill"
    }
}

/// Stop every reviewer session of a finished review. Reviewers are autonomous
/// sessions nobody types into again, and each holds a PTY plus the CLI's whole
/// file-descriptor footprint — leaving them live after the summarizer ran is
/// what walks `lsof` up over a day of reviews. Best-effort: a failure is a log
/// line, never a review error.
pub async fn stop_review_sessions(manager: &Arc<SessionManager>, session_ids: &[String]) {
    for sid in session_ids {
        let Ok(session) = manager.get(sid).await else {
            continue;
        };
        // Already torn down (a Stop, a crashed CLI, or the caller's own second
        // pass on an error path) — re-suspending it would only add a duplicate
        // lifecycle row to the user's session history.
        if matches!(
            session.status,
            SessionStatus::Exited | SessionStatus::Reconnectable
        ) {
            continue;
        }
        let action = stop_action(manager.providers().supports_resume(&session.provider));
        let res = if action == "suspend" {
            manager.suspend(sid).await
        } else {
            manager.kill_session(sid).await
        };
        if let Err(e) = res {
            tracing::warn!("review teardown: could not {action} session {sid}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One malformed field must not discard the whole findings file: a
    /// range-string line, a null severity and a non-object element are each
    /// tolerated, the good findings survive, and line_end is captured.
    #[test]
    fn parse_findings_is_lenient_per_element() {
        let text = r#"[
            {"path": "a.rs", "line": 3, "severity": "bug", "body": "ok"},
            {"path": "b.rs", "line": "42-45", "severity": null, "body": "range"},
            {"path": "c.rs", "line": "L7", "line_end": "9", "severity": 2, "body": "str"},
            "not a finding",
            {"file": "d.rs", "line": {"x": 1}, "body": ["nested"], "title": "t"}
        ]"#;
        let f = parse_findings(text);
        assert_eq!(f.len(), 4, "{f:?}");
        assert_eq!((f[0].line, f[0].severity.as_str()), (Some(3), "bug"));
        assert_eq!((f[1].line, f[1].line_end), (Some(42), Some(45)));
        assert_eq!(f[1].severity, "info");
        assert_eq!((f[2].line, f[2].line_end), (Some(7), Some(9)));
        assert_eq!(f[3].path.as_deref(), Some("d.rs"));
        assert_eq!(f[3].line, None);
        assert_eq!(f[3].body, "t");
        // An empty array is still a well-formed "no findings".
        assert_eq!(parse_findings_array("[]").map(|v| v.len()), Some(0));
    }

    #[test]
    fn user_record_after_scans_only_past_the_offset() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        let old = "{\"type\":\"user\",\"message\":{}}\n";
        std::fs::write(&p, old).unwrap();
        let offset = old.len() as u64;
        // The previous turn's user record is before the offset.
        assert!(!user_record_after(&p, offset));
        assert!(user_record_after(&p, 0));
        let mut s = old.to_string();
        s.push_str("{\"type\":\"assistant\"}\n");
        std::fs::write(&p, &s).unwrap();
        assert!(!user_record_after(&p, offset));
        s.push_str("{\"type\":\"user\",\"message\":{}}\n");
        std::fs::write(&p, &s).unwrap();
        assert!(user_record_after(&p, offset));
        // Shorter than the offset / missing → nothing landed.
        assert!(!user_record_after(&p, 10_000));
        assert!(!user_record_after(&dir.path().join("none.jsonl"), 0));
    }

    #[test]
    fn late_lens_files_are_merged_and_unfinished_lenses_named() {
        let tmp = tempfile::tempdir().unwrap();
        let p = |slug: &str| tmp.path().join(format!("{slug}.json"));
        // `security` finished after the parent merged; `perf` never finished.
        std::fs::write(
            p("security"),
            r#"[{"path":"a.rs","line":3,"severity":"high","body":"late one"},
                {"path":"b.rs","line":1,"severity":"low","body":"dup"}]"#,
        )
        .unwrap();
        // `correctness` is already in the merge — its file must not re-add.
        std::fs::write(
            p("correctness"),
            r#"[{"path":"c.rs","line":9,"severity":"high","body":"merged"}]"#,
        )
        .unwrap();
        let mut findings = parse_findings(
            r#"[{"path":"c.rs","line":9,"severity":"high","body":"merged","lens":"correctness"},
                {"path":"b.rs","line":1,"severity":"low","body":"dup","lens":"other"}]"#,
        );
        let files: Vec<(String, PathBuf)> = ["correctness", "security", "perf"]
            .iter()
            .map(|s: &&str| (s.to_string(), p(s)))
            .collect();
        let missing = merge_lens_files(&mut findings, &files);
        assert_eq!(missing, vec!["perf".to_string()]);
        assert_eq!(findings.len(), 3, "late finding added, duplicate skipped");
        assert!(findings
            .iter()
            .any(|f| f.body == "late one" && f.lens.as_deref() == Some("security")));
        assert!(partial_or_count_note(3, &missing).starts_with("partial"));
        assert_eq!(partial_or_count_note(1, &[]), "1 finding");
    }

    #[test]
    fn review_session_meta_is_confined_without_project_settings() {
        let fan = review_session_meta("r1", 0, false);
        assert_eq!(fan["read_only"], true);
        assert_eq!(fan["project_settings"], false);
        assert_eq!(fan["source"], "review");
        assert!(fan.get("allow_subagents").is_none());
        let orch = review_session_meta("r1", 1, true);
        assert_eq!(orch["read_only"], true);
        assert_eq!(orch["allow_subagents"], true);
        let sum = crate::summarizer::Attempt::new("claude", "").unwrap();
        assert_eq!(sum.meta["read_only"], true);
        assert_eq!(sum.meta["project_settings"], false);
    }

    #[test]
    fn findings_path_unique_per_agent() {
        assert_ne!(findings_path("r", 0), findings_path("r", 1));
        assert!(findings_path("r", 2)
            .to_string_lossy()
            .ends_with("otto-review-r-2.json"));
    }

    /// The fake agents find the findings path by the shared intro constant;
    /// the reviewer's words stay exactly what they were.
    #[test]
    fn the_findings_hand_off_reads_as_before_and_names_the_path_after_the_shared_intro() {
        assert_eq!(
            augment_prompt("B", "/p.json"),
            "B\n\n---\nWhen you have finished reviewing, write your findings as a JSON array \
             (the exact schema described above) to this absolute file path, overwriting any \
             existing content:\n\n/p.json\n\nWrite ONLY the JSON array (no prose, no markdown \
             fence). Write the complete array to a sibling temporary file, then atomically rename \
             it to the path above as your final action."
        );
        assert!(augment_prompt("B", "/p.json").contains(&format!(
            "{}\n\n/p.json\n",
            otto_core::finding::FINDINGS_PATH_INTRO
        )));
    }

    /// Reviewer prompts stored for the 2026-11-12 reviews were 130–154 KB; a
    /// paste that size never reached the agent. It goes by file now, for every
    /// provider; the typed pointer still names the findings path.
    #[test]
    fn a_large_reviewer_prompt_is_handed_over_as_a_file_and_a_small_one_inline() {
        let file = crate::handoff::PromptFile::new().unwrap();
        let path = file.path();
        let out = "/tmp/otto-review-R-0.json";
        let small = typed_reviewer_prompt("Review it.", out, Some(path.as_path()));
        assert_eq!(small, augment_prompt("Review it.", out));
        assert!(!path.exists());

        // What run.rs stores for the UI and per-agent Retry is this base
        // prompt; the hand-off never rewrites it, only what is typed.
        let base = format!("REVIEW-START {}", "lens method ".repeat(12_000));
        let typed = typed_reviewer_prompt(&base, out, Some(path.as_path()));
        assert!(
            typed.len() < 2048,
            "typed text stays short: {}",
            typed.len()
        );
        assert!(typed.contains(&path.display().to_string()));
        assert!(typed.contains(out), "the pointer repeats the findings path");
        assert!(parse_findings_array(&typed).is_none(), "not a result");
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, augment_prompt(&base, out), "the file holds it all");
        // No prompt file (it could not be created) → pasted whole, as before.
        assert_eq!(
            typed_reviewer_prompt(&base, out, None),
            augment_prompt(&base, out)
        );
    }

    #[test]
    fn augment_prompt_includes_path_and_base() {
        let out = augment_prompt("Review it.", "/tmp/x.json");
        assert!(out.contains("Review it."));
        assert!(out.contains("/tmp/x.json"));
        assert!(out.to_lowercase().contains("json array"));
    }

    #[test]
    fn review_skills_extra_dirs_is_claude_only() {
        // claude first-class-loads `<dir>/.claude/skills` from `--add-dir`, so it
        // gets the staged lens bundle wired as a single-element array.
        assert_eq!(
            review_skills_extra_dirs("claude", Some("/bundle")),
            Some(serde_json::json!(["/bundle"]))
        );
        // codex has no first-class out-of-tree skills (and with `--search` would
        // scavenge the bundle and run the WRONG skill); agy loads `.agents/skills`,
        // not this bundle's claude layout. Both rely on the inlined lens method, so
        // the bundle is NEVER wired for them.
        assert_eq!(review_skills_extra_dirs("codex", Some("/bundle")), None);
        assert_eq!(review_skills_extra_dirs("agy", Some("/bundle")), None);
        // No/empty bundle ⇒ nothing, even for claude.
        assert_eq!(review_skills_extra_dirs("claude", None), None);
        assert_eq!(review_skills_extra_dirs("claude", Some("")), None);
    }

    #[test]
    fn stopped_agent_note_matches_stop_endpoint_wording() {
        // The per-agent Stop endpoint persists "stopped by user" directly; the
        // recovery loop re-persists via this note when it unwinds — the two
        // must agree or the row flickers between wordings.
        assert_eq!(
            review_error_note(Some(FailReason::Stopped)),
            "stopped by user"
        );
        // A prompt that never reached the agent is not "the agent exited".
        assert_ne!(
            PROMPT_REFUSED_NOTE,
            review_error_note(Some(FailReason::Exited))
        );
    }

    #[test]
    fn empty_array_is_a_complete_turn_but_garbage_is_not() {
        // A clean reviewer ends its turn with `[]` — that is DONE (zero
        // findings), and the watch loop must accept it instead of waiting for
        // the stuck trip to kill + respawn it.
        assert_eq!(parse_findings_array("[]").map(|v| v.len()), Some(0));
        assert_eq!(
            parse_findings_array("```json\n[]\n```").map(|v| v.len()),
            Some(0)
        );
        assert_eq!(
            parse_findings_array("[{\"body\":\"n\"}]").map(|v| v.len()),
            Some(1)
        );
        // No array / broken JSON → still not a result.
        assert!(parse_findings_array("still reading the diff…").is_none());
        assert!(parse_findings_array("[not json").is_none());
        assert!(parse_findings_array("").is_none());
        // parse_findings keeps its lenient shape.
        assert!(parse_findings("[]").is_empty());
    }

    fn st(name: &str, lens: &str, provider: &str, status: &str) -> ReviewAgentState {
        ReviewAgentState {
            name: name.into(),
            provider: provider.into(),
            model: String::new(),
            status: status.into(),
            note: String::new(),
            comment_count: 0,
            session_id: None,
            findings: Vec::new(),
            fallback: false,
            lens: lens.into(),
            lens_slugs: Vec::new(),
            score: None,
            score_reason: String::new(),
            ..Default::default()
        }
    }

    #[test]
    fn lens_covered_only_by_a_finished_sibling_of_the_same_lens() {
        let states = vec![
            st("Security · claude", "Security", "claude", "done"),
            st("Security · codex", "Security", "codex", "error"),
            st("Perf · claude", "Perf", "claude", "done"),
            st("Perf · codex", "Perf", "codex", "running"),
            st("Summarizer", "", "claude", "pending"),
        ];
        // codex Security failed; claude Security is done → covered by claude.
        assert_eq!(lens_covered_by(&states, 1).as_deref(), Some("claude"));
        // A finished agent asking is still "covered" by its sibling — callers
        // only consult this between FAILED attempts, so that's moot.
        // Perf codex is running, not done → Perf claude (index 2) has no cover.
        assert_eq!(lens_covered_by(&states, 2), None);
        // Perf codex's sibling IS done → covered.
        assert_eq!(lens_covered_by(&states, 3).as_deref(), Some("claude"));
        // Rows without a lens (summarizer, legacy rows) never match anything.
        assert_eq!(lens_covered_by(&states, 4), None);
        // A "done" row of a DIFFERENT lens doesn't count.
        let solo = vec![
            st("A", "A", "claude", "error"),
            st("B", "B", "codex", "done"),
        ];
        assert_eq!(lens_covered_by(&solo, 0), None);
        // Out of range.
        assert_eq!(lens_covered_by(&solo, 9), None);
    }

    #[test]
    fn stuck_note_reports_the_real_window() {
        assert_eq!(
            review_error_note(Some(FailReason::Stuck)),
            "stuck — no output for 15m"
        );
    }

    #[test]
    fn lens_score_element_is_read_and_never_becomes_a_finding() {
        let raw = r#"[{"path":"a.rs","line":3,"severity":"warn","body":"x"},
                     {"lens_score":"7/10","score_reason":"one should-fix"}]"#;
        assert_eq!(parse_findings(raw).len(), 1);
        assert_eq!(parse_lens_score(raw), Some((7, "one should-fix".into())));
        let clean = r#"[{"lens_score": 10, "score_reason": "no concern"}]"#;
        assert!(parse_findings_array(clean).is_some_and(|v| v.is_empty()));
        assert_eq!(
            parse_lens_score(r#"[{"lens_score": 42}]"#),
            Some((10, String::new()))
        );
        assert_eq!(parse_lens_score("[]"), None);
    }

    #[test]
    fn parse_findings_tolerates_fences_prose_and_garbage() {
        let raw = "ok:\n```json\n[{\"path\":\"a.rs\",\"line\":3,\"severity\":\"bug\",\"body\":\"x\"}]\n```";
        let f = parse_findings(raw);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].path.as_deref(), Some("a.rs"));
        assert_eq!(f[0].severity, "bug");

        assert_eq!(parse_findings("[{\"body\":\"n\"}]")[0].severity, "info");
        assert!(parse_findings("not json").is_empty());
        assert!(parse_findings("").is_empty());
    }

    #[test]
    fn parse_findings_accepts_skill_style_keys() {
        // The review-lens skills teach {file, line, severity, summary,
        // failure_scenario, …} — the exact shape that wiped review
        // 01KWYP3Z3N2CRPV1X15ZCAWKAR to empty bodies. It must map cleanly.
        let raw = r#"[{
            "file": "libs/a/b.component.ts",
            "line": 208,
            "severity": "major",
            "confidence": "confirmed",
            "category": "correctness",
            "summary": "Add-mode pricing table never refills",
            "failure_scenario": "Open dialog twice; second open is empty."
        }]"#;
        let f = parse_findings(raw);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].path.as_deref(), Some("libs/a/b.component.ts"));
        assert_eq!(f[0].line, Some(208));
        assert_eq!(f[0].severity, "warn"); // major → warn
        assert!(f[0]
            .body
            .starts_with("Add-mode pricing table never refills"));
        assert!(f[0].body.contains("Failure scenario: Open dialog twice"));
    }

    #[test]
    fn parse_findings_prefers_canonical_keys_and_maps_severities() {
        // Canonical body wins even when a summary is also present, and an
        // object carrying BOTH path and file must not fail the array.
        let raw = r#"[
            {"path":"x.rs","file":"y.rs","line":1,"severity":"blocker","body":"real body","summary":"ignored"},
            {"file":"z.rs","severity":"nit","description":"via description"}
        ]"#;
        let f = parse_findings(raw);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].path.as_deref(), Some("x.rs"));
        assert_eq!(f[0].severity, "bug"); // blocker → bug
        assert_eq!(f[0].body, "real body");
        assert_eq!(f[1].path.as_deref(), Some("z.rs"));
        assert_eq!(f[1].severity, "info"); // nit → info
        assert_eq!(f[1].body, "via description");
    }

    #[test]
    fn parse_findings_keeps_lens_and_slug_is_sanitised() {
        // Orchestrator sub-agents label their findings; the parent merges the
        // per-lens files and the label must survive into the summarizer batch.
        let raw = r#"[
          {"path":"a.rs","severity":"bug","body":"x","lens":"Correctness Review"},
          {"path":"b.rs","severity":"info","body":"y","lens":"  "},
          {"path":"c.rs","severity":"info","body":"z"}
        ]"#;
        let f = parse_findings(raw);
        assert_eq!(f.len(), 3);
        assert_eq!(f[0].lens.as_deref(), Some("correctness-review"));
        // A slug that sanitizes away carries nothing — read as absent.
        assert_eq!(f[1].lens, None);
        // Fan-out findings have no lens at all (and pre-field rows deserialize).
        assert_eq!(f[2].lens, None);

        // The sanitizer is what keeps a lens name out of the filesystem: it is
        // used both as a path component and as this label.
        assert_eq!(
            sanitize_lens_slug("Correctness/../review"),
            "correctness-review"
        );
        assert_eq!(sanitize_lens_slug("  Go  Code   Review "), "go-code-review");
        assert_eq!(sanitize_lens_slug("--grill--"), "grill");
        assert_eq!(sanitize_lens_slug("***"), "");
        assert_eq!(sanitize_lens_slug("Ünïcödé"), "n-c-d");
        assert!(sanitize_lens_slug(&"a".repeat(80)).len() <= 40);
    }

    #[test]
    fn per_lens_files_glob_deleted_per_attempt() {
        // An explicit dir, never `set_var`: TMPDIR is process-wide and the test
        // binary runs these in parallel with everything else.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let merged = findings_path_in(dir, "R1", 0);
        let mine = ["correctness", "security"].map(|s| lens_findings_path_in(dir, "R1", 0, s));
        let other_agent = lens_findings_path_in(dir, "R1", 1, "correctness");
        let other_review = lens_findings_path_in(dir, "R2", 0, "correctness");
        for p in [&merged, &mine[0], &mine[1], &other_agent, &other_review] {
            std::fs::write(p, "[]").unwrap();
        }

        remove_lens_findings_files_in(dir, "R1", 0);

        // Only THIS run's per-lens files go.
        assert!(!mine[0].exists());
        assert!(!mine[1].exists());
        // The merged file is the watch loop's signal and is removed separately —
        // the glob must not eat it (its name has no `-<slug>` segment).
        assert!(merged.exists());
        // Siblings and other reviews are untouched.
        assert!(other_agent.exists());
        assert!(other_review.exists());
        // Idempotent on a directory with nothing left to delete.
        remove_lens_findings_files_in(dir, "R1", 0);
    }

    #[test]
    fn lens_covered_by_ignores_orchestrator_rows() {
        // Orchestrator rows carry an EMPTY lens (they run every lens), so a
        // sibling provider finishing must never retire one as "covered".
        let states = vec![
            st("claude · orchestrator (3 lenses)", "", "claude", "error"),
            st("codex · orchestrator (3 lenses)", "", "codex", "done"),
            st("Summarizer", "", "claude", "pending"),
        ];
        assert_eq!(lens_covered_by(&states, 0), None);
        assert_eq!(lens_covered_by(&states, 1), None);
    }

    #[test]
    fn review_done_suspends_reviewer_sessions() {
        // Resumable providers are SUSPENDED, so "Open session" on a finished
        // review still replays the reviewer's transcript…
        assert_eq!(stop_action(true), "suspend");
        // …and everything else is killed outright.
        assert_eq!(stop_action(false), "kill");
    }

    #[test]
    fn coerce_finding_value_rejects_fractional_and_huge_line_numbers() {
        let frac = coerce_finding_value(serde_json::json!({
            "file": "a.rs", "line": 12.5, "severity": "warn", "body": "x"
        }))
        .unwrap();
        assert!(frac.get("line").is_none());

        let huge = coerce_finding_value(serde_json::json!({
            "file": "a.rs", "line": 1e20, "severity": "warn", "body": "x"
        }))
        .unwrap();
        assert!(huge.get("line").is_none());

        let ok = coerce_finding_value(serde_json::json!({
            "file": "a.rs", "line": 42.0, "severity": "warn", "body": "x"
        }))
        .unwrap();
        assert_eq!(ok["line"], serde_json::json!(42));
    }
}
