//! OT-31.26 — Unified permission-checked cross-source knowledge search across
//! Vault notes, approved Memory records, and Design Hall decisions.
//!
//! Security & ranking invariants:
//! 1. Every source is authorized against the caller's RBAC grants BEFORE any
//!    table or file for that source is touched (fail closed).
//! 2. Per-record visibility rules are enforced inside each source:
//!    - Memory: only approved (`accepted`) or historical superseded (never
//!      `suggested` or `forgotten_at IS NOT NULL`) AND (`visibility = 'shared'`
//!      OR `created_by = viewer`).
//!    - Design: only workspace-scoped records the caller may view (no other
//!      user's unapproved `draft` or `meta_json.visibility = 'private'`).
//!    - Vault: respects optional frontmatter `visibility: private` + `owner`/
//!      `created_by`.
//! 3. Restricted records NEVER leak titles, snippets, or counts.
//! 4. Current sources ALWAYS rank strictly ahead of superseded decisions, and
//!    a superseded hit's permitted `superseded_by` replacement is surfaced and
//!    ranked first from the same query.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use otto_core::domain::{Capability, Feature, User};
use otto_core::{Error, Result};
use otto_state::{like_escape, DbPool, GrantsRepo};
use sqlx::Row;

use crate::engine::VaultEngine;
use crate::parse::{is_otto_uri_prefix, parse_otto_uri};
use crate::resolve::ResolveIndex;
use crate::types::{
    KnowledgeHit, KnowledgeSearchReq, KnowledgeSearchResp, KnowledgeSource, KnowledgeStatus,
    OttoUriKind, SearchOpts, SearchReq,
};

/// Resolved source-level read permissions for one caller.
#[derive(Clone, Debug)]
pub struct KnowledgeAccess {
    pub user_id: String,
    pub is_root: bool,
    pub can_vault: bool,
    pub can_memory: bool,
    pub can_design: bool,
}

impl KnowledgeAccess {
    /// Fail-closed construction from the authenticated user and `grants` table.
    pub async fn from_user_and_grants(pool: &DbPool, user: &User) -> Result<Self> {
        if user.is_root {
            return Ok(Self {
                user_id: user.id.clone(),
                is_root: true,
                can_vault: true,
                can_memory: true,
                can_design: true,
            });
        }
        let grants = GrantsRepo::new(pool.clone()).grants_for(&user.id).await?;
        let can = |feature: Feature| {
            grants
                .iter()
                .any(|(f, level)| *f == feature && *level >= Capability::View)
        };
        let can_product = can(Feature::Product);
        let can_design = can(Feature::Design);
        Ok(Self {
            user_id: user.id.clone(),
            is_root: false,
            can_vault: can_product,
            can_memory: can_product,
            can_design,
        })
    }

    pub fn can_read(&self, source: KnowledgeSource) -> bool {
        match source {
            KnowledgeSource::Vault => self.can_vault,
            KnowledgeSource::Memory => self.can_memory,
            KnowledgeSource::Design => self.can_design,
        }
    }
}

fn query_tokens(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '/'))
        .filter(|t| t.len() >= 2)
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

fn score_text_match(query_lc: &str, tokens: &[String], title: &str, body: &str) -> f32 {
    let title_lc = title.to_ascii_lowercase();
    let body_lc = body.to_ascii_lowercase();
    let mut score = 0.0f32;
    if !query_lc.is_empty() && title_lc.contains(query_lc) {
        score += 10.0;
    } else if !query_lc.is_empty() && body_lc.contains(query_lc) {
        score += 5.0;
    }
    for tok in tokens {
        if title_lc.contains(tok) {
            score += 3.0;
        }
        if body_lc.contains(tok) {
            score += 1.0;
        }
    }
    score
}

fn build_excerpt(body: &str, tokens: &[String]) -> String {
    let compact = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return String::new();
    }
    let lower = compact.to_ascii_lowercase();
    let hit_pos = tokens
        .iter()
        .filter_map(|t| lower.find(t.as_str()))
        .min()
        .unwrap_or(0);
    // Align window on char boundaries around the first matched term.
    let char_indices: Vec<(usize, char)> = compact.char_indices().collect();
    let hit_char = char_indices
        .iter()
        .position(|(b, _)| *b >= hit_pos)
        .unwrap_or(0);
    let start_char = hit_char.saturating_sub(45);
    let end_char = (start_char + 180).min(char_indices.len());
    let start_byte = char_indices.get(start_char).map_or(0, |(b, _)| *b);
    let end_byte = char_indices
        .get(end_char)
        .map_or(compact.len(), |(b, _)| *b);
    let mut out = String::new();
    if start_char > 0 {
        out.push('…');
    }
    out.push_str(compact[start_byte..end_byte].trim());
    if end_char < char_indices.len() {
        out.push('…');
    }
    out
}

fn strip_wiki_target(raw: &str) -> &str {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("[[")
        .and_then(|s| s.strip_suffix("]]"))
        .unwrap_or(trimmed);
    let no_alias = inner.split('|').next().unwrap_or(inner);
    no_alias.split('#').next().unwrap_or(no_alias).trim()
}

fn normalize_vault_ref(
    vault_id: i64,
    src_path: &str,
    raw: &str,
    ix: Option<&ResolveIndex>,
) -> String {
    let trimmed = raw.trim();
    if is_otto_uri_prefix(trimmed) {
        return trimmed.to_string();
    }
    let clean_target = strip_wiki_target(trimmed);
    if let Some(resolved) = ix.and_then(|r| r.resolve(src_path, clean_target)) {
        return format!("otto://vault/{vault_id}/{resolved}");
    }
    let clean = clean_target.trim_start_matches('/');
    format!("otto://vault/{vault_id}/{clean}")
}

