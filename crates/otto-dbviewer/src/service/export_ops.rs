//! Streaming and local-path export orchestration (moved out of `service.rs`).

use super::*;

impl DbViewerService {
    async fn prepare_export(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        format: crate::export::ExportFormat,
    ) -> Result<(Option<String>, Resolved)> {
        if format.is_binary() {
            let conn = self.connections.get(conn_id).await?;
            if !matches!(Engine::from_kind(conn.kind), Some(Engine::Clickhouse)) {
                return Err(Error::Invalid(
                    "Parquet, Arrow and ORC exports are available for ClickHouse connections"
                        .into(),
                ));
            }
        }
        let canonical = crate::access::canonical_node(node);
        let node = canonical.as_deref();
        self.guard_export(conn_id, user_id, statement, node).await?;
        let child = crate::access::child(node);
        let mut r = self
            .resolve(conn_id, user_id, child.as_deref(), "db_export")
            .await?;
        force_read_only_execution(&mut r.config.params);
        self.verify_native(conn_id, user_id, &r).await?;
        Ok((canonical, r))
    }

    async fn record_export_history(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        elapsed: u64,
        result: &Result<crate::export::ExportCounts>,
    ) {
        let (ok, rows, err) = match result {
            Ok(c) => (true, c.rows as i64, None),
            Err(e) => {
                if matches!(e, otto_core::Error::Internal(_)) {
                    tracing::error!(conn_id = %conn_id, error = %e, "export internal error");
                }
                (false, 0, Some(e.public_message()))
            }
        };
        if self
            .repo
            .add_history(
                conn_id,
                user_id,
                statement,
                ok,
                elapsed as i64,
                rows,
                err.as_deref(),
                Some("export"),
            )
            .await
            .is_ok()
        {
            self.changes.fire(super::live::DbChange::History);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn export_to_path(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        format: crate::export::ExportFormat,
        max_rows: Option<usize>,
        dest: &std::path::Path,
    ) -> Result<(crate::export::ExportCounts, u64)> {
        let stage = crate::export::export_staging_path(dest);
        self.export_to_path_staged(
            conn_id, user_id, statement, node, format, max_rows, dest, &stage,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn export_to_path_staged(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        format: crate::export::ExportFormat,
        max_rows: Option<usize>,
        dest: &std::path::Path,
        stage: &std::path::Path,
    ) -> Result<(crate::export::ExportCounts, u64)> {
        self.export_to_path_staged_masked(
            conn_id, user_id, statement, node, format, max_rows, false, dest, stage,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn export_to_path_staged_masked(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        format: crate::export::ExportFormat,
        max_rows: Option<usize>,
        mask: bool,
        dest: &std::path::Path,
        stage: &std::path::Path,
    ) -> Result<(crate::export::ExportCounts, u64)> {
        self.require_local_path_access(conn_id, user_id).await?;
        if mask && format.is_binary() {
            return Err(Error::Invalid(
                "masked export is not supported for Parquet, Arrow or ORC — choose CSV, TSV, JSON or NDJSON"
                    .into(),
            ));
        }
        let (canonical, r) = self
            .prepare_export(conn_id, user_id, statement, node, format)
            .await?;
        let node = canonical.as_deref();
        let started = Instant::now();
        let raw = if mask {
            let (w, rx) = crate::export::ExportWriter::channel();
            let w = w.with_masked(true);
            let stage_path = stage.to_path_buf();
            self.monitor_export(conn_id, user_id, statement, node, &r, async {
                let (exported, written) = tokio::join!(
                    r.driver
                        .export_to_writer(&r.config, statement, node, format, max_rows, w),
                    crate::export::drain_to_file(stage_path, rx),
                );
                written.map_err(|e| Error::Internal(format!("write export file: {e}")))?;
                exported
            })
            .await
        } else {
            self.monitor_export(
                conn_id,
                user_id,
                statement,
                node,
                &r,
                r.driver
                    .export_to_path(&r.config, statement, node, format, max_rows, stage),
            )
            .await
        };
        let result = crate::export::finalize_staged_export(raw, stage, dest).await;
        let elapsed = started.elapsed().as_millis() as u64;
        self.record_export_history(conn_id, user_id, statement, elapsed, &result)
            .await;
        result.map(|counts| (counts, elapsed))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn export_to_writer(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        format: crate::export::ExportFormat,
        max_rows: Option<usize>,
        w: impl Into<crate::export::ExportWriter> + Send,
    ) -> Result<(crate::export::ExportCounts, u64)> {
        let w = w.into();
        if w.is_masked() && format.is_binary() {
            return Err(Error::Invalid(
                "masked export is not supported for Parquet, Arrow or ORC — choose CSV, TSV, JSON or NDJSON"
                    .into(),
            ));
        }
        let (canonical, r) = self
            .prepare_export(conn_id, user_id, statement, node, format)
            .await?;
        let node = canonical.as_deref();
        let started = Instant::now();
        let result = self
            .monitor_export(
                conn_id,
                user_id,
                statement,
                node,
                &r,
                r.driver
                    .export_to_writer(&r.config, statement, node, format, max_rows, w),
            )
            .await;
        let elapsed = started.elapsed().as_millis() as u64;
        self.record_export_history(conn_id, user_id, statement, elapsed, &result)
            .await;
        result.map(|counts| (counts, elapsed))
    }

    /// Pre-flight the export write-guard *without* running the export.
    pub async fn guard_export(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
    ) -> Result<()> {
        let snap = self.access_snapshot(conn_id).await?;
        self.guard_export_snap(&snap, user_id, statement, node)
            .await
    }

    /// [`Self::guard_export`] against one loaded [`AccessSnapshot`].
    pub(super) async fn guard_export_snap(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
    ) -> Result<()> {
        let guard_req = QueryRequest {
            statement: statement.to_string(),
            node: node.map(str::to_string),
            ..QueryRequest::default()
        };
        self.authorize_snap(snap, user_id, node, "db_export")
            .await?;
        let engine = Engine::from_kind(snap.conn.kind)
            .ok_or_else(|| Error::Invalid("not a database".into()))?;
        ensure_export_read_only(engine, statement)?;
        if snap.enforced() {
            let engine = Engine::from_kind(snap.conn.kind)
                .ok_or_else(|| Error::Invalid("not a database".into()))?;
            if !crate::access::only_reads(&crate::access::operations(engine, statement)?) {
                return Err(Error::Forbidden(
                    "exports must contain only read queries".into(),
                ));
            }
        }
        self.execution_access_snap(snap, user_id, &guard_req)
            .await?;
        Self::guard_write_conn(&snap.conn, &guard_req)
    }
}
