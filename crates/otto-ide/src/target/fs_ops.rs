//! Platform normalization and local/remote filesystem tree, read, and atomic write
//! helpers for [`super::TargetManager`].
//!
//! Performance & memory invariants:
//! - `list_local_dir_sync` performs a shallow 1-level `read_dir` (`<1ms` for
//!   typical directories) with ZERO subprocess spawns and ZERO retained caches.
//! - File reads stream bounded slices (`<= 4 MiB`) and drop buffers immediately.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use otto_core::{Error, Result};
use otto_ssh::SftpSession;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

pub(super) use crate::jsonrpc_framing::sha256_hex;
use crate::lsp_host::pool::LspPool;
use crate::types::{detect_language, IdeFileReadResp, IdeFsEntry, IdeFsEntryKind, IdePlatformInfo};

pub use super::fs_mutate::HistoryWriteOpts;
pub(super) use super::fs_mutate::{mutate_local_fs_in_roots, mutate_remote_fs};
use super::sdk_paths::strip_file_uri;
use super::{join_remote, map_io_err};

/// Bounded TTL, entry cap, and aggregate byte weight for revisioned directory listings (`I11`).
const DIR_LISTING_CACHE_TTL: Duration = Duration::from_secs(15);
const DIR_LISTING_CACHE_CAP: usize = 512;
const DIR_LISTING_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
const DIR_LISTING_CACHE_MAX_ENTRY_BYTES: usize = 8 * 1024 * 1024;

type DirListingCacheKey = (PathBuf, bool, bool);
type DirMetaStamp = (Option<SystemTime>, u64);

struct CachedDirListing {
    stamp: DirMetaStamp,
    cached_at: Instant,
    last_used_seq: u64,
    byte_weight: usize,
    entries: Arc<[IdeFsEntry]>,
}

#[derive(Default)]
struct DirListingCacheState {
    map: HashMap<DirListingCacheKey, CachedDirListing>,
    total_bytes: usize,
    tick: u64,
}

fn dir_listing_cache() -> &'static Mutex<DirListingCacheState> {
    static CACHE: OnceLock<Mutex<DirListingCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(DirListingCacheState::default()))
}

pub(super) fn entry_byte_weight(e: &IdeFsEntry) -> usize {
    std::mem::size_of::<IdeFsEntry>()
        + e.name.len()
        + e.path.len()
        + e.mtime.as_ref().map_or(0, String::len)
        + e.git_status.as_ref().map_or(0, String::len)
        + e.language.as_ref().map_or(0, String::len)
}

fn listing_byte_weight(entries: &[IdeFsEntry]) -> usize {
    entries.iter().map(entry_byte_weight).sum()
}

/// Drop cached directory listings covering `path` or its parent directory.
pub(crate) fn invalidate_dir_listing_cache(path: &Path) {
    let parent = path.parent();
    let mut cache = dir_listing_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.map.is_empty() {
        return;
    }
    let mut removed_bytes = 0usize;
    cache.map.retain(|(dir, _, _), v| {
        let drop_it = dir == path || dir.starts_with(path) || parent.is_some_and(|p| dir == p);
        if drop_it {
            removed_bytes = removed_bytes.saturating_add(v.byte_weight);
            false
        } else {
            true
        }
    });
    cache.total_bytes = cache.total_bytes.saturating_sub(removed_bytes);
}

pub fn enforce_non_root_path(canonical: &Path) -> Result<()> {
    use otto_core::secret_paths as sp;
    if sp::in_protected_dir(canonical)
        || sp::is_denied_dir(canonical)
        || sp::is_denied_file(canonical)
    {
        return Err(Error::Forbidden(format!(
            "{} holds protected credentials or Otto state; access denied",
            canonical.display()
        )));
    }
    Ok(())
}

/// Resolve an existing path within `root` or any attached `additional_roots`,
/// returning `(canonical_path, matched_root)`.
pub(crate) fn resolve_local_existing_in_roots(
    root: &Path,
    additional_roots: &[PathBuf],
    is_root_user: bool,
    raw: &str,
) -> Result<(PathBuf, PathBuf)> {
    canonical_in_roots(
        &local_candidate(root, raw)?,
        root,
        additional_roots,
        is_root_user,
    )
}

