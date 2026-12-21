//! Intent-aware workspace memory recall & compact brief formatting for
//! `CONTEXT.md` materialization (E-03).
//!
//! Filters workspace memories to active, caller-visible rows matching optional
//! scope/tag criteria, ranks them with recency + salience + intent-keyword
//! signals (matching `otto-memory`'s re-ranker), and renders a tight,
//! byte-budgeted (`<= 2 KiB` default), provenance-cited
//! `## Relevant Workspace Memory` section. Returns an empty string when no
//! memories qualify so callers produce zero change to `CONTEXT.md`.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use otto_state::memory::{ListFilter, Memory, Scope};
use otto_state::MemoriesRepo;
use serde::{Deserialize, Serialize};

/// Default hard byte cap for the rendered `## Relevant Workspace Memory` section.
pub const MAX_MEMORY_BRIEF_BYTES: usize = 2048;

/// Default recency half-life in days (mirrors `otto-memory::service`).
pub const DEFAULT_RECENCY_HALF_LIFE_DAYS: f32 = 30.0;

const BRIEF_HEADING: &str = "## Relevant Workspace Memory\n\n";
const MAX_EXCERPT_BYTES: usize = 240;
const FETCH_LIMIT: i64 = 200;

/// Filter & ranking options for assembling a workspace memory brief.
#[derive(Clone, Debug, Default)]
pub struct MemoryBriefFilter {
    /// Restrict to a specific memory scope (`Workspace`, `Story`, `Entity`).
    pub scope: Option<Scope>,
    /// Restrict to (and boost) a specific story id.
    pub story_id: Option<String>,
    /// Keep memories carrying at least one of these tags (case-insensitive).
    pub tags: Vec<String>,
    /// Optional intent keywords (repo name, branch name, or user task terms)
    /// used to boost matching memories above general workspace memories.
    pub query: Option<String>,
    /// Authenticated viewer id; hides other users' `private` memories.
    /// `None` = unscoped caller (combine with `shared_only: true` via
    /// [`MemoryBriefFilter::for_viewer`] so private memories never leak).
    pub viewer: Option<String>,
    /// When `true`, only `visibility == "shared"` memories are eligible;
    /// every user's `private` memories are excluded (fail-closed default for
    /// unscoped / background spawns).
    pub shared_only: bool,
    /// Optional workspace working directory used for live code-reference &
    /// file-hash freshness verification (OT-07.03). Memories whose referenced
    /// files or API symbols were deleted or materially changed are quarantined
    /// instead of injected into `CONTEXT.md`.
    pub cwd: Option<String>,
    /// Recency decay half-life in days (defaults to [`DEFAULT_RECENCY_HALF_LIFE_DAYS`]).
    pub recency_half_life_days: Option<f32>,
    /// Hard byte cap for the rendered section (defaults to [`MAX_MEMORY_BRIEF_BYTES`]).
    pub max_bytes: Option<usize>,
    /// Optional programming language filter for recalled examples (OT-07.12).
    pub language: Option<String>,
    /// Optional repository filter for recalled examples (OT-07.12).
    pub repository: Option<String>,
    /// Landed release versions used to expire temporary decisions (OT-07.14).
    pub landed_releases: Vec<String>,
}

impl MemoryBriefFilter {
    /// Build a viewer-scoped filter that NEVER leaks another user's private
    /// memories:
    /// - `Some(user_id)` -> shared workspace memories + `user_id`'s own private notes.
    /// - `None` (or blank) -> fail-closed `shared_only = true` (shared memories only).
    pub fn for_viewer(viewer: Option<&str>) -> Self {
        match viewer.map(str::trim).filter(|s| !s.is_empty()) {
            Some(uid) => Self {
                viewer: Some(uid.to_string()),
                shared_only: false,
                ..Default::default()
            },
            None => Self {
                viewer: None,
                shared_only: true,
                ..Default::default()
            },
        }
    }
}

/// A memory excluded from automatic brief injection because it is quarantined
/// or failed live code-reference freshness checks (OT-07.03).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedBriefItem {
    pub memory_id: String,
    pub title: String,
    pub reasons: Vec<String>,
}

/// Full result of assembling a workspace memory brief, including both the
/// rendered markdown and any memories excluded/quarantined for review.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryBriefReport {
    pub brief_md: String,
    pub included_ids: Vec<String>,
    pub quarantined: Vec<QuarantinedBriefItem>,
}

/// Best-effort loader: queries active, caller-visible memories for `workspace_id`
/// and renders them via [`format_memory_brief`]. DB errors are logged and yield
/// an empty string so memory recall never blocks context provisioning.
pub async fn load_workspace_memory_brief(
    repo: &MemoriesRepo,
    workspace_id: &str,
    filter: &MemoryBriefFilter,
) -> String {
    load_workspace_memory_brief_report(repo, workspace_id, filter)
        .await
        .brief_md
}

