//! Data-layer sinks for Python frameworks: SQL ORMs, DB-API & async SQL drivers, analytics
//! SQL engines (CWE-89), NoSQL / graph / document / PartiQL stores (CWE-943 / CWE-94),
//! Redis/Valkey Lua & raw commands, and Elasticsearch/OpenSearch queries.
//!
//! Only the query template argument is checked: bound parameters are never flagged.

use super::super::super::eval::{CWE_MASK_CODE, CWE_MASK_SQLI};
use super::super::{contains_any, FrameworkSinkHit, SinkArgScope};
use super::{Call, CWE_MASK_NOSQL, MONGO_JS, NOSQL, PONY_CODE, SCRIPT, SQLI};

/// Raw SQL across ORMs, drivers, and analytics engines. Only the SQL template is checked:
/// `session.execute(text("... :id"), {"id": x})` never reaches the bound values.
pub(super) fn match_sqli(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match_sql_orm(c)
        .or_else(|| match_sql_analytics(c))
        .or_else(|| match_sql_driver(c))
}

/// SQLAlchemy / SQLModel, Django ORM, Peewee, Tortoise ORM, PonyORM, Piccolo ORM,
/// Orator / Masonite ORM, SQLObject, Web2py / py4web (`executesql`).
fn match_sql_orm(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if matches!(
        c.func,
        "text"
            | "sqlalchemy.text"
            | "sa.text"
            | "sql.text"
            | "sqlmodel.text"
            | "sqlalchemy.sql.text"
            | "expression.text"
            | "sqlalchemy.sql.expression.text"
    ) || c.named("literal_column")
    {
        return c.arg_or_kw(SQLI, 0, &["text"]);
    }
    if c.named("DDL") && (c.imported("sqlalchemy") || c.func.contains("sqlalchemy")) {
        return c.arg_or_kw(SQLI, 0, &["statement"]);
    }
    if c.named("RawSQL") {
        return c.arg_or_kw(SQLI, 0, &["sql"]);
    }
    // psycopg `sql.SQL(...)` and peewee `SQL(...)` splice their argument verbatim.
    if c.func.ends_with("sql.SQL")
        || (c.func == "SQL" && (c.imported("psycopg") || c.imported("peewee")))
    {
        return c.arg_or_kw(SQLI, 0, &["obj", "sql"]);
    }
    // PonyORM compiles a string query as Python source (`select("p for p in P if ...")`).
    if c.func == "select" && c.imported("pony") {
        return c.arg_or_kw(PONY_CODE, 0, &[]);
    }
    if c.obj.is_empty() {
        return None;
    }
    match_sql_orm_method(c)
}

fn match_sql_orm_method(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match c.m {
        "raw"
            if c.obj.ends_with("objects")
                || c.contains_any_import(&["peewee", "tortoise", "piccolo"]) =>
        {
            c.arg_or_kw(SQLI, 0, &["raw_query", "querystring", "sql"])
        }
        "extra" if c.obj.contains("objects") || c.imported("django") => match_django_extra(c),
        // Neo4j `driver.execute_query` is Cypher (CWE-943), routed to `match_nosql`.
        "execute_query" if c.imported("neo4j") && !c.imported("tortoise") => None,
        // Selenium `driver.execute_script` is JS code injection (CWE-94), routed to `sinks_extra`.
        "execute_script"
            if c.imported("selenium")
                || c.obj.to_ascii_lowercase().contains("driver")
                || c.obj.to_ascii_lowercase().contains("browser") =>
        {
            None
        }
        "execute_sql" | "execute_query" | "execute_query_dict" | "execute_script"
        | "executesql" => c.arg_or_kw(SQLI, 0, &["sql", "query"]),
        "select_by_sql" | "get_by_sql" => c.arg_or_kw(SQLI, 0, &["sql"]),
        "select" | "get" | "exists" if c.imported("pony") && is_db_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["sql"])
        }
        "select" | "select_one" | "statement" | "affecting_statement" | "unprepared"
            if c.contains_any_import(&["orator", "masoniteorm"]) && is_db_receiver(c.obj) =>
        {
            c.arg_or_kw(SQLI, 0, &["query"])
        }
        "queryAll" | "queryOne" | "query" if c.imported("sqlobject") => {
            c.arg_or_kw(SQLI, 0, &["s"])
        }
        "exec" if c.imported("sqlmodel") => c.arg_or_kw(SQLI, 0, &["statement"]),
        _ => None,
    }
}

