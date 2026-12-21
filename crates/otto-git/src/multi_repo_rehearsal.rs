//! Multi-repository update rehearsal against pinned revisions (OT-13.02).
//!
//! Rehearses a batch of branch updates across multiple repositories **before**
//! moving any real branch, touching any index, or modifying any working tree:
//!
//! 1. Verifies each repository's real branch tip (`refs/heads/<branch>`) matches
//!    its pinned `expected_base_sha` (`PinMismatch` if drifted).
//! 2. Checks that the branch's checked-out worktree (if any) has no dirty
//!    tracked changes or in-progress git operation (`DirtyWorktree`).
//! 3. Probes the requested [`UpdateStrategy`] (`FastForward`, `Merge`, or
//!    `Rebase`) purely in the object DB via `git merge-tree --write-tree` (with
//!    an isolated temporary `GIT_INDEX_FILE` fallback for older git builds),
//!    and verifies afterwards that `git rev-parse refs/heads/<branch>` is
//!    bit-for-bit identical to the pre-rehearsal SHA.
//! 4. Returns a complete [`MultiRepoRehearsalReport`] listing **every**
//!    repository's outcome before anything moves.
//! 5. [`apply_rehearsed_updates`] refuses to move any real branch unless
//!    `report.all_clean && report.can_apply_atomically` (or explicit
//!    `allow_partial: true`), AND re-verifies every pinned SHA and target SHA
//!    immediately before moving refs.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::gitops::err_text;
use crate::local::{is_full_oid, nul_records, upstream_err, LocalGit, SpawnClass};

/// How to advance a local branch toward `target_ref_or_sha`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStrategy {
    FastForward,
    Merge,
    Rebase,
}

/// One repository update in a multi-repository rehearsal batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoUpdateSpec {
    pub repo_path: PathBuf,
    pub branch: String,
    /// Pinned commit SHA that `refs/heads/<branch>` MUST currently point to.
    pub expected_base_sha: String,
    /// Target ref (branch/tag/remote-tracking ref) or commit SHA.
    pub target_ref_or_sha: String,
    pub strategy: UpdateStrategy,
    /// Optional human-readable label (defaults to the repository folder name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl RepoUpdateSpec {
    pub fn new(
        repo_path: impl Into<PathBuf>,
        branch: impl Into<String>,
        expected_base_sha: impl Into<String>,
        target_ref_or_sha: impl Into<String>,
        strategy: UpdateStrategy,
    ) -> Self {
        Self {
            repo_path: repo_path.into(),
            branch: branch.into(),
            expected_base_sha: expected_base_sha.into(),
            target_ref_or_sha: target_ref_or_sha.into(),
            strategy,
            label: None,
        }
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    fn display_label(&self) -> String {
        if let Some(l) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return l.to_string();
        }
        self.repo_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.repo_path.display().to_string())
    }
}

/// Rehearsal outcome for a single repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepoRehearsalOutcome {
    CleanFastForward {
        target_sha: String,
        already_up_to_date: bool,
    },
    CleanMerge {
        preview_tree: String,
    },
    Conflict {
        conflicting_paths: Vec<String>,
        detail: String,
    },
    DirtyWorktree {
        dirty_paths: Vec<String>,
        detail: String,
    },
    PinMismatch {
        expected: String,
        actual: String,
    },
    Error {
        message: String,
    },
}

impl RepoRehearsalOutcome {
    pub fn is_clean(&self) -> bool {
        matches!(
            self,
            Self::CleanFastForward { .. } | Self::CleanMerge { .. }
        )
    }

    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict { .. })
    }
}

/// Complete rehearsal record for one repository in the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRehearsalEntry {
    pub label: String,
    pub repo_path: PathBuf,
    pub branch: String,
    pub strategy: UpdateStrategy,
    pub expected_base_sha: String,
    pub target_ref_or_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_target_sha: Option<String>,
    /// True iff `git rev-parse refs/heads/<branch>` after rehearsal matched
    /// `observed_base_sha` bit-for-bit.
    pub branch_unchanged_verified: bool,
    pub outcome: RepoRehearsalOutcome,
}

/// Aggregate rehearsal report across all repositories in the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiRepoRehearsalReport {
    pub entries: Vec<RepoRehearsalEntry>,
    /// True iff every repository rehearsed cleanly (`CleanFastForward` or
    /// `CleanMerge`).
    pub all_clean: bool,
    /// True iff the batch is non-empty, `all_clean` is true, every branch was
    /// verified unchanged after rehearsal, and no duplicate `(repo, branch)`
    /// targets exist in the batch.
    pub can_apply_atomically: bool,
    pub clean_count: usize,
    pub conflict_count: usize,
    pub blocked_count: usize,
    pub summary: String,
}

impl MultiRepoRehearsalReport {
    pub fn clean_entries(&self) -> impl Iterator<Item = &RepoRehearsalEntry> {
        self.entries.iter().filter(|e| e.outcome.is_clean())
    }

    pub fn conflicting_entries(&self) -> impl Iterator<Item = &RepoRehearsalEntry> {
        self.entries.iter().filter(|e| e.outcome.is_conflict())
    }

    pub fn blocked_entries(&self) -> impl Iterator<Item = &RepoRehearsalEntry> {
        self.entries.iter().filter(|e| !e.outcome.is_clean())
    }
}

/// Options governing [`apply_rehearsed_updates`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ApplyRehearsalOptions {
    /// When `false` (default), refuse to move ANY real branch unless
    /// `report.all_clean && report.can_apply_atomically` and every pinned SHA
    /// still matches at apply time. When `true`, apply only clean entries and
    /// skip conflicting/blocked repositories.
    #[serde(default)]
    pub allow_partial: bool,
}

/// Result of applying a single rehearsed repository update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppliedRepoOutcome {
    Updated {
        before_sha: String,
        after_sha: String,
    },
    AlreadyUpToDate {
        sha: String,
    },
    Skipped {
        reason: String,
    },
    Failed {
        error: String,
    },
}

/// Per-repository record in [`MultiRepoApplyReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiRepoApplyEntry {
    pub label: String,
    pub repo_path: PathBuf,
    pub branch: String,
    pub strategy: UpdateStrategy,
    pub outcome: AppliedRepoOutcome,
}

/// Aggregate result of [`apply_rehearsed_updates`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiRepoApplyReport {
    pub entries: Vec<MultiRepoApplyEntry>,
    pub applied_count: usize,
    pub already_up_to_date_count: usize,
    pub skipped_count: usize,
    pub failed_count: usize,
    pub all_succeeded: bool,
}

enum MergeTreeProbe {
    Clean { tree_oid: String },
    Conflict { paths: Vec<String>, detail: String },
    Error(String),
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.floor_char_boundary(8)]
}

fn normalize_sha(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

/// Resolve a commit ref strictly read-only (`SpawnClass::LocalRead`).
async fn resolve_commit_read(git: &LocalGit, rev: &str) -> std::result::Result<String, String> {
    if let Err(e) = LocalGit::guard_ref(rev) {
        return Err(err_text(&e));
    }
    let expr = format!("{rev}^{{commit}}");
    match git
        .run_raw_class(
            &["rev-parse", "--verify", "--quiet", &expr],
            &[],
            SpawnClass::LocalRead,
        )
        .await
    {
        Ok((true, out, _, _)) => {
            let oid = normalize_sha(&out);
            if is_full_oid(&oid) {
                Ok(oid)
            } else {
                Err(format!("rev-parse returned unexpected commit oid '{oid}'"))
            }
        }
        Ok((false, out, err, code)) => Err(err_text(&upstream_err(&err, &out, code))),
        Err(e) => Err(err_text(&e)),
    }
}

/// Read-only lookup of the worktree path (if any) that currently has `branch`
/// checked out (`refs/heads/<branch>`).
async fn worktree_for_branch_read(git: &LocalGit, branch: &str) -> Option<PathBuf> {
    let out = git
        .run_read(&["worktree", "list", "--porcelain"])
        .await
        .ok()?;
    let want = format!("branch refs/heads/{branch}");
    let mut current: Option<&str> = None;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            current = Some(p.trim());
        } else if line.trim() == want {
            return current.map(PathBuf::from);
        }
    }
    None
}

