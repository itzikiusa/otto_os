//! The per-run request log:
//! `<data_dir>/otto-runs/thread-flow-evidence/<run_id>/security/requests.jsonl`,
//! one redacted line per request. Findings cite its `request_id`s; it is part of
//! the run's evidence, which Thread Flows remove with the run.

use std::path::{Path, PathBuf};

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

/// The excerpt of a response body kept in the log.
pub const EXCERPT_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestRecord {
    pub request_id: String,
    pub at: String,
    /// The session (thread) that asked, or the daemon job.
    pub caller: String,
    pub target: String,
    /// Shown as `[profile:<name>]` wherever the credential went.
    pub profile: Option<String>,
    pub method: String,
    pub path: String,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub request_bytes: usize,
    pub response_bytes: usize,
    pub elapsed_ms: u64,
    pub note: String,
    /// Redacted response excerpt (≤ [`EXCERPT_BYTES`]).
    pub excerpt: String,
}

/// A run id names a folder: letters, digits, `-` and `_` only.
pub fn check_run_id(run_id: &str) -> Result<()> {
    if run_id.is_empty()
        || run_id.len() > 64
        || !run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Error::Invalid("invalid run id".into()));
    }
    Ok(())
}

pub fn path(data_dir: &Path, run_id: &str) -> Result<PathBuf> {
    check_run_id(run_id)?;
    Ok(data_dir
        .join("otto-runs")
        .join("thread-flow-evidence")
        .join(run_id)
        .join("security")
        .join("requests.jsonl"))
}

/// Appends one line. The caller serializes appends (one writer per client).
pub async fn append(data_dir: &Path, run_id: &str, record: &RequestRecord) -> Result<()> {
    let file = path(data_dir, run_id)?;
    let io = |e: std::io::Error| Error::Internal(format!("security request log: {e}"));
    if let Some(dir) = file.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(io)?;
    }
    let mut line = serde_json::to_string(record).map_err(|e| Error::Internal(e.to_string()))?;
    line.push('\n');
    let mut out = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .await
        .map_err(io)?;
    out.write_all(line.as_bytes()).await.map_err(io)?;
    out.flush().await.map_err(io)
}

/// One record by id (the Review tab's evidence link).
pub async fn find(
    data_dir: &Path,
    run_id: &str,
    request_id: &str,
) -> Result<Option<RequestRecord>> {
    let text = match tokio::fs::read_to_string(path(data_dir, run_id)?).await {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Internal(format!("security request log: {e}"))),
    };
    Ok(text
        .lines()
        .filter(|l| l.contains(request_id))
        .filter_map(|l| serde_json::from_str::<RequestRecord>(l).ok())
        .find(|r| r.request_id == request_id))
}

/// `text` cut to at most `max` bytes on a char boundary; `true` when cut.
pub(crate) fn cut(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}
