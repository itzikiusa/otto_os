//! Routes that move a branch tip: reset (G-163) and fast-forward (G-193);
//! and re-opening a resolved conflict (G-260).
//! A child of `http` so it shares the repo context and locks.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::{DiffResp, RepoStatusResp, ResetResp};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};

use crate::local::{nul_records, GitCmd, LocalGit};

use super::{repo_ctx, repo_lock, status_after_release, ApiResult, GitCtx};

pub(super) fn routes() -> Router<Arc<dyn GitCtx>> {
    Router::new()
        .route("/repos/{id}/reset", post(repo_reset))
        .route(
            "/repos/{id}/branch/fast-forward",
            post(repo_branch_fast_forward),
        )
        .route("/repos/{id}/conflict/restore", post(repo_conflict_restore))
        // OT-13.01: delegated worktree inspection
        .route(
            "/repos/{id}/worktrees/delegated-inspect",
            post(repo_delegated_worktree_inspect),
        )
        // OT-13.02: multi-repo rehearsal & separately confirmed apply
        .route("/git/multi-repo/rehearse", post(git_multi_repo_rehearse))
        .route("/git/multi-repo/apply", post(git_multi_repo_apply))
        // OT-13.03: interrupted branch-operation recovery inventory / plan / restore
        .route(
            "/repos/{id}/recovery/interrupted",
            get(repo_recovery_interrupted),
        )
        .route("/repos/{id}/recovery/plan", post(repo_recovery_plan))
        .route("/repos/{id}/recovery/restore", post(repo_recovery_restore))
        // OT-13.04: squash-merge landed branch detection
        .route(
            "/repos/{id}/branches/squash-matches",
            get(repo_branch_squash_matches),
        )
        // OT-13.05: file rename / folder-move trace
        .route(
            "/repos/{id}/file-history/renames",
            get(repo_file_history_renames),
        )
        // OT-13.06: cherry-pick-aware branch comparison
        .route(
            "/repos/{id}/compare/cherry-aware",
            get(repo_compare_cherry_aware),
        )
        // OT-13.07 & OT-13.08: submodule pointer preview & checkout preflight
        .route(
            "/repos/{id}/submodules/pointer-preview",
            get(repo_submodule_pointer_preview),
        )
        .route(
            "/repos/{id}/submodules/checkout-preflight",
            get(repo_submodule_checkout_preflight),
        )
        // OT-13.09: worktree build-output disk usage
        .route(
            "/repos/{id}/worktrees/disk-usage",
            get(repo_worktree_disk_usage),
        )
        // OT-13.16: staged-only patch export
        .route("/repos/{id}/staged-patch", get(repo_staged_patch))
        // OT-13.18: conflict common ancestor explanation
        .route(
            "/repos/{id}/conflicts/ancestor",
            get(repo_conflict_ancestor),
        )
        // OT-13.20 & OT-13.21: stash removed-paths + dual base/current comparison
        .route(
            "/repos/{id}/stashes/{sha}/analysis",
            get(repo_stash_analysis),
        )
        // OT-13.22: bisect live-range skip-intersected estimate
        .route("/repos/{id}/bisect/insights", get(repo_bisect_insights))
        // OT-13.24: effective commit author/committer/signing identity
        .route("/repos/{id}/commit-identity", get(repo_commit_identity))
        // OT-13.25: read-only reflog reachability closure
        .route(
            "/repos/{id}/reflog/reachability",
            get(repo_reflog_reachability),
        )
        // OT-13.27: live remote target ref check without mutating local refs
        .route("/repos/{id}/remote-ref", get(repo_remote_ref))
}

#[derive(Deserialize)]
pub(super) struct ResetReq {
    sha: String,
    /// "soft" | "mixed" | "hard".
    mode: String,
    expected_head: Option<String>,
    /// A recovery stash to re-apply after the reset (Undo of a hard reset).
    restore: Option<String>,
    /// Refuse (409) when HEAD is already on a remote (G-139 "Undo last
    /// commit": moving a published commit away rewrites shared history).
    #[serde(default)]
    unpublished_only: bool,
}

/// Reset the current branch to a commit (G-163); a hard reset first saves
/// the uncommitted changes as a recovery stash.
pub(super) async fn repo_reset(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ResetReq>,
) -> ApiResult<Json<ResetResp>> {
    let lock = repo_lock(&id);
    let g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if req.unpublished_only {
        if let Some(remote) = git.head_remote_refs().await?.first() {
            return Err(otto_core::Error::Conflict(format!(
                "This commit is already on {remote}: undoing it would rewrite published history"
            ))
            .into());
        }
    }
    let (old_head, backup) = git
        .reset_to(
            req.sha.trim(),
            &req.mode,
            req.expected_head.as_deref(),
            req.restore.as_deref(),
        )
        .await?;
    drop(g);
    Ok(Json(ResetResp {
        status: git.status().await?,
        old_head,
        backup,
    }))
}

#[derive(Deserialize)]
pub(super) struct FastForwardReq {
    name: String,
}

