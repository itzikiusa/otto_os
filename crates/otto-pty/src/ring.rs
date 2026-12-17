//! Bounded zero-copy chunk ring buffer for PTY scrollback.
//!
//! Appending PTY output pushes `Bytes` chunks in O(1) with zero heap
//! allocations and zero byte copies, capping retained bytes at `max_bytes`.
//! Line splitting (`\n`) and `max_lines` bounds are applied lazily on the cold
//! read paths (`tail`, `len`, `lines`, `search`).

use std::collections::VecDeque;
use std::sync::Arc;

use bytes::Bytes;

/// Default maximum number of retained lines.
pub const DEFAULT_MAX_LINES: usize = 10_000;
/// Default maximum number of retained bytes (2 MiB).
pub const DEFAULT_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Bounded zero-copy byte chunk ring buffer.
pub struct RingBuffer {
    chunks: VecDeque<Bytes>,
    bytes: usize,
    /// Logical byte prefix already evicted from `chunks[0]`.
    front_offset: usize,
    max_lines: usize,
    max_bytes: usize,
}

impl RingBuffer {
    pub fn new(max_lines: usize, max_bytes: usize) -> Self {
        Self {
            chunks: VecDeque::new(),
            bytes: 0,
            front_offset: 0,
            max_lines,
            max_bytes,
        }
    }

    /// A ring that keeps nothing: `push` returns at once. The PTY holder's
    /// mirror uses it (perf 01 N1) — search and `tail` are daemon-side only,
    /// so the holder never reads its ring and must not pay a line split +
    /// allocation per chunk for one.
    pub fn disabled() -> Self {
        Self::new(0, 0)
    }

    /// Append owned PTY output bytes in O(1) without copying or line-splitting.
    pub fn push_bytes(&mut self, data: Bytes) {
        if self.max_lines == 0 || self.max_bytes == 0 || data.is_empty() {
            return;
        }
        if data.len() >= self.max_bytes {
            let tail = data.slice(data.len() - self.max_bytes..);
            self.chunks.clear();
            self.bytes = tail.len();
            self.front_offset = 0;
            self.chunks.push_back(tail);
            return;
        }
        self.bytes += data.len();
        self.chunks.push_back(data);
        while self.bytes > self.max_bytes {
            let excess = self.bytes - self.max_bytes;
            let Some(front) = self.chunks.front() else {
                self.bytes = 0;
                self.front_offset = 0;
                break;
            };
            let avail = front.len() - self.front_offset;
            if avail <= excess {
                self.chunks.pop_front();
                self.bytes -= avail;
                self.front_offset = 0;
            } else {
                self.front_offset += excess;
                self.bytes = self.max_bytes;
            }
        }
    }

    /// Append raw PTY output slice (copies into a `Bytes` chunk; hot paths use
    /// [`Self::push_bytes`] directly).
    pub fn push(&mut self, data: &[u8]) {
        if self.max_lines == 0 || self.max_bytes == 0 || data.is_empty() {
            return;
        }
        let slice = if data.len() > self.max_bytes {
            &data[data.len() - self.max_bytes..]
        } else {
            data
        };
        self.push_bytes(Bytes::copy_from_slice(slice));
    }

    #[inline]
    fn chunk_slice(&self, idx: usize) -> &[u8] {
        let chunk = &self.chunks[idx];
        if idx == 0 {
            &chunk[self.front_offset..]
        } else {
            chunk
        }
    }

    /// Logical byte offset (from the retained start) where the newest `lines`
    /// lines begin. Scans backwards lazily over `chunks`.
    fn tail_start_offset(&self, lines: usize) -> usize {
        if self.bytes == 0 || lines == 0 {
            return self.bytes;
        }
        let mut pos_end = self.bytes;
        let mut seen_lines = 0usize;
        let mut first_chunk = true;
        for idx in (0..self.chunks.len()).rev() {
            let s = self.chunk_slice(idx);
            let pos_start = pos_end - s.len();
            let mut scan = s;
            if first_chunk {
                first_chunk = false;
                if scan.last() == Some(&b'\n') {
                    scan = &scan[..scan.len() - 1];
                }
            }
            for (off, &b) in scan.iter().enumerate().rev() {
                if b == b'\n' {
                    seen_lines += 1;
                    if seen_lines >= lines {
                        return pos_start + off + 1;
                    }
                }
            }
            pos_end = pos_start;
        }
        0
    }

