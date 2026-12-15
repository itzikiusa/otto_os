//! MySQL driver (also MariaDB, Percona, AWS RDS/Aurora — same wire protocol).
//!
//! Connects from a [`ResolvedConfig`] via `sqlx`'s `MySqlConnectOptions`
//! (host/port/user/password/database + TLS), introspects via
//! `information_schema`, decodes rows to `serde_json::Value`, and populates
//! `foreign_keys` for the visual JOIN builder. Connection *pools* are cached
//! per [`ResolvedConfig::cache_key`] and reused across calls — a `MySqlPool`
//! clone is just an `Arc` bump, so the expensive TCP+TLS+auth handshake is paid
//! once and amortized over every subsequent schema/object/query call.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::resource_cache::ResourceCache;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use otto_core::Result;
use serde_json::Value;
use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions, MySqlRow, MySqlSslMode};
use sqlx::{Column as _, Connection as _, Executor as _, Row, TypeInfo};

use crate::driver::Driver;
use crate::drivers::sql_common::{acquire_error, float_to_json};
use crate::export::{ExportCounts, ExportFormat, ExportSink};
use crate::split::{split_statements, SqlDialect, StatementScanner};
use crate::sql_class::ReadClass;
use crate::tls::TlsFiles;
use crate::types::{
    self, compact_count, CancelToken, Capabilities, Column, ColumnDef, CompletionContext,
    CompletionResponse, DbQueryPlan, Engine, ForeignKey, IndexDef, NodeKind, NodePath,
    ObjectDetail, ObjectHit, ObjectSearchReq, ObjectSearchResult, QueryHandle, QueryRequest,
    QueryResult, ResolvedConfig, SchemaNode, TestResult,
};

const DEFAULT_MAX_ROWS: usize = 1000;
/// Max pooled connections per cached config. Small — the DB Explorer issues
/// short introspection/query calls per connection. Sized to let the completion
/// snapshot's five independent `information_schema` queries all run in a single
/// concurrent wave (`build_completion_snapshot` fires them via `tokio::join!`)
/// with a connection to spare for a user query racing the build.
const POOL_MAX_CONNECTIONS: u32 = 6;
/// Drop idle pooled connections after this long so a long-lived cached pool
/// doesn't pin server-side connections forever.
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(900);
/// A pooled connection used this recently is handed out as is; one idle longer
/// is pinged first (sqlx's default pings EVERY acquire: one extra round trip
/// in front of each query, keep-alive and tree read on a remote server).
const PING_IF_IDLE_FOR: Duration = Duration::from_secs(30);
/// How long a request waits for a pooled session before failing with a clear
/// "connection busy" error instead of sqlx's silent 30 s default.
const POOL_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound on the out-of-band `KILL QUERY` (its own short-lived connection).
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

/// MySQL driver. Holds a per-`cache_key` pool cache so connections are reused
/// across calls instead of re-handshaking every time. `Mutex<HashMap>` is
/// `Default`-constructible, so `#[derive(Default)]` (used by the registry)
/// still works.
#[derive(Default)]
pub struct MysqlDriver {
    pools: ResourceCache<sqlx::MySqlPool>,
    /// Per-connection schema snapshot cache backing smart completion.
    completions: crate::complete::CompletionCache,
    /// Per-`cache_key` server version captured by `schema_root` / `test`.
    server_versions: std::sync::Mutex<HashMap<String, String>>,
    /// Per-`cache_key` `NO_BACKSLASH_ESCAPES` session mode flag captured by
    /// `after_connect` (MySQL wire status flags) and piggybacked on
    /// `schema_root` (0 extra RTTs). Read by `GET /db/capabilities` in RAM.
    no_backslash_escapes: std::sync::Arc<std::sync::Mutex<HashMap<String, bool>>>,
}

impl MysqlDriver {
    fn record_version(&self, cfg: &ResolvedConfig, version: &str) {
        let v = version.trim();
        if v.is_empty() {
            return;
        }
        self.server_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cfg.cache_key(), v.to_string());
    }

    fn record_no_backslash_escapes(&self, cfg: &ResolvedConfig, enabled: bool) {
        self.no_backslash_escapes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cfg.cache_key(), enabled);
    }
}

