//! Windowed reads of long transcripts. A daily session reaches 60–150 MB and
//! tens of thousands of records; folding all of it to show the last screen
//! is linear in the file (and refused past the whole-file read limits), so a
//! long conversation opens on its RECENT part instead: [`fold_window`] folds
//! only the records of the last few MB before a cursor, and older turns page
//! in by cursor. Record indices stay ABSOLUTE — a window starting at record
//! 18 000 numbers its records from 18 000 — so the paging cursor, turn ids and
//! the live tail's delta cursors mean exactly what they mean for a whole-file
//! fold. [`LineIndex`] maps record index → byte offset without parsing: one
//! streamed newline scan, extended incrementally as the append-only file
//! grows.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use crate::{FoldOpts, Folder, Provider};

/// Files at or below this fold whole (exact cumulative stats); longer ones
/// open on a window.
pub const WHOLE_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Source bytes one window folds. It grows ×4 (up to [`MAX_WINDOW_BYTES`])
/// when the span holds no turn boundary — one giant streamed turn.
pub const WINDOW_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_WINDOW_BYTES: u64 = 64 * 1024 * 1024;
const SCAN_CHUNK: usize = 1 << 20;
const CACHED_INDEXES: usize = 32;
/// Idle TTL for cached `LineIndex`es and tail line-count checkpoints before
/// [`sweep_idle`] evicts them to reclaim RSS.
pub const INDEX_IDLE_TTL: Duration = Duration::from_secs(15 * 60);

/// A pagination cursor accepted by [`fold_window_cursor`]:
/// - [`WindowCursor::Record`] is the legacy 0-based non-blank line number
///   (`"12345"`), kept for full backward compatibility and live-tail deltas.
/// - [`WindowCursor::Byte`] is an O(1) file byte offset (`"b:888540886"`),
///   seeking directly to `[offset - window .. offset]` with zero `0..offset`
///   prefix scan on multi-hundred-MB transcripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCursor {
    Record(usize),
    Byte(u64),
}

impl WindowCursor {
    pub fn parse(s: &str) -> Option<Self> {
        if let Some(rest) = s.strip_prefix("b:") {
            rest.parse::<u64>().ok().map(Self::Byte)
        } else {
            s.parse::<usize>().ok().map(Self::Record)
        }
    }

    pub fn as_record(self) -> Option<usize> {
        match self {
            Self::Record(r) => Some(r),
            Self::Byte(_) => None,
        }
    }
}

impl std::fmt::Display for WindowCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Record(r) => write!(f, "{r}"),
            Self::Byte(b) => write!(f, "b:{b}"),
        }
    }
}

/// True when `path` is long enough to open on a window.
pub fn is_long(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > WHOLE_FILE_BYTES)
}

/// Collect exact file byte offsets of every complete non-blank line inside
/// `slice` (whose byte 0 sits at file offset `base_offset`), matching
/// [`crate::records::for_each_line_bytes`] 1:1.
fn collect_line_byte_offsets(slice: &[u8], base_offset: u64) -> Vec<u64> {
    let mut offsets = Vec::new();
    let mut pos = 0usize;
    for nl in memchr::memchr_iter(b'\n', slice) {
        let mut line = &slice[pos..nl];
        let line_start = pos;
        pos = nl + 1;
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        let trimmed = crate::records::trim_ascii_whitespace(line);
        if trimmed.is_empty() {
            continue;
        }
        if !trimmed[0].is_ascii() && std::str::from_utf8(trimmed).is_ok_and(|s| s.trim().is_empty())
        {
            continue;
        }
        offsets.push(base_offset + line_start as u64);
    }
    offsets
}

/// Byte offset of every record (complete, non-blank line) of one file:
/// record `i` starts at `starts[i]`, matching [`crate::for_each_record`]'s
/// numbering (a line of ASCII whitespace is no record).
#[derive(Clone, Default, Debug)]
pub struct LineIndex {
    pub starts: Vec<u64>,
    /// Offset just past the last complete line scanned.
    pub end: u64,
    file: Option<(u64, u64)>,
}

