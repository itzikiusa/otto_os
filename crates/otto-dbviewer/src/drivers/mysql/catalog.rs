//! Unprepared `COM_QUERY` (`sqlx::raw_sql`) catalog lookups for MySQL/MariaDB.
//!
//! Using `sqlx::query_as(...).bind(...)` sends a binary prepared statement
//! (`COM_STMT_PREPARE` + `COM_STMT_EXECUTE` = 2 serial RTTs per cold connection
//! over SSH). Catalog reads (`information_schema.*`, `SHOW INDEX`, `SHOW CREATE`)
//! only interpolate identifier/filter strings; escaping them with
//! [`escape_sql_literal`] and running via `sqlx::raw_sql` cuts every cold
//! catalog read from 2 RTTs to 1 RTT while remaining SQL-injection safe under
//! both `NO_BACKSLASH_ESCAPES = OFF` and `ON`.

use futures_util::TryStreamExt as _;
use otto_core::Result;
use sqlx::{FromRow as _, Row as _};

use super::{acquire, esc_ident, try_get_int, ColumnRow, FkRow, RoutineParamRow, TriggerRow};
use crate::drivers::sql_common::search_patterns;
use crate::types::{
    self, compact_count, ColumnDef, ForeignKey, IndexDef, NodeKind, NodePath, ObjectDetail,
    ObjectHit, ObjectSearchReq, ObjectSearchResult, SchemaNode,
};

/// Format a string as a self-contained MySQL SQL string expression for
/// unprepared `COM_QUERY` (`sqlx::raw_sql`) catalog lookups.
///
/// Safe under BOTH `NO_BACKSLASH_ESCAPES = OFF` and `ON`:
/// - When `value` contains no backslash (`\`), NUL (`\0`), CR/LF, or Ctrl+Z
///   (`\x1a`), emit `'...'` with `'` doubled to `''`. Because no backslash
///   appears inside the literal, MySQL parses it identically in every SQL mode.
/// - Otherwise, emit `CONVERT(X'<hex>' USING utf8mb4)`, which contains only
///   ASCII hex digits `[0-9a-f]` and evaluates to the exact UTF-8 byte sequence
///   regardless of SQL mode, quotes, backslashes, or NUL bytes.
pub(super) fn escape_sql_literal(value: &str) -> String {
    if !value
        .bytes()
        .any(|b| matches!(b, b'\\' | 0 | b'\n' | b'\r' | 0x1a))
    {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('\'');
        for ch in value.chars() {
            if ch == '\'' {
                out.push_str("''");
            } else {
                out.push(ch);
            }
        }
        out.push('\'');
        return out;
    }
    format!(
        "CONVERT(X'{}' USING utf8mb4)",
        hex::encode(value.as_bytes())
    )
}

/// Static folder nodes under `db:<name>` returned in 0 DB RTTs when `counts`
/// is false. Avoids blocking `Tables` & `Views` behind a slow
/// `information_schema.routines UNION ALL information_schema.triggers` scan.
pub(super) fn static_db_folders(parent: &NodePath) -> Vec<SchemaNode> {
    [
        ("tables", "Tables"),
        ("views", "Views"),
        ("procedures", "Procedures"),
        ("functions", "Functions"),
        ("triggers", "Triggers"),
    ]
    .into_iter()
    .map(|(seg, label)| {
        SchemaNode::new(parent.child("folder", seg).to_id(), label, NodeKind::Folder).expandable()
    })
    .collect()
}

pub(super) fn db_routine_trigger_counts_sql(db: &str) -> String {
    let db_lit = escape_sql_literal(db);
    format!(
        "SELECT CAST(routine_type AS CHAR) AS kind, COUNT(*) AS cnt \
         FROM information_schema.routines WHERE routine_schema = {db_lit} \
         GROUP BY routine_type \
         UNION ALL \
         SELECT 'TRIGGER' AS kind, COUNT(*) AS cnt \
         FROM information_schema.triggers WHERE trigger_schema = {db_lit}"
    )
}