fn match_django_extra(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    const KWS: &[&str] = &["where", "select", "tables", "order_by"];
    if c.kw_tainted(KWS, CWE_MASK_SQLI) {
        return Some(SQLI.at(SinkArgScope::Unconditional));
    }
    if KWS.iter().any(|k| {
        c.kw.get(*k)
            .is_some_and(|v| !v.is_provably_safe_for(CWE_MASK_SQLI))
    }) {
        return None;
    }
    if c.pos.is_empty() {
        return None;
    }
    if c.pos.len() <= 2 {
        return Some(SQLI.at(SinkArgScope::All));
    }
    // Positional args: 0=select, 1=where, 2=params (bound), 3=tables, 4=order_by.
    let sql_slots = [0usize, 1, 3, 4];
    if sql_slots
        .iter()
        .filter_map(|&i| c.pos.get(i))
        .any(|v| v.is_tainted_for(CWE_MASK_SQLI))
    {
        return Some(SQLI.at(SinkArgScope::Unconditional));
    }
    if sql_slots
        .iter()
        .filter_map(|&i| c.pos.get(i))
        .any(|v| !v.is_provably_safe_for(CWE_MASK_SQLI))
    {
        return None;
    }
    Some(SQLI.at(SinkArgScope::Index(0)))
}

/// Analytics & cloud SQL engines: DuckDB, Polars, PySpark, Snowflake Connector, Google BigQuery,
/// pandas.
fn match_sql_analytics(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() {
        return None;
    }
    match c.m {
        "read_sql" | "read_sql_query" if matches!(c.obj, "pd" | "pandas") => {
            c.arg_or_kw(SQLI, 0, &["sql"])
        }
        "read_database" | "read_database_uri" if matches!(c.obj, "pl" | "polars") => {
            c.arg_or_kw(SQLI, 0, &["query"])
        }
        "sql"
            if matches!(c.obj, "duckdb" | "spark" | "sqlContext" | "hiveContext")
                || c.contains_any_import(&["duckdb", "pyspark"]) =>
        {
            c.arg_or_kw(SQLI, 0, &["query", "sqlQuery"])
        }
        "query" if c.obj == "duckdb" => c.arg_or_kw(SQLI, 0, &["query"]),
        "query" | "query_and_wait" if c.imported("bigquery") => c.arg_or_kw(SQLI, 0, &["query"]),
        "execute_async" | "execute_string" if c.imported("snowflake") => {
            c.arg_or_kw(SQLI, 0, &["command", "sql_text"])
        }
        _ => None,
    }
}

/// DB-API drivers (psycopg, PyMySQL, MySQLdb, mysql-connector, sqlite3, aiosqlite, aiomysql,
/// asyncmy, aiopg, pyodbc, pymssql, oracledb, cx_Oracle, Trino, PyHive, Snowflake, Cassandra),
/// asyncpg, encode/databases, Records, Dataset, ClickHouse.
fn match_sql_driver(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if matches!(
        c.func,
        "execute_values"
            | "execute_batch"
            | "extras.execute_values"
            | "extras.execute_batch"
            | "psycopg2.extras.execute_values"
            | "psycopg2.extras.execute_batch"
    ) {
        // `execute_values(cur, sql, argslist)`: the SQL template is argument 1.
        return c.arg_or_kw(SQLI, 1, &["sql"]);
    }
    if c.named("SimpleStatement") && c.imported("cassandra") {
        return c.arg_or_kw(SQLI, 0, &["query_string"]);
    }
    if c.obj.is_empty() {
        return None;
    }
    // ArangoDB `aql.execute` is AQL (CWE-943), handled in `match_nosql`.
    if c.obj == "aql" || c.obj.ends_with(".aql") {
        return None;
    }
    if c.imported("clickhouse")
        && (is_db_receiver(c.obj) || c.obj.to_ascii_lowercase().contains("client"))
    {
        if let Some(hit) = match_clickhouse(c) {
            return Some(hit);
        }
    }
    match c.m {
        "exec_driver_sql" | "executescript" if !is_non_sql_execute_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["statement", "sql", "query", "operation"])
        }
        "execute" | "executemany"
            if !is_non_sql_execute_receiver(c.obj)
                && (is_sql_execute_receiver(c.obj)
                    || c.obj == "duckdb"
                    || (has_sql_db_import(c) && !does_other_work(c))) =>
        {
            c.arg_or_kw(SQLI, 0, &["statement", "sql", "query", "operation"])
        }
        "mogrify" | "copy_expert" | "callproc" | "cmd_query" => {
            c.arg_or_kw(SQLI, 0, &["sql", "query", "procname", "operation"])
        }
        "copy" if c.imported("psycopg") && is_db_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["statement"])
        }
        "query" | "bulk_query"
            if is_db_receiver(c.obj)
                && c.contains_any_import(&[
                    "MySQLdb", "pymysql", "records", "dataset", "_mysql",
                ]) =>
        {
            c.arg_or_kw(SQLI, 0, &["sql", "query"])
        }
        "fetch" | "fetchrow" | "fetchval" if c.imported("asyncpg") && is_db_receiver(c.obj) => {
            c.arg_or_kw(SQLI, 0, &["query"])
        }
        "fetch_all" | "fetch_one" | "fetch_val" | "iterate" | "execute_many"
            if c.imported("databases") =>
        {
            c.arg_or_kw(SQLI, 0, &["query"])
        }
        _ => None,
    }
}

