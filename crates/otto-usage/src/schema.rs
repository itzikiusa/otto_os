//! ClickHouse DDL for the usage + metrics tables. Retention is expressed as a
//! `MergeTree` `TTL` on the partition date column, so old data is dropped
//! automatically during background merges — and the window can be changed live
//! with `ALTER TABLE ... MODIFY TTL` (see [`alter_ttl_sql`]).
//!
//! ## Work-attribution columns (B1)
//!
//! Nine nullable `LowCardinality(String)` columns were added to `usage_events` to
//! carry work-graph dimensions (repo / branch / PR / story / swarm-task /
//! workflow / channel / review / origin). The `CREATE TABLE IF NOT EXISTS` DDL
//! includes them from now on so fresh installs get them automatically.
//!
//! Existing installs that already have the table but lack those columns are
//! upgraded by [`add_workref_columns_sql`] — a sequence of `ALTER TABLE ... ADD
//! COLUMN IF NOT EXISTS` statements run at startup after schema init.

/// `CREATE TABLE IF NOT EXISTS` for both tables, with a `{retention_days}` TTL.
pub fn schema_sql(retention_days: u32) -> String {
    let ttl = retention_days.max(1);
    format!(
        "CREATE TABLE IF NOT EXISTS usage_events (
    ts                 DateTime64(3) DEFAULT now64(3),
    event_date         Date DEFAULT toDate(ts),
    workspace_id       String,
    session_id         String,
    provider           LowCardinality(String),
    model              LowCardinality(String),
    kind               LowCardinality(String),
    input_tokens       UInt64,
    output_tokens      UInt64,
    cache_read_tokens  UInt64,
    cache_write_tokens UInt64,
    cost_usd           Float64,
    duration_ms        UInt64,
    -- work-graph attribution (B1); nullable, empty on old rows
    repo_id            LowCardinality(String) DEFAULT '',
    branch             LowCardinality(String) DEFAULT '',
    pr_number          LowCardinality(String) DEFAULT '',
    story_id           LowCardinality(String) DEFAULT '',
    swarm_task_id      LowCardinality(String) DEFAULT '',
    workflow_id        LowCardinality(String) DEFAULT '',
    channel            LowCardinality(String) DEFAULT '',
    review_id          LowCardinality(String) DEFAULT '',
    origin             LowCardinality(String) DEFAULT ''
) ENGINE = MergeTree
PARTITION BY toYYYYMM(event_date)
ORDER BY (event_date, provider, session_id, ts)
TTL event_date + INTERVAL {ttl} DAY
SETTINGS ttl_only_drop_parts = 1, old_parts_lifetime = 60;

CREATE TABLE IF NOT EXISTS system_metrics (
    ts              DateTime64(3) DEFAULT now64(3),
    metric_date     Date DEFAULT toDate(ts),
    host            LowCardinality(String),
    cpu_pct         Float64,
    mem_used_mb     Float64,
    mem_total_mb    Float64,
    mem_pct         Float64,
    load_avg_1      Float64,
    process_rss_mb  Float64,
    process_cpu_pct Float64,
    active_sessions UInt32
) ENGINE = MergeTree
PARTITION BY toYYYYMM(metric_date)
ORDER BY (metric_date, ts)
TTL metric_date + INTERVAL {ttl} DAY
SETTINGS ttl_only_drop_parts = 1, old_parts_lifetime = 60;"
    )
}

/// The two usage tables with their partition date column and sort key —
/// what [`repartition_sql`] rebuilds a drifted table with.
pub const PARTITIONED_TABLES: [(&str, &str, &str); 2] = [
    (
        "usage_events",
        "event_date",
        "(event_date, provider, session_id, ts)",
    ),
    ("system_metrics", "metric_date", "(metric_date, ts)"),
];

/// `system.tables.partition_key` of `table` (empty = unpartitioned).
pub fn partition_key_sql(table: &str) -> String {
    format!(
        "SELECT partition_key FROM system.tables \
WHERE database = currentDatabase() AND name = '{table}'"
    )
}