#[async_trait]
impl Driver for MysqlDriver {
    fn engine(&self) -> Engine {
        Engine::Mysql
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            engine: Engine::Mysql,
            sql: true,
            joins: true,
            // Pooled connections: every `run` acquires an independent session, so
            // there's no place to hold a BEGIN…COMMIT across calls. Advertise the
            // honest `false` rather than a transaction affordance we can't back.
            transactions: false,
            multi_statement: true,
            // `KILL QUERY <conn_id>` on a separate pooled connection.
            cancel: true,
            // `EXPLAIN` / `EXPLAIN FORMAT=JSON`.
            explain: true,
            default_port: 3306,
            schema_levels: vec!["Database".into(), "Table".into(), "Column".into()],
            query_language: "sql".into(),
            no_backslash_escapes: None,
        }
    }

    async fn test(&self, cfg: &ResolvedConfig) -> Result<TestResult> {
        let started = Instant::now();
        let pool = match self.pool(cfg).await {
            Ok(pool) => pool,
            Err(e) => {
                // Surface connect failures as a non-ok TestResult (not Err), so
                // the UI shows the message rather than a generic 502.
                return Ok(TestResult {
                    ok: false,
                    latency_ms: None,
                    message: e.to_string(),
                    server_version: None,
                });
            }
        };
        // Unprepared text query (COM_QUERY): 0 parameters, so 1 RTT instead of
        // COM_STMT_PREPARE + COM_STMT_EXECUTE.
        let version: String = match sqlx::raw_sql("SELECT VERSION()")
            .fetch_one(&pool)
            .await
            .and_then(|row| row.try_get(0))
        {
            Ok(v) => v,
            Err(e) => {
                return Ok(TestResult {
                    ok: false,
                    latency_ms: None,
                    message: e.to_string(),
                    server_version: None,
                });
            }
        };
        let latency = started.elapsed().as_millis() as u64;
        self.record_version(cfg, &version);
        Ok(TestResult {
            ok: true,
            latency_ms: Some(latency),
            message: "ok".into(),
            server_version: Some(version),
        })
    }

    fn cached_server_version(&self, cfg: &ResolvedConfig) -> Option<String> {
        self.server_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cfg.cache_key())
            .cloned()
    }

    fn cached_no_backslash_escapes_by_key(&self, cache_key: &str) -> Option<bool> {
        self.no_backslash_escapes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(cache_key)
            .copied()
    }

    async fn native_grants(
        &self,
        cfg: &ResolvedConfig,
    ) -> Result<Vec<crate::native_access::NativeGrant>> {
        use crate::native_access::{mysql_grants, setup_error};
        let pool = self.pool(cfg).await?;
        let rows = sqlx::query("SHOW GRANTS")
            .fetch_all(&pool)
            .await
            .map_err(types::upstream)?;
        let rows: Vec<String> = rows
            .iter()
            .map(|r| r.try_get(0))
            .collect::<std::result::Result<_, _>>()
            .map_err(types::upstream)?;
        let mut grants = mysql_grants(&rows)?;
        for grant in &grants {
            if grant.operation == "db_query"
                && !rows.iter().any(|r| {
                    r.contains("SHOW VIEW") && r.contains(&format!(" ON `{}`.* TO ", grant.child))
                })
            {
                return Err(setup_error(
                    "query credentials need SHOW VIEW so definer-view privileges can be inspected",
                ));
            }
        }
        // A definer view can read another database using its owner's rights.
        // Routines/roles are already excluded by SHOW GRANTS above.
        let views: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.views WHERE security_type <> 'INVOKER'",
        )
        .fetch_one(&pool)
        .await
        .map_err(types::upstream)?;
        if views != 0 {
            return Err(setup_error(
                "definer views require a separately verified adapter",
            ));
        }
        // Trigger metadata is hidden without TRIGGER. Refuse write credentials
        // without that inspection privilege rather than treating an empty list
        // as proof. Even visible triggers are refused (definer side effects).
        for grant in &grants {
            if grant.operation == "db_data" {
                let trigger_grant = rows.iter().any(|r| {
                    r.contains("TRIGGER") && r.contains(&format!(" ON `{}`.* TO ", grant.child))
                });
                if !trigger_grant {
                    return Err(setup_error(
                        "data-write credentials need inspectable trigger privileges",
                    ));
                }
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM information_schema.triggers WHERE trigger_schema = ?",
                )
                .bind(&grant.child)
                .fetch_one(&pool)
                .await
                .map_err(types::upstream)?;
                if count != 0 {
                    return Err(setup_error(
                        "native triggers may cross the permitted database scope",
                    ));
                }
            }
        }
        if grants.iter().any(|g| g.operation == "db_data") {
            // MySQL hides foreign keys on inaccessible child databases, yet a
            // DELETE/UPDATE may cascade into them. Without a separate complete
            // catalog inspector, such credentials require all-database data
            // permission. An empty child represents that explicit broad ceiling.
            grants.push(crate::native_access::NativeGrant {
                child: String::new(),
                operation: "db_data",
            });
        }
        Ok(grants)
    }

    async fn schema_root(&self, cfg: &ResolvedConfig) -> Result<Vec<SchemaNode>> {
        let pool = self.pool(cfg).await?;
        // Unprepared text query (COM_QUERY): 0 parameters, so 1 RTT instead of
        // COM_STMT_PREPARE + COM_STMT_EXECUTE. Piggyback VERSION() and
        // @@SESSION.sql_mode so GET /db/schema and GET /db/capabilities both
        // stay populated without extra round-trips. System schemas last, still
        // included.
        let rows = sqlx::raw_sql(
            // information_schema text columns come back as VARBINARY in MySQL 8;
            // CAST to CHAR so sqlx decodes them as String.
            "SELECT CAST(schema_name AS CHAR), CAST(VERSION() AS CHAR), CAST(@@SESSION.sql_mode AS CHAR) \
             FROM information_schema.schemata \
             ORDER BY schema_name IN ('mysql','information_schema','performance_schema','sys'), \
                      schema_name",
        )
        .fetch_all(&pool)
        .await
        .map_err(types::upstream)?;
        if let Some(first) = rows.first() {
            if let Ok(ver) = first.try_get::<String, _>(1) {
                self.record_version(cfg, &ver);
            }
            if let Ok(mode) = first.try_get::<String, _>(2) {
                self.record_no_backslash_escapes(cfg, sql_mode_has_no_backslash_escapes(&mode));
            }
        }
        rows.into_iter()
            .map(|row| {
                let name: String = row.try_get(0).map_err(types::upstream)?;
                Ok(SchemaNode::new(format!("db:{name}"), name, NodeKind::Database).expandable())
            })
            .collect()
    }

    async fn schema_children(
        &self,
        cfg: &ResolvedConfig,
        parent: &NodePath,
        filter: Option<&str>,
    ) -> Result<Vec<SchemaNode>> {
        self.schema_children_with_counts(cfg, parent, filter, false)
            .await
    }

    async fn search_objects(
        &self,
        cfg: &ResolvedConfig,
        req: &ObjectSearchReq,
    ) -> Result<ObjectSearchResult> {
        let pool = self.pool(cfg).await?;
        let limit = req.capped();
        // ONE catalog query covers every schema — the whole reason this is cheap
        // on MySQL. Ask for limit+1 so a full page tells us more exist.
        let mut sql = String::from(
            "SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(table_type AS CHAR) \
             FROM information_schema.tables \
             WHERE LOWER(CAST(table_name AS CHAR)) LIKE LOWER(?) \
             AND table_schema NOT IN ('information_schema','performance_schema','mysql','sys')",
        );
        // A typed `db.name` names its database, so it searches past the scope.
        let (schema_pattern, pattern) = super::sql_common::search_patterns(&req.q);
        let scoped = !req.all_schemas() && schema_pattern.is_none();
        if scoped {
            sql.push_str(" AND table_schema = ?");
        }
        if schema_pattern.is_some() {
            sql.push_str(" AND LOWER(CAST(table_schema AS CHAR)) LIKE LOWER(?)");
        }
        // Relevance (C-316): names that start with the term, then the shortest
        // (an exact match first), so the cap keeps the best hits.
        sql.push_str(
            " ORDER BY LOWER(CAST(table_name AS CHAR)) LIKE LOWER(?) DESC, \
             CHAR_LENGTH(table_name), table_name, table_schema LIMIT ?",
        );
        let q = sqlx::query_as::<_, (String, String, String)>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&pattern);
        let q = match schema_pattern {
            Some(p) => q.bind(p),
            None if scoped => q.bind(req.schema.clone().unwrap_or_default()),
            None => q,
        };
        let rows = q
            .bind(&pattern[1..])
            .bind((limit + 1) as i64)
            .fetch_all(&pool)
            .await
            .map_err(types::upstream)?;

        let truncated = rows.len() > limit;
        let mut schemas: std::collections::HashSet<String> = std::collections::HashSet::new();
        let hits = rows
            .into_iter()
            .take(limit)
            .filter_map(|(schema, name, ttype)| {
                let (kind, seg, label) = if ttype.eq_ignore_ascii_case("VIEW") {
                    (NodeKind::View, "view", "view")
                } else {
                    (NodeKind::Table, "table", "table")
                };
                if !req.wants(label) {
                    return None;
                }
                schemas.insert(schema.clone());
                let path = NodePath::parse(&format!("db:{schema}"))
                    .child(seg, &name)
                    .to_id();
                Some(ObjectHit {
                    schema,
                    name,
                    kind,
                    path,
                })
            })
            .collect();
        Ok(ObjectSearchResult {
            hits,
            truncated,
            scanned: schemas.len(),
            supported: true,
        })
    }

    async fn schema_children_with_counts(
        &self,
        cfg: &ResolvedConfig,
        parent: &NodePath,
        filter: Option<&str>,
        counts: bool,
    ) -> Result<Vec<SchemaNode>> {
        let db = parent
            .get("db")
            .ok_or_else(|| types::invalid("schema_children: parent has no database segment"))?
            .to_string();

        // db:<n>/table:<t> -> columns of the table (filter by column name).
        if let Some(table) = parent.get("table") {
            return self.columns_of(cfg, &db, table, parent, filter).await;
        }

        // db:<n>/folder:tables | folder:views -> the objects in that folder (filter by name).
        if let Some(folder) = parent.get("folder") {
            return self
                .objects_in_folder(cfg, &db, folder, filter, counts)
                .await;
        }

        // db:<n> -> the object folders; no per-folder filter at this level.
        // Tables & Views are always shown (matching Workbench). Procedures &
        // Functions are shown only when the database actually has routines of that
        // kind — with their count as dimmed detail — so the many databases without
        // routines stay uncluttered.
        let mut folders = vec![
            SchemaNode::new(
                parent.child("folder", "tables").to_id(),
                "Tables",
                NodeKind::Folder,
            )
            .expandable(),
            SchemaNode::new(
                parent.child("folder", "views").to_id(),
                "Views",
                NodeKind::Folder,
            )
            .expandable(),
        ];
        // Best-effort routine + trigger counts in a single UNION ALL round-trip;
        // on error (e.g. no privilege on information_schema.routines/triggers) we
        // simply omit those folders rather than failing the whole database expand.
        if let Ok(pool) = self.pool(cfg).await {
            let counts = sqlx::query_as::<_, (String, i64)>(
                "SELECT CAST(routine_type AS CHAR) AS kind, COUNT(*) AS cnt \
                 FROM information_schema.routines WHERE routine_schema = ? \
                 GROUP BY routine_type \
                 UNION ALL \
                 SELECT 'TRIGGER' AS kind, COUNT(*) AS cnt \
                 FROM information_schema.triggers WHERE trigger_schema = ?",
            )
            .bind(&db)
            .bind(&db)
            .fetch_all(&pool)
            .await
            .unwrap_or_default();
            let count_of = |t: &str| {
                counts
                    .iter()
                    .find(|(rt, _)| rt.eq_ignore_ascii_case(t))
                    .map(|(_, n)| *n)
            };
            if let Some(n) = count_of("PROCEDURE").filter(|&n| n > 0) {
                folders.push(
                    SchemaNode::new(
                        parent.child("folder", "procedures").to_id(),
                        "Procedures",
                        NodeKind::Folder,
                    )
                    .with_detail(n.to_string())
                    .expandable(),
                );
            }
            if let Some(n) = count_of("FUNCTION").filter(|&n| n > 0) {
                folders.push(
                    SchemaNode::new(
                        parent.child("folder", "functions").to_id(),
                        "Functions",
                        NodeKind::Folder,
                    )
                    .with_detail(n.to_string())
                    .expandable(),
                );
            }
            if let Some(n) = count_of("TRIGGER").filter(|&n| n > 0) {
                folders.push(
                    SchemaNode::new(
                        parent.child("folder", "triggers").to_id(),
                        "Triggers",
                        NodeKind::Folder,
                    )
                    .with_detail(n.to_string())
                    .expandable(),
                );
            }
        }
        Ok(folders)
    }

    async fn object_detail(&self, cfg: &ResolvedConfig, path: &NodePath) -> Result<ObjectDetail> {
        self.object_detail_with_opts(cfg, path, false).await
    }

    /// Object metadata with opt-in `information_schema.tables.table_rows`
    /// estimate fetched in parallel inside the same `tokio::join!` wave as
    /// columns, indexes, foreign keys, and `SHOW CREATE`.
    async fn object_detail_with_opts(
        &self,
        cfg: &ResolvedConfig,
        path: &NodePath,
        approx_row_count: bool,
    ) -> Result<ObjectDetail> {
        // Stored procedure / function: no columns/indexes/FKs — just parameters
        // (rendered as the object's "columns") and the CREATE DDL.
        if path.get("procedure").is_some() || path.get("function").is_some() {
            return self.routine_detail(cfg, path).await;
        }
        // Trigger: event/timing/table metadata + SHOW CREATE TRIGGER DDL.
        if path.get("trigger").is_some() {
            return self.trigger_detail(cfg, path).await;
        }
        let db = path
            .get("db")
            .ok_or_else(|| types::invalid("object_detail: path has no database segment"))?
            .to_string();
        let table = path
            .get("table")
            .or_else(|| path.get("view"))
            .ok_or_else(|| types::invalid("object_detail: path has no table/view segment"))?
            .to_string();
        let is_view = path.get("view").is_some();

        let pool = self.pool(cfg).await?;

        // All independent catalog reads (plus opt-in InnoDB table_rows estimate)
        // run in one concurrent wave on the 6-connection pool.
        let cols_q = sqlx::query_as::<_, ColumnRow>(
            // CAST text columns to CHAR (MySQL 8 returns information_schema text
            // as VARBINARY); keep the original names so FromRow still matches.
            "SELECT CAST(column_name AS CHAR) AS column_name, \
                    CAST(data_type AS CHAR) AS data_type, \
                    CAST(column_type AS CHAR) AS column_type, \
                    CAST(is_nullable AS CHAR) AS is_nullable, \
                    CAST(column_default AS CHAR) AS column_default, \
                    CAST(column_key AS CHAR) AS column_key, \
                    CAST(extra AS CHAR) AS extra, \
                    CAST(column_comment AS CHAR) AS column_comment, \
                    CAST(collation_name AS CHAR) AS collation_name \
             FROM information_schema.columns \
             WHERE table_schema = ? AND table_name = ? \
             ORDER BY ordinal_position",
        )
        .bind(&db)
        .bind(&table)
        .fetch_all(&pool);

        let stats_q = async {
            if approx_row_count && !is_view {
                // MariaDB answers BIGINT UNSIGNED: cast, or the decode fails silently.
                sqlx::query_scalar::<_, Option<i64>>(
                    "SELECT CAST(table_rows AS SIGNED) FROM information_schema.tables \
                     WHERE table_schema = ? AND table_name = ? AND table_type = 'BASE TABLE'",
                )
                .bind(&db)
                .bind(&table)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .flatten()
            } else {
                None
            }
        };

        let indexes_q = async {
            if is_view {
                Ok(Vec::new())
            } else {
                // Indexes via SHOW INDEX, grouped by Key_name (ordered by Seq_in_index).
                self.indexes_of(&pool, &db, &table).await
            }
        };
        let fks_q = async {
            if is_view {
                Ok(Vec::new())
            } else {
                // Foreign keys (CRITICAL for the JOIN builder).
                self.foreign_keys_of(&pool, &db, &table).await
            }
        };

        let (col_rows, indexes, foreign_keys, ddl, est) = tokio::join!(
            cols_q,
            indexes_q,
            fks_q,
            // DDL via SHOW CREATE TABLE / VIEW (2nd column).
            self.show_create(&pool, &db, &table, is_view),
            stats_q,
        );
        let col_rows = col_rows.map_err(types::upstream)?;
        let indexes = indexes?;
        let foreign_keys = foreign_keys?;
        let ddl = ddl.ok();

        let mut columns = Vec::with_capacity(col_rows.len());
        let mut primary_key = Vec::new();
        for c in col_rows {
            if c.column_key.as_deref() == Some("PRI") {
                primary_key.push(c.column_name.clone());
            }
            let data_type = if c.column_type.is_empty() {
                c.data_type
            } else {
                c.column_type
            };
            columns.push(ColumnDef {
                name: c.column_name,
                data_type,
                nullable: c.is_nullable.eq_ignore_ascii_case("YES"),
                default: c.column_default,
                key: c.column_key.filter(|s| !s.is_empty()),
                extra: c.extra.filter(|s| !s.is_empty()),
                comment: c.column_comment.filter(|s| !s.is_empty()),
                collation: c.collation_name.filter(|s| !s.is_empty()),
            });
        }

        let mut detail = ObjectDetail::new(
            table,
            if is_view {
                NodeKind::View
            } else {
                NodeKind::Table
            },
        );
        detail.columns = columns;
        detail.primary_key = primary_key;
        detail.indexes = indexes;
        detail.foreign_keys = foreign_keys;
        detail.ddl = ddl;
        if let Some(n) = est.filter(|&n| n >= 0) {
            detail.row_count = Some(n);
        }
        Ok(detail)
    }

    async fn run(&self, cfg: &ResolvedConfig, req: &QueryRequest) -> Result<QueryResult> {
        // Run with a throwaway token (no cancel tracking for the bare `run`).
        self.run_tracked(cfg, req, &CancelToken::new()).await
    }

    /// Evict + close the cached pool for `cache_key` (connection close, or a
    /// config change superseded it). `Pool::close` drains the backend
    /// connections; in-flight queries on the pool error out. Also drops the
    /// completion snapshot keyed to the same config.
    fn detach(&self, cache_key: &str) -> Option<std::sync::Arc<dyn Driver>> {
        let captured = Self::default();
        for (key, value) in self
            .pools
            .take_where(|key| key == cache_key || key.strip_prefix(cache_key) == Some("\0no_db"))
        {
            captured.pools.insert_ready(key, value);
        }
        self.completions.invalidate(cache_key);
        Some(std::sync::Arc::new(captured))
    }

    async fn close(&self, cache_key: &str) {
        let no_db_key = format!("{cache_key}\0no_db");
        for k in [cache_key, no_db_key.as_str()] {
            if let Some(pool) = self.pools.remove(k) {
                pool.close().await;
            }
        }
        self.completions.invalidate(cache_key);
        self.server_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(cache_key);
        self.no_backslash_escapes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(cache_key);
    }

    /// Drop cached pools nobody acquired for `idle`. Only the cache's handle is
    /// dropped (no explicit `close`): a query running longer than the window
    /// holds its own clone, so it finishes and the pool goes with the last
    /// clone; idle sessions are then closed by sqlx.
    async fn evict_idle(&self, idle: Duration) -> usize {
        // Same 5-minute tick: expired completion snapshots go too (DB2-07).
        self.completions.sweep();
        let evicted = self.pools.take_idle(idle);
        if !evicted.is_empty() {
            let mut versions = self
                .server_versions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut nbe = self
                .no_backslash_escapes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (key, _) in &evicted {
                let base = key.strip_suffix("\0no_db").unwrap_or(key.as_str());
                versions.remove(base);
                nbe.remove(base);
            }
        }
        evicted.len()
    }

    /// The whole database's diagram in three concurrent `information_schema`
    /// queries (tables, columns with their `PRI` key flag, FK key columns)
    /// instead of one `object_detail` (4 sequential queries) per table.
    async fn schema_graph_bulk(
        &self,
        cfg: &ResolvedConfig,
        schema: &str,
        max_tables: usize,
    ) -> Result<Option<types::SchemaGraph>> {
        use crate::drivers::sql_common::{assemble_bulk_graph, BulkCol, BulkFk, BulkRel};
        let pool = self.pool(cfg).await?;
        let rel_limit = (max_tables as i64).saturating_add(1);
        // Same objects and order as the lazy tree's Tables then Views folders.
        // Push LIMIT into `information_schema.tables` first, then filter
        // `columns` and `key_column_usage` to only the kept table names so
        // MySQL's information_schema table-name pushdown avoids opening
        // metadata for thousands of unkept tables.
        let rels = sqlx::query_as::<_, (String, String)>(
            "SELECT CAST(table_name AS CHAR), CAST(table_type AS CHAR) \
             FROM information_schema.tables \
             WHERE table_schema = ? AND table_type IN ('BASE TABLE', 'VIEW') \
             ORDER BY (table_type = 'VIEW'), table_name \
             LIMIT ?",
        )
        .bind(schema)
        .bind(rel_limit)
        .fetch_all(&pool)
        .await
        .map_err(types::upstream)?;

        let kept_names: Vec<&str> = rels
            .iter()
            .take(max_tables)
            .map(|(name, _)| name.as_str())
            .collect();

        let (cols, fks) = if kept_names.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let mut cols_qb = sqlx::QueryBuilder::<sqlx::MySql>::new(
                "SELECT CAST(table_name AS CHAR), CAST(column_name AS CHAR), \
                        CAST(COALESCE(NULLIF(column_type, ''), data_type) AS CHAR), \
                        CAST(is_nullable AS CHAR), CAST(column_key AS CHAR) \
                 FROM information_schema.columns \
                 WHERE table_schema = ",
            );
            cols_qb.push_bind(schema).push(" AND table_name IN (");
            let mut sep = cols_qb.separated(", ");
            for name in &kept_names {
                sep.push_bind(*name);
            }
            cols_qb.push(") ORDER BY table_name, ordinal_position");

            let mut fks_qb = sqlx::QueryBuilder::<sqlx::MySql>::new(
                "SELECT CAST(kcu.table_name AS CHAR), CAST(kcu.constraint_name AS CHAR), \
                        CAST(kcu.column_name AS CHAR), \
                        CAST(kcu.referenced_table_schema AS CHAR), \
                        CAST(kcu.referenced_table_name AS CHAR), \
                        CAST(kcu.referenced_column_name AS CHAR) \
                 FROM information_schema.key_column_usage kcu \
                 JOIN information_schema.referential_constraints rc \
                   ON rc.constraint_schema = kcu.table_schema \
                  AND rc.constraint_name = kcu.constraint_name \
                 WHERE kcu.table_schema = ",
            );
            fks_qb
                .push_bind(schema)
                .push(" AND kcu.referenced_table_name IS NOT NULL AND kcu.table_name IN (");
            let mut sep = fks_qb.separated(", ");
            for name in &kept_names {
                sep.push_bind(*name);
            }
            fks_qb.push(") ORDER BY kcu.table_name, kcu.constraint_name, kcu.ordinal_position");

            let cols_q = cols_qb
                .build_query_as::<(String, String, String, String, Option<String>)>()
                .fetch_all(&pool);
            #[allow(clippy::type_complexity)]
            let fks_q = fks_qb
                .build_query_as::<(
                    String,
                    String,
                    String,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                )>()
                .fetch_all(&pool);
            tokio::try_join!(cols_q, fks_q).map_err(types::upstream)?
        };

        let db = NodePath::parse(&format!("db:{schema}"));
        let rels = rels
            .into_iter()
            .map(|(name, table_type)| {
                let (seg, kind) = if table_type.eq_ignore_ascii_case("VIEW") {
                    ("view", NodeKind::View)
                } else {
                    ("table", NodeKind::Table)
                };
                BulkRel {
                    id: db.child(seg, &name).to_id(),
                    name,
                    kind,
                }
            })
            .collect();
        let cols = cols
            .into_iter()
            .map(|(table, name, data_type, nullable, key)| BulkCol {
                table,
                name,
                data_type,
                nullable: nullable.eq_ignore_ascii_case("YES"),
                primary_key: key.as_deref() == Some("PRI"),
            })
            .collect();
        let fks = fks
            .into_iter()
            .filter_map(|(table, name, column, ref_schema, ref_table, ref_column)| {
                Some(BulkFk {
                    table,
                    name,
                    column,
                    ref_schema,
                    ref_table: ref_table?,
                    ref_column: ref_column?,
                })
            })
            .collect();
        Ok(Some(assemble_bulk_graph(
            schema,
            rels,
            cols,
            &[],
            fks,
            max_tables,
        )))
    }

    async fn run_tracked(
        &self,
        cfg: &ResolvedConfig,
        req: &QueryRequest,
        token: &CancelToken,
    ) -> Result<QueryResult> {
        let deadline = req
            .timeout_ms
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis);
        // The service grants host-file authority to root independently of SQL
        // text. Later SET/EXECUTE can change lexical mode, so preflight splitting
        // cannot reliably predict every subsequent LOAD command.
        let local_infile = cfg
            .params
            .get("__mysql_local_infile_authorized")
            .and_then(Value::as_bool)
            == Some(true);
        if requires_local_infile(&req.statement) && !local_infile {
            return Err(otto_core::Error::Forbidden(
                "LOCAL INFILE requires authorized access to files on the Otto host".into(),
            ));
        }
        // Only retire upfront for request-owned LOCAL INFILE sessions; timed
        // queries stay pooled via `SessionGuard`, which only closes the session
        // if a timeout, cancellation, unread-row truncation, or session-state
        // mutation actually happens.
        let retire = local_infile;
        let timed_out = std::sync::atomic::AtomicBool::new(false);
        let execution = async {
            let scope_db = req.scope_database();
            let active_db = effective_db(scope_db.as_deref(), cfg);
            if cfg
                .params
                .get("__read_only_execution")
                .and_then(Value::as_bool)
                == Some(true)
            {
                let pool = self.pool_for_scope(cfg, active_db).await?;
                return governed_read(&pool, cfg, req, token).await;
            }
            let text = req.statement.trim();
            if text.is_empty() {
                return Err(types::invalid("empty statement"));
            }
            let max_rows = req.max_rows.unwrap_or(DEFAULT_MAX_ROWS);
            let base_pool = self.pool_for_scope(cfg, active_db).await?;
            // LOCAL_FILES is never enabled on the shared pool. Clone its TLS,
            // authentication and setup callbacks onto a request-owned pool.
            let pool = if local_infile {
                base_pool
                    .options()
                    .clone()
                    .max_connections(1)
                    .min_connections(0)
                    .connect_lazy_with((*base_pool.connect_options()).clone().local_infile(true))
            } else {
                base_pool
            };

            run_script(
                &pool,
                text,
                req,
                max_rows,
                active_db,
                token,
                retire,
                local_infile,
                &timed_out,
            )
            .await
        };
        tokio::pin!(execution);
        if let Some(timeout) = deadline {
            tokio::select! {
                result = &mut execution => result,
                _ = tokio::time::sleep(timeout) => {
                    // Keep the execution alive (and its session checked out)
                    // while cancelling, so KILL cannot target a reused session.
                    timed_out.store(true, std::sync::atomic::Ordering::SeqCst);
                    if let Some(handle) = token.handle() {
                        self.cancel(cfg, &handle).await?;
                    }
                    // C-086: the killed statement returns through the script's
                    // error path, so a batch still reports what already ran.
                    match tokio::time::timeout(CANCEL_TIMEOUT, &mut execution).await {
                        Ok(Ok(mut result)) if !result.more_results.is_empty() => {
                            let note = format!(
                                "timed out after {} s; later statements were not run",
                                timeout.as_secs_f64()
                            );
                            // A killed SLEEP returns normally, so the interrupted
                            // statement is not always an errored entry.
                            match result.more_results.last_mut().filter(|r| r.errored) {
                                Some(last) => last.message = Some(note),
                                None => result
                                    .more_results
                                    .push(types::errored_batch_entry(String::new(), note)),
                            }
                            Ok(result)
                        }
                        _ => Err(types::upstream("mysql query timed out")),
                    }
                }
            }
        } else {
            execution.await
        }
    }

    /// Kill the running query on its backend connection: `KILL QUERY <connid>`.
    /// Runs on a separate pooled connection (you can't issue it on the blocked
    /// one). `KILL QUERY` cancels only the *current statement* on that connection,
    /// not the connection itself — the pooled session survives and is reused. A
    /// stale/finished connection id makes MySQL return an "Unknown thread id"
    /// error, which we swallow (the query is already gone — cancel succeeded).
    async fn cancel(&self, cfg: &ResolvedConfig, handle: &QueryHandle) -> Result<()> {
        let QueryHandle::MysqlConnId(conn_id) = handle else {
            return Ok(());
        };
        let Some(pool) = self.pools.get_ready(&cfg.cache_key()) else {
            return Ok(());
        };
        // `KILL QUERY <id>` takes a bare integer; the id came from CONNECTION_ID()
        // (a u64), so there's nothing to escape.
        let sql = format!("KILL QUERY {conn_id}");
        // Best-effort: an already-finished query yields "Unknown thread id 1234"
        // — that's a successful no-op cancel, not a failure to report.
        // Never wait in the pool's queue: Stop matters most exactly when every
        // pooled session is busy. Use an idle one if there is one right now,
        // else a one-off connection built from the pool's own options.
        let cancel = async {
            if let Some(mut conn) = pool.try_acquire() {
                let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.as_str()))
                    .execute(&mut *conn)
                    .await;
                return;
            }
            let opts = pool.connect_options();
            if let Ok(mut conn) = sqlx::MySqlConnection::connect_with(&opts).await {
                let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.as_str()))
                    .execute(&mut conn)
                    .await;
                let _ = conn.close().await;
            }
        };
        let _ = tokio::time::timeout(CANCEL_TIMEOUT, cancel).await;
        Ok(())
    }

    /// Structured query plan via `EXPLAIN FORMAT=JSON`. The statement is
    /// EXPLAIN-wrapped (never executed raw), so this is read-only by construction.
    async fn query_plan(
        &self,
        cfg: &ResolvedConfig,
        statement: &str,
        node: Option<&str>,
    ) -> Result<DbQueryPlan> {
        let stmt = statement.trim().trim_end_matches(';');
        if stmt.is_empty() {
            return Err(types::invalid("empty statement"));
        }
        let node = node.map(str::trim).filter(|s| !s.is_empty());
        let active_db = effective_db(node, cfg);
        let pool = self.pool_for_scope(cfg, active_db).await?;
        let mut conn = acquire_scoped(&pool, active_db, None).await?;
        let mut conn = conn
            .begin_with("START TRANSACTION READ ONLY")
            .await
            .map_err(types::upstream)?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN FORMAT=JSON {stmt}")))
            .fetch_one(&mut *conn)
            .await
            .map_err(types::upstream)?;
        let json_str: String = row.try_get(0).map_err(types::upstream)?;
        let raw: serde_json::Value = serde_json::from_str(&json_str)
            .map_err(|e| types::invalid(format!("parse EXPLAIN JSON: {e}")))?;
        let root = crate::plan::from_mysql_json(&raw);
        Ok(DbQueryPlan {
            engine: "mysql".into(),
            root,
            raw,
        })
    }

    async fn completion(
        &self,
        cfg: &ResolvedConfig,
        ctx: &CompletionContext,
    ) -> Result<CompletionResponse> {
        let scope_db = ctx
            .database
            .clone()
            .or_else(|| cfg.database.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_default();

        let sql_ctx = crate::complete::sql::analyze(&ctx.prefix, &ctx.suffix);
        // Catalog names (databases, table/view names, routines) load without
        // downloading columns or index statistics for every table.
        let names_snap = self.completion_snapshot(cfg, &scope_db).await;

        let (items, truncated) = if matches!(
            sql_ctx.expect,
            crate::complete::sql::SqlExpect::Column { .. }
        ) && !scope_db.is_empty()
        {
            let col_snap = self
                .completion_column_snapshot(cfg, &scope_db, &sql_ctx, &names_snap)
                .await;
            crate::complete::sql::assemble_for_prefix(
                &sql_ctx,
                &col_snap,
                KEYWORDS,
                FUNCTIONS,
                &ctx.prefix,
            )
        } else {
            crate::complete::sql::assemble_for_prefix(
                &sql_ctx,
                &names_snap,
                KEYWORDS,
                FUNCTIONS,
                &ctx.prefix,
            )
        };
        Ok(CompletionResponse { items, truncated })
    }

    async fn invalidate_completion_cache(&self, cfg: &ResolvedConfig) {
        self.completions.invalidate(&cfg.cache_key());
    }

    fn cached_completion_snapshot(
        &self,
        cfg: &ResolvedConfig,
        scope: &str,
    ) -> Option<std::sync::Arc<crate::complete::SchemaSnapshot>> {
        self.completions.get_snapshot(&cfg.cache_key(), scope)
    }

    fn assemble_completion(
        &self,
        snap: &crate::complete::SchemaSnapshot,
        ctx: &CompletionContext,
    ) -> Vec<crate::types::CompletionItem> {
        let sql_ctx = crate::complete::sql::analyze(&ctx.prefix, &ctx.suffix);
        crate::complete::sql::assemble_for_prefix(&sql_ctx, snap, KEYWORDS, FUNCTIONS, &ctx.prefix)
            .0
    }

    /// Streaming export: use sqlx's row CURSOR (`.fetch(&mut conn)`) so the
    /// (potentially huge) result is pulled one row at a time and written straight
    /// through `w` — daemon memory stays bounded (NOT `fetch_all`). Only
    /// row-returning statements are exportable; a write/DDL is rejected (the
    /// service's write-gate already blocks guarded writes, but an export of a
    /// non-read makes no sense).
    async fn export_to_writer(
        &self,
        cfg: &ResolvedConfig,
        statement: &str,
        node: Option<&str>,
        format: ExportFormat,
        max_rows: Option<usize>,
        w: crate::export::ExportWriter,
    ) -> Result<ExportCounts> {
        use futures_util::TryStreamExt as _;

        let statement = statement.trim();
        if statement.is_empty() {
            return Err(types::invalid("empty statement"));
        }
        if split_statements(statement, SqlDialect::Mysql).len() != 1 {
            return Err(types::invalid(
                "export requires one row-returning statement",
            ));
        }
        if !is_read_statement(statement) {
            return Err(types::invalid(
                "export supports row-returning statements only",
            ));
        }

        let node = node.map(str::trim).filter(|s| !s.is_empty());
        let active_db = effective_db(node, cfg);
        let pool = self.pool_for_scope(cfg, active_db).await?;
        let mut conn = acquire_scoped(&pool, active_db, None).await?;
        // A capped export can leave unread rows; retiring the session avoids
        // draining the entire result just to roll the read-only transaction back.
        if max_rows.is_some() || types::sql_leaves_session_state(statement) {
            conn.close_on_drop();
        }
        let mut conn = conn
            .begin_with("START TRANSACTION READ ONLY")
            .await
            .map_err(types::upstream)?;

        // A real cursor over the wire: each `try_next().await` fetches the next
        // row; nothing buffers the whole result.
        let mut rows = sqlx::raw_sql(sqlx::AssertSqlSafe(statement)).fetch_many(&mut *conn);
        let mut sink = ExportSink::for_writer(w, format);

        let mut header_written = false;
        let mut decoders: Vec<CellDecoder> = Vec::new();
        let mut n: usize = 0;
        while let Some(event) = rows.try_next().await.map_err(types::upstream)? {
            let row = match event {
                sqlx::Either::Right(row) => row,
                sqlx::Either::Left(done) => {
                    if !header_written {
                        if let Some(metadata) = done.columns() {
                            sink.write_header(&mysql_columns(metadata)).map_err(|e| {
                                otto_core::Error::Internal(format!("write export header: {e}"))
                            })?;
                            header_written = true;
                        }
                    }
                    continue;
                }
            };
            if !header_written {
                decoders = column_decoders(&row);
                let columns: Vec<Column> = row.columns().iter().map(result_column).collect();
                sink.write_header(&columns)
                    .map_err(|e| otto_core::Error::Internal(format!("write export header: {e}")))?;
                header_written = true;
            }
            if let Some(cap) = max_rows {
                if n >= cap {
                    break;
                }
            }
            // Exports carry every byte of a cell: no MAX_CELL_CHARS cap here.
            let cells: Vec<Value> = decoders
                .iter()
                .enumerate()
                .map(|(i, dec)| mysql_cell_full(&row, i, *dec))
                .collect();
            sink.write_row(&cells)
                .map_err(|e| otto_core::Error::Internal(format!("write export row: {e}")))?;
            // Wait for the consumer when a chunk is ready (bounded hand-off).
            sink.pace()
                .await
                .map_err(|e| otto_core::Error::Internal(format!("write export row: {e}")))?;
            n += 1;
        }
        drop(rows);
        if !header_written {
            sink.write_header(&[])
                .map_err(|e| otto_core::Error::Internal(format!("write export header: {e}")))?;
        }
        sink.finish_paced()
            .await
            .map_err(|e| otto_core::Error::Internal(format!("finish export file: {e}")))
    }
}