pub(super) fn search_objects_sql(req: &ObjectSearchReq) -> String {
    let limit = req.capped();
    let (schema_pattern, pattern) = search_patterns(&req.q);
    let scoped = !req.all_schemas() && schema_pattern.is_none();
    let pat_lit = escape_sql_literal(&pattern);
    let prefix_lit = escape_sql_literal(pattern.strip_prefix('%').unwrap_or(&pattern));
    let mut sql = format!(
        "SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(table_type AS CHAR) \
         FROM information_schema.tables \
         WHERE LOWER(CAST(table_name AS CHAR)) LIKE LOWER({pat_lit}) \
         AND table_schema NOT IN ('information_schema','performance_schema','mysql','sys')"
    );
    use std::fmt::Write as _;
    if scoped {
        let schema_lit = escape_sql_literal(req.schema.as_deref().unwrap_or(""));
        sql.push_str(" AND table_schema = ");
        sql.push_str(&schema_lit);
    }
    if let Some(sp) = schema_pattern {
        let sp_lit = escape_sql_literal(&sp);
        let _ = write!(
            sql,
            " AND LOWER(CAST(table_schema AS CHAR)) LIKE LOWER({sp_lit})"
        );
    }
    // Relevance (C-316): names that start with the term, then the shortest
    // (an exact match first), so the cap keeps the best hits.
    let _ = write!(
        sql,
        " ORDER BY LOWER(CAST(table_name AS CHAR)) LIKE LOWER({prefix_lit}) DESC, \
         CHAR_LENGTH(table_name), table_name, table_schema LIMIT {}",
        limit + 1
    );
    sql
}

pub(super) fn columns_of_sql(db: &str, table: &str, filter: Option<&str>) -> String {
    let db_lit = escape_sql_literal(db);
    let tbl_lit = escape_sql_literal(table);
    match filter.filter(|f| !f.is_empty()) {
        Some(f) => {
            let pat_lit = escape_sql_literal(&format!("%{f}%"));
            format!(
                "SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR) \
                 FROM information_schema.columns \
                 WHERE table_schema = {db_lit} AND table_name = {tbl_lit} \
                 AND LOWER(CAST(column_name AS CHAR)) LIKE LOWER({pat_lit}) \
                 ORDER BY ordinal_position"
            )
        }
        None => format!(
            "SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR) \
             FROM information_schema.columns \
             WHERE table_schema = {db_lit} AND table_name = {tbl_lit} \
             ORDER BY ordinal_position"
        ),
    }
}

pub(super) fn objects_in_folder_sql(
    db: &str,
    table_type: &str,
    filter: Option<&str>,
    counts: bool,
) -> String {
    let db_lit = escape_sql_literal(db);
    let type_lit = escape_sql_literal(table_type);
    let cols = if counts {
        "CAST(table_name AS CHAR), CAST(table_rows AS SIGNED)"
    } else {
        "CAST(table_name AS CHAR)"
    };
    match filter.filter(|f| !f.is_empty()) {
        Some(f) => {
            let pat_lit = escape_sql_literal(&format!("%{f}%"));
            format!(
                "SELECT {cols} FROM information_schema.tables \
                 WHERE table_schema = {db_lit} AND table_type = {type_lit} \
                 AND LOWER(CAST(table_name AS CHAR)) LIKE LOWER({pat_lit}) \
                 ORDER BY table_name"
            )
        }
        None => format!(
            "SELECT {cols} FROM information_schema.tables \
             WHERE table_schema = {db_lit} AND table_type = {type_lit} \
             ORDER BY table_name"
        ),
    }
}

pub(super) fn routines_in_folder_sql(db: &str, routine_type: &str, filter: Option<&str>) -> String {
    let db_lit = escape_sql_literal(db);
    let type_lit = escape_sql_literal(routine_type);
    match filter.filter(|f| !f.is_empty()) {
        Some(f) => {
            let pat_lit = escape_sql_literal(&format!("%{f}%"));
            format!(
                "SELECT CAST(routine_name AS CHAR) FROM information_schema.routines \
                 WHERE routine_schema = {db_lit} AND routine_type = {type_lit} \
                 AND LOWER(CAST(routine_name AS CHAR)) LIKE LOWER({pat_lit}) \
                 ORDER BY routine_name"
            )
        }
        None => format!(
            "SELECT CAST(routine_name AS CHAR) FROM information_schema.routines \
             WHERE routine_schema = {db_lit} AND routine_type = {type_lit} \
             ORDER BY routine_name"
        ),
    }
}