/// Copy step of the one-time repartition of a table created before the DDL
/// had `PARTITION BY` (`CREATE TABLE IF NOT EXISTS` never upgrades it, so
/// every TTL expiry and purge mutation rewrote the whole table): build
/// `<table>_repart` with the current DDL's partitioning and copy every row.
/// The original is untouched until the caller verifies the row counts and
/// swaps ([`swap_sql`]); a leftover `_repart` from a crashed attempt is
/// dropped first, so the step is idempotent.
pub fn repartition_sql(table: &str, date_col: &str, order_by: &str, retention_days: u32) -> String {
    let ttl = retention_days.max(1);
    format!(
        "DROP TABLE IF EXISTS {table}_repart SYNC;
CREATE TABLE {table}_repart AS {table} ENGINE = MergeTree
PARTITION BY toYYYYMM({date_col})
ORDER BY {order_by}
TTL {date_col} + INTERVAL {ttl} DAY
SETTINGS ttl_only_drop_parts = 1, old_parts_lifetime = 60;
INSERT INTO {table}_repart SELECT * FROM {table}"
    )
}

/// Atomic swap of the repartitioned copy into place, then drop the old data.
pub fn swap_sql(table: &str) -> String {
    format!(
        "EXCHANGE TABLES {table} AND {table}_repart;
DROP TABLE {table}_repart SYNC"
    )
}

/// `ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS …` for each work-ref
/// dimension. Run once on startup after `schema_sql` so that tables created
/// before B1 gain the new columns automatically. Existing rows backfill the
/// column's `DEFAULT ''` (empty string = "not set"). Safe to re-run.
pub fn add_workref_columns_sql() -> String {
    // ClickHouse `ALTER TABLE … ADD COLUMN IF NOT EXISTS` is idempotent and
    // non-blocking on local mode — columns with a `DEFAULT` expression cause
    // no write amplification on existing data (the default is evaluated at
    // query time from metadata, not materialised).
    "ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS repo_id       LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS branch        LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS pr_number     LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS story_id      LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS swarm_task_id LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS workflow_id   LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS channel       LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS review_id     LowCardinality(String) DEFAULT '';
ALTER TABLE usage_events ADD COLUMN IF NOT EXISTS origin        LowCardinality(String) DEFAULT '';"
    .to_string()
}

/// Minimum retention window for the daily rollup table (6 months), even when
/// raw event tables expire sooner.
pub const MIN_ROLLUP_RETENTION_DAYS: u32 = 180;

/// Effective retention window for `usage_rollup_daily`: at least 6 months
/// ([`MIN_ROLLUP_RETENTION_DAYS`]), or `retention_days` when longer.
pub fn rollup_retention_days(retention_days: u32) -> u32 {
    retention_days.max(MIN_ROLLUP_RETENTION_DAYS)
}

/// Add to both event tables before updating the view, and to the rollup
/// without reprocessing expired source rows. Old prices remain unattributed.
fn price_columns(table: &str) -> String {
    format!(
        "ALTER TABLE {table}
        ADD COLUMN IF NOT EXISTS price_basis LowCardinality(String) DEFAULT 'unknown',
        ADD COLUMN IF NOT EXISTS priced_as_of LowCardinality(String) DEFAULT '',
        ADD COLUMN IF NOT EXISTS cache_write_1h_tokens UInt64 DEFAULT 0,
        ADD COLUMN IF NOT EXISTS account_id LowCardinality(String) DEFAULT '',
        ADD COLUMN IF NOT EXISTS billing_mode LowCardinality(String) DEFAULT ''"
    )
}

/// Pre-aggregated daily rollup table over `usage_accounted` (zero `FINAL` on
/// dashboard/budget/report reads), with a 6-month minimum TTL so historical
/// aggregates survive shorter raw-event retention windows.
pub fn rollup_schema_sql(retention_days: u32) -> String {
    let rollup_ttl = rollup_retention_days(retention_days);
    format!(
        "CREATE TABLE IF NOT EXISTS usage_rollup_daily (
    event_date         Date,
    workspace_id       String,
    session_id         String,
    provider           LowCardinality(String),
    model              LowCardinality(String),
    events             UInt64,
    input_tokens       UInt64,
    output_tokens      UInt64,
    cache_read_tokens  UInt64,
    cache_write_tokens UInt64,
    cost_usd           Float64,
    duration_ms        UInt64,
    last_ts            DateTime64(3)
) ENGINE = MergeTree
PARTITION BY toYYYYMM(event_date)
ORDER BY (event_date, provider, session_id, model, workspace_id)
TTL event_date + INTERVAL {rollup_ttl} DAY
SETTINGS ttl_only_drop_parts = 1, old_parts_lifetime = 60;
{};
ALTER TABLE usage_rollup_daily ADD COLUMN IF NOT EXISTS long_prompt UInt8 DEFAULT 0;",
        price_columns("usage_rollup_daily")
    )
}

