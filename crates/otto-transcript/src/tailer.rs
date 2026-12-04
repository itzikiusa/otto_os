//! `Tailer` — a plain byte-offset reader for one append-only transcript file
//! (design §4.1). Transcripts only grow (a live-growth prefix sha256 is stable
//! and re-emitted sidecars like `ai-title` are appended, never rewritten), so
//! there is no rescan logic: read from `offset`, keep the trailing partial
//! line for the next poll, and treat a SHRINKING file as replaced → restart at
//! 0. The server's supervisor (`otto-server/src/transcript_tail.rs`) polls
//! this every 700 ms per live session.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::records::parse_line;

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
        Self {
            path: path.into(),
            offset,
            partial_line: Vec::new(),
            last_stamp: None,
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

    fn poll_prefix(
        &mut self,
        max_bytes: usize,
        max_records: usize,
        end: Option<u64>,
    ) -> std::io::Result<TailDelta> {
        let mut out = TailDelta::default();
        if self.last_stamp.is_some() {
            match std::fs::metadata(&self.path) {
                Ok(meta) if self.is_unchanged(&meta) => return Ok(out),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.last_stamp = None;
                    return Ok(out);
                }
                Err(e) => return Err(e),
            }
        }
        let mut f = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.last_stamp = None;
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
        if len < self.offset || replaced {
            // Replaced or truncated: restart from the top.
            self.offset = 0;
            self.partial_line.clear();
            self.last_stamp = None;
            out.restarted = true;
        }
        if len == self.offset {
            if self.offset == stamp.len {
                self.last_stamp = Some(stamp);
            }
            return Ok(out);
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let remaining = max_bytes.saturating_sub(self.partial_line.len());
        if len - self.offset > remaining as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::OutOfMemory,
                "transcript tail byte budget",
            ));
        }
        let mut fresh = Vec::new();
        f.take((len - self.offset).min(remaining.saturating_add(1) as u64))
            .read_to_end(&mut fresh)?;
        if fresh.len() > remaining || fresh.iter().filter(|b| **b == b'\n').count() > max_records {
            return Err(std::io::Error::new(
                std::io::ErrorKind::OutOfMemory,
                "transcript tail record budget",
            ));
        }
        // The offset tracks every byte READ; the partial line is carried in
        // memory, not re-read.
        self.offset += fresh.len() as u64;
        self.last_stamp = (self.offset == stamp.len).then_some(stamp);
        let mut buf = std::mem::take(&mut self.partial_line);
        buf.extend_from_slice(&fresh);
        match buf.iter().rposition(|b| *b == b'\n') {
            Some(nl) => {
                let text = String::from_utf8_lossy(&buf[..=nl]);
                out.records = text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(parse_line)
                    .collect();
                self.partial_line = buf[nl + 1..].to_vec();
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
}
