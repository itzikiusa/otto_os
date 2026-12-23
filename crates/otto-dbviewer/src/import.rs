//! File→table import: the mirror of `export.rs`. The pure core here parses a
//! local file into `{columns, rows}` and builds safely-escaped, batched `INSERT`
//! statements. `DbViewerService::import_from_path` runs those batches through the
//! normal guarded `run` path, so the write guard / history / masking all apply
//! with no new safety code. v1 targets SQL engines.

use serde_json::value::RawValue;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Bound the dense expansion of sparse JSON records before allocating cells.
/// At 32 bytes per Value slot, this caps the matrix itself near 64 MiB; the
/// input file byte cap separately bounds the strings/objects carried by it.
const MAX_EXPANDED_CELLS: usize = 2_000_000;
const MAX_IMPORT_ROWS: usize = 500_000;
const MAX_IMPORT_COLUMNS: usize = 4_096;
const MAX_IMPORT_FIELD_BYTES: usize = 16 * 1024 * 1024;

use otto_core::{Error, Result};

/// Supported import file formats. Delimited formats take the **first row as the
/// header** (column names); JSON/NDJSON carry keys per object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    Csv,
    Tsv,
    Ndjson,
    Json,
    /// Binary columnar formats: ClickHouse parses them server-side
    /// (`INSERT … FORMAT Parquet|Arrow|ORC`); no engine-agnostic parser here.
    Parquet,
    Arrow,
    Orc,
}

impl ImportFormat {
    /// The ClickHouse input `FORMAT` for a streamed `INSERT`. Delimited files
    /// carry a header row (the contract above), hence the `WithNames` forms;
    /// ClickHouse's JSONEachRow also reads a single top-level array.
    pub fn clickhouse_format(self) -> &'static str {
        match self {
            ImportFormat::Csv => "CSVWithNames",
            ImportFormat::Tsv => "TabSeparatedWithNames",
            ImportFormat::Ndjson | ImportFormat::Json => "JSONEachRow",
            ImportFormat::Parquet => "Parquet",
            ImportFormat::Arrow => "Arrow",
            ImportFormat::Orc => "ORC",
        }
    }

    /// Only ClickHouse can read these (see [`Self::clickhouse_format`]).
    pub fn is_binary(self) -> bool {
        matches!(
            self,
            ImportFormat::Parquet | ImportFormat::Arrow | ImportFormat::Orc
        )
    }
}

/// A parsed table ready for insertion: column names + positional rows.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedTable {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

impl ParsedTable {
    /// Keep the columns whose `keep` flag is set, in every row too.
    fn retain_columns(&mut self, keep: &[bool]) {
        let mut flags = keep.iter();
        self.columns.retain(|_| *flags.next().unwrap_or(&true));
        for row in &mut self.rows {
            let mut flags = keep.iter();
            row.retain(|_| *flags.next().unwrap_or(&true));
        }
    }

    /// Rename the file's columns to table columns: `targets[i]` is the target
    /// of file column `i`, `None` leaves that column out of the import.
    pub fn apply_mapping(&mut self, targets: &[Option<String>]) -> Result<()> {
        if targets.len() != self.columns.len() {
            return Err(Error::Invalid(format!(
                "the column mapping has {} entries but the file has {} column(s)",
                targets.len(),
                self.columns.len()
            )));
        }
        let mut seen = HashSet::new();
        for t in targets.iter().flatten() {
            if !seen.insert(t.to_lowercase()) {
                return Err(Error::Invalid(format!(
                    "two file columns are mapped to the column {t}"
                )));
            }
        }
        if seen.is_empty() {
            return Err(Error::Invalid(
                "the column mapping leaves no column to import".into(),
            ));
        }
        let keep: Vec<bool> = targets.iter().map(Option::is_some).collect();
        self.retain_columns(&keep);
        self.columns = targets.iter().flatten().cloned().collect();
        Ok(())
    }

    /// Leave out the columns the table computes itself (generated columns);
    /// answers the names left out.
    pub fn drop_generated(&mut self, target: &[TargetColumn]) -> Vec<String> {
        // PostgreSQL and ClickHouse can have quoted names differing
        // only by case. Prefer the exact column over a generated sibling.
        let mut exact: std::collections::HashMap<&str, bool> =
            std::collections::HashMap::with_capacity(target.len());
        let mut ci: std::collections::HashMap<String, bool> =
            std::collections::HashMap::with_capacity(target.len());
        for t in target {
            exact.entry(t.name.as_str()).or_insert(t.generated);
            ci.entry(t.name.to_ascii_lowercase()).or_insert(t.generated);
        }
        let mut keep = Vec::with_capacity(self.columns.len());
        let mut dropped = Vec::new();
        for c in &self.columns {
            let is_gen = exact
                .get(c.as_str())
                .copied()
                .or_else(|| ci.get(&c.to_ascii_lowercase()).copied())
                .unwrap_or(false);
            keep.push(!is_gen);
            if is_gen {
                dropped.push(c.clone());
            }
        }
        self.retain_columns(&keep);
        dropped
    }
}

/// One column of the import's target table, as far as the import cares.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TargetColumn {
    pub name: String,
    /// Computed by the table (generated / MATERIALIZED / ALIAS): never inserted.
    pub generated: bool,
    /// Postgres `GENERATED ALWAYS AS IDENTITY`: inserting it needs
    /// `OVERRIDING SYSTEM VALUE`.
    #[serde(skip)]
    pub identity_always: bool,
}

/// What an import does with a row whose key already exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnConflict {
    /// The batch fails (the engine's duplicate-key error).
    #[default]
    Fail,
    /// The row is left as it is: `ON CONFLICT DO NOTHING` (PostgreSQL),
    /// `ON DUPLICATE KEY UPDATE c = c` (MySQL).
    Skip,
}

/// The import's choices beyond the file itself (all optional on the wire).
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ImportOptions {
    /// Target column per file column, in file order; `null` skips it. Absent:
    /// the header names the columns.
    #[serde(default)]
    pub columns: Option<Vec<Option<String>>>,
    #[serde(default)]
    pub on_conflict: OnConflict,
}

/// How each `INSERT` batch is written beyond its rows.
#[derive(Debug, Clone, Copy, Default)]
pub struct InsertMode {
    pub on_conflict: OnConflict,
    /// Postgres: a GENERATED ALWAYS identity column is in the column list.
    pub overriding_system_value: bool,
}

