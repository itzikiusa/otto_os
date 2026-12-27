//! C database, NoSQL, KV store, LDAP, HTTP client, SSH, RPC, and network sinks.
//!
//! Covers: SQLite3, libpq, MySQL C API, MariaDB Connector/C, unixODBC, DuckDB C API, libdbi,
//! libzdb, Oracle OCI, FreeTDS DB-Library & CT-Library, Cassandra C Driver, ClickHouse C,
//! mongoc/libbson, hiredis, libmemcached, LMDB, RocksDB C API, LevelDB C API, OpenLDAP,
//! libcurl, libsoup, libfetch, libneon, libssh, libssh2, libxmlrpc, libnet, libpcap.

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{hit, is_fixed_host_c_api_url, lower_has};

const SQLITE_PREPARE: &[&str] = &[
    "sqlite3_exec",
    "sqlite3_prepare",
    "sqlite3_prepare_v2",
    "sqlite3_prepare_v3",
    "sqlite3_prepare16",
    "sqlite3_prepare16_v2",
    "sqlite3_prepare16_v3",
];

const SQL_ARG1_FUNCS: &[&str] = &[
    "cdb2_run_statement",
    "cdb2_run_statement_typed",
    "PQexec",
    "PQexecParams",
    "PQsendQuery",
    "PQsendQueryParams",
    "mysql_query",
    "mysql_real_query",
    "mysql_send_query",
    "mysql_stmt_prepare",
    "mariadb_stmt_execute_direct",
    "SQLExecDirect",
    "SQLExecDirectA",
    "SQLExecDirectW",
    "SQLPrepare",
    "SQLPrepareA",
    "SQLPrepareW",
    "duckdb_query",
    "duckdb_prepare",
    "dbi_conn_query",
    "dbi_conn_queryf",
    "dbi_conn_query_null",
    "Connection_execute",
    "Connection_executeQuery",
    "Connection_prepareStatement",
    "dbcmd",
    "dbfcmd",
    "cass_session_prepare",
    "ch_query",
    "clickhouse_query",
    "clickhouse_execute",
    "kore_pgsql_query",
    "kore_pgsql_query_params",
];

/// Dispatcher for C database, NoSQL, KV, LDAP, HTTP client, SSH, and network free functions.
pub(super) fn match_c_db_net(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_c_sql_kv(name, raw_args)
        .or_else(|| match_c_nosql_ldap(name, raw_args))
        .or_else(|| match_c_net_ssh(name, args, raw_args))
}

/// Relational SQL & embedded KV C drivers.
///
/// Safe exemptions: `sqlite3_bind_*`, `SQLBindParameter`, `duckdb_bind_*`, `mdb_get`/`mdb_put`,
/// `rocksdb_get`/`rocksdb_put`, `leveldb_get`/`leveldb_put`, `memcached_get`/`memcached_set`.
fn match_c_sql_kv(name: &str, raw_args: &[&str]) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.c.sql-injection";
    const PATH: &str = "otto.verifier.c.path-traversal";
    if SQLITE_PREPARE.contains(&name) || SQL_ARG1_FUNCS.contains(&name) {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches a C database API (bound parameters are safe).",
            SinkArgScope::Index(1),
        );
    }
    match name {
        "PQprepare" | "PQsendPrepare" | "OCIStmtPrepare" => hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches libpq/Oracle OCI prepare.",
            SinkArgScope::Index(2),
        ),
        "OCIStmtPrepare2" => hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches Oracle OCIStmtPrepare2.",
            SinkArgScope::Index(3),
        ),
        "ct_command"
            if raw_args
                .get(1)
                .is_some_and(|r| lower_has(r, &["cs_lang_cmd"])) =>
        {
            hit(
                "CWE-89",
                SQL,
                "Tainted SQL command reaches FreeTDS CT-Library ct_command.",
                SinkArgScope::Index(2),
            )
        }
        "cass_statement_new" => hit(
            "CWE-89",
            SQL,
            "Tainted CQL query reaches Cassandra C driver cass_statement_new.",
            SinkArgScope::Index(0),
        ),
        // Embedded database file/directory path sinks (KV get/put ops remain safe -> None).
        "sqlite3_open" | "sqlite3_open_v2" | "sqlite3_open16" | "duckdb_open"
        | "duckdb_open_ext" => hit(
            "CWE-22",
            PATH,
            "Tainted database path reaches SQLite3/DuckDB open.",
            SinkArgScope::Index(0),
        ),
        "mdb_env_open"
        | "rocksdb_open"
        | "rocksdb_open_for_read_only"
        | "rocksdb_destroy_db"
        | "leveldb_open"
        | "leveldb_destroy_db"
        | "leveldb_repair_db" => hit(
            "CWE-22",
            PATH,
            "Tainted directory path reaches LMDB/RocksDB/LevelDB.",
            SinkArgScope::Index(1),
        ),
        _ => None,
    }
}

