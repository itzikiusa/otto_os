//! Athena — catalog browsing / history / results / cancel (View), execute
//! (Edit) (§2.5). Results are converted to the DB Explorer `QueryResult`
//! shape so `ResultsGrid` renders them unchanged.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use otto_core::{Error, Result};
use otto_state::AwsAccountRow;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::AwsService;

/// `batch-get-query-execution` accepts at most 50 ids.
const HISTORY_BATCH: usize = 50;
/// Bounded TTL cache for individual workgroup details (output location).
const WORKGROUP_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const WORKGROUP_CACHE_MAX: usize = 128;
/// Bounded TTL cache for terminal execution stats so continuation pages skip
/// repeating `GetQueryExecution`.
const EXEC_STATS_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const EXEC_STATS_CACHE_MAX: usize = 256;

type WorkgroupCache = Mutex<HashMap<(String, String, String), (Instant, Workgroup)>>;
type ExecStatsCache = Mutex<HashMap<(String, String, String), (Instant, ExecStats)>>;

fn workgroup_cache() -> &'static WorkgroupCache {
    static C: OnceLock<WorkgroupCache> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn exec_stats_cache() -> &'static ExecStatsCache {
    static C: OnceLock<ExecStatsCache> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn wg_cache_key(a: &AwsAccountRow, region: Option<&str>, name: &str) -> (String, String, String) {
    let rg = region
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or(&a.region);
    (a.id.clone(), rg.to_string(), name.to_string())
}

fn cached_workgroup(a: &AwsAccountRow, region: Option<&str>, name: &str) -> Option<Workgroup> {
    let key = wg_cache_key(a, region, name);
    let mut map = workgroup_cache().lock().unwrap_or_else(|p| p.into_inner());
    let expired = map
        .get(&key)
        .is_some_and(|(at, _)| at.elapsed() >= WORKGROUP_CACHE_TTL);
    if expired {
        map.remove(&key);
        return None;
    }
    map.get(&key).map(|(_, wg)| wg.clone())
}