/// [`resolve_local_existing_in_roots`] for an entry Delete/Rename acts on: a
/// symlink stays the link itself (only its parent is resolved and confined),
/// so the operation never reaches what the link points to.
pub(crate) fn resolve_local_entry_in_roots(
    root: &Path,
    additional_roots: &[PathBuf],
    is_root_user: bool,
    raw: &str,
) -> Result<(PathBuf, PathBuf)> {
    let candidate = local_candidate(root, raw)?;
    let is_link = std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_symlink());
    let (true, Some(parent), Some(name)) = (is_link, candidate.parent(), candidate.file_name())
    else {
        // Delete/Rename source: moving `.git` aside (then editing it) is a
        // write to git's own files too.
        let (entry, matched_root) =
            canonical_in_roots(&candidate, root, additional_roots, is_root_user)?;
        super::control_paths::enforce_control_path(&entry, is_root_user)?;
        return Ok((entry, matched_root));
    };
    let (parent, matched_root) = canonical_in_roots(parent, root, additional_roots, is_root_user)?;
    let entry = parent.join(name);
    if !is_root_user {
        enforce_non_root_path(&entry)?;
    }
    super::control_paths::enforce_control_path(&entry, is_root_user)?;
    Ok((entry, matched_root))
}

fn local_candidate(root: &Path, raw: &str) -> Result<PathBuf> {
    let decoded = strip_file_uri(raw);
    Ok(if decoded.is_empty() || decoded == "." {
        root.to_path_buf()
    } else if decoded.starts_with('~') {
        otto_core::paths::expand_home_strict(&decoded).map_err(Error::Invalid)?
    } else {
        let p = Path::new(&decoded);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    })
}

fn canonical_in_roots(
    candidate: &Path,
    root: &Path,
    additional_roots: &[PathBuf],
    is_root_user: bool,
) -> Result<(PathBuf, PathBuf)> {
    let canonical = candidate
        .canonicalize()
        .map_err(|e| map_io_err("resolve path", candidate, e))?;

    let matched_root = std::iter::once(root)
        .chain(additional_roots.iter().map(PathBuf::as_path))
        .find(|r| canonical.starts_with(r))
        .ok_or_else(|| {
            Error::Forbidden(format!(
                "path '{}' is outside workspace root '{}'",
                canonical.display(),
                root.display()
            ))
        })?;

    if !is_root_user {
        enforce_non_root_path(&canonical)?;
    }
    Ok((canonical, matched_root.to_path_buf()))
}

pub(super) fn normalize_os_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "macos" | "darwin" => "macos".into(),
        "linux" => "linux".into(),
        other => other.to_string(),
    }
}

pub(super) fn normalize_arch_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "aarch64" | "arm64" => "aarch64".into(),
        "x86_64" | "amd64" | "x64" => "x86_64".into(),
        other => other.to_string(),
    }
}

pub(super) fn parse_uname_output(stdout: &str) -> IdePlatformInfo {
    let mut parts = stdout.split_whitespace();
    let os_raw = parts.next().unwrap_or("linux");
    let arch_raw = parts.next().unwrap_or("x86_64");
    IdePlatformInfo {
        os: normalize_os_name(os_raw),
        arch: normalize_arch_name(arch_raw),
    }
}

fn detect_entry_language(path: &str) -> Option<String> {
    if let Some(lang) = detect_language(path) {
        return Some(lang.to_string());
    }
    let clean = path.split('?').next().unwrap_or(path);
    if clean.starts_with("jdt://") || clean.ends_with(".class") {
        return Some("java".into());
    }
    let base = clean.rsplit('/').next().unwrap_or(clean);
    match base {
        ".zshrc" | ".bashrc" | ".zshenv" | ".zprofile" | ".bash_profile" => {
            return Some("shell".into());
        }
        _ => {}
    }
    let ext = base.rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "csv" => Some("csv".into()),
        "tsv" => Some("tsv".into()),
        "jsonl" | "ndjson" => Some("jsonl".into()),
        "bats" => Some("shell".into()),
        _ => None,
    }
}

/// Hide dotfiles (`.DS_Store`, `.git`, …) and legacy Delve `__debug_bin*` scratch
/// binaries from default tree listings unless `show_hidden` is enabled.
fn is_hidden_tree_entry(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("__debug_bin")
}

