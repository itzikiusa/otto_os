//! Git-ignored marks for Project-tree listings (GoLand dims ignored files):
//! evaluates `.gitignore` / `.git/info/exclude` / global excludes in-process via
//! `ignore::gitignore` (<0.1ms, zero subprocess spawns), and filters out tracked
//! files by parsing `.git/index` in-process (cached by mtime+size, with a fallback
//! to `git check-ignore` only for unsupported index formats).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use tokio::io::AsyncWriteExt;

use crate::types::{IdeFsEntry, IdeFsEntryKind};

const CHECK_IGNORE_TIMEOUT: Duration = Duration::from_secs(2);
const INDEX_CACHE_CAP: usize = 32;
const GITIGNORE_CACHE_CAP: usize = 256;

/// Compact sorted `.git/index` path table: single contiguous byte buffer + sorted
/// `(start, end)` spans. Zero per-path `String` heap allocations and `O(log N)`
/// file + directory prefix lookups.
struct TrackedIndex {
    buf: Vec<u8>,
    spans: Vec<(u32, u32)>,
}

impl TrackedIndex {
    fn empty() -> Self {
        Self {
            buf: Vec::new(),
            spans: Vec::new(),
        }
    }

    #[inline]
    fn entry(&self, idx: usize) -> &[u8] {
        let (s, e) = self.spans[idx];
        &self.buf[s as usize..e as usize]
    }

    #[inline]
    fn contains_file(&self, rel: &[u8]) -> bool {
        self.spans
            .binary_search_by(|&(s, e)| self.buf[s as usize..e as usize].cmp(rel))
            .is_ok()
    }

    #[inline]
    fn contains_dir(&self, rel: &[u8]) -> bool {
        let mut stack = [0u8; 512];
        let owned;
        let prefix: &[u8] = if rel.len() < stack.len() {
            stack[..rel.len()].copy_from_slice(rel);
            stack[rel.len()] = b'/';
            &stack[..rel.len() + 1]
        } else {
            let mut v = Vec::with_capacity(rel.len() + 1);
            v.extend_from_slice(rel);
            v.push(b'/');
            owned = v;
            &owned
        };
        let idx = self
            .spans
            .partition_point(|&(s, e)| &self.buf[s as usize..e as usize] < prefix);
        if idx < self.spans.len() && self.entry(idx).starts_with(prefix) {
            return true;
        }
        self.contains_file(rel)
    }
}

type IndexMetaKey = (Option<SystemTime>, u64);
type TrackedIndexCacheMap = HashMap<PathBuf, (IndexMetaKey, Arc<TrackedIndex>)>;
type GitignoreCacheKey = (PathBuf, PathBuf);
type GitignoreCacheMap = HashMap<GitignoreCacheKey, (IndexMetaKey, Option<Arc<Gitignore>>)>;

fn tracked_index_cache() -> &'static Mutex<TrackedIndexCacheMap> {
    static CACHE: OnceLock<Mutex<TrackedIndexCacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn gitignore_cache() -> &'static Mutex<GitignoreCacheMap> {
    static CACHE: OnceLock<Mutex<GitignoreCacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Walk ancestors of `dir` to find the nearest git worktree root (a `.git` dir or file).
/// Returns `None` when `dir` is outside any git repository.
#[allow(clippy::disallowed_methods)]
fn find_git_repo_root(dir: &Path) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

/// Resolve the actual `.git` directory for `repo_root` (handling both normal
/// `.git/` directories and `.git` worktree/submodule pointer files).
#[allow(clippy::disallowed_methods)]
fn resolve_git_dir(repo_root: &Path) -> Option<PathBuf> {
    let dot_git = repo_root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let line = text.lines().next()?.trim();
        let rest = line.strip_prefix("gitdir:")?.trim();
        let p = Path::new(rest);
        return Some(if p.is_absolute() {
            p.to_path_buf()
        } else {
            repo_root.join(p)
        });
    }
    None
}

