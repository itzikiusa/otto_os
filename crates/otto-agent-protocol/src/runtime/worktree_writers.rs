//! Competing-writer detection and reviewable isolated worktree coordination
//! for delegated agent threads.
//!
//! When multiple active writable sessions target the same git working tree,
//! parallel edits can silently clobber each other. This module provides:
//!
//! 1. [`detect_competing_writers`] — resolves canonical git working-tree roots
//!    (handling subdirectories, symlinks, and distinct linked worktrees) and
//!    identifies every active writable session targeting the same tree while
//!    ignoring read-only observers (`meta.read_only == true`), `Closed`, and
//!    `Dormant` threads.
//! 2. [`DelegatedWorktreeProvisioner`] / [`DelegatedWorktreeRequest`] /
//!    [`DelegatedWorktreeRecord`] — the host/runtime seam for provisioning a
//!    reviewable isolated worktree (`otto/subagent/<short_id>`) and recording
//!    `(worktree_path, branch, base_sha, parent_repo)` in `session.meta` so
//!    the parent thread or a human can inspect diffs and merge or discard
//!    cleanly, or fall back with an explicit conflict explanation.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use otto_core::agent_runtime::{OpenPeerReq, RuntimeSession, RuntimeSessionStatus};
use otto_core::{new_id, Error, Id, Result};
use serde::{Deserialize, Serialize};

use super::AgentRuntime;

/// `RuntimeSession::meta` key storing a provisioned isolated worktree's
/// review metadata (`worktree_path`, `branch`, `base_sha`, `parent_repo`, …).
pub const DELEGATED_WORKTREE_META_KEY: &str = "delegated_worktree";
/// `RuntimeSession::meta` key recording detected competing writers (and any
/// worktree-provisioning fallback explanation) when sharing a working tree.
pub const COMPETING_WRITERS_META_KEY: &str = "competing_writers";
/// Transient request meta flag opting a delegated thread into isolated
/// worktree provisioning (`true` → `IsolateOrWarn` unless an explicit
/// [`COMPETING_WRITER_POLICY_META_KEY`] overrides it).
pub const WORKTREE_ISOLATION_META_KEY: &str = "worktree_isolation";
/// Transient request meta key selecting a [`CompetingWriterPolicy`].
pub const COMPETING_WRITER_POLICY_META_KEY: &str = "competing_writer_policy";
/// Default branch prefix for isolated delegated subagent worktrees.
pub const DELEGATED_BRANCH_PREFIX: &str = "otto/subagent/";

/// Canonical working-tree identity resolved for a directory path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeIdentity {
    /// Canonical working directory of the session.
    pub canonical_cwd: PathBuf,
    /// Canonical root of the enclosing git working tree (or `canonical_cwd`
    /// when the path is not inside a git repository).
    pub worktree_root: PathBuf,
    /// `true` when `worktree_root` holds a `.git` directory (main checkout) or
    /// `.git` file (linked worktree / submodule).
    pub is_git_worktree: bool,
}

/// Another active writable session targeting the same working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompetingWriter {
    pub session_id: Id,
    pub title: String,
    pub provider: String,
    pub status: RuntimeSessionStatus,
    pub cwd: String,
    pub worktree_root: String,
}

/// Result of checking a target directory for competing writable sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompetingWritersReport {
    pub target_cwd: String,
    pub worktree_root: String,
    pub is_git_worktree: bool,
    pub competing: Vec<CompetingWriter>,
}

impl CompetingWritersReport {
    pub fn has_competing_writers(&self) -> bool {
        !self.competing.is_empty()
    }

    /// Plain-language warning listing the competing writable sessions and
    /// shared worktree path, or `None` when there is no conflict.
    pub fn warning_message(&self) -> Option<String> {
        if self.competing.is_empty() {
            return None;
        }
        let who = self
            .competing
            .iter()
            .map(|c| format!("\"{}\" ({}, id {})", c.title, c.provider, c.session_id))
            .collect::<Vec<_>>()
            .join(", ");
        let noun = if self.competing.len() == 1 {
            "active writable session targets"
        } else {
            "active writable sessions target"
        };
        Some(format!(
            "competing writers on {}: {} {noun} the same working tree ({who})",
            self.worktree_root,
            self.competing.len()
        ))
    }
}

/// How delegated thread creation responds when competing writable sessions
/// target the same working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompetingWriterPolicy {
    /// Allow opening in the shared directory, stamping competing-writer
    /// metadata and logging a warning when conflicts exist.
    #[default]
    Warn,
    /// Refuse with `Error::Conflict` naming the competing writers unless the
    /// thread is read-only or runs in a distinct worktree.
    Refuse,
    /// Provision a clean reviewable isolated worktree (`otto/subagent/<short_id>`)
    /// when competing writers exist (or isolation is forced); return
    /// `Error::Conflict` with a clear explanation if provisioning fails.
    IsolateOrRefuse,
    /// Provision a clean reviewable isolated worktree; if provisioning is not
    /// possible (e.g. non-git dir or detached HEAD), fall back to the shared
    /// directory with an explicit conflict explanation recorded in metadata and
    /// the parent timeline.
    IsolateOrWarn,
}

