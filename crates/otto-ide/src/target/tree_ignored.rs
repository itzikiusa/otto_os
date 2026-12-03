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

struct TrackedIndex {
    files: HashSet<String>,
    dirs: HashSet<String>,
}

type IndexMetaKey = (Option<SystemTime>, u64);
type TrackedIndexCacheMap = HashMap<PathBuf, (IndexMetaKey, Arc<TrackedIndex>)>;

fn tracked_index_cache() -> &'static Mutex<TrackedIndexCacheMap> {
    static CACHE: OnceLock<Mutex<TrackedIndexCacheMap>> = OnceLock::new();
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

/// Parse Git's binary `.git/index` (versions 2, 3, and 4) into sets of tracked
/// relative file paths and ancestor directory prefixes. Returns `None` for
/// unrecognized/exotic index formats (e.g. SHA-256 or unknown version) so the
/// caller can fall back to `git check-ignore`.
fn parse_git_index_tracked(data: &[u8]) -> Option<TrackedIndex> {
    if data.len() < 12 || &data[0..4] != b"DIRC" {
        return None;
    }
    let version = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    if !matches!(version, 2..=4) {
        return None;
    }
    let count = u32::from_be_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let mut files = HashSet::with_capacity(count.min(65_536));
    let mut dirs = HashSet::with_capacity((count / 4).min(16_384));
    let mut pos = 12usize;
    let mut prev_path = String::new();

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
        let path_str = if version == 4 {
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
            let suffix = std::str::from_utf8(&data[pos..pos + nul_rel]).ok()?;
            pos += nul_rel + 1;
            if strip_len > prev_path.len() {
                return None;
            }
            let keep = prev_path.len() - strip_len;
            if !prev_path.is_char_boundary(keep) {
                return None;
            }
            let mut full = String::with_capacity(keep + suffix.len());
            full.push_str(&prev_path[..keep]);
            full.push_str(suffix);
            prev_path = full.clone();
            full
        } else {
            let nul_rel = data[pos..].iter().position(|&c| c == 0)?;
            let name = std::str::from_utf8(&data[pos..pos + nul_rel]).ok()?;
            pos += nul_rel + 1;
            // v2/v3 entries are padded with NUL bytes to an 8-byte boundary from entry_start.
            let total = ((pos - entry_start) + 7) & !7;
            pos = entry_start + total;
            name.to_owned()
        };

        // Record parent directory prefixes so tracked directories are never marked ignored.
        let mut slash = path_str.as_str();
        while let Some((parent, _)) = slash.rsplit_once('/') {
            if !dirs.insert(parent.to_owned()) {
                break;
            }
            slash = parent;
        }
        files.insert(path_str);
    }

    Some(TrackedIndex { files, dirs })
}

#[allow(clippy::disallowed_methods)]
fn load_tracked_index(git_dir: &Path) -> Option<Arc<TrackedIndex>> {
    let index_path = git_dir.join("index");
    let meta = match std::fs::metadata(&index_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Some(Arc::new(TrackedIndex {
                files: HashSet::new(),
                dirs: HashSet::new(),
            }));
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
fn build_dir_gitignore(dir: &Path) -> Option<Gitignore> {
    let gi_path = dir.join(".gitignore");
    if !gi_path.is_file() {
        return None;
    }
    let (gi, _err) = Gitignore::new(&gi_path);
    (!gi.is_empty()).then_some(gi)
}

#[allow(clippy::disallowed_methods)]
fn build_info_exclude(repo_root: &Path, git_dir: &Path) -> Option<Gitignore> {
    let exclude = git_dir.join("info/exclude");
    if !exclude.is_file() {
        return None;
    }
    let mut b = GitignoreBuilder::new(repo_root);
    let _ = b.add(&exclude);
    b.build().ok().filter(|gi| !gi.is_empty())
}

#[cfg(not(test))]
fn build_global_excludes() -> Option<Gitignore> {
    let (gi, _err) = Gitignore::global();
    (!gi.is_empty()).then_some(gi)
}

#[cfg(test)]
fn build_global_excludes() -> Option<Gitignore> {
    None
}

fn match_in_stack(
    path: &Path,
    is_dir: bool,
    dir_matchers: &[Option<Gitignore>],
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
    let dir_matchers: Vec<Option<Gitignore>> =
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
            info_exclude.as_ref(),
            global.as_ref(),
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
                info_exclude.as_ref(),
                global.as_ref(),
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
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}/{name}")
        };
        let is_tracked = if *is_dir {
            tracked.dirs.contains(&rel) || tracked.files.contains(&rel)
        } else {
            tracked.files.contains(&rel)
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

/// Set `ignored` on the entries of `dir` (all direct children of it) that git ignores.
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
            // Fallback only for unsupported `.git/index` formats on matched candidates.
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
    }
}

/// Mark `ignored` across many directories in-process (one blocking hop, zero `git`
/// subprocesses in the common case).
pub(super) async fn mark_git_ignored_batch(dirs: &mut [(PathBuf, Vec<IdeFsEntry>)]) {
    if dirs.is_empty() {
        return;
    }
    let work: Vec<(PathBuf, Vec<(String, bool)>)> = dirs
        .iter()
        .map(|(dir, entries)| {
            (
                dir.clone(),
                entries
                    .iter()
                    .map(|e| (e.name.clone(), e.kind == IdeFsEntryKind::Dir))
                    .collect(),
            )
        })
        .collect();

    let results = tokio::task::spawn_blocking(move || {
        let mut repo_cache: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
        work.into_iter()
            .map(|(dir, items)| {
                if items.is_empty() {
                    return None;
                }
                let repo_root = if let Some(cached) = repo_cache.get(&dir) {
                    cached.clone()
                } else {
                    let found = find_git_repo_root(&dir);
                    repo_cache.insert(dir.clone(), found.clone());
                    found
                };
                let repo_root = repo_root?;
                Some((dir.clone(), eval_dir_ignored_sync(&repo_root, &dir, &items)))
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();

    for (dir_idx, res_opt) in results.into_iter().enumerate() {
        let Some((dir, res)) = res_opt else {
            continue;
        };
        match res {
            Ok(flags) => {
                for (e, ign) in dirs[dir_idx].1.iter_mut().zip(flags) {
                    e.ignored = ign;
                }
            }
            Err(cand_indices) => {
                let mut input = Vec::new();
                for &idx in &cand_indices {
                    input.extend_from_slice(dirs[dir_idx].1[idx].name.as_bytes());
                    input.push(0);
                }
                if let Some(stdout) = run_check_ignore(&dir, input, CHECK_IGNORE_TIMEOUT).await {
                    let ignored: HashSet<&[u8]> = stdout
                        .split(|b| *b == 0)
                        .filter(|s| !s.is_empty())
                        .collect();
                    for idx in cand_indices {
                        dirs[dir_idx].1[idx].ignored =
                            ignored.contains(dirs[dir_idx].1[idx].name.as_bytes());
                    }
                }
            }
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
