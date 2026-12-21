//! The usage store (ClickHouse) side of Settings → Storage: bytes per table
//! from `system.parts`, and whole partitions older than a window.
//!
//! A partition is dropped only when the NEWEST row in it is older than the
//! window (its parts' `max_date` / `max_time`, which ClickHouse keeps from the
//! partition key's date column). A table whose partition key has no date
//! reads as 1970 and is never selected. Dropping a partition removes its
//! files at once — no mutation rewrites the rest of the table.

use otto_core::{Error, Result};
use serde_json::Value;

use super::{Gone, StorageCtx};

const SIZES_SQL: &str = "SELECT concat(database, '.', table) AS t, sum(bytes_on_disk) AS b \
     FROM system.parts WHERE active AND database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
     GROUP BY t ORDER BY b DESC";

/// `(database.table, bytes)` of every table, and why it is empty when it is.
/// When `wake` is `false`, a parked usage store is left asleep (`Ok(None)`) so
/// opening Settings → Storage never pays a ~4 s cold ClickHouse spawn; passing
/// `wake = true` (explicit `?refresh=true`) wakes it once without resetting the
/// idle clock.
/// Parse a ClickHouse `UInt64` JSON field whether emitted as a JSON integer or
/// as a quoted decimal string (`output_format_json_quote_64bit_integers=1`).
fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok())
}

pub async fn table_bytes(ctx: &dyn StorageCtx, wake: bool) -> (Vec<(String, u64)>, Option<String>) {
    let Some(ch) = ctx.clickhouse() else {
        return (Vec::new(), Some("The usage store is not running.".into()));
    };
    match ch.query_rows_background(SIZES_SQL, wake).await {
        Ok(Some(rows)) => (
            rows.iter()
                .filter_map(|r| Some((r.get("t")?.as_str()?.to_string(), json_u64(r.get("b")?)?)))
                .collect(),
            None,
        ),
        Ok(None) => (
            Vec::new(),
            Some(
                "The usage store is sleeping. Click Refresh to wake it for per-table sizes.".into(),
            ),
        ),
        Err(e) => (
            Vec::new(),
            Some(format!("Could not read the usage store: {e}")),
        ),
    }
}

/// Partitions whose newest row is more than `days` old.
fn old_partitions_sql(days: u32) -> String {
    format!(
        "SELECT database, table, partition_id, any(partition) AS partition, sum(rows) AS rows, \
         sum(bytes_on_disk) AS bytes, min(greatest(min_date, toDate(min_time))) AS oldest, \
         (max(greatest(max_date, toDate(max_time))) < today() - {days}) AS eligible \
         FROM system.parts WHERE active \
         GROUP BY database, table, partition_id \
         HAVING max(greatest(max_date, toDate(max_time))) > toDate('1970-01-01') \
         ORDER BY database, table, partition_id"
    )
}

/// One partition the clean-up selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldPartition {
    pub table: String,
    pub id: String,
    pub label: String,
    pub rows: u64,
    pub bytes: u64,
}

/// The rows of [`old_partitions_sql`] that belong to the category's tables.
pub fn select(rows: &[Value], prefixes: &[&str]) -> Vec<OldPartition> {
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let s = |k: &str| r.get(k).and_then(Value::as_str);
        let (Some(db), Some(tbl)) = (s("database"), s("table")) else {
            continue;
        };
        // Avoid allocating `format!("{db}.{tbl}")` for non-matching tables.
        let matches = prefixes.iter().any(|p| match p.split_once('.') {
            Some((p_db, p_tbl)) => db == p_db && tbl.starts_with(p_tbl),
            None => db.starts_with(p),
        });
        if !matches {
            continue;
        }
        let id = s("partition_id").unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let mut table = String::with_capacity(db.len() + 1 + tbl.len());
        table.push_str(db);
        table.push('.');
        table.push_str(tbl);
        out.push(OldPartition {
            id: id.to_string(),
            label: s("partition").unwrap_or_default().to_string(),
            rows: r.get("rows").and_then(json_u64).unwrap_or(0),
            bytes: r.get("bytes").and_then(json_u64).unwrap_or(0),
            table,
        });
    }
    out
}

/// `ALTER TABLE `db`.`table` DROP PARTITION ID '…'`, every name quoted.
pub fn drop_sql(p: &OldPartition) -> String {
    let (db, table) = p.table.split_once('.').unwrap_or(("default", &p.table));
    let mut out = String::with_capacity(db.len() + table.len() + p.id.len() + 40);
    out.push_str("ALTER TABLE ");
    push_backtick_ident(&mut out, db);
    out.push('.');
    push_backtick_ident(&mut out, table);
    out.push_str(" DROP PARTITION ID '");
    let mut start = 0usize;
    for (i, &b) in p.id.as_bytes().iter().enumerate() {
        if b == b'\\' || b == b'\'' {
            out.push_str(&p.id[start..i]);
            out.push('\\');
            out.push(b as char);
            start = i + 1;
        }
    }
    out.push_str(&p.id[start..]);
    out.push('\'');
    out
}

fn push_backtick_ident(out: &mut String, s: &str) {
    out.push('`');
    let mut start = 0usize;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if b == b'`' {
            out.push_str(&s[start..i]);
            out.push_str("``");
            start = i + 1;
        }
    }
    out.push_str(&s[start..]);
    out.push('`');
}

pub async fn partitions(
    ctx: &dyn StorageCtx,
    prefixes: Vec<&'static str>,
    days: u32,
    apply: bool,
) -> Result<(Vec<Gone>, Option<String>)> {
    let ch = ctx
        .clickhouse()
        .ok_or_else(|| Error::Conflict("the usage store is not running".into()))?;
    let rows = ch
        .query_rows_background(&old_partitions_sql(days), true)
        .await?
        .unwrap_or_default();
    let (parts, oldest) = partition_plan(rows, &prefixes);
    let mut out = Vec::with_capacity(parts.len());
    for p in parts {
        if apply {
            ch.exec(&drop_sql(&p)).await?;
        }
        out.push(Gone {
            kind: "partition",
            what: format!("{} · {}", p.table, p.label),
            count: p.rows,
            bytes: p.bytes,
        });
    }
    Ok((out, oldest))
}

/// Preview and apply share one plan. Age is based on the newest row for
/// deletion, but on the oldest retained row for the survival estimate.
pub(super) fn partition_plan(
    rows: Vec<Value>,
    prefixes: &[&str],
) -> (Vec<OldPartition>, Option<String>) {
    let (old, kept): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| {
        json_u64(&row["eligible"]) == Some(1) || row["eligible"].as_bool() == Some(true)
    });
    let oldest = kept
        .iter()
        .filter(|row| !select(std::slice::from_ref(*row), prefixes).is_empty())
        .filter_map(|row| row["oldest"].as_str())
        .filter(|stamp| *stamp > "1970-01-01")
        .min()
        .map(str::to_owned);
    let parts = select(&old, prefixes);
    (parts, oldest)
}