/// Check if the worktree where `branch` is checked out (if any) has dirty
/// tracked changes or an in-progress git operation. Purely read-only.
async fn check_branch_worktree_dirty(
    git: &LocalGit,
    branch: &str,
) -> Option<(Vec<String>, String)> {
    let checked_out_path = worktree_for_branch_read(git, branch).await?;
    let wt_git = LocalGit::new(&checked_out_path);
    if let Some(op) = wt_git.op_in_progress().await {
        let dirty_paths = wt_git
            .tracked_status()
            .await
            .map(|st| st.changes.into_iter().map(|c| c.path).collect())
            .unwrap_or_default();
        return Some((
            dirty_paths,
            format!(
                "git {op} operation is in progress in worktree '{}'",
                checked_out_path.display()
            ),
        ));
    }
    match wt_git.tracked_status().await {
        Ok(st) => {
            let dirty_paths: Vec<String> = st
                .changes
                .into_iter()
                .filter(|c| {
                    (c.staged || c.unstaged || c.kind == "conflicted") && c.kind != "untracked"
                })
                .map(|c| c.path)
                .collect();
            if dirty_paths.is_empty() {
                None
            } else {
                let preview = dirty_paths
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                let suffix = if dirty_paths.len() > 5 {
                    format!(" (+{} more)", dirty_paths.len() - 5)
                } else {
                    String::new()
                };
                Some((
                    dirty_paths,
                    format!(
                        "worktree '{}' on branch '{branch}' has uncommitted tracked changes: {preview}{suffix}",
                        checked_out_path.display()
                    ),
                ))
            }
        }
        Err(e) => Some((
            Vec::new(),
            format!(
                "could not inspect worktree '{}' status: {}",
                checked_out_path.display(),
                err_text(&e)
            ),
        )),
    }
}

/// Probe a 3-way merge of `ours` and `theirs` (with optional explicit
/// `merge_base`) WITHOUT touching any ref, real index, or working tree.
///
/// Uses `git merge-tree --write-tree` when supported and falls back to an
/// isolated temporary `GIT_INDEX_FILE` probe (`read-tree -m -i` + `ls-files -u`
/// + `write-tree`) when `merge-tree --write-tree` is unavailable.
async fn probe_merge_tree(
    git: &LocalGit,
    ours: &str,
    theirs: &str,
    merge_base: Option<&str>,
) -> MergeTreeProbe {
    let base_arg = merge_base.map(|b| format!("--merge-base={b}"));
    let mut args = vec![
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
    ];
    if let Some(ref b) = base_arg {
        args.push(b.as_str());
    }
    args.push(ours);
    args.push(theirs);

    let (ok, stdout, stderr, code) =
        match git.run_raw_class(&args, &[], SpawnClass::LocalRead).await {
            Ok(res) => res,
            Err(e) => return MergeTreeProbe::Error(err_text(&e)),
        };

    if ok {
        let tree_oid = nul_records(&stdout)
            .next()
            .map(normalize_sha)
            .unwrap_or_default();
        if is_full_oid(&tree_oid) {
            return MergeTreeProbe::Clean { tree_oid };
        }
        return MergeTreeProbe::Error(format!(
            "git merge-tree succeeded without a valid tree OID: '{tree_oid}'"
        ));
    }

    if code == Some(1) {
        let mut seen = BTreeSet::new();
        for name in nul_records(&stdout).skip(1) {
            if !name.is_empty() {
                seen.insert(name.to_string());
            }
        }
        let paths: Vec<String> = seen.into_iter().collect();
        let detail = if paths.is_empty() {
            let msg = stderr.trim();
            if msg.is_empty() {
                "merge conflict detected by git merge-tree".to_string()
            } else {
                format!("merge conflict: {msg}")
            }
        } else {
            format!(
                "merge conflict in {} file(s): {}",
                paths.len(),
                paths.join(", ")
            )
        };
        return MergeTreeProbe::Conflict { paths, detail };
    }

    // Exit 129 or unknown-option indicates an older git lacking `--write-tree`;
    // fall back to the isolated temporary-index probe.
    let lower_err = stderr.to_ascii_lowercase();
    if code == Some(129)
        || lower_err.contains("unknown option")
        || lower_err.contains("unrecognized")
    {
        return probe_temp_index_merge(git, ours, theirs, merge_base).await;
    }

    let why = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("git merge-tree failed");
    MergeTreeProbe::Error(why.to_string())
}

/// Fallback 3-way merge probe using a throwaway `GIT_INDEX_FILE` inside a
/// temporary directory. Never touches the repository's real index, refs, or
/// working tree.
async fn probe_temp_index_merge(
    git: &LocalGit,
    ours: &str,
    theirs: &str,
    merge_base: Option<&str>,
) -> MergeTreeProbe {
    let base = match merge_base {
        Some(b) => b.to_string(),
        None => match git
            .run_raw_class(&["merge-base", ours, theirs], &[], SpawnClass::LocalRead)
            .await
        {
            Ok((true, out, _, _)) => normalize_sha(&out),
            Ok((false, out, err, code)) => {
                return MergeTreeProbe::Error(format!(
                    "could not compute merge-base: {}",
                    err_text(&upstream_err(&err, &out, code))
                ));
            }
            Err(e) => return MergeTreeProbe::Error(err_text(&e)),
        },
    };

    let tmp_dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => return MergeTreeProbe::Error(format!("create temp index dir: {e}")),
    };
    let idx_path = tmp_dir.path().join("rehearsal.index");
    let envs = vec![(
        "GIT_INDEX_FILE".to_string(),
        idx_path.to_string_lossy().into_owned(),
    )];

    match git
        .run_raw_class(
            &["read-tree", "-m", "-i", &base, ours, theirs],
            &envs,
            SpawnClass::LocalRead,
        )
        .await
    {
        Ok((true, _, _, _)) => {}
        Ok((false, out, err, code)) => {
            return MergeTreeProbe::Error(format!(
                "read-tree probe failed: {}",
                err_text(&upstream_err(&err, &out, code))
            ));
        }
        Err(e) => return MergeTreeProbe::Error(err_text(&e)),
    }

    let unmerged_out = match git
        .run_raw_class(&["ls-files", "-u", "-z"], &envs, SpawnClass::LocalRead)
        .await
    {
        Ok((true, out, _, _)) => out,
        Ok((false, out, err, code)) => {
            return MergeTreeProbe::Error(format!(
                "ls-files probe failed: {}",
                err_text(&upstream_err(&err, &out, code))
            ));
        }
        Err(e) => return MergeTreeProbe::Error(err_text(&e)),
    };

    let mut conflicted = BTreeSet::new();
    for rec in nul_records(&unmerged_out) {
        if let Some((_, path)) = rec.split_once('\t') {
            if !path.is_empty() {
                conflicted.insert(path.to_string());
            }
        }
    }
    if !conflicted.is_empty() {
        let paths: Vec<String> = conflicted.into_iter().collect();
        let detail = format!(
            "merge conflict in {} file(s): {}",
            paths.len(),
            paths.join(", ")
        );
        return MergeTreeProbe::Conflict { paths, detail };
    }

    match git
        .run_raw_class(&["write-tree"], &envs, SpawnClass::LocalRead)
        .await
    {
        Ok((true, out, _, _)) => {
            let tree_oid = normalize_sha(&out);
            if is_full_oid(&tree_oid) {
                MergeTreeProbe::Clean { tree_oid }
            } else {
                MergeTreeProbe::Error(format!(
                    "write-tree probe returned invalid tree OID '{tree_oid}'"
                ))
            }
        }
        Ok((false, out, err, code)) => MergeTreeProbe::Error(format!(
            "write-tree probe failed: {}",
            err_text(&upstream_err(&err, &out, code))
        )),
        Err(e) => MergeTreeProbe::Error(err_text(&e)),
    }
}