/// Parse Git's binary `.git/index` (versions 2, 3, and 4) into a compact sorted
/// path table. Returns `None` for unrecognized/exotic index formats (e.g. SHA-256
/// or unknown version) so the caller can fall back to `git check-ignore`.
fn parse_git_index_tracked(data: &[u8]) -> Option<TrackedIndex> {
    if data.len() < 12 || &data[0..4] != b"DIRC" {
        return None;
    }
    let version = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    if !matches!(version, 2..=4) {
        return None;
    }
    let count = u32::from_be_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let mut buf = Vec::with_capacity(
        data.len()
            .saturating_sub(count.saturating_mul(56))
            .min(16 * 1024 * 1024),
    );
    let mut spans: Vec<(u32, u32)> = Vec::with_capacity(count.min(131_072));
    let mut pos = 12usize;
    let mut prev_span: (usize, usize) = (0, 0);
    let mut is_sorted = true;

    for _ in 0..count {
        let entry_start = pos;
        // Fixed v2/v3/v4 entry header: 60 bytes stat+SHA-1 + 2 bytes flags.
        if pos + 62 > data.len() {
            return None;
        }
        let flags = u16::from_be_bytes([data[pos + 60], data[pos + 61]]);
        pos += 62;
        if version >= 3 && (flags & 0x4000) != 0 {
            if pos + 2 > data.len() {
                return None;
            }
            pos += 2;
        }
        let start = buf.len();
        if version == 4 {
            // Prefix-compressed path: varint strip_len + NUL-terminated suffix.
            if pos >= data.len() {
                return None;
            }
            let mut b = data[pos];
            pos += 1;
            let mut strip_len = (b & 0x7f) as usize;
            while (b & 0x80) != 0 {
                if pos >= data.len() {
                    return None;
                }
                b = data[pos];
                pos += 1;
                strip_len = ((strip_len + 1) << 7) | ((b & 0x7f) as usize);
            }
            let nul_rel = data[pos..].iter().position(|&c| c == 0)?;
            let suffix = &data[pos..pos + nul_rel];
            pos += nul_rel + 1;
            let prev_len = prev_span.1 - prev_span.0;
            if strip_len > prev_len {
                return None;
            }
            let keep = prev_len - strip_len;
            buf.reserve(keep + suffix.len());
            buf.extend_from_within(prev_span.0..prev_span.0 + keep);
            buf.extend_from_slice(suffix);
        } else {
            let nul_rel = data[pos..].iter().position(|&c| c == 0)?;
            buf.extend_from_slice(&data[pos..pos + nul_rel]);
            pos += nul_rel + 1;
            // v2/v3 entries are padded with NUL bytes to an 8-byte boundary from entry_start.
            let total = ((pos - entry_start) + 7) & !7;
            pos = entry_start + total;
        }
        let end = buf.len();
        if end > u32::MAX as usize {
            return None;
        }
        if !spans.is_empty() && buf[prev_span.0..prev_span.1] > buf[start..end] {
            is_sorted = false;
        }
        spans.push((start as u32, end as u32));
        prev_span = (start, end);
    }

    if !is_sorted {
        spans.sort_unstable_by(|&(as_, ae), &(bs, be)| {
            buf[as_ as usize..ae as usize].cmp(&buf[bs as usize..be as usize])
        });
    }

    Some(TrackedIndex { buf, spans })
}

#[allow(clippy::disallowed_methods)]
fn load_tracked_index(git_dir: &Path) -> Option<Arc<TrackedIndex>> {
    let index_path = git_dir.join("index");
    let meta = match std::fs::metadata(&index_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Some(Arc::new(TrackedIndex::empty()));
        }
        Err(_) => return None,
    };
    let meta_key: IndexMetaKey = (meta.modified().ok(), meta.len());
    if let Ok(guard) = tracked_index_cache().lock() {
        if let Some((cached_meta, idx)) = guard.get(&index_path) {
            if *cached_meta == meta_key {
                return Some(Arc::clone(idx));
            }
        }
    }
    let bytes = std::fs::read(&index_path).ok()?;
    let parsed = Arc::new(parse_git_index_tracked(&bytes)?);
    if let Ok(mut guard) = tracked_index_cache().lock() {
        if guard.len() >= INDEX_CACHE_CAP && !guard.contains_key(&index_path) {
            if let Some(k) = guard.keys().next().cloned() {
                guard.remove(&k);
            }
        }
        guard.insert(index_path, (meta_key, Arc::clone(&parsed)));
    }
    Some(parsed)
}

