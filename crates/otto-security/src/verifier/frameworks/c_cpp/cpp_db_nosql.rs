//! C++ SQL, ORM, NoSQL, search, and cloud SDK sinks.
//!
//! Covers: QtSql, libpqxx, MySQL Connector/C++, SOCI, Poco::Data, ODB, Drogon DbClient,
//! Userver Postgres, SQLiteCpp, sqlite_orm (safe typed ORM vs `make_storage` path),
//! sqlpp11 (safe typed DSL vs `sqlpp::verbatim`), nanodbc, OTL, ClickHouse-cpp, DuckDB C++,
//! mongocxx, redis-plus-plus, cassandra-cpp / Scylla, Elasticsearch-cpp, and aws-sdk-cpp.

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{arg_count, arg_has, hit, last_seg, lower_has, strip_template};

/// Dispatcher for C++ SQL, ORM, NoSQL, search, and cloud SDK sinks.
pub(super) fn match_cpp_db_nosql(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_cpp_sql_orm(func_txt, recv, m, args, raw_args)
        .or_else(|| match_cpp_nosql_cloud(func_txt, recv, m, args, raw_args))
}

/// Relational SQL & ORM C++ sinks (QtSql, libpqxx, MySQL Connector/C++, SOCI, Poco::Data,
/// ODB, Drogon DbClient, Userver Postgres, SQLiteCpp, sqlite_orm, sqlpp11, nanodbc, OTL,
/// ClickHouse-cpp, DuckDB C++).
fn match_cpp_sql_orm(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.cpp.sql-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    const SSRF: &str = "otto.verifier.cpp.ssrf";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);
    if n == 0 {
        return None;
    }

    // Constructors and qualified free helpers.
    match f {
        "QSqlQuery" => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches QSqlQuery.",
                SinkArgScope::Index(0),
            );
        }
        "SQLite::Statement" if n >= 2 => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches SQLiteCpp SQLite::Statement.",
                SinkArgScope::Index(1),
            );
        }
        "SQLite::Database" | "duckdb::DuckDB" => {
            return hit(
                "CWE-22",
                PATH,
                "Tainted database path reaches SQLiteCpp/DuckDB.",
                SinkArgScope::Index(0),
            );
        }
        "nanodbc::connection" => {
            return hit(
                "CWE-918",
                SSRF,
                "Tainted connection string reaches nanodbc::connection.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }

    // Namespace-qualified helpers (sqlite_orm, sqlpp11, nanodbc, OTL).
    if recv == "sqlite_orm" && m == "make_storage" {
        return hit(
            "CWE-22",
            PATH,
            "Tainted database path reaches sqlite_orm::make_storage.",
            SinkArgScope::Index(0),
        );
    }
    if recv.contains("sqlpp") && matches!(m, "verbatim" | "verbatim_table") {
        return hit(
            "CWE-89",
            SQL,
            "Tainted raw SQL reaches sqlpp11 verbatim escape hatch.",
            SinkArgScope::Index(0),
        );
    }
    if recv == "nanodbc" && matches!(m, "execute" | "just_execute" | "prepare") && n >= 2 {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches nanodbc execute/prepare.",
            SinkArgScope::Index(1),
        );
    }
    if (recv == "otl_cursor" && m == "direct_exec")
        || (m == "open" && lower_has(seg, &["otl"]) && n >= 2)
    {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches OTL otl_stream::open/otl_cursor::direct_exec.",
            SinkArgScope::Index(1),
        );
    }

    match_cpp_sql_methods(recv, seg, m, n, args, raw_args)
}