impl LineIndex {
    /// Scan what was appended since the last call (everything the first
    /// time). A shorter or replaced file is scanned again from 0.
    pub fn update(&mut self, path: &Path) -> std::io::Result<()> {
        let mut f = std::fs::File::open(path)?;
        let meta = f.metadata()?;
        let file = file_id(&meta);
        if meta.len() < self.end || file != self.file {
            *self = Self {
                file,
                ..Self::default()
            };
        }
        let remaining = meta.len() - self.end;
        if remaining == 0 {
            return Ok(());
        }
        f.seek(SeekFrom::Start(self.end))?;
        let mut reader = f.take(remaining);
        let mut buf = vec![0u8; (remaining as usize).min(SCAN_CHUNK)];
        let (mut at, mut line, mut blank) = (self.end, self.end, true);
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            let mut prev = 0usize;
            for nl in memchr::memchr_iter(b'\n', &buf[..n]) {
                if blank && !buf[prev..nl].iter().all(u8::is_ascii_whitespace) {
                    blank = false;
                }
                if !blank {
                    self.starts.push(line);
                }
                let next = at + (nl - prev) as u64 + 1;
                (at, line, blank, self.end) = (next, next, true, next);
                prev = nl + 1;
            }
            let tail = &buf[prev..n];
            if blank && !tail.iter().all(u8::is_ascii_whitespace) {
                blank = false;
            }
            at += tail.len() as u64;
        }
    }
}

#[cfg(unix)]
fn file_id(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}
#[cfg(not(unix))]
fn file_id(_: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

struct CachedIndex {
    slot: Arc<RwLock<Arc<LineIndex>>>,
    last_used: Instant,
}

type IndexCache = HashMap<PathBuf, CachedIndex>;

fn index_cache() -> &'static Mutex<IndexCache> {
    static CACHE: OnceLock<Mutex<IndexCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Shared cached `RwLock<Arc<LineIndex>>` slot brought up to date without
/// cloning the offset vector on concurrent reads.
fn line_index_slot(path: &Path) -> std::io::Result<Arc<RwLock<Arc<LineIndex>>>> {
    let now = Instant::now();
    let slot = {
        let mut map = index_cache().lock().unwrap_or_else(|p| p.into_inner());
        if map.len() >= CACHED_INDEXES && !map.contains_key(path) {
            if let Some(old) = map
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            {
                map.remove(&old);
            }
        }
        let entry = map
            .entry(path.to_path_buf())
            .or_insert_with(|| CachedIndex {
                slot: Arc::default(),
                last_used: now,
            });
        entry.last_used = now;
        entry.slot.clone()
    };
    let meta = std::fs::metadata(path)?;
    let up_to_date = {
        let idx = slot.read().unwrap_or_else(|p| p.into_inner());
        idx.file == file_id(&meta) && idx.end == meta.len()
    };
    if !up_to_date {
        let mut idx = slot.write().unwrap_or_else(|p| p.into_inner());
        Arc::make_mut(&mut *idx).update(path)?;
    }
    Ok(slot)
}

/// Cached `(file_id, byte_offset, record_count, last_used)` for cold tail opens
/// so reopening a long transcript scans 0 bytes before the tail window without
/// allocating a full `LineIndex` (`Vec<u64>`).
type TailCountCache = HashMap<PathBuf, (Option<(u64, u64)>, u64, usize, Instant)>;

fn tail_count_cache() -> &'static Mutex<TailCountCache> {
    static CACHE: OnceLock<Mutex<TailCountCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Evict idle cached `LineIndex`es and tail count checkpoints older than
/// [`INDEX_IDLE_TTL`], shrinking the maps when empty to release RSS.
pub fn sweep_idle() -> usize {
    sweep_idle_with_ttl(INDEX_IDLE_TTL)
}

fn sweep_idle_with_ttl(ttl: Duration) -> usize {
    let mut removed = 0usize;
    {
        let mut map = index_cache().lock().unwrap_or_else(|p| p.into_inner());
        let before = map.len();
        map.retain(|_, entry| {
            Arc::strong_count(&entry.slot) > 1 || entry.last_used.elapsed() < ttl
        });
        removed += before - map.len();
        if map.is_empty() {
            map.shrink_to_fit();
        }
    }
    {
        let mut map = tail_count_cache().lock().unwrap_or_else(|p| p.into_inner());
        let before = map.len();
        map.retain(|_, (_, _, _, used)| used.elapsed() < ttl);
        removed += before - map.len();
        if map.is_empty() {
            map.shrink_to_fit();
        }
    }
    removed
}

/// Offset just past the last `b'\n'` in `f` (matching `LineIndex::end`).
fn last_complete_end(f: &mut std::fs::File, len: u64) -> std::io::Result<u64> {
    const PROBE: usize = 64 * 1024;
    let mut pos = len;
    let mut buf = [0u8; PROBE];
    while pos > 0 {
        let start = pos.saturating_sub(PROBE as u64);
        let want = (pos - start) as usize;
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut buf[..want])?;
        if let Some(nl) = memchr::memrchr(b'\n', &buf[..want]) {
            return Ok(start + nl as u64 + 1);
        }
        pos = start;
    }
    Ok(0)
}

