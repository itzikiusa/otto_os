//! Interrupted branch-operation detection, forensic local-work inventory, and
//! staging-preserving restoration (OT-13.03).
//!
//! When a branch switch, auto-stash restore, merge, rebase, cherry-pick, or
//! revert is interrupted (including with a partial stash and unresolved merge
//! conflicts), this module:
//!
//! 1. Inspects `.git/` state markers (`MERGE_HEAD`, `REBASE_HEAD`,
//!    `rebase-merge/`, `rebase-apply/`, `CHERRY_PICK_HEAD`, `REVERT_HEAD`,
//!    `ORIG_HEAD`, `AUTO_MERGE`, `SQUASH_MSG`), live `git status --porcelain=v2`
//!    and `git ls-files -u`, `git stash list`, stash commit parents (`stash^1`
//!    base, `stash^2` staged index, `stash` worktree, optional `stash^3`
//!    untracked tree), and any durable pre-operation [`BranchOperationJournal`].
//! 2. Reconstructs the exact original staged vs unstaged vs untracked inventory
//!    (including index blob OIDs, modes, and staged diff) alongside every
//!    unresolved/conflicted path with its stage 1/2/3 (`base`/`ours`/`theirs`)
//!    breakdown.
//! 3. Provides a read-only dry-run [`plan_recovery_restoration`] and an
//!    explicit [`restore_interrupted_operation`] that refuses silent overwrite
//!    while unresolved paths exist unless an explicit [`UnresolvedHandling`]
//!    mode is requested, restores the original branch, and reconstructs the
//!    exact staged vs unstaged separation (`git stash apply --index` or
//!    explicit index-blob + worktree plumbing from `stash^2` / journal).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use otto_core::api::StashInfo;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::gitops::err_text;
use crate::local::{
    is_full_oid, nul_records, upstream_err, GitCmd, LocalGit, SpawnClass, STATUS_IGNORE_SUBMODULES,
};

/// Subdirectory inside `<git_dir>` storing active recovery journals and
/// preserved conflict snapshots.
const RECOVERY_DIR: &str = "otto-branch-recovery";
const ACTIVE_JOURNAL_FILE: &str = "active.json";
const COMPLETED_BACKUPS_FILE: &str = "completed-backups.json";
const MAX_COMPLETED_BACKUPS: usize = 256;
const JOURNAL_VERSION: u8 = 1;
/// Default byte cap on the reconstructed staged unified diff.
pub const DEFAULT_STAGED_DIFF_CAP: usize = 128 * 1024;
/// Maximum file bytes scanned for conflict markers per unresolved file.
const CONFLICT_MARKER_SCAN_CAP: usize = 1024 * 1024;

/// Which branch/history operation is interrupted in the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterruptedOperationKind {
    None,
    BranchSwitch,
    Merge,
    Rebase,
    CherryPick,
    Revert,
    StashApply,
}

/// Raw `.git/` state markers discovered by inspecting the worktree's git dir.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitOperationMarkers {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebase_head: Option<String>,
    pub rebase_merge_dir: bool,
    pub rebase_apply_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebase_head_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebase_orig_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cherry_pick_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revert_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_merge: Option<String>,
    pub squash_msg: bool,
}

impl GitOperationMarkers {
    pub fn has_active_op(&self) -> bool {
        self.merge_head.is_some()
            || self.rebase_head.is_some()
            || self.rebase_merge_dir
            || self.rebase_apply_dir
            || self.cherry_pick_head.is_some()
            || self.revert_head.is_some()
            || self.squash_msg
    }
}

/// One staged file captured from the live index, a pre-operation journal, or a
/// stash's index parent (`stash^2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedEntry {
    pub path: String,
    /// Git status letter/code (`A`, `M`, `D`, `T`, `R100`, `C100`).
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// Exact blob OID staged in the index (absent for staged deletions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_oid: Option<String>,
    /// File mode in the index (e.g. `"100644"`, `"100755"`, `"120000"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_mode: Option<String>,
    /// Blob OID in `HEAD` prior to staging (absent for newly added files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
}

/// Mode + blob OID for one stage of an unmerged index entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictStageEntry {
    pub mode: String,
    pub oid: String,
}

/// One unresolved/conflicted index entry with its stage 1/2/3 breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedPath {
    pub path: String,
    /// Two-character porcelain v2 conflict code (`UU`, `AA`, `DD`, `AU`, `UA`, `DU`, `UD`).
    pub xy: String,
    /// Plain-language conflict kind (e.g. `"both modified"`).
    pub description: String,
    /// Stage 1: common ancestor / base blob (if present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<ConflictStageEntry>,
    /// Stage 2: ours / current branch blob (if present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours: Option<ConflictStageEntry>,
    /// Stage 3: theirs / incoming or stash blob (if present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theirs: Option<ConflictStageEntry>,
    /// True if the file on disk currently contains conflict markers.
    pub has_conflict_markers: bool,
}

/// Precise breakdown of a stash commit (`stash^1` base, `stash^2` staged index,
/// `stash` worktree, optional `stash^3` untracked tree).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashInventory {
    pub stash_oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    pub message: String,
    pub base_head_oid: String,
    pub index_commit_oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untracked_commit_oid: Option<String>,
    /// Files staged in `stash^2` relative to `stash^1`.
    pub index_staged_entries: Vec<StagedEntry>,
    /// Files with unstaged worktree edits (`stash` vs `stash^2`).
    pub worktree_unstaged_paths: Vec<String>,
    /// Untracked files captured in `stash^3` (when created with `-u`/`-a`).
    pub untracked_paths: Vec<String>,
    /// True when the live repository also carries local edits/untracked/conflicted
    /// paths outside this stash (e.g. pathspec partial stash or `--keep-index`).
    pub is_partial_stash: bool,
}

/// Durable pre-operation snapshot written to `<git_dir>/otto-branch-recovery/active.json`
/// before a branch switch or other multi-step local operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchOperationJournal {
    pub version: u8,
    pub operation_id: String,
    pub operation_kind: InterruptedOperationKind,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_branch: Option<String>,
    pub original_head_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash_message: Option<String>,
    pub staged_entries: Vec<StagedEntry>,
    pub unstaged_paths: Vec<String>,
    pub untracked_paths: Vec<String>,
}

/// Complete forensic inventory of an interrupted branch/git operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterruptedOperationInventory {
    pub repo_path: PathBuf,
    pub interrupted: bool,
    pub operation_kind: InterruptedOperationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_head_sha: Option<String>,
    pub markers: GitOperationMarkers,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal: Option<BranchOperationJournal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash: Option<StashInventory>,
    pub all_stashes: Vec<StashInfo>,
    /// Reconstructed original staged paths (deduplicated, sorted).
    pub staged_paths: Vec<String>,
    /// Detailed staged entries including index blob OIDs and modes.
    pub staged_entries: Vec<StagedEntry>,
    /// Bounded unified diff of the reconstructed original staged changes.
    pub staged_diff: String,
    pub staged_diff_truncated: bool,
    /// Reconstructed original unstaged tracked paths (deduplicated, sorted).
    pub unstaged_paths: Vec<String>,
    /// Reconstructed original untracked paths (deduplicated, sorted).
    pub untracked_paths: Vec<String>,
    /// Every currently unresolved/conflicted path with base/ours/theirs stages.
    pub unresolved_paths: Vec<UnresolvedPath>,
    pub summary: String,
}

/// Policy for handling unresolved/conflicted paths during restoration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnresolvedHandling {
    /// Default safe behavior: refuse restoration if ANY unresolved path exists,
    /// ensuring nothing is silently overwritten.
    #[default]
    RefuseIfUnresolved,
    /// Snapshot and preserve every unresolved file's current working-tree
    /// content (both on disk in `<git_dir>/otto-branch-recovery/preserved/` and
    /// restored into the working tree after switching back), while restoring
    /// the original branch and staged/unstaged split for all other paths.
    PreserveUnresolved,
    /// Abort the conflicting state and reset tracked files to HEAD before
    /// switching back to the original branch and replaying staged/unstaged
    /// changes cleanly from the stash/journal backup.
    ResetAndReplayFromBackup,
}

/// Options for [`plan_recovery_restoration`] and [`restore_interrupted_operation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryRestoreOptions {
    #[serde(default)]
    pub handling: UnresolvedHandling,
    #[serde(default)]
    pub drop_stash_after_restore: bool,
    #[serde(default = "default_true")]
    pub restore_untracked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_stash_oid: Option<String>,
}

fn default_true() -> bool {
    true
}

impl Default for RecoveryRestoreOptions {
    fn default() -> Self {
        Self {
            handling: UnresolvedHandling::RefuseIfUnresolved,
            drop_stash_after_restore: false,
            restore_untracked: true,
            explicit_stash_oid: None,
        }
    }
}

/// Dry-run restoration plan computed by [`plan_recovery_restoration`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryPlan {
    pub inventory: InterruptedOperationInventory,
    pub handling: UnresolvedHandling,
    pub can_restore_immediately: bool,
    pub blocked_by_unresolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub will_abort_in_progress_op: Option<InterruptedOperationKind>,
    pub will_restore_staged_paths: Vec<String>,
    pub will_restore_unstaged_paths: Vec<String>,
    pub will_restore_untracked_paths: Vec<String>,
    pub unresolved_paths: Vec<UnresolvedPath>,
    pub steps: Vec<String>,
    pub warnings: Vec<String>,
}

/// Record of an unresolved file preserved during [`UnresolvedHandling::PreserveUnresolved`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedUnresolvedFile {
    pub path: String,
    pub backup_path: PathBuf,
    pub xy: String,
}

/// Outcome of [`restore_interrupted_operation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryRestoreResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_branch: Option<String>,
    pub restored_head_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_stash_oid: Option<String>,
    pub stash_dropped: bool,
    pub journal_cleared: bool,
    pub reconstructed_via: String,
    pub restored_staged_paths: Vec<String>,
    pub restored_unstaged_paths: Vec<String>,
    pub restored_untracked_paths: Vec<String>,
    pub preserved_unresolved_paths: Vec<PreservedUnresolvedFile>,
    pub remaining_unresolved_paths: Vec<UnresolvedPath>,
    pub notes: Vec<String>,
}

#[derive(Debug, Default)]
struct LiveStatusSnapshot {
    staged_entries: Vec<StagedEntry>,
    unstaged_paths: Vec<String>,
    untracked_paths: Vec<String>,
    unresolved_paths: Vec<UnresolvedPath>,
}

fn is_zero_oid(s: &str) -> bool {
    s.is_empty() || s.bytes().all(|b| b == b'0')
}

fn non_zero_oid(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if is_zero_oid(trimmed) {
        None
    } else {
        Some(trimmed.to_ascii_lowercase())
    }
}

fn non_zero_mode(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed == "000000" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_safe_repo_rel_path(rel: &str) -> bool {
    if rel.is_empty() {
        return false;
    }
    Path::new(rel).components().all(|c| match c {
        Component::Normal(name) => !name.eq_ignore_ascii_case(".git"),
        _ => false,
    })
}

fn conflict_xy_description(xy: &str) -> &'static str {
    match xy {
        "DD" => "both deleted",
        "AU" => "added by us",
        "UD" => "deleted by them",
        "UA" => "added by them",
        "DU" => "deleted by us",
        "AA" => "both added",
        "UU" => "both modified",
        _ => "unmerged conflict",
    }
}