    fn copy_from_offset(&self, start: usize) -> Vec<u8> {
        if start >= self.bytes {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.bytes - start);
        let mut cursor = 0usize;
        for idx in 0..self.chunks.len() {
            let s = self.chunk_slice(idx);
            let end = cursor + s.len();
            if end > start {
                let local_start = start.saturating_sub(cursor);
                out.extend_from_slice(&s[local_start..]);
            }
            cursor = end;
        }
        out
    }

    /// Concatenated bytes of the last `lines` lines (all retained lines when larger).
    pub fn tail(&self, lines: usize) -> Vec<u8> {
        let want = lines.min(self.max_lines);
        let start = self.tail_start_offset(want);
        self.copy_from_offset(start)
    }

    /// Number of retained lines (capped at `max_lines`).
    pub fn len(&self) -> usize {
        if self.bytes == 0 {
            return 0;
        }
        let mut newlines = 0usize;
        for idx in 0..self.chunks.len() {
            newlines += self
                .chunk_slice(idx)
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
        }
        let ends_nl = self
            .chunks
            .back()
            .and_then(|c| c.last())
            .is_some_and(|&b| b == b'\n');
        let total = if ends_nl { newlines } else { newlines + 1 };
        total.min(self.max_lines)
    }

    pub fn is_empty(&self) -> bool {
        self.bytes == 0
    }

    /// Search the ring for lines containing `query` (plain substring,
    /// case-insensitive after stripping ANSI escape sequences).
    ///
    /// Returns up to `limit` matching lines in buffer order (oldest → newest),
    /// each as a `(line_index, text)` pair where `line_index` is 0-based from
    /// the oldest retained line. `text` is the stripped (plain-text) content.
    /// When more than `limit` lines match, the NEWEST `limit` are returned
    /// (the find bar jumps to the newest hit first).
    pub fn search(&self, query: &str, limit: usize) -> Vec<(usize, String)> {
        self.search_opts(query, limit, SearchOptions::default())
    }

    pub fn search_opts(
        &self,
        query: &str,
        limit: usize,
        opts: SearchOptions,
    ) -> Vec<(usize, String)> {
        if query.is_empty() || limit == 0 || self.bytes == 0 {
            return Vec::new();
        }
        let slices: Vec<&[u8]> = (0..self.chunks.len())
            .map(|idx| self.chunk_slice(idx))
            .collect();
        search_chunk_slices(
            &slices,
            self.bytes,
            self.max_lines,
            query,
            limit,
            opts,
            None,
        )
    }

    /// Capture immutable chunk handles in O(chunks) with zero byte copies.
    /// Releases the ring lock immediately; run [`RingSnapshot::search`] off-lock.
    pub fn snapshot_chunks(&self) -> RingSnapshot {
        if self.bytes == 0 || self.max_lines == 0 {
            return RingSnapshot {
                chunks: Vec::new(),
                bytes: 0,
                max_lines: self.max_lines,
            };
        }
        let mut chunks = Vec::with_capacity(self.chunks.len());
        for (idx, chunk) in self.chunks.iter().enumerate() {
            if idx == 0 && self.front_offset > 0 {
                chunks.push(chunk.slice(self.front_offset..));
            } else {
                chunks.push(chunk.clone());
            }
        }
        RingSnapshot {
            chunks,
            bytes: self.bytes,
            max_lines: self.max_lines,
        }
    }

    /// A consistent line-split copy for off-lock search. Materializes lines
    /// lazily from the retained chunk ring.
    pub fn lines(&self) -> Vec<Arc<Vec<u8>>> {
        if self.bytes == 0 {
            return Vec::new();
        }
        let buf = self.tail(self.max_lines);
        buf.split_inclusive(|&b| b == b'\n')
            .map(|s| Arc::new(s.to_vec()))
            .collect()
    }
}

/// Zero-copy snapshot of a [`RingBuffer`]'s immutable `Bytes` chunks,
/// captured under the ring lock in O(chunks) refcount bumps and searched
/// off-lock via [`Self::search`].
#[derive(Clone, Debug, Default)]
pub struct RingSnapshot {
    chunks: Vec<Bytes>,
    bytes: usize,
    max_lines: usize,
}