impl MysqlDriver {
    /// Columns of a table (lazy expansion of a `table:` node). When `filter` is
    /// given, returns only columns whose name contains the substring
    /// (case-insensitive, via SQL LIKE).
    async fn columns_of(
        &self,
        cfg: &ResolvedConfig,
        db: &str,
        table: &str,
        parent: &NodePath,
        filter: Option<&str>,
    ) -> Result<Vec<SchemaNode>> {
        let pool = self.pool(cfg).await?;
        // Build the LIKE pattern when a filter is present; the `%` wrapping makes
        // it a substring match. `LOWER()` on both sides is the portable MySQL way
        // to do case-insensitive LIKE without relying on the collation.
        let (sql, name_filter): (&str, Option<String>) = match filter {
            Some(f) if !f.is_empty() => (
                "SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR) \
                 FROM information_schema.columns \
                 WHERE table_schema = ? AND table_name = ? \
                 AND LOWER(CAST(column_name AS CHAR)) LIKE LOWER(?) \
                 ORDER BY ordinal_position",
                Some(format!("%{f}%")),
            ),
            _ => (
                "SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR) \
                 FROM information_schema.columns \
                 WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position",
                None,
            ),
        };
        let rows: Vec<(String, String)> = if let Some(pat) = name_filter {
            sqlx::query_as(sql)
                .bind(db)
                .bind(table)
                .bind(pat)
                .fetch_all(&pool)
                .await
        } else {
            sqlx::query_as(sql)
                .bind(db)
                .bind(table)
                .fetch_all(&pool)
                .await
        }
        .map_err(types::upstream)?;
        Ok(rows
            .into_iter()
            .map(|(name, column_type)| {
                SchemaNode::new(
                    parent.child("column", &name).to_id(),
                    name,
                    NodeKind::Column,
                )
                .with_detail(column_type)
            })
            .collect())
    }

    /// Tables or views in a database folder. When `filter` is given, returns only
    /// objects whose name contains the substring (case-insensitive, via SQL LIKE).
    async fn objects_in_folder(
        &self,
        cfg: &ResolvedConfig,
        db: &str,
        folder: &str,
        filter: Option<&str>,
        counts: bool,
    ) -> Result<Vec<SchemaNode>> {
        // Routine folders live in information_schema.routines (not .tables) and
        // their leaves have no children — clicking one opens its DDL in Structure.
        if folder == "procedures" || folder == "functions" {
            return self.routines_in_folder(cfg, db, folder, filter).await;
        }
        // Triggers live in information_schema.triggers; leaves open their DDL.
        if folder == "triggers" {
            return self.triggers_in_folder(cfg, db, filter).await;
        }
        let (table_type, kind, seg) = match folder {
            "tables" => ("BASE TABLE", NodeKind::Table, "table"),
            "views" => ("VIEW", NodeKind::View, "view"),
            other => return Err(types::invalid(format!("unknown folder: {other}"))),
        };
        let pool = self.pool(cfg).await?;
        // The db node only carries `db:<n>`, not the folder; build children off
        // a clean db path so ids are `db:<n>/<seg>:<name>`.
        let db_path = NodePath::parse(&format!("db:{db}"));
        let name_filter = filter.filter(|f| !f.is_empty()).map(|f| format!("%{f}%"));
        if counts {
            // Single catalog query fetches both table names AND InnoDB row-count
            // estimates in 1 RTT instead of 2 sequential queries.
            let sql = if name_filter.is_some() {
                "SELECT CAST(table_name AS CHAR), CAST(table_rows AS SIGNED) \
                 FROM information_schema.tables \
                 WHERE table_schema = ? AND table_type = ? \
                 AND LOWER(CAST(table_name AS CHAR)) LIKE LOWER(?) \
                 ORDER BY table_name"
            } else {
                "SELECT CAST(table_name AS CHAR), CAST(table_rows AS SIGNED) \
                 FROM information_schema.tables \
                 WHERE table_schema = ? AND table_type = ? ORDER BY table_name"
            };
            let rows: Vec<(String, Option<i64>)> = if let Some(pat) = name_filter {
                sqlx::query_as(sql)
                    .bind(db)
                    .bind(table_type)
                    .bind(pat)
                    .fetch_all(&pool)
                    .await
            } else {
                sqlx::query_as(sql)
                    .bind(db)
                    .bind(table_type)
                    .fetch_all(&pool)
                    .await
            }
            .map_err(types::upstream)?;
            return Ok(rows
                .into_iter()
                .map(|(name, est)| {
                    SchemaNode::new(db_path.child(seg, &name).to_id(), &name, kind)
                        .expandable()
                        .with_detail(compact_count(est.unwrap_or(0)))
                })
                .collect());
        }
        // List by NAME only when `counts` is false: avoids computing InnoDB
        // row-count statistics when expanding a database on big servers.
        let sql = if name_filter.is_some() {
            "SELECT CAST(table_name AS CHAR) FROM information_schema.tables \
             WHERE table_schema = ? AND table_type = ? \
             AND LOWER(CAST(table_name AS CHAR)) LIKE LOWER(?) \
             ORDER BY table_name"
        } else {
            "SELECT CAST(table_name AS CHAR) FROM information_schema.tables \
             WHERE table_schema = ? AND table_type = ? ORDER BY table_name"
        };
        let rows: Vec<(String,)> = if let Some(pat) = name_filter {
            sqlx::query_as(sql)
                .bind(db)
                .bind(table_type)
                .bind(pat)
                .fetch_all(&pool)
                .await
        } else {
            sqlx::query_as(sql)
                .bind(db)
                .bind(table_type)
                .fetch_all(&pool)
                .await
        }
        .map_err(types::upstream)?;
        Ok(rows
            .into_iter()
            .map(|(name,)| {
                SchemaNode::new(db_path.child(seg, &name).to_id(), &name, kind).expandable()
            })
            .collect())
    }

    /// List stored procedures / functions in a database (the `Procedures` /
    /// `Functions` tree folders), with an optional case-insensitive substring
    /// filter. Leaves are NOT expandable — a routine has no child nodes; clicking
    /// one opens its parameters + DDL in the Structure view.
    async fn routines_in_folder(
        &self,
        cfg: &ResolvedConfig,
        db: &str,
        folder: &str,
        filter: Option<&str>,
    ) -> Result<Vec<SchemaNode>> {
        let (routine_type, kind, seg) = match folder {
            "procedures" => ("PROCEDURE", NodeKind::Procedure, "procedure"),
            "functions" => ("FUNCTION", NodeKind::Function, "function"),
            other => return Err(types::invalid(format!("unknown routine folder: {other}"))),
        };
        let pool = self.pool(cfg).await?;
        // CAST text → CHAR (MySQL 8 returns information_schema text as VARBINARY).
        let (sql, name_filter): (&str, Option<String>) = match filter {
            Some(f) if !f.is_empty() => (
                "SELECT CAST(routine_name AS CHAR) FROM information_schema.routines \
                 WHERE routine_schema = ? AND routine_type = ? \
                 AND LOWER(CAST(routine_name AS CHAR)) LIKE LOWER(?) \
                 ORDER BY routine_name",
                Some(format!("%{f}%")),
            ),
            _ => (
                "SELECT CAST(routine_name AS CHAR) FROM information_schema.routines \
                 WHERE routine_schema = ? AND routine_type = ? ORDER BY routine_name",
                None,
            ),
        };
        let rows: Vec<(String,)> = if let Some(pat) = name_filter {
            sqlx::query_as(sql)
                .bind(db)
                .bind(routine_type)
                .bind(pat)
                .fetch_all(&pool)
                .await
        } else {
            sqlx::query_as(sql)
                .bind(db)
                .bind(routine_type)
                .fetch_all(&pool)
                .await
        }
        .map_err(types::upstream)?;
        let db_path = NodePath::parse(&format!("db:{db}"));
        Ok(rows
            .into_iter()
            .map(|(name,)| SchemaNode::new(db_path.child(seg, &name).to_id(), name, kind))
            .collect())
    }

    async fn indexes_of(
        &self,
        pool: &sqlx::MySqlPool,
        db: &str,
        table: &str,
    ) -> Result<Vec<IndexDef>> {
        let sql = format!("SHOW INDEX FROM `{}`.`{}`", esc_ident(db), esc_ident(table));
        let rows = match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(pool)
            .await
        {
            Ok(rows) => rows,
            // Views and permission edge-cases: no indexes rather than a hard error.
            Err(_) => return Ok(Vec::new()),
        };
        // Preserve first-seen order of Key_name, columns ordered by Seq_in_index.
        let mut order: Vec<String> = Vec::new();
        #[allow(clippy::type_complexity)]
        let mut by_name: std::collections::HashMap<
            String,
            (bool, Option<String>, Vec<(i64, String)>),
        > = std::collections::HashMap::new();
        for row in rows {
            let key_name: String = row.try_get("Key_name").unwrap_or_default();
            let non_unique: i64 = try_get_int(&row, "Non_unique").unwrap_or(1);
            let seq: i64 = try_get_int(&row, "Seq_in_index").unwrap_or(0);
            let col: String = row.try_get("Column_name").unwrap_or_default();
            let index_type: Option<String> = row.try_get("Index_type").ok();
            let entry = by_name.entry(key_name.clone()).or_insert_with(|| {
                order.push(key_name.clone());
                (non_unique == 0, index_type, Vec::new())
            });
            entry.2.push((seq, col));
        }
        let mut indexes = Vec::with_capacity(order.len());
        for name in order {
            if let Some((unique, method, mut cols)) = by_name.remove(&name) {
                cols.sort_by_key(|(seq, _)| *seq);
                indexes.push(IndexDef {
                    name,
                    columns: cols.into_iter().map(|(_, c)| c).collect(),
                    unique,
                    method,
                    definition: None,
                });
            }
        }
        Ok(indexes)
    }

    async fn foreign_keys_of(
        &self,
        pool: &sqlx::MySqlPool,
        db: &str,
        table: &str,
    ) -> Result<Vec<ForeignKey>> {
        // key_column_usage already carries referenced_table_name /
        // referenced_column_name for FK constraints (NULL for PK/UNIQUE).
        // Skipping the unused referential_constraints join avoids a secondary
        // data-dictionary scan. Order by position for composite keys.
        let rows: Vec<FkRow> = sqlx::query_as(
            "SELECT CAST(kcu.constraint_name AS CHAR) AS constraint_name, \
                    CAST(kcu.column_name AS CHAR) AS column_name, \
                    CAST(kcu.referenced_table_schema AS CHAR) AS referenced_table_schema, \
                    CAST(kcu.referenced_table_name AS CHAR) AS referenced_table_name, \
                    CAST(kcu.referenced_column_name AS CHAR) AS referenced_column_name \
             FROM information_schema.key_column_usage kcu \
             WHERE kcu.table_schema = ? AND kcu.table_name = ? \
               AND kcu.referenced_table_name IS NOT NULL \
             ORDER BY kcu.constraint_name, kcu.ordinal_position",
        )
        .bind(db)
        .bind(table)
        .fetch_all(pool)
        .await
        .map_err(types::upstream)?;

        let mut order: Vec<String> = Vec::new();
        let mut by_name: std::collections::HashMap<String, ForeignKey> =
            std::collections::HashMap::new();
        for r in rows {
            let entry = by_name.entry(r.constraint_name.clone()).or_insert_with(|| {
                order.push(r.constraint_name.clone());
                ForeignKey {
                    name: r.constraint_name.clone(),
                    columns: Vec::new(),
                    ref_table: r.referenced_table_name.clone().unwrap_or_default(),
                    ref_columns: Vec::new(),
                    ref_schema: r.referenced_table_schema.clone(),
                }
            });
            entry.columns.push(r.column_name);
            if let Some(rc) = r.referenced_column_name {
                entry.ref_columns.push(rc);
            }
        }
        Ok(order
            .into_iter()
            .filter_map(|n| by_name.remove(&n))
            .collect())
    }