/// Instance-method SQL sinks across QtSql, libpqxx, Connector/C++, SOCI/Poco::Data, ODB,
/// Drogon, Userver, SQLiteCpp, ClickHouse-cpp, and DuckDB C++.
fn match_cpp_sql_methods(
    recv: &str,
    seg: &str,
    m: &str,
    n: usize,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.cpp.sql-injection";
    let sql_query_recv = lower_has(seg, &["query", "qry", "sql"]) || seg == "q";
    let sql_db_recv = lower_has(seg, &["db", "database"])
        && !lower_has(seg, &["redis", "mongo", "rocks", "level", "lmdb"]);
    let txn_recv =
        lower_has(seg, &["txn", "trans", "work"]) || matches!(seg, "tx" | "ntx" | "nontx");

    match m {
        "exec" | "execAndGet" | "prepare"
            if sql_query_recv || (matches!(m, "exec" | "execAndGet") && (sql_db_recv || txn_recv)) =>
        {
            hit(
                "CWE-89",
                SQL,
                "Tainted SQL text reaches QtSql/SQLiteCpp/libpqxx exec/prepare (bound values safe).",
                SinkArgScope::Index(0),
            )
        }
        "exec0" | "exec1" | "exec_n" | "exec_params" | "query" | "query_value" | "stream"
            if txn_recv =>
        {
            hit(
                "CWE-89",
                SQL,
                "Tainted SQL text reaches libpqxx.",
                SinkArgScope::Index(0),
            )
        }
        "prepare" if n >= 2 && lower_has(seg, &["conn", "cx"]) => hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches pqxx prepare.",
            SinkArgScope::Index(1),
        ),
        // MySQL Connector/C++ (JDBC-style) & X DevAPI
        "executeQuery" | "executeUpdate" | "execute" if lower_has(seg, &["stmt", "statement"]) => {
            hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches MySQL Connector/C++ Statement.",
                SinkArgScope::Index(0),
            )
        }
        "prepareStatement" => hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches Connector/C++ prepareStatement.",
            SinkArgScope::Index(0),
        ),
        "sql" if lower_has(seg, &["session", "sess"]) => hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches MySQL X DevAPI Session::sql.",
            SinkArgScope::Index(0),
        ),
        // SOCI / Poco::Data `sql << query` (binary `<<` passed as `operator<<`, RHS as arg 0).
        // Bound parameter helpers (`soci::use(x)`, `soci::into(x)`, `keywords::use(x)`) are safe.
        "operator<<"
            if lower_has(recv, &["sql", "session", "once", "prepare"])
                && !raw_args.first().is_some_and(|a| {
                    let t = a.trim();
                    t.starts_with("soci::use(")
                        || t.starts_with("soci::into(")
                        || t.starts_with("Poco::Data::Keywords::use(")
                        || t.starts_with("Poco::Data::Keywords::into(")
                        || t.starts_with("keywords::use(")
                        || t.starts_with("keywords::into(")
                }) =>
        {
            hit(
                "CWE-89",
                SQL,
                "Tainted SQL streamed into a SOCI/Poco::Data session.",
                SinkArgScope::Index(0),
            )
        }
        // ODB `db->query<T>(text)` / `db->execute(sql)`
        "query" | "query_one" | "query_value" | "execute" if sql_db_recv => hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches ODB database query/execute.",
            SinkArgScope::Index(0),
        ),
        // Drogon DbClient
        "execSqlSync" | "execSqlAsync" | "execSqlCoro" => hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches Drogon DbClient.",
            SinkArgScope::Index(0),
        ),
        // Userver Postgres (`cluster->Execute(ClusterHostType::kMaster, sql, ...)`) &
        // ClickHouse-cpp (`ch_client.Execute(sql)`)
        "Execute"
            if lower_has(
                seg,
                &["cluster", "pg", "postgres", "ch", "clickhouse", "sql"],
            ) =>
        {
            let idx = if n >= 2
                && arg_has(args, raw_args, 0, &["clusterhosttype", "kmaster", "kslave"])
            {
                1
            } else {
                0
            };
            hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches Userver Postgres / ClickHouse-cpp Execute.",
                SinkArgScope::Index(idx),
            )
        }
        "Select" if lower_has(seg, &["ch", "clickhouse"]) => hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches ClickHouse-cpp Select.",
            SinkArgScope::Index(0),
        ),
        // DuckDB C++ (`con.Query(sql)`, `con.Prepare(sql)`, `con.SendQuery(sql)`)
        "Query" | "Prepare" | "SendQuery" if lower_has(seg, &["con", "conn", "duck"]) => hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches DuckDB C++ Connection.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// NoSQL, search, and cloud SDK C++ sinks: mongocxx, redis-plus-plus, cassandra-cpp / Scylla,
