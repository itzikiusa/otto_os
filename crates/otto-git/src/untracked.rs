//! In-process untracked file diffs & summaries (zero `git diff --no-index`
//! subprocess spawns).
//!
//! Security invariants preserved:
//! - Every path is verified repo-relative (no `..`, leading `/`, or NUL).
//! - `symlink_metadata` is checked before any read: symlinks render their
//!   target path as a single `+` line with mode `120000` and are NEVER followed.
//! - Regular files are opened with `O_NOFOLLOW` on Unix to prevent TOCTOU
//!   symlink-swap races.
//! - Binary detection mirrors Git's 8,000-byte NUL probe via SIMD `memchr`.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use otto_core::api::{DiffLine, FileChangeStatus, FileDiff, Hunk, LineOrigin};
use otto_core::{Error, Result};

use crate::parse::DiffCaps;

/// Upfront size ceiling for `untracked_summary` line counting (4 MiB):
/// anything larger is flagged `too_large: Some(true)` without reading disk.
const SUMMARY_MAX_READ_BYTES: u64 = 4 * 1024 * 1024;
/// Binary detection probe window, matching Git's `buffer_is_binary` (8,000 B).
const BINARY_PROBE_BYTES: usize = 8000;

fn is_safe_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\0')
        && !Path::new(rel).components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

fn open_regular_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn file_mode_str(meta: &std::fs::Metadata) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            return "100755";
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    "100644"
}

fn is_binary_bytes(bytes: &[u8]) -> bool {
    memchr::memchr(0, &bytes[..bytes.len().min(BINARY_PROBE_BYTES)]).is_some()
}

fn read_link_target_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    let target = std::fs::read_link(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(target.as_os_str().as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        Ok(target.to_string_lossy().into_owned().into_bytes())
    }
}

fn read_capped(path: &Path, cap: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let fh = open_regular_nofollow(path)?;
    let limit = (cap as u64).saturating_add(1);
    let mut buf = Vec::new();
    let mut taken = fh.take(limit);
    taken.read_to_end(&mut buf)?;
    let overflow = buf.len() > cap;
    if overflow {
        buf.truncate(cap);
    }
    Ok((buf, overflow))
}

type SummaryCacheVal = (bool, Option<u32>, Option<bool>);
type SummaryCacheMap = HashMap<(PathBuf, u64, u128), SummaryCacheVal>;