/// clickhouse-connect (`query` / `command` / `query_df` ...) and clickhouse-driver.
fn match_clickhouse(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    matches!(
        c.m,
        "query"
            | "command"
            | "query_df"
            | "query_np"
            | "query_arrow"
            | "query_rows"
            | "raw_query"
            | "raw_stream"
            | "query_dataframe"
            | "execute_iter"
    )
    .then(|| c.arg_or_kw(SQLI, 0, &["query", "cmd"]))
    .flatten()
}

fn is_db_receiver(obj: &str) -> bool {
    let lower = obj.to_ascii_lowercase();
    contains_any(
        &lower,
        &["conn", "pool", "db", "database", "cur", "session", "engine"],
    )
}

/// Receivers that own a non-SQL `.execute()` (GraphQL schemas, thread/process executors, pools,
/// futures, HTTP/API/cloud clients).
fn is_non_sql_execute_receiver(obj: &str) -> bool {
    let lower = obj.to_ascii_lowercase();
    contains_any(
        &lower,
        &[
            "schema", "graphql", "gql", "executor", "pool", "thread", "future", "worker", "http",
            "request", "api", "s3", "boto", "command", "cmd", "action", "task", "job", "workflow",
            "pipeline",
        ],
    )
}

fn is_sql_execute_receiver(obj: &str) -> bool {
    let lower = obj.to_ascii_lowercase();
    let last = lower.rsplit('.').next().unwrap_or(&lower);
    matches!(last, "cur" | "con" | "tx")
        || last.ends_with("_cur")
        || contains_any(
            &lower,
            &[
                "conn", "db", "database", "cursor", "session", "engine", "sql", "cnx", "txn",
            ],
        )
}

/// Objects of the app that have an `execute` of their own: `self.client`, `handler`,
/// `import_service`. Only some databases call their connection a client.
fn does_other_work(c: &Call<'_>) -> bool {
    let lower = c.obj.to_ascii_lowercase();
    let last = lower.rsplit('.').next().unwrap_or(&lower);
    let last = last.split('(').next().unwrap_or(last);
    match last.rsplit('_').next().unwrap_or(last) {
        // With one of these the client can well be the connection.
        "client" => !c.contains_any_import(&[
            "clickhouse",
            "cassandra",
            "libsql",
            "trino",
            "pyhive",
            "sqlite",
            "psycopg",
            "asyncpg",
            "aiopg",
            "mysql",
            "asyncmy",
            "mssql",
            "pyodbc",
            "racle",
            "duckdb",
            "snowflake",
        ]),
        word => matches!(
            word,
            "service"
                | "handler"
                | "usecase"
                | "interactor"
                | "runner"
                | "tool"
                | "agent"
                | "step"
                | "plugin"
                | "operation"
                | "strategy"
                | "processor"
                | "script"
                | "process"
                | "sandbox"
                | "kernel"
                | "provider"
                | "payment"
        ),
    }
}

fn has_sql_db_import(c: &Call<'_>) -> bool {
    c.contains_any_import(&[
        "sqlalchemy",
        "sqlmodel",
        "sqlite3",
        "aiosqlite",
        "psycopg",
        "pymysql",
        "MySQLdb",
        "mysql",
        "aiomysql",
        "asyncmy",
        "asyncpg",
        "aiopg",
        "pyodbc",
        "pymssql",
        "oracledb",
        "cx_Oracle",
        "django.db",
        "peewee",
        "tortoise",
        "pony",
        "piccolo",
        "orator",
        "masoniteorm",
        "sqlobject",
        "pydal",
        "databases",
        "clickhouse",
        "cassandra",
        "duckdb",
        "snowflake",
        "trino",
        "pyhive",
    ])
}

