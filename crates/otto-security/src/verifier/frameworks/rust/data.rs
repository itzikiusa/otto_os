//! Rust SQL, ORM, NoSQL, graph, search, LDAP, and XML/XPath sinks.
//!
//! Soundness invariants:
//! - Parameterized SQL/ORM APIs check ONLY the SQL template argument (`SinkArgScope::Index(i)`),
//!   never `.bind(x)` / `params![x]` / `&[&x]` bound values.
//! - Compile-time macros (`sqlx::query!`, `sqlx::query_as!`) are filtered upstream (`is_macro`).
//! - Prepared statements (`stmt.query`, `stmt.execute`), `reqwest` `client.execute(req)` (1 arg),
//!   `redis_conn.query`, `api_client.query`, `vec.query`, `ctx.query`, and `roxmltree` are SAFE.

use crate::verifier::eval::CWE_MASK_LDAPI;
use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

use super::{code, hit, nosqli, root_ident, split_callee, sqli, tail_segment, xpath};

/// Dispatches Rust data-layer sinks (NoSQL/graph/search/LDAP/XPath and SQL/ORMs).
pub(super) fn match_rust_data_sink(
    f: &str,
    raw: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    match_rust_nosql_sink(f, mname, args_txt)
        .or_else(|| match_rust_sql_sink(f, raw, mname, args_txt))
}

/// mongodb, redis-rs, fred, deadpool-redis, scylla, cassandra-cpp, neo4rs, surrealdb,
/// elasticsearch, opensearch, ldap3, and sxd-xpath sinks.
fn match_rust_nosql_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    match f {
        "redis::cmd" => {
            return Some(code(
                Index(0),
                "Tainted Redis command name reaches redis::cmd.",
            ));
        }
        "neo4rs::query" => {
            return Some(nosqli(
                Index(0),
                "Tainted Cypher query reaches neo4rs::query.",
            ));
        }
        "cassandra_cpp::Statement::new" => {
            return Some(nosqli(
                Index(0),
                "Tainted CQL query reaches cassandra_cpp::Statement::new.",
            ));
        }
        "sxd_xpath::evaluate_xpath" => {
            return Some(xpath(Index(1)));
        }
        _ => {}
    }
    let mongo_op = matches!(
        mname,
        "find"
            | "find_one"
            | "aggregate"
            | "count_documents"
            | "delete_one"
            | "delete_many"
            | "update_one"
            | "update_many"
            | "find_one_and_update"
            | "find_one_and_delete"
    );
    if mongo_op {
        if let Some(at) = args_txt.iter().position(|a| {
            a.contains("\"$where\"")
                || a.contains("\"$function\"")
                || a.contains("\"$accumulator\"")
        }) {
            return Some(nosqli(
                Index(at),
                "Tainted JavaScript reaches a MongoDB $where/$function filter.",
            ));
        }
    }
    let (recv, _) = split_callee(f);
    let lower_recv = recv.to_ascii_lowercase();
    if tail_segment(recv) == "Script" && mname == "new" {
        return Some(code(
            Index(0),
            "Tainted Lua script reaches redis::Script::new.",
        ));
    }
    // fred async Redis client (`fred_client.eval`, `evalsha`, `custom`, `custom_raw`).
    if matches!(mname, "eval" | "evalsha" | "custom" | "custom_raw")
        && contains_any(&lower_recv, &["fred", "redis"])
    {
        return Some(code(
            Index(0),
            "Tainted Lua script or command reaches fred/Redis client.",
        ));
    }
    // scylla & cassandra-cpp CQL injection (CWE-943, mask 0).
    if (mname == "query_unpaged" && contains_any(&lower_recv, &["scylla", "session", "cass"]))
        || (matches!(mname, "query_iter" | "query" | "prepare")
            && contains_any(&lower_recv, &["scylla", "cass"]))
        || (mname == "statement" && lower_recv.contains("cass"))
    {
        return Some(nosqli(
            Index(0),
            "Tainted CQL query reaches ScyllaDB/Cassandra driver.",
        ));
    }
    // neo4rs `graph.run(q)` / `graph.execute(q)`.
    if matches!(mname, "run" | "execute") && contains_any(&lower_recv, &["graph", "neo4j"]) {
        return Some(nosqli(
            Index(0),
            "Tainted Cypher query reaches neo4rs Graph.",
        ));
    }
    // surrealdb `surreal.query(sql)` / `surreal_db.query(sql)`.
    if mname == "query" && lower_recv.contains("surreal") {
        return Some(nosqli(
            Index(0),
            "Tainted SurrealQL query reaches surrealdb.query.",
        ));
    }
    // elasticsearch / opensearch scripted or query_string searches.
    let is_es_recv = lower_recv == "es"
        || lower_recv.starts_with("es_")
        || lower_recv.ends_with("_es")
        || lower_recv.ends_with(".es")
        || contains_any(&lower_recv, &["elastic", "opensearch"]);
    if mname == "search"
        && is_es_recv
        && args_txt
            .iter()
            .any(|a| a.contains("script") || a.contains("query_string"))
    {
        return Some(nosqli(
            All,
            "Tainted script/query_string reaches Elasticsearch/OpenSearch search.",
        ));
    }
    // sxd-xpath `Factory::new().build(expr)`.
    if mname == "build" && (f.contains("sxd_xpath") || lower_recv.contains("xpath")) {
        return Some(xpath(Index(0)));
    }
    // ldap3 `ldap.search` / `ldap.streaming_search`.
    if matches!(mname, "search" | "streaming_search")
        && root_ident(f).to_ascii_lowercase().contains("ldap")
    {
        return Some(hit(
            "CWE-90",
            CWE_MASK_LDAPI,
            "otto.verifier.rust.ldap-injection",
            "Tainted base DN or filter reaches ldap3 search.",
            All,
        ));
    }
    None
}

