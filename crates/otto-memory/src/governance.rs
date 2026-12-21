//! Vault governance: lifecycle state transitions, soft-delete with undo tokens,
//! merge (N→1 with provenance), split (1→N with provenance), and governed import
//! of AGENTS.md / CLAUDE.md / .cursorrules text into tagged memories.

use std::path::Path;

use otto_core::{new_id, Error, Result};
use otto_state::memory::{ListFilter, Scope};
use otto_state::GovernedImport;

use crate::freshness::{
    self, CodeRefSnapshot, FreshnessVerdict, InvalidationReason, QuarantineReport,
    QuarantinedMemory,
};
use crate::service::MemoryService;
use crate::types::{kind, Memory, NewMemory};

// ---------------------------------------------------------------------------
// Valid lifecycle states
// ---------------------------------------------------------------------------

/// The valid lifecycle states for a memory.
pub const STATE_SUGGESTED: &str = "suggested";
pub const STATE_ACCEPTED: &str = "accepted";
pub const STATE_STALE: &str = "stale";
pub const STATE_CONTRADICTED: &str = "contradicted";
/// Quarantined: invalidated by code changes (deleted/modified file or renamed
/// API symbol) and excluded from automatic recall pending human review
/// (OT-07.03).
pub const STATE_QUARANTINED: &str = "quarantined";

/// Every valid state, so the validator cannot drift from the constants.
const STATES: [&str; 5] = [
    STATE_SUGGESTED,
    STATE_ACCEPTED,
    STATE_STALE,
    STATE_CONTRADICTED,
    STATE_QUARANTINED,
];

fn is_valid_state(s: &str) -> bool {
    STATES.contains(&s)
}

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

/// Request to set a memory's lifecycle state.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SetStateReq {
    pub state: String,
}

/// Response from `forget`: carries the undo token the client must present to
/// restore the memory within the retention window.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ForgetResp {
    pub undo_token: String,
}

/// Request to undo a forget.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UndoForgetReq {
    pub undo_token: String,
}

/// Request to merge N memories into one. The `body` of the new memory is the
/// caller-supplied text; its kind, collection, and scope are inherited from the
/// first source memory.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MergeReq {
    /// IDs of the source memories (2 or more).
    pub ids: Vec<String>,
    /// Title of the resulting merged memory.
    pub title: String,
    /// Body of the resulting merged memory.
    pub body: String,
}

/// Response from merge: the single resulting memory.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MergeResp {
    pub memory: Memory,
}

/// A single part in a split request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitPart {
    pub title: String,
    pub body: String,
}

/// Request to split one memory into N parts.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitReq {
    /// The parts to create (2 or more).
    pub parts: Vec<SplitPart>,
}

/// Response from split: the N child memories.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitResp {
    pub memories: Vec<Memory>,
}

/// Kind values for the import endpoint.
pub mod import_kind {
    pub const AGENTS_MD: &str = "agents-md";
    pub const CLAUDE_MD: &str = "claude-md";
    pub const CURSORRULES: &str = "cursorrules";
    pub const CUSTOM: &str = "custom";
}

/// Request to import a governance file into memories.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ImportReq {
    /// One of `agents-md`, `claude-md`, `cursorrules`, or `custom`.
    pub kind: String,
    /// Raw text content of the file to parse.
    pub content: String,
    /// Optional human-readable label (e.g. file path). Defaults to the kind.
    #[serde(default)]
    pub label: Option<String>,
}

/// Response from import: the number of memories created.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ImportResp {
    pub imported: usize,
    pub import_id: String,
}

// ---------------------------------------------------------------------------
// MemoryService governance extension
// ---------------------------------------------------------------------------

impl MemoryService {
    /// Transition a memory's lifecycle state. Only the four valid values are
    /// accepted; everything else is a 400 Bad Request.
    pub async fn set_state(&self, ws: &str, id: &str, state: &str) -> Result<Memory> {
        if !is_valid_state(state) {
            return Err(Error::Invalid(format!(
                "invalid state '{}'; must be one of suggested|accepted|stale|contradicted|quarantined",
                state
            )));
        }
        if let Some(r) = self.remote_client() {
            return r.set_state(ws, id, state).await;
        }
        self.repo().set_state(ws, id, state).await
    }

    /// Soft-delete a memory, returning an opaque `undo_token`. The memory is
    /// marked `active=0` and `state=stale`; it is NOT permanently removed.
    /// Presenting the token to `undo_forget` within the retention window restores it.
    pub async fn soft_forget(&self, ws: &str, id: &str) -> Result<ForgetResp> {
        if let Some(r) = self.remote_client() {
            return r.soft_forget(ws, id).await;
        }
        let token = self.repo().soft_forget(ws, id).await?;
        Ok(ForgetResp { undo_token: token })
    }