/// Like [`load_workspace_memory_brief`], also returning which memories were
/// included vs quarantined due to invalidated code references.
///
/// OT-07.03: Any visible memory newly invalidated by live code-reference
/// checks (deleted file, renamed API symbol, or changed hash) is persisted to
/// `state = 'quarantined'` in SQLite immediately so subsequent automatic
/// recall, story briefs, and quarantine review views stay consistent after
/// refresh without requiring a manual sweep.
pub async fn load_workspace_memory_brief_report(
    repo: &MemoriesRepo,
    workspace_id: &str,
    filter: &MemoryBriefFilter,
) -> MemoryBriefReport {
    // Fail-closed SQL visibility filter: when `shared_only` is set, pass an
    // empty viewer string so SQL returns only `visibility = 'shared'` rows.
    let sql_viewer = if filter.shared_only {
        Some(String::new())
    } else {
        filter.viewer.clone()
    };
    let list_filter = ListFilter {
        story_id: filter.story_id.clone(),
        include_inactive: false,
        limit: FETCH_LIMIT,
        viewer: sql_viewer,
        ..Default::default()
    };
    match repo.list(workspace_id, &list_filter).await {
        Ok(memories) => {
            let already_quarantined: std::collections::HashSet<&str> = memories
                .iter()
                .filter(|m| m.state.eq_ignore_ascii_case("quarantined"))
                .map(|m| m.id.as_str())
                .collect();
            let already_stale: std::collections::HashSet<&str> = memories
                .iter()
                .filter(|m| m.state.eq_ignore_ascii_case("stale"))
                .map(|m| m.id.as_str())
                .collect();
            let report = format_memory_brief_report(&memories, filter);
            // Persist live code-reference invalidations into SQLite quarantine
            // strictly for the viewer-visible rows returned above.
            for item in &report.quarantined {
                if already_quarantined.contains(item.memory_id.as_str())
                    || already_stale.contains(item.memory_id.as_str())
                {
                    continue;
                }
                let is_temp_expiry = item
                    .reasons
                    .iter()
                    .all(|r| r.starts_with("temporary decision expired"));
                let target_state = if is_temp_expiry {
                    "stale"
                } else {
                    "quarantined"
                };
                if let Err(e) = repo
                    .set_state(workspace_id, &item.memory_id, target_state)
                    .await
                {
                    tracing::warn!(
                        workspace_id = %workspace_id,
                        memory_id = %item.memory_id,
                        target_state = %target_state,
                        error = %e,
                        "persist automatic memory invalidation state failed"
                    );
                }
            }
            report
        }
        Err(e) => {
            tracing::warn!(
                workspace_id = %workspace_id,
                error = %e,
                "load workspace memories for context brief failed"
            );
            MemoryBriefReport::default()
        }
    }
}

/// Derive lightweight intent keywords from a workspace's `cwd` (repo directory
/// name + active git branch from `.git/HEAD`, pure file read) and workspace name.
pub fn intent_query_for_cwd(cwd: &str, workspace_name: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let ws = workspace_name.trim();
    if !ws.is_empty() {
        terms.push(ws.to_string());
    }
    let cwd_path = Path::new(cwd);
    if let Some(dir_name) = cwd_path.file_name().and_then(|s| s.to_str()) {
        let dir_name = dir_name.trim();
        if !dir_name.is_empty() && !dir_name.eq_ignore_ascii_case(ws) {
            terms.push(dir_name.to_string());
        }
    }
    if let Some(branch) = read_git_branch(cwd_path) {
        if !matches!(branch.as_str(), "main" | "master" | "HEAD") {
            terms.push(branch);
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

/// Filter, recency-rank, and render `memories` into a byte-budgeted
/// `## Relevant Workspace Memory` markdown section with provenance citations.
/// Returns `""` when no memories qualify (strict no-op).
pub fn format_memory_brief(memories: &[Memory], filter: &MemoryBriefFilter) -> String {
    format_memory_brief_at(memories, filter, Utc::now())
}

/// Deterministic variant of [`format_memory_brief`] with an explicit clock for tests.
pub fn format_memory_brief_at(
    memories: &[Memory],
    filter: &MemoryBriefFilter,
    now: DateTime<Utc>,
) -> String {
    format_memory_brief_report_at(memories, filter, now).brief_md
}

/// Like [`format_memory_brief`], returning both the rendered brief and the list
/// of memories excluded/quarantined due to persisted quarantine state or
/// invalidated code references.
pub fn format_memory_brief_report(
    memories: &[Memory],
    filter: &MemoryBriefFilter,
) -> MemoryBriefReport {
    format_memory_brief_report_at(memories, filter, Utc::now())
}

/// Deterministic variant of [`format_memory_brief_report`] with an explicit clock.
pub fn format_memory_brief_report_at(
    memories: &[Memory],
    filter: &MemoryBriefFilter,
    now: DateTime<Utc>,
) -> MemoryBriefReport {
    let max_bytes = filter.max_bytes.unwrap_or(MAX_MEMORY_BRIEF_BYTES);
    if memories.is_empty() || max_bytes <= BRIEF_HEADING.len() + 4 {
        return MemoryBriefReport::default();
    }

    let half_life = match filter.recency_half_life_days {
        Some(v) if v.is_finite() => v.max(0.1),
        _ => DEFAULT_RECENCY_HALF_LIFE_DAYS,
    };
    let query_terms = tokenize_query(filter.query.as_deref());
    let cwd_path = filter
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new);

    let mut quarantined: Vec<QuarantinedBriefItem> = Vec::new();
    let mut ranked: Vec<(&Memory, f32)> = Vec::new();

    for m in memories {
        if !passes_visibility_and_scope(m, filter) {
            continue;
        }
        if m.state.eq_ignore_ascii_case("quarantined") {
            quarantined.push(QuarantinedBriefItem {
                memory_id: m.id.clone(),
                title: m.title.clone(),
                reasons: extract_quarantine_reasons(m),
            });
            continue;
        }
        if m.state.eq_ignore_ascii_case("contradicted")
            || m.state.eq_ignore_ascii_case("stale")
            || m.state.eq_ignore_ascii_case("suggested")
            || is_unapproved_or_rejected_correction(m)
        {
            continue;
        }
        if is_scratch_excluded(m) {
            continue;
        }
        if let Some(expired_reason) = temporary_release_expired_reason(m, &filter.landed_releases) {
            quarantined.push(QuarantinedBriefItem {
                memory_id: m.id.clone(),
                title: m.title.clone(),
                reasons: vec![expired_reason],
            });
            continue;
        }
        if let Some(root) = cwd_path {
            let invalidations = check_code_freshness(m, root);
            if !invalidations.is_empty() {
                quarantined.push(QuarantinedBriefItem {
                    memory_id: m.id.clone(),
                    title: m.title.clone(),
                    reasons: invalidations,
                });
                continue;
            }
        }
        ranked.push((m, score_memory(m, filter, &query_terms, half_life, now)));
    }

    if ranked.is_empty() {
        return MemoryBriefReport {
            brief_md: String::new(),
            included_ids: Vec::new(),
            quarantined,
        };
    }

    ranked.sort_by(|(ma, sa), (mb, sb)| {
        sb.total_cmp(sa)
            .then_with(|| mb.updated_at.cmp(&ma.updated_at))
            .then_with(|| ma.id.cmp(&mb.id))
    });

    let mut out = String::with_capacity(max_bytes.min(MAX_MEMORY_BRIEF_BYTES));
    out.push_str(BRIEF_HEADING);
    let mut included_ids = Vec::new();
    let mut count = 0usize;

    for (m, _score) in ranked {
        let bullet = format_bullet(m);
        if bullet.is_empty() {
            continue;
        }
        let sep = if count > 0 { "\n" } else { "" };
        if out.len() + sep.len() + bullet.len() <= max_bytes {
            out.push_str(sep);
            out.push_str(&bullet);
            included_ids.push(m.id.clone());
            count += 1;
            continue;
        }
        let remaining = max_bytes.saturating_sub(out.len() + sep.len());
        if remaining >= 24 {
            let truncated = truncate_utf8_ellipsis(&bullet, remaining);
            if !truncated.is_empty() {
                out.push_str(sep);
                out.push_str(&truncated);
                included_ids.push(m.id.clone());
                count += 1;
            }
        }
        break;
    }

    MemoryBriefReport {
        brief_md: if count == 0 { String::new() } else { out },
        included_ids,
        quarantined,
    }
}

fn passes_visibility_and_scope(m: &Memory, filter: &MemoryBriefFilter) -> bool {
    if !m.active || m.forgotten_at.is_some() {
        return false;
    }
    if filter.shared_only && m.visibility != "shared" {
        return false;
    }
    if let Some(viewer) = filter.viewer.as_deref() {
        if m.visibility != "shared" && m.created_by != viewer {
            return false;
        }
    }
    if let Some(scope) = filter.scope {
        if m.scope != scope {
            return false;
        }
    }
    if let Some(sid) = filter.story_id.as_deref() {
        if m.story_id.as_deref() != Some(sid) {
            return false;
        }
    }
    if !filter.tags.is_empty() {
        let hit = filter
            .tags
            .iter()
            .any(|tag| m.tags.iter().any(|mt| mt.eq_ignore_ascii_case(tag)));
        if !hit {
            return false;
        }
    }
    if let Some(lang) = filter
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !matches_language(m, lang) {
            return false;
        }
    }
    if let Some(repo) = filter
        .repository
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !matches_repository(m, repo) {
            return false;
        }
    }
    true
}