#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking (pure 1-level read_dir, <1ms)
pub(super) fn list_local_dir_canonical_sync(
    dir_path: &Path,
    show_hidden: bool,
    restricted: bool,
) -> Result<Arc<[IdeFsEntry]>> {
    let dir_stamp: Option<DirMetaStamp> = std::fs::metadata(dir_path)
        .ok()
        .filter(|m| m.is_dir())
        .map(|m| (m.modified().ok(), m.len()));
    let cache_key = (dir_path.to_path_buf(), show_hidden, restricted);
    if let Some(stamp) = dir_stamp {
        let mut guard = dir_listing_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let hit_valid = guard
            .map
            .get(&cache_key)
            .is_some_and(|h| h.stamp == stamp && h.cached_at.elapsed() < DIR_LISTING_CACHE_TTL);
        if hit_valid {
            guard.tick = guard.tick.saturating_add(1);
            let tick = guard.tick;
            if let Some(hit) = guard.map.get_mut(&cache_key) {
                hit.last_used_seq = tick;
                return Ok(Arc::clone(&hit.entries));
            }
        }
    }
    let raw_entries = list_local_dir_sync_inner(dir_path, show_hidden, restricted, true)?;
    let byte_weight = listing_byte_weight(&raw_entries);
    let entries: Arc<[IdeFsEntry]> = Arc::from(raw_entries);
    if let Some(stamp) = dir_stamp {
        if byte_weight <= DIR_LISTING_CACHE_MAX_ENTRY_BYTES {
            let mut guard = dir_listing_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = guard.map.remove(&cache_key) {
                guard.total_bytes = guard.total_bytes.saturating_sub(prev.byte_weight);
            }
            if guard.map.len() >= DIR_LISTING_CACHE_CAP
                || guard.total_bytes.saturating_add(byte_weight) > DIR_LISTING_CACHE_MAX_BYTES
            {
                let mut expired_bytes = 0usize;
                guard.map.retain(|_, v| {
                    if v.cached_at.elapsed() < DIR_LISTING_CACHE_TTL {
                        true
                    } else {
                        expired_bytes = expired_bytes.saturating_add(v.byte_weight);
                        false
                    }
                });
                guard.total_bytes = guard.total_bytes.saturating_sub(expired_bytes);
                while guard.map.len() >= DIR_LISTING_CACHE_CAP
                    || guard.total_bytes.saturating_add(byte_weight) > DIR_LISTING_CACHE_MAX_BYTES
                {
                    let Some(oldest) = guard
                        .map
                        .iter()
                        .min_by_key(|(_, v)| v.last_used_seq)
                        .map(|(k, _)| k.clone())
                    else {
                        break;
                    };
                    if let Some(evicted) = guard.map.remove(&oldest) {
                        guard.total_bytes = guard.total_bytes.saturating_sub(evicted.byte_weight);
                    }
                }
            }
            guard.tick = guard.tick.saturating_add(1);
            let tick = guard.tick;
            guard.total_bytes = guard.total_bytes.saturating_add(byte_weight);
            guard.map.insert(
                cache_key,
                CachedDirListing {
                    stamp,
                    cached_at: Instant::now(),
                    last_used_seq: tick,
                    byte_weight,
                    entries: Arc::clone(&entries),
                },
            );
        }
    }
    Ok(entries)
}

