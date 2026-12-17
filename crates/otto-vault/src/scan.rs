//! Filesystem walk + change detection. Pure with respect to the DB — returns
//! listings; the engine decides what to (re)parse.

use std::path::{Path, PathBuf};

/// Zero-alloc ASCII case-insensitive `.md` suffix check.
#[inline]
pub(crate) fn is_markdown_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[b.len() - 3..].eq_ignore_ascii_case(b".md")
}

/// Zero-alloc ASCII case-insensitive substring check (`needle_lower` must be
/// lowercase ASCII).
fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let nlen = needle_lower.len();
    if nlen > haystack.len() {
        return false;
    }
    let first = needle_lower[0];
    let first_upper = first.to_ascii_uppercase();
    let end = haystack.len() - nlen;
    let mut i = 0usize;
    while i <= end {
        let b = haystack[i];
        if (b == first || b == first_upper)
            && haystack[i..i + nlen].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Directories never entered. `.trash` is the vault's own soft-delete bin;
/// `.obsidian` is Obsidian's config; hidden dirs cover `.git` and friends.
pub fn is_skipped_dir(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

/// Notes over this size are indexed metadata-only (no FTS body).
pub const MAX_FTS_BYTES: u64 = 4 * 1024 * 1024;

pub struct WalkEntry {
    pub rel: String,
    pub size: i64,
    pub mtime_ns: i64,
}

pub struct WalkResult {
    pub complete: bool,
    pub directories: Vec<String>,
    pub notes: Vec<WalkEntry>,
    pub files: Vec<WalkEntry>,
}

/// Shallow directory listing, including empty folders. Like the recursive
/// walk, it excludes hidden/protected paths and never follows directory links.
/// Blocking: callers run this on the blocking pool.
pub(crate) fn child_directories(root: &Path, rel: &str) -> std::io::Result<Vec<String>> {
    use otto_core::secret_paths as sp;
    let protected = sp::protected_set();
    let filter = !protected.in_protected_dir(root);
    let mut dir = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        if is_skipped_dir(part) {
            return Ok(Vec::new());
        }
        dir.push(part);
        let meta = match std::fs::symlink_metadata(&dir) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        if !meta.is_dir() || (filter && protected.is_protected_dir(&dir, sp::metadata_id(&meta))) {
            return Ok(Vec::new());
        }
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_skipped_dir(&name) {
            continue;
        }
        // Directory-entry types avoid a stat per ordinary file in a large
        // flat vault; only directories need identity/protection checks here.
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_dir()
            && !(filter && protected.is_protected_dir(&entry.path(), sp::metadata_id(&meta)))
        {
            out.push(if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            });
        }
    }
    Ok(out)
}

/// Recursively list the vault. Blocking — call from `spawn_blocking`.
///
/// Never enters a protected dir (Otto's data/log dirs, credential dirs — S7-303)
/// nor lists a key-like file, unless the root itself is protected (root put
/// the vault there). A legacy vault rooted above `~/Library` therefore stops
/// indexing the data dir's reports, and the next complete scan prunes the
/// rows it indexed before.
pub fn walk(root: &Path) -> std::io::Result<WalkResult> {
    use otto_core::secret_paths as sp;
    let protected = sp::protected_set();
    let filter = !protected.in_protected_dir(root);
    let mut complete = true;
    let mut notes = Vec::new();
    let mut files = Vec::new();
    let mut directories = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => {
                complete = false;
                continue;
            } // Do not infer removals from an incomplete walk.
        };
        for result in entries {
            let entry = match result {
                Ok(entry) => entry,
                Err(_) => {
                    complete = false;
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // Inspect `d_type` BEFORE `lstat` (`entry.metadata()`) so skipped
            // dirs (`.git`, `node_modules`), hidden files, and symlinks avoid
            // per-entry stat syscalls.
            let Ok(ft) = entry.file_type() else {
                complete = false;
                continue;
            };
            if ft.is_dir() {
                if is_skipped_dir(&name) {
                    continue;
                }
                let path = entry.path();
                if filter {
                    let Ok(meta) = entry.metadata() else {
                        complete = false;
                        continue;
                    };
                    if protected.is_protected_dir(&path, sp::metadata_id(&meta)) {
                        continue;
                    }
                }
                if let Ok(rel) = path.strip_prefix(root) {
                    directories.push(rel.to_string_lossy().into_owned());
                }
                stack.push(path);
                continue;
            }
            // Symlinks (or FIFOs, sockets, …) are not regular files. Symlinked
            // notes are never readable through the NOFOLLOW preparation path, so
            // listing them failed every scan forever (and blocked all pruning).
            if !ft.is_file() || name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if filter && sp::is_denied_file(&path) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                complete = false;
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let size = meta.len() as i64;
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0);
            let e = WalkEntry {
                rel,
                size,
                mtime_ns,
            };
            if is_markdown_path(&name) {
                notes.push(e);
            } else {
                files.push(e);
            }
        }
    }
    notes.sort_by(|a, b| a.rel.cmp(&b.rel));
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(WalkResult {
        complete,
        directories,
        notes,
        files,
    })
}

