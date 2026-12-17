//! SQL, ORM, query-builder, NoSQL, search, graph, and Redis sinks for the JS / TS catalog.
//!
//! Soundness rules:
//! - Parameterized SQL checks ONLY the SQL template argument (`Index(0)`), never bound values.
//! - Tagged templates (`sql\`...\``, `Prisma.sql\`...\``, Prisma `$queryRaw` / `$executeRaw`,
//!   Slonik `sql.type`) and object/array query descriptors (`{ text, values }`) are never flagged.
//! - Non-SQL clients (Apollo, GraphQL, HTTP, S3, Redis, Mongo, Elasticsearch, OpenSearch, Neo4j,
//!   Couchbase) are never treated as SQL sinks.
//! - NoSQL injection (CWE-943) uses `MASK_NONE` (mask 0): no CWE-typed sanitizer refutes it.

use super::super::super::eval::{CWE_MASK_CODE, CWE_MASK_SQLI};
use super::super::{contains_any, FrameworkSinkHit, SinkArgScope};
use super::callee::{
    arg_text, hit, is_db_receiver, is_function_literal, is_object_or_array_literal,
    is_tagged_template, squash_ws, Callee, MASK_NONE,
};
use super::sources::is_jsts_source_member;

const KNEX_RAW_METHODS: &[&str] = &[
    "whereRaw",
    "orWhereRaw",
    "andWhereRaw",
    "havingRaw",
    "orHavingRaw",
    "orderByRaw",
    "groupByRaw",
    "joinRaw",
    "fromRaw",
    "onRaw",
];

const QUERY_BUILDER_METHODS: &[&str] = &[
    "where",
    "andWhere",
    "orWhere",
    "having",
    "andHaving",
    "orHaving",
    "orderBy",
    "addOrderBy",
    "groupBy",
    "addGroupBy",
    "select",
    "addSelect",
];

const MONGO_FILTER_METHODS: &[&str] = &[
    "find",
    "findOne",
    "findOneAndUpdate",
    "findOneAndDelete",
    "findOneAndReplace",
    "countDocuments",
    "count",
    "deleteOne",
    "deleteMany",
    "updateOne",
    "updateMany",
];

/// CWE-89. Checks ONLY the SQL text argument; bound values, tagged templates, Prisma
/// `$queryRaw`/`$executeRaw`, Slonik `sql.type`, Kysely `selectFrom`, and object-config
/// arguments are never flagged.
pub(super) fn sql_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.sql-injection";
    let sql = |msg: &'static str| hit("CWE-89", CWE_MASK_SQLI, RULE, msg, SinkArgScope::Index(0));
    // Prisma: the `Unsafe` variants take a raw string; tagged `$queryRaw` is parameterized.
    match m {
        "$queryRaw" | "$executeRaw" => return None,
        "$queryRawUnsafe" | "$executeRawUnsafe" => {
            return sql("Tainted SQL reaches Prisma $queryRawUnsafe/$executeRawUnsafe.");
        }
        _ => {}
    }
    let first = arg_text(raw, 0);
    if first
        .as_deref()
        .is_some_and(|a| is_tagged_template(a) || is_object_or_array_literal(a))
    {
        return None;
    }
    if let Some(h) = orm_raw_sink(c, m, sql) {
        return Some(h);
    }
    // Bookshelf `Model.query('whereRaw', sql)`: the SQL is arg 1.
    if m == "query"
        && first
            .as_deref()
            .is_some_and(|a| a.trim_matches(['\'', '"']).ends_with("Raw"))
    {
        return hit(
            "CWE-89",
            CWE_MASK_SQLI,
            RULE,
            "Tainted SQL reaches a Bookshelf raw query clause.",
            SinkArgScope::Index(1),
        );
    }
    // mssql `pool.request().query(sql)` / `new sql.Request().batch(sql)` (`.input()` binds).
    if matches!(m, "query" | "batch") && matches!(c.recv(), "request" | "Request") {
        return sql("Tainted SQL reaches mssql Request.query/batch.");
    }
    // Bun SQLite `new Database(...).query(sql)` / `.exec(sql)` / `.run(sql)` / `.prepare(sql)`.
    if matches!(m, "query" | "exec" | "run" | "prepare") && c.recv() == "Database" {
        return sql("Tainted SQL reaches bun:sqlite Database query.");
    }
    let is_qb = is_query_builder(c);
    if is_qb && QUERY_BUILDER_METHODS.contains(&m) {
        if first
            .as_deref()
            .is_some_and(|a| is_function_literal(a) || a.starts_with("new "))
        {
            return None;
        }
        return sql("Tainted SQL condition reaches a TypeORM query builder.");
    }
    driver_sql_sink(c, m, sql)
}

