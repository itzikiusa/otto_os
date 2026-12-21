//! Read-only Git & Worktree intelligence helpers (Pass 5: OT-13.04 .. OT-13.16).
//!
//! Every analysis routine in this module is strictly non-mutating: it inspects
//! commits, diffs, submodules, worktrees, tracking configuration, and staged
//! patches without altering `HEAD`, the index, or working-tree edits.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::local::{LocalGit, SpawnClass};

/// Maximum commit count scanned on the base branch when explaining a squash merge.
const SQUASH_BASE_SCAN_LIMIT: usize = 200;
/// Maximum nested commits returned per changed submodule pointer.
const SUBMODULE_LOG_LIMIT: usize = 40;
/// Default directories considered build outputs when attributing worktree disk usage.
pub const DEFAULT_BUILD_OUTPUT_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".svelte-kit",
    ".turbo",
    ".cache",
    "out",
    "__pycache__",
    ".venv",
    ".gradle",
    "DerivedData",
];

// ── OT-13.04: Explain why a branch is marked landed after a squash merge ────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchLandedMechanism {
    DirectMerge,
    SquashMerge,
    PatchEquivalent,
    NotLanded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SquashLandedExplanation {
    pub branch: String,
    pub base: String,
    pub landed: bool,
    pub mechanism: BranchLandedMechanism,
    pub branch_tip_sha: String,
    pub merge_base_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching_base_commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching_base_subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_id: Option<String>,
    pub reason: String,
    pub safe_to_delete: bool,
}

/// Compute Git's stable patch-id for a unified diff using `git patch-id --stable`.
async fn compute_patch_id(git: &LocalGit, patch: &str) -> Result<Option<String>> {
    if patch.trim().is_empty() {
        return Ok(None);
    }
    let (ok, stdout, _, _) = git
        .run_raw_stdin(&["patch-id", "--stable"], patch.as_bytes())
        .await?;
    if !ok {
        return Ok(None);
    }
    let first = stdout
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().next())
        .filter(|id| !id.is_empty() && !id.chars().all(|c| c == '0'))
        .map(ToOwned::to_owned);
    Ok(first)
}

/// Explain why `branch` is (or is not) considered landed in `base`, detecting
/// both direct ancestry and squash-merged commits by stable patch-id equivalence.
/// Pure read-only — never touches `HEAD`, the index, or working-tree files.
pub async fn explain_squash_landed_branch(
    git: &LocalGit,
    branch: &str,
    base: &str,
) -> Result<SquashLandedExplanation> {
    LocalGit::guard_ref(branch)?;
    LocalGit::guard_ref(base)?;

    let branch_tip_sha = git.rev_parse(branch).await?;
    let base_tip_sha = git.rev_parse(base).await?;
    let merge_base_sha = git
        .run_read(&["merge-base", base, branch])
        .await?
        .trim()
        .to_string();

    if merge_base_sha == branch_tip_sha {
        let reason = if branch_tip_sha == base_tip_sha {
            format!("Branch `{branch}` points at the same commit as `{base}`.")
        } else {
            format!(
                "All commits on `{branch}` ({}) are direct ancestors of `{base}`.",
                short_sha(&branch_tip_sha)
            )
        };
        return Ok(SquashLandedExplanation {
            branch: branch.to_string(),
            base: base.to_string(),
            landed: true,
            mechanism: BranchLandedMechanism::DirectMerge,
            branch_tip_sha,
            merge_base_sha,
            matching_base_commit_sha: Some(base_tip_sha),
            matching_base_subject: None,
            patch_id: None,
            reason,
            safe_to_delete: true,
        });
    }

    // Combined branch diff from merge-base -> branch tip.
    let branch_diff = git
        .run_read(&["diff", "--no-ext-diff", &merge_base_sha, &branch_tip_sha])
        .await?;
    let branch_patch_id = compute_patch_id(git, &branch_diff).await?;

    if branch_patch_id.is_none() {
        return Ok(SquashLandedExplanation {
            branch: branch.to_string(),
            base: base.to_string(),
            landed: true,
            mechanism: BranchLandedMechanism::PatchEquivalent,
            branch_tip_sha,
            merge_base_sha,
            matching_base_commit_sha: None,
            matching_base_subject: None,
            patch_id: None,
            reason: format!("Branch `{branch}` introduces no net tree diff relative to `{base}`."),
            safe_to_delete: true,
        });
    }

    let wanted_pid = branch_patch_id.as_deref().unwrap_or("");
    let range = format!("{merge_base_sha}..{base_tip_sha}");
    let limit = SQUASH_BASE_SCAN_LIMIT.to_string();
    let commits_raw = git
        .run_read(&[
            "log",
            "--no-merges",
            "-n",
            &limit,
            "--format=%H\x1f%s",
            &range,
        ])
        .await
        .unwrap_or_default();

    for line in commits_raw.lines() {
        let Some((sha, subject)) = line.split_once('\x1f') else {
            continue;
        };
        let commit_diff = git
            .run_read(&["diff-tree", "-p", "--no-ext-diff", sha])
            .await
            .unwrap_or_default();
        if let Ok(Some(pid)) = compute_patch_id(git, &commit_diff).await {
            if pid == wanted_pid {
                let short = short_sha(sha).to_string();
                let pid_short = short_sha(&pid).to_string();
                return Ok(SquashLandedExplanation {
                    branch: branch.to_string(),
                    base: base.to_string(),
                    landed: true,
                    mechanism: BranchLandedMechanism::SquashMerge,
                    branch_tip_sha,
                    merge_base_sha,
                    matching_base_commit_sha: Some(sha.to_string()),
                    matching_base_subject: Some(subject.to_string()),
                    patch_id: Some(pid),
                    reason: format!(
                        "Squash-merged into `{base}` as {short} ({subject}) — combined branch diff matches stable patch-id {pid_short}."
                    ),
                    safe_to_delete: true,
                });
            }
        }
    }

    // Secondary check: cumulative net diff on base since merge-base matches branch diff
    // (handles multi-commit squash + follow-up or identical tree state).
    let base_diff = git
        .run_read(&["diff", "--no-ext-diff", &merge_base_sha, &base_tip_sha])
        .await
        .unwrap_or_default();
    if let Ok(Some(base_pid)) = compute_patch_id(git, &base_diff).await {
        if base_pid == wanted_pid {
            let subject = git
                .run_read(&["log", "-1", "--format=%s", &base_tip_sha])
                .await
                .ok()
                .map(|s| s.trim().to_string());
            let short = short_sha(&base_tip_sha).to_string();
            return Ok(SquashLandedExplanation {
                branch: branch.to_string(),
                base: base.to_string(),
                landed: true,
                mechanism: BranchLandedMechanism::PatchEquivalent,
                branch_tip_sha,
                merge_base_sha,
                matching_base_commit_sha: Some(base_tip_sha),
                matching_base_subject: subject,
                patch_id: Some(base_pid),
                reason: format!(
                    "Patch-equivalent changes are already present on `{base}` (tip {short})."
                ),
                safe_to_delete: true,
            });
        }
    }

    Ok(SquashLandedExplanation {
        branch: branch.to_string(),
        base: base.to_string(),
        landed: false,
        mechanism: BranchLandedMechanism::NotLanded,
        branch_tip_sha,
        merge_base_sha,
        matching_base_commit_sha: None,
        matching_base_subject: None,
        patch_id: branch_patch_id,
        reason: format!(
            "Branch `{branch}` has unlanded changes not matched by direct ancestry or squash patch-id on `{base}`."
        ),
        safe_to_delete: false,
    })
}