/// Fast-forward a branch that is not checked out to its upstream (G-193).
pub(super) async fn repo_branch_fast_forward(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<FastForwardReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.fast_forward_branch(req.name.trim()).await?;
    status_after_release(&id, &git, _g).await
}

#[derive(Deserialize)]
pub(super) struct RestoreConflictReq {
    path: String,
}

/// Re-open a file resolved during the current operation (G-260): `git
/// checkout -m -- <path>` rebuilds its conflict from the index's
/// resolve-undo record. It overwrites the working file; the UI confirms.
/// Only while a merge/rebase/cherry-pick/revert is underway, and only for
/// a path that operation left unmerged or resolved, matched LITERALLY: a
/// glob or folder pathspec reverted every unstaged edit it matched.
pub(super) async fn repo_conflict_restore(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RestoreConflictReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let path = req.path.trim();
    if path.is_empty() {
        return Err(otto_core::Error::Invalid("path must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if git.op_in_progress().await.is_none() {
        return Err(
            Error::Conflict("no merge, rebase or cherry-pick is in progress".into()).into(),
        );
    }
    let listed = git
        .exec_text(&GitCmd::read(&[
            "ls-files",
            "-z",
            "--unmerged",
            "--resolve-undo",
        ]))
        .await?;
    if !nul_records(&listed).any(|r| r.split_once('\t').map(|(_, p)| p) == Some(path)) {
        return Err(Error::Invalid(format!(
            "'{path}' is not a conflicted or resolved file of the operation in progress"
        ))
        .into());
    }
    git.confined_worktree_file(path, false).await?;
    git.exec_locked(&GitCmd::write(&["checkout", "-m"]).paths([path]))
        .await?;
    status_after_release(&id, &git, g).await
}

// ---------------------------------------------------------------------------
// OT-13 production routes: delegated worktree inspection, multi-repo
// rehearsal/apply, interrupted branch recovery, and read-only git insights.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct DelegatedInspectReq {
    meta: crate::worktree_ready::DelegatedWorktreeMeta,
    #[serde(default)]
    max_diff_bytes: Option<usize>,
}

async fn repo_delegated_worktree_inspect(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<DelegatedInspectReq>,
) -> ApiResult<Json<crate::worktree_ready::DelegatedWorktreeInspection>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    // Verify the requested worktree belongs to this repository's worktree list.
    let known = git.worktree_list_light().await.unwrap_or_default();
    let req_canon = std::fs::canonicalize(&req.meta.worktree_path).ok();
    let allowed = req_canon.as_ref().is_some_and(|want| {
        known
            .iter()
            .any(|w| std::fs::canonicalize(&w.path).ok().as_ref() == Some(want))
    });
    if !allowed {
        return Err(Error::Forbidden(
            "delegated worktree path does not belong to this repository".into(),
        )
        .into());
    }
    let cap = req
        .max_diff_bytes
        .unwrap_or(crate::worktree_ready::DEFAULT_INSPECT_DIFF_CAP)
        .min(512 * 1024);
    let out = crate::worktree_ready::inspect_delegated_worktree(&req.meta, cap).await?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct MultiRepoItemReq {
    repo_id: Id,
    branch: String,
    expected_base_sha: String,
    target_ref_or_sha: String,
    strategy: crate::multi_repo_rehearsal::UpdateStrategy,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Deserialize)]
struct MultiRepoRehearseReq {
    items: Vec<MultiRepoItemReq>,
}

async fn git_multi_repo_rehearse(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<MultiRepoRehearseReq>,
) -> ApiResult<Json<crate::multi_repo_rehearsal::MultiRepoRehearsalReport>> {
    if req.items.is_empty() {
        return Err(Error::Invalid("at least one repository item is required".into()).into());
    }
    if req.items.len() > 64 {
        return Err(Error::Invalid("at most 64 repositories per batch".into()).into());
    }
    let mut specs = Vec::with_capacity(req.items.len());
    for item in req.items {
        let (repo, git) = repo_ctx(&s, &user, &item.repo_id, WorkspaceRole::Editor).await?;
        let mut spec = crate::multi_repo_rehearsal::RepoUpdateSpec::new(
            git.path().to_path_buf(),
            item.branch,
            item.expected_base_sha,
            item.target_ref_or_sha,
            item.strategy,
        );
        spec.label = item.label.or(Some(repo.name));
        specs.push(spec);
    }
    let report = crate::multi_repo_rehearsal::rehearse_multi_repo_update(&specs).await;
    Ok(Json(report))
}

#[derive(Deserialize)]
struct MultiRepoApplyReq {
    repo_ids: Vec<Id>,
    report: crate::multi_repo_rehearsal::MultiRepoRehearsalReport,
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    allow_partial: bool,
}

