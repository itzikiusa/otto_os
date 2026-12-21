//! Read-only conflict, stash, bisect, commit-identity, and reflog recovery
//! intelligence (Pass 5: OT-13.17 .. OT-13.25).
//!
//! Every inspection routine avoids mutating `HEAD`, the index, or working-tree
//! files. The single durable state helper (`OT-13.19`) stores only a tiny JSON
//! pointer inside `<git_dir>/otto-branch-recovery/last_unresolved.json`.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::local::{LocalGit, SpawnClass};

const LAST_UNRESOLVED_SUBDIR: &str = "otto-branch-recovery";
const LAST_UNRESOLVED_FILE: &str = "last_unresolved.json";

// ── OT-13.17: Mark whitespace-only conflict regions during resolution ───────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhitespaceDiffKind {
    Indentation,
    InternalSpacing,
    TrailingSpaces,
    LineEndings,
    BlankLines,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictRegionWhitespaceAnalysis {
    pub region_index: usize,
    pub whitespace_only: bool,
    pub kinds: Vec<WhitespaceDiffKind>,
    pub summary: String,
}

fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

fn strip_all_ws(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|l| {
            strip_cr(l)
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// Analyze a single conflict region's `ours` and `theirs` lines to determine
/// whether the conflict is strictly whitespace-only and why.
pub fn analyze_conflict_region_whitespace(
    region_index: usize,
    ours: &[String],
    theirs: &[String],
) -> ConflictRegionWhitespaceAnalysis {
    if ours == theirs {
        return ConflictRegionWhitespaceAnalysis {
            region_index,
            whitespace_only: true,
            kinds: Vec::new(),
            summary: "Identical content on both sides.".to_string(),
        };
    }

    let ours_norm = strip_all_ws(ours);
    let theirs_norm = strip_all_ws(theirs);
    if ours_norm != theirs_norm {
        return ConflictRegionWhitespaceAnalysis {
            region_index,
            whitespace_only: false,
            kinds: Vec::new(),
            summary: "Substantive content differences on both sides.".to_string(),
        };
    }

    let mut kinds = Vec::new();
    let ours_crlf = ours.iter().any(|l| l.ends_with('\r'));
    let theirs_crlf = theirs.iter().any(|l| l.ends_with('\r'));
    if ours_crlf != theirs_crlf {
        kinds.push(WhitespaceDiffKind::LineEndings);
    }

    let ours_non_blank: Vec<&str> = ours
        .iter()
        .map(|l| strip_cr(l))
        .filter(|l| !l.trim().is_empty())
        .collect();
    let theirs_non_blank: Vec<&str> = theirs
        .iter()
        .map(|l| strip_cr(l))
        .filter(|l| !l.trim().is_empty())
        .collect();
    if ours.len() != theirs.len()
        || (ours.len() - ours_non_blank.len()) != (theirs.len() - theirs_non_blank.len())
    {
        kinds.push(WhitespaceDiffKind::BlankLines);
    }

    if ours_non_blank.len() == theirs_non_blank.len() {
        let mut indent_diff = false;
        let mut internal_diff = false;
        let mut trailing_diff = false;
        for (a, b) in ours_non_blank.iter().zip(theirs_non_blank.iter()) {
            let a_lead = a.len() - a.trim_start().len();
            let b_lead = b.len() - b.trim_start().len();
            if a[..a_lead] != b[..b_lead] {
                indent_diff = true;
            }
            if a.trim() != b.trim() {
                internal_diff = true;
            }
            let a_trail = a.len() - a.trim_end().len();
            let b_trail = b.len() - b.trim_end().len();
            if a[a.len() - a_trail..] != b[b.len() - b_trail..] {
                trailing_diff = true;
            }
        }
        if indent_diff {
            kinds.push(WhitespaceDiffKind::Indentation);
        }
        if internal_diff {
            kinds.push(WhitespaceDiffKind::InternalSpacing);
        }
        if trailing_diff {
            kinds.push(WhitespaceDiffKind::TrailingSpaces);
        }
    }

    if kinds.is_empty() {
        kinds.push(WhitespaceDiffKind::InternalSpacing);
    }

    let labels: Vec<&str> = kinds
        .iter()
        .map(|k| match k {
            WhitespaceDiffKind::Indentation => "indentation",
            WhitespaceDiffKind::InternalSpacing => "internal spacing",
            WhitespaceDiffKind::TrailingSpaces => "trailing whitespace",
            WhitespaceDiffKind::LineEndings => "line endings (CRLF/LF)",
            WhitespaceDiffKind::BlankLines => "blank lines",
        })
        .collect();

    ConflictRegionWhitespaceAnalysis {
        region_index,
        whitespace_only: true,
        kinds,
        summary: format!("Whitespace-only conflict ({}).", labels.join(", ")),
    }
}

/// Parse standard 2-way or diff3 conflict markers from text and classify each
/// conflict region as whitespace-only or substantive.
pub fn classify_whitespace_conflict_regions(
    content: &str,
) -> Vec<ConflictRegionWhitespaceAnalysis> {
    let mut results = Vec::new();
    let mut in_conflict = false;
    let mut section = 0u8; // 0 = ours, 1 = base, 2 = theirs
    let mut ours = Vec::new();
    let mut theirs = Vec::new();
    let mut region_index = 0usize;

    for raw_line in content.split('\n') {
        let trimmed = strip_cr(raw_line);
        if trimmed.starts_with("<<<<<<<") {
            in_conflict = true;
            section = 0;
            ours.clear();
            theirs.clear();
        } else if in_conflict && trimmed.starts_with("|||||||") {
            section = 1;
        } else if in_conflict && trimmed.starts_with("=======") {
            section = 2;
        } else if in_conflict && trimmed.starts_with(">>>>>>>") {
            region_index += 1;
            results.push(analyze_conflict_region_whitespace(
                region_index,
                &ours,
                &theirs,
            ));
            in_conflict = false;
            ours.clear();
            theirs.clear();
        } else if in_conflict {
            match section {
                0 => ours.push(raw_line.to_string()),
                2 => theirs.push(raw_line.to_string()),
                _ => {}
            }
        }
    }
    results
}

// ── OT-13.18: Explain the common ancestor used for each conflict ────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictAncestorExplanation {
    pub path: String,
    pub operation: String,
    pub has_common_ancestor: bool,
    pub is_criss_cross: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor_short_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor_subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor_author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage1_blob_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage2_blob_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage3_blob_sha: Option<String>,
    pub explanation: String,
}

/// Explain which common ancestor Git selected for a conflicted file by reading
/// unmerged index stages (`git ls-files -u`) and `git merge-base --all`.
pub async fn explain_conflict_common_ancestor(
    git: &LocalGit,
    path: &str,
) -> Result<ConflictAncestorExplanation> {
    LocalGit::guard_path(path)?;
    let ls_out = git
        .run_read(&["ls-files", "-u", "--", path])
        .await
        .unwrap_or_default();

    let (mut stage1, mut stage2, mut stage3) = (None, None, None);
    for line in ls_out.lines() {
        let Some((meta, _)) = line.split_once('\t') else {
            continue;
        };
        let parts: Vec<&str> = meta.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        match parts[2] {
            "1" => stage1 = Some(parts[1].to_string()),
            "2" => stage2 = Some(parts[1].to_string()),
            "3" => stage3 = Some(parts[1].to_string()),
            _ => {}
        }
    }

    let git_dir = resolve_git_dir(git).await?;
    let rebase_ref: Option<String> = if git_dir.join("REBASE_HEAD").exists() {
        Some("REBASE_HEAD".to_string())
    } else if let Ok(sha) =
        tokio::fs::read_to_string(git_dir.join("rebase-merge/stopped-sha")).await
    {
        let trimmed = sha.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    } else if let Ok(sha) =
        tokio::fs::read_to_string(git_dir.join("rebase-apply/original-commit")).await
    {
        let trimmed = sha.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    } else {
        None
    };

    let (operation, candidate_bases, is_criss_cross) = if git_dir.join("MERGE_HEAD").exists() {
        let bases = git
            .run_read(&["merge-base", "--all", "HEAD", "MERGE_HEAD"])
            .await
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        let cc = bases.len() > 1;
        ("merge".to_string(), bases, cc)
    } else if git_dir.join("CHERRY_PICK_HEAD").exists() {
        // Git cherry-pick applies `CHERRY_PICK_HEAD^..CHERRY_PICK_HEAD` onto HEAD,
        // so the 3-way conflict base (stage 1) comes from the parent of
        // CHERRY_PICK_HEAD — NOT `merge-base HEAD CHERRY_PICK_HEAD` (OT-13.18).
        let parents = git
            .run_read(&["rev-parse", "CHERRY_PICK_HEAD^@"])
            .await
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        ("cherry_pick".to_string(), parents, false)
    } else if git_dir.join("REVERT_HEAD").exists() {
        // Git revert applies `REVERT_HEAD..REVERT_HEAD^` onto HEAD, so stage 1
        // comes from `REVERT_HEAD` itself (OT-13.18).
        let rev = git
            .run_read(&["rev-parse", "--verify", "REVERT_HEAD^{commit}"])
            .await
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect::<Vec<_>>();
        ("revert".to_string(), rev, false)
    } else if let Some(ref replay_ref) = rebase_ref {
        // Git rebase replays `replay_ref` (`REBASE_HEAD`) onto the new base, so
        // stage 1 comes from `replay_ref^` (the replayed commit's parent, OT-13.18).
        let spec = format!("{replay_ref}^@");
        let parents = git
            .run_read(&["rev-parse", &spec])
            .await
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        ("rebase".to_string(), parents, false)
    } else {
        ("working_conflict".to_string(), Vec::new(), false)
    };

    let has_common_ancestor = stage1.is_some();

    // Verify candidate base commit(s) against the file's actual stage-1 blob
    // so we never mislabel an unrelated commit (or a branch merge-base on an
    // add/add conflict) as the file's common ancestor (OT-13.18).
    let mut verified_ancestor_sha: Option<String> = None;
    if let Some(ref s1) = stage1 {
        for cand in &candidate_bases {
            let blob_spec = format!("{cand}:{path}");
            if let Ok(oid) = git.run_read(&["rev-parse", "--verify", &blob_spec]).await {
                if oid.trim().eq_ignore_ascii_case(s1) {
                    verified_ancestor_sha = Some(cand.clone());
                    break;
                }
            }
        }
        // Handle renames: the stage-1 blob may live under a previous path in `cand`.
        if verified_ancestor_sha.is_none() {
            for cand in &candidate_bases {
                if let Ok(tree) = git.run_read(&["ls-tree", "-r", cand]).await {
                    let matched = tree.lines().any(|line| {
                        line.split_once('\t')
                            .and_then(|(meta, _)| meta.split_whitespace().nth(2))
                            .is_some_and(|oid| oid.eq_ignore_ascii_case(s1))
                    });
                    if matched {
                        verified_ancestor_sha = Some(cand.clone());
                        break;
                    }
                }
            }
        }
        // Criss-cross recursive merges synthesize a virtual base blob that may
        // not match either individual merge-base commit; keep the primary SHA
        // only when `is_criss_cross` is true.
        if verified_ancestor_sha.is_none() && is_criss_cross {
            verified_ancestor_sha = candidate_bases.first().cloned();
        }
    }

    let ancestor_sha = if has_common_ancestor {
        verified_ancestor_sha
    } else {
        None
    };

    let (ancestor_short_sha, ancestor_subject, ancestor_author) =
        if let Some(ref sha) = ancestor_sha {
            let meta = git
                .run_read(&["log", "-1", "--format=%h\x1f%s\x1f%an", sha])
                .await
                .unwrap_or_default();
            let parts: Vec<&str> = meta.trim().split('\x1f').collect();
            if parts.len() >= 3 {
                (
                    Some(parts[0].to_string()),
                    Some(parts[1].to_string()),
                    Some(parts[2].to_string()),
                )
            } else {
                (Some(short_sha(sha).to_string()), None, None)
            }
        } else {
            (None, None, None)
        };

    let explanation = if !has_common_ancestor && stage2.is_some() && stage3.is_some() {
        format!(
            "Add/Add conflict on `{path}`: no common ancestor (stage 1) exists because both sides added this path independently."
        )
    } else if is_criss_cross {
        format!(
            "Criss-cross {operation} on `{path}`: Git found {} candidate merge bases and synthesized a virtual recursive base (showing primary {}).",
            candidate_bases.len(),
            ancestor_short_sha.as_deref().unwrap_or("unknown")
        )
    } else if let Some(ref short) = ancestor_short_sha {
        let subj = ancestor_subject.as_deref().unwrap_or("");
        let role = match operation.as_str() {
            "cherry_pick" => "cherry-picked commit parent",
            "rebase" => "replayed commit parent",
            "revert" => "commit being reverted",
            _ => "common ancestor",
        };
        format!(
            "Verified {role} for `{path}` during {operation} is commit {short} (“{subj}”), matching index stage-1 blob {}.",
            stage1.as_deref().map(short_sha).unwrap_or("absent")
        )
    } else if let Some(ref s1) = stage1 {
        format!(
            "Common ancestor for `{path}` is index stage-1 blob {} (stage-1 blob did not match a single candidate commit directly).",
            short_sha(s1)
        )
    } else {
        format!("No unmerged index stages recorded for `{path}`.")
    };

    Ok(ConflictAncestorExplanation {
        path: path.to_string(),
        operation,
        has_common_ancestor,
        is_criss_cross,
        ancestor_sha,
        ancestor_short_sha,
        ancestor_subject,
        ancestor_author,
        stage1_blob_sha: stage1,
        stage2_blob_sha: stage2,
        stage3_blob_sha: stage3,
        explanation,
    })
}

// ── OT-13.19: Reopen the last unresolved file after restarting Otto ─────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastUnresolvedConflictState {
    pub operation_key: String,
    pub path: String,
    pub saved_at_ms: u64,
}