// ── OT-13.05: Trace a renamed file through folder moves in history ──────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRenameStep {
    pub sha: String,
    pub short_sha: String,
    pub timestamp: i64,
    pub author: String,
    pub subject: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity_pct: Option<u8>,
    pub folder_moved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRenameTrace {
    pub current_path: String,
    pub steps: Vec<FileRenameStep>,
    pub distinct_paths: Vec<String>,
    pub rename_count: usize,
    pub folder_move_count: usize,
}

fn parent_folder(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

/// Trace a file's history backwards across renames and folder moves using
/// `git log --follow --name-status -M`. Read-only; staged/unstaged edits are untouched.
pub async fn trace_file_renames(
    git: &LocalGit,
    path: &str,
    limit: usize,
) -> Result<FileRenameTrace> {
    trace_file_renames_page(git, path, limit, 0).await
}

/// Paginated `git log --follow -M --name-status` rename trace so loading page 2+
/// in File History always resolves pre-move historical paths without a hard
/// 200-entry cliff (OT-13.05).
pub async fn trace_file_renames_page(
    git: &LocalGit,
    path: &str,
    limit: usize,
    skip: usize,
) -> Result<FileRenameTrace> {
    LocalGit::guard_path(path)?;
    let lim = limit.clamp(1, 500).to_string();
    let skip_str = skip.to_string();
    let mut args = vec!["log", "--follow", "-M", "--name-status"];
    if skip > 0 {
        args.push("--skip");
        args.push(&skip_str);
    }
    args.extend([
        "-n",
        &lim,
        "--format=\x1e%H\x1f%h\x1f%at\x1f%an\x1f%s",
        "--",
        path,
    ]);
    let raw = git.run_read(&args).await?;

    let mut steps = Vec::new();
    let mut distinct_paths = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut rename_count = 0usize;
    let mut folder_move_count = 0usize;

    for record in raw.split('\x1e').filter(|r| !r.trim().is_empty()) {
        let mut lines = record.lines();
        let Some(header) = lines.next() else {
            continue;
        };
        let parts: Vec<&str> = header.split('\x1f').collect();
        if parts.len() < 5 {
            continue;
        }
        let sha = parts[0].to_string();
        let short_sha = parts[1].to_string();
        let timestamp = parts[2].parse::<i64>().unwrap_or(0);
        let author = parts[3].to_string();
        let subject = parts[4].to_string();

        for status_line in lines.filter(|l| !l.trim().is_empty()) {
            let cols: Vec<&str> = status_line.split('\t').collect();
            if cols.len() < 2 {
                continue;
            }
            let raw_status = cols[0];
            let (status, prev_path, cur_path, sim_pct) =
                if raw_status.starts_with('R') && cols.len() >= 3 {
                    let pct = raw_status[1..].parse::<u8>().ok();
                    (
                        "renamed".to_string(),
                        Some(cols[1].to_string()),
                        cols[2].to_string(),
                        pct,
                    )
                } else {
                    let word = match raw_status.chars().next() {
                        Some('A') => "added",
                        Some('D') => "deleted",
                        Some('M') => "modified",
                        Some('C') => "copied",
                        _ => raw_status,
                    };
                    (word.to_string(), None, cols[1].to_string(), None)
                };

            let folder_moved = prev_path
                .as_deref()
                .map(|old| parent_folder(old) != parent_folder(&cur_path))
                .unwrap_or(false);
            if prev_path.is_some() {
                rename_count += 1;
            }
            if folder_moved {
                folder_move_count += 1;
            }
            if seen_paths.insert(cur_path.clone()) {
                distinct_paths.push(cur_path.clone());
            }
            if let Some(prev) = &prev_path {
                if seen_paths.insert(prev.clone()) {
                    distinct_paths.push(prev.clone());
                }
            }

            steps.push(FileRenameStep {
                sha: sha.clone(),
                short_sha: short_sha.clone(),
                timestamp,
                author: author.clone(),
                subject: subject.clone(),
                status,
                previous_path: prev_path,
                path: cur_path,
                similarity_pct: sim_pct,
                folder_moved,
            });
        }
    }

    Ok(FileRenameTrace {
        current_path: path.to_string(),
        steps,
        distinct_paths,
        rename_count,
        folder_move_count,
    })
}

// ── OT-13.06: Compare branch differences excluding patch-equivalent cherry-picks

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CherryCompareCommit {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub timestamp: i64,
    pub subject: String,
    /// `"base"` (`<`), `"head"` (`>`), or `"cherry_equivalent"` (`=`).
    pub side: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CherryAwareBranchComparison {
    pub base: String,
    pub head: String,
    pub unique_to_base: Vec<CherryCompareCommit>,
    pub unique_to_head: Vec<CherryCompareCommit>,
    pub excluded_cherry_picks: Vec<CherryCompareCommit>,
    pub total_before_exclusion: usize,
    pub summary: String,
}

/// Compare two branches using `git log --left-right --cherry-mark` so
/// patch-equivalent cherry-picks (`=`) are clearly separated from unique commits.
pub async fn compare_branches_excluding_cherry_picks(
    git: &LocalGit,
    base: &str,
    head: &str,
) -> Result<CherryAwareBranchComparison> {
    LocalGit::guard_ref(base)?;
    LocalGit::guard_ref(head)?;

    let range = format!("{base}...{head}");
    let out = git
        .run_read(&[
            "log",
            "--left-right",
            "--cherry-mark",
            "--no-merges",
            "--format=%m\x1f%H\x1f%h\x1f%an\x1f%at\x1f%s",
            &range,
        ])
        .await?;

    let mut unique_to_base = Vec::new();
    let mut unique_to_head = Vec::new();
    let mut excluded_cherry_picks = Vec::new();

    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() < 6 {
            continue;
        }
        let mark = parts[0];
        let commit = CherryCompareCommit {
            sha: parts[1].to_string(),
            short_sha: parts[2].to_string(),
            author: parts[3].to_string(),
            timestamp: parts[4].parse::<i64>().unwrap_or(0),
            subject: parts[5].to_string(),
            side: match mark {
                "<" => "base",
                ">" => "head",
                _ => "cherry_equivalent",
            }
            .to_string(),
        };
        match mark {
            "<" => unique_to_base.push(commit),
            ">" => unique_to_head.push(commit),
            "=" => excluded_cherry_picks.push(commit),
            _ => {}
        }
    }

    let total_before_exclusion =
        unique_to_base.len() + unique_to_head.len() + excluded_cherry_picks.len();
    let summary = format!(
        "{} unique on {head}, {} unique on {base} ({} patch-equivalent cherry-pick commit(s) excluded).",
        unique_to_head.len(),
        unique_to_base.len(),
        excluded_cherry_picks.len()
    );

    Ok(CherryAwareBranchComparison {
        base: base.to_string(),
        head: head.to_string(),
        unique_to_base,
        unique_to_head,
        excluded_cherry_picks,
        total_before_exclusion,
        summary,
    })
}

// ── OT-13.07: Preview submodule pointer changes with nested commit summaries ─

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NestedCommitSummary {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub subject: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmodulePointerDirection {
    Forward,
    Rewind,
    Diverged,
    Initialized,
    Removed,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmodulePointerPreview {
    pub path: String,
    pub old_sha: String,
    pub new_sha: String,
    pub direction: SubmodulePointerDirection,
    pub staged: bool,
    pub nested_commits: Vec<NestedCommitSummary>,
    pub commit_count: usize,
    pub summary: String,
}

/// Preview submodule gitlink pointer changes (between `HEAD` and staged index,
/// or between two arbitrary refs when `rev_range` is provided) with nested commit
/// summaries read directly from each submodule checkout.
pub async fn preview_submodule_pointer_changes(
    git: &LocalGit,
    staged: bool,
    rev_range: Option<(&str, &str)>,
) -> Result<Vec<SubmodulePointerPreview>> {
    let raw = if let Some((a, b)) = rev_range {
        LocalGit::guard_ref(a)?;
        LocalGit::guard_ref(b)?;
        git.run_read(&["diff", "--raw", "--no-abbrev", a, b])
            .await?
    } else if staged {
        git.run_read(&["diff", "--cached", "--raw", "--no-abbrev"])
            .await?
    } else {
        git.run_read(&["diff", "--raw", "--no-abbrev"]).await?
    };

    let mut previews = Vec::new();
    for line in raw.lines() {
        let Some(rest) = line.strip_prefix(':') else {
            continue;
        };
        let Some((meta, path)) = rest.split_once('\t') else {
            continue;
        };
        let parts: Vec<&str> = meta.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        let (old_mode, new_mode, old_sha, new_sha) = (parts[0], parts[1], parts[2], parts[3]);
        if old_mode != "160000" && new_mode != "160000" {
            continue;
        }
        let sub_path = path.trim().to_string();
        let sub_dir = git.path().join(&sub_path);
        let zero = "0000000000000000000000000000000000000000";
        // For unstaged submodule changes (`git diff --raw`), git emits the zero OID
        // while keeping mode 160000; resolve the actual submodule worktree HEAD.
        let resolved_new_sha = if new_mode == "160000" && new_sha == zero && sub_dir.exists() {
            LocalGit::new(&sub_dir)
                .rev_parse("HEAD")
                .await
                .unwrap_or_else(|_| new_sha.to_string())
        } else {
            new_sha.to_string()
        };

        let (direction, nested_commits) = if old_mode == "000000" || old_sha == zero {
            (SubmodulePointerDirection::Initialized, Vec::new())
        } else if new_mode == "000000" || resolved_new_sha == zero {
            (SubmodulePointerDirection::Removed, Vec::new())
        } else if old_sha == resolved_new_sha {
            (SubmodulePointerDirection::Unchanged, Vec::new())
        } else if sub_dir.exists() {
            let sub_git = LocalGit::new(&sub_dir);
            let fwd_range = format!("{old_sha}..{resolved_new_sha}");
            let rev_range_s = format!("{resolved_new_sha}..{old_sha}");
            let lim = SUBMODULE_LOG_LIMIT.to_string();
            let fwd = parse_nested_log(
                &sub_git
                    .run_read(&[
                        "log",
                        "-n",
                        &lim,
                        "--format=%H\x1f%h\x1f%an\x1f%s",
                        &fwd_range,
                    ])
                    .await
                    .unwrap_or_default(),
            );
            let rew = parse_nested_log(
                &sub_git
                    .run_read(&[
                        "log",
                        "-n",
                        &lim,
                        "--format=%H\x1f%h\x1f%an\x1f%s",
                        &rev_range_s,
                    ])
                    .await
                    .unwrap_or_default(),
            );
            if !fwd.is_empty() && rew.is_empty() {
                (SubmodulePointerDirection::Forward, fwd)
            } else if fwd.is_empty() && !rew.is_empty() {
                (SubmodulePointerDirection::Rewind, rew)
            } else if !fwd.is_empty() && !rew.is_empty() {
                (SubmodulePointerDirection::Diverged, fwd)
            } else {
                (SubmodulePointerDirection::Forward, Vec::new())
            }
        } else {
            (SubmodulePointerDirection::Forward, Vec::new())
        };

        let commit_count = nested_commits.len();
        let summary = format!(
            "{}: {} -> {} ({:?}, {} nested commit(s))",
            sub_path,
            short_sha(old_sha),
            short_sha(&resolved_new_sha),
            direction,
            commit_count
        );
        previews.push(SubmodulePointerPreview {
            path: sub_path,
            old_sha: old_sha.to_string(),
            new_sha: resolved_new_sha,
            direction,
            staged,
            nested_commits,
            commit_count,
            summary,
        });
    }
    Ok(previews)
}

fn parse_nested_log(raw: &str) -> Vec<NestedCommitSummary> {
    raw.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('\x1f').collect();
            if parts.len() < 4 {
                return None;
            }
            Some(NestedCommitSummary {
                sha: parts[0].to_string(),
                short_sha: parts[1].to_string(),
                author: parts[2].to_string(),
                subject: parts[3].to_string(),
            })
        })
        .collect()
}

// ── OT-13.08: Flag a dirty submodule before parent checkout ─────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtySubmoduleEntry {
    pub path: String,
    pub recorded_sha: String,
    pub pointer_changed: bool,
    pub staged_count: usize,
    pub unstaged_count: usize,
    pub untracked_count: usize,
    pub dirty: bool,
    #[serde(default)]
    pub status_unavailable: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtySubmoduleCheckoutReport {
    pub target_ref: String,
    pub has_dirty_submodules: bool,
    #[serde(default)]
    pub has_unavailable_submodules: bool,
    pub blocking_paths: Vec<String>,
    #[serde(default)]
    pub unavailable_paths: Vec<String>,
    pub submodules: Vec<DirtySubmoduleEntry>,
    pub guidance: String,
}

/// Inspect all initialized submodules before checking out `target_ref` in the
/// parent repository. Flags dirty submodule worktrees (including untracked files
/// even when the gitlink is unchanged) and reports unavailable submodule status
/// separately without modifying staged/unstaged changes.
pub async fn check_dirty_submodules_before_checkout(
    git: &LocalGit,
    target_ref: &str,
) -> Result<DirtySubmoduleCheckoutReport> {
    LocalGit::guard_ref(target_ref)?;
    let status_out = git.run_read(&["submodule", "status"]).await?;
    let mut submodules = Vec::new();
    let mut blocking_paths = Vec::new();
    let mut unavailable_paths = Vec::new();

    for line in status_out.lines().filter(|l| l.len() > 2) {
        let prefix = line.as_bytes()[0] as char;
        let rest = line[1..].trim();
        let mut fields = rest.split_whitespace();
        let Some(recorded_sha) = fields.next() else {
            continue;
        };
        let Some(sub_path) = fields.next() else {
            continue;
        };
        let pointer_changed = prefix == '+' || prefix == 'U';
        let sub_dir = git.path().join(sub_path);
        let (mut staged_count, mut unstaged_count, mut untracked_count) = (0, 0, 0);
        let mut status_unavailable = false;

        if prefix != '-' {
            if !sub_dir.exists() {
                status_unavailable = true;
            } else {
                let sub_git = LocalGit::new(&sub_dir);
                match sub_git.run_read(&["status", "--porcelain=v1"]).await {
                    Ok(porcelain) => {
                        for p_line in porcelain.lines().filter(|l| l.len() >= 2) {
                            let bytes = p_line.as_bytes();
                            let (x, y) = (bytes[0] as char, bytes[1] as char);
                            if x == '?' && y == '?' {
                                untracked_count += 1;
                            } else {
                                if x != ' ' {
                                    staged_count += 1;
                                }
                                if y != ' ' {
                                    unstaged_count += 1;
                                }
                            }
                        }
                    }
                    Err(_) => {
                        status_unavailable = true;
                    }
                }
            }
        }

        let dirty = staged_count > 0 || unstaged_count > 0 || untracked_count > 0;
        if dirty {
            blocking_paths.push(sub_path.to_string());
        } else if status_unavailable {
            unavailable_paths.push(sub_path.to_string());
        }
        let summary = if status_unavailable {
            format!("{sub_path}: status unavailable (cannot verify nested worktree cleanliness)")
        } else if dirty {
            format!(
                "{sub_path}: {staged_count} staged, {unstaged_count} unstaged, {untracked_count} untracked"
            )
        } else if pointer_changed {
            format!("{sub_path}: pointer differs from parent commit (clean worktree)")
        } else {
            format!("{sub_path}: clean")
        };

        submodules.push(DirtySubmoduleEntry {
            path: sub_path.to_string(),
            recorded_sha: recorded_sha.to_string(),
            pointer_changed,
            staged_count,
            unstaged_count,
            untracked_count,
            dirty,
            status_unavailable,
            summary,
        });
    }

    let has_dirty_submodules = !blocking_paths.is_empty();
    let has_unavailable_submodules = !unavailable_paths.is_empty();
    let guidance = if has_dirty_submodules {
        format!(
            "Checkout of `{target_ref}` flagged {} dirty submodule(s) ({}). Commit or stash nested edits before switching parent branches.",
            blocking_paths.len(),
            blocking_paths.join(", ")
        )
    } else if has_unavailable_submodules {
        format!(
            "Checkout of `{target_ref}` could not inspect {} submodule(s) ({}). Verify nested worktrees manually before switching.",
            unavailable_paths.len(),
            unavailable_paths.join(", ")
        )
    } else {
        format!("All initialized submodules are clean for checkout of `{target_ref}`.")
    };

    Ok(DirtySubmoduleCheckoutReport {
        target_ref: target_ref.to_string(),
        has_dirty_submodules,
        has_unavailable_submodules,
        blocking_paths,
        unavailable_paths,
        submodules,
        guidance,
    })
}

// ── OT-13.09: Show disk usage attributable to each worktree's build outputs ─

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildArtifactDirUsage {
    pub name: String,
    pub rel_path: String,
    pub bytes: u64,
    pub file_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBuildDiskUsage {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub is_main: bool,
    pub total_build_bytes: u64,
    pub categories: Vec<BuildArtifactDirUsage>,
    pub share_of_total_pct: u8,
}

fn measure_dir_bytes(root: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                bytes = bytes.saturating_add(meta.len());
                files = files.saturating_add(1);
            }
        }
    }
    (bytes, files)
}