/// Database receivers: `conn`, `db`, `pool`, `tx`, `client`, `self.pool`, `state.db`, plus
/// pool/driver names (`deadpool`, `bb8`, `r2d2`, `libsql`, `turso`, `duckdb`, `tiberius`,
/// `oracle`, `odbc`). Prepared statements (`stmt.query(params)`) take bound VALUES and never match.
fn db_receiver(recv: &str) -> Option<&str> {
    if recv.contains('(') {
        return None;
    }
    let last = recv.rsplit('.').next().unwrap_or(recv);
    let last = last.trim_start_matches(['&', '*']);
    let l = last.to_ascii_lowercase();
    if l.contains("stmt") || l.contains("statement") {
        return None;
    }
    if contains_any(
        &l,
        &[
            "http",
            "api",
            "graphql",
            "gql",
            "redis",
            "fred",
            "mongo",
            "s3",
            "grpc",
            "scylla",
            "neo4j",
            "surreal",
            "elastic",
            "opensearch",
        ],
    ) {
        return None;
    }
    let long = [
        "conn",
        "pool",
        "client",
        "sqlite",
        "postgres",
        "transaction",
        "executor",
        "database",
        "mysql",
        "clickhouse",
        "deadpool",
        "bb8",
        "r2d2",
        "libsql",
        "turso",
        "duckdb",
        "tiberius",
        "oracle",
        "odbc",
    ];
    let short = ["db", "tx", "pg", "txn", "ch"];
    let affix =
        |m: &str| l == m || l.starts_with(&format!("{m}_")) || l.ends_with(&format!("_{m}"));
    (contains_any(&l, &long) || short.iter().any(|m| affix(m))).then_some(last)
}

/// SQLx, Diesel, SeaORM / SeaQuery, Rusqlite, tokio-postgres, postgres, mysql, mysql_async,
/// clickhouse, deadpool-postgres, bb8-postgres, r2d2-sqlite, libsql, turso, duckdb, tiberius,
/// oracle, odbc-api: ONLY the SQL text argument is checked.
fn match_rust_sql_sink(
    f: &str,
    raw: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let msg = "Tainted dynamic SQL reaches Rust database API.";
    let sqlx_fn = matches!(
        mname,
        "query"
            | "query_as"
            | "query_scalar"
            | "raw_sql"
            | "query_with"
            | "query_as_with"
            | "query_scalar_with"
    );
    if sqlx_fn && (recv == "sqlx" || (recv.is_empty() && mname != "query")) {
        return Some(sqli(Index(0), msg));
    }
    let pkg_raw = (tail == "QueryBuilder" && mname == "new")
        || (mname == "sql_query" && matches!(recv, "" | "diesel"))
        || (mname == "sql" && (tail == "dsl" || raw.replace(' ', "").contains("sql::<")))
        || (tail == "Expr" && mname.starts_with("cust"));
    if pkg_raw {
        return Some(sqli(Index(0), msg));
    }
    if tail == "Statement" && matches!(mname, "from_string" | "from_sql_and_values") {
        return Some(sqli(Index(1), msg));
    }
    if mname == "push"
        && matches!(
            root_ident(f),
            "qb" | "query_builder" | "sql_builder" | "qbuilder" | "builder"
        )
    {
        return Some(sqli(Index(0), msg));
    }
    let db = db_receiver(recv)?;
    let is_client = db.to_ascii_lowercase().contains("client");
    let h = match mname {
        "execute_unprepared"
        | "execute_batch"
        | "execute_transactional_batch"
        | "batch_execute"
        | "simple_query"
        | "query_row"
        | "query_row_and_then"
        | "query_one"
        | "query_opt"
        | "query_raw"
        | "query_as"
        | "prepare"
        | "prepare_cached"
        | "query_drop"
        | "query_first"
        | "query_first_opt"
        | "query_fold"
        | "query_fold_opt"
        | "query_map_opt"
        | "query_stream"
        | "query_iter"
        | "exec_drop"
        | "exec_first"
        | "exec_iter"
        | "exec_map"
        | "exec_batch"
        | "prep"
        | "statement" => sqli(Index(0), msg),
        // reqwest `client.execute(request)` has one argument; tokio-postgres/tiberius pass params.
        "execute" if !is_client || args_txt.len() >= 2 => sqli(Index(0), msg),
        "query" | "query_map" => sqli(Index(0), msg),
        _ => return None,
    };
    Some(h)
}