/// Elasticsearch-cpp, and aws-sdk-cpp.
fn match_cpp_nosql_cloud(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const NOSQL: &str = "otto.verifier.cpp.nosql-injection";
    const SSRF: &str = "otto.verifier.cpp.ssrf";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);
    if n == 0 {
        return None;
    }
    if matches!(f, "mongocxx::uri") {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URI reaches mongocxx::uri.",
            SinkArgScope::Index(0),
        );
    }
    if matches!(f, "cass::Statement" | "cassandra::Statement") {
        return hit(
            "CWE-89",
            "otto.verifier.cpp.sql-injection",
            "Tainted CQL reaches cassandra-cpp Statement.",
            SinkArgScope::Index(0),
        );
    }
    match m {
        "from_json" if recv.ends_with("bsoncxx") || recv.ends_with("json") => hit(
            "CWE-943",
            NOSQL,
            "Tainted JSON parsed into a mongocxx query document.",
            SinkArgScope::Index(0),
        ),
        "kvp" if arg_has(args, raw_args, 0, &["$where", "$function", "$accumulator"]) => hit(
            "CWE-943",
            "otto.verifier.cpp.mongodb-where-injection",
            "Tainted JavaScript reaches a mongocxx $where/$function filter.",
            SinkArgScope::Index(1),
        ),
        // redis-plus-plus
        "command" if lower_has(seg, &["redis"]) => hit(
            "CWE-943",
            NOSQL,
            "Tainted command reaches redis-plus-plus command().",
            SinkArgScope::Index(0),
        ),
        "eval" | "evalsha" if lower_has(seg, &["redis"]) => hit(
            "CWE-94",
            "otto.verifier.cpp.redis-lua-injection",
            "Tainted Lua script reaches redis-plus-plus eval (keys/args are safe).",
            SinkArgScope::Index(0),
        ),
        // cassandra-cpp / Scylla
        "execute"
            if lower_has(recv, &["scylla", "cassandra", "cass"])
                || lower_has(seg, &["scylla", "cass"]) =>
        {
            hit(
                "CWE-89",
                "otto.verifier.cpp.sql-injection",
                "Tainted CQL query reaches cassandra-cpp/Scylla session.",
                SinkArgScope::Index(0),
            )
        }
        // Elasticsearch-cpp (avoid substring `"es"` colliding with `messages`/`files`/`res`).
        "search"
            if n >= 2
                && (lower_has(seg, &["elastic", "es_client"])
                    || seg.eq_ignore_ascii_case("es")) =>
        {
            hit(
                "CWE-943",
                NOSQL,
                "Tainted DSL query reaches Elasticsearch-cpp search.",
                SinkArgScope::Index(1),
            )
        }
        "perform_request"
            if n >= 3
                && (lower_has(seg, &["elastic", "es_client"])
                    || seg.eq_ignore_ascii_case("es")) =>
        {
            hit(
                "CWE-943",
                NOSQL,
                "Tainted body reaches Elasticsearch-cpp perform_request.",
                SinkArgScope::Index(2),
            )
        }
        // aws-sdk-cpp
        "CreateHttpRequest" if recv.contains("Aws::Http") => hit(
            "CWE-918",
            SSRF,
            "Tainted URI reaches aws-sdk-cpp Aws::Http::CreateHttpRequest.",
            SinkArgScope::Index(0),
        ),
        "SetEndpointOverride" if lower_has(recv, &["cfg", "config", "client", "aws"]) => hit(
            "CWE-918",
            SSRF,
            "Tainted endpoint reaches aws-sdk-cpp SetEndpointOverride.",
            SinkArgScope::Index(0),
        ),
        "SetStatement" if lower_has(recv, &["dynamodb", "exec", "partiql", "stmt", "req"]) => hit(
            "CWE-943",
            NOSQL,
            "Tainted PartiQL statement reaches aws-sdk-cpp DynamoDB ExecuteStatementRequest.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}