#[allow(clippy::disallowed_methods)]
fn load_cached_gitignore(
    root_dir: &Path,
    gi_path: &Path,
    use_builder: bool,
) -> Option<Arc<Gitignore>> {
    let meta = std::fs::metadata(gi_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let meta_key: IndexMetaKey = (meta.modified().ok(), meta.len());
    let cache_key = (root_dir.to_path_buf(), gi_path.to_path_buf());
    if let Ok(guard) = gitignore_cache().lock() {
        if let Some((cached_meta, cached_gi)) = guard.get(&cache_key) {
            if *cached_meta == meta_key {
                return cached_gi.clone();
            }
        }
    }
    let compiled = if use_builder {
        let mut b = GitignoreBuilder::new(root_dir);
        let _ = b.add(gi_path);
        b.build().ok().filter(|gi| !gi.is_empty()).map(Arc::new)
    } else {
        let (gi, _err) = Gitignore::new(gi_path);
        (!gi.is_empty()).then(|| Arc::new(gi))
    };
    if let Ok(mut guard) = gitignore_cache().lock() {
        if guard.len() >= GITIGNORE_CACHE_CAP && !guard.contains_key(&cache_key) {
            if let Some(k) = guard.keys().next().cloned() {
                guard.remove(&k);
            }
        }
        guard.insert(cache_key, (meta_key, compiled.clone()));
    }
    compiled
}

#[allow(clippy::disallowed_methods)]
fn build_dir_gitignore(dir: &Path) -> Option<Arc<Gitignore>> {
    let gi_path = dir.join(".gitignore");
    load_cached_gitignore(dir, &gi_path, false)
}

#[allow(clippy::disallowed_methods)]
fn build_info_exclude(repo_root: &Path, git_dir: &Path) -> Option<Arc<Gitignore>> {
    let exclude = git_dir.join("info/exclude");
    load_cached_gitignore(repo_root, &exclude, true)
}

#[cfg(not(test))]
fn build_global_excludes() -> Option<&'static Gitignore> {
    static GLOBAL: OnceLock<Option<Gitignore>> = OnceLock::new();
    GLOBAL
        .get_or_init(|| {
            let (gi, _err) = Gitignore::global();
            (!gi.is_empty()).then_some(gi)
        })
        .as_ref()
}

#[cfg(test)]
fn build_global_excludes() -> Option<&'static Gitignore> {
    None
}

fn match_in_stack(
    path: &Path,
    is_dir: bool,
    dir_matchers: &[Option<Arc<Gitignore>>],
    info_exclude: Option<&Gitignore>,
    global: Option<&Gitignore>,
) -> bool {
    for gi in dir_matchers.iter().rev().flatten() {
        match gi.matched(path, is_dir) {
            Match::Ignore(_) => return true,
            Match::Whitelist(_) => return false,
            Match::None => {}
        }
    }
    if let Some(gi) = info_exclude {
        match gi.matched(path, is_dir) {
            Match::Ignore(_) => return true,
            Match::Whitelist(_) => return false,
            Match::None => {}
        }
    }
    if let Some(gi) = global {
        match gi.matched(path, is_dir) {
            Match::Ignore(_) => return true,
            Match::Whitelist(_) => return false,
            Match::None => {}
        }
    }
    false
}

