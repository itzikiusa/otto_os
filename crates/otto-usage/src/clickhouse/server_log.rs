//! The embedded server's console output, captured to a small capped file.
//!
//! The server logs at `error` level to the console only (a Poco FileChannel
//! wedges after ENOSPC — see `write_server_config`). Its stdout/stderr used to
//! go to /dev/null, so a start that failed under memory pressure left nothing
//! but "server did not answer /ping". The output now goes to
//! `<data dir>/server/clickhouse-console.log`, bounded by [`ServerLog::rotate`]
//! (at spawn and on the engine's idle-check tick, so a server repeating one
//! error for days cannot grow it), and the lines a failed start wrote are
//! quoted into the engine's `start_error`. A plain file descriptor that hits
//! ENOSPC only fails the write; nothing in the server retries it.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Rotate the log once it is this large (one `.1` generation kept).
pub(super) const LOG_CAP: u64 = 256 * 1024;
/// How much of the file a failed start quotes from (the tail of its output).
const TAIL_BYTES: u64 = 4 * 1024;
/// At most this many lines of that tail go into the error message.
const TAIL_LINES: usize = 6;

/// Where the server's console output goes (one file per data dir).
pub(super) struct ServerLog {
    path: PathBuf,
}

impl ServerLog {
    pub(super) fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("server").join("clickhouse-console.log"),
        }
    }

    /// Rotate when over the cap, then open for append. Returns the stdout and
    /// stderr handles for the child and the offset this run starts at. Any
    /// failure falls back to /dev/null: a missing log never blocks a start.
    pub(super) fn open(&self) -> (Stdio, Stdio, u64) {
        self.try_open().unwrap_or_else(|e| {
            tracing::debug!("usage: clickhouse console log unavailable: {e}");
            (Stdio::null(), Stdio::null(), 0)
        })
    }

    fn try_open(&self) -> std::io::Result<(Stdio, Stdio, u64)> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        self.rotate()?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let start = file.metadata()?.len();
        let err = file.try_clone()?;
        Ok((Stdio::from(file), Stdio::from(err), start))
    }

    /// Past [`LOG_CAP`], keep the log's last `LOG_CAP` bytes as `.1` and
    /// empty the live file IN PLACE: the running server writes through an
    /// O_APPEND descriptor, so its next line lands at the new end (a rename
    /// would leave it writing to the renamed file without bound). The log and
    /// `.1` together stay under ~2 × LOG_CAP plus one check's worth of output.
    pub(super) fn rotate(&self) -> std::io::Result<()> {
        let old = self.path.with_extension("log.1");
        // A `.1` from a build that rotated by rename can be any size.
        if std::fs::metadata(&old).is_ok_and(|m| m.len() > LOG_CAP) {
            std::fs::remove_file(&old)?;
        }
        let mut f = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let len = f.metadata()?.len();
        if len <= LOG_CAP {
            return Ok(());
        }
        let mut tail = Vec::with_capacity(LOG_CAP as usize);
        f.seek(SeekFrom::Start(len.saturating_sub(LOG_CAP)))?;
        (&mut f).take(LOG_CAP).read_to_end(&mut tail)?;
        // Atomic write via same-directory temp file + sync + rename so a crash
        // mid-rotation never leaves a truncated `.1` log file.
        let tmp = old.with_extension(format!("1.{}.tmp", std::process::id()));
        {
            use std::io::Write;
            let mut out = std::fs::File::create(&tmp)?;
            if let Err(e) = out.write_all(&tail).and_then(|()| out.sync_all()) {
                drop(out);
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
        if let Err(e) = std::fs::rename(&tmp, &old) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        f.set_len(0)
    }

    /// The last non-empty lines written since `since`, joined with ` | `
    /// (empty when the server wrote nothing or the file is unreadable).
    pub(super) fn tail_since(&self, since: u64) -> String {
        let Ok(mut f) = std::fs::File::open(&self.path) else {
            return String::new();
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        // A rotation between open and now restarts the file at 0.
        let since = if since > len { 0 } else { since };
        let from = since.max(len.saturating_sub(TAIL_BYTES));
        let mut buf = Vec::with_capacity(TAIL_BYTES as usize);
        if f.seek(SeekFrom::Start(from)).is_err()
            || (&mut f)
                .take(TAIL_BYTES.saturating_add(1024))
                .read_to_end(&mut buf)
                .is_err()
        {
            return String::new();
        }
        let text = String::from_utf8_lossy(&buf);
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        lines[lines.len().saturating_sub(TAIL_LINES)..].join(" | ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_through(stdio_file: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(stdio_file)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn tail_quotes_only_what_this_run_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let log = ServerLog::new(dir.path());
        let (_o, _e, first) = log.open();
        assert_eq!(first, 0);
        write_through(&log.path, "old run: fine\n");
        let (_o, _e, start) = log.open();
        write_through(
            &log.path,
            "\nCode: 241. DB::Exception: Memory limit exceeded\nshutting down\n",
        );
        let tail = log.tail_since(start);
        assert_eq!(
            tail,
            "Code: 241. DB::Exception: Memory limit exceeded | shutting down"
        );
        assert!(!tail.contains("old run"));
    }

    #[test]
    fn tail_keeps_the_last_lines_only() {
        let dir = tempfile::tempdir().unwrap();
        let log = ServerLog::new(dir.path());
        let (_o, _e, start) = log.open();
        let body: String = (0..20).map(|i| format!("line {i}\n")).collect();
        write_through(&log.path, &body);
        let tail = log.tail_since(start);
        assert_eq!(tail.split(" | ").count(), TAIL_LINES);
        assert!(tail.ends_with("line 19"), "{tail}");
    }

    #[test]
    fn open_rotates_past_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let log = ServerLog::new(dir.path());
        drop(log.open());
        write_through(&log.path, &format!("{}END", "x".repeat(LOG_CAP as usize)));
        let (_o, _e, start) = log.open();
        assert_eq!(start, 0, "an over-cap log starts over");
        let rotated = std::fs::read(log.path.with_extension("log.1")).unwrap();
        assert_eq!(rotated.len() as u64, LOG_CAP, "only the tail is kept");
        assert!(rotated.ends_with(b"END"));
    }

    /// The runaway case: one server run repeating an error for days. The
    /// server's O_APPEND handle stays open across rotations, and the total
    /// on disk stays bounded however much it writes.
    #[test]
    fn a_running_server_cannot_grow_the_log_without_bound() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let log = ServerLog::new(dir.path());
        let (_o, _e, _) = log.open();
        let mut server = std::fs::OpenOptions::new()
            .append(true)
            .open(&log.path)
            .unwrap();
        let line = "Code: 1000. DB::Exception: the same error again\n";
        for chunk in 0..40 {
            for _ in 0..(LOG_CAP as usize / line.len()) {
                server.write_all(line.as_bytes()).unwrap();
            }
            writeln!(server, "chunk {chunk}").unwrap();
            log.rotate().unwrap();
            let live = std::fs::metadata(&log.path).unwrap().len();
            let old = std::fs::metadata(log.path.with_extension("log.1"))
                .map(|m| m.len())
                .unwrap_or(0);
            assert!(live <= LOG_CAP && old <= LOG_CAP, "{live} + {old}");
        }
        // The server keeps writing into the live file after a rotation.
        server.write_all(b"after\n").unwrap();
        assert_eq!(std::fs::read(&log.path).unwrap(), b"after\n");
        let old = std::fs::read_to_string(log.path.with_extension("log.1")).unwrap();
        assert!(old.ends_with("chunk 39\n"), "the newest lines are kept");
    }

    #[test]
    fn rotate_cuts_an_oversized_old_generation_and_leaves_small_logs_alone() {
        let dir = tempfile::tempdir().unwrap();
        let log = ServerLog::new(dir.path());
        log.rotate().unwrap(); // no file yet: nothing to do
        drop(log.open());
        let old = log.path.with_extension("log.1");
        std::fs::write(&old, vec![b'x'; LOG_CAP as usize * 3]).unwrap();
        write_through(&log.path, "small\n");
        log.rotate().unwrap();
        assert!(!old.exists(), "a huge .1 from an older build goes");
        assert_eq!(std::fs::read_to_string(&log.path).unwrap(), "small\n");
    }

    #[test]
    fn missing_log_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ServerLog::new(dir.path()).tail_since(0), "");
    }
}