async fn last_unresolved_file_path(git: &LocalGit) -> Result<PathBuf> {
    let git_dir = resolve_git_dir(git).await?;
    Ok(git_dir
        .join(LAST_UNRESOLVED_SUBDIR)
        .join(LAST_UNRESOLVED_FILE))
}

/// Persist the last unresolved conflict file path inside `<git_dir>` so Otto
/// can reopen it cleanly after an app restart without altering staged/unstaged edits.
pub async fn record_last_unresolved_conflict(
    git: &LocalGit,
    operation_key: &str,
    path: &str,
    saved_at_ms: u64,
) -> Result<()> {
    LocalGit::guard_path(path)?;
    let target = last_unresolved_file_path(git).await?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Internal(format!("create recovery state dir: {e}")))?;
    }
    let state = LastUnresolvedConflictState {
        operation_key: operation_key.to_string(),
        path: path.to_string(),
        saved_at_ms,
    };
    let bytes = serde_json::to_vec_pretty(&state)
        .map_err(|e| Error::Internal(format!("serialize last unresolved state: {e}")))?;
    std::fs::write(&target, bytes)
        .map_err(|e| Error::Internal(format!("write last unresolved state: {e}")))?;
    Ok(())
}

/// Load the previously saved last unresolved conflict file path (if present).
pub async fn load_last_unresolved_conflict(
    git: &LocalGit,
) -> Result<Option<LastUnresolvedConflictState>> {
    let target = last_unresolved_file_path(git).await?;
    if !target.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&target)
        .map_err(|e| Error::Internal(format!("read last unresolved state: {e}")))?;
    Ok(serde_json::from_str(&raw).ok())
}