fn branch_from_stash_message(msg: &str) -> Option<String> {
    let rest = msg
        .strip_prefix("WIP on ")
        .or_else(|| msg.strip_prefix("On "))?;
    let (branch, _) = rest.split_once(':')?;
    let trimmed = branch.trim();
    if !trimmed.is_empty() && trimmed != "(no branch)" {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn is_otto_recovery_stash_message(msg: &str) -> bool {
    msg.contains("otto: branch-switch recovery backup")
        || msg.contains("otto: automatic recovery backup")
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

async fn read_trimmed_file(path: &Path) -> Option<String> {
    tokio::fs::read_to_string(path)
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn file_has_conflict_markers(path: &Path) -> bool {
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    let Ok(bytes) = tokio::fs::read(path).await else {
        return false;
    };
    let slice = if bytes.len() > CONFLICT_MARKER_SCAN_CAP {
        &bytes[..CONFLICT_MARKER_SCAN_CAP]
    } else {
        &bytes
    };
    let text = String::from_utf8_lossy(slice);
    let mut has_start = false;
    let mut has_end = false;
    for line in text.lines() {
        if line.starts_with("<<<<<<<") {
            has_start = true;
        } else if line.starts_with(">>>>>>>") {
            has_end = true;
        }
        if has_start && has_end {
            return true;
        }
    }
    false
}

/// Inspect `.git/` state files for in-progress merge/rebase/cherry-pick/revert
/// and `ORIG_HEAD` / `AUTO_MERGE` metadata. Purely read-only.
async fn read_git_markers(git_dir: &Path) -> GitOperationMarkers {
    let rebase_merge_dir = tokio::fs::metadata(git_dir.join("rebase-merge"))
        .await
        .is_ok_and(|m| m.is_dir());
    let rebase_apply_dir = tokio::fs::metadata(git_dir.join("rebase-apply"))
        .await
        .is_ok_and(|m| m.is_dir());

    let rebase_dir = if rebase_merge_dir {
        Some(git_dir.join("rebase-merge"))
    } else if rebase_apply_dir {
        Some(git_dir.join("rebase-apply"))
    } else {
        None
    };

    let (rebase_head_name, rebase_orig_head) = match rebase_dir {
        Some(dir) => (
            read_trimmed_file(&dir.join("head-name")).await,
            read_trimmed_file(&dir.join("orig-head")).await,
        ),
        None => (None, None),
    };

    GitOperationMarkers {
        merge_head: read_trimmed_file(&git_dir.join("MERGE_HEAD")).await,
        rebase_head: read_trimmed_file(&git_dir.join("REBASE_HEAD")).await,
        rebase_merge_dir,
        rebase_apply_dir,
        rebase_head_name,
        rebase_orig_head,
        cherry_pick_head: read_trimmed_file(&git_dir.join("CHERRY_PICK_HEAD")).await,
        revert_head: read_trimmed_file(&git_dir.join("REVERT_HEAD")).await,
        orig_head: read_trimmed_file(&git_dir.join("ORIG_HEAD")).await,
        auto_merge: read_trimmed_file(&git_dir.join("AUTO_MERGE")).await,
        squash_msg: tokio::fs::metadata(git_dir.join("SQUASH_MSG"))
            .await
            .is_ok(),
    }
}

/// Parse `git status --porcelain=v2 -z --untracked-files=all` plus cross-check
/// `git ls-files -u -z` for exact stage 1/2/3 unmerged entries.
async fn read_live_status(git: &LocalGit) -> Result<LiveStatusSnapshot> {
    let out = git
        .exec_text(&GitCmd::read(&[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            STATUS_IGNORE_SUBMODULES,
        ]))
        .await?;

    let mut snap = LiveStatusSnapshot::default();
    let mut records = out.split('\0').filter(|r| !r.is_empty());

    while let Some(rec) = records.next() {
        if let Some(rest) = rec.strip_prefix("1 ") {
            // 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
            let mut parts = rest.splitn(8, ' ');
            let (
                Some(xy),
                Some(_sub),
                Some(_mh),
                Some(mi),
                Some(_mw),
                Some(hh),
                Some(hi),
                Some(path),
            ) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            )
            else {
                continue;
            };
            let mut chars = xy.chars();
            let x = chars.next().unwrap_or('.');
            let y = chars.next().unwrap_or('.');
            if x != '.' {
                snap.staged_entries.push(StagedEntry {
                    path: path.to_string(),
                    status: x.to_string(),
                    orig_path: None,
                    index_oid: non_zero_oid(hi),
                    index_mode: non_zero_mode(mi),
                    head_oid: non_zero_oid(hh),
                });
            }
            if y != '.' {
                snap.unstaged_paths.push(path.to_string());
            }
        } else if let Some(rest) = rec.strip_prefix("2 ") {
            // 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>
            let orig_path = records.next().map(str::to_string);
            let mut parts = rest.splitn(9, ' ');
            let (
                Some(xy),
                Some(_sub),
                Some(_mh),
                Some(mi),
                Some(_mw),
                Some(hh),
                Some(hi),
                Some(xscore),
                Some(path),
            ) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            )
            else {
                continue;
            };
            let mut chars = xy.chars();
            let x = chars.next().unwrap_or('.');
            let y = chars.next().unwrap_or('.');
            if x != '.' {
                snap.staged_entries.push(StagedEntry {
                    path: path.to_string(),
                    status: xscore.to_string(),
                    orig_path,
                    index_oid: non_zero_oid(hi),
                    index_mode: non_zero_mode(mi),
                    head_oid: non_zero_oid(hh),
                });
            }
            if y != '.' {
                snap.unstaged_paths.push(path.to_string());
            }
        } else if let Some(rest) = rec.strip_prefix("u ") {
            // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
            let mut parts = rest.splitn(10, ' ');
            let (
                Some(xy),
                Some(_sub),
                Some(m1),
                Some(m2),
                Some(m3),
                Some(_mw),
                Some(h1),
                Some(h2),
                Some(h3),
                Some(path),
            ) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            )
            else {
                continue;
            };
            let stage_entry = |mode: &str, oid: &str| {
                Some(ConflictStageEntry {
                    mode: non_zero_mode(mode)?,
                    oid: non_zero_oid(oid)?,
                })
            };
            let has_markers = file_has_conflict_markers(&git.path().join(path)).await;
            snap.unresolved_paths.push(UnresolvedPath {
                path: path.to_string(),
                xy: xy.to_string(),
                description: conflict_xy_description(xy).to_string(),
                base: stage_entry(m1, h1),
                ours: stage_entry(m2, h2),
                theirs: stage_entry(m3, h3),
                has_conflict_markers: has_markers,
            });
        } else if let Some(path) = rec.strip_prefix("? ") {
            snap.untracked_paths.push(path.to_string());
        }
    }

    // Cross-check with `git ls-files -u -z` so every unmerged stage is captured
    // even if a path had unusual index entries.
    if let Ok((true, ls_out, _, _)) = git
        .run_raw_class(&["ls-files", "-u", "-z"], &[], SpawnClass::LocalRead)
        .await
    {
        let mut by_path: BTreeMap<String, UnresolvedPath> = snap
            .unresolved_paths
            .into_iter()
            .map(|u| (u.path.clone(), u))
            .collect();

        for rec in nul_records(&ls_out) {
            let Some((meta, path)) = rec.split_once('\t') else {
                continue;
            };
            let mut it = meta.split_whitespace();
            let (Some(mode), Some(oid), Some(stage)) = (it.next(), it.next(), it.next()) else {
                continue;
            };
            let entry = by_path
                .entry(path.to_string())
                .or_insert_with(|| UnresolvedPath {
                    path: path.to_string(),
                    xy: "UU".to_string(),
                    description: conflict_xy_description("UU").to_string(),
                    base: None,
                    ours: None,
                    theirs: None,
                    has_conflict_markers: false,
                });
            let stage_val = ConflictStageEntry {
                mode: mode.to_string(),
                oid: oid.to_ascii_lowercase(),
            };
            match stage {
                "1" if entry.base.is_none() => entry.base = Some(stage_val),
                "2" if entry.ours.is_none() => entry.ours = Some(stage_val),
                "3" if entry.theirs.is_none() => entry.theirs = Some(stage_val),
                _ => {}
            }
        }

        let mut merged = Vec::with_capacity(by_path.len());
        for (_, mut u) in by_path {
            if !u.has_conflict_markers {
                u.has_conflict_markers = file_has_conflict_markers(&git.path().join(&u.path)).await;
            }
            merged.push(u);
        }
        snap.unresolved_paths = merged;
    }

    snap.staged_entries.sort_by(|a, b| a.path.cmp(&b.path));
    snap.unstaged_paths.sort();
    snap.unstaged_paths.dedup();
    snap.untracked_paths.sort();
    snap.untracked_paths.dedup();
    Ok(snap)
}

/// Parse `git diff-tree --no-commit-id --raw -r -M -z <treeA> <treeB>`.
fn parse_diff_tree_raw_z(out: &str) -> Vec<StagedEntry> {
    let mut entries = Vec::new();
    let mut records = out.split('\0').filter(|r| !r.is_empty());
    while let Some(rec) = records.next() {
        let trimmed = rec.trim_start_matches('\n');
        let Some(meta) = trimmed.strip_prefix(':') else {
            continue;
        };
        let mut parts = meta.split_whitespace();
        let (Some(_old_mode), Some(new_mode), Some(old_oid), Some(new_oid), Some(status)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        if status.starts_with('R') || status.starts_with('C') {
            let (Some(old_path), Some(new_path)) = (records.next(), records.next()) else {
                break;
            };
            entries.push(StagedEntry {
                path: new_path.to_string(),
                status: status.to_string(),
                orig_path: Some(old_path.to_string()),
                index_oid: non_zero_oid(new_oid),
                index_mode: non_zero_mode(new_mode),
                head_oid: non_zero_oid(old_oid),
            });
        } else {
            let Some(path) = records.next() else {
                break;
            };
            entries.push(StagedEntry {
                path: path.to_string(),
                status: status.to_string(),
                orig_path: None,
                index_oid: non_zero_oid(new_oid),
                index_mode: non_zero_mode(new_mode),
                head_oid: non_zero_oid(old_oid),
            });
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries
}

/// Inspect a stash commit's parents (`stash^1` base, `stash^2` staged index,
/// `stash` worktree, optional `stash^3` untracked) without mutating anything.
async fn inspect_stash_commit(
    git: &LocalGit,
    stash_oid: &str,
    selector: Option<String>,
    message: String,
    live: &LiveStatusSnapshot,
) -> Result<Option<StashInventory>> {
    LocalGit::guard_ref(stash_oid)?;
    let (ok, parents_out, _, _) = git
        .run_raw_class(
            &["rev-list", "--parents", "-n", "1", stash_oid],
            &[],
            SpawnClass::LocalRead,
        )
        .await?;
    if !ok {
        return Ok(None);
    }
    let tokens: Vec<String> = parents_out
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    // A valid stash commit has at least `[stash_oid, base_head (S^1), index (S^2)]`.
    if tokens.len() < 3 {
        return Ok(None);
    }
    let resolved_oid = tokens[0].clone();
    let base_head_oid = tokens[1].clone();
    let index_commit_oid = tokens[2].clone();
    let untracked_commit_oid = tokens.get(3).cloned();

    // 1. Staged entries captured in `stash^2` vs `stash^1`.
    let staged_raw = git
        .run_read(&[
            "diff-tree",
            "--no-commit-id",
            "--raw",
            "-r",
            "-M",
            "-z",
            &base_head_oid,
            &index_commit_oid,
        ])
        .await
        .unwrap_or_default();
    let index_staged_entries = parse_diff_tree_raw_z(&staged_raw);

    // 2. Unstaged worktree edits (`stash` vs `stash^2`).
    let worktree_raw = git
        .run_read(&[
            "diff-tree",
            "--no-commit-id",
            "--raw",
            "-r",
            "-z",
            &index_commit_oid,
            &resolved_oid,
        ])
        .await
        .unwrap_or_default();
    let mut worktree_unstaged_paths: Vec<String> = parse_diff_tree_raw_z(&worktree_raw)
        .into_iter()
        .map(|e| e.path)
        .collect();
    worktree_unstaged_paths.sort();
    worktree_unstaged_paths.dedup();

    // 3. Untracked files captured in `stash^3` (if present).
    let mut untracked_paths = Vec::new();
    if let Some(ref u_oid) = untracked_commit_oid {
        if let Ok(ls_u) = git
            .run_read(&["ls-tree", "-r", "-z", "--name-only", u_oid])
            .await
        {
            untracked_paths = nul_records(&ls_u)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            untracked_paths.sort();
            untracked_paths.dedup();
        }
    }

    // Determine whether this stash is partial (live repo also holds changes
    // outside what was captured in the stash).
    let stash_paths: HashSet<&str> = index_staged_entries
        .iter()
        .map(|e| e.path.as_str())
        .chain(worktree_unstaged_paths.iter().map(String::as_str))
        .chain(untracked_paths.iter().map(String::as_str))
        .collect();
    let live_outside_stash = live
        .staged_entries
        .iter()
        .any(|e| !stash_paths.contains(e.path.as_str()))
        || live
            .unstaged_paths
            .iter()
            .any(|p| !stash_paths.contains(p.as_str()))
        || live
            .untracked_paths
            .iter()
            .any(|p| !stash_paths.contains(p.as_str()))
        || live
            .unresolved_paths
            .iter()
            .any(|u| !stash_paths.contains(u.path.as_str()));

    // Also detect `--keep-index` where staged entries stayed live in index.
    let live_still_staged = !index_staged_entries.is_empty()
        && live.staged_entries.iter().any(|le| {
            index_staged_entries
                .iter()
                .any(|se| se.path == le.path && se.index_oid == le.index_oid)
        });

    Ok(Some(StashInventory {
        stash_oid: resolved_oid,
        selector,
        message,
        base_head_oid,
        index_commit_oid,
        untracked_commit_oid,
        index_staged_entries,
        worktree_unstaged_paths,
        untracked_paths,
        is_partial_stash: live_outside_stash || live_still_staged,
    }))
}

fn write_journal_atomic(git_dir: &Path, journal: &BranchOperationJournal) -> Result<PathBuf> {
    let dir = git_dir.join(RECOVERY_DIR);
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::Internal(format!("create branch recovery dir: {e}")))?;
    let dest = dir.join(ACTIVE_JOURNAL_FILE);
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)
        .map_err(|e| Error::Internal(format!("create temp recovery journal: {e}")))?;
    serde_json::to_writer_pretty(&mut tmp, journal)
        .map_err(|e| Error::Internal(format!("serialize branch recovery journal: {e}")))?;
    tmp.flush()
        .map_err(|e| Error::Internal(format!("flush branch recovery journal: {e}")))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| Error::Internal(format!("sync branch recovery journal: {e}")))?;
    tmp.persist(&dest)
        .map_err(|e| Error::Internal(format!("persist branch recovery journal: {}", e.error)))?;
    Ok(dest)
}

/// Capture a pre-operation recovery snapshot (`BranchOperationJournal`) before
/// starting a branch switch or other multi-step local operation.
///
/// Persists the exact original branch, HEAD SHA, staged entries (with index
/// blob OIDs & modes), unstaged paths, and untracked paths atomically under
/// `<git_dir>/otto-branch-recovery/active.json`.
pub async fn capture_branch_operation_journal(
    repo_path: &Path,
    operation_kind: InterruptedOperationKind,
    target_branch: Option<&str>,
) -> Result<BranchOperationJournal> {
    let git = LocalGit::new(repo_path);
    let git_dir = git.git_dir().await.ok_or_else(|| {
        Error::Invalid(format!("'{}' is not a git repository", repo_path.display()))
    })?;

    let head_sha = git.rev_parse("HEAD^{commit}").await?;
    let current_branch = git
        .current_branch()
        .await
        .ok()
        .filter(|b| !b.is_empty() && b != "HEAD");
    let live = read_live_status(&git).await?;

    let journal = BranchOperationJournal {
        version: JOURNAL_VERSION,
        operation_id: otto_core::new_id(),
        operation_kind,
        created_at: chrono::Utc::now().to_rfc3339(),
        original_branch: current_branch,
        original_head_sha: head_sha.to_ascii_lowercase(),
        target_branch: target_branch.map(str::to_string),
        stash_oid: None,
        stash_message: None,
        staged_entries: live.staged_entries,
        unstaged_paths: live.unstaged_paths,
        untracked_paths: live.untracked_paths,
    };

    let j_clone = journal.clone();
    tokio::task::spawn_blocking(move || write_journal_atomic(&git_dir, &j_clone))
        .await
        .map_err(|e| Error::Internal(format!("journal task panicked: {e}")))??;

    Ok(journal)
}

/// Record the stash OID (and optional reflog message) created during a branch
/// operation into the active [`BranchOperationJournal`].
pub async fn record_journal_stash(
    repo_path: &Path,
    stash_oid: &str,
    stash_message: Option<&str>,
) -> Result<BranchOperationJournal> {
    LocalGit::guard_ref(stash_oid)?;
    let git = LocalGit::new(repo_path);
    let git_dir = git.git_dir().await.ok_or_else(|| {
        Error::Invalid(format!("'{}' is not a git repository", repo_path.display()))
    })?;

    let mut journal = load_branch_operation_journal(repo_path)
        .await?
        .ok_or_else(|| Error::NotFound("no active branch operation journal found".into()))?;
    journal.stash_oid = Some(stash_oid.trim().to_ascii_lowercase());
    journal.stash_message = stash_message.map(str::to_string);

    let j_clone = journal.clone();
    tokio::task::spawn_blocking(move || write_journal_atomic(&git_dir, &j_clone))
        .await
        .map_err(|e| Error::Internal(format!("journal task panicked: {e}")))??;

    Ok(journal)
}

/// Load the active [`BranchOperationJournal`] if one exists.
pub async fn load_branch_operation_journal(
    repo_path: &Path,
) -> Result<Option<BranchOperationJournal>> {
    let git = LocalGit::new(repo_path);
    let Some(git_dir) = git.git_dir().await else {
        return Ok(None);
    };
    let path = git_dir.join(RECOVERY_DIR).join(ACTIVE_JOURNAL_FILE);
    match tokio::fs::read_to_string(&path).await {
        Ok(text) => {
            let journal: BranchOperationJournal = serde_json::from_str(&text)
                .map_err(|e| Error::Internal(format!("corrupt branch recovery journal: {e}")))?;
            Ok(Some(journal))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Internal(format!(
            "read branch recovery journal: {e}"
        ))),
    }
}

/// Remove the active [`BranchOperationJournal`] once an operation completes or
/// is cleanly recovered.
pub async fn clear_branch_operation_journal(repo_path: &Path) -> Result<()> {
    let git = LocalGit::new(repo_path);
    let Some(git_dir) = git.git_dir().await else {
        return Ok(());
    };
    let path = git_dir.join(RECOVERY_DIR).join(ACTIVE_JOURNAL_FILE);
    match tokio::fs::remove_file(&path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Internal(format!(
            "clear branch recovery journal: {e}"
        ))),
    }
}