async fn git_multi_repo_apply(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<MultiRepoApplyReq>,
) -> ApiResult<Json<crate::multi_repo_rehearsal::MultiRepoApplyReport>> {
    if !req.confirmed {
        return Err(Error::Invalid(
            "explicit confirmation is required before applying rehearsed updates".into(),
        )
        .into());
    }
    if req.repo_ids.len() != req.report.entries.len() {
        return Err(Error::Invalid(
            "repo_ids must match the rehearsed report entries one-for-one".into(),
        )
        .into());
    }
    // Authorize every target repository as Editor and confirm its canonical path matches the report.
    for (repo_id, entry) in req.repo_ids.iter().zip(req.report.entries.iter()) {
        let (_, git) = repo_ctx(&s, &user, repo_id, WorkspaceRole::Editor).await?;
        let expected_path =
            std::fs::canonicalize(git.path()).unwrap_or_else(|_| git.path().to_path_buf());
        let entry_path =
            std::fs::canonicalize(&entry.repo_path).unwrap_or_else(|_| entry.repo_path.clone());
        if expected_path != entry_path {
            return Err(Error::Forbidden(
                "rehearsal report repository path does not match authorized repository".into(),
            )
            .into());
        }
    }
    let applied = crate::multi_repo_rehearsal::apply_rehearsed_updates(
        &req.report,
        crate::multi_repo_rehearsal::ApplyRehearsalOptions {
            allow_partial: req.allow_partial,
        },
    )
    .await?;
    Ok(Json(applied))
}

async fn repo_recovery_interrupted(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<crate::branch_recovery::InterruptedOperationInventory>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let inv = crate::branch_recovery::inspect_interrupted_operation(git.path()).await?;
    Ok(Json(inv))
}

async fn repo_recovery_plan(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(opts): Json<crate::branch_recovery::RecoveryRestoreOptions>,
) -> ApiResult<Json<crate::branch_recovery::RecoveryPlan>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let plan = crate::branch_recovery::plan_recovery_restoration(git.path(), &opts).await?;
    Ok(Json(plan))
}

async fn repo_recovery_restore(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(opts): Json<crate::branch_recovery::RecoveryRestoreOptions>,
) -> ApiResult<Json<crate::branch_recovery::RecoveryRestoreResult>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let result = crate::branch_recovery::restore_interrupted_operation(git.path(), &opts).await?;
    let _ = crate::status_cache::seed_after_write(&id, &git).await;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct SquashMatchesQuery {
    #[serde(default)]
    base: Option<String>,
    /// Optional comma-separated list of branch names to check (OT-13.04).
    #[serde(default)]
    branches: Option<String>,
    /// Optional pagination offset into `refs/heads`.
    #[serde(default)]
    offset: Option<usize>,
    /// Optional pagination limit; when omitted, checks all requested/local branches.
    #[serde(default)]
    limit: Option<usize>,
}

async fn collect_squash_matches_for_branches(
    git: &LocalGit,
    base: &str,
    requested_branches: Option<&[String]>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> BTreeMap<String, crate::git_insights::SquashLandedExplanation> {
    let mut candidates: Vec<String> = if let Some(req) = requested_branches {
        let mut seen = HashSet::new();
        req.iter()
            .map(|b| b.trim())
            .filter(|b| !b.is_empty() && *b != base && seen.insert((*b).to_string()))
            .map(ToOwned::to_owned)
            .collect()
    } else {
        let branches_raw = git
            .run_read(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
            .await
            .unwrap_or_default();
        branches_raw
            .lines()
            .map(str::trim)
            .filter(|b| !b.is_empty() && *b != base)
            .map(ToOwned::to_owned)
            .collect()
    };

    let skip = offset.unwrap_or(0);
    if skip >= candidates.len() {
        return BTreeMap::new();
    }
    candidates.drain(0..skip);
    if let Some(lim) = limit {
        candidates.truncate(lim);
    }

    let mut out = BTreeMap::new();
    for branch in candidates {
        if let Ok(exp) = crate::git_insights::explain_squash_landed_branch(git, &branch, base).await
        {
            if exp.landed {
                out.insert(branch, exp);
            }
        }
    }
    out
}

async fn repo_branch_squash_matches(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SquashMatchesQuery>,
) -> ApiResult<Json<BTreeMap<String, crate::git_insights::SquashLandedExplanation>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let base = match q.base.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => b.to_string(),
        None => git
            .default_branch()
            .await
            .unwrap_or_else(|| "main".to_string()),
    };
    let requested: Option<Vec<String>> = q.branches.as_deref().map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    });
    let out = collect_squash_matches_for_branches(
        &git,
        &base,
        requested.as_deref().filter(|v| !v.is_empty()),
        q.offset,
        q.limit,
    )
    .await;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct FileRenamesQuery {
    path: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    skip: Option<usize>,
}

async fn repo_file_history_renames(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<FileRenamesQuery>,
) -> ApiResult<Json<crate::git_insights::FileRenameTrace>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let trace = crate::git_insights::trace_file_renames_page(
        &git,
        q.path.trim(),
        q.limit.unwrap_or(200),
        q.skip.unwrap_or(0),
    )
    .await?;
    Ok(Json(trace))
}

#[derive(Deserialize)]
struct CherryCompareQuery {
    base: String,
    head: String,
    #[serde(default = "default_true")]
    exclude_cherry_picks: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize)]