fn summary_stat_cache() -> &'static Mutex<SummaryCacheMap> {
    static C: OnceLock<Mutex<SummaryCacheMap>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn summarize_one(root: &Path, f: &str) -> FileDiff {
    let (is_binary, lines, too_large) = if !is_safe_rel_path(f) {
        (false, None, None)
    } else {
        let full = root.join(f);
        match std::fs::symlink_metadata(&full) {
            // A symlink's "content" is its target: one line.
            Ok(m) if m.file_type().is_symlink() => (false, Some(1), None),
            Ok(m) if m.is_file() => {
                let len = m.len();
                let mtime_ns = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                let cached = (mtime_ns > 0)
                    .then(|| {
                        summary_stat_cache()
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .get(&(full.clone(), len, mtime_ns))
                            .copied()
                    })
                    .flatten();
                if let Some(hit) = cached {
                    hit
                } else {
                    let mut read_failed = false;
                    let computed = if len == 0 {
                        (false, Some(0), None)
                    } else if len > SUMMARY_MAX_READ_BYTES {
                        (false, None, Some(true))
                    } else {
                        match open_regular_nofollow(&full) {
                            Ok(mut fh) => {
                                let buf_len = (len as usize).min(64 * 1024);
                                let mut buf = vec![0u8; buf_len];
                                let (mut n, mut last, mut first) = (0u32, b'\n', true);
                                let mut binary = false;
                                loop {
                                    let k = match fh.read(&mut buf) {
                                        Ok(0) => break,
                                        Err(_) => {
                                            read_failed = true;
                                            break;
                                        }
                                        Ok(k) => k,
                                    };
                                    if first {
                                        binary = is_binary_bytes(&buf[..k]);
                                        first = false;
                                        if binary {
                                            break;
                                        }
                                    }
                                    n = n.saturating_add(
                                        memchr::memchr_iter(b'\n', &buf[..k]).count() as u32,
                                    );
                                    last = buf[k - 1];
                                }
                                if read_failed {
                                    (false, None, None)
                                } else if binary {
                                    (true, None, None)
                                } else {
                                    (
                                        false,
                                        Some(n.saturating_add(u32::from(last != b'\n'))),
                                        None,
                                    )
                                }
                            }
                            Err(_) => {
                                read_failed = true;
                                (false, None, None)
                            }
                        }
                    };
                    if mtime_ns > 0 && !read_failed {
                        let mut c = summary_stat_cache()
                            .lock()
                            .unwrap_or_else(|p| p.into_inner());
                        if c.len() >= 8192 {
                            c.clear();
                        }
                        c.insert((full, len, mtime_ns), computed);
                    }
                    computed
                }
            }
            _ => (false, None, None),
        }
    };
    FileDiff {
        fingerprint: String::new(),
        language: crate::parse::lang_from_ext(f),
        path: f.to_string(),
        old_path: None,
        is_binary,
        hunks: Vec::new(),
        too_large,
        hunks_omitted: Some(true),
        added: lines,
        deleted: lines.map(|_| 0),
        status: Some(FileChangeStatus::Added),
    }
}

/// Summary rows for untracked files (what `Working` renders as fully-added
/// diffs), counted directly from disk with SIMD newline scanning and an
/// upfront 4 MiB ceiling. Parallelized across threads when `files.len() > 8`.
pub(crate) fn untracked_summary(root: &Path, files: &[String]) -> Vec<FileDiff> {
    if files.len() <= 8 {
        return files.iter().map(|f| summarize_one(root, f)).collect();
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min(files.len());
    let chunk_size = files.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in files.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                chunk
                    .iter()
                    .map(|f| summarize_one(root, f))
                    .collect::<Vec<_>>()
            }));
        }
        let mut out = Vec::with_capacity(files.len());
        for h in handles {
            if let Ok(part) = h.join() {
                out.extend(part);
            }
        }
        out
    })
}