/// Measure disk usage attributable to build-output directories in every
/// registered worktree of the repository. Strictly read-only.
pub async fn measure_worktree_build_disk_usage(
    git: &LocalGit,
    extra_dirs: &[&str],
) -> Result<Vec<WorktreeBuildDiskUsage>> {
    let porcelain = git.run_read(&["worktree", "list", "--porcelain"]).await?;
    let parsed = parse_worktree_porcelain(&porcelain);
    let mut dir_names: Vec<String> = DEFAULT_BUILD_OUTPUT_DIRS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for extra in extra_dirs {
        if !extra.is_empty() && !dir_names.iter().any(|d| d == extra) {
            dir_names.push((*extra).to_string());
        }
    }

    let mut rows = Vec::with_capacity(parsed.len());
    let mut grand_total = 0u64;

    for (idx, wt) in parsed.into_iter().enumerate() {
        let wt_path = PathBuf::from(&wt.path);
        let mut categories = Vec::new();
        let mut total_build_bytes = 0u64;

        for name in &dir_names {
            let candidate = wt_path.join(name);
            if candidate.is_dir() {
                let (bytes, file_count) = measure_dir_bytes(&candidate);
                if bytes > 0 || file_count > 0 {
                    total_build_bytes = total_build_bytes.saturating_add(bytes);
                    categories.push(BuildArtifactDirUsage {
                        name: name.clone(),
                        rel_path: name.clone(),
                        bytes,
                        file_count,
                    });
                }
            }
        }
        categories.sort_by_key(|category| std::cmp::Reverse(category.bytes));
        grand_total = grand_total.saturating_add(total_build_bytes);

        rows.push(WorktreeBuildDiskUsage {
            path: wt.path,
            branch: wt.branch,
            is_main: idx == 0,
            total_build_bytes,
            categories,
            share_of_total_pct: 0,
        });
    }

    for row in &mut rows {
        row.share_of_total_pct = row
            .total_build_bytes
            .saturating_mul(100)
            .checked_div(grand_total)
            .unwrap_or_default()
            .min(100) as u8;
    }
    Ok(rows)
}