fn is_scratch_excluded(m: &Memory) -> bool {
    if m.record_type.eq_ignore_ascii_case("scratch") || m.kind.eq_ignore_ascii_case("scratch") {
        return true;
    }
    if m.tags
        .iter()
        .any(|t| t.eq_ignore_ascii_case("no-inject") || t.eq_ignore_ascii_case("scratch-private"))
    {
        return true;
    }
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if v.get("exclude_from_injection")
                .and_then(|b| b.as_bool())
                .unwrap_or(false)
            {
                return true;
            }
        }
    }
    false
}

fn is_canonical_memory(m: &Memory) -> bool {
    if m.visibility != "shared" {
        return false;
    }
    if m.tags.iter().any(|t| t.eq_ignore_ascii_case("canonical")) {
        return true;
    }
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if v.get("canonical")
                .and_then(|c| c.get("status"))
                .and_then(|s| s.as_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("canonical"))
            {
                return true;
            }
        }
    }
    false
}

fn temporary_until_release(m: &Memory) -> Option<String> {
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(rel) = v
                .get("temporary_until_release")
                .and_then(|t| t.get("until_release"))
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(rel.to_string());
            }
        }
    }
    for tag in &m.tags {
        if let Some(rel) = tag
            .strip_prefix("until-release:")
            .or_else(|| tag.strip_prefix("temp-until:"))
        {
            let trimmed = rel.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn parse_semver_triplet(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn is_unapproved_or_rejected_correction(m: &Memory) -> bool {
    let Some(raw) = m.provenance_json.as_deref() else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
        return false;
    };
    v.get("transcript_correction")
        .and_then(|tc| tc.get("status"))
        .and_then(|s| s.as_str())
        .is_some_and(|st| st.eq_ignore_ascii_case("pending") || st.eq_ignore_ascii_case("rejected"))
}

fn temporary_release_expired_reason(m: &Memory, landed_releases: &[String]) -> Option<String> {
    // OT-07.14: Honor persisted `expired_on_release` status even when no
    // `landed_releases` list is supplied on normal spawn/recall!
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(tp) = v.get("temporary_until_release") {
                if tp
                    .get("status")
                    .and_then(|s| s.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case("expired_on_release"))
                {
                    let until = tp
                        .get("until_release")
                        .and_then(|s| s.as_str())
                        .unwrap_or("target release");
                    let landed = tp
                        .get("expired_by_release")
                        .and_then(|s| s.as_str())
                        .unwrap_or(until);
                    return Some(format!(
                        "temporary decision expired when release `{landed}` landed (target `{until}`)"
                    ));
                }
            }
        }
    }
    if landed_releases.is_empty() {
        return None;
    }
    let until = temporary_until_release(m)?;
    let target_ver = parse_semver_triplet(&until);
    for landed in landed_releases {
        let matched = landed.trim().eq_ignore_ascii_case(&until)
            || match (parse_semver_triplet(landed), target_ver) {
                (Some(cur), Some(tgt)) => cur >= tgt,
                _ => false,
            };
        if matched {
            return Some(format!(
                "temporary decision expired when release `{}` landed (target `{}`)",
                landed.trim(),
                until
            ));
        }
    }
    None
}

fn matches_language(m: &Memory, target_lang: &str) -> bool {
    let target = target_lang.trim().to_ascii_lowercase();
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(lang) = v.get("language").and_then(|s| s.as_str()) {
                return lang.trim().eq_ignore_ascii_case(&target);
            }
        }
    }
    for tag in &m.tags {
        let lower = tag.trim().to_ascii_lowercase();
        if lower == target
            || lower == format!("lang:{target}")
            || lower == format!("language:{target}")
        {
            return true;
        }
    }
    false
}