fn is_query_builder(c: &Callee) -> bool {
    let recv_l = c.recv().to_ascii_lowercase();
    c.lower.contains("createquerybuilder(")
        || recv_l.ends_with("qb")
        || recv_l.contains("querybuilder")
}

fn orm_raw_sink(
    c: &Callee,
    m: &str,
    sql: impl Fn(&'static str) -> Option<FrameworkSinkHit>,
) -> Option<FrameworkSinkHit> {
    if m == "raw" && c.root() == "Prisma" {
        return sql("Tainted SQL fragment reaches Prisma.raw.");
    }
    if m == "literal"
        && (c.root() == "Sequelize" || c.recv().to_ascii_lowercase().contains("sequelize"))
    {
        return sql("Tainted SQL reaches Sequelize.literal.");
    }
    if KNEX_RAW_METHODS.contains(&m) {
        return sql("Tainted SQL reaches a Knex raw clause.");
    }
    // Sails/Waterline `sendNativeQuery`, AdonisJS Lucid `Database.rawQuery` / `db.rawQuery`.
    if matches!(m, "sendNativeQuery" | "rawQuery") {
        return sql("Tainted SQL reaches a native/raw ORM query.");
    }
    if m == "raw" && c.root() != "String" && (is_db_receiver(c) || is_query_builder(c)) {
        return sql("Tainted SQL reaches a raw query builder fragment.");
    }
    None
}

fn driver_sql_sink(
    c: &Callee,
    m: &str,
    sql: impl Fn(&'static str) -> Option<FrameworkSinkHit>,
) -> Option<FrameworkSinkHit> {
    let recv_l = c.recv().to_ascii_lowercase();
    let sqlite_exec = m == "exec"
        && contains_any(&recv_l, &["db", "sqlite", "database", "sql", "duckdb"])
        && !recv_l.contains("ssh");
    // `sqlite3` `db.get(sql, params, cb)` — strictly scoped to SQLite/DB receivers, never generic
    // `client.get`, `redis.get`, `cache.get`, or `env.BUCKET.get`.
    let sqlite_get = m == "get"
        && (matches!(recv_l.as_str(), "db" | "sqlite" | "sqlitedb" | "database")
            || recv_l.contains("sqlite"))
        && is_db_receiver(c);
    // `@clickhouse/client` `clickhouse.command(sql)` / `chClient.command(sql)`.
    let clickhouse_cmd = m == "command" && recv_l.contains("clickhouse");
    // Cloudflare Workers D1 `env.DB.exec` / `env.D1.prepare`.
    let d1_exec = m == "exec" && c.root() == "env" && matches!(recv_l.as_str(), "db" | "d1");
    let db_method = sqlite_exec
        || sqlite_get
        || clickhouse_cmd
        || d1_exec
        || matches!(
            m,
            "query"
                | "execute"
                | "execSql"
                | "prepare"
                | "run"
                | "all"
                | "each"
                | "unsafe"
                | "any"
                | "one"
                | "many"
                | "none"
                | "oneOrNone"
                | "manyOrNone"
                | "multi"
                | "result"
        );
    if db_method && c.n() >= 2 && c.root() != "Promise" && is_db_receiver(c) {
        return sql("Tainted SQL reaches database query execution.");
    }
    None
}

/// NoSQL, search, graph, and Redis sinks:
/// - MongoDB / Mongoose: server-side JS (`$where`, `$function`, `$accumulator`, `mapReduce`) is
///   CWE-94; raw request objects as query filters (`User.find(req.body)`) are CWE-943 (mask 0).
/// - ioredis / node-redis: `eval` / `evalRo` Lua scripts (CWE-94); `sendCommand` / `call`
///   arbitrary command injection (CWE-943, mask 0).
/// - Elasticsearch / OpenSearch: `.search(...)` with script / `q:` query string / raw request
///   object (CWE-943, mask 0).
/// - Neo4j (`session.run` Cypher) and Couchbase (`cluster.query` / `scope.query` N1QL): CWE-943
///   (mask 0), checking only the query string (`Index(0)`), so parameterized queries are safe.
pub(super) fn nosql_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.nosql-injection";
    let recv_l = c.recv().to_ascii_lowercase();
    if let Some(h) = mongo_sink(m, raw, RULE) {
        return Some(h);
    }
    // ioredis / node-redis Lua scripts (CWE-94) and raw command injection (CWE-943).
    if recv_l.contains("redis") {
        if matches!(m, "eval" | "evalRo" | "eval_ro") {
            return hit(
                "CWE-94",
                CWE_MASK_CODE,
                "otto.verifier.js.code-injection",
                "Tainted Lua script reaches Redis EVAL.",
                SinkArgScope::Index(0),
            );
        }
        if matches!(m, "sendCommand" | "call") {
            return hit(
                "CWE-943",
                MASK_NONE,
                RULE,
                "Tainted command reaches Redis sendCommand/call.",
                SinkArgScope::Index(0),
            );
        }
    }
    // `@elastic/elasticsearch` and `@opensearch-project/opensearch` search injection.
    if m == "search"
        && (recv_l.contains("elastic")
            || recv_l.contains("opensearch")
            || matches!(recv_l.as_str(), "es" | "esclient" | "osclient"))
    {
        let sq = squash_ws(raw);
        let risky = raw.contains("script")
            || sq.contains("q:")
            || arg_text(raw, 0).is_some_and(|a| is_jsts_source_member(&a));
        if risky {
            return hit(
                "CWE-943",
                MASK_NONE,
                RULE,
                "Tainted query/script reaches Elasticsearch/OpenSearch search.",
                SinkArgScope::Index(0),
            );
        }
        return None;
    }
    // `neo4j-driver`: `session.run(cypher, params)` (only arg 0 Cypher text is checked).
    if m == "run"
        && c.n() >= 2
        && (recv_l.contains("neo4j") || recv_l == "session" || recv_l.ends_with("session"))
    {
        if arg_text(raw, 0)
            .is_some_and(|a| is_object_or_array_literal(&a) || is_function_literal(&a))
        {
            return None;
        }
        return hit(
            "CWE-943",
            MASK_NONE,
            RULE,
            "Tainted Cypher query reaches neo4j-driver session.run.",
            SinkArgScope::Index(0),
        );
    }
    // `couchbase`: `cluster.query(n1ql, opts)` / `scope.query(n1ql, opts)` (arg 0 only).
    if m == "query"
        && c.n() >= 2
        && (recv_l.contains("couchbase") || matches!(recv_l.as_str(), "cluster" | "scope"))
    {
        if arg_text(raw, 0)
            .is_some_and(|a| is_tagged_template(&a) || is_object_or_array_literal(&a))
        {
            return None;
        }
        return hit(
            "CWE-943",
            MASK_NONE,
            RULE,
            "Tainted N1QL query reaches Couchbase cluster/scope.query.",
            SinkArgScope::Index(0),
        );
    }
    None
}

fn mongo_sink(m: &str, raw: &str, rule: &'static str) -> Option<FrameworkSinkHit> {
    let filter_method = MONGO_FILTER_METHODS.contains(&m);
    let js_operator = (filter_method && raw.contains("$where"))
        || (m == "aggregate" && (raw.contains("$function") || raw.contains("$accumulator")));
    if m == "$where" || js_operator {
        return hit(
            "CWE-943",
            MASK_NONE,
            rule,
            "Tainted JavaScript reaches MongoDB server-side query evaluation ($where / $function / $accumulator).",
            SinkArgScope::Index(0),
        );
    }
    if m == "mapReduce" {
        return hit(
            "CWE-94",
            CWE_MASK_CODE,
            rule,
            "Tainted map/reduce JavaScript reaches MongoDB mapReduce.",
            SinkArgScope::FirstN(2),
        );
    }
    if filter_method && arg_text(raw, 0).is_some_and(|a| is_jsts_source_member(&a)) {
        return hit(
            "CWE-943",
            MASK_NONE,
            rule,
            "Raw request object used as a MongoDB query filter (operator injection).",
            SinkArgScope::Index(0),
        );
    }
    None
}