pub(super) fn triggers_in_folder_sql(db: &str, filter: Option<&str>) -> String {
    let db_lit = escape_sql_literal(db);
    match filter.filter(|f| !f.is_empty()) {
        Some(f) => {
            let pat_lit = escape_sql_literal(&format!("%{f}%"));
            format!(
                "SELECT CAST(trigger_name AS CHAR) FROM information_schema.triggers \
                 WHERE trigger_schema = {db_lit} \
                 AND LOWER(CAST(trigger_name AS CHAR)) LIKE LOWER({pat_lit}) \
                 ORDER BY trigger_name"
            )
        }
        None => format!(
            "SELECT CAST(trigger_name AS CHAR) FROM information_schema.triggers \
             WHERE trigger_schema = {db_lit} ORDER BY trigger_name"
        ),
    }
}

pub(super) fn object_columns_sql(db: &str, table: &str) -> String {
    let db_lit = escape_sql_literal(db);
    let tbl_lit = escape_sql_literal(table);
    format!(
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
         WHERE table_schema = {db_lit} AND table_name = {tbl_lit} \
         ORDER BY ordinal_position"
    )
}

pub(super) fn object_fks_sql(db: &str, table: &str) -> String {
    let db_lit = escape_sql_literal(db);
    let tbl_lit = escape_sql_literal(table);
    format!(
        "SELECT CAST(kcu.constraint_name AS CHAR) AS constraint_name, \
                CAST(kcu.column_name AS CHAR) AS column_name, \
                CAST(kcu.referenced_table_schema AS CHAR) AS referenced_table_schema, \
                CAST(kcu.referenced_table_name AS CHAR) AS referenced_table_name, \
                CAST(kcu.referenced_column_name AS CHAR) AS referenced_column_name \
         FROM information_schema.key_column_usage kcu \
         WHERE kcu.table_schema = {db_lit} AND kcu.table_name = {tbl_lit} \
           AND kcu.referenced_table_name IS NOT NULL \
         ORDER BY kcu.constraint_name, kcu.ordinal_position"
    )
}

pub(super) fn object_stats_sql(db: &str, table: &str) -> String {
    let db_lit = escape_sql_literal(db);
    let tbl_lit = escape_sql_literal(table);
    format!(
        "SELECT CAST(table_rows AS SIGNED) FROM information_schema.tables \
         WHERE table_schema = {db_lit} AND table_name = {tbl_lit} AND table_type = 'BASE TABLE'"
    )
}

pub(super) fn routine_params_sql(db: &str, name: &str) -> String {
    let db_lit = escape_sql_literal(db);
    let name_lit = escape_sql_literal(name);
    format!(
        "SELECT CAST(ordinal_position AS SIGNED) AS ordinal_position, \
                CAST(parameter_mode AS CHAR) AS parameter_mode, \
                CAST(parameter_name AS CHAR) AS parameter_name, \
                CAST(dtd_identifier AS CHAR) AS dtd_identifier \
         FROM information_schema.parameters \
         WHERE specific_schema = {db_lit} AND specific_name = {name_lit} \
         ORDER BY ordinal_position"
    )
}

pub(super) fn trigger_meta_sql(db: &str, name: &str) -> String {
    let db_lit = escape_sql_literal(db);
    let name_lit = escape_sql_literal(name);
    format!(
        "SELECT CAST(event_manipulation AS CHAR) AS event_manipulation, \
                CAST(action_timing AS CHAR) AS action_timing, \
                CAST(event_object_table AS CHAR) AS event_object_table \
         FROM information_schema.triggers \
         WHERE trigger_schema = {db_lit} AND trigger_name = {name_lit}"
    )
}