/// Count complete non-blank lines in `[from..to)` using SIMD `memchr_iter`
/// without storing line offsets.
fn count_non_blank_lines(f: &mut std::fs::File, from: u64, to: u64) -> std::io::Result<usize> {
    if to <= from {
        return Ok(0);
    }
    f.seek(SeekFrom::Start(from))?;
    let remaining = to - from;
    let mut reader = f.by_ref().take(remaining);
    let mut buf = vec![0u8; (remaining as usize).min(256 * 1024)];
    let mut count = 0usize;
    let mut blank = true;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(count);
        }
        let mut prev = 0usize;
        for nl in memchr::memchr_iter(b'\n', &buf[..n]) {
            if blank && !buf[prev..nl].iter().all(u8::is_ascii_whitespace) {
                blank = false;
            }
            if !blank {
                count += 1;
            }
            blank = true;
            prev = nl + 1;
        }
        let tail = &buf[prev..n];
        if blank && !tail.iter().all(u8::is_ascii_whitespace) {
            blank = false;
        }
    }
}

/// Count non-blank records strictly before `start`, reusing any cached
/// `(file_id, offset, count)` checkpoint at or before `start`.
fn records_before(
    path: &Path,
    f: &mut std::fs::File,
    fid: Option<(u64, u64)>,
    start: u64,
) -> std::io::Result<usize> {
    if start == 0 {
        return Ok(0);
    }
    let now = Instant::now();
    let cached = {
        let mut map = tail_count_cache().lock().unwrap_or_else(|p| p.into_inner());
        map.get_mut(path).map(|entry| {
            entry.3 = now;
            (entry.0, entry.1, entry.2)
        })
    };
    let count = match cached {
        Some((cf, off, cnt)) if cf == fid && off == start => return Ok(cnt),
        Some((cf, off, cnt)) if cf == fid && off < start => {
            cnt + count_non_blank_lines(f, off, start)?
        }
        _ => count_non_blank_lines(f, 0, start)?,
    };
    let mut map = tail_count_cache().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= CACHED_INDEXES && !map.contains_key(path) {
        if let Some(old) = map
            .iter()
            .min_by_key(|(_, (_, _, _, used))| *used)
            .map(|(k, _)| k.clone())
        {
            map.remove(&old);
        }
    }
    map.insert(path.to_path_buf(), (fid, start, count, now));
    Ok(count)
}