/// True only when `rel` names a regular file whose every path component
/// matches a directory entry byte-for-byte. `symlink_metadata` alone is not
/// enough: on case-insensitive APFS `note.md` still stats after a rename to
/// `Note.md`, and a symlink stats although the walk skips it — both left a
/// removed index row "present" forever. Blocking — call from `spawn_blocking`.
pub fn exact_regular_file(root: &Path, rel: &str) -> std::io::Result<bool> {
    let mut dir = root.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let mut found = None;
        for entry in entries {
            let entry = entry?;
            if entry.file_name().as_os_str() == std::ffi::OsStr::new(part) {
                found = Some(entry.file_type()?);
                break;
            }
        }
        let Some(kind) = found else {
            return Ok(false);
        };
        if parts.peek().is_none() {
            return Ok(kind.is_file());
        }
        if !kind.is_dir() {
            return Ok(false);
        }
        dir.push(part);
    }
    Ok(false)
}

/// Diff a walk against the indexed signatures → (added_or_changed, removed).
pub fn diff(on_disk: &[WalkEntry], indexed: &[(String, i64, i64)]) -> (Vec<String>, Vec<String>) {
    use std::collections::HashMap;
    let idx: HashMap<&str, (i64, i64)> = indexed
        .iter()
        .map(|(p, s, m)| (p.as_str(), (*s, *m)))
        .collect();
    let mut changed = Vec::new();
    for e in on_disk {
        match idx.get(e.rel.as_str()) {
            Some((s, m)) if *s == e.size && *m == e.mtime_ns => {}
            _ => changed.push(e.rel.clone()),
        }
    }
    let disk: std::collections::HashSet<&str> = on_disk.iter().map(|e| e.rel.as_str()).collect();
    let removed = indexed
        .iter()
        .filter(|(p, _, _)| !disk.contains(p.as_str()))
        .map(|(p, _, _)| p.clone())
        .collect();
    (changed, removed)
}

/// Batch-stat a slice of `(rel, expected_size, expected_mtime)` files on disk,
/// returning `(verified, incomplete)`. Runs in one `spawn_blocking` outside the
/// vault's publication lock.
pub(crate) fn verify_changed_files_batch(
    root: &Path,
    candidates: Vec<(String, i64, i64)>,
) -> (Vec<(String, i64, i64)>, bool) {
    let mut ok = Vec::with_capacity(candidates.len());
    let mut incomplete = false;
    for (rel, size, mtime) in candidates {
        match std::fs::symlink_metadata(root.join(&rel)) {
            Ok(cur) if cur.len() as i64 == size && crate::prepare::mtime(&cur) == mtime => {
                ok.push((rel, size, mtime));
            }
            _ => incomplete = true,
        }
    }
    (ok, incomplete)
}

/// Batch-verify candidate removals `(rel, is_note)` on disk, returning
/// `(removed_notes, removed_files, incomplete)`. Runs in one `spawn_blocking`
/// outside the vault's publication lock.
pub(crate) fn verify_removed_batch(
    root: &Path,
    candidates: Vec<(String, bool)>,
    filter_protected: bool,
) -> (Vec<String>, Vec<String>, bool) {
    let protected = otto_core::secret_paths::protected_set();
    let (mut notes, mut files) = (Vec::new(), Vec::new());
    let mut incomplete = false;
    for (rel, is_note) in candidates {
        let full = root.join(&rel);
        let excluded = filter_protected
            && (otto_core::secret_paths::is_denied_file(&full)
                || protected.in_protected_dir(&full));
        match std::fs::symlink_metadata(&full) {
            _ if excluded => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                if !matches!(exact_regular_file(root, &rel), Ok(false)) {
                    incomplete = true;
                    continue;
                }
            }
            Err(_) => {
                incomplete = true;
                continue;
            }
        }
        if is_note {
            notes.push(rel);
        } else {
            files.push(rel);
        }
    }
    (notes, files, incomplete)
}