fn remember_workgroup(a: &AwsAccountRow, region: Option<&str>, wg: &Workgroup) {
    let key = wg_cache_key(a, region, &wg.name);
    let mut map = workgroup_cache().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= WORKGROUP_CACHE_MAX && !map.contains_key(&key) {
        map.retain(|_, (at, _)| at.elapsed() < WORKGROUP_CACHE_TTL);
        if map.len() >= WORKGROUP_CACHE_MAX {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
    }
    map.insert(key, (Instant::now(), wg.clone()));
}

fn cached_exec_stats(a: &AwsAccountRow, region: Option<&str>, qid: &str) -> Option<ExecStats> {
    let key = wg_cache_key(a, region, qid);
    let mut map = exec_stats_cache().lock().unwrap_or_else(|p| p.into_inner());
    let expired = map
        .get(&key)
        .is_some_and(|(at, _)| at.elapsed() >= EXEC_STATS_CACHE_TTL);
    if expired {
        map.remove(&key);
        return None;
    }
    map.get(&key).map(|(_, st)| st.clone())
}

fn remember_exec_stats(a: &AwsAccountRow, region: Option<&str>, qid: &str, stats: &ExecStats) {
    let key = wg_cache_key(a, region, qid);
    let mut map = exec_stats_cache().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= EXEC_STATS_CACHE_MAX && !map.contains_key(&key) {
        map.retain(|_, (at, _)| at.elapsed() < EXEC_STATS_CACHE_TTL);
        if map.len() >= EXEC_STATS_CACHE_MAX {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
    }
    map.insert(key, (Instant::now(), stats.clone()));
}

// ---------------------------------------------------------------------------
// DB Explorer `QueryResult` (identical serde shape to
// `otto_dbviewer::types::{QueryResult, Column, QueryStats}` — duplicated here
// so this crate does not pull the DB drivers in).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_hint: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueryStats {
    pub duration_ms: u64,
    pub row_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_read: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueryResult {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    pub stats: QueryStats,
    #[serde(default)]
    pub truncated: bool,
}

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Workgroup {
    pub name: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_location: Option<String>,
    /// True when `GetWorkGroup` has been fetched so `output_location: None`
    /// definitively means the workgroup has no configured output location.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub details_loaded: bool,
    pub cutoff_bytes: Option<u64>,
    pub enforce_configuration: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkgroupsResp {
    pub workgroups: Vec<Workgroup>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DatabasesResp {
    pub databases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TableColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub col_type: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    #[serde(rename = "type")]
    pub table_type: String,
    pub columns: Vec<TableColumn>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TablesResp {
    pub tables: Vec<Table>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Execution {
    pub id: String,
    pub query: String,
    pub state: String,
    pub submitted_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_scanned_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryResp {
    pub executions: Vec<Execution>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueryReq {
    pub max_scan_bytes: Option<u64>,
    pub sql: String,
    pub database: Option<String>,
    pub workgroup: Option<String>,
    pub output_location: Option<String>,
    /// Required (`true`) to run a statement that is not a plain read
    /// ([`sql_is_read`]) on a production account — the UI sets it only after
    /// the person confirms (S16-03).
    #[serde(default)]
    pub confirm: bool,
}

/// True when an Athena statement only READS: its first keyword (after
/// comments, whitespace and opening parentheses) is `SELECT` / `WITH` /
/// `SHOW` / `DESCRIBE` / `DESC` / `VALUES` / `TABLE`, or a non-executing
/// `EXPLAIN`. Everything else — `DROP`, `INSERT`, CTAS, `ALTER`, `MSCK`,
/// `UNLOAD` (writes to S3), `EXPLAIN ANALYZE` (executes), `OPTIMIZE`,
/// `VACUUM`, `MERGE`, … — counts as DDL/DML. Conservative: an unknown leading
/// keyword is a write.
pub fn sql_is_read(sql: &str) -> bool {
    let mut s = sql.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, r)| r).trim_start();
        } else if let Some(rest) = s.strip_prefix('(') {
            s = rest.trim_start();
        } else {
            break;
        }
    }
    let mut words = s
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_uppercase);
    match words.next().as_deref() {
        Some("SELECT" | "WITH" | "SHOW" | "DESCRIBE" | "DESC" | "VALUES" | "TABLE") => true,
        Some("EXPLAIN") => !words.any(|w| w == "ANALYZE"),
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct QueryStartedResp {
    pub query_execution_id: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct ExecStats {
    pub data_scanned_bytes: u64,
    pub execution_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AthenaQueryStatus {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub stats: ExecStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<QueryResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogQuery {
    pub catalog: Option<String>,
    pub database: Option<String>,
    pub region: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct HistoryQuery {
    pub workgroup: Option<String>,
    pub max: Option<usize>,
    pub region: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct StatusQuery {
    pub token: Option<String>,
    pub max: Option<u32>,
    pub region: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RegionQuery {
    pub region: Option<String>,
}

// ---------------------------------------------------------------------------
// Pure
// ---------------------------------------------------------------------------

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(str::to_string)
}

pub fn normalize_workgroups(v: &Value) -> Vec<Workgroup> {
    v.get("WorkGroups")
        .and_then(|w| w.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|w| {
                    Some(Workgroup {
                        name: s(w, "Name")?,
                        state: s(w, "State").unwrap_or_else(|| "ENABLED".into()),
                        output_location: None,
                        details_loaded: false,
                        cutoff_bytes: None,
                        enforce_configuration: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `get-work-group` → its configured output location, if any.
pub fn workgroup_output_location(v: &Value) -> Option<String> {
    v.get("WorkGroup")?
        .get("Configuration")?
        .get("ResultConfiguration")?
        .get("OutputLocation")?
        .as_str()
        .map(str::to_string)
}

pub fn normalize_databases(v: &Value) -> Vec<String> {
    v.get("DatabaseList")
        .and_then(|d| d.as_array())
        .map(|arr| arr.iter().filter_map(|d| s(d, "Name")).collect())
        .unwrap_or_default()
}

/// `list-table-metadata` → tables with columns + partition keys (partition
/// keys are appended so the tree shows every queryable column).
pub fn normalize_tables(v: &Value) -> Vec<Table> {
    let cols = |arr: Option<&Value>| -> Vec<TableColumn> {
        arr.and_then(|a| a.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        Some(TableColumn {
                            name: s(c, "Name")?,
                            col_type: s(c, "Type").unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    v.get("TableMetadataList")
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let mut columns = cols(t.get("Columns"));
                    columns.extend(cols(t.get("PartitionKeys")));
                    Some(Table {
                        name: s(t, "Name")?,
                        table_type: s(t, "TableType").unwrap_or_else(|| "EXTERNAL_TABLE".into()),
                        columns,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn exec_from(e: &Value) -> Option<Execution> {
    let status = e.get("Status");
    let stats = e.get("Statistics");
    Some(Execution {
        id: s(e, "QueryExecutionId")?,
        query: s(e, "Query").unwrap_or_default(),
        state: status
            .and_then(|st| s(st, "State"))
            .unwrap_or_else(|| "UNKNOWN".into()),
        submitted_at: status.and_then(|st| s(st, "SubmissionDateTime")),
        completed_at: status.and_then(|st| s(st, "CompletionDateTime")),
        data_scanned_bytes: stats
            .and_then(|st| st.get("DataScannedInBytes"))
            .and_then(|x| x.as_u64()),
        execution_ms: stats
            .and_then(|st| st.get("TotalExecutionTimeInMillis"))
            .and_then(|x| x.as_u64()),
    })
}

/// `batch-get-query-execution` → history rows (the API returns them in the
/// order of the ids passed, which `list-query-executions` gives newest-first).
pub fn normalize_executions(v: &Value) -> Vec<Execution> {
    v.get("QueryExecutions")
        .and_then(|q| q.as_array())
        .map(|arr| arr.iter().filter_map(exec_from).collect())
        .unwrap_or_default()
}

/// `get-query-execution` → state / reason / stats.
pub fn normalize_status(v: &Value) -> AthenaQueryStatus {
    let e = v.get("QueryExecution");
    let status = e.and_then(|q| q.get("Status"));
    let stats = e.and_then(|q| q.get("Statistics"));
    AthenaQueryStatus {
        state: status
            .and_then(|st| s(st, "State"))
            .unwrap_or_else(|| "UNKNOWN".into()),
        reason: status.and_then(|st| s(st, "StateChangeReason")),
        stats: ExecStats {
            data_scanned_bytes: stats
                .and_then(|st| st.get("DataScannedInBytes"))
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
            execution_ms: stats
                .and_then(|st| st.get("TotalExecutionTimeInMillis"))
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
        },
        result: None,
        next_token: None,
    }
}

/// `get-query-results` → `QueryResult`. `first_page` drops the header row
/// Athena emits as row 0 of the first page. Cells stay strings (Athena
/// returns everything as `VarCharValue`); missing cells are `null`.
pub fn results_to_query_result(
    v: &Value,
    first_page: bool,
    duration_ms: u64,
    bytes_read: u64,
) -> (QueryResult, Option<String>) {
    let rs = v.get("ResultSet");
    let info = rs
        .and_then(|r| r.get("ResultSetMetadata"))
        .and_then(|m| m.get("ColumnInfo"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let columns: Vec<Column> = info
        .iter()
        .map(|c| Column {
            name: s(c, "Label")
                .filter(|label| !label.is_empty())
                .or_else(|| s(c, "Name"))
                .unwrap_or_default(),
            type_hint: s(c, "Type"),
        })
        .collect();
    let raw_rows = rs
        .and_then(|r| r.get("Rows"))
        .and_then(|r| r.as_array())
        .map_or(&[][..], Vec::as_slice);
    // Detect Athena's repeated header row BEFORE materializing `rows`, skipping
    // index 0 directly during iteration instead of shifting thousands of rows
    // with `rows.remove(0)`.
    let skip_header = first_page
        && raw_rows.first().is_some_and(|first| {
            first
                .get("Data")
                .and_then(Value::as_array)
                .is_some_and(|cells| {
                    cells.len() == columns.len()
                        && cells
                            .iter()
                            .zip(columns.iter().zip(info))
                            .all(|(cell, (col, meta))| {
                                cell.get("VarCharValue")
                                    .and_then(Value::as_str)
                                    .is_some_and(|text| {
                                        text == col.name
                                            || meta.get("Name").and_then(Value::as_str)
                                                == Some(text)
                                    })
                            })
                })
        });
    let rows: Vec<Vec<Value>> = raw_rows
        .iter()
        .skip(usize::from(skip_header))
        .map(|r| {
            r.get("Data")
                .and_then(|d| d.as_array())
                .map(|cells| {
                    cells
                        .iter()
                        .map(|c| c.get("VarCharValue").cloned().unwrap_or(Value::Null))
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    let next_token = s(v, "NextToken").filter(|t| !t.is_empty());
    let row_count = rows.len();
    (
        QueryResult {
            columns,
            rows,
            stats: QueryStats {
                duration_ms,
                row_count,
                bytes_read: Some(bytes_read),
            },
            truncated: next_token.is_some(),
        },
        next_token,
    )
}

fn validate_ident(kind: &str, v: &str) -> Result<()> {
    if v.is_empty()
        || v.len() > 256
        || !v
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | ':' | '/'))
    {
        return Err(Error::Invalid(format!("invalid {kind} '{v}'")));
    }
    Ok(())
}

pub fn validate_qid(q: &str) -> Result<()> {
    if q.is_empty() || q.len() > 64 || !q.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(Error::Invalid(format!("invalid query execution id '{q}'")));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

async fn athena_read_call(
    svc: &AwsService,
    a: &AwsAccountRow,
    region: Option<&str>,
    op: &str,
    input: &Value,
    cli_args: &[&str],
) -> Result<Value> {
    if let Some(t) = svc.native_target(a, region).await? {
        let r = crate::native::json_call(&t, "athena", "AmazonAthena", op, input).await;
        if let Some(v) = crate::native::fallback(r)? {
            return Ok(v);
        }
    }
    svc.run_json(a, region, cli_args).await
}

pub async fn workgroups(
    svc: &AwsService,
    a: &AwsAccountRow,
    region: Option<&str>,
) -> Result<WorkgroupsResp> {
    let v = athena_read_call(
        svc,
        a,
        region,
        "ListWorkGroups",
        &serde_json::json!({}),
        &["athena", "list-work-groups"],
    )
    .await?;
    let mut wgs = normalize_workgroups(&v);
    // Return summaries immediately instead of waiting on up to 20 GetWorkGroup
    // detail calls; hydrate any workgroups already in the short-lived cache for free.
    for wg in &mut wgs {
        if let Some(cached) = cached_workgroup(a, region, &wg.name) {
            wg.output_location = cached.output_location;
            wg.cutoff_bytes = cached.cutoff_bytes;
            wg.enforce_configuration = cached.enforce_configuration;
            wg.details_loaded = true;
        }
    }
    Ok(WorkgroupsResp { workgroups: wgs })
}

/// Fetch (and cache) a single workgroup's details, including its configured
/// query result `output_location`.
pub async fn workgroup_detail(
    svc: &AwsService,
    a: &AwsAccountRow,
    name: &str,
    region: Option<&str>,
) -> Result<Workgroup> {
    validate_ident("workgroup", name)?;
    if let Some(cached) = cached_workgroup(a, region, name) {
        return Ok(cached);
    }
    fresh_workgroup(svc, a, name, region).await
}

async fn fresh_workgroup(
    svc: &AwsService,
    a: &AwsAccountRow,
    name: &str,
    region: Option<&str>,
) -> Result<Workgroup> {
    let d = athena_read_call(
        svc,
        a,
        region,
        "GetWorkGroup",
        &serde_json::json!({ "WorkGroup": name }),
        &["athena", "get-work-group", "--work-group", name],
    )
    .await?;
    let state = d
        .get("WorkGroup")
        .and_then(|w| s(w, "State"))
        .unwrap_or_else(|| "ENABLED".into());
    let wg = Workgroup {
        name: name.to_string(),
        state,
        output_location: workgroup_output_location(&d),
        details_loaded: true,
        cutoff_bytes: d
            .pointer("/WorkGroup/Configuration/BytesScannedCutoffPerQuery")
            .and_then(Value::as_u64),
        enforce_configuration: d
            .pointer("/WorkGroup/Configuration/EnforceWorkGroupConfiguration")
            .and_then(Value::as_bool),
    };
    if wg.output_location.is_some() {
        remember_workgroup(a, region, &wg);
    }
    Ok(wg)
}

pub async fn databases(
    svc: &AwsService,
    a: &AwsAccountRow,
    q: &CatalogQuery,
) -> Result<DatabasesResp> {
    let catalog = q.catalog.clone().unwrap_or_else(|| "AwsDataCatalog".into());
    validate_ident("catalog", &catalog)?;
    let v = athena_read_call(
        svc,
        a,
        q.region.as_deref(),
        "ListDatabases",
        &serde_json::json!({ "CatalogName": catalog }),
        &["athena", "list-databases", "--catalog-name", &catalog],
    )
    .await?;
    Ok(DatabasesResp {
        databases: normalize_databases(&v),
    })
}

pub async fn tables(svc: &AwsService, a: &AwsAccountRow, q: &CatalogQuery) -> Result<TablesResp> {
    let catalog = q.catalog.clone().unwrap_or_else(|| "AwsDataCatalog".into());
    let database = q
        .database
        .clone()
        .ok_or_else(|| Error::Invalid("database is required".into()))?;
    validate_ident("catalog", &catalog)?;
    validate_ident("database", &database)?;
    let v = athena_read_call(
        svc,
        a,
        q.region.as_deref(),
        "ListTableMetadata",
        &serde_json::json!({ "CatalogName": catalog, "DatabaseName": database }),
        &[
            "athena",
            "list-table-metadata",
            "--catalog-name",
            &catalog,
            "--database-name",
            &database,
        ],
    )
    .await?;
    Ok(TablesResp {
        tables: normalize_tables(&v),
    })
}

pub async fn history(svc: &AwsService, a: &AwsAccountRow, q: &HistoryQuery) -> Result<HistoryResp> {
    let max_num = q.max.unwrap_or(50).clamp(1, HISTORY_BATCH);
    let max = max_num.to_string();
    let mut args = vec![
        "athena",
        "list-query-executions",
        "--max-items",
        max.as_str(),
    ];
    let mut input = serde_json::Map::new();
    input.insert("MaxResults".into(), serde_json::json!(max_num));
    if let Some(w) = q.workgroup.as_deref().filter(|s| !s.is_empty()) {
        validate_ident("workgroup", w)?;
        args.extend(["--work-group", w]);
        input.insert("WorkGroup".into(), w.into());
    }
    let v = athena_read_call(
        svc,
        a,
        q.region.as_deref(),
        "ListQueryExecutions",
        &Value::Object(input),
        &args,
    )
    .await?;
    let ids: Vec<String> = v
        .get("QueryExecutionIds")
        .and_then(|i| i.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Ok(HistoryResp { executions: vec![] });
    }
    let batch_ids: Vec<&str> = ids.iter().take(HISTORY_BATCH).map(String::as_str).collect();
    let mut args: Vec<&str> = vec![
        "athena",
        "batch-get-query-execution",
        "--query-execution-ids",
    ];
    args.extend(batch_ids.iter().copied());
    let v = athena_read_call(
        svc,
        a,
        q.region.as_deref(),
        "BatchGetQueryExecution",
        &serde_json::json!({ "QueryExecutionIds": batch_ids }),
        &args,
    )
    .await?;
    Ok(HistoryResp {
        executions: normalize_executions(&v),
    })
}

/// DDL/DML on a production account needs an explicit `confirm` (S16-03): the
/// DB Explorer has a write gate, and `DROP TABLE` on prod must not run like a
/// `SELECT`. Reads never need it.
fn ensure_prod_confirmed(
    env: otto_core::domain::Environment,
    sql: &str,
    confirm: bool,
    agent: bool,
) -> Result<()> {
    if env == otto_core::domain::Environment::Prod && confirm && agent && !sql_is_read(sql) {
        // The prod confirm is a body flag the client asserts: an agent
        // session's own credential cannot assert a person's confirmation
        // (S6-304) — it may still run reads.
        return Err(Error::Forbidden(
            "an agent session's credential cannot confirm DDL/DML on a production account — \
             a person signed in to Otto must run it"
                .into(),
        ));
    }
    if env == otto_core::domain::Environment::Prod && !confirm && !sql_is_read(sql) {
        return Err(Error::Invalid(
            "confirm_required: this is a production account and the statement is not a \
             read (DDL/DML) — confirm to run it"
                .into(),
        ));
    }
    Ok(())
}

fn require_cutoff(limit: u64, actual: Option<u64>) -> Result<()> {
    if actual.is_some_and(|n| n > 0 && n <= limit) {
        return Ok(());
    }
    Err(Error::Invalid(format!("Query blocked. Configure an Athena workgroup cutoff of {limit} bytes or less before running this query.")))
}

pub async fn start_query(
    svc: &AwsService,
    a: &AwsAccountRow,
    req: &QueryReq,
    region: Option<&str>,
) -> Result<QueryStartedResp> {
    let sql = req.sql.trim();
    if sql.is_empty() || sql.len() > 256 * 1024 {
        return Err(Error::Invalid("sql must be 1 byte .. 256 KiB".into()));
    }
    ensure_prod_confirmed(
        a.environment,
        sql,
        req.confirm,
        otto_core::auth::request_is_agent(),
    )?;
    let workgroup = req
        .workgroup
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(w) = workgroup {
        validate_ident("workgroup", w)?;
    }
    // Never rely on the cached workgroup for a spending decision.
    if let Some(limit) = req.max_scan_bytes {
        let wg = fresh_workgroup(svc, a, workgroup.unwrap_or("primary"), region).await?;
        require_cutoff(limit, wg.cutoff_bytes)?;
    }
    let output_location = req
        .output_location
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(o) = output_location {
        if !o.starts_with("s3://") {
            return Err(Error::Invalid(
                "output_location must be an s3:// URI".into(),
            ));
        }
    } else {
        // Athena refuses to start without a result location; reuse the cached
        // workgroup detail so repeated queries don't pay GetWorkGroup every time.
        let wg = workgroup.unwrap_or("primary");
        let detail = workgroup_detail(svc, a, wg, region).await?;
        if detail.output_location.is_none() {
            return Err(Error::Invalid(format!(
                "workgroup '{wg}' has no query result location — pass output_location (s3://bucket/prefix/) or configure one on the workgroup"
            )));
        }
    }
    let ctx;
    let rc;
    // The SQL goes through stdin, never argv (`ps` shows argv).
    let mut args: Vec<&str> = vec![
        "athena",
        "start-query-execution",
        "--query-string",
        crate::accounts::STDIN_PARAM,
    ];
    if let Some(db) = req
        .database
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_ident("database", db)?;
        ctx = format!("Database={db}");
        args.extend(["--query-execution-context", ctx.as_str()]);
    }
    if let Some(w) = workgroup {
        args.extend(["--work-group", w]);
    }
    if let Some(o) = output_location {
        rc = format!("OutputLocation={o}");
        args.extend(["--result-configuration", rc.as_str()]);
    }
    let v = svc.run_json_stdin(a, region, &args, sql.as_bytes()).await?;
    let query_execution_id = v
        .get("QueryExecutionId")
        .and_then(|q| q.as_str())
        .ok_or_else(|| {
            Error::Upstream("start-query-execution returned no QueryExecutionId".into())
        })?
        .to_string();
    Ok(QueryStartedResp { query_execution_id })
}

pub async fn status(
    svc: &AwsService,
    a: &AwsAccountRow,
    qid: &str,
    q: &StatusQuery,
) -> Result<AthenaQueryStatus> {
    validate_qid(qid)?;
    let region = q.region.as_deref();
    let token = q.token.as_deref().filter(|t| !t.is_empty());
    if let Some(t) = token {
        crate::cli::reject_url_param_expansion("token", t)?;
    }
    // Continuation pages only exist for already-SUCCEEDED executions: skip
    // repeating GetQueryExecution and fetch GetQueryResults directly, backed
    // by cached terminal execution stats.
    let cached_stats = token.and_then(|_| cached_exec_stats(a, region, qid));
    // F2d: the status poll ticks every 1–5 s while a query runs — sign it
    // in-process when static creds exist (CLI page tokens stay on the CLI).
    if token.is_none_or(|t| crate::native::native_token(t).is_some()) {
        if let Some(t) = svc.native_target(a, region).await? {
            let athena = |op: &'static str, input: serde_json::Value| {
                let t = t.clone();
                async move { crate::native::json_call(&t, "athena", "AmazonAthena", op, &input).await }
            };
            let native = async {
                let mut st = if let Some(stats) = cached_stats.clone() {
                    AthenaQueryStatus {
                        state: "SUCCEEDED".into(),
                        reason: None,
                        stats,
                        result: None,
                        next_token: None,
                    }
                } else {
                    let v = athena(
                        "GetQueryExecution",
                        serde_json::json!({ "QueryExecutionId": qid }),
                    )
                    .await?;
                    let st = normalize_status(&v);
                    if st.state == "SUCCEEDED" {
                        remember_exec_stats(a, region, qid, &st.stats);
                    }
                    st
                };
                if st.state == "SUCCEEDED" {
                    let max = q.max.unwrap_or(1000).clamp(1, 1000);
                    let mut input =
                        serde_json::json!({ "QueryExecutionId": qid, "MaxResults": max });
                    if let Some(tok) = token.and_then(crate::native::native_token) {
                        input["NextToken"] = tok.into();
                    }
                    let mut r = athena("GetQueryResults", input).await?;
                    if let Some(next) = r
                        .get("NextToken")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                    {
                        r["NextToken"] = format!("{}{next}", crate::native::TOKEN_PREFIX).into();
                    }
                    let (result, next) = results_to_query_result(
                        &r,
                        token.is_none(),
                        st.stats.execution_ms,
                        st.stats.data_scanned_bytes,
                    );
                    st.result = Some(result);
                    st.next_token = next;
                }
                Ok::<_, Error>(st)
            };
            if let Some(st) = crate::native::fallback(native.await)? {
                svc.touch(a).await;
                return Ok(st);
            }
        }
    }
    if token.is_some_and(|t| crate::native::native_token(t).is_some()) {
        return Err(crate::native::foreign_token_error());
    }
    let mut st = if let Some(stats) = cached_stats {
        AthenaQueryStatus {
            state: "SUCCEEDED".into(),
            reason: None,
            stats,
            result: None,
            next_token: None,
        }
    } else {
        let v = svc
            .run_json(
                a,
                region,
                &["athena", "get-query-execution", "--query-execution-id", qid],
            )
            .await?;
        let st = normalize_status(&v);
        if st.state == "SUCCEEDED" {
            remember_exec_stats(a, region, qid, &st.stats);
        }
        st
    };
    if st.state == "SUCCEEDED" {
        let max = q.max.unwrap_or(1000).clamp(1, 1000).to_string();
        let token_arg;
        let mut args = vec![
            "athena",
            "get-query-results",
            "--query-execution-id",
            qid,
            "--max-items",
            max.as_str(),
        ];
        if let Some(t) = token {
            token_arg = format!("--starting-token={t}");
            args.push(token_arg.as_str());
        }
        let r = svc.run_json(a, region, &args).await?;
        let (result, next) = results_to_query_result(
            &r,
            token.is_none(),
            st.stats.execution_ms,
            st.stats.data_scanned_bytes,
        );
        st.result = Some(result);
        st.next_token = next;
    }
    Ok(st)
}

pub async fn cancel(
    svc: &AwsService,
    a: &AwsAccountRow,
    qid: &str,
    region: Option<&str>,
) -> Result<()> {
    validate_qid(qid)?;
    svc.run(
        a,
        region,
        &[
            "athena",
            "stop-query-execution",
            "--query-execution-id",
            qid,
        ],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S16-03: DDL/DML on a prod account is refused without `confirm`;
    /// reads never need it, and non-prod accounts are unchanged.
    #[test]
    fn prod_ddl_dml_needs_confirm() {
        use otto_core::domain::Environment;
        for sql in [
            "DROP TABLE logs",
            "INSERT INTO t SELECT * FROM s",
            "CREATE TABLE t AS SELECT 1",
            "ALTER TABLE t ADD COLUMNS (c int)",
            "MSCK REPAIR TABLE t",
            "UNLOAD (SELECT 1) TO 's3://b/p' WITH (format = 'PARQUET')",
            "EXPLAIN ANALYZE SELECT 1",
            "  -- note\n delete from t where x = 1",
            "/* c */ MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE",
        ] {
            assert!(!sql_is_read(sql), "{sql}");
            let e = ensure_prod_confirmed(Environment::Prod, sql, false, false).unwrap_err();
            assert!(e.to_string().contains("confirm_required"), "{sql}: {e}");
            assert!(ensure_prod_confirmed(Environment::Prod, sql, true, false).is_ok());
            assert!(ensure_prod_confirmed(Environment::Dev, sql, false, false).is_ok());
            // S6-304: an agent credential's `confirm: true` is not a person's.
            let e = ensure_prod_confirmed(Environment::Prod, sql, true, true).unwrap_err();
            assert!(matches!(e, Error::Forbidden(_)), "{sql}: {e}");
            assert!(ensure_prod_confirmed(Environment::Dev, sql, true, true).is_ok());
        }
        for sql in [
            "SELECT 1",
            "with x as (select 1) select * from x",
            "(SELECT 1) UNION (SELECT 2)",
            "SHOW TABLES",
            "DESCRIBE t",
            "EXPLAIN SELECT * FROM t",
            "-- hi\nSELECT 1",
        ] {
            assert!(sql_is_read(sql), "{sql}");
            assert!(ensure_prod_confirmed(Environment::Prod, sql, false, false).is_ok());
            assert!(ensure_prod_confirmed(Environment::Prod, sql, true, true).is_ok());
        }
    }

    #[test]
    fn refuse_missing_or_looser_service_cutoffs() {
        for n in [None, Some(0), Some(101)] {
            assert!(require_cutoff(100, n).is_err());
        }
        assert!(require_cutoff(100, Some(99)).is_ok());
    }

    #[test]
    fn workgroups_and_output_location() {
        let v: Value = serde_json::from_str(
            r#"{"WorkGroups": [{"Name": "primary", "State": "ENABLED", "CreationTime": "2020-01-01T00:00:00+00:00"}, {"Name": "analytics", "State": "DISABLED"}]}"#,
        )
        .unwrap();
        let w = normalize_workgroups(&v);
        assert_eq!(w[0].name, "primary");
        assert_eq!(w[1].state, "DISABLED");
        let d: Value = serde_json::from_str(
            r#"{"WorkGroup": {"Name": "primary", "State": "ENABLED", "Configuration": {"ResultConfiguration": {"OutputLocation": "s3://athena-results/primary/"}, "EnforceWorkGroupConfiguration": false}}}"#,
        )
        .unwrap();
        assert_eq!(
            workgroup_output_location(&d).as_deref(),
            Some("s3://athena-results/primary/")
        );
        assert!(workgroup_output_location(
            &serde_json::json!({"WorkGroup": {"Configuration": {}}})
        )
        .is_none());
    }

    #[test]
    fn databases_and_tables() {
        let v: Value = serde_json::from_str(
            r#"{"DatabaseList": [{"Name": "default"}, {"Name": "logs", "Description": "x"}]}"#,
        )
        .unwrap();
        assert_eq!(normalize_databases(&v), vec!["default", "logs"]);
        let t: Value = serde_json::from_str(
            r#"{"TableMetadataList": [{"Name": "events", "CreateTime": "2024-01-01T00:00:00+00:00", "TableType": "EXTERNAL_TABLE", "Columns": [{"Name": "id", "Type": "bigint"}, {"Name": "payload", "Type": "string"}], "PartitionKeys": [{"Name": "dt", "Type": "string"}], "Parameters": {"EXTERNAL": "TRUE"}}]}"#,
        )
        .unwrap();
        let tables = normalize_tables(&t);
        assert_eq!(tables[0].name, "events");
        assert_eq!(tables[0].columns.len(), 3, "partition keys appended");
        assert_eq!(tables[0].columns[2].name, "dt");
        let j = serde_json::to_value(&tables[0]).unwrap();
        assert_eq!(j["type"], "EXTERNAL_TABLE");
        assert_eq!(j["columns"][0]["type"], "bigint");
    }

    #[test]
    fn history_and_status_normalize() {
        let v: Value = serde_json::from_str(
            r#"{"QueryExecutions": [{"QueryExecutionId": "q1", "Query": "select 1", "StatementType": "DML", "Status": {"State": "SUCCEEDED", "SubmissionDateTime": "2024-06-01T10:00:00+00:00", "CompletionDateTime": "2024-06-01T10:00:02+00:00"}, "Statistics": {"EngineExecutionTimeInMillis": 1500, "DataScannedInBytes": 2048, "TotalExecutionTimeInMillis": 2100}}], "UnprocessedQueryExecutionIds": []}"#,
        )
        .unwrap();
        let ex = normalize_executions(&v);
        assert_eq!(ex[0].id, "q1");
        assert_eq!(ex[0].state, "SUCCEEDED");
        assert_eq!(ex[0].data_scanned_bytes, Some(2048));
        assert_eq!(ex[0].execution_ms, Some(2100));

        let st: Value = serde_json::from_str(
            r#"{"QueryExecution": {"QueryExecutionId": "q2", "Status": {"State": "FAILED", "StateChangeReason": "SYNTAX_ERROR: line 1:8: Column 'x' cannot be resolved", "AthenaError": {"ErrorCategory": 2}}, "Statistics": {"TotalExecutionTimeInMillis": 300, "DataScannedInBytes": 0}}}"#,
        )
        .unwrap();
        let s = normalize_status(&st);
        assert_eq!(s.state, "FAILED");
        assert!(s.reason.unwrap().starts_with("SYNTAX_ERROR"));
        assert_eq!(s.stats.execution_ms, 300);
    }

    #[test]
    fn results_convert_to_query_result_and_drop_header() {
        let v: Value = serde_json::from_str(
            r#"{"UpdateCount": 0, "ResultSet": {"Rows": [
                {"Data": [{"VarCharValue": "id"}, {"VarCharValue": "name"}]},
                {"Data": [{"VarCharValue": "1"}, {"VarCharValue": "alice"}]},
                {"Data": [{"VarCharValue": "2"}, {}]}
              ], "ResultSetMetadata": {"ColumnInfo": [
                {"CatalogName": "hive", "Name": "id", "Label": "id", "Type": "bigint", "Precision": 19, "Nullable": "UNKNOWN"},
                {"CatalogName": "hive", "Name": "name", "Label": "name", "Type": "varchar", "Precision": 2147483647, "Nullable": "UNKNOWN"}
              ]}}, "NextToken": "tok2"}"#,
        )
        .unwrap();
        let (r, next) = results_to_query_result(&v, true, 2100, 2048);
        assert_eq!(r.columns.len(), 2);
        assert_eq!(r.columns[0].type_hint.as_deref(), Some("bigint"));
        assert_eq!(r.rows.len(), 2, "header dropped");
        assert_eq!(r.rows[0], vec![Value::from("1"), Value::from("alice")]);
        assert_eq!(r.rows[1][1], Value::Null);
        assert_eq!(r.stats.row_count, 2);
        assert_eq!(r.stats.bytes_read, Some(2048));
        assert!(r.truncated);
        assert_eq!(next.as_deref(), Some("tok2"));
        // Serialized shape matches the DB Explorer contract keys.
        let j = serde_json::to_value(&r).unwrap();
        assert!(j["columns"][0].get("type_hint").is_some());
        assert_eq!(j["stats"]["duration_ms"], 2100);

        // Second page: header not dropped even if the first cell matches.
        let page2: Value = serde_json::json!({"ResultSet": {"Rows": [{"Data": [{"VarCharValue": "id"}, {"VarCharValue": "name"}]}], "ResultSetMetadata": {"ColumnInfo": [{"Name": "id", "Type": "bigint"}, {"Name": "name", "Type": "varchar"}]}}});
        let (r2, next2) = results_to_query_result(&page2, false, 0, 0);
        assert_eq!(r2.rows.len(), 1);
        assert!(next2.is_none() && !r2.truncated);
    }

    #[test]
    fn aliased_columns_use_the_display_label_and_drop_the_first_header_only() {
        let page = serde_json::json!({"ResultSet":{"Rows":[{"Data":[{"VarCharValue":"alias"}]}],
            "ResultSetMetadata":{"ColumnInfo":[{"Name":"raw","Label":"alias"}]}}});
        let (first, _) = results_to_query_result(&page, true, 0, 0);
        assert!(first.rows.is_empty());
        assert_eq!(first.columns[0].name, "alias");
        let (next, _) = results_to_query_result(&page, false, 0, 0);
        assert_eq!(next.rows[0][0], "alias");
        let mut raw_header = page;
        raw_header["ResultSet"]["Rows"][0]["Data"][0]["VarCharValue"] = "raw".into();
        assert!(results_to_query_result(&raw_header, true, 0, 0)
            .0
            .rows
            .is_empty());
    }

    #[test]
    fn empty_query_cursor_is_terminal() {
        let page = serde_json::json!({"NextToken":""});
        let (result, next) = results_to_query_result(&page, false, 0, 0);
        assert!(next.is_none());
        assert!(!result.truncated);
    }

    #[test]
    fn validators() {
        assert!(validate_qid("6b4f1b8e-1c2d-4e5f-8a9b-0c1d2e3f4a5b").is_ok());
        assert!(validate_qid("x y").is_err());
        assert!(validate_ident("database", "my_db-1").is_ok());
        assert!(validate_ident("database", "db; drop").is_err());
    }
}