fn matches_repository(m: &Memory, target_repo: &str) -> bool {
    let target = target_repo.trim().to_ascii_lowercase();
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(repo) = v.get("repository").and_then(|s| s.as_str()) {
                return repo.trim().eq_ignore_ascii_case(&target);
            }
        }
    }
    for tag in &m.tags {
        let lower = tag.trim().to_ascii_lowercase();
        if lower == format!("repo:{target}") || lower == format!("repository:{target}") {
            return true;
        }
    }
    if let Some(sr) = m.source_ref.as_deref() {
        let sr_lower = sr.to_ascii_lowercase();
        if sr_lower == target || sr_lower.starts_with(&format!("{target}:")) {
            return true;
        }
    }
    false
}

fn extract_quarantine_reasons(m: &Memory) -> Vec<String> {
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(arr) = v
                .get("quarantine")
                .and_then(|q| q.get("reasons"))
                .and_then(|r| r.as_array())
            {
                let reasons: Vec<String> = arr
                    .iter()
                    .filter_map(|item| {
                        item.as_str().map(str::to_string).or_else(|| {
                            item.get("detail")
                                .and_then(|d| d.as_str())
                                .map(str::to_string)
                        })
                    })
                    .collect();
                if !reasons.is_empty() {
                    return reasons;
                }
            }
        }
    }
    vec!["memory is quarantined pending owner review".to_string()]
}

#[derive(Debug, Default)]
struct CodeDependency {
    path: String,
    expected_hash: Option<String>,
    symbols: BTreeSet<String>,
}

/// Verify code references embedded in `m` (`provenance_json.code_refs`,
/// `m.refs`, `m.source_ref`, and backticked paths/symbols in `m.body`) against
/// `workspace_root`. Returns a non-empty list of human-readable invalidation
/// reasons whenever a referenced file was deleted, materially changed (stored
/// hash mismatch), or a referenced symbol/API was renamed or removed.
pub(crate) fn check_code_freshness(m: &Memory, workspace_root: &Path) -> Vec<String> {
    if !workspace_root.is_dir() {
        return Vec::new();
    }
    let deps = extract_code_dependencies(m);
    if deps.is_empty() {
        return Vec::new();
    }
    let Ok(canon_root) = std::fs::canonicalize(workspace_root) else {
        return Vec::new();
    };

    let mut reasons = Vec::new();
    for dep in deps {
        let Some(target) = confine_relative_path(workspace_root, &dep.path) else {
            continue;
        };
        if !target.is_file() {
            reasons.push(format!("referenced file `{}` no longer exists", dep.path));
            continue;
        }
        let Ok(canon_target) = std::fs::canonicalize(&target) else {
            reasons.push(format!(
                "referenced file `{}` could not be resolved",
                dep.path
            ));
            continue;
        };
        if !canon_target.starts_with(&canon_root) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&canon_target) else {
            continue;
        };
        if let Some(expected) = dep.expected_hash.as_deref() {
            let actual = MemoriesRepo::content_hash(&content);
            if actual != expected {
                reasons.push(format!(
                    "referenced file `{}` changed materially since verification",
                    dep.path
                ));
            }
        }
        for sym in &dep.symbols {
            if !contains_identifier(&content, sym) {
                reasons.push(format!(
                    "referenced symbol `{sym}` is no longer present in `{}`",
                    dep.path
                ));
            }
        }
    }
    reasons
}