/// Options for daemon scrollback search (`search` WebSocket frame).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub regex: bool,
}

impl RingSnapshot {
    pub fn chunks(&self) -> &[Bytes] {
        &self.chunks
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.bytes == 0
    }

    /// Search the snapshotted chunks without coalescing the whole ring into a
    /// contiguous `Vec<u8>`: scans newest → oldest and stops at `limit` hits,
    /// returning them oldest → newest. CPU-bound for a full ring: run off the
    /// async workers.
    pub fn search(&self, query: &str, limit: usize) -> Vec<(usize, String)> {
        self.search_opts(query, limit, SearchOptions::default())
    }

    /// Search the snapshotted chunks with explicit case-sensitivity and regex
    /// matching options (matching xterm's local `SearchAddon` toggles).
    pub fn search_opts(
        &self,
        query: &str,
        limit: usize,
        opts: SearchOptions,
    ) -> Vec<(usize, String)> {
        if query.is_empty() || limit == 0 || self.bytes == 0 || self.max_lines == 0 {
            return Vec::new();
        }
        let slices: Vec<&[u8]> = self.chunks.iter().map(Bytes::as_ref).collect();
        search_chunk_slices(
            &slices,
            self.bytes,
            self.max_lines,
            query,
            limit,
            opts,
            None,
        )
    }

    /// Like [`Self::search_opts`], returning early if `cancel` flips to `true`.
    pub fn search_opts_cancellable(
        &self,
        query: &str,
        limit: usize,
        opts: SearchOptions,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Vec<(usize, String)> {
        if query.is_empty()
            || limit == 0
            || self.bytes == 0
            || self.max_lines == 0
            || cancel.load(std::sync::atomic::Ordering::Relaxed)
        {
            return Vec::new();
        }
        let slices: Vec<&[u8]> = self.chunks.iter().map(Bytes::as_ref).collect();
        search_chunk_slices(
            &slices,
            self.bytes,
            self.max_lines,
            query,
            limit,
            opts,
            Some(cancel),
        )
    }
}

/// [`RingBuffer::search`] over a zero-copy [`RingSnapshot`].
pub fn search_snapshot(snapshot: &RingSnapshot, query: &str, limit: usize) -> Vec<(usize, String)> {
    snapshot.search(query, limit)
}

/// [`RingSnapshot::search_opts`] free-function helper.
pub fn search_snapshot_opts(
    snapshot: &RingSnapshot,
    query: &str,
    limit: usize,
    opts: SearchOptions,
) -> Vec<(usize, String)> {
    snapshot.search_opts(query, limit, opts)
}

impl crate::PtyHandle {
    /// Capture a zero-copy snapshot of the scrollback ring's immutable `Bytes`
    /// chunks under a brief lock (O(chunks) refcount bumps, zero byte copies)
    /// for off-lock search via [`RingSnapshot::search`].
    pub fn search_snapshot(&self) -> RingSnapshot {
        crate::lock_unpoisoned(&self.mirror.ring).snapshot_chunks()
    }
}

/// Compute `(start_byte_offset, total_lines)` for the newest `max_lines` lines
/// across `slices` (whose lengths sum to `total_bytes`).
fn tail_window_and_line_count(
    slices: &[&[u8]],
    total_bytes: usize,
    max_lines: usize,
) -> (usize, usize) {
    if total_bytes == 0 || max_lines == 0 {
        return (total_bytes, 0);
    }
    let mut pos_end = total_bytes;
    let mut seen_lines = 0usize;
    let mut first_nonempty = true;
    for &s in slices.iter().rev() {
        if s.is_empty() {
            continue;
        }
        let pos_start = pos_end - s.len();
        let mut scan = s;
        if first_nonempty {
            first_nonempty = false;
            if scan.last() == Some(&b'\n') {
                scan = &scan[..scan.len() - 1];
            }
        }
        for (off, &b) in scan.iter().enumerate().rev() {
            if b == b'\n' {
                seen_lines += 1;
                if seen_lines >= max_lines {
                    return (pos_start + off + 1, max_lines);
                }
            }
        }
        pos_end = pos_start;
    }
    (0, seen_lines + 1)
}

fn search_chunk_slices(
    slices: &[&[u8]],
    total_bytes: usize,
    max_lines: usize,
    query: &str,
    limit: usize,
    opts: SearchOptions,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Vec<(usize, String)> {
    if query.is_empty() || limit == 0 || total_bytes == 0 || max_lines == 0 {
        return Vec::new();
    }
    let Some(matcher) = LineMatcher::compile(query, opts) else {
        return Vec::new();
    };
    let (start_offset, total_lines) = tail_window_and_line_count(slices, total_bytes, max_lines);
    if total_lines == 0 || start_offset >= total_bytes {
        return Vec::new();
    }

    let mut active: Vec<&[u8]> = Vec::with_capacity(slices.len());
    let mut cursor = 0usize;
    for &s in slices {
        let end = cursor + s.len();
        if end > start_offset {
            let local_start = start_offset.saturating_sub(cursor);
            let part = &s[local_start..];
            if !part.is_empty() {
                active.push(part);
            }
        }
        cursor = end;
    }

    let mut results = Vec::new();
    let mut line_idx = total_lines;
    let mut trailing_parts: Vec<&[u8]> = Vec::new();
    let mut scratch: Vec<u8> = Vec::new();

    let mut check_line = |raw: &[u8]| -> bool {
        line_idx = line_idx.saturating_sub(1);
        let text = strip_ansi_cow(raw);
        if matcher.matches(&text) {
            results.push((line_idx, text.into_owned()));
        }
        results.len() >= limit
    };

    let mut hit_limit = false;
    'outer: for &chunk in active.iter().rev() {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return Vec::new();
        }
        let mut end = chunk.len();
        for pos in (0..chunk.len()).rev() {
            if chunk[pos] == b'\n' {
                let cur_start = pos + 1;
                if cur_start < end || !trailing_parts.is_empty() {
                    let done = if trailing_parts.is_empty() {
                        check_line(&chunk[cur_start..end])
                    } else if cur_start == end && trailing_parts.len() == 1 {
                        check_line(trailing_parts[0])
                    } else {
                        scratch.clear();
                        scratch.extend_from_slice(&chunk[cur_start..end]);
                        for p in trailing_parts.iter().rev() {
                            scratch.extend_from_slice(p);
                        }
                        check_line(&scratch)
                    };
                    trailing_parts.clear();
                    end = cur_start;
                    if done {
                        hit_limit = true;
                        break 'outer;
                    }
                }
            }
        }
        if end > 0 {
            trailing_parts.push(&chunk[..end]);
        }
    }