/// Build `FileDiff`s directly for untracked files in `Working` diffs (zero
/// patch formatting and zero re-parsing). Returns `(files, truncated)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_untracked_file_diffs(
    root: &Path,
    files: &[String],
    caps: Option<DiffCaps>,
    used_lines: usize,
    used_bytes: usize,
    mut captured_bytes: usize,
    already_truncated: bool,
    stdout_cap: usize,
) -> Result<(Vec<FileDiff>, bool)> {
    let mut rem_lines = caps.map(|c| c.total_lines.saturating_sub(used_lines));
    let mut rem_bytes = caps.map(|c| c.total_bytes.saturating_sub(used_bytes));
    let raw_budget = caps.map(|c| {
        c.total_bytes
            .saturating_mul(2)
            .saturating_add(64 * 1024)
            .min(stdout_cap)
    });
    let file_capture_limit = caps.map(|c| {
        c.file_bytes
            .saturating_mul(2)
            .saturating_add(64 * 1024)
            .min(stdout_cap)
    });
    let child_limit = file_capture_limit
        .zip(raw_budget)
        .map(|(file, total)| file.min(total));
    let aggregate_cut = child_limit
        .zip(file_capture_limit)
        .is_some_and(|(child, file)| child < file);

    let mut out = Vec::with_capacity(files.len());
    let mut truncated = already_truncated;
    let mut consumed = 0usize;

    for f in files {
        if truncated || raw_budget.is_some_and(|budget| captured_bytes >= budget) {
            truncated = true;
            break;
        }
        consumed += 1;
        if !is_safe_rel_path(f) {
            continue;
        }
        let full = root.join(f);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };

        if meta.file_type().is_symlink() {
            let Ok(target_bytes) = read_link_target_bytes(&full) else {
                continue;
            };
            let content = String::from_utf8_lossy(&target_bytes).into_owned();
            let line_bytes = content.len() + 1;
            captured_bytes = captured_bytes.saturating_add(line_bytes);
            if caps.is_none() && captured_bytes > stdout_cap {
                return Err(Error::Upstream(format!(
                    "working diff exceeds the {stdout_cap}-byte aggregate patch limit; request individual files"
                )));
            }
            let row = admit_text_file(
                f,
                1,
                line_bytes,
                caps,
                &mut rem_lines,
                &mut rem_bytes,
                &mut truncated,
                || {
                    vec![Hunk {
                        header: "@@ -0,0 +1 @@".into(),
                        lines: vec![DiffLine {
                            origin: LineOrigin::Add,
                            content,
                            old_line: None,
                            new_line: Some(1),
                            eol: None,
                        }],
                    }]
                },
            );
            out.push(row);
            continue;
        }

        if !meta.is_file() {
            continue;
        }

        let file_len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        if caps.is_none() && captured_bytes.saturating_add(file_len) > stdout_cap {
            return Err(Error::Upstream(format!(
                "working diff exceeds the {stdout_cap}-byte aggregate patch limit; request individual files"
            )));
        }

        // Fast upfront cut check: avoids reading huge files into RAM when
        // they already exceed the safety capture ceiling.
        if let Some(lim) = child_limit {
            if file_len > lim {
                captured_bytes = captured_bytes.saturating_add(lim);
                let mut row = summarize_one(root, f);
                if aggregate_cut {
                    truncated = true;
                } else {
                    row.too_large = Some(true);
                }
                out.push(row);
                if raw_budget.is_some_and(|budget| captured_bytes > budget) {
                    truncated = true;
                }
                continue;
            }
        }

        let read_cap = child_limit.unwrap_or_else(|| stdout_cap.saturating_sub(captured_bytes));
        let Ok((bytes, cut)) = read_capped(&full, read_cap) else {
            continue;
        };
        captured_bytes = captured_bytes.saturating_add(bytes.len());
        if caps.is_none() && (cut || captured_bytes > stdout_cap) {
            return Err(Error::Upstream(format!(
                "working diff exceeds the {stdout_cap}-byte aggregate patch limit; request individual files"
            )));
        }
        if cut {
            let mut row = summarize_one(root, f);
            if aggregate_cut {
                truncated = true;
            } else {
                row.too_large = Some(true);
            }
            out.push(row);
            if raw_budget.is_some_and(|budget| captured_bytes > budget) {
                truncated = true;
            }
            continue;
        }

        if is_binary_bytes(&bytes) {
            out.push(FileDiff {
                fingerprint: String::new(),
                language: crate::parse::lang_from_ext(f),
                path: f.clone(),
                old_path: None,
                is_binary: true,
                hunks: Vec::new(),
                too_large: None,
                hunks_omitted: None,
                added: None,
                deleted: None,
                status: Some(FileChangeStatus::Added),
            });
            continue;
        }

        if bytes.is_empty() {
            out.push(FileDiff {
                fingerprint: String::new(),
                language: crate::parse::lang_from_ext(f),
                path: f.clone(),
                old_path: None,
                is_binary: false,
                hunks: Vec::new(),
                too_large: None,
                hunks_omitted: None,
                added: Some(0),
                deleted: Some(0),
                status: Some(FileChangeStatus::Added),
            });
            continue;
        }

        // Count lines + rendered bytes directly before allocating DiffLines so
        // oversized/over-budget files allocate zero line structs.
        let (line_count, rendered_bytes) = measure_text_lines(&bytes);
        let row = admit_text_file(
            f,
            line_count,
            rendered_bytes,
            caps,
            &mut rem_lines,
            &mut rem_bytes,
            &mut truncated,
            || build_added_hunks(&bytes, line_count),
        );
        out.push(row);
        if raw_budget.is_some_and(|budget| captured_bytes > budget) {
            truncated = true;
        }
    }

    if consumed < files.len() {
        out.extend(untracked_summary(root, &files[consumed..]));
        truncated = true;
    }
    Ok((out, truncated))
}