/// Rehearse rebasing `before_sha`'s commits that are not in `target_sha` onto
/// `target_sha` purely in the object DB (never moving any ref or touching index
/// or worktree).
async fn probe_rebase(git: &LocalGit, before_sha: &str, target_sha: &str) -> RepoRehearsalOutcome {
    let range = format!("{target_sha}..{before_sha}");
    let list_out = match git
        .run_raw_class(
            &[
                "rev-list",
                "--reverse",
                "--topo-order",
                "--no-merges",
                &range,
            ],
            &[],
            SpawnClass::LocalRead,
        )
        .await
    {
        Ok((true, out, _, _)) => out,
        Ok((false, out, err, code)) => {
            return RepoRehearsalOutcome::Error {
                message: format!(
                    "rev-list for rebase rehearsal failed: {}",
                    err_text(&upstream_err(&err, &out, code))
                ),
            };
        }
        Err(e) => {
            return RepoRehearsalOutcome::Error {
                message: err_text(&e),
            };
        }
    };

    let commits: Vec<String> = list_out
        .lines()
        .map(normalize_sha)
        .filter(|s| !s.is_empty())
        .collect();
    if commits.is_empty() {
        return RepoRehearsalOutcome::CleanFastForward {
            target_sha: target_sha.to_string(),
            already_up_to_date: before_sha == target_sha,
        };
    }

    let mut current_base = target_sha.to_string();
    let total = commits.len();

    for (idx, commit) in commits.iter().enumerate() {
        let parent_expr = format!("{commit}^");
        let parent_sha = resolve_commit_read(git, &parent_expr).await.ok();
        let probe = probe_merge_tree(git, &current_base, commit, parent_sha.as_deref()).await;
        match probe {
            MergeTreeProbe::Clean { tree_oid } => {
                if idx + 1 == total {
                    return RepoRehearsalOutcome::CleanMerge {
                        preview_tree: tree_oid,
                    };
                }
                // Synthesize an unreachable commit object for chaining the next
                // replayed commit — never updates any ref, HEAD, or index.
                let (ok, out, err, code) = match git
                    .run_raw_class(
                        &[
                            "-c",
                            "user.name=Otto Rehearsal",
                            "-c",
                            "user.email=rehearsal@otto.local",
                            "commit-tree",
                            &tree_oid,
                            "-p",
                            &current_base,
                            "-m",
                            "otto rebase rehearsal probe",
                        ],
                        &[],
                        SpawnClass::LocalRead,
                    )
                    .await
                {
                    Ok(res) => res,
                    Err(e) => {
                        return RepoRehearsalOutcome::Error {
                            message: err_text(&e),
                        };
                    }
                };
                if !ok {
                    return RepoRehearsalOutcome::Error {
                        message: format!(
                            "commit-tree during rebase rehearsal failed: {}",
                            err_text(&upstream_err(&err, &out, code))
                        ),
                    };
                }
                current_base = normalize_sha(&out);
            }
            MergeTreeProbe::Conflict { paths, detail } => {
                return RepoRehearsalOutcome::Conflict {
                    conflicting_paths: paths,
                    detail: format!(
                        "rebase conflict replaying commit {} ({}/{}) onto {}: {detail}",
                        short_sha(commit),
                        idx + 1,
                        total,
                        short_sha(target_sha),
                    ),
                };
            }
            MergeTreeProbe::Error(message) => {
                return RepoRehearsalOutcome::Error { message };
            }
        }
    }

    RepoRehearsalOutcome::CleanFastForward {
        target_sha: target_sha.to_string(),
        already_up_to_date: false,
    }
}

async fn rehearse_one(spec: &RepoUpdateSpec) -> RepoRehearsalEntry {
    let label = spec.display_label();
    let expected = normalize_sha(&spec.expected_base_sha);
    let make_err =
        |message: String, observed: Option<String>, target: Option<String>| RepoRehearsalEntry {
            label: label.clone(),
            repo_path: spec.repo_path.clone(),
            branch: spec.branch.clone(),
            strategy: spec.strategy,
            expected_base_sha: expected.clone(),
            target_ref_or_sha: spec.target_ref_or_sha.clone(),
            observed_base_sha: observed,
            resolved_target_sha: target,
            branch_unchanged_verified: false,
            outcome: RepoRehearsalOutcome::Error { message },
        };

    if spec.branch.trim().is_empty() {
        return make_err("branch name must not be empty".into(), None, None);
    }
    if let Err(e) = LocalGit::guard_ref(&spec.branch) {
        return make_err(err_text(&e), None, None);
    }
    if let Err(e) = LocalGit::guard_ref(&spec.target_ref_or_sha) {
        return make_err(err_text(&e), None, None);
    }
    if expected.is_empty() || LocalGit::guard_ref(&expected).is_err() {
        return make_err(
            format!(
                "invalid pinned expected_base_sha '{}'",
                spec.expected_base_sha
            ),
            None,
            None,
        );
    }

    let is_dir = tokio::fs::metadata(&spec.repo_path)
        .await
        .is_ok_and(|m| m.is_dir());
    if !is_dir {
        return make_err(
            format!(
                "repository path '{}' does not exist",
                spec.repo_path.display()
            ),
            None,
            None,
        );
    }

    let git = LocalGit::new(&spec.repo_path);
    let branch_ref = format!("refs/heads/{}", spec.branch);

    let before_sha = match resolve_commit_read(&git, &branch_ref).await {
        Ok(sha) => sha,
        Err(e) => {
            return make_err(
                format!("could not resolve local branch '{}': {e}", spec.branch),
                None,
                None,
            );
        }
    };

    let mut resolved_target_sha: Option<String> = None;

    let outcome = if before_sha != expected {
        RepoRehearsalOutcome::PinMismatch {
            expected: expected.clone(),
            actual: before_sha.clone(),
        }
    } else if let Some((dirty_paths, detail)) =
        check_branch_worktree_dirty(&git, &spec.branch).await
    {
        RepoRehearsalOutcome::DirtyWorktree {
            dirty_paths,
            detail,
        }
    } else {
        match resolve_commit_read(&git, &spec.target_ref_or_sha).await {
            Err(e) => RepoRehearsalOutcome::Error {
                message: format!("could not resolve target '{}': {e}", spec.target_ref_or_sha),
            },
            Ok(target_sha) => {
                resolved_target_sha = Some(target_sha.clone());
                if before_sha == target_sha {
                    RepoRehearsalOutcome::CleanFastForward {
                        target_sha: before_sha.clone(),
                        already_up_to_date: true,
                    }
                } else {
                    let target_already_in_branch = git
                        .is_ancestor_of(&target_sha, &before_sha)
                        .await
                        .unwrap_or(false);
                    let branch_ancestor_of_target = git
                        .is_ancestor_of(&before_sha, &target_sha)
                        .await
                        .unwrap_or(false);

                    if target_already_in_branch {
                        RepoRehearsalOutcome::CleanFastForward {
                            target_sha: before_sha.clone(),
                            already_up_to_date: true,
                        }
                    } else if branch_ancestor_of_target {
                        RepoRehearsalOutcome::CleanFastForward {
                            target_sha,
                            already_up_to_date: false,
                        }
                    } else {
                        match spec.strategy {
                            UpdateStrategy::FastForward => {
                                let probe =
                                    probe_merge_tree(&git, &before_sha, &target_sha, None).await;
                                let conflicting_paths = match probe {
                                    MergeTreeProbe::Conflict { paths, .. } => paths,
                                    _ => Vec::new(),
                                };
                                RepoRehearsalOutcome::Conflict {
                                    conflicting_paths,
                                    detail: format!(
                                        "branch '{}' ({}) has diverged from '{}' ({}) — fast-forward is not possible",
                                        spec.branch,
                                        short_sha(&before_sha),
                                        spec.target_ref_or_sha,
                                        short_sha(&target_sha),
                                    ),
                                }
                            }
                            UpdateStrategy::Merge => {
                                match probe_merge_tree(&git, &before_sha, &target_sha, None).await {
                                    MergeTreeProbe::Clean { tree_oid } => {
                                        RepoRehearsalOutcome::CleanMerge {
                                            preview_tree: tree_oid,
                                        }
                                    }
                                    MergeTreeProbe::Conflict { paths, detail } => {
                                        RepoRehearsalOutcome::Conflict {
                                            conflicting_paths: paths,
                                            detail,
                                        }
                                    }
                                    MergeTreeProbe::Error(message) => {
                                        RepoRehearsalOutcome::Error { message }
                                    }
                                }
                            }
                            UpdateStrategy::Rebase => {
                                probe_rebase(&git, &before_sha, &target_sha).await
                            }
                        }
                    }
                }
            }
        }
    };

    // Invariant verification: confirm the real branch tip did NOT move during rehearsal.
    let after_sha = resolve_commit_read(&git, &branch_ref).await.ok();
    let branch_unchanged_verified = after_sha.as_deref() == Some(before_sha.as_str());
    let final_outcome = if branch_unchanged_verified {
        outcome
    } else {
        RepoRehearsalOutcome::PinMismatch {
            expected: before_sha.clone(),
            actual: after_sha.unwrap_or_else(|| "<missing>".to_string()),
        }
    };

    RepoRehearsalEntry {
        label,
        repo_path: spec.repo_path.clone(),
        branch: spec.branch.clone(),
        strategy: spec.strategy,
        expected_base_sha: expected,
        target_ref_or_sha: spec.target_ref_or_sha.clone(),
        observed_base_sha: Some(before_sha),
        resolved_target_sha,
        branch_unchanged_verified,
        outcome: final_outcome,
    }
}