struct CherryCompareResp {
    comparison: crate::git_insights::CherryAwareBranchComparison,
    diff: DiffResp,
    unique_head_paths: Vec<String>,
}

/// Compute a cherry-pick-aware diff for `head` against `base` without reversing
/// unrelated `base`-side edits on shared files (OT-13.06).
///
/// - For paths touched ONLY by unique head commits (not by any excluded
///   cherry-pick), uses the 3-dot diff `merge-base(base, head)..head` restricted
///   to those paths, so unrelated edits on `base` are never reversed.
/// - For paths touched by BOTH an excluded cherry-pick AND one or more unique
///   head commits, derives the diff strictly from the unique head commits
///   (directly for a single unique commit, or via a temporary `GIT_INDEX_FILE`
///   rooted at `merge_base` for multiple unique commits), never falling back to
///   2-dot `base..head`.
async fn compute_cherry_aware_comparison(
    git: &LocalGit,
    base: &str,
    head: &str,
    exclude_cherry_picks: bool,
) -> otto_core::Result<CherryCompareResp> {
    let comparison =
        crate::git_insights::compare_branches_excluding_cherry_picks(git, base, head).await?;

    // Map each path to the unique head commits (oldest-first) that touched it.
    let mut unique_commits_by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for commit in comparison.unique_to_head.iter().rev() {
        if let Ok(names) = git
            .run_read(&[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "--root",
                "-r",
                &commit.sha,
            ])
            .await
        {
            for p in names.lines().map(str::trim).filter(|l| !l.is_empty()) {
                unique_commits_by_path
                    .entry(p.to_string())
                    .or_default()
                    .push(commit.sha.clone());
            }
        }
    }
    let unique_head_paths: Vec<String> = unique_commits_by_path.keys().cloned().collect();

    // Collect paths touched by excluded cherry-picked commits so we know which
    // shared paths need per-commit isolation rather than plain 3-dot path diff.
    let mut excluded_paths: HashSet<String> = HashSet::new();
    for commit in &comparison.excluded_cherry_picks {
        if let Ok(names) = git
            .run_read(&[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "--root",
                "-r",
                &commit.sha,
            ])
            .await
        {
            for p in names.lines().map(str::trim).filter(|l| !l.is_empty()) {
                excluded_paths.insert(p.to_string());
            }
        }
    }

    let diff = if exclude_cherry_picks && !comparison.excluded_cherry_picks.is_empty() {
        if unique_head_paths.is_empty() {
            crate::parse::parse_diff("")
        } else {
            let merge_base = git
                .run_read(&["merge-base", base, head])
                .await
                .map(|s| s.trim().to_string())
                .unwrap_or_default();

            let mut clean_3dot_paths: Vec<&str> = Vec::new();
            let mut shared_cherry_paths: Vec<(&str, &[String])> = Vec::new();
            for (path, commits_for_path) in &unique_commits_by_path {
                if excluded_paths.contains(path) {
                    shared_cherry_paths.push((path.as_str(), commits_for_path.as_slice()));
                } else {
                    clean_3dot_paths.push(path.as_str());
                }
            }

            let mut combined_raw = String::new();
            if !clean_3dot_paths.is_empty() {
                let range = format!("{base}...{head}");
                let mut args: Vec<&str> = vec!["diff", "--no-ext-diff", "-M", &range, "--"];
                args.extend(clean_3dot_paths.iter().copied());
                let raw = git.run_read(&args).await.unwrap_or_default();
                combined_raw.push_str(&raw);
            }

            for (path, commits_for_path) in shared_cherry_paths {
                let mut path_diff: Option<String> = None;
                if commits_for_path.len() == 1 {
                    let sha = &commits_for_path[0];
                    if let Ok(raw) = git
                        .run_read(&[
                            "diff-tree",
                            "-p",
                            "--no-commit-id",
                            "--no-ext-diff",
                            "--root",
                            sha,
                            "--",
                            path,
                        ])
                        .await
                    {
                        if !raw.trim().is_empty() {
                            path_diff = Some(raw);
                        }
                    }
                } else if !merge_base.is_empty() {
                    if let Ok(tmp) = tempfile::Builder::new()
                        .prefix("otto-cherry-idx-")
                        .tempfile()
                    {
                        let idx_path = tmp.path().to_string_lossy().into_owned();
                        // Remove the empty placeholder file so git initializes a fresh index.
                        let _ = std::fs::remove_file(tmp.path());
                        let env = vec![("GIT_INDEX_FILE".to_string(), idx_path.clone())];
                        let read_ok = git
                            .run_raw_class(
                                &["read-tree", &merge_base],
                                &env,
                                crate::local::SpawnClass::LocalRead,
                            )
                            .await
                            .is_ok_and(|(ok, _, _, _)| ok);
                        if read_ok {
                            let mut all_applied = true;
                            for sha in commits_for_path {
                                let patch = git
                                    .run_read(&[
                                        "diff-tree",
                                        "-p",
                                        "--no-commit-id",
                                        "--no-ext-diff",
                                        "--root",
                                        sha,
                                        "--",
                                        path,
                                    ])
                                    .await
                                    .unwrap_or_default();
                                if patch.trim().is_empty() {
                                    continue;
                                }
                                let applied = git
                                    .run_raw_stdin_env(
                                        &["apply", "--cached", "--3way"],
                                        &env,
                                        patch.as_bytes(),
                                        crate::local::SpawnClass::LocalRead,
                                    )
                                    .await
                                    .is_ok_and(|(ok, _, _, _)| ok);
                                if !applied {
                                    all_applied = false;
                                    break;
                                }
                            }
                            if all_applied {
                                if let Ok((true, raw, _, _)) = git
                                    .run_raw_class(
                                        &[
                                            "diff",
                                            "--cached",
                                            "--no-ext-diff",
                                            "-M",
                                            &merge_base,
                                            "--",
                                            path,
                                        ],
                                        &env,
                                        crate::local::SpawnClass::LocalRead,
                                    )
                                    .await
                                {
                                    if !raw.trim().is_empty() {
                                        path_diff = Some(raw);
                                    }
                                }
                            }
                        }
                        let _ = std::fs::remove_file(&idx_path);
                    }
                }

                // Fallback: 3-dot `base...head -- path` (never 2-dot `base..head`
                // which would reverse unrelated base-side edits).
                let final_patch = match path_diff {
                    Some(p) => p,
                    None => {
                        let range = format!("{base}...{head}");
                        git.run_read(&["diff", "--no-ext-diff", "-M", &range, "--", path])
                            .await
                            .unwrap_or_default()
                    }
                };
                if !final_patch.is_empty() {
                    if !combined_raw.is_empty() && !combined_raw.ends_with('\n') {
                        combined_raw.push('\n');
                    }
                    combined_raw.push_str(&final_patch);
                }
            }

            crate::parse::parse_diff(&combined_raw)
        }
    } else {
        let range = format!("{base}...{head}");
        let raw = git
            .run_read(&["diff", "--no-ext-diff", "-M", &range])
            .await
            .unwrap_or_default();
        crate::parse::parse_diff(&raw)
    };

    Ok(CherryCompareResp {
        comparison,
        diff,
        unique_head_paths,
    })
}