/// Pick which unresolved file to reopen on startup: returns the saved path if
/// it still appears in `unresolved_files` for the same operation, otherwise the
/// first remaining unresolved file.
pub fn resolve_reopen_conflict_target(
    saved: Option<&LastUnresolvedConflictState>,
    operation_key: &str,
    unresolved_files: &[String],
) -> Option<String> {
    if let Some(s) = saved {
        if s.operation_key == operation_key && unresolved_files.iter().any(|p| p == &s.path) {
            return Some(s.path.clone());
        }
    }
    unresolved_files.first().cloned()
}

// ── OT-13.20: Show which stash entries refer to removed paths ───────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashRemovedPathsEntry {
    pub stash_ref: String,
    pub stash_sha: String,
    pub message: String,
    pub total_files: usize,
    pub removed_in_head: Vec<String>,
    pub removed_in_worktree: Vec<String>,
    pub surviving_paths: Vec<String>,
    pub has_removed_paths: bool,
    pub summary: String,
}

/// Inspect all stashes in the repository and identify which ones refer to file
/// paths that have since been removed from `HEAD` or the working tree.
pub async fn inspect_stash_removed_paths(git: &LocalGit) -> Result<Vec<StashRemovedPathsEntry>> {
    let list_raw = git
        .run_read(&["stash", "list", "--format=%gd\x1f%H\x1f%gs"])
        .await
        .unwrap_or_default();

    let head_tree_raw = git
        .run_read(&["ls-tree", "-r", "--name-only", "HEAD"])
        .await
        .unwrap_or_default();
    let head_paths: HashSet<&str> = head_tree_raw.lines().collect();

    let mut out = Vec::new();
    for line in list_raw.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() < 3 {
            continue;
        }
        let stash_ref = parts[0].to_string();
        let stash_sha = parts[1].to_string();
        let message = parts[2].to_string();

        let files_raw = git
            .run_read(&[
                "stash",
                "show",
                "--name-status",
                "--include-untracked",
                &stash_sha,
            ])
            .await
            .unwrap_or_default();

        let mut removed_in_head = Vec::new();
        let mut removed_in_worktree = Vec::new();
        let mut surviving_paths = Vec::new();
        let mut seen = BTreeSet::new();

        for f_line in files_raw.lines().filter(|l| !l.trim().is_empty()) {
            let cols: Vec<&str> = f_line.split('\t').collect();
            if cols.len() < 2 {
                continue;
            }
            let status = cols[0];
            let path = cols.last().copied().unwrap_or("").trim();
            if path.is_empty() || !seen.insert(path.to_string()) {
                continue;
            }
            // Newly added/untracked stash paths aren't expected to exist in HEAD.
            let was_existing_file = !status.starts_with('A') && status != "??";
            let exists_in_head = head_paths.contains(path);
            let exists_in_wt = git.path().join(path).exists();

            if was_existing_file && !exists_in_head {
                removed_in_head.push(path.to_string());
            }
            if was_existing_file && !exists_in_wt {
                removed_in_worktree.push(path.to_string());
            }
            if exists_in_head || exists_in_wt || !was_existing_file {
                surviving_paths.push(path.to_string());
            }
        }

        let total_files = seen.len();
        let has_removed_paths = !removed_in_head.is_empty() || !removed_in_worktree.is_empty();
        let summary = if has_removed_paths {
            format!(
                "{} path(s) in {stash_ref} were removed from HEAD/worktree ({}).",
                removed_in_head.len().max(removed_in_worktree.len()),
                if !removed_in_head.is_empty() {
                    removed_in_head.join(", ")
                } else {
                    removed_in_worktree.join(", ")
                }
            )
        } else {
            format!("All {total_files} path(s) in {stash_ref} still match current tree.")
        };

        out.push(StashRemovedPathsEntry {
            stash_ref,
            stash_sha,
            message,
            total_files,
            removed_in_head,
            removed_in_worktree,
            surviving_paths,
            has_removed_paths,
            summary,
        });
    }
    Ok(out)
}

// ── OT-13.21: Compare a stash against its original base and current branch ──

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashDualComparison {
    pub stash_sha: String,
    pub original_base_sha: String,
    pub original_base_subject: String,
    pub current_head_sha: String,
    pub current_branch: String,
    pub same_base: bool,
    pub commits_diverged_from_base: usize,
    pub vs_original_base_files: Vec<String>,
    pub vs_current_head_files: Vec<String>,
    pub drifting_paths: Vec<String>,
    pub clean_apply_likely: bool,
    pub summary: String,
}