/// Evaluate gitignore status for one directory's direct children in-process.
/// Returns `Ok(flags)` when resolved cleanly, or `Err(candidate_indices)` when
/// `.git/index` could not be parsed and a fallback `git check-ignore` is needed.
#[allow(clippy::disallowed_methods)]
fn eval_dir_ignored_sync(
    repo_root: &Path,
    dir: &Path,
    items: &[(String, bool)],
) -> Result<Vec<bool>, Vec<usize>> {
    let mut out = vec![false; items.len()];
    let Some(git_dir) = resolve_git_dir(repo_root) else {
        return Ok(out);
    };
    let Ok(rel_dir) = dir.strip_prefix(repo_root) else {
        return Ok(out);
    };

    // Build chain of directories from `repo_root` down to `dir`.
    let mut chain = vec![repo_root.to_path_buf()];
    let mut cur = repo_root.to_path_buf();
    for comp in rel_dir.components() {
        cur.push(comp);
        chain.push(cur.clone());
    }
    let dir_matchers: Vec<Option<Arc<Gitignore>>> =
        chain.iter().map(|d| build_dir_gitignore(d)).collect();
    let info_exclude = build_info_exclude(repo_root, &git_dir);
    let global = build_global_excludes();

    // Check if any ancestor directory of `dir` (below `repo_root`, up to `dir` itself)
    // is ignored by rules above it: in Git, everything inside an ignored directory is ignored.
    let mut parent_dir_ignored = false;
    for idx in 1..chain.len() {
        if match_in_stack(
            &chain[idx],
            true,
            &dir_matchers[..idx],
            info_exclude.as_deref(),
            global,
        ) {
            parent_dir_ignored = true;
            break;
        }
    }

    let mut candidates = Vec::new();
    for (i, (name, is_dir)) in items.iter().enumerate() {
        if name == ".git" {
            continue;
        }
        let is_cand = if parent_dir_ignored {
            true
        } else {
            let full = dir.join(name);
            match_in_stack(
                &full,
                *is_dir,
                &dir_matchers,
                info_exclude.as_deref(),
                global,
            )
        };
        if is_cand {
            candidates.push(i);
        }
    }

    if candidates.is_empty() {
        return Ok(out);
    }

    let Some(tracked) = load_tracked_index(&git_dir) else {
        return Err(candidates);
    };

    let rel_prefix = rel_dir.to_string_lossy().replace('\\', "/");
    for idx in candidates {
        let (name, is_dir) = &items[idx];
        let rel_owned;
        let rel: &[u8] = if rel_prefix.is_empty() {
            name.as_bytes()
        } else {
            rel_owned = format!("{rel_prefix}/{name}");
            rel_owned.as_bytes()
        };
        let is_tracked = if *is_dir {
            tracked.contains_dir(rel)
        } else {
            tracked.contains_file(rel)
        };
        if !is_tracked {
            out[idx] = true;
        }
    }
    Ok(out)
}

async fn run_check_ignore(cwd: &Path, input: Vec<u8>, timeout: Duration) -> Option<Vec<u8>> {
    let mut cmd = otto_git_cmd::hardened_command();
    #[cfg(test)]
    otto_git_cmd::test_hermetic(cmd.as_std_mut());
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(cwd)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let run = async {
        let mut child = cmd.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        // Write while git reads (a pipe buffer is smaller than a big folder's names).
        let feed = async move {
            let _ = stdin.write_all(&input).await;
        };
        let (_, out) = tokio::join!(feed, child.wait_with_output());
        // 0: some ignored, 1: none, 128: not a repo / error.
        let out = out.ok()?;
        (out.status.code() == Some(0)).then_some(out.stdout)
    };
    tokio::time::timeout(timeout, run).await.ok().flatten()
}

/// Synchronous in-process gitignore evaluation for a single directory, meant to run
/// inside the caller's existing `spawn_blocking` hop. Returns `Some(cand_indices)`
/// only when `.git/index` is in an unsupported format and the caller must run the
/// async `finish_git_ignored_fallback` subprocess fallback.
pub(super) fn mark_git_ignored_sync(dir: &Path, entries: &mut [IdeFsEntry]) -> Option<Vec<usize>> {
    if entries.is_empty() {
        return None;
    }
    let repo_root = find_git_repo_root(dir)?;
    let items: Vec<(String, bool)> = entries
        .iter()
        .map(|e| (e.name.clone(), e.kind == IdeFsEntryKind::Dir))
        .collect();
    match eval_dir_ignored_sync(&repo_root, dir, &items) {
        Ok(flags) => {
            for (e, ign) in entries.iter_mut().zip(flags) {
                e.ignored = ign;
            }
            None
        }
        Err(cand_indices) => Some(cand_indices),
    }
}