async fn repo_compare_cherry_aware(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<CherryCompareQuery>,
) -> ApiResult<Json<CherryCompareResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let resp =
        compute_cherry_aware_comparison(&git, q.base.trim(), q.head.trim(), q.exclude_cherry_picks)
            .await?;
    Ok(Json(resp))
}

#[derive(Deserialize)]
struct SubmodulePointerQuery {
    #[serde(default)]
    staged: Option<bool>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    head: Option<String>,
}

async fn repo_submodule_pointer_preview(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SubmodulePointerQuery>,
) -> ApiResult<Json<Vec<crate::git_insights::SubmodulePointerPreview>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let rev_range = match (q.base.as_deref(), q.head.as_deref()) {
        (Some(a), Some(b)) if !a.trim().is_empty() && !b.trim().is_empty() => {
            Some((a.trim(), b.trim()))
        }
        _ => None,
    };
    if let Some(staged) = q.staged {
        let out =
            crate::git_insights::preview_submodule_pointer_changes(&git, staged, rev_range).await?;
        return Ok(Json(out));
    }
    // When `staged` is omitted and no explicit rev_range is set, combine both
    // staged and unstaged submodule pointer changes so callers see everything.
    let mut combined =
        crate::git_insights::preview_submodule_pointer_changes(&git, false, rev_range).await?;
    if rev_range.is_none() {
        let staged =
            crate::git_insights::preview_submodule_pointer_changes(&git, true, None).await?;
        for item in staged {
            if !combined
                .iter()
                .any(|c| c.path == item.path && c.staged == item.staged)
            {
                combined.push(item);
            }
        }
    }
    Ok(Json(combined))
}

#[derive(Deserialize)]
struct SubmoduleCheckoutPreflightQuery {
    target: String,
}

async fn repo_submodule_checkout_preflight(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SubmoduleCheckoutPreflightQuery>,
) -> ApiResult<Json<crate::git_insights::DirtySubmoduleCheckoutReport>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let target = q.target.trim();
    let report = crate::git_insights::check_dirty_submodules_before_checkout(
        &git,
        if target.is_empty() { "HEAD" } else { target },
    )
    .await?;
    Ok(Json(report))
}

async fn repo_worktree_disk_usage(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<crate::git_insights::WorktreeBuildDiskUsage>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let usage = crate::git_insights::measure_worktree_build_disk_usage(&git, &[]).await?;
    Ok(Json(usage))
}

async fn repo_staged_patch(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<crate::git_insights::StagedPatchExport>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let exported = crate::git_insights::export_staged_only_patch(&git).await?;
    Ok(Json(exported))
}

#[derive(Deserialize)]
struct ConflictAncestorQuery {
    path: String,
}