impl CompetingWriterPolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "warn" => Some(Self::Warn),
            "refuse" => Some(Self::Refuse),
            "isolate_or_refuse" => Some(Self::IsolateOrRefuse),
            "isolate_or_warn" => Some(Self::IsolateOrWarn),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Refuse => "refuse",
            Self::IsolateOrRefuse => "isolate_or_refuse",
            Self::IsolateOrWarn => "isolate_or_warn",
        }
    }

    /// Extract an explicit policy from session/request `meta`, if present.
    pub fn from_meta(meta: Option<&serde_json::Value>) -> Option<Self> {
        let obj = meta.and_then(serde_json::Value::as_object)?;
        if let Some(p) = obj
            .get(COMPETING_WRITER_POLICY_META_KEY)
            .and_then(serde_json::Value::as_str)
            .and_then(Self::parse)
        {
            return Some(p);
        }
        if obj
            .get(WORKTREE_ISOLATION_META_KEY)
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            return Some(Self::IsolateOrWarn);
        }
        None
    }
}

/// Request sent to [`DelegatedWorktreeProvisioner`] /
/// [`crate::RuntimeHost::provision_delegated_worktree`] to create an isolated
/// worktree for a delegated subagent thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedWorktreeRequest {
    pub repo_path: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktrees_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_override: Option<String>,
    #[serde(default)]
    pub allow_detached_head: bool,
}

impl DelegatedWorktreeRequest {
    pub fn new(repo_path: impl Into<String>, session_id: impl Into<String>) -> Self {
        Self {
            repo_path: repo_path.into(),
            session_id: session_id.into(),
            base_ref: None,
            worktrees_root: None,
            branch_override: None,
            allow_detached_head: false,
        }
    }
}

/// Reviewable metadata recorded on a delegated thread (`meta.delegated_worktree`)
/// so its parent and human reviewer can inspect diffs and merge or discard
/// cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedWorktreeRecord {
    pub worktree_path: String,
    pub branch: String,
    pub base_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    pub parent_repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_cwd: Option<String>,
    pub child_cwd: String,
    pub created_at: String,
    #[serde(default)]
    pub prepared_copied: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepared_cloned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepared_linked: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepared_skipped: Vec<String>,
}

impl DelegatedWorktreeRecord {
    pub fn to_meta_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    pub fn from_session_meta(meta: Option<&serde_json::Value>) -> Option<Self> {
        let v = meta?.get(DELEGATED_WORKTREE_META_KEY)?;
        serde_json::from_value(v.clone()).ok()
    }
}

/// Machine-readable fallback reason when isolated worktree provisioning cannot
/// run or cannot succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeProvisionFallbackCode {
    NotAGitRepo,
    UnbornHead,
    DetachedHead,
    BranchConflict,
    PathConflict,
    InvalidBranch,
    GitError,
    Unavailable,
}

/// Outcome returned by [`DelegatedWorktreeProvisioner::provision`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DelegatedWorktreeProvisionResult {
    Provisioned(Box<DelegatedWorktreeRecord>),
    Fallback {
        fallback_cwd: String,
        code: WorktreeProvisionFallbackCode,
        reason: String,
    },
}

/// Pluggable host/daemon provisioner that backs isolated worktree creation for
/// delegated subagents (production `otto-server` wires this to
/// `otto_git::worktree_ready::try_provision_delegated_worktree`).
#[async_trait::async_trait]
pub trait DelegatedWorktreeProvisioner: Send + Sync + 'static {
    async fn provision(&self, req: &DelegatedWorktreeRequest) -> DelegatedWorktreeProvisionResult;

    /// Best-effort cleanup if creating or prompting the child session fails
    /// immediately after provisioning.
    async fn rollback(&self, _record: &DelegatedWorktreeRecord) {}
}

/// Full result of [`AgentRuntime::open_isolated_peer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DelegatedPeerOutcome {
    pub session: RuntimeSession,
    pub competing: CompetingWritersReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<DelegatedWorktreeRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