fn measure_text_lines(bytes: &[u8]) -> (usize, usize) {
    let mut lines = 0usize;
    let mut rendered_bytes = 0usize;
    let mut start = 0usize;
    for nl in memchr::memchr_iter(b'\n', bytes) {
        let mut end = nl;
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        lines += 1;
        rendered_bytes += (end - start) + 1;
        start = nl + 1;
    }
    if start < bytes.len() {
        let mut end = bytes.len();
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        lines += 1;
        rendered_bytes += (end - start) + 1;
    }
    (lines, rendered_bytes)
}

fn build_added_hunks(bytes: &[u8], line_count: usize) -> Vec<Hunk> {
    let mut lines = Vec::with_capacity(line_count);
    let mut start = 0usize;
    let mut line_no = 1u32;
    for nl in memchr::memchr_iter(b'\n', bytes) {
        let mut end = nl;
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        lines.push(DiffLine {
            origin: LineOrigin::Add,
            content: String::from_utf8_lossy(&bytes[start..end]).into_owned(),
            old_line: None,
            new_line: Some(line_no),
            eol: None,
        });
        line_no = line_no.saturating_add(1);
        start = nl + 1;
    }
    if start < bytes.len() {
        let mut end = bytes.len();
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        lines.push(DiffLine {
            origin: LineOrigin::Add,
            content: String::from_utf8_lossy(&bytes[start..end]).into_owned(),
            old_line: None,
            new_line: Some(line_no),
            eol: None,
        });
    }
    let header = if line_count == 1 {
        "@@ -0,0 +1 @@".to_string()
    } else {
        format!("@@ -0,0 +1,{line_count} @@")
    };
    vec![Hunk { header, lines }]
}

#[allow(clippy::too_many_arguments)]
fn admit_text_file(
    path: &str,
    line_count: usize,
    rendered_bytes: usize,
    caps: Option<DiffCaps>,
    rem_lines: &mut Option<usize>,
    rem_bytes: &mut Option<usize>,
    truncated: &mut bool,
    build_hunks: impl FnOnce() -> Vec<Hunk>,
) -> FileDiff {
    let added = Some(u32::try_from(line_count).unwrap_or(u32::MAX));
    let mut base = FileDiff {
        fingerprint: String::new(),
        language: crate::parse::lang_from_ext(path),
        path: path.to_string(),
        old_path: None,
        is_binary: false,
        hunks: Vec::new(),
        too_large: None,
        hunks_omitted: None,
        added,
        deleted: Some(0),
        status: Some(FileChangeStatus::Added),
    };
    if let Some(c) = caps {
        if line_count > c.file_lines || rendered_bytes > c.file_bytes {
            base.too_large = Some(true);
            base.hunks_omitted = Some(true);
            return base;
        }
        let fits_total = !*truncated
            && rem_lines.is_none_or(|r| line_count <= r)
            && rem_bytes.is_none_or(|r| rendered_bytes <= r);
        if !fits_total {
            *truncated = true;
            base.hunks_omitted = Some(true);
            return base;
        }
        if let Some(r) = rem_lines.as_mut() {
            *r = r.saturating_sub(line_count);
        }
        if let Some(r) = rem_bytes.as_mut() {
            *r = r.saturating_sub(rendered_bytes);
        }
    }
    base.hunks = build_hunks();
    base
}