    async fn show_create(
        &self,
        pool: &sqlx::MySqlPool,
        db: &str,
        table: &str,
        is_view: bool,
    ) -> Result<String> {
        let kw = if is_view { "VIEW" } else { "TABLE" };
        let sql = format!(
            "SHOW CREATE {kw} `{}`.`{}`",
            esc_ident(db),
            esc_ident(table)
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_one(pool)
            .await
            .map_err(types::upstream)?;
        // The DDL is the 2nd column for tables; for views it's "Create View"
        // (also the 2nd column). Read by index for robustness.
        let ddl: String = row.try_get(1).map_err(types::upstream)?;
        Ok(ddl)
    }

    /// Structure of a stored procedure / function: its parameters (mapped into the
    /// [`ColumnDef`] shape the Structure view already renders — labelled
    /// "Parameters" in the UI) plus the full `SHOW CREATE` DDL.
    async fn routine_detail(&self, cfg: &ResolvedConfig, path: &NodePath) -> Result<ObjectDetail> {
        let db = path
            .get("db")
            .ok_or_else(|| types::invalid("routine_detail: path has no database segment"))?
            .to_string();
        let (name, is_function, kind) = if let Some(n) = path.get("function") {
            (n.to_string(), true, NodeKind::Function)
        } else {
            let n = path
                .get("procedure")
                .ok_or_else(|| types::invalid("routine_detail: path has no routine segment"))?;
            (n.to_string(), false, NodeKind::Procedure)
        };
        let pool = self.pool(cfg).await?;

        // Parameters, in declaration order. For a FUNCTION, ordinal_position 0 is
        // the RETURN type (no name / mode). CAST(... AS SIGNED/CHAR) so sqlx
        // decodes ordinal as i64 and the text columns as String (MySQL 8 returns
        // information_schema text as VARBINARY).
        let param_rows: Vec<RoutineParamRow> = sqlx::query_as(
            "SELECT CAST(ordinal_position AS SIGNED) AS ordinal_position, \
                    CAST(parameter_mode AS CHAR) AS parameter_mode, \
                    CAST(parameter_name AS CHAR) AS parameter_name, \
                    CAST(dtd_identifier AS CHAR) AS dtd_identifier \
             FROM information_schema.parameters \
             WHERE specific_schema = ? AND specific_name = ? \
             ORDER BY ordinal_position",
        )
        .bind(&db)
        .bind(&name)
        .fetch_all(&pool)
        .await
        .unwrap_or_default();

        let mut columns = Vec::with_capacity(param_rows.len());
        for p in param_rows {
            let is_return = p.ordinal_position == 0; // function return value
            columns.push(ColumnDef {
                name: if is_return {
                    "(return)".to_string()
                } else {
                    p.parameter_name.unwrap_or_default()
                },
                data_type: p.dtd_identifier.unwrap_or_default(),
                nullable: true,
                default: None,
                key: None,
                extra: if is_return {
                    Some("RETURNS".to_string())
                } else {
                    p.parameter_mode.filter(|s| !s.is_empty())
                },
                comment: None,
                collation: None,
            });
        }

        // `.ok().flatten()`: a hard error (routine dropped concurrently, or SHOW
        // CREATE itself denied) OR a NULL "Create …" column (definer privilege
        // missing) both collapse to `None` → the UI shows a privilege hint.
        let ddl = self
            .show_create_routine(&pool, &db, &name, is_function)
            .await
            .ok()
            .flatten();

        let mut detail = ObjectDetail::new(name, kind);
        detail.columns = columns;
        detail.ddl = ddl;
        Ok(detail)
    }

    /// `SHOW CREATE PROCEDURE|FUNCTION` DDL. Unlike `SHOW CREATE TABLE`, the DDL
    /// here is the **3rd** column ("Create Procedure"/"Create Function"), read by
    /// index for robustness. Returns `Ok(None)` when that column is NULL — MySQL
    /// blanks it (rather than erroring) when the account lacks the privilege to
    /// view the routine's definition (`SHOW_ROUTINE` / SELECT on the routine).
    async fn show_create_routine(
        &self,
        pool: &sqlx::MySqlPool,
        db: &str,
        name: &str,
        is_function: bool,
    ) -> Result<Option<String>> {
        let kw = if is_function { "FUNCTION" } else { "PROCEDURE" };
        let sql = format!("SHOW CREATE {kw} `{}`.`{}`", esc_ident(db), esc_ident(name));
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_one(pool)
            .await
            .map_err(types::upstream)?;
        let ddl: Option<String> = row.try_get(2).map_err(types::upstream)?;
        Ok(ddl)
    }

    /// List a database's triggers (the `Triggers` tree folder), optional
    /// case-insensitive substring filter. Leaves aren't expandable — clicking one
    /// opens its event/timing/table + DDL in Structure.
    async fn triggers_in_folder(
        &self,
        cfg: &ResolvedConfig,
        db: &str,
        filter: Option<&str>,
    ) -> Result<Vec<SchemaNode>> {
        let pool = self.pool(cfg).await?;
        let (sql, name_filter): (&str, Option<String>) = match filter {
            Some(f) if !f.is_empty() => (
                "SELECT CAST(trigger_name AS CHAR) FROM information_schema.triggers \
                 WHERE trigger_schema = ? \
                 AND LOWER(CAST(trigger_name AS CHAR)) LIKE LOWER(?) \
                 ORDER BY trigger_name",
                Some(format!("%{f}%")),
            ),
            _ => (
                "SELECT CAST(trigger_name AS CHAR) FROM information_schema.triggers \
                 WHERE trigger_schema = ? ORDER BY trigger_name",
                None,
            ),
        };
        let rows: Vec<(String,)> = if let Some(pat) = name_filter {
            sqlx::query_as(sql)
                .bind(db)
                .bind(pat)
                .fetch_all(&pool)
                .await
        } else {
            sqlx::query_as(sql).bind(db).fetch_all(&pool).await
        }
        .map_err(types::upstream)?;
        let db_path = NodePath::parse(&format!("db:{db}"));
        Ok(rows
            .into_iter()
            .map(|(name,)| {
                SchemaNode::new(
                    db_path.child("trigger", &name).to_id(),
                    name,
                    NodeKind::Trigger,
                )
            })
            .collect())
    }

    /// Trigger structure: its event/timing/table metadata (in `extra`) plus the
    /// full `SHOW CREATE TRIGGER` DDL.
    async fn trigger_detail(&self, cfg: &ResolvedConfig, path: &NodePath) -> Result<ObjectDetail> {
        let db = path
            .get("db")
            .ok_or_else(|| types::invalid("trigger_detail: path has no database segment"))?
            .to_string();
        let name = path
            .get("trigger")
            .ok_or_else(|| types::invalid("trigger_detail: path has no trigger segment"))?
            .to_string();
        let pool = self.pool(cfg).await?;
        let meta: Option<TriggerRow> = sqlx::query_as(
            "SELECT CAST(event_manipulation AS CHAR) AS event_manipulation, \
                    CAST(action_timing AS CHAR) AS action_timing, \
                    CAST(event_object_table AS CHAR) AS event_object_table \
             FROM information_schema.triggers \
             WHERE trigger_schema = ? AND trigger_name = ?",
        )
        .bind(&db)
        .bind(&name)
        .fetch_optional(&pool)
        .await
        .map_err(types::upstream)?;

        // `.ok().flatten()`: a hard error or a NULL definition (privilege missing)
        // both collapse to `None`.
        let ddl = self
            .show_create_trigger(&pool, &db, &name)
            .await
            .ok()
            .flatten();

        let mut detail = ObjectDetail::new(name, NodeKind::Trigger);
        if let Some(m) = meta {
            detail.extra = serde_json::json!({
                "timing": m.action_timing,
                "event": m.event_manipulation,
                "table": m.event_object_table,
            });
        }
        detail.ddl = ddl;
        Ok(detail)
    }

    /// `SHOW CREATE TRIGGER` DDL (the "SQL Original Statement" column, index 2).
    /// `SHOW CREATE TRIGGER` resolves against the default database, so we `USE`
    /// the trigger's schema on a scratch connection first. Returns `Ok(None)` when
    /// the definition column is NULL (definer privilege missing).
    async fn show_create_trigger(
        &self,
        pool: &sqlx::MySqlPool,
        db: &str,
        name: &str,
    ) -> Result<Option<String>> {
        let mut conn = acquire(pool).await?;
        (&mut *conn)
            .execute(sqlx::raw_sql(sqlx::AssertSqlSafe(use_db_sql(db))))
            .await
            .map_err(types::upstream)?;
        let sql = format!("SHOW CREATE TRIGGER `{}`", esc_ident(name));
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_one(&mut *conn)
            .await
            .map_err(types::upstream)?;
        let ddl: Option<String> = row.try_get(2).map_err(types::upstream)?;
        Ok(ddl)
    }
}

// --- Connection -------------------------------------------------------------

impl MysqlDriver {
    /// Get (or lazily build) the cached completion snapshot for `(connection, db)`.
    /// Built once and reused until refresh; a connection failure yields an empty
    /// snapshot cached for `COMPLETION_NEGATIVE_TTL` (retried after that, or on refresh).
    async fn completion_snapshot(
        &self,
        cfg: &ResolvedConfig,
        db: &str,
    ) -> std::sync::Arc<crate::complete::SchemaSnapshot> {
        // Single-flight + negatively cached: a failed build is remembered
        // briefly instead of re-introspecting on every completion request.
        self.completions
            .snapshot_or_build(&cfg.cache_key(), db, || {
                self.build_completion_snapshot(cfg, db)
            })
            .await
    }

    /// Introspect ONLY catalog names (`schemata`, `tables`, `routines`) into a
    /// lightweight [`SchemaSnapshot`]. Columns and index ranks are fetched
    /// lazily only for selected in-scope tables so table-name suggestions never
    /// download or cache wide-catalog column metadata.
    async fn build_completion_snapshot(
        &self,
        cfg: &ResolvedConfig,
        db: &str,
    ) -> Option<crate::complete::SchemaSnapshot> {
        use crate::complete::{ObjKind, ObjectSnap, RoutineSnap, SchemaSnapshot};

        let pool = self.pool(cfg).await.ok()?;

        // No db scope ⇒ only the (cheap) database list is needed.
        if db.is_empty() {
            let databases: Vec<String> = sqlx::query_as::<_, (String,)>(
                "SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata ORDER BY schema_name",
            )
            .fetch_all(&pool)
            .await
            .ok()?
            .into_iter()
            .map(|(d,)| d)
            .collect();
            return Some(SchemaSnapshot {
                databases,
                objects: Vec::new(),
                routines: Vec::new(),
            });
        }

        // Three lightweight catalog-name queries (at most 3 concurrent queries,
        // leaving half the pool free for user queries).
        let (databases, tables, routines_raw) = tokio::join!(
            sqlx::query_as::<_, (String,)>(
                "SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata ORDER BY schema_name",
            )
            .fetch_all(&pool),
            sqlx::query_as::<_, (String, String)>(
                "SELECT CAST(table_name AS CHAR), table_type FROM information_schema.tables \
                 WHERE table_schema = ? ORDER BY table_name",
            )
            .bind(db)
            .fetch_all(&pool),
            sqlx::query_as::<_, (String, String)>(
                "SELECT CAST(routine_name AS CHAR), CAST(routine_type AS CHAR) \
                 FROM information_schema.routines WHERE routine_schema = ? ORDER BY routine_name",
            )
            .bind(db)
            .fetch_all(&pool),
        );

        let databases: Vec<String> = databases.ok()?.into_iter().map(|(d,)| d).collect();
        let objects: Vec<ObjectSnap> = tables
            .unwrap_or_default()
            .into_iter()
            .map(|(name, ttype)| ObjectSnap {
                name,
                kind: if ttype.eq_ignore_ascii_case("VIEW") {
                    ObjKind::View
                } else {
                    ObjKind::Table
                },
                fields: Vec::new(),
            })
            .collect();
        let routines: Vec<RoutineSnap> = routines_raw
            .unwrap_or_default()
            .into_iter()
            .map(|(name, rtype)| RoutineSnap {
                name,
                is_function: rtype.eq_ignore_ascii_case("FUNCTION"),
            })
            .collect();

        Some(SchemaSnapshot {
            databases,
            objects,
            routines,
        })
    }

    /// Build a column-completion snapshot for ONLY the tables referenced by
    /// `sql_ctx`, pulling cached per-table field lists and batch-fetching missing
    /// tables' columns + index ranks from `information_schema` (never the whole
    /// database catalog).
    async fn completion_column_snapshot(
        &self,
        cfg: &ResolvedConfig,
        db: &str,
        sql_ctx: &crate::complete::sql::SqlCtx,
        names_snap: &crate::complete::SchemaSnapshot,
    ) -> crate::complete::SchemaSnapshot {
        use crate::complete::{FieldSnap, ObjKind, ObjectSnap, Rank, SchemaSnapshot};

        let cache_key = cfg.cache_key();
        let mut target_names: Vec<String> = Vec::new();
        let push_target = |raw: &str, out: &mut Vec<String>| {
            let resolved = names_snap
                .object(raw)
                .map(|o| o.name.clone())
                .unwrap_or_else(|| raw.to_string());
            if !out.iter().any(|x| x.eq_ignore_ascii_case(&resolved)) {
                out.push(resolved);
            }
        };
        if let crate::complete::sql::SqlExpect::Column { qualifier: Some(q) } = &sql_ctx.expect {
            let resolved_q = sql_ctx
                .tables
                .iter()
                .find(|t| {
                    t.alias
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(q))
                        || t.name.eq_ignore_ascii_case(q)
                })
                .map(|t| t.name.as_str())
                .unwrap_or(q.as_str());
            push_target(resolved_q, &mut target_names);
        } else {
            for t in &sql_ctx.tables {
                push_target(&t.name, &mut target_names);
            }
        }
        target_names.truncate(16);

        // No FROM tables in scope yet: reuse cached tables or a small bounded sample.
        if target_names.is_empty() {
            let cached = self.completions.cached_fields_for_db(&cache_key, db, 16);
            if !cached.is_empty() {
                return SchemaSnapshot {
                    databases: names_snap.databases.clone(),
                    objects: cached
                        .into_iter()
                        .map(|(name, fields)| ObjectSnap {
                            name,
                            kind: ObjKind::Table,
                            fields: (*fields).clone(),
                        })
                        .collect(),
                    routines: Vec::new(),
                };
            }
            for o in names_snap.objects.iter().take(6) {
                target_names.push(o.name.clone());
            }
        }

        let mut objects: Vec<ObjectSnap> = Vec::with_capacity(target_names.len());
        let mut missing: Vec<String> = Vec::new();
        for name in &target_names {
            if let Some(fields) = self.completions.get_fields(&cache_key, db, name) {
                let kind = names_snap
                    .object(name)
                    .map(|o| o.kind)
                    .unwrap_or(ObjKind::Table);
                objects.push(ObjectSnap {
                    name: name.clone(),
                    kind,
                    fields: (*fields).clone(),
                });
            } else if names_snap.objects.is_empty() || names_snap.object(name).is_some() {
                missing.push(name.clone());
            }
        }

        if !missing.is_empty() {
            if let Ok(pool) = self.pool(cfg).await {
                let mut col_qb = sqlx::QueryBuilder::<sqlx::MySql>::new(
                    "SELECT CAST(table_name AS CHAR), CAST(column_name AS CHAR), CAST(column_type AS CHAR) \
                     FROM information_schema.columns WHERE table_schema = ",
                );
                col_qb.push_bind(db).push(" AND table_name IN (");
                let mut sep = col_qb.separated(", ");
                for name in &missing {
                    sep.push_bind(name.as_str());
                }
                col_qb.push(") ORDER BY table_name, ordinal_position");

                let mut stat_qb = sqlx::QueryBuilder::<sqlx::MySql>::new(
                    "SELECT CAST(table_name AS CHAR), CAST(column_name AS CHAR), \
                     CAST(index_name AS CHAR), non_unique FROM information_schema.statistics \
                     WHERE table_schema = ",
                );
                stat_qb.push_bind(db).push(" AND table_name IN (");
                let mut sep = stat_qb.separated(", ");
                for name in &missing {
                    sep.push_bind(name.as_str());
                }
                stat_qb.push(")");

                let (cols_res, stats_res) = tokio::join!(
                    col_qb
                        .build_query_as::<(String, String, String)>()
                        .fetch_all(&pool),
                    stat_qb
                        .build_query_as::<(String, String, String, i64)>()
                        .fetch_all(&pool),
                );
                let mut rank: HashMap<(String, String), Rank> = HashMap::new();
                for (t, c, idx, non_unique) in stats_res.unwrap_or_default() {
                    let r = if idx.eq_ignore_ascii_case("PRIMARY") {
                        Rank::Pk
                    } else if non_unique == 0 {
                        Rank::Unique
                    } else {
                        Rank::Index
                    };
                    let key = (t.to_ascii_lowercase(), c.to_ascii_lowercase());
                    let entry = rank.entry(key).or_insert(r);
                    if crate::complete::rank_strength(r) > crate::complete::rank_strength(*entry) {
                        *entry = r;
                    }
                }
                let mut by_table: HashMap<String, Vec<FieldSnap>> = HashMap::new();
                for (t, c, ty) in cols_res.unwrap_or_default() {
                    let key = (t.to_ascii_lowercase(), c.to_ascii_lowercase());
                    let r = rank.get(&key).copied().unwrap_or(Rank::Plain);
                    by_table
                        .entry(t.to_ascii_lowercase())
                        .or_default()
                        .push(FieldSnap::new(c, Some(ty), r));
                }
                for name in missing {
                    let fields = by_table
                        .remove(&name.to_ascii_lowercase())
                        .unwrap_or_default();
                    let ttl = if fields.is_empty() {
                        crate::complete::COMPLETION_NEGATIVE_TTL
                    } else {
                        crate::complete::COMPLETION_TTL
                    };
                    self.completions
                        .put_fields_ttl(&cache_key, db, &name, fields.clone(), ttl);
                    let kind = names_snap
                        .object(&name)
                        .map(|o| o.kind)
                        .unwrap_or(ObjKind::Table);
                    objects.push(ObjectSnap { name, kind, fields });
                }
            }
        }

        SchemaSnapshot {
            databases: names_snap.databases.clone(),
            objects,
            routines: Vec::new(),
        }
    }

    /// Get (or lazily build + cache) the pool for `cfg`. The cache is keyed by
    /// [`ResolvedConfig::cache_key`], so any session-affecting difference
    /// (endpoint/creds/db/TLS/timezone) gets its own pool. A `MySqlPool` clone
    /// is an `Arc` bump, so callers get a cheap handle to a shared pool and the
    /// expensive handshake is paid once. Initializers serialize only their own
    /// key; unrelated warm pools never wait for this handshake.
    async fn pool(&self, cfg: &ResolvedConfig) -> Result<sqlx::MySqlPool> {
        let key = cfg.cache_key();
        let nbe_cache = std::sync::Arc::clone(&self.no_backslash_escapes);
        let nbe_key = key.clone();
        self.pools
            .get_or_try_init(
                key,
                cfg.lifecycle.as_ref(),
                |_| true,
                build_pool(cfg, Some((nbe_cache, nbe_key))),
            )
            .await
    }

    /// Pool keyed by `(cache_key, has_default_db)`: queries with `db == None`
    /// (e.g. `SELECT * FROM db.tbl`) use a dedicated no-default-db sub-pool so
    /// they never pick up a session tainted by an earlier `USE <db>` and never
    /// close+reconnect warm SSH MySQL connections.
    async fn pool_for_scope(
        &self,
        cfg: &ResolvedConfig,
        db: Option<&str>,
    ) -> Result<sqlx::MySqlPool> {
        if db.is_some() {
            return self.pool(cfg).await;
        }
        let base_key = cfg.cache_key();
        let pool_key = format!("{base_key}\0no_db");
        let nbe_cache = std::sync::Arc::clone(&self.no_backslash_escapes);
        self.pools
            .get_or_try_init(
                pool_key,
                cfg.lifecycle.as_ref(),
                |_| true,
                build_pool(cfg, Some((nbe_cache, base_key))),
            )
            .await
    }
}

type NoBackslashCache = std::sync::Arc<std::sync::Mutex<HashMap<String, bool>>>;

/// Build a fresh `MySqlPool` from a resolved config. Never called directly by
/// the driver methods — they go through [`MysqlDriver::pool`] for caching.
async fn build_pool(
    cfg: &ResolvedConfig,
    no_backslash_cache: Option<(NoBackslashCache, String)>,
) -> Result<sqlx::MySqlPool> {
    let mut opts = MySqlConnectOptions::new().host(&cfg.host).port(cfg.port);
    if let Some(user) = cfg.user.as_deref().filter(|s| !s.is_empty()) {
        opts = opts.username(user);
    }
    if let Some(password) = cfg.password.as_deref() {
        opts = opts.password(password);
    }
    if let Some(db) = cfg.database.as_deref().filter(|s| !s.is_empty()) {
        opts = opts.database(db);
    }

    // TLS. When verification is on, verify the HOSTNAME too (VerifyIdentity) —
    // VerifyCa alone accepts any CA-signed cert for a different host (MITM).
    // Exception: through an SSH tunnel the TCP endpoint is 127.0.0.1 (the
    // cert's name can never match), and an explicit `tls.server_name` override
    // has no sqlx surface to honour — both keep chain-only verification.
    let hostname_checkable = cfg.param_str("__tunnel_host").is_none()
        && cfg
            .tls
            .server_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .is_none();
    let ssl_mode = match cfg.tls.mode {
        types::TlsMode::Disabled => MySqlSslMode::Disabled,
        types::TlsMode::Preferred => MySqlSslMode::Preferred,
        types::TlsMode::Required => {
            if cfg.tls.verify && hostname_checkable {
                MySqlSslMode::VerifyIdentity
            } else if cfg.tls.verify {
                MySqlSslMode::VerifyCa
            } else {
                MySqlSslMode::Required
            }
        }
    };
    opts = opts.ssl_mode(ssl_mode);

    if cfg.tls.enabled() {
        let files = TlsFiles::materialize(&cfg.tls)?;
        if let Some(ca) = files.ca {
            opts = opts.ssl_ca(ca);
        }
        if let Some(cert) = files.client_cert {
            opts = opts.ssl_client_cert(cert);
        }
        if let Some(key) = files.client_key {
            opts = opts.ssl_client_key(key);
        }
    }

    // Align the session time zone (default UTC) so TIMESTAMP values and NOW()
    // render in the user's configured zone — "see values as actually treated".
    let tz = mysql_session_tz(cfg);
    let setup_mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
        ConnectSetupMode::Combined as u8,
    ));
    MySqlPoolOptions::new()
        .max_connections(POOL_MAX_CONNECTIONS)
        .idle_timeout(POOL_IDLE_TIMEOUT)
        .acquire_timeout(POOL_ACQUIRE_TIMEOUT)
        .test_before_acquire(false)
        .before_acquire(|conn, meta| {
            Box::pin(async move {
                if meta.idle_for > PING_IF_IDLE_FOR {
                    sqlx::Connection::ping(conn).await?;
                }
                Ok(true)
            })
        })
        .after_connect(move |conn, _meta| {
            let setup = connect_setup_sql(&tz);
            let [tz_stmt, stats_stmt] = connect_setup_fallback_sql(&tz);
            let setup_mode = std::sync::Arc::clone(&setup_mode);
            let no_backslash_cache = no_backslash_cache.clone();
            Box::pin(async move {
                // ONE round trip, unprepared (COM_QUERY): both settings in a
                // single statement (with `/*!80000 ... */` so MySQL < 8.0
                // ignores the stats variable in 1 RTT). On MariaDB (10/11 >=
                // 8.0, lacks `information_schema_stats_expiry`) or servers
                // without tz tables, specialize the pool mode from the MySQL
                // error number so we don't retry the unsupported variable or
                // pay multiple RTTs on connections 2..N.
                match ConnectSetupMode::load(&setup_mode) {
                    ConnectSetupMode::Combined => {
                        if let Err(err) = sqlx::raw_sql(sqlx::AssertSqlSafe(setup.as_str()))
                            .execute(&mut *conn)
                            .await
                        {
                            match mysql_error_number(&err) {
                                Some(ER_UNKNOWN_SYSTEM_VARIABLE) => {
                                    match sqlx::raw_sql(sqlx::AssertSqlSafe(tz_stmt.as_str()))
                                        .execute(&mut *conn)
                                        .await
                                    {
                                        Ok(_) => {
                                            ConnectSetupMode::TimeZoneOnly.store(&setup_mode);
                                        }
                                        Err(e) if e.as_database_error().is_some() => {
                                            ConnectSetupMode::None.store(&setup_mode);
                                        }
                                        Err(_) => {}
                                    }
                                }
                                Some(ER_UNKNOWN_TIME_ZONE) => {
                                    match sqlx::raw_sql(sqlx::AssertSqlSafe(stats_stmt.as_str()))
                                        .execute(&mut *conn)
                                        .await
                                    {
                                        Ok(_) => {
                                            ConnectSetupMode::StatsExpiryOnly.store(&setup_mode);
                                        }
                                        Err(e) if e.as_database_error().is_some() => {
                                            ConnectSetupMode::None.store(&setup_mode);
                                        }
                                        Err(_) => {}
                                    }
                                }
                                Some(_) => {
                                    let tz_ok =
                                        sqlx::raw_sql(sqlx::AssertSqlSafe(tz_stmt.as_str()))
                                            .execute(&mut *conn)
                                            .await
                                            .is_ok();
                                    let stats_ok =
                                        sqlx::raw_sql(sqlx::AssertSqlSafe(stats_stmt.as_str()))
                                            .execute(&mut *conn)
                                            .await
                                            .is_ok();
                                    match (tz_ok, stats_ok) {
                                        (true, false) => {
                                            ConnectSetupMode::TimeZoneOnly.store(&setup_mode);
                                        }
                                        (false, true) => {
                                            ConnectSetupMode::StatsExpiryOnly.store(&setup_mode);
                                        }
                                        (false, false) => {
                                            ConnectSetupMode::None.store(&setup_mode);
                                        }
                                        (true, true) => {}
                                    }
                                }
                                None => {
                                    // Transient / non-SQL error: keep `Combined`
                                    // intact and fall back best-effort.
                                    for stmt in [tz_stmt, stats_stmt] {
                                        let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.as_str()))
                                            .execute(&mut *conn)
                                            .await;
                                    }
                                }
                            }
                        }
                    }
                    ConnectSetupMode::TimeZoneOnly => {
                        let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(tz_stmt.as_str()))
                            .execute(&mut *conn)
                            .await;
                    }
                    ConnectSetupMode::StatsExpiryOnly => {
                        let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(stats_stmt.as_str()))
                            .execute(&mut *conn)
                            .await;
                    }
                    ConnectSetupMode::None => {}
                }
                // Neither setup statement applies here: autocommit on its own.
                if ConnectSetupMode::load(&setup_mode) == ConnectSetupMode::None {
                    let _ = sqlx::raw_sql(AUTOCOMMIT_SQL).execute(&mut *conn).await;
                }
                // Record NO_BACKSLASH_ESCAPES from MySQL wire SERVER_STATUS flags
                // (0 extra RTTs) so GET /db/capabilities answers from RAM.
                if let Some((cache, key)) = no_backslash_cache {
                    cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(key, conn.no_backslash_escapes());
                }
                Ok(())
            })
        })
        .connect_with(opts)
        .await
        .map_err(types::upstream)
}

