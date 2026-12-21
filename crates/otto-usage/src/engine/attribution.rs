//! Capture only the work and account columns that belong on usage rows.
//! Replaying the journal must never re-read mutable session metadata.
use super::{ch_string, since, ws_filter, UsageEngine};
use crate::{AttributionDimension, UsageEvent};
use otto_core::workref::WorkRef;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl UsageEvent {
    pub(crate) fn apply_identity(&mut self, meta: &Value) {
        let work = meta
            .get("work")
            .and_then(|v| serde_json::from_value::<WorkRef>(v.clone()).ok())
            .unwrap_or_default();
        let text = |key: &str| {
            meta.get(key)
                .and_then(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .map(String::from)
        };
        self.repo_id = work.repo_id.unwrap_or_default();
        self.branch = work.branch.unwrap_or_default();
        self.pr_number = work.pr_number.map(|n| n.to_string()).unwrap_or_default();
        self.story_id = work
            .story_id
            .or_else(|| text("story_id"))
            .unwrap_or_default();
        self.swarm_task_id = work.swarm_task_id.unwrap_or_default();
        self.workflow_id = work
            .workflow_id
            .or_else(|| text("workflow_id"))
            .unwrap_or_default();
        self.review_id = work
            .review_id
            .or_else(|| text("review_id"))
            .unwrap_or_default();
        self.channel = work.channel.unwrap_or_default();
        if let Some(origin) = work.origin.or_else(|| text("source")) {
            self.origin = origin;
        }
        // A child CLI can run under a different login than its parent.
        if self.account_id.is_empty()
            && meta
                .get("provider")
                .and_then(Value::as_str)
                .is_none_or(|p| p == self.provider)
        {
            self.account_id = text("account_id").unwrap_or_default();
        }
        if self.billing_mode.is_empty() && self.account_id == text("account_id").unwrap_or_default()
        {
            if let Some(mode) =
                text("billing_mode").filter(|v| matches!(v.as_str(), "api" | "subscription"))
            {
                self.billing_mode = mode;
            }
        }
    }

    pub(crate) fn stamp_price(&mut self, reported: Option<f64>, estimated: bool) {
        let basis = crate::pricing::price_basis(&self.model, reported, estimated);
        self.price_basis = basis.to_owned();
        if matches!(basis, "estimated" | "fallback") {
            self.priced_as_of = crate::PRICED_AS_OF.to_string();
        }
    }

    /// Query only active batch IDs, in bounded chunks. Avoid loading unrelated
    /// metadata (prompts, credentials, etc.) or issuing a query per event.
    pub(crate) async fn attach_work(
        pool: &otto_state::DbPool,
        events: &mut [Self],
    ) -> sqlx::Result<()> {
        let ids = events
            .iter()
            .filter(|e| e.workspace_id != crate::EXTERNAL_WORKSPACE)
            .map(|e| e.session_id.as_str())
            .collect::<HashSet<_>>();
        let ids = ids.into_iter().collect::<Vec<_>>();
        let mut lookup = HashMap::new();
        for chunk in ids.chunks(400) {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new("WITH requested(id) AS (");
            q.push_values(chunk, |mut b, id| {
                b.push_bind(*id);
            });
            q.push("), owners AS (
                SELECT id, workspace_id, provider, meta AS metadata FROM agent_runtime_sessions WHERE id IN requested
                UNION ALL
                SELECT id, workspace_id, provider, meta_json FROM sessions WHERE id IN requested
            ) SELECT id, workspace_id, json_object(
                'provider', provider, 'work', json_extract(metadata, '$.work'),
                'account_id', json_extract(metadata, '$.account_id'),
                'billing_mode', json_extract(metadata, '$.billing_mode'),
                'story_id', json_extract(metadata, '$.story_id'),
                'review_id', json_extract(metadata, '$.review_id'),
                'workflow_id', json_extract(metadata, '$.workflow_id'),
                'source', json_extract(metadata, '$.source')
            ) FROM owners WHERE json_valid(metadata)");
            for (id, ws, raw) in q
                .build_query_as::<(String, String, String)>()
                .fetch_all(pool)
                .await?
            {
                if let Ok(meta) = serde_json::from_str::<Value>(&raw) {
                    lookup.insert((id, ws), meta);
                }
            }
        }
        for e in events {
            if e.price_basis.is_empty() {
                e.stamp_price(None, true);
            }

            if let Some(meta) = lookup.get(&(e.session_id.clone(), e.workspace_id.clone())) {
                e.apply_identity(meta);
            }
        }
        Ok(())
    }
}

impl UsageEngine {
    /// The raw records behind one group, including the empty (unassigned) key.
    /// Durable FINAL uses the same identity and date filters as usage_accounted.
    pub async fn attribution_events(
        &self,
        dim: &AttributionDimension,
        days: u32,
        otto_only: bool,
        key: &str,
        offset: u32,
    ) -> otto_core::Result<Vec<Value>> {
        let filter = format!(
            "event_date >= today() - {} {} AND {} = '{}'",
            since(days),
            ws_filter(otto_only),
            dim.column(),
            ch_string(key)
        );
        let cols = "toString(ts) AS recorded, workspace_id, session_id, provider, account_id, model, kind, cost_usd, price_basis, priced_as_of, input_tokens + output_tokens + cache_read_tokens + cache_write_tokens AS tokens";
        let Some(ch) = self.dashboard_read().await? else {
            return Ok(Vec::new());
        };
        ch.query_typed(&format!("SELECT * FROM (
            SELECT {cols}, '' AS record_id FROM usage_events WHERE {filter}
            UNION ALL
            SELECT {cols}, event_id AS record_id FROM usage_events_durable FINAL WHERE {filter}
        ) ORDER BY recorded DESC, session_id, record_id, workspace_id, provider, account_id, model, kind, price_basis, priced_as_of, tokens, cost_usd LIMIT 101 OFFSET {offset}")).await
    }
}

impl UsageEngine {
    pub(crate) fn note_transcript_scan(
        &self,
        full: bool,
        ok: bool,
        held: usize,
        awaiting_owner: usize,
    ) {
        let mut progress = self.scan_progress.lock().unwrap_or_else(|e| e.into_inner());
        progress.held = held;
        progress.awaiting_owner = awaiting_owner;
        progress.failed = !ok;
        if ok {
            progress.last_pass = Some(super::unix_now());
            if full {
                progress.last_full = progress.last_pass;
            }
        }
    }

    pub(super) fn scan_snapshot(&self) -> Option<crate::types::ScanProgress> {
        self.tailer_status()?;
        let mut progress = self
            .scan_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        progress.pending_seconds = self
            .ingestion_pending_since
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|start| start.elapsed().as_secs());
        Some(progress)
    }
}

impl UsageEngine {
    /// Never charge a named login the complete total of a session across
    /// profile changes. Rows without an account remain in the unknown group.
    pub async fn closed_session_tokens(
        &self,
        days: u32,
        otto_only: bool,
        ids: &[String],
    ) -> otto_core::Result<HashMap<(String, String, String, String), u64>> {
        #[derive(serde::Deserialize)]
        struct Counts {
            session_id: String,
            workspace_id: String,
            provider: String,
            account_id: String,
            tokens: u64,
        }
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let Some(ch) = self.dashboard_read().await? else {
            return Err(otto_core::Error::Upstream(
                "Usage recording is disabled".into(),
            ));
        };
        let scope = super::UsageScope::Sessions(ids);
        let _guard = self.ensure_rollup_fresh(&ch).await?;
        let sql = format!(
            "SELECT session_id, workspace_id, provider, account_id,
               sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS tokens
             FROM usage_rollup_daily
             WHERE event_date >= today() - {} {} {}
             GROUP BY session_id, workspace_id, provider, account_id",
            since(days),
            ws_filter(otto_only),
            scope.filter()
        );
        Ok(ch
            .query_scoped::<Counts>(&sql, scope.external_ids())
            .await?
            .into_iter()
            .map(|c| {
                (
                    (c.session_id, c.workspace_id, c.provider, c.account_id),
                    c.tokens,
                )
            })
            .collect())
    }
}

#[cfg(test)]
mod scan_tests {
    use crate::{TailerState, TailerStatus, UsageConfig, UsageEngine};
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn scan_progress_tracks_only_successful_passes_and_elapsed_journal_time() {
        let dir = tempfile::tempdir().unwrap();
        let engine = UsageEngine::start(
            UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().to_owned(),
        )
        .await;
        assert!(engine.scan_snapshot().is_none());
        engine.set_tailer_status(TailerStatus {
            state: TailerState::Running,
            cause: None,
        });
        let empty = engine.scan_snapshot().unwrap();
        assert_eq!(
            (empty.last_pass, empty.last_full, empty.pending_seconds),
            (None, None, None)
        );
        let before = super::super::unix_now();
        engine.note_transcript_scan(false, true, 4, 2);
        let partial = engine.scan_snapshot().unwrap();
        assert!(partial.last_pass.unwrap() >= before);
        assert_eq!(partial.last_full, None);
        assert_eq!((partial.held, partial.awaiting_owner), (4, 2));
        engine.note_transcript_scan(true, true, 0, 1);
        let full = engine.scan_snapshot().unwrap();
        assert_eq!(full.last_pass, full.last_full);
        assert!(full.last_full.unwrap() >= before);
        assert!(!full.failed);
        *engine.ingestion_pending_since.lock().unwrap() =
            Some(Instant::now() - Duration::from_secs(17));
        engine.note_transcript_scan(true, false, 1, 3);
        let failed = engine.status().await.scan.unwrap();
        assert!(failed.failed);
        assert_eq!(
            (failed.last_pass, failed.last_full),
            (full.last_pass, full.last_full)
        );
        assert_eq!((failed.held, failed.awaiting_owner), (1, 3));
        assert!(failed.pending_seconds.unwrap() >= 17);
        engine.ingestion_pending_since.lock().unwrap().take();
        engine.note_transcript_scan(false, true, 0, 0);
        let recovered = engine.scan_snapshot().unwrap();
        assert!(!recovered.failed);
        assert_eq!(recovered.last_full, full.last_full);
        assert_eq!(recovered.pending_seconds, None);
        engine.shutdown().await;
    }
}