/// Push `slice` into `out` up to `max` total length, returning `true` if cut.
fn push_capped_bytes(out: &mut Vec<u8>, slice: &[u8], max: usize) -> bool {
    let rem = max.saturating_sub(out.len());
    if slice.len() > rem {
        out.extend_from_slice(&slice[..rem]);
        true
    } else {
        out.extend_from_slice(slice);
        false
    }
}

/// Stream a single untracked file as unified diff bytes directly into `out`,
/// bounded to `max` total bytes. Returns `Ok(cut)`.
fn stream_one_unified_bytes(
    root: &Path,
    file: &str,
    out: &mut Vec<u8>,
    max: usize,
) -> Result<bool> {
    if !is_safe_rel_path(file) {
        return Ok(false);
    }
    let full = root.join(file);
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(Error::Upstream(format!("stat untracked {file}: {e}"))),
    };

    if meta.file_type().is_symlink() {
        let target = read_link_target_bytes(&full)
            .map_err(|e| Error::Upstream(format!("readlink {file}: {e}")))?;
        let header = format!(
            "diff --git a/{file} b/{file}\nnew file mode 120000\nindex 0000000..0000000\n--- /dev/null\n+++ b/{file}\n@@ -0,0 +1 @@\n+"
        );
        if push_capped_bytes(out, header.as_bytes(), max) {
            return Ok(true);
        }
        if push_capped_bytes(out, &target, max) {
            return Ok(true);
        }
        return Ok(push_capped_bytes(
            out,
            b"\n\\ No newline at end of file\n",
            max,
        ));
    }

    if !meta.is_file() {
        return Ok(false);
    }

    let mode = file_mode_str(&meta);
    let remaining = max.saturating_sub(out.len());
    if remaining == 0 {
        return Ok(true);
    }
    // Bound raw read to remaining bytes (the rendered patch is at least as long
    // as the file bytes because every line adds a `+` prefix plus the header).
    let (bytes, cut) = read_capped(&full, remaining)
        .map_err(|e| Error::Upstream(format!("read untracked {file}: {e}")))?;

    if is_binary_bytes(&bytes) {
        let msg = format!(
            "diff --git a/{file} b/{file}\nnew file mode {mode}\nindex 0000000..0000000\nBinary files /dev/null and b/{file} differ\n"
        );
        return Ok(push_capped_bytes(out, msg.as_bytes(), max));
    }

    if bytes.is_empty() {
        let msg =
            format!("diff --git a/{file} b/{file}\nnew file mode {mode}\nindex 0000000..0000000\n");
        return Ok(push_capped_bytes(out, msg.as_bytes(), max));
    }

    let line_count = memchr::memchr_iter(b'\n', &bytes).count()
        + usize::from(bytes.last().copied() != Some(b'\n'));
    let range = if line_count == 1 {
        "+1".to_string()
    } else {
        format!("+1,{line_count}")
    };
    let header = format!(
        "diff --git a/{file} b/{file}\nnew file mode {mode}\nindex 0000000..0000000\n--- /dev/null\n+++ b/{file}\n@@ -0,0 {range} @@\n"
    );
    if push_capped_bytes(out, header.as_bytes(), max) {
        return Ok(true);
    }

    let mut start = 0usize;
    for nl in memchr::memchr_iter(b'\n', &bytes) {
        if push_capped_bytes(out, b"+", max) || push_capped_bytes(out, &bytes[start..=nl], max) {
            return Ok(true);
        }
        start = nl + 1;
    }
    if start < bytes.len()
        && (push_capped_bytes(out, b"+", max)
            || push_capped_bytes(out, &bytes[start..], max)
            || push_capped_bytes(out, b"\n\\ No newline at end of file\n", max))
    {
        return Ok(true);
    }
    Ok(cut)
}