/// NoSQL (hiredis, mongoc/libbson) and OpenLDAP C sinks.
fn match_c_nosql_ldap(name: &str, raw_args: &[&str]) -> Option<FrameworkSinkHit> {
    const NOSQL: &str = "otto.verifier.c.nosql-injection";
    match name {
        // `%s` / `%b` arguments are sent binary-safe; only the command format text is checked.
        "redisCommand" | "redisAppendCommand" | "redisAsyncCommand" => hit(
            "CWE-943",
            NOSQL,
            "Tainted Redis command format reaches hiredis (format arguments are safe).",
            SinkArgScope::Index(if name == "redisAsyncCommand" { 3 } else { 1 }),
        ),
        "bson_new_from_json" => hit(
            "CWE-943",
            NOSQL,
            "Tainted JSON parsed into a MongoDB (libbson) query document.",
            SinkArgScope::Index(0),
        ),
        "bson_init_from_json" => hit(
            "CWE-943",
            NOSQL,
            "Tainted JSON parsed into a MongoDB (libbson) query document.",
            SinkArgScope::Index(1),
        ),
        "BCON_NEW" | "bcon_new"
            if raw_args.iter().any(|r| {
                r.contains("$where") || r.contains("$function") || r.contains("$accumulator")
            }) =>
        {
            hit(
                "CWE-943",
                "otto.verifier.c.mongodb-where-injection",
                "Tainted JavaScript reaches a MongoDB $where/$function filter.",
                SinkArgScope::All,
            )
        }
        "ldap_search_s" | "ldap_search_ext_s" | "ldap_search" | "ldap_search_ext"
        | "ldap_search_st" | "ldap_searchA" | "ldap_searchW" | "ldap_search_sA"
        | "ldap_search_sW" | "ldap_search_stA" | "ldap_search_stW" | "ldap_search_extA"
        | "ldap_search_extW" | "ldap_search_ext_sA" | "ldap_search_ext_sW" => hit(
            "CWE-90",
            "otto.verifier.c.ldap-injection",
            "Tainted LDAP base/filter reaches OpenLDAP search.",
            SinkArgScope::FirstN(4),
        ),
        _ => None,
    }
}