/// Internal result passed from [`AgentRuntime::resolve_delegated_target`] to
/// `peers::open_linked`.
pub(super) struct ResolvedDelegationTarget {
    pub cwd: String,
    pub competing: CompetingWritersReport,
    pub worktree: Option<DelegatedWorktreeRecord>,
    pub fallback_reason: Option<String>,
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            let mut out = canon_parent;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// Resolve the canonical git working-tree root for `path`.
///
/// Walks upward from `canonical_cwd` stopping at the first `.git` directory
/// (main checkout) or `.git` file (linked worktree / submodule), so:
/// - subdirectories of the same checkout map to the same `worktree_root`;
/// - distinct linked worktrees (even nested inside a repo) map to distinct
///   `worktree_root` values;
/// - non-git directories fall back to `canonical_cwd` with
///   `is_git_worktree = false`.
pub fn resolve_worktree_identity(path: &Path) -> WorktreeIdentity {
    let canonical_cwd = canonicalize_best_effort(path);
    let start = if canonical_cwd.is_file() {
        canonical_cwd.parent().unwrap_or(&canonical_cwd)
    } else {
        canonical_cwd.as_path()
    };
    let mut dir = Some(start);
    while let Some(d) = dir {
        if d.join(".git").symlink_metadata().is_ok() {
            let worktree_root = d.to_path_buf();
            return WorktreeIdentity {
                canonical_cwd,
                worktree_root,
                is_git_worktree: true,
            };
        }
        dir = d.parent();
    }
    WorktreeIdentity {
        worktree_root: canonical_cwd.clone(),
        canonical_cwd,
        is_git_worktree: false,
    }
}

/// True when `session` is an active session that may write to its working tree
/// (not `read_only`, not `Closed`, and not `Dormant`).
pub fn is_writable_session(session: &RuntimeSession) -> bool {
    !session.meta_flag("read_only")
        && !matches!(
            session.status,
            RuntimeSessionStatus::Closed | RuntimeSessionStatus::Dormant
        )
}

/// Detect active writable sessions sharing the same canonical git working-tree
/// root (or canonical directory when outside git) as `target_cwd`.
///
/// - When `candidate_read_only` is `true`, the incoming observer never
///   competes with writers, so `competing` is empty.
/// - Read-only (`meta.read_only == true`), `Closed`, and `Dormant` sessions
///   are ignored.
/// - Sessions listed in `exclude_session_ids` are ignored.
pub fn detect_competing_writers<'a>(
    target_cwd: &str,
    candidate_read_only: bool,
    sessions: impl IntoIterator<Item = &'a RuntimeSession>,
    exclude_session_ids: &[&Id],
) -> CompetingWritersReport {
    let trimmed = target_cwd.trim();
    if trimmed.is_empty() {
        return CompetingWritersReport {
            target_cwd: String::new(),
            worktree_root: String::new(),
            is_git_worktree: false,
            competing: Vec::new(),
        };
    }
    let target = resolve_worktree_identity(Path::new(trimmed));
    let worktree_root = target.worktree_root.to_string_lossy().into_owned();
    if candidate_read_only {
        return CompetingWritersReport {
            target_cwd: trimmed.to_string(),
            worktree_root,
            is_git_worktree: target.is_git_worktree,
            competing: Vec::new(),
        };
    }

    let mut competing = Vec::new();
    for s in sessions {
        if exclude_session_ids.contains(&&s.id) {
            continue;
        }
        if !is_writable_session(s) || s.cwd.trim().is_empty() {
            continue;
        }
        let other = resolve_worktree_identity(Path::new(s.cwd.trim()));
        if other.worktree_root == target.worktree_root {
            competing.push(CompetingWriter {
                session_id: s.id.clone(),
                title: s.title.clone(),
                provider: s.provider_slug().to_string(),
                status: s.status,
                cwd: s.cwd.clone(),
                worktree_root: other.worktree_root.to_string_lossy().into_owned(),
            });
        }
    }
    competing.sort_by(|a, b| a.session_id.cmp(&b.session_id));

    CompetingWritersReport {
        target_cwd: trimmed.to_string(),
        worktree_root,
        is_git_worktree: target.is_git_worktree,
        competing,
    }
}

/// Parent timeline notice when a delegated thread was provisioned with a
/// reviewable isolated git worktree.
pub fn delegated_worktree_notice(
    child: &RuntimeSession,
    record: &DelegatedWorktreeRecord,
) -> String {
    let short_sha = &record.base_sha[..record.base_sha.len().min(8)];
    format!(
        "Isolated worktree ready for \"{}\" on branch {} (base {short_sha}) at {}",
        child.title, record.branch, record.worktree_path
    )
}

/// Parent timeline warning when a delegated thread shares a writable working
/// tree with other active writers (or when worktree isolation fell back).
pub fn competing_writers_notice(
    child: &RuntimeSession,
    report: &CompetingWritersReport,
    fallback_reason: Option<&str>,
) -> String {
    match (report.warning_message(), fallback_reason) {
        (Some(warn), Some(reason)) => format!(
            "Warning for \"{}\": {reason}. Continuing in shared tree — {warn}",
            child.title
        ),
        (None, Some(reason)) => format!(
            "Worktree isolation unavailable for \"{}\": {reason}",
            child.title
        ),
        (Some(warn), None) => format!("Warning for \"{}\": {warn}", child.title),
        (None, None) => format!(
            "Delegated thread \"{}\" running in {}",
            child.title, report.worktree_root
        ),
    }
}

/// Context line added to a delegated subagent's opening task prompt when it
/// runs inside a provisioned isolated worktree.
pub fn delegated_worktree_task_context(record: &DelegatedWorktreeRecord) -> String {
    let short_sha = &record.base_sha[..record.base_sha.len().min(8)];
    format!(
        "[Isolated git worktree: branch {} from {short_sha} at {}. Your edits stay isolated \
         from the parent checkout for review and merge/discard.]",
        record.branch, record.worktree_path
    )
}

fn stamp_competing_meta(
    meta: &mut Option<serde_json::Value>,
    report: &CompetingWritersReport,
    fallback: Option<(WorktreeProvisionFallbackCode, &str)>,
) {
    let m = meta.get_or_insert_with(|| serde_json::json!({}));
    let Some(obj) = m.as_object_mut() else {
        return;
    };
    let mut entry = serde_json::json!({
        "worktree_root": report.worktree_root,
        "is_git_worktree": report.is_git_worktree,
        "competing": report.competing,
    });
    if let (Some(map), Some((code, reason))) = (entry.as_object_mut(), fallback) {
        map.insert(
            "fallback_code".into(),
            serde_json::to_value(code).unwrap_or_default(),
        );
        map.insert("fallback_reason".into(), serde_json::json!(reason));
    }
    obj.insert(COMPETING_WRITERS_META_KEY.into(), entry);
}

impl AgentRuntime {
    /// Install the host's isolated worktree provisioner (called once at daemon
    /// boot by `otto-server` to wire `otto-git::worktree_ready`).
    pub fn set_worktree_provisioner(&self, provisioner: Arc<dyn DelegatedWorktreeProvisioner>) {
        let _ = self.inner.worktree_provisioner.set(provisioner);
    }

