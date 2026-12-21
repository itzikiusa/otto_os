//! The `PreSpawnHook` implementation: materializes a workspace's active
//! context for a provider into its out-of-tree bundle just before a session
//! spawns, and returns the launch injection the CLI needs to load it.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use otto_core::domain::Workspace;
use otto_core::hooks::{PreSpawnHook, SessionSpawnContext, SpawnInjection};
use otto_state::MemoriesRepo;
use serde::{Deserialize, Serialize};

use crate::config;
use crate::conflicts::{ConflictReport, ConflictResolution};
use crate::decision_delta::{self, SessionDecisionTracker, TurnDecisionOutcome};
use crate::inspect::{
    self, AgentContextFingerprint, BundleComparison, LaunchedBundleRecord, OneTurnOmissionRegistry,
    ProviderSkipDiagnostic, ReferenceReadLedger, RequestBudgetReservation, SideBySideOrderPreview,
};
use crate::library::Library;
use crate::materialize::{self, MaterializeOptions};
use crate::memory_brief::{self, MemoryBriefFilter, MemoryBriefReport};

/// Cap on cached bundle provisions kept in RAM across spawns/resumes.
const PROVISION_CACHE_CAP: usize = 128;

#[derive(Hash, PartialEq, Eq, Clone)]
struct ProvisionCacheKey {
    workspace_id: String,
    viewer: Option<String>,
    shared_only: bool,
    ctx_root: PathBuf,
    cwd: String,
    provider: String,
    provider_home: Option<PathBuf>,
    settings_hash: u64,
    request_budget: Option<(usize, usize, usize)>,
    extra_context_hash: u64,
    memory_brief_hash: u64,
    context_revision: u64,
    library_stamp: u64,
}

/// Returned when pre-start conflict detection finds unresolved blocking
/// contradictions (OT-07.01). Carries both origins (`report`) and the rendered
/// owner resolution prompt (`owner_prompt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchBlockedByConflicts {
    pub workspace_id: String,
    pub cwd: String,
    pub report: ConflictReport,
    pub owner_prompt: String,
}

/// Rendered per-turn context produced by [`Provisioner::prepare_turn_context`]
/// so one-turn omissions apply to exactly one turn without mutating saved
/// settings or the persistent launch bundle (OT-07.15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedTurnContext {
    pub workspace_id: String,
    pub session_id: String,
    pub provider: String,
    pub instructions_md: String,
    pub omitted_sections: Vec<String>,
    pub applied_omission: bool,
}

/// Persisted owner conflict-resolution file under a `(user, workspace)` context
/// root so HTTP resolution routes and `Provisioner` share resolutions cleanly
/// across requests and daemon restarts (OT-07.01).
pub const CONFLICT_RESOLUTIONS_FILE: &str = "conflict-resolutions.json";

pub fn conflict_resolutions_path(scoped_ctx_root: &Path) -> PathBuf {
    scoped_ctx_root.join(CONFLICT_RESOLUTIONS_FILE)
}

pub fn load_conflict_resolutions(scoped_ctx_root: &Path) -> Vec<ConflictResolution> {
    let path = conflict_resolutions_path(scoped_ctx_root);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<ConflictResolution>>(&raw).unwrap_or_default()
}