// ── OT-13.10: Link a locked worktree to its owning agent ────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWorktreeSession {
    pub session_id: String,
    pub agent_name: String,
    pub provider: String,
    pub status: String,
    pub worktree_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedWorktreeOwnership {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_status: Option<String>,
    pub is_orphaned_lock: bool,
    pub unlock_guidance: String,
}

fn canonical_norm(path: &str) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| PathBuf::from(path))
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string()
}

fn extract_agent_token_from_lock_reason(reason: &str) -> Option<String> {
    for prefix in ["otto-agent:", "agent:", "session:", "session_id="] {
        if let Some(idx) = reason.find(prefix) {
            let tail = &reason[idx + prefix.len()..];
            let token = tail
                .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == ')')
                .next()
                .unwrap_or("")
                .trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    None
}

/// Correlate every locked worktree reported by `git worktree list --porcelain`
/// with its owning agent session (by canonical path, lock reason tag, or
/// delegated branch naming `otto/subagent/<short_id>`).
pub async fn link_locked_worktree_owners(
    git: &LocalGit,
    sessions: &[AgentWorktreeSession],
) -> Result<Vec<LockedWorktreeOwnership>> {
    let porcelain = git.run_read(&["worktree", "list", "--porcelain"]).await?;
    let parsed = parse_worktree_porcelain(&porcelain);
    let mut results = Vec::new();

    for wt in parsed {
        if !wt.locked {
            continue;
        }
        let wt_norm = canonical_norm(&wt.path);
        let reason_token = wt
            .lock_reason
            .as_deref()
            .and_then(extract_agent_token_from_lock_reason);
        let branch_short = wt
            .branch
            .as_deref()
            .and_then(|b| b.strip_prefix("otto/subagent/"));

        let matched = sessions.iter().find(|s| {
            canonical_norm(&s.worktree_path) == wt_norm
                || reason_token
                    .as_deref()
                    .map(|tok| s.session_id == tok || s.agent_name == tok)
                    .unwrap_or(false)
                || branch_short
                    .map(|short| s.session_id.starts_with(short))
                    .unwrap_or(false)
        });

        let is_orphaned_lock = matched
            .map(|s| {
                s.status.eq_ignore_ascii_case("closed") || s.status.eq_ignore_ascii_case("stopped")
            })
            .unwrap_or(true);

        let unlock_guidance = match matched {
            Some(owner) if !is_orphaned_lock => format!(
                "Locked by active agent {} ({}, session {}). Stop or finish the agent before unlocking.",
                owner.agent_name, owner.provider, owner.session_id
            ),
            Some(owner) => format!(
                "Locked by stopped agent {} (session {}). Safe to inspect changes and run `git worktree unlock`.",
                owner.agent_name, owner.session_id
            ),
            None => match &wt.lock_reason {
                Some(reason) => format!(
                    "Locked with reason “{reason}”, no live Otto agent session attached. Verify before unlocking."
                ),
                None => "Locked without an attached agent session. Verify external tools before unlocking."
                    .to_string(),
            },
        };

        results.push(LockedWorktreeOwnership {
            path: wt.path,
            branch: wt.branch,
            locked: true,
            lock_reason: wt.lock_reason,
            owner_session_id: matched.map(|m| m.session_id.clone()),
            owner_agent_name: matched.map(|m| m.agent_name.clone()),
            owner_provider: matched.map(|m| m.provider.clone()),
            owner_status: matched.map(|m| m.status.clone()),
            is_orphaned_lock,
            unlock_guidance,
        });
    }

    Ok(results)
}

// ── OT-13.11: Preview the tracking relationship created by a first push ─────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstPushTrackingPreview {
    pub local_branch: String,
    pub has_existing_upstream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_upstream: Option<String>,
    pub target_remote: String,
    pub target_remote_branch: String,
    pub tracking_ref: String,
    pub will_set_upstream: bool,
    pub remote_branch_exists: bool,
    pub commits_to_push: usize,
    pub git_command_preview: String,
    pub summary: String,
}