    /// Detect active writable sessions across `workspace_id` (plus any live
    /// in-memory sessions in other workspaces targeting the same directory on
    /// disk) that share the same canonical git working tree as `target_cwd`.
    pub async fn competing_writers_at(
        &self,
        workspace_id: &Id,
        target_cwd: &str,
        candidate_read_only: bool,
        exclude_session_ids: &[&Id],
    ) -> Result<CompetingWritersReport> {
        let mut sessions = self.list(workspace_id, None).await?;
        let mut seen: HashSet<Id> = sessions.iter().map(|s| s.id.clone()).collect();
        for entry in self.inner.live.iter() {
            let s = entry.value().lock().session.clone();
            if seen.insert(s.id.clone()) {
                sessions.push(s);
            }
        }
        Ok(detect_competing_writers(
            target_cwd,
            candidate_read_only,
            sessions.iter(),
            exclude_session_ids,
        ))
    }

    /// Detect other active writable sessions sharing `session_id`'s working
    /// tree.
    pub async fn competing_writers(&self, session_id: &Id) -> Result<CompetingWritersReport> {
        let s = self.get(session_id).await?;
        self.competing_writers_at(
            &s.workspace_id,
            &s.cwd,
            s.meta_flag("read_only"),
            &[session_id],
        )
        .await
    }

    /// Extract the provisioned worktree metadata from a session, if present.
    pub fn delegated_worktree_record(session: &RuntimeSession) -> Option<DelegatedWorktreeRecord> {
        DelegatedWorktreeRecord::from_session_meta(session.meta.as_ref())
    }

    pub(super) async fn provision_worktree_via_host(
        &self,
        req: &DelegatedWorktreeRequest,
    ) -> DelegatedWorktreeProvisionResult {
        if let Some(p) = self.inner.worktree_provisioner.get() {
            return p.provision(req).await;
        }
        self.inner.host.provision_delegated_worktree(req).await
    }

    pub(super) async fn rollback_worktree_via_host(&self, record: &DelegatedWorktreeRecord) {
        if let Some(p) = self.inner.worktree_provisioner.get() {
            p.rollback(record).await;
        } else {
            self.inner.host.rollback_delegated_worktree(record).await;
        }
    }

    /// Evaluate competing writers and (when policy requests it) provision an
    /// isolated worktree before `open_linked` creates a child session.
    pub(super) async fn resolve_delegated_target(
        &self,
        caller: &RuntimeSession,
        effective_cwd: String,
        child_read_only: bool,
        meta: &mut Option<serde_json::Value>,
        explicit_policy: Option<CompetingWriterPolicy>,
    ) -> Result<ResolvedDelegationTarget> {
        let policy = explicit_policy.or_else(|| CompetingWriterPolicy::from_meta(meta.as_ref()));
        let force_isolate = meta
            .as_ref()
            .and_then(|m| m.get(WORKTREE_ISOLATION_META_KEY))
            .and_then(serde_json::Value::as_bool)
            == Some(true);

        // Strip transient delegation control keys so only the persisted result
        // (`delegated_worktree` / `competing_writers`) lands on `session.meta`.
        if let Some(obj) = meta.as_mut().and_then(serde_json::Value::as_object_mut) {
            obj.remove(WORKTREE_ISOLATION_META_KEY);
            obj.remove(COMPETING_WRITER_POLICY_META_KEY);
        }

        let competing = self
            .competing_writers_at(&caller.workspace_id, &effective_cwd, child_read_only, &[])
            .await?;

        if child_read_only {
            return Ok(ResolvedDelegationTarget {
                cwd: effective_cwd,
                competing,
                worktree: None,
                fallback_reason: None,
            });
        }

        match policy {
            Some(CompetingWriterPolicy::Refuse) => {
                if let Some(msg) = competing.warning_message() {
                    return Err(Error::Conflict(msg));
                }
                Ok(ResolvedDelegationTarget {
                    cwd: effective_cwd,
                    competing,
                    worktree: None,
                    fallback_reason: None,
                })
            }
            Some(CompetingWriterPolicy::IsolateOrRefuse)
            | Some(CompetingWriterPolicy::IsolateOrWarn) => {
                let strict = matches!(policy, Some(CompetingWriterPolicy::IsolateOrRefuse));
                if !(force_isolate || competing.has_competing_writers()) {
                    return Ok(ResolvedDelegationTarget {
                        cwd: effective_cwd,
                        competing,
                        worktree: None,
                        fallback_reason: None,
                    });
                }
                let hint = new_id();
                let req = DelegatedWorktreeRequest::new(&effective_cwd, hint);
                match self.provision_worktree_via_host(&req).await {
                    DelegatedWorktreeProvisionResult::Provisioned(record) => {
                        let m = meta.get_or_insert_with(|| serde_json::json!({}));
                        if let Some(obj) = m.as_object_mut() {
                            obj.insert(DELEGATED_WORKTREE_META_KEY.into(), record.to_meta_value());
                        }
                        let cwd = record.child_cwd.clone();
                        Ok(ResolvedDelegationTarget {
                            cwd,
                            competing,
                            worktree: Some(*record),
                            fallback_reason: None,
                        })
                    }
                    DelegatedWorktreeProvisionResult::Fallback {
                        fallback_cwd,
                        code,
                        reason,
                    } => {
                        if strict {
                            return Err(Error::Conflict(reason));
                        }
                        tracing::warn!(
                            caller = %caller.id,
                            cwd = %effective_cwd,
                            code = ?code,
                            "delegated worktree isolation fell back: {reason}"
                        );
                        stamp_competing_meta(meta, &competing, Some((code, &reason)));
                        Ok(ResolvedDelegationTarget {
                            cwd: fallback_cwd,
                            competing,
                            worktree: None,
                            fallback_reason: Some(reason),
                        })
                    }
                }
            }
            Some(CompetingWriterPolicy::Warn) => {
                if let Some(warn) = competing.warning_message() {
                    tracing::warn!(caller = %caller.id, "{warn}");
                    stamp_competing_meta(meta, &competing, None);
                }
                Ok(ResolvedDelegationTarget {
                    cwd: effective_cwd,
                    competing,
                    worktree: None,
                    fallback_reason: None,
                })
            }
            None => {
                if competing.is_git_worktree {
                    if let Some(warn) = competing.warning_message() {
                        tracing::warn!(caller = %caller.id, "{warn}");
                        stamp_competing_meta(meta, &competing, None);
                    }
                }
                Ok(ResolvedDelegationTarget {
                    cwd: effective_cwd,
                    competing,
                    worktree: None,
                    fallback_reason: None,
                })
            }
        }
    }