pub(super) fn try_get_opt_i64(row: &sqlx::mysql::MySqlRow, idx: usize) -> Option<i64> {
    if let Ok(v) = row.try_get::<Option<i64>, _>(idx) {
        return v;
    }
    if let Ok(v) = row.try_get::<Option<u64>, _>(idx) {
        return v.map(|n| n as i64);
    }
    if let Ok(Some(s)) = row.try_get::<Option<String>, _>(idx) {
        return s.trim().parse().ok();
    }
    None
}

pub(super) async fn fetch_db_routine_trigger_counts(
    pool: &sqlx::MySqlPool,
    db: &str,
) -> Vec<(String, i64)> {
    let sql = db_routine_trigger_counts_sql(db);
    let rows = match sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };
    rows.into_iter()
        .filter_map(|row| {
            let kind: String = row.try_get(0).ok()?;
            let cnt = try_get_opt_i64(&row, 1).unwrap_or(0);
            Some((kind, cnt))
        })
        .collect()
}

pub(super) async fn fetch_search_objects(
    pool: &sqlx::MySqlPool,
    req: &ObjectSearchReq,
) -> Result<ObjectSearchResult> {
    let limit = req.capped();
    let sql = search_objects_sql(req);
    let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .map_err(types::upstream)?;

    let truncated = rows.len() > limit;
    let mut schemas: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut hits = Vec::new();
    for row in rows.into_iter().take(limit) {
        let schema: String = row.try_get(0).map_err(types::upstream)?;
        let name: String = row.try_get(1).map_err(types::upstream)?;
        let ttype: String = row.try_get(2).map_err(types::upstream)?;
        let (kind, seg, label) = if ttype.eq_ignore_ascii_case("VIEW") {
            (NodeKind::View, "view", "view")
        } else {
            (NodeKind::Table, "table", "table")
        };
        if !req.wants(label) {
            continue;
        }
        schemas.insert(schema.clone());
        let path = NodePath::parse(&format!("db:{schema}"))
            .child(seg, &name)
            .to_id();
        hits.push(ObjectHit {
            schema,
            name,
            kind,
            path,
        });
    }
    Ok(ObjectSearchResult {
        hits,
        truncated,
        scanned: schemas.len(),
        supported: true,
    })
}

pub(super) async fn fetch_columns_of(
    pool: &sqlx::MySqlPool,
    db: &str,
    table: &str,
    parent: &NodePath,
    filter: Option<&str>,
) -> Result<Vec<SchemaNode>> {
    let sql = columns_of_sql(db, table, filter);
    let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .map_err(types::upstream)?;
    rows.into_iter()
        .map(|row| {
            let name: String = row.try_get(0).map_err(types::upstream)?;
            let column_type: String = row.try_get(1).map_err(types::upstream)?;
            Ok(SchemaNode::new(
                parent.child("column", &name).to_id(),
                name,
                NodeKind::Column,
            )
            .with_detail(column_type))
        })
        .collect()
}

pub(super) async fn fetch_objects_in_folder(
    pool: &sqlx::MySqlPool,
    db: &str,
    table_type: &str,
    kind: NodeKind,
    seg: &str,
    filter: Option<&str>,
    counts: bool,
) -> Result<Vec<SchemaNode>> {
    let db_path = NodePath::parse(&format!("db:{db}"));
    let sql = objects_in_folder_sql(db, table_type, filter, counts);
    let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .map_err(types::upstream)?;
    rows.into_iter()
        .map(|row| {
            let name: String = row.try_get(0).map_err(types::upstream)?;
            let node = SchemaNode::new(db_path.child(seg, &name).to_id(), &name, kind).expandable();
            if counts {
                let est = try_get_opt_i64(&row, 1).unwrap_or(0);
                Ok(node.with_detail(compact_count(est)))
            } else {
                Ok(node)
            }
        })
        .collect()
}