/// Stream untracked files listed by `git ls-files -z` into `out`, bounded by
/// `max` bytes and 128 files. Returns `Ok(cut)`.
pub(crate) fn append_untracked_unified_bytes(
    root: &Path,
    names: &[u8],
    out: &mut Vec<u8>,
    max: usize,
) -> Result<bool> {
    let mut cut = false;
    // split_inclusive keeps an incomplete final pathname from becoming
    // a different file when the filename window ends mid-record.
    for (index, name) in names.split_inclusive(|b| *b == 0).enumerate() {
        if index == 128 || name.last() != Some(&0) || out.len() >= max {
            cut = true;
            break;
        }
        let Ok(file) = std::str::from_utf8(&name[..name.len() - 1]) else {
            cut = true;
            continue;
        };
        if stream_one_unified_bytes(root, file, out, max)? {
            cut = true;
        }
    }
    Ok(cut)
}

/// Append untracked files to a review diff string in-process, honoring the
/// total byte budget, per-file byte cap, file count ceiling, and omission
/// markers (`otto_review::engine::diff_is_partial`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_review_untracked_diff(
    root: &Path,
    files: &[String],
    out: &mut String,
    untracked_budget: usize,
    file_cap: usize,
    max_files: usize,
    max_omitted_blocks: usize,
    omitted_marker: &str,
) -> Result<()> {
    let (take, over_count) = files.split_at(files.len().min(max_files));
    let mut omitted: Vec<(&str, &'static str)> = Vec::new();
    let mut consumed = 0usize;
    let mut scratch: Vec<u8> = Vec::new();

    for f in take {
        let remaining = untracked_budget.saturating_sub(out.len());
        if remaining == 0 {
            omitted.push((f.as_str(), "review size cap reached"));
            consumed += 1;
            break;
        }
        consumed += 1;
        let cap = remaining.min(file_cap);
        scratch.clear();
        let clipped_raw = stream_one_unified_bytes(root, f, &mut scratch, cap + 1)?;
        let mut patch = String::from_utf8_lossy(&scratch).into_owned();
        let clipped = clipped_raw || patch.len() > cap;
        if clipped && patch.len() > cap {
            let mut end = cap;
            while !patch.is_char_boundary(end) {
                end -= 1;
            }
            let end = patch[..end].rfind('\n').map_or(0, |i| i + 1);
            patch.truncate(end);
        } else if clipped {
            // Clipped at raw byte cap; trim partial trailing line cleanly.
            let end = patch.rfind('\n').map_or(0, |i| i + 1);
            patch.truncate(end);
        }
        if !patch.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&patch);
        }
        if clipped {
            use std::fmt::Write as _;
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            let _ = writeln!(
                out,
                "{omitted_marker}untracked file clipped at the review size cap — read {f} on disk)"
            );
        }
    }
    for f in &take[consumed..] {
        omitted.push((f.as_str(), "review size cap reached"));
    }
    for f in over_count {
        omitted.push((f.as_str(), "too many untracked files"));
    }
    if !omitted.is_empty() && !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for (path, why) in omitted.iter().take(max_omitted_blocks) {
        use std::fmt::Write as _;
        let _ = writeln!(
            out,
            "--- a/{path}\n+++ b/{path}\n{omitted_marker}{why} — read the file on disk)"
        );
    }
    if omitted.len() > max_omitted_blocks {
        use std::fmt::Write as _;
        let _ = writeln!(
            out,
            "{omitted_marker}{} more untracked files not shown — review size cap reached)",
            omitted.len() - max_omitted_blocks
        );
    }
    Ok(())
}

#[test]
fn untracked_summary_distinguishes_empty_from_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("empty"), b"").unwrap();
    std::fs::File::create(dir.path().join("large"))
        .unwrap()
        .set_len(SUMMARY_MAX_READ_BYTES + 1)
        .unwrap();
    let rows = untracked_summary(dir.path(), &["empty".into(), "gone".into(), "large".into()]);
    assert_eq!(rows[0].added, Some(0));
    assert_eq!(rows[1].added, None);
    assert_eq!(rows[2].added, None);
    assert_eq!(rows[2].too_large, Some(true));
}