const ER_UNKNOWN_SYSTEM_VARIABLE: u16 = 1193;
const ER_UNKNOWN_TIME_ZONE: u16 = 1298;

/// Pool-wide memo of which `after_connect` `SET` statements the target server
/// accepts, learned from the first SQL error so connections 2..N stay 1 RTT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum ConnectSetupMode {
    Combined = 0,
    TimeZoneOnly = 1,
    StatsExpiryOnly = 2,
    None = 3,
}

impl ConnectSetupMode {
    fn load(slot: &std::sync::atomic::AtomicU8) -> Self {
        match slot.load(std::sync::atomic::Ordering::Relaxed) {
            1 => Self::TimeZoneOnly,
            2 => Self::StatsExpiryOnly,
            3 => Self::None,
            _ => Self::Combined,
        }
    }

    fn store(self, slot: &std::sync::atomic::AtomicU8) {
        slot.store(self as u8, std::sync::atomic::Ordering::Relaxed);
    }
}

fn mysql_error_number(err: &sqlx::Error) -> Option<u16> {
    err.as_database_error()?
        .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
        .map(sqlx::mysql::MySqlDatabaseError::number)
}

/// The MySQL `SET time_zone` value for a connection. Defaults to UTC
/// (`+00:00`); `UTC` is normalized to the offset form, anything else (offset
/// like `+03:00` or a named zone) is passed through.
/// The per-connection session setup as ONE statement (one round trip): the
/// session time zone plus cached `information_schema` statistics (avoids the
/// expensive per-table stats recomputation that slows the tree on big servers).
/// Escape a MySQL single-quoted string literal safely for both default
/// (`NO_BACKSLASH_ESCAPES=OFF`) and ANSI modes: escape `\` before `'`.
fn escape_mysql_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "''")
}

/// Every setup statement also forces `autocommit = 1` (C-007): on a server
/// whose default is `autocommit=0` a plain `UPDATE` otherwise opened a
/// transaction nobody committed, and the pooled session kept its locks until
/// the idle close rolled the change back. Connect time only, never on
/// checkout (that could commit a user's open transaction).
const AUTOCOMMIT_SQL: &str = "SET autocommit = 1";

fn connect_setup_sql(tz: &str) -> String {
    // Versioned comment: MySQL 8.0+ sets both variables in 1 RTT; MySQL < 8.0
    // skips the comment and sets `time_zone` in 1 RTT without failing.
    format!(
        "{AUTOCOMMIT_SQL}, time_zone = '{}' /*!80000 , SESSION information_schema_stats_expiry = 86400 */",
        escape_mysql_str(tz)
    )
}

/// The same settings one per statement — used only when the combined `SET`
/// failed (MySQL applies a multi-assignment `SET` all-or-nothing).
fn connect_setup_fallback_sql(tz: &str) -> [String; 2] {
    [
        format!("{AUTOCOMMIT_SQL}, time_zone = '{}'", escape_mysql_str(tz)),
        format!("{AUTOCOMMIT_SQL}, SESSION information_schema_stats_expiry = 86400"),
    ]
}

fn mysql_session_tz(cfg: &ResolvedConfig) -> String {
    match cfg.param_str("timezone") {
        Some(tz)
            if !tz.eq_ignore_ascii_case("UTC")
                && !tz.is_empty()
                && tz.len() <= 64
                && tz.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'/' | b':' | b'+' | b'-')
                }) =>
        {
            tz
        }
        _ => "+00:00".to_string(),
    }
}

// --- Query execution --------------------------------------------------------

/// Whether this request explicitly asks MySQL to read a file from the client.
/// The service uses this only to apply its existing host-file authorization;
/// the driver separately validates the filename and grants its bytes once.
pub fn requires_local_infile(statement: &str) -> bool {
    local_infile_tokens(statement, false).is_some()
        || split_statements(statement, SqlDialect::Mysql)
            .iter()
            .any(|span| local_infile_tokens(&span.text, false).is_some())
}

/// Return tokens following LOAD DATA/XML [priority] LOCAL INFILE. Keep tokens
/// preceding a lexical error: authorization must still recognize a request
/// whose filename's escaping depends on the session SQL mode.
fn local_infile_tokens(
    statement: &str,
    no_backslash: bool,
) -> Option<Vec<sqlparser::tokenizer::Token>> {
    use sqlparser::{
        dialect::{GenericDialect, MySqlDialect},
        tokenizer::{Token, Tokenizer},
    };
    let dialect: &dyn sqlparser::dialect::Dialect = if no_backslash {
        &GenericDialect {}
    } else {
        &MySqlDialect {}
    };
    let mut tokens = Vec::new();
    let _ = Tokenizer::new(dialect, statement)
        .with_unescape(false)
        .tokenize_with_location_into_buf(&mut tokens);
    let mut tokens = tokens
        .into_iter()
        .map(|token| token.token)
        .filter(|token| !matches!(token, Token::Whitespace(_)));
    let word = |token: Option<&Token>, expected: &str| matches!(token, Some(Token::Word(w)) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(expected));
    if !word(tokens.next().as_ref(), "LOAD") {
        return None;
    }
    let kind = tokens.next();
    if !word(kind.as_ref(), "DATA") && !word(kind.as_ref(), "XML") {
        return None;
    }
    let mut modifier = tokens.next();
    if word(modifier.as_ref(), "LOW_PRIORITY") || word(modifier.as_ref(), "CONCURRENT") {
        modifier = tokens.next();
    }
    if !word(modifier.as_ref(), "LOCAL") || !word(tokens.next().as_ref(), "INFILE") {
        return None;
    }
    Some(tokens.collect())
}

fn decode_mysql_filename(value: &str, quote: char, no_backslash: bool) -> String {
    let mut out = String::new();
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == quote && chars.peek() == Some(&quote) {
            chars.next();
            out.push(ch);
        } else if ch == '\\' && !no_backslash {
            if let Some(escaped) = chars.next() {
                let decoded = match escaped {
                    '0' => '\0',
                    'b' => '\u{8}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'Z' => '\u{1a}',
                    '%' | '_' => {
                        out.push('\\');
                        escaped
                    }
                    other => other,
                };
                out.push(decoded);
            } else {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Load only the literal filename in the explicit command, never a filename
/// selected by the server. Mirrors the existing local-import size bound.
async fn authorize_local_infile(
    conn: &mut sqlx::MySqlConnection,
    statement: &str,
    authorized: bool,
) -> Result<()> {
    use sqlparser::tokenizer::Token;
    use tokio::io::AsyncReadExt as _;
    if local_infile_tokens(statement, false).is_none() {
        return Ok(());
    }
    if !authorized {
        return Err(otto_core::Error::Forbidden(
            "LOCAL INFILE requires authorized access to files on the Otto host".into(),
        ));
    }
    // Server status carries this SQL mode bit. An observer SELECT here would
    // change ROW_COUNT()/FOUND_ROWS() before the user's LOAD ... SET expressions.
    let no_backslash = conn.no_backslash_escapes();
    let tokens = local_infile_tokens(statement, no_backslash).unwrap_or_default();
    let filename = match tokens.first() {
        Some(Token::SingleQuotedString(filename)) => {
            decode_mysql_filename(filename, '\'', no_backslash)
        }
        Some(Token::DoubleQuotedString(filename)) => {
            decode_mysql_filename(filename, '"', no_backslash)
        }
        Some(Token::Word(word)) if word.quote_style == Some('"') => {
            decode_mysql_filename(&word.value, '"', no_backslash)
        }
        _ => {
            return Err(types::invalid(
                "LOAD DATA LOCAL INFILE requires a literal filename",
            ))
        }
    };
    const MAX_BYTES: u64 = 100 * 1024 * 1024;
    let file = tokio::fs::File::open(&filename)
        .await
        .map_err(|e| types::upstream(format!("open LOCAL INFILE: {e}")))?;
    let metadata = file.metadata().await.map_err(types::upstream)?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(types::invalid(
            "LOCAL INFILE requires a regular file no larger than 100 MiB",
        ));
    }
    let mut data = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .await
        .map_err(types::upstream)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(types::invalid("LOCAL INFILE exceeds 100 MiB"));
    }
    conn.authorize_local_infile(filename.into_bytes(), data);
    Ok(())
}

/// First-keyword detection of read (returns rows) vs write statements — the
/// MySQL row of the shared table in `sql_class` (`WITH` only when provable).
fn is_read_statement(statement: &str) -> bool {
    ReadClass::of(Engine::Mysql, statement).returns_rows()
}

/// Acquire a pooled session, mapping sqlx's pool timeout to a clear message.
async fn acquire(pool: &sqlx::MySqlPool) -> Result<sqlx::pool::PoolConnection<sqlx::MySql>> {
    pool.acquire()
        .await
        .map_err(|e| acquire_error(e, POOL_MAX_CONNECTIONS, POOL_ACQUIRE_TIMEOUT))
}

/// The ONE text-protocol round trip that scopes a pooled session for a
/// request and reads what cancel / the no-default-db check need:
///
/// - `db` → `USE` it and read `CONNECTION_ID()`;
/// - none → read `CONNECTION_ID()` and `DATABASE()` (the caller retires a
///   session that still carries a default database).
///
/// It used to be two or three trips (`USE` / `SELECT DATABASE()`, then
/// `SELECT CONNECTION_ID()`). Text protocol is required: MySQL rejects `USE`
/// as a prepared statement (see [`use_db_sql`]); sqlx enables
/// `CLIENT_MULTI_STATEMENTS`, so the pair travels as one `COM_QUERY`.
fn session_setup_sql(db: Option<&str>) -> String {
    match db {
        Some(db) => format!("{}; SELECT CONNECTION_ID(), DATABASE()", use_db_sql(db)),
        None => "SELECT CONNECTION_ID(), DATABASE()".to_string(),
    }
}

/// Combined 1-RTT setup for `governed_read`: scopes the database (when set),
/// reads `CONNECTION_ID()` + `DATABASE()`, and starts the read-only
/// transaction in a single `COM_QUERY` multi-statement round trip.
fn governed_session_setup_sql(db: Option<&str>) -> String {
    match db {
        Some(db) => format!(
            "{}; SELECT CONNECTION_ID(), DATABASE(); START TRANSACTION READ ONLY",
            use_db_sql(db)
        ),
        None => "SELECT CONNECTION_ID(), DATABASE(); START TRANSACTION READ ONLY".to_string(),
    }
}

/// `CONNECTION_ID()` from a text-protocol row (decoded as whichever integer /
/// string form the server sent).
fn conn_id_of(row: &MySqlRow) -> Option<u64> {
    row.try_get::<u64, _>(0)
        .ok()
        .or_else(|| row.try_get::<i64, _>(0).ok().map(|n| n as u64))
        .or_else(|| {
            row.try_get::<String, _>(0)
                .ok()
                .and_then(|s| s.trim().parse().ok())
        })
}

/// The database a request runs in: the selected one, else the profile default
/// (what a FRESH session starts in — `build_pool` connects with it).
fn effective_db<'a>(active_db: Option<&'a str>, cfg: &'a ResolvedConfig) -> Option<&'a str> {
    active_db.or_else(|| cfg.database.as_deref().filter(|s| !s.is_empty()))
}

/// Acquire a pooled session and set its default database EXPLICITLY for this
/// request. Pooled sessions keep whatever an earlier request left — its `USE`
/// (ours, or one the user typed) — so a request without a selected database
/// used to run in whichever database the connection it happened to get had
/// last been switched to. Every user-SQL path acquires through here:
///
/// - `db` (the selected database, else the profile default) → `USE` it;
/// - neither → the session must have NO default database, like a fresh one.
///   MySQL cannot unselect one, so a session still carrying one is closed and
///   another taken (bounded by the pool size: each pass retires one).
async fn acquire_scoped(
    pool: &sqlx::MySqlPool,
    db: Option<&str>,
    token: Option<&CancelToken>,
) -> Result<sqlx::pool::PoolConnection<sqlx::MySql>> {
    acquire_scoped_with_setup(pool, db, token, &session_setup_sql(db)).await
}

async fn acquire_scoped_with_setup(
    pool: &sqlx::MySqlPool,
    db: Option<&str>,
    token: Option<&CancelToken>,
    setup: &str,
) -> Result<sqlx::pool::PoolConnection<sqlx::MySql>> {
    let mut conn = acquire(pool).await?;
    for _ in 0..=POOL_MAX_CONNECTIONS {
        let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(setup))
            .fetch_all(&mut *conn)
            .await
            .map_err(types::upstream)?;
        let row = rows.last();
        // Whether the session still carries a default database: judged on the
        // raw NULL flag, so a value that won't decode as text can't pass as
        // "none".
        let has_default_db = row
            .and_then(|r| r.try_get_raw(1).ok())
            .is_some_and(|v| !sqlx::ValueRef::is_null(&v));
        if db.is_some() || !has_default_db {
            if let (Some(token), Some(id)) = (token, row.and_then(conn_id_of)) {
                token.set(QueryHandle::MysqlConnId(id));
            }
            return Ok(conn);
        }
        let _ = conn.close().await;
        conn = acquire(pool).await?;
    }
    Err(types::upstream(
        "mysql: could not obtain a session without a default database",
    ))
}

/// Holds a checked-out MySQL session and marks it `close_on_drop` unless
/// [`Self::keep_on_drop`] is called on clean completion. That preserves pooled
/// connections across timed queries while still discarding any session whose
/// future was dropped mid-flight (timeout / cancellation), left unread rows, or
/// mutated session state.
struct SessionGuard {
    conn: sqlx::pool::PoolConnection<sqlx::MySql>,
    close_on_drop: bool,
}

impl SessionGuard {
    fn new(conn: sqlx::pool::PoolConnection<sqlx::MySql>) -> Self {
        Self {
            conn,
            close_on_drop: true,
        }
    }

    fn keep_on_drop(&mut self) {
        self.close_on_drop = false;
    }
}

impl std::ops::Deref for SessionGuard {
    type Target = sqlx::MySqlConnection;
    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

impl std::ops::DerefMut for SessionGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.conn
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if self.close_on_drop {
            self.conn.close_on_drop();
        }
    }
}

/// Whether a `@@sql_mode` value turns backslash escapes off (C-269).
pub fn sql_mode_has_no_backslash_escapes(mode: &str) -> bool {
    mode.split(',')
        .any(|m| m.trim().eq_ignore_ascii_case("NO_BACKSLASH_ESCAPES"))
}