pub(super) type RepoFallbackBatch = Vec<(PathBuf, Vec<(usize, Vec<usize>)>)>;

/// Synchronous in-process gitignore evaluation for a batch of directories inside a
/// single `spawn_blocking` hop. Returns `(repo_root, vec![(dir_idx, cand_indices)])`
/// grouped by repository so fallback `git check-ignore --stdin -z` spawns at most
/// ONCE per repository across the whole batch (`I09`).
pub(super) fn mark_git_ignored_batch_sync(
    dirs: &mut [(PathBuf, Vec<IdeFsEntry>)],
) -> RepoFallbackBatch {
    let mut fallbacks_by_repo: HashMap<PathBuf, Vec<(usize, Vec<usize>)>> = HashMap::new();
    let mut repo_cache: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    for (dir_idx, (dir, entries)) in dirs.iter_mut().enumerate() {
        if entries.is_empty() {
            continue;
        }
        let repo_root = if let Some(cached) = repo_cache.get(dir) {
            cached.clone()
        } else {
            let found = find_git_repo_root(dir);
            repo_cache.insert(dir.clone(), found.clone());
            found
        };
        let Some(repo_root) = repo_root else {
            continue;
        };
        let items: Vec<(String, bool)> = entries
            .iter()
            .map(|e| (e.name.clone(), e.kind == IdeFsEntryKind::Dir))
            .collect();
        match eval_dir_ignored_sync(&repo_root, dir, &items) {
            Ok(flags) => {
                for (e, ign) in entries.iter_mut().zip(flags) {
                    e.ignored = ign;
                }
            }
            Err(cand_indices) => {
                fallbacks_by_repo
                    .entry(repo_root)
                    .or_default()
                    .push((dir_idx, cand_indices));
            }
        }
    }
    fallbacks_by_repo.into_iter().collect()
}

/// Execute ONE batched NUL-delimited `git check-ignore --stdin -z` per distinct
/// repository across all fallback directories in a batch (`I09`).
pub(super) async fn finish_git_ignored_fallback_batch(
    dirs: &mut [(PathBuf, Vec<IdeFsEntry>)],
    grouped: RepoFallbackBatch,
) {
    for (repo_root, repo_dirs) in grouped {
        let mut input = Vec::new();
        let mut refs: Vec<(usize, usize, String)> = Vec::new();
        for (dir_idx, cand_indices) in repo_dirs {
            let (dir, entries) = &dirs[dir_idx];
            let Ok(rel_dir) = dir.strip_prefix(&repo_root) else {
                continue;
            };
            let rel_prefix = rel_dir.to_string_lossy().replace('\\', "/");
            for idx in cand_indices {
                let rel = if rel_prefix.is_empty() {
                    entries[idx].name.clone()
                } else {
                    format!("{rel_prefix}/{}", entries[idx].name)
                };
                input.extend_from_slice(rel.as_bytes());
                input.push(0);
                refs.push((dir_idx, idx, rel));
            }
        }
        if input.is_empty() {
            continue;
        }
        let Some(stdout) = run_check_ignore(&repo_root, input, CHECK_IGNORE_TIMEOUT).await else {
            continue;
        };
        let ignored: HashSet<&[u8]> = stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .collect();
        for (dir_idx, idx, rel) in refs {
            dirs[dir_idx].1[idx].ignored = ignored.contains(rel.as_bytes());
        }
    }
}

pub(super) async fn finish_git_ignored_fallback(
    dir: &Path,
    entries: &mut [IdeFsEntry],
    cand_indices: Vec<usize>,
) {
    if cand_indices.is_empty() {
        return;
    }
    let mut input = Vec::new();
    for &idx in &cand_indices {
        input.extend_from_slice(entries[idx].name.as_bytes());
        input.push(0);
    }
    let Some(stdout) = run_check_ignore(dir, input, CHECK_IGNORE_TIMEOUT).await else {
        return;
    };
    let ignored: HashSet<&[u8]> = stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .collect();
    for idx in cand_indices {
        entries[idx].ignored = ignored.contains(entries[idx].name.as_bytes());
    }
}