/// Fast seek-to-tail path for cold opens (`before == None` and file larger
/// than `budget`, with no warm `LineIndex`): seeks directly to
/// `end.saturating_sub(budget)`, advances to the first complete non-blank
/// line, and folds in one pass without building a full `LineIndex` (`Vec<u64>`).
fn fold_window_cold_tail<'a>(
    provider: Provider,
    path: &Path,
    opts: FoldOpts<'a>,
    mut budget: u64,
) -> std::io::Result<Option<Window<'a>>> {
    let mut f = std::fs::File::open(path)?;
    let meta = f.metadata()?;
    let len = meta.len();
    if len <= budget {
        return Ok(None);
    }
    let fid = file_id(&meta);
    let end = last_complete_end(&mut f, len)?;
    if end == 0 {
        let mut folder = Folder::new(provider, opts);
        folder.start_at(0);
        folder.set_base(0);
        return Ok(Some(Window {
            folder,
            first: 0,
            start: 0,
            end: 0,
            base: 0,
            base_byte: None,
        }));
    }
    loop {
        let seek_target = end.saturating_sub(budget);
        let read_from = seek_target.saturating_sub(1);
        let read_len = end - read_from;
        let mut raw = Vec::with_capacity(read_len as usize);
        f.seek(SeekFrom::Start(read_from))?;
        f.by_ref().take(read_len).read_to_end(&mut raw)?;

        let mut rel = if seek_target == 0 {
            0usize
        } else if raw.first() == Some(&b'\n') {
            1usize
        } else {
            match memchr::memchr(b'\n', &raw[1..]) {
                Some(nl) => nl + 2,
                None => {
                    if budget < MAX_WINDOW_BYTES {
                        budget = (budget * 4).min(MAX_WINDOW_BYTES);
                        continue;
                    }
                    return Err(crate::limit_exceeded());
                }
            }
        };

        // Advance past any blank lines to match `LineIndex`'s first non-blank line.
        while rel < raw.len() {
            let Some(nl) = memchr::memchr(b'\n', &raw[rel..]) else {
                break;
            };
            if raw[rel..rel + nl].iter().all(u8::is_ascii_whitespace) {
                rel += nl + 1;
            } else {
                break;
            }
        }
        if rel >= raw.len() {
            if seek_target == 0 {
                let mut folder = Folder::new(provider, opts);
                folder.start_at(0);
                folder.set_base(0);
                return Ok(Some(Window {
                    folder,
                    first: 0,
                    start: end,
                    end,
                    base: 0,
                    base_byte: None,
                }));
            }
            if budget < MAX_WINDOW_BYTES {
                budget = (budget * 4).min(MAX_WINDOW_BYTES);
                continue;
            }
            return Ok(None);
        }

        let start = read_from + rel as u64;
        if end - start > budget.max(MAX_WINDOW_BYTES) {
            return Err(crate::limit_exceeded());
        }
        let first = records_before(path, &mut f, fid, start)?;
        let mut folder = Folder::new(provider, opts.clone());
        folder.start_at(first);
        folder.seed_bytes(&raw[rel..]);
        let second = folder.turn_first(1);
        let base = match second {
            _ if first == 0 => 0,
            Some(b) => b,
            None if budget < MAX_WINDOW_BYTES => {
                budget = (budget * 4).min(MAX_WINDOW_BYTES);
                continue;
            }
            None => first,
        };
        folder.set_base(base);
        return Ok(Some(Window {
            folder,
            first,
            start,
            end,
            base,
            base_byte: None,
        }));
    }
}