pub fn save_conflict_resolutions(
    scoped_ctx_root: &Path,
    resolutions: &[ConflictResolution],
) -> std::io::Result<PathBuf> {
    let path = conflict_resolutions_path(scoped_ctx_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(resolutions)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

struct CachedProvision {
    bundle_dir: PathBuf,
    injection: SpawnInjection,
    cached_at: Instant,
    instructions_hash: u64,
}

fn hash_str(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn hash_json(v: &serde_json::Value) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // `serde_json::Value` uses BTreeMap by default (deterministic key order).
    v.to_string().hash(&mut h);
    h.finish()
}

/// Ordinary sessions share a skill tree only within the same viewer,
/// workspace, provider and cwd. A project or named profile gets its own tree.
fn needs_session_bundle(ctx: &SessionSpawnContext) -> bool {
    ctx.provider_home.is_some() || !ctx.extra_context_md.is_empty()
}

// Keep viewer identity in both keys, including shared (None) launches.
type LaunchedBundleKey = (String, Option<String>, String, String);
type BlockedLaunchKey = (String, Option<String>, String);

/// Materializes Otto's library into a provider's out-of-tree context bundle at
/// spawn time. Bundles live under `ctx_root` (`~/.otto/context` by default) —
/// the user's working tree is never touched.
pub struct Provisioner {
    library: Library,
    ctx_root: PathBuf,
    memories: Option<MemoriesRepo>,
    default_request_budget: Option<RequestBudgetReservation>,
    cache: Mutex<HashMap<ProvisionCacheKey, CachedProvision>>,
    decisions: Arc<SessionDecisionTracker>,
    omissions: Arc<OneTurnOmissionRegistry>,
    launched_bundles: Mutex<HashMap<LaunchedBundleKey, LaunchedBundleRecord>>,
    blocked_launches: Mutex<HashMap<BlockedLaunchKey, LaunchBlockedByConflicts>>,
    reference_reads: ReferenceReadLedger,
}

impl Provisioner {
    /// Construct with the default bundle root (`~/.otto/context`), sharing the
    /// process-wide decision delta tracker and one-turn omission registry with
    /// the HTTP router so production spawns and routes operate on one state.
    pub fn new(library: Library) -> Self {
        Self {
            library,
            ctx_root: materialize::default_context_root(),
            memories: None,
            default_request_budget: None,
            cache: Mutex::new(HashMap::new()),
            decisions: Arc::clone(decision_delta::global_decision_tracker()),
            omissions: Arc::clone(inspect::global_omission_registry()),
            launched_bundles: Mutex::new(HashMap::new()),
            blocked_launches: Mutex::new(HashMap::new()),
            reference_reads: ReferenceReadLedger::new(),
        }
    }

    /// Construct with an explicit bundle root (used by tests; uses isolated
    /// in-memory registries so parallel tests never interfere).
    pub fn with_root(library: Library, ctx_root: PathBuf) -> Self {
        Self {
            library,
            ctx_root,
            memories: None,
            default_request_budget: None,
            cache: Mutex::new(HashMap::new()),
            decisions: Arc::new(SessionDecisionTracker::new()),
            omissions: Arc::new(OneTurnOmissionRegistry::new()),
            launched_bundles: Mutex::new(HashMap::new()),
            blocked_launches: Mutex::new(HashMap::new()),
            reference_reads: ReferenceReadLedger::new(),
        }
    }

    /// Attach a workspace memory repository so spawn-time `CONTEXT.md` assembly
    /// includes relevant workspace memories when `cfg.include_memory` is enabled.
    pub fn with_memories(mut self, repo: MemoriesRepo) -> Self {
        self.memories = Some(repo);
        self
    }

    /// Configure a default request-budget reservation applied to launch and
    /// preview plans whenever a workspace does not specify its own reserve
    /// in `ws.settings.context.request_budget` (OT-07.06).
    pub fn with_default_request_budget(mut self, budget: RequestBudgetReservation) -> Self {
        self.default_request_budget = Some(budget);
        self
    }

    /// Effective request budget for `ws` (workspace setting takes precedence
    /// over provisioner default).
    pub fn effective_request_budget(&self, ws: &Workspace) -> Option<RequestBudgetReservation> {
        config::request_budget_from_settings(&ws.settings).or(self.default_request_budget)
    }

    /// Access the mid-session workspace decision delta tracker (OT-07.02).
    pub fn decision_tracker(&self) -> &SessionDecisionTracker {
        &self.decisions
    }

    /// Prepare the next turn for `session_id` against `ws`'s latest rules
    /// (OT-07.02). Invalidates stale approvals if a superseding edit landed
    /// before send, delivers approved updates, and advances the version ledger.
    pub fn prepare_turn(
        &self,
        session_id: &str,
        ws: &Workspace,
        turn_number: u64,
    ) -> Option<TurnDecisionOutcome> {
        self.decisions.prepare_turn(session_id, ws, turn_number)
    }

    /// Access the one-turn optional background document omission registry
    /// (OT-07.15).
    pub fn omission_registry(&self) -> &OneTurnOmissionRegistry {
        &self.omissions
    }

    /// Render the effective context for one turn of a running session WITHOUT
    /// consuming any scheduled one-turn omission (OT-07.15). Call
    /// [`Self::commit_turn_omission`] ONLY after the turn send actually succeeds!
    pub fn stage_turn_context(
        &self,
        ws: &Workspace,
        session_id: &str,
        cwd: &str,
        provider: &str,
        viewer: Option<&str>,
    ) -> PreparedTurnContext {
        let omitted = self.omissions.peek_sections(&ws.id, session_id);
        self.render_turn_context_with_omission(ws, session_id, cwd, provider, viewer, omitted)
    }

    /// Consume a scheduled one-turn omission ONLY after the turn was delivered
    /// so the subsequent turn automatically restores the omitted documents
    /// (OT-07.15).
    pub fn commit_turn_omission(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Option<Vec<String>> {
        self.omissions.consume(workspace_id, session_id)
    }

    /// Revision-guarded variant of [`Self::commit_turn_omission`] so an
    /// in-flight turn finishing never consumes a replacement omission scheduled
    /// while that turn was running (OT-07.15).
    pub fn commit_turn_omission_if_matching(
        &self,
        workspace_id: &str,
        session_id: &str,
        expected_revision: u64,
    ) -> Option<Vec<String>> {
        self.omissions
            .consume_if_matching(workspace_id, session_id, expected_revision)
    }

    /// Render the effective context for one turn of a running session,
    /// applying any scheduled one-turn omission to THAT turn only and
    /// consuming it (for callers that immediately deliver the rendered turn).
    pub fn prepare_turn_context(
        &self,
        ws: &Workspace,
        session_id: &str,
        cwd: &str,
        provider: &str,
        viewer: Option<&str>,
    ) -> PreparedTurnContext {
        let omitted = self.omissions.consume(&ws.id, session_id);
        self.render_turn_context_with_omission(ws, session_id, cwd, provider, viewer, omitted)
    }

    fn render_turn_context_with_omission(
        &self,
        ws: &Workspace,
        session_id: &str,
        cwd: &str,
        provider: &str,
        viewer: Option<&str>,
        omitted: Option<Vec<String>>,
    ) -> PreparedTurnContext {
        let cfg = config::from_settings(&ws.settings);
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        let root = materialize::scoped_context_root(&self.ctx_root, &ws.id, viewer_clean)
            .unwrap_or_else(|| self.ctx_root.clone());
        let brief_report =
            self.load_memory_brief_report_sync(ws, cwd, cfg.include_memory, viewer_clean);
        let opts = MaterializeOptions {
            memory_brief_md: (!brief_report.brief_md.is_empty())
                .then_some(brief_report.brief_md.as_str()),
            request_budget: self.effective_request_budget(ws),
            omit_optional_sections: omitted.as_deref(),
            ..Default::default()
        };
        let preview =
            materialize::preview_with_options(&self.library, &cfg, cwd, provider, &root, &opts);
        let omitted_sections = omitted.unwrap_or_default();
        let applied_omission = !omitted_sections.is_empty();
        PreparedTurnContext {
            workspace_id: ws.id.clone(),
            session_id: session_id.to_string(),
            provider: provider.to_string(),
            instructions_md: preview.generated_instructions,
            omitted_sections,
            applied_omission,
        }
    }

    /// Access the project-scoped linked-reference read ledger (OT-07.18).
    pub fn reference_reads(&self) -> &ReferenceReadLedger {
        &self.reference_reads
    }

    /// Persist owner conflict resolutions for `(workspace_id, viewer)` and
    /// evict any cached/blocked launch state so the next launch can proceed
    /// (OT-07.01).
    pub fn record_conflict_resolutions(
        &self,
        workspace_id: &str,
        viewer: Option<&str>,
        new_resolutions: &[ConflictResolution],
    ) -> std::io::Result<Vec<ConflictResolution>> {
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        let root = materialize::scoped_context_root(&self.ctx_root, workspace_id, viewer_clean)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "invalid workspace or viewer",
                )
            })?;
        let mut merged = load_conflict_resolutions(&root);
        for res in new_resolutions {
            if let Some(existing) = merged.iter_mut().find(|r| r.conflict_id == res.conflict_id) {
                *existing = res.clone();
            } else {
                merged.push(res.clone());
            }
        }
        save_conflict_resolutions(&root, &merged)?;
        self.invalidate_viewer_cache(workspace_id, viewer_clean);
        {
            let mut blocked = self
                .blocked_launches
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let viewer_owned = viewer_clean.map(str::to_string);
            blocked.retain(|(ws_id, v, _), _| !(ws_id == workspace_id && *v == viewer_owned));
        }
        Ok(merged)
    }

    /// Return the last pre-start blocking conflict state captured on launch
    /// for `(workspace_id, viewer, cwd)` (OT-07.01).
    pub fn last_blocked_launch(
        &self,
        workspace_id: &str,
        viewer: Option<&str>,
        cwd: &str,
    ) -> Option<LaunchBlockedByConflicts> {
        let viewer_owned = viewer
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.blocked_launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(workspace_id.to_string(), viewer_owned, cwd.to_string()))
            .cloned()
    }

    /// Preview final instruction ordering for two providers side by side
    /// within `ws` (OT-07.04).
    pub fn preview_side_by_side(
        &self,
        ws: &Workspace,
        cwd: &str,
        left_provider: &str,
        right_provider: &str,
        viewer: Option<&str>,
    ) -> SideBySideOrderPreview {
        let cfg = config::from_settings(&ws.settings);
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        let root = materialize::scoped_context_root(&self.ctx_root, &ws.id, viewer_clean)
            .unwrap_or_else(|| self.ctx_root.clone());
        let brief_report =
            self.load_memory_brief_report_sync(ws, cwd, cfg.include_memory, viewer_clean);
        inspect::preview_providers_side_by_side(
            &ws.id,
            &self.library,
            &cfg,
            cwd,
            left_provider,
            right_provider,
            &root,
            (!brief_report.brief_md.is_empty()).then_some(brief_report.brief_md.as_str()),
            Some(cfg.context_version),
        )
    }

    /// Compare what would be materialized now for `(ws, provider, cwd)`
    /// against the last launched bundle (OT-07.16). Reads the persisted launch
    /// snapshot so daemon restarts and standalone materializations never lose
    /// or advance the last launched baseline.
    pub fn compare_with_last_launched(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        viewer: Option<&str>,
    ) -> BundleComparison {
        let cfg = config::from_settings(&ws.settings);
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        let root = materialize::scoped_context_root(&self.ctx_root, &ws.id, viewer_clean)
            .unwrap_or_else(|| self.ctx_root.clone());
        let brief_report =
            self.load_memory_brief_report_sync(ws, cwd, cfg.include_memory, viewer_clean);
        let opts = MaterializeOptions {
            memory_brief_md: (!brief_report.brief_md.is_empty())
                .then_some(brief_report.brief_md.as_str()),
            request_budget: self.effective_request_budget(ws),
            ..Default::default()
        };
        let preview =
            materialize::preview_with_options(&self.library, &cfg, cwd, provider, &root, &opts);
        let key = (
            ws.id.clone(),
            viewer_clean.map(str::to_string),
            provider.to_string(),
            cwd.to_string(),
        );
        let recorded = {
            let guard = self
                .launched_bundles
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.get(&key).cloned()
        };
        if let Some(prev) = recorded {
            inspect::compare_with_launched_bundle(
                &ws.id,
                provider,
                cfg.context_version,
                &preview.generated_instructions,
                Some(&prev),
            )
        } else {
            inspect::compare_with_disk_bundle(
                &ws.id,
                provider,
                cwd,
                &root,
                cfg.context_version,
                &preview.generated_instructions,
            )
        }
    }

    /// Identify provider adapters that skip requested workspace context
    /// (OT-07.17), measuring EACH provider's final instructions independently.
    pub fn diagnose_provider_skips(
        &self,
        ws: &Workspace,
        cwd: &str,
        providers: &[String],
        named_codex_account: bool,
        agy_pty_mode: bool,
    ) -> Vec<ProviderSkipDiagnostic> {
        self.diagnose_provider_skips_for_viewer(
            ws,
            cwd,
            providers,
            named_codex_account,
            agy_pty_mode,
            None,
        )
    }

    /// Viewer-scoped variant of [`Self::diagnose_provider_skips`] measuring
    /// each provider's final instructions independently with the active viewer's
    /// memory brief and request budget (OT-07.17).
    pub fn diagnose_provider_skips_for_viewer(
        &self,
        ws: &Workspace,
        cwd: &str,
        providers: &[String],
        named_codex_account: bool,
        agy_pty_mode: bool,
        viewer: Option<&str>,
    ) -> Vec<ProviderSkipDiagnostic> {
        let cfg = config::from_settings(&ws.settings);
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        let root = materialize::scoped_context_root(&self.ctx_root, &ws.id, viewer_clean)
            .unwrap_or_else(|| self.ctx_root.clone());
        let brief_report =
            self.load_memory_brief_report_sync(ws, cwd, cfg.include_memory, viewer_clean);
        let opts = MaterializeOptions {
            memory_brief_md: (!brief_report.brief_md.is_empty())
                .then_some(brief_report.brief_md.as_str()),
            request_budget: self.effective_request_budget(ws),
            ..Default::default()
        };
        let mut per_provider_bytes = HashMap::with_capacity(providers.len());
        for p in providers {
            let preview =
                materialize::preview_with_options(&self.library, &cfg, cwd, p, &root, &opts);
            per_provider_bytes.insert(p.clone(), preview.generated_instructions.trim().len());
        }
        inspect::diagnose_skipped_provider_context_with_bytes(
            &ws.id,
            &self.library,
            &cfg,
            providers,
            named_codex_account,
            agy_pty_mode,
            &per_provider_bytes,
            0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn record_launched_bundle(
        &self,
        workspace_id: &str,
        viewer: Option<&str>,
        provider: &str,
        cwd: &str,
        base_root: &Path,
        bundle_dir: &Path,
        context_version: i64,
    ) -> Option<String> {
        let ctx_path = bundle_dir.join(materialize::context_file_name_for(provider));
        let body = std::fs::read_to_string(&ctx_path).ok()?;
        let rec = inspect::capture_launched_bundle(
            workspace_id,
            provider,
            cwd,
            bundle_dir,
            context_version,
            &body,
        );
        // OT-07.16: Persist launch baseline keyed by (user, workspace, provider,
        // cwd) under `base_root` so restarts never lose it and standalone
        // `materialize_ws` calls never overwrite it.
        if let Err(e) = inspect::persist_launched_bundle(base_root, &rec) {
            tracing::warn!(
                workspace_id = %workspace_id,
                provider = %provider,
                error = %e,
                "persist launched bundle snapshot failed"
            );
        }
        let key = (
            workspace_id.to_string(),
            viewer.map(str::to_string),
            provider.to_string(),
            cwd.to_string(),
        );
        let mut guard = self
            .launched_bundles
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.len() >= PROVISION_CACHE_CAP && !guard.contains_key(&key) {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, v)| v.launched_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(key, rec);
        Some(body)
    }

    /// List persisted agent launch snapshots for `workspace_id` visible to
    /// `viewer` (OT-07.25).
    pub fn list_agent_fingerprints(
        &self,
        workspace_id: &str,
        viewer: Option<&str>,
    ) -> Vec<AgentContextFingerprint> {
        inspect::list_workspace_agent_fingerprints(&self.ctx_root, viewer, workspace_id)
    }

    /// Load a persisted agent launch snapshot by `agent_id` (OT-07.25).
    pub fn get_agent_fingerprint(
        &self,
        agent_id: &str,
        viewer: Option<&str>,
    ) -> Option<AgentContextFingerprint> {
        inspect::load_agent_fingerprint(&self.ctx_root, viewer, agent_id)
    }

    /// Trace contradictory instructions across all active scopes (soul, skills,
    /// workspace context/decisions/repo rules, in-repo `CLAUDE.md`/`AGENTS.md`,
    /// and optional session extra markdown) BEFORE starting an agent (OT-07.01).
    pub fn preflight_conflicts(
        &self,
        ws: &Workspace,
        cwd: &str,
        context: Option<&SessionSpawnContext>,
    ) -> ConflictReport {
        let cfg = config::from_settings(&ws.settings);
        let extra = context
            .map(|c| c.extra_context_md.as_str())
            .filter(|s| !s.trim().is_empty());
        materialize::detect_instruction_conflicts(&self.library, &cfg, cwd, extra)
    }

    /// Like [`Self::preflight_conflicts`], applying any persisted owner
    /// resolutions for `(ws.id, viewer)` (OT-07.01).
    pub fn unresolved_conflicts(
        &self,
        ws: &Workspace,
        cwd: &str,
        viewer: Option<&str>,
        context: Option<&SessionSpawnContext>,
    ) -> ConflictReport {
        let mut report = self.preflight_conflicts(ws, cwd, context);
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        if let Some(root) = materialize::scoped_context_root(&self.ctx_root, &ws.id, viewer_clean) {
            let resolutions = load_conflict_resolutions(&root);
            report.apply_resolutions(&resolutions);
        }
        report
    }

    /// Checked launch provisioning (OT-07.01): returns
    /// `Err(LaunchBlockedByConflicts)` naming both conflicting origins and the
    /// owner resolution prompt whenever unresolved blocking contradictions exist,
    /// refusing to start/materialize until the owner resolves them.
    pub fn try_before_spawn_for_viewer(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        viewer: Option<&str>,
        context: Option<&SessionSpawnContext>,
    ) -> Result<SpawnInjection, LaunchBlockedByConflicts> {
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        let Some(base_root) =
            materialize::scoped_context_root(&self.ctx_root, &ws.id, viewer_clean)
        else {
            return Ok(SpawnInjection::default());
        };

        // A shell or other provider with no workspace injection must still
        // open so the owner can inspect and fix conflicting instructions.
        if !materialize::delivers_context(provider) {
            return Ok(SpawnInjection::default());
        }

        // Validate the caller's complete scope before accessing launch state.
        let namespace = match context {
            Some(ctx) => {
                if ctx.workspace_id != ws.id || ctx.viewer.as_deref() != viewer_clean {
                    return Ok(SpawnInjection::default());
                }
                let Some(ns) = otto_core::paths::safe_component(&ctx.namespace) else {
                    return Ok(SpawnInjection::default());
                };
                Some(ns)
            }
            None => None,
        };
        // Use the same source identities as the HTTP conflict preview.
        let mut conflicts = self.preflight_conflicts(ws, cwd, context);
        let resolutions = load_conflict_resolutions(&base_root);
        conflicts.apply_resolutions(&resolutions);
        let block_key = (
            ws.id.clone(),
            viewer_clean.map(str::to_string),
            cwd.to_string(),
        );
        if conflicts.has_blocking() {
            let owner_prompt = conflicts.render_owner_prompt();
            tracing::warn!(
                workspace_id = %ws.id,
                provider = %provider,
                conflicts = conflicts.conflicts.len(),
                "blocking instruction conflicts require owner resolution before agent start"
            );
            let blocked = LaunchBlockedByConflicts {
                workspace_id: ws.id.clone(),
                cwd: cwd.to_string(),
                report: conflicts,
                owner_prompt,
            };
            self.blocked_launches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(block_key, blocked.clone());
            return Err(blocked);
        }
        self.blocked_launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&block_key);

        // Only a successful preflight can start a decision ledger. Pending
        // omissions belong to a delivered turn, never to a launch or resume.
        if let Some(ns) = namespace {
            self.decisions.record_launch(ns, ws);
        }
        let target_root = match (context, namespace) {
            (Some(ctx), Some(ns)) if needs_session_bundle(ctx) => {
                base_root.join("sessions").join(ns)
            }
            _ => base_root.clone(),
        };
        let extra_context_md = context.map(|c| c.extra_context_md.as_str()).unwrap_or("");
        let mut cfg = config::from_settings(&ws.settings);
        if !extra_context_md.is_empty() {
            cfg.extra_context_md.push_str("\n\n");
            cfg.extra_context_md.push_str(extra_context_md);
        }

        // Include any winning-rule resolution notes so the resolved choice is
        // explicit in the delivered instructions.
        if !resolutions.is_empty() {
            let mut note_lines = Vec::new();
            for r in &resolutions {
                if let Some(note) = r.note.as_deref().filter(|s| !s.trim().is_empty()) {
                    note_lines.push(format!(
                        "- Conflict `{}` resolved by {} (winning source `{}`): {}",
                        r.conflict_id, r.resolved_by, r.chosen_source_path, note
                    ));
                } else {
                    note_lines.push(format!(
                        "- Conflict `{}` resolved by {}: follow `{}`.",
                        r.conflict_id, r.resolved_by, r.chosen_source_path
                    ));
                }
            }
            if !cfg.decisions_md.trim().is_empty() {
                cfg.decisions_md.push('\n');
            }
            cfg.decisions_md.push_str(&note_lines.join("\n"));
        }

        // Recheck visibility and live code references before every cache lookup.
        let brief_report =
            self.load_memory_brief_report_sync(ws, cwd, cfg.include_memory, viewer_clean);
        let provider_home = context.and_then(|c| c.provider_home.as_deref());
        let request_budget = self.effective_request_budget(ws);
        let key = self.cache_key(
            ws,
            viewer_clean,
            &target_root,
            cwd,
            provider,
            provider_home,
            request_budget,
            extra_context_md,
            &brief_report.brief_md,
        );
        let bundle = materialize::bundle_dir(&target_root, provider, cwd);
        let cached = self.lookup_cached(&key);
        let cache_hit = cached.is_some();
        let injection = if let Some(hit) = cached {
            hit
        } else {
            let opts = MaterializeOptions {
                provider_home,
                memory_brief_md: (!brief_report.brief_md.is_empty())
                    .then_some(brief_report.brief_md.as_str()),
                request_budget,
                omit_optional_sections: None,
            };
            let (res, injection) = materialize::provision_with_options(
                &self.library,
                &cfg,
                cwd,
                provider,
                &target_root,
                &opts,
            );

            let path = bundle.join(materialize::context_file_name_for(provider));
            // A failed write may leave the previous, now revoked brief on disk.
            if res.skipped || !res.files_written.iter().any(|file| Path::new(file) == path) {
                self.store_cached(key, bundle, None);
                return Ok(SpawnInjection::default());
            }
            injection
        };

        // Different sessions can share a skill tree. Each still needs its own
        // launch fingerprint, even when the bundle did not need rewriting.
        let instructions_body = self.record_launched_bundle(
            &ws.id,
            viewer_clean,
            provider,
            cwd,
            &base_root,
            &bundle,
            cfg.context_version,
        );
        if !cache_hit {
            let reusable = instructions_body
                .as_deref()
                .map(|body| (injection.clone(), hash_str(body)));
            self.store_cached(key, bundle, reusable);
        }

        if let (Some(ns), Some(body)) = (namespace, instructions_body.as_deref()) {
            let fp = inspect::capture_agent_context_fingerprint(
                ns,
                None,
                &ws.id,
                cwd,
                provider,
                &cfg,
                &self.library,
                body,
                brief_report.included_ids,
            );
            if let Err(e) = inspect::persist_agent_fingerprint(&self.ctx_root, viewer_clean, &fp) {
                tracing::warn!(
                    workspace_id = %ws.id,
                    session_id = %ns,
                    error = %e,
                    "persist agent launch fingerprint failed"
                );
            }
        }
        Ok(injection)
    }

    /// Provision context strictly scoped to `(viewer, workspace_id)` (OT-07.26
    /// and OT-07.01). Propagates [`LaunchBlockedByConflicts`] instead of
    /// silently falling back to an empty injection so callers can display both
    /// conflicting origins and resume only after owner resolution.
    pub fn before_spawn_for_viewer(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        viewer: Option<&str>,
        context: Option<&SessionSpawnContext>,
    ) -> Result<SpawnInjection, LaunchBlockedByConflicts> {
        self.try_before_spawn_for_viewer(ws, cwd, provider, viewer, context)
    }

    /// Checked session launch helper matching `PreSpawnHook::before_spawn_session`
    /// while propagating blocking instruction conflicts (`OT-07.01`) to the
    /// launch caller instead of returning empty injection.
    pub fn before_spawn_session_checked(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        context: &SessionSpawnContext,
    ) -> Result<SpawnInjection, LaunchBlockedByConflicts> {
        self.try_before_spawn_for_viewer(
            ws,
            cwd,
            provider,
            context.viewer.as_deref(),
            Some(context),
        )
    }

    /// Inspect and clear the most recently recorded blocking conflict report
    /// for `(workspace_id, viewer, cwd)` (used when a trait caller without a
    /// `Result` return checks whether `before_spawn_session` halted on
    /// unresolved contradictions, OT-07.01).
    pub fn take_blocked_launch(
        &self,
        workspace_id: &str,
        viewer: Option<&str>,
        cwd: &str,
    ) -> Option<LaunchBlockedByConflicts> {
        let viewer_clean = viewer
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.blocked_launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(workspace_id.to_string(), viewer_clean, cwd.to_string()))
    }

    /// Recompute launch injection for a viewer+workspace-scoped bundle on resume.
    pub fn resume_for_viewer(
        &self,
        workspace_id: &str,
        cwd: &str,
        provider: &str,
        viewer: Option<&str>,
        context: Option<&SessionSpawnContext>,
    ) -> SpawnInjection {
        let viewer_clean = viewer.map(str::trim).filter(|s| !s.is_empty());
        let Some(base_root) =
            materialize::scoped_context_root(&self.ctx_root, workspace_id, viewer_clean)
        else {
            return SpawnInjection::default();
        };
        let target_root = match context {
            Some(ctx) => {
                let Some(ns) = otto_core::paths::safe_component(&ctx.namespace) else {
                    return SpawnInjection::default();
                };
                if ctx.workspace_id != workspace_id || ctx.viewer.as_deref() != viewer_clean {
                    return SpawnInjection::default();
                }
                if needs_session_bundle(ctx) {
                    base_root.join("sessions").join(ns)
                } else {
                    base_root
                }
            }
            None => base_root,
        };
        let provider_home = context.and_then(|c| c.provider_home.as_deref());
        materialize::resume_injection_with_home(&target_root, cwd, provider, provider_home)
    }

    /// Evict cached provision entries for a `(workspace_id, viewer)` pair (e.g.
    /// on user switch or private memory change).
    pub fn invalidate_viewer_cache(&self, workspace_id: &str, viewer: Option<&str>) {
        let viewer_owned = viewer
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|k, _| !(k.workspace_id == workspace_id && k.viewer == viewer_owned));
    }

    #[allow(clippy::too_many_arguments)]
    fn cache_key(
        &self,
        ws: &Workspace,
        viewer: Option<&str>,
        ctx_root: &Path,
        cwd: &str,
        provider: &str,
        provider_home: Option<&Path>,
        request_budget: Option<RequestBudgetReservation>,
        extra_context_md: &str,
        memory_brief: &str,
    ) -> ProvisionCacheKey {
        let viewer_owned = viewer
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let shared_only = viewer_owned.is_none();
        ProvisionCacheKey {
            workspace_id: ws.id.clone(),
            viewer: viewer_owned,
            shared_only,
            ctx_root: ctx_root.to_path_buf(),
            cwd: cwd.to_owned(),
            provider: provider.to_owned(),
            provider_home: provider_home.map(Path::to_path_buf),
            settings_hash: hash_json(
                ws.settings
                    .get("context")
                    .unwrap_or(&serde_json::Value::Null),
            ),
            request_budget: request_budget.map(|b| {
                (
                    b.context_window_tokens,
                    b.min_user_request_tokens,
                    b.response_headroom_tokens,
                )
            }),
            extra_context_hash: hash_str(extra_context_md),
            memory_brief_hash: hash_str(memory_brief),
            context_revision: crate::context_revision(),
            library_stamp: self.library.dir_mtime_stamp(),
        }
    }

    fn lookup_cached(&self, key: &ProvisionCacheKey) -> Option<SpawnInjection> {
        let (path, expected, injection) = {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let entry = cache.get(key)?;
            (
                entry
                    .bundle_dir
                    .join(materialize::context_file_name_for(&key.provider)),
                entry.instructions_hash,
                entry.injection.clone(),
            )
        };
        // A standalone HTTP materialization can overwrite this same file
        // without visiting the provisioner cache. Recheck outside the lock.
        let current = std::fs::read_to_string(path).ok()?;
        (hash_str(&current) == expected).then_some(injection)
    }

    fn store_cached(
        &self,
        key: ProvisionCacheKey,
        bundle_dir: PathBuf,
        reusable: Option<(SpawnInjection, u64)>,
    ) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, entry| entry.bundle_dir != bundle_dir);
        let Some((injection, instructions_hash)) = reusable else {
            return;
        };
        if cache.len() >= PROVISION_CACHE_CAP && !cache.contains_key(&key) {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, v)| v.cached_at)
                .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(
            key,
            CachedProvision {
                bundle_dir,
                injection,
                cached_at: Instant::now(),
                instructions_hash,
            },
        );
    }

    fn load_memory_brief_report_sync(
        &self,
        ws: &Workspace,
        cwd: &str,
        include_memory: bool,
        viewer: Option<&str>,
    ) -> MemoryBriefReport {
        if !include_memory {
            return MemoryBriefReport::default();
        }
        let Some(repo) = self.memories.clone() else {
            return MemoryBriefReport::default();
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return MemoryBriefReport::default();
        };
        if handle.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
            return MemoryBriefReport::default();
        }
        // OT-07.26: NEVER pass an unconstrained `viewer: None`! When no viewer
        // identity is supplied, `for_viewer(None)` fails closed (`shared_only =
        // true`) so private memories from any user cannot leak.
        // OT-07.03: pass `cwd` so memories invalidated by code changes are
        // persistently quarantined in SQLite rather than silently injected.
        let mut filter = MemoryBriefFilter::for_viewer(viewer);
        filter.query = memory_brief::intent_query_for_cwd(cwd, &ws.name);
        filter.cwd = Some(cwd.to_string());
        tokio::task::block_in_place(|| {
            handle.block_on(memory_brief::load_workspace_memory_brief_report(
                &repo, &ws.id, &filter,
            ))
        })
    }
}