/// Set `ignored` on the entries of `dir` (all direct children of it) that git ignores.
#[cfg(test)]
pub(super) async fn mark_git_ignored(dir: &Path, entries: &mut [IdeFsEntry]) {
    if entries.is_empty() {
        return;
    }
    let dir_buf = dir.to_path_buf();
    let items: Vec<(String, bool)> = entries
        .iter()
        .map(|e| (e.name.clone(), e.kind == IdeFsEntryKind::Dir))
        .collect();
    let eval = tokio::task::spawn_blocking(move || {
        let repo_root = find_git_repo_root(&dir_buf)?;
        Some(eval_dir_ignored_sync(&repo_root, &dir_buf, &items))
    })
    .await
    .ok()
    .flatten();

    match eval {
        None => {}
        Some(Ok(flags)) => {
            for (e, ign) in entries.iter_mut().zip(flags) {
                e.ignored = ign;
            }
        }
        Some(Err(cand_indices)) => {
            finish_git_ignored_fallback(dir, entries, cand_indices).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::IdeFsEntryKind;

    async fn git(dir: &Path, args: &[&str]) {
        let mut cmd = otto_git_cmd::hardened_command();
        otto_git_cmd::test_hermetic(cmd.as_std_mut());
        let st = cmd.current_dir(dir).args(args).status().await.unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn entry(dir: &Path, name: &str) -> IdeFsEntry {
        let path = dir.join(name);
        IdeFsEntry {
            name: name.into(),
            kind: if path.is_dir() {
                IdeFsEntryKind::Dir
            } else {
                IdeFsEntryKind::File
            },
            path: path.to_string_lossy().into_owned(),
            size: 0,
            mtime: None,
            git_status: None,
            language: None,
            ignored: false,
        }
    }

    async fn ignored_names(dir: &Path, names: &[&str]) -> Vec<String> {
        let mut entries: Vec<_> = names.iter().map(|n| entry(dir, n)).collect();
        mark_git_ignored(dir, &mut entries).await;
        entries
            .into_iter()
            .filter(|e| e.ignored)
            .map(|e| e.name)
            .collect()
    }

    #[tokio::test]
    async fn one_batch_marks_nested_negated_dir_and_spaced_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "-q"]).await;
        std::fs::write(root.join(".gitignore"), "*.iml\nout/\n*.log\n!keep.log\n").unwrap();
        for d in ["out", "sub/build", "sub/src"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("sub/.gitignore"), "build\nlocal notes.txt\n").unwrap();
        for f in [
            "app.iml",
            "my run.log",
            "keep.log",
            "main.go",
            "tracked.log",
            "out/a.class",
            "sub/build/z",
            "sub/local notes.txt",
            "sub/src/x.go",
        ] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        git(root, &["add", "-f", "tracked.log"]).await;

        let top = ignored_names(
            root,
            &[
                ".git",
                ".gitignore",
                "app.iml",
                "keep.log",
                "main.go",
                "my run.log",
                "out",
                "sub",
                "tracked.log",
            ],
        )
        .await;
        // `!keep.log` re-includes it, a tracked file is never "ignored", `.git` isn't listed.
        assert_eq!(top, ["app.iml", "my run.log", "out"]);

        // The nested `.gitignore` applies in its folder (an ignored dir, a spaced name).
        let sub = root.join("sub");
        let nested = ignored_names(&sub, &[".gitignore", "build", "local notes.txt", "src"]).await;
        assert_eq!(nested, ["build", "local notes.txt"]);

        // Inside an ignored folder every entry is ignored.
        assert_eq!(
            ignored_names(&root.join("out"), &["a.class"]).await,
            ["a.class"]
        );
        // Nothing ignored here: exit 1, nothing marked.
        assert!(ignored_names(&sub.join("src"), &["x.go"]).await.is_empty());
    }

    #[tokio::test]
    async fn outside_a_repo_nothing_is_marked() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.iml"), "x").unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "*.iml\n").unwrap();
        assert!(ignored_names(tmp.path(), &["a.iml"]).await.is_empty());
    }
}
