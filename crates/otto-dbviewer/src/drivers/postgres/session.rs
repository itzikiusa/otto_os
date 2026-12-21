//! Short-lived PostgreSQL work held outside the ordinary query path. A lease
//! owns a single physical connection. It can never return to normal pooling.
use super::*;
use otto_core::Error;
use std::sync::{Arc, Mutex};
use tokio::time::{timeout_at, Instant as Deadline};

const TTL: Duration = Duration::from_secs(120);
const STEP: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Sessions(Arc<Mutex<HashMap<String, Lease>>>);

struct Lease {
    owner: String,
    key: String,
    expires: Deadline,
    conn: sqlx::pool::PoolConnection<sqlx::Postgres>,
}

impl Sessions {
    pub(super) fn retire(&self, key: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, l| l.key != key);
    }

    fn take(&self, id: &str, owner: &str, key: &str) -> Result<Lease> {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if all
            .get(id)
            .is_some_and(|l| l.owner == owner && l.key == key && l.expires > Deadline::now())
        {
            return Ok(all.remove(id).expect("locked lease"));
        }
        Err(Error::Conflict(
            "Transaction unavailable. It may have expired, closed or be in use.".into(),
        ))
    }

    fn put(&self, id: String, lease: Lease, cfg: &ResolvedConfig) -> Result<()> {
        // Serialize admission with watchdog removal, even when the deadline
        // or lifecycle ended while a statement held the connection exclusively.
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if lease.expires <= Deadline::now() {
            return Err(types::invalid("Transaction expired"));
        }
        if let Some(token) = &cfg.lifecycle {
            token.check()?;
        }
        all.insert(id, lease);
        Ok(())
    }
}

impl PostgresDriver {
    pub(super) async fn workspace_step(
        &self,
        cfg: &ResolvedConfig,
        owner: &str,
        req: &types::PgWorkspaceRequest,
    ) -> Result<Value> {
        use types::PgWorkspaceAction::*;
        let key = cfg.cache_key();
        let schema = req.node.as_deref();
        let action = &req.action;
        match action {
            Measure { statement } => {
                let mut conn = acquire(&self.pool(cfg).await?).await?;
                conn.close_on_drop();
                let run = async {
                    sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL statement_timeout = '15s'")
                        .execute(&mut *conn).await.map_err(types::upstream)?;
                    sqlx::raw_sql(sqlx::AssertSqlSafe(search_path_sql(schema)))
                        .execute(&mut *conn)
                        .await
                        .map_err(types::upstream)?;
                    let mut plans = Vec::new();
                    for mode in ["FORMAT JSON", "ANALYZE, FORMAT JSON"] {
                        let raw: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                            "EXPLAIN ({mode}) {statement}"
                        )))
                        .fetch_one(&mut *conn)
                        .await
                        .map_err(types::upstream)?;
                        plans.push(DbQueryPlan {
                            engine: "postgres".into(),
                            root: crate::plan::from_pg_json(&raw),
                            raw,
                        });
                    }
                    sqlx::query("ROLLBACK")
                        .execute(&mut *conn)
                        .await
                        .map_err(types::upstream)?;
                    Ok(serde_json::json!({"estimated": plans[0], "observed": plans[1]}))
                };
                timeout_at(Deadline::now() + STEP, run)
                    .await
                    .map_err(|_| types::invalid("Measurement timed out"))?
            }
            Begin => {
                let mut conn = acquire(&self.pool(cfg).await?).await?;
                conn.close_on_drop();
                sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ; SET LOCAL idle_in_transaction_session_timeout = '120s'; SET LOCAL statement_timeout = '15s'")
                    .execute(&mut *conn).await.map_err(types::upstream)?;
                sqlx::raw_sql(sqlx::AssertSqlSafe(search_path_sql(schema)))
                    .execute(&mut *conn)
                    .await
                    .map_err(types::upstream)?;
                let expires = Deadline::now() + TTL;
                let id = otto_core::new_id();
                self.sessions.put(
                    id.clone(),
                    Lease {
                        owner: owner.to_owned(),
                        key,
                        expires,
                        conn,
                    },
                    cfg,
                )?;
                let all = Arc::downgrade(&self.sessions.0);
                let tx = id.clone();
                let lifecycle = cfg.lifecycle.clone();
                tokio::spawn(async move {
                    if let Some(token) = lifecycle {
                        tokio::select! { _ = token.cancelled() => {}, _ = tokio::time::sleep_until(expires) => {} }
                    } else {
                        tokio::time::sleep_until(expires).await;
                    }
                    if let Some(all) = all.upgrade() {
                        // Closing the socket rolls back any open transaction.
                        all.lock().unwrap_or_else(|e| e.into_inner()).remove(&tx);
                    }
                });
                Ok(serde_json::json!({"transaction": id, "ttl_seconds": TTL.as_secs()}))
            }
            Run {
                transaction,
                statement,
            } => {
                // Check out exclusively. Cancellation or any error drops the
                // lease, so a failed or ambiguous step can never be committed.
                let mut lease = self.sessions.take(transaction, owner, &key)?;
                let result = timeout_at(
                    lease.expires.min(Deadline::now() + STEP),
                    step(&mut lease.conn, statement),
                )
                .await
                .map_err(|_| types::invalid("Statement timed out. Transaction closed."))??;
                self.sessions.put(transaction.clone(), lease, cfg)?;
                Ok(serde_json::json!({"result": result}))
            }
            Commit { transaction } | Rollback { transaction } => {
                let mut lease = self.sessions.take(transaction, owner, &key)?;
                let commit = matches!(action, Commit { .. });
                let finish = if commit {
                    sqlx::query("COMMIT")
                } else {
                    sqlx::query("ROLLBACK")
                };
                timeout_at(lease.expires, finish.execute(&mut *lease.conn))
                    .await
                    .map_err(|_| {
                        types::invalid("Transaction closed. Verify the outcome before retrying.")
                    })?
                    .map_err(types::upstream)?;
                Ok(serde_json::json!({"closed":true}))
            }
        }
    }
}