/// Preview the exact upstream tracking relationship (`branch.<name>.remote` and
/// `branch.<name>.merge`) a first push will create, without pushing or mutating config.
pub async fn preview_first_push_tracking(
    git: &LocalGit,
    remote_override: Option<&str>,
    remote_branch_override: Option<&str>,
) -> Result<FirstPushTrackingPreview> {
    let local_branch = git
        .run_read(&["symbolic-ref", "--short", "HEAD"])
        .await
        .map(|s| s.trim().to_string())
        .map_err(|_| Error::Invalid("Cannot preview push tracking on detached HEAD".into()))?;

    let (has_up, up_out, _, _) = git
        .run_raw_class(
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
            &[],
            SpawnClass::LocalRead,
        )
        .await?;
    let existing_upstream = if has_up && !up_out.trim().is_empty() {
        Some(up_out.trim().to_string())
    } else {
        None
    };

    let target_remote = if let Some(r) = remote_override.filter(|s| !s.is_empty()) {
        LocalGit::guard_ref(r)?;
        r.to_string()
    } else {
        let remotes = git.run_read(&["remote"]).await.unwrap_or_default();
        let list: Vec<&str> = remotes.lines().filter(|l| !l.trim().is_empty()).collect();
        if list.contains(&"origin") {
            "origin".to_string()
        } else {
            list.first().copied().unwrap_or("origin").to_string()
        }
    };

    let target_remote_branch = remote_branch_override
        .filter(|s| !s.is_empty())
        .unwrap_or(&local_branch)
        .to_string();
    LocalGit::guard_ref(&target_remote_branch)?;

    let tracking_ref = format!("{target_remote}/{target_remote_branch}");
    let remote_ref_full = format!("refs/remotes/{tracking_ref}");
    let (remote_branch_exists, _, _, _) = git
        .run_raw_class(
            &["show-ref", "--verify", "--quiet", &remote_ref_full],
            &[],
            SpawnClass::LocalRead,
        )
        .await?;

    let commits_to_push = if remote_branch_exists {
        let range = format!("{remote_ref_full}..HEAD");
        git.run_read(&["rev-list", "--count", &range])
            .await
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0)
    } else {
        git.run_read(&["rev-list", "--count", "HEAD", "--not", "--remotes"])
            .await
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0)
    };

    let has_existing_upstream = existing_upstream.is_some();
    let will_set_upstream = !has_existing_upstream;
    let git_command_preview = if will_set_upstream {
        if target_remote_branch == local_branch {
            format!("git push --set-upstream {target_remote} {local_branch}")
        } else {
            format!("git push --set-upstream {target_remote} {local_branch}:{target_remote_branch}")
        }
    } else {
        format!("git push {target_remote} {local_branch}")
    };

    let summary = if has_existing_upstream {
        format!(
            "`{local_branch}` already tracks `{}` ({commits_to_push} commit(s) to push).",
            existing_upstream.as_deref().unwrap_or(&tracking_ref)
        )
    } else if remote_branch_exists {
        format!(
            "First push will link `{local_branch}` -> `{tracking_ref}` (existing remote branch, {commits_to_push} commit(s) ahead)."
        )
    } else {
        format!(
            "First push will create `{tracking_ref}` and set it as upstream for `{local_branch}` ({commits_to_push} commit(s) to publish)."
        )
    };

    Ok(FirstPushTrackingPreview {
        local_branch,
        has_existing_upstream,
        existing_upstream,
        target_remote,
        target_remote_branch,
        tracking_ref,
        will_set_upstream,
        remote_branch_exists,
        commits_to_push,
        git_command_preview,
        summary,
    })
}

// ── OT-13.12: Pin a comparison base independently of the current checkout ───

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedComparisonResult {
    pub pinned_base: String,
    pub pinned_sha: String,
    pub current_branch: String,
    pub head_sha: String,
    pub merge_base_sha: String,
    pub ahead_of_pinned: usize,
    pub behind_pinned: usize,
    pub changed_files: Vec<String>,
}

/// Resolve a pinned comparison base independently of the checked-out branch
/// without checking out or altering staged/unstaged changes.
pub async fn resolve_pinned_comparison_base(
    git: &LocalGit,
    pinned_base: &str,
) -> Result<PinnedComparisonResult> {
    LocalGit::guard_ref(pinned_base)?;
    let pinned_sha = git.rev_parse(pinned_base).await?;
    let head_sha = git.rev_parse("HEAD").await?;
    let current_branch = git
        .run_read(&["symbolic-ref", "--short", "HEAD"])
        .await
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "HEAD".to_string());

    let merge_base_sha = git
        .run_read(&["merge-base", &pinned_sha, &head_sha])
        .await?
        .trim()
        .to_string();

    let lr = git
        .run_read(&[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{pinned_sha}...{head_sha}"),
        ])
        .await?;
    let mut nums = lr.split_whitespace();
    let behind_pinned = nums.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let ahead_of_pinned = nums.next().and_then(|s| s.parse().ok()).unwrap_or(0);

    let files_raw = git
        .run_read(&[
            "diff",
            "--name-only",
            &format!("{merge_base_sha}..{head_sha}"),
        ])
        .await
        .unwrap_or_default();
    let changed_files = files_raw
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    Ok(PinnedComparisonResult {
        pinned_base: pinned_base.to_string(),
        pinned_sha,
        current_branch,
        head_sha,
        merge_base_sha,
        ahead_of_pinned,
        behind_pinned,
        changed_files,
    })
}