    /// Open a linked peer thread with an explicit [`CompetingWriterPolicy`]
    /// (e.g. `IsolateOrRefuse` or `IsolateOrWarn`), returning the created
    /// session together with competing-writer diagnostics and any provisioned
    /// isolated worktree metadata.
    pub async fn open_isolated_peer(
        &self,
        caller: &Id,
        mut req: OpenPeerReq,
        policy: CompetingWriterPolicy,
    ) -> Result<DelegatedPeerOutcome> {
        use otto_core::agent_runtime::{ChildOpener, CHILD_META_KEY};

        let target = req.meta.get_or_insert_with(|| serde_json::json!({}));
        if let Some(dst) = target.as_object_mut() {
            dst.entry(CHILD_META_KEY).or_insert_with(|| {
                super::children::child_meta(caller, ChildOpener::Agent)[CHILD_META_KEY].clone()
            });
            if matches!(
                policy,
                CompetingWriterPolicy::IsolateOrRefuse | CompetingWriterPolicy::IsolateOrWarn
            ) {
                dst.entry(WORKTREE_ISOLATION_META_KEY)
                    .or_insert_with(|| serde_json::Value::Bool(true));
            }
        }
        let (session, resolved) = self
            .open_linked_with_policy(caller, req, true, Some(policy))
            .await?;
        Ok(DelegatedPeerOutcome {
            session,
            competing: resolved.competing,
            worktree: resolved.worktree,
            fallback_reason: resolved.fallback_reason,
        })
    }
}