async fn step(conn: &mut sqlx::PgConnection, statement: &str) -> Result<QueryResult> {
    use futures_util::TryStreamExt;
    let started = Instant::now();
    let mut out = QueryResult::empty();
    let mut budget = types::ByteBudget::new(4 * 1024 * 1024);
    let mut decoders = Vec::new();
    // The extended protocol enforces one statement even if the parser
    // dialect disagrees. Keep CommandComplete for UPDATE … RETURNING etc.
    let mut stream = conn.fetch_many(sqlx::query(sqlx::AssertSqlSafe(statement)));
    while let Some(item) = stream.try_next().await.map_err(types::upstream)? {
        match item {
            sqlx::Either::Left(status) => out.rows_affected = Some(status.rows_affected()),
            sqlx::Either::Right(row) => {
                if decoders.is_empty() {
                    for col in row.columns() {
                        out.columns
                            .push(Column::typed(col.name(), col.type_info().name()));
                        decoders.push(pg_cell_decoder(col.type_info().name()));
                    }
                }
                if out.rows.len() >= 500 || !budget.charge(raw_row_wire_bytes(&row, decoders.len()))
                {
                    return Err(types::invalid(
                        "Transaction closed. Limit the result to 500 rows and 4 MiB.",
                    ));
                }
                out.rows.push(
                    decoders
                        .iter()
                        .enumerate()
                        .map(|(i, d)| {
                            pg_cell(&row, i, *d, types::MAX_CELL_CHARS, &mut out.cells_truncated)
                        })
                        .collect(),
                );
            }
        }
    }
    out.stats.duration_ms = started.elapsed().as_millis() as u64;
    out.stats.row_count = out.rows.len();
    Ok(out)
}
