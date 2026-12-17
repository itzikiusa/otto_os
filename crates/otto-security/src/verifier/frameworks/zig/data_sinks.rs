//! Database, ORM, NoSQL, GraphQL, LDAP, XML/XPath, and template sinks for Zig.

use super::analyzer::{is_db_recv, Mk, Sel, ZigSink};
use super::scanner::CallSite;

/// Matches pg.zig, zqlite, zig-sqlite, myzql, jetquery, fridge, zduckdb, zig-libpq, zig-mysql,
/// zig-odbc, zig-clickhouse, okredis, zig-hiredis, zig-mongo, zig-graphql, zig-ldap, zig-xml,
/// zig-libxml2, and mustache-zig sinks.
pub(super) fn match_data_sink(
    site: &CallSite,
    recv: &str,
    method: &str,
    mk: &Mk<'_>,
) -> Option<ZigSink> {
    const SQL: &str = "otto.verifier.zig.sql-injection";
    const NOSQL: &str = "otto.verifier.zig.nosql-injection";
    let lower = recv.to_ascii_lowercase();
    match method {
        "one" if is_db_recv(recv) => mk(
            "CWE-89",
            SQL,
            "Tainted SQL reaches zig-sqlite db.one.",
            Sel::Index(1),
            true,
        ),
        "oneAlloc" if is_db_recv(recv) => mk(
            "CWE-89",
            SQL,
            "Tainted SQL reaches zig-sqlite db.oneAlloc.",
            Sel::Index(2),
            true,
        ),
        "searchRaw" | "rawQuery"
            if lower == "es" || lower.ends_with(".es") || lower.contains("elastic") =>
        {
            mk(
                "CWE-943",
                NOSQL,
                "Tainted query text reaches zig-elasticsearch raw search.",
                Sel::SqlArg,
                true,
            )
        }
        "executeSql" | "execRaw" | "rawSql" | "rawQuery" => mk(
            "CWE-89",
            SQL,
            "Tainted raw SQL reaches JetQuery/Fridge/database raw SQL execution.",
            Sel::SqlArg,
            true,
        ),
        "raw" if lower.contains("jetquery") || lower.contains("repo") || is_db_recv(recv) => mk(
            "CWE-89",
            SQL,
            "Tainted raw SQL reaches JetQuery raw SQL builder.",
            Sel::SqlArg,
            true,
        ),
        // C database driver bindings wrapped in Zig: zig-sqlite3, zig-libpq, zig-mysql, zig-odbc, zduckdb.
        "sqlite3_exec" | "sqlite3_prepare_v2" | "sqlite3_prepare_v3" | "PQexec"
        | "PQexecParams" | "mysql_query" | "mysql_real_query" | "SQLExecDirect" | "SQLPrepare"
        | "duckdb_query" => mk(
            "CWE-89",
            SQL,
            "Tainted SQL reaches C database driver binding (bound parameters are safe).",
            Sel::Index(1),
            true,
        ),
        "cass_statement_new" => mk(
            "CWE-89",
            SQL,
            "Tainted CQL query reaches zig-cassandra cass_statement_new.",
            Sel::Index(0),
            true,
        ),
        "PQprepare" => mk(
            "CWE-89",
            SQL,
            "Tainted SQL reaches libpq PQprepare.",
            Sel::Index(2),
            true,
        ),
        "exec" | "query" | "row" | "rows" | "execOpts" | "queryOpts" | "rowOpts" | "execNoArgs"
        | "prepare" | "execDynamic" | "prepareDynamic" | "execAlloc" | "execute"
            if (is_db_recv(recv)
                || lower.contains("duckdb")
                || lower.contains("clickhouse")
                || lower == "ch")
                || (method == "query"
                    && lower.contains("client")
                    && !lower.contains("http")
                    && !lower.contains("graphql")
                    && !lower.contains("redis")) =>
        {
            mk(
                "CWE-89",
                SQL,
                "Tainted SQL text reaches a Zig database driver (bound parameter tuples are safe).",
                Sel::SqlArg,
                true,
            )
        }
        // GraphQL / Neo4j NoSQL & query execution.
        "execute" if lower.contains("graphql") || lower.contains("schema") => mk(
            "CWE-943",
            NOSQL,
            "Tainted query text reaches zig-graphql execute.",
            Sel::SqlArg,
            true,
        ),
        "runCypher" | "executeQuery" if lower.contains("neo4j") => mk(
            "CWE-943",
            NOSQL,
            "Tainted Cypher query reaches zig-neo4j.",
            Sel::SqlArg,
            true,
        ),
        // okredis command name injection (`client.send(T, .{ cmd, ... })`).
        // Exclude HTTP clients and named struct-initializer options (`.{ .extra_headers = ... }`).
        "send" | "sendAlloc"
            if lower.contains("redis") || (lower.contains("client") && !lower.contains("http")) =>
        {
            let tuple_idx = if method == "sendAlloc" && site.args.len() >= 3 {
                2
            } else {
                1
            };
            let is_positional_tuple = site.args.get(tuple_idx).is_some_and(|a| {
                a.trim_start()
                    .strip_prefix(".{")
                    .is_some_and(|inner| !inner.trim_start().starts_with('.'))
            });
            if is_positional_tuple {
                mk(
                    "CWE-943",
                    "otto.verifier.zig.redis-command-injection",
                    "Tainted Redis command name reaches okredis send (key/value args are safe).",
                    Sel::TupleFirst(tuple_idx),
                    true,
                )
            } else {
                None
            }
        }
        // zig-hiredis & zig-mongo C interop bindings.
        "redisCommand" | "redisAppendCommand" => mk(
            "CWE-943",
            NOSQL,
            "Tainted Redis command format reaches zig-hiredis.",
            Sel::Index(1),
            true,
        ),
        "bson_new_from_json" => mk(
            "CWE-943",
            NOSQL,
            "Tainted JSON parsed into a libbson/MongoDB query document.",
            Sel::Index(0),
            true,
        ),
        "BCON_NEW" | "bcon_new"
            if site.args.iter().any(|a| {
                a.contains("$where") || a.contains("$function") || a.contains("$accumulator")
            }) =>
        {
            mk(
                "CWE-943",
                NOSQL,
                "Tainted JavaScript reaches a MongoDB $where/$function filter via BCON_NEW.",
                Sel::All,
                true,
            )
        }
        "mongoc_collection_find" => mk(
            "CWE-943",
            NOSQL,
            "Tainted query reaches zig-mongo mongoc_collection_find.",
            Sel::Index(4),
            true,
        ),
        // zig-ldap OpenLDAP binding (`ldap_search_s(ld, base, scope, filter, ...)`).
        "ldap_search_s" | "ldap_search_ext_s" => mk(
            "CWE-90",
            "otto.verifier.zig.ldap-injection",
            "Tainted base DN or filter reaches zig-ldap search.",
            Sel::Range(1, 4),
            true,
        ),
        // zig-xml, zig-libxml2 & zig-libexpat (XXE + XPath injection).
        "XML_SetExternalEntityRefHandler" => mk(
            "CWE-611",
            "otto.verifier.zig.xxe",
            "zig-libexpat enables external entity reference handler.",
            Sel::Unconditional,
            true,
        ),
        "xmlReadMemory" | "xmlReadFile"
            if site
                .args
                .iter()
                .any(|a| a.contains("XML_PARSE_NOENT") || a.contains("XML_PARSE_DTDLOAD")) =>
        {
            mk(
                "CWE-611",
                "otto.verifier.zig.xxe",
                "libxml2 parse with XML_PARSE_NOENT/XML_PARSE_DTDLOAD expands external entities.",
                Sel::Unconditional,
                true,
            )
        }
        "xmlXPathEvalExpression" | "evalXPath" | "xpath" => mk(
            "CWE-643",
            "otto.verifier.zig.xpath-injection",
            "Tainted XPath expression reaches zig-xml/libxml2 XPath evaluation.",
            Sel::SqlArg,
            true,
        ),
        // mustache-zig SSTI (render data is auto-escaped; only template text is checked).
        "renderText" | "allocRenderText" | "allocRenderTextWithOptions" | "parseText"
            if lower.contains("mustache") =>
        {
            mk(
                "CWE-94",
                "otto.verifier.zig.template-injection",
                "Tainted template text reaches mustache-zig (render data is escaped).",
                Sel::SqlArg,
                true,
            )
        }
        _ => None,
    }
}
