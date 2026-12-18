//! Bounded reads for long, settled, unlinked conversations. Exceptional
//! timelines use the runtime's complete projection, which knows how to pin
//! open turns, close a subagent family and distribute turnless dividers.
use super::*;

macro_rules! page_key {
    () => {
        "CASE WHEN json_valid(payload_json) THEN CASE
            WHEN kind = 'turn'
             AND json_extract(payload_json,'$.status') IN ('completed','interrupted','failed','cancelled')
             AND json_extract(payload_json,'$.id') = entity_id
            THEN json_extract(payload_json,'$.ordinal')
            WHEN kind = 'turn_item'
             AND json_extract(payload_json,'$.status') IN ('completed','interrupted','failed','cancelled')
             AND json_extract(payload_json,'$.parent_item_id') IS NULL
             AND coalesce(json_extract(payload_json,'$.streaming'),0) = 0
            THEN json_extract(payload_json,'$.turn_id')
        END END"
    };
}

impl AgentRuntimeRepo {
    /// The common small-thread case uses the existing live cache.
    pub async fn long_history(&self, id: &Id) -> Result<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM agent_runtime_entities WHERE session_id=? AND kind='turn' LIMIT 1 OFFSET 200)")
            .bind(id).fetch_one(self.pool.reader()).await.map_err(dberr("check history length"))
    }

    /// The requested turn window and count before it. Callers hold the
    /// runtime's per-session hydration lock, so no live writer can race us.
    pub async fn history_window(
        &self,
        id: &Id,
        before: Option<u32>,
        cap: usize,
    ) -> Result<Option<(Vec<RawRuntimeEntityRow>, u32)>> {
        // Match the partial index predicate exactly, including the IN list.
        let extended: bool = sqlx::query_scalar(concat!(
            "SELECT EXISTS(SELECT 1 FROM agent_runtime_entities INDEXED BY idx_agent_runtime_history_page
             WHERE session_id=? AND kind IN ('turn','turn_item') AND ",page_key!()," IS NULL)"
        )).bind(id).fetch_one(self.pool.reader()).await.map_err(dberr("check history shape"))?;
        if extended {
            return Ok(None);
        }
        let cursor = before.map_or(i64::MAX, i64::from);
        let turns = sqlx::query(concat!(
            "SELECT kind,entity_id,sequence,payload_json,",
            page_key!(),
            " AS ord
             FROM agent_runtime_entities INDEXED BY idx_agent_runtime_history_page
             WHERE session_id=? AND kind IN ('turn','turn_item') AND kind='turn' AND ",
            page_key!(),
            " < ? ORDER BY ord DESC LIMIT ?"
        ))
        .bind(id)
        .bind(cursor)
        .bind(cap as i64)
        .fetch_all(self.pool.reader())
        .await
        .map_err(dberr("read history turns"))?;
        let Some(first) = turns.last() else {
            // A cursor before the first turn has an empty page. A session
            // with no turns can still carry provider state or a draft queue.
            return Ok(before.map(|_| (vec![], 0)));
        };
        let Ok(oldest) = first.try_get::<i64, _>("ord") else {
            return Ok(None);
        };
        let preceding: i64 = sqlx::query_scalar(concat!(
            "SELECT count(*) FROM agent_runtime_entities INDEXED BY idx_agent_runtime_history_page
             WHERE session_id=? AND kind IN ('turn','turn_item') AND kind='turn' AND ",
            page_key!(),
            " < ?"
        ))
        .bind(id)
        .bind(oldest)
        .fetch_one(self.pool.reader())
        .await
        .map_err(dberr("count earlier turns"))?;
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT kind,entity_id,sequence,payload_json FROM agent_runtime_entities INDEXED BY idx_agent_runtime_history_page WHERE session_id="
        );
        qb.push_bind(id).push(concat!(
            " AND kind IN ('turn','turn_item') AND kind='turn_item' AND ",
            page_key!(),
            " IN ("
        ));
        let mut ids = qb.separated(",");
        for row in &turns {
            ids.push_bind(row.get::<String, _>("entity_id"));
        }
        qb.push(")");
        // Metadata is indexed separately by kind. Keep all plans/requests
        // until the runtime has applied the line cap to this candidate window.
        qb.push(" UNION ALL SELECT kind,entity_id,sequence,payload_json FROM agent_runtime_entities WHERE session_id=")
            .push_bind(id).push(" AND kind IN ('provider_session','provider_thread','runtime_request','plan','queue','commands','mcp_servers')");
        let others = qb
            .build()
            .fetch_all(self.pool.reader())
            .await
            .map_err(dberr("read history items"))?;
        if before.is_none()
            && others.iter().any(|r| {
                r.get::<&str, _>("kind") == "runtime_request"
                    && serde_json::from_str::<otto_core::agent_runtime::RuntimeRequest>(
                        r.get("payload_json"),
                    )
                    .is_ok_and(|q| {
                        q.status == otto_core::agent_runtime::RuntimeRequestStatus::Pending
                    })
            })
        {
            return Ok(None);
        }
        let rows = turns
            .into_iter()
            .chain(others)
            .map(|r| RawRuntimeEntityRow {
                kind: r.get("kind"),
                entity_id: r.get("entity_id"),
                sequence: u(r.get("sequence")),
                payload_json: r.get("payload_json"),
            })
            .collect();
        Ok(Some((rows, preceding as u32)))
    }
}