#[allow(clippy::disallowed_methods)]
fn list_local_dir_sync_inner(
    dir_path: &Path,
    show_hidden: bool,
    restricted: bool,
    dir_is_canonical: bool,
) -> Result<Vec<IdeFsEntry>> {
    let rd = std::fs::read_dir(dir_path).map_err(|e| map_io_err("list directory", dir_path, e))?;
    // Canonicalize the parent directory ONCE when restricted instead of calling
    // `canonicalize()` on every non-symlink child entry.
    let canon_dir = if !restricted {
        None
    } else if dir_is_canonical {
        Some(dir_path.to_path_buf())
    } else {
        dir_path.canonicalize().ok()
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for item in rd.flatten() {
        let raw_name = item.file_name();
        let name = raw_name.to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        if !show_hidden && is_hidden_tree_entry(&name) {
            continue;
        }
        let Ok(ft) = item.file_type() else { continue };
        let entry_path = item.path();
        if restricted {
            if ft.is_symlink() {
                if otto_core::secret_paths::is_denied_file(&entry_path) {
                    continue;
                }
                if let Ok(canon) = entry_path.canonicalize() {
                    if enforce_non_root_path(&canon).is_err() {
                        continue;
                    }
                }
            } else if let Some(ref cdir) = canon_dir {
                let canon_entry = cdir.join(&raw_name);
                if enforce_non_root_path(&canon_entry).is_err() {
                    continue;
                }
            } else if otto_core::secret_paths::is_denied_file(&entry_path)
                || entry_path
                    .canonicalize()
                    .is_ok_and(|canon| enforce_non_root_path(&canon).is_err())
            {
                continue;
            }
        }
        let meta = if ft.is_symlink() {
            std::fs::metadata(&entry_path).ok()
        } else {
            item.metadata().ok()
        };
        let kind = if ft.is_symlink() {
            match &meta {
                Some(m) if m.is_dir() => IdeFsEntryKind::Dir,
                _ => IdeFsEntryKind::Symlink,
            }
        } else if ft.is_dir() {
            IdeFsEntryKind::Dir
        } else if ft.is_file() {
            IdeFsEntryKind::File
        } else {
            continue;
        };
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
        let path_str = entry_path.to_string_lossy().into_owned();
        let language = if kind == IdeFsEntryKind::Dir {
            None
        } else {
            detect_entry_language(&path_str)
        };
        let entry = IdeFsEntry {
            name,
            path: path_str,
            kind,
            size,
            mtime,
            git_status: None,
            language,
            ignored: false,
        };
        if kind == IdeFsEntryKind::Dir {
            dirs.push(entry);
        } else {
            files.push(entry);
        }
    }

    dirs.sort_by_cached_key(|e| e.name.to_ascii_lowercase());
    files.sort_by_cached_key(|e| e.name.to_ascii_lowercase());
    dirs.extend(files);
    Ok(dirs)
}

pub(super) fn build_remote_tree_entries(
    remote_dir: &str,
    raw_entries: Vec<otto_ssh::SftpEntry>,
    show_hidden: bool,
) -> Vec<IdeFsEntry> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for item in raw_entries {
        if item.name == "." || item.name == ".." {
            continue;
        }
        if !show_hidden && is_hidden_tree_entry(&item.name) {
            continue;
        }
        let kind = match item.kind.as_str() {
            "dir" => IdeFsEntryKind::Dir,
            "symlink" => IdeFsEntryKind::Symlink,
            "file" => IdeFsEntryKind::File,
            _ => continue,
        };
        let full_path = join_remote(remote_dir, &item.name);
        let language = if kind == IdeFsEntryKind::Dir {
            None
        } else {
            detect_entry_language(&full_path)
        };
        let entry = IdeFsEntry {
            name: item.name,
            path: full_path,
            kind,
            size: item.size,
            mtime: item.mtime,
            git_status: None,
            language,
            ignored: false,
        };
        if kind == IdeFsEntryKind::Dir {
            dirs.push(entry);
        } else {
            files.push(entry);
        }
    }
    dirs.sort_by_cached_key(|e| e.name.to_ascii_lowercase());
    files.sort_by_cached_key(|e| e.name.to_ascii_lowercase());
    dirs.extend(files);
    dirs
}

/// Open, `fstat`, bounded-read, hash, and transfer owned bytes into an
/// [`IdeFileReadResp`] on ONE blocking worker (`I14`), avoiding double
/// blocking hops and the extra 4 MiB UTF-8 copy on Tokio.
#[allow(clippy::disallowed_methods)]
pub(super) fn read_local_file_sync(
    canonical: &Path,
    max_bytes: u64,
    force_readonly: bool,
) -> Result<IdeFileReadResp> {
    use std::io::Read;
    let file = std::fs::File::open(canonical).map_err(|e| map_io_err("open file", canonical, e))?;
    let meta = file
        .metadata()
        .map_err(|e| map_io_err("stat file", canonical, e))?;
    if !meta.is_file() {
        return Err(Error::Invalid(format!(
            "'{}' is not a regular file",
            canonical.display()
        )));
    }
    let size = meta.len();
    let read_only = force_readonly || meta.permissions().readonly();
    let cap = (size.min(max_bytes) as usize).saturating_add(1);
    let mut buf = Vec::with_capacity(cap);
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| map_io_err("read file", canonical, e))?;
    let truncated = if buf.len() as u64 > max_bytes {
        buf.truncate(max_bytes as usize);
        true
    } else {
        false
    };
    build_file_read_resp_owned(
        canonical.to_string_lossy().into_owned(),
        buf,
        size,
        read_only,
        truncated,
    )
}