/// Record a retained recovery backup stash OID as belonging to a completed
/// operation so subsequent inspections do not mistake it for an interrupted
/// branch switch (OT-13.03).
pub async fn mark_backup_stash_completed(repo_path: &Path, stash_oid: &str) -> Result<()> {
    let oid = stash_oid.trim().to_ascii_lowercase();
    if oid.is_empty() {
        return Ok(());
    }
    let git = LocalGit::new(repo_path);
    let Some(git_dir) = git.git_dir().await else {
        return Ok(());
    };
    tokio::task::spawn_blocking(move || {
        let dir = git_dir.join(RECOVERY_DIR);
        std::fs::create_dir_all(&dir)
            .map_err(|e| Error::Internal(format!("create branch recovery dir: {e}")))?;
        let dest = dir.join(COMPLETED_BACKUPS_FILE);
        let mut list: Vec<String> = match std::fs::read_to_string(&dest) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        if !list
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&oid))
        {
            list.push(oid);
        }
        if list.len() > MAX_COMPLETED_BACKUPS {
            let drop_n = list.len() - MAX_COMPLETED_BACKUPS;
            list.drain(0..drop_n);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)
            .map_err(|e| Error::Internal(format!("create temp completed backups file: {e}")))?;
        serde_json::to_writer_pretty(&mut tmp, &list)
            .map_err(|e| Error::Internal(format!("serialize completed backups: {e}")))?;
        tmp.flush()
            .map_err(|e| Error::Internal(format!("flush completed backups: {e}")))?;
        tmp.as_file()
            .sync_all()
            .map_err(|e| Error::Internal(format!("sync completed backups: {e}")))?;
        tmp.persist(&dest)
            .map_err(|e| Error::Internal(format!("persist completed backups: {}", e.error)))?;
        Ok::<(), Error>(())
    })
    .await
    .map_err(|e| Error::Internal(format!("mark completed backup task panicked: {e}")))??;
    Ok(())
}

async fn load_completed_backup_stashes(git_dir: &Path) -> HashSet<String> {
    let path = git_dir.join(RECOVERY_DIR).join(COMPLETED_BACKUPS_FILE);
    match tokio::fs::read_to_string(&path).await {
        Ok(text) => serde_json::from_str::<Vec<String>>(&text)
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        Err(_) => HashSet::new(),
    }
}