/// Execute on one physical session, parsing each next statement using the
/// server's current SQL mode. SET/CALL/EXECUTE may change escaping mid-batch.
#[allow(clippy::too_many_arguments)]
async fn run_script(
    pool: &sqlx::MySqlPool,
    text: &str,
    req: &QueryRequest,
    max_rows: usize,
    active_db: Option<&str>,
    token: &CancelToken,
    retire: bool,
    local_infile_authorized: bool,
    timed_out: &std::sync::atomic::AtomicBool,
) -> Result<QueryResult> {
    let mut conn = SessionGuard::new(acquire_scoped(pool, active_db, Some(token)).await?);
    let mut dirty = retire;
    let mut scanner = StatementScanner::new(text, SqlDialect::Mysql);
    let first = scanner.next(conn.no_backslash_escapes());
    let batch = scanner.has_more(conn.no_backslash_escapes());
    // Preserve the native error/ack for a comment-only request.
    let mut statement = Some(
        first
            .map(|span| span.text)
            .unwrap_or_else(|| text.to_owned()),
    );
    let mut results = Vec::new();
    let mut budget = types::ByteBudget::default();
    while let Some(stmt) = statement.take() {
        // The deadline passed: run nothing more (C-086).
        if timed_out.load(std::sync::atomic::Ordering::SeqCst) {
            dirty = true;
            break;
        }
        if types::sql_leaves_session_state(&stmt) {
            dirty = true;
        }
        let started = Instant::now();
        let mut auto_limited = None;
        let outcome = if is_read_statement(&stmt) {
            let limited = types::inject_row_limit(
                &stmt,
                max_rows.saturating_add(1),
                if batch { None } else { req.offset },
            );
            auto_limited = limited.limited.then_some(max_rows as u64);
            exec_read_conn(
                &mut conn,
                &limited.sql,
                max_rows,
                limited.limited,
                &mut budget,
            )
            .await
            .map(|out| {
                if out.unread {
                    dirty = true;
                }
                out.result
            })
        } else {
            exec_write_conn(
                &mut conn,
                &stmt,
                max_rows,
                &mut budget,
                local_infile_authorized,
            )
            .await
        };
        match outcome {
            Ok(mut result) => {
                result.stats.duration_ms = started.elapsed().as_millis() as u64;
                result.stats.row_count = result.rows.len();
                if !batch {
                    if !dirty {
                        conn.keep_on_drop();
                    }
                    result.auto_limited = auto_limited;
                    return Ok(result);
                }
                types::label_batch_entry(&mut result, &stmt);
                let failed = result.errored || result.more_results.iter().any(|r| r.errored);
                let trailing = std::mem::take(&mut result.more_results);
                results.push(result);
                results.extend(trailing.into_iter().map(|mut result| {
                    types::label_batch_entry(&mut result, &stmt);
                    result
                }));
                if failed {
                    dirty = true;
                    if !req.continue_on_error {
                        break;
                    }
                }
            }
            Err(error) => {
                dirty = true;
                if !batch {
                    return Err(error);
                }
                results.push(types::errored_batch_entry(
                    types::statement_preview(&stmt),
                    error.to_string(),
                ));
                if !req.continue_on_error {
                    break;
                }
            }
        }
        statement = scanner
            .next(conn.no_backslash_escapes())
            .map(|span| span.text);
    }
    if !dirty {
        conn.keep_on_drop();
    }
    Ok(types::fold_batch_results(results))
}

/// Rows per decode task handed to the blocking pool.
const DECODE_CHUNK: usize = 1024;
/// Raw wire-byte threshold that flushes a decode chunk even when row count is small
/// (e.g. narrow rows carrying multi-MB text/blob cells).
const DECODE_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Maximum in-flight decode tasks and buffered raw bytes awaiting decode so
/// clipped oversized cells never accumulate unboundedly in raw `MySqlRow` buffers.
const MAX_INFLIGHT_DECODE_TASKS: usize = 2;
const MAX_INFLIGHT_DECODE_BYTES: usize = 8 * 1024 * 1024;
/// A tail of at most this many cells is decoded inline (a spawn costs more).
const INLINE_DECODE_CELLS: usize = 16 * 1024;

/// A shaped read plus whether rows were left UNREAD on the wire.
struct ReadOut {
    result: QueryResult,
    /// The read stopped at the row cap / byte budget before the server finished
    /// sending: the session must be discarded (`close_on_drop`), or sqlx drains
    /// every remaining row on the connection's next use.
    unread: bool,
}

/// Run a row-returning statement on an already-prepared connection (`USE` +
/// conn-id capture done by the caller) and shape the rows into a `QueryResult`,
/// capping at `max_rows` rows and at the response `budget`.
///
/// - Stops pulling at `max_rows + 1` (or the budget) instead of draining the
///   rest: a non-LIMIT-able read (UNION, a batch statement, SHOW…) past the cap
///   used to fetch and discard the WHOLE server result (~1.5 µs/row — a 50M-row
///   UNION took over a minute to show 1,000 rows). The caller closes the session
///   when `unread` — EXCEPT a `server_bounded` read (injected `LIMIT
///   max_rows+1`) stopped at the row cap: the probe row was the server's last,
///   so the reader drains the end-of-result packet ([`types::drain_leftover`])
///   and the session goes back to the pool. Without that, the default "open
///   table" view and every page closed its session and the next Run paid a
///   full reconnect (DB2-01).
/// - Text protocol supports native SHOW/admin variants without preparing SQL
///   and does not populate the prepared-statement cache.
/// - Each column's decoder is chosen ONCE from its type ([`CellDecoder`]), not by
///   trying up to 11 typed `try_get`s per cell (2.1–2.5 s → ~0.2 s CPU per
///   100k×30 rows) — which also stops text that merely LOOKS like JSON being
///   returned as JSON values (SH-02).
/// - Decoding runs in chunks on the blocking pool while the next rows stream in.
async fn exec_read_conn(
    conn: &mut sqlx::MySqlConnection,
    statement: &str,
    max_rows: usize,
    server_bounded: bool,
    budget: &mut types::ByteBudget,
) -> Result<ReadOut> {
    use futures_util::TryStreamExt as _;

    let mut stream = sqlx::raw_sql(sqlx::AssertSqlSafe(statement)).fetch_many(&mut *conn);
    let mut columns: Vec<Column> = Vec::new();
    let mut decoders: std::sync::Arc<[CellDecoder]> = std::sync::Arc::from(Vec::new());
    let mut chunk: Vec<MySqlRow> = Vec::new();
    let mut chunk_bytes = 0usize;
    type DecodeChunkTask = (usize, tokio::task::JoinHandle<(Vec<Vec<Value>>, bool)>);
    let mut decoding: std::collections::VecDeque<DecodeChunkTask> =
        std::collections::VecDeque::new();
    let mut inflight_bytes = 0usize;
    let mut decoded_rows: Vec<Vec<Value>> = Vec::new();
    let mut decoded_cells_truncated = false;
    let mut kept = 0usize;
    let mut truncated = false;
    let mut truncated_reason = None;
    let mut unread = false;
    let mut results = Vec::new();
    while let Some(event) = stream.try_next().await.map_err(types::upstream)? {
        let row = match event {
            sqlx::Either::Right(row) => row,
            sqlx::Either::Left(done) => {
                if columns.is_empty() {
                    if let Some(metadata) = done.columns() {
                        columns = mysql_columns(metadata);
                    }
                }
                let (rows, cells_truncated) = finish_read_rows(
                    std::mem::take(&mut chunk),
                    std::mem::take(&mut decoding),
                    std::mem::take(&mut decoded_rows),
                    decoded_cells_truncated,
                    decoders.clone(),
                    kept,
                )
                .await?;
                let mut result = QueryResult {
                    columns: std::mem::take(&mut columns),
                    rows,
                    cells_truncated,
                    rows_affected: done.columns().is_none().then_some(done.rows_affected()),
                    ..QueryResult::empty()
                };
                result.stats.row_count = result.rows.len();
                results.push(result);
                kept = 0;
                chunk_bytes = 0;
                inflight_bytes = 0;
                decoded_cells_truncated = false;
                decoders = std::sync::Arc::from(Vec::new());
                continue;
            }
        };
        if columns.is_empty() {
            for col in row.columns() {
                columns.push(result_column(col));
            }
            decoders = column_decoders(&row).into();
        }
        if kept >= max_rows {
            // Row max_rows+1 exists: the result is capped. Stop here — and,
            // when the server bounded the result, finish it so the session
            // stays poolable.
            truncated = true;
            unread = !(server_bounded
                && types::drain_leftover(&mut stream, types::LEFTOVER_DRAIN_ROWS).await);
            break;
        }
        // Budget on the clipped wire size, per row, BEFORE decoding. The
        // first-row exception applies ONCE per response via `charge_row`.
        if !budget.charge_row(raw_row_json_len(&row, &decoders)) {
            truncated = true;
            truncated_reason = Some(types::TruncatedReason::Bytes);
            unread = true;
            break;
        }
        kept += 1;
        let row_wire_bytes = raw_row_wire_bytes(&row, decoders.len());
        chunk_bytes = chunk_bytes.saturating_add(row_wire_bytes);
        chunk.push(row);
        if chunk.len() >= DECODE_CHUNK || chunk_bytes >= DECODE_CHUNK_BYTES {
            while decoding.len() >= MAX_INFLIGHT_DECODE_TASKS
                || inflight_bytes >= MAX_INFLIGHT_DECODE_BYTES
            {
                let Some((done_bytes, task)) = decoding.pop_front() else {
                    break;
                };
                inflight_bytes = inflight_bytes.saturating_sub(done_bytes);
                let (rows, capped) = task
                    .await
                    .map_err(|e| otto_core::Error::Internal(format!("decode task failed: {e}")))?;
                decoded_rows.extend(rows);
                decoded_cells_truncated |= capped;
            }
            let rows = std::mem::take(&mut chunk);
            let flushed_bytes = std::mem::take(&mut chunk_bytes);
            let dec = decoders.clone();
            inflight_bytes = inflight_bytes.saturating_add(flushed_bytes);
            decoding.push_back((
                flushed_bytes,
                tokio::task::spawn_blocking(move || decode_rows(&rows, &dec)),
            ));
        }
    }
    drop(stream);
    if truncated || !columns.is_empty() {
        let (rows, cells_truncated) = finish_read_rows(
            chunk,
            decoding,
            decoded_rows,
            decoded_cells_truncated,
            decoders,
            kept,
        )
        .await?;
        let mut result = QueryResult {
            cells_truncated,
            columns,
            rows,
            truncated,
            truncated_reason,
            ..QueryResult::empty()
        };
        result.stats.row_count = result.rows.len();
        results.push(result);
    }
    Ok(ReadOut {
        result: types::fold_batch_results(results),
        unread,
    })
}

type MySqlDecodeChunkTask = (usize, tokio::task::JoinHandle<(Vec<Vec<Value>>, bool)>);

/// Finish one native rowset before starting the next schema/decoder set.
async fn finish_read_rows(
    chunk: Vec<MySqlRow>,
    decoding: std::collections::VecDeque<MySqlDecodeChunkTask>,
    mut out_rows: Vec<Vec<Value>>,
    mut cells_truncated: bool,
    decoders: std::sync::Arc<[CellDecoder]>,
    kept: usize,
) -> Result<(Vec<Vec<Value>>, bool)> {
    if out_rows.capacity() < kept {
        out_rows.reserve(kept - out_rows.len());
    }
    for (_, task) in decoding {
        let (rows, capped) = task
            .await
            .map_err(|e| otto_core::Error::Internal(format!("decode task failed: {e}")))?;
        out_rows.extend(rows);
        cells_truncated |= capped;
    }
    if !chunk.is_empty() {
        let (rows, capped) = if chunk.len() * decoders.len() <= INLINE_DECODE_CELLS {
            decode_rows(&chunk, &decoders)
        } else {
            let dec = decoders.clone();
            tokio::task::spawn_blocking(move || decode_rows(&chunk, &dec))
                .await
                .map_err(|e| otto_core::Error::Internal(format!("decode task failed: {e}")))?
        };
        out_rows.extend(rows);
        cells_truncated |= capped;
    }

    Ok((out_rows, cells_truncated))
}

/// Metadata is available both on rows and on the result completion packet.
fn mysql_columns(columns: &[sqlx::mysql::MySqlColumn]) -> Vec<Column> {
    columns.iter().map(result_column).collect()
}

/// Decode a single fetched row with its per-column decoders (zero extra outer Vec).
fn decode_row(row: &MySqlRow, decoders: &[CellDecoder], cells_truncated: &mut bool) -> Vec<Value> {
    decoders
        .iter()
        .enumerate()
        .map(|(i, dec)| {
            types::cap_cell_tracked(
                mysql_cell(row, i, *dec, types::MAX_CELL_CHARS, cells_truncated),
                cells_truncated,
            )
        })
        .collect()
}

/// Decode fetched rows with their per-column decoders (capping oversized cells
/// like ClickHouse does — an uncapped multi-MB cell freezes the grid).
fn decode_rows(rows: &[MySqlRow], decoders: &[CellDecoder]) -> (Vec<Vec<Value>>, bool) {
    let mut cells_truncated = false;
    let rows = rows
        .iter()
        .map(|row| decode_row(row, decoders, &mut cells_truncated))
        .collect();
    (rows, cells_truncated)
}

/// Actual unclipped raw wire bytes held by one `MySqlRow` (used to bound
/// buffered `MySqlRow` chunks separately from the clipped display budget).
fn raw_row_wire_bytes(row: &MySqlRow, cols: usize) -> usize {
    let mut n = 64usize;
    for i in 0..cols {
        let len = row
            .try_get_raw(i)
            .ok()
            .filter(|v| !sqlx::ValueRef::is_null(v))
            .and_then(|v| <&[u8] as sqlx::Decode<sqlx::MySql>>::decode(v).ok())
            .map_or(0, <[u8]>::len);
        n = n.saturating_add(len.max(16));
    }
    n
}

/// Estimated JSON size of a row, from its raw wire bytes (no decoding): text
/// is ~1:1, binary grows by base64's 4/3, fixed-width binary-protocol values
/// (ints, floats, dates) are counted at a typical rendered width.
fn raw_row_json_len(row: &MySqlRow, decoders: &[CellDecoder]) -> usize {
    let mut n = 2;
    for (i, dec) in decoders.iter().enumerate() {
        let raw = row
            .try_get_raw(i)
            .ok()
            .filter(|v| !sqlx::ValueRef::is_null(v))
            .and_then(|v| <&[u8] as sqlx::Decode<sqlx::MySql>>::decode(v).ok())
            .map(|b| b.len().min(types::MAX_CELL_CHARS));
        n += 3 + match (raw, dec) {
            (None, _) => 4,
            (Some(len), CellDecoder::Bytes | CellDecoder::Geometry) => len.div_ceil(3) * 4,
            (Some(len), CellDecoder::Text | CellDecoder::Json | CellDecoder::Fallback) => len,
            (Some(len), _) => len.max(24),
        };
    }
    n
}

/// Execute native commands with COM_QUERY. Commands such as CALL, EXECUTE,
/// CHECK and ANALYZE can return rows despite not starting with SELECT. Preserve
/// each wire result boundary and acknowledgement, including CALL's final status.
/// Drain capped command results so later routine statements still execute.
async fn exec_write_conn(
    conn: &mut sqlx::MySqlConnection,
    statement: &str,
    max_rows: usize,
    budget: &mut types::ByteBudget,
    local_infile_authorized: bool,
) -> Result<QueryResult> {
    use futures_util::TryStreamExt as _;
    authorize_local_infile(conn, statement, local_infile_authorized).await?;
    let mut stream = sqlx::raw_sql(sqlx::AssertSqlSafe(statement)).fetch_many(conn);
    let mut results = Vec::new();
    let mut current = QueryResult::empty();
    let mut decoders = Vec::new();
    loop {
        match stream.try_next().await {
            Ok(Some(sqlx::Either::Right(row))) => {
                if current.columns.is_empty() {
                    current.columns = row.columns().iter().map(result_column).collect();
                    decoders = column_decoders(&row);
                }
                if current.rows.len() >= max_rows {
                    current.truncated = true;
                    continue;
                }
                if !budget.charge_row(raw_row_json_len(&row, &decoders)) {
                    current.truncated = true;
                    current.truncated_reason = Some(types::TruncatedReason::Bytes);
                    continue;
                }
                let decoded = decode_row(&row, &decoders, &mut current.cells_truncated);
                current.rows.push(decoded);
            }
            Ok(Some(sqlx::Either::Left(done))) => {
                if let Some(metadata) = done.columns() {
                    current.columns = mysql_columns(metadata);
                } else {
                    let affected = done.rows_affected();
                    current.rows_affected = Some(affected);
                    current.message = Some(format!("{affected} row(s) affected"));
                }
                current.stats.row_count = current.rows.len();
                results.push(std::mem::replace(&mut current, QueryResult::empty()));
                decoders.clear();
            }
            Ok(None) => break,
            Err(error) if results.is_empty() => return Err(types::upstream(error)),
            Err(error) => {
                results.push(types::errored_batch_entry(
                    types::statement_preview(statement),
                    error.to_string(),
                ));
                break;
            }
        }
    }
    Ok(types::fold_batch_results(results))
}

/// How one MySQL result column's cells decode, chosen ONCE per column from its
/// type name (sqlx `MySqlTypeInfo::name()`), so each cell pays exactly one
/// typed `try_get` — every failed `try_get` allocates a formatted mismatch
/// error, and text columns used to fail 10 of them per cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellDecoder {
    /// Signed integers (incl. `BOOLEAN` = TINYINT(1)).
    Int,
    /// `… UNSIGNED` integers.
    UInt,
    Float,
    /// DECIMAL/NUMERIC → exact string.
    Decimal,
    /// The native `JSON` type — the ONLY column whose text is parsed as JSON.
    Json,
    DateTime,
    Timestamp,
    Date,
    Time,
    /// CHAR/VARCHAR/TEXT/ENUM (non-binary collation) → the string AS IS.
    Text,
    /// BINARY/VARBINARY/BLOB → the text when the collation is a text one,
    /// else base64.
    Bytes,
    /// GEOMETRY → its internal-format bytes (SRID + WKB) as base64, always.
    Geometry,
    /// Anything else (YEAR, BIT, SET, NULL, future types): the typed
    /// cascade, then raw text / base64.
    Fallback,
}

/// The decoder for a column type name (see [`CellDecoder`]).
fn cell_decoder(type_name: &str) -> CellDecoder {
    use CellDecoder::*;
    match type_name {
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" => Int,
        "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED" | "INT UNSIGNED"
        | "BIGINT UNSIGNED" => UInt,
        "FLOAT" | "DOUBLE" => Float,
        "DECIMAL" => Decimal,
        "JSON" => Json,
        "DATETIME" => DateTime,
        "TIMESTAMP" => Timestamp,
        "DATE" => Date,
        "TIME" => Time,
        "CHAR" | "VARCHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" | "ENUM" => Text,
        "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB" => Bytes,
        "GEOMETRY" => Geometry,
        _ => Fallback,
    }
}

/// A result column. A BINARY/VARBINARY/BLOB with a text collation (SHOW
/// output, information_schema, `->>`) decodes as text (see
/// [`CellDecoder::Bytes`]), so it isn't marked `binary`.
fn result_column(c: &sqlx::mysql::MySqlColumn) -> Column {
    let mut col = Column::typed(c.name(), c.type_info().name());
    col.binary &= !<String as sqlx::Type<sqlx::MySql>>::compatible(c.type_info());
    col
}

/// One decoder per column of `row` (every row of a result shares the columns).
fn column_decoders(row: &MySqlRow) -> Vec<CellDecoder> {
    row.columns()
        .iter()
        .map(|c| cell_decoder(c.type_info().name()))
        .collect()
}

/// Streamed exports preserve the complete cell, independent of preview limits.
fn mysql_cell_full(row: &MySqlRow, idx: usize, dec: CellDecoder) -> Value {
    mysql_cell(row, idx, dec, usize::MAX, &mut false)
}

