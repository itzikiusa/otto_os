//! Changed files of a Remote SSH folder (`GET /ide/fs/git-changes`), so the project tree can
//! point to them. Local folders are registered repositories: `/repos/{id}/status` serves them
//! (and their watcher pushes changes).
//!
//! One read-only `git status` limited to the folder asked for, with the same hardened config
//! and broad-root refusal as the `HEAD` baseline reader next door.

use std::path::Path;
use std::time::Duration;

use otto_core::{Error, Result};

use crate::types::{IdeGitChange, IdeGitChangesResp};

use super::git_base::{normalize_git_rel_path, resolve_ssh_git_toplevel_and_rel, ssh_git_env};
use super::path_resolve::resolve_remote_in_roots;
use super::ssh_exec::ExecLimits;
use super::{ResolvedTarget, TargetManager};

const SSH_GIT_CHANGES_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CHANGES_BYTES: usize = 2 * 1024 * 1024;
/// Files listed; past it the answer says `truncated`.
const MAX_CHANGES: usize = 5_000;

pub(super) async fn read_git_changes_for_target(
    mgr: &TargetManager,
    target: &ResolvedTarget,
    path: &str,
) -> Result<IdeGitChangesResp> {
    let ResolvedTarget::Ssh {
        root,
        additional_roots,
        ..
    } = target
    else {
        return Err(Error::Invalid(
            "git changes are for remote folders; a local one has /repos/{id}/status".into(),
        ));
    };
    let (dir, _) = resolve_remote_in_roots(root, additional_roots, path)?;
    let dir = dir.trim_end_matches('/').to_string();
    // The baseline reader takes a file: any name inside the folder finds the folder's repository.
    let probe = format!("{dir}/.git-changes");
    let Some((toplevel, _)) = resolve_ssh_git_toplevel_and_rel(mgr, target, &probe).await? else {
        return Ok(IdeGitChangesResp::default());
    };
    let args: Vec<String> = [
        "-C",
        dir.as_str(),
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        // Never enter a submodule: its own filters could run.
        "--ignore-submodules=dirty",
        "--",
        ".",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    let out = mgr
        .exec_command_capped(
            target,
            "git",
            &args,
            None,
            &ssh_git_env(),
            ExecLimits {
                timeout: SSH_GIT_CHANGES_TIMEOUT,
                stdout_cap: MAX_CHANGES_BYTES,
                stderr_cap: 8 * 1024,
            },
        )
        .await?;
    // A cut-off listing may end the process early: what was read still counts.
    if out.exit_code != 0 && !out.stdout_truncated {
        return Err(Error::Upstream(format!(
            "remote git status failed: {}",
            out.stderr.trim()
        )));
    }
    let (changes, over) = parse_porcelain_z(&out.stdout, out.stdout_truncated);
    Ok(IdeGitChangesResp {
        in_repo: true,
        repo_root: Some(toplevel),
        changes,
        truncated: over || out.stdout_truncated,
    })
}

/// `XY path NUL`, a rename or copy followed by `old path NUL`. `cut`: the text may end inside
/// a record, so the last one is dropped.
fn parse_porcelain_z(text: &str, cut: bool) -> (Vec<IdeGitChange>, bool) {
    let mut records: Vec<&str> = text.split('\0').collect();
    // The text after the last NUL: empty, or a record cut short.
    records.pop();
    if cut {
        records.pop();
    }
    let mut out = Vec::new();
    let mut it = records.into_iter();
    while let Some(rec) = it.next() {
        let bytes = rec.as_bytes();
        if bytes.len() < 4 || bytes[2] != b' ' {
            continue;
        }
        let (x, y) = (bytes[0], bytes[1]);
        let orig = matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C');
        let orig_path = if orig { it.next() } else { None };
        // `XY ` is ASCII, so byte 3 is a character boundary.
        let Some(path) = normalize_git_rel_path(Path::new(&rec[3..])) else {
            continue;
        };
        if out.len() >= MAX_CHANGES {
            return (out, true);
        }
        let kind = change_kind(x, y);
        out.push(IdeGitChange {
            path,
            orig_path: orig_path
                .filter(|_| kind == "renamed")
                .map(ToString::to_string),
            kind: kind.to_string(),
            staged: !matches!(x, b' ' | b'?'),
            unstaged: y != b' ',
            xy: [x, y]
                .iter()
                .map(|&c| if c == b' ' { '.' } else { char::from(c) })
                .collect(),
        });
    }
    (out, false)
}

fn change_kind(x: u8, y: u8) -> &'static str {
    match (x, y) {
        (b'?', _) => "untracked",
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => "conflicted",
        (b'R', _) | (_, b'R') => "renamed",
        (b'D', _) | (_, b'D') => "deleted",
        (b'A' | b'C', _) | (_, b'A' | b'C') => "added",
        _ => "modified",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_records_name_the_exact_files() {
        let text = " M api/handler.go\0?? new dir/a b.txt\0R  now.txt\0then.txt\0 D gone.txt\0MD both.txt\0UU clash.txt\0A  added.txt\0";
        let (changes, over) = parse_porcelain_z(text, false);
        assert!(!over);
        let seen: Vec<(&str, &str, Option<&str>, &str)> = changes
            .iter()
            .map(|c| {
                (
                    c.path.as_str(),
                    c.kind.as_str(),
                    c.orig_path.as_deref(),
                    c.xy.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                ("api/handler.go", "modified", None, ".M"),
                ("new dir/a b.txt", "untracked", None, "??"),
                ("now.txt", "renamed", Some("then.txt"), "R."),
                ("gone.txt", "deleted", None, ".D"),
                ("both.txt", "deleted", None, "MD"),
                ("clash.txt", "conflicted", None, "UU"),
                ("added.txt", "added", None, "A."),
            ]
        );
        assert!(!changes[0].staged && changes[0].unstaged);
        assert!(!changes[1].staged && changes[1].unstaged);
        assert!(changes[2].staged && !changes[2].unstaged);
    }

    #[test]
    fn a_cut_listing_drops_its_last_record() {
        let (changes, _) = parse_porcelain_z(" M a.txt\0 M b.t", true);
        assert!(changes.is_empty());
        let (changes, _) = parse_porcelain_z(" M a.txt\0 M b.txt\0 M c", true);
        assert_eq!(changes.len(), 1);
        let (none, over) = parse_porcelain_z("", false);
        assert!(none.is_empty() && !over);
    }
}
