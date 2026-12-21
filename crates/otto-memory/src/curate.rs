//! Memory curation, canonical decision governance, task/transcript provenance,
//! private scratch notes, language/repository example filtering, temporary
//! release-bound decisions, local recall rehearsal, search-term explainability,
//! and chained merge decision history (Pass 5: OT-07.07, 08, 11, 12, 14, 19,
//! 20, 22, 23).

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use otto_core::{new_id, Error, Result};
use otto_state::memory::{ListFilter, Scope};
use serde::{Deserialize, Serialize};

use crate::freshness;
use crate::governance::{
    STATE_ACCEPTED, STATE_CONTRADICTED, STATE_QUARANTINED, STATE_STALE, STATE_SUGGESTED,
};
use crate::service::MemoryService;
use crate::types::{kind, source, Memory, MemoryRef, NewMemory};

/// Format the current UTC wall-clock as RFC 3339 without requiring `chrono` in
/// non-dev dependencies.
pub(crate) fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    unix_secs_to_rfc3339(secs)
}

fn unix_secs_to_rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (UTC Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn parse_provenance_obj(m: &Memory) -> serde_json::Value {
    m.provenance_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn est_tokens(s: &str) -> usize {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let chars = trimmed.chars().count();
    let words = trimmed.split_whitespace().count();
    chars.div_ceil(4).max((words.saturating_mul(4)).div_ceil(3))
}

// ---------------------------------------------------------------------------
// OT-07.07: Team nomination of canonical decisions within shared memory
// ---------------------------------------------------------------------------

/// Lifecycle status of a canonical team decision nomination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalStatus {
    Nominated,
    Canonical,
    Revoked,
}

/// Structured canonical-decision metadata stored in `provenance_json.canonical`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalNomination {
    pub status: CanonicalStatus,
    pub nominated_by: String,
    pub nominated_at: String,
    pub rationale: String,
    #[serde(default)]
    pub endorsed_by: Vec<String>,
    pub required_endorsements: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_by: Option<String>,
}

/// Request to nominate a shared memory as a canonical team decision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NominateCanonicalReq {
    pub rationale: String,
    #[serde(default = "default_required_endorsements")]
    pub required_endorsements: usize,
}

fn default_required_endorsements() -> usize {
    2
}

/// Extract canonical nomination metadata from a memory if present.
pub fn extract_canonical_nomination(m: &Memory) -> Option<CanonicalNomination> {
    let obj = parse_provenance_obj(m);
    let raw = obj.get("canonical")?;
    serde_json::from_value::<CanonicalNomination>(raw.clone()).ok()
}

/// Returns `true` when `m` is an active shared canonical team decision.
pub fn is_canonical_decision(m: &Memory) -> bool {
    if m.visibility != "shared" {
        return false;
    }
    if extract_canonical_nomination(m).is_some_and(|c| c.status == CanonicalStatus::Canonical) {
        return true;
    }
    m.tags.iter().any(|t| t.eq_ignore_ascii_case("canonical"))
}

// ---------------------------------------------------------------------------
// OT-07.08: Record the source task behind a proposed memory
// ---------------------------------------------------------------------------

/// Originating task provenance attached to a proposed memory (OT-07.08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceTaskProvenance {
    pub task_id: String,
    pub task_title: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub recorded_by: String,
    pub recorded_at: String,
}

/// Request to propose a new memory linked back to its originating task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposeTaskMemoryReq {
    pub memory: NewMemory,
    pub task_id: String,
    pub task_title: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub task_url: Option<String>,
}

/// Extract the originating source task provenance from a memory if present.
pub fn extract_source_task(m: &Memory) -> Option<SourceTaskProvenance> {
    let obj = parse_provenance_obj(m);
    let raw = obj.get("source_task")?;
    serde_json::from_value::<SourceTaskProvenance>(raw.clone()).ok()
}

/// Extract ALL originating source task provenances from a memory (including
/// multiple tasks that independently proposed the same normalized body,
/// OT-07.08).
pub fn extract_source_tasks(m: &Memory) -> Vec<SourceTaskProvenance> {
    let obj = parse_provenance_obj(m);
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(arr) = obj.get("source_tasks").and_then(|v| v.as_array()) {
        for item in arr {
            if let Ok(prov) = serde_json::from_value::<SourceTaskProvenance>(item.clone()) {
                if seen.insert(prov.task_id.clone()) {
                    out.push(prov);
                }
            }
        }
    }
    if let Some(single) = extract_source_task(m) {
        if seen.insert(single.task_id.clone()) {
            out.insert(0, single);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// OT-07.11: Private scratch note excluded from future injection
// ---------------------------------------------------------------------------

/// Request to create a private scratch note excluded from automatic context
/// injection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivateScratchReq {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Returns `true` when `m` is a private scratch note that MUST be excluded from
/// automatic context injection and default recall (OT-07.11).
pub fn is_excluded_from_injection(m: &Memory) -> bool {
    if m.record_type.eq_ignore_ascii_case("scratch") || m.kind.eq_ignore_ascii_case("scratch") {
        return true;
    }
    if m.tags
        .iter()
        .any(|t| t.eq_ignore_ascii_case("no-inject") || t.eq_ignore_ascii_case("scratch-private"))
    {
        return true;
    }
    let obj = parse_provenance_obj(m);
    obj.get("exclude_from_injection")
        .and_then(|b| b.as_bool())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// OT-07.12: Filter recalled examples by language and repository
// ---------------------------------------------------------------------------

/// Extract the normalized programming language associated with a memory from
/// `provenance_json.language`, `lang:*`/`language:*` tags, or fenced code blocks.
pub fn extract_memory_language(m: &Memory) -> Option<String> {
    let obj = parse_provenance_obj(m);
    if let Some(lang) = obj
        .get("language")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(normalize_lang(lang));
    }
    for tag in &m.tags {
        let lower = tag.trim().to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("lang:")
            .or_else(|| lower.strip_prefix("language:"))
        {
            if !rest.trim().is_empty() {
                return Some(normalize_lang(rest));
            }
        }
    }
    // Check known language tags directly.
    for tag in &m.tags {
        let lower = tag.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "rust"
                | "rs"
                | "typescript"
                | "ts"
                | "javascript"
                | "js"
                | "python"
                | "py"
                | "go"
                | "golang"
                | "java"
                | "sql"
                | "svelte"
                | "swift"
                | "kotlin"
        ) {
            return Some(normalize_lang(&lower));
        }
    }
    // Fall back to a markdown code fence language marker like ```rust.
    for line in m.body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.split_whitespace().next().unwrap_or("").trim();
            if !lang.is_empty() {
                return Some(normalize_lang(lang));
            }
        }
    }
    None
}

/// Extract the normalized repository name associated with a memory from
/// `provenance_json.repository`, `repo:*`/`repository:*` tags, or `source_ref`.
pub fn extract_memory_repository(m: &Memory) -> Option<String> {
    let obj = parse_provenance_obj(m);
    if let Some(repo) = obj
        .get("repository")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(repo.to_ascii_lowercase());
    }
    for tag in &m.tags {
        let lower = tag.trim().to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("repo:")
            .or_else(|| lower.strip_prefix("repository:"))
        {
            if !rest.trim().is_empty() {
                return Some(rest.trim().to_string());
            }
        }
    }
    if let Some(sr) = m
        .source_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some((repo, _rest)) = sr.split_once(':') {
            let r = repo.trim();
            if !r.is_empty() && !matches!(r, "http" | "https" | "session" | "vault") {
                return Some(r.to_ascii_lowercase());
            }
        }
    }
    None
}

fn normalize_lang(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rs" => "rust".to_string(),
        "ts" | "tsx" => "typescript".to_string(),
        "js" | "jsx" => "javascript".to_string(),
        "py" => "python".to_string(),
        "golang" => "go".to_string(),
        other => other.to_string(),
    }
}

/// Check whether `m` satisfies optional `language` and `repository` filters
/// (OT-07.12).
pub fn matches_language_and_repository(
    m: &Memory,
    language: Option<&str>,
    repository: Option<&str>,
) -> bool {
    if let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) {
        let wanted = normalize_lang(lang);
        let actual = extract_memory_language(m);
        if actual.as_deref() != Some(wanted.as_str()) {
            return false;
        }
    }
    if let Some(repo) = repository.map(str::trim).filter(|s| !s.is_empty()) {
        let wanted = repo.to_ascii_lowercase();
        let actual = extract_memory_repository(m);
        if actual.as_deref() != Some(wanted.as_str()) {
            return false;
        }
    }
    true
}

/// Filter a slice of recalled example memories by language and/or repository.
pub fn filter_recalled_examples<'a>(
    memories: &'a [Memory],
    language: Option<&str>,
    repository: Option<&str>,
) -> Vec<&'a Memory> {
    memories
        .iter()
        .filter(|m| matches_language_and_repository(m, language, repository))
        .collect()
}

// ---------------------------------------------------------------------------
// OT-07.14: Mark a decision as temporary until a release lands
// ---------------------------------------------------------------------------

/// Status of a temporary release-bound decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemporaryDecisionStatus {
    Active,
    ExpiredOnRelease,
}

/// Temporary release-bound policy stored in
/// `provenance_json.temporary_until_release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemporaryDecisionPolicy {
    pub until_release: String,
    pub marked_by: String,
    pub marked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub status: TemporaryDecisionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_by_release: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_at: Option<String>,
}

/// Request to mark a decision memory temporary until a release lands.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkTemporaryReq {
    pub until_release: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// One temporary decision expired by a landed release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpiredTemporaryDecision {
    pub memory_id: String,
    pub title: String,
    pub until_release: String,
    pub landed_release: String,
}

/// Result of sweeping a workspace for temporary decisions expired by a landed
/// release.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseExpiryReport {
    pub workspace_id: String,
    pub landed_release: String,
    pub expired: Vec<ExpiredTemporaryDecision>,
}

/// Extract temporary release policy from a memory if present.
pub fn extract_temporary_policy(m: &Memory) -> Option<TemporaryDecisionPolicy> {
    let obj = parse_provenance_obj(m);
    let raw = obj.get("temporary_until_release")?;
    serde_json::from_value::<TemporaryDecisionPolicy>(raw.clone()).ok()
}

