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
    /// `<provider>/<project>` bundles under the agent context root, labelled
    /// with their last use ([`measure_context`]).
    pub context: Vec<(String, u64)>,
    /// Otto's `otto-*` entries in the system temp dir ([`measure_prefixed`]).
    pub temp: Vec<(String, u64)>,
}

/// A real (not symlinked) directory's entries that are real directories.
fn real_subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // `file_type` does not follow a link: a symlinked folder is skipped.
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            out.push((e.file_name().to_string_lossy().into_owned(), e.path()));
        }
    }
    out
}

/// Size of every `<provider>/<project>` bundle under `root` (the agent
/// context root), labelled `provider/project · last used N d ago`. Last use
/// is the bundle's `.otto-cwd` marker (rewritten on every provision), else
/// the newest change inside. Read-only; symlinks are never followed.
pub fn measure_context(root: &Path, now: SystemTime) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    if !std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return out;
    }
    for (provider, pdir) in real_subdirs(root) {
        for (project, bdir) in real_subdirs(&pdir) {
            let t = walk(&bdir);
            let used = std::fs::symlink_metadata(bdir.join(".otto-cwd"))
                .and_then(|m| m.modified())
                .ok()
                .or(t.newest);
            let days = used
                .and_then(|u| now.duration_since(u).ok())
                .map_or(0, |d| d.as_secs() / 86_400);
            out.push((
                format!("{provider}/{project} · last used {days} d ago"),
                t.bytes,
            ));
        }
    }
    out
}

/// Size of every top-level entry of `dir` whose name starts with `prefix`
/// (each measured as itself: a symlink is sized as the link).
pub fn measure_prefixed(dir: &Path, prefix: &str) -> Vec<(String, u64)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(prefix)
                .then(|| (name, walk(&e.path()).bytes))
        })
        .collect()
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

    let mut top: Vec<(String, u64)> = Vec::with_capacity(claimed.len());
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let entry_path = entry.path();
        let bytes = if let Some(nested) = nested_by_top.remove(name.as_str()) {
            let max_depth = nested
                .iter()
                .map(|(p, _)| p.components().count())
                .max()
                .unwrap_or(0);
            let targets: HashMap<PathBuf, usize> = nested.into_iter().collect();
            walk_claiming(&entry_path, &targets, max_depth, &mut totals)
        } else {
            walk(&entry_path).bytes
        };
        if let Some(&idx) = direct_by_top.get(name.as_str()) {
            if let Some(slot) = totals.get_mut(idx) {
                *slot = bytes;
            }
        }
        top.push((name, bytes));
    }

    let mut paths = HashMap::with_capacity(claimed.len());
    for (idx, p) in claimed.iter().enumerate() {
        paths.insert((*p).to_string(), totals[idx]);
    }
    FsSizes {
        top,
        paths,
        context: Vec::new(),
        temp: Vec::new(),
    }
}

/// Walk `root` once, accumulating both its total allocated bytes and the exact
/// bytes of any disjoint claimed descendant paths in `targets`.
fn walk_claiming(
    root: &Path,
    targets: &HashMap<PathBuf, usize>,
    max_target_depth: usize,
    totals: &mut [u64],
) -> u64 {
    let mut total = 0u64;
    let root_depth = root.components().count();
    let mut stack: Vec<(PathBuf, usize, Option<usize>)> = Vec::with_capacity(64);
    stack.push((root.to_path_buf(), root_depth, None));
    while let Some((p, depth, active)) = stack.pop() {
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let bytes = m.blocks().saturating_mul(512);
        total = total.saturating_add(bytes);
        let bucket = active.or_else(|| {
            if depth <= max_target_depth {
                targets.get(&p).copied()
            } else {
                None
            }
        });
        if let Some(idx) = bucket {
            if let Some(slot) = totals.get_mut(idx) {
                *slot = slot.saturating_add(bytes);
            }
        }
        if m.is_dir() {
            let next_depth = depth.saturating_add(1);
            stack.extend(
                std::fs::read_dir(&p)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| (e.path(), next_depth, bucket)),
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
    incomplete: bool,
    is_dir: bool,
}

/// Size, file count and newest mtime of `p` and everything under it (a
/// missing path is empty).
pub fn walk(p: &Path) -> Tree {
    let mut t = Tree::default();
    let Ok(root_meta) = std::fs::symlink_metadata(p) else {
        t.incomplete = true;
        return t;
    };
    t.is_dir = root_meta.is_dir();
    t.bytes = t
        .bytes
        .saturating_add(root_meta.blocks().saturating_mul(512));
    if let Ok(mt) = root_meta.modified() {
        t.newest = Some(mt);
    } else {
        t.incomplete = true;
    }
    if !t.is_dir {
        t.files = 1;
        return t;
    }
    let mut stack = Vec::with_capacity(64);
    match std::fs::read_dir(p) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(e) => stack.push(e.path()),
                    Err(_) => t.incomplete = true,
                }
            }
        }
        Err(_) => {
            t.incomplete = true;
            return t;
        }
    }
    while let Some(cur) = stack.pop() {
        let Ok(m) = std::fs::symlink_metadata(&cur) else {
            t.incomplete = true;
            continue;
        };
        t.bytes = t.bytes.saturating_add(m.blocks().saturating_mul(512));
        if let Ok(mt) = m.modified() {
            t.newest = Some(t.newest.map_or(mt, |n| n.max(mt)));
        } else {
            t.incomplete = true;
        }
        if m.is_dir() {
            let Ok(entries) = std::fs::read_dir(&cur) else {
                t.incomplete = true;
                continue;
            };
            for entry in entries {
                match entry {
                    Ok(e) => stack.push(e.path()),
                    Err(_) => t.incomplete = true,
                }
            }
        } else {
            t.files += 1;
        }
    }
    t
}