    /// Undo a soft-delete using the token returned by `soft_forget`. Restores
    /// the memory to `active=1` and clears the token (single-use).
    pub async fn undo_forget(&self, ws: &str, undo_token: &str) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "unscoped undo_forget requires a memory id on a remote backend; use undo_forget_id"
                    .into(),
            ));
        }
        self.repo().undo_forget(ws, undo_token).await
    }

    /// [`Self::undo_forget`] that only restores memory `id` (the
    /// `/memory/{mid}/forget/undo` route): a token naming another row is 404.
    pub async fn undo_forget_id(&self, ws: &str, id: &str, undo_token: &str) -> Result<Memory> {
        if let Some(r) = self.remote_client() {
            return r.undo_forget_id(ws, id, undo_token).await;
        }
        self.repo()
            .undo_forget_scoped(ws, Some(id), undo_token)
            .await
    }

    /// Merge N source memories into one. The resulting memory inherits the
    /// collection, scope, and story_id of the first source. Source memories are
    /// marked `contradicted`. Returns the new merged memory.
    pub async fn merge(&self, ws: &str, by: &str, mut req: MergeReq) -> Result<Memory> {
        // A repeated id is one source, not two.
        let mut seen = std::collections::HashSet::new();
        req.ids.retain(|id| seen.insert(id.clone()));
        if req.ids.len() < 2 {
            return Err(Error::Invalid(
                "merge requires at least 2 source memories".into(),
            ));
        }
        if let Some(r) = self.remote_client() {
            return r.merge(ws, &req).await.map(|resp| resp.memory);
        }
        // Batch-load all source memories once to inherit metadata and validate
        // visibility/existence without N point queries.
        // A merge must not widen the visibility of any source, including a
        // private row appearing after a shared first row.
        let sources = self.repo().get_many(ws, &req.ids).await?;
        let by_id: std::collections::HashMap<&str, &Memory> =
            sources.iter().map(|m| (m.id.as_str(), m)).collect();
        let Some((first_id, rest_ids)) = req.ids.split_first() else {
            return Err(Error::Invalid(
                "merge requires at least 2 source memories".into(),
            ));
        };
        let first = by_id
            .get(first_id.as_str())
            .copied()
            .ok_or_else(|| Error::NotFound("memory".into()))?;
        let mut ordered_sources: Vec<&Memory> = Vec::with_capacity(req.ids.len());
        ordered_sources.push(first);
        let mut visibility = first.visibility.clone();
        for id in rest_ids {
            let src = by_id
                .get(id.as_str())
                .copied()
                .ok_or_else(|| Error::NotFound("memory".into()))?;
            if src.visibility != "shared" {
                visibility = "private".into();
            }
            ordered_sources.push(src);
        }

        // OT-07.07: If any source is private, the merged memory is private and
        // MUST NOT carry canonical tags or canonical provenance metadata.
        let mut merged_tags: Vec<String> = Vec::new();
        let mut merged_entities: Vec<String> = Vec::new();
        for src in &ordered_sources {
            for t in &src.tags {
                if visibility != "shared" && t.eq_ignore_ascii_case("canonical") {
                    continue;
                }
                if !merged_tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                    merged_tags.push(t.clone());
                }
            }
            for e in &src.entities {
                if !merged_entities.iter().any(|x| x.eq_ignore_ascii_case(e)) {
                    merged_entities.push(e.clone());
                }
            }
        }

        // Create (or deduplicate into) the merged memory row.
        let new_mem = NewMemory {
            collection: first.collection.clone(),
            record_type: "item".into(),
            scope: first.scope,
            story_id: first.story_id.clone(),
            kind: first.kind.clone(),
            title: req.title,
            body: req.body,
            entities: merged_entities,
            tags: merged_tags.clone(),
            source_kind: "manual".into(),
            source_ref: first.source_ref.clone(),
            refs: vec![],
            confidence: Some(first.confidence),
            salience: Some(first.salience),
            visibility: visibility.clone(),
        };
        let mut created = self.save_detailed(ws, by, vec![new_mem]).await?;
        let (merged, outcome) = created.remove(0);

        // OT-07.22 + OT-07.07: When save deduplicated onto an already-live
        // destination row (e.g. a second merge whose body matches an earlier
        // merged record C), NEVER overwrite C's prior decision_history or
        // widen visibility! Union C's existing history with the new sources.
        let destination_is_separate_existing =
            !outcome.is_new() && !req.ids.iter().any(|id| id == &merged.id);
        if destination_is_separate_existing
            && merged.visibility != "shared"
            && merged.created_by != by
        {
            return Err(Error::Conflict(
                "merged body collides with an existing private memory owned by another user".into(),
            ));
        }

        let final_visibility = if visibility != "shared" || merged.visibility != "shared" {
            "private"
        } else {
            "shared"
        };

        let mut history_sources: Vec<&Memory> = ordered_sources;
        if destination_is_separate_existing {
            history_sources.push(&merged);
        }

        // OT-07.22: Preserve full chronological decision history across all
        // merged notes (including any prior chained merge histories and any
        // deduplicated existing destination's prior history).
        // OT-07.07: Omit canonical metadata whenever the merged result is private.
        let provenance = crate::curate::build_merged_decision_history_for_visibility(
            &history_sources,
            by,
            &crate::curate::now_rfc3339(),
            final_visibility,
        );
        let prov_str = provenance.to_string();

        // Record provenance on the merged row + mark sources contradicted.
        // Save deduplicates: when the merged text equals a source (after
        // normalisation) `merged` IS that source, and `record_merge` keeps it
        // active instead of superseding it by itself (S7-02).
        self.repo()
            .record_merge(ws, &merged.id, &req.ids, &prov_str)
            .await?;

        // If the destination already existed and must now be private (or needs
        // canonical tag stripped / tags unioned), enforce visibility & tags
        // atomically so a mixed-visibility merge can never remain shared/canonical.
        if destination_is_separate_existing || final_visibility != "shared" {
            let mut combined_tags = merged_tags;
            for t in &merged.tags {
                if final_visibility != "shared" && t.eq_ignore_ascii_case("canonical") {
                    continue;
                }
                if !combined_tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                    combined_tags.push(t.clone());
                }
            }
            if final_visibility != "shared" {
                combined_tags.retain(|t| !t.eq_ignore_ascii_case("canonical"));
            }
            let tags_json = serde_json::to_string(&combined_tags)
                .map_err(|e| Error::Internal(format!("memory.merge tags json: {e}")))?;
            sqlx::query(
                "UPDATE memories SET visibility = ?, tags_json = ?, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE workspace_id = ? AND id = ?",
            )
            .bind(final_visibility)
            .bind(&tags_json)
            .bind(ws)
            .bind(&merged.id)
            .execute(self.pool())
            .await
            .map_err(|e| Error::Internal(format!("memory.merge visibility/tags: {e}")))?;
        }

        // Re-fetch to get the updated provenance_json column.
        self.repo().get(ws, &merged.id).await
    }

    /// Split one memory into N parts. The parent memory is marked
    /// `contradicted`; each child inherits the parent's collection/scope/story_id.
    pub async fn split(&self, ws: &str, by: &str, mid: &str, req: SplitReq) -> Result<SplitResp> {
        if req.parts.len() < 2 {
            return Err(Error::Invalid("split requires at least 2 parts".into()));
        }
        // Caller-controlled fan-out: bound it so one request can't mint an
        // unbounded pile of memories (and so the allocation below stays sane).
        const MAX_SPLIT_PARTS: usize = 100;
        if req.parts.len() > MAX_SPLIT_PARTS {
            return Err(Error::Invalid(format!(
                "split supports at most {MAX_SPLIT_PARTS} parts"
            )));
        }
        if let Some(r) = self.remote_client() {
            return r.split(ws, mid, &req).await;
        }
        let parent = self.repo().get(ws, mid).await?;

        // Save deduplicates by content hash within the parent's
        // collection/scope/story — exactly where children land. A part equal
        // to the parent would resolve to the parent itself (which would then
        // supersede itself), and two equal parts to one child: refuse both
        // before anything is written (S7-02).
        let parent_hash = otto_state::MemoriesRepo::content_hash(&parent.body);
        let mut hashes = std::collections::HashSet::new();
        for (i, part) in req.parts.iter().enumerate() {
            let h = otto_state::MemoriesRepo::content_hash(&part.body);
            if h == parent_hash {
                return Err(Error::Invalid(format!(
                    "split part {} equals the parent memory",
                    i + 1
                )));
            }
            if !hashes.insert(h) {
                return Err(Error::Invalid(format!(
                    "split part {} duplicates an earlier part",
                    i + 1
                )));
            }
        }

        let provenance = serde_json::json!({
            "op": "split",
            "parent_id": mid,
        });
        let prov_str = provenance.to_string();

        let mut new_mems = Vec::with_capacity(req.parts.len());
        for part in &req.parts {
            new_mems.push(NewMemory {
                collection: parent.collection.clone(),
                record_type: "item".into(),
                scope: parent.scope,
                story_id: parent.story_id.clone(),
                kind: parent.kind.clone(),
                title: part.title.clone(),
                body: part.body.clone(),
                entities: vec![],
                tags: vec![],
                source_kind: "manual".into(),
                source_ref: None,
                refs: vec![],
                confidence: Some(parent.confidence),
                salience: Some(parent.salience),
                visibility: parent.visibility.clone(),
            });
        }
        let children = self.save(ws, by, new_mems).await?;
        let child_ids: Vec<String> = children.iter().map(|m| m.id.clone()).collect();

        // Record provenance on each child + mark parent contradicted.
        self.repo()
            .record_split(ws, mid, &child_ids, &prov_str)
            .await?;

        // Re-fetch in one batched query to get updated provenance columns,
        // preserving child_ids order.
        let fetched = self.repo().get_many(ws, &child_ids).await?;
        let mut by_id: std::collections::HashMap<String, Memory> =
            fetched.into_iter().map(|m| (m.id.clone(), m)).collect();
        let mut refreshed = Vec::with_capacity(child_ids.len());
        for id in &child_ids {
            refreshed.push(
                by_id
                    .remove(id)
                    .ok_or_else(|| Error::NotFound("memory".into()))?,
            );
        }
        Ok(SplitResp {
            memories: refreshed,
        })
    }

    /// Parse a governance file (AGENTS.md, CLAUDE.md, .cursorrules) into a set
    /// of `suggested` memories tagged with the import kind, and persist them as
    /// a governed-import batch for auditability + reverting.
    pub async fn import_governed(&self, ws: &str, by: &str, req: ImportReq) -> Result<ImportResp> {
        if let Some(r) = self.remote_client() {
            return r.import_governed(ws, &req).await;
        }
        let label = req.label.clone().unwrap_or_else(|| req.kind.clone());

        let parsed = parse_governance_file(&req.kind, &req.content);
        let n = parsed.len();

        if n == 0 {
            return Ok(ImportResp {
                imported: 0,
                import_id: new_id(),
            });
        }

        // Save, then park ONLY the rows this import brought in as
        // `suggested`: a section identical to a memory that is already live
        // keeps its state and provenance (re-importing the same AGENTS.md
        // used to demote every accepted memory back to suggested). A revived
        // forgotten/merged duplicate counts as brought in.
        let saved = self.save_detailed(ws, by, parsed).await?;
        let ids: Vec<String> = saved
            .iter()
            .filter(|(_, outcome)| outcome.is_new())
            .map(|(m, _)| m.id.clone())
            .collect();

        // Mark all newly imported rows as suggested + record provenance in ONE
        // batched transaction instead of 3*N individual statements.
        let prov = serde_json::json!({
            "op": "import",
            "kind": req.kind,
            "label": label,
        })
        .to_string();
        if !ids.is_empty() {
            let json_ids = serde_json::to_string(&ids)
                .map_err(|e| Error::Internal(format!("memory.import ids json: {e}")))?;
            let mut tx = self
                .pool()
                .begin()
                .await
                .map_err(|e| Error::Internal(format!("memory.import begin: {e}")))?;
            sqlx::query(
                "UPDATE memories SET state = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), provenance_json = ? \
                 WHERE workspace_id = ? AND id IN (SELECT value FROM json_each(?))",
            )
            .bind(STATE_SUGGESTED)
            .bind(&prov)
            .bind(ws)
            .bind(&json_ids)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Internal(format!("memory.import provenance: {e}")))?;
            tx.commit()
                .await
                .map_err(|e| Error::Internal(format!("memory.import commit: {e}")))?;
        }

        let gi = self
            .repo()
            .create_governed_import(ws, &req.kind, &label, &ids, by)
            .await?;

        Ok(ImportResp {
            imported: ids.len(),
            import_id: gi.id,
        })
    }

    /// List all governed imports for a workspace.
    pub async fn list_governed_imports(&self, ws: &str) -> Result<Vec<GovernedImport>> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "listing governed imports must run on the memory host".into(),
            ));
        }
        self.repo().list_governed_imports(ws).await
    }

    /// Quarantine a memory whose code references were invalidated (OT-07.03).
    /// Marks `state = 'quarantined'` and merges structured invalidation reasons
    /// into `provenance_json` while preserving existing provenance fields (such
    /// as `code_refs`). Quarantined memories are automatically excluded from
    /// recall (`search`, `recall_brief`, `recall_context_brief`, and
    /// `otto-context` memory briefs) until reviewed and released.
    pub async fn quarantine_memory(
        &self,
        ws: &str,
        id: &str,
        reasons: &[InvalidationReason],
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return self.set_state(ws, id, STATE_QUARANTINED).await;
        }
        let existing = self.repo().get(ws, id).await?;
        let mut prov = existing
            .provenance_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::json!({}));
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "quarantine".to_string(),
                serde_json::json!({
                    "review_required": true,
                    "reasons": reasons,
                }),
            );
        }
        let prov_str = prov.to_string();
        sqlx::query(
            "UPDATE memories SET state = ?, provenance_json = ?, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE workspace_id = ? AND id = ?",
        )
        .bind(STATE_QUARANTINED)
        .bind(&prov_str)
        .bind(ws)
        .bind(id)
        .execute(self.pool())
        .await
        .map_err(|e| Error::Internal(format!("memory.quarantine: {e}")))?;
        self.repo().get(ws, id).await
    }

    /// Release a reviewed memory from quarantine back into `accepted` state,
    /// optionally updating its `code_refs` snapshots so future freshness checks
    /// track the updated files/symbols.
    pub async fn release_quarantine(
        &self,
        ws: &str,
        id: &str,
        refreshed_code_refs: Option<Vec<CodeRefSnapshot>>,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return self.set_state(ws, id, STATE_ACCEPTED).await;
        }
        let existing = self.repo().get(ws, id).await?;
        let mut prov = existing
            .provenance_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::json!({}));
        if let Some(obj) = prov.as_object_mut() {
            obj.remove("quarantine");
            if let Some(refs) = refreshed_code_refs {
                obj.insert(
                    "code_refs".to_string(),
                    serde_json::to_value(refs).unwrap_or_else(|_| serde_json::json!([])),
                );
            }
        }
        let prov_str = if prov.as_object().is_some_and(|o| o.is_empty()) {
            None
        } else {
            Some(prov.to_string())
        };
        sqlx::query(
            "UPDATE memories SET state = ?, provenance_json = ?, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE workspace_id = ? AND id = ?",
        )
        .bind(STATE_ACCEPTED)
        .bind(&prov_str)
        .bind(ws)
        .bind(id)
        .execute(self.pool())
        .await
        .map_err(|e| Error::Internal(format!("memory.release_quarantine: {e}")))?;
        self.repo().get(ws, id).await
    }

    /// Attach or update structured `code_refs` snapshots on an existing memory
    /// so future code changes (deletions, symbol renames, hash changes) can be
    /// detected automatically.
    pub async fn set_code_refs(
        &self,
        ws: &str,
        id: &str,
        code_refs: Vec<CodeRefSnapshot>,
    ) -> Result<Memory> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "setting code_refs must run on the memory host".into(),
            ));
        }
        let existing = self.repo().get(ws, id).await?;
        let mut prov = existing
            .provenance_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::json!({}));
        if let Some(obj) = prov.as_object_mut() {
            obj.insert(
                "code_refs".to_string(),
                serde_json::to_value(code_refs).unwrap_or_else(|_| serde_json::json!([])),
            );
        }
        let prov_str = prov.to_string();
        sqlx::query(
            "UPDATE memories SET provenance_json = ?, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE workspace_id = ? AND id = ?",
        )
        .bind(&prov_str)
        .bind(ws)
        .bind(id)
        .execute(self.pool())
        .await
        .map_err(|e| Error::Internal(format!("memory.set_code_refs: {e}")))?;
        self.repo().get(ws, id).await
    }

    /// Sweep all active memories in `ws` (visible to `viewer`) against
    /// `workspace_root`, automatically quarantining any memory whose referenced
    /// code files or symbols were deleted, renamed, or materially changed
    /// (OT-07.03).
    pub async fn verify_and_quarantine_workspace(
        &self,
        ws: &str,
        workspace_root: &Path,
        viewer: Option<&str>,
    ) -> Result<QuarantineReport> {
        if self.remote_client().is_some() {
            return Err(Error::Invalid(
                "code freshness verification must run on the memory host".into(),
            ));
        }
        let memories = self
            .repo()
            .list(
                ws,
                &ListFilter {
                    include_inactive: false,
                    limit: 1000,
                    viewer: viewer.map(str::to_string),
                    ..Default::default()
                },
            )
            .await?;

        let root_owned = workspace_root.to_path_buf();
        let evaluated = tokio::task::spawn_blocking(move || {
            let mut report = QuarantineReport::default();
            let mut to_quarantine: Vec<(String, String, Vec<InvalidationReason>)> = Vec::new();
            for m in memories {
                if m.state.eq_ignore_ascii_case(STATE_QUARANTINED) {
                    report.already_quarantined += 1;
                    continue;
                }
                if m.state.eq_ignore_ascii_case(STATE_CONTRADICTED) {
                    continue;
                }
                report.checked += 1;
                match freshness::verify_memory_freshness(&m, &root_owned) {
                    FreshnessVerdict::Fresh => {
                        report.fresh += 1;
                    }
                    FreshnessVerdict::Invalidated(reasons) => {
                        to_quarantine.push((m.id, m.title, reasons));
                    }
                }
            }
            (report, to_quarantine)
        })
        .await
        .map_err(|e| Error::Internal(format!("memory.freshness sweep task: {e}")))?;

        let (mut report, to_quarantine) = evaluated;
        for (id, title, reasons) in to_quarantine {
            self.quarantine_memory(ws, &id, &reasons).await?;
            report.quarantined.push(QuarantinedMemory {
                memory_id: id,
                title,
                reasons,
            });
        }
        Ok(report)
    }

    /// List all quarantined memories in `ws` (visible to `viewer`) awaiting
    /// owner review.
    pub async fn list_quarantined(&self, ws: &str, viewer: Option<&str>) -> Result<Vec<Memory>> {
        let rows = self
            .list(
                ws,
                ListFilter {
                    include_inactive: false,
                    limit: 500,
                    viewer: viewer.map(str::to_string),
                    ..Default::default()
                },
            )
            .await?;
        Ok(rows
            .into_iter()
            .filter(|m| m.state.eq_ignore_ascii_case(STATE_QUARANTINED))
            .collect())
    }
}