/// Returns `true` when `m` is a temporary decision already expired by a landed
/// release (OT-07.14). Used by automatic search and context assembly so expired
/// workarounds stay excluded without requiring the release list on every call.
pub fn is_expired_temporary_decision(m: &Memory) -> bool {
    extract_temporary_policy(m)
        .is_some_and(|p| p.status == TemporaryDecisionStatus::ExpiredOnRelease)
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` when `landed_release` satisfies or exceeds `target_release`
/// (exact case-insensitive match or semver `landed >= target`).
pub fn release_has_landed(landed_release: &str, target_release: &str) -> bool {
    let landed = landed_release.trim();
    let target = target_release.trim();
    if landed.is_empty() || target.is_empty() {
        return false;
    }
    if landed.eq_ignore_ascii_case(target) {
        return true;
    }
    match (parse_semver(landed), parse_semver(target)) {
        (Some(cur), Some(tgt)) => cur >= tgt,
        _ => false,
    }
}

/// Pure evaluation of which temporary decisions have expired given a set of
/// landed releases (OT-07.14).
pub fn evaluate_temporary_decisions(
    memories: &[Memory],
    landed_releases: &[String],
) -> Vec<ExpiredTemporaryDecision> {
    let mut expired = Vec::new();
    for m in memories {
        let Some(policy) = extract_temporary_policy(m) else {
            continue;
        };
        for landed in landed_releases {
            if release_has_landed(landed, &policy.until_release) {
                expired.push(ExpiredTemporaryDecision {
                    memory_id: m.id.clone(),
                    title: m.title.clone(),
                    until_release: policy.until_release.clone(),
                    landed_release: landed.clone(),
                });
                break;
            }
        }
    }
    expired
}

// ---------------------------------------------------------------------------
// OT-07.20: Explain the search terms behind each recalled memory
// ---------------------------------------------------------------------------

/// Per-term match detail explaining where and how a search term hit a memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchedTermDetail {
    pub term: String,
    pub matched_in: Vec<String>,
    pub weight: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Full search-term explanation for why a memory was recalled (OT-07.20).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallExplanation {
    pub query_terms: Vec<String>,
    pub matched_terms: Vec<MatchedTermDetail>,
    pub unmatched_terms: Vec<String>,
    pub coverage_ratio: f32,
    pub boost_factors: Vec<String>,
    pub summary: String,
}

/// Tokenize a prompt or query into normalized, deduplicated search terms
/// matching `otto-state`'s FTS5/LIKE retrieval tokenizer (`>= 2` alphanumeric
/// characters, splitting on hyphens, underscores, and punctuation, with NO
/// extra stopword filter so every indexed word can be explained, OT-07.20).
pub fn tokenize_search_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in query.split(|c: char| !c.is_alphanumeric()) {
        let term = raw.trim().to_ascii_lowercase();
        if term.len() < 2 {
            continue;
        }
        if seen.insert(term.clone()) {
            out.push(term);
        }
    }
    out
}

/// Explain exactly which search terms matched the indexed retrieval fields
/// (`title` and `body` — matching production FTS5/LIKE retrieval), which terms
/// did not match, and which boost factors applied (OT-07.20 + OT-07.19).
pub fn explain_recall_match(query: &str, memory: &Memory) -> RecallExplanation {
    let query_terms = tokenize_search_terms(query);
    let title_l = memory.title.to_ascii_lowercase();
    let body_l = memory.body.to_ascii_lowercase();
    let tags_l: Vec<String> = memory.tags.iter().map(|t| t.to_ascii_lowercase()).collect();

    let mut matched_terms = Vec::new();
    let mut unmatched_terms = Vec::new();
    let mut tag_only_terms = Vec::new();

    for term in &query_terms {
        let mut fields = Vec::new();
        let mut weight = 0.0f32;
        if title_l.contains(term.as_str()) {
            fields.push("title".to_string());
            weight += 3.0;
        }
        if body_l.contains(term.as_str()) {
            fields.push("body".to_string());
            weight += 1.0;
        }
        if fields.is_empty() {
            unmatched_terms.push(term.clone());
            if tags_l.iter().any(|t| t.contains(term.as_str())) {
                tag_only_terms.push(term.clone());
            }
        } else {
            let snippet = extract_match_snippet(&memory.body, term)
                .or_else(|| extract_match_snippet(&memory.title, term));
            matched_terms.push(MatchedTermDetail {
                term: term.clone(),
                matched_in: fields,
                weight,
                snippet,
            });
        }
    }

    let coverage_ratio = if query_terms.is_empty() {
        0.0
    } else {
        matched_terms.len() as f32 / query_terms.len() as f32
    };

    let mut boost_factors = Vec::new();
    if is_canonical_decision(memory) {
        boost_factors.push("canonical_decision".to_string());
    }
    if memory.scope == Scope::Workspace {
        boost_factors.push("workspace_scope".to_string());
    }
    if let Some(lang) = extract_memory_language(memory) {
        boost_factors.push(format!("language:{lang}"));
    }
    if let Some(repo) = extract_memory_repository(memory) {
        boost_factors.push(format!("repository:{repo}"));
    }
    for t in tag_only_terms {
        boost_factors.push(format!("tag_only_unindexed:{t}"));
    }

    let summary = if matched_terms.is_empty() {
        "No retrieval term hits in title or body".to_string()
    } else {
        let parts: Vec<String> = matched_terms
            .iter()
            .map(|m| format!("'{}' ({})", m.term, m.matched_in.join("+")))
            .collect();
        format!(
            "Matched {}/{} terms: {}",
            matched_terms.len(),
            query_terms.len(),
            parts.join(", ")
        )
    };

    RecallExplanation {
        query_terms,
        matched_terms,
        unmatched_terms,
        coverage_ratio,
        boost_factors,
        summary,
    }
}

fn extract_match_snippet(text: &str, term_lower: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find(term_lower)?;
    let start = idx.saturating_sub(32);
    let end = (idx + term_lower.len() + 48).min(text.len());
    let start_b = text.floor_char_boundary(start);
    let end_b = text.ceil_char_boundary(end.min(text.len()));
    let slice = text.get(start_b..end_b)?.trim();
    if slice.is_empty() {
        None
    } else {
        Some(slice.replace('\n', " "))
    }
}

// ---------------------------------------------------------------------------
// OT-07.19: Rehearse recall using a sample prompt locally (zero writes)
// ---------------------------------------------------------------------------

/// Input to local recall rehearsal (OT-07.19).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecallRehearsalReq {
    pub prompt: String,
    pub viewer: Option<String>,
    pub language: Option<String>,
    pub repository: Option<String>,
    pub token_budget: usize,
    pub k: usize,
    pub include_stale: bool,
    pub cwd: Option<String>,
    pub landed_releases: Vec<String>,
}

/// One candidate memory evaluated during local recall rehearsal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RehearsedMemoryHit {
    pub memory_id: String,
    pub workspace_id: String,
    pub title: String,
    pub kind: String,
    pub score: f32,
    pub estimated_tokens: usize,
    pub included_in_budget: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_reason: Option<String>,
    pub stale: bool,
    pub canonical: bool,
    pub explanation: RecallExplanation,
}

/// Complete dry-run rehearsal result showing exactly what a sample prompt
/// would recall locally without mutating access counts or memory state
/// (OT-07.19).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallRehearsalResult {
    pub workspace_id: String,
    pub prompt: String,
    pub extracted_terms: Vec<String>,
    pub selected: Vec<RehearsedMemoryHit>,
    pub skipped: Vec<RehearsedMemoryHit>,
    pub total_tokens_used: usize,
    pub token_budget: usize,
    pub rendered_preview_md: String,
}

/// Pure, side-effect-free local recall rehearsal over `memories` (OT-07.19).
/// Enforces workspace boundaries, viewer privacy, scratch exclusion,
/// quarantine/code freshness, release expiry, language/repository filters, and
/// token budgeting while attaching per-term [`RecallExplanation`]s.
pub fn rehearse_recall_local(
    workspace_id: &str,
    memories: &[Memory],
    req: &RecallRehearsalReq,
) -> RecallRehearsalResult {
    let extracted_terms = tokenize_search_terms(&req.prompt);
    let token_budget = if req.token_budget == 0 {
        1_500
    } else {
        req.token_budget
    };
    let k = if req.k == 0 { 10 } else { req.k.min(100) };
    let cwd_path = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new);

    let mut candidates: Vec<RehearsedMemoryHit> = Vec::new();
    let mut skipped: Vec<RehearsedMemoryHit> = Vec::new();

    for m in memories {
        // Strict workspace boundary isolation.
        if m.workspace_id != workspace_id {
            continue;
        }
        // Fail-closed viewer privacy.
        match req
            .viewer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(viewer) => {
                if m.visibility != "shared" && m.created_by != viewer {
                    continue;
                }
            }
            None => {
                if m.visibility != "shared" {
                    continue;
                }
            }
        }

        let explanation = explain_recall_match(&req.prompt, m);
        let tokens = est_tokens(&m.title) + est_tokens(&m.body) + 8;
        let canonical = is_canonical_decision(m);

        let mut excluded_reason: Option<String> = None;
        let mut stale = m.state.eq_ignore_ascii_case(STATE_STALE);

        if !m.active || m.forgotten_at.is_some() {
            excluded_reason = Some("memory is inactive or forgotten".to_string());
        } else if is_excluded_from_injection(m) {
            excluded_reason = Some("private scratch note excluded from injection".to_string());
        } else if m.state.eq_ignore_ascii_case(STATE_QUARANTINED) {
            stale = true;
            excluded_reason = Some("quarantined pending review".to_string());
        } else if m.state.eq_ignore_ascii_case(STATE_CONTRADICTED) {
            stale = true;
            excluded_reason = Some("contradicted/superseded by newer decision".to_string());
        } else if is_unapproved_or_rejected_correction(m) {
            excluded_reason =
                Some("transcript correction proposal not yet accepted or rejected".to_string());
        } else if is_expired_temporary_decision(m) {
            stale = true;
            excluded_reason = Some("temporary decision already expired on release".to_string());
        } else if stale && !req.include_stale {
            excluded_reason = Some("marked stale".to_string());
        } else if let Some(policy) = extract_temporary_policy(m) {
            if req
                .landed_releases
                .iter()
                .any(|r| release_has_landed(r, &policy.until_release))
            {
                stale = true;
                excluded_reason = Some(format!(
                    "temporary decision expired after release `{}` landed",
                    policy.until_release
                ));
            }
        }

        if excluded_reason.is_none() {
            if let Some(root) = cwd_path {
                let verdict = freshness::verify_memory_freshness(m, root);
                if !verdict.is_fresh() {
                    stale = true;
                    let detail = verdict
                        .reasons()
                        .iter()
                        .map(|r| r.detail.as_str())
                        .collect::<Vec<_>>()
                        .join("; ");
                    excluded_reason = Some(format!("stale code reference: {detail}"));
                }
            }
        }

        if excluded_reason.is_none()
            && !matches_language_and_repository(
                m,
                req.language.as_deref(),
                req.repository.as_deref(),
            )
        {
            excluded_reason = Some("filtered out by language/repository constraint".to_string());
        }

        let term_score: f32 = explanation.matched_terms.iter().map(|t| t.weight).sum();
        let score = if extracted_terms.is_empty() {
            (m.confidence * m.salience) + if canonical { 0.5 } else { 0.0 }
        } else {
            term_score
                + explanation.coverage_ratio * 2.0
                + (m.confidence * m.salience) * 0.5
                + if canonical { 0.75 } else { 0.0 }
        };

        if excluded_reason.is_none()
            && !extracted_terms.is_empty()
            && explanation.matched_terms.is_empty()
        {
            excluded_reason = Some("no search terms matched".to_string());
        }

        let hit = RehearsedMemoryHit {
            memory_id: m.id.clone(),
            workspace_id: m.workspace_id.clone(),
            title: m.title.clone(),
            kind: m.kind.clone(),
            score,
            estimated_tokens: tokens,
            included_in_budget: false,
            excluded_reason: excluded_reason.clone(),
            stale,
            canonical,
            explanation,
        };

        if excluded_reason.is_some() {
            skipped.push(hit);
        } else {
            candidates.push(hit);
        }
    }

    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.memory_id.cmp(&b.memory_id))
    });

    let mut selected = Vec::new();
    let mut total_tokens_used = 0usize;
    let mut preview_lines = Vec::new();

    for mut hit in candidates {
        if selected.len() >= k {
            hit.excluded_reason = Some(format!("exceeded top-k limit ({k})"));
            skipped.push(hit);
            continue;
        }
        if total_tokens_used + hit.estimated_tokens > token_budget {
            hit.excluded_reason = Some(format!(
                "exceeded rehearsal token budget ({token_budget} tokens)"
            ));
            skipped.push(hit);
            continue;
        }
        total_tokens_used += hit.estimated_tokens;
        hit.included_in_budget = true;
        preview_lines.push(format!(
            "- [{}] **{}** ({})",
            if hit.canonical {
                format!("{} · canonical", hit.kind)
            } else {
                hit.kind.clone()
            },
            hit.title,
            hit.explanation.summary
        ));
        selected.push(hit);
    }

    let rendered_preview_md = if preview_lines.is_empty() {
        String::new()
    } else {
        format!(
            "## Rehearsed Workspace Memory\n\n{}",
            preview_lines.join("\n")
        )
    };

    RecallRehearsalResult {
        workspace_id: workspace_id.to_string(),
        prompt: req.prompt.clone(),
        extracted_terms,
        selected,
        skipped,
        total_tokens_used,
        token_budget,
        rendered_preview_md,
    }
}

// ---------------------------------------------------------------------------
// OT-07.22: Keep decision history when merging equivalent notes
// ---------------------------------------------------------------------------

/// One preserved historical decision record carried forward across merges
/// (OT-07.22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionHistoryEntry {
    pub memory_id: String,
    pub title: String,
    pub body: String,
    pub version: i64,
    pub state: String,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    pub canonical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_until_release: Option<String>,
}

/// Extract the preserved chronological decision history from a merged memory's
/// `provenance_json` (OT-07.22).
pub fn extract_decision_history(m: &Memory) -> Vec<DecisionHistoryEntry> {
    let obj = parse_provenance_obj(m);
    let Some(arr) = obj.get("decision_history") else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<DecisionHistoryEntry>>(arr.clone()).unwrap_or_default()
}

/// Build a deduplicated, chronologically ordered decision history combining
/// every source memory AND any prior chained `decision_history` entries already
/// carried inside those source memories (OT-07.22). Preserves canonical
/// nomination metadata ONLY when all sources are `"shared"` (OT-07.07).
pub fn build_merged_decision_history(
    sources: &[&Memory],
    merged_by: &str,
    merged_at: &str,
) -> serde_json::Value {
    let visibility = if sources.iter().all(|s| s.visibility == "shared") {
        "shared"
    } else {
        "private"
    };
    build_merged_decision_history_for_visibility(sources, merged_by, merged_at, visibility)
}

/// Like [`build_merged_decision_history`], accepting the explicit final
/// visibility of the merged record so mixed-visibility merges ALWAYS omit
/// canonical metadata (OT-07.07) while preserving all chained history
/// (OT-07.22).
pub fn build_merged_decision_history_for_visibility(
    sources: &[&Memory],
    merged_by: &str,
    merged_at: &str,
    resulting_visibility: &str,
) -> serde_json::Value {
    let mut history: Vec<DecisionHistoryEntry> = Vec::new();
    let mut seen: HashSet<(String, i64)> = HashSet::new();

    for src in sources {
        for prior in extract_decision_history(src) {
            if seen.insert((prior.memory_id.clone(), prior.version)) {
                history.push(prior);
            }
        }
        if seen.insert((src.id.clone(), src.version)) {
            history.push(DecisionHistoryEntry {
                memory_id: src.id.clone(),
                title: src.title.clone(),
                body: src.body.clone(),
                version: src.version,
                state: src.state.clone(),
                created_by: src.created_by.clone(),
                created_at: src.created_at.clone(),
                updated_at: src.updated_at.clone(),
                source_ref: src.source_ref.clone(),
                canonical: is_canonical_decision(src),
                temporary_until_release: extract_temporary_policy(src).map(|p| p.until_release),
            });
        }
    }

    history.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.updated_at.cmp(&b.updated_at))
            .then_with(|| a.memory_id.cmp(&b.memory_id))
    });

    let source_ids: Vec<&str> = sources.iter().map(|s| s.id.as_str()).collect();
    let mut prov = serde_json::json!({
        "op": "merge",
        "source_ids": source_ids,
        "merged_by": merged_by,
        "merged_at": merged_at,
        "decision_history": history,
    });

    // OT-07.07: Preserve canonical nomination ONLY when the resulting merged
    // memory stays shared; private merges MUST omit canonical metadata.
    if resulting_visibility == "shared" {
        if let Some(canonical) = sources.iter().find_map(|s| {
            extract_canonical_nomination(s).filter(|c| c.status == CanonicalStatus::Canonical)
        }) {
            if let Some(obj) = prov.as_object_mut() {
                obj.insert(
                    "canonical".to_string(),
                    serde_json::to_value(canonical).unwrap_or(serde_json::Value::Null),
                );
            }
        }
    }
    prov
}

// ---------------------------------------------------------------------------
// OT-07.23: Allow a reviewer to propose a correction from a transcript
// ---------------------------------------------------------------------------

/// Pointer to the exact transcript turn/quote motivating a memory correction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptExcerptRef {
    pub session_id: String,
    pub turn_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub speaker: String,
    pub quote: String,
}

/// Review status of a transcript-derived correction proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionStatus {
    Pending,
    Accepted,
    Rejected,
}

/// Provenance payload stored inside `provenance_json.transcript_correction`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptCorrectionProposal {
    pub proposal_id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_memory_id: Option<String>,
    pub reviewer_id: String,
    pub rationale: String,
    pub transcript_ref: TranscriptExcerptRef,
    pub status: CorrectionStatus,
    pub proposed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
}

/// Request from a reviewer proposing a memory correction grounded in a session
/// transcript excerpt (OT-07.23).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptCorrectionReq {
    #[serde(default)]
    pub target_memory_id: Option<String>,
    pub proposed_title: String,
    pub proposed_body: String,
    pub rationale: String,
    pub transcript_ref: TranscriptExcerptRef,
    #[serde(default = "default_correction_kind")]
    pub kind: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_correction_kind() -> String {
    kind::DECISION.to_string()
}

/// Extract transcript correction provenance from a memory if present.
pub fn extract_transcript_correction(m: &Memory) -> Option<TranscriptCorrectionProposal> {
    let obj = parse_provenance_obj(m);
    let raw = obj.get("transcript_correction")?;
    serde_json::from_value::<TranscriptCorrectionProposal>(raw.clone()).ok()
}

/// Returns `true` when `m` is a pending or rejected transcript correction
/// proposal that MUST NOT be injected into automatic recall before approval
/// (OT-07.23).
pub fn is_unapproved_or_rejected_correction(m: &Memory) -> bool {
    extract_transcript_correction(m).is_some_and(|p| {
        matches!(
            p.status,
            CorrectionStatus::Pending | CorrectionStatus::Rejected
        )
    })
}

// ---------------------------------------------------------------------------
// MemoryService curation extension methods
// ---------------------------------------------------------------------------

impl MemoryService {
    /// Nominate a shared memory as a canonical team decision (OT-07.07).
    /// Rejects private notes so personal scratch cannot become team canon.
    pub async fn nominate_canonical(
        &self,
        ws: &str,
        id: &str,
        by: &str,
        req: NominateCanonicalReq,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "canonical nominations must run on the memory host".into(),
            ));
        }
        let existing = self.get_visible(ws, id, Some(by)).await?;
        if existing.visibility != "shared" {
            return Err(Error::Invalid(
                "only shared memories can be nominated as canonical team decisions".into(),
            ));
        }
        if req.rationale.trim().is_empty() {
            return Err(Error::Invalid(
                "canonical nomination requires a non-empty rationale".into(),
            ));
        }
        let required = req.required_endorsements.max(1);
        let now = now_rfc3339();
        let promoted = required == 1;
        let nomination = CanonicalNomination {
            status: if promoted {
                CanonicalStatus::Canonical
            } else {
                CanonicalStatus::Nominated
            },
            nominated_by: by.to_string(),
            nominated_at: now.clone(),
            rationale: req.rationale.trim().to_string(),
            endorsed_by: vec![by.to_string()],
            required_endorsements: required,
            promoted_at: promoted.then_some(now),
            revoked_by: None,
        };
        let mut prov = parse_provenance_obj(&existing);
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "canonical".to_string(),
                serde_json::to_value(&nomination).unwrap_or(serde_json::Value::Null),
            );
        }
        let mut tags = existing.tags.clone();
        if promoted && !tags.iter().any(|t| t.eq_ignore_ascii_case("canonical")) {
            tags.push("canonical".to_string());
        }
        self.write_provenance_and_tags(
            ws,
            id,
            &prov.to_string(),
            &tags,
            if promoted { Some(STATE_ACCEPTED) } else { None },
        )
        .await
    }

    /// Endorse a nominated canonical decision (OT-07.07). Auto-promotes to
    /// [`CanonicalStatus::Canonical`] once `endorsed_by.len() >= required_endorsements`.
    pub async fn endorse_canonical(&self, ws: &str, id: &str, by: &str) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "canonical endorsements must run on the memory host".into(),
            ));
        }
        let existing = self.get_visible(ws, id, Some(by)).await?;
        if existing.visibility != "shared" {
            return Err(Error::Invalid(
                "only shared memories can be endorsed as canonical team decisions".into(),
            ));
        }
        let mut nomination = extract_canonical_nomination(&existing).ok_or_else(|| {
            Error::Invalid("memory has not been nominated as a canonical decision".into())
        })?;
        if nomination.status == CanonicalStatus::Revoked {
            return Err(Error::Conflict(
                "canonical nomination was revoked; re-nominate first".into(),
            ));
        }
        if !nomination.endorsed_by.iter().any(|u| u == by) {
            nomination.endorsed_by.push(by.to_string());
        }
        let promoted = nomination.endorsed_by.len() >= nomination.required_endorsements;
        if promoted {
            nomination.status = CanonicalStatus::Canonical;
            if nomination.promoted_at.is_none() {
                nomination.promoted_at = Some(now_rfc3339());
            }
        }
        let mut prov = parse_provenance_obj(&existing);
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "canonical".to_string(),
                serde_json::to_value(&nomination).unwrap_or(serde_json::Value::Null),
            );
        }
        let mut tags = existing.tags.clone();
        if promoted && !tags.iter().any(|t| t.eq_ignore_ascii_case("canonical")) {
            tags.push("canonical".to_string());
        }
        self.write_provenance_and_tags(
            ws,
            id,
            &prov.to_string(),
            &tags,
            if promoted { Some(STATE_ACCEPTED) } else { None },
        )
        .await
    }

    /// Revoke canonical status from a shared decision.
    pub async fn revoke_canonical(&self, ws: &str, id: &str, by: &str) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "canonical revocation must run on the memory host".into(),
            ));
        }
        let existing = self.get_visible(ws, id, Some(by)).await?;
        if existing.visibility != "shared" {
            return Err(Error::Invalid(
                "only shared memories can have canonical status revoked".into(),
            ));
        }
        let mut nomination = extract_canonical_nomination(&existing)
            .ok_or_else(|| Error::Invalid("memory does not have a canonical nomination".into()))?;
        nomination.status = CanonicalStatus::Revoked;
        nomination.revoked_by = Some(by.to_string());
        let mut prov = parse_provenance_obj(&existing);
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "canonical".to_string(),
                serde_json::to_value(&nomination).unwrap_or(serde_json::Value::Null),
            );
        }
        let tags: Vec<String> = existing
            .tags
            .into_iter()
            .filter(|t| !t.eq_ignore_ascii_case("canonical"))
            .collect();
        self.write_provenance_and_tags(ws, id, &prov.to_string(), &tags, None)
            .await
    }

    /// List all active canonical shared decisions in `ws`.
    pub async fn list_canonical_decisions(&self, ws: &str) -> Result<Vec<Memory>> {
        let rows = self
            .list(
                ws,
                ListFilter {
                    include_inactive: false,
                    limit: 500,
                    ..Default::default()
                },
            )
            .await?;
        Ok(rows.into_iter().filter(is_canonical_decision).collect())
    }

    /// Propose a new memory while recording the originating task provenance
    /// (OT-07.08). Lands in `suggested` state for review.
    pub async fn propose_memory_from_task(
        &self,
        ws: &str,
        by: &str,
        mut req: ProposeTaskMemoryReq,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "task-proposed memories must run on the memory host".into(),
            ));
        }
        if req.task_id.trim().is_empty() {
            return Err(Error::Invalid("task_id is required".into()));
        }
        let task_id = req.task_id.trim().to_string();
        let task_title = req.task_title.trim().to_string();
        if req
            .memory
            .source_ref
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            req.memory.source_ref = Some(format!("task:{task_id}"));
        }
        let task_ref = MemoryRef {
            kind: "task".to_string(),
            reference: task_id.clone(),
            url: req.task_url.clone(),
            label: (!task_title.is_empty()).then_some(task_title.clone()),
        };
        req.memory.refs.push(task_ref.clone());
        let saved = self.save_detailed(ws, by, vec![req.memory]).await?;
        let (created, outcome) = saved
            .into_iter()
            .next()
            .ok_or_else(|| Error::Internal("save returned empty list".into()))?;
        let source_task = SourceTaskProvenance {
            task_id: task_id.clone(),
            task_title,
            workspace_id: ws.to_string(),
            session_id: req.session_id,
            url: req.task_url,
            recorded_by: by.to_string(),
            recorded_at: now_rfc3339(),
        };

        // OT-07.08: Handle duplicate normalized bodies explicitly.
        // - Fresh/revived row: set primary `source_task`, `source_tasks = [source_task]`,
        //   and land in `suggested` state for review.
        // - Already-live existing row: NEVER clobber `source_task` or downgrade
        //   an `accepted` row back to `suggested`. Preserve every originating
        //   task link in `provenance_json.source_tasks` and `refs_json`.
        if !outcome.is_new() {
            if created.visibility != "shared" && created.created_by != by {
                return Err(Error::Conflict(
                    "a matching private memory already exists for another user".into(),
                ));
            }
            let mut all_tasks = extract_source_tasks(&created);
            if !all_tasks.iter().any(|t| t.task_id == source_task.task_id) {
                all_tasks.push(source_task.clone());
            }
            let mut prov = parse_provenance_obj(&created);
            if let Some(obj) = prov.as_object_mut() {
                if !obj.contains_key("source_task") {
                    obj.insert(
                        "source_task".to_string(),
                        serde_json::to_value(&source_task).unwrap_or(serde_json::Value::Null),
                    );
                }
                obj.insert(
                    "source_tasks".to_string(),
                    serde_json::to_value(&all_tasks).unwrap_or(serde_json::Value::Null),
                );
            }
            let mut merged_refs = created.refs.clone();
            if !merged_refs
                .iter()
                .any(|r| r.kind == task_ref.kind && r.reference == task_ref.reference)
            {
                merged_refs.push(task_ref);
            }
            return self
                .write_provenance_tags_and_refs(
                    ws,
                    &created.id,
                    &prov.to_string(),
                    &created.tags,
                    &merged_refs,
                    None,
                )
                .await;
        }

        let mut prov = parse_provenance_obj(&created);
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "source_task".to_string(),
                serde_json::to_value(&source_task).unwrap_or(serde_json::Value::Null),
            );
            obj.insert(
                "source_tasks".to_string(),
                serde_json::to_value(vec![source_task]).unwrap_or(serde_json::Value::Null),
            );
        }
        self.write_provenance_and_tags(
            ws,
            &created.id,
            &prov.to_string(),
            &created.tags,
            Some(STATE_SUGGESTED),
        )
        .await
    }

    /// Save a private scratch note strictly owned by `owner` and permanently
    /// excluded from future automatic context injection (OT-07.11).
    pub async fn save_private_scratch(
        &self,
        ws: &str,
        owner: &str,
        req: PrivateScratchReq,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "private scratch notes must run on the memory host".into(),
            ));
        }
        let mut tags = req.tags;
        if !tags.iter().any(|t| t.eq_ignore_ascii_case("no-inject")) {
            tags.push("no-inject".to_string());
        }
        if !tags
            .iter()
            .any(|t| t.eq_ignore_ascii_case("scratch-private"))
        {
            tags.push("scratch-private".to_string());
        }
        let new_mem = NewMemory {
            collection: "scratch".to_string(),
            record_type: "scratch".to_string(),
            scope: Scope::Workspace,
            story_id: None,
            kind: "scratch".to_string(),
            title: req.title,
            body: req.body,
            entities: Vec::new(),
            tags: tags.clone(),
            source_kind: source::MANUAL.to_string(),
            source_ref: Some(format!("scratch:{owner}")),
            refs: Vec::new(),
            confidence: Some(1.0),
            salience: Some(0.5),
            visibility: "private".to_string(),
        };
        let saved = self.save(ws, owner, vec![new_mem]).await?;
        let created = saved
            .into_iter()
            .next()
            .ok_or_else(|| Error::Internal("save scratch returned empty".into()))?;
        let prov = serde_json::json!({
            "exclude_from_injection": true,
            "scratch_owner": owner,
            "created_at": now_rfc3339(),
        });
        self.write_provenance_and_tags(ws, &created.id, &prov.to_string(), &tags, None)
            .await
    }

    /// List only `owner`'s private scratch notes in `ws`.
    pub async fn list_private_scratch(&self, ws: &str, owner: &str) -> Result<Vec<Memory>> {
        let rows = self
            .list(
                ws,
                ListFilter {
                    include_inactive: false,
                    limit: 500,
                    viewer: Some(owner.to_string()),
                    ..Default::default()
                },
            )
            .await?;
        Ok(rows
            .into_iter()
            .filter(|m| m.created_by == owner && is_excluded_from_injection(m))
            .collect())
    }

    /// Mark an existing decision memory as temporary until `until_release`
    /// lands (OT-07.14).
    pub async fn mark_decision_temporary(
        &self,
        ws: &str,
        id: &str,
        by: &str,
        req: MarkTemporaryReq,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "temporary decision policies must run on the memory host".into(),
            ));
        }
        let until = req.until_release.trim();
        if until.is_empty() {
            return Err(Error::Invalid("until_release must be non-empty".into()));
        }
        let existing = self.get_visible(ws, id, Some(by)).await?;
        let policy = TemporaryDecisionPolicy {
            until_release: until.to_string(),
            marked_by: by.to_string(),
            marked_at: now_rfc3339(),
            reason: req
                .reason
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty()),
            status: TemporaryDecisionStatus::Active,
            expired_by_release: None,
            expired_at: None,
        };
        let mut prov = parse_provenance_obj(&existing);
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "temporary_until_release".to_string(),
                serde_json::to_value(&policy).unwrap_or(serde_json::Value::Null),
            );
        }
        let mut tags = existing.tags.clone();
        if !tags.iter().any(|t| t.eq_ignore_ascii_case("temporary")) {
            tags.push("temporary".to_string());
        }
        let release_tag = format!("until-release:{until}");
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(&release_tag)) {
            tags.push(release_tag);
        }
        self.write_provenance_and_tags(ws, id, &prov.to_string(), &tags, None)
            .await
    }

    /// Expire all shared temporary decisions whose target release has landed in
    /// `ws` (fail-closed: never inspects or mutates any user's private notes).
    /// Call [`Self::expire_decisions_for_release_for_viewer`] when acting on
    /// behalf of an authenticated user so their own private temporary notes are
    /// included alongside shared records (OT-07.14).
    pub async fn expire_decisions_for_release(
        &self,
        ws: &str,
        landed_release: &str,
    ) -> Result<ReleaseExpiryReport> {
        self.expire_decisions_for_release_for_viewer(ws, landed_release, None)
            .await
    }

    /// Viewer-scoped release expiry sweep (OT-07.14).
    /// - `viewer = Some(uid)`: sweeps shared workspace records + `uid`'s own
    ///   private records.
    /// - `viewer = None`: fail-closed, sweeps shared records ONLY.
    ///
    /// Never reads, mutates, or returns another user's private notes.
    pub async fn expire_decisions_for_release_for_viewer(
        &self,
        ws: &str,
        landed_release: &str,
        viewer: Option<&str>,
    ) -> Result<ReleaseExpiryReport> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "release expiry sweeps must run on the memory host".into(),
            ));
        }
        let sql_viewer = Some(
            viewer
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .to_string(),
        );
        let rows = self
            .repo()
            .list(
                ws,
                &ListFilter {
                    include_inactive: false,
                    limit: 500,
                    viewer: sql_viewer,
                    ..Default::default()
                },
            )
            .await?;
        let mut report = ReleaseExpiryReport {
            workspace_id: ws.to_string(),
            landed_release: landed_release.trim().to_string(),
            expired: Vec::new(),
        };
        let now = now_rfc3339();
        for m in rows {
            if m.visibility != "shared"
                && viewer.map(str::trim).filter(|s| !s.is_empty()) != Some(m.created_by.as_str())
            {
                continue;
            }
            let Some(mut policy) = extract_temporary_policy(&m) else {
                continue;
            };
            if policy.status == TemporaryDecisionStatus::ExpiredOnRelease {
                continue;
            }
            if !release_has_landed(landed_release, &policy.until_release) {
                continue;
            }
            policy.status = TemporaryDecisionStatus::ExpiredOnRelease;
            policy.expired_by_release = Some(landed_release.trim().to_string());
            policy.expired_at = Some(now.clone());
            let mut prov = parse_provenance_obj(&m);
            if let Some(obj) = prov.as_object_mut() {
                obj.insert(
                    "temporary_until_release".to_string(),
                    serde_json::to_value(&policy).unwrap_or(serde_json::Value::Null),
                );
            }
            self.write_provenance_and_tags(
                ws,
                &m.id,
                &prov.to_string(),
                &m.tags,
                Some(STATE_STALE),
            )
            .await?;
            report.expired.push(ExpiredTemporaryDecision {
                memory_id: m.id,
                title: m.title,
                until_release: policy.until_release,
                landed_release: landed_release.trim().to_string(),
            });
        }
        Ok(report)
    }

    /// Rehearse recall locally against `ws` using the production read-only
    /// retrieval path (`search_inner` with writes disabled: zero access bumps,
    /// zero quarantine mutations) and workspace-confined freshness verification
    /// (OT-07.19 + OT-07.20).
    pub async fn rehearse_recall(
        &self,
        ws: &str,
        mut req: RecallRehearsalReq,
    ) -> Result<RecallRehearsalResult> {
        // Confine `cwd` strictly to this workspace's registered root_path so a
        // caller cannot probe arbitrary host directories for freshness checks.
        let ws_root = self.workspace_root_path(ws).await;
        if let Some(requested_cwd) = req.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let Some(ref root) = ws_root else {
                return Err(Error::Forbidden(
                    "rehearsal cwd cannot be verified without a workspace root".into(),
                ));
            };
            let canon_root = std::fs::canonicalize(root)
                .map_err(|e| Error::Invalid(format!("workspace root does not resolve: {e}")))?;
            let canon_cwd = std::fs::canonicalize(requested_cwd)
                .map_err(|e| Error::Invalid(format!("rehearsal cwd does not resolve: {e}")))?;
            if !canon_cwd.starts_with(&canon_root) {
                return Err(Error::Forbidden(
                    "rehearsal cwd must be inside the workspace root".into(),
                ));
            }
            req.cwd = Some(canon_cwd.to_string_lossy().into_owned());
        } else if let Some(ref root) = ws_root {
            if root.is_dir() {
                req.cwd = Some(root.to_string_lossy().into_owned());
            }
        }

        let sql_viewer = match req
            .viewer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(v) => Some(v.to_string()),
            None => Some(String::new()), // fail-closed: shared only
        };
        let token_budget = if req.token_budget == 0 {
            1_500
        } else {
            req.token_budget
        };
        let k = if req.k == 0 { 10 } else { req.k.min(100) };

        // Execute the exact production retrieval path with all writes disabled.
        let prod_hits = self
            .search_inner(
                ws,
                crate::types::MemoryQuery {
                    text: (!req.prompt.trim().is_empty()).then(|| req.prompt.clone()),
                    k: (k * 4).clamp(20, 200),
                    include_inactive: req.include_stale,
                    language: req.language.clone(),
                    repository: req.repository.clone(),
                    include_scratch: false,
                    viewer: sql_viewer.clone(),
                    ..Default::default()
                },
                false,
                false,
            )
            .await?;

        let all_rows = self
            .list(
                ws,
                ListFilter {
                    include_inactive: true,
                    limit: 500,
                    viewer: sql_viewer,
                    ..Default::default()
                },
            )
            .await?;

        let extracted_terms = tokenize_search_terms(&req.prompt);
        let cwd_path = req
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Path::new);

        let mut selected = Vec::new();
        let mut skipped = Vec::new();
        let mut prod_ids: HashSet<String> = HashSet::new();
        let mut total_tokens_used = 0usize;
        let mut preview_lines = Vec::new();

        for hit in prod_hits {
            let m = hit.memory;
            prod_ids.insert(m.id.clone());
            let explanation = explain_recall_match(&req.prompt, &m);
            let tokens = est_tokens(&m.title) + est_tokens(&m.body) + 8;
            let canonical = is_canonical_decision(&m);
            let mut stale = m.state.eq_ignore_ascii_case(STATE_STALE);
            let mut excluded_reason: Option<String> = None;

            if !m.active || m.forgotten_at.is_some() {
                excluded_reason = Some("memory is inactive or forgotten".to_string());
            } else if is_excluded_from_injection(&m) {
                excluded_reason = Some("private scratch note excluded from injection".to_string());
            } else if m.state.eq_ignore_ascii_case(STATE_QUARANTINED) {
                stale = true;
                excluded_reason = Some("quarantined pending review".to_string());
            } else if m.state.eq_ignore_ascii_case(STATE_CONTRADICTED) {
                stale = true;
                excluded_reason = Some("contradicted/superseded by newer decision".to_string());
            } else if is_unapproved_or_rejected_correction(&m) {
                excluded_reason =
                    Some("transcript correction proposal not yet accepted or rejected".to_string());
            } else if is_expired_temporary_decision(&m) {
                stale = true;
                excluded_reason = Some("temporary decision already expired on release".to_string());
            } else if stale && !req.include_stale {
                excluded_reason = Some("marked stale".to_string());
            } else if let Some(policy) = extract_temporary_policy(&m) {
                if req
                    .landed_releases
                    .iter()
                    .any(|r| release_has_landed(r, &policy.until_release))
                {
                    stale = true;
                    excluded_reason = Some(format!(
                        "temporary decision expired after release `{}` landed",
                        policy.until_release
                    ));
                }
            }

            if excluded_reason.is_none() {
                if let Some(root) = cwd_path {
                    let verdict = freshness::verify_memory_freshness(&m, root);
                    if !verdict.is_fresh() {
                        stale = true;
                        let detail = verdict
                            .reasons()
                            .iter()
                            .map(|r| r.detail.as_str())
                            .collect::<Vec<_>>()
                            .join("; ");
                        excluded_reason = Some(format!("stale code reference: {detail}"));
                    }
                }
            }

            let mut item = RehearsedMemoryHit {
                memory_id: m.id.clone(),
                workspace_id: m.workspace_id.clone(),
                title: m.title.clone(),
                kind: m.kind.clone(),
                score: hit.score,
                estimated_tokens: tokens,
                included_in_budget: false,
                excluded_reason: excluded_reason.clone(),
                stale,
                canonical,
                explanation,
            };

            if excluded_reason.is_some() {
                skipped.push(item);
                continue;
            }
            if selected.len() >= k {
                item.excluded_reason = Some(format!("exceeded top-k limit ({k})"));
                skipped.push(item);
                continue;
            }
            if total_tokens_used + item.estimated_tokens > token_budget {
                item.excluded_reason = Some(format!(
                    "exceeded rehearsal token budget ({token_budget} tokens)"
                ));
                skipped.push(item);
                continue;
            }
            total_tokens_used += item.estimated_tokens;
            item.included_in_budget = true;
            preview_lines.push(format!(
                "- [{}] **{}** ({})",
                if item.canonical {
                    format!("{} · canonical", item.kind)
                } else {
                    item.kind.clone()
                },
                item.title,
                item.explanation.summary
            ));
            selected.push(item);
        }

        // Report every visible workspace row not selected by production search
        // with its exact exclusion reason so the user understands why it missed.
        for m in all_rows {
            if prod_ids.contains(&m.id) {
                continue;
            }
            let explanation = explain_recall_match(&req.prompt, &m);
            let tokens = est_tokens(&m.title) + est_tokens(&m.body) + 8;
            let canonical = is_canonical_decision(&m);
            let mut stale = m.state.eq_ignore_ascii_case(STATE_STALE);
            let reason = if !m.active || m.forgotten_at.is_some() {
                "memory is inactive or forgotten".to_string()
            } else if is_excluded_from_injection(&m) {
                "private scratch note excluded from injection".to_string()
            } else if m.state.eq_ignore_ascii_case(STATE_QUARANTINED) {
                stale = true;
                "quarantined pending review".to_string()
            } else if m.state.eq_ignore_ascii_case(STATE_CONTRADICTED) {
                stale = true;
                "contradicted/superseded by newer decision".to_string()
            } else if is_unapproved_or_rejected_correction(&m) {
                "transcript correction proposal not yet accepted or rejected".to_string()
            } else if is_expired_temporary_decision(&m) {
                stale = true;
                "temporary decision already expired on release".to_string()
            } else if stale && !req.include_stale {
                "marked stale".to_string()
            } else if !matches_language_and_repository(
                &m,
                req.language.as_deref(),
                req.repository.as_deref(),
            ) {
                "filtered out by language/repository constraint".to_string()
            } else if let Some(root) = cwd_path {
                let verdict = freshness::verify_memory_freshness(&m, root);
                if !verdict.is_fresh() {
                    stale = true;
                    let detail = verdict
                        .reasons()
                        .iter()
                        .map(|r| r.detail.as_str())
                        .collect::<Vec<_>>()
                        .join("; ");
                    format!("stale code reference: {detail}")
                } else if explanation
                    .boost_factors
                    .iter()
                    .any(|b| b.starts_with("tag_only_unindexed:"))
                {
                    "term appears only in tags; production search indexes title and body only"
                        .to_string()
                } else {
                    "not matched by keyword retrieval (title/body)".to_string()
                }
            } else if explanation
                .boost_factors
                .iter()
                .any(|b| b.starts_with("tag_only_unindexed:"))
            {
                "term appears only in tags; production search indexes title and body only"
                    .to_string()
            } else {
                "not matched by keyword retrieval (title/body)".to_string()
            };
            skipped.push(RehearsedMemoryHit {
                memory_id: m.id,
                workspace_id: m.workspace_id,
                title: m.title,
                kind: m.kind,
                score: 0.0,
                estimated_tokens: tokens,
                included_in_budget: false,
                excluded_reason: Some(reason),
                stale,
                canonical,
                explanation,
            });
        }

        let rendered_preview_md = if preview_lines.is_empty() {
            String::new()
        } else {
            format!(
                "## Rehearsed Workspace Memory\n\n{}",
                preview_lines.join("\n")
            )
        };

        Ok(RecallRehearsalResult {
            workspace_id: ws.to_string(),
            prompt: req.prompt,
            extracted_terms,
            selected,
            skipped,
            total_tokens_used,
            token_budget,
            rendered_preview_md,
        })
    }

    /// Allow a reviewer to propose a memory correction grounded in a specific
    /// transcript excerpt (OT-07.23). Checks target visibility and preserves
    /// private visibility so a correction to a private note NEVER widens its
    /// visibility or leaks its content to other editors.
    pub async fn propose_correction_from_transcript(
        &self,
        ws: &str,
        reviewer_id: &str,
        req: TranscriptCorrectionReq,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "transcript corrections must run on the memory host".into(),
            ));
        }
        if req.proposed_body.trim().is_empty() || req.transcript_ref.quote.trim().is_empty() {
            return Err(Error::Invalid(
                "transcript correction requires both proposed_body and transcript quote".into(),
            ));
        }
        // OT-07.23: Enforce viewer visibility on the target memory AND inherit
        // its visibility so correcting a private decision stays strictly private.
        let visibility = if let Some(target_id) = req.target_memory_id.as_deref() {
            let target = self.get_visible(ws, target_id, Some(reviewer_id)).await?;
            target.visibility
        } else {
            "shared".to_string()
        };
        let mut tags = req.tags;
        if !tags
            .iter()
            .any(|t| t.eq_ignore_ascii_case("transcript-correction"))
        {
            tags.push("transcript-correction".to_string());
        }
        let mut dedup: BTreeSet<String> = BTreeSet::new();
        let clean_tags: Vec<String> = tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && dedup.insert(t.to_ascii_lowercase()))
            .collect();
        let source_ref = format!(
            "session:{}#turn-{}",
            req.transcript_ref.session_id.trim(),
            req.transcript_ref.turn_index
        );
        let refs = vec![MemoryRef {
            kind: "transcript".to_string(),
            reference: source_ref.clone(),
            url: None,
            label: Some(format!("Turn {}", req.transcript_ref.turn_index)),
        }];
        let now = now_rfc3339();
        let proposal = TranscriptCorrectionProposal {
            proposal_id: new_id(),
            workspace_id: ws.to_string(),
            target_memory_id: req.target_memory_id,
            reviewer_id: reviewer_id.to_string(),
            rationale: req.rationale.trim().to_string(),
            transcript_ref: req.transcript_ref,
            status: CorrectionStatus::Pending,
            proposed_at: now.clone(),
            reviewed_by: None,
            reviewed_at: None,
        };
        let prov_str = serde_json::json!({
            "transcript_correction": proposal,
        })
        .to_string();
        let tags_json = serde_json::to_string(&clean_tags)
            .map_err(|e| Error::Internal(format!("curate tags json: {e}")))?;
        let refs_json = serde_json::to_string(&refs)
            .map_err(|e| Error::Internal(format!("curate refs json: {e}")))?;
        let hash = otto_state::MemoriesRepo::content_hash(&req.proposed_body);
        let id = new_id();

        // OT-07.23: Insert the proposal row AND its `suggested` state + pending
        // `transcript_correction` metadata inside ONE atomic SQLite transaction
        // so no failed write or Vault export can ever leave an unreviewed
        // correction committed as `accepted` / recallable.
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(|e| Error::Internal(format!("memory.propose_correction begin: {e}")))?;
        let existing_dup: Option<String> = sqlx::query_scalar(
            "SELECT id FROM memories \
             WHERE workspace_id = ? AND collection = 'product' AND scope = 'workspace' \
               AND story_id IS NULL AND content_hash = ? AND active = 1 \
               AND forgotten_at IS NULL \
             LIMIT 1",
        )
        .bind(ws)
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Internal(format!("memory.propose_correction dedup: {e}")))?;
        if existing_dup.is_some() {
            return Err(Error::Conflict(
                "a live memory with this exact proposed wording already exists".into(),
            ));
        }
        sqlx::query(
            "INSERT INTO memories (\
                id, workspace_id, collection, record_type, scope, story_id, kind, title, body, \
                entities_json, tags_json, source_kind, source_ref, refs_json, confidence, salience, \
                visibility, content_hash, active, version, created_by, created_at, updated_at, \
                access_count, state, provenance_json\
             ) VALUES (\
                ?, ?, 'product', 'item', 'workspace', NULL, ?, ?, ?, \
                '[]', ?, ?, ?, ?, 0.9, 0.9, \
                ?, ?, 1, 1, ?, ?, ?, \
                0, ?, ?\
             )",
        )
        .bind(&id)
        .bind(ws)
        .bind(&req.kind)
        .bind(&req.proposed_title)
        .bind(&req.proposed_body)
        .bind(&tags_json)
        .bind(source::TRANSCRIPT)
        .bind(&source_ref)
        .bind(&refs_json)
        .bind(&visibility)
        .bind(&hash)
        .bind(reviewer_id)
        .bind(&now)
        .bind(&now)
        .bind(STATE_SUGGESTED)
        .bind(&prov_str)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Internal(format!("memory.propose_correction insert: {e}")))?;
        tx.commit()
            .await
            .map_err(|e| Error::Internal(format!("memory.propose_correction commit: {e}")))?;
        self.repo().get(ws, &id).await
    }

    /// Accept a transcript-derived correction proposal (OT-07.23). Enforces
    /// viewer visibility on both proposal and target, refuses any visibility
    /// widening from private target to shared proposal, and applies both the
    /// target supersession and proposal acceptance inside a single atomic
    /// SQLite transaction.
    pub async fn accept_transcript_correction(
        &self,
        ws: &str,
        proposal_memory_id: &str,
        approver_id: &str,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "accepting transcript corrections must run on the memory host".into(),
            ));
        }
        let existing = self
            .get_visible(ws, proposal_memory_id, Some(approver_id))
            .await?;
        let mut proposal = extract_transcript_correction(&existing).ok_or_else(|| {
            Error::Invalid("memory is not a transcript correction proposal".into())
        })?;
        if proposal.status != CorrectionStatus::Pending {
            return Err(Error::Conflict(
                "transcript correction proposal has already been reviewed".into(),
            ));
        }
        let now = now_rfc3339();
        proposal.status = CorrectionStatus::Accepted;
        proposal.reviewed_by = Some(approver_id.to_string());
        proposal.reviewed_at = Some(now.clone());

        let mut prov = parse_provenance_obj(&existing);
        let mut supersede_target_id: Option<String> = None;
        if let Some(target_id) = proposal.target_memory_id.clone() {
            // Check target visibility strictly for approver_id!
            let old_mem = self.get_visible(ws, &target_id, Some(approver_id)).await?;
            // Never copy private decision content/history into a shared row.
            if old_mem.visibility != "shared" && existing.visibility == "shared" {
                return Err(Error::Forbidden(
                    "cannot accept a shared correction targeting a private memory".into(),
                ));
            }
            let mut history = extract_decision_history(&old_mem);
            history.push(DecisionHistoryEntry {
                memory_id: old_mem.id.clone(),
                title: old_mem.title.clone(),
                body: old_mem.body.clone(),
                version: old_mem.version,
                state: old_mem.state.clone(),
                created_by: old_mem.created_by.clone(),
                created_at: old_mem.created_at.clone(),
                updated_at: old_mem.updated_at.clone(),
                source_ref: old_mem.source_ref.clone(),
                canonical: is_canonical_decision(&old_mem),
                temporary_until_release: extract_temporary_policy(&old_mem)
                    .map(|p| p.until_release),
            });
            if let Some(obj) = prov.as_object_mut() {
                obj.insert(
                    "decision_history".to_string(),
                    serde_json::to_value(&history).unwrap_or(serde_json::Value::Null),
                );
            }
            supersede_target_id = Some(target_id);
        }
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "transcript_correction".to_string(),
                serde_json::to_value(&proposal).unwrap_or(serde_json::Value::Null),
            );
        }

        let mut dedup: BTreeSet<String> = BTreeSet::new();
        let clean_tags: Vec<String> = existing
            .tags
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && dedup.insert(t.to_ascii_lowercase()))
            .collect();
        let tags_json = serde_json::to_string(&clean_tags)
            .map_err(|e| Error::Internal(format!("curate tags json: {e}")))?;
        let prov_str = prov.to_string();

        // Atomic SQLite transaction updating target (stale) + proposal (accepted).
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(|e| Error::Internal(format!("memory.correction begin: {e}")))?;
        if let Some(target_id) = supersede_target_id {
            sqlx::query(
                "UPDATE memories SET state = ?, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE workspace_id = ? AND id = ?",
            )
            .bind(STATE_STALE)
            .bind(ws)
            .bind(&target_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Internal(format!("memory.correction supersede: {e}")))?;
        }
        sqlx::query(
            "UPDATE memories SET state = ?, provenance_json = ?, tags_json = ?, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE workspace_id = ? AND id = ?",
        )
        .bind(STATE_ACCEPTED)
        .bind(&prov_str)
        .bind(&tags_json)
        .bind(ws)
        .bind(proposal_memory_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Internal(format!("memory.correction accept: {e}")))?;
        tx.commit()
            .await
            .map_err(|e| Error::Internal(format!("memory.correction commit: {e}")))?;
        let accepted = self.repo().get(ws, proposal_memory_id).await?;
        if self.fts_ready().await {
            let _ = self
                .repo()
                .fts_index(&accepted.id, ws, &accepted.title, &accepted.body)
                .await;
        }
        Ok(accepted)
    }

    /// Reject a transcript-derived correction proposal without touching any
    /// target memory. Enforces viewer visibility on the proposal.
    pub async fn reject_transcript_correction(
        &self,
        ws: &str,
        proposal_memory_id: &str,
        reviewer_id: &str,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "rejecting transcript corrections must run on the memory host".into(),
            ));
        }
        let existing = self
            .get_visible(ws, proposal_memory_id, Some(reviewer_id))
            .await?;
        let mut proposal = extract_transcript_correction(&existing).ok_or_else(|| {
            Error::Invalid("memory is not a transcript correction proposal".into())
        })?;
        proposal.status = CorrectionStatus::Rejected;
        proposal.reviewed_by = Some(reviewer_id.to_string());
        proposal.reviewed_at = Some(now_rfc3339());
        let mut prov = parse_provenance_obj(&existing);
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "transcript_correction".to_string(),
                serde_json::to_value(&proposal).unwrap_or(serde_json::Value::Null),
            );
        }
        self.write_provenance_and_tags(
            ws,
            proposal_memory_id,
            &prov.to_string(),
            &existing.tags,
            Some(STATE_CONTRADICTED),
        )
        .await
    }

    /// Internal helper updating `provenance_json`, `tags_json`, `refs_json`,
    /// and optionally `state` atomically on a workspace memory row.
    async fn write_provenance_tags_and_refs(
        &self,
        ws: &str,
        id: &str,
        prov_str: &str,
        tags: &[String],
        refs: &[MemoryRef],
        state: Option<&str>,
    ) -> Result<Memory> {
        let mut dedup: BTreeSet<String> = BTreeSet::new();
        let clean_tags: Vec<String> = tags
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && dedup.insert(t.to_ascii_lowercase()))
            .collect();
        let tags_json = serde_json::to_string(&clean_tags)
            .map_err(|e| Error::Internal(format!("curate tags json: {e}")))?;
        let refs_json = serde_json::to_string(refs)
            .map_err(|e| Error::Internal(format!("curate refs json: {e}")))?;

        if let Some(st) = state {
            sqlx::query(
                "UPDATE memories SET state = ?, provenance_json = ?, tags_json = ?, refs_json = ?, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE workspace_id = ? AND id = ?",
            )
            .bind(st)
            .bind(prov_str)
            .bind(&tags_json)
            .bind(&refs_json)
            .bind(ws)
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(|e| Error::Internal(format!("memory.curate update: {e}")))?;
        } else {
            sqlx::query(
                "UPDATE memories SET provenance_json = ?, tags_json = ?, refs_json = ?, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE workspace_id = ? AND id = ?",
            )
            .bind(prov_str)
            .bind(&tags_json)
            .bind(&refs_json)
            .bind(ws)
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(|e| Error::Internal(format!("memory.curate update: {e}")))?;
        }
        self.repo().get(ws, id).await
    }

    /// Internal helper updating `provenance_json`, `tags_json`, and optionally
    /// `state` atomically on a workspace memory row.
    async fn write_provenance_and_tags(
        &self,
        ws: &str,
        id: &str,
        prov_str: &str,
        tags: &[String],
        state: Option<&str>,
    ) -> Result<Memory> {
        let mut dedup: BTreeSet<String> = BTreeSet::new();
        let clean_tags: Vec<String> = tags
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && dedup.insert(t.to_ascii_lowercase()))
            .collect();
        let tags_json = serde_json::to_string(&clean_tags)
            .map_err(|e| Error::Internal(format!("curate tags json: {e}")))?;

        if let Some(st) = state {
            sqlx::query(
                "UPDATE memories SET state = ?, provenance_json = ?, tags_json = ?, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE workspace_id = ? AND id = ?",
            )
            .bind(st)
            .bind(prov_str)
            .bind(&tags_json)
            .bind(ws)
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(|e| Error::Internal(format!("memory.curate update: {e}")))?;
        } else {
            sqlx::query(
                "UPDATE memories SET provenance_json = ?, tags_json = ?, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE workspace_id = ? AND id = ?",
            )
            .bind(prov_str)
            .bind(&tags_json)
            .bind(ws)
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(|e| Error::Internal(format!("memory.curate update: {e}")))?;
        }
        self.repo().get(ws, id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governance::MergeReq;
    use crate::types::MemoryQuery;

    fn sample_new(title: &str, body: &str, visibility: &str, tags: Vec<&str>) -> NewMemory {
        NewMemory {
            collection: "product".into(),
            record_type: "item".into(),
            scope: Scope::Workspace,
            story_id: None,
            kind: kind::DECISION.into(),
            title: title.into(),
            body: body.into(),
            entities: vec![],
            tags: tags.into_iter().map(str::to_string).collect(),
            source_kind: source::MANUAL.into(),
            source_ref: None,
            refs: vec![],
            confidence: Some(0.9),
            salience: Some(0.9),
            visibility: visibility.into(),
        }
    }

    #[tokio::test]
    async fn ot_07_07_team_nominates_and_endorses_canonical_shared_decisions() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let shared = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "SQLite WAL mandatory",
                    "Always run SQLite in WAL mode with busy_timeout=5000.",
                    "shared",
                    vec!["db"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        let priv_note = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Personal idea",
                    "Private draft note.",
                    "private",
                    vec![],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        // Private notes cannot be nominated as canonical team decisions.
        assert!(svc
            .nominate_canonical(
                &ws,
                &priv_note.id,
                "alice",
                NominateCanonicalReq {
                    rationale: "Draft".into(),
                    required_endorsements: 2,
                },
            )
            .await
            .is_err());

        let nominated = svc
            .nominate_canonical(
                &ws,
                &shared.id,
                "alice",
                NominateCanonicalReq {
                    rationale: "Prevents database lock contention across concurrent workers".into(),
                    required_endorsements: 2,
                },
            )
            .await
            .unwrap();
        assert!(!is_canonical_decision(&nominated));
        assert_eq!(
            extract_canonical_nomination(&nominated).unwrap().status,
            CanonicalStatus::Nominated
        );

        let promoted = svc.endorse_canonical(&ws, &shared.id, "bob").await.unwrap();
        assert!(is_canonical_decision(&promoted));
        assert_eq!(
            extract_canonical_nomination(&promoted).unwrap().status,
            CanonicalStatus::Canonical
        );
        let canonicals = svc.list_canonical_decisions(&ws).await.unwrap();
        assert_eq!(canonicals.len(), 1);
        assert_eq!(canonicals[0].id, shared.id);
    }

    #[tokio::test]
    async fn ot_07_08_records_source_task_behind_proposed_memory() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let proposed = svc
            .propose_memory_from_task(
                &ws,
                "alice",
                ProposeTaskMemoryReq {
                    memory: sample_new(
                        "Retry idempotency key",
                        "Always send Idempotency-Key header on POST /payouts.",
                        "shared",
                        vec!["payments"],
                    ),
                    task_id: "PAY-412".into(),
                    task_title: "Prevent duplicate payout retries".into(),
                    session_id: Some("sess-99".into()),
                    task_url: Some("https://jira.example/browse/PAY-412".into()),
                },
            )
            .await
            .unwrap();

        assert_eq!(proposed.state, STATE_SUGGESTED);
        let prov = extract_source_task(&proposed).expect("source task recorded");
        assert_eq!(prov.task_id, "PAY-412");
        assert_eq!(prov.task_title, "Prevent duplicate payout retries");
        assert_eq!(prov.session_id.as_deref(), Some("sess-99"));
        assert_eq!(prov.workspace_id, ws);
    }

    #[tokio::test]
    async fn ot_07_11_private_scratch_note_is_excluded_from_recall_and_injection() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let scratch = svc
            .save_private_scratch(
                &ws,
                "alice",
                PrivateScratchReq {
                    title: "Temporary billing hypothesis".into(),
                    body: "Billing webhook secret rotation brainstorm for Friday.".into(),
                    tags: vec!["billing".into()],
                },
            )
            .await
            .unwrap();
        assert!(is_excluded_from_injection(&scratch));

        // Default search for alice must NOT return the scratch note.
        let default_hits = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("billing webhook".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(default_hits.iter().all(|h| h.memory.id != scratch.id));

        // Explicit scratch listing returns it only to its owner.
        assert_eq!(
            svc.list_private_scratch(&ws, "alice").await.unwrap().len(),
            1
        );
        assert!(svc
            .list_private_scratch(&ws, "bob")
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn ot_07_12_filters_recalled_examples_by_language_and_repository() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        svc.save(
            &ws,
            "alice",
            vec![
                sample_new(
                    "Config loader pattern",
                    "Load `src/config.ts` with typed schema validation in project-alpha.",
                    "shared",
                    vec!["lang:rust", "repo:project-alpha"],
                ),
                sample_new(
                    "Config loader pattern TS",
                    "Load `src/config.ts` with zod schema validation in project-beta.",
                    "shared",
                    vec!["lang:typescript", "repo:project-beta"],
                ),
            ],
        )
        .await
        .unwrap();

        let ts_beta = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("config loader".into()),
                    language: Some("ts".into()),
                    repository: Some("project-beta".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(ts_beta.len(), 1);
        assert!(ts_beta[0].memory.title.contains("TS"));
    }

    #[tokio::test]
    async fn ot_07_14_marks_temporary_decision_and_expires_when_release_lands() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let dec = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Fallback to v1 pricing endpoint",
                    "Keep calling /v1/pricing until v2.4.0 release lands.",
                    "shared",
                    vec!["pricing"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        let marked = svc
            .mark_decision_temporary(
                &ws,
                &dec.id,
                "alice",
                MarkTemporaryReq {
                    until_release: "v2.4.0".into(),
                    reason: Some("v2 pricing migration completes in 2.4.0".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            extract_temporary_policy(&marked).unwrap().status,
            TemporaryDecisionStatus::Active
        );

        // Release v2.3.5 has NOT reached v2.4.0 yet.
        let r1 = svc
            .expire_decisions_for_release(&ws, "v2.3.5")
            .await
            .unwrap();
        assert!(r1.expired.is_empty());

        // Release v2.4.0 lands -> temporary decision becomes stale.
        let r2 = svc
            .expire_decisions_for_release(&ws, "v2.4.0")
            .await
            .unwrap();
        assert_eq!(r2.expired.len(), 1);
        let reloaded = svc.get(&ws, &dec.id).await.unwrap();
        assert_eq!(reloaded.state, STATE_STALE);
        assert_eq!(
            extract_temporary_policy(&reloaded).unwrap().status,
            TemporaryDecisionStatus::ExpiredOnRelease
        );
    }

    #[tokio::test]
    async fn ot_07_19_and_20_rehearses_recall_locally_without_writes_and_explains_terms() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let saved = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Payout idempotency lock",
                    "Acquire Redis lock before settlement dispatch to avoid double payouts.",
                    "shared",
                    vec!["settlement", "redis", "lang:rust", "repo:payments"],
                )],
            )
            .await
            .unwrap()
            .remove(0);
        let before_access = saved.access_count;

        let rehearsal = svc
            .rehearse_recall(
                &ws,
                RecallRehearsalReq {
                    prompt: "How should we prevent double payouts during settlement dispatch?"
                        .into(),
                    viewer: Some("alice".into()),
                    language: Some("rust".into()),
                    repository: Some("payments".into()),
                    token_budget: 500,
                    k: 5,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert_eq!(rehearsal.selected.len(), 1);
        let hit = &rehearsal.selected[0];
        assert_eq!(hit.memory_id, saved.id);
        assert!(hit
            .explanation
            .matched_terms
            .iter()
            .any(|t| t.term == "settlement"));
        assert!(hit
            .explanation
            .matched_terms
            .iter()
            .any(|t| t.term == "payouts"));
        assert!(hit.explanation.coverage_ratio > 0.0);

        // Rehearsal MUST NOT mutate access_count.
        let after = svc.get(&ws, &saved.id).await.unwrap();
        assert_eq!(after.access_count, before_access);
    }

    #[tokio::test]
    async fn ot_07_22_merge_keeps_chained_decision_history() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let rows = svc
            .save(
                &ws,
                "alice",
                vec![
                    sample_new(
                        "Retry policy v1",
                        "Use 3 retries with exponential backoff.",
                        "shared",
                        vec!["retries"],
                    ),
                    sample_new(
                        "Retry policy v2",
                        "Add jitter to 3 retries with exponential backoff.",
                        "shared",
                        vec!["retries", "jitter"],
                    ),
                ],
            )
            .await
            .unwrap();

        let merged = svc
            .merge(
                &ws,
                "bob",
                MergeReq {
                    ids: vec![rows[0].id.clone(), rows[1].id.clone()],
                    title: "Unified retry policy".into(),
                    body: "Use 3 retries with exponential backoff and full jitter.".into(),
                },
            )
            .await
            .unwrap();

        let hist = extract_decision_history(&merged);
        assert_eq!(hist.len(), 2);
        assert!(hist.iter().any(|h| h.memory_id == rows[0].id));
        assert!(hist.iter().any(|h| h.memory_id == rows[1].id));
    }

    #[tokio::test]
    async fn ot_07_23_reviewer_proposes_and_accepts_transcript_correction() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let old_dec = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Default timeout",
                    "Use 30s timeout for checkout requests.",
                    "shared",
                    vec!["checkout"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        let proposal = svc
            .propose_correction_from_transcript(
                &ws,
                "reviewer-carol",
                TranscriptCorrectionReq {
                    target_memory_id: Some(old_dec.id.clone()),
                    proposed_title: "Default checkout timeout is 10s".into(),
                    proposed_body: "Checkout requests must fail fast at 10s, not 30s.".into(),
                    rationale: "Production incident review confirmed 30s caused pool exhaustion."
                        .into(),
                    transcript_ref: TranscriptExcerptRef {
                        session_id: "sess-postmortem-7".into(),
                        turn_index: 14,
                        message_id: Some("msg-14".into()),
                        speaker: "alice".into(),
                        quote: "Let's standardize on a 10s hard timeout for checkout.".into(),
                    },
                    kind: kind::DECISION.into(),
                    tags: vec!["checkout".into()],
                },
            )
            .await
            .unwrap();

        assert_eq!(proposal.state, STATE_SUGGESTED);
        let tc = extract_transcript_correction(&proposal).expect("transcript provenance");
        assert_eq!(tc.status, CorrectionStatus::Pending);
        assert_eq!(tc.transcript_ref.session_id, "sess-postmortem-7");
        assert_eq!(tc.transcript_ref.turn_index, 14);

        let accepted = svc
            .accept_transcript_correction(&ws, &proposal.id, "owner-dave")
            .await
            .unwrap();
        assert_eq!(accepted.state, STATE_ACCEPTED);
        assert_eq!(
            extract_transcript_correction(&accepted).unwrap().status,
            CorrectionStatus::Accepted
        );
        // Superseded decision is marked stale and preserved in decision_history.
        let reloaded_old = svc.get(&ws, &old_dec.id).await.unwrap();
        assert_eq!(reloaded_old.state, STATE_STALE);
        assert!(extract_decision_history(&accepted)
            .iter()
            .any(|h| h.memory_id == old_dec.id));
    }

    #[tokio::test]
    async fn ot_07_07_private_merge_omits_canonical_and_blocks_other_editor_endorsement() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let shared = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Shared WAL rule",
                    "Always run SQLite in WAL mode.",
                    "shared",
                    vec!["db"],
                )],
            )
            .await
            .unwrap()
            .remove(0);
        svc.nominate_canonical(
            &ws,
            &shared.id,
            "alice",
            NominateCanonicalReq {
                rationale: "Core rule".into(),
                required_endorsements: 1,
            },
        )
        .await
        .unwrap();

        let priv_note = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Alice private detail",
                    "Personal benchmark notes for WAL.",
                    "private",
                    vec![],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        let merged = svc
            .merge(
                &ws,
                "alice",
                MergeReq {
                    ids: vec![shared.id.clone(), priv_note.id.clone()],
                    title: "Merged WAL notes".into(),
                    body: "SQLite WAL mode + personal benchmark notes.".into(),
                },
            )
            .await
            .unwrap();

        assert_eq!(merged.visibility, "private");
        assert!(extract_canonical_nomination(&merged).is_none());
        assert!(!is_canonical_decision(&merged));
        assert!(!merged
            .tags
            .iter()
            .any(|t| t.eq_ignore_ascii_case("canonical")));

        // Another editor MUST NOT receive the private merged record or endorse it.
        let bob_err = svc.endorse_canonical(&ws, &merged.id, "bob").await;
        assert!(matches!(bob_err, Err(Error::NotFound(_))));
        // Even the owner cannot endorse a private merged record.
        let alice_err = svc.endorse_canonical(&ws, &merged.id, "alice").await;
        assert!(matches!(alice_err, Err(Error::Invalid(_))));
    }

    #[tokio::test]
    async fn ot_07_08_duplicate_task_proposal_preserves_all_task_links_and_accepted_state() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let first = svc
            .propose_memory_from_task(
                &ws,
                "alice",
                ProposeTaskMemoryReq {
                    memory: sample_new(
                        "Idempotent webhook handling",
                        "Always verify Stripe signature before processing webhook payloads.",
                        "shared",
                        vec!["webhooks"],
                    ),
                    task_id: "TASK-A".into(),
                    task_title: "Harden webhook endpoint".into(),
                    session_id: Some("sess-a".into()),
                    task_url: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(first.state, STATE_SUGGESTED);
        svc.set_state(&ws, &first.id, STATE_ACCEPTED).await.unwrap();

        // Propose identical normalized body from TASK-B.
        let second = svc
            .propose_memory_from_task(
                &ws,
                "bob",
                ProposeTaskMemoryReq {
                    memory: sample_new(
                        "Idempotent webhook handling",
                        "Always verify Stripe signature before processing webhook payloads.",
                        "shared",
                        vec!["webhooks"],
                    ),
                    task_id: "TASK-B".into(),
                    task_title: "Audit billing webhooks".into(),
                    session_id: Some("sess-b".into()),
                    task_url: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(second.id, first.id);
        // Accepted state MUST NOT revert to suggested.
        assert_eq!(second.state, STATE_ACCEPTED);
        // Original primary source_task stays TASK-A, while source_tasks & refs retain BOTH.
        assert_eq!(extract_source_task(&second).unwrap().task_id, "TASK-A");
        let all_tasks = extract_source_tasks(&second);
        assert_eq!(all_tasks.len(), 2);
        assert!(all_tasks.iter().any(|t| t.task_id == "TASK-A"));
        assert!(all_tasks.iter().any(|t| t.task_id == "TASK-B"));
        assert!(second
            .refs
            .iter()
            .any(|r| r.kind == "task" && r.reference == "TASK-A"));
        assert!(second
            .refs
            .iter()
            .any(|r| r.kind == "task" && r.reference == "TASK-B"));
    }

    #[tokio::test]
    async fn ot_07_14_temporary_visibility_isolation_and_post_expiry_search_exclusion() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let alice_priv = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Alice private workaround",
                    "Private temporary workaround for billing retry.",
                    "private",
                    vec!["billing"],
                )],
            )
            .await
            .unwrap()
            .remove(0);
        let shared_tmp = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Shared v1 pricing fallback",
                    "Fallback pricing workaround until v3.0.0.",
                    "shared",
                    vec!["pricing"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        // Bob MUST NOT be able to mark Alice's private note temporary.
        let bob_mark = svc
            .mark_decision_temporary(
                &ws,
                &alice_priv.id,
                "bob",
                MarkTemporaryReq {
                    until_release: "v3.0.0".into(),
                    reason: None,
                },
            )
            .await;
        assert!(matches!(bob_mark, Err(Error::NotFound(_))));

        // Alice marks both her private note and the shared note temporary.
        svc.mark_decision_temporary(
            &ws,
            &alice_priv.id,
            "alice",
            MarkTemporaryReq {
                until_release: "v3.0.0".into(),
                reason: None,
            },
        )
        .await
        .unwrap();
        svc.mark_decision_temporary(
            &ws,
            &shared_tmp.id,
            "alice",
            MarkTemporaryReq {
                until_release: "v3.0.0".into(),
                reason: None,
            },
        )
        .await
        .unwrap();

        // Bob runs release sweep for v3.0.0: expires shared ONLY, never touches or returns Alice's private note.
        let bob_report = svc
            .expire_decisions_for_release_for_viewer(&ws, "v3.0.0", Some("bob"))
            .await
            .unwrap();
        assert_eq!(bob_report.expired.len(), 1);
        assert_eq!(bob_report.expired[0].memory_id, shared_tmp.id);
        let alice_after = svc.get(&ws, &alice_priv.id).await.unwrap();
        assert_eq!(alice_after.state, STATE_ACCEPTED);

        // Automatic search MUST exclude the expired shared workaround without needing the release list again.
        let hits = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("pricing workaround".into()),
                    viewer: Some("bob".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(hits.iter().all(|h| h.memory.id != shared_tmp.id));
    }

    #[tokio::test]
    async fn ot_07_19_and_20_rehearsal_matches_production_search_and_explains_compound_terms() {
        let dir = tempfile::tempdir().unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        // Point workspace root_path to dir so rehearsal cwd confinement can be verified.
        sqlx::query("UPDATE workspaces SET root_path = ? WHERE id = ?")
            .bind(dir.path().to_string_lossy().as_ref())
            .bind(&ws)
            .execute(&pool)
            .await
            .unwrap();
        let svc = MemoryService::with_defaults(pool);

        let tag_only = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Settlement ledger",
                    "Reconcile nightly batch entries cleanly.",
                    "shared",
                    vec!["refund"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        let timeout_note = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Gateway budget",
                    "Configure upstream timeout to 8 seconds.",
                    "shared",
                    vec!["gateway"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        // Tag-only 'refund' MUST NOT be selected by either production search or rehearsal.
        let search_refund = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("refund".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(search_refund.is_empty());

        let rehearse_refund = svc
            .rehearse_recall(
                &ws,
                RecallRehearsalReq {
                    prompt: "refund".into(),
                    viewer: Some("alice".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(rehearse_refund.selected.is_empty());
        assert!(rehearse_refund
            .skipped
            .iter()
            .any(|s| s.memory_id == tag_only.id));

        // Arbitrary cwd outside workspace root MUST be rejected.
        let bad_cwd = svc
            .rehearse_recall(
                &ws,
                RecallRehearsalReq {
                    prompt: "timeout".into(),
                    viewer: Some("alice".into()),
                    cwd: Some(other_dir.path().to_string_lossy().into_owned()),
                    ..Default::default()
                },
            )
            .await;
        assert!(matches!(bad_cwd, Err(Error::Forbidden(_))));

        // OT-07.20: Compound query 'checkout-timeout' and 'checkout_timeout' against a note
        // containing only 'timeout' MUST emit a term_match reason identifying 'timeout'.
        for q in ["checkout-timeout", "checkout_timeout"] {
            let hits = svc
                .search(
                    &ws,
                    MemoryQuery {
                        text: Some(q.into()),
                        viewer: Some("alice".into()),
                        k: 10,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].memory.id, timeout_note.id);
            assert!(hits[0]
                .reasons
                .iter()
                .any(|r| r.kind == "term_match" && r.detail.contains("'timeout'")));
        }
    }

    #[tokio::test]
    async fn ot_07_22_dedup_merge_into_existing_destination_preserves_prior_history() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let rows = svc
            .save(
                &ws,
                "alice",
                vec![
                    sample_new("Dec A", "Body A unique.", "shared", vec!["a"]),
                    sample_new("Dec B", "Body B unique.", "shared", vec!["b"]),
                    sample_new("Dec D", "Body D unique.", "shared", vec!["d"]),
                    sample_new("Dec E", "Body E unique.", "shared", vec!["e"]),
                ],
            )
            .await
            .unwrap();

        let merged_c = svc
            .merge(
                &ws,
                "alice",
                MergeReq {
                    ids: vec![rows[0].id.clone(), rows[1].id.clone()],
                    title: "Combined C".into(),
                    body: "Unified canonical retry policy for checkout.".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(extract_decision_history(&merged_c).len(), 2);

        // Second merge D+E using C's exact existing body -> deduplicates onto C,
        // and MUST preserve A and B alongside D and E!
        let merged_again = svc
            .merge(
                &ws,
                "bob",
                MergeReq {
                    ids: vec![rows[2].id.clone(), rows[3].id.clone()],
                    title: "Combined C again".into(),
                    body: "Unified canonical retry policy for checkout.".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(merged_again.id, merged_c.id);
        let reloaded = svc.get(&ws, &merged_c.id).await.unwrap();
        let hist = extract_decision_history(&reloaded);
        for id in [&rows[0].id, &rows[1].id, &rows[2].id, &rows[3].id] {
            assert!(
                hist.iter().any(|h| &h.memory_id == id),
                "expected history to preserve {id}, got: {hist:?}"
            );
        }
    }

    #[tokio::test]
    async fn ot_07_23_private_correction_visibility_and_unapproved_recall_exclusion() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let alice_priv = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Alice private API rule",
                    "Use private staging endpoint for alpha tests.",
                    "private",
                    vec![],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        // Bob MUST NOT be able to propose a correction targeting Alice's private decision.
        let bob_prop = svc
            .propose_correction_from_transcript(
                &ws,
                "bob",
                TranscriptCorrectionReq {
                    target_memory_id: Some(alice_priv.id.clone()),
                    proposed_title: "Leaked correction".into(),
                    proposed_body: "Trying to overwrite private decision.".into(),
                    rationale: "Nope".into(),
                    transcript_ref: TranscriptExcerptRef {
                        session_id: "s1".into(),
                        turn_index: 1,
                        message_id: None,
                        speaker: "bob".into(),
                        quote: "Change it".into(),
                    },
                    kind: kind::DECISION.into(),
                    tags: vec![],
                },
            )
            .await;
        assert!(matches!(bob_prop, Err(Error::NotFound(_))));

        // Alice correcting her own private decision MUST keep the proposal private.
        let alice_prop = svc
            .propose_correction_from_transcript(
                &ws,
                "alice",
                TranscriptCorrectionReq {
                    target_memory_id: Some(alice_priv.id.clone()),
                    proposed_title: "Alice private API rule canaryv2".into(),
                    proposed_body: "Use private canaryv2 endpoint for alpha tests.".into(),
                    rationale: "Updated staging URL".into(),
                    transcript_ref: TranscriptExcerptRef {
                        session_id: "s2".into(),
                        turn_index: 3,
                        message_id: None,
                        speaker: "alice".into(),
                        quote: "Switch to canaryv2".into(),
                    },
                    kind: kind::DECISION.into(),
                    tags: vec![],
                },
            )
            .await
            .unwrap();
        assert_eq!(alice_prop.visibility, "private");

        // Before acceptance, pending proposal MUST NOT appear in automatic search.
        let before_accept = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("canaryv2".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(before_accept.is_empty());

        // Bob cannot accept Alice's private proposal.
        assert!(matches!(
            svc.accept_transcript_correction(&ws, &alice_prop.id, "bob")
                .await,
            Err(Error::NotFound(_))
        ));

        // Alice accepts: proposal stays private, becomes recallable for Alice, and old target is excluded!
        let accepted = svc
            .accept_transcript_correction(&ws, &alice_prop.id, "alice")
            .await
            .unwrap();
        assert_eq!(accepted.visibility, "private");
        assert_eq!(accepted.state, STATE_ACCEPTED);

        let after_accept = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("alpha tests".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(after_accept.len(), 1);
        assert_eq!(after_accept[0].memory.id, accepted.id);
        // Bob still sees nothing.
        let bob_search = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("alpha tests".into()),
                    viewer: Some("bob".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(bob_search.is_empty());
    }

    #[tokio::test]
    async fn ot_07_03_renamed_api_auto_quarantines_on_recall_and_persists_across_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(
            src_dir.join("payments.rs"),
            "pub fn chargeCard(amount: u64) -> u64 { amount }\n",
        )
        .unwrap();

        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        sqlx::query("UPDATE workspaces SET root_path = ? WHERE id = ?")
            .bind(dir.path().to_string_lossy().as_ref())
            .bind(&ws)
            .execute(&pool)
            .await
            .unwrap();
        let svc = MemoryService::with_defaults(pool);

        let mem = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Payments chargeCard API",
                    "Always call `chargeCard()` in `src/payments.rs` for settlements.",
                    "shared",
                    vec!["payments"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        // Fresh before rename.
        let before = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("chargeCard settlements".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(before.len(), 1);

        // Rename referenced API symbol on disk.
        std::fs::write(
            src_dir.join("payments.rs"),
            "pub fn processPayment(amount: u64) -> u64 { amount }\n",
        )
        .unwrap();

        // Next automatic search detects invalidation, omits note, and persists quarantine WITHOUT manual sweep.
        let after = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("chargeCard settlements".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(after.is_empty());

        let persisted = svc.get(&ws, &mem.id).await.unwrap();
        assert_eq!(persisted.state, STATE_QUARANTINED);
        let quarantined = svc.list_quarantined(&ws, Some("alice")).await.unwrap();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(quarantined[0].id, mem.id);
    }

    #[tokio::test]
    async fn ot_07_20_explanation_matches_retrieval_tokenizer_without_dropping_use() {
        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let note = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Connection policy",
                    "Always use pooled connections.",
                    "shared",
                    vec![],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        // "use" is indexed by FTS5/LIKE retrieval and MUST NOT be dropped as a stopword!
        assert_eq!(tokenize_search_terms("use-timeout"), vec!["use", "timeout"]);
        let expl = explain_recall_match("use-timeout", &note);
        assert_eq!(expl.matched_terms.len(), 1);
        assert_eq!(expl.matched_terms[0].term, "use");
        assert_eq!(expl.unmatched_terms, vec!["timeout"]);

        let hits = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("use-timeout".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].memory.id, note.id);
        assert!(
            hits[0]
                .reasons
                .iter()
                .any(|r| r.kind == "term_match" && r.detail.contains("'use'")),
            "expected term_match for 'use' (not fallback to full query), got {:?}",
            hits[0].reasons
        );
        assert!(
            !hits[0]
                .reasons
                .iter()
                .any(|r| r.detail.contains("matched \"use-timeout\"")),
            "must not fall back to claiming the full query matched: {:?}",
            hits[0].reasons
        );
    }

    #[tokio::test]
    async fn ot_07_23_atomic_proposal_with_failing_vault_write_through_never_exposes_unreviewed_wording(
    ) {
        let dir = tempfile::tempdir().unwrap();
        // Create a regular FILE where VaultWriter expects a directory so any
        // Vault write-through attempt would fail!
        let bad_vault_path = dir.path().join("not-a-directory");
        std::fs::write(&bad_vault_path, "blocker").unwrap();

        let (pool, ws, _seed) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool).with_vault(&bad_vault_path);

        let target = svc
            .save(
                &ws,
                "alice",
                vec![sample_new(
                    "Deploy target",
                    "Deploy to staging-alpha before prod.",
                    "private",
                    vec!["deploy"],
                )],
            )
            .await
            .unwrap()
            .remove(0);

        // Shared proposal with Vault write-through enabled on a broken vault path:
        // proposal inserts atomically as `suggested` + pending metadata, NEVER `accepted`.
        let proposed = svc
            .propose_correction_from_transcript(
                &ws,
                "alice",
                TranscriptCorrectionReq {
                    target_memory_id: None,
                    proposed_title: "Unreviewed wording".into(),
                    proposed_body: "Never recall unreviewed_zxq_phrase before approval.".into(),
                    kind: kind::DECISION.into(),
                    tags: vec!["deploy".into()],
                    rationale: "Draft from transcript".into(),
                    transcript_ref: TranscriptExcerptRef {
                        session_id: "sess-1".into(),
                        turn_index: 3,
                        quote: "Let's test unreviewed_zxq_phrase".into(),
                        message_id: None,
                        speaker: "user".into(),
                    },
                },
            )
            .await
            .unwrap();
        assert_eq!(proposed.state, STATE_SUGGESTED);
        let meta =
            extract_transcript_correction(&proposed).expect("pending metadata stored atomically");
        assert_eq!(meta.status, CorrectionStatus::Pending);

        // Automatic recall MUST NOT return the unreviewed proposal!
        let before = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("unreviewed_zxq_phrase".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            before.is_empty(),
            "unreviewed correction leaked into automatic recall: {before:?}"
        );

        // Also verify a failed proposal attempt (duplicate wording / conflict)
        // leaves no accepted row and keeps automatic recall clean.
        let dup_err = svc
            .propose_correction_from_transcript(
                &ws,
                "alice",
                TranscriptCorrectionReq {
                    target_memory_id: Some(target.id.clone()),
                    proposed_title: "Duplicate".into(),
                    proposed_body: "Never recall unreviewed_zxq_phrase before approval.".into(),
                    kind: kind::DECISION.into(),
                    tags: vec![],
                    rationale: "Duplicate draft".into(),
                    transcript_ref: TranscriptExcerptRef {
                        session_id: "sess-1".into(),
                        turn_index: 4,
                        quote: "dup quote".into(),
                        message_id: None,
                        speaker: "user".into(),
                    },
                },
            )
            .await;
        assert!(dup_err.is_err());

        // Only after explicit owner acceptance does automatic recall return it!
        let accepted = svc
            .accept_transcript_correction(&ws, &proposed.id, "alice")
            .await
            .unwrap();
        assert_eq!(accepted.state, STATE_ACCEPTED);
        let after = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("unreviewed_zxq_phrase".into()),
                    viewer: Some("alice".into()),
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].memory.id, accepted.id);
    }
}