/// `ALTER TABLE ... MODIFY TTL` for all usage + metrics tables — applies a new
/// retention window to existing tables without recreating them.
///
/// `usage_rollup_daily` always retains at least [`MIN_ROLLUP_RETENTION_DAYS`]
/// (6 months) so pre-aggregated history outlives shorter raw-event windows.
///
/// `materialize_ttl_after_modify=0`: by default every `MODIFY TTL` queues a
/// `MATERIALIZE TTL` mutation that rewrites every part (the live usage part
/// had reached mutation version 218 from one alter per boot). Background TTL
/// merges apply the new window anyway, so skip the rewrite. Callers also skip
/// the alter entirely when the window is unchanged ([`parse_ttl_days`]).
pub fn alter_ttl_sql(retention_days: u32) -> String {
    let ttl = retention_days.max(1);
    let rollup_ttl = rollup_retention_days(retention_days);
    format!(
        "ALTER TABLE usage_events MODIFY TTL event_date + INTERVAL {ttl} DAY \
SETTINGS materialize_ttl_after_modify = 0;
ALTER TABLE system_metrics MODIFY TTL metric_date + INTERVAL {ttl} DAY \
SETTINGS materialize_ttl_after_modify = 0;
ALTER TABLE usage_events_durable MODIFY TTL event_date + INTERVAL {ttl} DAY \
SETTINGS materialize_ttl_after_modify = 0;
ALTER TABLE usage_rollup_daily MODIFY TTL event_date + INTERVAL {rollup_ttl} DAY \
SETTINGS materialize_ttl_after_modify = 0;"
    )
}

/// `SELECT name, engine_full FROM system.tables` for the usage, metrics, and
/// rollup tables — read before an alter to learn the TTL each table already has.
pub const TABLE_TTLS_SQL: &str = "SELECT name, engine_full FROM system.tables \
WHERE database = currentDatabase() AND name IN ('usage_events', 'system_metrics', 'usage_events_durable', 'usage_rollup_daily')";

/// The day count of a table's `TTL <col> + toIntervalDay(N)` clause, from its
/// `system.tables.engine_full`. `None` when there is no (day-interval) TTL.
pub fn parse_ttl_days(engine_full: &str) -> Option<u32> {
    let ttl = &engine_full[engine_full.find("TTL ")?..];
    let rest = &ttl[ttl.find("toIntervalDay(")? + "toIntervalDay(".len()..];
    rest[..rest.find(')')?].trim().parse().ok()
}

/// Short `old_parts_lifetime` for both tables, so outdated parts left behind
/// by merges are deleted after a minute instead of eight (they were 135 MB of
/// a 141 MB store). Idempotent; run at startup.
///
/// `ttl_only_drop_parts = 1`: with month partitions an expired month is
/// dropped as whole parts instead of being rewritten row by row.
pub fn parts_lifetime_sql() -> &'static str {
    "ALTER TABLE usage_events MODIFY SETTING old_parts_lifetime = 60, ttl_only_drop_parts = 1;
ALTER TABLE system_metrics MODIFY SETTING old_parts_lifetime = 60, ttl_only_drop_parts = 1;"
}