/// Parse `bytes` in `format` into a [`ParsedTable`].
///
/// - CSV/TSV: first line = header; remaining lines = rows of **string** cells
///   (the engine coerces types on insert). Minimal RFC-4180 quoting is honored
///   (double-quoted fields, doubled quotes, embedded delimiters/newlines).
/// - NDJSON: one JSON object per line; columns are the union of keys in
///   first-seen order; missing keys become `null`.
/// - JSON: a single array of objects; same key-union rule.
pub fn parse_rows(format: ImportFormat, bytes: &[u8]) -> Result<ParsedTable> {
    // Excel's "CSV UTF-8" (and some JSON writers) start with a UTF-8 BOM;
    // left in place it becomes part of the first column's name.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Err(Error::Invalid("import file is empty".into()));
    }
    match format {
        ImportFormat::Csv => parse_delimited(bytes, ',', false),
        ImportFormat::Tsv => parse_delimited(bytes, '\t', false),
        ImportFormat::Ndjson => {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| Error::Invalid("import file is not valid UTF-8".into()))?;
            let mut objects = Vec::new();
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                if objects.len() >= MAX_IMPORT_ROWS {
                    return Err(Error::Invalid(format!(
                        "import exceeds {MAX_IMPORT_ROWS} rows; split the file into smaller batches"
                    )));
                }
                let raw: Box<RawValue> = serde_json::from_str(line)
                    .map_err(|e| Error::Invalid(format!("invalid NDJSON: {e}")))?;
                objects.push(exact_value(&raw)?);
            }
            parse_objects(objects)
        }
        ImportFormat::Json => {
            let raw: Box<RawValue> = serde_json::from_slice(bytes)
                .map_err(|e| Error::Invalid(format!("invalid JSON: {e}")))?;
            let Ok(arr) = serde_json::from_str::<Vec<Box<RawValue>>>(raw.get()) else {
                return Err(Error::Invalid(
                    "JSON import must be an array of objects".into(),
                ));
            };
            parse_objects(arr.iter().map(|r| exact_value(r)).collect::<Result<_>>()?)
        }
        ImportFormat::Parquet | ImportFormat::Arrow | ImportFormat::Orc => Err(Error::Invalid(
            "Parquet, Arrow and ORC imports are supported for ClickHouse only".into(),
        )),
    }
}

/// Parse one JSON record keeping its top-level numbers exact: serde_json
/// (without `arbitrary_precision`) reads a number past i64/u64, or with more
/// than 15 significant digits, through f64 and rounds it. Such a number is kept
/// as its source digits in a string, which the SQL engines convert to the
/// column's numeric type exactly. Reject duplicate keys here,
/// before a normal JSON map can collapse them into one column.
fn exact_value(raw: &RawValue) -> Result<Value> {
    if !raw.get().trim_start().starts_with('{') {
        return Err(Error::Invalid(
            "every import record must be a JSON object".into(),
        ));
    }
    serde_json::from_str::<ExactRecord>(raw.get())
        .map(|record| Value::Object(record.0))
        .map_err(|e| Error::Invalid(format!("invalid JSON: {e}")))
}

/// A JSON object whose number fields keep their source digits (see
/// [`exact_value`]).
struct ExactRecord(Map<String, Value>);

impl<'de> serde::Deserialize<'de> for ExactRecord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = ExactRecord;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<ExactRecord, A::Error> {
                let mut out = Map::new();
                while let Some((k, raw)) = map.next_entry::<String, Box<RawValue>>()? {
                    let text = raw.get();
                    if out.contains_key(&k) {
                        return Err(serde::de::Error::custom(format!(
                            "duplicate import column {k}"
                        )));
                    }
                    // RawValue already validated the JSON grammar. Preserve
                    // exponents beyond the normal f64 range as source text,
                    // including underflow that serde_json would turn into 0.
                    let value = match serde_json::from_str::<Value>(text) {
                        Ok(Value::Number(n))
                            if n.is_f64()
                                && (significant_digits(text) > 15
                                    || n.as_f64().is_some_and(|v| {
                                        v.abs() < f64::MIN_POSITIVE && significant_digits(text) > 0
                                    })) =>
                        {
                            Value::String(text.into())
                        }
                        Ok(v) => v,
                        Err(_) if text.starts_with('-') || text.as_bytes()[0].is_ascii_digit() => {
                            Value::String(text.into())
                        }
                        Err(e) => return Err(serde::de::Error::custom(e)),
                    };
                    out.insert(k, value);
                }
                Ok(ExactRecord(out))
            }
        }
        d.deserialize_map(V)
    }
}

/// Significant digits of a JSON number's mantissa (leading zeros and the
/// exponent excluded). A number with 15 or fewer round-trips through f64.
fn significant_digits(number: &str) -> usize {
    let mantissa = number.split(['e', 'E']).next().unwrap_or("");
    let digits = mantissa.bytes().filter(u8::is_ascii_digit);
    digits.skip_while(|&b| b == b'0').count()
}

/// Bytes of a file's start the import preview reads.
pub const PREVIEW_MAX_BYTES: usize = 64 * 1024;

/// The first `limit` rows of a file's leading bytes, for the import dialog's
/// preview. A slice of exactly [`PREVIEW_MAX_BYTES`] was cut from a longer
/// file, so a line-based format drops its last, partial line.
pub fn preview_rows(format: ImportFormat, bytes: &[u8], limit: usize) -> Result<ParsedTable> {
    let cut = bytes.len() >= PREVIEW_MAX_BYTES;
    let mut table = match format {
        ImportFormat::Csv | ImportFormat::Tsv if cut => {
            // Keep the final terminator (even a one-column NULL record) and
            // let the parser decide if it was inside a multiline field. This
            // also drops a possible partial UTF-8 sequence at the byte cap.
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
            let end = bytes
                .iter()
                .rposition(|b| matches!(b, b'\r' | b'\n'))
                .map_or(0, |i| i + 1);
            let delim = if format == ImportFormat::Csv {
                ','
            } else {
                '\t'
            };
            parse_delimited(&bytes[..end], delim, true)?
        }
        ImportFormat::Ndjson if cut => {
            let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
            parse_rows(format, &bytes[..end])?
        }
        _ => parse_rows(format, bytes)?,
    };
    table.rows.truncate(limit);
    Ok(table)
}

/// Build a `ParsedTable` from a list of JSON objects, unioning keys in first-seen
/// order and filling absent keys with `null`.
fn parse_objects(objects: Vec<Value>) -> Result<ParsedTable> {
    let mut columns: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let row_count = objects.len();
    if row_count > MAX_IMPORT_ROWS {
        return Err(Error::Invalid(format!(
            "import exceeds {MAX_IMPORT_ROWS} rows; split the file into smaller batches"
        )));
    }
    let mut maps: Vec<Map<String, Value>> = Vec::with_capacity(objects.len());
    for obj in objects {
        let Value::Object(map) = obj else {
            return Err(Error::Invalid(
                "every import record must be a JSON object".into(),
            ));
        };
        for k in map.keys() {
            if seen.insert(k.clone()) {
                columns.push(k.clone());
                if columns.len() > MAX_IMPORT_COLUMNS {
                    return Err(Error::Invalid(format!(
                        "import exceeds {MAX_IMPORT_COLUMNS} columns; split the file or project fewer fields"
                    )));
                }
                if row_count > MAX_EXPANDED_CELLS / columns.len() {
                    return Err(Error::Invalid(format!(
                        "JSON import exceeds {MAX_EXPANDED_CELLS} expanded cells (rows × union of fields); split the file into smaller batches or use fewer fields"
                    )));
                }
            }
        }
        maps.push(map);
    }
    if columns.is_empty() {
        return Err(Error::Invalid("import file has no columns".into()));
    }
    let rows = maps
        .into_iter()
        .map(|mut m| {
            columns
                .iter()
                .map(|c| m.remove(c).unwrap_or(Value::Null))
                .collect()
        })
        .collect();
    Ok(ParsedTable { columns, rows })
}