/// Select the most relevant stash entry for recovery inspection.
fn select_relevant_stash(
    all_stashes: &[StashInfo],
    explicit_stash_oid: Option<&str>,
    journal: Option<&BranchOperationJournal>,
    markers: &GitOperationMarkers,
    has_unresolved: bool,
    completed_stashes: &HashSet<String>,
) -> Option<(String, Option<String>, String)> {
    let is_completed = |sha: &str| completed_stashes.contains(&sha.trim().to_ascii_lowercase());
    let find_by_oid = |oid: &str| {
        let needle = oid.trim().to_ascii_lowercase();
        if let Some(s) = all_stashes
            .iter()
            .find(|s| s.sha.eq_ignore_ascii_case(&needle))
        {
            return (s.sha.clone(), Some(s.r#ref.clone()), s.message.clone());
        }
        (needle, None, String::new())
    };

    if let Some(oid) = explicit_stash_oid.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(find_by_oid(oid));
    }

    if let Some(oid) = journal
        .and_then(|j| j.stash_oid.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut found = find_by_oid(oid);
        if found.2.is_empty() {
            if let Some(msg) = journal.and_then(|j| j.stash_message.as_ref()) {
                found.2 = msg.clone();
            }
        }
        return Some(found);
    }

    // Prefer an Otto recovery stash when no explicit/journal OID was given,
    // skipping backups already recorded as completed operations.
    if let Some(s) = all_stashes
        .iter()
        .find(|s| !is_completed(&s.sha) && is_otto_recovery_stash_message(&s.message))
    {
        return Some((s.sha.clone(), Some(s.r#ref.clone()), s.message.clone()));
    }

    // If ORIG_HEAD exists, match a non-completed stash whose base parent (`S^1`) equals ORIG_HEAD.
    if let Some(orig) = markers.orig_head.as_deref() {
        if let Some(s) = all_stashes.iter().find(|s| {
            !is_completed(&s.sha)
                && s.parents
                    .first()
                    .is_some_and(|p| p.eq_ignore_ascii_case(orig))
        }) {
            return Some((s.sha.clone(), Some(s.r#ref.clone()), s.message.clone()));
        }
    }

    // When conflicts or in-progress markers exist, inspect the top non-completed stash.
    if has_unresolved || markers.has_active_op() || markers.auto_merge.is_some() {
        if let Some(top) = all_stashes.iter().find(|s| !is_completed(&s.sha)) {
            return Some((
                top.sha.clone(),
                Some(top.r#ref.clone()),
                top.message.clone(),
            ));
        }
    }

    None
}

/// Inspect a repository for any interrupted branch/merge/rebase/cherry-pick/
/// revert/stash operation and build a precise inventory of local work.
pub async fn inspect_interrupted_operation(
    repo_path: &Path,
) -> Result<InterruptedOperationInventory> {
    inspect_interrupted_operation_with_stash(repo_path, None).await
}

/// Like [`inspect_interrupted_operation`], optionally pinning a specific stash
/// OID when multiple stashes exist.
pub async fn inspect_interrupted_operation_with_stash(
    repo_path: &Path,
    explicit_stash_oid: Option<&str>,
) -> Result<InterruptedOperationInventory> {
    let git = LocalGit::new(repo_path);
    let git_dir = git.git_dir().await.ok_or_else(|| {
        Error::Invalid(format!("'{}' is not a git repository", repo_path.display()))
    })?;

    let markers = read_git_markers(&git_dir).await;
    let journal = load_branch_operation_journal(repo_path).await?;
    let completed_stashes = load_completed_backup_stashes(&git_dir).await;
    let live = read_live_status(&git).await?;
    let all_stashes = git.stash_list().await.unwrap_or_default();

    let current_head_sha = git
        .rev_parse("HEAD^{commit}")
        .await
        .ok()
        .map(|s| s.to_ascii_lowercase());
    let current_branch = git
        .current_branch()
        .await
        .ok()
        .filter(|b| !b.is_empty() && b != "HEAD");

    let stash = if let Some((oid, selector, msg)) = select_relevant_stash(
        &all_stashes,
        explicit_stash_oid,
        journal.as_ref(),
        &markers,
        !live.unresolved_paths.is_empty(),
        &completed_stashes,
    ) {
        inspect_stash_commit(&git, &oid, selector, msg, &live).await?
    } else {
        None
    };

    // Determine original branch and original HEAD SHA from richest source first.
    let mut original_branch = journal
        .as_ref()
        .and_then(|j| j.original_branch.clone())
        .or_else(|| {
            markers
                .rebase_head_name
                .as_deref()
                .and_then(|n| n.strip_prefix("refs/heads/"))
                .map(str::to_string)
        })
        .or_else(|| {
            stash
                .as_ref()
                .and_then(|s| branch_from_stash_message(&s.message))
        });

    if let Some(ref b) = original_branch {
        if !git.branch_exists(b).await {
            original_branch = None;
        }
    }
    if original_branch.is_none() {
        original_branch = current_branch.clone();
    }

    let original_head_sha = journal
        .as_ref()
        .map(|j| j.original_head_sha.clone())
        .or_else(|| markers.rebase_orig_head.clone())
        .or_else(|| stash.as_ref().map(|s| s.base_head_oid.clone()))
        .or_else(|| markers.orig_head.clone())
        .or_else(|| current_head_sha.clone());

    // Classify the interrupted operation kind.
    let stash_head_differs = stash.as_ref().is_some_and(|s| {
        current_head_sha
            .as_deref()
            .is_some_and(|h| !h.eq_ignore_ascii_case(&s.base_head_oid))
    });
    let branch_changed_from_stash = original_branch.is_some() && original_branch != current_branch;

    let operation_kind =
        if markers.rebase_merge_dir || markers.rebase_apply_dir || markers.rebase_head.is_some() {
            InterruptedOperationKind::Rebase
        } else if markers.merge_head.is_some() || markers.squash_msg {
            InterruptedOperationKind::Merge
        } else if markers.cherry_pick_head.is_some() {
            InterruptedOperationKind::CherryPick
        } else if markers.revert_head.is_some() {
            InterruptedOperationKind::Revert
        } else if let Some(ref j) = journal {
            if j.operation_kind != InterruptedOperationKind::None {
                j.operation_kind
            } else {
                InterruptedOperationKind::BranchSwitch
            }
        } else if !live.unresolved_paths.is_empty() {
            if stash.is_some() && (branch_changed_from_stash || stash_head_differs) {
                InterruptedOperationKind::BranchSwitch
            } else if stash.is_some() {
                InterruptedOperationKind::StashApply
            } else {
                InterruptedOperationKind::BranchSwitch
            }
        } else if stash.as_ref().is_some_and(|s| {
            !completed_stashes.contains(&s.stash_oid.to_ascii_lowercase())
                && (is_otto_recovery_stash_message(&s.message) || explicit_stash_oid.is_some())
                && (stash_head_differs || branch_changed_from_stash || s.is_partial_stash)
        }) {
            InterruptedOperationKind::BranchSwitch
        } else {
            InterruptedOperationKind::None
        };

    let interrupted = operation_kind != InterruptedOperationKind::None;

    // Reconstruct original staged entries (priority: journal -> stash^2 -> live index).
    // IMPORTANT: when a stash is present, a path that exists ONLY in
    // `stash.worktree_unstaged_paths` (not in `journal.staged_entries` and not
    // in `stash.index_staged_entries`) must NOT be promoted into `staged_map`
    // just because `git stash apply` auto-staged cleanly merged paths during a
    // conflicted apply. Live staged edits on paths OUTSIDE the stash ARE kept.
    let mut staged_map: BTreeMap<String, StagedEntry> = BTreeMap::new();
    if let Some(ref j) = journal {
        for e in &j.staged_entries {
            staged_map.insert(e.path.clone(), e.clone());
        }
    }
    if let Some(ref s) = stash {
        for e in &s.index_staged_entries {
            staged_map
                .entry(e.path.clone())
                .or_insert_with(|| e.clone());
        }
    }
    let stash_unstaged_only: HashSet<&str> = stash
        .as_ref()
        .map(|s| {
            s.worktree_unstaged_paths
                .iter()
                .map(String::as_str)
                .filter(|p| !staged_map.contains_key(*p))
                .collect()
        })
        .unwrap_or_default();
    for e in &live.staged_entries {
        if stash_unstaged_only.contains(e.path.as_str()) {
            continue;
        }
        staged_map
            .entry(e.path.clone())
            .or_insert_with(|| e.clone());
    }
    let staged_entries: Vec<StagedEntry> = staged_map.into_values().collect();
    let staged_paths: Vec<String> = staged_entries.iter().map(|e| e.path.clone()).collect();

    // Reconstruct original unstaged paths (journal + stash worktree + live unstaged).
    let mut unstaged_set: BTreeSet<String> = BTreeSet::new();
    if let Some(ref j) = journal {
        for p in &j.unstaged_paths {
            unstaged_set.insert(p.clone());
        }
    }
    if let Some(ref s) = stash {
        for p in &s.worktree_unstaged_paths {
            unstaged_set.insert(p.clone());
        }
    }
    for p in &live.unstaged_paths {
        unstaged_set.insert(p.clone());
    }
    let unstaged_paths: Vec<String> = unstaged_set.into_iter().collect();

    // Reconstruct original untracked paths (journal + stash^3 + live untracked).
    let mut untracked_set: BTreeSet<String> = BTreeSet::new();
    if let Some(ref j) = journal {
        for p in &j.untracked_paths {
            untracked_set.insert(p.clone());
        }
    }
    if let Some(ref s) = stash {
        for p in &s.untracked_paths {
            untracked_set.insert(p.clone());
        }
    }
    for p in &live.untracked_paths {
        untracked_set.insert(p.clone());
    }
    let untracked_paths: Vec<String> = untracked_set.into_iter().collect();

    // Build bounded reconstructed staged diff (`stash^1..stash^2` + any extra live staged paths).
    let mut raw_staged_diff = String::new();
    let mut diffed_in_stash: HashSet<String> = HashSet::new();
    if let Some(ref s) = stash {
        if !s.index_staged_entries.is_empty() {
            if let Ok(d) = git
                .exec_text(
                    &GitCmd::diff("diff")
                        .args([s.base_head_oid.as_str(), s.index_commit_oid.as_str()]),
                )
                .await
            {
                raw_staged_diff.push_str(&d);
            }
            for e in &s.index_staged_entries {
                diffed_in_stash.insert(e.path.clone());
            }
        }
    }
    let extra_live_staged: Vec<String> = live
        .staged_entries
        .iter()
        .filter(|e| !diffed_in_stash.contains(&e.path))
        .map(|e| e.path.clone())
        .collect();
    if !extra_live_staged.is_empty() {
        if let Ok(d) = git
            .exec_text(
                &GitCmd::diff("diff")
                    .args(["--cached"])
                    .paths(extra_live_staged.iter().map(String::as_str)),
            )
            .await
        {
            if !raw_staged_diff.is_empty() && !raw_staged_diff.ends_with('\n') {
                raw_staged_diff.push('\n');
            }
            raw_staged_diff.push_str(&d);
        }
    }
    let (diff_slice, staged_diff_truncated) =
        truncate_utf8(&raw_staged_diff, DEFAULT_STAGED_DIFF_CAP);
    let staged_diff = diff_slice.to_string();

    let summary = if !interrupted {
        "No interrupted branch or history operation detected.".to_string()
    } else {
        format!(
            "Interrupted {:?} detected: {} staged, {} unstaged, {} untracked, {} unresolved path(s){}.",
            operation_kind,
            staged_paths.len(),
            unstaged_paths.len(),
            untracked_paths.len(),
            live.unresolved_paths.len(),
            match stash.as_ref() {
                Some(s) if s.is_partial_stash => format!(
                    " (partial stash {} present)",
                    &s.stash_oid[..s.stash_oid.floor_char_boundary(8)]
                ),
                Some(s) => format!(
                    " (stash {} present)",
                    &s.stash_oid[..s.stash_oid.floor_char_boundary(8)]
                ),
                None => String::new(),
            }
        )
    };

    Ok(InterruptedOperationInventory {
        repo_path: repo_path.to_path_buf(),
        interrupted,
        operation_kind,
        current_branch,
        current_head_sha,
        original_branch,
        original_head_sha,
        markers,
        journal,
        stash,
        all_stashes,
        staged_paths,
        staged_entries,
        staged_diff,
        staged_diff_truncated,
        unstaged_paths,
        untracked_paths,
        unresolved_paths: live.unresolved_paths,
        summary,
    })
}

/// Produce a read-only dry-run restoration plan for an interrupted operation,
/// listing every unresolved path, staged/unstaged/untracked path to reconstruct,
/// and exact restoration steps before touching the repository.
pub async fn plan_recovery_restoration(
    repo_path: &Path,
    options: &RecoveryRestoreOptions,
) -> Result<RecoveryPlan> {
    let inventory =
        inspect_interrupted_operation_with_stash(repo_path, options.explicit_stash_oid.as_deref())
            .await?;

    let has_unresolved = !inventory.unresolved_paths.is_empty();
    let blocked_by_unresolved =
        has_unresolved && options.handling == UnresolvedHandling::RefuseIfUnresolved;
    let can_restore_immediately = inventory.interrupted && !blocked_by_unresolved;

    let will_abort_in_progress_op = if inventory.markers.rebase_merge_dir
        || inventory.markers.rebase_apply_dir
        || inventory.markers.rebase_head.is_some()
    {
        Some(InterruptedOperationKind::Rebase)
    } else if inventory.markers.merge_head.is_some() {
        Some(InterruptedOperationKind::Merge)
    } else if inventory.markers.cherry_pick_head.is_some() {
        Some(InterruptedOperationKind::CherryPick)
    } else if inventory.markers.revert_head.is_some() {
        Some(InterruptedOperationKind::Revert)
    } else {
        None
    };

    let mut steps = Vec::new();
    let mut warnings = Vec::new();

    if !inventory.interrupted {
        warnings.push(
            "No interrupted branch or history operation is active; restoration will not modify the repository."
                .into(),
        );
    }

    if has_unresolved {
        let names: Vec<String> = inventory
            .unresolved_paths
            .iter()
            .map(|u| format!("{} ({})", u.path, u.xy))
            .collect();
        match options.handling {
            UnresolvedHandling::RefuseIfUnresolved => {
                warnings.push(format!(
                    "Restoration is blocked by {} unresolved path(s): {} — resolve them first or choose PreserveUnresolved / ResetAndReplayFromBackup.",
                    inventory.unresolved_paths.len(),
                    names.join(", ")
                ));
            }
            UnresolvedHandling::PreserveUnresolved => {
                steps.push(format!(
                    "Back up and preserve {} unresolved working-tree path(s): {}",
                    inventory.unresolved_paths.len(),
                    names.join(", ")
                ));
            }
            UnresolvedHandling::ResetAndReplayFromBackup => {
                warnings.push(format!(
                    "ResetAndReplayFromBackup will clear {} conflicted path(s) ({}) before replaying from backup.",
                    inventory.unresolved_paths.len(),
                    names.join(", ")
                ));
                steps.push(
                    "Reset conflicted index/worktree cleanly before branch restoration".into(),
                );
            }
        }
    }

    if let Some(op) = will_abort_in_progress_op {
        steps.push(format!("Abort in-progress {:?} state in .git/", op));
    }
    if inventory.original_branch != inventory.current_branch {
        if let Some(ref b) = inventory.original_branch {
            steps.push(format!("Check out original branch '{b}'"));
        } else if let Some(ref sha) = inventory.original_head_sha {
            steps.push(format!(
                "Check out original detached HEAD {}",
                &sha[..sha.floor_char_boundary(8)]
            ));
        }
    }
    if let Some(ref s) = inventory.stash {
        steps.push(format!(
            "Reconstruct {} staged and {} unstaged path(s) from stash {}",
            inventory.staged_paths.len(),
            inventory.unstaged_paths.len(),
            &s.stash_oid[..s.stash_oid.floor_char_boundary(8)]
        ));
    } else if !inventory.staged_entries.is_empty() {
        steps.push(format!(
            "Reconstruct {} staged index entry(ies) from recovery journal",
            inventory.staged_entries.len()
        ));
    }
    if options.restore_untracked && !inventory.untracked_paths.is_empty() {
        steps.push(format!(
            "Ensure {} untracked path(s) are present in working tree",
            inventory.untracked_paths.len()
        ));
    }
    if options.drop_stash_after_restore && inventory.stash.is_some() {
        steps.push("Drop recovered stash entry after clean restoration".into());
    }

    let target_branch = inventory.original_branch.clone();
    let target_head_sha = inventory.original_head_sha.clone();
    let will_restore_staged_paths = inventory.staged_paths.clone();
    let will_restore_unstaged_paths = inventory.unstaged_paths.clone();
    let will_restore_untracked_paths = if options.restore_untracked {
        inventory.untracked_paths.clone()
    } else {
        Vec::new()
    };
    let unresolved_paths = inventory.unresolved_paths.clone();

    Ok(RecoveryPlan {
        inventory,
        handling: options.handling,
        can_restore_immediately,
        blocked_by_unresolved,
        target_branch,
        target_head_sha,
        will_abort_in_progress_op,
        will_restore_staged_paths,
        will_restore_unstaged_paths,
        will_restore_untracked_paths,
        unresolved_paths,
        steps,
        warnings,
    })
}

/// Write raw bytes atomically to `dest` (creating parent dirs as needed).
fn write_bytes_file(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            Error::Internal(format!("create parent dir '{}': {e}", parent.display()))
        })?;
    }
    std::fs::write(dest, bytes)
        .map_err(|e| Error::Internal(format!("write '{}': {e}", dest.display())))
}

/// Set POSIX executable mode if `mode` is `"100755"`.
#[cfg(unix)]
fn apply_git_file_mode(path: &Path, mode: &str) {
    use std::os::unix::fs::PermissionsExt;
    if mode == "100755" {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(not(unix))]
fn apply_git_file_mode(_path: &Path, _mode: &str) {}

/// Explicitly reconstruct staged index blobs (from `stash^2` / `journal`),
/// unstaged working-tree modifications (from `stash`), and untracked files
/// (from `stash^3`) while skipping any paths in `preserved_set`.
async fn reconstruct_from_stash_and_journal(
    git: &LocalGit,
    inventory: &InterruptedOperationInventory,
    preserved_set: &HashSet<String>,
    restore_untracked: bool,
    notes: &mut Vec<String>,
) -> Result<()> {
    // Always include BOTH stash unstaged paths AND live unstaged paths outside
    // the stash so `checkout-index -f` never overwrites a live working-copy
    // edit (e.g. a file outside the stash with both staged v2 and unstaged v3).
    let mut unstaged_set: HashSet<&str> = inventory
        .unstaged_paths
        .iter()
        .map(String::as_str)
        .collect();
    if let Some(ref s) = inventory.stash {
        for p in &s.worktree_unstaged_paths {
            unstaged_set.insert(p.as_str());
        }
    }

    // 1. Reconstruct exact staged entries in the index (and worktree for pure
    //    staged paths that have no separate unstaged edit on top).
    for entry in &inventory.staged_entries {
        if preserved_set.contains(&entry.path) {
            continue;
        }
        if !is_safe_repo_rel_path(&entry.path) {
            notes.push(format!(
                "skipped unsafe staged path '{}' during reconstruction",
                entry.path
            ));
            continue;
        }

        if let Some(ref old_path) = entry.orig_path {
            if is_safe_repo_rel_path(old_path) && !preserved_set.contains(old_path) {
                let _ = git
                    .run_raw(&["update-index", "--force-remove", "--", old_path], &[])
                    .await;
                let old_disk = git.path().join(old_path);
                if old_disk.is_file() {
                    let _ = tokio::fs::remove_file(&old_disk).await;
                }
            }
        }

        if entry.status == "D" {
            let (ok, out, err, code) = git
                .run_raw(&["update-index", "--force-remove", "--", &entry.path], &[])
                .await?;
            if !ok {
                return Err(upstream_err(&err, &out, code));
            }
            if !unstaged_set.contains(entry.path.as_str()) {
                let disk = git.path().join(&entry.path);
                if disk.is_file() {
                    let _ = tokio::fs::remove_file(&disk).await;
                }
            }
            continue;
        }

        let (Some(oid), Some(mode)) = (entry.index_oid.as_deref(), entry.index_mode.as_deref())
        else {
            continue;
        };
        if !is_full_oid(oid) {
            continue;
        }
        // Verify the blob object exists in the local object DB before staging.
        let blob_exists = git
            .run_raw_class(&["cat-file", "-e", oid], &[], SpawnClass::LocalRead)
            .await
            .is_ok_and(|(ok, _, _, _)| ok);
        if !blob_exists {
            notes.push(format!(
                "staged blob {} for '{}' is not in the object database; skipped",
                &oid[..oid.floor_char_boundary(8)],
                entry.path
            ));
            continue;
        }

        let (ok, out, err, code) = git
            .run_raw_retry_lock(&[
                "update-index",
                "--add",
                "--cacheinfo",
                mode,
                oid,
                &entry.path,
            ])
            .await?;
        if !ok {
            return Err(upstream_err(&err, &out, code));
        }

        // Materialize index blob to worktree when no separate unstaged version
        // sits on top of it.
        if !unstaged_set.contains(entry.path.as_str()) {
            let (ok, out, err, code) = git
                .run_raw_retry_lock(&["checkout-index", "-f", "--", &entry.path])
                .await?;
            if !ok {
                return Err(upstream_err(&err, &out, code));
            }
        }
    }

    // 2. Reconstruct unstaged working-tree edits from `stash` without staging
    //    them (leaving index at `HEAD` or `stash^2`!).
    if let Some(ref stash) = inventory.stash {
        for path in &stash.worktree_unstaged_paths {
            if preserved_set.contains(path) || !is_safe_repo_rel_path(path) {
                continue;
            }
            let spec = format!("{}:{path}", stash.stash_oid);
            let exists_in_stash = git
                .run_raw_class(&["cat-file", "-e", &spec], &[], SpawnClass::LocalRead)
                .await
                .is_ok_and(|(ok, _, _, _)| ok);
            let dest = git.path().join(path);
            if exists_in_stash {
                let bytes = git
                    .exec_bytes(&GitCmd::read(&["cat-file", "blob", &spec]))
                    .await?;
                let mode = git
                    .run_read(&["ls-tree", &stash.stash_oid, "--", path])
                    .await
                    .ok()
                    .and_then(|l| l.split_whitespace().next().map(str::to_string));
                let dest_clone = dest.clone();
                tokio::task::spawn_blocking(move || {
                    write_bytes_file(&dest_clone, &bytes)?;
                    if let Some(m) = mode {
                        apply_git_file_mode(&dest_clone, &m);
                    }
                    Ok::<(), Error>(())
                })
                .await
                .map_err(|e| Error::Internal(format!("write unstaged file task failed: {e}")))??;
            } else if dest.is_file() {
                // File was deleted in the unstaged worktree relative to index.
                let _ = tokio::fs::remove_file(&dest).await;
            }
        }

        // 3. Reconstruct untracked files from `stash^3` if requested and absent
        //    on disk (never silently clobber an existing modified untracked file).
        if restore_untracked {
            if let Some(ref u_oid) = stash.untracked_commit_oid {
                for path in &stash.untracked_paths {
                    if preserved_set.contains(path) || !is_safe_repo_rel_path(path) {
                        continue;
                    }
                    let dest = git.path().join(path);
                    if tokio::fs::metadata(&dest).await.is_ok() {
                        continue;
                    }
                    let spec = format!("{u_oid}:{path}");
                    if let Ok(bytes) = git
                        .exec_bytes(&GitCmd::read(&["cat-file", "blob", &spec]))
                        .await
                    {
                        let dest_clone = dest.clone();
                        tokio::task::spawn_blocking(move || write_bytes_file(&dest_clone, &bytes))
                            .await
                            .map_err(|e| {
                                Error::Internal(format!("write untracked file task failed: {e}"))
                            })??;
                    }
                }
            }
        }
    }

    Ok(())
}

struct PreRestoreSnapshot {
    preserved_unresolved_paths: Vec<PreservedUnresolvedFile>,
    preserved_bytes: Vec<(String, Vec<u8>)>,
    protected_live_unstaged: Vec<(String, Vec<u8>)>,
    protected_live_staged: Vec<StagedEntry>,
}

/// Snapshot live staged/unstaged edits and unresolved working-tree files before
/// any mutating git command runs so newer edits are never silently discarded
/// across reset/checkout/replay (OT-13.03).
async fn snapshot_pre_restore_state(
    git: &LocalGit,
    repo_path: &Path,
    git_dir: &Path,
    inventory: &InterruptedOperationInventory,
    options: &RecoveryRestoreOptions,
    notes: &mut Vec<String>,
) -> Result<PreRestoreSnapshot> {
    let mut preserved_unresolved_paths = Vec::new();
    let mut preserved_bytes: Vec<(String, Vec<u8>)> = Vec::new();
    let mut protected_live_unstaged: Vec<(String, Vec<u8>)> = Vec::new();
    let mut protected_live_staged: Vec<StagedEntry> = Vec::new();

    let live_before = read_live_status(git).await?;
    let unresolved_set: HashSet<&str> = inventory
        .unresolved_paths
        .iter()
        .map(|u| u.path.as_str())
        .collect();
    let stash_touched_paths: HashSet<&str> = inventory
        .stash
        .as_ref()
        .map(|s| {
            s.index_staged_entries
                .iter()
                .map(|e| e.path.as_str())
                .chain(s.worktree_unstaged_paths.iter().map(String::as_str))
                .collect()
        })
        .unwrap_or_default();

    let op_tag = inventory
        .journal
        .as_ref()
        .map(|j| j.operation_id.clone())
        .unwrap_or_else(otto_core::new_id);
    let preserve_root = git_dir.join(RECOVERY_DIR).join("preserved").join(&op_tag);

    // Protect any live staged index entries strictly outside the stash and
    // unresolved set so `git reset --hard` + `git stash apply --index` cannot
    // discard them.
    for entry in &live_before.staged_entries {
        if unresolved_set.contains(entry.path.as_str())
            || stash_touched_paths.contains(entry.path.as_str())
            || !is_safe_repo_rel_path(&entry.path)
        {
            continue;
        }
        protected_live_staged.push(entry.clone());
    }

    let mut conflicting_live_paths = Vec::new();
    for path in &live_before.unstaged_paths {
        if unresolved_set.contains(path.as_str()) || !is_safe_repo_rel_path(path) {
            continue;
        }
        let src = repo_path.join(path);
        let Ok(bytes) = tokio::fs::read(&src).await else {
            continue;
        };
        if stash_touched_paths.contains(path.as_str()) {
            // Live worktree edit on a path that replay also wants to write:
            // check if it actually differs from the stash's worktree blob.
            let differs_from_stash = if let Some(ref s) = inventory.stash {
                let spec = format!("{}:{path}", s.stash_oid);
                match git
                    .exec_bytes(&GitCmd::read(&["cat-file", "blob", &spec]))
                    .await
                {
                    Ok(stash_bytes) => stash_bytes != bytes,
                    Err(_) => true,
                }
            } else {
                true
            };
            if differs_from_stash {
                if options.handling == UnresolvedHandling::RefuseIfUnresolved {
                    conflicting_live_paths.push(path.clone());
                } else {
                    let backup_path = preserve_root.join(path);
                    let backup_clone = backup_path.clone();
                    let bytes_clone = bytes.clone();
                    tokio::task::spawn_blocking(move || {
                        write_bytes_file(&backup_clone, &bytes_clone)
                    })
                    .await
                    .map_err(|e| {
                        Error::Internal(format!("preserve live unstaged task failed: {e}"))
                    })??;
                    if options.handling == UnresolvedHandling::PreserveUnresolved {
                        preserved_bytes.push((path.clone(), bytes));
                    }
                    preserved_unresolved_paths.push(PreservedUnresolvedFile {
                        path: path.clone(),
                        backup_path,
                        xy: " M".to_string(),
                    });
                    notes.push(format!(
                        "backed up live unstaged changes on '{path}' that overlapped stash replay"
                    ));
                }
            }
        } else {
            // Live unstaged content strictly outside the stash (including files
            // that have both staged index edits and unstaged worktree edits):
            // snapshot to disk AND restore after branch checkout + replay so
            // neither `git reset --hard` nor reconstruction can clobber it.
            if options.handling == UnresolvedHandling::ResetAndReplayFromBackup {
                let backup_path = preserve_root.join(path);
                let backup_clone = backup_path.clone();
                let bytes_clone = bytes.clone();
                tokio::task::spawn_blocking(move || write_bytes_file(&backup_clone, &bytes_clone))
                    .await
                    .map_err(|e| {
                        Error::Internal(format!("backup live unstaged task failed: {e}"))
                    })??;
                preserved_unresolved_paths.push(PreservedUnresolvedFile {
                    path: path.clone(),
                    backup_path,
                    xy: " M".to_string(),
                });
                notes.push(format!(
                    "snapshotted and preserved unrelated live edit on '{path}' across reset & replay"
                ));
            }
            protected_live_unstaged.push((path.clone(), bytes));
        }
    }

    if !conflicting_live_paths.is_empty() {
        return Err(Error::Conflict(format!(
            "refusing to overwrite conflicting live unstaged changes on {} — commit, stash, or use PreserveUnresolved to back them up first",
            conflicting_live_paths.join(", ")
        )));
    }

    // Keep a recovery ref of current HEAD before mutating anything.
    if let Some(ref cur_sha) = inventory.current_head_sha {
        let label = inventory
            .current_branch
            .as_deref()
            .unwrap_or("detached-head");
        let _ = git.keep_tips("branch-recovery", &[(label, cur_sha)]).await;
    }

    // Snapshot unresolved working-tree files when preserving them.
    if options.handling == UnresolvedHandling::PreserveUnresolved
        && !inventory.unresolved_paths.is_empty()
    {
        for u in &inventory.unresolved_paths {
            if !is_safe_repo_rel_path(&u.path) {
                notes.push(format!(
                    "skipped preserving unsafe unresolved path '{}'",
                    u.path
                ));
                continue;
            }
            let src = repo_path.join(&u.path);
            let bytes = match tokio::fs::read(&src).await {
                Ok(b) => b,
                Err(_) => continue,
            };
            let backup_path = preserve_root.join(&u.path);
            let backup_clone = backup_path.clone();
            let bytes_clone = bytes.clone();
            tokio::task::spawn_blocking(move || write_bytes_file(&backup_clone, &bytes_clone))
                .await
                .map_err(|e| Error::Internal(format!("preserve backup task failed: {e}")))??;
            preserved_bytes.push((u.path.clone(), bytes));
            preserved_unresolved_paths.push(PreservedUnresolvedFile {
                path: u.path.clone(),
                backup_path,
                xy: u.xy.clone(),
            });
        }
    }

    Ok(PreRestoreSnapshot {
        preserved_unresolved_paths,
        preserved_bytes,
        protected_live_unstaged,
        protected_live_staged,
    })
}

/// Abort any in-progress multi-step `.git/` operation and clear remaining
/// unmerged index entries according to the caller's [`UnresolvedHandling`].
async fn abort_and_clear_conflicted_state(
    git: &LocalGit,
    repo_path: &Path,
    inventory: &InterruptedOperationInventory,
    handling: UnresolvedHandling,
    notes: &mut Vec<String>,
) -> Result<()> {
    if inventory.markers.rebase_merge_dir
        || inventory.markers.rebase_apply_dir
        || inventory.markers.rebase_head.is_some()
    {
        let _ = git.run_raw_retry_lock(&["rebase", "--abort"]).await;
        notes.push("aborted in-progress rebase".into());
    } else if inventory.markers.merge_head.is_some() {
        let _ = git.run_raw_retry_lock(&["merge", "--abort"]).await;
        notes.push("aborted in-progress merge".into());
    } else if inventory.markers.cherry_pick_head.is_some() {
        let _ = git.run_raw_retry_lock(&["cherry-pick", "--abort"]).await;
        notes.push("aborted in-progress cherry-pick".into());
    } else if inventory.markers.revert_head.is_some() {
        let _ = git.run_raw_retry_lock(&["revert", "--abort"]).await;
        notes.push("aborted in-progress revert".into());
    }

    match handling {
        UnresolvedHandling::ResetAndReplayFromBackup => {
            let (ok, out, err, code) = git.run_raw_retry_lock(&["reset", "--hard", "HEAD"]).await?;
            if !ok {
                return Err(upstream_err(&err, &out, code));
            }
        }
        UnresolvedHandling::PreserveUnresolved => {
            for u in &inventory.unresolved_paths {
                if !is_safe_repo_rel_path(&u.path) {
                    continue;
                }
                let _ = git
                    .run_raw_retry_lock(&["reset", "-q", "HEAD", "--", &u.path])
                    .await;
                let in_head = git
                    .run_raw_class(
                        &["cat-file", "-e", &format!("HEAD:{}", u.path)],
                        &[],
                        SpawnClass::LocalRead,
                    )
                    .await
                    .is_ok_and(|(ok, _, _, _)| ok);
                if in_head {
                    let _ = git
                        .run_raw_retry_lock(&["checkout", "HEAD", "--", &u.path])
                        .await;
                } else {
                    let p = repo_path.join(&u.path);
                    if p.is_file() {
                        let _ = tokio::fs::remove_file(&p).await;
                    }
                }
            }
        }
        UnresolvedHandling::RefuseIfUnresolved => {}
    }

    Ok(())
}

/// Restore an interrupted branch operation back to its original branch while
/// reconstructing exact staged vs unstaged separation and protecting unresolved
/// paths from silent overwrite.
pub async fn restore_interrupted_operation(
    repo_path: &Path,
    options: &RecoveryRestoreOptions,
) -> Result<RecoveryRestoreResult> {
    let git = LocalGit::new(repo_path);
    let git_dir = git.git_dir().await.ok_or_else(|| {
        Error::Invalid(format!("'{}' is not a git repository", repo_path.display()))
    })?;

    let inventory =
        inspect_interrupted_operation_with_stash(repo_path, options.explicit_stash_oid.as_deref())
            .await?;

    if !inventory.interrupted {
        return Err(Error::Conflict(
            "no interrupted operation or recoverable evidence detected — refusing to reset working tree or replay backup"
                .into(),
        ));
    }

    if !inventory.unresolved_paths.is_empty()
        && options.handling == UnresolvedHandling::RefuseIfUnresolved
    {
        let listing: Vec<String> = inventory
            .unresolved_paths
            .iter()
            .map(|u| format!("{} ({}: {})", u.path, u.xy, u.description))
            .collect();
        return Err(Error::Conflict(format!(
            "refusing to restore interrupted {:?} while {} unresolved path(s) remain: {} — resolve them or specify an explicit resolution mode (preserve_unresolved / reset_and_replay_from_backup)",
            inventory.operation_kind,
            inventory.unresolved_paths.len(),
            listing.join(", ")
        )));
    }

    let mut notes = Vec::new();
    let PreRestoreSnapshot {
        preserved_unresolved_paths,
        preserved_bytes,
        protected_live_unstaged,
        protected_live_staged,
    } = snapshot_pre_restore_state(&git, repo_path, &git_dir, &inventory, options, &mut notes)
        .await?;

    // Steps 1 & 2: Abort any active `.git/` op and clear conflicted entries.
    abort_and_clear_conflicted_state(&git, repo_path, &inventory, options.handling, &mut notes)
        .await?;

    // Step 3: Return to the original branch (or detached HEAD SHA).
    let now_branch = git
        .current_branch()
        .await
        .ok()
        .filter(|b| !b.is_empty() && b != "HEAD");
    let now_head = git
        .rev_parse("HEAD^{commit}")
        .await
        .ok()
        .map(|s| s.to_ascii_lowercase());

    if let Some(ref orig_branch) = inventory.original_branch {
        if now_branch.as_deref() != Some(orig_branch.as_str()) {
            git.checkout(orig_branch, false).await?;
            notes.push(format!("restored branch '{orig_branch}'"));
        }
    } else if let Some(ref orig_sha) = inventory.original_head_sha {
        if now_head.as_deref() != Some(orig_sha.as_str()) {
            let (ok, out, err, code) = git
                .run_raw_retry_lock(&["checkout", "--detach", orig_sha])
                .await?;
            if !ok {
                return Err(upstream_err(&err, &out, code));
            }
            notes.push(format!(
                "restored detached HEAD {}",
                &orig_sha[..orig_sha.floor_char_boundary(8)]
            ));
        }
    }

    let restored_head_sha = git.rev_parse("HEAD^{commit}").await?.to_ascii_lowercase();
    let restored_branch = git
        .current_branch()
        .await
        .ok()
        .filter(|b| !b.is_empty() && b != "HEAD");

    // Step 4: Reconstruct exact staged vs unstaged vs untracked split.
    let preserved_set: HashSet<String> = preserved_unresolved_paths
        .iter()
        .map(|p| p.path.clone())
        .collect();
    let used_stash_oid = inventory.stash.as_ref().map(|s| s.stash_oid.clone());

    let reconstructed_via = if let Some(ref stash) = inventory.stash {
        let untracked_collision = stash
            .untracked_paths
            .iter()
            .any(|p| repo_path.join(p).exists());
        let can_try_stash_apply =
            preserved_set.is_empty() && !untracked_collision && !stash.is_partial_stash;

        if can_try_stash_apply {
            let (ok, _out, err, _code) = git
                .run_raw_retry_lock(&["stash", "apply", "--index", &stash.stash_oid])
                .await?;
            if ok {
                "git stash apply --index".to_string()
            } else {
                notes.push(format!(
                    "git stash apply --index fell back to explicit index-blob reconstruction: {}",
                    err.lines().next().unwrap_or("apply declined").trim()
                ));
                reconstruct_from_stash_and_journal(
                    &git,
                    &inventory,
                    &preserved_set,
                    options.restore_untracked,
                    &mut notes,
                )
                .await?;
                "plumbing index-blob + worktree reconstruction".to_string()
            }
        } else {
            reconstruct_from_stash_and_journal(
                &git,
                &inventory,
                &preserved_set,
                options.restore_untracked,
                &mut notes,
            )
            .await?;
            "plumbing index-blob + worktree reconstruction".to_string()
        }
    } else if !inventory.staged_entries.is_empty() {
        reconstruct_from_stash_and_journal(
            &git,
            &inventory,
            &preserved_set,
            options.restore_untracked,
            &mut notes,
        )
        .await?;
        "journal index-blob reconstruction".to_string()
    } else {
        "branch checkout only".to_string()
    };

    // Step 4b: Re-apply any live staged index entries strictly outside the
    // stash that `git reset --hard` cleared and `git stash apply --index` did
    // not touch (OT-13.03).
    let protected_unstaged_paths: HashSet<&str> = protected_live_unstaged
        .iter()
        .map(|(p, _)| p.as_str())
        .collect();
    for entry in &protected_live_staged {
        if entry.status == "D" {
            let _ = git
                .run_raw_retry_lock(&["rm", "--cached", "-q", "--", &entry.path])
                .await;
            continue;
        }
        let (Some(oid), Some(mode)) = (entry.index_oid.as_deref(), entry.index_mode.as_deref())
        else {
            continue;
        };
        if !is_full_oid(oid) {
            continue;
        }
        let (ok, out, err, code) = git
            .run_raw_retry_lock(&[
                "update-index",
                "--add",
                "--cacheinfo",
                mode,
                oid,
                &entry.path,
            ])
            .await?;
        if !ok {
            return Err(upstream_err(&err, &out, code));
        }
        if !protected_unstaged_paths.contains(entry.path.as_str()) {
            let (ok, out, err, code) = git
                .run_raw_retry_lock(&["checkout-index", "-f", "--", &entry.path])
                .await?;
            if !ok {
                return Err(upstream_err(&err, &out, code));
            }
        }
    }

    // Step 5: Restore preserved unresolved file contents (and any protected live
    // unstaged files outside the stash) to the working tree so the user's
    // conflict markers / in-progress resolution / live worktree edits are never lost.
    for (path, bytes) in preserved_bytes.into_iter().chain(protected_live_unstaged) {
        let dest = repo_path.join(&path);
        tokio::task::spawn_blocking(move || write_bytes_file(&dest, &bytes))
            .await
            .map_err(|e| Error::Internal(format!("restore preserved file task failed: {e}")))??;
    }

    // Step 6: Inspect final live state to report exact restored separation.
    let after = read_live_status(&git).await?;
    let restored_staged_paths: Vec<String> =
        after.staged_entries.into_iter().map(|e| e.path).collect();
    let restored_unstaged_paths = after.unstaged_paths;
    let restored_untracked_paths = after.untracked_paths;
    let remaining_unresolved_paths = after.unresolved_paths;

    let mut journal_cleared = false;
    let mut stash_dropped = false;
    if remaining_unresolved_paths.is_empty() {
        if inventory.journal.is_some() {
            clear_branch_operation_journal(repo_path).await?;
            journal_cleared = true;
        }
        if options.drop_stash_after_restore {
            if let Some(ref sha) = used_stash_oid {
                match git.stash_drop(sha).await {
                    Ok(_) => stash_dropped = true,
                    Err(e) => notes.push(format!(
                        "recovered changes cleanly, but could not drop stash {}: {}",
                        &sha[..sha.floor_char_boundary(8)],
                        err_text(&e)
                    )),
                }
            }
        } else if let Some(ref sha) = used_stash_oid {
            let _ = mark_backup_stash_completed(repo_path, sha).await;
        }
    }

    Ok(RecoveryRestoreResult {
        restored_branch,
        restored_head_sha,
        used_stash_oid,
        stash_dropped,
        journal_cleared,
        reconstructed_via,
        restored_staged_paths,
        restored_unstaged_paths,
        restored_untracked_paths,
        preserved_unresolved_paths,
        remaining_unresolved_paths,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_cmd(dir: &Path, args: &[&str]) -> String {
        let out = otto_git_cmd::test_git()
            .current_dir(dir)
            .args(args)
            .output()
            .expect("spawn test git");
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn git_cmd_allow_fail(dir: &Path, args: &[&str]) -> (bool, String, String) {
        let out = otto_git_cmd::test_git()
            .current_dir(dir)
            .args(args)
            .output()
            .expect("spawn test git");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn init_branch_repo() -> (tempfile::TempDir, PathBuf, String) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_cmd(&repo, &["init", "-q", "-b", "main"]);
        for (k, v) in [
            ("user.email", "otto@test.local"),
            ("user.name", "Otto Test"),
            ("commit.gpgsign", "false"),
        ] {
            git_cmd(&repo, &["config", k, v]);
        }
        std::fs::write(repo.join("staged.txt"), "staged base\n").unwrap();
        std::fs::write(repo.join("unstaged.txt"), "unstaged base\n").unwrap();
        std::fs::write(repo.join("dual.txt"), "dual base\n").unwrap();
        std::fs::write(repo.join("shared.txt"), "shared base\n").unwrap();
        std::fs::write(repo.join("extra.txt"), "extra v1\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-qm", "initial"]);
        let main_sha = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        // Create target branch `feature` that modifies `shared.txt` to force a conflict.
        git_cmd(&repo, &["checkout", "-qb", "feature"]);
        std::fs::write(repo.join("shared.txt"), "shared from feature branch\n").unwrap();
        git_cmd(&repo, &["add", "shared.txt"]);
        git_cmd(&repo, &["commit", "-qm", "feature edits shared"]);
        git_cmd(&repo, &["checkout", "-q", "main"]);

        (tmp, repo, main_sha)
    }

    #[tokio::test]
    async fn interrupted_branch_switch_with_partial_stash_reconstructs_staging_shows_unresolved_and_restores_cleanly(
    ) {
        let (_tmp, repo, main_sha) = init_branch_repo();

        // Create staged + unstaged + dual (both staged & unstaged) + untracked + conflicting edits.
        std::fs::write(repo.join("staged.txt"), "staged v2\n").unwrap();
        git_cmd(&repo, &["add", "staged.txt"]);
        let expected_staged_oid = git_cmd(&repo, &["rev-parse", ":staged.txt"])
            .trim()
            .to_string();

        std::fs::write(repo.join("dual.txt"), "dual staged v2\n").unwrap();
        git_cmd(&repo, &["add", "dual.txt"]);
        let expected_dual_staged_oid = git_cmd(&repo, &["rev-parse", ":dual.txt"])
            .trim()
            .to_string();
        std::fs::write(repo.join("dual.txt"), "dual worktree v3\n").unwrap();

        std::fs::write(repo.join("unstaged.txt"), "unstaged v2\n").unwrap();
        std::fs::write(repo.join("shared.txt"), "shared local main edit\n").unwrap();
        std::fs::write(repo.join("untracked.txt"), "local untracked notes\n").unwrap();

        // Capture pre-switch journal.
        let journal = capture_branch_operation_journal(
            &repo,
            InterruptedOperationKind::BranchSwitch,
            Some("feature"),
        )
        .await
        .unwrap();
        assert_eq!(journal.original_branch.as_deref(), Some("main"));
        assert_eq!(journal.original_head_sha, main_sha);
        assert!(journal.staged_entries.iter().any(
            |e| e.path == "staged.txt" && e.index_oid.as_deref() == Some(&expected_staged_oid)
        ));

        // Simulate a partial stash (only `staged.txt`, `dual.txt`, `unstaged.txt` stashed;
        // `shared.txt` and `untracked.txt` stay in the working tree).
        git_cmd(
            &repo,
            &[
                "stash",
                "push",
                "-m",
                "otto: branch-switch recovery backup",
                "--",
                "staged.txt",
                "dual.txt",
                "unstaged.txt",
            ],
        );
        let stash_oid = git_cmd(&repo, &["rev-parse", "stash@{0}"])
            .trim()
            .to_string();
        record_journal_stash(
            &repo,
            &stash_oid,
            Some("otto: branch-switch recovery backup"),
        )
        .await
        .unwrap();

        // Simulate interrupted branch switch leaving `shared.txt` unmerged (`UU`).
        let (ok, _, _) = git_cmd_allow_fail(&repo, &["checkout", "-m", "feature"]);
        assert!(
            !ok || git_cmd(&repo, &["ls-files", "-u"]).contains("shared.txt"),
            "checkout -m should leave shared.txt conflicted"
        );
        assert_eq!(
            git_cmd(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
            "feature"
        );

        // 1. Inspect the interrupted operation BEFORE any restoration.
        let inv = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(inv.interrupted);
        assert_eq!(inv.operation_kind, InterruptedOperationKind::BranchSwitch);
        assert_eq!(inv.current_branch.as_deref(), Some("feature"));
        assert_eq!(inv.original_branch.as_deref(), Some("main"));
        assert_eq!(inv.original_head_sha.as_deref(), Some(main_sha.as_str()));

        // Partial stash inventory accurately breaks down `stash^2` vs `stash`.
        let stash_inv = inv.stash.as_ref().expect("partial stash detected");
        assert_eq!(stash_inv.stash_oid, stash_oid);
        assert!(stash_inv.is_partial_stash);
        assert!(stash_inv.index_staged_entries.iter().any(
            |e| e.path == "staged.txt" && e.index_oid.as_deref() == Some(&expected_staged_oid)
        ));
        assert!(stash_inv
            .index_staged_entries
            .iter()
            .any(|e| e.path == "dual.txt"
                && e.index_oid.as_deref() == Some(&expected_dual_staged_oid)));
        assert!(stash_inv
            .worktree_unstaged_paths
            .contains(&"unstaged.txt".to_string()));
        assert!(stash_inv
            .worktree_unstaged_paths
            .contains(&"dual.txt".to_string()));

        // Reconstructed original inventory preserves staged / unstaged / untracked separation.
        assert!(inv.staged_paths.contains(&"staged.txt".to_string()));
        assert!(inv.staged_paths.contains(&"dual.txt".to_string()));
        assert!(!inv.staged_paths.contains(&"unstaged.txt".to_string()));
        assert!(inv.unstaged_paths.contains(&"unstaged.txt".to_string()));
        assert!(inv.unstaged_paths.contains(&"dual.txt".to_string()));
        assert!(inv.untracked_paths.contains(&"untracked.txt".to_string()));
        assert!(
            inv.staged_diff.contains("+staged v2"),
            "diff={}",
            inv.staged_diff
        );

        // Unresolved path breakdown includes base / ours / theirs stages + conflict markers.
        assert_eq!(inv.unresolved_paths.len(), 1);
        let u = &inv.unresolved_paths[0];
        assert_eq!(u.path, "shared.txt");
        assert_eq!(u.xy, "UU");
        assert!(u.base.is_some());
        assert!(u.ours.is_some());
        assert!(u.theirs.is_some());
        assert!(u.has_conflict_markers);

        // 2. Dry-run plan flags unresolved blocker before restoration.
        let plan = plan_recovery_restoration(&repo, &RecoveryRestoreOptions::default())
            .await
            .unwrap();
        assert!(plan.blocked_by_unresolved);
        assert!(!plan.can_restore_immediately);
        assert_eq!(plan.unresolved_paths.len(), 1);

        // 3. Default restoration refuses silent overwrite while unresolved paths exist.
        let refused =
            restore_interrupted_operation(&repo, &RecoveryRestoreOptions::default()).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        assert_eq!(
            git_cmd(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
            "feature"
        );

        // 4. Before calling PreserveUnresolved, leave an additional tracked file
        //    `extra.txt` OUTSIDE the stash with BOTH staged v2 and unstaged v3 in
        //    the live checkout (same base v1 on both `main` and `feature`).
        std::fs::write(repo.join("extra.txt"), "extra staged v2\n").unwrap();
        git_cmd(&repo, &["add", "extra.txt"]);
        let expected_extra_staged_oid = git_cmd(&repo, &["rev-parse", ":extra.txt"])
            .trim()
            .to_string();
        std::fs::write(repo.join("extra.txt"), "extra unstaged v3\n").unwrap();

        // Explicit PreserveUnresolved restores `main`, reconstructs exact staged vs
        // unstaged vs dual vs untracked state, preserves conflicted `shared.txt`,
        // AND keeps BOTH staged v2 and unstaged v3 on live `extra.txt` intact!
        let restored = restore_interrupted_operation(
            &repo,
            &RecoveryRestoreOptions {
                handling: UnresolvedHandling::PreserveUnresolved,
                drop_stash_after_restore: false,
                restore_untracked: true,
                explicit_stash_oid: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(restored.restored_branch.as_deref(), Some("main"));
        assert_eq!(restored.restored_head_sha, main_sha);
        assert!(restored.journal_cleared);
        assert!(restored.remaining_unresolved_paths.is_empty());
        assert_eq!(restored.preserved_unresolved_paths.len(), 1);
        assert_eq!(restored.preserved_unresolved_paths[0].path, "shared.txt");
        assert!(restored.preserved_unresolved_paths[0].backup_path.is_file());

        // Verify exact staged vs unstaged separation in real git index & working tree!
        assert_eq!(
            git_cmd(&repo, &["rev-parse", ":staged.txt"]).trim(),
            expected_staged_oid
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("staged.txt")).unwrap(),
            "staged v2\n"
        );
        assert!(restored
            .restored_staged_paths
            .contains(&"staged.txt".to_string()));
        assert!(!restored
            .restored_unstaged_paths
            .contains(&"staged.txt".to_string()));

        // `dual.txt` retained BOTH its exact staged blob AND its separate unstaged edit!
        assert_eq!(
            git_cmd(&repo, &["rev-parse", ":dual.txt"]).trim(),
            expected_dual_staged_oid
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("dual.txt")).unwrap(),
            "dual worktree v3\n"
        );
        assert!(restored
            .restored_staged_paths
            .contains(&"dual.txt".to_string()));
        assert!(restored
            .restored_unstaged_paths
            .contains(&"dual.txt".to_string()));

        // `unstaged.txt` is ONLY unstaged (NOT staged!).
        assert!(!restored
            .restored_staged_paths
            .contains(&"unstaged.txt".to_string()));
        assert!(restored
            .restored_unstaged_paths
            .contains(&"unstaged.txt".to_string()));
        assert_eq!(
            std::fs::read_to_string(repo.join("unstaged.txt")).unwrap(),
            "unstaged v2\n"
        );

        // `untracked.txt` remained untracked with exact content.
        assert!(restored
            .restored_untracked_paths
            .contains(&"untracked.txt".to_string()));
        assert_eq!(
            std::fs::read_to_string(repo.join("untracked.txt")).unwrap(),
            "local untracked notes\n"
        );

        // `shared.txt` preserved its conflict markers for manual inspection.
        let shared_now = std::fs::read_to_string(repo.join("shared.txt")).unwrap();
        assert!(shared_now.contains("<<<<<<<"), "shared={shared_now}");

        // Live `extra.txt` outside the stash kept BOTH staged v2 (index) and unstaged v3 (worktree).
        assert_eq!(
            git_cmd(&repo, &["rev-parse", ":extra.txt"]).trim(),
            expected_extra_staged_oid
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("extra.txt")).unwrap(),
            "extra unstaged v3\n"
        );
        assert!(restored
            .restored_staged_paths
            .contains(&"extra.txt".to_string()));
        assert!(restored
            .restored_unstaged_paths
            .contains(&"extra.txt".to_string()));
    }

    #[tokio::test]
    async fn forensic_recovery_without_journal_reconstructs_full_autostash_and_replays_cleanly() {
        let (_tmp, repo, main_sha) = init_branch_repo();

        std::fs::write(repo.join("staged.txt"), "forensic staged\n").unwrap();
        std::fs::write(repo.join("new_staged.txt"), "brand new staged\n").unwrap();
        git_cmd(&repo, &["add", "staged.txt", "new_staged.txt"]);
        let staged_oid = git_cmd(&repo, &["rev-parse", ":staged.txt"])
            .trim()
            .to_string();

        std::fs::write(repo.join("unstaged.txt"), "forensic unstaged\n").unwrap();
        std::fs::write(repo.join("shared.txt"), "main conflicting work\n").unwrap();
        std::fs::write(repo.join("scratch.tmp"), "untracked scratch\n").unwrap();

        // Auto-stash with `-u` WITHOUT writing any journal.
        git_cmd(
            &repo,
            &[
                "stash",
                "push",
                "-u",
                "-m",
                "otto: branch-switch recovery backup",
            ],
        );
        git_cmd(&repo, &["checkout", "-q", "feature"]);
        let (_ok, _, _) = git_cmd_allow_fail(&repo, &["stash", "apply", "--index"]);
        // Even if `stash apply --index` leaves a conflict or falls back to `stash apply`,
        // ensure `shared.txt` is conflicted so we exercise forensic detection.
        if git_cmd(&repo, &["ls-files", "-u"]).trim().is_empty() {
            let _ = git_cmd_allow_fail(&repo, &["stash", "apply"]);
        }
        assert!(
            git_cmd(&repo, &["ls-files", "-u"]).contains("shared.txt"),
            "expected shared.txt conflict after stash apply on feature"
        );

        let inv = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(inv.interrupted);
        assert!(inv.journal.is_none());
        assert_eq!(inv.original_branch.as_deref(), Some("main"));
        assert_eq!(inv.original_head_sha.as_deref(), Some(main_sha.as_str()));
        assert!(inv.staged_paths.contains(&"staged.txt".to_string()));
        assert!(inv.staged_paths.contains(&"new_staged.txt".to_string()));
        assert!(inv.unstaged_paths.contains(&"unstaged.txt".to_string()));
        assert!(inv.untracked_paths.contains(&"scratch.tmp".to_string()));
        assert!(inv.unresolved_paths.iter().any(|u| u.path == "shared.txt"));

        // ResetAndReplayFromBackup cleanly returns to `main` and restores exact staging split.
        let restored = restore_interrupted_operation(
            &repo,
            &RecoveryRestoreOptions {
                handling: UnresolvedHandling::ResetAndReplayFromBackup,
                drop_stash_after_restore: true,
                restore_untracked: true,
                explicit_stash_oid: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(restored.restored_branch.as_deref(), Some("main"));
        assert_eq!(restored.restored_head_sha, main_sha);
        assert!(restored.stash_dropped);
        assert!(restored.remaining_unresolved_paths.is_empty());
        assert_eq!(
            git_cmd(&repo, &["rev-parse", ":staged.txt"]).trim(),
            staged_oid
        );
        assert!(restored
            .restored_staged_paths
            .contains(&"staged.txt".to_string()));
        assert!(restored
            .restored_staged_paths
            .contains(&"new_staged.txt".to_string()));
        assert!(!restored
            .restored_staged_paths
            .contains(&"unstaged.txt".to_string()));
        assert!(restored
            .restored_unstaged_paths
            .contains(&"unstaged.txt".to_string()));
        assert!(restored
            .restored_unstaged_paths
            .contains(&"shared.txt".to_string()));
        assert!(restored
            .restored_untracked_paths
            .contains(&"scratch.tmp".to_string()));
    }

    #[tokio::test]
    async fn detects_merge_and_cherry_pick_dot_git_markers_and_clean_repo_is_not_interrupted() {
        let (_tmp, repo, _main_sha) = init_branch_repo();

        // Clean repo reports not interrupted.
        let clean = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(!clean.interrupted);
        assert_eq!(clean.operation_kind, InterruptedOperationKind::None);
        assert!(clean.unresolved_paths.is_empty());

        // Create a real conflicting merge on `main`.
        std::fs::write(repo.join("shared.txt"), "main diverged line\n").unwrap();
        git_cmd(&repo, &["add", "shared.txt"]);
        git_cmd(&repo, &["commit", "-qm", "main diverges"]);

        let (ok, _, _) = git_cmd_allow_fail(&repo, &["merge", "feature"]);
        assert!(!ok);

        let merge_inv = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(merge_inv.interrupted);
        assert_eq!(merge_inv.operation_kind, InterruptedOperationKind::Merge);
        assert!(merge_inv.markers.merge_head.is_some());
        assert_eq!(merge_inv.unresolved_paths.len(), 1);
        assert_eq!(merge_inv.unresolved_paths[0].path, "shared.txt");
        assert!(merge_inv.unresolved_paths[0].has_conflict_markers);

        // Abort merge and trigger a conflicting cherry-pick.
        git_cmd(&repo, &["merge", "--abort"]);
        let feature_sha = git_cmd(&repo, &["rev-parse", "feature"]).trim().to_string();
        let (ok, _, _) = git_cmd_allow_fail(&repo, &["cherry-pick", &feature_sha]);
        assert!(!ok);

        let cp_inv = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(cp_inv.interrupted);
        assert_eq!(cp_inv.operation_kind, InterruptedOperationKind::CherryPick);
        assert!(cp_inv.markers.cherry_pick_head.is_some());
        assert_eq!(cp_inv.unresolved_paths.len(), 1);
        assert_eq!(cp_inv.unresolved_paths[0].path, "shared.txt");

        // Abort cherry-pick and trigger a conflicting rebase (`rebase-merge/` + `REBASE_HEAD`).
        git_cmd(&repo, &["cherry-pick", "--abort"]);
        let (ok, _, _) = git_cmd_allow_fail(&repo, &["rebase", "feature"]);
        assert!(!ok);

        let rebase_inv = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(rebase_inv.interrupted);
        assert_eq!(rebase_inv.operation_kind, InterruptedOperationKind::Rebase);
        assert!(
            rebase_inv.markers.rebase_merge_dir
                || rebase_inv.markers.rebase_apply_dir
                || rebase_inv.markers.rebase_head.is_some()
        );
        assert_eq!(rebase_inv.original_branch.as_deref(), Some("main"));
        assert_eq!(rebase_inv.unresolved_paths.len(), 1);
        assert_eq!(rebase_inv.unresolved_paths[0].path, "shared.txt");
    }

    #[tokio::test]
    async fn successful_autostash_switch_is_not_interrupted_and_protects_later_unrelated_edit() {
        let (_tmp, repo, _main_sha) = init_branch_repo();
        let git = LocalGit::new(&repo);

        // Make a non-conflicting dirty edit on `main` and complete a clean autostash switch
        // to `feature` (a different tip). `checkout_autostash` clears the journal while
        // retaining its recovery backup stash.
        std::fs::write(repo.join("unstaged.txt"), "carried dirty edit\n").unwrap();
        let outcome = git.checkout_autostash("feature", false).await.unwrap();
        assert!(outcome.stashed);
        assert!(!outcome.pop_conflicted);
        assert_eq!(git.current_branch().await.unwrap(), "feature");
        assert_eq!(git.stash_list().await.unwrap().len(), 1);

        // The retained backup stash belongs to a completed switch — MUST NOT mark interrupted.
        let inv = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(
            !inv.interrupted,
            "completed backup falsely flagged interrupted: {inv:?}"
        );
        assert_eq!(inv.operation_kind, InterruptedOperationKind::None);

        let plan = plan_recovery_restoration(
            &repo,
            &RecoveryRestoreOptions {
                handling: UnresolvedHandling::ResetAndReplayFromBackup,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(!plan.can_restore_immediately);

        // Edit another tracked file on `feature` after the clean switch.
        std::fs::write(repo.join("extra.txt"), "later unrelated user edit\n").unwrap();

        // Attempting ResetAndReplayFromBackup MUST refuse (no interrupted op) and keep the edit.
        let err = restore_interrupted_operation(
            &repo,
            &RecoveryRestoreOptions {
                handling: UnresolvedHandling::ResetAndReplayFromBackup,
                drop_stash_after_restore: true,
                restore_untracked: true,
                explicit_stash_oid: None,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err:?}");
        assert_eq!(git.current_branch().await.unwrap(), "feature");
        assert_eq!(
            std::fs::read_to_string(repo.join("extra.txt")).unwrap(),
            "later unrelated user edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("unstaged.txt")).unwrap(),
            "carried dirty edit\n"
        );
    }

    #[tokio::test]
    async fn reset_and_replay_from_backup_preserves_newer_unrelated_staged_and_unstaged_edits() {
        let (_tmp, repo, main_sha) = init_branch_repo();

        // Trigger a genuinely interrupted branch switch with a conflicted `shared.txt`.
        std::fs::write(repo.join("shared.txt"), "main conflicting work\n").unwrap();
        std::fs::write(repo.join("staged.txt"), "staged before switch\n").unwrap();
        git_cmd(&repo, &["add", "staged.txt"]);
        let outcome = LocalGit::new(&repo)
            .checkout_autostash("feature", false)
            .await;
        match outcome {
            Ok(o) => assert!(o.pop_conflicted),
            Err(Error::Conflict(_)) => {}
            other => panic!("expected conflicted switch, got {other:?}"),
        }

        // Now edit an UNRELATED tracked file `extra.txt` (both staged and unstaged) AFTER
        // the interrupted switch, then confirm ResetAndReplayFromBackup.
        std::fs::write(repo.join("extra.txt"), "later staged v2\n").unwrap();
        git_cmd(&repo, &["add", "extra.txt"]);
        let expected_extra_staged_oid = git_cmd(&repo, &["rev-parse", ":extra.txt"])
            .trim()
            .to_string();
        std::fs::write(repo.join("extra.txt"), "later unstaged v3\n").unwrap();

        let restored = restore_interrupted_operation(
            &repo,
            &RecoveryRestoreOptions {
                handling: UnresolvedHandling::ResetAndReplayFromBackup,
                drop_stash_after_restore: false,
                restore_untracked: true,
                explicit_stash_oid: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(restored.restored_branch.as_deref(), Some("main"));
        assert_eq!(restored.restored_head_sha, main_sha);
        assert!(restored.remaining_unresolved_paths.is_empty());

        // Newer unrelated edits on `extra.txt` MUST survive `reset --hard` + replay intact!
        assert_eq!(
            git_cmd(&repo, &["rev-parse", ":extra.txt"]).trim(),
            expected_extra_staged_oid
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("extra.txt")).unwrap(),
            "later unstaged v3\n"
        );
        assert!(restored
            .preserved_unresolved_paths
            .iter()
            .any(|p| p.path == "extra.txt" && p.backup_path.is_file()));

        // After clean restoration without dropping the stash, the backup is marked completed
        // so the repo is no longer flagged as interrupted.
        let after_inv = inspect_interrupted_operation(&repo).await.unwrap();
        assert!(
            !after_inv.interrupted,
            "post-restore repo still marked interrupted: {after_inv:?}"
        );
    }
}
