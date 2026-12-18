//! Large-batch export to a local file — the *streaming* path behind
//! `POST /connections/{id}/db/export-to-path`.
//!
//! The interactive `export` endpoint in [`crate::http`] buffers the whole
//! result set in RAM (fine for the UI's modest caps). This module exists for the
//! opposite case: a *huge* uncapped result written to a user-chosen local file,
//! where buffering would blow up daemon memory. Everything here is built around a
//! **bounded-memory** contract: the per-engine exporters (in the drivers) pull
//! rows/chunks one at a time from the driver's native cursor/stream and hand them
//! to an [`ExportSink`] that writes straight through to a `BufWriter` on disk.
//!
//! This module owns the engine-agnostic pieces:
//! - [`ExportFormat`] — the selectable output formats (+ their file extension and
//!   ClickHouse `FORMAT` name).
//! - [`ExportSink`] — a row-oriented, byte-counting writer over any `io::Write`.
//!   It knows how to emit a header (for the `*_with_names` / `json` shapes) and
//!   one row at a time in the chosen format; it never holds more than the current
//!   row in memory.
//! - The cell formatters (CSV/TSV escaping, JSON scalar rendering).
//!
//! The drivers call [`ExportSink::write_header`] once, then
//! [`ExportSink::write_row`] per row, then [`ExportSink::finish`]; the ClickHouse
//! HTTP path bypasses the row formatter entirely and streams the server's own
//! `FORMAT` bytes via [`ExportSink::write_raw`].
//!
//! The driver side never does IO and never outruns its consumer: the sink's
//! writer is an [`ExportWriter`], which collects bytes in memory and, once a
//! 64 KiB chunk is ready, hands it over a BOUNDED channel
//! ([`ExportSink::pace`], awaited after each row). The consumer is either one
//! `spawn_blocking` task that owns the destination `File` (export to a path —
//! no blocking `write(2)` on a runtime worker) or the `/db/export` response
//! body (a slow client makes the driver wait instead of queueing the whole
//! result in daemon memory). In flight at most [`EXPORT_CHANNEL_CHUNKS`] ×
//! [`EXPORT_CHUNK_BYTES`] plus the chunk being filled.

use std::io::Write;

use serde_json::Value;
use tokio::sync::mpsc;

use crate::types::Column;

/// A selectable export output format. Mirrors `ExportFormat` in `types.ts` and
/// the `format` field of `ExportToPathReq` (snake_case on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    /// Comma-separated, no header row (RFC-4180 quoting).
    #[default]
    Csv,
    /// Comma-separated with a header row of column names.
    CsvWithNames,
    /// Tab-separated, no header row.
    Tsv,
    /// Tab-separated with a header row of column names.
    TsvWithNames,
    /// A single JSON array of row objects (`[{col: val, …}, …]`).
    Json,
    /// Newline-delimited JSON — one JSON object per line.
    Ndjson,
    /// Apache Parquet (binary, columnar). ClickHouse over HTTP only: the server
    /// renders it (`FORMAT Parquet`) and the bytes stream through untouched.
    Parquet,
    /// Apache Arrow IPC file (binary). ClickHouse over HTTP only.
    Arrow,
    /// Apache ORC (binary, columnar). ClickHouse over HTTP only.
    Orc,
}

impl ExportFormat {
    /// The file extension (no dot) for this format — used to name the default
    /// `export.<ext>` file when the caller points at a directory.
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Csv | ExportFormat::CsvWithNames => "csv",
            ExportFormat::Tsv | ExportFormat::TsvWithNames => "tsv",
            ExportFormat::Json => "json",
            ExportFormat::Ndjson => "ndjson",
            ExportFormat::Parquet => "parquet",
            ExportFormat::Arrow => "arrow",
            ExportFormat::Orc => "orc",
        }
    }

    /// The download `Content-Type` for this format.
    pub fn content_type(self) -> &'static str {
        match self {
            ExportFormat::Csv | ExportFormat::CsvWithNames => "text/csv; charset=utf-8",
            ExportFormat::Tsv | ExportFormat::TsvWithNames => {
                "text/tab-separated-values; charset=utf-8"
            }
            ExportFormat::Json => "application/json; charset=utf-8",
            ExportFormat::Ndjson => "application/x-ndjson; charset=utf-8",
            ExportFormat::Parquet => "application/vnd.apache.parquet",
            ExportFormat::Arrow => "application/vnd.apache.arrow.file",
            ExportFormat::Orc => "application/octet-stream",
        }
    }

    /// Binary columnar formats only the database server can render (no row
    /// formatter here): ClickHouse over HTTP streams them through as-is.
    pub fn is_binary(self) -> bool {
        matches!(
            self,
            ExportFormat::Parquet | ExportFormat::Arrow | ExportFormat::Orc
        )
    }

    /// The ClickHouse `FORMAT <name>` to request so the server renders the bytes
    /// natively and we just stream them through. `json` has no single-pass CH
    /// equivalent (it would need `JSON` which wraps in an envelope), so it returns
    /// `None` and the ClickHouse path falls back to the row formatter.
    pub fn clickhouse_format(self) -> Option<&'static str> {
        match self {
            ExportFormat::Csv => Some("CSV"),
            ExportFormat::CsvWithNames => Some("CSVWithNames"),
            ExportFormat::Tsv => Some("TabSeparated"),
            ExportFormat::TsvWithNames => Some("TabSeparatedWithNames"),
            ExportFormat::Ndjson => Some("JSONEachRow"),
            ExportFormat::Parquet => Some("Parquet"),
            ExportFormat::Arrow => Some("Arrow"),
            ExportFormat::Orc => Some("ORC"),
            // A JSON *array* has no streaming single-FORMAT match in CH.
            ExportFormat::Json => None,
        }
    }

    /// True when this format emits a leading header row of column names.
    fn has_header(self) -> bool {
        matches!(
            self,
            ExportFormat::CsvWithNames | ExportFormat::TsvWithNames
        )
    }

    /// The delimited-text field separator, when this is a delimited format.
    fn delimiter(self) -> Option<char> {
        match self {
            ExportFormat::Csv | ExportFormat::CsvWithNames => Some(','),
            ExportFormat::Tsv | ExportFormat::TsvWithNames => Some('\t'),
            _ => None,
        }
    }
}