async fn repo_conflict_ancestor(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ConflictAncestorQuery>,
) -> ApiResult<Json<crate::git_recovery_insights::ConflictAncestorExplanation>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let info =
        crate::git_recovery_insights::explain_conflict_common_ancestor(&git, q.path.trim()).await?;
    Ok(Json(info))
}

#[derive(Serialize)]
struct StashAnalysisResp {
    removed: Option<crate::git_recovery_insights::StashRemovedPathsEntry>,
    dual: crate::git_recovery_insights::StashDualComparison,
    base_patch: String,
    current_patch: String,
    truncated: bool,
}

async fn repo_stash_analysis(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, sha)): Path<(Id, String)>,
) -> ApiResult<Json<StashAnalysisResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let sha = sha.trim();
    LocalGit::guard_ref(sha)?;
    let full_sha = git.rev_parse(sha).await?;
    let all_removed = crate::git_recovery_insights::inspect_stash_removed_paths(&git).await?;
    let removed = all_removed
        .into_iter()
        .find(|e| e.stash_sha == full_sha || e.stash_ref == sha);
    let dual =
        crate::git_recovery_insights::compare_stash_against_base_and_current(&git, &full_sha)
            .await?;

    const MAX_PATCH_BYTES: usize = 512 * 1024;
    let raw_base = git
        .run_read(&["diff", "--no-ext-diff", &dual.original_base_sha, &full_sha])
        .await
        .unwrap_or_default();
    let raw_current = git
        .run_read(&["diff", "--no-ext-diff", &dual.current_head_sha, &full_sha])
        .await
        .unwrap_or_default();

    let (base_patch, trunc_b) = cap_utf8(&raw_base, MAX_PATCH_BYTES);
    let (current_patch, trunc_c) = cap_utf8(&raw_current, MAX_PATCH_BYTES);

    Ok(Json(StashAnalysisResp {
        removed,
        dual,
        base_patch: base_patch.to_string(),
        current_patch: current_patch.to_string(),
        truncated: trunc_b || trunc_c,
    }))
}

fn cap_utf8(s: &str, max: usize) -> (&str, bool) {
    if s.len() <= max {
        return (s, false);
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

#[derive(Serialize)]
struct BisectInsightsResp {
    active: bool,
    live_candidates: usize,
    active_skipped_shas: Vec<String>,
    total_skipped_refs: usize,
    estimate: crate::git_recovery_insights::BisectSkipEstimate,
}

async fn repo_bisect_insights(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<BisectInsightsResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let bad = git
        .run_read(&["rev-parse", "--verify", "--quiet", "refs/bisect/bad"])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let Some(bad_sha) = bad else {
        return Ok(Json(BisectInsightsResp {
            active: false,
            live_candidates: 0,
            active_skipped_shas: Vec::new(),
            total_skipped_refs: 0,
            estimate: crate::git_recovery_insights::estimate_bisect_rounds_after_skips(0, 0),
        }));
    };

    let good_refs_raw = git
        .run_read(&[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/bisect/good-*",
        ])
        .await
        .unwrap_or_default();
    let good_shas: Vec<String> = good_refs_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    let skip_refs_raw = git
        .run_read(&[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/bisect/skip-*",
        ])
        .await
        .unwrap_or_default();
    let skip_shas: HashSet<String> = skip_refs_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    let mut rev_args: Vec<String> = vec!["rev-list".into(), bad_sha];
    if !good_shas.is_empty() {
        rev_args.push("--not".into());
        rev_args.extend(good_shas);
    }
    let arg_refs: Vec<&str> = rev_args.iter().map(String::as_str).collect();
    let live_raw = git.run_read(&arg_refs).await.unwrap_or_default();
    let live_set: Vec<String> = live_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    let active_skipped_shas: Vec<String> = live_set
        .iter()
        .filter(|sha| skip_shas.contains(*sha))
        .cloned()
        .collect();
    let live_candidates = live_set.len();
    let estimate = crate::git_recovery_insights::estimate_bisect_rounds_after_skips(
        live_candidates,
        active_skipped_shas.len(),
    );

    Ok(Json(BisectInsightsResp {
        active: true,
        live_candidates,
        active_skipped_shas,
        total_skipped_refs: skip_shas.len(),
        estimate,
    }))
}

#[derive(Deserialize)]
struct CommitIdentityQuery {
    #[serde(default)]
    amend: bool,
}

async fn repo_commit_identity(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<CommitIdentityQuery>,
) -> ApiResult<Json<crate::git_recovery_insights::EffectiveCommitIdentity>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let ident =
        crate::git_recovery_insights::inspect_effective_commit_identity_for_context(&git, q.amend)
            .await?;
    Ok(Json(ident))
}

#[derive(Deserialize)]
struct ReflogReachabilityQuery {
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Serialize)]
struct ReflogReachabilityResp {
    reachable_shas: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unknown_shas: Vec<String>,
    complete: bool,
    scan: crate::git_recovery_insights::ReadOnlyReflogScan,
}