// ── OT-13.13: Show how branch filters affect visible merge ancestry ─────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlattenedMergeNote {
    pub merge_sha: String,
    pub short_sha: String,
    pub subject: String,
    pub hidden_parents: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchFilterAncestryImpact {
    pub filter_mode: String,
    pub total_all_commits: usize,
    pub visible_commits: usize,
    pub hidden_commit_count: usize,
    pub flattened_merges: Vec<FlattenedMergeNote>,
    pub explanation: String,
}

/// Analyze how a branch filter (`"all"`, `"head"`, or `"first_parent"`) affects
/// visible merge ancestry compared against the full `--all` commit graph.
pub async fn analyze_branch_filter_ancestry(
    git: &LocalGit,
    filter_mode: &str,
    limit: usize,
) -> Result<BranchFilterAncestryImpact> {
    let lim = limit.clamp(1, 500).to_string();
    let all_out = git
        .run_read(&["rev-list", "--all", "-n", &lim, "--format=%H\x1f%P\x1f%s"])
        .await?;
    let all_rows = parse_rev_parents(&all_out);

    let visible_out = match filter_mode {
        "first_parent" => {
            git.run_read(&[
                "rev-list",
                "--first-parent",
                "HEAD",
                "-n",
                &lim,
                "--format=%H\x1f%P\x1f%s",
            ])
            .await?
        }
        "head" => {
            git.run_read(&["rev-list", "HEAD", "-n", &lim, "--format=%H\x1f%P\x1f%s"])
                .await?
        }
        _ => all_out.clone(),
    };
    let visible_rows = parse_rev_parents(&visible_out);
    let visible_set: HashSet<&str> = visible_rows
        .iter()
        .map(|(sha, _, _)| sha.as_str())
        .collect();

    let mut flattened_merges = Vec::new();
    for (sha, parents, subject) in &visible_rows {
        if parents.len() > 1 {
            let hidden: Vec<String> = parents
                .iter()
                .filter(|p| !visible_set.contains(p.as_str()))
                .cloned()
                .collect();
            if !hidden.is_empty() {
                flattened_merges.push(FlattenedMergeNote {
                    merge_sha: sha.clone(),
                    short_sha: short_sha(sha).to_string(),
                    subject: subject.clone(),
                    hidden_parents: hidden,
                });
            }
        }
    }

    let total_all_commits = all_rows.len();
    let visible_commits = visible_rows.len();
    let hidden_commit_count = total_all_commits.saturating_sub(visible_commits);
    let explanation = match filter_mode {
        "first_parent" => format!(
            "First-parent filter shows {visible_commits} of {total_all_commits} commit(s) and collapses {} merge side-branch(es).",
            flattened_merges.len()
        ),
        "head" => format!(
            "Current-branch filter shows {visible_commits} of {total_all_commits} commit(s); {hidden_commit_count} commit(s) on sibling branches are hidden while merge ancestry of HEAD stays intact."
        ),
        _ => format!(
            "All-branches view shows full merge ancestry across {visible_commits} commit(s)."
        ),
    };

    Ok(BranchFilterAncestryImpact {
        filter_mode: filter_mode.to_string(),
        total_all_commits,
        visible_commits,
        hidden_commit_count,
        flattened_merges,
        explanation,
    })
}

fn parse_rev_parents(raw: &str) -> Vec<(String, Vec<String>, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.starts_with("commit ") || line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() < 3 {
            continue;
        }
        let sha = parts[0].to_string();
        let parents = parts[1].split_whitespace().map(ToOwned::to_owned).collect();
        let subject = parts[2].to_string();
        out.push((sha, parents, subject));
    }
    out
}

// ── OT-13.15: Offer semantic grouping of lockfile and manifest changes ──────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticChangeGroup {
    pub id: String,
    pub label: String,
    pub ecosystem: String,
    pub manifests: Vec<String>,
    pub lockfiles: Vec<String>,
    pub orphan_lockfiles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticManifestGrouping {
    pub dependency_groups: Vec<SemanticChangeGroup>,
    pub code_paths: Vec<String>,
    pub total_lockfiles: usize,
    pub total_manifests: usize,
}

fn manifest_ecosystem(file_name: &str) -> Option<(&'static str, bool)> {
    match file_name {
        "Cargo.toml" => Some(("rust", false)),
        "Cargo.lock" => Some(("rust", true)),
        "package.json" => Some(("node", false)),
        "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "bun.lock" | "bun.lockb" => {
            Some(("node", true))
        }
        "pyproject.toml" | "requirements.txt" | "Pipfile" => Some(("python", false)),
        "poetry.lock" | "uv.lock" | "Pipfile.lock" => Some(("python", true)),
        "go.mod" => Some(("go", false)),
        "go.sum" => Some(("go", true)),
        "Gemfile" => Some(("ruby", false)),
        "Gemfile.lock" => Some(("ruby", true)),
        "composer.json" => Some(("php", false)),
        "composer.lock" => Some(("php", true)),
        "Package.swift" => Some(("swift", false)),
        "Package.resolved" => Some(("swift", true)),
        _ => None,
    }
}

/// Group changed paths semantically by pairing manifests with their sibling
/// lockfiles per directory & ecosystem, while keeping regular source files separate.
pub fn group_manifest_and_lockfile_changes(paths: &[String]) -> SemanticManifestGrouping {
    #[derive(Default)]
    struct DependencyFiles {
        manifests: Vec<String>,
        lockfiles: Vec<String>,
    }
    let mut buckets: BTreeMap<_, DependencyFiles> = BTreeMap::new();
    let mut code_paths = Vec::new();
    let mut total_lockfiles = 0usize;
    let mut total_manifests = 0usize;

    let unique: BTreeSet<&String> = paths.iter().collect();
    for path in unique {
        let dir = parent_folder(path).to_string();
        let file = path.rsplit('/').next().unwrap_or(path.as_str());
        if let Some((eco, is_lock)) = manifest_ecosystem(file) {
            let entry = buckets.entry((dir, eco)).or_default();
            if is_lock {
                total_lockfiles += 1;
                entry.lockfiles.push(path.clone());
            } else {
                total_manifests += 1;
                entry.manifests.push(path.clone());
            }
        } else {
            code_paths.push(path.clone());
        }
    }

    let mut dependency_groups = Vec::new();
    for ((dir, eco), files) in buckets {
        let DependencyFiles {
            manifests,
            lockfiles,
        } = files;
        let orphan_lockfiles = if manifests.is_empty() {
            lockfiles.clone()
        } else {
            Vec::new()
        };
        let scope = if dir.is_empty() {
            "root".to_string()
        } else {
            dir.clone()
        };
        let label = format!("{eco} dependencies ({scope})");
        dependency_groups.push(SemanticChangeGroup {
            id: format!("{eco}:{scope}"),
            label,
            ecosystem: eco.to_string(),
            manifests,
            lockfiles,
            orphan_lockfiles,
        });
    }

    SemanticManifestGrouping {
        dependency_groups,
        code_paths,
        total_lockfiles,
        total_manifests,
    }
}

