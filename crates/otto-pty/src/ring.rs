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
        if query.is_empty() || limit == 0 || self.bytes == 0 {
            return Vec::new();
        }
        let buf = self.tail(self.max_lines);
        let raw_lines: Vec<&[u8]> = buf.split_inclusive(|&b| b == b'\n').collect();
        search_slices(&raw_lines, query, limit)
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
        // Strip ANSI escape sequences: sequences starting with ESC [ and
        // ending with a letter (CSI), OSC (ESC ]), and plain ESC X runs.
        let text = strip_ansi(raw);
        let hit = if ascii {
            contains_ascii_ci(text.as_bytes(), needle.as_bytes())
        } else {
            text.to_lowercase().contains(&needle)
        };
        if hit {
            results.push((idx, text));
        }
    }
    results.reverse();
    results
}

/// ASCII case-insensitive substring test; `needle` is already lowercase.
/// No allocation (the old path lowercased every line into a new String).
pub fn contains_ascii_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| {
        w.iter()
            .zip(needle)
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

/// Strip ANSI/VT escape sequences from a raw PTY byte slice, returning plain
/// text. Handles CSI sequences (`ESC [ … <letter>`), OSC sequences (`ESC ]
/// … BEL/ST`), and bare `ESC X` two-byte sequences (shared impl:
/// `otto_core::text::strip_ansi_bytes`). Non-UTF-8 bytes are
/// replaced with U+FFFD.
fn strip_ansi(raw: &[u8]) -> String {
    otto_core::text::strip_ansi_bytes(raw)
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
}