async fn collect_reflog_reachability(
    git: &LocalGit,
    limit: usize,
    fast_limit: usize,
) -> otto_core::Result<ReflogReachabilityResp> {
    let scan = crate::git_recovery_insights::find_unreachable_reflog_work_with_fast_limit(
        git, limit, fast_limit,
    )
    .await?;

    // Every reachable reflog entry in the requested page is verified directly
    // (including ancestors older than `fast_limit` commits), so the UI never
    // misclassifies a deep reachable reflog commit as unreachable (OT-13.25).
    let mut reachable_set: HashSet<String> = HashSet::new();
    for entry in &scan.entries {
        if entry.reachable_from_any_branch {
            reachable_set.insert(entry.sha.clone());
        }
    }
    let fast_arg = format!("--max-count={}", fast_limit.max(1));
    if let Ok(closure_raw) = git
        .run_read(&[
            "rev-list",
            &fast_arg,
            "--branches",
            "--tags",
            "--remotes",
            "HEAD",
        ])
        .await
    {
        for sha in closure_raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
            reachable_set.insert(sha.to_string());
        }
    }

    let mut reachable_shas: Vec<String> = reachable_set.into_iter().collect();
    reachable_shas.sort();
    let unknown_shas = scan.unknown_shas.clone();
    let complete = scan.reachability_complete;
    Ok(ReflogReachabilityResp {
        reachable_shas,
        unknown_shas,
        complete,
        scan,
    })
}

async fn repo_reflog_reachability(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ReflogReachabilityQuery>,
) -> ApiResult<Json<ReflogReachabilityResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let resp = collect_reflog_reachability(&git, q.limit.unwrap_or(200), 5000).await?;
    Ok(Json(resp))
}

#[derive(Deserialize)]
struct RemoteRefQuery {
    branch: String,
    #[serde(default)]
    remote: Option<String>,
}

#[derive(Serialize)]
struct RemoteRefResp {
    remote: String,
    branch: String,
    sha: Option<String>,
    source: &'static str,
}