/// NoSQL, graph, document, and PartiQL sinks:
/// - PyMongo / Motor / MongoEngine / Beanie / ODMantic (`$where` / `$function` / `$accumulator`,
///   `Code`, `where`, `exec_js`, `__raw__`)
/// - Neo4j Python Driver (`session.run` / `tx.run` / `driver.execute_query` Cypher CWE-943)
/// - python-arango (`aql.execute` AQL CWE-943)
/// - Couchbase (`cluster.query` / `scope.query` N1QL CWE-943)
/// - boto3 DynamoDB (`execute_statement` / `batch_execute_statement` PartiQL CWE-943)
pub(super) fn match_nosql(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if let Some(hit) = match_graph_and_doc_nosql(c) {
        return Some(hit);
    }
    if !c.contains_any_import(&[
        "pymongo",
        "motor",
        "mongoengine",
        "bson",
        "beanie",
        "odmantic",
    ]) {
        return None;
    }
    if c.named("Code") {
        return c.arg_or_kw(MONGO_JS, 0, &["code"]);
    }
    if c.kw_tainted(&["__raw__"], CWE_MASK_NOSQL) {
        return Some(NOSQL.at(SinkArgScope::Unconditional));
    }
    if c.obj.is_empty() {
        return None;
    }
    match c.m {
        "where" | "exec_js"
            if !c.contains_any_import(&["sqlalchemy", "peewee", "sqlmodel", "pony"]) =>
        {
            c.arg_or_kw(MONGO_JS, 0, &["code"])
        }
        "find"
        | "find_one"
        | "find_one_and_update"
        | "find_one_and_delete"
        | "find_one_and_replace"
        | "count_documents"
        | "delete_one"
        | "delete_many"
        | "update_one"
        | "update_many"
        | "aggregate" => {
            let js = ["filter", "pipeline", "#0"].iter().any(|k| {
                c.kw_raw
                    .get(*k)
                    .is_some_and(|r| contains_any(r, &["$where", "$function", "$accumulator"]))
            });
            js.then(|| c.arg_or_kw(MONGO_JS, 0, &["filter", "pipeline"]))
                .flatten()
        }
        _ => None,
    }
}

fn match_graph_and_doc_nosql(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() {
        return None;
    }
    // Neo4j Cypher (`session.run(cypher, params)`, `tx.run(...)`, `driver.execute_query(...)`).
    if c.imported("neo4j") {
        if c.m == "execute_query" {
            return c.arg_or_kw(NOSQL, 0, &["query_", "query"]);
        }
        if c.m == "run" && !matches!(c.obj, "subprocess" | "asyncio" | "loop" | "app" | "uvicorn") {
            return c.arg_or_kw(NOSQL, 0, &["query"]);
        }
    }
    // ArangoDB python-arango (`db.aql.execute(query, bind_vars=...)`).
    if c.m == "execute" && (c.obj == "aql" || c.obj.ends_with(".aql")) && c.imported("arango") {
        return c.arg_or_kw(NOSQL, 0, &["query"]);
    }
    // Couchbase N1QL (`cluster.query(statement, ...)` / `scope.query(statement, ...)`).
    if c.m == "query" && c.imported("couchbase") {
        return c.arg_or_kw(NOSQL, 0, &["statement"]);
    }
    // boto3 DynamoDB PartiQL (`client.execute_statement(Statement=..., Parameters=...)`).
    if matches!(c.m, "execute_statement" | "batch_execute_statement")
        && c.contains_any_import(&["boto3", "botocore"])
    {
        return c.arg_or_kw(NOSQL, 0, &["Statement", "Statements"]);
    }
    None
}

/// redis-py / aioredis / valkey-py: Lua `eval` / `register_script` (CWE-94) and raw
/// `execute_command` (CWE-943).
pub(super) fn match_redis(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() || !c.contains_any_import(&["redis", "aioredis", "valkey"]) {
        return None;
    }
    match c.m {
        "eval" | "register_script" => c.arg_or_kw(SCRIPT, 0, &["script"]),
        "execute_command" => c.arg_or_kw(NOSQL, 0, &[]),
        _ => None,
    }
}

/// Elasticsearch / OpenSearch: Lucene `q=` query strings (CWE-943), inline scripts (CWE-94),
/// and the SQL endpoint (CWE-89). Structured DSL bodies are not flagged.
pub(super) fn match_search_engine(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() || !c.contains_any_import(&["elasticsearch", "opensearch"]) {
        return None;
    }
    if c.obj.ends_with(".sql") && matches!(c.m, "query" | "translate") {
        return c
            .kw_tainted(&["query", "body"], CWE_MASK_SQLI)
            .then(|| SQLI.at(SinkArgScope::Unconditional));
    }
    if !matches!(
        c.m,
        "search" | "count" | "delete_by_query" | "update_by_query" | "msearch" | "update"
    ) {
        return None;
    }
    if c.kw_tainted(&["q"], CWE_MASK_NOSQL) {
        return Some(NOSQL.at(SinkArgScope::Unconditional));
    }
    c.kw_tainted(&["script"], CWE_MASK_CODE)
        .then(|| SCRIPT.at(SinkArgScope::Unconditional))
}