/// Additive durable ingestion storage. Legacy rows are never rewritten. FINAL
/// deduplicates only journal-delivered rows, partitioned by the event's month;
/// reporting predicates on event_date prune partitions before the merge.
pub fn ingestion_schema_sql(retention_days: u32) -> String {
    let legacy = schema_sql(retention_days);
    let table = legacy.split(";\n").next().unwrap_or(&legacy);
    let durable = table
        .replace(
            "CREATE TABLE IF NOT EXISTS usage_events (",
            "CREATE TABLE IF NOT EXISTS usage_events_durable (\n    event_id String,",
        )
        .replace("ENGINE = MergeTree", "ENGINE = ReplacingMergeTree")
        .replace(
            "ORDER BY (event_date, provider, session_id, ts)",
            "ORDER BY (event_date, session_id, event_id)",
        );
    format!(
        "{durable};\n{};\n{};\nCREATE OR REPLACE VIEW usage_accounted AS SELECT * FROM usage_events UNION ALL SELECT * EXCEPT(event_id) FROM usage_events_durable FINAL",
        price_columns("usage_events"),
        price_columns("usage_events_durable")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alter_ttl_skips_the_materialize_rewrite() {
        let sql = alter_ttl_sql(90);
        assert_eq!(sql.matches("materialize_ttl_after_modify = 0").count(), 4);
        assert!(sql.contains("ALTER TABLE usage_events MODIFY TTL event_date + INTERVAL 90 DAY"));
        assert!(sql.contains("metric_date + INTERVAL 90 DAY"));
        assert!(
            sql.contains("ALTER TABLE usage_rollup_daily MODIFY TTL event_date + INTERVAL 180 DAY"),
            "rollup keeps at least 180-day TTL when raw retention is 90"
        );
        let sql30 = alter_ttl_sql(30);
        assert!(
            sql30.contains(
                "ALTER TABLE usage_rollup_daily MODIFY TTL event_date + INTERVAL 180 DAY"
            ),
            "rollup keeps at least 180-day TTL when raw retention is 30"
        );
        let sql365 = alter_ttl_sql(365);
        assert!(
            sql365.contains(
                "ALTER TABLE usage_rollup_daily MODIFY TTL event_date + INTERVAL 365 DAY"
            ),
            "rollup extends beyond 180 days when raw retention is larger"
        );
        assert!(alter_ttl_sql(0).contains("INTERVAL 1 DAY"), "floored at 1");
    }

    #[test]
    fn rollup_schema_defines_daily_mergetree_with_min_180_day_ttl() {
        assert_eq!(MIN_ROLLUP_RETENTION_DAYS, 180);
        assert_eq!(rollup_retention_days(0), 180);
        assert_eq!(rollup_retention_days(30), 180);
        assert_eq!(rollup_retention_days(180), 180);
        assert_eq!(rollup_retention_days(365), 365);

        let ddl = rollup_schema_sql(30);
        assert!(ddl.contains("CREATE TABLE IF NOT EXISTS usage_rollup_daily"));
        assert!(ddl.contains("ENGINE = MergeTree"));
        assert!(ddl.contains("PARTITION BY toYYYYMM(event_date)"));
        assert!(ddl.contains("ORDER BY (event_date, provider, session_id, model, workspace_id)"));
        assert!(ddl.contains("TTL event_date + INTERVAL 180 DAY"));
        assert!(ddl.contains("ttl_only_drop_parts = 1"));
        assert!(ddl.contains("old_parts_lifetime = 60"));
        assert!(TABLE_TTLS_SQL.contains("'usage_rollup_daily'"));
    }

    #[test]
    fn repartition_copies_into_a_partitioned_twin_then_swaps() {
        let (t, d, o) = PARTITIONED_TABLES[0];
        let sql = repartition_sql(t, d, o, 90);
        assert!(sql.starts_with("DROP TABLE IF EXISTS usage_events_repart SYNC;"));
        assert!(sql.contains("PARTITION BY toYYYYMM(event_date)"));
        assert!(sql.contains("ttl_only_drop_parts = 1"));
        assert!(sql.contains("INSERT INTO usage_events_repart SELECT * FROM usage_events"));
        assert!(swap_sql(t).starts_with("EXCHANGE TABLES usage_events AND usage_events_repart;"));
        assert!(schema_sql(30).matches("ttl_only_drop_parts = 1").count() == 2);
    }

    #[test]
    fn parse_ttl_days_reads_engine_full() {
        let ef = "MergeTree PARTITION BY toYYYYMM(event_date) ORDER BY (event_date, provider, \
session_id, ts) TTL event_date + toIntervalDay(180) SETTINGS index_granularity = 8192";
        assert_eq!(parse_ttl_days(ef), Some(180));
        assert_eq!(parse_ttl_days("MergeTree ORDER BY ts"), None);
        assert_eq!(
            parse_ttl_days("MergeTree PARTITION BY toYYYYMM(toIntervalDay(3)) ORDER BY ts"),
            None,
            "an interval outside the TTL clause is ignored"
        );
    }
}