async fn repo_remote_ref(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<RemoteRefQuery>,
) -> ApiResult<Json<RemoteRefResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let branch = q.branch.trim();
    LocalGit::guard_ref(branch)?;
    let remote = q
        .remote
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or("origin");
    LocalGit::guard_ref(remote)?;
    let ref_spec = format!("refs/heads/{branch}");
    // Read-only `git ls-remote`: queries the remote directly without modifying local refs.
    // Distinguish a verified empty remote / absent branch (`remote_absent`) from an
    // unreachable remote (`unavailable`, OT-13.11).
    let (sha, source) = match git
        .run_read(&["ls-remote", "--heads", remote, &ref_spec])
        .await
    {
        Ok(out) => {
            let found = out
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().next())
                .map(str::trim)
                .filter(|s| s.len() >= 7)
                .map(ToOwned::to_owned);
            if found.is_some() {
                (found, "forge")
            } else {
                (None, "remote_absent")
            }
        }
        Err(_) => (None, "unavailable"),
    };
    Ok(Json(RemoteRefResp {
        remote: remote.to_string(),
        branch: branch.to_string(),
        source,
        sha,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path as FsPath;

    fn run_git(dir: &FsPath, args: &[&str]) -> String {
        let out = otto_git_cmd::test_git()
            .current_dir(dir)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        run_git(&dir, &["init", "-q", "-b", "main"]);
        for (k, v) in [
            ("user.email", "otto@test.local"),
            ("user.name", "Otto Test"),
            ("commit.gpgsign", "false"),
        ] {
            run_git(&dir, &["config", k, v]);
        }
        let lines: String = (1..=35).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("shared.txt"), lines).unwrap();
        run_git(&dir, &["add", "shared.txt"]);
        run_git(&dir, &["commit", "-qm", "initial"]);
        (tmp, dir)
    }

    #[tokio::test]
    async fn ot_13_04_squash_matches_checks_branches_sorted_after_50_local_branches() {
        let (_tmp, dir) = init_repo();
        let git = LocalGit::new(&dir);

        // Create 55 local branches sorted alphabetically BEFORE `z-squash-topic`.
        for i in 0..55 {
            run_git(&dir, &["branch", &format!("a-{i:02}")]);
        }

        // Create `z-squash-topic`, commit a change, and squash-merge it onto `main`.
        run_git(&dir, &["checkout", "-qb", "z-squash-topic"]);
        std::fs::write(dir.join("topic.txt"), "squash landed feature\n").unwrap();
        run_git(&dir, &["add", "topic.txt"]);
        run_git(&dir, &["commit", "-qm", "topic part 1"]);
        std::fs::write(dir.join("topic.txt"), "squash landed feature v2\n").unwrap();
        run_git(&dir, &["add", "topic.txt"]);
        run_git(&dir, &["commit", "-qm", "topic part 2"]);

        run_git(&dir, &["checkout", "-q", "main"]);
        run_git(&dir, &["merge", "--squash", "z-squash-topic"]);
        run_git(&dir, &["commit", "-qm", "feat: squash z-squash-topic"]);

        // Default unpaged call MUST find `z-squash-topic` even though 55 branches sort ahead of it.
        let matches = collect_squash_matches_for_branches(&git, "main", None, None, None).await;
        let found = matches
            .get("z-squash-topic")
            .expect("z-squash-topic sorted after 50 branches must be matched");
        assert!(found.landed);
        assert_eq!(
            found.mechanism,
            crate::git_insights::BranchLandedMechanism::SquashMerge
        );
    }

    #[tokio::test]
    async fn ot_13_06_cherry_aware_diff_does_not_reverse_unrelated_base_edits_on_shared_file() {
        let (_tmp, dir) = init_repo();
        let git = LocalGit::new(&dir);

        // Feature branch: commit 1 adds `picked.txt` AND edits line 15 of `shared.txt`;
        // commit 2 edits line 30 of `shared.txt` (unique to feature).
        run_git(&dir, &["checkout", "-qb", "feat/diverge"]);
        std::fs::write(dir.join("picked.txt"), "cherry-picked file\n").unwrap();
        let mut feat_lines: Vec<String> = (1..=35).map(|i| format!("line {i}")).collect();
        feat_lines[14] = "line 15 cherry-picked".to_string();
        std::fs::write(
            dir.join("shared.txt"),
            format!("{}\n", feat_lines.join("\n")),
        )
        .unwrap();
        run_git(&dir, &["add", "picked.txt", "shared.txt"]);
        run_git(&dir, &["commit", "-qm", "feat commit to cherry-pick"]);
        let picked_sha = run_git(&dir, &["rev-parse", "HEAD"]);

        feat_lines[29] = "line 30 unique feature edit".to_string();
        std::fs::write(
            dir.join("shared.txt"),
            format!("{}\n", feat_lines.join("\n")),
        )
        .unwrap();
        run_git(&dir, &["add", "shared.txt"]);
        run_git(&dir, &["commit", "-qm", "feat unique line 30 edit"]);

        // Main diverges first with an unrelated edit to line 1 of `shared.txt`,
        // then cherry-picks `picked_sha` so both branches diverge from merge-base.
        run_git(&dir, &["checkout", "-q", "main"]);
        let mut main_lines: Vec<String> = std::fs::read_to_string(dir.join("shared.txt"))
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        main_lines[0] = "line 1 main-only edit".to_string();
        std::fs::write(
            dir.join("shared.txt"),
            format!("{}\n", main_lines.join("\n")),
        )
        .unwrap();
        run_git(&dir, &["add", "shared.txt"]);
        run_git(&dir, &["commit", "-qm", "main unrelated line 1 edit"]);
        run_git(&dir, &["cherry-pick", &picked_sha]);

        let resp = compute_cherry_aware_comparison(&git, "main", "feat/diverge", true)
            .await
            .unwrap();
        assert!(!resp.comparison.excluded_cherry_picks.is_empty());
        assert_eq!(resp.comparison.unique_to_head.len(), 1);
        assert_eq!(resp.unique_head_paths, vec!["shared.txt".to_string()]);
        assert_eq!(resp.diff.files.len(), 1);
        let shared = &resp.diff.files[0];
        assert_eq!(shared.path, "shared.txt");

        let all_lines: Vec<String> = shared
            .hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .map(|l| format!("{:?}:{}", l.origin, l.content))
            .collect();
        // Genuine feature line 30 change MUST be present.
        assert!(
            all_lines
                .iter()
                .any(|l| l.contains("Add:line 30 unique feature edit")),
            "expected unique feature line 30 edit, got: {all_lines:?}"
        );
        // Main's unrelated line 1 edit MUST NOT be reversed!
        assert!(
            !all_lines
                .iter()
                .any(|l| l.contains("line 1 main-only edit")),
            "must NOT reverse main's unrelated line 1 edit, got: {all_lines:?}"
        );
        // Cherry-picked line 15 edit MUST NOT leak into the excluded diff!
        assert!(
            !all_lines
                .iter()
                .any(|l| l.contains("line 15 cherry-picked")),
            "must NOT re-show cherry-picked line 15 edit, got: {all_lines:?}"
        );
    }

    #[tokio::test]
    async fn ot_13_25_reflog_reachability_includes_deep_ancestor_beyond_fast_closure() {
        let (_tmp, dir) = init_repo();
        let git = LocalGit::new(&dir);
        let deep_sha = run_git(&dir, &["rev-parse", "HEAD"]);
        for i in 1..=12 {
            std::fs::write(dir.join("tick.txt"), format!("{i}\n")).unwrap();
            run_git(&dir, &["add", "tick.txt"]);
            run_git(&dir, &["commit", "-qm", &format!("tick {i}")]);
        }
        run_git(&dir, &["checkout", "-q", &deep_sha]);
        run_git(&dir, &["checkout", "-q", "main"]);

        let resp = collect_reflog_reachability(&git, 50, 4).await.unwrap();
        assert!(resp.complete);
        assert!(resp.unknown_shas.is_empty());
        assert!(
            resp.reachable_shas.iter().any(|s| s == &deep_sha),
            "deep reachable ancestor must appear in reachable_shas"
        );
    }
}