/// Rehearse updates across all specified repositories against their pinned base
/// revisions without mutating any real branch, index, or working tree.
///
/// Every repository is always rehearsed so the caller can present all outcomes
/// together before deciding whether to apply.
pub async fn rehearse_multi_repo_update(specs: &[RepoUpdateSpec]) -> MultiRepoRehearsalReport {
    let mut entries = Vec::with_capacity(specs.len());
    let mut seen_targets: HashSet<(PathBuf, String)> = HashSet::new();
    let mut has_duplicate_target = false;

    for spec in specs {
        let canon = tokio::fs::canonicalize(&spec.repo_path)
            .await
            .unwrap_or_else(|_| spec.repo_path.clone());
        if !seen_targets.insert((canon, spec.branch.clone())) {
            has_duplicate_target = true;
        }
        entries.push(rehearse_one(spec).await);
    }

    let clean_count = entries.iter().filter(|e| e.outcome.is_clean()).count();
    let conflict_count = entries.iter().filter(|e| e.outcome.is_conflict()).count();
    let blocked_count = entries.len().saturating_sub(clean_count);
    let all_clean = !entries.is_empty() && blocked_count == 0;
    let all_unchanged = entries.iter().all(|e| e.branch_unchanged_verified);
    let can_apply_atomically = all_clean && all_unchanged && !has_duplicate_target;

    let summary = if entries.is_empty() {
        "No repositories specified for rehearsal.".to_string()
    } else if can_apply_atomically {
        format!(
            "All {} repository update(s) rehearsed cleanly against pinned revisions; safe to apply atomically.",
            entries.len()
        )
    } else if has_duplicate_target {
        format!(
            "Rehearsal found duplicate (repo, branch) targets across {} entries; cannot apply atomically.",
            entries.len()
        )
    } else {
        format!(
            "Rehearsal blocked before moving any branch: {clean_count}/{} clean, {conflict_count} conflicting, {blocked_count} total blocked.",
            entries.len()
        )
    };

    MultiRepoRehearsalReport {
        entries,
        all_clean,
        can_apply_atomically,
        clean_count,
        conflict_count,
        blocked_count,
        summary,
    }
}

