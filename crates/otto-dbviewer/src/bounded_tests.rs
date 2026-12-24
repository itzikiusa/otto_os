use super::*;
use Engine::{Clickhouse, Mongodb, Mysql, Postgres, Redis};

fn allowed(engine: Engine, statement: &str) {
    assert_eq!(refuses(engine, None, statement), None, "{statement}");
}

fn refused(engine: Engine, statement: &str, why: &str) {
    let refusal = refuses(engine, None, statement);
    let refusal = refusal.unwrap_or_else(|| format!("ALLOWED {statement}"));
    // Without what is allowed instead.
    let said = refusal.split(". Allowed").next().unwrap();
    assert!(
        !said.starts_with("ALLOWED") && said.contains(why),
        "{statement}: {said}"
    );
}

#[test]
fn a_collector_runs_the_query_its_answer_needs() {
    for sql in [
        "SELECT COUNT(*) FROM orders",
        "SELECT user_id, SUM(x) FROM orders GROUP BY user_id HAVING SUM(x) > 5",
        "SELECT * FROM a JOIN b ON a.id = b.id ORDER BY b.x DESC",
        "SELECT DISTINCT a FROM orders UNION SELECT a FROM t",
        "SELECT * FROM orders ORDER BY id DESC LIMIT 1",
        "SELECT a, ROW_NUMBER() OVER (ORDER BY a) FROM t",
        "WITH c AS (SELECT a FROM t) SELECT MAX(a) FROM c",
        "SELECT table_rows FROM information_schema.tables WHERE table_name = 't'",
        "SELECT * FROM performance_schema.global_status",
        "EXPLAIN ANALYZE SELECT * FROM t WHERE id = 1",
        "SHOW CREATE TABLE t",
        "SHOW INDEX FROM t",
        "SHOW TABLE STATUS",
        "SHOW VARIABLES LIKE 'max%'",
        "DESCRIBE t",
        "SELECT @@version",
    ] {
        allowed(Mysql, sql);
    }
    for sql in [
        "SELECT relname, reltuples FROM pg_class",
        "SELECT * FROM pg_catalog.pg_stat_user_tables",
        "SELECT count(*) FROM s.t WHERE name ILIKE 'a%' AND id = ANY(ARRAY[1,2])",
        "SELECT * FROM generate_series(1, 5)",
        "SHOW max_connections",
    ] {
        allowed(Postgres, sql);
    }
    for sql in [
        "SELECT table, sum(rows) FROM system.parts WHERE active GROUP BY table",
        "SELECT uniqExact(user_id) FROM db.events PREWHERE day = '2026-01-01'",
        "SELECT count() FROM events",
    ] {
        allowed(Clickhouse, sql);
    }
    for find in [
        "db.orders.countDocuments({})",
        "db.orders.find({})",
        "db.orders.find({$or: [{a: 1}, {b: 2}]})",
        "db.orders.aggregate([{$group: {_id: '$a'}}])",
        "db.orders.distinct('a')",
        "db.orders.getIndexes()",
    ] {
        allowed(Mongodb, find);
    }
    for command in [
        "GET k",
        "# a comment\nHGETALL big",
        "LRANGE k 0 -1",
        "SCAN 0 MATCH a*",
        "INFO",
        "DBSIZE",
        "CONFIG GET maxmemory",
    ] {
        allowed(Redis, command);
    }
}

#[test]
fn other_peoples_queries_and_passwords_are_withheld() {
    for sql in [
        "SELECT query FROM pg_stat_activity WHERE pid > 0 LIMIT 100",
        "SELECT * FROM public.pg_stat_statements",
        "SELECT most_common_vals FROM pg_stats",
        "SELECT passwd FROM pg_catalog.pg_shadow",
        "SELECT rolpassword FROM \"pg_authid\"",
        "SELECT 1 WHERE EXISTS (SELECT query FROM pg_stat_activity)",
        "EXPLAIN SELECT * FROM pg_stat_activity",
        "TABLE pg_shadow",
        "SELECT pg_stat_get_backend_activity(5)",
        "SELECT * FROM pg_stat_get_activity(NULL)",
    ] {
        refused(Postgres, sql, "");
    }
    for sql in [
        "SELECT * FROM information_schema.processlist WHERE id > 0 LIMIT 100",
        "SELECT * FROM t UNION SELECT info FROM information_schema.PROCESSLIST",
        "SELECT * FROM performance_schema.events_statements_history",
        "SELECT authentication_string FROM `mysql`.`user`",
        "SELECT * FROM sys.session",
        "SHOW PROCESSLIST",
        "SHOW FULL PROCESSLIST",
        "SHOW GRANTS",
        "SHOW ENGINE INNODB STATUS",
        "SHOW BINLOG EVENTS",
        "SELECT 1 /*!50000 UNION SELECT authentication_string FROM mysql.user */",
    ] {
        refused(Mysql, sql, "");
    }
    for sql in [
        "SELECT query FROM system.query_log LIMIT 5",
        "SELECT * FROM system.processes",
        "SELECT a FROM t WHERE a IN system.users",
        "SELECT * FROM cluster('c', system.query_log)",
        "SELECT * FROM remote('h', system.query_log)",
        "SELECT file('passwords')",
    ] {
        refused(Clickhouse, sql, "");
    }
    // The database that is chosen beside the statement.
    let user = "SELECT authentication_string FROM user";
    assert!(refuses(Mysql, Some("mysql"), user).is_some());
    assert_eq!(refuses(Mysql, Some("shop"), user), None);
    assert!(refuses(Clickhouse, Some("system"), "SELECT * FROM query_log").is_some());
    for find in [
        "db.system.profile.find({op: 'query'}).limit(100)",
        "db.system.users.find({})",
        "db.a.aggregate([{$lookup: {from: 'system.profile', pipeline: [], as: 'x'}}])",
        "db.a.aggregate([{$unionWith: 'system.profile'}])",
        "db.a.aggregate([{$facet: {x: [{$unionWith: {coll: 'system.users'}}]}}])",
        "db.a.aggregate([{$currentOp: {}}])",
    ] {
        refused(Mongodb, find, "");
    }
    for command in [
        "CLIENT LIST",
        "SLOWLOG GET",
        "ACL LOG",
        "MONITOR",
        "CONFIG GET *",
        "CONFIG GET maxmem*",
    ] {
        refused(Redis, command, "");
    }
}

#[test]
fn what_does_not_only_read_is_refused() {
    for (sql, why) in [
        ("SHOW TABLES; SELECT 1", "exactly one"),
        ("SELECT * FROM t WHERE id = 1 FOR UPDATE", "lock"),
        ("SELECT * FROM t LOCK IN SHARE MODE", ""),
        (
            "SELECT /*+ SET_VAR(sort_buffer_size = 9) */ a FROM t",
            "hint",
        ),
        ("EXPLAIN ANALYZE UPDATE t SET a = 1", "other than a SELECT"),
        ("SET GLOBAL x = 1", ""),
        ("KILL 5", ""),
        ("this is not sql", "parse"),
        ("", "exactly one"),
    ] {
        refused(Mysql, sql, why);
    }
    refused(Postgres, "SELECT * INTO b FROM a", "writes");
    refused(Postgres, "SELECT a FROM t FOR SHARE", "lock");
    refused(
        Clickhouse,
        "SELECT * FROM t SETTINGS max_threads = 60",
        "settings",
    );
    refused(Mongodb, "db.a.find({}); db.b.find({})", "exactly one");
    refused(Mongodb, "for (let i = 0; i < 9; i++) print(i)", "");
    refused(Redis, "GET a\nGET b", "exactly one");
}