fn extract_code_dependencies(m: &Memory) -> Vec<CodeDependency> {
    let mut by_path: std::collections::BTreeMap<String, CodeDependency> =
        std::collections::BTreeMap::new();
    let mut loose_symbols: BTreeSet<String> = BTreeSet::new();

    // 1. Structured provenance_json.code_refs
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(arr) = v.get("code_refs").and_then(|c| c.as_array()) {
                for item in arr {
                    if let Some(path) = item
                        .get("path")
                        .and_then(|p| p.as_str())
                        .map(clean_rel_path)
                    {
                        if !path.is_empty() {
                            let entry =
                                by_path
                                    .entry(path.clone())
                                    .or_insert_with(|| CodeDependency {
                                        path,
                                        ..Default::default()
                                    });
                            if let Some(h) = item
                                .get("content_hash")
                                .or_else(|| item.get("sha256"))
                                .and_then(|x| x.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                entry.expected_hash = Some(h.to_string());
                            }
                            if let Some(syms) = item.get("symbols").and_then(|s| s.as_array()) {
                                for sym in syms.iter().filter_map(|x| x.as_str()) {
                                    if let Some(clean) = clean_symbol(sym) {
                                        entry.symbols.insert(clean);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Explicit memory refs
    for r in &m.refs {
        let kind = r.kind.trim().to_ascii_lowercase();
        let rf = r.reference.trim();
        if rf.is_empty() {
            continue;
        }
        if matches!(kind.as_str(), "symbol" | "api") {
            if let Some((path, sym)) = split_path_and_symbol(rf) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            } else if let Some(clean) = clean_symbol(rf) {
                loose_symbols.insert(clean);
            }
        } else if matches!(kind.as_str(), "file" | "code" | "path") || looks_like_code_ref(rf) {
            if let Some((path, sym)) = split_path_and_symbol(rf) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            }
        }
    }

    // 3. source_ref when it names a relative code file
    if let Some(sr) = m
        .source_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if looks_like_code_ref(sr) {
            if let Some((path, sym)) = split_path_and_symbol(sr) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            }
        }
    }

    // 4. Backticked code paths and API call symbols in title/body
    for span in extract_backtick_spans(&m.title)
        .into_iter()
        .chain(extract_backtick_spans(&m.body))
    {
        if looks_like_code_ref(span) {
            if let Some((path, sym)) = split_path_and_symbol(span) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            }
        } else if looks_like_api_symbol(span) {
            if let Some(clean) = clean_symbol(span) {
                loose_symbols.insert(clean);
            }
        }
    }

    // Attach loose symbols when there is a single referenced file (unambiguous
    // owner file for the API symbol mentioned in the same note).
    if by_path.len() == 1 && !loose_symbols.is_empty() {
        if let Some(dep) = by_path.values_mut().next() {
            dep.symbols.extend(loose_symbols);
        }
    }

    by_path.into_values().collect()
}

fn confine_relative_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    let mut out = root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

fn clean_rel_path(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("./")
        .trim_matches('`')
        .to_string()
}

fn clean_symbol(raw: &str) -> Option<String> {
    let s = raw.trim().trim_matches('`').trim_end_matches("()").trim();
    // For qualified symbols like `PaymentsService::chargeCard`, verify the
    // leaf identifier (`chargeCard`) so both definition and impl blocks match.
    let leaf = s
        .rsplit_once("::")
        .map(|(_, tail)| tail)
        .or_else(|| s.rsplit_once('.').map(|(_, tail)| tail))
        .unwrap_or(s);
    if leaf.len() >= 3
        && leaf.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && leaf
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        Some(leaf.to_string())
    } else {
        None
    }
}

fn split_path_and_symbol(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim().trim_matches('`');
    if let Some((p, sym)) = trimmed.split_once("::") {
        if looks_like_file_path(p) {
            return Some((clean_rel_path(p), clean_symbol(sym)));
        }
    }
    if let Some((p, sym)) = trimmed.split_once('#') {
        if looks_like_file_path(p) {
            return Some((clean_rel_path(p), clean_symbol(sym)));
        }
    }
    // Strip trailing `:line` (e.g. `src/api.rs:42`)
    let path_only = match trimmed.rsplit_once(':') {
        Some((p, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => p,
        _ => trimmed,
    };
    if looks_like_file_path(path_only) {
        Some((clean_rel_path(path_only), None))
    } else {
        None
    }
}

fn looks_like_code_ref(s: &str) -> bool {
    let s = s.trim();
    if s.contains("://") || s.contains(' ') {
        return false;
    }
    let head = s
        .split_once("::")
        .map(|(p, _)| p)
        .or_else(|| s.split_once('#').map(|(p, _)| p))
        .unwrap_or(s);
    let head = match head.rsplit_once(':') {
        Some((p, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => p,
        _ => head,
    };
    looks_like_file_path(head)
}

fn looks_like_file_path(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.starts_with('/') || s.contains("..") || s.contains("://") {
        return false;
    }
    const EXTS: &[&str] = &[
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".py", ".go", ".java", ".kt", ".swift",
        ".svelte", ".sql", ".toml", ".yaml", ".yml", ".json", ".proto", ".graphql",
    ];
    s.contains('/') && EXTS.iter().any(|ext| s.ends_with(ext))
}

fn looks_like_api_symbol(span: &str) -> bool {
    let s = span.trim();
    if s.contains(' ') || s.contains('/') {
        return false;
    }
    s.ends_with("()")
        || s.contains("::")
        || s.contains('_')
        || (s.len() >= 4
            && s.chars().any(|c| c.is_ascii_lowercase())
            && s.chars().any(|c| c.is_ascii_uppercase()))
}

fn extract_backtick_spans(text: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            let span = after[..end].trim();
            if !span.is_empty() && span.len() <= 180 {
                spans.push(span);
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    spans
}

fn contains_identifier(content: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return true;
    }
    let bytes = content.as_bytes();
    let needle = ident.as_bytes();
    let mut start = 0;
    while let Some(rel) = content[start..].find(ident) {
        let idx = start + rel;
        let left_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let right_idx = idx + needle.len();
        let right_ok = right_idx >= bytes.len() || !is_ident_byte(bytes[right_idx]);
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Zero-alloc case-insensitive substring check (`needle_lower` is already
/// lowercased; ASCII needles avoid all heap allocation).
fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let first_upper = first.to_ascii_uppercase();
        let end = hb.len() - nb.len();
        let mut i = 0;
        while i <= end {
            let b = hb[i];
            if (b == first || b == first_upper) && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                return true;
            }
            i += 1;
        }
        return false;
    }
    if haystack.is_ascii() {
        return false;
    }
    haystack.to_lowercase().contains(needle_lower)
}

fn score_memory(
    m: &Memory,
    filter: &MemoryBriefFilter,
    query_terms: &[String],
    half_life: f32,
    now: DateTime<Utc>,
) -> f32 {
    let recency_days = elapsed_days(&m.updated_at, &m.created_at, now);
    let half_life = if half_life.is_finite() {
        half_life.max(0.1)
    } else {
        DEFAULT_RECENCY_HALF_LIFE_DAYS
    };
    let recency = 0.5_f32.powf(recency_days / half_life);
    let usage = (1.0 + m.access_count.max(0) as f32).ln();
    let unit = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let quality = unit(m.confidence) * unit(m.salience);

    let intent_boost = if query_terms.is_empty() {
        0.0
    } else {
        let matched = query_terms
            .iter()
            .filter(|t| {
                let t = t.as_str();
                contains_ci(&m.title, t)
                    || contains_ci(&m.body, t)
                    || m.tags.iter().any(|tag| contains_ci(tag, t))
                    || m.entities.iter().any(|ent| contains_ci(ent, t))
            })
            .count();
        1.5 * (matched as f32 / query_terms.len() as f32)
    };

    let scope_boost =
        if filter.story_id.is_some() && filter.story_id.as_deref() == m.story_id.as_deref() {
            0.15
        } else if m.scope == Scope::Workspace {
            0.10
        } else {
            0.0
        };

    let canonical_boost = if is_canonical_memory(m) { 0.45 } else { 0.0 };
    let base = 1.0 + intent_boost;
    base * (1.0 + 0.3 * recency + 0.05 * usage + 0.2 * quality) + scope_boost + canonical_boost
}

fn elapsed_days(updated_at: &str, created_at: &str, now: DateTime<Utc>) -> f32 {
    let parsed = DateTime::parse_from_rfc3339(updated_at.trim())
        .or_else(|_| DateTime::parse_from_rfc3339(created_at.trim()))
        .ok()
        .map(|dt| dt.with_timezone(&Utc));
    let Some(ts) = parsed else {
        return 0.0;
    };
    let secs = (now - ts).num_seconds().max(0) as f64;
    (secs / 86_400.0) as f32
}

fn tokenize_query(query: Option<&str>) -> Vec<String> {
    let Some(q) = query else {
        return Vec::new();
    };
    let mut terms: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .map(|t| t.trim().to_lowercase())
        .filter(|t| t.len() >= 2)
        .collect();
    terms.sort();
    terms.dedup();
    terms
}

fn format_bullet(m: &Memory) -> String {
    let date = short_date(&m.updated_at)
        .or_else(|| short_date(&m.created_at))
        .unwrap_or("unknown");
    let title = defang_inline(&m.title);
    let body = truncate_utf8_ellipsis(&defang_inline(&m.body), MAX_EXCERPT_BYTES);
    let content = match (title.is_empty(), body.is_empty()) {
        (false, false) => format!("**{title}** — {body}"),
        (false, true) => format!("**{title}**"),
        (true, false) => body,
        (true, true) => return String::new(),
    };
    let source = provenance_label(m);
    let suffix = source
        .map(|s| format!(" (source: {s})"))
        .unwrap_or_default();
    let mut meta = format!("{} · {} · {date}", defang_inline(&m.kind), m.scope.as_str());
    if is_canonical_memory(m) {
        meta.push_str(" · canonical");
    }
    if let Some(until) = temporary_until_release(m) {
        meta.push_str(&format!(" · temp until {}", defang_inline(&until)));
    }
    format!("- [{meta}] {content}{suffix}")
}

fn provenance_label(m: &Memory) -> Option<String> {
    if let Some(sr) = m
        .source_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(defang_inline(sr));
    }
    if let Some(r) = m.refs.first() {
        let rf = r.reference.trim();
        if !rf.is_empty() {
            return Some(defang_inline(rf));
        }
    }
    let sk = m.source_kind.trim();
    if !sk.is_empty() {
        return Some(defang_inline(sk));
    }
    None
}

fn short_date(ts: &str) -> Option<&str> {
    let s = ts.trim();
    let prefix = s.get(0..10)?;
    let b = prefix.as_bytes();
    if b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        Some(prefix)
    } else {
        None
    }
}

/// Defang untrusted text so code fences or newlines cannot break out of the
/// memory bullet or inject markdown headings into `CONTEXT.md`.
fn defang_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if word.contains('`') {
            for ch in word.chars() {
                if ch == '`' {
                    out.push('ʼ');
                } else {
                    out.push(ch);
                }
            }
        } else {
            out.push_str(word);
        }
    }
    out
}

/// Truncate `s` to at most `max_bytes` on a valid UTF-8 char boundary,
/// appending `"…"` when shortened. Guaranteed `out.len() <= max_bytes`.
fn truncate_utf8_ellipsis(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    const ELLIPSIS: &str = "…";
    if max_bytes <= ELLIPSIS.len() {
        let end = s.floor_char_boundary(max_bytes.min(s.len()));
        return s[..end].to_string();
    }
    let end = s.floor_char_boundary(max_bytes - ELLIPSIS.len());
    let mut out = s[..end].trim_end().to_string();
    out.push_str(ELLIPSIS);
    out
}

/// Read the current branch name from `<cwd>/.git/HEAD` without spawning `git`.
fn read_git_branch(cwd: &Path) -> Option<String> {
    let git_entry = cwd.join(".git");
    let head_path = if git_entry.is_dir() {
        git_entry.join("HEAD")
    } else if git_entry.is_file() {
        // Worktree `.git` file: `gitdir: <path>`
        let raw = std::fs::read_to_string(&git_entry).ok()?;
        let rel = raw.trim().strip_prefix("gitdir:")?.trim();
        let dir = Path::new(rel);
        if dir.is_absolute() {
            dir.join("HEAD")
        } else {
            cwd.join(dir).join("HEAD")
        }
    } else {
        return None;
    };
    let head = std::fs::read_to_string(head_path).ok()?;
    let branch = head
        .trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::trim)
        .filter(|b| !b.is_empty())?;
    Some(branch.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_state::memory::MemoryRef;

    fn make_memory(
        id: &str,
        kind: &str,
        scope: Scope,
        title: &str,
        body: &str,
        updated_at: &str,
    ) -> Memory {
        Memory {
            id: id.into(),
            workspace_id: "ws1".into(),
            collection: "product".into(),
            record_type: "item".into(),
            scope,
            story_id: None,
            kind: kind.into(),
            title: title.into(),
            body: body.into(),
            entities: vec![],
            tags: vec![],
            source_kind: "manual".into(),
            source_ref: None,
            refs: vec![],
            confidence: 0.9,
            salience: 0.9,
            content_hash: id.into(),
            active: true,
            superseded_by: None,
            version: 1,
            created_by: "alice".into(),
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
            last_accessed_at: None,
            access_count: 0,
            expires_at: None,
            visibility: "shared".into(),
            state: "accepted".into(),
            provenance_json: None,
            forgotten_at: None,
            undo_token: None,
        }
    }

    #[test]
    fn empty_and_filtered_memories_are_strict_noop() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            format_memory_brief_at(&[], &MemoryBriefFilter::default(), now),
            ""
        );

        let mut inactive = make_memory(
            "1",
            "fact",
            Scope::Workspace,
            "Inactive",
            "should be skipped",
            "2026-06-14T12:00:00Z",
        );
        inactive.active = false;

        let mut other_private = make_memory(
            "2",
            "fact",
            Scope::Workspace,
            "Secret",
            "bob private note",
            "2026-06-14T12:00:00Z",
        );
        other_private.visibility = "private".into();
        other_private.created_by = "bob".into();

        let out = format_memory_brief_at(
            &[inactive, other_private],
            &MemoryBriefFilter {
                viewer: Some("alice".into()),
                ..Default::default()
            },
            now,
        );
        assert_eq!(out, "");
    }

    #[test]
    fn byte_budget_truncates_cleanly_at_utf8_boundary() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut memories = Vec::new();
        for i in 0..40 {
            let mut m = make_memory(
                &format!("m{i:02}"),
                "decision",
                Scope::Workspace,
                &format!("قرار هندسي {i} 🚀"),
                &"שלום עולם 日本語メモリテスト café résumé ".repeat(6),
                "2026-06-14T12:00:00Z",
            );
            m.source_ref = Some(format!("ADR-{i}"));
            memories.push(m);
        }

        let brief = format_memory_brief_at(&memories, &MemoryBriefFilter::default(), now);
        assert!(brief.starts_with("## Relevant Workspace Memory\n\n"));
        assert!(
            brief.len() <= MAX_MEMORY_BRIEF_BYTES,
            "brief exceeded 2 KiB cap: {} bytes",
            brief.len()
        );
        assert!(std::str::from_utf8(brief.as_bytes()).is_ok());

        // Also test a tight custom cap that forces mid-bullet truncation across multi-byte UTF-8.
        let tight = format_memory_brief_at(
            &memories[..1],
            &MemoryBriefFilter {
                max_bytes: Some(95),
                ..Default::default()
            },
            now,
        );
        assert!(!tight.is_empty());
        assert!(tight.len() <= 95, "tight brief was {} bytes", tight.len());
        assert!(tight.ends_with('…'));
    }

    #[test]
    fn recency_weighting_and_scope_tag_filtering() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let mut old_ws = make_memory(
            "old",
            "fact",
            Scope::Workspace,
            "Legacy cache TTL",
            "Use 60s cache TTL for payments",
            "2024-01-01T00:00:00Z",
        );
        old_ws.tags = vec!["payments".into()];

        let mut fresh_ws = make_memory(
            "fresh",
            "decision",
            Scope::Workspace,
            "New cache TTL",
            "Use 15s cache TTL for payments",
            "2026-06-14T12:00:00Z",
        );
        fresh_ws.tags = vec!["payments".into()];

        let mut story_other = make_memory(
            "story",
            "constraint",
            Scope::Story,
            "Billing story rule",
            "Requires dual signoff",
            "2026-06-15T10:00:00Z",
        );
        story_other.tags = vec!["billing".into()];

        // Filter to Workspace scope + payments tag (case-insensitive) => fresh ranks above old.
        let brief = format_memory_brief_at(
            &[old_ws.clone(), fresh_ws.clone(), story_other.clone()],
            &MemoryBriefFilter {
                scope: Some(Scope::Workspace),
                tags: vec!["PAYMENTS".into()],
                ..Default::default()
            },
            now,
        );
        let fresh_pos = brief.find("**New cache TTL**").expect("fresh present");
        let old_pos = brief.find("**Legacy cache TTL**").expect("old present");
        assert!(
            fresh_pos < old_pos,
            "fresh memory should rank above stale memory:\n{brief}"
        );
        assert!(
            !brief.contains("Billing story rule"),
            "story-scoped / other-tag memory must be filtered out"
        );

        // Intent query boosts matching memory even across equal recency.
        let mut a = make_memory(
            "a",
            "fact",
            Scope::Workspace,
            "General note",
            "Logging uses tracing crate",
            "2026-06-14T12:00:00Z",
        );
        a.tags = vec!["infra".into()];
        let mut b = make_memory(
            "b",
            "fact",
            Scope::Workspace,
            "Checkout retries",
            "Checkout retries max 3 times with idempotency key",
            "2026-06-14T12:00:00Z",
        );
        b.tags = vec!["checkout".into()];

        let intent_brief = format_memory_brief_at(
            &[a, b],
            &MemoryBriefFilter {
                query: Some("feat/checkout-idempotency".into()),
                ..Default::default()
            },
            now,
        );
        let b_pos = intent_brief.find("**Checkout retries**").unwrap();
        let a_pos = intent_brief.find("**General note**").unwrap();
        assert!(
            b_pos < a_pos,
            "intent-matching memory should rank first:\n{intent_brief}"
        );
    }

    #[test]
    fn provenance_citations_include_kind_scope_date_and_source_ref() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let mut with_source_ref = make_memory(
            "1",
            "decision",
            Scope::Workspace,
            "SQLite WAL",
            "Keep WAL mode on",
            "2026-06-12T08:00:00Z",
        );
        with_source_ref.source_ref = Some("docs/adr-007.md".into());

        let mut with_ref_fallback = make_memory(
            "2",
            "constraint",
            Scope::Story,
            "No SELECT *",
            "Always name columns",
            "2026-06-11T08:00:00Z",
        );
        with_ref_fallback.refs.push(MemoryRef {
            kind: "jira".into(),
            reference: "OTTO-412".into(),
            url: None,
            label: None,
        });

        let brief = format_memory_brief_at(
            &[with_source_ref, with_ref_fallback],
            &MemoryBriefFilter::default(),
            now,
        );
        assert!(brief.contains(
            "- [decision · workspace · 2026-06-12] **SQLite WAL** — Keep WAL mode on (source: docs/adr-007.md)"
        ));
        assert!(brief.contains(
            "- [constraint · story · 2026-06-11] **No SELECT *** — Always name columns (source: OTTO-412)"
        ));
    }

    #[test]
    fn intent_query_extracts_workspace_dir_and_git_branch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(
            dir.path().join(".git/HEAD"),
            "ref: refs/heads/feat/memory-recall\n",
        )
        .unwrap();
        let q = intent_query_for_cwd(&dir.path().to_string_lossy(), "otto")
            .expect("query should be derived");
        assert!(q.contains("otto"));
        assert!(q.contains("feat/memory-recall"));
    }

    #[test]
    fn nan_confidence_salience_or_half_life_yields_deterministic_finite_ranking() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut poison = make_memory(
            "1",
            "note",
            Scope::Workspace,
            "Poisoned",
            "Bad float",
            "2026-06-15T12:00:00Z",
        );
        poison.confidence = f32::NAN;
        poison.salience = f32::INFINITY;
        let mut high = make_memory(
            "2",
            "note",
            Scope::Workspace,
            "HighQuality",
            "Trusted",
            "2026-06-15T12:00:00Z",
        );
        high.confidence = 1.0;
        high.salience = 1.0;

        let filter = MemoryBriefFilter {
            recency_half_life_days: Some(f32::NAN),
            ..Default::default()
        };
        let s_poison = score_memory(&poison, &filter, &[], f32::NAN, now);
        let s_high = score_memory(&high, &filter, &[], f32::NAN, now);
        assert!(s_poison.is_finite(), "score must stay finite: {s_poison}");
        assert!(s_high > s_poison, "high quality must outrank NaN metadata");

        let brief = format_memory_brief_at(&[poison, high], &filter, now);
        let high_pos = brief.find("**HighQuality**").unwrap();
        let poison_pos = brief.find("**Poisoned**").unwrap();
        assert!(high_pos < poison_pos, "ordered brief:\n{brief}");
    }

    #[test]
    fn viewer_filter_isolates_private_notes_and_fails_closed_when_unscoped() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let shared = make_memory(
            "s1",
            "decision",
            Scope::Workspace,
            "Shared API rule",
            "All services emit JSON errors",
            "2026-06-15T10:00:00Z",
        );

        let mut alice_private = make_memory(
            "a1",
            "fact",
            Scope::Workspace,
            "Alice draft",
            "Alice private scratch note",
            "2026-06-15T11:00:00Z",
        );
        alice_private.visibility = "private".into();
        alice_private.created_by = "alice".into();

        let mut bob_private = make_memory(
            "b1",
            "fact",
            Scope::Workspace,
            "Bob draft",
            "Bob private scratch note",
            "2026-06-15T11:00:00Z",
        );
        bob_private.visibility = "private".into();
        bob_private.created_by = "bob".into();

        let all = [shared, alice_private, bob_private];

        // Alice sees shared + Alice's private, NEVER Bob's.
        let alice_brief =
            format_memory_brief_at(&all, &MemoryBriefFilter::for_viewer(Some("alice")), now);
        assert!(alice_brief.contains("Shared API rule"));
        assert!(alice_brief.contains("Alice draft"));
        assert!(!alice_brief.contains("Bob draft"));

        // Bob sees shared + Bob's private, NEVER Alice's.
        let bob_brief =
            format_memory_brief_at(&all, &MemoryBriefFilter::for_viewer(Some("bob")), now);
        assert!(bob_brief.contains("Shared API rule"));
        assert!(bob_brief.contains("Bob draft"));
        assert!(!bob_brief.contains("Alice draft"));

        // Unscoped (None) fails closed: ONLY shared decisions, ZERO private notes.
        let unscoped_brief =
            format_memory_brief_at(&all, &MemoryBriefFilter::for_viewer(None), now);
        assert!(unscoped_brief.contains("Shared API rule"));
        assert!(!unscoped_brief.contains("Alice draft"));
        assert!(!unscoped_brief.contains("Bob draft"));
    }

    #[test]
    fn quarantined_and_code_invalidated_memories_are_excluded_from_brief() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let api_path = src_dir.join("payments.rs");
        let v1_code = "pub fn charge_card(amount: u64) -> bool { amount > 0 }\n";
        std::fs::write(&api_path, v1_code).unwrap();
        let v1_hash = MemoriesRepo::content_hash(v1_code);

        // 1. Persisted quarantined memory -> excluded immediately.
        let mut persisted_q = make_memory(
            "q1",
            "fact",
            Scope::Workspace,
            "Already quarantined",
            "Old billing note",
            "2026-06-15T10:00:00Z",
        );
        persisted_q.state = "quarantined".into();

        // 2. Memory referencing `src/payments.rs::charge_card` + v1 hash.
        let mut api_note = make_memory(
            "api1",
            "decision",
            Scope::Workspace,
            "Charge API contract",
            "Always call `charge_card()` in `src/payments.rs` with idempotency key.",
            "2026-06-15T10:00:00Z",
        );
        api_note.provenance_json = Some(
            serde_json::json!({
                "code_refs": [{
                    "path": "src/payments.rs",
                    "content_hash": v1_hash,
                    "symbols": ["charge_card"]
                }]
            })
            .to_string(),
        );

        // 3. Pure architectural decision with no code refs -> stays fresh.
        let general = make_memory(
            "gen1",
            "decision",
            Scope::Workspace,
            "Idempotency keys",
            "All payment mutations require an idempotency header",
            "2026-06-15T10:00:00Z",
        );

        let filter = MemoryBriefFilter {
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            ..MemoryBriefFilter::for_viewer(Some("alice"))
        };

        // Before rename: api_note + general are included; persisted_q is quarantined.
        let before = format_memory_brief_report_at(
            &[persisted_q.clone(), api_note.clone(), general.clone()],
            &filter,
            now,
        );
        assert!(before.brief_md.contains("Charge API contract"));
        assert!(before.brief_md.contains("Idempotency keys"));
        assert!(!before.brief_md.contains("Already quarantined"));
        assert_eq!(before.quarantined.len(), 1);
        assert_eq!(before.quarantined[0].memory_id, "q1");

        // Rename the referenced API `charge_card` -> `capture_payment`.
        std::fs::write(
            &api_path,
            "pub fn capture_payment(amount: u64) -> bool { amount > 0 }\n",
        )
        .unwrap();

        let after = format_memory_brief_report_at(&[persisted_q, api_note, general], &filter, now);
        assert!(
            !after.brief_md.contains("Charge API contract"),
            "renamed API note must be quarantined out of brief:\n{}",
            after.brief_md
        );
        assert!(after.brief_md.contains("Idempotency keys"));
        let api_q = after
            .quarantined
            .iter()
            .find(|q| q.memory_id == "api1")
            .expect("api1 must be flagged in quarantined report");
        assert!(api_q.reasons.iter().any(|r| r.contains("charge_card")));
        assert!(api_q
            .reasons
            .iter()
            .any(|r| r.contains("changed materially")));
    }
}