/// Stream `abs` line-by-line (capped at `MAX_FTS_BYTES`) and return the first
/// line mentioning the backlink target (lowercased stem or path), trimmed and
/// capped at 240 chars. Stops reading immediately on the first match.
pub(crate) fn backlink_context_from_file(
    abs: &Path,
    stem_noext: &str,
    rel_lower: &str,
    line_buf: &mut String,
) -> Option<String> {
    use std::io::{BufRead, BufReader, Read};
    let file = std::fs::File::open(abs).ok()?;
    let mut reader = BufReader::new(file.take(MAX_FTS_BYTES));
    let ascii_targets = stem_noext.is_ascii() && rel_lower.is_ascii();
    let stem_bytes = stem_noext.as_bytes();
    let rel_bytes = rel_lower.as_bytes();
    loop {
        line_buf.clear();
        match reader.read_line(line_buf) {
            Ok(0) => return None,
            Ok(_) => {
                let matched = if ascii_targets {
                    let hay = line_buf.as_bytes();
                    contains_ascii_ci(hay, stem_bytes) || contains_ascii_ci(hay, rel_bytes)
                } else {
                    let ll = line_buf.to_lowercase();
                    ll.contains(stem_noext) || ll.contains(rel_lower)
                };
                if matched {
                    let t = line_buf.trim();
                    let end = if t.len() <= 240 {
                        t.len()
                    } else {
                        t.char_indices().nth(240).map_or(t.len(), |(i, _)| i)
                    };
                    return Some(t[..end].to_string());
                }
            }
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_skips_hidden_trash_and_lists_notes_vs_files() {
        let td = tempfile::tempdir().unwrap();
        let r = td.path();
        std::fs::create_dir_all(r.join("sub/.git")).unwrap();
        std::fs::create_dir_all(r.join(".trash")).unwrap();
        std::fs::create_dir_all(r.join(".obsidian")).unwrap();
        std::fs::write(r.join("a.md"), "x").unwrap();
        std::fs::write(r.join("sub/b.MD"), "y").unwrap();
        std::fs::write(r.join("sub/pic.png"), [1, 2, 3]).unwrap();
        std::fs::write(r.join(".trash/gone.md"), "z").unwrap();
        std::fs::write(r.join(".DS_Store"), "m").unwrap();
        let w = walk(r).unwrap();
        assert_eq!(
            w.notes.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(),
            vec!["a.md", "sub/b.MD"]
        );
        assert_eq!(
            w.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(),
            vec!["sub/pic.png"]
        );
    }

    #[test]
    fn walk_skips_symlinks() {
        let td = tempfile::tempdir().unwrap();
        let r = td.path();
        std::fs::create_dir_all(r.join("docs")).unwrap();
        std::fs::write(r.join("README.md"), "x").unwrap();
        std::os::unix::fs::symlink("../README.md", r.join("docs/README.md")).unwrap();
        std::os::unix::fs::symlink("README.md", r.join("link.png")).unwrap();
        let w = walk(r).unwrap();
        assert!(w.complete);
        assert_eq!(
            w.notes.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(),
            vec!["README.md"]
        );
        assert!(w.files.is_empty());
    }

    #[test]
    fn exact_regular_file_matches_bytes_not_case_or_symlinks() {
        let td = tempfile::tempdir().unwrap();
        let r = td.path();
        std::fs::create_dir_all(r.join("Docs")).unwrap();
        std::fs::write(r.join("Docs/Note.md"), "x").unwrap();
        std::os::unix::fs::symlink("Docs/Note.md", r.join("link.md")).unwrap();
        assert!(exact_regular_file(r, "Docs/Note.md").unwrap());
        // On case-insensitive APFS these stat fine, yet are not the entry.
        assert!(!exact_regular_file(r, "Docs/note.md").unwrap());
        assert!(!exact_regular_file(r, "docs/Note.md").unwrap());
        assert!(!exact_regular_file(r, "link.md").unwrap());
        assert!(!exact_regular_file(r, "Docs").unwrap());
        assert!(!exact_regular_file(r, "missing/x.md").unwrap());
    }

    #[test]
    fn diff_detects_add_change_remove() {
        let disk = vec![
            WalkEntry {
                rel: "a.md".into(),
                size: 5,
                mtime_ns: 100,
            },
            WalkEntry {
                rel: "b.md".into(),
                size: 9,
                mtime_ns: 300,
            },
        ];
        let indexed = vec![
            ("a.md".to_string(), 5i64, 100i64),
            ("c.md".to_string(), 1, 1),
        ];
        let (changed, removed) = diff(&disk, &indexed);
        assert_eq!(changed, vec!["b.md"]);
        assert_eq!(removed, vec!["c.md"]);
    }
}