/// O(1) seek-based window fold using byte offsets (ZERO `0..start` linear
/// scan). Works for BOTH cold open (`before_byte == None`) and `"Load earlier"`
/// (`before_byte == Some(offset)`), emitting `b:<offset>` cursors on pages.
///
/// Record indices inside `[start..end)` start at `start as usize`. Since every
/// non-blank JSONL line is at least 2 bytes (`x\n`), every record in
/// `[start..end)` receives a strictly increasing index `< end`, guaranteeing
/// disjoint turn ids (`r{idx}`) across adjacent windows without scanning bytes
/// before `start`.
fn fold_window_byte<'a>(
    provider: Provider,
    path: &Path,
    opts: FoldOpts<'a>,
    before_byte: Option<u64>,
    mut budget: u64,
) -> std::io::Result<Window<'a>> {
    let mut f = std::fs::File::open(path)?;
    let meta = f.metadata()?;
    let len = meta.len();
    let end = match before_byte {
        Some(b) => b.min(len),
        None => last_complete_end(&mut f, len)?,
    };
    if end == 0 {
        let mut folder = Folder::new(provider, opts);
        folder.start_at(0);
        folder.set_base(0);
        folder.set_byte_window(0, 0, Vec::new());
        return Ok(Window {
            folder,
            first: 0,
            start: 0,
            end: 0,
            base: 0,
            base_byte: Some(0),
        });
    }
    loop {
        let seek_target = end.saturating_sub(budget);
        let read_from = seek_target.saturating_sub(1);
        let read_len = end - read_from;
        let mut raw = Vec::with_capacity(read_len as usize);
        f.seek(SeekFrom::Start(read_from))?;
        f.by_ref().take(read_len).read_to_end(&mut raw)?;

        let mut rel = if seek_target == 0 {
            0usize
        } else if raw.first() == Some(&b'\n') {
            1usize
        } else {
            match memchr::memchr(b'\n', &raw[1..]) {
                Some(nl) => nl + 2,
                None => {
                    if budget < MAX_WINDOW_BYTES {
                        budget = (budget * 4).min(MAX_WINDOW_BYTES);
                        continue;
                    }
                    return Err(crate::limit_exceeded());
                }
            }
        };

        // Advance past blank lines to the first complete non-blank line.
        while rel < raw.len() {
            let Some(nl) = memchr::memchr(b'\n', &raw[rel..]) else {
                break;
            };
            if raw[rel..rel + nl].iter().all(u8::is_ascii_whitespace) {
                rel += nl + 1;
            } else {
                break;
            }
        }
        if rel >= raw.len() {
            if seek_target == 0 {
                let mut folder = Folder::new(provider, opts);
                folder.start_at(0);
                folder.set_base(0);
                folder.set_byte_window(0, 0, Vec::new());
                return Ok(Window {
                    folder,
                    first: 0,
                    start: end,
                    end,
                    base: 0,
                    base_byte: Some(0),
                });
            }
            if budget < MAX_WINDOW_BYTES {
                budget = (budget * 4).min(MAX_WINDOW_BYTES);
                continue;
            }
            return Err(crate::limit_exceeded());
        }

        let start = read_from + rel as u64;
        if end - start > budget.max(MAX_WINDOW_BYTES) {
            return Err(crate::limit_exceeded());
        }
        let slice = &raw[rel..];
        let byte_offsets = collect_line_byte_offsets(slice, start);
        let first = usize::try_from(start).unwrap_or(0);
        let mut folder = Folder::new(provider, opts.clone());
        folder.start_at(first);
        folder.seed_bytes(slice);
        let second = folder.turn_first(1);
        let (base, base_byte) = match second {
            _ if start == 0 => (first, 0),
            Some(b) => {
                let bb = b
                    .checked_sub(first)
                    .and_then(|rel_idx| byte_offsets.get(rel_idx).copied())
                    .unwrap_or(start);
                (b, bb)
            }
            None if budget < MAX_WINDOW_BYTES => {
                budget = (budget * 4).min(MAX_WINDOW_BYTES);
                continue;
            }
            None => (first, start),
        };
        folder.set_base(base);
        folder.set_byte_window(base_byte, first, byte_offsets);
        return Ok(Window {
            folder,
            first,
            start,
            end,
            base,
            base_byte: Some(base_byte),
        });
    }
}

/// Fold a window before `before`, supporting both O(1) byte-offset cursors
/// (`None` / `Some(WindowCursor::Byte(off))`) with zero `0..start` linear scan
/// and backward-compatible line-index cursors (`Some(WindowCursor::Record(r))`).
pub fn fold_window_cursor<'a>(
    provider: Provider,
    path: &Path,
    opts: FoldOpts<'a>,
    before: Option<WindowCursor>,
    budget: u64,
) -> std::io::Result<Window<'a>> {
    match before {
        None => fold_window_byte(provider, path, opts, None, budget),
        Some(WindowCursor::Byte(off)) => fold_window_byte(provider, path, opts, Some(off), budget),
        Some(WindowCursor::Record(r)) => fold_window(provider, path, opts, Some(r), budget),
    }
}

/// The line index of `path`, brought up to date (cached per path, so a
/// re-open scans only what was appended since). Returns an `Arc` handle
/// directly from the cache without cloning the offset vector.
pub fn line_index(path: &Path) -> std::io::Result<Arc<LineIndex>> {
    let slot = line_index_slot(path)?;
    let idx = slot.read().unwrap_or_else(|p| p.into_inner());
    Ok(Arc::clone(&*idx))
}

