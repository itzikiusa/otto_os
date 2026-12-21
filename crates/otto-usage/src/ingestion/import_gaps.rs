//! A Codex cumulative total can include turns missing from the imported
//! rollout. Keep only their token intervals, never prompts or filesystem paths.
//! These intervals explain tokens already counted by CodexCounterStore. They
//! never create events, even if another profile later fills part of a gap.
use super::{decode, IngestionJournal};
use crate::{UsageEngine, UsageEvent, EXTERNAL_WORKSPACE};
use serde::{Deserialize, Serialize};

const CAP: usize = 256;

#[derive(Clone, Deserialize, Serialize)]
struct Range {
    raw: String,
    session_id: String,
    workspace_id: String,
    provider: String,
    account_id: String,
    observed: String,
    // Cumulative offsets, half open [start, end).
    start: u64,
    end: u64,
    #[serde(skip)]
    pending_index: Option<usize>,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct ImportGaps {
    ranges: Vec<Range>,
    truncated: bool,
    #[serde(skip)]
    pub dirty: bool,
}

impl ImportGaps {
    /// A known last turn covers [total - last, total). On a newly emitted
    /// delta, [total - delta, total - last) lacks individual turn evidence.
    /// On a duplicate/older snapshot, only subtract corroborated coverage.
    pub fn observe(
        &mut self,
        raw: &str,
        total: u64,
        last: u64,
        emitted: Option<(usize, &UsageEvent)>,
    ) {
        let Some(boundary) = total.checked_sub(last) else {
            return;
        };
        if last > 0
            && self
                .ranges
                .iter()
                .any(|r| r.raw == raw && r.start < total && r.end > boundary)
        {
            let mut next = Vec::with_capacity(self.ranges.len() + 1);
            for r in self.ranges.drain(..) {
                if r.raw != raw || r.end <= boundary || r.start >= total {
                    next.push(r);
                    continue;
                }
                if r.start < boundary {
                    next.push(Range {
                        end: boundary,
                        ..r.clone()
                    });
                }
                if total < r.end {
                    next.push(Range { start: total, ..r });
                }
            }
            self.ranges = next;
            self.dirty = true;
        }
        if let Some((index, event)) = emitted {
            let delta = event
                .input_tokens
                .saturating_add(event.cache_read_tokens)
                .saturating_add(event.output_tokens);
            if delta > last && delta <= total {
                let observed = event
                    .ts
                    .clone()
                    .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
                self.ranges.push(Range {
                    raw: raw.to_owned(),
                    session_id: event.session_id.clone(),
                    workspace_id: event.workspace_id.clone(),
                    account_id: event.account_id.clone(),
                    provider: event.provider.clone(),
                    observed,
                    start: total - delta,
                    end: boundary,
                    pending_index: Some(index),
                });
                self.dirty = true;
            }
        }
        if self.ranges.len() > CAP {
            self.ranges.drain(..self.ranges.len() - CAP);
            self.truncated = true;
        }
    }

    pub fn attach(&mut self, events: &[UsageEvent]) {
        for r in &mut self.ranges {
            if let Some(e) = r.pending_index.take().and_then(|i| events.get(i)) {
                r.account_id.clone_from(&e.account_id);
            }
        }
    }

    pub fn relink(&mut self, raw: &str, owner: &UsageEvent) {
        for r in &mut self.ranges {
            if r.workspace_id == EXTERNAL_WORKSPACE
                && r.session_id == raw
                && r.provider == owner.provider
                && (r.account_id.is_empty() || r.account_id == owner.account_id)
            {
                // Keep raw for later cumulative backfill, but expose the same
                // session as an event attributed on the initial scan.
                r.session_id.clone_from(&owner.session_id);
                r.workspace_id.clone_from(&owner.workspace_id);
                r.account_id.clone_from(&owner.account_id);
                self.dirty = true;
            }
        }
    }
}

impl IngestionJournal {
    // Read two bounded checkpoint leaves, never the full cursor/seen ledger.
    async fn import_gaps(&self) -> sqlx::Result<ImportGaps> {
        let parts = self.parts.lock().await;
        let ranges = parts
            .get(r#"["import_gaps","ranges"]"#)
            .map(|s| decode(s))
            .transpose()?
            .unwrap_or_default();
        let truncated = parts
            .get(r#"["import_gaps","truncated"]"#)
            .map(|s| decode(s))
            .transpose()?
            .unwrap_or_default();
        Ok(ImportGaps {
            ranges,
            truncated,
            dirty: false,
        })
    }
}

impl UsageEngine {
    pub async fn import_gaps(
        &self,
        start: chrono::NaiveDate,
        otto_only: bool,
    ) -> otto_core::Result<serde_json::Value> {
        let gaps = self.ingestion().await?.import_gaps().await.map_err(|e| {
            tracing::warn!(%e, "usage import history unavailable");
            otto_core::Error::Internal("Could not check imported usage".into())
        })?;
        let ranges = gaps
            .ranges
            .into_iter()
            .filter(|r| {
                (!otto_only || r.workspace_id != EXTERNAL_WORKSPACE)
                    && chrono::DateTime::parse_from_rfc3339(&r.observed)
                        .is_ok_and(|dt| dt.with_timezone(&chrono::Local).date_naive() >= start)
            })
            .rev()
            .map(|r| {
                serde_json::json!({
                    "session_id":r.session_id,"provider":r.provider,"account_id":r.account_id,
                    "observed":r.observed,"start":r.start,"end":r.end,
                })
            })
            .collect::<Vec<_>>();
        Ok(serde_json::json!({"ranges":ranges,"truncated":gaps.truncated}))
    }
}