pub(super) async fn fetch_routines_in_folder(
    pool: &sqlx::MySqlPool,
    db: &str,
    routine_type: &str,
    kind: NodeKind,
    seg: &str,
    filter: Option<&str>,
) -> Result<Vec<SchemaNode>> {
    let sql = routines_in_folder_sql(db, routine_type, filter);
    let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .map_err(types::upstream)?;
    let db_path = NodePath::parse(&format!("db:{db}"));
    rows.into_iter()
        .map(|row| {
            let name: String = row.try_get(0).map_err(types::upstream)?;
            Ok(SchemaNode::new(
                db_path.child(seg, &name).to_id(),
                name,
                kind,
            ))
        })
        .collect()
}

pub(super) async fn fetch_triggers_in_folder(
    pool: &sqlx::MySqlPool,
    db: &str,
    filter: Option<&str>,
) -> Result<Vec<SchemaNode>> {
    let sql = triggers_in_folder_sql(db, filter);
    let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .map_err(types::upstream)?;
    let db_path = NodePath::parse(&format!("db:{db}"));
    rows.into_iter()
        .map(|row| {
            let name: String = row.try_get(0).map_err(types::upstream)?;
            Ok(SchemaNode::new(
                db_path.child("trigger", &name).to_id(),
                name,
                NodeKind::Trigger,
            ))
        })
        .collect()
}

fn assemble_foreign_keys(rows: Vec<FkRow>) -> Vec<ForeignKey> {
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
    order
        .into_iter()
        .filter_map(|n| by_name.remove(&n))
        .collect()
}

pub(super) async fn fetch_indexes_conn(
    conn: &mut sqlx::MySqlConnection,
    db: &str,
    table: &str,
) -> Result<Vec<IndexDef>> {
    let sql = format!("SHOW INDEX FROM `{}`.`{}`", esc_ident(db), esc_ident(table));
    let rows = match sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(conn)
        .await
    {
        Ok(rows) => rows,
        // Views and permission edge-cases: no indexes rather than a hard error.
        Err(_) => return Ok(Vec::new()),
    };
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

pub(super) async fn fetch_show_create_conn(
    conn: &mut sqlx::MySqlConnection,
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
    let row = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_one(conn)
        .await
        .map_err(types::upstream)?;
    let ddl: String = row.try_get(1).map_err(types::upstream)?;
    Ok(ddl)
}

async fn fetch_catalog_batch_multi(
    conn: &mut sqlx::MySqlConnection,
    db: &str,
    table: &str,
    is_view: bool,
    approx_row_count: bool,
) -> std::result::Result<(Vec<ColumnRow>, Vec<ForeignKey>, Option<i64>), sqlx::Error> {
    let cols_sql = object_columns_sql(db, table);
    if is_view {
        let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(cols_sql))
            .fetch_all(conn)
            .await?;
        let col_rows = rows
            .iter()
            .map(ColumnRow::from_row)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        return Ok((col_rows, Vec::new(), None));
    }

    let fks_sql = object_fks_sql(db, table);
    let (batch_sql, expected_sets) = if approx_row_count {
        let stats_sql = object_stats_sql(db, table);
        (format!("{cols_sql}; {fks_sql}; {stats_sql}"), 3usize)
    } else {
        (format!("{cols_sql}; {fks_sql}"), 2usize)
    };

    let mut stream = sqlx::raw_sql(sqlx::AssertSqlSafe(batch_sql)).fetch_many(conn);
    let mut set_idx = 0usize;
    let mut col_rows = Vec::new();
    let mut fk_rows = Vec::new();
    let mut est = None;
    while let Some(event) = stream.try_next().await? {
        match event {
            sqlx::Either::Left(_) => set_idx += 1,
            sqlx::Either::Right(row) => match set_idx {
                0 => col_rows.push(ColumnRow::from_row(&row)?),
                1 => fk_rows.push(FkRow::from_row(&row)?),
                2 if est.is_none() => {
                    est = try_get_opt_i64(&row, 0);
                }
                _ => {}
            },
        }
    }
    if set_idx < expected_sets {
        return Err(sqlx::Error::Protocol(format!(
            "mysql multi-statement catalog returned {set_idx}/{expected_sets} result sets"
        )));
    }
    Ok((col_rows, assemble_foreign_keys(fk_rows), est))
}