#[cfg(test)]
pub(super) async fn run_test_git(dir: &Path, args: &[&str]) -> String {
    let out = otto_git_cmd::hardened_command()
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()
        .await
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use otto_core::agent_runtime::{RuntimeAccessMode, RuntimeProvider};
    use tokio::process::Command;

    fn make_session(
        id: &str,
        title: &str,
        cwd: &Path,
        status: RuntimeSessionStatus,
        read_only: bool,
    ) -> RuntimeSession {
        let meta = if read_only {
            Some(serde_json::json!({ "read_only": true }))
        } else {
            None
        };
        RuntimeSession {
            title_auto: false,
            id: id.into(),
            workspace_id: "ws-1".into(),
            provider: RuntimeProvider::Claude,
            title: title.into(),
            cwd: cwd.to_string_lossy().into_owned(),
            model: None,
            effort: None,
            native_thread_id: None,
            status,
            access_mode: RuntimeAccessMode::AutoAcceptEdits,
            created_by: "user-1".into(),
            created_at: Utc::now(),
            last_active_at: Utc::now(),
            last_sequence: 0,
            parent_id: None,
            ui_control: None,
            background_tasks: Vec::new(),
            capabilities: Default::default(),
            meta,
            last_turn_status: None,
            last_error_class: None,
        }
    }

    async fn init_repo_with_worktree() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let sub = repo.join("crates/core");
        std::fs::create_dir_all(&sub).unwrap();
        run_test_git(&repo, &["init", "-q", "-b", "main"]).await;
        run_test_git(&repo, &["config", "user.email", "otto@test.local"]).await;
        run_test_git(&repo, &["config", "user.name", "Otto Test"]).await;
        run_test_git(&repo, &["config", "commit.gpgsign", "false"]).await;
        std::fs::write(sub.join("lib.rs"), "pub fn ok() {}\n").unwrap();
        run_test_git(&repo, &["add", "."]).await;
        run_test_git(&repo, &["commit", "-qm", "init"]).await;

        let wt = root.join("repo-otto-subagent-1");
        run_test_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "otto/subagent/1",
                wt.to_str().unwrap(),
                "HEAD",
            ],
        )
        .await;
        (tmp, repo, sub, wt)
    }

    #[tokio::test]
    async fn competing_writers_detected_for_two_writable_sessions_in_same_repo_or_subdir() {
        let (_tmp, repo, sub, _wt) = init_repo_with_worktree().await;
        let lead = make_session(
            "sess-lead",
            "Lead Feature",
            &repo,
            RuntimeSessionStatus::Working,
            false,
        );
        let other_sub = make_session(
            "sess-sub",
            "Refactor Core",
            &sub,
            RuntimeSessionStatus::Idle,
            false,
        );
        let closed = make_session(
            "sess-closed",
            "Old Thread",
            &repo,
            RuntimeSessionStatus::Closed,
            false,
        );
        let dormant = make_session(
            "sess-dormant",
            "Sleeping Thread",
            &repo,
            RuntimeSessionStatus::Dormant,
            false,
        );

        let report = detect_competing_writers(
            sub.to_str().unwrap(),
            false,
            [&lead, &other_sub, &closed, &dormant],
            &[],
        );
        assert!(report.is_git_worktree);
        assert!(report.has_competing_writers());
        assert_eq!(report.worktree_root, repo.to_string_lossy());
        let ids: Vec<&str> = report
            .competing
            .iter()
            .map(|c| c.session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["sess-lead", "sess-sub"]);
        let warn = report.warning_message().unwrap();
        assert!(warn.contains("Lead Feature"), "{warn}");
        assert!(warn.contains("sess-lead"), "{warn}");

        // Excluding `sess-sub` leaves only `sess-lead`.
        let sub_id = Id::from("sess-sub");
        let filtered = detect_competing_writers(
            sub.to_str().unwrap(),
            false,
            [&lead, &other_sub],
            &[&sub_id],
        );
        assert_eq!(filtered.competing.len(), 1);
        assert_eq!(filtered.competing[0].session_id, "sess-lead");
    }

    #[tokio::test]
    async fn read_only_observer_and_writable_session_are_allowed() {
        let (_tmp, repo, _sub, _wt) = init_repo_with_worktree().await;
        let writer = make_session(
            "sess-writer",
            "Implement API",
            &repo,
            RuntimeSessionStatus::Working,
            false,
        );
        let observer = make_session(
            "sess-observer",
            "Code Reviewer",
            &repo,
            RuntimeSessionStatus::Working,
            true,
        );

        // New writable session sees only the writable session, ignoring the read-only observer.
        let writer_id = Id::from("sess-writer");
        let report_for_writer = detect_competing_writers(
            repo.to_str().unwrap(),
            false,
            [&writer, &observer],
            &[&writer_id],
        );
        assert!(!report_for_writer.has_competing_writers());
        assert!(report_for_writer.warning_message().is_none());

        // New read-only observer never competes with an existing writable session.
        let report_for_observer =
            detect_competing_writers(repo.to_str().unwrap(), true, [&writer], &[]);
        assert!(!report_for_observer.has_competing_writers());
    }

    #[tokio::test]
    async fn writable_sessions_in_distinct_git_worktrees_are_allowed() {
        let (_tmp, repo, _sub, wt) = init_repo_with_worktree().await;
        let main_writer = make_session(
            "sess-main",
            "Main Checkout",
            &repo,
            RuntimeSessionStatus::Working,
            false,
        );
        let wt_writer = make_session(
            "sess-wt",
            "Isolated Subagent",
            &wt,
            RuntimeSessionStatus::Working,
            false,
        );

        // Checking the linked worktree against the main checkout reports zero conflicts.
        let report_wt = detect_competing_writers(wt.to_str().unwrap(), false, [&main_writer], &[]);
        assert!(report_wt.is_git_worktree);
        assert!(!report_wt.has_competing_writers());
        assert_eq!(report_wt.worktree_root, wt.to_string_lossy());

        // Checking the main checkout against the linked worktree also reports zero conflicts.
        let report_main =
            detect_competing_writers(repo.to_str().unwrap(), false, [&wt_writer], &[]);
        assert!(report_main.is_git_worktree);
        assert!(!report_main.has_competing_writers());
        assert_eq!(report_main.worktree_root, repo.to_string_lossy());

        // A second writable session inside the SAME linked worktree IS detected.
        let wt_sub = wt.join("crates/core");
        let report_same_wt =
            detect_competing_writers(wt_sub.to_str().unwrap(), false, [&wt_writer], &[]);
        assert!(report_same_wt.has_competing_writers());
        assert_eq!(report_same_wt.competing[0].session_id, "sess-wt");
    }

    #[test]
    fn policy_and_delegated_worktree_record_round_trip() {
        assert_eq!(
            CompetingWriterPolicy::from_meta(Some(&serde_json::json!({
                "worktree_isolation": true
            }))),
            Some(CompetingWriterPolicy::IsolateOrWarn)
        );
        assert_eq!(
            CompetingWriterPolicy::from_meta(Some(&serde_json::json!({
                "competing_writer_policy": "isolate_or_refuse"
            }))),
            Some(CompetingWriterPolicy::IsolateOrRefuse)
        );
        let rec = DelegatedWorktreeRecord {
            worktree_path: "/tmp/repo-otto-subagent-abc".into(),
            branch: "otto/subagent/abc".into(),
            base_sha: "0123456789abcdef0123456789abcdef01234567".into(),
            base_branch: Some("main".into()),
            parent_repo: "/tmp/repo".into(),
            relative_cwd: None,
            child_cwd: "/tmp/repo-otto-subagent-abc".into(),
            created_at: "2026-12-20T00:00:00Z".into(),
            prepared_copied: 1,
            prepared_cloned: vec!["node_modules".into()],
            prepared_linked: Vec::new(),
            prepared_skipped: Vec::new(),
        };
        let meta = serde_json::json!({ DELEGATED_WORKTREE_META_KEY: rec.to_meta_value() });
        assert_eq!(
            DelegatedWorktreeRecord::from_session_meta(Some(&meta)),
            Some(rec)
        );
    }

    struct MiniHost {
        root: String,
    }

    #[async_trait::async_trait]
    impl crate::host::RuntimeHost for MiniHost {
        async fn workspace(&self, id: &Id) -> Result<otto_core::domain::Workspace> {
            Ok(otto_core::domain::Workspace {
                id: id.clone(),
                name: "W".into(),
                root_path: self.root.clone(),
                settings: serde_json::json!({}),
                archived: false,
                created_at: Utc::now(),
            })
        }

        async fn sandboxed(&self, _s: &RuntimeSession) -> bool {
            false
        }

        async fn prepare_spawn(
            &self,
            _ws: &otto_core::domain::Workspace,
            _s: &RuntimeSession,
            _spec: &mut crate::driver::LaunchSpec,
            _mcp: crate::driver::McpDelivery,
        ) -> Result<Vec<crate::driver::McpServerDef>> {
            Ok(Vec::new())
        }

        fn publish(
            &self,
            _s: &RuntimeSession,
            _event: Arc<otto_core::agent_runtime::RuntimeEvent>,
        ) {
        }
    }

    struct RealGitWorktreeProvisioner {
        worktrees_dir: PathBuf,
    }

    #[async_trait::async_trait]
    impl DelegatedWorktreeProvisioner for RealGitWorktreeProvisioner {
        async fn provision(
            &self,
            req: &DelegatedWorktreeRequest,
        ) -> DelegatedWorktreeProvisionResult {
            let repo = PathBuf::from(&req.repo_path);
            let top = Command::new("git")
                .current_dir(&repo)
                .env("GIT_TERMINAL_PROMPT", "0")
                .args(["rev-parse", "--show-toplevel"])
                .output()
                .await;
            let Ok(out) = top else {
                return DelegatedWorktreeProvisionResult::Fallback {
                    fallback_cwd: req.repo_path.clone(),
                    code: WorktreeProvisionFallbackCode::NotAGitRepo,
                    reason: "not inside a git repository".into(),
                };
            };
            if !out.status.success() {
                return DelegatedWorktreeProvisionResult::Fallback {
                    fallback_cwd: req.repo_path.clone(),
                    code: WorktreeProvisionFallbackCode::NotAGitRepo,
                    reason: format!("'{}' is not inside a git repository", req.repo_path),
                };
            }
            let parent_repo = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
                .canonicalize()
                .unwrap();
            let head_out = Command::new("git")
                .current_dir(&parent_repo)
                .args(["rev-parse", "HEAD"])
                .output()
                .await
                .unwrap();
            let base_sha = String::from_utf8_lossy(&head_out.stdout).trim().to_string();
            let short: String = req
                .session_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(10)
                .collect::<String>()
                .to_ascii_lowercase();
            let branch = format!("{DELEGATED_BRANCH_PREFIX}{short}");
            std::fs::create_dir_all(&self.worktrees_dir).unwrap();
            let wt_path = self.worktrees_dir.join(format!("wt-{short}"));
            let add = Command::new("git")
                .current_dir(&parent_repo)
                .args([
                    "worktree",
                    "add",
                    "-b",
                    &branch,
                    wt_path.to_str().unwrap(),
                    &base_sha,
                ])
                .output()
                .await
                .unwrap();
            assert!(
                add.status.success(),
                "git worktree add failed: {}",
                String::from_utf8_lossy(&add.stderr)
            );
            let canon_wt = wt_path.canonicalize().unwrap();
            let wt_str = canon_wt.to_string_lossy().into_owned();
            DelegatedWorktreeProvisionResult::Provisioned(Box::new(DelegatedWorktreeRecord {
                worktree_path: wt_str.clone(),
                branch,
                base_sha,
                base_branch: Some("main".into()),
                parent_repo: parent_repo.to_string_lossy().into_owned(),
                relative_cwd: None,
                child_cwd: wt_str,
                created_at: Utc::now().to_rfc3339(),
                prepared_copied: 0,
                prepared_cloned: Vec::new(),
                prepared_linked: Vec::new(),
                prepared_skipped: Vec::new(),
            }))
        }
    }

    async fn test_runtime(root: &Path) -> AgentRuntime {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) \
             VALUES ('u1', 'u', 'x', 'U', 0, ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w1', 'W', ?, ?)",
        )
        .bind(root.to_string_lossy().as_ref())
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        let db: otto_state::DbPool = pool.into();
        let host = Arc::new(MiniHost {
            root: root.to_string_lossy().into_owned(),
        });
        AgentRuntime::new(
            otto_state::AgentRuntimeRepo::new(db),
            host,
            crate::default_drivers(),
            crate::runtime::RuntimeConfig::default(),
        )
    }

    #[tokio::test]
    async fn runtime_refuses_competing_writable_peer_and_allows_read_only_observer() {
        let (_tmp, repo, _sub, _wt) = init_repo_with_worktree().await;
        let rt = test_runtime(&repo).await;
        let lead = rt
            .create(
                &"u1".into(),
                &"w1".into(),
                otto_core::agent_runtime::CreateRuntimeSessionReq {
                    title_auto: false,
                    provider: Some(RuntimeProvider::Claude),
                    cwd: Some(repo.to_string_lossy().into_owned()),
                    title: Some("Lead Writer".into()),
                    model: None,
                    access_mode: Some(RuntimeAccessMode::AutoAcceptEdits),
                    meta: None,
                },
            )
            .await
            .unwrap();

        // A second writable peer in the same checkout is refused under Refuse policy.
        let err = rt
            .open_isolated_peer(
                &lead.id,
                OpenPeerReq {
                    provider: RuntimeProvider::Codex,
                    prompt: None,
                    title: Some("Competing Child".into()),
                    model: None,
                    effort: None,
                    cwd: None,
                    meta: None,
                },
                CompetingWriterPolicy::Refuse,
            )
            .await
            .unwrap_err();
        match err {
            Error::Conflict(msg) => {
                assert!(msg.contains("Lead Writer"), "{msg}");
                assert!(msg.contains(lead.id.as_str()), "{msg}");
            }
            other => panic!("expected Conflict, got {other:?}"),
        }

        // A read-only observer peer on the same checkout is allowed even under Refuse policy.
        let observer = rt
            .open_isolated_peer(
                &lead.id,
                OpenPeerReq {
                    provider: RuntimeProvider::Codex,
                    prompt: None,
                    title: Some("Read-only Reviewer".into()),
                    model: None,
                    effort: None,
                    cwd: None,
                    meta: Some(serde_json::json!({ "read_only": true })),
                },
                CompetingWriterPolicy::Refuse,
            )
            .await
            .unwrap();
        assert!(observer.session.meta_flag("read_only"));
        assert!(!observer.competing.has_competing_writers());
        assert!(observer.worktree.is_none());
    }

    #[tokio::test]
    async fn runtime_provisions_isolated_worktree_and_eliminates_competing_writers() {
        let (_tmp, repo, _sub, _wt) = init_repo_with_worktree().await;
        let rt = test_runtime(&repo).await;
        rt.set_worktree_provisioner(Arc::new(RealGitWorktreeProvisioner {
            worktrees_dir: repo.parent().unwrap().join("delegated-wts"),
        }));

        let lead = rt
            .create(
                &"u1".into(),
                &"w1".into(),
                otto_core::agent_runtime::CreateRuntimeSessionReq {
                    title_auto: false,
                    provider: Some(RuntimeProvider::Claude),
                    cwd: Some(repo.to_string_lossy().into_owned()),
                    title: Some("Parent Agent".into()),
                    model: None,
                    access_mode: Some(RuntimeAccessMode::AutoAcceptEdits),
                    meta: None,
                },
            )
            .await
            .unwrap();

        let outcome = rt
            .open_isolated_peer(
                &lead.id,
                OpenPeerReq {
                    provider: RuntimeProvider::Codex,
                    prompt: None,
                    title: Some("Isolated Worker".into()),
                    model: None,
                    effort: None,
                    cwd: None,
                    meta: None,
                },
                CompetingWriterPolicy::IsolateOrRefuse,
            )
            .await
            .unwrap();

        assert!(outcome.competing.has_competing_writers());
        let record = outcome
            .worktree
            .as_ref()
            .expect("isolated worktree provisioned");
        assert!(record.branch.starts_with(DELEGATED_BRANCH_PREFIX));
        assert_eq!(PathBuf::from(&record.parent_repo), repo);
        assert_ne!(PathBuf::from(&record.worktree_path), repo);
        assert_eq!(outcome.session.cwd, record.child_cwd);

        // Reviewable metadata is persisted on the delegated session.
        let stored = AgentRuntime::delegated_worktree_record(&outcome.session)
            .expect("delegated_worktree metadata present");
        assert_eq!(&stored, record);

        // Neither parent nor isolated child now has competing writers!
        assert!(!rt
            .competing_writers(&lead.id)
            .await
            .unwrap()
            .has_competing_writers());
        assert!(!rt
            .competing_writers(&outcome.session.id)
            .await
            .unwrap()
            .has_competing_writers());
    }

    #[tokio::test]
    async fn runtime_falls_back_with_clear_conflict_explanation_when_isolation_unavailable() {
        let plain = tempfile::tempdir().unwrap();
        let plain_root = plain.path().canonicalize().unwrap();
        let rt = test_runtime(&plain_root).await;
        // No provisioner installed -> RuntimeHost default returns Unavailable fallback.
        let lead = rt
            .create(
                &"u1".into(),
                &"w1".into(),
                otto_core::agent_runtime::CreateRuntimeSessionReq {
                    title_auto: false,
                    provider: Some(RuntimeProvider::Claude),
                    cwd: Some(plain_root.to_string_lossy().into_owned()),
                    title: Some("Lead".into()),
                    model: None,
                    access_mode: Some(RuntimeAccessMode::AutoAcceptEdits),
                    meta: None,
                },
            )
            .await
            .unwrap();

        // Strict IsolateOrRefuse surfaces a clear Conflict instead of silently clobbering.
        let err = rt
            .open_isolated_peer(
                &lead.id,
                OpenPeerReq {
                    provider: RuntimeProvider::Codex,
                    prompt: None,
                    title: Some("Strict Worker".into()),
                    model: None,
                    effort: None,
                    cwd: None,
                    meta: None,
                },
                CompetingWriterPolicy::IsolateOrRefuse,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err:?}");

        // IsolateOrWarn falls back cleanly and records the reason + competing writers in meta.
        let outcome = rt
            .open_isolated_peer(
                &lead.id,
                OpenPeerReq {
                    provider: RuntimeProvider::Codex,
                    prompt: None,
                    title: Some("Fallback Worker".into()),
                    model: None,
                    effort: None,
                    cwd: None,
                    meta: None,
                },
                CompetingWriterPolicy::IsolateOrWarn,
            )
            .await
            .unwrap();
        assert!(outcome.worktree.is_none());
        assert!(outcome.fallback_reason.is_some());
        assert_eq!(outcome.session.cwd, plain_root.to_string_lossy());
        let cw_meta = outcome
            .session
            .meta
            .as_ref()
            .and_then(|m| m.get(COMPETING_WRITERS_META_KEY))
            .expect("competing_writers metadata stamped on fallback");
        assert!(cw_meta["fallback_reason"].as_str().is_some());
        assert_eq!(cw_meta["competing"].as_array().unwrap().len(), 1);
    }
}