/// Outbound HTTP/network/DB-connect SSRF, SSH exec, RPC, DNS, and pcap file C sinks.
fn match_c_net_ssh(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SSRF: &str = "otto.verifier.c.ssrf";
    const TLS: &str = "otto.verifier.c.tls-verify-disabled";
    const CMD: &str = "otto.verifier.c.command-injection";
    const PATH: &str = "otto.verifier.c.path-traversal";
    match name {
        "curl_easy_setopt"
            if raw_args
                .get(1)
                .is_some_and(|r| matches!(r.trim(), "CURLOPT_URL" | "CURLOPT_PROXY"))
                && !is_fixed_host_c_api_url(raw_args.get(2)) =>
        {
            hit(
                "CWE-918",
                SSRF,
                "Tainted URL reaches libcurl CURLOPT_URL.",
                SinkArgScope::Index(2),
            )
        }
        "curl_easy_setopt"
            if raw_args.get(1).is_some_and(|r| {
                matches!(r.trim(), "CURLOPT_SSL_VERIFYPEER" | "CURLOPT_SSL_VERIFYHOST")
            }) && (matches!(
                args.get(2),
                Some(AbstractValue::ConstInt(0) | AbstractValue::ConstBool(false))
            ) || raw_args.get(2).is_some_and(|v| {
                matches!(
                    v.trim(),
                    "0" | "0L" | "0l" | "0UL" | "0ul" | "false" | "FALSE"
                )
            })) =>
        {
            hit(
                "CWE-295",
                TLS,
                "libcurl TLS certificate/hostname verification disabled (CURLOPT_SSL_VERIFYPEER/VERIFYHOST = 0).",
                SinkArgScope::Unconditional,
            )
        }
        "soup_message_new" | "soup_message_new_from_uri" => hit(
            "CWE-918",
            SSRF,
            "Tainted URI reaches libsoup soup_message_new.",
            SinkArgScope::Index(1),
        ),
        "soup_uri_new"
        | "fetchGetURL"
        | "fetchXGetURL"
        | "fetchPutURL"
        | "fetchStatURL"
        | "fetchListURL"
        | "fetchGetHTTP"
        | "fetchGetFTP"
        | "PQconnectdb"
        | "mongoc_uri_new"
        | "mongoc_client_new"
        | "redisConnect"
        | "redisConnectWithTimeout"
        | "memcached_servers_parse" => hit(
            "CWE-918",
            SSRF,
            "Tainted URL or host reaches a C outbound network client.",
            SinkArgScope::Index(0),
        ),
        "ne_session_create"
        | "mysql_real_connect"
        | "cass_cluster_set_contact_points"
        | "memcached_server_add"
        | "ldap_initialize"
        | "xmlrpc_client_call"
        | "xmlrpc_client_call_params"
        | "libnet_name2addr4"
        | "libnet_name2addr6" => hit(
            "CWE-918",
            SSRF,
            "Tainted host or endpoint reaches a C network/client API.",
            SinkArgScope::Index(1),
        ),
        "ne_request_create" | "xmlrpc_client_call2f" => hit(
            "CWE-918",
            SSRF,
            "Tainted URI reaches libneon/libxmlrpc outbound request.",
            SinkArgScope::Index(2),
        ),
        "ssh_options_set"
            if raw_args
                .get(1)
                .is_some_and(|r| r.trim() == "SSH_OPTIONS_HOST") =>
        {
            hit(
                "CWE-918",
                SSRF,
                "Tainted SSH host reaches libssh ssh_options_set.",
                SinkArgScope::Index(2),
            )
        }
        "ssh_channel_request_exec" | "libssh2_channel_exec" => hit(
            "CWE-78",
            CMD,
            "Tainted remote command reaches libssh/libssh2 channel exec.",
            SinkArgScope::Index(1),
        ),
        "libssh2_channel_process_startup"
            if raw_args.get(1).is_some_and(|r| lower_has(r, &["exec"])) =>
        {
            hit(
                "CWE-78",
                CMD,
                "Tainted command reaches libssh2_channel_process_startup.",
                SinkArgScope::Index(3),
            )
        }
        "pcap_open_offline" => hit(
            "CWE-22",
            PATH,
            "Tainted capture file path reaches libpcap pcap_open_offline.",
            SinkArgScope::Index(0),
        ),
        "pcap_dump_open" => hit(
            "CWE-22",
            PATH,
            "Tainted dump file path reaches libpcap pcap_dump_open.",
            SinkArgScope::Index(1),
        ),
        _ => None,
    }
}