// ---------------------------------------------------------------------------
// Governance file parser
// ---------------------------------------------------------------------------

/// Parse a governance file into a flat list of `NewMemory` items.
/// Strategy: split on level-2 headings (##). If no headings are found, treat
/// the whole file as a single `summary` memory. Each section becomes a `fact`
/// or `learning` memory tagged with the import kind.
fn parse_governance_file(kind: &str, content: &str) -> Vec<NewMemory> {
    let tag = kind.to_string();
    let source_kind = "manual";
    let collection = "platform-map";
    let memory_kind = match kind {
        import_kind::AGENTS_MD => kind::FACT,
        import_kind::CLAUDE_MD => kind::FACT,
        import_kind::CURSORRULES => kind::CONSTRAINT,
        _ => kind::LEARNING,
    };

    // Split on ## headings — standard markdown section delimiter.
    let sections = split_markdown_sections(content);

    if sections.is_empty() {
        return vec![];
    }

    sections
        .into_iter()
        .filter(|(_, body)| !body.trim().is_empty())
        .map(|(title, body)| NewMemory {
            collection: collection.into(),
            record_type: "item".into(),
            scope: Scope::Workspace,
            story_id: None,
            kind: memory_kind.into(),
            title,
            body: body.trim().to_string(),
            entities: vec![],
            tags: vec![tag.clone()],
            source_kind: source_kind.into(),
            source_ref: None,
            refs: vec![],
            confidence: Some(0.9),
            salience: Some(0.7),
            visibility: "shared".into(),
        })
        .collect()
}