/// Apply one verified clean entry after pre-flight pin re-verification passed.
async fn apply_verified_entry(entry: &RepoRehearsalEntry) -> AppliedRepoOutcome {
    let git = LocalGit::new(&entry.repo_path);
    let branch_ref = format!("refs/heads/{}", entry.branch);

    if let RepoRehearsalOutcome::CleanFastForward {
        target_sha,
        already_up_to_date: true,
    } = &entry.outcome
    {
        return AppliedRepoOutcome::AlreadyUpToDate {
            sha: target_sha.clone(),
        };
    }

    let Some(target_sha) = entry.resolved_target_sha.as_deref() else {
        return AppliedRepoOutcome::Failed {
            error: "missing resolved_target_sha in rehearsal entry".into(),
        };
    };

    // Keep a recovery backup tip before moving the ref.
    if let Err(e) = git
        .keep_tips(
            "multi-repo-update",
            &[(entry.branch.as_str(), entry.expected_base_sha.as_str())],
        )
        .await
    {
        return AppliedRepoOutcome::Failed {
            error: format!("failed to record recovery backup ref: {}", err_text(&e)),
        };
    }

    let checked_out_wt = worktree_for_branch_read(&git, &entry.branch).await;

    match (&entry.outcome, entry.strategy) {
        (
            RepoRehearsalOutcome::CleanFastForward {
                target_sha,
                already_up_to_date: false,
            },
            _,
        ) => {
            if let Some(wt_path) = checked_out_wt {
                let wt_git = LocalGit::new(&wt_path);
                if let Err(e) = wt_git.run(&["merge", "--ff-only", target_sha]).await {
                    return AppliedRepoOutcome::Failed {
                        error: format!("fast-forward merge failed: {}", err_text(&e)),
                    };
                }
            } else {
                // Atomic compare-and-swap on the ref against the pinned SHA.
                if let Err(e) = git
                    .run(&[
                        "update-ref",
                        &branch_ref,
                        target_sha,
                        &entry.expected_base_sha,
                    ])
                    .await
                {
                    return AppliedRepoOutcome::Failed {
                        error: format!("compare-and-swap update-ref failed: {}", err_text(&e)),
                    };
                }
            }
        }
        (RepoRehearsalOutcome::CleanMerge { preview_tree }, UpdateStrategy::Merge) => {
            if let Some(wt_path) = checked_out_wt {
                let wt_git = LocalGit::new(&wt_path);
                if let Err(e) = wt_git.run(&["merge", "--no-edit", target_sha]).await {
                    return AppliedRepoOutcome::Failed {
                        error: format!("merge failed: {}", err_text(&e)),
                    };
                }
            } else {
                let msg = format!(
                    "Merge '{}' into '{}'",
                    entry.target_ref_or_sha, entry.branch
                );
                let new_commit = match git
                    .run(&[
                        "commit-tree",
                        preview_tree,
                        "-p",
                        &entry.expected_base_sha,
                        "-p",
                        target_sha,
                        "-m",
                        &msg,
                    ])
                    .await
                {
                    Ok(out) => normalize_sha(&out),
                    Err(e) => {
                        return AppliedRepoOutcome::Failed {
                            error: format!("commit-tree failed: {}", err_text(&e)),
                        };
                    }
                };
                if let Err(e) = git
                    .run(&[
                        "update-ref",
                        &branch_ref,
                        &new_commit,
                        &entry.expected_base_sha,
                    ])
                    .await
                {
                    return AppliedRepoOutcome::Failed {
                        error: format!("compare-and-swap update-ref failed: {}", err_text(&e)),
                    };
                }
            }
        }
        (RepoRehearsalOutcome::CleanMerge { .. }, UpdateStrategy::Rebase) => {
            if let Some(wt_path) = checked_out_wt {
                let wt_git = LocalGit::new(&wt_path);
                if let Err(e) = wt_git.run(&["rebase", target_sha]).await {
                    return AppliedRepoOutcome::Failed {
                        error: format!("rebase failed: {}", err_text(&e)),
                    };
                }
            } else {
                match apply_unchecked_out_rebase(&git, &entry.expected_base_sha, target_sha).await {
                    Ok(new_tip) => {
                        if let Err(e) = git
                            .run(&[
                                "update-ref",
                                &branch_ref,
                                &new_tip,
                                &entry.expected_base_sha,
                            ])
                            .await
                        {
                            return AppliedRepoOutcome::Failed {
                                error: format!(
                                    "compare-and-swap update-ref failed: {}",
                                    err_text(&e)
                                ),
                            };
                        }
                    }
                    Err(e) => return AppliedRepoOutcome::Failed { error: e },
                }
            }
        }
        _ => {
            return AppliedRepoOutcome::Skipped {
                reason: "rehearsal outcome was not clean".into(),
            };
        }
    }

    match resolve_commit_read(&git, &branch_ref).await {
        Ok(after_sha) => AppliedRepoOutcome::Updated {
            before_sha: entry.expected_base_sha.clone(),
            after_sha,
        },
        Err(e) => AppliedRepoOutcome::Failed {
            error: format!("updated branch could not be re-read: {e}"),
        },
    }
}

/// Replay linear commits `target_sha..base_sha` onto `target_sha` using pure
/// plumbing (`merge-tree --write-tree` + `commit-tree`) without touching any
/// working tree, preserving original commit subjects/messages.
async fn apply_unchecked_out_rebase(
    git: &LocalGit,
    base_sha: &str,
    target_sha: &str,
) -> std::result::Result<String, String> {
    let range = format!("{target_sha}..{base_sha}");
    let list_out = git
        .run_read(&[
            "rev-list",
            "--reverse",
            "--topo-order",
            "--no-merges",
            &range,
        ])
        .await
        .map_err(|e| err_text(&e))?;
    let commits: Vec<String> = list_out
        .lines()
        .map(normalize_sha)
        .filter(|s| !s.is_empty())
        .collect();
    let mut current_base = target_sha.to_string();
    for commit in commits {
        let parent = resolve_commit_read(git, &format!("{commit}^")).await.ok();
        let tree_oid = match probe_merge_tree(git, &current_base, &commit, parent.as_deref()).await
        {
            MergeTreeProbe::Clean { tree_oid } => tree_oid,
            MergeTreeProbe::Conflict { detail, .. } => {
                return Err(format!(
                    "rebase conflict replaying {}: {detail}",
                    short_sha(&commit)
                ));
            }
            MergeTreeProbe::Error(e) => return Err(e),
        };
        let msg = git
            .run_read(&["show", "-s", "--format=%B", &commit])
            .await
            .unwrap_or_else(|_| format!("Replayed commit {}", short_sha(&commit)));
        let (ok, out, err, code) = git
            .run_raw_stdin(
                &["commit-tree", &tree_oid, "-p", &current_base],
                msg.as_bytes(),
            )
            .await
            .map_err(|e| err_text(&e))?;
        if !ok {
            return Err(err_text(&upstream_err(&err, &out, code)));
        }
        current_base = normalize_sha(&out);
    }
    Ok(current_base)
}