/// Counts of what an export produced — returned to the HTTP handler for the
/// `{rows, bytes}` response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportCounts {
    pub rows: u64,
    pub bytes: u64,
}

/// A row-oriented, byte-counting writer over an arbitrary `io::Write` sink (in
/// practice a `BufWriter<File>`). Holds at most the current row in memory, so a
/// driver can stream an unbounded result through it with bounded RAM.
///
/// Lifecycle: [`write_header`](Self::write_header) once, then
/// [`write_row`](Self::write_row) per row, then [`finish`](Self::finish). The
/// ClickHouse HTTP fast path skips the row formatter and uses
/// [`write_raw`](Self::write_raw) to splice the server's native `FORMAT` bytes
/// straight to the file.
pub struct ExportSink<W: Write> {
    out: W,
    format: ExportFormat,
    /// Column names, captured at header time, so JSON rows can be keyed even when
    /// the format emits no textual header.
    columns: Vec<String>,
    /// Pre-serialized `"<col>":` JSON key prefixes, built once in `write_header`.
    json_keys: Vec<Vec<u8>>,
    /// Reusable per-row formatting buffer so streaming exports allocate zero
    /// per-cell Strings or `serde_json::Map`s per row.
    scratch: Vec<u8>,
    masked: bool,
    masked_row: Vec<Value>,
    counts: ExportCounts,
    /// JSON-array state: whether the opening `[` has been written and whether a
    /// row has already been written (so the next needs a leading comma).
    json_started: bool,
    json_any: bool,
}

impl<W: Write> ExportSink<W> {
    pub fn new(out: W, format: ExportFormat) -> Self {
        Self {
            out,
            format,
            columns: Vec::new(),
            json_keys: Vec::new(),
            scratch: Vec::with_capacity(1024),
            masked: false,
            masked_row: Vec::new(),
            counts: ExportCounts::default(),
            json_started: false,
            json_any: false,
        }
    }

    /// Enable server-side PII masking (`otto_core::redact`) on every exported cell.
    pub fn with_masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    /// Record the column names and emit the textual header for the `*_with_names`
    /// formats (CSV/TSV with names). JSON formats keep the names for keying but
    /// emit no visible header; the `json` array's opening bracket is written
    /// lazily on the first row (or at `finish` for an empty result).
    pub fn write_header(&mut self, columns: &[Column]) -> std::io::Result<()> {
        self.columns = columns.iter().map(|c| c.name.clone()).collect();
        self.json_keys = if matches!(self.format, ExportFormat::Json | ExportFormat::Ndjson) {
            // Repeated names (`SELECT a.id, b.id`) get the grid's `id (2)` so no
            // key is lost to a parser that keeps the last duplicate (C-409).
            let mut used = std::collections::HashSet::with_capacity(self.columns.len());
            self.columns
                .iter()
                .map(|name| {
                    let key_owned: std::borrow::Cow<'_, str> = if used.insert(name.clone()) {
                        std::borrow::Cow::Borrowed(name.as_str())
                    } else {
                        let mut n = 2usize;
                        loop {
                            let candidate = format!("{name} ({n})");
                            if used.insert(candidate.clone()) {
                                break std::borrow::Cow::Owned(candidate);
                            }
                            n += 1;
                        }
                    };
                    let mut buf = serde_json::to_vec(&*key_owned).unwrap_or_default();
                    buf.push(b':');
                    buf
                })
                .collect()
        } else {
            Vec::new()
        };
        if self.format.has_header() {
            if let Some(delim) = self.format.delimiter() {
                self.scratch.clear();
                for (i, col) in self.columns.iter().enumerate() {
                    if i > 0 {
                        self.scratch.push(delim as u8);
                    }
                    write_escaped_str(&mut self.scratch, col, self.format);
                }
                self.scratch.push(b'\n');
                let len = self.scratch.len();
                self.out.write_all(&self.scratch)?;
                self.counts.bytes += len as u64;
            }
        }
        Ok(())
    }

    /// Write one result row. `row` cells align positionally with the columns
    /// passed to `write_header`.
    pub fn write_row(&mut self, row: &[Value]) -> std::io::Result<()> {
        let row: &[Value] = if self.masked {
            self.masked_row.clear();
            self.masked_row.reserve(row.len());
            for v in row {
                let masked_val = match v {
                    Value::Null | Value::Bool(_) | Value::Number(_) => v.clone(),
                    _ => otto_core::redact::redact_json(v).value,
                };
                self.masked_row.push(masked_val);
            }
            &self.masked_row
        } else {
            row
        };
        match self.format {
            ExportFormat::Csv
            | ExportFormat::CsvWithNames
            | ExportFormat::Tsv
            | ExportFormat::TsvWithNames => {
                let delim = self.format.delimiter().unwrap_or(',') as u8;
                self.scratch.clear();
                for (i, v) in row.iter().enumerate() {
                    if i > 0 {
                        self.scratch.push(delim);
                    }
                    write_guarded_escaped_value(&mut self.scratch, v, self.format);
                }
                self.scratch.push(b'\n');
                let len = self.scratch.len();
                self.out.write_all(&self.scratch)?;
                self.counts.bytes += len as u64;
            }
            ExportFormat::Ndjson => {
                self.scratch.clear();
                write_json_row(&mut self.scratch, &self.json_keys, &self.columns, row)?;
                self.scratch.push(b'\n');
                let len = self.scratch.len();
                self.out.write_all(&self.scratch)?;
                self.counts.bytes += len as u64;
            }
            ExportFormat::Json => {
                self.scratch.clear();
                if !self.json_started {
                    self.scratch.push(b'[');
                    self.json_started = true;
                }
                if self.json_any {
                    self.scratch.push(b',');
                }
                write_json_row(&mut self.scratch, &self.json_keys, &self.columns, row)?;
                let len = self.scratch.len();
                self.out.write_all(&self.scratch)?;
                self.counts.bytes += len as u64;
                self.json_any = true;
            }
            // No row formatter: only the database server renders these.
            ExportFormat::Parquet | ExportFormat::Arrow | ExportFormat::Orc => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "Parquet, Arrow and ORC exports are rendered by ClickHouse (HTTP) only",
                ));
            }
        }
        self.counts.rows += 1;
        Ok(())
    }

    /// Splice already-formatted bytes straight to the file (the ClickHouse HTTP
    /// `FORMAT` streaming path). Does NOT count rows — the caller tracks the row
    /// count separately (or leaves it 0 when the server formatted the rows).
    pub fn write_raw(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.write_bytes(bytes)
    }

    /// Add to the externally-tracked row count (used by the ClickHouse raw path,
    /// which can't see individual rows but knows the count from the server reply
    /// summary — or leaves it at the bytes-only default).
    pub fn add_rows(&mut self, n: u64) {
        self.counts.rows += n;
    }

    /// Close any open container (the JSON array bracket) and flush. Returns the
    /// accumulated `{rows, bytes}`.
    pub fn finish(mut self) -> std::io::Result<ExportCounts> {
        self.close_container()?;
        self.out.flush()?;
        Ok(self.counts)
    }

    /// Close the JSON array (an empty result still produces a valid `[]`).
    fn close_container(&mut self) -> std::io::Result<()> {
        if self.format == ExportFormat::Json {
            if !self.json_started {
                self.write_bytes(b"[")?;
                self.json_started = true;
            }
            self.write_bytes(b"]")?;
        }
        Ok(())
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.out.write_all(bytes)?;
        self.counts.bytes += bytes.len() as u64;
        Ok(())
    }
}

