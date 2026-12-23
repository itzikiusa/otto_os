//! File import orchestration (moved out of `service.rs`): parse, batched
//! guarded INSERTs, the failing-row probe and Postgres sequences.

use super::*;

impl DbViewerService {
    /// Export a (potentially huge) **uncapped** read result to a local file, in
    /// the chosen `ExportFormat`, **streaming** through the driver's native
    /// cursor/stream so daemon memory stays bounded regardless of result size.
    ///
    /// Resolves the connection + SSH tunnel exactly like [`Self::run`] (the
    /// driver receives the resolved endpoint), then dispatches to
    /// [`crate::driver::Driver::export_to_path`]. The write-guard still applies —
    /// a write statement on a guarded connection is refused (export is for reads)
    /// — but here `confirm_write` is implicitly false (no UI confirmation path),
    /// so a guarded write is always blocked. Returns the rows/bytes written and
    /// the wall-clock duration.
    ///
    /// `user_id` is recorded in history like a normal run.
    /// Import a local file into an existing table/collection. Parses the file,
    /// then imports per engine — respecting the write guard + `confirm_write` on
    /// every engine:
    /// - **SQL (MySQL/ClickHouse):** builds batched `INSERT`s and runs each batch
    ///   through the guarded `run` path (so guard/history/masking all apply).
    /// - **MongoDB:** guards once (an `insertMany` is a write), coerces CSV/TSV
    ///   string cells to inferred types (Mongo is schemaless), then `insertMany`s
    ///   in batches via the driver.
    ///
    /// Redis has no bulk-load surface (documented out).
    async fn prepare_import(
        &self,
        conn_id: &Id,
        user_id: &Id,
        node: Option<&str>,
    ) -> Result<(Engine, Option<String>)> {
        let conn = self.connections.get(conn_id).await?;
        let engine = Engine::from_kind(conn.kind)
            .ok_or_else(|| Error::Invalid("connection is not a browsable database".into()))?;
        if matches!(engine, Engine::Redis) {
            return Err(Error::Invalid(
                "file import is not supported for redis".into(),
            ));
        }
        let canonical = crate::access::canonical_node(node);
        self.authorize(conn_id, user_id, canonical.as_deref(), "db_data")
            .await?;
        if self.is_enforced(conn_id).await? && !matches!(engine, Engine::Mysql | Engine::Postgres) {
            return Err(crate::native_access::setup_error(
                "restricted imports are unsupported for this engine",
            ));
        }
        Ok((engine, canonical))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn import_from_path(
        &self,
        conn_id: &Id,
        user_id: &Id,
        local_path: &str,
        format: crate::import::ImportFormat,
        table: &str,
        node: Option<&str>,
        batch_size: usize,
        confirm_write: bool,
        opts: &crate::import::ImportOptions,
        progress: Option<&ImportProgress<'_>>,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts> {
        self.require_local_path_access(conn_id, user_id).await?;
        let (engine, canonical) = self.prepare_import(conn_id, user_id, node).await?;
        let node = canonical.as_deref();
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Conflict("import was canceled".into()));
        }
        if matches!(engine, Engine::Clickhouse) {
            let statement = clickhouse_insert(table, format);
            if let Some(r) = self
                .clickhouse_stream_target(conn_id, user_id, &statement, node, confirm_write)
                .await?
            {
                streamed_options(opts)?;
                let file = tokio::fs::File::open(local_path)
                    .await
                    .map_err(|e| Error::Invalid(format!("read import file: {e}")))?;
                let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
                return self
                    .clickhouse_stream_import(
                        conn_id,
                        user_id,
                        &r,
                        &statement,
                        table,
                        node,
                        body,
                        cancel.as_ref(),
                    )
                    .await;
            }
            if format.is_binary() {
                return Err(Error::Invalid(
                    "Parquet, Arrow and ORC imports need the ClickHouse HTTP port (8123/8443)"
                        .into(),
                ));
            }
        }
        let meta = tokio::fs::metadata(local_path)
            .await
            .map_err(|e| Error::Invalid(format!("read import file: {e}")))?;
        if meta.len() > IMPORT_MAX_BYTES {
            return Err(Error::Invalid(format!(
                "import file is {} bytes — larger than the {} MiB import cap; split the file or load it with the engine's native bulk loader",
                meta.len(), IMPORT_MAX_BYTES / (1024 * 1024)
            )));
        }
        let bytes = tokio::fs::read(local_path)
            .await
            .map_err(|e| Error::Invalid(format!("read import file: {e}")))?;
        self.import_bytes(
            conn_id,
            user_id,
            engine,
            bytes,
            format,
            table,
            node,
            batch_size,
            confirm_write,
            opts,
            progress,
            cancel,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn import_upload<B>(
        &self,
        conn_id: &Id,
        user_id: &Id,
        format: crate::import::ImportFormat,
        table: &str,
        node: Option<&str>,
        batch_size: usize,
        confirm_write: bool,
        opts: &crate::import::ImportOptions,
        progress: Option<&ImportProgress<'_>>,
        body: B,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts>
    where
        B: futures_util::Stream<Item = std::io::Result<bytes::Bytes>> + Send + 'static,
    {
        use futures_util::StreamExt as _;
        let (engine, canonical) = self.prepare_import(conn_id, user_id, node).await?;
        let node = canonical.as_deref();
        if matches!(engine, Engine::Clickhouse) {
            let statement = clickhouse_insert(table, format);
            if let Some(r) = self
                .clickhouse_stream_target(conn_id, user_id, &statement, node, confirm_write)
                .await?
            {
                streamed_options(opts)?;
                let body = reqwest::Body::wrap_stream(body);
                return self
                    .clickhouse_stream_import(
                        conn_id,
                        user_id,
                        &r,
                        &statement,
                        table,
                        node,
                        body,
                        cancel.as_ref(),
                    )
                    .await;
            }
        }
        if format.is_binary() {
            return Err(Error::Invalid(
                "Parquet, Arrow and ORC imports are supported for ClickHouse (HTTP) only".into(),
            ));
        }
        let mut bytes = Vec::new();
        let mut body = std::pin::pin!(body);
        // A dropped response cancels even if the sender has stopped
        // supplying bytes before we can reach the first batch.
        while let Some(chunk) =
            race_import_cancel(cancel.as_ref(), async { Ok(body.next().await) }).await?
        {
            let chunk = chunk.map_err(|e| Error::Invalid(format!("read upload: {e}")))?;
            if (bytes.len() + chunk.len()) as u64 > IMPORT_MAX_BYTES {
                return Err(Error::Invalid(format!(
                    "upload is larger than the {} MiB import cap for this engine",
                    IMPORT_MAX_BYTES / (1024 * 1024)
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        self.import_bytes(
            conn_id,
            user_id,
            engine,
            bytes,
            format,
            table,
            node,
            batch_size,
            confirm_write,
            opts,
            progress,
            cancel,
        )
        .await
    }

    /// The import dialog's preview: the first rows of the file's leading bytes
    /// as the import would read them, and the target table's columns (empty
    /// when they could not be read, or for MongoDB).
    pub async fn import_preview(
        &self,
        conn_id: &Id,
        user_id: &Id,
        format: crate::import::ImportFormat,
        table: &str,
        node: Option<&str>,
        bytes: &[u8],
    ) -> Result<ImportPreview> {
        let (engine, canonical) = self.prepare_import(conn_id, user_id, node).await?;
        let parsed = crate::import::preview_rows(format, bytes, 20)?;
        let target_columns = self
            .target_columns(conn_id, user_id, engine, table, canonical.as_deref())
            .await;
        Ok(ImportPreview {
            columns: parsed.columns,
            rows: parsed.rows,
            target_columns,
        })
    }

    /// The target table's columns, best effort (empty when the catalog query
    /// fails, e.g. a Postgres before 12 or an unknown table).
    async fn target_columns(
        &self,
        conn_id: &Id,
        user_id: &Id,
        engine: Engine,
        table: &str,
        node: Option<&str>,
    ) -> Vec<crate::import::TargetColumn> {
        use crate::import::{sql_string_literal, SqlFlavor};
        let name = Value::String(table.to_string());
        let statement = match engine {
            Engine::Mysql => format!(
                "SELECT column_name, (extra LIKE '%VIRTUAL GENERATED' OR extra LIKE '%STORED GENERATED' \
                 OR extra LIKE '%PERSISTENT GENERATED'), FALSE FROM information_schema.columns \
                 WHERE table_schema = DATABASE() AND table_name = {} ORDER BY ordinal_position",
                sql_string_literal(&name, self.mysql_flavor(conn_id, user_id, node).await.0)
            ),
            // to_regclass resolves the name on the search path, as the INSERT does.
            Engine::Postgres => format!(
                "SELECT attname::text, attgenerated <> '', attidentity = 'a' FROM pg_attribute \
                 WHERE attrelid = to_regclass({}) AND attnum > 0 AND NOT attisdropped ORDER BY attnum",
                sql_string_literal(&Value::String(SqlFlavor::Postgres.ident(table)), SqlFlavor::Postgres)
            ),
            Engine::Clickhouse => format!(
                "SELECT name, default_kind IN ('MATERIALIZED', 'ALIAS'), 0 FROM system.columns \
                 WHERE database = currentDatabase() AND table = {} ORDER BY position",
                sql_string_literal(&name, SqlFlavor::Clickhouse)
            ),
            _ => return Vec::new(),
        };
        let req = QueryRequest {
            statement,
            node: node.map(str::to_owned),
            ..QueryRequest::default()
        };
        let Ok(res) = self.run_with(conn_id, user_id, &req, true, false).await else {
            return Vec::new();
        };
        let flag = |v: Option<&Value>| match v {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_i64() == Some(1),
            Some(Value::String(s)) => s == "1" || s == "t" || s == "true",
            _ => false,
        };
        res.rows
            .iter()
            .filter_map(|r| {
                Some(crate::import::TargetColumn {
                    name: r.first()?.as_str()?.to_string(),
                    generated: flag(r.get(1)),
                    identity_always: flag(r.get(2)),
                })
            })
            .collect()
    }

    /// MySQL's literal style: under sql_mode NO_BACKSLASH_ESCAPES a backslash is
    /// literal, so the import must not double it. Default when unreadable.
    async fn mysql_flavor(
        &self,
        conn_id: &Id,
        user_id: &Id,
        node: Option<&str>,
    ) -> (crate::import::SqlFlavor, usize) {
        let req = QueryRequest {
            statement: "SELECT @@SESSION.sql_mode, @@max_allowed_packet".into(),
            node: node.map(str::to_owned),
            ..QueryRequest::default()
        };
        let row = self
            .run_with(conn_id, user_id, &req, true, false)
            .await
            .ok()
            .and_then(|r| r.rows.into_iter().next())
            .unwrap_or_default();
        let no_backslash = row
            .first()
            .and_then(Value::as_str)
            .is_some_and(|m| m.contains("NO_BACKSLASH_ESCAPES"));
        // C-406: a statement must stay under max_allowed_packet (10 % margin);
        // 512 KiB when the probe fails.
        let packet = row
            .get(1)
            .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
            .map_or(512 * 1024, |p| (p / 10 * 9) as usize);
        let flavor = if no_backslash {
            crate::import::SqlFlavor::MysqlNoBackslashEscapes
        } else {
            crate::import::SqlFlavor::Mysql
        };
        (flavor, packet)
    }

    /// Move each serial / identity sequence among the imported `columns` past
    /// the table's largest id, so the application's next INSERT does not hit
    /// a duplicate key (an empty table's sequence stays "not yet called").
    /// Best effort, through the guarded run path; answers a history note.
    async fn advance_pg_sequences(
        &self,
        conn_id: &Id,
        user_id: &Id,
        base: &QueryRequest,
        table: &str,
        columns: &[String],
    ) -> String {
        let lit = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let flavor = crate::import::SqlFlavor::Postgres;
        let tbl = lit(&flavor.ident(table));
        let run = |statement: String| {
            let req = QueryRequest {
                statement,
                ..base.clone()
            };
            async move { self.run_with(conn_id, user_id, &req, false, false).await }
        };
        let list = columns
            .iter()
            .map(|c| lit(c))
            .collect::<Vec<_>>()
            .join(", ");
        // The search path picks the schema, as it does for the INSERTs.
        let Ok(serial) = run(format!(
            "SELECT column_name FROM information_schema.columns \
             WHERE table_name = {} AND column_name IN ({list}) \
             AND (column_default LIKE 'nextval(%' OR is_identity = 'YES')",
            lit(table)
        ))
        .await
        else {
            return String::new();
        };
        let mut note = String::new();
        for col in serial.rows.iter().filter_map(|r| r.first()?.as_str()) {
            let c = flavor.ident(col);
            let sql = format!(
                "SELECT setval(pg_get_serial_sequence({tbl}, {}), \
                 GREATEST(COALESCE(MAX({c})::bigint, 0), 1), MAX({c}) IS NOT NULL) FROM {}",
                lit(col),
                flavor.ident(table)
            );
            if let Ok(res) = run(sql).await {
                if let Some(v) = res.rows.first().and_then(|r| r.first()) {
                    use std::fmt::Write as _;
                    let _ = write!(note, "; {col} sequence now at {v}");
                }
            }
        }
        note
    }

    /// Which row of a failed import batch the engine rejects, and its message.
    /// A failed multi-row INSERT on InnoDB / Postgres inserted nothing, so its
    /// rows re-run one statement each inside `BEGIN … ROLLBACK`: the driver
    /// stops at the failing statement and nothing from the probe lands. A
    /// non-transactional MySQL table (MyISAM) is not probed.
    #[allow(clippy::too_many_arguments)]
    async fn failing_row(
        &self,
        conn_id: &Id,
        user_id: &Id,
        batch: &QueryRequest,
        table: &str,
        columns: &[String],
        chunk: &[Vec<Value>],
        flavor: crate::import::SqlFlavor,
        mode: crate::import::InsertMode,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Option<(usize, String)> {
        let run = |statement: String| {
            let req = QueryRequest {
                statement,
                ..batch.clone()
            };
            async move {
                race_import_cancel(cancel, self.run_with(conn_id, user_id, &req, false, false))
                    .await
            }
        };
        if matches!(
            flavor,
            crate::import::SqlFlavor::Mysql | crate::import::SqlFlavor::MysqlNoBackslashEscapes
        ) {
            let status = run(format!(
                "SHOW TABLE STATUS LIKE {}",
                crate::multirun::params::quote_escaped_single_pass(
                    table, b'\'', b'\'', b'\'', true
                )
            ))
            .await
            .ok()?;
            let col = |name: &str| {
                status
                    .columns
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(name))
            };
            let (name, engine) = (col("Name")?, col("Engine")?);
            let row = status
                .rows
                .iter()
                .find(|r| r.get(name).and_then(Value::as_str) == Some(table))?;
            if row.get(engine)?.as_str()? != "InnoDB" {
                return None;
            }
        }
        let mut sql = String::from("BEGIN;\n");
        for i in 0..chunk.len() {
            sql.push_str(&crate::import::build_insert_batch(
                table,
                columns,
                &chunk[i..=i],
                flavor,
                mode,
            ));
            sql.push_str(";\n");
        }
        sql.push_str("ROLLBACK;");
        let res = run(sql).await.ok()?;
        let failed = res.more_results.last().filter(|r| r.errored)?;
        // Entry 0 is BEGIN; the errored entry is the failing row's statement.
        Some((
            res.more_results.len().saturating_sub(1),
            failed.message.clone()?,
        ))
    }

    /// Run the write gates for a streamed ClickHouse `INSERT … FORMAT X` —
    /// the same sequence as `run_with` (access snapshot + execution access,
    /// write guard with the person's confirmation, resolution, native
    /// verification) — and return the target when it speaks HTTP. `None`:
    /// a native-protocol connection, which takes the parsed-rows path.
    async fn clickhouse_stream_target(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        confirm_write: bool,
    ) -> Result<Option<Resolved>> {
        let req = QueryRequest {
            statement: statement.to_string(),
            node: node.map(str::to_owned),
            confirm_write,
            ..QueryRequest::default()
        };
        let snap = self.access_snapshot(conn_id).await?;
        self.execution_access_snap(&snap, user_id, &req).await?;
        Self::guard_write_conn(&snap.conn, &req)?;
        let child = crate::access::child(node);
        let r = self
            .resolve_snap(
                &snap,
                conn_id,
                user_id,
                child.as_deref(),
                "db_data",
                SecretRead::CompletionCached,
            )
            .await?;
        self.verify_native_snap(&snap, conn_id, user_id, &r).await?;
        Ok(crate::drivers::clickhouse::uses_http(&r.config).then_some(r))
    }

    /// Stream `body` into `statement` and record ONE history row.
    #[allow(clippy::too_many_arguments)]
    async fn clickhouse_stream_import(
        &self,
        conn_id: &Id,
        user_id: &Id,
        r: &Resolved,
        statement: &str,
        table: &str,
        node: Option<&str>,
        body: reqwest::Body,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts> {
        let started = Instant::now();
        let fut = r.with_lifecycle(r.driver.insert_formatted(&r.config, statement, body, node));
        let result = race_import_cancel(cancel, fut).await;
        let rows = *result.as_ref().unwrap_or(&0);
        let err_msg = result.as_ref().err().map(|e| {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(conn_id = %conn_id, error = %e, "import stream internal error");
            }
            e.public_message()
        });
        if self
            .repo
            .add_history(
                conn_id,
                user_id,
                &format!("import {rows} row(s) → {table} ({statement})"),
                result.is_ok(),
                started.elapsed().as_millis() as i64,
                rows as i64,
                err_msg.as_deref(),
                Some("import"),
            )
            .await
            .is_ok()
        {
            self.changes.fire(super::live::DbChange::History);
        }
        result.map(|rows| ImportCounts {
            rows,
            batches: 1,
            ..ImportCounts::default()
        })
    }

    /// The parse + batched-insert import shared by the path and upload entry
    /// points (MySQL/PostgreSQL/MongoDB, and ClickHouse over native TCP).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn import_bytes(
        &self,
        conn_id: &Id,
        user_id: &Id,
        engine: Engine,
        bytes: Vec<u8>,
        format: crate::import::ImportFormat,
        table: &str,
        node: Option<&str>,
        batch_size: usize,
        confirm_write: bool,
        opts: &crate::import::ImportOptions,
        progress: Option<&ImportProgress<'_>>,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts> {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Conflict("import was canceled".into()));
        }
        if opts.on_conflict == crate::import::OnConflict::Skip
            && !matches!(engine, Engine::Mysql | Engine::Postgres)
        {
            return Err(Error::Invalid(
                "skipping existing rows is available for MySQL and PostgreSQL only".into(),
            ));
        }
        // Parsing up to IMPORT_MAX_BYTES of CSV/JSON is up to a second of CPU:
        // run it on the blocking pool, and let the raw bytes go with it.
        let mut parsed =
            tokio::task::spawn_blocking(move || crate::import::parse_rows(format, &bytes))
                .await
                .map_err(|e| Error::Internal(format!("import parse task failed: {e}")))??;
        if let Some(targets) = &opts.columns {
            parsed.apply_mapping(targets)?;
        }

        match engine {
            // SQL engines import as batched INSERTs through the guarded `run`
            // path; identifier quoting AND literal escaping are engine-aware
            // (see `import::SqlFlavor`).
            Engine::Mysql | Engine::Clickhouse | Engine::Postgres => {
                let (flavor, max_packet) = match engine {
                    Engine::Postgres => (crate::import::SqlFlavor::Postgres, usize::MAX),
                    Engine::Clickhouse => (crate::import::SqlFlavor::Clickhouse, usize::MAX),
                    _ => self.mysql_flavor(conn_id, user_id, node).await,
                };
                let max_bytes = max_packet.min(IMPORT_BATCH_MAX_BYTES);
                // Columns the table computes itself are left out; a Postgres
                // GENERATED ALWAYS identity column needs OVERRIDING SYSTEM VALUE.
                let target = self
                    .target_columns(conn_id, user_id, engine, table, node)
                    .await;
                let skipped = parsed.drop_generated(&target);
                if parsed.columns.is_empty() && !skipped.is_empty() {
                    return Err(Error::Invalid(format!(
                        "every file column is generated on {table}; nothing to import"
                    )));
                }
                let mode = crate::import::InsertMode {
                    on_conflict: opts.on_conflict,
                    overriding_system_value: target.iter().any(|t| {
                        t.identity_always
                            && parsed
                                .columns
                                .iter()
                                .any(|c| t.name.eq_ignore_ascii_case(c))
                    }),
                };
                // One batch statement at a time (never the whole file's SQL at
                // once), each through the guarded run path — but recorded as
                // ONE summary history row for the import, not a full INSERT
                // text per batch.
                let started = Instant::now();
                let mut counts = ImportCounts {
                    skipped_columns: skipped,
                    ..ImportCounts::default()
                };
                let mut failure: Option<Error> = None;
                let batch_sz = batch_size.max(1);
                if !parsed.columns.is_empty() {
                    let mut rows = std::mem::take(&mut parsed.rows);
                    let mut start = 0usize;
                    while start < rows.len() {
                        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
                            failure = Some(Error::Conflict("import was canceled".into()));
                            break;
                        }
                        let (statement, n) = crate::import::build_insert_batch_capped(
                            table,
                            &parsed.columns,
                            &rows[start..(start + batch_sz).min(rows.len())],
                            flavor,
                            mode,
                            max_bytes,
                        );
                        let end = start + n;
                        if statement.len() > max_packet {
                            failure = Some(Error::Invalid(format!(
                                "{} is larger than the server's max_allowed_packet ({max_packet} bytes usable)",
                                row_label(format, end)
                            )));
                            break;
                        }
                        let req = QueryRequest {
                            statement,
                            node: node.map(str::to_owned),
                            confirm_write,
                            ..QueryRequest::default()
                        };
                        // Routes through guard_write. A guarded connection
                        // without confirm_write fails here with write_blocked: 409.
                        let step = self.run_with(conn_id, user_id, &req, false, false);
                        match race_import_cancel(cancel.as_ref(), step).await {
                            Ok(res) => {
                                // ClickHouse reports no affected count for a write.
                                counts.rows += res.rows_affected.unwrap_or((end - start) as u64);
                                counts.batches += 1;
                                if let Some(report) = progress {
                                    report(&counts);
                                }
                            }
                            Err(Error::Upstream(msg))
                                if matches!(engine, Engine::Mysql | Engine::Postgres) =>
                            {
                                let probe = self
                                    .failing_row(
                                        conn_id,
                                        user_id,
                                        &req,
                                        table,
                                        &parsed.columns,
                                        &rows[start..end],
                                        flavor,
                                        mode,
                                        cancel.as_ref(),
                                    )
                                    .await;
                                failure = Some(Error::Upstream(match probe {
                                    Some((i, row_msg)) => {
                                        format!("{}: {row_msg}", row_label(format, start + i + 1))
                                    }
                                    None => msg,
                                }));
                                break;
                            }
                            Err(e) => {
                                failure = Some(e);
                                break;
                            }
                        }
                        // Free consumed rows in place once run so memory drops per batch.
                        for row in &mut rows[start..end] {
                            *row = Vec::new();
                        }
                        start = end;
                    }
                }
                // Best-effort summary row. A batch the write guard refused
                // never ran, so (like a guarded single statement) it isn't
                // recorded.
                let mut note = String::new();
                if !counts.skipped_columns.is_empty() {
                    note = format!(
                        "; skipped generated column(s) {}",
                        counts.skipped_columns.join(", ")
                    );
                }
                if failure.is_none() && counts.rows > 0 && matches!(engine, Engine::Postgres) {
                    let probe = QueryRequest {
                        node: node.map(str::to_owned),
                        confirm_write,
                        ..QueryRequest::default()
                    };
                    note += &self
                        .advance_pg_sequences(conn_id, user_id, &probe, table, &parsed.columns)
                        .await;
                }
                let refused = matches!(&failure, Some(e) if [WRITE_BLOCKED_PREFIX, READ_ONLY_CONNECTION_PREFIX].iter().any(|p| e.to_string().contains(p.trim_end())));
                if counts.batches > 0 || (failure.is_some() && !refused) {
                    let err_msg = failure.as_ref().map(|e| {
                        if matches!(e, Error::Internal(_)) {
                            tracing::error!(conn_id = %conn_id, error = %e, "import batch internal error");
                        }
                        e.public_message()
                    });
                    if self
                        .repo
                        .add_history(
                            conn_id,
                            user_id,
                            &format!(
                                "import {} row(s) in {} batch(es) → {table}{note}",
                                counts.rows, counts.batches
                            ),
                            failure.is_none(),
                            started.elapsed().as_millis() as i64,
                            counts.rows as i64,
                            err_msg.as_deref(),
                            Some("import"),
                        )
                        .await
                        .is_ok()
                    {
                        self.changes.fire(super::live::DbChange::History);
                    }
                }
                match failure {
                    Some(e) => Err(e),
                    None => Ok(counts),
                }
            }
            Engine::Mongodb => {
                // An insertMany is a write — guard once (a `db.<c>.insertMany`
                // shape classifies as a write) with the caller's confirmation.
                let guard_req = QueryRequest {
                    statement: format!("db.{table}.insertMany([])"),
                    node: node.map(str::to_owned),
                    confirm_write,
                    ..QueryRequest::default()
                };
                self.guard_write(conn_id, &guard_req).await?;
                // Mongo is schemaless: coerce CSV/TSV string cells to inferred
                // types (numbers/bools/null) in place to avoid duplicating the table.
                if matches!(
                    format,
                    crate::import::ImportFormat::Csv | crate::import::ImportFormat::Tsv
                ) {
                    crate::import::coerce_rows_in_place(&mut parsed.rows);
                }
                let rows = std::mem::take(&mut parsed.rows);
                self.authorize(conn_id, user_id, node, "db_data").await?;
                let child = crate::access::child(node);
                let r = self
                    .resolve(conn_id, user_id, child.as_deref(), "db_data")
                    .await?;
                self.verify_native(conn_id, user_id, &r).await?;
                let fut = r.with_lifecycle(r.driver.import_rows(
                    &r.config,
                    table,
                    &parsed.columns,
                    &rows,
                    batch_size,
                    node,
                ));
                let (inserted, batches) = race_import_cancel(cancel.as_ref(), fut).await?;
                // Best-effort history entry (one row for the whole import).
                if self
                    .repo
                    .add_history(
                        conn_id,
                        user_id,
                        &format!("import {inserted} document(s) → {table}"),
                        true,
                        0,
                        inserted as i64,
                        None,
                        Some("import"),
                    )
                    .await
                    .is_ok()
                {
                    self.changes.fire(super::live::DbChange::History);
                }
                Ok(ImportCounts {
                    rows: inserted,
                    batches,
                    ..ImportCounts::default()
                })
            }
            Engine::Redis => unreachable!("redis rejected above"),
        }
    }
}

/// A batch closes at this many bytes of SQL even below `batch_size` rows (C-406).
const IMPORT_BATCH_MAX_BYTES: usize = 8 * 1024 * 1024;

/// How an import error names the n-th (1-based) data row: a CSV/TSV file row
/// counts the header line.
fn row_label(format: crate::import::ImportFormat, n: usize) -> String {
    match format {
        crate::import::ImportFormat::Csv | crate::import::ImportFormat::Tsv => {
            format!("file row {}", n + 1)
        }
        _ => format!("record {n}"),
    }
}

/// Called after each committed batch with the running totals.
pub type ImportProgress<'a> = dyn Fn(&ImportCounts) + Send + Sync + 'a;

/// ClickHouse parses a streamed file itself, matching the header's names to
/// the table's columns and keeping no unique keys: a mapping or a skip choice
/// cannot apply there, so it is refused rather than ignored.
fn streamed_options(opts: &crate::import::ImportOptions) -> Result<()> {
    if opts.columns.is_some() || opts.on_conflict == crate::import::OnConflict::Skip {
        return Err(Error::Invalid(
            "ClickHouse reads the file's header names itself; column mapping and skipping existing rows are not available for it".into(),
        ));
    }
    Ok(())
}

/// The import preview's answer (see `DbViewerService::import_preview`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportPreview {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub target_columns: Vec<crate::import::TargetColumn>,
}