    if !hit_limit && !trailing_parts.is_empty() {
        if trailing_parts.len() == 1 {
            check_line(trailing_parts[0]);
        } else {
            scratch.clear();
            for p in trailing_parts.iter().rev() {
                scratch.extend_from_slice(p);
            }
            check_line(&scratch);
        }
    }

    results.reverse();
    results
}

/// [`RingBuffer::search`] over a copy taken with [`RingBuffer::lines`]: scans
/// newest → oldest and stops at `limit` hits, then returns them oldest →
/// newest. CPU-bound for a full ring: run it off the async workers.
pub fn search_lines(lines: &[Arc<Vec<u8>>], query: &str, limit: usize) -> Vec<(usize, String)> {
    let slices: Vec<&[u8]> = lines.iter().map(|l| l.as_slice()).collect();
    search_slices(&slices, query, limit)
}

fn search_slices(lines: &[&[u8]], query: &str, limit: usize) -> Vec<(usize, String)> {
    let needle = query.to_lowercase();
    let ascii = needle.is_ascii();
    let mut results = Vec::new();
    if needle.is_empty() || limit == 0 {
        return results;
    }
    for (idx, raw) in lines.iter().enumerate().rev() {
        if results.len() >= limit {
            break;
        }
        // Strip ANSI escape sequences without heap allocation on plain UTF-8 lines
        // unless the line actually matches.
        let text = strip_ansi_cow(raw);
        let hit = if ascii {
            contains_ascii_ci(text.as_bytes(), needle.as_bytes())
        } else {
            text.to_lowercase().contains(&needle)
        };
        if hit {
            results.push((idx, text.into_owned()));
        }
    }
    results.reverse();
    results
}