const MAX_FILE_RANGE_LINES: usize = 200;
const MAX_FILE_RANGE_LINE_BYTES: usize = 8 * 1024;

/// Stream ONLY a bounded `[start_line..=end_line]` (1-based inclusive) slice from a
/// local file without loading the entire file into memory (OT-16.18).
#[allow(clippy::disallowed_methods)]
pub(super) fn read_local_file_line_range_sync(
    canonical: &Path,
    raw_start_line: usize,
    raw_end_line: usize,
) -> Result<crate::types::IdeFileRangeResp> {
    use std::io::BufRead;
    let file = std::fs::File::open(canonical).map_err(|e| map_io_err("open file", canonical, e))?;
    let meta = file
        .metadata()
        .map_err(|e| map_io_err("stat file", canonical, e))?;
    if !meta.is_file() {
        return Err(Error::Invalid(format!(
            "'{}' is not a regular file",
            canonical.display()
        )));
    }
    let total_bytes = meta.len();
    let start_line = raw_start_line.max(1);
    let end_line = raw_end_line
        .max(start_line)
        .min(start_line.saturating_add(MAX_FILE_RANGE_LINES - 1));

    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut buf = Vec::with_capacity(1024);
    let mut line_no = 0usize;
    let mut lines = Vec::with_capacity(end_line.saturating_sub(start_line) + 1);
    loop {
        buf.clear();
        let n = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| map_io_err("read file range", canonical, e))?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if line_no >= start_line && line_no <= end_line {
            while matches!(buf.last(), Some(b'\n' | b'\r')) {
                buf.pop();
            }
            if buf.len() > MAX_FILE_RANGE_LINE_BYTES {
                buf.truncate(MAX_FILE_RANGE_LINE_BYTES);
            }
            lines.push(String::from_utf8_lossy(&buf).into_owned());
        }
    }
    let actual_end = if lines.is_empty() {
        start_line.saturating_sub(1)
    } else {
        start_line + lines.len() - 1
    };
    Ok(crate::types::IdeFileRangeResp {
        path: canonical.to_string_lossy().into_owned(),
        start_line,
        end_line: actual_end,
        total_lines: line_no,
        total_bytes,
        lines,
    })
}

#[inline]
fn count_lines_fast(content: &str) -> usize {
    if content.is_empty() {
        return 0;
    }
    let bytes = content.as_bytes();
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    newlines + usize::from(!bytes.ends_with(b"\n"))
}

pub(super) fn build_file_read_resp_owned(
    path: String,
    mut bytes: Vec<u8>,
    size: u64,
    read_only: bool,
    truncated: bool,
) -> Result<IdeFileReadResp> {
    let is_binary = bytes.contains(&0);
    let language = detect_entry_language(&path).unwrap_or_else(|| "plaintext".to_string());
    if is_binary {
        let sha256 = sha256_hex(&bytes);
        return Ok(IdeFileReadResp {
            path,
            content: String::new(),
            language,
            size,
            sha256,
            binary: true,
            read_only: true,
            truncated: true,
            line_count: 0,
            gutter: None,
            symbols: None,
        });
    }
    if truncated {
        let trimmed_len = otto_core::text::trim_incomplete_utf8_tail(&bytes).len();
        bytes.truncate(trimmed_len);
    }
    let sha256 = sha256_hex(&bytes);
    let (content, invalid_utf8) = match String::from_utf8(bytes) {
        Ok(s) => (s, false),
        Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), true),
    };
    let line_count = count_lines_fast(&content);
    Ok(IdeFileReadResp {
        path,
        content,
        language,
        size,
        sha256,
        binary: invalid_utf8,
        read_only: read_only || truncated || invalid_utf8,
        truncated,
        line_count,
        gutter: None,
        symbols: None,
    })
}