/// Write `bytes` to `out`, doubling any `b'"'` bytes using chunked slice copies.
#[inline]
fn write_csv_quoted_body(out: &mut Vec<u8>, bytes: &[u8]) {
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'"' {
            out.extend_from_slice(&bytes[start..i]);
            out.extend_from_slice(b"\"\"");
            start = i + 1;
        }
    }
    out.extend_from_slice(&bytes[start..]);
}

/// Write an already-guarded text cell into `out` with CSV/TSV escaping and zero
/// intermediate `String` allocations.
fn write_escaped_str(out: &mut Vec<u8>, s: &str, format: ExportFormat) {
    if s.is_empty() {
        // An unquoted empty field represents NULL to the delimited importer.
        out.extend_from_slice(br#""""#);
        return;
    }
    let bytes = s.as_bytes();
    match format {
        ExportFormat::Csv | ExportFormat::CsvWithNames => {
            let needs_quote = bytes
                .iter()
                .any(|&b| matches!(b, b',' | b'"' | b'\n' | b'\r'));
            if !needs_quote {
                out.extend_from_slice(bytes);
            } else {
                out.push(b'"');
                write_csv_quoted_body(out, bytes);
                out.push(b'"');
            }
        }
        // TabSeparated escapes, as ClickHouse writes them; the import reads them back.
        ExportFormat::Tsv | ExportFormat::TsvWithNames => {
            // A leading quote would start an RFC-style quoted field in the
            // importer. Escape it while retaining TabSeparated line escapes.
            if bytes[0] == b'"' {
                out.push(b'\\');
            }
            let mut start = 0usize;
            for (i, &b) in bytes.iter().enumerate() {
                let esc: &[u8] = match b {
                    b'\t' => b"\\t",
                    b'\n' => b"\\n",
                    b'\r' => b"\\r",
                    b'\\' => b"\\\\",
                    _ => continue,
                };
                out.extend_from_slice(&bytes[start..i]);
                out.extend_from_slice(esc);
                start = i + 1;
            }
            out.extend_from_slice(&bytes[start..]);
        }
        _ => out.extend_from_slice(bytes),
    }
}

/// Write a `Value` cell directly into `out` with formula-injection hardening
/// (`=`/`@` string prefix -> `'`) and CSV/TSV escaping.
fn write_guarded_escaped_value(out: &mut Vec<u8>, v: &Value, format: ExportFormat) {
    match v {
        Value::Null => {}
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(n) => {
            let _ = write!(out, "{n}");
        }
        Value::String(s) => {
            let needs_formula_guard = s.starts_with('=') || s.starts_with('@');
            if !needs_formula_guard {
                write_escaped_str(out, s, format);
                return;
            }
            let bytes = s.as_bytes();
            match format {
                ExportFormat::Csv | ExportFormat::CsvWithNames => {
                    let needs_quote = bytes
                        .iter()
                        .any(|&b| matches!(b, b',' | b'"' | b'\n' | b'\r'));
                    if !needs_quote {
                        out.push(b'\'');
                        out.extend_from_slice(bytes);
                    } else {
                        out.extend_from_slice(b"\"'");
                        write_csv_quoted_body(out, bytes);
                        out.push(b'"');
                    }
                }
                ExportFormat::Tsv | ExportFormat::TsvWithNames => {
                    out.push(b'\'');
                    write_escaped_str(out, s, format);
                }
                _ => {
                    out.push(b'\'');
                    out.extend_from_slice(bytes);
                }
            }
        }
        other => {
            let rendered = other.to_string();
            write_escaped_str(out, &rendered, format);
        }
    }
}

/// Stream a JSON row object directly into `out` without allocating an
/// intermediate `serde_json::Map` or cloning values.
fn write_json_row(
    out: &mut Vec<u8>,
    json_keys: &[Vec<u8>],
    columns: &[String],
    row: &[Value],
) -> std::io::Result<()> {
    out.push(b'{');
    for (i, name) in columns.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        if let Some(key_bytes) = json_keys.get(i) {
            out.extend_from_slice(key_bytes);
        } else {
            serde_json::to_writer(&mut *out, name)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            out.push(b':');
        }
        let val = row.get(i).unwrap_or(&Value::Null);
        serde_json::to_writer(&mut *out, val)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    }
    out.push(b'}');
    Ok(())
}

