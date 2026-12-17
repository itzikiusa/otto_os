//! Bounded TTL store for detached query outcomes whose HTTP caller disconnected
//! before completion.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::Id;

use crate::types::QueryResult;

/// How long a finished-but-unclaimed query outcome is parked for re-attach.
pub(super) const FINISHED_TTL: Duration = Duration::from_secs(10 * 60);
/// Cap on parked outcomes; the oldest is evicted first when full.
pub(super) const FINISHED_MAX: usize = 50;
/// Cap on the parked outcomes' estimated size together. One result may reach
/// `RESULT_BYTE_BUDGET` (32 MB), so the count cap alone allowed 50 × 32 MB =
/// 1.6 GB resident (r3-05-04); the oldest are evicted past this budget.
pub(super) const FINISHED_MAX_BYTES: usize = 32 * 1024 * 1024;
/// How often the janitor expires parked outcomes nobody came back for.
const FINISHED_SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Estimated resident size of a query result (JSON-size estimate of every cell,
/// across `more_results` too).
pub(super) fn result_bytes(r: &QueryResult) -> usize {
    let rows = r.rows.iter().fold(0usize, |acc, row| {
        let row_bytes = row.iter().fold(16usize, |r_acc, cell| {
            r_acc.saturating_add(crate::types::approx_json_len(cell))
        });
        acc.saturating_add(row_bytes)
    });
    let more = r
        .more_results
        .iter()
        .fold(0usize, |acc, m| acc.saturating_add(result_bytes(m)));
    256usize
        .saturating_add(r.columns.len().saturating_mul(64))
        .saturating_add(rows)
        .saturating_add(more)
}

/// Estimated resident size of a parked outcome.
pub(super) fn outcome_bytes(outcome: &std::result::Result<Arc<QueryResult>, String>) -> usize {
    match outcome {
        Ok(r) => result_bytes(r),
        Err(e) => 64 + e.len(),
    }
}

/// Outcome of a detached query whose HTTP waiter was gone when it finished
/// (the user navigated away and the browser dropped the request). Parked so the
/// client can re-attach by `query_id` and still see the result.
pub(super) struct FinishedQuery {
    pub(super) conn_id: Id,
    pub(super) outcome: std::result::Result<Arc<QueryResult>, String>,
    pub(super) at: Instant,
    pub(super) bytes: usize,
}

/// Bounded TTL store for [`FinishedQuery`]: expired entries are pruned on every
/// touch, and the oldest entry is evicted beyond [`FINISHED_MAX`]. Row counts
/// are already capped per query (`max_rows`), so worst-case memory is bounded
/// by `FINISHED_MAX × one result page`. Pure map logic so it's unit-testable.
#[derive(Default)]
pub(super) struct FinishedStore {
    pub(super) map: HashMap<String, FinishedQuery>,
    /// Sum of the parked outcomes' `bytes`.
    pub(super) total: usize,
    /// The periodic sweep was started (see `ensure_finished_janitor`).
    pub(super) janitor: bool,
}

impl FinishedStore {
    pub(super) fn park(
        &mut self,
        query_id: String,
        conn_id: Id,
        outcome: std::result::Result<Arc<QueryResult>, String>,
        now: Instant,
    ) {
        self.prune(now);
        let bytes = outcome_bytes(&outcome);
        if let Some(old) = self.map.remove(&query_id) {
            self.total = self.total.saturating_sub(old.bytes);
        }
        while !self.map.is_empty()
            && (self.map.len() >= FINISHED_MAX || self.total + bytes > FINISHED_MAX_BYTES)
        {
            let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(f) = self.map.remove(&oldest) {
                self.total = self.total.saturating_sub(f.bytes);
            }
        }
        self.total = self.total.saturating_add(bytes);
        self.map.insert(
            query_id,
            FinishedQuery {
                conn_id,
                outcome,
                at: now,
                bytes,
            },
        );
    }

    pub(super) fn prune(&mut self, now: Instant) {
        let mut freed = 0usize;
        self.map.retain(|_, f| {
            let keep = now.duration_since(f.at) < FINISHED_TTL;
            if !keep {
                freed = freed.saturating_add(f.bytes);
            }
            keep
        });
        self.total = self.total.saturating_sub(freed);
        if self.map.is_empty() {
            self.map.shrink_to_fit();
        }
    }

    /// The parked outcome for `(query_id, conn_id)`, if present and unexpired.
    pub(super) fn get(
        &mut self,
        query_id: &str,
        conn_id: &Id,
        now: Instant,
    ) -> Option<&FinishedQuery> {
        self.prune(now);
        self.map.get(query_id).filter(|f| &f.conn_id == conn_id)
    }
}

/// Start (once per store) the sweep that expires parked outcomes every minute.
pub(super) fn ensure_finished_janitor(store: &Arc<std::sync::Mutex<FinishedStore>>) {
    {
        let Ok(mut s) = store.lock() else { return };
        if s.janitor {
            return;
        }
        s.janitor = true;
    }
    let weak = Arc::downgrade(store);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(FINISHED_SWEEP_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tick.tick().await;
            let Some(store) = weak.upgrade() else { break };
            let mut s = store.lock().unwrap_or_else(|p| p.into_inner());
            s.prune(Instant::now());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Column;

    #[test]
    fn result_bytes_counts_columns_rows_and_nested_results() {
        let mut r = QueryResult::empty();
        r.columns.push(Column {
            name: "a".into(),
            type_hint: Some("text".into()),
            binary: false,
        });
        r.rows.push(vec![serde_json::json!("hello")]);
        assert_eq!(result_bytes(&r), 256 + 64 + 16 + 7);
    }
}