pub(crate) fn build_file_read_resp(
    path: String,
    bytes: &[u8],
    size: u64,
    read_only: bool,
    truncated: bool,
) -> Result<IdeFileReadResp> {
    let is_binary = bytes.contains(&0);
    let language = detect_entry_language(&path).unwrap_or_else(|| "plaintext".to_string());
    if is_binary {
        let sha256 = sha256_hex(bytes);
        return Ok(IdeFileReadResp {
            path,
            content: String::new(),
            language,
            size,
            sha256,
            binary: true,
            read_only: true,
            truncated: true,
            line_count: 0,
            gutter: None,
            symbols: None,
        });
    }
    let effective_bytes = if truncated {
        otto_core::text::trim_incomplete_utf8_tail(bytes)
    } else {
        bytes
    };
    let sha256 = sha256_hex(effective_bytes);
    let (content, invalid_utf8) = match std::str::from_utf8(effective_bytes) {
        Ok(s) => (s.to_owned(), false),
        Err(_) => (String::from_utf8_lossy(effective_bytes).into_owned(), true),
    };
    let line_count = count_lines_fast(&content);
    Ok(IdeFileReadResp {
        path,
        content,
        language,
        size,
        sha256,
        binary: invalid_utf8,
        read_only: read_only || truncated || invalid_utf8,
        truncated,
        line_count,
        gutter: None,
        symbols: None,
    })
}

pub(super) fn is_remote_sftp_not_found(err: &Error) -> bool {
    match err {
        Error::NotFound(_) => true,
        Error::Upstream(msg) => {
            let lower = msg.to_ascii_lowercase();
            lower.contains("not found") || lower.contains("no such file")
        }
        _ => false,
    }
}

/// Verify `expected` SHA-256 (when `Some`) and optionally capture up to `capture_max_bytes`
/// of the existing regular file's bytes + hash in a single read pass so Local History
/// pre-edit capture never re-reads or re-hashes `dest`.
pub(super) async fn read_and_verify_local_expected_sha(
    dest: &Path,
    expected: Option<&str>,
    capture_max_bytes: Option<usize>,
) -> Result<Option<(Vec<u8>, String)>> {
    const MAX_HASH_CHECK_BYTES: u64 = 256 * 1024 * 1024;
    let sym_meta = match tokio::fs::symlink_metadata(dest).await {
        Ok(m) => Some(m),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(map_io_err("stat existing file for conflict check", dest, e)),
    };
    let Some(sym_meta) = sym_meta else {
        if let Some(exp) = expected {
            let empty_sha = sha256_hex(&[]);
            if !exp.eq_ignore_ascii_case(&empty_sha) {
                return Err(Error::Conflict(format!(
                    "file '{}' was deleted on disk before save",
                    dest.display()
                )));
            }
        }
        return Ok(None);
    };
    let want_capture = capture_max_bytes.is_some_and(|cap| {
        !sym_meta.file_type().is_symlink() && sym_meta.is_file() && sym_meta.len() <= cap as u64
    });
    if expected.is_none() && !want_capture {
        return Ok(None);
    }

    let mut file = match tokio::fs::File::open(dest).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(exp) = expected {
                let empty_sha = sha256_hex(&[]);
                if !exp.eq_ignore_ascii_case(&empty_sha) {
                    return Err(Error::Conflict(format!(
                        "file '{}' was deleted on disk before save",
                        dest.display()
                    )));
                }
            }
            return Ok(None);
        }
        Err(e) => return Err(map_io_err("read existing file for conflict check", dest, e)),
    };

    if want_capture {
        let cap = capture_max_bytes.unwrap_or(0);
        let mut captured = Vec::with_capacity((sym_meta.len() as usize).min(cap));
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0u64;
        let mut exceeded_capture = false;
        loop {
            let n = file
                .read(&mut buf)
                .await
                .map_err(|e| map_io_err("read existing file for conflict check", dest, e))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > MAX_HASH_CHECK_BYTES {
                return Err(Error::Invalid(format!(
                    "file '{}' exceeds maximum conflict-check size ({MAX_HASH_CHECK_BYTES} bytes)",
                    dest.display()
                )));
            }
            hasher.update(&buf[..n]);
            if !exceeded_capture {
                if captured.len().saturating_add(n) <= cap {
                    captured.extend_from_slice(&buf[..n]);
                } else {
                    exceeded_capture = true;
                    captured = Vec::new();
                    if expected.is_none() {
                        return Ok(None);
                    }
                }
            }
        }
        let actual = hex::encode(hasher.finalize());
        if let Some(exp) = expected {
            if !actual.eq_ignore_ascii_case(exp) {
                return Err(Error::Conflict(format!(
                    "file '{}' changed on disk (expected sha256 {exp}, actual {actual})",
                    dest.display()
                )));
            }
        }
        return Ok((!exceeded_capture).then_some((captured, actual)));
    }

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| map_io_err("read existing file for conflict check", dest, e))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_HASH_CHECK_BYTES {
            return Err(Error::Invalid(format!(
                "file '{}' exceeds maximum conflict-check size ({MAX_HASH_CHECK_BYTES} bytes)",
                dest.display()
            )));
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex::encode(hasher.finalize());
    if let Some(exp) = expected {
        if !actual.eq_ignore_ascii_case(exp) {
            return Err(Error::Conflict(format!(
                "file '{}' changed on disk (expected sha256 {exp}, actual {actual})",
                dest.display()
            )));
        }
    }
    Ok(None)
}

