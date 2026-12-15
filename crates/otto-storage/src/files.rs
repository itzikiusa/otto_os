//! The file side of Settings → Storage: sizes of the data dir's entries, and
//! entries old enough to clean. Blocking IO throughout — callers run it on the
//! blocking pool. Symlinks are never followed: a link is sized and removed as
//! the link itself, never what it points at.
#![allow(clippy::disallowed_methods)] // sync by contract: every caller is a spawn_blocking closure

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::Gone;

pub struct FsSizes {
    /// Every top-level entry of the data dir with its bytes on disk.
    pub top: Vec<(String, u64)>,
    /// The bytes of each claimed path (relative to the data dir).
    pub paths: HashMap<String, u64>,
}

pub fn measure(dir: &Path, claimed: &[&str]) -> FsSizes {
    // Group claimed paths into top-level direct claims and nested claims keyed
    // by their first path component so every nested subtree is walked once.
    let mut nested_by_top: HashMap<&str, Vec<(PathBuf, usize)>> = HashMap::new();
    let mut direct_by_top: HashMap<&str, usize> = HashMap::new();
    let mut totals = vec![0u64; claimed.len()];

    for (idx, p) in claimed.iter().enumerate() {
        match p.split_once('/') {
            Some((first, _)) => {
                nested_by_top
                    .entry(first)
                    .or_default()
                    .push((dir.join(p), idx));
            }
            None => {
                direct_by_top.insert(*p, idx);
            }
        }
    }

    let mut top: Vec<(String, u64)> = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let entry_path = entry.path();
        let bytes = if let Some(nested) = nested_by_top.remove(name.as_str()) {
            let targets: HashMap<PathBuf, usize> = nested.into_iter().collect();
            walk_claiming(&entry_path, &targets, &mut totals)
        } else {
            walk(&entry_path).bytes
        };
        if let Some(&idx) = direct_by_top.get(name.as_str()) {
            totals[idx] = bytes;
        }
        top.push((name, bytes));
    }

    let paths = claimed
        .iter()
        .enumerate()
        .map(|(idx, p)| ((*p).to_string(), totals[idx]))
        .collect();
    FsSizes { top, paths }
}

/// Walk `root` once, accumulating both its total allocated bytes and the exact
/// bytes of any disjoint claimed descendant paths in `targets`.
fn walk_claiming(root: &Path, targets: &HashMap<PathBuf, usize>, totals: &mut [u64]) -> u64 {
    let mut total = 0u64;
    let mut stack: Vec<(PathBuf, Option<usize>)> = vec![(root.to_path_buf(), None)];
    while let Some((p, active)) = stack.pop() {
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let bytes = m.blocks() * 512;
        total += bytes;
        let bucket = active.or_else(|| targets.get(&p).copied());
        if let Some(idx) = bucket {
            totals[idx] += bytes;
        }
        if m.is_dir() {
            stack.extend(
                std::fs::read_dir(&p)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| (e.path(), bucket)),
            );
        }
    }
    total
}

#[derive(Default)]
pub struct Tree {
    /// Allocated bytes (`st_blocks`), so sparse and compressed files count
    /// what they really take.
    pub bytes: u64,
    pub files: u64,
    /// The newest modification time of the entry or anything inside it.
    pub newest: Option<SystemTime>,
}

/// Size, file count and newest mtime of `p` and everything under it (a
/// missing path is empty).
pub fn walk(p: &Path) -> Tree {
    let mut t = Tree::default();
    let mut stack = vec![p.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        t.bytes += m.blocks() * 512;
        if let Ok(mt) = m.modified() {
            t.newest = Some(t.newest.map_or(mt, |n| n.max(mt)));
        }
        if m.is_dir() {
            stack.extend(
                std::fs::read_dir(&p)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path()),
            );
        } else {
            t.files += 1;
        }
    }
    t
}

/// Entries under `rel_paths` (a folder's children, or the file itself)
/// whose newest mtime — anywhere inside — is before `cutoff`. An entry with
/// anything modified since stays whole.
pub fn old_entries(dir: &Path, rel_paths: &[&str], cutoff: SystemTime) -> Vec<Gone> {
    let mut out = Vec::new();
    for rel in rel_paths {
        let base = dir.join(rel);
        let Ok(m) = std::fs::symlink_metadata(&base) else {
            continue;
        };
        let entries: Vec<PathBuf> = if m.is_dir() {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&base)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .collect();
            v.sort();
            v
        } else {
            vec![base]
        };
        for e in entries {
            let t = walk(&e);
            if t.newest.is_none_or(|n| n >= cutoff) {
                continue;
            }
            out.push(gone(dir, &e, &t));
        }
    }
    out
}

fn gone(dir: &Path, p: &Path, t: &Tree) -> Gone {
    let is_dir = std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    Gone {
        kind: if is_dir { "folder" } else { "file" },
        what: p
            .strip_prefix(dir)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned(),
        count: t.files,
        bytes: t.bytes,
    }
}

/// Keep the flow runs whose worktree folder is gone, and list their
/// evidence folders.
pub fn flow_folders(dir: &Path, ids: Vec<String>) -> (Vec<String>, Vec<Gone>) {
    let (evidence, worktrees) = (
        dir.join(super::FLOW_EVIDENCE),
        dir.join(super::FLOW_WORKTREES),
    );
    let ids: Vec<String> = ids
        .into_iter()
        .filter(|id| std::fs::symlink_metadata(worktrees.join(id)).is_err())
        .collect();
    let folders = ids
        .iter()
        .map(|id| evidence.join(id))
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .map(|p| gone(dir, &p, &walk(&p)))
        .collect();
    (ids, folders)
}

/// Remove what [`old_entries`] / [`flow_folders`] listed (paths relative to
/// `dir`). A failure is logged and the rest still goes.
pub fn remove(dir: &Path, gone: &[Gone]) {
    for g in gone {
        let p = dir.join(&g.what);
        let res = if g.kind == "folder" {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
        if let Err(e) = res {
            tracing::warn!("storage: could not remove {}: {e}", p.display());
        }
    }
}