/// Bytes an [`ExportWriter`] collects before it hands a chunk to its consumer.
pub const EXPORT_CHUNK_BYTES: usize = 64 * 1024;
/// Chunks queued between the driver and the consumer before the driver waits.
pub const EXPORT_CHANNEL_CHUNKS: usize = 8;

/// The writer behind a driver's [`ExportSink`]. `Channel` (every daemon path)
/// is an in-memory chunk buffer feeding a bounded channel, so a row write is a
/// memcpy and [`Self::pace`] applies the consumer's backpressure; `Direct`
/// wraps any synchronous `io::Write` (tests, embedders) and paces nothing.
pub enum ExportWriter {
    Direct(Box<dyn Write + Send>),
    Channel {
        buf: Vec<u8>,
        tx: mpsc::Sender<Vec<u8>>,
    },
    Masked(Box<ExportWriter>),
}

impl ExportWriter {
    /// Wrap this writer so [`ExportSink::for_writer`] applies server-side PII
    /// masking on every written row.
    pub fn with_masked(self, masked: bool) -> Self {
        if masked && !self.is_masked() {
            Self::Masked(Box::new(self))
        } else {
            self
        }
    }

    pub fn is_masked(&self) -> bool {
        matches!(self, Self::Masked(_))
    }

    /// A paced writer plus the receiving end of its bounded chunk channel.
    /// Dropping the writer (the driver returned) ends the receiver's stream; a
    /// dropped receiver (consumer gone) fails the next hand-off as `BrokenPipe`.
    pub fn channel() -> (Self, mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = mpsc::channel(EXPORT_CHANNEL_CHUNKS);
        (
            Self::Channel {
                buf: Vec::with_capacity(EXPORT_CHUNK_BYTES),
                tx,
            },
            rx,
        )
    }

    /// Hand the filled chunk to the consumer, waiting while the channel is
    /// full. A no-op below [`EXPORT_CHUNK_BYTES`] and for `Direct`.
    pub async fn pace(&mut self) -> std::io::Result<()> {
        let mut cur = self;
        while let Self::Masked(inner) = cur {
            cur = inner;
        }
        match cur {
            Self::Channel { buf, tx } if buf.len() >= EXPORT_CHUNK_BYTES => {
                let chunk = std::mem::replace(buf, Vec::with_capacity(EXPORT_CHUNK_BYTES));
                tx.send(chunk).await.map_err(|_| closed())
            }
            _ => Ok(()),
        }
    }

    /// Hand over whatever is left (the last, short chunk) / flush `Direct`.
    pub async fn close(&mut self) -> std::io::Result<()> {
        let mut cur = self;
        while let Self::Masked(inner) = cur {
            cur = inner;
        }
        match cur {
            // A successful empty export must still create a staging file.
            // Drivers that fail before writing drop the channel without
            // closing it, leaving any existing destination untouched.
            Self::Channel { buf, tx } => tx.send(std::mem::take(buf)).await.map_err(|_| closed()),
            Self::Direct(w) => w.flush(),
            Self::Masked(_) => unreachable!(),
        }
    }
}

fn closed() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::BrokenPipe, "export stream closed")
}

impl From<Box<dyn Write + Send>> for ExportWriter {
    fn from(w: Box<dyn Write + Send>) -> Self {
        Self::Direct(w)
    }
}

impl Write for ExportWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Direct(w) => w.write(bytes),
            Self::Channel { buf, .. } => {
                buf.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            Self::Masked(inner) => inner.write(bytes),
        }
    }
    /// `Channel`: bytes leave through [`ExportWriter::pace`] / `close` only.
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Direct(w) => w.flush(),
            Self::Channel { .. } => Ok(()),
            Self::Masked(inner) => inner.flush(),
        }
    }
}

impl ExportSink<ExportWriter> {
    /// Construct a sink inheriting any masking flag from `w`.
    pub fn for_writer(w: ExportWriter, format: ExportFormat) -> Self {
        let masked = w.is_masked();
        Self::new(w, format).with_masked(masked)
    }

    /// Await the consumer when a chunk is ready — call after each row / raw
    /// block, so the driver's read loop runs at the consumer's pace.
    pub async fn pace(&mut self) -> std::io::Result<()> {
        self.out.pace().await
    }

    /// [`ExportSink::finish`], then hand the last chunk to the consumer.
    pub async fn finish_paced(mut self) -> std::io::Result<ExportCounts> {
        self.close_container()?;
        self.out.close().await?;
        Ok(self.counts)
    }
}

/// Wire-identical shared variant of [`crate::types::QueryStatus`] holding
/// `Arc<QueryResult>` so HTTP re-attach avoids cloning large results under the
/// shared mutex and can serialize off-runtime after dropping the lock (G19).
#[derive(Debug, Clone, serde::Serialize)]
pub struct SharedQueryStatus {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<std::sync::Arc<crate::types::QueryResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

impl SharedQueryStatus {
    pub(crate) fn unknown() -> Self {
        Self {
            status: "unknown",
            result: None,
            error: None,
            elapsed_ms: None,
        }
    }
    pub(crate) fn done_ok(res: std::sync::Arc<crate::types::QueryResult>) -> Self {
        Self {
            status: "done",
            result: Some(res),
            error: None,
            elapsed_ms: None,
        }
    }
    pub(crate) fn done_err(err: String) -> Self {
        Self {
            status: "done",
            result: None,
            error: Some(err),
            elapsed_ms: None,
        }
    }
}

impl From<crate::types::QueryStatus> for SharedQueryStatus {
    fn from(s: crate::types::QueryStatus) -> Self {
        Self {
            status: s.status,
            result: s.result.map(std::sync::Arc::new),
            error: s.error,
            elapsed_ms: s.elapsed_ms,
        }
    }
}

/// Race an import step against an optional cooperative cancellation token (#62).
pub(crate) async fn race_import_cancel<T>(
    cancel: Option<&tokio_util::sync::CancellationToken>,
    fut: impl std::future::Future<Output = otto_core::Result<T>>,
) -> otto_core::Result<T> {
    match cancel {
        Some(tok) => tokio::select! {
            biased;
            _ = tok.cancelled() => Err(otto_core::Error::Conflict("import was canceled".into())),
            res = fut => res,
        },
        None => fut.await,
    }
}

/// Sibling staging path in `dest`'s parent directory so exports write to a temp
/// file and atomically rename onto `dest` only on success (#63).
pub fn export_staging_path(dest: &std::path::Path) -> std::path::PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export");
    let tmp_name = format!(".{name}.otto-export-{}-{seq}.tmp", std::process::id());
    match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(tmp_name),
        _ => std::path::PathBuf::from(tmp_name),
    }
}