/// Apply a previously rehearsed multi-repository update batch.
///
/// Safety guarantees:
/// - Refuses to move **any** real branch unless `report.all_clean &&
///   report.can_apply_atomically`, unless `options.allow_partial` is explicitly
///   `true`.
/// - Re-verifies every eligible repository's pinned `expected_base_sha`,
///   `resolved_target_sha`, and worktree cleanliness **before** moving a single
///   ref (so a drift in repository #3 prevents repositories #1 and #2 from
///   moving under atomic mode).
pub async fn apply_rehearsed_updates(
    report: &MultiRepoRehearsalReport,
    options: ApplyRehearsalOptions,
) -> Result<MultiRepoApplyReport> {
    if report.entries.is_empty() {
        return Err(Error::Invalid(
            "cannot apply an empty multi-repository rehearsal report".into(),
        ));
    }

    if !options.allow_partial && (!report.all_clean || !report.can_apply_atomically) {
        let blockers: Vec<String> = report
            .entries
            .iter()
            .filter(|e| !e.outcome.is_clean() || !e.branch_unchanged_verified)
            .map(|e| format!("{} ({}): {:?}", e.label, e.branch, e.outcome))
            .collect();
        return Err(Error::Conflict(format!(
            "refusing to apply multi-repository update: {} — blockers: {}",
            report.summary,
            blockers.join("; ")
        )));
    }

    // Phase 1: Re-check every eligible repository's pinned SHA, target SHA, and
    // worktree cleanliness BEFORE moving any ref anywhere.
    let mut drift_errors: Vec<(usize, String)> = Vec::new();
    for (idx, entry) in report.entries.iter().enumerate() {
        if !entry.outcome.is_clean() || !entry.branch_unchanged_verified {
            continue;
        }
        let git = LocalGit::new(&entry.repo_path);
        let branch_ref = format!("refs/heads/{}", entry.branch);
        match resolve_commit_read(&git, &branch_ref).await {
            Ok(actual) if actual == entry.expected_base_sha => {}
            Ok(actual) => {
                drift_errors.push((
                    idx,
                    format!(
                        "{} ({}): pinned base SHA drifted (expected {}, actual {})",
                        entry.label,
                        entry.branch,
                        short_sha(&entry.expected_base_sha),
                        short_sha(&actual)
                    ),
                ));
                continue;
            }
            Err(e) => {
                drift_errors.push((
                    idx,
                    format!(
                        "{} ({}): could not re-verify branch SHA: {e}",
                        entry.label, entry.branch
                    ),
                ));
                continue;
            }
        }
        if let Some(expected_target) = entry.resolved_target_sha.as_deref() {
            match resolve_commit_read(&git, &entry.target_ref_or_sha).await {
                Ok(actual_target) if actual_target == expected_target => {}
                Ok(actual_target) => {
                    drift_errors.push((
                        idx,
                        format!(
                            "{} ({}): target '{}' moved since rehearsal (expected {}, actual {})",
                            entry.label,
                            entry.branch,
                            entry.target_ref_or_sha,
                            short_sha(expected_target),
                            short_sha(&actual_target)
                        ),
                    ));
                    continue;
                }
                Err(e) => {
                    drift_errors.push((
                        idx,
                        format!(
                            "{} ({}): could not re-verify target '{}': {e}",
                            entry.label, entry.branch, entry.target_ref_or_sha
                        ),
                    ));
                    continue;
                }
            }
        }
        if let Some((_, detail)) = check_branch_worktree_dirty(&git, &entry.branch).await {
            drift_errors.push((idx, format!("{} ({}): {detail}", entry.label, entry.branch)));
        }
    }

    if !drift_errors.is_empty() && !options.allow_partial {
        let reasons: Vec<&str> = drift_errors.iter().map(|(_, m)| m.as_str()).collect();
        return Err(Error::Conflict(format!(
            "refusing to apply multi-repository update because repository state changed after rehearsal (no branches were moved): {}",
            reasons.join("; ")
        )));
    }

    let drift_map: std::collections::HashMap<usize, String> = drift_errors.into_iter().collect();

    // Phase 2: Apply each verified eligible repository.
    let mut results = Vec::with_capacity(report.entries.len());
    for (idx, entry) in report.entries.iter().enumerate() {
        let outcome = if !entry.outcome.is_clean() || !entry.branch_unchanged_verified {
            AppliedRepoOutcome::Skipped {
                reason: format!("skipped non-clean rehearsal entry: {:?}", entry.outcome),
            }
        } else if let Some(drift) = drift_map.get(&idx) {
            AppliedRepoOutcome::Skipped {
                reason: drift.clone(),
            }
        } else {
            apply_verified_entry(entry).await
        };
        results.push(MultiRepoApplyEntry {
            label: entry.label.clone(),
            repo_path: entry.repo_path.clone(),
            branch: entry.branch.clone(),
            strategy: entry.strategy,
            outcome,
        });
    }

    let applied_count = results
        .iter()
        .filter(|e| matches!(e.outcome, AppliedRepoOutcome::Updated { .. }))
        .count();
    let already_up_to_date_count = results
        .iter()
        .filter(|e| matches!(e.outcome, AppliedRepoOutcome::AlreadyUpToDate { .. }))
        .count();
    let skipped_count = results
        .iter()
        .filter(|e| matches!(e.outcome, AppliedRepoOutcome::Skipped { .. }))
        .count();
    let failed_count = results
        .iter()
        .filter(|e| matches!(e.outcome, AppliedRepoOutcome::Failed { .. }))
        .count();
    let all_succeeded = failed_count == 0 && (options.allow_partial || skipped_count == 0);

    Ok(MultiRepoApplyReport {
        entries: results,
        applied_count,
        already_up_to_date_count,
        skipped_count,
        failed_count,
        all_succeeded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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

    fn init_repo(root: &Path, name: &str) -> (PathBuf, String) {
        let repo = root.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        git_cmd(&repo, &["init", "-q", "-b", "main"]);
        for (k, v) in [
            ("user.email", "otto@test.local"),
            ("user.name", "Otto Test"),
            ("commit.gpgsign", "false"),
        ] {
            git_cmd(&repo, &["config", k, v]);
        }
        std::fs::write(repo.join("shared.txt"), "line1\nline2\n").unwrap();
        std::fs::write(repo.join("readme.md"), format!("# {name}\n")).unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-qm", "base commit"]);
        let base = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        (repo, base)
    }

    #[tokio::test]
    async fn three_repos_one_conflicts_presents_all_outcomes_without_moving_any_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();

        // Repo 1: Clean fast-forward (`main` at base, `incoming` strictly ahead).
        let (repo1, r1_base) = init_repo(&root, "repo-ff");
        git_cmd(&repo1, &["checkout", "-qb", "incoming"]);
        std::fs::write(repo1.join("ff.txt"), "fast forward content\n").unwrap();
        git_cmd(&repo1, &["add", "ff.txt"]);
        git_cmd(&repo1, &["commit", "-qm", "ff commit"]);
        let r1_target = git_cmd(&repo1, &["rev-parse", "HEAD"]).trim().to_string();
        git_cmd(&repo1, &["checkout", "-q", "main"]);

        // Repo 2: Clean 3-way merge (`main` edits `a.txt`, `incoming` edits `b.txt`).
        let (repo2, _r2_init) = init_repo(&root, "repo-merge");
        git_cmd(&repo2, &["checkout", "-qb", "incoming"]);
        std::fs::write(repo2.join("b.txt"), "from incoming\n").unwrap();
        git_cmd(&repo2, &["add", "b.txt"]);
        git_cmd(&repo2, &["commit", "-qm", "incoming adds b"]);
        let r2_target = git_cmd(&repo2, &["rev-parse", "HEAD"]).trim().to_string();
        git_cmd(&repo2, &["checkout", "-q", "main"]);
        std::fs::write(repo2.join("a.txt"), "from main\n").unwrap();
        git_cmd(&repo2, &["add", "a.txt"]);
        git_cmd(&repo2, &["commit", "-qm", "main adds a"]);
        let r2_base = git_cmd(&repo2, &["rev-parse", "HEAD"]).trim().to_string();

        // Repo 3: Conflicting 3-way merge (both `main` and `incoming` edit `shared.txt`).
        let (repo3, _r3_init) = init_repo(&root, "repo-conflict");
        git_cmd(&repo3, &["checkout", "-qb", "incoming"]);
        std::fs::write(repo3.join("shared.txt"), "incoming conflict line\n").unwrap();
        git_cmd(&repo3, &["add", "shared.txt"]);
        git_cmd(&repo3, &["commit", "-qm", "incoming edits shared"]);
        let r3_target = git_cmd(&repo3, &["rev-parse", "HEAD"]).trim().to_string();
        git_cmd(&repo3, &["checkout", "-q", "main"]);
        std::fs::write(repo3.join("shared.txt"), "main conflict line\n").unwrap();
        git_cmd(&repo3, &["add", "shared.txt"]);
        git_cmd(&repo3, &["commit", "-qm", "main edits shared"]);
        let r3_base = git_cmd(&repo3, &["rev-parse", "HEAD"]).trim().to_string();

        let specs = vec![
            RepoUpdateSpec::new(
                &repo1,
                "main",
                &r1_base,
                "incoming",
                UpdateStrategy::FastForward,
            ),
            RepoUpdateSpec::new(&repo2, "main", &r2_base, "incoming", UpdateStrategy::Merge),
            RepoUpdateSpec::new(&repo3, "main", &r3_base, "incoming", UpdateStrategy::Merge),
        ];

        let report = rehearse_multi_repo_update(&specs).await;

        // Aggregate flags reflect partial failure accurately.
        assert_eq!(report.entries.len(), 3);
        assert!(!report.all_clean);
        assert!(!report.can_apply_atomically);
        assert_eq!(report.clean_count, 2);
        assert_eq!(report.conflict_count, 1);
        assert_eq!(report.blocked_count, 1);

        // Outcome 1: CleanFastForward
        assert!(report.entries[0].branch_unchanged_verified);
        assert_eq!(
            report.entries[0].outcome,
            RepoRehearsalOutcome::CleanFastForward {
                target_sha: r1_target.clone(),
                already_up_to_date: false,
            }
        );

        // Outcome 2: CleanMerge with valid preview tree OID
        assert!(report.entries[1].branch_unchanged_verified);
        match &report.entries[1].outcome {
            RepoRehearsalOutcome::CleanMerge { preview_tree } => {
                assert!(is_full_oid(preview_tree), "bad tree oid: {preview_tree}");
            }
            other => panic!("expected CleanMerge for repo2, got {other:?}"),
        }
        assert_eq!(
            report.entries[1].resolved_target_sha.as_deref(),
            Some(r2_target.as_str())
        );

        // Outcome 3: Conflict naming `shared.txt`
        assert!(report.entries[2].branch_unchanged_verified);
        match &report.entries[2].outcome {
            RepoRehearsalOutcome::Conflict {
                conflicting_paths,
                detail,
            } => {
                assert_eq!(conflicting_paths, &vec!["shared.txt".to_string()]);
                assert!(detail.contains("shared.txt"), "{detail}");
            }
            other => panic!("expected Conflict for repo3, got {other:?}"),
        }
        assert_eq!(
            report.entries[2].resolved_target_sha.as_deref(),
            Some(r3_target.as_str())
        );

        // CRITICAL: None of the three real branches moved, and all worktrees stayed clean.
        assert_eq!(
            git_cmd(&repo1, &["rev-parse", "refs/heads/main"]).trim(),
            r1_base
        );
        assert_eq!(
            git_cmd(&repo2, &["rev-parse", "refs/heads/main"]).trim(),
            r2_base
        );
        assert_eq!(
            git_cmd(&repo3, &["rev-parse", "refs/heads/main"]).trim(),
            r3_base
        );
        assert!(git_cmd(&repo1, &["status", "--porcelain"])
            .trim()
            .is_empty());
        assert!(git_cmd(&repo2, &["status", "--porcelain"])
            .trim()
            .is_empty());
        assert!(git_cmd(&repo3, &["status", "--porcelain"])
            .trim()
            .is_empty());

        // Atomic apply refuses to move ANY branch when one repo conflicts.
        let refused = apply_rehearsed_updates(&report, ApplyRehearsalOptions::default()).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        assert_eq!(
            git_cmd(&repo1, &["rev-parse", "refs/heads/main"]).trim(),
            r1_base
        );
        assert_eq!(
            git_cmd(&repo2, &["rev-parse", "refs/heads/main"]).trim(),
            r2_base
        );
        assert_eq!(
            git_cmd(&repo3, &["rev-parse", "refs/heads/main"]).trim(),
            r3_base
        );

        // Explicit partial override moves ONLY the two clean repos and skips repo3.
        let partial = apply_rehearsed_updates(
            &report,
            ApplyRehearsalOptions {
                allow_partial: true,
            },
        )
        .await
        .unwrap();
        assert!(partial.all_succeeded);
        assert_eq!(partial.applied_count, 2);
        assert_eq!(partial.skipped_count, 1);
        assert_eq!(
            git_cmd(&repo1, &["rev-parse", "refs/heads/main"]).trim(),
            r1_target
        );
        assert_ne!(
            git_cmd(&repo2, &["rev-parse", "refs/heads/main"]).trim(),
            r2_base
        );
        assert!(repo2.join("a.txt").exists() && repo2.join("b.txt").exists());
        // Repo 3 STILL untouched at its original pinned SHA!
        assert_eq!(
            git_cmd(&repo3, &["rev-parse", "refs/heads/main"]).trim(),
            r3_base
        );
    }

    #[tokio::test]
    async fn pin_mismatch_dirty_worktree_and_rebase_rehearsal_are_reported_accurately() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();

        // Repo A: Pin mismatch (wrong expected SHA).
        let (repo_a, a_base) = init_repo(&root, "repo-pin");
        let wrong_sha = "1".repeat(a_base.len());

        // Repo B: Dirty tracked worktree.
        let (repo_b, b_base) = init_repo(&root, "repo-dirty");
        std::fs::write(repo_b.join("shared.txt"), "uncommitted local edit\n").unwrap();

        // Repo C: Clean multi-commit rebase rehearsal (unchecked-out or checked-out).
        let (repo_c, _c_init) = init_repo(&root, "repo-rebase");
        git_cmd(&repo_c, &["checkout", "-qb", "upstream"]);
        std::fs::write(repo_c.join("up.txt"), "upstream work\n").unwrap();
        git_cmd(&repo_c, &["add", "up.txt"]);
        git_cmd(&repo_c, &["commit", "-qm", "upstream commit"]);
        git_cmd(&repo_c, &["checkout", "-q", "main"]);
        std::fs::write(repo_c.join("c1.txt"), "one\n").unwrap();
        git_cmd(&repo_c, &["add", "c1.txt"]);
        git_cmd(&repo_c, &["commit", "-qm", "local 1"]);
        std::fs::write(repo_c.join("c2.txt"), "two\n").unwrap();
        git_cmd(&repo_c, &["add", "c2.txt"]);
        git_cmd(&repo_c, &["commit", "-qm", "local 2"]);
        let c_base = git_cmd(&repo_c, &["rev-parse", "HEAD"]).trim().to_string();

        let report = rehearse_multi_repo_update(&[
            RepoUpdateSpec::new(&repo_a, "main", &wrong_sha, "HEAD", UpdateStrategy::Merge),
            RepoUpdateSpec::new(&repo_b, "main", &b_base, "HEAD", UpdateStrategy::Merge),
            RepoUpdateSpec::new(&repo_c, "main", &c_base, "upstream", UpdateStrategy::Rebase),
        ])
        .await;

        assert!(!report.all_clean);
        assert_eq!(
            report.entries[0].outcome,
            RepoRehearsalOutcome::PinMismatch {
                expected: wrong_sha,
                actual: a_base.clone(),
            }
        );
        match &report.entries[1].outcome {
            RepoRehearsalOutcome::DirtyWorktree { dirty_paths, .. } => {
                assert_eq!(dirty_paths, &vec!["shared.txt".to_string()]);
            }
            other => panic!("expected DirtyWorktree, got {other:?}"),
        }
        assert!(matches!(
            report.entries[2].outcome,
            RepoRehearsalOutcome::CleanMerge { .. }
        ));
        // Rebase rehearsal never moved `main` in repo_c.
        assert_eq!(
            git_cmd(&repo_c, &["rev-parse", "refs/heads/main"]).trim(),
            c_base
        );
    }

    #[tokio::test]
    async fn atomic_apply_rechecks_pins_and_refuses_if_a_repo_drifted_after_rehearsal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();

        let (repo1, r1_base) = init_repo(&root, "atomic-1");
        git_cmd(&repo1, &["checkout", "-qb", "next"]);
        std::fs::write(repo1.join("n1.txt"), "1\n").unwrap();
        git_cmd(&repo1, &["add", "n1.txt"]);
        git_cmd(&repo1, &["commit", "-qm", "next 1"]);
        git_cmd(&repo1, &["checkout", "-q", "main"]);

        let (repo2, r2_base) = init_repo(&root, "atomic-2");
        git_cmd(&repo2, &["checkout", "-qb", "next"]);
        std::fs::write(repo2.join("n2.txt"), "2\n").unwrap();
        git_cmd(&repo2, &["add", "n2.txt"]);
        git_cmd(&repo2, &["commit", "-qm", "next 2"]);
        git_cmd(&repo2, &["checkout", "-q", "main"]);

        let report = rehearse_multi_repo_update(&[
            RepoUpdateSpec::new(
                &repo1,
                "main",
                &r1_base,
                "next",
                UpdateStrategy::FastForward,
            ),
            RepoUpdateSpec::new(
                &repo2,
                "main",
                &r2_base,
                "next",
                UpdateStrategy::FastForward,
            ),
        ])
        .await;
        assert!(report.all_clean);
        assert!(report.can_apply_atomically);

        // Simulate external drift on repo2 AFTER rehearsal, BEFORE apply.
        std::fs::write(repo2.join("drift.txt"), "drifted\n").unwrap();
        git_cmd(&repo2, &["add", "drift.txt"]);
        git_cmd(&repo2, &["commit", "-qm", "external drift"]);
        let r2_drifted = git_cmd(&repo2, &["rev-parse", "HEAD"]).trim().to_string();

        // Atomic apply must detect drift on repo2 and leave repo1 UNMOVED!
        let err = apply_rehearsed_updates(&report, ApplyRehearsalOptions::default()).await;
        assert!(matches!(err, Err(Error::Conflict(_))), "{err:?}");
        assert_eq!(
            git_cmd(&repo1, &["rev-parse", "refs/heads/main"]).trim(),
            r1_base,
            "repo1 must not move when repo2 drifted after rehearsal"
        );
        assert_eq!(
            git_cmd(&repo2, &["rev-parse", "refs/heads/main"]).trim(),
            r2_drifted
        );
    }

    #[tokio::test]
    async fn temp_index_fallback_probe_detects_clean_and_conflicting_merges_without_mutation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (repo, _init) = init_repo(&root, "fallback-probe");

        // Clean branch
        git_cmd(&repo, &["checkout", "-qb", "clean-side"]);
        std::fs::write(repo.join("side.txt"), "side\n").unwrap();
        git_cmd(&repo, &["add", "side.txt"]);
        git_cmd(&repo, &["commit", "-qm", "side"]);
        let clean_sha = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        // Conflicting branch
        git_cmd(&repo, &["checkout", "-q", "main"]);
        git_cmd(&repo, &["checkout", "-qb", "conflict-side"]);
        std::fs::write(repo.join("shared.txt"), "theirs\n").unwrap();
        git_cmd(&repo, &["add", "shared.txt"]);
        git_cmd(&repo, &["commit", "-qm", "conflict side"]);
        let conflict_sha = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        git_cmd(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("shared.txt"), "ours\n").unwrap();
        git_cmd(&repo, &["add", "shared.txt"]);
        git_cmd(&repo, &["commit", "-qm", "main edit"]);
        let main_sha = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        let git = LocalGit::new(&repo);
        match probe_temp_index_merge(&git, &main_sha, &clean_sha, None).await {
            MergeTreeProbe::Clean { tree_oid } => assert!(is_full_oid(&tree_oid)),
            other => panic!(
                "expected clean temp-index probe, got {}",
                match other {
                    MergeTreeProbe::Conflict { detail, .. } => detail,
                    MergeTreeProbe::Error(e) => e,
                    MergeTreeProbe::Clean { .. } => unreachable!(),
                }
            ),
        }
        match probe_temp_index_merge(&git, &main_sha, &conflict_sha, None).await {
            MergeTreeProbe::Conflict { paths, .. } => {
                assert_eq!(paths, vec!["shared.txt".to_string()]);
            }
            MergeTreeProbe::Clean { tree_oid } => {
                panic!("expected conflict, got clean tree {tree_oid}")
            }
            MergeTreeProbe::Error(e) => panic!("unexpected error: {e}"),
        }
        assert_eq!(git_cmd(&repo, &["rev-parse", "HEAD"]).trim(), main_sha);
        assert!(git_cmd(&repo, &["status", "--porcelain"]).trim().is_empty());
    }

    #[tokio::test]
    async fn atomic_apply_succeeds_across_ff_merge_and_rebase_including_unchecked_out_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();

        // Repo 1: FastForward on unchecked-out branch `release` (HEAD stays on `main`).
        let (repo1, r1_base) = init_repo(&root, "ok-ff");
        git_cmd(&repo1, &["branch", "release", &r1_base]);
        git_cmd(&repo1, &["checkout", "-qb", "incoming"]);
        std::fs::write(repo1.join("rel.txt"), "release v2\n").unwrap();
        git_cmd(&repo1, &["add", "rel.txt"]);
        git_cmd(&repo1, &["commit", "-qm", "release v2"]);
        let r1_target = git_cmd(&repo1, &["rev-parse", "HEAD"]).trim().to_string();
        git_cmd(&repo1, &["checkout", "-q", "main"]);

        // Repo 2: Clean merge on checked-out `main`.
        let (repo2, _) = init_repo(&root, "ok-merge");
        git_cmd(&repo2, &["checkout", "-qb", "incoming"]);
        std::fs::write(repo2.join("m2.txt"), "m2\n").unwrap();
        git_cmd(&repo2, &["add", "m2.txt"]);
        git_cmd(&repo2, &["commit", "-qm", "incoming m2"]);
        git_cmd(&repo2, &["checkout", "-q", "main"]);
        std::fs::write(repo2.join("m1.txt"), "m1\n").unwrap();
        git_cmd(&repo2, &["add", "m1.txt"]);
        git_cmd(&repo2, &["commit", "-qm", "main m1"]);
        let r2_base = git_cmd(&repo2, &["rev-parse", "HEAD"]).trim().to_string();

        // Repo 3: Clean rebase on checked-out `main`.
        let (repo3, _) = init_repo(&root, "ok-rebase");
        git_cmd(&repo3, &["checkout", "-qb", "upstream"]);
        std::fs::write(repo3.join("u.txt"), "u\n").unwrap();
        git_cmd(&repo3, &["add", "u.txt"]);
        git_cmd(&repo3, &["commit", "-qm", "upstream"]);
        let r3_upstream = git_cmd(&repo3, &["rev-parse", "HEAD"]).trim().to_string();
        git_cmd(&repo3, &["checkout", "-q", "main"]);
        std::fs::write(repo3.join("l.txt"), "l\n").unwrap();
        git_cmd(&repo3, &["add", "l.txt"]);
        git_cmd(&repo3, &["commit", "-qm", "local"]);
        let r3_base = git_cmd(&repo3, &["rev-parse", "HEAD"]).trim().to_string();

        let report = rehearse_multi_repo_update(&[
            RepoUpdateSpec::new(
                &repo1,
                "release",
                &r1_base,
                "incoming",
                UpdateStrategy::FastForward,
            ),
            RepoUpdateSpec::new(&repo2, "main", &r2_base, "incoming", UpdateStrategy::Merge),
            RepoUpdateSpec::new(&repo3, "main", &r3_base, "upstream", UpdateStrategy::Rebase),
        ])
        .await;

        assert!(report.all_clean);
        assert!(report.can_apply_atomically);

        let applied = apply_rehearsed_updates(&report, ApplyRehearsalOptions::default())
            .await
            .unwrap();
        assert!(applied.all_succeeded);
        assert_eq!(applied.applied_count, 3);
        assert_eq!(applied.failed_count, 0);

        // Repo 1: `release` moved via CAS update-ref while `main` stayed untouched.
        assert_eq!(
            git_cmd(&repo1, &["rev-parse", "refs/heads/release"]).trim(),
            r1_target
        );
        assert_eq!(
            git_cmd(&repo1, &["rev-parse", "refs/heads/main"]).trim(),
            r1_base
        );
        // Repo 2: merge commit contains both files.
        assert!(repo2.join("m1.txt").exists() && repo2.join("m2.txt").exists());
        // Repo 3: rebased `main` now has `upstream` as its parent and both files.
        assert_eq!(git_cmd(&repo3, &["rev-parse", "HEAD^"]).trim(), r3_upstream);
        assert!(repo3.join("u.txt").exists() && repo3.join("l.txt").exists());
    }
}