/// The newest window of `path` for a live tail: the whole file when it is
/// short, else the last [`WINDOW_BYTES`] via O(1) byte-cursor seek (0 prefix
/// scan, emitting `b:<offset>` cursors so `"Load earlier"` stays O(1)).
pub fn fold_recent<'a>(
    provider: Provider,
    path: &Path,
    opts: FoldOpts<'a>,
) -> std::io::Result<Window<'a>> {
    if is_long(path) {
        fold_window_cursor(provider, path, opts, None, WINDOW_BYTES)
    } else {
        fold_window(provider, path, opts, None, WHOLE_FILE_BYTES)
    }
}

/// The first value `found` yields walking `path`'s windows from the newest
/// back to the file's start, one window in memory at a time: a lookup of
/// something an older page showed (an artifact opened after "Load earlier").
pub fn find_back<T>(
    provider: Provider,
    path: &Path,
    opts: FoldOpts<'_>,
    mut found: impl FnMut(crate::Folded) -> Option<T>,
) -> std::io::Result<Option<T>> {
    let mut before: Option<WindowCursor> = None;
    loop {
        let w = fold_window_cursor(provider, path, opts.clone(), before, WINDOW_BYTES)?;
        let base_byte = w.base_byte.unwrap_or(0);
        if let Some(t) = found(w.folder.into_folded()) {
            return Ok(Some(t));
        }
        if base_byte == 0 {
            return Ok(None);
        }
        before = Some(WindowCursor::Byte(base_byte));
    }
}

/// A fold of the newest records before a cursor.
pub struct Window<'a> {
    pub folder: Folder<'a>,
    /// First record folded and its byte offset; the span ends at `end` (the
    /// offset of the cursor's record, or past the last complete line).
    pub first: usize,
    pub start: u64,
    pub end: u64,
    /// First record of the first WHOLE turn: a span that starts mid-file may
    /// cut its first turn, so pages start here and the cut turn opens whole
    /// on the page before (0 when the window reaches the file's start).
    pub base: usize,
    /// When `Some(b)`, this window was read by O(1) byte seek and `b` is the
    /// exact byte offset of the first whole turn (`0` at file start).
    pub base_byte: Option<u64>,
}

/// Fold the records before `before` (the file's end when `None`) that fit
/// in `budget` source bytes, numbering them absolutely. Only that span is
/// read and parsed (Codex prescans the same span for its era flags). A span
/// with no turn boundary grows ×4 up to [`MAX_WINDOW_BYTES`]; a single record
/// above that is the one case still refused (`OutOfMemory`).
pub fn fold_window<'a>(
    provider: Provider,
    path: &Path,
    opts: FoldOpts<'a>,
    before: Option<usize>,
    mut budget: u64,
) -> std::io::Result<Window<'a>> {
    if before.is_none()
        && !index_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(path)
    {
        if let Some(window) = fold_window_cold_tail(provider, path, opts.clone(), budget)? {
            return Ok(window);
        }
    }
    let index = line_index(path)?;
    let stop = before.unwrap_or(usize::MAX).min(index.starts.len());
    let end = index.starts.get(stop).copied().unwrap_or(index.end);
    loop {
        let first = index.starts[..stop]
            .partition_point(|s| s + budget < end)
            .min(stop.saturating_sub(1));
        let start = index.starts.get(first).copied().unwrap_or(end);
        if end - start > budget.max(MAX_WINDOW_BYTES) {
            return Err(crate::limit_exceeded());
        }
        let mut bytes = Vec::with_capacity((end - start) as usize);
        let mut f = std::fs::File::open(path)?;
        f.seek(SeekFrom::Start(start))?;
        f.take(end - start).read_to_end(&mut bytes)?;
        let mut folder = Folder::new(provider, opts.clone());
        folder.start_at(first);
        folder.seed_bytes(&bytes);
        let second = folder.turn_first(1);
        let base = match second {
            _ if first == 0 => 0,
            Some(b) => b,
            None if budget < MAX_WINDOW_BYTES => {
                budget = (budget * 4).min(MAX_WINDOW_BYTES);
                continue;
            }
            None => first,
        };
        folder.set_base(base);
        return Ok(Window {
            folder,
            first,
            start,
            end,
            base,
            base_byte: None,
        });
    }
}