/// Compare a stash commit against BOTH its original base (`<sha>^1`) and the
/// current `HEAD` without applying, popping, or touching working-tree edits.
pub async fn compare_stash_against_base_and_current(
    git: &LocalGit,
    stash_ref_or_sha: &str,
) -> Result<StashDualComparison> {
    LocalGit::guard_ref(stash_ref_or_sha)?;
    let stash_sha = git.rev_parse(stash_ref_or_sha).await?;
    let original_base_sha = git.rev_parse(&format!("{stash_sha}^1")).await?;
    let current_head_sha = git.rev_parse("HEAD").await?;
    let current_branch = git
        .run_read(&["symbolic-ref", "--short", "HEAD"])
        .await
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "HEAD".to_string());
    let original_base_subject = git
        .run_read(&["log", "-1", "--format=%s", &original_base_sha])
        .await
        .unwrap_or_default()
        .trim()
        .to_string();

    let same_base = original_base_sha == current_head_sha;
    let commits_diverged_from_base = if same_base {
        0
    } else {
        git.run_read(&[
            "rev-list",
            "--count",
            &format!("{original_base_sha}...{current_head_sha}"),
        ])
        .await
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0)
    };

    let vs_original_base_files = diff_name_only(git, &original_base_sha, &stash_sha).await;
    let vs_current_head_files = diff_name_only(git, &current_head_sha, &stash_sha).await;

    // Files changed between original base and current HEAD that overlap with the stash.
    let branch_changed = if same_base {
        HashSet::new()
    } else {
        diff_name_only(git, &original_base_sha, &current_head_sha)
            .await
            .into_iter()
            .collect::<HashSet<_>>()
    };
    let drifting_paths: Vec<String> = vs_original_base_files
        .iter()
        .filter(|p| branch_changed.contains(p.as_str()))
        .cloned()
        .collect();

    let clean_apply_likely = drifting_paths.is_empty();
    let summary = if same_base {
        format!(
            "Stash base ({}) matches current `{current_branch}` HEAD; {} file(s) changed.",
            short_sha(&original_base_sha),
            vs_original_base_files.len()
        )
    } else if drifting_paths.is_empty() {
        format!(
            "Current `{current_branch}` diverged by {commits_diverged_from_base} commit(s) from stash base {}, but none touch the stash's {} file(s).",
            short_sha(&original_base_sha),
            vs_original_base_files.len()
        )
    } else {
        format!(
            "{} stash path(s) ({}) also changed between original base {} and current `{current_branch}` — review before applying.",
            drifting_paths.len(),
            drifting_paths.join(", "),
            short_sha(&original_base_sha)
        )
    };

    Ok(StashDualComparison {
        stash_sha,
        original_base_sha,
        original_base_subject,
        current_head_sha,
        current_branch,
        same_base,
        commits_diverged_from_base,
        vs_original_base_files,
        vs_current_head_files,
        drifting_paths,
        clean_apply_likely,
        summary,
    })
}

async fn diff_name_only(git: &LocalGit, a: &str, b: &str) -> Vec<String> {
    git.run_read(&["diff", "--name-only", a, b])
        .await
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

// ── OT-13.22: Estimate remaining bisect rounds after skipped commits ────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BisectSkipEstimate {
    pub total_candidates: usize,
    pub skipped_commits: usize,
    pub testable_candidates: usize,
    pub min_rounds: usize,
    pub worst_case_rounds: usize,
    pub ambiguous_culprit_range: bool,
    pub summary: String,
}

/// Estimate remaining bisect rounds accounting for skipped commits.
/// When every remaining candidate has been skipped (`testable_candidates <= 1`
/// while `skipped_commits > 0`), reports an ambiguous culprit range.
pub fn estimate_bisect_rounds_after_skips(
    total_candidates: usize,
    skipped_commits: usize,
) -> BisectSkipEstimate {
    let clamped_skips = skipped_commits.min(total_candidates);
    let testable_candidates = total_candidates.saturating_sub(clamped_skips);

    let min_rounds = ceil_log2(testable_candidates);
    // Skipped commits skew the midpoint selection; add 1 extra worst-case round
    // whenever skips represent > 20% of the remaining search window and testable > 1.
    let skew_penalty =
        if testable_candidates > 1 && clamped_skips.saturating_mul(5) >= total_candidates {
            1
        } else {
            0
        };
    let worst_case_rounds = min_rounds.saturating_add(skew_penalty);
    let ambiguous_culprit_range = clamped_skips > 0 && testable_candidates <= 1;

    let summary = if total_candidates == 0 {
        "Bisect range is exhausted.".to_string()
    } else if ambiguous_culprit_range {
        format!(
            "Only skipped commits remain ({clamped_skips} skipped out of {total_candidates}): the first bad commit is ambiguous within that skipped range."
        )
    } else if clamped_skips == 0 {
        format!(
            "~{min_rounds} round(s) remaining across {testable_candidates} candidate commit(s)."
        )
    } else if min_rounds == worst_case_rounds {
        format!(
            "~{min_rounds} round(s) remaining across {testable_candidates} testable candidate(s) ({clamped_skips} skipped)."
        )
    } else {
        format!(
            "{min_rounds}–{worst_case_rounds} round(s) remaining across {testable_candidates} testable candidate(s) ({clamped_skips} skipped; midpoint skew possible)."
        )
    };

    BisectSkipEstimate {
        total_candidates,
        skipped_commits: clamped_skips,
        testable_candidates,
        min_rounds,
        worst_case_rounds,
        ambiguous_culprit_range,
        summary,
    }
}

fn ceil_log2(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let mut rounds = 0usize;
    let mut span = n - 1;
    while span > 0 {
        rounds += 1;
        span >>= 1;
    }
    rounds
}

// ── OT-13.23: Track test environment changes between bisect candidates ──────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BisectEnvChangeItem {
    pub path: String,
    pub status: String,
    pub category: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BisectEnvironmentDiff {
    pub from_sha: String,
    pub to_sha: String,
    pub env_changes: Vec<BisectEnvChangeItem>,
    pub requires_reinstall_or_rebuild: bool,
    pub summary: String,
}

fn classify_env_path(path: &str) -> Option<&'static str> {
    let file = path.rsplit('/').next().unwrap_or(path);
    match file {
        "Cargo.lock" | "Cargo.toml" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock"
        | "package.json" | "go.mod" | "go.sum" | "poetry.lock" | "uv.lock" | "requirements.txt" => {
            Some("dependencies")
        }
        "rust-toolchain.toml"
        | "rust-toolchain"
        | ".nvmrc"
        | ".node-version"
        | ".python-version"
        | ".tool-versions"
        | "Dockerfile"
        | "docker-compose.yml" => Some("toolchain"),
        ".env.example" | "Makefile" | "justfile" | "vitest.config.ts" | "playwright.config.ts" => {
            Some("test_config")
        }
        _ if path.contains("migrations/") || path.ends_with(".sql") => Some("schema"),
        _ => None,
    }
}

/// Diff two bisect candidate SHAs to flag dependency, toolchain, test-config,
/// or schema changes that could invalidate test results between bisect steps.
pub async fn track_bisect_environment_changes(
    git: &LocalGit,
    from_sha: &str,
    to_sha: &str,
) -> Result<BisectEnvironmentDiff> {
    LocalGit::guard_ref(from_sha)?;
    LocalGit::guard_ref(to_sha)?;
    let from_full = git.rev_parse(from_sha).await?;
    let to_full = git.rev_parse(to_sha).await?;
    let raw = git
        .run_read(&["diff", "--name-status", &from_full, &to_full])
        .await?;

    let mut env_changes = Vec::new();
    let mut categories = BTreeSet::new();
    let mut seen_paths = HashSet::new();

    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 2 {
            continue;
        }
        let status = cols[0].to_string();
        // On renames/copies (`R100\told\tnew`), classify BOTH origin and destination
        // so removing an active toolchain file via rename (e.g. `.nvmrc` -> `archived.txt`)
        // is never missed.
        let candidates: Vec<&str> =
            if (status.starts_with('R') || status.starts_with('C')) && cols.len() >= 3 {
                vec![cols[1].trim(), cols[2].trim()]
            } else {
                vec![cols.last().copied().unwrap_or("").trim()]
            };
        for path in candidates {
            if path.is_empty() {
                continue;
            }
            if let Some(cat) = classify_env_path(path) {
                if seen_paths.insert(path.to_string()) {
                    categories.insert(cat);
                    env_changes.push(BisectEnvChangeItem {
                        path: path.to_string(),
                        status: status.clone(),
                        category: cat.to_string(),
                    });
                }
            }
        }
    }

    let requires_reinstall_or_rebuild = !env_changes.is_empty();
    let summary = if env_changes.is_empty() {
        format!(
            "No test-environment files changed between {} and {}.",
            short_sha(&from_full),
            short_sha(&to_full)
        )
    } else {
        let cat_list: Vec<&str> = categories.into_iter().collect();
        format!(
            "Test environment changed between {} and {} ({} file(s): {}). Re-sync dependencies/toolchain before marking good/bad.",
            short_sha(&from_full),
            short_sha(&to_full),
            env_changes.len(),
            cat_list.join(", ")
        )
    };

    Ok(BisectEnvironmentDiff {
        from_sha: from_full,
        to_sha: to_full,
        env_changes,
        requires_reinstall_or_rebuild,
        summary,
    })
}