async fn fetch_catalog_sequential(
    conn: &mut sqlx::MySqlConnection,
    db: &str,
    table: &str,
    is_view: bool,
    approx_row_count: bool,
) -> Result<(Vec<ColumnRow>, Vec<ForeignKey>, Option<i64>)> {
    let col_raw = sqlx::raw_sql(sqlx::AssertSqlSafe(object_columns_sql(db, table)))
        .fetch_all(&mut *conn)
        .await
        .map_err(types::upstream)?;
    let col_rows = col_raw
        .iter()
        .map(ColumnRow::from_row)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(types::upstream)?;
    if is_view {
        return Ok((col_rows, Vec::new(), None));
    }
    let fk_raw = sqlx::raw_sql(sqlx::AssertSqlSafe(object_fks_sql(db, table)))
        .fetch_all(&mut *conn)
        .await
        .map_err(types::upstream)?;
    let fk_rows = fk_raw
        .iter()
        .map(FkRow::from_row)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(types::upstream)?;
    let est = if approx_row_count {
        sqlx::raw_sql(sqlx::AssertSqlSafe(object_stats_sql(db, table)))
            .fetch_optional(&mut *conn)
            .await
            .ok()
            .flatten()
            .and_then(|row| try_get_opt_i64(&row, 0))
    } else {
        None
    };
    Ok((col_rows, assemble_foreign_keys(fk_rows), est))
}

async fn fetch_catalog_on_conn(
    conn: &mut sqlx::MySqlConnection,
    db: &str,
    table: &str,
    is_view: bool,
    approx_row_count: bool,
) -> Result<(Vec<ColumnRow>, Vec<ForeignKey>, Option<i64>)> {
    match fetch_catalog_batch_multi(&mut *conn, db, table, is_view, approx_row_count).await {
        Ok(res) => Ok(res),
        // Only fall back to single-statement reads on SQL/protocol errors (e.g.
        // a proxy with CLIENT_MULTI_STATEMENTS disabled); I/O disconnects fail
        // cleanly without burning an extra round-trip.
        Err(sqlx::Error::Database(_) | sqlx::Error::Protocol(_)) => {
            fetch_catalog_sequential(conn, db, table, is_view, approx_row_count).await
        }
        Err(e) => Err(types::upstream(e)),
    }
}