fn normalize_memory_ref(raw: &str) -> String {
    let trimmed = raw.trim();
    if is_otto_uri_prefix(trimmed) {
        trimmed.to_string()
    } else {
        format!("otto://memory/{trimmed}")
    }
}

fn normalize_design_ref(raw: &str) -> String {
    let trimmed = raw.trim();
    if is_otto_uri_prefix(trimmed) {
        trimmed.to_string()
    } else {
        format!("otto://design/{trimmed}@approved")
    }
}

fn fm_string(fm: &serde_json::Value, key: &str) -> Option<String> {
    fm.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn fm_string_list(fm: &serde_json::Value, key: &str) -> Vec<String> {
    match fm.get(key) {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn resolve_frontmatter_superseded_by(
    vid: i64,
    note_path: &str,
    fm: &serde_json::Value,
    ix: &ResolveIndex,
) -> Option<String> {
    if let Some(raw_uri) = fm_string(fm, "superseded_by_uri") {
        let normalized_uri = normalize_vault_ref(vid, note_path, &raw_uri, Some(ix));
        // If canonical `superseded_by_uri` points to a vault note that moved or
        // disappeared, fall back to the updated `superseded_by` wikilink when
        // it resolves to a live note (OT-31.26).
        let is_stale_same_vault_uri = parse_otto_uri(&normalized_uri)
            .filter(|u| u.kind == OttoUriKind::Vault && u.vault_id.is_none_or(|u_vid| u_vid == vid))
            .and_then(|u| u.path)
            .is_some_and(|p| ix.resolve("", strip_wiki_target(&p)).is_none());
        if is_stale_same_vault_uri {
            if let Some(link) = fm_string(fm, "superseded_by") {
                let cleaned = strip_wiki_target(&link);
                if let Some(resolved) = ix.resolve(note_path, cleaned) {
                    return Some(format!("otto://vault/{vid}/{resolved}"));
                }
            }
        }
        return Some(normalized_uri);
    }
    fm_string(fm, "superseded_by").map(|r| normalize_vault_ref(vid, note_path, &r, Some(ix)))
}

fn vault_note_visible(fm: &serde_json::Value, access: &KnowledgeAccess) -> bool {
    if access.is_root {
        return true;
    }
    let is_private = fm_string(fm, "visibility")
        .is_some_and(|v| v.eq_ignore_ascii_case("private") || v.eq_ignore_ascii_case("restricted"))
        || fm.get("restricted").and_then(|v| v.as_bool()) == Some(true)
        || fm.get("private").and_then(|v| v.as_bool()) == Some(true);
    if !is_private {
        return true;
    }
    let owner = fm_string(fm, "created_by").or_else(|| fm_string(fm, "owner"));
    owner.as_deref() == Some(access.user_id.as_str())
}

impl VaultEngine {
    /// OT-31.26: search across Vault notes, approved Memory, and Design Hall
    /// decisions with per-source RBAC and per-record visibility checks.
    ///
    /// Current sources rank strictly before superseded decisions, and
    /// restricted records reveal no title, snippet, or existence count.
    pub async fn search_knowledge(
        self: &Arc<Self>,
        ws: &str,
        access: &KnowledgeAccess,
        req: &KnowledgeSearchReq,
    ) -> Result<KnowledgeSearchResp> {
        let query = req.query.trim();
        let requested: Vec<KnowledgeSource> = if req.sources.is_empty() {
            vec![
                KnowledgeSource::Vault,
                KnowledgeSource::Memory,
                KnowledgeSource::Design,
            ]
        } else {
            let mut dedup = Vec::new();
            for s in &req.sources {
                if !dedup.contains(s) {
                    dedup.push(*s);
                }
            }
            dedup
        };

        let mut searched_sources = Vec::new();
        let mut restricted_sources = Vec::new();
        for s in requested {
            if access.can_read(s) {
                searched_sources.push(s);
            } else {
                restricted_sources.push(s);
            }
        }

        if query.len() < 2 || searched_sources.is_empty() {
            return Ok(KnowledgeSearchResp {
                hits: Vec::new(),
                searched_sources,
                restricted_sources,
            });
        }

        let include_superseded = req.include_superseded.unwrap_or(true);
        let limit = if req.limit == 0 {
            30
        } else {
            req.limit.min(100)
        };
        let per_source = limit.max(20);
        let query_lc = query.to_ascii_lowercase();
        let tokens = query_tokens(query);

        let mut hits: Vec<KnowledgeHit> = Vec::new();

        // 1. Vault source (Product: View).
        if searched_sources.contains(&KnowledgeSource::Vault) {
            let vault_hits = self
                .search_knowledge_vault(
                    ws,
                    req.vault_id,
                    query,
                    &query_lc,
                    &tokens,
                    include_superseded,
                    per_source,
                    access,
                )
                .await?;
            hits.extend(vault_hits);
        }

        // 2. Approved Memory source (Product: View + viewer scoping).
        if searched_sources.contains(&KnowledgeSource::Memory) {
            let mem_hits = self
                .search_knowledge_memory(
                    ws,
                    &query_lc,
                    &tokens,
                    include_superseded,
                    per_source,
                    access,
                )
                .await?;
            hits.extend(mem_hits);
        }

        // 3. Design Hall decisions source (Design: View + visibility/status rules).
        if searched_sources.contains(&KnowledgeSource::Design) {
            let design_hits = self
                .search_knowledge_design(
                    ws,
                    &query_lc,
                    &tokens,
                    include_superseded,
                    per_source,
                    access,
                )
                .await?;
            hits.extend(design_hits);
        }

        // Follow permitted `superseded_by` links so a query that matched a
        // superseded decision also surfaces its current replacement (ranked
        // first!), while NEVER fetching or leaking a restricted replacement.
        let mut seen_uris: HashSet<String> = hits.iter().map(|h| h.uri.clone()).collect();
        let follow_uris: Vec<(String, f32)> = hits
            .iter()
            .filter(|h| h.status == KnowledgeStatus::Superseded)
            .filter_map(|h| h.superseded_by.as_ref().map(|u| (u.clone(), h.score)))
            .collect();
        for (target_uri, base_score) in follow_uris {
            if seen_uris.contains(&target_uri) {
                continue;
            }
            if let Some(mut replacement) = self
                .resolve_permitted_replacement(ws, access, &target_uri, &tokens)
                .await?
            {
                if seen_uris.insert(replacement.uri.clone()) {
                    replacement.score = replacement.score.max(base_score + 1.0);
                    hits.push(replacement);
                }
            }
        }

        // Deduplicate by canonical URI (keep highest score, preferring Current).
        let mut by_uri: HashMap<String, KnowledgeHit> = HashMap::with_capacity(hits.len());
        for hit in hits {
            match by_uri.get_mut(&hit.uri) {
                Some(existing) => {
                    if hit.status < existing.status
                        || (hit.status == existing.status && hit.score > existing.score)
                    {
                        *existing = hit;
                    }
                }
                None => {
                    by_uri.insert(hit.uri.clone(), hit);
                }
            }
        }

        let mut final_hits: Vec<KnowledgeHit> = by_uri.into_values().collect();
        // Ranking: Current strictly before Superseded, then score desc,
        // updated_at desc, uri asc.
        final_hits.sort_by(|a, b| {
            a.status
                .cmp(&b.status)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.uri.cmp(&b.uri))
        });
        final_hits.truncate(limit);

        Ok(KnowledgeSearchResp {
            hits: final_hits,
            searched_sources,
            restricted_sources,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn search_knowledge_vault(
        self: &Arc<Self>,
        ws: &str,
        vault_id_filter: Option<i64>,
        query: &str,
        query_lc: &str,
        tokens: &[String],
        include_superseded: bool,
        per_source: usize,
        access: &KnowledgeAccess,
    ) -> Result<Vec<KnowledgeHit>> {
        let vault_ids: Vec<i64> = match vault_id_filter {
            Some(vid) => {
                self.get_scoped(ws, vid).await?;
                vec![vid]
            }
            None => self.store().list_vault_ids().await?,
        };
        let mut out = Vec::new();
        for vid in vault_ids {
            let vault_notes = self
                .store()
                .all_note_frontmatters(vid)
                .await
                .unwrap_or_default();
            let ix = ResolveIndex::new(vault_notes.into_iter().map(|(p, _, _, _)| p));
            let search_req = SearchReq {
                query: query.to_string(),
                limit: per_source,
                ..Default::default()
            };
            let raw_hits = self
                .search_with_opts(
                    ws,
                    vid,
                    &search_req,
                    SearchOpts {
                        include_snippets: true,
                    },
                )
                .await
                .unwrap_or_default();
            for h in raw_hits {
                let Ok(meta) = self.store().note_meta(vid, &h.path).await else {
                    continue;
                };
                if !vault_note_visible(&meta.frontmatter, access) {
                    continue;
                }
                let fm_status = fm_string(&meta.frontmatter, "status")
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                // Prefer canonical `superseded_by_uri`; if stale after a rename
                // or absent, resolve the updated `superseded_by` wikilink (OT-31.26).
                let superseded_by =
                    resolve_frontmatter_superseded_by(vid, &h.path, &meta.frontmatter, &ix);
                let supersedes = fm_string_list(&meta.frontmatter, "supersedes")
                    .into_iter()
                    .map(|r| normalize_vault_ref(vid, &h.path, &r, Some(&ix)))
                    .collect::<Vec<_>>();
                let status = if superseded_by.is_some()
                    || matches!(fm_status.as_str(), "deprecated" | "superseded" | "archived")
                {
                    KnowledgeStatus::Superseded
                } else {
                    KnowledgeStatus::Current
                };
                if !include_superseded && status == KnowledgeStatus::Superseded {
                    continue;
                }
                let updated_at = meta
                    .frontmatter
                    .get("generated")
                    .and_then(|g| g.get("at"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .or_else(|| fm_string(&meta.frontmatter, "timestamp"))
                    .unwrap_or_default();
                let snippet = if h.snippet.trim().is_empty() {
                    meta.description.clone().unwrap_or_default()
                } else {
                    h.snippet
                };
                let rel_score =
                    score_text_match(query_lc, tokens, &h.title, &snippet) + h.score.max(0.0);
                out.push(KnowledgeHit {
                    source: KnowledgeSource::Vault,
                    uri: format!("otto://vault/{vid}/{}", h.path),
                    id: format!("{vid}:{}", h.path),
                    vault_id: Some(vid),
                    title: h.title,
                    snippet,
                    status,
                    superseded_by,
                    supersedes,
                    updated_at,
                    score: rel_score,
                });
            }
        }
        Ok(out)
    }

    async fn search_knowledge_memory(
        &self,
        ws: &str,
        query_lc: &str,
        tokens: &[String],
        include_superseded: bool,
        per_source: usize,
        access: &KnowledgeAccess,
    ) -> Result<Vec<KnowledgeHit>> {
        let mut sql = String::from(
            "SELECT id, title, body, kind, state, active, superseded_by, updated_at \
             FROM memories \
             WHERE workspace_id = ? \
               AND forgotten_at IS NULL \
               AND state != 'suggested'",
        );
        if !access.is_root {
            sql.push_str(" AND (visibility = 'shared' OR created_by = ?)");
        }
        if !include_superseded {
            sql.push_str(" AND state = 'accepted' AND active = 1 AND superseded_by IS NULL");
        }
        let search_terms: Vec<String> = if tokens.is_empty() {
            vec![query_lc.to_string()]
        } else {
            tokens.iter().take(6).cloned().collect()
        };
        sql.push_str(" AND (");
        for (idx, _) in search_terms.iter().enumerate() {
            if idx > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str(
                "(lower(title) LIKE ? ESCAPE '\\' OR lower(body) LIKE ? ESCAPE '\\' \
                  OR lower(tags_json) LIKE ? ESCAPE '\\')",
            );
        }
        sql.push_str(") ORDER BY updated_at DESC LIMIT ?");

        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(ws);
        if !access.is_root {
            q = q.bind(&access.user_id);
        }
        for term in &search_terms {
            let pat = format!("%{}%", like_escape(term));
            q = q.bind(pat.clone()).bind(pat.clone()).bind(pat);
        }
        let rows = q
            .bind(per_source as i64)
            .fetch_all(self.store().pool())
            .await
            .map_err(|e| Error::Internal(format!("knowledge.search.memory: {e}")))?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let id: String = r.get("id");
            let title: String = r.get("title");
            let body: String = r.get("body");
            let state: String = r.get("state");
            let active: bool = r.get::<i64, _>("active") != 0;
            let raw_sup: Option<String> = r.get("superseded_by");
            let updated_at: String = r.get("updated_at");

            let superseded_by = raw_sup
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(normalize_memory_ref);
            let status = if superseded_by.is_some()
                || !active
                || matches!(state.as_str(), "stale" | "contradicted")
            {
                KnowledgeStatus::Superseded
            } else {
                KnowledgeStatus::Current
            };
            let snippet = build_excerpt(&body, tokens);
            let score = score_text_match(query_lc, tokens, &title, &body);
            out.push(KnowledgeHit {
                source: KnowledgeSource::Memory,
                uri: format!("otto://memory/{id}"),
                id,
                vault_id: None,
                title,
                snippet,
                status,
                superseded_by,
                supersedes: Vec::new(),
                updated_at,
                score,
            });
        }
        Ok(out)
    }

    async fn search_knowledge_design(
        &self,
        ws: &str,
        query_lc: &str,
        tokens: &[String],
        include_superseded: bool,
        per_source: usize,
        access: &KnowledgeAccess,
    ) -> Result<Vec<KnowledgeHit>> {
        let mut sql = String::from(
            "SELECT id, title, studio, format, status, approved_version_id, \
                    tags_json, meta_json, created_by, updated_at \
             FROM design_artifacts \
             WHERE workspace_id = ?",
        );
        if !access.is_root {
            // Unapproved drafts and private artifacts are only visible to their
            // creator (or root).
            sql.push_str(
                " AND (status IN ('approved', 'shipped', 'archived') OR created_by = ?) \
                  AND (lower(COALESCE(json_extract(meta_json, '$.visibility'), 'shared')) != 'private' \
                       OR created_by = ?)",
            );
        }
        if !include_superseded {
            sql.push_str(
                " AND status != 'archived' \
                  AND json_extract(meta_json, '$.superseded_by') IS NULL",
            );
        }
        let search_terms: Vec<String> = if tokens.is_empty() {
            vec![query_lc.to_string()]
        } else {
            tokens.iter().take(6).cloned().collect()
        };
        sql.push_str(" AND (");
        for (idx, _) in search_terms.iter().enumerate() {
            if idx > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str(
                "(lower(title) LIKE ? ESCAPE '\\' OR lower(tags_json) LIKE ? ESCAPE '\\' \
                  OR lower(meta_json) LIKE ? ESCAPE '\\')",
            );
        }
        sql.push_str(") ORDER BY updated_at DESC LIMIT ?");

        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(ws);
        if !access.is_root {
            q = q.bind(&access.user_id).bind(&access.user_id);
        }
        for term in &search_terms {
            let pat = format!("%{}%", like_escape(term));
            q = q.bind(pat.clone()).bind(pat.clone()).bind(pat);
        }
        let rows = q
            .bind(per_source as i64)
            .fetch_all(self.store().pool())
            .await
            .map_err(|e| Error::Internal(format!("knowledge.search.design: {e}")))?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let id: String = r.get("id");
            let title: String = r.get("title");
            let studio: String = r.get("studio");
            let format: String = r.get("format");
            let raw_status: String = r.get("status");
            let approved_version_id: Option<String> = r.get("approved_version_id");
            let meta_json: String = r.get("meta_json");
            let updated_at: String = r.get("updated_at");
            let meta: serde_json::Value =
                serde_json::from_str(&meta_json).unwrap_or(serde_json::Value::Null);

            let mut superseded_by =
                fm_string(&meta, "superseded_by").map(|s| normalize_design_ref(&s));
            if superseded_by.is_none() {
                // Check typed `design_links` for an incoming `supersedes` edge.
                let incoming: Option<String> = sqlx::query_scalar(
                    "SELECT src_artifact_id FROM design_links \
                     WHERE dst_kind = 'artifact' AND dst_id = ? AND rel = 'supersedes' LIMIT 1",
                )
                .bind(&id)
                .fetch_optional(self.store().pool())
                .await
                .ok()
                .flatten();
                if let Some(rep_id) = incoming {
                    superseded_by = Some(normalize_design_ref(&rep_id));
                }
            }

            let supersedes: Vec<String> = fm_string_list(&meta, "supersedes")
                .into_iter()
                .map(|s| normalize_design_ref(&s))
                .collect();

            let status = if superseded_by.is_some()
                || raw_status.eq_ignore_ascii_case("archived")
                || fm_string(&meta, "decision_status")
                    .is_some_and(|s| s.eq_ignore_ascii_case("superseded"))
            {
                KnowledgeStatus::Superseded
            } else {
                KnowledgeStatus::Current
            };
            if !include_superseded && status == KnowledgeStatus::Superseded {
                continue;
            }

            let summary = fm_string(&meta, "summary")
                .or_else(|| fm_string(&meta, "decision"))
                .or_else(|| fm_string(&meta, "description"))
                .unwrap_or_else(|| format!("{studio} · {format} · {raw_status}"));
            let snippet = build_excerpt(&summary, tokens);
            let uri = if approved_version_id.is_some() {
                format!("otto://design/{id}@approved")
            } else {
                format!("otto://design/{id}")
            };
            let score = score_text_match(query_lc, tokens, &title, &summary);
            out.push(KnowledgeHit {
                source: KnowledgeSource::Design,
                uri,
                id,
                vault_id: None,
                title,
                snippet,
                status,
                superseded_by,
                supersedes,
                updated_at,
                score,
            });
        }
        Ok(out)
    }

    /// Resolve a `superseded_by` target URI ONLY if the caller is authorized
    /// for its source and allowed by per-record visibility rules. Returns
    /// `Ok(None)` for restricted or missing targets (never leaks title/snippet).
    async fn resolve_permitted_replacement(
        self: &Arc<Self>,
        ws: &str,
        access: &KnowledgeAccess,
        target_uri: &str,
        tokens: &[String],
    ) -> Result<Option<KnowledgeHit>> {
        let Some(uri) = parse_otto_uri(target_uri) else {
            return Ok(None);
        };
        match uri.kind {
            OttoUriKind::Vault => {
                if !access.can_vault {
                    return Ok(None);
                }
                let (Some(vid), Some(raw_rel)) = (uri.vault_id, uri.path.as_deref()) else {
                    return Ok(None);
                };
                let vault_notes = self
                    .store()
                    .all_note_frontmatters(vid)
                    .await
                    .unwrap_or_default();
                let ix = ResolveIndex::new(vault_notes.into_iter().map(|(p, _, _, _)| p));
                let rel_owned = match self.store().note_meta(vid, raw_rel).await {
                    Ok(_) => raw_rel.to_string(),
                    Err(_) => {
                        let cleaned = strip_wiki_target(raw_rel);
                        match ix.resolve("", cleaned) {
                            Some(resolved) => resolved,
                            None => return Ok(None),
                        }
                    }
                };
                let rel = rel_owned.as_str();
                let Ok(meta) = self.store().note_meta(vid, rel).await else {
                    return Ok(None);
                };
                if !vault_note_visible(&meta.frontmatter, access) {
                    return Ok(None);
                }
                let fm_status = fm_string(&meta.frontmatter, "status")
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let next_sup = resolve_frontmatter_superseded_by(vid, rel, &meta.frontmatter, &ix);
                let status = if next_sup.is_some()
                    || matches!(fm_status.as_str(), "deprecated" | "superseded" | "archived")
                {
                    KnowledgeStatus::Superseded
                } else {
                    KnowledgeStatus::Current
                };
                let updated_at = meta
                    .frontmatter
                    .get("generated")
                    .and_then(|g| g.get("at"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .or_else(|| fm_string(&meta.frontmatter, "timestamp"))
                    .unwrap_or_default();
                Ok(Some(KnowledgeHit {
                    source: KnowledgeSource::Vault,
                    uri: format!("otto://vault/{vid}/{rel}"),
                    id: format!("{vid}:{rel}"),
                    vault_id: Some(vid),
                    title: meta.title,
                    snippet: meta.description.unwrap_or_default(),
                    status,
                    superseded_by: next_sup,
                    supersedes: fm_string_list(&meta.frontmatter, "supersedes")
                        .into_iter()
                        .map(|r| normalize_vault_ref(vid, rel, &r, Some(&ix)))
                        .collect(),
                    updated_at,
                    score: 1.0,
                }))
            }
            OttoUriKind::Memory => {
                if !access.can_memory {
                    return Ok(None);
                }
                let mut sql = String::from(
                    "SELECT id, title, body, state, active, superseded_by, updated_at \
                     FROM memories \
                     WHERE id = ? AND workspace_id = ? \
                       AND forgotten_at IS NULL AND state != 'suggested'",
                );
                if !access.is_root {
                    sql.push_str(" AND (visibility = 'shared' OR created_by = ?)");
                }
                let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(&uri.id)
                    .bind(ws);
                if !access.is_root {
                    q = q.bind(&access.user_id);
                }
                let Some(r) = q
                    .fetch_optional(self.store().pool())
                    .await
                    .map_err(|e| Error::Internal(format!("knowledge.replacement.memory: {e}")))?
                else {
                    return Ok(None);
                };
                let id: String = r.get("id");
                let title: String = r.get("title");
                let body: String = r.get("body");
                let state: String = r.get("state");
                let active: bool = r.get::<i64, _>("active") != 0;
                let raw_sup: Option<String> = r.get("superseded_by");
                let updated_at: String = r.get("updated_at");
                let superseded_by = raw_sup
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(normalize_memory_ref);
                let status = if superseded_by.is_some()
                    || !active
                    || matches!(state.as_str(), "stale" | "contradicted")
                {
                    KnowledgeStatus::Superseded
                } else {
                    KnowledgeStatus::Current
                };
                Ok(Some(KnowledgeHit {
                    source: KnowledgeSource::Memory,
                    uri: format!("otto://memory/{id}"),
                    id,
                    vault_id: None,
                    title,
                    snippet: build_excerpt(&body, tokens),
                    status,
                    superseded_by,
                    supersedes: Vec::new(),
                    updated_at,
                    score: 1.0,
                }))
            }
            OttoUriKind::Design => {
                if !access.can_design {
                    return Ok(None);
                }
                let mut sql = String::from(
                    "SELECT id, title, studio, format, status, approved_version_id, \
                            meta_json, updated_at \
                     FROM design_artifacts \
                     WHERE id = ? AND workspace_id = ?",
                );
                if !access.is_root {
                    sql.push_str(
                        " AND (status IN ('approved', 'shipped', 'archived') OR created_by = ?) \
                          AND (lower(COALESCE(json_extract(meta_json, '$.visibility'), 'shared')) != 'private' \
                               OR created_by = ?)",
                    );
                }
                let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(&uri.id)
                    .bind(ws);
                if !access.is_root {
                    q = q.bind(&access.user_id).bind(&access.user_id);
                }
                let Some(r) = q
                    .fetch_optional(self.store().pool())
                    .await
                    .map_err(|e| Error::Internal(format!("knowledge.replacement.design: {e}")))?
                else {
                    return Ok(None);
                };
                let id: String = r.get("id");
                let title: String = r.get("title");
                let studio: String = r.get("studio");
                let format: String = r.get("format");
                let raw_status: String = r.get("status");
                let approved_version_id: Option<String> = r.get("approved_version_id");
                let meta_json: String = r.get("meta_json");
                let updated_at: String = r.get("updated_at");
                let meta: serde_json::Value =
                    serde_json::from_str(&meta_json).unwrap_or(serde_json::Value::Null);
                let next_sup = fm_string(&meta, "superseded_by").map(|s| normalize_design_ref(&s));
                let status = if next_sup.is_some() || raw_status.eq_ignore_ascii_case("archived") {
                    KnowledgeStatus::Superseded
                } else {
                    KnowledgeStatus::Current
                };
                let summary = fm_string(&meta, "summary")
                    .or_else(|| fm_string(&meta, "decision"))
                    .or_else(|| fm_string(&meta, "description"))
                    .unwrap_or_else(|| format!("{studio} · {format} · {raw_status}"));
                let canon = if approved_version_id.is_some() {
                    format!("otto://design/{id}@approved")
                } else {
                    format!("otto://design/{id}")
                };
                Ok(Some(KnowledgeHit {
                    source: KnowledgeSource::Design,
                    uri: canon,
                    id,
                    vault_id: None,
                    title,
                    snippet: build_excerpt(&summary, tokens),
                    status,
                    superseded_by: next_sup,
                    supersedes: fm_string_list(&meta, "supersedes")
                        .into_iter()
                        .map(|s| normalize_design_ref(&s))
                        .collect(),
                    updated_at,
                    score: 1.0,
                }))
            }
            OttoUriKind::Story | OttoUriKind::Canvas => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn seed_workspace(pool: &DbPool, ws: &str) {
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(ws)
        .bind("Test WS")
        .bind("/tmp")
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_memory(
        pool: &DbPool,
        ws: &str,
        id: &str,
        title: &str,
        body: &str,
        visibility: &str,
        state: &str,
        active: bool,
        superseded_by: Option<&str>,
        created_by: &str,
    ) {
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO memories \
             (id, workspace_id, collection, record_type, scope, kind, title, body, \
              source_kind, content_hash, active, superseded_by, created_by, created_at, \
              updated_at, visibility, state) \
             VALUES (?, ?, 'product', 'item', 'workspace', 'decision', ?, ?, \
                     'manual', ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(ws)
        .bind(title)
        .bind(body)
        .bind(format!("hash-{id}"))
        .bind(active as i64)
        .bind(superseded_by)
        .bind(created_by)
        .bind(&now)
        .bind(&now)
        .bind(visibility)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_design(
        pool: &DbPool,
        ws: &str,
        id: &str,
        title: &str,
        status: &str,
        approved_version_id: Option<&str>,
        meta_json: &str,
        created_by: &str,
    ) {
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO design_artifacts \
             (id, workspace_id, studio, format, mime, title, status, approved_version_id, \
              meta_json, created_by, created_at, updated_at) \
             VALUES (?, ?, 'frames', 'html', 'text/html', ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(ws)
        .bind(title)
        .bind(status)
        .bind(approved_version_id)
        .bind(meta_json)
        .bind(created_by)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }

    /// OT-31.26 verify: Find a superseded decision and its current replacement
    /// from one query. Rank the current source first and reveal no title or
    /// snippet from a restricted record.
    #[tokio::test]
    async fn unified_search_ranks_current_before_superseded_and_enforces_source_and_record_permissions(
    ) {
        let pool = otto_state::db::test_pool().await;
        seed_workspace(&pool, "ws-k").await;
        let e = Arc::new(VaultEngine::new(pool.clone()));
        let dir = tempfile::tempdir().unwrap();

        // Vault note: superseded ADR-001 pointing to current approved Design decision!
        std::fs::write(
            dir.path().join("adr-001-session-tokens.md"),
            "---\n\
type: Decision\n\
title: ADR-001 Legacy Session Tokens\n\
description: Superseded cookie token architecture for checkout.\n\
status: superseded\n\
superseded_by: otto://design/art-token-v2@approved\n\
generated:\n\
  by: human:alice\n\
  at: 2026-01-10T10:00:00Z\n\
---\n\
Legacy checkout token architecture using opaque cookies.\n",
        )
        .unwrap();

        // Restricted Vault note (private to Bob).
        std::fs::write(
            dir.path().join("bob-private-tokens.md"),
            "---\n\
type: Decision\n\
title: TOPSECRET_VAULT_TOKEN_KEY\n\
visibility: private\n\
created_by: user-bob\n\
---\n\
Confidential checkout token rotation key owned by Bob.\n",
        )
        .unwrap();

        let vid = e
            .store()
            .create_vault("ws-k", "Knowledge", dir.path().to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(vid).await.unwrap();

        // Approved current memory + superseded memory + Bob's private memory + unapproved suggested memory.
        insert_memory(
            &pool,
            "ws-k",
            "mem-old",
            "Checkout Token Cookie Policy v1",
            "Old checkout token policy superseded by v2.",
            "shared",
            "contradicted",
            false,
            Some("mem-new"),
            "user-alice",
        )
        .await;
        insert_memory(
            &pool,
            "ws-k",
            "mem-new",
            "Checkout Token Short-Lived JWT Policy v2",
            "Current approved checkout token standard using 15m JWTs.",
            "shared",
            "accepted",
            true,
            None,
            "user-alice",
        )
        .await;
        insert_memory(
            &pool,
            "ws-k",
            "mem-private-bob",
            "TOPSECRET_MEMORY_BOB",
            "Bob's private checkout token secret snippet.",
            "private",
            "accepted",
            true,
            None,
            "user-bob",
        )
        .await;
        insert_memory(
            &pool,
            "ws-k",
            "mem-suggested",
            "UNAPPROVED_SUGGESTED_MEMORY",
            "Auto-ingested checkout token draft awaiting review.",
            "shared",
            "suggested",
            true,
            None,
            "user-alice",
        )
        .await;

        // Approved Design decision (current replacement) + Bob's private draft Design artifact.
        insert_design(
            &pool,
            "ws-k",
            "art-token-v2",
            "Checkout Token Architecture v2",
            "approved",
            Some("ver-2"),
            r#"{"summary":"Current approved checkout token architecture replacing ADR-001.","supersedes":["otto://vault/1/adr-001-session-tokens.md"]}"#,
            "user-alice",
        )
        .await;
        insert_design(
            &pool,
            "ws-k",
            "art-draft-bob",
            "TOPSECRET_DESIGN_DRAFT_BOB",
            "draft",
            None,
            r#"{"summary":"Confidential checkout token draft by Bob.","visibility":"private"}"#,
            "user-bob",
        )
        .await;

        let req = KnowledgeSearchReq {
            query: "checkout token".into(),
            ..Default::default()
        };

        // Case 1: Alice has Vault + Memory + Design read access.
        let alice_all = KnowledgeAccess {
            user_id: "user-alice".into(),
            is_root: false,
            can_vault: true,
            can_memory: true,
            can_design: true,
        };
        let resp = e.search_knowledge("ws-k", &alice_all, &req).await.unwrap();
        assert!(resp.restricted_sources.is_empty());
        assert_eq!(resp.searched_sources.len(), 3);

        // Must find BOTH current replacements AND superseded decisions!
        let uris: Vec<&str> = resp.hits.iter().map(|h| h.uri.as_str()).collect();
        assert!(
            uris.contains(&"otto://design/art-token-v2@approved"),
            "current design replacement found: {uris:?}"
        );
        assert!(
            uris.contains(&"otto://memory/mem-new"),
            "current approved memory found: {uris:?}"
        );
        assert!(
            uris.iter()
                .any(|u| u.ends_with("/adr-001-session-tokens.md")),
            "superseded vault ADR found: {uris:?}"
        );
        assert!(
            uris.contains(&"otto://memory/mem-old"),
            "superseded memory found: {uris:?}"
        );

        // Current sources MUST rank strictly before ALL superseded decisions!
        let first_superseded = resp
            .hits
            .iter()
            .position(|h| h.status == KnowledgeStatus::Superseded)
            .expect("superseded hit present");
        let last_current = resp
            .hits
            .iter()
            .rposition(|h| h.status == KnowledgeStatus::Current)
            .expect("current hit present");
        assert!(
            last_current < first_superseded,
            "all current records must rank before superseded records: {:?}",
            resp.hits
                .iter()
                .map(|h| (&h.uri, h.status))
                .collect::<Vec<_>>()
        );

        // Zero leakage of Bob's private Vault note, Bob's private Memory,
        // Bob's private Design draft, or unapproved `suggested` Memory!
        let serialized = serde_json::to_string(&resp).unwrap();
        for forbidden in [
            "TOPSECRET_VAULT_TOKEN_KEY",
            "TOPSECRET_MEMORY_BOB",
            "Bob's private checkout token secret snippet",
            "UNAPPROVED_SUGGESTED_MEMORY",
            "TOPSECRET_DESIGN_DRAFT_BOB",
            "Confidential checkout token draft by Bob",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "restricted content leaked: {forbidden}"
            );
        }

        // Case 2: Charlie has Product (Vault + Memory) ONLY — NO Design permission!
        let charlie_no_design = KnowledgeAccess {
            user_id: "user-charlie".into(),
            is_root: false,
            can_vault: true,
            can_memory: true,
            can_design: false,
        };
        let resp_no_design = e
            .search_knowledge("ws-k", &charlie_no_design, &req)
            .await
            .unwrap();
        assert_eq!(
            resp_no_design.restricted_sources,
            vec![KnowledgeSource::Design]
        );
        assert!(
            resp_no_design
                .hits
                .iter()
                .all(|h| h.source != KnowledgeSource::Design),
            "Design source must never be queried or returned without Design permission"
        );
        let serialized_no_design = serde_json::to_string(&resp_no_design).unwrap();
        assert!(
            !serialized_no_design.contains("Checkout Token Architecture v2"),
            "restricted Design title must not leak even via superseded_by follow-up"
        );
        assert!(
            !serialized_no_design.contains("Current approved checkout token architecture"),
            "restricted Design snippet must not leak"
        );
    }

    #[tokio::test]
    async fn ot_31_26_superseded_search_tracks_renamed_replacement_with_visibility() {
        let tmp = tempfile::tempdir().unwrap();
        let vault_root = tmp.path().join("vault");
        std::fs::create_dir_all(&vault_root).unwrap();
        std::fs::write(
            vault_root.join("old.md"),
            "---\ntitle: Legacy Ledger\n---\n# Legacy Ledger\nUses legacy_only_zxq_token algorithm.\n",
        )
        .unwrap();
        std::fs::write(
            vault_root.join("new.md"),
            "---\ntitle: Modern Ledger\n---\n# Modern Ledger\nUses modern settlement flow.\n",
        )
        .unwrap();
        std::fs::write(
            vault_root.join("old-secret.md"),
            "---\ntitle: Legacy Secret Policy\n---\n# Legacy Secret Policy\nContains restricted_only_qwp_marker.\n",
        )
        .unwrap();
        std::fs::write(
            vault_root.join("secret-new.md"),
            "---\ntitle: Private Modern Policy\nvisibility: private\ncreated_by: user-owner\n---\n# Private Modern Policy\nTop secret replacement details.\n",
        )
        .unwrap();

        let pool = otto_state::db::test_pool().await;
        seed_workspace(&pool, "ws-ren").await;
        let e = Arc::new(VaultEngine::new(pool.clone()));
        let vid = e
            .store()
            .create_vault("ws-ren", "Docs", vault_root.to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(vid).await.unwrap();
        struct VaultRef {
            id: i64,
        }
        let v = VaultRef { id: vid };

        // 1. Supersede old.md -> new.md, then rename new.md -> current.md.
        e.mark_decision_superseded(
            "ws-ren",
            v.id,
            &crate::types::SupersedeDecisionReq {
                archived_path: "old.md".into(),
                replacement_path: "new.md".into(),
                reason: Some("migrated".into()),
                if_hash: None,
            },
        )
        .await
        .unwrap();
        e.rename("ws-ren", v.id, "new.md", "current.md")
            .await
            .unwrap();

        // Verify canonical `superseded_by_uri` was kept synchronized on rename.
        let old_note = e.note("ws-ren", v.id, "old.md").await.unwrap();
        assert!(
            old_note.raw.contains(&format!(
                "superseded_by_uri: otto://vault/{}/current.md",
                v.id
            )),
            "expected synchronized superseded_by_uri after rename, got:\n{}",
            old_note.raw
        );

        let reader = KnowledgeAccess {
            user_id: "user-reader".into(),
            is_root: false,
            can_vault: true,
            can_memory: false,
            can_design: false,
        };
        let resp = e
            .search_knowledge(
                "ws-ren",
                &reader,
                &KnowledgeSearchReq {
                    query: "legacy_only_zxq_token".into(),
                    sources: vec![KnowledgeSource::Vault],
                    vault_id: Some(v.id),
                    limit: 10,
                    include_superseded: Some(true),
                },
            )
            .await
            .unwrap();
        assert!(
            resp.hits.len() >= 2,
            "expected current.md + old.md, got {:?}",
            resp.hits
        );
        assert_eq!(
            resp.hits[0].uri,
            format!("otto://vault/{}/current.md", v.id)
        );
        assert_eq!(resp.hits[0].status, KnowledgeStatus::Current);
        assert_eq!(resp.hits[1].uri, format!("otto://vault/{}/old.md", v.id));
        assert_eq!(resp.hits[1].status, KnowledgeStatus::Superseded);

        // 2. Also test stale `superseded_by_uri` fallback when `superseded_by` points to `current.md`.
        let stale_raw = old_note.raw.replace(
            &format!("otto://vault/{}/current.md", v.id),
            &format!("otto://vault/{}/new.md", v.id),
        );
        e.write_note_opts("ws-ren", v.id, "old.md", &stale_raw, None, false)
            .await
            .unwrap();
        let resp_stale_fallback = e
            .search_knowledge(
                "ws-ren",
                &reader,
                &KnowledgeSearchReq {
                    query: "legacy_only_zxq_token".into(),
                    sources: vec![KnowledgeSource::Vault],
                    vault_id: Some(v.id),
                    limit: 10,
                    include_superseded: Some(true),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            resp_stale_fallback.hits[0].uri,
            format!("otto://vault/{}/current.md", v.id)
        );
        assert_eq!(resp_stale_fallback.hits[0].status, KnowledgeStatus::Current);

        // 3. Restricted replacement: supersede old-secret.md -> secret-new.md, rename -> secret-current.md.
        e.mark_decision_superseded(
            "ws-ren",
            v.id,
            &crate::types::SupersedeDecisionReq {
                archived_path: "old-secret.md".into(),
                replacement_path: "secret-new.md".into(),
                reason: None,
                if_hash: None,
            },
        )
        .await
        .unwrap();
        e.rename("ws-ren", v.id, "secret-new.md", "secret-current.md")
            .await
            .unwrap();

        // Non-owner searching old-only term MUST NOT receive or leak secret-current.md!
        let resp_restricted = e
            .search_knowledge(
                "ws-ren",
                &reader,
                &KnowledgeSearchReq {
                    query: "restricted_only_qwp_marker".into(),
                    sources: vec![KnowledgeSource::Vault],
                    vault_id: Some(v.id),
                    limit: 10,
                    include_superseded: Some(true),
                },
            )
            .await
            .unwrap();
        let dumped = serde_json::to_string(&resp_restricted).unwrap();
        assert!(
            !dumped.contains("Private Modern Policy")
                && !dumped.contains("Top secret replacement details"),
            "restricted renamed replacement leaked to non-owner: {dumped}"
        );
        assert!(resp_restricted
            .hits
            .iter()
            .all(|h| !h.uri.ends_with("secret-current.md")));

        // Owner searching old-only term DOES surface secret-current.md ranked first.
        let owner = KnowledgeAccess {
            user_id: "user-owner".into(),
            is_root: false,
            can_vault: true,
            can_memory: false,
            can_design: false,
        };
        let resp_owner = e
            .search_knowledge(
                "ws-ren",
                &owner,
                &KnowledgeSearchReq {
                    query: "restricted_only_qwp_marker".into(),
                    sources: vec![KnowledgeSource::Vault],
                    vault_id: Some(v.id),
                    limit: 10,
                    include_superseded: Some(true),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            resp_owner.hits[0].uri,
            format!("otto://vault/{}/secret-current.md", v.id)
        );
        assert_eq!(resp_owner.hits[0].status, KnowledgeStatus::Current);
    }
}