/// Minimal RFC-4180-style delimited parser (handles quoted fields with embedded
/// delimiters, quotes, and newlines). First record = header. Streams rows
/// directly into `Vec<Vec<Value>>` with explicit column, row, cell, and field
/// bounds so bounded uploads never build two full matrices in memory.
///
/// An unquoted empty field is SQL NULL (what an Otto CSV export writes for
/// NULL); a quoted empty field (`""`) is the empty string. A quote opens a
/// quoted run only at the start of a field, so `12" monitor` is literal text.
/// TSV reads the TabSeparated escapes `\t`, `\n`, `\r` and `\\` that the
/// export writes, plus a leading `\"`. Other backslashes are kept as is.
fn parse_delimited(bytes: &[u8], delim: char, partial_preview: bool) -> Result<ParsedTable> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid("import file is not valid UTF-8".into()))?;
    let tsv = delim == '\t';
    let mut field = String::new();
    let mut quoted = false;
    let mut record: Vec<Value> = Vec::new();
    let mut columns: Option<Vec<String>> = None;
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    let take_field = |field: &mut String, quoted: &mut bool| -> Value {
        if field.is_empty() && !std::mem::take(quoted) {
            Value::Null
        } else {
            *quoted = false;
            Value::String(std::mem::take(field))
        }
    };

    let flush_record = |record: &mut Vec<Value>,
                        columns: &mut Option<Vec<String>>,
                        rows: &mut Vec<Vec<Value>>|
     -> Result<()> {
        // A blank line is skipped, except in a one-column file where it is a
        // NULL value of that column.
        let blank = record.is_empty() || (record.len() == 1 && record[0].is_null());
        if blank && columns.as_ref().is_none_or(|c| c.len() != 1) {
            record.clear();
            return Ok(());
        }
        match columns {
            None => {
                if record.len() > MAX_IMPORT_COLUMNS {
                    return Err(Error::Invalid(format!(
                        "import exceeds {MAX_IMPORT_COLUMNS} columns; split the file or project fewer fields"
                    )));
                }
                *columns = Some(
                    record
                        .drain(..)
                        .map(|v| match v {
                            Value::String(s) => s,
                            _ => String::new(),
                        })
                        .collect(),
                );
            }
            Some(cols) => {
                if record.len() != cols.len() {
                    return Err(Error::Invalid(format!(
                        "row {} has {} field(s) but the header has {} column(s)",
                        rows.len() + 2,
                        record.len(),
                        cols.len()
                    )));
                }
                if rows.len() >= MAX_IMPORT_ROWS {
                    return Err(Error::Invalid(format!(
                        "import exceeds {MAX_IMPORT_ROWS} rows; split the file into smaller batches"
                    )));
                }
                if rows.len() + 1 > MAX_EXPANDED_CELLS / cols.len().max(1) {
                    return Err(Error::Invalid(format!(
                        "import exceeds {MAX_EXPANDED_CELLS} cells (rows × columns); split the file into smaller batches"
                    )));
                }
                rows.push(std::mem::take(record));
            }
        }
        Ok(())
    };

    let push_char = |field: &mut String, ch: char| -> Result<()> {
        if field.len() + ch.len_utf8() > MAX_IMPORT_FIELD_BYTES {
            return Err(Error::Invalid(format!(
                "import field exceeds {MAX_IMPORT_FIELD_BYTES} bytes"
            )));
        }
        field.push(ch);
        Ok(())
    };

    while let Some(c) = chars.next() {
        if quoted && !in_quotes && c != delim && !matches!(c, '\r' | '\n') {
            return Err(Error::Invalid(format!(
                "unexpected text after closing quote in row {}",
                rows.len() + 1 + usize::from(columns.is_some())
            )));
        }
        match c {
            '"' if in_quotes => {
                if chars.peek() == Some(&'"') {
                    push_char(&mut field, '"')?;
                    chars.next();
                } else {
                    in_quotes = false;
                }
            }
            '"' if field.is_empty() && !quoted => {
                in_quotes = true;
                quoted = true;
            }
            '\\' if tsv && !in_quotes => {
                let unescaped = match chars.peek() {
                    Some('"') if field.is_empty() => Some('"'),
                    Some('t') => Some('\t'),
                    Some('n') => Some('\n'),
                    Some('r') => Some('\r'),
                    Some('\\') => Some('\\'),
                    _ => None,
                };
                if unescaped.is_some() {
                    chars.next();
                }
                push_char(&mut field, unescaped.unwrap_or('\\'))?;
            }
            _ if c == delim && !in_quotes => {
                if columns.is_none() && record.len() >= MAX_IMPORT_COLUMNS {
                    return Err(Error::Invalid(format!(
                        "import exceeds {MAX_IMPORT_COLUMNS} columns; split the file or project fewer fields"
                    )));
                }
                record.push(take_field(&mut field, &mut quoted));
            }
            '\r' | '\n' if !in_quotes => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                record.push(take_field(&mut field, &mut quoted));
                flush_record(&mut record, &mut columns, &mut rows)?;
            }
            _ => push_char(&mut field, c)?,
        }
    }
    if in_quotes {
        if !partial_preview {
            return Err(Error::Invalid(format!(
                "unterminated quoted field in row {}",
                rows.len() + 1 + usize::from(columns.is_some())
            )));
        }
    } else if !field.is_empty() || quoted || !record.is_empty() {
        record.push(take_field(&mut field, &mut quoted));
        flush_record(&mut record, &mut columns, &mut rows)?;
    }
    let columns =
        columns.ok_or_else(|| Error::Invalid("delimited file has no header row".into()))?;
    Ok(ParsedTable { columns, rows })
}

/// Coerce parsed delimited string cells to inferred JSON scalars in place so
/// MongoDB imports do not allocate a second full table copy.
pub fn coerce_rows_in_place(rows: &mut [Vec<Value>]) {
    for cell in rows.iter_mut().flatten() {
        if let Value::String(s) = cell {
            if let Some(v) = infer_scalar(s) {
                *cell = v;
            }
        }
    }
}