// ── OT-13.24: Expose effective author identity before signing a commit ──────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveCommitIdentity {
    pub author_name: String,
    pub author_email: String,
    pub author_source: String,
    pub committer_name: String,
    pub committer_email: String,
    pub signing_enabled: bool,
    pub signing_format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_key_source: Option<String>,
    pub warnings: Vec<String>,
}

fn parse_git_ident(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let (Some(lt), Some(gt)) = (trimmed.find('<'), trimmed.find('>')) {
        if lt < gt {
            return (
                trimmed[..lt].trim().to_string(),
                trimmed[lt + 1..gt].trim().to_string(),
            );
        }
    }
    (trimmed.to_string(), String::new())
}

async fn config_with_origin(git: &LocalGit, key: &str) -> Option<(String, String)> {
    let (ok, stdout, _, _) = git
        .run_raw_class(
            &["config", "--show-scope", "--show-origin", "--get", key],
            &[],
            SpawnClass::LocalRead,
        )
        .await
        .ok()?;
    if !ok {
        return None;
    }
    let line = stdout.lines().next()?.trim();
    let cols: Vec<&str> = line.split('\t').collect();
    if cols.len() >= 3 {
        Some((cols[2].to_string(), format!("{} ({})", cols[0], cols[1])))
    } else if cols.len() == 2 {
        Some((cols[1].to_string(), cols[0].to_string()))
    } else {
        Some((line.to_string(), "git config".to_string()))
    }
}

/// Inspect the exact effective author, committer, and signing configuration
/// Git will use before signing a commit (honoring local/global/includeIf config
/// and environment overrides).
pub async fn inspect_effective_commit_identity(git: &LocalGit) -> Result<EffectiveCommitIdentity> {
    inspect_effective_commit_identity_for_context(git, false).await
}

/// Context-aware variant of [`inspect_effective_commit_identity`]: when
/// `amend` is `true`, preserves `HEAD`'s existing author identity (matching
/// `git commit --amend`) while reporting the live committer/signer separately.
pub async fn inspect_effective_commit_identity_for_context(
    git: &LocalGit,
    amend: bool,
) -> Result<EffectiveCommitIdentity> {
    let author_raw = git
        .run_read(&["var", "GIT_AUTHOR_IDENT"])
        .await
        .unwrap_or_default();
    let committer_raw = git
        .run_read(&["var", "GIT_COMMITTER_IDENT"])
        .await
        .unwrap_or_default();
    let (mut author_name, mut author_email) = parse_git_ident(&author_raw);
    let (committer_name, committer_email) = parse_git_ident(&committer_raw);

    let name_cfg = config_with_origin(git, "user.name").await;
    let email_cfg = config_with_origin(git, "user.email").await;
    if author_name.is_empty() {
        if let Some((v, _)) = &name_cfg {
            author_name = v.clone();
        }
    }
    if author_email.is_empty() {
        if let Some((v, _)) = &email_cfg {
            author_email = v.clone();
        }
    }

    let mut author_source = if std::env::var_os("GIT_AUTHOR_EMAIL").is_some()
        || std::env::var_os("GIT_AUTHOR_NAME").is_some()
    {
        "environment override (GIT_AUTHOR_*)".to_string()
    } else {
        email_cfg
            .as_ref()
            .or(name_cfg.as_ref())
            .map(|(_, src)| src.clone())
            .unwrap_or_else(|| "environment / default".to_string())
    };

    if amend {
        if let Ok(head_author) = git
            .run_read(&["log", "-1", "--format=%an\x1f%ae", "HEAD"])
            .await
        {
            let mut parts = head_author.trim().split('\x1f');
            if let (Some(hn), Some(he)) = (parts.next(), parts.next()) {
                if !hn.is_empty() || !he.is_empty() {
                    author_name = hn.to_string();
                    author_email = he.to_string();
                    author_source = "preserved from HEAD (amend)".to_string();
                }
            }
        }
    }

    let gpgsign_cfg = config_with_origin(git, "commit.gpgsign").await;
    let signing_enabled = gpgsign_cfg
        .as_ref()
        .map(|(v, _)| v.eq_ignore_ascii_case("true") || v == "1" || v.eq_ignore_ascii_case("yes"))
        .unwrap_or(false);
    let signing_format = config_with_origin(git, "gpg.format")
        .await
        .map(|(v, _)| v)
        .unwrap_or_else(|| "openpgp".to_string());
    let key_cfg = config_with_origin(git, "user.signingkey").await;
    let signing_key = key_cfg.as_ref().map(|(v, _)| v.clone());
    let signing_key_source = key_cfg.map(|(_, src)| src);

    let mut warnings = Vec::new();
    if author_name.is_empty() || author_email.is_empty() {
        warnings.push("Author name or email is incomplete; Git may reject the commit.".into());
    }
    if signing_enabled && signing_key.is_none() {
        warnings.push(
            "Commit signing is enabled, but user.signingkey is unset — Git will rely on the default key for this email."
                .into(),
        );
    }
    if !committer_email.is_empty() && !author_email.is_empty() && committer_email != author_email {
        warnings.push(format!(
            "Author email ({author_email}) differs from committer email ({committer_email})."
        ));
    }

    Ok(EffectiveCommitIdentity {
        author_name,
        author_email,
        author_source,
        committer_name,
        committer_email,
        signing_enabled,
        signing_format,
        signing_key,
        signing_key_source,
        warnings,
    })
}