/// ASCII case-insensitive substring test; `needle` is already lowercase.
/// Uses a first-byte fast filter (branchless `| 0x20` for ASCII letters so
/// LLVM auto-vectorizes across chunks) and only checks the remaining bytes on
/// first-byte hits.
pub fn contains_ascii_ci(hay: &[u8], needle: &[u8]) -> bool {
    let Some((&first_lo, rest)) = needle.split_first() else {
        return true;
    };
    if needle.len() > hay.len() {
        return false;
    }
    let last_start = hay.len() - needle.len();
    let is_alpha = first_lo.is_ascii_lowercase();
    let mut i = 0usize;
    while i <= last_start {
        let rel = if is_alpha {
            hay[i..=last_start]
                .iter()
                .position(|&b| (b | 0x20) == first_lo)
        } else {
            hay[i..=last_start].iter().position(|&b| b == first_lo)
        };
        let Some(off) = rel else {
            return false;
        };
        let pos = i + off;
        if hay[pos + 1..pos + needle.len()].eq_ignore_ascii_case(rest) {
            return true;
        }
        i = pos + 1;
    }
    false
}

/// Bounds for user-supplied scrollback search regexes so adversarial patterns
/// cannot exhaust memory during compilation while matching stays strictly O(N).
const SEARCH_REGEX_SIZE_LIMIT: usize = 256 * 1024;
const SEARCH_REGEX_DFA_SIZE_LIMIT: usize = 256 * 1024;

/// Compiled line matcher for scrollback search (literal or bounded linear-time regex).
enum LineMatcher {
    LiteralCs(String),
    LiteralCiAscii(Vec<u8>),
    LiteralCiUnicode(String),
    Regex(regex::Regex),
}

impl LineMatcher {
    fn compile(query: &str, opts: SearchOptions) -> Option<Self> {
        if opts.regex {
            return regex::RegexBuilder::new(query)
                .case_insensitive(!opts.case_sensitive)
                .size_limit(SEARCH_REGEX_SIZE_LIMIT)
                .dfa_size_limit(SEARCH_REGEX_DFA_SIZE_LIMIT)
                .build()
                .ok()
                .map(Self::Regex);
        }
        if opts.case_sensitive {
            Some(Self::LiteralCs(query.to_string()))
        } else {
            let lower = query.to_lowercase();
            if lower.is_ascii() {
                Some(Self::LiteralCiAscii(lower.into_bytes()))
            } else {
                Some(Self::LiteralCiUnicode(lower))
            }
        }
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Self::LiteralCs(needle) => text.contains(needle.as_str()),
            Self::LiteralCiAscii(needle) => contains_ascii_ci(text.as_bytes(), needle),
            Self::LiteralCiUnicode(needle) => text.to_lowercase().contains(needle.as_str()),
            Self::Regex(re) => re.is_match(text.trim_end_matches(['\r', '\n'])),
        }
    }
}

/// Zero-allocation borrow when `raw` is valid UTF-8 with no ESC (`0x1b`),
/// falling back to `otto_core::text::strip_ansi_bytes` only when ANSI
/// sequences are present.
fn strip_ansi_cow(raw: &[u8]) -> std::borrow::Cow<'_, str> {
    if !raw.contains(&0x1b) {
        return String::from_utf8_lossy(raw);
    }
    std::borrow::Cow::Owned(otto_core::text::strip_ansi_bytes(raw))
}

