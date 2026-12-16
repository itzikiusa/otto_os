//! `Tailer` — a plain byte-offset reader for one append-only transcript file
//! (design §4.1). Transcripts only grow (a live-growth prefix sha256 is stable
//! and re-emitted sidecars like `ai-title` are appended, never rewritten), so
//! there is no rescan logic: read from `offset`, keep the trailing partial
//! line for the next poll, and treat a SHRINKING file as replaced → restart at
//! 0. The server's supervisor (`otto-server/src/transcript_tail.rs`) polls
//! this every 700 ms per live session.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::records::{parse_line_bytes, trim_ascii_whitespace};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    dev_ino: Option<(u64, u64)>,
}

impl FileStamp {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        let dev_ino = {
            use std::os::unix::fs::MetadataExt;
            Some((meta.dev(), meta.ino()))
        };
        #[cfg(not(unix))]
        let dev_ino = None;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            dev_ino,
        }
    }
}

#[derive(Debug)]
pub struct Tailer {
    pub path: PathBuf,
    /// Bytes consumed so far (up to and including the last `\n` handed out).
    pub offset: u64,
    /// Bytes after the last newline — an in-flight write; prepended on the
    /// next poll.
    pub partial_line: Vec<u8>,
    last_stamp: Option<FileStamp>,
}

/// Outcome of one raw-line poll: carries complete non-blank trimmed line
/// slices alongside their exact file byte offsets without constructing
/// `serde_json::Value` DOMs (allowing callers to fast-skip sidecars and record
/// exact byte offsets for O(1) `b:<offset>` paging).
#[derive(Debug, Default)]
pub struct RawTailDelta {
    buf: Vec<u8>,
    spans: Vec<(u64, Range<usize>)>,
    /// The file got shorter (replaced/truncated) — the caller must throw away
    /// everything it folded and start over.
    pub restarted: bool,
}

impl RawTailDelta {
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &[u8])> + '_ {
        self.spans
            .iter()
            .map(|(off, range)| (*off, &self.buf[range.clone()]))
    }
}

/// Outcome of one poll.
#[derive(Debug, Default)]
pub struct TailDelta {
    /// New complete records, in file order.
    pub records: Vec<Value>,
    /// The file got shorter (replaced/truncated) — the caller must throw away
    /// everything it folded and start over from the returned records.
    pub restarted: bool,
}