/// Decode one cell with its column's decoder. A decoder that unexpectedly
/// rejects the value falls back to the typed cascade — never to Null.
fn mysql_cell(
    row: &MySqlRow,
    idx: usize,
    dec: CellDecoder,
    limit: usize,
    cells_truncated: &mut bool,
) -> Value {
    use sqlx::types::chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
    let hit = match dec {
        CellDecoder::Int => row.try_get::<Option<i64>, _>(idx).map(int_to_json).ok(),
        CellDecoder::UInt => row
            .try_get::<Option<u64>, _>(idx)
            .map(|v| v.map(types::u64_to_json).unwrap_or(Value::Null))
            .ok(),
        CellDecoder::Float => row.try_get::<Option<f64>, _>(idx).map(float_to_json).ok(),
        CellDecoder::Decimal => row
            .try_get::<Option<sqlx::types::BigDecimal>, _>(idx)
            .map(|v| {
                v.map(|n| Value::String(n.to_string()))
                    .unwrap_or(Value::Null)
            })
            .ok(),
        CellDecoder::Json => row
            .try_get::<Option<Value>, _>(idx)
            .map(|v| v.unwrap_or(Value::Null))
            .ok(),
        CellDecoder::DateTime => row
            .try_get::<Option<NaiveDateTime>, _>(idx)
            .map(temporal_to_json)
            .ok(),
        CellDecoder::Timestamp => row
            .try_get::<Option<DateTime<Utc>>, _>(idx)
            .map(|v| temporal_to_json(v.map(|d| d.naive_utc())))
            .ok(),
        CellDecoder::Date => row
            .try_get::<Option<NaiveDate>, _>(idx)
            .map(temporal_to_json)
            .ok(),
        CellDecoder::Time => row
            .try_get::<Option<NaiveTime>, _>(idx)
            .map(temporal_to_json)
            .ok(),
        CellDecoder::Text => row
            .try_get::<Option<&str>, _>(idx)
            .map(|v| {
                v.map(|s| types::cap_str_limited(s, limit, cells_truncated))
                    .unwrap_or(Value::Null)
            })
            .ok(),
        // MySQL reports SHOW / information_schema / `->>` text as VARBINARY
        // with a text collation; sqlx's String decode refuses only the real
        // `binary` collation (63), so it is the exact "is this text" test.
        CellDecoder::Bytes => row
            .try_get::<Option<&str>, _>(idx)
            .map(|v| {
                v.map(|s| types::cap_str_limited(s, limit, cells_truncated))
                    .unwrap_or(Value::Null)
            })
            .or_else(|_| {
                row.try_get::<Option<&[u8]>, _>(idx).map(|v| {
                    v.map(|b| types::cap_bytes_b64_limited(b, limit, cells_truncated))
                        .unwrap_or(Value::Null)
                })
            })
            .ok(),
        CellDecoder::Geometry => Some(geometry_to_json(
            row.try_get_raw(idx),
            limit,
            cells_truncated,
        )),
        CellDecoder::Fallback => None,
    };
    hit.unwrap_or_else(|| mysql_value_to_json(row, idx, limit, cells_truncated))
}

/// Decode a single cell of a MySQL row to a `serde_json::Value`, trying a
/// sequence of native types and finally falling back to base64 bytes or Null.
/// The per-cell fallback for [`CellDecoder::Fallback`] columns; ordinary
/// columns go through [`mysql_cell`]. Never parses text as JSON: sqlx's JSON
/// type accepts EVERY string/blob column, so a VARCHAR holding `null`, `123`,
/// `true` or a 30-digit id came back as JSON null/number/bool (SH-02) — only a
/// native `JSON` column ([`CellDecoder::Json`]) is parsed.
fn mysql_value_to_json(
    row: &MySqlRow,
    idx: usize,
    limit: usize,
    cells_truncated: &mut bool,
) -> Value {
    // Integers (covers TINYINT..BIGINT, signed). Try i64 first.
    if let Ok(v) = row.try_get::<Option<i64>, _>(idx) {
        return int_to_json(v);
    }
    // Unsigned BIGINT (exact digits beyond 2^53 — see `types::u64_to_json`).
    if let Ok(v) = row.try_get::<Option<u64>, _>(idx) {
        return v.map(types::u64_to_json).unwrap_or(Value::Null);
    }
    // Floating point / decimal-as-f64.
    if let Ok(v) = row.try_get::<Option<f64>, _>(idx) {
        return float_to_json(v);
    }
    // Booleans (TINYINT(1)).
    if let Ok(v) = row.try_get::<Option<bool>, _>(idx) {
        return v.map(Value::Bool).unwrap_or(Value::Null);
    }
    // JSON columns decode straight to a Value — gated on the native type:
    // sqlx's JSON `compatible()` also accepts every text/blob column.
    if row.columns()[idx].type_info().name() == "JSON" {
        if let Ok(Some(val)) = row.try_get::<Option<Value>, _>(idx) {
            return val;
        }
    }
    // NUMERIC / DECIMAL → exact string (never lossy f64). sqlx's f64 branch
    // explicitly EXCLUDES Decimal columns (`real_compatible` matches only
    // Float|Double) and its String/Vec<u8> gates lack Decimal|NewDecimal, so
    // without this branch a DECIMAL cell — i.e. every money/balance column —
    // fell through to Null. Same class as the DATETIME fix above.
    if let Ok(v) = row.try_get::<Option<sqlx::types::BigDecimal>, _>(idx) {
        return v
            .map(|n| Value::String(n.to_string()))
            .unwrap_or(Value::Null);
    }
    // Temporal types (DATETIME / TIMESTAMP / DATE / TIME). sqlx's MySQL driver
    // does NOT decode these as String or Vec<u8> — their `Type::compatible` check
    // rejects the temporal SQL types — so without an explicit chrono attempt they
    // fall through to Null (the old "text covers date/time" assumption was wrong,
    // which is why raw `SELECT *` datetime columns rendered as null). Mirror the
    // Postgres driver and shape to an ISO-ish string. The compatibility gate means
    // these only fire for real temporal columns; a VARCHAR holding a date-like
    // string still falls through to the String branch below.
    use sqlx::types::chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
    if let Ok(v) = row.try_get::<Option<NaiveDateTime>, _>(idx) {
        return temporal_to_json(v);
    }
    // TIMESTAMP specifically: sqlx's `NaiveDateTime` impl has no custom
    // `compatible()` — the default only accepts DATETIME — so TIMESTAMP columns
    // rejected every attempt above and fell into the raw fallback, rendering
    // the binary wire payload as base64 ("B+oHBwYQOQA="). Only `DateTime<Utc>`
    // (and Local) accepts ColumnType::Timestamp. Render the naive part: it is
    // byte-for-byte what the server sent in the session time zone, so the text
    // matches the server's own display regardless of the profile's tz param.
    if let Ok(v) = row.try_get::<Option<DateTime<Utc>>, _>(idx) {
        return temporal_to_json(v.map(|d| d.naive_utc()));
    }
    if let Ok(v) = row.try_get::<Option<NaiveDate>, _>(idx) {
        return temporal_to_json(v);
    }
    if let Ok(v) = row.try_get::<Option<NaiveTime>, _>(idx) {
        return temporal_to_json(v);
    }
    // TIME is a signed duration, not just a time of day. Chrono rejects
    // negative values and hours >=24; sqlx's native type covers the full range.
    if let Ok(v) = row.try_get::<Option<sqlx::mysql::types::MySqlTime>, _>(idx) {
        return v
            .map(|time| {
                // MySqlTime's Display leaves single-digit hours unpadded, unlike
                // the native MySQL hh:mm:ss representation (including negatives).
                let text = time.to_string();
                let (hours, rest) = text.split_once(':').expect("MySqlTime has hour separator");
                let (sign, hours) = hours.strip_prefix('-').map_or(("", hours), |h| ("-", h));
                Value::String(format!("{sign}{hours:0>2}:{rest}"))
            })
            .unwrap_or(Value::Null);
    }
    // Text (covers VARCHAR/TEXT/ENUM and the CAST-to-CHAR helper queries).
    if let Ok(v) = row.try_get::<Option<&str>, _>(idx) {
        return v
            .map(|s| types::cap_str_limited(s, limit, cells_truncated))
            .unwrap_or(Value::Null);
    }
    // Raw bytes -> base64 string.
    if let Ok(v) = row.try_get::<Option<&[u8]>, _>(idx) {
        return match v {
            Some(bytes) => types::cap_bytes_b64_limited(bytes, limit, cells_truncated),
            None => Value::Null,
        };
    }
    // Last resort — NEVER silently render a non-NULL cell as Null. Any column
    // type every typed attempt above rejected (future/unknown types) renders as
    // its raw text when UTF-8, else base64. Only a true SQL NULL stays Null.
    raw_cell_fallback(row.try_get_raw(idx))
}

/// Decode-of-last-resort for a raw MySQL value: SQL NULL → Null, UTF-8 payload
/// → its text, binary payload → base64. Uses `try_decode_unchecked` — the
/// checked decode would re-reject through the very `compatible()` gates that
/// routed us here. Errors (no such column) → Null.
fn raw_cell_fallback(
    raw: std::result::Result<sqlx::mysql::MySqlValueRef<'_>, sqlx::Error>,
) -> Value {
    use sqlx::{Value as _, ValueRef as _};
    let Ok(raw) = raw else { return Value::Null };
    if raw.is_null() {
        return Value::Null;
    }
    let owned = sqlx::ValueRef::to_owned(&raw);
    match owned.try_decode_unchecked::<String>() {
        Ok(s) => Value::String(s),
        Err(_) => match owned.try_decode_unchecked::<Vec<u8>>() {
            Ok(b) => Value::String(B64.encode(b)),
            Err(_) => Value::Null,
        },
    }
}

/// A GEOMETRY cell as base64 of MySQL's internal format (4-byte SRID + WKB) —
/// the bytes `mysqldump --hex-blob` round-trips. sqlx's `Vec<u8>` decode
/// rejects GEOMETRY, and the text-or-base64 fallback rendered a WKB that
/// happened to be valid UTF-8 as garbled TEXT, so the column could not be
/// marked `binary` (types::is_binary_type_name). SQL NULL stays Null.
fn geometry_to_json(
    raw: std::result::Result<sqlx::mysql::MySqlValueRef<'_>, sqlx::Error>,
    limit: usize,
    cells_truncated: &mut bool,
) -> Value {
    use sqlx::{Value as _, ValueRef as _};
    let Ok(raw) = raw else { return Value::Null };
    if raw.is_null() {
        return Value::Null;
    }
    match sqlx::ValueRef::to_owned(&raw).try_decode_unchecked::<Vec<u8>>() {
        Ok(bytes) => types::cap_bytes_b64_limited(&bytes, limit, cells_truncated),
        Err(_) => raw_cell_fallback(Ok(raw)),
    }
}

/// Pure shaping of an optional integer into a JSON value (Null if absent);
/// beyond ±(2^53 − 1) its exact digits as a string (see `types::i64_to_json`).
fn int_to_json(v: Option<i64>) -> Value {
    v.map(types::i64_to_json).unwrap_or(Value::Null)
}

/// Pure shaping of an optional string into a JSON value (Null if absent).
#[cfg(test)]
fn string_to_json(v: Option<String>) -> Value {
    v.map(Value::String).unwrap_or(Value::Null)
}

/// Pure shaping of an optional temporal value (DATETIME/DATE/TIME decoded via
/// chrono) into a JSON string via its `Display` — `NaiveDateTime` renders as
/// `YYYY-MM-DD HH:MM:SS` (MySQL's native form), `NaiveDate`/`NaiveTime` as their
/// date/time parts. Null if absent.
fn temporal_to_json<T: ToString>(v: Option<T>) -> Value {
    v.map(|t| Value::String(t.to_string()))
        .unwrap_or(Value::Null)
}

/// Escape a backtick identifier for interpolation into `\`db\`.\`tbl\`` (the
/// only unavoidable interpolation — these come from the schema tree, not user
/// input, but we still double any backticks defensively).
fn esc_ident(ident: &str) -> String {
    ident.replace('`', "``")
}

/// Select the active database on a pooled connection before running a query.
///
/// MUST use the simple/TEXT query protocol (`sqlx::raw_sql`), NOT the prepared-
/// statement protocol (`sqlx::query`): MySQL rejects `USE` (and a handful of
/// other commands) when sent as a prepared statement, with
/// `1295 (HY000): This command is not supported in the prepared statement
/// protocol yet`. The text protocol runs it as a plain command, which is the
/// only way `USE` works. This is why the active-DB scoping is built as a raw
/// (text-protocol) statement; see [`use_db_sql`] for the SQL it runs.
///
/// Returns the `USE` statement for `db`, escaped. Callers run it via
/// `sqlx::raw_sql(..)` (the simple/text protocol) inline — a shared async helper
/// taking the connection trips the `Executor`-HRTB / `async_trait` Send bound,
/// so we keep the one-liner at each call site and only share the SQL.
fn use_db_sql(db: &str) -> String {
    format!("USE `{}`", esc_ident(db))
}

/// Read an integer column that MySQL may return as a signed/unsigned int or a
/// string (driver-dependent for SHOW output).
fn try_get_int(row: &MySqlRow, name: &str) -> Option<i64> {
    if let Ok(v) = row.try_get::<i64, _>(name) {
        return Some(v);
    }
    if let Ok(v) = row.try_get::<u64, _>(name) {
        return Some(v as i64);
    }
    if let Ok(v) = row.try_get::<String, _>(name) {
        return v.trim().parse().ok();
    }
    None
}

// --- Introspection row structs ----------------------------------------------

struct ColumnRow {
    column_name: String,
    data_type: String,
    column_type: String,
    is_nullable: String,
    column_default: Option<String>,
    column_key: Option<String>,
    extra: Option<String>,
    column_comment: Option<String>,
    collation_name: Option<String>,
}

impl<'r> sqlx::FromRow<'r, MySqlRow> for ColumnRow {
    fn from_row(row: &'r MySqlRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self {
            column_name: row.try_get("column_name")?,
            data_type: row.try_get("data_type")?,
            column_type: row.try_get("column_type")?,
            is_nullable: row.try_get("is_nullable")?,
            column_default: row.try_get("column_default")?,
            column_key: row.try_get("column_key")?,
            extra: row.try_get("extra")?,
            column_comment: row.try_get("column_comment")?,
            collation_name: row.try_get("collation_name")?,
        })
    }
}

struct RoutineParamRow {
    ordinal_position: i64,
    parameter_mode: Option<String>,
    parameter_name: Option<String>,
    dtd_identifier: Option<String>,
}

impl<'r> sqlx::FromRow<'r, MySqlRow> for RoutineParamRow {
    fn from_row(row: &'r MySqlRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self {
            ordinal_position: row.try_get("ordinal_position")?,
            parameter_mode: row.try_get("parameter_mode")?,
            parameter_name: row.try_get("parameter_name")?,
            dtd_identifier: row.try_get("dtd_identifier")?,
        })
    }
}

struct TriggerRow {
    event_manipulation: Option<String>,
    action_timing: Option<String>,
    event_object_table: Option<String>,
}

impl<'r> sqlx::FromRow<'r, MySqlRow> for TriggerRow {
    fn from_row(row: &'r MySqlRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self {
            event_manipulation: row.try_get("event_manipulation")?,
            action_timing: row.try_get("action_timing")?,
            event_object_table: row.try_get("event_object_table")?,
        })
    }
}

struct FkRow {
    constraint_name: String,
    column_name: String,
    referenced_table_schema: Option<String>,
    referenced_table_name: Option<String>,
    referenced_column_name: Option<String>,
}

impl<'r> sqlx::FromRow<'r, MySqlRow> for FkRow {
    fn from_row(row: &'r MySqlRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self {
            constraint_name: row.try_get("constraint_name")?,
            column_name: row.try_get("column_name")?,
            referenced_table_schema: row.try_get("referenced_table_schema")?,
            referenced_table_name: row.try_get("referenced_table_name")?,
            referenced_column_name: row.try_get("referenced_column_name")?,
        })
    }
}

// --- Completion data --------------------------------------------------------

const KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "CREATE",
    "ALTER",
    "DROP",
    "TABLE",
    "VIEW",
    "INDEX",
    "DATABASE",
    "SCHEMA",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "OUTER",
    "CROSS",
    "ON",
    "USING",
    "GROUP",
    "BY",
    "ORDER",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "AS",
    "DISTINCT",
    "AND",
    "OR",
    "NOT",
    "NULL",
    "IS",
    "IN",
    "LIKE",
    "BETWEEN",
    "EXISTS",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "UNION",
    "ALL",
    "ANY",
    "ASC",
    "DESC",
    "PRIMARY",
    "KEY",
    "FOREIGN",
    "REFERENCES",
    "UNIQUE",
    "DEFAULT",
    "AUTO_INCREMENT",
    "CONSTRAINT",
    "WITH",
    "RECURSIVE",
    "TRUNCATE",
    "REPLACE",
    "IGNORE",
    "DUPLICATE",
    "INTERVAL",
    "CAST",
    "CONVERT",
    "USE",
    "SHOW",
    "DESCRIBE",
    "EXPLAIN",
    "GRANT",
    "REVOKE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "TRANSACTION",
    "ENGINE",
    "CHARSET",
    "COLLATE",
    "TEMPORARY",
    "IF",
];

const FUNCTIONS: &[(&str, &str)] = &[
    ("COUNT", "COUNT(expr) — number of rows"),
    ("SUM", "SUM(expr) — sum of values"),
    ("AVG", "AVG(expr) — average of values"),
    ("MIN", "MIN(expr) — minimum value"),
    ("MAX", "MAX(expr) — maximum value"),
    (
        "GROUP_CONCAT",
        "GROUP_CONCAT(expr) — concatenated group values",
    ),
    ("CONCAT", "CONCAT(str1, str2, ...) — concatenate strings"),
    (
        "CONCAT_WS",
        "CONCAT_WS(sep, str1, ...) — concat with separator",
    ),
    ("SUBSTRING", "SUBSTRING(str, pos, len) — substring"),
    ("SUBSTR", "SUBSTR(str, pos, len) — substring"),
    ("LENGTH", "LENGTH(str) — byte length"),
    ("CHAR_LENGTH", "CHAR_LENGTH(str) — character length"),
    ("UPPER", "UPPER(str) — uppercase"),
    ("LOWER", "LOWER(str) — lowercase"),
    ("TRIM", "TRIM(str) — strip whitespace"),
    ("LTRIM", "LTRIM(str) — strip leading whitespace"),
    ("RTRIM", "RTRIM(str) — strip trailing whitespace"),
    ("REPLACE", "REPLACE(str, from, to) — replace substring"),
    ("LEFT", "LEFT(str, len) — leftmost chars"),
    ("RIGHT", "RIGHT(str, len) — rightmost chars"),
    ("LPAD", "LPAD(str, len, pad) — left pad"),
    ("RPAD", "RPAD(str, len, pad) — right pad"),
    ("LOCATE", "LOCATE(substr, str) — position of substring"),
    ("INSTR", "INSTR(str, substr) — position of substring"),
    ("FORMAT", "FORMAT(num, decimals) — formatted number"),
    ("ROUND", "ROUND(num, decimals) — round"),
    ("FLOOR", "FLOOR(num) — round down"),
    ("CEIL", "CEIL(num) — round up"),
    ("CEILING", "CEILING(num) — round up"),
    ("ABS", "ABS(num) — absolute value"),
    ("MOD", "MOD(a, b) — modulo"),
    ("POW", "POW(base, exp) — power"),
    ("POWER", "POWER(base, exp) — power"),
    ("SQRT", "SQRT(num) — square root"),
    ("RAND", "RAND() — random 0..1"),
    ("NOW", "NOW() — current datetime"),
    ("CURDATE", "CURDATE() — current date"),
    ("CURTIME", "CURTIME() — current time"),
    (
        "CURRENT_TIMESTAMP",
        "CURRENT_TIMESTAMP() — current datetime",
    ),
    ("UNIX_TIMESTAMP", "UNIX_TIMESTAMP(date) — epoch seconds"),
    ("FROM_UNIXTIME", "FROM_UNIXTIME(ts) — datetime from epoch"),
    ("DATE", "DATE(expr) — date part"),
    ("TIME", "TIME(expr) — time part"),
    ("YEAR", "YEAR(date) — year"),
    ("MONTH", "MONTH(date) — month"),
    ("DAY", "DAY(date) — day of month"),
    ("HOUR", "HOUR(time) — hour"),
    ("MINUTE", "MINUTE(time) — minute"),
    ("SECOND", "SECOND(time) — second"),
    ("DATE_ADD", "DATE_ADD(date, INTERVAL n unit) — add interval"),
    (
        "DATE_SUB",
        "DATE_SUB(date, INTERVAL n unit) — subtract interval",
    ),
    ("DATEDIFF", "DATEDIFF(d1, d2) — days between"),
    ("DATE_FORMAT", "DATE_FORMAT(date, fmt) — format date"),
    ("COALESCE", "COALESCE(a, b, ...) — first non-null"),
    ("IFNULL", "IFNULL(expr, alt) — alt if null"),
    ("NULLIF", "NULLIF(a, b) — null if equal"),
    ("IF", "IF(cond, a, b) — conditional"),
    ("GREATEST", "GREATEST(a, b, ...) — largest value"),
    ("LEAST", "LEAST(a, b, ...) — smallest value"),
    ("CAST", "CAST(expr AS type) — type cast"),
    ("CONVERT", "CONVERT(expr, type) — type conversion"),
    (
        "JSON_EXTRACT",
        "JSON_EXTRACT(json, path) — extract from JSON",
    ),
    ("JSON_OBJECT", "JSON_OBJECT(k, v, ...) — build JSON object"),
    ("JSON_ARRAY", "JSON_ARRAY(v, ...) — build JSON array"),
    ("MD5", "MD5(str) — MD5 hash"),
    ("SHA2", "SHA2(str, bits) — SHA-2 hash"),
    ("UUID", "UUID() — generate UUID"),
];