#[cfg(test)]
mod perf_guard_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn perf_guard_transcript_byte_cursor_tail_reads_bounded_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sparse-subagent.jsonl");

        // Build a synthetic >24 MiB sparse transcript with valid Claude turns
        // near 20 MiB and 24 MiB. An O(N) full-file scan would read >24 MiB;
        // O(1) byte-offset tail + "Load earlier" must read <= 2 * WINDOW_BYTES.
        let mut f = std::fs::File::create(&path).unwrap();
        let make_turn = |n: usize| -> String {
            format!(
                "{{\"type\":\"user\",\"uuid\":\"u{n}\",\"timestamp\":\"2026-12-15T10:00:{:02}Z\",\"message\":{{\"role\":\"user\",\"content\":\"question {n}\"}}}}\n\
                 {{\"type\":\"assistant\",\"uuid\":\"a{n}\",\"timestamp\":\"2026-12-15T10:00:{:02}Z\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"answer {n}\"}}]}}}}\n",
                n % 60,
                n % 60,
            )
        };
        f.seek(SeekFrom::Start(18 * 1024 * 1024)).unwrap();
        f.write_all(b"\n").unwrap();
        for n in 0..8 {
            f.write_all(make_turn(n).as_bytes()).unwrap();
        }
        f.seek(SeekFrom::Start(24 * 1024 * 1024)).unwrap();
        f.write_all(b"\n").unwrap();
        for n in 100..112 {
            f.write_all(make_turn(n).as_bytes()).unwrap();
        }
        f.flush().unwrap();

        let file_len = std::fs::metadata(&path).unwrap().len();
        assert!(file_len > 24 * 1024 * 1024);

        let tail = fold_window_cursor(
            Provider::Claude,
            &path,
            FoldOpts::default(),
            None,
            WINDOW_BYTES,
        )
        .unwrap();
        let tail_span = tail.end - tail.start;
        assert!(
            tail_span <= 2 * WINDOW_BYTES,
            "cold tail window span {tail_span} exceeded 2 * WINDOW_BYTES"
        );
        let base_byte = tail
            .base_byte
            .expect("cold tail on >24 MiB file must return O(1) byte cursor");
        assert!(
            base_byte >= 20 * 1024 * 1024,
            "cold tail must seek near EOF instead of byte 0 (got {base_byte})"
        );

        let earlier = fold_window_cursor(
            Provider::Claude,
            &path,
            FoldOpts::default(),
            Some(WindowCursor::Byte(base_byte)),
            WINDOW_BYTES,
        )
        .unwrap();
        let earlier_span = earlier.end - earlier.start;
        assert!(
            earlier_span <= 2 * WINDOW_BYTES,
            "Load earlier window span {earlier_span} exceeded 2 * WINDOW_BYTES"
        );
        assert!(earlier.end <= base_byte);

        // AT-1: fold_recent on a >8 MiB transcript must also use O(1) byte cursor
        // with zero LineIndex allocation and emit `b:<offset>` cursors.
        let recent = fold_recent(Provider::Claude, &path, FoldOpts::default()).unwrap();
        assert!(recent.base_byte.is_some_and(|b| b >= 20 * 1024 * 1024));
        assert!(recent.end - recent.start <= 2 * WINDOW_BYTES);
        let page = recent.folder.page(None, 60, vec![]);
        assert!(page.cursor.starts_with("b:") && page.has_earlier);
        assert!(
            !index_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(&path),
            "fold_recent on >8 MiB must NOT build a full-file LineIndex"
        );
    }

    #[test]
    fn sweep_idle_evicts_expired_line_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("small.jsonl");
        std::fs::write(
            &path,
            b"{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}\n",
        )
        .unwrap();
        let idx = line_index(&path).unwrap();
        assert_eq!(idx.starts.len(), 1);
        drop(idx);
        assert!(index_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&path));
        let evicted = sweep_idle_with_ttl(Duration::ZERO);
        assert!(evicted >= 1);
        assert!(!index_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&path));
    }
}