/// Fetch full table/view detail using unprepared `COM_QUERY` and at most 1–2
/// pooled connections (never fanning out 4–5 concurrent acquires that trigger
/// cold TCP+TLS+MySQL handshakes on a fresh SSH-tunneled pool).
pub(super) async fn fetch_object_detail_core(
    pool: &sqlx::MySqlPool,
    db: &str,
    table: &str,
    is_view: bool,
    approx_row_count: bool,
) -> Result<ObjectDetail> {
    let mut conn = acquire(pool).await?;

    // Only parallelize `SHOW INDEX` onto a second connection when the pool
    // ALREADY has another warm idle session (0 cold handshakes). On a fresh
    // pool (0 remaining idle conns), reuse the single checked-out connection
    // with batched multi-statement `information_schema` reads.
    let (col_rows, foreign_keys, est, indexes, ddl) = if !is_view && pool.num_idle() >= 1 {
        let primary = async {
            let (cols, fks, est) =
                fetch_catalog_on_conn(&mut conn, db, table, false, approx_row_count).await?;
            let ddl = fetch_show_create_conn(&mut conn, db, table, false)
                .await
                .ok();
            Ok::<_, otto_core::Error>((cols, fks, est, ddl))
        };
        let secondary = async {
            let mut idx_conn = acquire(pool).await?;
            fetch_indexes_conn(&mut idx_conn, db, table).await
        };
        let (primary_res, idx_res) = tokio::join!(primary, secondary);
        let (cols, fks, est, ddl) = primary_res?;
        (cols, fks, est, idx_res?, ddl)
    } else {
        let (cols, fks, est) =
            fetch_catalog_on_conn(&mut conn, db, table, is_view, approx_row_count).await?;
        let indexes = if is_view {
            Vec::new()
        } else {
            fetch_indexes_conn(&mut conn, db, table).await?
        };
        let ddl = fetch_show_create_conn(&mut conn, db, table, is_view)
            .await
            .ok();
        (cols, fks, est, indexes, ddl)
    };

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

pub(super) async fn fetch_routine_params(
    conn: &mut sqlx::MySqlConnection,
    db: &str,
    name: &str,
) -> Vec<RoutineParamRow> {
    let sql = routine_params_sql(db, name);
    let rows = match sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(conn)
        .await
    {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };
    rows.iter()
        .filter_map(|row| RoutineParamRow::from_row(row).ok())
        .collect()
}

pub(super) async fn fetch_show_create_routine_conn(
    conn: &mut sqlx::MySqlConnection,
    db: &str,
    name: &str,
    is_function: bool,
) -> Result<Option<String>> {
    let kw = if is_function { "FUNCTION" } else { "PROCEDURE" };
    let sql = format!("SHOW CREATE {kw} `{}`.`{}`", esc_ident(db), esc_ident(name));
    let row = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_one(conn)
        .await
        .map_err(types::upstream)?;
    let ddl: Option<String> = row.try_get(2).map_err(types::upstream)?;
    Ok(ddl)
}

pub(super) async fn fetch_trigger_meta(
    conn: &mut sqlx::MySqlConnection,
    db: &str,
    name: &str,
) -> Result<Option<TriggerRow>> {
    let sql = trigger_meta_sql(db, name);
    let row = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_optional(conn)
        .await
        .map_err(types::upstream)?;
    row.as_ref()
        .map(TriggerRow::from_row)
        .transpose()
        .map_err(types::upstream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_sql_literal_handles_plain_and_quoted_strings() {
        assert_eq!(escape_sql_literal(""), "''");
        assert_eq!(escape_sql_literal("shopdb"), "'shopdb'");
        assert_eq!(escape_sql_literal("it's \"quoted\""), "'it''s \"quoted\"'");
        assert_eq!(escape_sql_literal("a''b"), "'a''''b'");
        assert_eq!(escape_sql_literal("%orders%"), "'%orders%'");
    }

    #[test]
    fn escape_sql_literal_neutralizes_injection_backslashes_nuls_and_control_bytes() {
        // Classic quote-breakout payload stays strictly inside single quotes.
        let q_inj = escape_sql_literal("'; DROP TABLE users; --");
        assert_eq!(q_inj, "'''; DROP TABLE users; --'");
        assert!(q_inj.starts_with('\'') && q_inj.ends_with('\''));
        // Inside the outer quotes, every single quote must be paired (`''`).
        let inner = &q_inj[1..q_inj.len() - 1];
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                assert_eq!(chars.next(), Some('\''), "unpaired quote in {q_inj}");
            }
        }

        // Backslash breakout (dangerous under NO_BACKSLASH_ESCAPES = OFF) uses
        // mode-independent hex literal with zero quotes/backslashes.
        let bs_inj = escape_sql_literal("foo\\'; DROP TABLE users; --");
        assert!(
            bs_inj.starts_with("CONVERT(X'") && bs_inj.ends_with("' USING utf8mb4)"),
            "expected hex literal for backslash input, got: {bs_inj}"
        );
        let hex_part = bs_inj
            .strip_prefix("CONVERT(X'")
            .unwrap()
            .strip_suffix("' USING utf8mb4)")
            .unwrap();
        assert!(hex_part.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            hex::decode(hex_part).unwrap(),
            b"foo\\'; DROP TABLE users; --"
        );

        // NUL byte, CR/LF, and Ctrl+Z never leak raw bytes into SQL wire text.
        for payload in ["a\0b", "a\0' OR 1=1 --", "a\nb", "a\rb", "a\x1ab"] {
            let escaped = escape_sql_literal(payload);
            assert!(
                escaped.starts_with("CONVERT(X'") && escaped.ends_with("' USING utf8mb4)"),
                "payload {payload:?} -> {escaped}"
            );
            assert!(!escaped.contains('\0'));
            assert!(!escaped.contains('\n'));
            assert!(!escaped.contains('\r'));
            assert!(!escaped.contains('\x1a'));
            let hex_part = escaped
                .strip_prefix("CONVERT(X'")
                .unwrap()
                .strip_suffix("' USING utf8mb4)")
                .unwrap();
            assert_eq!(hex::decode(hex_part).unwrap(), payload.as_bytes());
        }
    }

    #[test]
    fn static_db_folders_returns_all_five_expandable_folders() {
        let parent = NodePath::parse("db:shopdb");
        let folders = static_db_folders(&parent);
        let pairs: Vec<(&str, &str, bool)> = folders
            .iter()
            .map(|n| (n.id.as_str(), n.label.as_str(), n.has_children))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("db:shopdb/folder:tables", "Tables", true),
                ("db:shopdb/folder:views", "Views", true),
                ("db:shopdb/folder:procedures", "Procedures", true),
                ("db:shopdb/folder:functions", "Functions", true),
                ("db:shopdb/folder:triggers", "Triggers", true),
            ]
        );
    }

    #[test]
    fn catalog_sql_builders_embed_escaped_literals_without_bind_placeholders() {
        let req = ObjectSearchReq {
            q: "it's".into(),
            schema: Some("shop\\db".into()),
            scope: "schema".into(),
            kinds: Vec::new(),
            limit: 50,
        };
        let search = search_objects_sql(&req);
        assert!(!search.contains('?'));
        assert!(search.contains("'%it''s%'"));
        assert!(search.contains("CONVERT(X'"));
        assert!(search.ends_with("LIMIT 51"));

        let cols = columns_of_sql("shopdb", "it's \"quoted\"", Some("ord'er"));
        assert!(!cols.contains('?'));
        assert!(cols.contains("'it''s \"quoted\"'"));
        assert!(cols.contains("'%ord''er%'"));

        let objs = objects_in_folder_sql("shopdb", "BASE TABLE", None, true);
        assert!(!objs.contains('?'));
        assert!(objs.contains("CAST(table_rows AS SIGNED)"));

        let fks = object_fks_sql("shopdb", "orders");
        assert!(!fks.contains('?'));
        assert!(fks.contains("kcu.table_schema = 'shopdb'"));
        assert!(fks.contains("kcu.table_name = 'orders'"));
    }

    #[test]
    fn perf_guard_mysql_static_folders_and_unprepared_catalog_sql() {
        // 0-RTT db:<name> folder expand returns all 5 static folders directly.
        let folders = static_db_folders(&NodePath::parse("db:shop"));
        assert_eq!(folders.len(), 5);
        assert_eq!(folders[0].id, "db:shop/folder:tables");

        // Unprepared COM_QUERY catalog SQL uses 0 `?` prepared placeholders (0 COM_STMT_PREPARE)
        // and neutralizes single-quote, backslash, NUL, and SQL-comment breakouts.
        let req = ObjectSearchReq {
            q: "a' OR 1=1 --".into(),
            schema: Some("db\\x\0".into()),
            scope: "schema".into(),
            kinds: Vec::new(),
            limit: 25,
        };
        for sql in [
            search_objects_sql(&req),
            columns_of_sql("shop", "orders'; --", Some("col\\x")),
            objects_in_folder_sql("shop", "BASE TABLE", None, false),
            object_fks_sql("shop", "orders"),
            db_routine_trigger_counts_sql("shop"),
        ] {
            assert!(
                !sql.contains('?'),
                "catalog SQL must use unprepared COM_QUERY without `?` bind placeholders: {sql}"
            );
            assert!(!sql.contains('\0'));
        }
        assert!(escape_sql_literal("foo\\'; --").starts_with("CONVERT(X'"));
        assert_eq!(escape_sql_literal("a'b"), "'a''b'");
    }
}