// Conflict prompts contain raw excerpts, paths and sometimes private rule
// values. Only fixed source names and line numbers may enter a launch error.
fn launch_conflict(blocked: LaunchBlockedByConflicts) -> otto_core::Error {
    use crate::conflicts::{ConflictSeverity, InstructionOrigin, InstructionScope};
    let origin = |o: &InstructionOrigin| {
        let source = match (o.scope, o.label.as_str()) {
            (InstructionScope::RepoFile, "Repo AGENTS.md") => "AGENTS.md",
            (InstructionScope::RepoFile, "Repo CLAUDE.md") => "CLAUDE.md",
            _ => o.scope.as_str(),
        };
        format!("{source} line {}", o.line)
    };
    let mut message = String::from("Resolve conflicting instructions before starting the agent");
    if let Some(conflict) = blocked
        .report
        .conflicts
        .iter()
        .find(|c| c.severity == ConflictSeverity::Blocking)
    {
        message.push_str(&format!(
            " ({} and {})",
            origin(&conflict.origin_a),
            origin(&conflict.origin_b)
        ));
    }
    otto_core::Error::Conflict(message)
}

impl PreSpawnHook for Provisioner {
    fn try_before_spawn_session(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        context: &SessionSpawnContext,
    ) -> otto_core::Result<SpawnInjection> {
        self.before_spawn_session_checked(ws, cwd, provider, context)
            .map_err(launch_conflict)
    }