// ── OT-13.16: Copy only staged changes as a reviewable patch ────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedPatchExport {
    pub patch: String,
    pub staged_files: Vec<String>,
    pub excluded_unstaged_files: Vec<String>,
    pub excluded_untracked_files: Vec<String>,
    pub byte_len: usize,
    pub line_count: usize,
    pub is_empty: bool,
}

/// Export strictly the staged index changes (`git diff --cached`) as a reviewable
/// unified patch while reporting which unstaged and untracked files were excluded.
/// Read-only; never alters staging or working-tree files.
pub async fn export_staged_only_patch(git: &LocalGit) -> Result<StagedPatchExport> {
    let patch = git
        .run_read(&["diff", "--cached", "--no-ext-diff", "--binary"])
        .await?;
    let porcelain = git.run_read(&["status", "--porcelain=v1"]).await?;

    let mut staged_files = Vec::new();
    let mut excluded_unstaged_files = Vec::new();
    let mut excluded_untracked_files = Vec::new();

    for line in porcelain.lines().filter(|l| l.len() >= 4) {
        let bytes = line.as_bytes();
        let (x, y) = (bytes[0] as char, bytes[1] as char);
        let path = line[3..].trim().to_string();
        if x == '?' && y == '?' {
            excluded_untracked_files.push(path);
        } else {
            if x != ' ' {
                staged_files.push(path.clone());
            }
            if y != ' ' {
                excluded_unstaged_files.push(path);
            }
        }
    }

    let byte_len = patch.len();
    let line_count = if patch.is_empty() {
        0
    } else {
        patch.lines().count()
    };
    let is_empty = patch.trim().is_empty();

    Ok(StagedPatchExport {
        patch,
        staged_files,
        excluded_unstaged_files,
        excluded_untracked_files,
        byte_len,
        line_count,
        is_empty,
    })
}

// ── Shared porcelain helpers ────────────────────────────────────────────────

struct ParsedWorktreeRow {
    path: String,
    branch: Option<String>,
    locked: bool,
    lock_reason: Option<String>,
}