/// Render a JSON value as a SQL literal for `flavor`. Strings are single-quoted
/// with embedded quotes doubled (`'` → `''`); null → `NULL`; bools →
/// `TRUE`/`FALSE`; numbers verbatim; objects/arrays → a quoted compact-JSON
/// string.
///
/// SECURITY: escaping is ENGINE-AWARE. MySQL (default sql_mode) and ClickHouse
/// process `\` inside a single-quoted literal as an escape character, so a cell
/// ending in `\` would swallow the closing quote and splice the next cell's
/// bytes into raw SQL — those flavors escape `\` → `\\`. Postgres
/// (standard-conforming strings) treats `\` literally, so only `'` is doubled.
/// Append a JSON value as an engine-escaped SQL literal directly into `out`
/// (zero intermediate per-cell allocations).
fn append_sql_literal(out: &mut String, v: &Value, flavor: SqlFlavor) {
    let push_quoted = |out: &mut String, s: &str| {
        out.push('\'');
        if flavor.backslash_escapes_in_literals() {
            for ch in s.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '\'' => out.push_str("''"),
                    _ => out.push(ch),
                }
            }
        } else {
            for ch in s.chars() {
                if ch == '\'' {
                    out.push_str("''");
                } else {
                    out.push(ch);
                }
            }
        }
        out.push('\'');
    };
    match v {
        Value::Null => out.push_str("NULL"),
        Value::Bool(b) => out.push_str(if *b { "TRUE" } else { "FALSE" }),
        Value::Number(n) => {
            use std::fmt::Write as _;
            let _ = write!(out, "{n}");
        }
        Value::String(s) => push_quoted(out, s),
        other => push_quoted(out, &other.to_string()),
    }
}

pub fn sql_string_literal(v: &Value, flavor: SqlFlavor) -> String {
    let mut out = String::new();
    append_sql_literal(&mut out, v, flavor);
    out
}

/// Infer a scalar type from a CSV/TSV string cell (the delimited parser emits
/// every cell as `Value::String`). Rules: a trimmed-empty cell → `null`;
/// `true`/`false` (case-insensitive) → bool; an integer → i64 number; a finite
/// float → number; anything else → the string unchanged. Non-string values
/// (from already-typed NDJSON/JSON) pass through untouched.
///
/// The SQL import path leans on the database engine to coerce string cells to
/// each column's type on `INSERT`. MongoDB is schemaless, so a CSV import must
/// infer types here or every field lands as a string — this is that inference,
/// applied by the Mongo import path for delimited formats only.
pub fn coerce_scalar(v: &Value) -> Value {
    match v {
        Value::String(s) => infer_scalar(s).unwrap_or_else(|| v.clone()),
        _ => v.clone(),
    }
}

/// The inference behind [`coerce_scalar`]; `None` keeps the text. Digit
/// strings a number would change stay text: a leading zero (`007`, zip codes),
/// a leading `+` (phone numbers) and an integer too long for i64 (ids).
///
/// Empty and whitespace-only text stays text: the delimited parser already
/// turns a truly empty (unquoted) cell into `Null`, so a `String` reaching
/// here was written as `""` / `"  "` and must round-trip as a string (M1).
fn infer_scalar(s: &str) -> Option<Value> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return Some(Value::Bool(true));
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return Some(Value::Bool(false));
    }
    let unsigned = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let b = unsigned.as_bytes();
    if trimmed.starts_with('+') || (b.len() > 1 && b[0] == b'0' && b[1].is_ascii_digit()) {
        return None;
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return Some(Value::from(i));
    }
    if b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Only a float that is a finite JSON number (rejects "NaN"/"inf").
    let f = trimmed.parse::<f64>().ok().filter(|f| f.is_finite())?;
    // Apply the same precision rule as JSON import to inferred decimals.
    // In particular, a nonzero mantissa can parse as finite 0.0.
    let digits = significant_digits(trimmed);
    if digits > 15 || (digits > 0 && f.abs() < f64::MIN_POSITIVE) {
        return None;
    }
    serde_json::Number::from_f64(f).map(Value::Number)
}

/// The SQL flavor an `INSERT` is rendered for — decides identifier quoting AND
/// string-literal escaping (which differ between the engines in ways that are
/// security-relevant, see [`sql_string_literal`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlFlavor {
    /// `` `name` `` idents (backtick doubling; `\` is LITERAL in idents);
    /// `\` is an escape in string literals.
    Mysql,
    /// `` `name` `` idents, but `\` is an escape in BOTH quoted identifiers and
    /// string literals (ClickHouse's lexer applies string-escape rules to
    /// backtick idents too).
    Clickhouse,
    /// `"name"` idents (standard doubling); `\` is literal everywhere
    /// (standard-conforming strings).
    Postgres,
    /// MySQL whose sql_mode holds `NO_BACKSLASH_ESCAPES`: `\` is literal in
    /// string literals, so it is not doubled (doubling would store it twice).
    MysqlNoBackslashEscapes,
}

impl SqlFlavor {
    /// Quote an identifier for this flavor, escaping the quote char (and, for
    /// ClickHouse, embedded backslashes — its backtick idents honor `\` escapes,
    /// so an unescaped trailing `\` would swallow the closing backtick).
    pub(crate) fn ident(self, name: &str) -> String {
        match self {
            SqlFlavor::Mysql | SqlFlavor::MysqlNoBackslashEscapes => {
                crate::multirun::params::quote_escaped_single_pass(name, b'`', b'`', b'`', false)
            }
            SqlFlavor::Clickhouse => {
                crate::multirun::params::quote_escaped_single_pass(name, b'`', b'`', b'`', true)
            }
            SqlFlavor::Postgres => {
                crate::multirun::params::quote_escaped_single_pass(name, b'"', b'"', b'"', false)
            }
        }
    }

    /// Whether the engine treats `\` as an escape inside single-quoted string
    /// literals (MySQL under the default sql_mode, and ClickHouse always).
    fn backslash_escapes_in_literals(self) -> bool {
        matches!(self, SqlFlavor::Mysql | SqlFlavor::Clickhouse)
    }
}

/// Build batched multi-row `INSERT` statements for `flavor` (identifier quoting
/// AND string-literal escaping are engine-aware — see [`SqlFlavor`] /
/// [`sql_string_literal`]). Each statement inserts at most `batch_size` rows.
/// Returns an empty Vec for no rows. Cells align positionally with `columns`; a
/// short row is padded with `NULL` (the delimited parser rejects mismatched
/// arity upstream; JSON key-union rows are always aligned).
pub fn build_insert_statements(
    table: &str,
    columns: &[String],
    rows: &[Vec<Value>],
    batch_size: usize,
    flavor: SqlFlavor,
) -> Vec<String> {
    if rows.is_empty() || columns.is_empty() {
        return Vec::new();
    }
    rows.chunks(batch_size.max(1))
        .map(|chunk| build_insert_batch(table, columns, chunk, flavor, InsertMode::default()))
        .collect()
}

/// ONE multi-row `INSERT` for `chunk` — the unit [`build_insert_statements`]
/// repeats. The import builds each batch just before running it, so the SQL for
/// the whole file never sits in memory at once.
pub fn build_insert_batch(
    table: &str,
    columns: &[String],
    chunk: &[Vec<Value>],
    flavor: SqlFlavor,
    mode: InsertMode,
) -> String {
    build_insert_batch_capped(table, columns, chunk, flavor, mode, usize::MAX).0
}