// symlink_metadata checks only the final component. A category may also
// have nested paths, whose parents must be real directories.
fn entry_metadata(dir: &Path, path: &Path) -> std::io::Result<std::fs::Metadata> {
    let rel = path
        .strip_prefix(dir)
        .map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let mut current = dir.to_owned();
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        current.push(name);
        let meta = std::fs::symlink_metadata(&current)?;
        if parts.peek().is_none() {
            return Ok(meta);
        }
        if !meta.is_dir() {
            return Err(std::io::ErrorKind::NotADirectory.into());
        }
    }
    Err(std::io::ErrorKind::InvalidInput.into())
}

/// Walk `p` only while every visited entry is readable AND strictly older than
/// `cutoff`, short-circuiting immediately on the first fresh or unreadable
/// entry instead of stating thousands of descendants in an active folder.
fn old_tree(p: &Path, cutoff: SystemTime) -> Option<Tree> {
    let root_meta = std::fs::symlink_metadata(p).ok()?;
    let root_mt = root_meta.modified().ok()?;
    if root_mt >= cutoff {
        return None;
    }
    let mut t = Tree {
        bytes: root_meta.blocks().saturating_mul(512),
        files: u64::from(!root_meta.is_dir()),
        newest: Some(root_mt),
        incomplete: false,
        is_dir: root_meta.is_dir(),
    };
    if !t.is_dir {
        return Some(t);
    }
    let mut stack = Vec::with_capacity(64);
    for entry in std::fs::read_dir(p).ok()? {
        stack.push(entry.ok()?.path());
    }
    while let Some(cur) = stack.pop() {
        let m = std::fs::symlink_metadata(&cur).ok()?;
        let mt = m.modified().ok()?;
        if mt >= cutoff {
            return None;
        }
        t.bytes = t.bytes.saturating_add(m.blocks().saturating_mul(512));
        t.newest = Some(t.newest.map_or(mt, |n| n.max(mt)));
        if m.is_dir() {
            for entry in std::fs::read_dir(&cur).ok()? {
                stack.push(entry.ok()?.path());
            }
        } else {
            t.files += 1;
        }
    }
    Some(t)
}

/// Entries under `rel_paths` (a folder's children, or the file itself)
/// whose newest mtime — anywhere inside — is before `cutoff`. An entry with
/// anything modified since stays whole.
pub fn old_entries(dir: &Path, rel_paths: &[&str], cutoff: SystemTime) -> Vec<Gone> {
    let mut out = Vec::with_capacity(rel_paths.len());
    for rel in rel_paths {
        let base = dir.join(rel);
        let Ok(m) = entry_metadata(dir, &base) else {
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
            if let Some(t) = old_tree(&e, cutoff) {
                out.extend(gone(dir, &e, &t));
            }
        }
    }
    out
}

pub(super) fn gone(dir: &Path, p: &Path, t: &Tree) -> Option<Gone> {
    Some(Gone {
        kind: if t.is_dir { "folder" } else { "file" },
        // This is the deletion path too. A lossy name can refer to a
        // different (and newer) file.
        what: p.strip_prefix(dir).ok()?.to_str()?.to_owned(),
        count: t.files,
        bytes: t.bytes,
    })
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
        .filter(|id| {
            entry_metadata(dir, &worktrees.join(id))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
        .collect();
    let folders = ids
        .iter()
        .map(|id| evidence.join(id))
        .filter(|p| entry_metadata(dir, p).is_ok())
        .filter_map(|p| gone(dir, &p, &walk(&p)))
        .collect();
    (ids, folders)
}

/// Remove what [`old_entries`] / [`flow_folders`] listed (paths relative to
/// `dir`). A failure is logged and the rest still goes.
pub fn remove(dir: &Path, mut gone: Vec<Gone>, cutoff: Option<SystemTime>) -> Vec<Gone> {
    gone.retain_mut(|g| {
        if Path::new(&g.what).is_absolute() {
            return false;
        }
        let p = dir.join(&g.what);
        let Ok(meta) = entry_metadata(dir, &p) else {
            return false;
        };
        if meta.is_dir() != (g.kind == "folder") {
            return false;
        }
        // A log can get new writes while other candidates are scanned.
        if let Some(cutoff) = cutoff {
            let Some(t) = old_tree(&p, cutoff) else {
                return false;
            };
            g.bytes = t.bytes;
            g.count = t.files;
        }
        let res = if g.kind == "folder" {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
        if let Err(e) = res {
            tracing::warn!("storage: could not remove {}: {e}", p.display());
            return false;
        }
        true
    });
    gone
}