fn parse_worktree_porcelain(raw: &str) -> Vec<ParsedWorktreeRow> {
    let mut rows = Vec::new();
    let mut cur: Option<ParsedWorktreeRow> = None;

    for line in raw.lines() {
        if line.trim().is_empty() {
            if let Some(row) = cur.take() {
                rows.push(row);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(row) = cur.take() {
                rows.push(row);
            }
            cur = Some(ParsedWorktreeRow {
                path: path.trim().to_string(),
                branch: None,
                locked: false,
                lock_reason: None,
            });
        } else if let Some(row) = cur.as_mut() {
            if let Some(b) = line.strip_prefix("branch ") {
                row.branch = Some(
                    b.trim()
                        .strip_prefix("refs/heads/")
                        .unwrap_or(b.trim())
                        .to_string(),
                );
            } else if line == "locked" {
                row.locked = true;
            } else if let Some(reason) = line.strip_prefix("locked ") {
                row.locked = true;
                let trimmed = reason.trim();
                if !trimmed.is_empty() {
                    row.lock_reason = Some(trimmed.to_string());
                }
            }
        }
    }
    if let Some(row) = cur.take() {
        rows.push(row);
    }
    rows
}

fn short_sha(sha: &str) -> &str {
    sha.get(..8).unwrap_or(sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Otto Test")
            .env("GIT_AUTHOR_EMAIL", "otto@test.local")
            .env("GIT_COMMITTER_NAME", "Otto Test")
            .env("GIT_COMMITTER_EMAIL", "otto@test.local")
            .args(args);
        let out = cmd.output().expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo_with_dirty_state() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        run_git(&dir, &["init", "-q", "-b", "main"]);
        run_git(&dir, &["config", "user.name", "Otto Test"]);
        run_git(&dir, &["config", "user.email", "otto@test.local"]);
        run_git(&dir, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("base.txt"), "base\n").unwrap();
        run_git(&dir, &["add", "."]);
        run_git(&dir, &["commit", "-qm", "initial"]);
        (tmp, dir)
    }

    fn seed_unrelated_staged_and_unstaged(dir: &Path) {
        std::fs::write(dir.join("staged_keep.txt"), "staged-content\n").unwrap();
        run_git(dir, &["add", "staged_keep.txt"]);
        std::fs::write(dir.join("base.txt"), "base\nunstaged-edit\n").unwrap();
    }

    fn assert_unrelated_edits_intact(dir: &Path) {
        let staged = run_git(dir, &["diff", "--cached", "--name-only"]);
        assert!(staged.lines().any(|l| l == "staged_keep.txt"));
        assert_eq!(
            std::fs::read_to_string(dir.join("base.txt")).unwrap(),
            "base\nunstaged-edit\n"
        );
    }

    #[tokio::test]
    async fn ot_13_04_explains_squash_landed_branch_preserving_edits() {
        let (_tmp, dir) = init_repo_with_dirty_state();
        run_git(&dir, &["checkout", "-qb", "feat/squash"]);
        std::fs::write(dir.join("feature.txt"), "v1\n").unwrap();
        run_git(&dir, &["add", "feature.txt"]);
        run_git(&dir, &["commit", "-qm", "wip 1"]);
        std::fs::write(dir.join("feature.txt"), "v1\nv2\n").unwrap();
        run_git(&dir, &["add", "feature.txt"]);
        run_git(&dir, &["commit", "-qm", "wip 2"]);

        run_git(&dir, &["checkout", "-q", "main"]);
        run_git(&dir, &["merge", "--squash", "feat/squash"]);
        run_git(&dir, &["commit", "-qm", "feat: add feature (#42)"]);
        seed_unrelated_staged_and_unstaged(&dir);

        let git = LocalGit::new(&dir);
        let exp = explain_squash_landed_branch(&git, "feat/squash", "main")
            .await
            .unwrap();
        assert!(exp.landed);
        assert_eq!(exp.mechanism, BranchLandedMechanism::SquashMerge);
        assert!(exp.matching_base_commit_sha.is_some());
        assert_eq!(
            exp.matching_base_subject.as_deref(),
            Some("feat: add feature (#42)")
        );
        assert!(exp.reason.contains("Squash-merged"));
        assert_unrelated_edits_intact(&dir);
    }

    #[tokio::test]
    async fn ot_13_05_traces_file_renames_through_folder_moves() {
        let (_tmp, dir) = init_repo_with_dirty_state();
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/item.txt"), "line1\nline2\nline3\n").unwrap();
        run_git(&dir, &["add", "a/item.txt"]);
        run_git(&dir, &["commit", "-qm", "add item in a"]);

        std::fs::create_dir_all(dir.join("b/nested")).unwrap();
        run_git(&dir, &["mv", "a/item.txt", "b/nested/item_renamed.txt"]);
        run_git(&dir, &["commit", "-qm", "move to b/nested"]);
        seed_unrelated_staged_and_unstaged(&dir);

        let git = LocalGit::new(&dir);
        let trace = trace_file_renames(&git, "b/nested/item_renamed.txt", 50)
            .await
            .unwrap();
        assert_eq!(trace.rename_count, 1);
        assert_eq!(trace.folder_move_count, 1);
        assert!(trace.distinct_paths.contains(&"a/item.txt".to_string()));
        assert_unrelated_edits_intact(&dir);
    }

    #[tokio::test]
    async fn ot_13_06_compares_branches_excluding_cherry_picks() {
        let (_tmp, dir) = init_repo_with_dirty_state();
        run_git(&dir, &["checkout", "-qb", "feat/cherry"]);
        std::fs::write(dir.join("shared.txt"), "shared fix\n").unwrap();
        run_git(&dir, &["add", "shared.txt"]);
        run_git(&dir, &["commit", "-qm", "shared fix"]);
        let picked_sha = run_git(&dir, &["rev-parse", "HEAD"]);

        std::fs::write(dir.join("only_feat.txt"), "unique\n").unwrap();
        run_git(&dir, &["add", "only_feat.txt"]);
        run_git(&dir, &["commit", "-qm", "unique feature"]);

        run_git(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("main_diverge.txt"), "main work\n").unwrap();
        run_git(&dir, &["add", "main_diverge.txt"]);
        run_git(&dir, &["commit", "-qm", "main diverge"]);
        run_git(&dir, &["cherry-pick", &picked_sha]);
        seed_unrelated_staged_and_unstaged(&dir);

        let git = LocalGit::new(&dir);
        let cmp = compare_branches_excluding_cherry_picks(&git, "main", "feat/cherry")
            .await
            .unwrap();
        assert_eq!(cmp.unique_to_head.len(), 1);
        assert_eq!(cmp.unique_to_head[0].subject, "unique feature");
        assert!(!cmp.excluded_cherry_picks.is_empty());
        assert_unrelated_edits_intact(&dir);
    }

    #[tokio::test]
    async fn ot_13_09_10_11_12_13_15_16_read_only_insights_preserve_edits() {
        let (_tmp, dir) = init_repo_with_dirty_state();
        let wt_dir = dir.parent().unwrap().join("wt-agent");
        run_git(
            &dir,
            &[
                "worktree",
                "add",
                "-b",
                "otto/subagent/abc123",
                wt_dir.to_str().unwrap(),
            ],
        );
        run_git(
            &dir,
            &[
                "worktree",
                "lock",
                "--reason",
                "otto-agent:abc123-full",
                wt_dir.to_str().unwrap(),
            ],
        );
        std::fs::create_dir_all(wt_dir.join("target")).unwrap();
        std::fs::write(wt_dir.join("target/artifact.bin"), vec![42u8; 4096]).unwrap();

        seed_unrelated_staged_and_unstaged(&dir);
        let git = LocalGit::new(&dir);

        let usage = measure_worktree_build_disk_usage(&git, &[]).await.unwrap();
        assert!(usage.iter().any(|u| u.total_build_bytes >= 4096));

        let owners = link_locked_worktree_owners(
            &git,
            &[AgentWorktreeSession {
                session_id: "abc123-full".into(),
                agent_name: "Codex Worker".into(),
                provider: "codex".into(),
                status: "running".into(),
                worktree_path: wt_dir.to_string_lossy().into_owned(),
            }],
        )
        .await
        .unwrap();
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0].owner_agent_name.as_deref(), Some("Codex Worker"));
        assert!(!owners[0].is_orphaned_lock);

        let push_preview = preview_first_push_tracking(&git, Some("origin"), None)
            .await
            .unwrap();
        assert!(push_preview.will_set_upstream);
        assert_eq!(push_preview.tracking_ref, "origin/main");

        let pinned = resolve_pinned_comparison_base(&git, "main").await.unwrap();
        assert_eq!(pinned.current_branch, "main");

        let ancestry = analyze_branch_filter_ancestry(&git, "first_parent", 50)
            .await
            .unwrap();
        assert!(ancestry.visible_commits >= 1);

        let grouping = group_manifest_and_lockfile_changes(&[
            "Cargo.toml".into(),
            "Cargo.lock".into(),
            "ui/package-lock.json".into(),
            "src/main.rs".into(),
        ]);
        assert_eq!(grouping.dependency_groups.len(), 2);
        assert_eq!(grouping.code_paths, vec!["src/main.rs"]);

        let patch = export_staged_only_patch(&git).await.unwrap();
        assert!(patch.patch.contains("staged_keep.txt"));
        assert!(!patch.patch.contains("unstaged-edit"));
        assert!(patch
            .excluded_unstaged_files
            .contains(&"base.txt".to_string()));

        assert_unrelated_edits_intact(&dir);
    }

    #[tokio::test]
    async fn ot_13_05_trace_file_renames_page_resolves_pre_move_commits_on_page_two() {
        let (_tmp, dir) = init_repo_with_dirty_state();
        let git = LocalGit::new(&dir);

        // Commit 1 (pre-move): create `old_dir/item.txt`
        std::fs::create_dir_all(dir.join("old_dir")).unwrap();
        std::fs::write(dir.join("old_dir/item.txt"), "line1\nline2\nline3\nline4\n").unwrap();
        run_git(&dir, &["add", "old_dir/item.txt"]);
        run_git(&dir, &["commit", "-qm", "create old item"]);
        let pre_move_sha = run_git(&dir, &["rev-parse", "HEAD"]);

        // Commit 2: move to `new_dir/item.txt`
        std::fs::create_dir_all(dir.join("new_dir")).unwrap();
        run_git(&dir, &["mv", "old_dir/item.txt", "new_dir/item.txt"]);
        run_git(&dir, &["commit", "-qm", "move item to new_dir"]);
        let move_sha = run_git(&dir, &["rev-parse", "HEAD"]);

        // Commits 3..5: enough subsequent edits so pre-move commit lands on page 2 (limit=2, skip=2).
        for i in 1..=3 {
            std::fs::write(
                dir.join("new_dir/item.txt"),
                format!("line1\nline2\nline3\nline4\nedit {i}\n"),
            )
            .unwrap();
            run_git(&dir, &["add", "new_dir/item.txt"]);
            run_git(&dir, &["commit", "-qm", &format!("post-move edit {i}")]);
        }

        let page1 = trace_file_renames_page(&git, "new_dir/item.txt", 2, 0)
            .await
            .unwrap();
        assert_eq!(page1.steps.len(), 2);
        assert!(page1.steps.iter().all(|s| s.sha != pre_move_sha));

        let page2 = trace_file_renames_page(&git, "new_dir/item.txt", 3, 2)
            .await
            .unwrap();
        let move_step = page2
            .steps
            .iter()
            .find(|s| s.sha == move_sha)
            .expect("page 2 contains move commit");
        assert_eq!(move_step.previous_path.as_deref(), Some("old_dir/item.txt"));
        assert_eq!(move_step.path, "new_dir/item.txt");

        let pre_step = page2
            .steps
            .iter()
            .find(|s| s.sha == pre_move_sha)
            .expect("page 2 contains pre-move commit");
        assert_eq!(pre_step.path, "old_dir/item.txt");
    }
}