impl Default for RingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The holder's ring (perf 01 N1) keeps nothing and allocates nothing.
    #[test]
    fn a_disabled_ring_keeps_nothing() {
        let mut ring = RingBuffer::disabled();
        for _ in 0..100 {
            ring.push(b"line one\nline two\npartial");
        }
        assert!(ring.is_empty());
        assert!(ring.tail(10).is_empty());
        assert!(ring.search("line", 10).is_empty());
    }

    /// Output without a newline used to grow the last line without bound.
    #[test]
    fn a_single_unterminated_line_is_bounded_by_max_bytes() {
        let mut ring = RingBuffer::new(100, 64);
        for i in 0..1000u32 {
            ring.push(format!("\r{i:05}%").as_bytes());
        }
        assert_eq!(ring.len(), 1);
        let tail = ring.tail(1);
        assert!(tail.len() <= 64, "line kept {} bytes", tail.len());
        assert!(
            String::from_utf8_lossy(&tail).ends_with("\r00999%"),
            "the newest bytes must be the ones kept"
        );
        // A later newline still starts a fresh line and eviction resumes.
        ring.push(b"\ndone\n");
        assert!(String::from_utf8_lossy(&ring.tail(1)).contains("done"));
        assert!(ring.tail(10).len() <= 64);
    }

    #[test]
    fn whole_lines_still_evict_first() {
        let mut ring = RingBuffer::new(3, 1024);
        ring.push(b"a\nb\nc\nd\n");
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.tail(10), b"b\nc\nd\n".to_vec());
    }

    /// Search returns the NEWEST `limit` hits (in buffer order), matches
    /// case-insensitively through colour codes, and a held line copy is not
    /// disturbed by later pushes (copy-on-write).
    #[test]
    fn search_is_newest_first_and_ansi_aware() {
        let mut ring = RingBuffer::new(100, 1 << 20);
        for i in 0..10 {
            ring.push(format!("line {i} \x1b[31mERROR\x1b[0m here\n").as_bytes());
        }
        ring.push(b"partial Err");
        let snapshot = ring.lines();
        ring.push(b"or tail\n");
        let hits = search_lines(&snapshot, "error", 3);
        assert_eq!(hits.iter().map(|h| h.0).collect::<Vec<_>>(), vec![7, 8, 9]);
        assert!(hits[0].1.contains("line 7 ERROR here"));
        // The copy kept the pre-push partial line; the ring itself moved on.
        assert_eq!(snapshot.last().unwrap().as_slice(), b"partial Err");
        assert_eq!(ring.search("ERROR TAIL", 10).len(), 1);
        let all = ring.search("err", 100);
        assert_eq!(all.len(), 11, "the completed partial line matches too");
        assert!(ring.search("", 10).is_empty());
        // Non-ASCII needles still match case-insensitively.
        ring.push("Ünïcode Straße\n".as_bytes());
        assert_eq!(ring.search("ÜNÏCODE", 5).len(), 1);
    }

    #[test]
    fn zero_copy_chunk_snapshot_matches_line_search_across_boundaries_and_eviction() {
        let mut ring = RingBuffer::new(6, 128);
        let c0 = Bytes::from_static(b"drop-me-0\ndrop-me-1\nhe");
        let c1 = Bytes::from_static(b"llo \x1b[31mER");
        let c2 = Bytes::from_static(b"ROR\x1b[0m one\n\nline ");
        let c3 = Bytes::from_static(b"two error\n");
        let c4 = Bytes::from_static(b"partial err");

        let c2_ptr = c2.as_ptr();
        ring.push_bytes(c0);
        ring.push_bytes(c1);
        ring.push_bytes(c2);
        ring.push_bytes(c3);
        ring.push_bytes(c4);

        let snap = ring.snapshot_chunks();
        // Zero-copy: snapshot chunks share the exact underlying `Bytes` buffer.
        assert!(
            snap.chunks().iter().any(|c| c.as_ptr() == c2_ptr),
            "expected zero-copy Bytes handle reuse"
        );

        // Mutating the ring afterwards does not affect the captured snapshot.
        let expected_before = search_lines(&ring.lines(), "error", 10);
        let expected_partial = search_lines(&ring.lines(), "err", 10);
        ring.push(b"or completed later\n");

        assert_eq!(snap.search("error", 10), expected_before);
        assert_eq!(snap.search("err", 10), expected_partial);
        assert_eq!(
            snap.search("error", 1),
            vec![expected_before.last().unwrap().clone()]
        );
        assert_eq!(search_snapshot(&snap, "ERROR", 10), expected_before);

        // Force `front_offset > 0` eviction and `max_lines` truncation; chunk
        // snapshot search must still match materialized `lines()` search identically.
        let mut tight = RingBuffer::new(3, 40);
        for i in 0..8 {
            tight.push_bytes(Bytes::from(format!("row-{i}-HIT\n")));
        }
        let tight_snap = tight.snapshot_chunks();
        let expected_tight = search_lines(&tight.lines(), "hit", 10);
        assert_eq!(tight_snap.search("hit", 10), expected_tight);
        assert_eq!(tight.search("hit", 10), expected_tight);
    }

    #[test]
    fn search_opts_supports_case_sensitive_and_regex() {
        let mut ring = RingBuffer::new(100, 8192);
        ring.push(b"Alpha 123\nalpha 456\nERROR: failed at line 42\nwarn: ok\n");
        let snap = ring.snapshot_chunks();

        // Case-sensitive literal
        let cs = snap.search_opts(
            "Alpha",
            10,
            SearchOptions {
                case_sensitive: true,
                regex: false,
            },
        );
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].1.trim_end(), "Alpha 123");

        // Regex case-insensitive (default)
        let re_ci = snap.search_opts(
            r"^(error|warn):\s+\w+",
            10,
            SearchOptions {
                case_sensitive: false,
                regex: true,
            },
        );
        assert_eq!(re_ci.len(), 2);

        // Regex case-sensitive
        let re_cs = snap.search_opts(
            r"^ERROR:.*\d+$",
            10,
            SearchOptions {
                case_sensitive: true,
                regex: true,
            },
        );
        assert_eq!(re_cs.len(), 1);
        assert_eq!(re_cs[0].1.trim_end(), "ERROR: failed at line 42");

        // Invalid regex returns empty without panicking
        let invalid = snap.search_opts(
            "[unclosed",
            10,
            SearchOptions {
                case_sensitive: false,
                regex: true,
            },
        );
        assert!(invalid.is_empty());

        // Bounded quantifier syntax (\d{3}) matches identically to xterm local search
        let quant = snap.search_opts(
            r"\d{3}",
            10,
            SearchOptions {
                case_sensitive: false,
                regex: true,
            },
        );
        assert_eq!(quant.len(), 2);

        // Oversized regex compilation is rejected cleanly by size_limit
        let huge = snap.search_opts(
            r"a{1000000}",
            10,
            SearchOptions {
                case_sensitive: false,
                regex: true,
            },
        );
        assert!(huge.is_empty());
    }

    #[test]
    fn regex_search_is_linear_on_long_unwrapped_line() {
        let mut ring = RingBuffer::new(16, 256 * 1024);
        let mut line = vec![b'a'; 100_000];
        line.push(b'\n');
        ring.push(&line);
        let snap = ring.snapshot_chunks();
        let started = std::time::Instant::now();
        let hits = snap.search_opts(
            "a*b",
            10,
            SearchOptions {
                case_sensitive: false,
                regex: true,
            },
        );
        assert!(hits.is_empty());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "bounded regex search must stay linear-time, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn perf_guard_contains_ascii_ci_handles_case_and_edge_cases_fast() {
        assert!(contains_ascii_ci(b"Hello World", b"world"));
        assert!(contains_ascii_ci(b"Hello World", b"hello"));
        assert!(contains_ascii_ci(b"foo-123-BAR", b"-123-bar"));
        assert!(!contains_ascii_ci(b"foo-123-BAR", b"baz"));
        assert!(!contains_ascii_ci(b"ab", b"abc"));
        assert!(contains_ascii_ci(b"abc", b""));
        // Non-alpha bytes must not match via `| 0x20` aliasing (e.g. '`' vs '@').
        assert!(!contains_ascii_ci(b"@@@", b"`"));
        assert!(!contains_ascii_ci(b"[abc]", b"{"));
        // 2 MiB scrollback scan stays fast even in debug builds.
        let mut hay = vec![b'x'; 2 * 1024 * 1024];
        hay.extend_from_slice(b"NeedleMatch");
        let started = std::time::Instant::now();
        assert!(contains_ascii_ci(&hay, b"needlematch"));
        assert!(!contains_ascii_ci(&hay, b"notpresent"));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "2 MiB contains_ascii_ci took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn perf_guard_strip_ansi_cow_borrows_plain_utf8_and_strips_ansi_parity() {
        let plain = b"2026-12-17 INFO plain terminal log line";
        assert!(matches!(
            strip_ansi_cow(plain),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(
            strip_ansi_cow(plain).as_ref(),
            otto_core::text::strip_ansi_bytes(plain)
        );
        let colored = b"\x1b[32mOK\x1b[0m done";
        assert_eq!(
            strip_ansi_cow(colored).as_ref(),
            otto_core::text::strip_ansi_bytes(colored)
        );
        let mut ring = RingBuffer::new(20_000, 4 * 1024 * 1024);
        for i in 0..10_000 {
            ring.push(format!("plain log line {i}\n").as_bytes());
        }
        ring.push(b"\x1b[31mERROR\x1b[0m needle_hit\n");
        let hits = ring.snapshot_chunks().search("needle_hit", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.trim_end(), "ERROR needle_hit");
    }
}