// --- Unit tests -------------------------------------------------------------

/// Native read-only transaction protects against effects hidden in a read
/// expression. Setup (`USE` + `CONNECTION_ID()` + `START TRANSACTION READ ONLY`)
/// travels in 1 RTT, `SessionGuard` closes the session on cancel/error/unread
/// (server rolls back on disconnect), and clean read completion rolls back
/// asynchronously off the response path before returning the session to the pool.
async fn governed_read(
    pool: &sqlx::MySqlPool,
    cfg: &ResolvedConfig,
    req: &QueryRequest,
    token: &CancelToken,
) -> Result<QueryResult> {
    let spans = split_statements(req.statement.trim(), SqlDialect::Mysql);
    if spans.is_empty() {
        return Err(types::invalid("empty statement"));
    }
    let scope_db = req.scope_database();
    let db = effective_db(scope_db.as_deref(), cfg);
    let setup = governed_session_setup_sql(db);
    let mut conn =
        SessionGuard::new(acquire_scoped_with_setup(pool, db, Some(token), &setup).await?);
    let mut dirty = spans
        .iter()
        .any(|span| types::sql_leaves_session_state(&span.text));
    let max_rows = req.max_rows.unwrap_or(DEFAULT_MAX_ROWS);
    let single = spans.len() == 1;
    let mut results = Vec::new();
    let mut budget = types::ByteBudget::default();
    let mut unread = false;
    for span in spans {
        let started = Instant::now();
        let limited = types::inject_row_limit(
            &span.text,
            max_rows.saturating_add(1),
            if single { req.offset } else { None },
        );
        let sql = limited.sql;
        let bounded = limited.limited;
        let out = match exec_read_conn(&mut conn, &sql, max_rows, bounded, &mut budget).await {
            Ok(out) => out,
            // A batch keeps its completed results and flags the failing
            // statement (same contract as `run_batch`); a single statement's
            // failure is the request's error.
            Err(e) if !single => {
                dirty = true;
                results.push(types::errored_batch_entry(
                    types::statement_preview(&span.text),
                    e.to_string(),
                ));
                break;
            }
            Err(e) => return Err(e),
        };
        unread |= out.unread;
        let mut result = out.result;
        result.stats.duration_ms = started.elapsed().as_millis() as u64;
        result.stats.row_count = result.rows.len();
        if single {
            result.auto_limited = limited.limited.then_some(max_rows as u64)
        } else {
            types::label_batch_entry(&mut result, &span.text);
        }
        results.push(result);
    }
    if !unread && !dirty {
        // Roll back the read-only transaction asynchronously before returning
        // the session to the pool so the HTTP response does not block on an
        // extra SSH RTT. `SessionGuard` holds ownership until `ROLLBACK`
        // succeeds and closes the session on drop if `ROLLBACK` fails.
        tokio::spawn(async move {
            if sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.is_ok() {
                conn.keep_on_drop();
            }
        });
    }
    // Otherwise `SessionGuard` drops with `close_on_drop = true`: the server
    // rolls the read-only transaction back immediately on disconnect without
    // draining unread rows.
    Ok(types::fold_batch_results(results))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_mode_flag_is_read_from_the_mode_list() {
        assert!(sql_mode_has_no_backslash_escapes(
            "STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES"
        ));
        assert!(sql_mode_has_no_backslash_escapes("no_backslash_escapes"));
        assert!(!sql_mode_has_no_backslash_escapes(
            "STRICT_TRANS_TABLES,ANSI_QUOTES"
        ));
        assert!(!sql_mode_has_no_backslash_escapes(""));
    }

    #[test]
    fn local_infile_detection_and_filename_escaping() {
        for sql in [
            "LOAD DATA LOCAL INFILE '/tmp/a' INTO TABLE t",
            "SELECT 1; LOAD /* source */ DATA LOW_PRIORITY LOCAL INFILE '/tmp/a' INTO TABLE t",
            "LOAD XML LOCAL INFILE '/tmp/a' INTO TABLE t",
        ] {
            assert!(requires_local_infile(sql), "{sql}");
        }
        for sql in [
            "SELECT 'LOAD DATA LOCAL INFILE x'",
            "LOAD DATA INFILE '/server/a' INTO TABLE t",
            "-- LOAD DATA LOCAL INFILE 'x'\nSELECT 1",
        ] {
            assert!(!requires_local_infile(sql), "{sql}");
        }
        assert_eq!(decode_mysql_filename(r"a\nb", '\'', false), "a\nb");
        assert_eq!(decode_mysql_filename(r"a\nb", '\'', true), r"a\nb");
        assert_eq!(decode_mysql_filename(r"a\ab", '\'', false), "aab");
        assert_eq!(decode_mysql_filename("a''b", '\'', false), "a'b");
    }

    /// SH-01/SH-02: the decoder is picked from the column type, and ONLY the
    /// native JSON type is parsed as JSON — text that looks like JSON (`null`,
    /// `123`, `true`, a 30-digit id) must come back as the string it is.
    #[test]
    fn cell_decoder_is_chosen_by_column_type() {
        use CellDecoder::*;
        for (name, want) in [
            ("BOOLEAN", Int),
            ("TINYINT", Int),
            ("SMALLINT", Int),
            ("MEDIUMINT", Int),
            ("INT", Int),
            ("BIGINT", Int),
            ("TINYINT UNSIGNED", UInt),
            ("INT UNSIGNED", UInt),
            ("BIGINT UNSIGNED", UInt),
            ("FLOAT", Float),
            ("DOUBLE", Float),
            ("DECIMAL", Decimal),
            ("JSON", Json),
            ("DATETIME", DateTime),
            ("TIMESTAMP", Timestamp),
            ("DATE", Date),
            ("TIME", Time),
            ("CHAR", Text),
            ("VARCHAR", Text),
            ("TINYTEXT", Text),
            ("TEXT", Text),
            ("MEDIUMTEXT", Text),
            ("LONGTEXT", Text),
            ("ENUM", Text),
            ("BINARY", Bytes),
            ("VARBINARY", Bytes),
            ("BLOB", Bytes),
            ("LONGBLOB", Bytes),
            ("YEAR", Fallback),
            ("BIT", Fallback),
            ("SET", Fallback),
            ("GEOMETRY", Geometry),
            ("NULL", Fallback),
            ("SOMETHING NEW", Fallback),
        ] {
            assert_eq!(cell_decoder(name), want, "{name}");
        }
        // No text/binary type may reach the JSON parser.
        for name in [
            "CHAR",
            "VARCHAR",
            "TEXT",
            "LONGTEXT",
            "ENUM",
            "BLOB",
            "VARBINARY",
        ] {
            assert_ne!(cell_decoder(name), Json, "{name} must not decode as JSON");
        }
    }

    #[test]
    fn capabilities_are_honest() {
        let c = MysqlDriver::default().capabilities();
        assert_eq!(c.engine, Engine::Mysql);
        assert!(c.sql && c.joins && c.multi_statement);
        // Pooled connections ⇒ no session-pinned transactions (was over-promised).
        assert!(!c.transactions);
        // Server-side cancel (KILL QUERY) + EXPLAIN both supported.
        assert!(c.cancel);
        assert!(c.explain);
    }

    #[test]
    fn detects_read_statements() {
        assert!(is_read_statement("SELECT 1"));
        assert!(is_read_statement("  select * from t"));
        assert!(is_read_statement("SHOW TABLES"));
        assert!(is_read_statement("DESC users"));
        assert!(is_read_statement("DESCRIBE users"));
        assert!(is_read_statement("EXPLAIN SELECT 1"));
        assert!(is_read_statement(
            "WITH cte AS (SELECT 1) SELECT * FROM cte"
        ));
        assert!(!is_read_statement(
            "WITH ids AS (SELECT 1 AS id) UPDATE t SET id=2"
        ));
    }

    #[test]
    fn detects_write_statements() {
        assert!(!is_read_statement("INSERT INTO t VALUES (1)"));
        assert!(!is_read_statement("UPDATE t SET a = 1"));
        assert!(!is_read_statement("DELETE FROM t"));
        assert!(!is_read_statement("CREATE TABLE t (id INT)"));
        assert!(!is_read_statement("DROP TABLE t"));
        assert!(!is_read_statement("TRUNCATE t"));
    }

    #[test]
    fn first_keyword_skips_comments() {
        use crate::sql_class::first_keyword;
        assert_eq!(first_keyword("-- a comment\nSELECT 1"), "SELECT");
        assert_eq!(first_keyword("/* block */ UPDATE t"), "UPDATE");
        assert_eq!(first_keyword("   \n  select"), "SELECT");
    }

    #[test]
    fn esc_ident_doubles_backticks() {
        assert_eq!(esc_ident("plain"), "plain");
        assert_eq!(esc_ident("we`ird"), "we``ird");
    }

    #[test]
    fn value_shaping_ints_strings_null() {
        // Ints.
        assert_eq!(int_to_json(Some(42)), serde_json::json!(42));
        assert_eq!(int_to_json(Some(-7)), serde_json::json!(-7));
        assert_eq!(int_to_json(None), Value::Null);
        // Strings.
        assert_eq!(
            string_to_json(Some("ada@example.com".into())),
            serde_json::json!("ada@example.com")
        );
        assert_eq!(string_to_json(None), Value::Null);
        // Floats (and non-finite -> Null).
        assert_eq!(float_to_json(Some(1.5)), serde_json::json!(1.5));
        assert_eq!(float_to_json(None), Value::Null);
        assert_eq!(float_to_json(Some(f64::NAN)), serde_json::json!("NaN"));
    }

    #[test]
    fn value_shaping_temporal() {
        use sqlx::types::chrono::{NaiveDate, NaiveDateTime, NaiveTime};
        // DATETIME → "YYYY-MM-DD HH:MM:SS" (space separator, MySQL's native form).
        let dt = NaiveDate::from_ymd_opt(2024, 1, 15)
            .unwrap()
            .and_hms_opt(10, 30, 0)
            .unwrap();
        assert_eq!(
            temporal_to_json(Some(dt)),
            serde_json::json!("2024-01-15 10:30:00")
        );
        // DATE → "YYYY-MM-DD", TIME → "HH:MM:SS".
        assert_eq!(
            temporal_to_json(Some(NaiveDate::from_ymd_opt(2024, 1, 15).unwrap())),
            serde_json::json!("2024-01-15")
        );
        assert_eq!(
            temporal_to_json(Some(NaiveTime::from_hms_opt(10, 30, 0).unwrap())),
            serde_json::json!("10:30:00")
        );
        // Absent → Null (temporal column with NULL value).
        assert_eq!(temporal_to_json::<NaiveDateTime>(None), Value::Null);
    }
}

#[cfg(test)]
mod cache_isolation_tests {
    use super::*;
    use std::sync::Arc;

    /// A request without a selected database runs in the PROFILE default —
    /// set explicitly with `USE`, never whatever a pooled session was last
    /// switched to — and a selection always wins.
    #[test]
    fn effective_db_is_selection_then_profile_default() {
        let mut cfg = ResolvedConfig {
            lifecycle: None,
            engine: Engine::Mysql,
            host: "127.0.0.1".into(),
            port: 3306,
            user: None,
            password: None,
            database: Some("shop".into()),
            tls: Default::default(),
            params: serde_json::json!({}),
        };
        assert_eq!(effective_db(Some("analytics"), &cfg), Some("analytics"));
        assert_eq!(effective_db(None, &cfg), Some("shop"));
        cfg.database = Some(String::new());
        assert_eq!(effective_db(None, &cfg), None);
        cfg.database = None;
        assert_eq!(effective_db(None, &cfg), None);
    }

    /// DB-02 round-trip guard: scoping a pooled session and capturing its
    /// cancel id is ONE text-protocol `COM_QUERY` (it used to be `USE` or
    /// `SELECT DATABASE()`, then `SELECT CONNECTION_ID()`).
    #[test]
    fn per_run_setup_is_one_round_trip() {
        assert_eq!(
            session_setup_sql(Some("sh`op")),
            "USE `sh``op`; SELECT CONNECTION_ID(), DATABASE()"
        );
        assert_eq!(
            session_setup_sql(None),
            "SELECT CONNECTION_ID(), DATABASE()"
        );
        for sql in [session_setup_sql(Some("x")), session_setup_sql(None)] {
            assert_eq!(sql.matches("SELECT").count(), 1, "{sql}");
        }
    }

    /// DB2-01 round-trip guard: a NEW connection's setup is ONE `SET` (it was
    /// two sequential prepared statements), escaped, version-gated for MySQL 8+
    /// so MySQL < 8.0 stays 1 RTT, with a per-variable fallback for MariaDB /
    /// servers that reject one of the settings.
    #[test]
    fn connect_setup_is_one_statement() {
        let sql = connect_setup_sql("Europe/O'X");
        assert_eq!(
            sql,
            "SET autocommit = 1, time_zone = 'Europe/O''X' /*!80000 , SESSION information_schema_stats_expiry = 86400 */"
        );
        assert_eq!(sql.matches("SET ").count(), 1, "{sql}");
        assert!(
            !sql.contains(';'),
            "one statement, no multi-statement batch"
        );
        let [tz, stats] = connect_setup_fallback_sql("+00:00");
        assert_eq!(tz, "SET autocommit = 1, time_zone = '+00:00'");
        assert_eq!(
            stats,
            "SET autocommit = 1, SESSION information_schema_stats_expiry = 86400"
        );

        let slot = std::sync::atomic::AtomicU8::new(ConnectSetupMode::Combined as u8);
        assert_eq!(ConnectSetupMode::load(&slot), ConnectSetupMode::Combined);
        ConnectSetupMode::TimeZoneOnly.store(&slot);
        assert_eq!(
            ConnectSetupMode::load(&slot),
            ConnectSetupMode::TimeZoneOnly
        );
        ConnectSetupMode::StatsExpiryOnly.store(&slot);
        assert_eq!(
            ConnectSetupMode::load(&slot),
            ConnectSetupMode::StatsExpiryOnly
        );
        ConnectSetupMode::None.store(&slot);
        assert_eq!(ConnectSetupMode::load(&slot), ConnectSetupMode::None);
    }

    #[test]
    fn session_changing_statements_retire_the_pooled_session() {
        for sql in [
            "USE other",
            "SET autocommit = 0",
            "SET sql_safe_updates = 0",
            "START TRANSACTION",
            "BEGIN",
            "LOCK TABLES t WRITE",
            "CREATE TEMPORARY TABLE t (id INT)",
            "SELECT GET_LOCK('x', 10)",
            "CALL refresh_stats()",
            "SELECT id INTO @last FROM t LIMIT 1",
            "SELECT @n := COUNT(*) FROM t",
        ] {
            assert!(types::sql_leaves_session_state(sql), "{sql}");
        }
        for sql in [
            "SELECT * FROM t",
            "DELETE FROM t WHERE id = 1",
            "SHOW TABLES",
            "SELECT into_count FROM t",
            "INSERT INTO t VALUES (1)",
        ] {
            assert!(!types::sql_leaves_session_state(sql), "{sql}");
        }
    }

    #[tokio::test]
    async fn cache_warm_mysql_pool_does_not_wait_for_other_handshake() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = ResolvedConfig {
            lifecycle: None,
            engine: Engine::Mysql,
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            user: Some("fixture".into()),
            password: None,
            database: None,
            tls: Default::default(),
            params: serde_json::json!({}),
        };
        let mut warm_cfg = cfg.clone();
        warm_cfg.port = 1;
        let warm = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://fixture@127.0.0.1:1")
            .unwrap();
        let driver = Arc::new(MysqlDriver::default());
        driver.pools.insert_ready(warm_cfg.cache_key(), warm);
        let slow_driver = driver.clone();
        let slow = tokio::spawn(async move { slow_driver.pool(&cfg).await });
        let (_socket, _) = listener.accept().await.unwrap();
        // A has started its handshake and the fixture deliberately never replies.
        // B must finish BEFORE A, not merely become a little faster.
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(2), driver.pool(&warm_cfg)).await;
        slow.abort();
        let _ = slow.await;
        assert!(
            result.is_ok(),
            "warm B waited behind unrelated pending handshake A"
        );
        assert!(result.unwrap().is_ok());
    }

    #[test]
    fn session_timezone_escapes_backslashes_and_rejects_injection() {
        // Direct SQL builder escapes both `\` and `'` so NO_BACKSLASH_ESCAPES=OFF
        // cannot break out of the quoted literal via `\'`.
        let sql = connect_setup_sql(r"UTC\', @@session.sql_mode='' -- ");
        assert!(
            sql.starts_with(
                r"SET autocommit = 1, time_zone = 'UTC\\'', @@session.sql_mode='''' -- ' "
            ),
            "{sql}"
        );
        let fb = connect_setup_fallback_sql(r"UTC\'");
        assert_eq!(fb[0], r"SET autocommit = 1, time_zone = 'UTC\\'''");

        // Config resolver additionally allowlists valid timezone characters.
        let mut cfg = ResolvedConfig {
            lifecycle: None,
            engine: Engine::Mysql,
            host: "127.0.0.1".into(),
            port: 3306,
            user: None,
            password: None,
            database: None,
            tls: Default::default(),
            params: serde_json::json!({ "timezone": r"UTC\', @@session.sql_mode=''" }),
        };
        assert_eq!(mysql_session_tz(&cfg), "+00:00");
        cfg.params = serde_json::json!({ "timezone": "America/New_York" });
        assert_eq!(mysql_session_tz(&cfg), "America/New_York");
        cfg.params = serde_json::json!({ "timezone": "+03:00" });
        assert_eq!(mysql_session_tz(&cfg), "+03:00");
    }
}