tokio::task_local! {
    /// Carries the caller's `overwrite` preference into `finalize_staged_export`
    /// without altering the existing `DbViewerService::export_to_path_staged` signature.
    static EXPORT_OVERWRITE: bool;
}

/// Run an export future with `overwrite` scoped for [`finalize_staged_export`].
pub async fn scope_export_overwrite<F: std::future::Future>(overwrite: bool, f: F) -> F::Output {
    EXPORT_OVERWRITE.scope(overwrite, f).await
}

fn remove_if_exists_sync(path: &std::path::Path, label: &str) {
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(path = %path.display(), error = %e, "failed to clean up {label}");
        }
    }
}

async fn remove_if_exists_async(path: &std::path::Path, label: &str) {
    if let Err(e) = tokio::fs::remove_file(path).await {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(path = %path.display(), error = %e, "failed to clean up {label}");
        }
    }
}

/// Atomically publish `stage` onto `dest` without clobbering an existing file.
/// Uses `hard_link` + `remove_file` (falling back to `O_CREAT | O_EXCL` copy if
/// the filesystem does not support hard links) so concurrent exports or external
/// writers never overwrite `dest` when `overwrite == false`.
fn publish_no_clobber_sync(stage: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    match std::fs::hard_link(stage, dest) {
        Ok(()) => {
            remove_if_exists_sync(stage, "staged export file");
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            let mut dst = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)?;
            let mut src = match std::fs::File::open(stage) {
                Ok(f) => f,
                Err(open_err) => {
                    remove_if_exists_sync(dest, "partial export destination");
                    return Err(open_err);
                }
            };
            if let Err(copy_err) = std::io::copy(&mut src, &mut dst).and_then(|_| dst.flush()) {
                drop(dst);
                remove_if_exists_sync(dest, "partial export destination");
                return Err(copy_err);
            }
            drop(src);
            drop(dst);
            remove_if_exists_sync(stage, "staged export file");
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Atomically promote a completed staged export file onto `dest`, or remove
/// `stage` if the export failed so any existing `dest` is untouched (#63).
pub async fn finalize_staged_export(
    result: otto_core::Result<ExportCounts>,
    stage: &std::path::Path,
    dest: &std::path::Path,
) -> otto_core::Result<ExportCounts> {
    let overwrite = EXPORT_OVERWRITE.try_with(|&v| v).unwrap_or(true);
    finalize_staged_export_with_overwrite(result, stage, dest, overwrite).await
}

/// Like [`finalize_staged_export`], with an explicit `overwrite` flag. When
/// `overwrite` is `false`, publishes atomically without clobbering `dest` and
/// returns `Error::Conflict("file_exists: ...")` if `dest` already exists.
pub async fn finalize_staged_export_with_overwrite(
    result: otto_core::Result<ExportCounts>,
    stage: &std::path::Path,
    dest: &std::path::Path,
    overwrite: bool,
) -> otto_core::Result<ExportCounts> {
    match result {
        Ok(counts) => {
            let (stage_pb, dest_pb) = (stage.to_path_buf(), dest.to_path_buf());
            let res = tokio::task::spawn_blocking(move || {
                flush_stage_sync(&stage_pb, &dest_pb)?;
                if overwrite {
                    std::fs::rename(&stage_pb, &dest_pb)
                } else {
                    publish_no_clobber_sync(&stage_pb, &dest_pb)
                }
            })
            .await
            .map_err(|e| otto_core::Error::Internal(format!("finalize export task: {e}")))?;
            match res {
                Ok(()) => Ok(counts),
                Err(e) => {
                    remove_if_exists_async(stage, "failed staged export").await;
                    Err(
                        if e.kind() == std::io::ErrorKind::AlreadyExists && !overwrite {
                            otto_core::Error::Conflict(format!(
                                "file_exists: '{}' already exists",
                                dest.display()
                            ))
                        } else {
                            otto_core::Error::Internal(format!(
                                "finalize export '{}': {e}",
                                dest.display()
                            ))
                        },
                    )
                }
            }
        }
        Err(e) => {
            remove_if_exists_async(stage, "aborted staged export").await;
            Err(e)
        }
    }
}

/// Before publishing: give the stage the permissions of the file it replaces
/// and flush it to disk, so a crash after the rename never leaves a short file.
fn flush_stage_sync(stage: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    let f = std::fs::OpenOptions::new().write(true).open(stage)?;
    if let Ok(meta) = std::fs::metadata(dest) {
        f.set_permissions(meta.permissions())?;
    }
    f.sync_all()
}

/// Drain an export channel into a fresh file at `dest` on the BLOCKING pool:
/// `File::create` and every `write(2)` happen here, never on a runtime worker
/// (a slow, external or network volume stalls this thread, not the runtime).
/// Defers opening/creating `dest` until the first chunk arrives so an export
/// that errors before emitting any bytes never truncates an existing file (#63).
/// Returns when the writer side is dropped (the export finished or failed).
pub async fn drain_to_file(
    dest: std::path::PathBuf,
    mut rx: mpsc::Receiver<Vec<u8>>,
) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let Some(first) = rx.blocking_recv() else {
            return Ok(());
        };
        let file = std::fs::File::create(&dest)?;
        let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
        writer.write_all(&first)?;
        while let Some(chunk) = rx.blocking_recv() {
            writer.write_all(&chunk)?;
        }
        writer.flush()
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Last-resort fallback writer for the trait-default `export_to_writer`: take an
/// already-materialised [`crate::types::QueryResult`] and write it through a sink
/// over `w`. This is NOT streaming — the whole result is in memory by the time
/// we're here — and only used by engines without a native row stream (Redis),
/// bounded by the caller's row cap.
pub fn write_buffered_result_to<W: Write>(
    w: W,
    format: ExportFormat,
    result: &crate::types::QueryResult,
) -> std::io::Result<ExportCounts> {
    write_buffered_result_to_masked(w, format, result, false)
}

pub fn write_buffered_result_to_masked<W: Write>(
    w: W,
    format: ExportFormat,
    result: &crate::types::QueryResult,
    masked: bool,
) -> std::io::Result<ExportCounts> {
    let mut sink = ExportSink::new(w, format).with_masked(masked);
    sink.write_header(&result.columns)?;
    for row in &result.rows {
        sink.write_row(row)?;
    }
    sink.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Column;
    use serde_json::json;

    fn cols(names: &[&str]) -> Vec<Column> {
        names.iter().map(|n| Column::new(*n)).collect()
    }

    /// Run a small fixed result through the sink and return the file text.
    fn render(
        format: ExportFormat,
        columns: &[Column],
        rows: &[Vec<Value>],
    ) -> (String, ExportCounts) {
        let mut buf: Vec<u8> = Vec::new();
        let counts = {
            let mut sink = ExportSink::new(&mut buf, format);
            sink.write_header(columns).unwrap();
            for r in rows {
                sink.write_row(r).unwrap();
            }
            sink.finish().unwrap()
        };
        (String::from_utf8(buf).unwrap(), counts)
    }

    #[test]
    fn json_keys_of_repeated_columns_stay_distinct() {
        let columns = cols(&["id", "id", "id (2)"]);
        let rows = vec![vec![json!(1), json!(7), json!(9)]];
        for format in [ExportFormat::Ndjson, ExportFormat::Json] {
            let (text, _) = render(format, &columns, &rows);
            let v: Value = serde_json::from_str(text.trim()).unwrap();
            let obj = if format == ExportFormat::Json {
                v[0].clone()
            } else {
                v
            };
            assert_eq!(
                obj,
                json!({"id": 1, "id (2)": 7, "id (2) (2)": 9}),
                "{text}"
            );
        }
    }

    // --- format → extension / ClickHouse FORMAT mapping ----------------------

    #[test]
    fn extension_mapping() {
        assert_eq!(ExportFormat::Csv.extension(), "csv");
        assert_eq!(ExportFormat::CsvWithNames.extension(), "csv");
        assert_eq!(ExportFormat::Tsv.extension(), "tsv");
        assert_eq!(ExportFormat::TsvWithNames.extension(), "tsv");
        assert_eq!(ExportFormat::Json.extension(), "json");
        assert_eq!(ExportFormat::Ndjson.extension(), "ndjson");
    }

    #[test]
    fn clickhouse_format_mapping() {
        assert_eq!(ExportFormat::Csv.clickhouse_format(), Some("CSV"));
        assert_eq!(
            ExportFormat::CsvWithNames.clickhouse_format(),
            Some("CSVWithNames")
        );
        assert_eq!(ExportFormat::Tsv.clickhouse_format(), Some("TabSeparated"));
        assert_eq!(
            ExportFormat::TsvWithNames.clickhouse_format(),
            Some("TabSeparatedWithNames")
        );
        assert_eq!(
            ExportFormat::Ndjson.clickhouse_format(),
            Some("JSONEachRow")
        );
        // The JSON *array* shape has no single-pass CH FORMAT.
        assert_eq!(ExportFormat::Json.clickhouse_format(), None);
    }

    #[test]
    fn format_deserializes_snake_case() {
        let f: ExportFormat = serde_json::from_str("\"csv_with_names\"").unwrap();
        assert_eq!(f, ExportFormat::CsvWithNames);
        let f: ExportFormat = serde_json::from_str("\"tsv_with_names\"").unwrap();
        assert_eq!(f, ExportFormat::TsvWithNames);
        let f: ExportFormat = serde_json::from_str("\"ndjson\"").unwrap();
        assert_eq!(f, ExportFormat::Ndjson);
    }

    // --- CSV ------------------------------------------------------------------

    #[test]
    fn csv_no_header_quotes_specials() {
        let (out, counts) = render(
            ExportFormat::Csv,
            &cols(&["a", "b", "c"]),
            &[vec![
                json!("plain"),
                json!("has,comma"),
                json!("has\"quote and\nnewline"),
            ]],
        );
        // No header row for bare csv; one data row.
        assert_eq!(out, "plain,\"has,comma\",\"has\"\"quote and\nnewline\"\n");
        assert_eq!(counts.rows, 1);
        assert_eq!(counts.bytes as usize, out.len());
    }

    #[test]
    fn csv_with_names_emits_header() {
        let (out, counts) = render(
            ExportFormat::CsvWithNames,
            &cols(&["id", "name"]),
            &[vec![json!(1), json!("Ada")], vec![json!(2), json!(null)]],
        );
        // Header + two rows; null renders as an empty cell.
        assert_eq!(out, "id,name\n1,Ada\n2,\n");
        assert_eq!(counts.rows, 2);
    }

    #[test]
    fn csv_header_name_with_comma_is_quoted() {
        let (out, _) = render(ExportFormat::CsvWithNames, &cols(&["a,b", "c"]), &[]);
        assert_eq!(out, "\"a,b\",c\n");
    }

    // --- TSV ------------------------------------------------------------------

    #[test]
    fn tsv_no_header_escapes_control_chars() {
        let (out, counts) = render(
            ExportFormat::Tsv,
            &cols(&["a", "b"]),
            &[vec![json!("a\tb\nc"), json!("C:\\x\r")]],
        );
        // TSV has no quoting: TabSeparated escapes keep the row on one line.
        assert_eq!(out, "a\\tb\\nc\tC:\\\\x\\r\n");
        assert_eq!(counts.rows, 1);
        // And the import reads the original values back.
        let back = crate::import::parse_rows(
            crate::import::ImportFormat::Tsv,
            format!("a\tb\n{out}").as_bytes(),
        )
        .unwrap();
        assert_eq!(back.rows, vec![vec![json!("a\tb\nc"), json!("C:\\x\r")]]);
    }

    #[test]
    fn tsv_with_names_emits_header() {
        let (out, _) = render(
            ExportFormat::TsvWithNames,
            &cols(&["x", "y"]),
            &[vec![json!(true), json!(3.5)]],
        );
        assert_eq!(out, "x\ty\ntrue\t3.5\n");
    }

    #[test]
    fn delimited_export_preserves_empty_strings_and_nulls() {
        use crate::import::{parse_rows, ImportFormat};
        for (export, import) in [
            (ExportFormat::CsvWithNames, ImportFormat::Csv),
            (ExportFormat::TsvWithNames, ImportFormat::Tsv),
        ] {
            let rows = vec![vec![json!(""), json!(null)], vec![json!(null), json!("")]];
            let (out, _) = render(export, &cols(&["a", "b"]), &rows);
            assert_eq!(parse_rows(import, out.as_bytes()).unwrap().rows, rows);
        }
    }

    #[test]
    fn tsv_export_preserves_leading_quotes_and_row_boundaries() {
        let rows = vec![
            vec![json!("\"title\""), json!("\"open\tline\n\\n")],
            vec![json!("\"\""), json!("next")],
        ];
        let (out, _) = render(ExportFormat::TsvWithNames, &cols(&["a", "b"]), &rows);
        let back =
            crate::import::parse_rows(crate::import::ImportFormat::Tsv, out.as_bytes()).unwrap();
        assert_eq!(back.rows, rows);
    }

    // --- JSON / NDJSON --------------------------------------------------------

    #[test]
    fn json_is_a_single_array_of_objects() {
        let (out, counts) = render(
            ExportFormat::Json,
            &cols(&["id", "tags"]),
            &[
                vec![json!(1), json!(["a", "b"])],
                vec![json!(2), json!(null)],
            ],
        );
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            parsed,
            json!([{ "id": 1, "tags": ["a", "b"] }, { "id": 2, "tags": null }])
        );
        assert_eq!(counts.rows, 2);
    }

    #[test]
    fn json_empty_result_is_empty_array() {
        let (out, counts) = render(ExportFormat::Json, &cols(&["a"]), &[]);
        assert_eq!(out, "[]");
        assert_eq!(counts.rows, 0);
    }

    #[test]
    fn ndjson_is_one_object_per_line() {
        let (out, counts) = render(
            ExportFormat::Ndjson,
            &cols(&["a", "b"]),
            &[vec![json!("x"), json!(1)], vec![json!("y"), json!(2)]],
        );
        let lines: Vec<&str> = out.trim_end().split('\n').collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(lines[0]).unwrap(),
            json!({ "a": "x", "b": 1 })
        );
        assert_eq!(
            serde_json::from_str::<Value>(lines[1]).unwrap(),
            json!({ "a": "y", "b": 2 })
        );
        assert_eq!(counts.rows, 2);
        // Quotes/commas inside JSON strings are JSON-escaped, not CSV-escaped.
        let (out, _) = render(
            ExportFormat::Ndjson,
            &cols(&["c"]),
            &[vec![json!("a,\"b\"\n")]],
        );
        assert_eq!(
            serde_json::from_str::<Value>(out.trim_end()).unwrap(),
            json!({ "c": "a,\"b\"\n" })
        );
    }

    /// Formula-injection hardening: a string cell leading with `=`/`@` is
    /// prefixed with `'` in delimited exports; numbers and other scalars (and
    /// JSON formats) are untouched.
    #[test]
    fn csv_guards_leading_formula_strings() {
        let (out, _) = render(
            ExportFormat::Csv,
            &cols(&["a", "b", "c"]),
            &[vec![
                json!("=cmd|' /C calc'!A0"),
                json!(-5),
                json!("@SUM(1)"),
            ]],
        );
        assert_eq!(out, "'=cmd|' /C calc'!A0,-5,'@SUM(1)\n");
        // NDJSON keeps the raw value (JSON is not a spreadsheet surface).
        let (out, _) = render(ExportFormat::Ndjson, &cols(&["a"]), &[vec![json!("=1+1")]]);
        assert_eq!(
            serde_json::from_str::<Value>(out.trim_end()).unwrap(),
            json!({ "a": "=1+1" })
        );
    }

    #[test]
    fn write_raw_counts_bytes_not_rows() {
        let mut buf: Vec<u8> = Vec::new();
        let counts = {
            let mut sink = ExportSink::new(&mut buf, ExportFormat::Csv);
            sink.write_raw(b"a,b\n1,2\n").unwrap();
            sink.add_rows(1);
            sink.finish().unwrap()
        };
        assert_eq!(String::from_utf8(buf).unwrap(), "a,b\n1,2\n");
        assert_eq!(counts.bytes, 8);
        assert_eq!(counts.rows, 1);
    }

    /// backend-performance-6-01: a consumer that stops reading makes the
    /// driver's row loop WAIT once the bounded channel is full, instead of
    /// queueing the whole (uncapped) result in daemon memory.
    #[tokio::test]
    async fn a_stalled_consumer_bounds_what_the_export_buffers() {
        let (w, mut rx) = ExportWriter::channel();
        let mut sink = ExportSink::new(w, ExportFormat::Csv);
        let row = vec![json!("x".repeat(1000))];
        let mut written = 0usize;
        // 100k rows ≈ 100 MB if nothing pushed back; the consumer reads nothing.
        let produce = async {
            for _ in 0..100_000 {
                sink.write_row(&row).unwrap();
                sink.pace().await.unwrap();
                written += 1;
            }
        };
        let stalled = tokio::time::timeout(std::time::Duration::from_millis(200), produce).await;
        assert!(
            stalled.is_err(),
            "the producer must block on a full channel"
        );
        // 8 queued chunks + the one waiting to be queued, each at most one row
        // past the 64 KiB threshold — independent of the 100 MB on offer.
        let bound = (EXPORT_CHANNEL_CHUNKS + 1) * (EXPORT_CHUNK_BYTES + 1001);
        assert!(
            written * 1001 <= bound,
            "{written} rows ({} bytes) buffered past the {bound}-byte bound",
            written * 1001
        );
        // Draining frees the producer; every queued byte arrives in order.
        let mut queued = 0usize;
        while let Ok(chunk) = rx.try_recv() {
            assert!(chunk.len() >= EXPORT_CHUNK_BYTES);
            queued += 1;
        }
        assert_eq!(
            queued, EXPORT_CHANNEL_CHUNKS,
            "exactly a full channel was queued"
        );
    }

    #[tokio::test]
    async fn drain_to_file_writes_every_chunk_then_the_short_tail() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.csv");
        let (w, rx) = ExportWriter::channel();
        let file = tokio::spawn(drain_to_file(dest.clone(), rx));
        let mut sink = ExportSink::new(w, ExportFormat::CsvWithNames);
        sink.write_header(&cols(&["n"])).unwrap();
        for n in 0..50_000 {
            sink.write_row(&[json!(n)]).unwrap();
            sink.pace().await.unwrap();
        }
        let counts = sink.finish_paced().await.unwrap();
        file.await.unwrap().unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert_eq!(counts.rows, 50_000);
        assert_eq!(text.len() as u64, counts.bytes);
        assert!(text.starts_with("n\n0\n1\n"));
        assert!(text.ends_with("\n49999\n"));
    }

    #[tokio::test]
    async fn drain_to_file_preserves_existing_file_when_no_chunks_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("existing.csv");
        std::fs::write(&dest, "keep,me\n1,2\n").unwrap();
        let (w, rx) = ExportWriter::channel();
        drop(w); // simulates query failing before any bytes are written
        drain_to_file(dest.clone(), rx).await.unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "keep,me\n1,2\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn finalize_staged_export_keeps_the_replaced_files_mode() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("otto-exp-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("out.csv");
        std::fs::write(&dest, b"old").unwrap();
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600)).unwrap();
        let stage = export_staging_path(&dest);
        std::fs::write(&stage, b"new").unwrap();
        std::fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o644)).unwrap();
        finalize_staged_export_with_overwrite(Ok(ExportCounts::default()), &stage, &dest, true)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        let mode = std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // A stage that cannot be flushed leaves the destination untouched.
        let missing = dir.join(".gone.tmp");
        let err = finalize_staged_export_with_overwrite(
            Ok(ExportCounts::default()),
            &missing,
            &dest,
            true,
        )
        .await;
        assert!(err.is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn finalize_staged_export_no_clobber_refuses_existing_dest() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.csv");
        let stage = export_staging_path(&dest);
        std::fs::write(&dest, "original\n").unwrap();
        std::fs::write(&stage, "replacement\n").unwrap();
        let counts = ExportCounts { rows: 1, bytes: 12 };

        let err = scope_export_overwrite(false, finalize_staged_export(Ok(counts), &stage, &dest))
            .await
            .expect_err("no-clobber finalize must fail when dest already exists");
        match err {
            otto_core::Error::Conflict(msg) => assert!(
                msg.starts_with("file_exists:"),
                "expected file_exists prefix, got: {msg}"
            ),
            other => panic!("expected Conflict(file_exists:...), got {other:?}"),
        }
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "original\n",
            "existing dest must remain untouched"
        );
        assert!(
            !stage.exists(),
            "staging file must be cleaned up on conflict"
        );
    }

    #[tokio::test]
    async fn finalize_staged_export_no_clobber_publishes_when_dest_absent_and_overwrite_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("fresh.csv");
        let stage = export_staging_path(&dest);
        std::fs::write(&stage, "first\n").unwrap();
        let counts = ExportCounts { rows: 1, bytes: 6 };

        let got = scope_export_overwrite(false, finalize_staged_export(Ok(counts), &stage, &dest))
            .await
            .expect("no-clobber publish succeeds when dest is absent");
        assert_eq!(got, counts);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "first\n");
        assert!(!stage.exists(), "staging file must be removed after link");

        // Explicit overwrite=true replaces an existing file.
        let stage2 = export_staging_path(&dest);
        std::fs::write(&stage2, "second\n").unwrap();
        let counts2 = ExportCounts { rows: 1, bytes: 7 };
        let got2 = finalize_staged_export_with_overwrite(Ok(counts2), &stage2, &dest, true)
            .await
            .expect("overwrite=true must replace dest");
        assert_eq!(got2, counts2);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "second\n");
        assert!(!stage2.exists());
    }

    #[test]
    fn perf_guard_export_chunked_csv_and_tsv_escaping_parity() {
        let mut out = Vec::new();
        write_escaped_str(&mut out, "plain_value_123", ExportFormat::Tsv);
        assert_eq!(out, b"plain_value_123");

        out.clear();
        write_escaped_str(&mut out, "\"a\tb\nc\rd\\e", ExportFormat::Tsv);
        assert_eq!(out, br#"\"a\tb\nc\rd\\e"#);

        out.clear();
        write_escaped_str(&mut out, "say \"hi\", world", ExportFormat::Csv);
        assert_eq!(out, br#""say ""hi"", world""#);

        out.clear();
        write_guarded_escaped_value(
            &mut out,
            &Value::String("=SUM(\"A1\",\"B1\")".into()),
            ExportFormat::Csv,
        );
        assert_eq!(out, br#""'=SUM(""A1"",""B1"")""#);
    }
}