// ── OT-13.25: Find unreachable local work through a read-only reflog view ───

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreachableReflogEntry {
    pub sha: String,
    pub short_sha: String,
    pub selector: String,
    pub action: String,
    pub subject: String,
    pub author: String,
    pub timestamp: i64,
    pub reachable_from_any_branch: bool,
    pub recovery_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadOnlyReflogScan {
    pub entries: Vec<UnreachableReflogEntry>,
    pub unreachable_count: usize,
    pub total_scanned: usize,
    /// SHAs whose reachability could not be conclusively verified (OT-13.25).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_shas: Vec<String>,
    /// True when every returned reflog entry had its reachability conclusively checked.
    #[serde(default = "default_true_reach")]
    pub reachability_complete: bool,
}

fn default_true_reach() -> bool {
    true
}

/// Scan `git reflog` read-only and identify commits that are no longer reachable
/// from any local branch, remote branch, tag, or HEAD, along with a safe
/// branch-creation recovery command.
pub async fn find_unreachable_reflog_work(
    git: &LocalGit,
    limit: usize,
) -> Result<ReadOnlyReflogScan> {
    find_unreachable_reflog_work_with_fast_limit(git, limit, 5000).await
}

/// Like [`find_unreachable_reflog_work`] with a configurable fast-closure cap:
/// entries not found in the fast `rev-list --max-count=<fast_limit>` window are
/// verified individually via `git rev-list --max-count=1 <sha> --not --branches --tags --remotes HEAD`
/// so deep reachable ancestors older than 5,000 commits are NEVER falsely marked
/// unreachable (OT-13.25).
pub async fn find_unreachable_reflog_work_with_fast_limit(
    git: &LocalGit,
    limit: usize,
    fast_limit: usize,
) -> Result<ReadOnlyReflogScan> {
    let lim = limit.clamp(1, 300).to_string();
    let raw = git
        .run_read(&[
            "reflog",
            "show",
            "-n",
            &lim,
            "--format=%H\x1f%h\x1f%gd\x1f%gs\x1f%s\x1f%an\x1f%at",
            "HEAD",
        ])
        .await
        .unwrap_or_default();

    // Fast path: recent commits reachable from any local branch, remote branch, tag, or HEAD.
    let fast_arg = format!("--max-count={}", fast_limit.max(1));
    let fast_raw = git
        .run_read(&[
            "rev-list",
            &fast_arg,
            "--branches",
            "--tags",
            "--remotes",
            "HEAD",
        ])
        .await
        .unwrap_or_default();
    let fast_reachable: HashSet<String> = fast_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    let mut entries = Vec::new();
    let mut seen_shas = HashSet::new();
    let mut unknown_shas = Vec::new();
    let mut total_scanned = 0usize;
    let mut unreachable_count = 0usize;

    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() < 7 {
            continue;
        }
        total_scanned += 1;
        let sha = parts[0].to_string();
        if !seen_shas.insert(sha.clone()) {
            continue;
        }
        let short_sha = parts[1].to_string();
        let selector = parts[2].to_string();
        let action = parts[3].to_string();
        let subject = parts[4].to_string();
        let author = parts[5].to_string();
        let timestamp = parts[6].parse::<i64>().unwrap_or(0);

        let reachable_from_any_branch = if fast_reachable.contains(&sha) {
            true
        } else if LocalGit::guard_ref(&sha).is_ok() {
            // Exact reachability check for deep ancestors beyond `fast_limit`:
            // `<sha> --not --branches --tags --remotes HEAD` outputs empty iff
            // `<sha>` is reachable from at least one live ref or HEAD.
            match git
                .run_read(&[
                    "rev-list",
                    "--max-count=1",
                    &sha,
                    "--not",
                    "--branches",
                    "--tags",
                    "--remotes",
                    "HEAD",
                ])
                .await
            {
                Ok(out) => out.trim().is_empty(),
                Err(_) => {
                    unknown_shas.push(sha.clone());
                    false
                }
            }
        } else {
            unknown_shas.push(sha.clone());
            false
        };

        if !reachable_from_any_branch && !unknown_shas.contains(&sha) {
            unreachable_count += 1;
        }
        let recovery_command = format!("git branch recovery/{short_sha} {sha}");
        entries.push(UnreachableReflogEntry {
            sha,
            short_sha,
            selector,
            action,
            subject,
            author,
            timestamp,
            reachable_from_any_branch,
            recovery_command,
        });
    }

    let reachability_complete = unknown_shas.is_empty();
    Ok(ReadOnlyReflogScan {
        entries,
        unreachable_count,
        total_scanned,
        unknown_shas,
        reachability_complete,
    })
}

// ── Helpers ─────────────────────────────────────────────────────────────────

async fn resolve_git_dir(git: &LocalGit) -> Result<PathBuf> {
    let raw = git.run_read(&["rev-parse", "--git-dir"]).await?;
    let p = PathBuf::from(raw.trim());
    Ok(if p.is_absolute() {
        p
    } else {
        git.path().join(p)
    })
}