impl Tailer {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            offset: 0,
            partial_line: Vec::new(),
            last_stamp: None,
        }
    }

    /// Start from an already-consumed offset (e.g. the caller folded the whole
    /// file first and only wants what appears next).
    pub fn at(path: impl Into<PathBuf>, offset: u64) -> Self {
        let path = path.into();
        let last_stamp = std::fs::metadata(&path)
            .ok()
            .map(|meta| FileStamp::from_meta(&meta));
        Self {
            path,
            offset,
            partial_line: Vec::new(),
            last_stamp,
        }
    }

    /// True when `meta` proves the file has neither grown past `self.offset`
    /// nor been replaced since the last observed poll.
    pub fn is_unchanged(&self, meta: &std::fs::Metadata) -> bool {
        let stamp = FileStamp::from_meta(meta);
        stamp.len == self.offset && self.last_stamp.as_ref() == Some(&stamp)
    }

    /// Read whatever appeared since the last poll. A missing file is not an
    /// error — it yields an empty delta (the CLI may not have created it yet).
    pub fn poll(&mut self) -> std::io::Result<TailDelta> {
        self.poll_limited(usize::MAX, usize::MAX)
    }

    /// A bounded live read; reject a burst before collecting its parsed JSON.
    pub fn poll_limited(
        &mut self,
        max_bytes: usize,
        max_records: usize,
    ) -> std::io::Result<TailDelta> {
        self.poll_prefix(max_bytes, max_records, None)
    }

    /// Consume only an already-admitted source prefix. Concurrent appends wait
    /// for the next poll instead of bypassing the caller's reservation.
    pub fn poll_up_to(&mut self, end: u64, max_records: usize) -> std::io::Result<TailDelta> {
        self.poll_prefix(end as usize, max_records, Some(end))
    }

    /// Raw-line counterpart of [`Self::poll_up_to`]: yields `(byte_offset, &[u8])`
    /// slices without eager `serde_json::Value` DOM parsing.
    pub fn poll_raw_up_to(
        &mut self,
        end: u64,
        max_records: usize,
    ) -> std::io::Result<RawTailDelta> {
        self.poll_raw_prefix(end as usize, max_records, Some(end))
    }

    /// Raw-line counterpart of [`Self::poll_limited`].
    pub fn poll_raw_limited(
        &mut self,
        max_bytes: usize,
        max_records: usize,
    ) -> std::io::Result<RawTailDelta> {
        self.poll_raw_prefix(max_bytes, max_records, None)
    }

    /// Raw-line counterpart of [`Self::poll`].
    pub fn poll_raw(&mut self) -> std::io::Result<RawTailDelta> {
        self.poll_raw_limited(usize::MAX, usize::MAX)
    }

    fn poll_prefix(
        &mut self,
        max_bytes: usize,
        max_records: usize,
        end: Option<u64>,
    ) -> std::io::Result<TailDelta> {
        let raw = self.poll_raw_prefix(max_bytes, max_records, end)?;
        Ok(TailDelta {
            records: raw.iter().map(|(_, line)| parse_line_bytes(line)).collect(),
            restarted: raw.restarted,
        })
    }

    fn poll_raw_prefix(
        &mut self,
        max_bytes: usize,
        max_records: usize,
        end: Option<u64>,
    ) -> std::io::Result<RawTailDelta> {
        let mut out = RawTailDelta::default();
        if self.last_stamp.is_some() {
            match std::fs::metadata(&self.path) {
                Ok(meta) if self.is_unchanged(&meta) => return Ok(out),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(out);
                }
                Err(e) => return Err(e),
            }
        }
        let mut f = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(out);
            }
            Err(e) => return Err(e),
        };
        let meta = f.metadata()?;
        let stamp = FileStamp::from_meta(&meta);
        let len = stamp.len.min(end.unwrap_or(u64::MAX));
        let replaced = self
            .last_stamp
            .as_ref()
            .is_some_and(|prev| prev.dev_ino != stamp.dev_ino);
        // Commit a restart only after the read and budget checks succeed.
        // Otherwise a retry would append the new file to the old fold.
        out.restarted = len < self.offset || replaced;
        let offset = if out.restarted { 0 } else { self.offset };
        if len == offset && !out.restarted {
            self.last_stamp = Some(stamp);
            return Ok(out);
        }
        f.seek(SeekFrom::Start(offset))?;
        let remaining = if out.restarted {
            max_bytes
        } else {
            max_bytes.saturating_sub(self.partial_line.len())
        };
        if len - offset > remaining as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::OutOfMemory,
                "transcript tail byte budget",
            ));
        }
        let mut fresh = Vec::new();
        f.take((len - offset).min(remaining.saturating_add(1) as u64))
            .read_to_end(&mut fresh)?;
        if fresh.len() > remaining || memchr::memchr_iter(b'\n', &fresh).count() > max_records {
            return Err(std::io::Error::new(
                std::io::ErrorKind::OutOfMemory,
                "transcript tail record budget",
            ));
        }
        // Exact file offset of `buf[0]` (the start of the carried partial line,
        // or the first newly read byte when no partial line was buffered).
        if out.restarted {
            self.partial_line.clear();
        }
        let buf_base = offset.saturating_sub(self.partial_line.len() as u64);
        // The offset tracks every byte READ; the partial line is carried in
        // memory, not re-read.
        self.offset = offset + fresh.len() as u64;
        // Keep identity on prefix reads too. is_unchanged also checks offset.
        self.last_stamp = Some(stamp);
        let mut buf = std::mem::take(&mut self.partial_line);
        buf.extend_from_slice(&fresh);
        match memchr::memrchr(b'\n', &buf) {
            Some(last_nl) => {
                self.partial_line = buf[last_nl + 1..].to_vec();
                buf.truncate(last_nl + 1);
                let mut pos = 0usize;
                for nl in memchr::memchr_iter(b'\n', &buf) {
                    let line_start = pos;
                    let mut line = &buf[pos..nl];
                    pos = nl + 1;
                    if line.last() == Some(&b'\r') {
                        line = &line[..line.len() - 1];
                    }
                    let trimmed = trim_ascii_whitespace(line);
                    if trimmed.is_empty() {
                        continue;
                    }
                    if !trimmed[0].is_ascii()
                        && std::str::from_utf8(trimmed).is_ok_and(|s| s.trim().is_empty())
                    {
                        continue;
                    }
                    let trim_start = trimmed.as_ptr() as usize - buf.as_ptr() as usize;
                    out.spans.push((
                        buf_base + line_start as u64,
                        trim_start..trim_start + trimmed.len(),
                    ));
                }
                out.buf = buf;
            }
            None => self.partial_line = buf,
        }
        Ok(out)
    }

    /// Byte length of the file at `path` (0 when missing) — the offset to hand
    /// [`Tailer::at`] after a whole-file fold.
    pub fn current_len(path: &Path) -> u64 {
        std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    #[cfg(unix)]
    fn replacement_after_admitted_prefix_restarts_even_across_a_missing_poll() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("original");
        for (i, cut) in [3, 5].into_iter().enumerate() {
            std::fs::write(&p, b"{}\n{}").unwrap();
            let mut t = Tailer::new(&p);
            assert_eq!(t.poll_up_to(cut, 10).unwrap().records.len(), 1);
            std::fs::rename(&p, dir.path().join(i.to_string())).unwrap();
            if i == 1 {
                assert!(t.poll().unwrap().records.is_empty());
            }
            std::fs::write(&p, b"32\n42\n").unwrap();
            let d = t.poll().unwrap();
            assert!(d.restarted, "cut at {cut}");
            assert_eq!(d.records, vec![Value::from(32), Value::from(42)]);
        }
    }

    #[test]
    #[cfg(unix)]
    fn replacement_before_first_poll_after_refold_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("original");
        std::fs::write(&p, b"{}\n").unwrap();
        let mut t = Tailer::at(&p, 3);
        std::fs::rename(&p, dir.path().join("old")).unwrap();
        std::fs::write(&p, b"42\n").unwrap();
        let d = t.poll().unwrap();
        assert!(d.restarted);
        assert_eq!(d.records, vec![Value::from(42)]);
    }

    #[test]
    fn rejected_truncation_keeps_restart_signal_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("original");
        std::fs::write(&p, b"{}\n{}").unwrap();
        let mut t = Tailer::new(&p);
        t.poll().unwrap();
        std::fs::write(&p, b"42\n").unwrap();
        assert!(t.poll_limited(2, 10).is_err());
        assert_eq!(t.offset, 5);
        assert_eq!(t.partial_line, b"{}");
        let d = t.poll().unwrap();
        assert!(d.restarted);
        assert_eq!(d.records, vec![Value::from(42)]);
    }

    #[test]
    fn admitted_prefix_defers_concurrent_append_without_skipping_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, b"{}\n{}\n").unwrap();
        let mut tail = Tailer::new(&path);
        assert_eq!(tail.poll_up_to(3, 10).unwrap().records.len(), 1);
        assert_eq!(tail.offset, 3);
        assert_eq!(tail.poll_up_to(6, 10).unwrap().records.len(), 1);
        assert_eq!(tail.offset, 6);
    }

    #[test]
    fn bounded_poll_rejects_before_advancing_its_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, b"{}\n{}\n").unwrap();
        let mut tail = Tailer::new(&path);
        assert_eq!(
            tail.poll_limited(3, 10).unwrap_err().kind(),
            std::io::ErrorKind::OutOfMemory
        );
        assert_eq!(tail.offset, 0);
        assert_eq!(
            tail.poll_limited(10, 1).unwrap_err().kind(),
            std::io::ErrorKind::OutOfMemory
        );
        assert_eq!(tail.offset, 0);
        assert_eq!(tail.poll_limited(10, 2).unwrap().records.len(), 2);
    }

    #[test]
    fn tail_reads_complete_lines_and_carries_partials() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(b"{\"type\":\"a\"}\n{\"type\":\"b\"").unwrap();
        let mut t = Tailer::new(&p);
        let d = t.poll().unwrap();
        assert_eq!(d.records.len(), 1);
        assert_eq!(t.partial_line, b"{\"type\":\"b\"");
        // Nothing new → nothing.
        assert!(t.poll().unwrap().records.is_empty());
        f.write_all(b"}\n{\"type\":\"c\"}\n").unwrap();
        let d = t.poll().unwrap();
        assert_eq!(d.records.len(), 2);
        assert_eq!(d.records[0]["type"], "b");
        assert_eq!(d.records[1]["type"], "c");
        assert!(t.partial_line.is_empty());
        assert_eq!(t.offset, Tailer::current_len(&p));
    }

    #[test]
    fn shrinking_file_restarts_at_zero() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        std::fs::write(&p, "{\"type\":\"a\"}\n{\"type\":\"b\"}\n").unwrap();
        let mut t = Tailer::new(&p);
        assert_eq!(t.poll().unwrap().records.len(), 2);
        std::fs::write(&p, "{\"type\":\"z\"}\n").unwrap();
        let d = t.poll().unwrap();
        assert!(d.restarted);
        assert_eq!(d.records.len(), 1);
        assert_eq!(d.records[0]["type"], "z");
    }

    #[test]
    fn missing_file_is_empty_not_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Tailer::new(dir.path().join("nope.jsonl"));
        assert!(t.poll().unwrap().records.is_empty());
    }

    #[test]
    fn is_unchanged_tracks_metadata_and_inode_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        std::fs::write(&p, b"{\"type\":\"a\"}\n").unwrap();
        let mut t = Tailer::new(&p);
        assert_eq!(t.poll().unwrap().records.len(), 1);
        let meta1 = std::fs::metadata(&p).unwrap();
        assert!(t.is_unchanged(&meta1));
        std::fs::write(&p, b"{\"type\":\"a\"}\n{\"type\":\"b\"}\n").unwrap();
        let meta2 = std::fs::metadata(&p).unwrap();
        assert!(!t.is_unchanged(&meta2));
        assert_eq!(t.poll().unwrap().records.len(), 1);
        let tmp = dir.path().join("tmp.jsonl");
        std::fs::write(&tmp, b"{\"type\":\"x\"}\n{\"type\":\"y\"}\n").unwrap();
        std::fs::rename(&tmp, &p).unwrap();
        let meta3 = std::fs::metadata(&p).unwrap();
        #[cfg(unix)]
        assert!(!t.is_unchanged(&meta3));
        let delta = t.poll().unwrap();
        assert!(delta.restarted);
        assert_eq!(delta.records.len(), 2);
    }

    #[test]
    fn poll_raw_reports_exact_byte_offsets_across_partial_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("raw.jsonl");
        let l0 = b"{\"type\":\"a\"}\n";
        let l1_part1 = b"{\"type\":\"b\"";
        let l1_part2 = b",\"n\":2}\n";
        let l2 = b"   \n{\"type\":\"c\"}\n";
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(l0).unwrap();
        f.write_all(l1_part1).unwrap();
        let mut t = Tailer::new(&p);
        let d1 = t.poll_raw().unwrap();
        let items1: Vec<(u64, &[u8])> = d1.iter().collect();
        assert_eq!(items1, vec![(0, &b"{\"type\":\"a\"}"[..])]);

        f.write_all(l1_part2).unwrap();
        f.write_all(l2).unwrap();
        let d2 = t.poll_raw().unwrap();
        let items2: Vec<(u64, &[u8])> = d2.iter().collect();
        let off1 = l0.len() as u64;
        let off2 = off1 + (l1_part1.len() + l1_part2.len() + 4) as u64;
        assert_eq!(
            items2,
            vec![
                (off1, &b"{\"type\":\"b\",\"n\":2}"[..]),
                (off2, &b"{\"type\":\"c\"}"[..]),
            ]
        );
    }
}