/// Split markdown text on level-2 headings (`## …`). Returns a list of
/// (section_title, section_body) pairs. Content before the first `##` becomes a
/// section titled after the first level-1 heading found, or "Overview".
fn split_markdown_sections(text: &str) -> Vec<(String, String)> {
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut current_title = extract_h1_title(text).unwrap_or_else(|| "Overview".into());
    let mut current_body = String::new();

    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            if !current_body.trim().is_empty() {
                let title = std::mem::replace(&mut current_title, heading.trim().to_string());
                let body = std::mem::take(&mut current_body);
                sections.push((title, body));
            } else {
                current_title = heading.trim().to_string();
                current_body.clear();
            }
        } else {
            current_body.push_str(line);
            current_body.push('\n');
        }
    }
    if !current_body.trim().is_empty() {
        sections.push((current_title, current_body));
    }

    // Fallback: if no sections were found, treat the whole text as one block.
    if sections.is_empty() && !text.trim().is_empty() {
        sections.push(("Governance rules".into(), text.to_string()));
    }
    sections
}

/// Extract the first `# Heading` from markdown, if present.
fn extract_h1_title(text: &str) -> Option<String> {
    text.lines()
        .find(|l| l.starts_with("# "))
        .map(|l| l.trim_start_matches('#').trim().to_string())
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ── state transition ──────────────────────────────────────────────────

    #[test]
    fn valid_states_accepted() {
        assert!(is_valid_state("suggested"));
        assert!(is_valid_state("accepted"));
        assert!(is_valid_state("stale"));
        assert!(is_valid_state("contradicted"));
    }

    #[test]
    fn invalid_states_rejected() {
        assert!(!is_valid_state("unknown"));
        assert!(!is_valid_state(""));
        assert!(!is_valid_state("ACCEPTED")); // case-sensitive
        assert!(!is_valid_state("active"));
    }

    // ── markdown parser ───────────────────────────────────────────────────

    #[test]
    fn parses_h2_sections() {
        let md = "# My File\n\nPreamble.\n\n## Section A\n\nBody A.\n\n## Section B\n\nBody B.\n";
        let sections = split_markdown_sections(md);
        // Preamble (before first ##) + 2 sections.
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].0, "My File");
        assert!(sections[0].1.contains("Preamble"));
        assert_eq!(sections[1].0, "Section A");
        assert!(sections[1].1.contains("Body A"));
        assert_eq!(sections[2].0, "Section B");
        assert!(sections[2].1.contains("Body B"));
    }

    #[test]
    fn parses_no_headings_as_single_section() {
        let md = "Just some flat rules.\nLine 2.";
        let sections = split_markdown_sections(md);
        // No ##-headings and no # heading: the whole text lands as a single
        // preamble section titled "Overview" (the fallback for missing H1).
        assert_eq!(sections.len(), 1);
        assert!(sections[0].1.contains("flat rules"));
    }

    #[test]
    fn empty_sections_filtered() {
        let md = "## Empty\n\n## Has content\n\nActual body.";
        let mems = parse_governance_file(import_kind::AGENTS_MD, md);
        // Only "Has content" (and possibly the implicit empty preamble) survive.
        assert!(!mems.is_empty());
        for m in &mems {
            assert!(!m.body.trim().is_empty());
        }
    }

    #[test]
    fn cursorrules_tagged_constraint() {
        let md = "## Rule 1\n\nAlways use TypeScript.";
        let mems = parse_governance_file(import_kind::CURSORRULES, md);
        assert_eq!(mems[0].kind, kind::CONSTRAINT);
    }

    #[test]
    fn agents_md_tagged_fact() {
        let md = "## Build commands\n\ncargo build --workspace";
        let mems = parse_governance_file(import_kind::AGENTS_MD, md);
        assert_eq!(mems[0].kind, kind::FACT);
        assert!(mems[0].tags.contains(&"agents-md".to_string()));
    }

    #[test]
    fn empty_content_yields_no_memories() {
        let mems = parse_governance_file(import_kind::CLAUDE_MD, "");
        assert!(mems.is_empty());
    }

    #[tokio::test]
    async fn remote_governance_routes_to_remote_instead_of_local_sqlite() {
        // Bind a tiny loopback mock server that answers POST /memory/*/forget
        // and rejects everything else with 502 so we prove local SQLite is never
        // touched when a remote backend is configured.
        use axum::{routing::post, Json, Router};
        let app = Router::new()
            .route(
                "/api/v1/workspaces/{ws}/memory/{mid}/forget",
                post(|| async {
                    Json(ForgetResp {
                        undo_token: "remote-tok-1".into(),
                    })
                }),
            )
            .route(
                "/api/v1/workspaces/{ws}/memory/import",
                post(|| async {
                    Json(ImportResp {
                        imported: 3,
                        import_id: "remote-imp-1".into(),
                    })
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (pool, ws, user) = crate::test_support::mem_pool().await;
        let svc = MemoryService::remote(pool, format!("http://{addr}"), "tok".into());

        // Routed to remote (not local SQLite, which has no row "m-remote"):
        let forgot = svc.soft_forget(&ws, "m-remote").await.unwrap();
        assert_eq!(forgot.undo_token, "remote-tok-1");

        let imported = svc
            .import_governed(
                &ws,
                &user,
                ImportReq {
                    kind: import_kind::AGENTS_MD.into(),
                    content: "## Rule\n\nBody".into(),
                    label: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(imported.imported, 3);
        assert_eq!(imported.import_id, "remote-imp-1");

        // Unsupported unscoped/local-only governance ops return a clear error
        // rather than silently touching local SQLite.
        assert!(matches!(
            svc.undo_forget(&ws, "tok").await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            svc.list_governed_imports(&ws).await,
            Err(Error::Invalid(_))
        ));
        // Unimplemented remote route propagates upstream error instead of falling back.
        assert!(matches!(
            svc.set_state(&ws, "m-remote", STATE_ACCEPTED).await,
            Err(Error::Upstream(_))
        ));

        server.abort();
    }

    #[tokio::test]
    async fn renaming_referenced_api_quarantines_memory_and_excludes_from_automatic_recall() {
        use crate::types::{MemoryQuery, RecallOpts};

        let (pool, ws, user) = crate::test_support::mem_pool().await;
        let svc = MemoryService::with_defaults(pool);

        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let api_file = src.join("checkout.rs");
        std::fs::write(
            &api_file,
            "pub fn submit_order(id: &str) -> bool { !id.is_empty() }\n",
        )
        .unwrap();

        let snap =
            freshness::capture_code_snapshot(dir.path(), "src/checkout.rs", &["submit_order"])
                .expect("snapshot captured");

        let saved = svc
            .save(
                &ws,
                &user,
                vec![
                    NewMemory {
                        collection: "product".into(),
                        record_type: "item".into(),
                        scope: Scope::Story,
                        story_id: Some("story-1".into()),
                        kind: kind::DECISION.into(),
                        title: "Checkout submission API".into(),
                        body: "Always invoke `submit_order()` in `src/checkout.rs` with retry key."
                            .into(),
                        entities: vec!["submit_order".into()],
                        tags: vec!["checkout".into()],
                        source_kind: "code".into(),
                        source_ref: Some("src/checkout.rs::submit_order".into()),
                        refs: vec![],
                        confidence: Some(0.95),
                        salience: Some(0.95),
                        visibility: "shared".into(),
                    },
                    NewMemory {
                        collection: "product".into(),
                        record_type: "item".into(),
                        scope: Scope::Story,
                        story_id: Some("story-1".into()),
                        kind: kind::DECISION.into(),
                        title: "Idempotency header policy".into(),
                        body: "Every checkout mutation requires an Idempotency-Key header.".into(),
                        entities: vec![],
                        tags: vec!["checkout".into()],
                        source_kind: "manual".into(),
                        source_ref: Some("ADR-12".into()),
                        refs: vec![],
                        confidence: Some(0.95),
                        salience: Some(0.95),
                        visibility: "shared".into(),
                    },
                ],
            )
            .await
            .unwrap();
        let api_mem_id = saved[0].id.clone();
        svc.set_code_refs(&ws, &api_mem_id, vec![snap])
            .await
            .unwrap();

        // Before code change: sweep reports both fresh, recall includes both.
        let clean = svc
            .verify_and_quarantine_workspace(&ws, dir.path(), Some(&user))
            .await
            .unwrap();
        assert_eq!(clean.checked, 2);
        assert_eq!(clean.fresh, 2);
        assert!(clean.quarantined.is_empty());

        let before_hits = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("checkout".into()),
                    viewer: Some(user.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(before_hits.len(), 2);

        // Rename referenced API `submit_order` -> `place_order`.
        std::fs::write(
            &api_file,
            "pub fn place_order(id: &str) -> bool { !id.is_empty() }\n",
        )
        .unwrap();

        let sweep = svc
            .verify_and_quarantine_workspace(&ws, dir.path(), Some(&user))
            .await
            .unwrap();
        assert_eq!(sweep.quarantined.len(), 1);
        assert_eq!(sweep.quarantined[0].memory_id, api_mem_id);
        assert!(sweep.quarantined[0]
            .reasons
            .iter()
            .any(|r| r.kind == freshness::InvalidationKind::SymbolMissing));

        // Quarantined row is flagged for review...
        let flagged = svc.list_quarantined(&ws, Some(&user)).await.unwrap();
        assert_eq!(flagged.len(), 1);
        assert_eq!(flagged[0].id, api_mem_id);
        assert_eq!(flagged[0].state, STATE_QUARANTINED);

        // ...and excluded from automatic search & recall_brief & recall_context_brief!
        let after_hits = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("checkout".into()),
                    viewer: Some(user.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(after_hits.len(), 1);
        assert_eq!(after_hits[0].memory.title, "Idempotency header policy");

        let brief = svc
            .recall_brief(
                &ws,
                "story-1",
                RecallOpts {
                    focus: Some("checkout".into()),
                    viewer: Some(user.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!brief.used.contains(&api_mem_id));

        // After owner reviews and updates the note + releases quarantine, it returns to recall.
        let new_snap =
            freshness::capture_code_snapshot(dir.path(), "src/checkout.rs", &["place_order"])
                .unwrap();
        let released = svc
            .release_quarantine(&ws, &api_mem_id, Some(vec![new_snap]))
            .await
            .unwrap();
        assert_eq!(released.state, STATE_ACCEPTED);
        assert!(svc
            .list_quarantined(&ws, Some(&user))
            .await
            .unwrap()
            .is_empty());

        let restored_hits = svc
            .search(
                &ws,
                MemoryQuery {
                    text: Some("checkout".into()),
                    viewer: Some(user.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(restored_hits.len(), 2);
    }
}