fn short_sha(sha: &str) -> &str {
    sha.get(..8).unwrap_or(sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Otto Author")
            .env("GIT_AUTHOR_EMAIL", "author@otto.local")
            .env("GIT_COMMITTER_NAME", "Otto Author")
            .env("GIT_COMMITTER_EMAIL", "author@otto.local")
            .args(args);
        let out = cmd.output().expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        run_git(&dir, &["init", "-q", "-b", "main"]);
        run_git(&dir, &["config", "user.name", "Otto Author"]);
        run_git(&dir, &["config", "user.email", "author@otto.local"]);
        run_git(&dir, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("base.txt"), "hello\n").unwrap();
        std::fs::write(dir.join("removed_later.txt"), "old\n").unwrap();
        run_git(&dir, &["add", "."]);
        run_git(&dir, &["commit", "-qm", "initial"]);
        (tmp, dir)
    }

    fn seed_unrelated(dir: &Path) {
        std::fs::write(dir.join("staged_keep.txt"), "keep-staged\n").unwrap();
        run_git(dir, &["add", "staged_keep.txt"]);
        std::fs::write(dir.join("base.txt"), "hello\nkeep-unstaged\n").unwrap();
    }

    fn assert_unrelated_intact(dir: &Path) {
        let staged = run_git(dir, &["diff", "--cached", "--name-only"]);
        assert!(staged.lines().any(|l| l == "staged_keep.txt"));
        assert_eq!(
            std::fs::read_to_string(dir.join("base.txt")).unwrap(),
            "hello\nkeep-unstaged\n"
        );
    }

    #[test]
    fn ot_13_17_classifies_whitespace_only_vs_substantive_conflicts() {
        let text = "\
<<<<<<< HEAD
  const x = 1;\x20\x20
=======
    const x = 1;
>>>>>>> feat
<<<<<<< HEAD
const y = 2;
=======
const y = 3;
>>>>>>> feat
<<<<<<< HEAD
x=1
=======
x = 1
>>>>>>> feat
<<<<<<< HEAD
x  = 1
=======
x = 1
>>>>>>> feat
";
        let res = classify_whitespace_conflict_regions(text);
        assert_eq!(res.len(), 4);
        assert!(res[0].whitespace_only);
        assert!(res[0].kinds.contains(&WhitespaceDiffKind::Indentation));
        assert!(res[0].kinds.contains(&WhitespaceDiffKind::TrailingSpaces));
        assert!(!res[1].whitespace_only);
        assert!(res[2].whitespace_only);
        assert!(res[2].kinds.contains(&WhitespaceDiffKind::InternalSpacing));
        assert!(!res[2].kinds.contains(&WhitespaceDiffKind::Indentation));
        assert!(res[3].whitespace_only);
        assert!(res[3].kinds.contains(&WhitespaceDiffKind::InternalSpacing));
        assert!(!res[3].kinds.contains(&WhitespaceDiffKind::Indentation));
    }

    #[tokio::test]
    async fn ot_13_18_and_19_explain_conflict_ancestor_and_persist_reopen() {
        let (_tmp, dir) = init_repo();
        run_git(&dir, &["checkout", "-qb", "feat/conflict"]);
        std::fs::write(dir.join("base.txt"), "from feat\n").unwrap();
        run_git(&dir, &["add", "base.txt"]);
        run_git(&dir, &["commit", "-qm", "feat edit"]);

        run_git(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("base.txt"), "from main\n").unwrap();
        run_git(&dir, &["add", "base.txt"]);
        run_git(&dir, &["commit", "-qm", "main edit"]);

        let status = Command::new("git")
            .current_dir(&dir)
            .args(["merge", "feat/conflict"])
            .output()
            .unwrap();
        assert!(!status.status.success());

        let git = LocalGit::new(&dir);
        let anc = explain_conflict_common_ancestor(&git, "base.txt")
            .await
            .unwrap();
        assert!(anc.has_common_ancestor);
        assert_eq!(anc.ancestor_subject.as_deref(), Some("initial"));
        assert!(anc.stage1_blob_sha.is_some());

        record_last_unresolved_conflict(&git, "merge:feat/conflict", "base.txt", 12345)
            .await
            .unwrap();
        let loaded = load_last_unresolved_conflict(&git).await.unwrap();
        let target = resolve_reopen_conflict_target(
            loaded.as_ref(),
            "merge:feat/conflict",
            &["other.txt".into(), "base.txt".into()],
        );
        assert_eq!(target.as_deref(), Some("base.txt"));
    }

    #[tokio::test]
    async fn ot_13_20_21_22_23_24_25_preserve_unrelated_edits() {
        let (_tmp, dir) = init_repo();
        // Create a stash touching removed_later.txt
        std::fs::write(dir.join("removed_later.txt"), "stashed edit\n").unwrap();
        run_git(&dir, &["stash", "push", "-m", "edit removed file"]);

        // Now remove removed_later.txt and also add an env file commit
        run_git(&dir, &["rm", "-q", "removed_later.txt"]);
        std::fs::write(dir.join("Cargo.lock"), "# v1\n").unwrap();
        run_git(&dir, &["add", "Cargo.lock"]);
        run_git(&dir, &["commit", "-qm", "remove file and add lock"]);
        let c1 = run_git(&dir, &["rev-parse", "HEAD"]);

        // Create a commit and then reset back so it becomes unreachable in reflog
        std::fs::write(dir.join("lost.txt"), "unreachable work\n").unwrap();
        run_git(&dir, &["add", "lost.txt"]);
        run_git(&dir, &["commit", "-qm", "lost work commit"]);
        let lost_sha = run_git(&dir, &["rev-parse", "HEAD"]);
        run_git(&dir, &["reset", "--hard", &c1]);

        std::fs::write(dir.join("Cargo.lock"), "# v2\n").unwrap();
        run_git(&dir, &["add", "Cargo.lock"]);
        run_git(&dir, &["commit", "-qm", "bump lock"]);
        let c2 = run_git(&dir, &["rev-parse", "HEAD"]);

        // Rename `.nvmrc` -> `archived.txt` on a separate commit pair to verify origin classification.
        std::fs::write(dir.join(".nvmrc"), "20.11.0\n").unwrap();
        run_git(&dir, &["add", ".nvmrc"]);
        run_git(&dir, &["commit", "-qm", "add nvmrc"]);
        let c_nvm_before = run_git(&dir, &["rev-parse", "HEAD"]);
        run_git(&dir, &["mv", ".nvmrc", "archived.txt"]);
        run_git(&dir, &["commit", "-qm", "archive nvmrc"]);
        let c_nvm_after = run_git(&dir, &["rev-parse", "HEAD"]);

        // Commit authored by someone else so amend identity test verifies author != committer.
        std::fs::write(dir.join("other.txt"), "by bob\n").unwrap();
        run_git(&dir, &["add", "other.txt"]);
        let out_bob = Command::new("git")
            .current_dir(&dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "Bob Original")
            .env("GIT_AUTHOR_EMAIL", "bob@otto.local")
            .env("GIT_COMMITTER_NAME", "Otto Author")
            .env("GIT_COMMITTER_EMAIL", "author@otto.local")
            .args(["commit", "-qm", "bob commit", "--no-gpg-sign"])
            .output()
            .unwrap();
        assert!(out_bob.status.success());

        run_git(&dir, &["config", "commit.gpgsign", "true"]);
        run_git(&dir, &["config", "gpg.format", "ssh"]);
        run_git(
            &dir,
            &["config", "user.signingkey", "~/.ssh/id_ed25519.pub"],
        );

        seed_unrelated(&dir);
        let git = LocalGit::new(&dir);

        // OT-13.20
        let removed = inspect_stash_removed_paths(&git).await.unwrap();
        assert_eq!(removed.len(), 1);
        assert!(removed[0].has_removed_paths);
        assert!(removed[0]
            .removed_in_head
            .contains(&"removed_later.txt".to_string()));

        // OT-13.21
        let dual = compare_stash_against_base_and_current(&git, "stash@{0}")
            .await
            .unwrap();
        assert!(!dual.same_base);
        assert!(dual
            .drifting_paths
            .contains(&"removed_later.txt".to_string()));

        // OT-13.22
        let est = estimate_bisect_rounds_after_skips(16, 4);
        assert_eq!(est.testable_candidates, 12);
        assert_eq!(est.min_rounds, 4);
        assert!(!est.ambiguous_culprit_range);
        let amb = estimate_bisect_rounds_after_skips(4, 3);
        assert!(amb.ambiguous_culprit_range);

        // OT-13.23 (including rename removing an active toolchain file)
        let env_diff = track_bisect_environment_changes(&git, &c1, &c2)
            .await
            .unwrap();
        assert!(env_diff.requires_reinstall_or_rebuild);
        assert_eq!(env_diff.env_changes[0].path, "Cargo.lock");

        let rename_env = track_bisect_environment_changes(&git, &c_nvm_before, &c_nvm_after)
            .await
            .unwrap();
        assert!(rename_env.requires_reinstall_or_rebuild);
        assert!(rename_env
            .env_changes
            .iter()
            .any(|c| c.path == ".nvmrc" && c.category == "toolchain"));

        // OT-13.24 (including amend preserving original author while committer differs)
        let ident = inspect_effective_commit_identity(&git).await.unwrap();
        assert_eq!(ident.author_name, "Otto Author");
        assert_eq!(ident.author_email, "author@otto.local");
        assert!(ident.signing_enabled);
        assert_eq!(ident.signing_format, "ssh");
        assert_eq!(ident.signing_key.as_deref(), Some("~/.ssh/id_ed25519.pub"));

        let amend_ident = inspect_effective_commit_identity_for_context(&git, true)
            .await
            .unwrap();
        assert_eq!(amend_ident.author_name, "Bob Original");
        assert_eq!(amend_ident.author_email, "bob@otto.local");
        assert!(amend_ident.author_source.contains("amend"));
        assert_eq!(amend_ident.committer_email, "author@otto.local");

        // OT-13.25
        let reflog = find_unreachable_reflog_work(&git, 50).await.unwrap();
        assert!(reflog
            .entries
            .iter()
            .any(|e| e.sha == lost_sha && !e.reachable_from_any_branch));
        // Ordinary ancestor c1 IS reachable from main!
        assert!(reflog
            .entries
            .iter()
            .any(|e| e.sha == c1 && e.reachable_from_any_branch));

        assert_unrelated_intact(&dir);
    }

    #[tokio::test]
    async fn ot_13_18_operation_specific_conflict_base_for_cherry_pick_rebase_revert_and_add_add() {
        let (_tmp, dir) = init_repo();
        let git = LocalGit::new(&dir);

        // Shared ancestor A (`initial`).
        let commit_a = run_git(&dir, &["rev-parse", "HEAD"]);

        // Create branch `topic` from A -> commit P (modifies `base.txt`) -> commit C (modifies `base.txt` again).
        run_git(&dir, &["checkout", "-qb", "topic"]);
        std::fs::write(dir.join("base.txt"), "parent P version\n").unwrap();
        run_git(&dir, &["add", "base.txt"]);
        run_git(&dir, &["commit", "-qm", "parent P"]);
        let commit_p = run_git(&dir, &["rev-parse", "HEAD"]);

        std::fs::write(dir.join("base.txt"), "commit C version\n").unwrap();
        run_git(&dir, &["add", "base.txt"]);
        run_git(&dir, &["commit", "-qm", "commit C"]);
        let commit_c = run_git(&dir, &["rev-parse", "HEAD"]);

        // Advance `main` from A with a conflicting edit to `base.txt`.
        run_git(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("base.txt"), "main diverged version\n").unwrap();
        run_git(&dir, &["add", "base.txt"]);
        run_git(&dir, &["commit", "-qm", "main diverged"]);

        // 1. Cherry-pick C onto main: stage 1 comes from P (NOT shared merge-base A!).
        let cp_out = otto_git_cmd::test_git()
            .current_dir(&dir)
            .args(["cherry-pick", &commit_c])
            .output()
            .unwrap();
        assert!(!cp_out.status.success(), "cherry-pick C must conflict");
        let cp_anc = explain_conflict_common_ancestor(&git, "base.txt")
            .await
            .unwrap();
        assert_eq!(cp_anc.operation, "cherry_pick");
        assert!(cp_anc.has_common_ancestor);
        assert_eq!(cp_anc.ancestor_sha.as_deref(), Some(commit_p.as_str()));
        assert_ne!(cp_anc.ancestor_sha.as_deref(), Some(commit_a.as_str()));
        assert_eq!(cp_anc.ancestor_subject.as_deref(), Some("parent P"));
        run_git(&dir, &["cherry-pick", "--abort"]);

        // 2. Rebase `topic` onto `main`: when replaying P or C, stage 1 matches the replayed commit's parent.
        run_git(&dir, &["checkout", "-q", "topic"]);
        let rb_out = otto_git_cmd::test_git()
            .current_dir(&dir)
            .args(["rebase", "main"])
            .output()
            .unwrap();
        assert!(!rb_out.status.success(), "rebase must conflict");
        let rb_anc = explain_conflict_common_ancestor(&git, "base.txt")
            .await
            .unwrap();
        assert_eq!(rb_anc.operation, "rebase");
        assert!(rb_anc.has_common_ancestor);
        // First conflicting commit on `topic` is P whose parent is A; verify stage-1 blob matches.
        assert_eq!(rb_anc.ancestor_sha.as_deref(), Some(commit_a.as_str()));
        run_git(&dir, &["rebase", "--abort"]);

        // 3. Revert commit P on `topic` (where C edited `base.txt` after P): stage 1 comes from P itself!
        let rv_out = otto_git_cmd::test_git()
            .current_dir(&dir)
            .args(["revert", &commit_p])
            .output()
            .unwrap();
        assert!(!rv_out.status.success(), "revert P must conflict with C");
        let rv_anc = explain_conflict_common_ancestor(&git, "base.txt")
            .await
            .unwrap();
        assert_eq!(rv_anc.operation, "revert");
        assert!(rv_anc.has_common_ancestor);
        assert_eq!(rv_anc.ancestor_sha.as_deref(), Some(commit_p.as_str()));
        run_git(&dir, &["revert", "--abort"]);

        // 4. Add/Add merge conflict: both branches independently add `both_added.txt`.
        std::fs::write(dir.join("both_added.txt"), "topic added\n").unwrap();
        run_git(&dir, &["add", "both_added.txt"]);
        run_git(&dir, &["commit", "-qm", "topic adds both_added"]);
        run_git(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("both_added.txt"), "main added\n").unwrap();
        run_git(&dir, &["add", "both_added.txt"]);
        run_git(&dir, &["commit", "-qm", "main adds both_added"]);
        let add_out = otto_git_cmd::test_git()
            .current_dir(&dir)
            .args(["merge", "topic"])
            .output()
            .unwrap();
        assert!(!add_out.status.success());
        let add_anc = explain_conflict_common_ancestor(&git, "both_added.txt")
            .await
            .unwrap();
        assert!(!add_anc.has_common_ancestor);
        assert!(add_anc.stage1_blob_sha.is_none());
        assert!(add_anc.ancestor_sha.is_none());
        run_git(&dir, &["merge", "--abort"]);
    }

    #[tokio::test]
    async fn ot_13_25_recent_reflog_entry_pointing_beyond_fast_closure_is_still_reachable() {
        let (_tmp, dir) = init_repo();
        let git = LocalGit::new(&dir);

        let deep_ancestor = run_git(&dir, &["rev-parse", "HEAD"]);
        // Build 15 commits on top of `deep_ancestor`, then test with `fast_limit = 5`
        // (mirroring an ancestor older than 5,000 commits in a deep repository).
        for i in 1..=15 {
            std::fs::write(dir.join("history.txt"), format!("step {i}\n")).unwrap();
            run_git(&dir, &["add", "history.txt"]);
            run_git(&dir, &["commit", "-qm", &format!("step {i}")]);
        }

        // Check out `deep_ancestor` and return to `main`, creating a recent reflog entry
        // pointing deep into history.
        run_git(&dir, &["checkout", "-q", &deep_ancestor]);
        run_git(&dir, &["checkout", "-q", "main"]);

        // Also create one genuinely abandoned commit so we verify unreachable still works.
        run_git(&dir, &["checkout", "-qb", "temp-lost"]);
        std::fs::write(dir.join("lost_deep.txt"), "abandoned\n").unwrap();
        run_git(&dir, &["add", "lost_deep.txt"]);
        run_git(&dir, &["commit", "-qm", "abandoned work"]);
        let lost_sha = run_git(&dir, &["rev-parse", "HEAD"]);
        run_git(&dir, &["checkout", "-q", "main"]);
        run_git(&dir, &["branch", "-D", "temp-lost"]);

        let scan = find_unreachable_reflog_work_with_fast_limit(&git, 50, 5)
            .await
            .unwrap();
        assert!(scan.reachability_complete);
        assert!(scan.unknown_shas.is_empty());

        let deep_entry = scan
            .entries
            .iter()
            .find(|e| e.sha == deep_ancestor)
            .expect("deep ancestor present in reflog");
        assert!(
            deep_entry.reachable_from_any_branch,
            "deep ancestor reachable from main must NOT be marked unreachable"
        );

        let lost_entry = scan
            .entries
            .iter()
            .find(|e| e.sha == lost_sha)
            .expect("abandoned commit present in reflog");
        assert!(!lost_entry.reachable_from_any_branch);
    }
}