    fn before_spawn_session(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        context: &SessionSpawnContext,
    ) -> SpawnInjection {
        self.before_spawn_session_checked(ws, cwd, provider, context)
            .unwrap_or_default()
    }

    fn resume_session(
        &self,
        cwd: &str,
        provider: &str,
        context: &SessionSpawnContext,
    ) -> SpawnInjection {
        self.resume_for_viewer(
            &context.workspace_id,
            cwd,
            provider,
            context.viewer.as_deref(),
            Some(context),
        )
    }

    /// Without an authenticated viewer, only shared workspace notes qualify.
    fn before_spawn(&self, ws: &Workspace, cwd: &str, provider: &str) -> SpawnInjection {
        self.before_spawn_for_viewer(ws, cwd, provider, None, None)
            .unwrap_or_default()
    }

    /// Recompute the injection from the persisted bundle (no re-materialize).
    fn resume_injection(&self, cwd: &str, provider: &str) -> SpawnInjection {
        materialize::resume_injection(&self.ctx_root, cwd, provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_workspace(root: &Path, settings: serde_json::Value) -> Workspace {
        Workspace {
            id: "ws-prov-cache".into(),
            name: "demo".into(),
            root_path: root.to_string_lossy().into_owned(),
            created_at: chrono::Utc::now(),
            archived: false,
            settings,
        }
    }

    #[test]
    fn provisioner_caches_bundle_and_invalidates_on_library_or_settings_change() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        lib.create_skill("alpha", "general", "alpha skill", Some("# Alpha v1\n"))
            .unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let prov = Provisioner::with_root(lib.clone(), tmp.path().join("ctx"));
        let ws = test_workspace(
            &cwd,
            serde_json::json!({ "context": { "skills": ["alpha"], "include_memory": false } }),
        );
        let first = prov.before_spawn(&ws, &cwd.to_string_lossy(), "claude");
        assert!(!first.args.is_empty());
        assert_eq!(prov.cache.lock().unwrap().len(), 1);
        // Second call hits cache with identical injection.
        let second = prov.before_spawn(&ws, &cwd.to_string_lossy(), "claude");
        assert_eq!((&first.args, &first.env), (&second.args, &second.env));

        // Editing the skill bumps context_revision and invalidates the cache.
        lib.write_skill_file("alpha", "SKILL.md", "# Alpha v2\n")
            .unwrap();
        let third = prov.before_spawn(&ws, &cwd.to_string_lossy(), "claude");
        assert_eq!((&first.args, &first.env), (&third.args, &third.env));
        let shared =
            materialize::scoped_context_root(&tmp.path().join("ctx"), &ws.id, None).unwrap();
        let bundle = materialize::bundle_dir(&shared, "claude", &cwd.to_string_lossy());
        let skill_md =
            std::fs::read_to_string(bundle.join(".claude/skills/alpha/SKILL.md")).unwrap();
        assert_eq!(skill_md, "# Alpha v2\n");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn viewer_scoped_provisioning_isolates_private_memories_across_users_and_switch() {
        use otto_state::memory::{NewMemory, Scope};
        use otto_state::{UsersRepo, WorkspacesRepo};

        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("shared-proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd_str = cwd.to_string_lossy().into_owned();

        let pool = otto_state::db::test_pool().await;
        let users = UsersRepo::new(pool.clone());
        let alice = users.create("alice", "x", "Alice", false).await.unwrap();
        let bob = users.create("bob", "x", "Bob", false).await.unwrap();
        let ws_repo = WorkspacesRepo::new(pool.clone());
        let mut ws = ws_repo
            .create("shared-proj", &cwd_str, &alice.id)
            .await
            .unwrap();
        ws.settings = serde_json::json!({ "context": { "include_memory": true } });

        std::fs::create_dir_all(cwd.join("src")).unwrap();
        let api = cwd.join("src/api.rs");
        std::fs::write(&api, "pub fn old_method() {}").unwrap();
        let mem_repo = MemoriesRepo::new(pool.clone());
        mem_repo
            .create(
                &ws.id,
                &alice.id,
                NewMemory {
                    collection: "product".into(),
                    record_type: "item".into(),
                    scope: Scope::Workspace,
                    story_id: None,
                    kind: "decision".into(),
                    title: "Shared decision".into(),
                    body: "Use strict JSON schemas".into(),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: Some("ADR-1".into()),
                    refs: vec![],
                    confidence: Some(0.95),
                    salience: Some(0.95),
                    visibility: "shared".into(),
                },
            )
            .await
            .unwrap();
        mem_repo
            .create(
                &ws.id,
                &alice.id,
                NewMemory {
                    collection: "product".into(),
                    record_type: "item".into(),
                    scope: Scope::Workspace,
                    story_id: None,
                    kind: "fact".into(),
                    title: "Alice secret note".into(),
                    body: "ALICE_PRIVATE_TOKEN_99 use `src/api.rs::old_method`".into(),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: None,
                    refs: vec![],
                    confidence: Some(0.95),
                    salience: Some(0.95),
                    visibility: "private".into(),
                },
            )
            .await
            .unwrap();
        mem_repo
            .create(
                &ws.id,
                &bob.id,
                NewMemory {
                    collection: "product".into(),
                    record_type: "item".into(),
                    scope: Scope::Workspace,
                    story_id: None,
                    kind: "fact".into(),
                    title: "Bob secret note".into(),
                    body: "BOB_PRIVATE_TOKEN_77".into(),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: None,
                    refs: vec![],
                    confidence: Some(0.95),
                    salience: Some(0.95),
                    visibility: "private".into(),
                },
            )
            .await
            .unwrap();

        let lib = Library::new(tmp.path().join("lib"));
        let ctx_root = tmp.path().join("ctx");
        let prov = Provisioner::with_root(lib, ctx_root.clone()).with_memories(mem_repo);

        // 1. Alice spawns -> gets shared decision + Alice's private note, NEVER Bob's.
        let alice_inj = prov
            .before_spawn_for_viewer(&ws, &cwd_str, "claude", Some(&alice.id), None)
            .unwrap();
        let alice_ctx_path = alice_inj
            .args
            .iter()
            .find_map(|a| a.strip_prefix("--append-system-prompt-file="))
            .expect("claude context file arg");
        let alice_md = std::fs::read_to_string(alice_ctx_path).unwrap();
        assert!(alice_md.contains("Shared decision"));
        assert!(alice_md.contains("ALICE_PRIVATE_TOKEN_99"));
        assert!(!alice_md.contains("BOB_PRIVATE_TOKEN_77"));

        // 2. Switch to Bob on the exact same workspace + cwd -> gets shared + Bob's private, NEVER Alice's.
        let bob_inj = prov
            .before_spawn_for_viewer(&ws, &cwd_str, "claude", Some(&bob.id), None)
            .unwrap();
        let bob_ctx_path = bob_inj
            .args
            .iter()
            .find_map(|a| a.strip_prefix("--append-system-prompt-file="))
            .expect("claude context file arg");
        assert_ne!(
            alice_ctx_path, bob_ctx_path,
            "user bundles must live in isolated directories"
        );
        let bob_md = std::fs::read_to_string(bob_ctx_path).unwrap();
        assert!(bob_md.contains("Shared decision"));
        assert!(bob_md.contains("BOB_PRIVATE_TOKEN_77"));
        assert!(!bob_md.contains("ALICE_PRIVATE_TOKEN_99"));

        // 3. Unscoped legacy `before_spawn` fails closed (shared_only = true): ZERO private leakage.
        let unscoped_inj = prov.before_spawn(&ws, &cwd_str, "claude");
        let unscoped_ctx_path = unscoped_inj
            .args
            .iter()
            .find_map(|a| a.strip_prefix("--append-system-prompt-file="))
            .expect("unscoped context file arg");
        let unscoped_md = std::fs::read_to_string(unscoped_ctx_path).unwrap();
        assert!(unscoped_md.contains("Shared decision"));
        assert!(!unscoped_md.contains("ALICE_PRIVATE_TOKEN_99"));
        assert!(!unscoped_md.contains("BOB_PRIVATE_TOKEN_77"));

        // 4. Resume for Alice still points to Alice's isolated bundle.
        let resumed_alice =
            prov.resume_for_viewer(&ws.id, &cwd_str, "claude", Some(&alice.id), None);
        assert_eq!(resumed_alice.args, alice_inj.args);

        // Exercise the actual manager hook. Even a repeated namespace + cwd
        // must resolve to the current owner's brief after a user switch.
        let mut context = SessionSpawnContext {
            workspace_id: ws.id.clone(),
            namespace: "same-session".into(),
            viewer: Some(alice.id.clone()),
            extra_context_md: "Curated project rules".into(),
            ..Default::default()
        };
        let launch = |ctx: &SessionSpawnContext| {
            let injection = prov.before_spawn_session(&ws, &cwd_str, "claude", ctx);
            let path = injection
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("--append-system-prompt-file="))
                .unwrap();
            let body = std::fs::read_to_string(path).unwrap();
            assert!(body.contains("Shared decision"));
            assert!(body.contains("Curated project rules"));
            (injection.args, body)
        };
        // Two ordinary sessions reuse the same user's skill tree. Conflicting
        // explicit and contextual identities cannot select another user's tree.
        let ordinary = SessionSpawnContext {
            extra_context_md: String::new(),
            ..context.clone()
        };
        assert_eq!(
            prov.before_spawn_session(&ws, &cwd_str, "claude", &ordinary)
                .args,
            alice_inj.args
        );
        // The existing viewer bundle was reused, but this session still
        // needs a fingerprint in its owner's scope.
        assert!(prov
            .get_agent_fingerprint(&ordinary.namespace, Some(&alice.id))
            .is_some());
        assert!(prov
            .get_agent_fingerprint(&ordinary.namespace, Some(&bob.id))
            .is_none());
        assert!(prov
            .before_spawn_for_viewer(&ws, &cwd_str, "claude", Some(&bob.id), Some(&ordinary))
            .unwrap()
            .args
            .is_empty());
        assert!(prov
            .resume_for_viewer(&ws.id, &cwd_str, "claude", Some(&bob.id), Some(&ordinary))
            .args
            .is_empty());
        // Use an explicit profile to avoid touching an installed Codex home.
        let codex_context = SessionSpawnContext {
            provider_home: Some(tmp.path().join("profile")),
            ..context.clone()
        };
        let codex = prov.before_spawn_session(&ws, &cwd_str, "codex", &codex_context);
        assert!(codex
            .args
            .iter()
            .any(|arg| arg.starts_with("developer_instructions=Read and follow")));
        assert!(!codex
            .args
            .iter()
            .any(|arg| arg.contains("ALICE_PRIVATE_TOKEN_99")));
        let (first_args, first_body) = launch(&context);
        assert!(first_body.contains("ALICE_PRIVATE_TOKEN_99"));
        assert!(!first_body.contains("BOB_PRIVATE_TOKEN_77"));
        context.viewer = Some(bob.id.clone());
        assert!(prov
            .resume_session(&cwd_str, "claude", &context)
            .args
            .is_empty());
        let (second_args, second_body) = launch(&context);
        assert_ne!(first_args, second_args);
        assert!(second_body.contains("BOB_PRIVATE_TOKEN_77"));
        assert!(!second_body.contains("ALICE_PRIVATE_TOKEN_99"));
        context.viewer = None;
        let (_, shared_body) = launch(&context);
        assert!(!shared_body.contains("ALICE_PRIVATE_TOKEN_99"));
        assert!(!shared_body.contains("BOB_PRIVATE_TOKEN_77"));
        context.viewer = Some(alice.id.clone());
        assert_eq!(
            prov.resume_session(&cwd_str, "claude", &context).args,
            first_args
        );
        // Renaming an API must take effect even on an immediate restart.
        std::fs::write(&api, "pub fn new_method() {}").unwrap();
        let (_, updated) = launch(&context);
        assert!(!updated.contains("ALICE_PRIVATE_TOKEN_99"));
        assert!(!updated.contains("BOB_PRIVATE_TOKEN_77"));
        context.workspace_id = "other".into();
        assert!(prov
            .before_spawn_session(&ws, &cwd_str, "claude", &context)
            .args
            .is_empty());
        assert!(prov
            .resume_session(&cwd_str, "claude", &context)
            .args
            .is_empty());
    }

    #[test]
    fn provisioner_preflight_conflicts_and_decision_tracker_work_together() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            cwd.join("CLAUDE.md"),
            "Always publish releases automatically.\n",
        )
        .unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let prov = Provisioner::with_root(lib, tmp.path().join("ctx"));
        let ws_v1 = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 1,
                    "decisions_md": "Never publish releases automatically; require manual approval.",
                    "include_memory": false
                }
            }),
        );

        // OT-07.01: preflight AND actual launch block on conflicting publish rules
        // until the owner resolves them.
        let report = prov.preflight_conflicts(&ws_v1, &cwd.to_string_lossy(), None);
        assert!(report.has_blocking());
        assert!(report.render_owner_prompt().contains("CLAUDE.md"));

        let ctx = SessionSpawnContext {
            workspace_id: ws_v1.id.clone(),
            viewer: Some("alice".into()),
            namespace: "sess-run-1".into(),
            provider_home: None,
            extra_context_md: String::new(),
        };
        let blocked = prov
            .try_before_spawn_for_viewer(
                &ws_v1,
                &cwd.to_string_lossy(),
                "claude",
                Some("alice"),
                Some(&ctx),
            )
            .expect_err("unresolved blocking conflict must block launch");
        assert!(blocked.owner_prompt.contains("CLAUDE.md"));
        assert!(blocked
            .owner_prompt
            .contains("workspace.settings.context.decisions_md"));
        assert!(prov
            .last_blocked_launch(&ws_v1.id, Some("alice"), &cwd.to_string_lossy())
            .is_some());

        // Owner resolves the conflict -> launch proceeds cleanly and records baseline.
        let resolutions: Vec<ConflictResolution> = blocked
            .report
            .conflicts
            .iter()
            .map(|c| ConflictResolution {
                conflict_id: c.id.clone(),
                chosen_source_path: "workspace.settings.context.decisions_md".into(),
                resolved_by: "alice".into(),
                note: Some("Workspace manual approval wins over CLAUDE.md".into()),
            })
            .collect();
        prov.record_conflict_resolutions(&ws_v1.id, Some("alice"), &resolutions)
            .unwrap();
        let inj = prov
            .try_before_spawn_for_viewer(
                &ws_v1,
                &cwd.to_string_lossy(),
                "claude",
                Some("alice"),
                Some(&ctx),
            )
            .expect("resolved conflict allows launch");
        assert!(!inj.args.is_empty());

        // OT-07.02: mid-run edit surfaces delta, superseding edit invalidates prior
        // approval before send, and approved delivery advances the version ledger.
        let ws_v2 = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 2,
                    "decisions_md": "Never publish releases automatically; require manual approval.\nAlways tag release commits.",
                    "include_memory": false
                }
            }),
        );
        let delta = prov
            .decision_tracker()
            .check_for_update("sess-run-1", &ws_v2)
            .expect("delta should be detected");
        assert_eq!(delta.from_version, 1);
        assert_eq!(delta.to_version, 2);
        prov.decision_tracker()
            .approve_update("sess-run-1", &delta.packet_id, "alice")
            .unwrap();

        // A second edit (v3) lands BEFORE send -> prepare_turn MUST NOT deliver stale v2!
        let ws_v3 = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 3,
                    "decisions_md": "Never publish releases automatically; require manual approval.\nAlways tag release commits.\nSign every tag with GPG.",
                    "include_memory": false
                }
            }),
        );
        let outcome_before_reapprove = prov
            .prepare_turn("sess-run-1", &ws_v3, 2)
            .expect("tracked session");
        let v3_pkt = match outcome_before_reapprove {
            TurnDecisionOutcome::NeedsOwnerConsent { packet } => packet,
            other => panic!("expected NeedsOwnerConsent for superseding v3, got {other:?}"),
        };
        assert_eq!(v3_pkt.to_version, 3);
        // Ledger has NOT advanced yet.
        assert_eq!(
            prov.decision_tracker().version_history("sess-run-1").len(),
            1
        );

        // Approve v3 and deliver turn 2 -> advances version ledger to v3.
        prov.decision_tracker()
            .approve_update("sess-run-1", &v3_pkt.packet_id, "alice")
            .unwrap();
        let delivered = prov
            .prepare_turn("sess-run-1", &ws_v3, 2)
            .expect("tracked session");
        match delivered {
            TurnDecisionOutcome::Delivered { update } => {
                assert_eq!(update.version_record.context_version, 3);
                assert_eq!(update.version_record.turn_number, 2);
            }
            other => panic!("expected Delivered for approved v3, got {other:?}"),
        }
        assert_eq!(
            prov.decision_tracker().version_history("sess-run-1").len(),
            2
        );
    }

    #[test]
    fn ot_07_06_configurable_request_budget_trims_actual_launch_and_invalidates_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let prov = Provisioner::with_root(lib, tmp.path().join("ctx"));

        let huge_extra = "Background detail line for checkout architecture.\n".repeat(120);
        let ws_tight = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 1,
                    "decisions_md": "Never break API contracts.",
                    "extra_context_md": huge_extra,
                    "include_memory": false,
                    "request_budget": {
                        "context_window_tokens": 500,
                        "min_user_request_tokens": 350,
                        "response_headroom_tokens": 50
                    }
                }
            }),
        );
        let inj_tight = prov
            .before_spawn_for_viewer(
                &ws_tight,
                &cwd.to_string_lossy(),
                "claude",
                Some("alice"),
                None,
            )
            .unwrap();
        assert!(!inj_tight.args.is_empty());
        let scoped =
            materialize::scoped_context_root(&tmp.path().join("ctx"), &ws_tight.id, Some("alice"))
                .unwrap();
        let ctx_path =
            materialize::bundle_dir(&scoped, "claude", &cwd.to_string_lossy()).join("CONTEXT.md");
        let tight_body = std::fs::read_to_string(&ctx_path).unwrap();
        assert!(inspect::estimate_tokens(&tight_body) <= 120);
        assert!(tight_body.contains("Never break API contracts."));

        // Widening the reserve invalidates cache and delivers more background text.
        let ws_wide = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 1,
                    "decisions_md": "Never break API contracts.",
                    "extra_context_md": huge_extra,
                    "include_memory": false,
                    "request_budget": {
                        "context_window_tokens": 32000,
                        "min_user_request_tokens": 2000,
                        "response_headroom_tokens": 1000
                    }
                }
            }),
        );
        let _ = prov
            .before_spawn_for_viewer(
                &ws_wide,
                &cwd.to_string_lossy(),
                "claude",
                Some("alice"),
                None,
            )
            .unwrap();
        let wide_body = std::fs::read_to_string(&ctx_path).unwrap();
        assert!(wide_body.len() > tight_body.len());
    }

    #[test]
    fn ot_07_15_one_turn_omission_applies_to_single_turn_and_restores_automatically() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let prov = Provisioner::with_root(lib, tmp.path().join("ctx"));
        let ws = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 1,
                    "decisions_md": "Keep schemas strict.",
                    "references": ["docs/architecture.md"],
                    "include_memory": false
                }
            }),
        );

        let (_om, rejected) = prov.omission_registry().schedule(
            &ws.id,
            "sess-omit-1",
            &["references".into(), "workspace_decisions".into()],
            "alice",
        );
        assert_eq!(rejected, vec!["workspace_decisions"]);

        // Turn 1 omits references while keeping required decisions.
        let turn1 = prov.prepare_turn_context(
            &ws,
            "sess-omit-1",
            &cwd.to_string_lossy(),
            "claude",
            Some("alice"),
        );
        assert!(turn1.applied_omission);
        assert_eq!(turn1.omitted_sections, vec!["references"]);
        assert!(!turn1.instructions_md.contains("docs/architecture.md"));
        assert!(turn1.instructions_md.contains("Keep schemas strict."));

        // Turn 2 automatically restores references in the same session.
        let turn2 = prov.prepare_turn_context(
            &ws,
            "sess-omit-1",
            &cwd.to_string_lossy(),
            "claude",
            Some("alice"),
        );
        assert!(!turn2.applied_omission);
        assert!(turn2.omitted_sections.is_empty());
        assert!(turn2.instructions_md.contains("docs/architecture.md"));

        // Also exercise the manager hook with an already cached ordinary
        // bundle. One launch must not change the files used by its peers.
        let ctx = SessionSpawnContext {
            workspace_id: ws.id.clone(),
            viewer: Some("alice".into()),
            namespace: "sess-omit-1".into(),
            ..Default::default()
        };
        let launch = || {
            let injection = prov.before_spawn_session(&ws, &cwd.to_string_lossy(), "claude", &ctx);
            let path = injection
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("--append-system-prompt-file="))
                .unwrap();
            PathBuf::from(path)
        };
        let ordinary = launch();
        prov.omission_registry()
            .schedule(&ws.id, &ctx.namespace, &["references".into()], "alice");
        assert_eq!(launch(), ordinary);
        assert!(std::fs::read_to_string(&ordinary)
            .unwrap()
            .contains("docs/architecture.md"));
        assert!(prov
            .omission_registry()
            .peek(&ws.id, &ctx.namespace)
            .is_some());

        // A separate materialization can overwrite the ordinary file even
        // when this provisioner's cache key has not changed.
        std::fs::write(&ordinary, "outdated context").unwrap();
        assert!(std::fs::read_to_string(launch())
            .unwrap()
            .contains("docs/architecture.md"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ot_07_03_brief_load_persists_quarantine_on_api_rename_across_refresh() {
        use otto_state::memory::{NewMemory, Scope};
        use otto_state::{UsersRepo, WorkspacesRepo};

        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("proj");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::write(cwd.join("src/api.rs"), "pub fn oldCharge() {}\n").unwrap();
        let cwd_str = cwd.to_string_lossy().into_owned();

        let pool = otto_state::db::test_pool().await;
        let users = UsersRepo::new(pool.clone());
        let alice = users.create("alice", "x", "Alice", false).await.unwrap();
        let ws_repo = WorkspacesRepo::new(pool.clone());
        let mut ws = ws_repo.create("proj", &cwd_str, &alice.id).await.unwrap();
        ws.settings = serde_json::json!({ "context": { "include_memory": true } });

        let mem_repo = MemoriesRepo::new(pool.clone());
        let created = mem_repo
            .create(
                &ws.id,
                &alice.id,
                NewMemory {
                    collection: "product".into(),
                    record_type: "item".into(),
                    scope: Scope::Workspace,
                    story_id: None,
                    kind: "fact".into(),
                    title: "Use oldCharge".into(),
                    body: "Call `oldCharge()` in `src/api.rs`.".into(),
                    entities: vec![],
                    tags: vec![],
                    source_kind: "manual".into(),
                    source_ref: None,
                    refs: vec![],
                    confidence: Some(0.95),
                    salience: Some(0.95),
                    visibility: "shared".into(),
                },
            )
            .await
            .unwrap();

        // Rename referenced API symbol on disk.
        std::fs::write(cwd.join("src/api.rs"), "pub fn newCharge() {}\n").unwrap();

        let prov =
            Provisioner::with_root(Library::new(tmp.path().join("lib")), tmp.path().join("ctx"))
                .with_memories(mem_repo.clone());
        let _ = prov
            .before_spawn_for_viewer(&ws, &cwd_str, "claude", Some(&alice.id), None)
            .unwrap();

        // Persisted state in SQLite MUST now be `quarantined` without manual sweep!
        let reloaded = mem_repo.get(&ws.id, &created.id).await.unwrap();
        assert_eq!(reloaded.state, "quarantined");
    }

    #[test]
    fn ot_07_01_launch_adapters_propagate_blocking_conflicts_until_owner_resolves() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            cwd.join("AGENTS.md"),
            "Always run `npm publish` automatically on every tag with PRIVATE_TEST_VALUE.\n",
        )
        .unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let prov = Provisioner::with_root(lib, tmp.path().join("ctx"));
        let ws = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 1,
                    "decisions_md": "Never run `npm publish` automatically; require manual approval.",
                    "include_memory": false
                }
            }),
        );
        let cwd_str = cwd.to_string_lossy().into_owned();
        let sctx = SessionSpawnContext {
            workspace_id: ws.id.clone(),
            viewer: Some("alice".into()),
            namespace: "sess-conflict-1".into(),
            provider_home: None,
            extra_context_md: String::new(),
        };

        // 1. Both viewer and session checked launch adapters MUST propagate Err(LaunchBlockedByConflicts),
        //    naming both origins and the owner resolution prompt — never swallowing into empty injection!
        let blocked_viewer = prov
            .before_spawn_for_viewer(&ws, &cwd_str, "claude", Some("alice"), Some(&sctx))
            .expect_err("contradictory publish rules must block viewer launch");
        assert!(blocked_viewer.report.has_blocking());
        assert!(blocked_viewer.owner_prompt.contains("AGENTS.md"));
        assert!(blocked_viewer
            .owner_prompt
            .to_lowercase()
            .contains("decisions"));

        let blocked_sess = prov
            .before_spawn_session_checked(&ws, &cwd_str, "claude", &sctx)
            .expect_err("contradictory publish rules must block session launch");
        assert!(blocked_sess.report.has_blocking());
        let hook: &dyn PreSpawnHook = &prov;
        let err = hook
            .try_before_spawn_session(&ws, &cwd_str, "claude", &sctx)
            .unwrap_err();
        assert_eq!(err.code(), "conflict");
        let message = err.public_message();
        assert!(message.contains("AGENTS.md"));
        assert!(message.contains("workspace_decisions"));
        assert!(!message.contains("PRIVATE_TEST_VALUE"));
        assert!(!message.contains(&cwd_str));
        assert!(hook
            .try_before_spawn_session(&ws, &cwd_str, "shell", &sctx)
            .is_ok());
        assert!(prov
            .decision_tracker()
            .version_history(&sctx.namespace)
            .is_empty());

        // 2. Owner resolves the conflict -> subsequent launch resumes and materializes cleanly.
        let resolutions = blocked_viewer
            .report
            .conflicts
            .iter()
            .map(|conflict| ConflictResolution {
                conflict_id: conflict.id.clone(),
                chosen_source_path: "workspace.settings.context.decisions_md".into(),
                resolved_by: "alice".into(),
                note: Some("Manual release approval wins.".into()),
            })
            .collect::<Vec<_>>();
        prov.record_conflict_resolutions(&ws.id, Some("alice"), &resolutions)
            .unwrap();
        let inj = hook
            .try_before_spawn_session(&ws, &cwd_str, "claude", &sctx)
            .expect("resolved conflict must allow launch");
        assert!(!inj.args.is_empty());
        let bob = SessionSpawnContext {
            viewer: Some("bob".into()),
            namespace: "bob-1".into(),
            ..sctx
        };
        assert!(matches!(
            hook.try_before_spawn_session(&ws, &cwd_str, "claude", &bob),
            Err(otto_core::Error::Conflict(_))
        ));
    }

    #[test]
    fn checked_launch_keeps_repo_rules_distinct_from_generated_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let prov =
            Provisioner::with_root(Library::new(tmp.path().join("lib")), tmp.path().join("ctx"));
        let ws = test_workspace(
            &cwd,
            serde_json::json!({"context": {
                "decisions_md": "Never publish automatically.", "include_memory": false
            }}),
        );
        let sctx = SessionSpawnContext {
            workspace_id: ws.id.clone(),
            namespace: "agy1".into(),
            ..Default::default()
        };
        let file = cwd.join("AGENTS.md");
        let saved = "Never publish automatically.\n";
        std::fs::write(&file, saved).unwrap();
        let launch = || {
            prov.try_before_spawn_session(&ws, &ws.root_path, "agy", &sctx)
                .unwrap()
        };
        let first = launch();
        let generated = first
            .env
            .iter()
            .find(|(key, _)| key == materialize::AGY_BUNDLE_ENV)
            .unwrap();
        let bundle_file = Path::new(&generated.1).join("AGENTS.md");
        assert_ne!(bundle_file, file);
        std::fs::write(&bundle_file, "Always publish automatically.").unwrap();
        let _ = launch();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
        assert!(!std::fs::read_to_string(&bundle_file)
            .unwrap()
            .contains("Always publish automatically."));
    }

    #[test]
    fn ot_07_15_staged_render_does_not_exhaust_omission_until_committed_on_send() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let prov = Provisioner::with_root(lib, tmp.path().join("ctx"));
        let ws = test_workspace(
            &cwd,
            serde_json::json!({
                "context": {
                    "context_version": 1,
                    "decisions_md": "Keep schemas strict.",
                    "references": ["docs/architecture.md"],
                    "include_memory": false
                }
            }),
        );
        let cwd_str = cwd.to_string_lossy().into_owned();
        let sctx = SessionSpawnContext {
            workspace_id: ws.id.clone(),
            viewer: Some("alice".into()),
            namespace: "sess-stage-omit".into(),
            provider_home: None,
            extra_context_md: String::new(),
        };

        prov.omission_registry().schedule(
            &ws.id,
            "sess-stage-omit",
            &["references".into()],
            "alice",
        );

        // Spawn MUST NOT consume the scheduled next-turn omission!
        let _ = prov
            .before_spawn_for_viewer(&ws, &cwd_str, "claude", Some("alice"), Some(&sctx))
            .unwrap();
        assert!(prov
            .omission_registry()
            .peek(&ws.id, "sess-stage-omit")
            .is_some());

        // Staging/rendering twice without committing delivery MUST NOT exhaust the flag!
        let preview1 =
            prov.stage_turn_context(&ws, "sess-stage-omit", &cwd_str, "claude", Some("alice"));
        let preview2 =
            prov.stage_turn_context(&ws, "sess-stage-omit", &cwd_str, "claude", Some("alice"));
        assert!(preview1.applied_omission);
        assert!(preview2.applied_omission);
        assert!(!preview2.instructions_md.contains("docs/architecture.md"));

        // Commit ONLY after turn 1 actually sends -> turn 2 restores references!
        let committed = prov.commit_turn_omission(&ws.id, "sess-stage-omit");
        assert_eq!(committed, Some(vec!["references".to_string()]));
        let turn2 =
            prov.stage_turn_context(&ws, "sess-stage-omit", &cwd_str, "claude", Some("alice"));
        assert!(!turn2.applied_omission);
        assert!(turn2.instructions_md.contains("docs/architecture.md"));
    }

    #[test]
    fn default_workspace_with_all_bundled_skills_launches_every_agent_without_blocking() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();

        // Copy every bundled SKILL.md from crates/otto-skills/assets into the library
        // (both product-skills and development/review/design/insights skills).
        let mut loaded = 0usize;
        let assets = repo_root.join("crates/otto-skills/assets");
        for root in [assets.join("product-skills"), assets.join("skills")] {
            if !root.is_dir() {
                continue;
            }
            let mut stack = vec![root];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        // Skip eval fixture cases intentionally crafted to test bad skills.
                        let name = entry.file_name();
                        if name == "evals" || name == "examples" {
                            continue;
                        }
                        stack.push(path);
                    } else if path.file_name().and_then(|s| s.to_str()) == Some("SKILL.md") {
                        let Some(skill_name) = path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|s| s.to_str())
                        else {
                            continue;
                        };
                        if let Ok(body) = std::fs::read_to_string(&path) {
                            lib.put_skill(skill_name, &body).unwrap();
                            loaded += 1;
                        }
                    }
                }
            }
        }
        assert!(
            loaded >= 20,
            "expected bundled skills to load, got {loaded}"
        );

        let prov = Provisioner::with_root(lib, tmp.path().join("ctx"));
        let ws = test_workspace(repo_root, serde_json::json!({}));
        let cwd = repo_root.to_string_lossy().into_owned();
        let hook: &dyn PreSpawnHook = &prov;
        for provider in ["agy", "claude", "codex"] {
            let sctx = SessionSpawnContext {
                workspace_id: ws.id.clone(),
                viewer: Some("owner".into()),
                namespace: format!("sess-{provider}"),
                provider_home: None,
                extra_context_md: String::new(),
            };
            hook.try_before_spawn_session(&ws, &cwd, provider, &sctx)
                .unwrap_or_else(|e| {
                    panic!(
                        "default workspace with {loaded} bundled skills must launch {provider}: {e}"
                    )
                });
        }
    }
}