/// [`build_insert_batch`] that stops adding rows once the statement would pass
/// `max_bytes` (C-406: MySQL refuses a statement over `max_allowed_packet`).
/// Always takes at least one row; returns the SQL and how many rows it holds.
pub fn build_insert_batch_capped(
    table: &str,
    columns: &[String],
    chunk: &[Vec<Value>],
    flavor: SqlFlavor,
    mode: InsertMode,
    max_bytes: usize,
) -> (String, usize) {
    let est = 64 + columns.len() * 16 + chunk.len() * columns.len() * 16;
    let mut sql = String::with_capacity(est);
    sql.push_str("INSERT INTO ");
    sql.push_str(&flavor.ident(table));
    sql.push_str(" (");
    for (i, c) in columns.iter().enumerate() {
        if i > 0 {
            sql.push_str(", ");
        }
        sql.push_str(&flavor.ident(c));
    }
    sql.push(')');
    if mode.overriding_system_value && flavor == SqlFlavor::Postgres {
        sql.push_str(" OVERRIDING SYSTEM VALUE");
    }
    sql.push_str(" VALUES ");
    let tail = match (mode.on_conflict, flavor) {
        (OnConflict::Skip, SqlFlavor::Postgres) => " ON CONFLICT DO NOTHING".to_owned(),
        // A no-op update skips only duplicate keys; INSERT IGNORE would also
        // turn bad values into warnings.
        (OnConflict::Skip, SqlFlavor::Mysql | SqlFlavor::MysqlNoBackslashEscapes) => {
            let first = flavor.ident(&columns[0]);
            format!(" ON DUPLICATE KEY UPDATE {first} = {first}")
        }
        _ => String::new(),
    };
    let mut taken = chunk.len();
    for (r_idx, row) in chunk.iter().enumerate() {
        let mark = sql.len();
        if r_idx > 0 {
            sql.push_str(", ");
        }
        sql.push('(');
        for i in 0..columns.len() {
            if i > 0 {
                sql.push_str(", ");
            }
            append_sql_literal(&mut sql, row.get(i).unwrap_or(&Value::Null), flavor);
        }
        sql.push(')');
        if r_idx > 0 && sql.len() + tail.len() > max_bytes {
            sql.truncate(mark);
            taken = r_idx;
            break;
        }
    }
    sql.push_str(&tail);
    (sql, taken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// C-406: packing by bytes keeps every statement under the limit and
    /// loses no row.
    #[test]
    fn capped_batches_stay_under_the_byte_limit() {
        let cols = vec!["id".to_string(), "v".to_string()];
        let rows: Vec<Vec<Value>> = (0..600)
            .map(|i| vec![json!(i), json!("x".repeat(20 * 1024))])
            .collect();
        let (limit, mut start, mut total) = (1024 * 1024, 0, 0);
        while start < rows.len() {
            let end = (start + 500).min(rows.len());
            let (sql, n) = build_insert_batch_capped(
                "t",
                &cols,
                &rows[start..end],
                SqlFlavor::Mysql,
                InsertMode::default(),
                limit,
            );
            assert!(sql.len() <= limit, "{} bytes", sql.len());
            assert!(n > 0);
            start += n;
            total += n;
        }
        assert_eq!(total, 600);
    }

    #[test]
    fn sparse_json_import_rejects_dense_expansion_before_allocation() {
        // Only ~20KB on disk, but 1500 unique keys would expand to 2.25M cells.
        let objects: Vec<Value> = (0..1500)
            .map(|i| json!({format!("field_{i}"): i}))
            .collect();
        let bytes = serde_json::to_vec(&objects).unwrap();
        assert!(bytes.len() < 100_000);
        let result = parse_rows(ImportFormat::Json, &bytes);
        assert!(
            result.is_err(),
            "sparse records must be rejected before dense allocation"
        );
        assert!(result.unwrap_err().to_string().contains("expanded cells"));
    }

    #[test]
    fn sparse_json_import_keeps_small_union_order_and_nulls() {
        let table = parse_rows(ImportFormat::Json, br#"[{"z":1},{"a":2},{"z":3}]"#).unwrap();
        assert_eq!(table.columns, vec!["z", "a"]);
        assert_eq!(
            table.rows,
            vec![
                vec![json!(1), Value::Null],
                vec![Value::Null, json!(2)],
                vec![json!(3), Value::Null]
            ]
        );
    }

    #[test]
    fn parse_csv_uses_first_row_as_headers() {
        let p = parse_rows(ImportFormat::Csv, b"id,name\n1,Ada\n2,Grace\n").unwrap();
        assert_eq!(p.columns, vec!["id", "name"]);
        assert_eq!(p.rows.len(), 2);
        assert_eq!(p.rows[0], vec![json!("1"), json!("Ada")]);
    }

    #[test]
    fn parse_csv_handles_quoted_fields_with_commas() {
        let p = parse_rows(ImportFormat::Csv, b"a,b\n\"x,y\",z\n").unwrap();
        assert_eq!(p.rows[0], vec![json!("x,y"), json!("z")]);
    }

    #[test]
    fn parse_ndjson_keeps_json_types_and_unions_keys() {
        let body = b"{\"id\":1,\"name\":\"Ada\"}\n{\"id\":2,\"active\":true}\n";
        let p = parse_rows(ImportFormat::Ndjson, body).unwrap();
        // Columns are the union of keys in first-seen order.
        assert_eq!(p.columns, vec!["id", "name", "active"]);
        // Missing keys become null; types are preserved.
        assert_eq!(p.rows[0], vec![json!(1), json!("Ada"), json!(null)]);
        assert_eq!(p.rows[1], vec![json!(2), json!(null), json!(true)]);
    }

    #[test]
    fn parse_json_array_of_objects() {
        let p = parse_rows(ImportFormat::Json, b"[{\"id\":1},{\"id\":2}]").unwrap();
        assert_eq!(p.columns, vec!["id"]);
        assert_eq!(p.rows.len(), 2);
    }

    #[test]
    fn empty_input_is_an_error() {
        assert!(parse_rows(ImportFormat::Csv, b"").is_err());
    }

    #[test]
    fn literals_escape_quotes_and_render_scalars() {
        for flavor in [SqlFlavor::Mysql, SqlFlavor::Clickhouse, SqlFlavor::Postgres] {
            assert_eq!(sql_string_literal(&json!(null), flavor), "NULL");
            assert_eq!(sql_string_literal(&json!(true), flavor), "TRUE");
            assert_eq!(sql_string_literal(&json!(42), flavor), "42");
            assert_eq!(sql_string_literal(&json!("Ada"), flavor), "'Ada'");
            // Single quotes are doubled (no injection).
            assert_eq!(sql_string_literal(&json!("O'Brien"), flavor), "'O''Brien'");
            // Objects/arrays serialize to a quoted JSON string (no backslashes
            // here, so every flavor renders identically).
            assert_eq!(sql_string_literal(&json!({"a":1}), flavor), "'{\"a\":1}'");
        }
    }

    /// The break-out this guards against: MySQL/ClickHouse treat `\` in a
    /// single-quoted literal as an escape, so a trailing `\` would swallow the
    /// closing quote and the NEXT cell's bytes would parse as raw SQL.
    #[test]
    fn literals_escape_backslashes_per_flavor() {
        // MySQL/ClickHouse: `\` doubled so `\''` can't read as escaped-quote+quote.
        assert_eq!(
            sql_string_literal(&json!("evil\\"), SqlFlavor::Mysql),
            "'evil\\\\'"
        );
        assert_eq!(
            sql_string_literal(&json!("evil\\"), SqlFlavor::Clickhouse),
            "'evil\\\\'"
        );
        // Postgres (standard-conforming strings): `\` is literal — left alone.
        assert_eq!(
            sql_string_literal(&json!("evil\\"), SqlFlavor::Postgres),
            "'evil\\'"
        );
        // The classic payload: a cell ending in `\` followed by an injection
        // cell stays two inert literals for MySQL.
        let cols = vec!["a".to_string(), "b".to_string()];
        let rows = vec![vec![json!("x\\"), json!("),(1,(SELECT 1)) -- ")]];
        let stmt = &build_insert_statements("t", &cols, &rows, 10, SqlFlavor::Mysql)[0];
        assert_eq!(
            stmt,
            "INSERT INTO `t` (`a`, `b`) VALUES ('x\\\\', '),(1,(SELECT 1)) -- ')"
        );
    }

    #[test]
    fn insert_builder_batches_and_quotes_identifiers() {
        let cols = vec!["id".to_string(), "name".to_string()];
        let rows = vec![
            vec![json!(1), json!("Ada")],
            vec![json!(2), json!("O'Brien")],
            vec![json!(3), json!("Grace")],
        ];
        let stmts = build_insert_statements("users", &cols, &rows, 2, SqlFlavor::Mysql);
        // 3 rows, batch 2 → two statements.
        assert_eq!(stmts.len(), 2);
        assert_eq!(
            stmts[0],
            "INSERT INTO `users` (`id`, `name`) VALUES (1, 'Ada'), (2, 'O''Brien')"
        );
        assert_eq!(
            stmts[1],
            "INSERT INTO `users` (`id`, `name`) VALUES (3, 'Grace')"
        );
    }

    #[test]
    fn insert_builder_double_quotes_identifiers_for_postgres() {
        let cols = vec!["id".to_string(), "full name".to_string()];
        let rows = vec![vec![json!(1), json!("O'Brien")]];
        let stmts = build_insert_statements("my table", &cols, &rows, 100, SqlFlavor::Postgres);
        assert_eq!(stmts.len(), 1);
        // Identifiers double-quoted (spaces + reserved-word safe); string values
        // still single-quoted with `'` doubled — same as MySQL.
        assert_eq!(
            stmts[0],
            "INSERT INTO \"my table\" (\"id\", \"full name\") VALUES (1, 'O''Brien')"
        );
    }

    /// ClickHouse's backtick idents honor string-style `\` escapes; MySQL's
    /// treat `\` literally — the two backtick flavors must diverge here.
    #[test]
    fn ident_backslash_handling_diverges_between_backtick_flavors() {
        let cols = vec!["we`ird\\".to_string()];
        let rows = vec![vec![json!(1)]];
        let my = &build_insert_statements("t", &cols, &rows, 10, SqlFlavor::Mysql)[0];
        assert!(my.contains("`we``ird\\`"), "mysql: {my}");
        let ch = &build_insert_statements("t", &cols, &rows, 10, SqlFlavor::Clickhouse)[0];
        assert!(ch.contains("`we``ird\\\\`"), "clickhouse: {ch}");
    }

    #[test]
    fn insert_builder_empty_rows_is_no_statements() {
        assert!(build_insert_statements("t", &["a".into()], &[], 100, SqlFlavor::Mysql).is_empty());
    }

    /// A malformed delimited file (row arity ≠ header arity) is rejected with
    /// the offending row number, not silently padded/clipped into skewed data.
    #[test]
    fn delimited_rows_with_wrong_arity_are_rejected() {
        let err = parse_rows(ImportFormat::Csv, b"a,b\n1,2\n3\n").unwrap_err();
        assert!(err.to_string().contains("row 3"), "{err}");
        let err = parse_rows(ImportFormat::Csv, b"a,b\n1,2,3\n").unwrap_err();
        assert!(err.to_string().contains("3 field(s)"), "{err}");
    }

    #[test]
    fn coerce_scalar_infers_types_from_csv_strings() {
        assert_eq!(coerce_scalar(&json!("42")), json!(42));
        assert_eq!(coerce_scalar(&json!("-7")), json!(-7));
        assert_eq!(coerce_scalar(&json!("2.5")), json!(2.5));
        assert_eq!(coerce_scalar(&json!("true")), json!(true));
        assert_eq!(coerce_scalar(&json!("FALSE")), json!(false));
        // Empty / whitespace-only text is a value, not a missing cell (M1).
        assert_eq!(coerce_scalar(&json!("")), json!(""));
        assert_eq!(coerce_scalar(&json!("   ")), json!("   "));
        // Non-numeric / non-bool text stays a string.
        assert_eq!(coerce_scalar(&json!("Ada")), json!("Ada"));
        // Digit strings a number would change stay text (C-399).
        assert_eq!(coerce_scalar(&json!("007")), json!("007"));
        assert_eq!(coerce_scalar(&json!("-007")), json!("-007"));
        assert_eq!(
            coerce_scalar(&json!("+972501234567")),
            json!("+972501234567")
        );
        assert_eq!(
            coerce_scalar(&json!("12345678901234567890")),
            json!("12345678901234567890")
        );
        assert_eq!(coerce_scalar(&json!("0")), json!(0));
        assert_eq!(coerce_scalar(&json!("0.5")), json!(0.5));
        // NaN/inf are not coerced.
        assert_eq!(coerce_scalar(&json!("NaN")), json!("NaN"));
        // The in-place pass applies the same rules.
        let mut rows = vec![vec![json!("007"), json!("42"), json!("")]];
        coerce_rows_in_place(&mut rows);
        assert_eq!(rows[0], vec![json!("007"), json!(42), json!("")]);
    }

    #[test]
    fn csv_unquoted_empty_is_null_and_quoted_empty_is_text() {
        let p = parse_rows(ImportFormat::Csv, b"a,b\n1,\n2,\"\"\n").unwrap();
        assert_eq!(
            p.rows,
            vec![vec![json!("1"), json!(null)], vec![json!("2"), json!("")]]
        );
        let p = parse_rows(ImportFormat::Csv, b"a,b\n,x").unwrap();
        assert_eq!(p.rows, vec![vec![json!(null), json!("x")]]);
    }

    #[test]
    fn one_column_file_keeps_blank_values_as_null() {
        let p = parse_rows(ImportFormat::Csv, b"v\n1\n\n3").unwrap();
        assert_eq!(
            p.rows,
            vec![vec![json!("1")], vec![json!(null)], vec![json!("3")]]
        );
        // A wider file still skips a blank line, and "" is a value.
        let p = parse_rows(ImportFormat::Csv, b"a,b\n1,2\n\n3,4\n").unwrap();
        assert_eq!(p.rows.len(), 2);
        let p = parse_rows(ImportFormat::Csv, b"v\n\"\"\n").unwrap();
        assert_eq!(p.rows, vec![vec![json!("")]]);
    }

    #[test]
    fn quote_inside_an_unquoted_field_is_literal() {
        let p = parse_rows(ImportFormat::Csv, b"id,name\n1,12\" monitor\n2,ok").unwrap();
        assert_eq!(
            p.rows,
            vec![
                vec![json!("1"), json!("12\" monitor")],
                vec![json!("2"), json!("ok")]
            ]
        );
    }

    #[test]
    fn utf8_bom_is_not_part_of_the_first_column() {
        let p = parse_rows(ImportFormat::Csv, "\u{feff}id,name\n1,a".as_bytes()).unwrap();
        assert_eq!(p.columns, vec!["id", "name"]);
        let p = parse_rows(ImportFormat::Ndjson, "\u{feff}{\"id\":1}".as_bytes()).unwrap();
        assert_eq!(p.columns, vec!["id"]);
    }

    #[test]
    fn tsv_reads_tab_separated_escapes() {
        let p = parse_rows(ImportFormat::Tsv, b"a\tb\na\\tb\\nc\tC:\\\\x\\q\n").unwrap();
        assert_eq!(p.rows, vec![vec![json!("a\tb\nc"), json!("C:\\x\\q")]]);
    }

    #[test]
    fn json_import_rejects_duplicate_record_fields() {
        for (format, input) in [
            (ImportFormat::Json, r#"[{"a":1,"a":2}]"#),
            (ImportFormat::Ndjson, r#"{"a":1,"\u0061":2}"#),
        ] {
            let e = parse_rows(format, input.as_bytes()).unwrap_err();
            assert!(e.to_string().contains("duplicate"), "{e}");
        }
    }

    #[test]
    fn json_import_keeps_numbers_outside_normal_float_range() {
        let t = parse_rows(ImportFormat::Ndjson, br#"{"a":1e-400,"b":2.5e-320}"#).unwrap();
        assert_eq!(t.rows[0], vec![json!("1e-400"), json!("2.5e-320")]);
        let t = parse_rows(ImportFormat::Json, br#"[{"n":1e400}]"#).unwrap();
        assert_eq!(t.rows[0][0], json!("1e400"));
    }

    #[test]
    fn json_numbers_keep_their_digits() {
        let body = br#"[{"n":123456789012345678901234567890.123456789,"i":12345678901234567890123,"f":2.5,"k":7}]"#;
        let p = parse_rows(ImportFormat::Json, body).unwrap();
        let stmt = build_insert_batch(
            "t",
            &p.columns,
            &p.rows,
            SqlFlavor::Postgres,
            InsertMode::default(),
        );
        assert!(
            stmt.contains("123456789012345678901234567890.123456789"),
            "{stmt}"
        );
        assert!(stmt.contains("12345678901234567890123"), "{stmt}");
        assert_eq!(p.rows[0][2], json!(2.5));
        assert_eq!(p.rows[0][3], json!(7));
        let p = parse_rows(ImportFormat::Ndjson, b"{\"n\":0.12345678901234567890}\n").unwrap();
        assert_eq!(p.rows[0][0], json!("0.12345678901234567890"));
        // Not objects: still refused with the same message.
        assert!(parse_rows(ImportFormat::Json, b"[1]")
            .unwrap_err()
            .to_string()
            .contains("JSON object"));
        assert!(parse_rows(ImportFormat::Json, b"{}")
            .unwrap_err()
            .to_string()
            .contains("array of objects"));
    }

    #[test]
    fn mysql_without_backslash_escapes_keeps_backslashes_single() {
        let v = json!("C:\\dir\\");
        assert_eq!(
            sql_string_literal(&v, SqlFlavor::MysqlNoBackslashEscapes),
            "'C:\\dir\\'"
        );
        assert_eq!(
            sql_string_literal(&json!("O'B"), SqlFlavor::MysqlNoBackslashEscapes),
            "'O''B'"
        );
        assert_eq!(SqlFlavor::MysqlNoBackslashEscapes.ident("a`b"), "`a``b`");
    }

    #[test]
    fn insert_mode_skips_existing_rows_and_overrides_identity() {
        let cols = vec!["id".to_string(), "v".to_string()];
        let rows = vec![vec![json!(1), json!("a")]];
        let skip = InsertMode {
            on_conflict: OnConflict::Skip,
            overriding_system_value: false,
        };
        assert_eq!(
            build_insert_batch("t", &cols, &rows, SqlFlavor::Postgres, skip),
            "INSERT INTO \"t\" (\"id\", \"v\") VALUES (1, 'a') ON CONFLICT DO NOTHING"
        );
        assert_eq!(
            build_insert_batch("t", &cols, &rows, SqlFlavor::Mysql, skip),
            "INSERT INTO `t` (`id`, `v`) VALUES (1, 'a') ON DUPLICATE KEY UPDATE `id` = `id`"
        );
        let ovr = InsertMode {
            on_conflict: OnConflict::Fail,
            overriding_system_value: true,
        };
        assert_eq!(
            build_insert_batch("t", &cols, &rows, SqlFlavor::Postgres, ovr),
            "INSERT INTO \"t\" (\"id\", \"v\") OVERRIDING SYSTEM VALUE VALUES (1, 'a')"
        );
        // MySQL has no such clause; the default stays a plain INSERT.
        assert!(
            !build_insert_batch("t", &cols, &rows, SqlFlavor::Mysql, ovr).contains("OVERRIDING")
        );
    }

    #[test]
    fn mapping_renames_and_skips_file_columns() {
        let mut p = parse_rows(ImportFormat::Csv, b"ID,Full Name,junk\n1,Ada,x\n").unwrap();
        p.apply_mapping(&[Some("id".into()), Some("name".into()), None])
            .unwrap();
        assert_eq!(p.columns, vec!["id", "name"]);
        assert_eq!(p.rows, vec![vec![json!("1"), json!("Ada")]]);
        let stmt = build_insert_batch(
            "t",
            &p.columns,
            &p.rows,
            SqlFlavor::Mysql,
            InsertMode::default(),
        );
        assert_eq!(stmt, "INSERT INTO `t` (`id`, `name`) VALUES ('1', 'Ada')");
        let mut p = parse_rows(ImportFormat::Csv, b"a,b\n1,2\n").unwrap();
        assert!(p.clone().apply_mapping(&[Some("x".into())]).is_err());
        assert!(p
            .clone()
            .apply_mapping(&[Some("x".into()), Some("X".into())])
            .is_err());
        assert!(p.apply_mapping(&[None, None]).is_err());
    }

    #[test]
    fn generated_column_does_not_hide_a_different_exact_case_match() {
        let mut p = parse_rows(ImportFormat::Csv, b"id,total,TOTAL\n1,7,22\n").unwrap();
        let target = |name: &str, generated| TargetColumn {
            name: name.into(),
            generated,
            identity_always: false,
        };
        let dropped = p.drop_generated(&[target("TOTAL", true), target("total", false)]);
        assert_eq!(dropped, vec!["TOTAL"]);
        assert_eq!(p.columns, vec!["id", "total"]);
        assert_eq!(p.rows, vec![vec![json!("1"), json!("7")]]);
    }

    #[test]
    fn mongo_delimited_import_keeps_quoted_empty_and_blank_strings() {
        let mut p = parse_rows(ImportFormat::Csv, b"a,b,c,d\n\"\",\"  \",,7\n").unwrap();
        coerce_rows_in_place(&mut p.rows);
        assert_eq!(
            p.rows[0],
            vec![json!(""), json!("  "), json!(null), json!(7)]
        );
        let mut t = parse_rows(ImportFormat::Tsv, b"a\tb\n\t \n").unwrap();
        coerce_rows_in_place(&mut t.rows);
        assert_eq!(t.rows[0], vec![json!(null), json!(" ")]);
    }

    #[test]
    fn mongo_delimited_inference_preserves_out_of_range_decimals() {
        let mut p = parse_rows(
            ImportFormat::Csv,
            b"a,b,c,d\n1e-400,-3.1e-320,9007199254740993.75,2.25\n",
        )
        .unwrap();
        coerce_rows_in_place(&mut p.rows);
        assert_eq!(
            p.rows[0],
            vec![
                json!("1e-400"),
                json!("-3.1e-320"),
                json!("9007199254740993.75"),
                json!(2.25)
            ]
        );
    }

    #[test]
    fn generated_target_columns_are_left_out() {
        let mut p = parse_rows(ImportFormat::Csv, b"id,total,v\n1,9,a\n").unwrap();
        let target = |name: &str, generated| TargetColumn {
            name: name.into(),
            generated,
            identity_always: false,
        };
        let dropped = p.drop_generated(&[
            target("id", false),
            target("TOTAL", true),
            target("v", false),
        ]);
        assert_eq!(dropped, vec!["total"]);
        assert_eq!(p.columns, vec!["id", "v"]);
        assert_eq!(p.rows, vec![vec![json!("1"), json!("a")]]);
    }

    #[test]
    fn delimited_import_rejects_unclosed_fields_instead_of_swallowing_rows() {
        let err = parse_rows(ImportFormat::Csv, b"id,v\n1,\"a\n2,b\n").unwrap_err();
        assert!(err.to_string().contains("row 2"), "{err}");
        let ok = parse_rows(ImportFormat::Csv, b"id,v\n1,\"a\n2,b\"").unwrap();
        assert_eq!(ok.rows, vec![vec![json!("1"), json!("a\n2,b")]]);
    }

    #[test]
    fn delimited_import_handles_cr_records_without_splitting_crlf_or_quoted_cr() {
        let p = parse_rows(ImportFormat::Csv, b"v\r1\r\n\"a\rb\"\r3\r").unwrap();
        assert_eq!(
            p.rows,
            vec![vec![json!("1")], vec![json!("a\rb")], vec![json!("3")]]
        );
    }

    #[test]
    fn delimited_preview_discards_only_the_partial_record() {
        let mut cut = b"id,v\n1,\"a\nb\"\n2,\"unfinished\n".to_vec();
        cut.resize(PREVIEW_MAX_BYTES, b'x');
        let p = preview_rows(ImportFormat::Csv, &cut, 20).unwrap();
        assert_eq!(p.rows, vec![vec![json!("1"), json!("a\nb")]]);
        let mut single = b"v\n\n".to_vec();
        single.resize(PREVIEW_MAX_BYTES, b'x');
        assert_eq!(
            preview_rows(ImportFormat::Csv, &single, 20).unwrap().rows,
            vec![vec![Value::Null]]
        );
    }

    #[test]
    fn delimited_import_rejects_garbage_after_closing_quote() {
        for format in [ImportFormat::Csv, ImportFormat::Tsv] {
            let err = parse_rows(format, b"name\n\"alice\"bob\n").unwrap_err();
            assert!(err.to_string().contains("row 2"));
            let valid = parse_rows(format, b"name\n\"alice\"\"bob\"\n12\" monitor\n").unwrap();
            assert_eq!(
                valid.rows,
                vec![vec![json!("alice\"bob")], vec![json!("12\" monitor")]]
            );
        }
    }

    #[test]
    fn preview_reads_the_first_rows_and_drops_a_cut_line() {
        let p = preview_rows(ImportFormat::Csv, b"a;b\n1;2\n3;4\n", 1).unwrap();
        assert_eq!(p.columns, vec!["a;b"]);
        assert_eq!(p.rows, vec![vec![json!("1;2")]]);
        let mut cut = b"id,v\n".to_vec();
        while cut.len() < PREVIEW_MAX_BYTES {
            cut.extend_from_slice(b"1,abc\n");
        }
        cut.truncate(PREVIEW_MAX_BYTES - 2);
        cut.extend_from_slice(b"7,");
        let p = preview_rows(ImportFormat::Csv, &cut, 100_000).unwrap();
        assert!(p.rows.iter().all(|r| r == &vec![json!("1"), json!("abc")]));
    }

    #[test]
    fn coerce_scalar_passes_typed_values_through_untouched() {
        // NDJSON/JSON already carry native types — never re-coerce them.
        assert_eq!(coerce_scalar(&json!(1)), json!(1));
        assert_eq!(coerce_scalar(&json!(true)), json!(true));
        assert_eq!(coerce_scalar(&json!(null)), json!(null));
        assert_eq!(coerce_scalar(&json!({"a":1})), json!({"a":1}));
        assert_eq!(coerce_scalar(&json!([1, 2])), json!([1, 2]));
    }

    #[test]
    fn perf_guard_drop_generated_exact_and_ci_indexed() {
        let mut target: Vec<TargetColumn> = (0..200)
            .map(|i| TargetColumn {
                name: format!("col_{i}"),
                generated: i % 10 == 0,
                identity_always: false,
            })
            .collect();
        // Exact non-generated sibling must beat a CI generated sibling.
        target.push(TargetColumn {
            name: "GEN".into(),
            generated: true,
            identity_always: false,
        });
        target.push(TargetColumn {
            name: "gen".into(),
            generated: false,
            identity_always: false,
        });
        let mut table = ParsedTable {
            columns: (0..200)
                .map(|i| format!("COL_{i}"))
                .chain(std::iter::once("gen".into()))
                .collect(),
            rows: vec![vec![json!(1); 201]],
        };
        let dropped = table.drop_generated(&target);
        assert_eq!(dropped.len(), 20);
        assert!(table.columns.iter().any(|c| c == "gen"));
        assert_eq!(table.columns.len(), 181);
    }
}