pub(super) async fn verify_remote_expected_sha(
    sftp: &SftpSession,
    remote_path: &str,
    expected: &str,
) -> Result<()> {
    let tmp = tempfile::NamedTempFile::new()
        .map_err(|e| Error::Internal(format!("temp conflict file: {e}")))?;
    let tmp_str = tmp.path().to_string_lossy().into_owned();
    match sftp.download(remote_path, &tmp_str).await {
        Ok(()) => {
            let mut file = tokio::fs::File::open(tmp.path())
                .await
                .map_err(|e| Error::Internal(format!("open conflict file: {e}")))?;
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = file
                    .read(&mut buf)
                    .await
                    .map_err(|e| Error::Internal(format!("read conflict file: {e}")))?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            let actual = hex::encode(hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(Error::Conflict(format!(
                    "remote file '{remote_path}' changed (expected sha256 {expected}, actual {actual})"
                )));
            }
            Ok(())
        }
        Err(err) if is_remote_sftp_not_found(&err) => {
            let empty_sha = sha256_hex(&[]);
            if !expected.eq_ignore_ascii_case(&empty_sha) {
                return Err(Error::Conflict(format!(
                    "remote file '{remote_path}' was deleted before save"
                )));
            }
            Ok(())
        }
        Err(err) => Err(err),
    }
}

pub(super) async fn write_local_atomic(
    dest: &Path,
    bytes: &[u8],
    lsp_pool: Option<&LspPool>,
) -> Result<()> {
    let dest_buf = dest.to_path_buf();
    let payload = bytes.to_vec();
    tokio::task::spawn_blocking(move || -> Result<()> {
        use std::io::Write;
        let parent = dest_buf
            .parent()
            .ok_or_else(|| Error::Invalid("file path has no parent directory".into()))?;
        let existing_perms = std::fs::metadata(&dest_buf).ok().map(|m| m.permissions());
        let mut tmp = tempfile::NamedTempFile::new_in(parent)
            .map_err(|e| map_io_err("create temporary save file", &dest_buf, e))?;
        tmp.write_all(&payload)
            .map_err(|e| map_io_err("write temporary file", tmp.path(), e))?;
        let _ = tmp.as_file().sync_all();
        if let Some(perms) = existing_perms {
            let _ = std::fs::set_permissions(tmp.path(), perms);
        }
        tmp.persist(&dest_buf)
            .map_err(|e| map_io_err("commit file save", &dest_buf, e.error))?;
        Ok(())
    })
    .await
    .map_err(|e| Error::Internal(format!("atomic save worker failed: {e}")))??;
    if let Some(pool) = lsp_pool {
        pool.notify_watched_file(dest, 2);
    }
    invalidate_dir_listing_cache(dest);
    super::search::invalidate_file_index_cache(dest);
    Ok(())
}