impl AgentRuntimeRepo {
    /// Mark a long, unloaded thread seen without rebuilding its entire timeline.
    /// Commit the same provider-session projection and sequence a missed WS
    /// event will replay. A read mark must not reorder the inbox.
    pub async fn patch_cold_thread(
        &self,
        id: &Id,
        patch: &serde_json::Value,
    ) -> Result<(RuntimeSession, otto_core::agent_runtime::ProviderSession)> {
        use otto_core::agent_runtime::{thread_meta_of, ProviderSession, ProviderSessionStatus};
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin cold thread update"))?;
        let row = sqlx::query(concat!(
            "UPDATE agent_runtime_sessions SET meta=json_patch(coalesce(meta,'{}'),?), \
             last_seq=max(last_seq,seq_reserved)+1, seq_reserved=max(last_seq,seq_reserved)+1 \
             WHERE id=? RETURNING ",
            session_cols!()
        ))
        .bind(patch.to_string())
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("update cold thread"))?;
        let session = row_to_session(&row)?.session;
        let prev:Option<String>=sqlx::query_scalar("SELECT payload_json FROM agent_runtime_entities WHERE session_id=? AND kind='provider_session' AND entity_id='session'")
            .bind(id).fetch_optional(&mut *tx).await.map_err(dberr("read cold provider session"))?;
        let prev = prev
            .as_deref()
            .and_then(|p| serde_json::from_str::<ProviderSession>(p).ok());
        let provider = ProviderSession {
            status: ProviderSessionStatus::Stopped,
            effort: session.effort.clone(),
            cwd: session.cwd.clone(),
            model: prev
                .as_ref()
                .and_then(|v| v.model.clone())
                .or_else(|| session.model.clone()),
            updated_at: Utc::now(),
            last_error: prev.as_ref().and_then(|v| v.last_error.clone()),
            background_tasks: vec![],
            capabilities: prev
                .and_then(|v| v.capabilities)
                .or_else(|| Some(session.capabilities.clone())),
            title: Some(session.title.clone()),
            provider: Some(session.provider),
            provider_slug: Some(session.provider_slug().to_owned()),
            account_id: session.account_id().map(str::to_owned),
            thread: thread_meta_of(session.meta.as_ref()),
        };
        let json = serde_json::to_string(&provider).map_err(|e| Error::Internal(e.to_string()))?;
        sqlx::query("INSERT INTO agent_runtime_entities(session_id,kind,entity_id,sequence,payload_json) VALUES (?,'provider_session','session',?,?) \
             ON CONFLICT(session_id,kind,entity_id) DO UPDATE SET sequence=excluded.sequence,payload_json=excluded.payload_json")
            .bind(id).bind(i(session.last_sequence)).bind(json).execute(&mut *tx).await.map_err(dberr("write cold provider session"))?;
        tx.commit()
            .await
            .map_err(dberr("commit cold thread update"))?;
        Ok((session, provider))
    }
}

/// Lightweight search results. An open rechecks permission and fetches the
/// exact current session instead of adopting a possibly stale result.
#[derive(serde::Serialize)]
pub struct ThreadMatch {
    pub id: Id,
    pub title: String,
    pub cwd: String,
    pub provider: String,
    pub last_active_at: String,
}

impl AgentRuntimeRepo {
    /// Search outside the inbox's 500-row cache, including closed sessions.
    /// Both membership and ownership apply before the page boundary.
    pub async fn browse_threads(
        &self,
        scope: Option<(&Id, &[Id])>,
        search: &str,
        before: Option<(&str, &str)>,
    ) -> Result<Vec<ThreadMatch>> {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(concat!(
            "SELECT id,title,cwd,provider,last_active_at FROM agent_runtime_sessions WHERE 1=1 ",
            not_engine!()
        ));
        if let Some((owner, allowed)) = scope {
            if allowed.is_empty() {
                return Ok(vec![]);
            }
            qb.push(" AND created_by=")
                .push_bind(owner)
                .push(" AND workspace_id IN (");
            let mut ids = qb.separated(",");
            for ws in allowed {
                ids.push_bind(ws);
            }
            qb.push(")");
        }
        if let Some((at, id)) = before {
            qb.push(" AND (last_active_at,id)<(")
                .push_bind(at)
                .push(",")
                .push_bind(id)
                .push(")");
        }
        if !search.is_empty() {
            qb.push(" AND (instr(lower(title),lower(")
                .push_bind(search)
                .push("))>0 OR instr(lower(cwd),lower(")
                .push_bind(search)
                .push("))>0 OR instr(lower(provider),lower(")
                .push_bind(search)
                .push("))>0)");
        }
        qb.push(" ORDER BY last_active_at DESC,id DESC LIMIT 51");
        let rows = qb
            .build()
            .fetch_all(self.pool.reader())
            .await
            .map_err(dberr("search threads"))?;
        Ok(rows
            .into_iter()
            .map(|row| ThreadMatch {
                id: row.get("id"),
                title: row.get("title"),
                cwd: row.get("cwd"),
                provider: row.get("provider"),
                last_active_at: row.get("last_active_at"),
            })
            .collect())
    }
}
