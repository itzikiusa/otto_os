use super::*;
use Engine::{Clickhouse, Mongodb, Mysql, Postgres, Redis};

fn allowed(engine: Engine, statement: &str) {
    let refusal = refuses(engine, statement);
    assert_eq!(refusal, None, "{statement}");
}

fn refused(engine: Engine, statement: &str, why: &str) {
    let refusal = refuses(engine, statement).unwrap_or_else(|| format!("ALLOWED {statement}"));
    // Without what is allowed instead.
    let said = refusal.split(". Allowed").next().unwrap();
    assert!(!said.starts_with("ALLOWED") && said.contains(why), "{said}");
}

#[test]
fn a_collector_reads_a_few_filtered_rows_and_the_schema() {
    for sql in [
        "SELECT * FROM t WHERE id = 1 LIMIT 100",
        "SELECT * FROM t WHERE id = 1 LIMIT 10 OFFSET 20",
        "select a from t where id in (select id from u where k = 'x') limit 5;",
        "SELECT a.x FROM a JOIN b ON a.id = b.id WHERE b.k BETWEEN 1 AND 5 LIMIT 5",
        "SELECT x.id FROM (SELECT id FROM t WHERE id > 5) x WHERE x.id < 9 LIMIT 5",
        "WITH c AS (SELECT a FROM t WHERE id = 1) SELECT a FROM c WHERE a > 0 LIMIT 5",
        "SELECT `lock`, count FROM t WHERE name LIKE 'abc%' LIMIT 1",
        "SELECT lower(name) FROM t WHERE (a = 1 OR b = 2) AND c <> 3 LIMIT 1",
        "SELECT table_rows FROM information_schema.tables WHERE table_name = 't'",
        "SELECT COUNT(*) FROM information_schema.partitions",
        "EXPLAIN SELECT * FROM t WHERE id = 1",
        "SHOW CREATE TABLE t",
        "SHOW INDEX FROM t",
        "SHOW VARIABLES LIKE 'max%'",
        "DESCRIBE t",
        "SELECT @@version",
        "SELECT 1",
    ] {
        allowed(Mysql, sql);
    }
    allowed(Mysql, "SELECT a FROM t WHERE id = 1 LIMIT 20, 10");
    allowed(Postgres, "SELECT relname, reltuples FROM pg_class");
    allowed(Postgres, "SELECT * FROM pg_catalog.pg_stat_user_tables");
    allowed(Postgres, "SELECT a FROM s.t WHERE id = 1 LIMIT 1");
    for sql in [
        "SELECT table, sum(rows) FROM system.parts WHERE active GROUP BY table",
        "SELECT name FROM system.tables",
        "SELECT name, type FROM system.columns WHERE table = 't'",
        "SELECT a FROM db.events WHERE day = '2026-01-01' LIMIT 10",
    ] {
        allowed(Clickhouse, sql);
    }
    for find in [
        "db.orders.find({user: 5}).limit(100)",
        "db.orders.find({user: 5}, {total: 1}).sort({_id: -1}).skip(10).limit(5)",
        r#"{"collection": "orders", "op": "find", "filter": {"user": 5}, "limit": 5}"#,
        "db.orders.getIndexes()",
        "db.orders.count()",
    ] {
        allowed(Mongodb, find);
    }
    for command in [
        "GET k",
        "hget h f",
        "# a comment\nTTL k",
        "LLEN k",
        "LRANGE k 0 99",
        "LRANGE k -5 -1",
        "ZRANGE k 0 9",
        "TYPE k",
    ] {
        allowed(Redis, command);
    }
}

/// Each way past the first version of this check.
#[test]
fn what_could_read_a_whole_table_is_refused() {
    let every = "function";
    let filter = "WHERE that compares";
    let limit = "LIMIT of 100";
    for (sql, why) in [
        ("SELECT COUNT(*) FROM orders", every),
        ("/* x */ SELECT COUNT(*) FROM orders", every),
        ("-- x\nSELECT COUNT(*) FROM orders", every),
        (
            "SELECT COUNT(*) FROM orders /* information_schema */",
            every,
        ),
        (
            "SELECT COUNT(*) AS performance_schema FROM orders",
            every,
        ),
        ("SHOW TABLES; SELECT COUNT(*) FROM orders", "exactly one"),
        (
            "EXPLAIN SELECT 1; SELECT COUNT(*) FROM orders",
            "exactly one",
        ),
        (
            "SELECT * FROM orders UNION ALL SELECT * FROM a WHERE id=1 LIMIT 1",
            "UNION",
        ),
        (
            "WITH c AS (SELECT user_id, SUM(x) s FROM orders GROUP BY user_id) SELECT * FROM c WHERE s>0 LIMIT 1",
            every,
        ),
        // A CTE's name hides nothing.
        (
            "WITH orders AS (SELECT * FROM orders) SELECT * FROM orders WHERE id = 1 LIMIT 1",
            filter,
        ),
        (
            "SELECT * FROM a WHERE id IN (SELECT id FROM (SELECT id FROM b LIMIT 5) x)",
            filter,
        ),
        ("SELECT * FROM orders WHERE id > 0 -- limit 5", limit),
        ("SELECT * FROM orders WHERE id > 0 LIMIT 0, 1000000", limit),
        (
            "SELECT * FROM orders WHERE id > 0 LIMIT 5 OFFSET 9000000",
            "OFFSET",
        ),
        ("SELECT * FROM orders WHERE id > 0 LIMIT 5000", limit),
        ("SELECT * FROM orders WHERE id > 0", limit),
        ("SELECT SUM(1) FROM orders WHERE 1=1 LIMIT 1", every),
        ("SELECT a FROM orders WHERE 1=1 LIMIT 1", filter),
        ("SELECT a FROM orders WHERE id = id LIMIT 1", filter),
        ("SELECT a FROM orders WHERE id = 1 OR 1 = 1 LIMIT 1", filter),
        ("SELECT a FROM orders WHERE @@version > '' LIMIT 1", filter),
        ("SELECT a FROM orders LIMIT 10", filter),
        (
            "SELECT note FROM orders WHERE note LIKE '%x%' ORDER BY note LIMIT 1",
            filter,
        ),
        (
            "SELECT a FROM orders, information_schema.tables LIMIT 1",
            filter,
        ),
        (
            "SELECT DISTINCT a FROM orders WHERE id > 0 LIMIT 1",
            "DISTINCT",
        ),
        (
            "SELECT a, ROW_NUMBER() OVER (ORDER BY a) FROM t WHERE id > 0 LIMIT 1",
            every,
        ),
        (
            "SELECT /*+ MAX_EXECUTION_TIME(900000) */ a FROM t WHERE id = 1 LIMIT 1",
            "hint",
        ),
        ("SELECT * FROM t WHERE id = 1 LIMIT 1 FOR UPDATE", "lock"),
        (
            "SELECT * FROM t WHERE id = 1 LIMIT 1 LOCK IN SHARE MODE",
            "",
        ),
        ("EXPLAIN ANALYZE SELECT * FROM t WHERE id = 1", "ANALYZE"),
        ("SELECT * FROM mysql.user", filter),
        ("SELECT * FROM information_schema.processlist", filter),
        ("SHOW PROCESSLIST", ""),
        ("SHOW FULL PROCESSLIST", ""),
        ("KILL 5", ""),
        ("this is not sql", "parse"),
        ("", "exactly one"),
    ] {
        refused(Mysql, sql, why);
    }
    for sql in [
        "EXPLAIN (ANALYZE) SELECT * FROM t WHERE id = 1",
        "SELECT most_common_vals FROM pg_stats",
        "SELECT query FROM pg_stat_activity",
        "SELECT a FROM t WHERE id > 0 FETCH FIRST 5 ROWS ONLY",
        "SELECT a FROM t WHERE id > 0 LIMIT ALL",
        "SELECT a FROM t WHERE id = 1 LIMIT 1 FOR SHARE",
        "TABLE orders",
    ] {
        refused(Postgres, sql, "");
    }
    for sql in [
        "SELECT uniqExact(user_id) FROM events WHERE 1 LIMIT 1",
        "SELECT countIf(a = 1) FROM events WHERE day = '2026-01-01' LIMIT 1",
        "SELECT a FROM events WHERE day = '2026-01-01' LIMIT 1 BY user_id",
        "SELECT 1 AS one, a FROM events WHERE one = 1 LIMIT 1",
        "SELECT a FROM events WHERE id = 1 LIMIT 1 SETTINGS max_execution_time = 600",
        "SELECT * FROM url('http://example.invalid', CSV, 'a String') LIMIT 1",
        "SELECT * FROM remote('h', db.t) WHERE a = 1 LIMIT 1",
        "SELECT a FROM events WHERE user_id IN users LIMIT 1",
        "SELECT query FROM system.query_log LIMIT 5",
        "EXPLAIN SELECT (SELECT count() FROM events)",
    ] {
        refused(Clickhouse, sql, "");
    }
    for find in [
        "db.orders.countDocuments({})",
        "db.orders.count({a: 1})",
        "db.orders.find({})",
        "db.orders.find({}).limit(5)",
        "db.orders.find({user: 5})",
        "db.orders.find({user: 5}).limit(0)",
        "db.orders.find({user: 5}).limit(-500)",
        "db.orders.find({user: 5}).limit(101)",
        "db.orders.find({user: 5}).skip(900000).limit(1)",
        "db.orders.find({$or: [{}]}).limit(5)",
        "db.orders.find({a: 1, $where: 'sleep(1000)'}).limit(5)",
        "db.orders.find({a: 1}).limit(5).explain('executionStats')",
        "db.orders.aggregate([{$group: {_id: '$a'}}])",
        "db.orders.distinct('a')",
        "db.orders.getIndexes(); db.orders.find({})",
        "for (let i = 0; i < 9; i++) print(i)",
    ] {
        refused(Mongodb, find, "");
    }
    for command in [
        "SMEMBERS big",
        "HGETALL big",
        "LRANGE k 0 -1",
        "LRANGE k 0 100",
        "LRANGE k 5 -1",
        "ZRANGE k 0 -1",
        "ZRANGE k 0 9 BYSCORE",
        "KEYS *",
        "SCAN 0",
        "MGET a b",
        "EXISTS a b",
        "GET a\nHGETALL big",
        "DEL k",
        "GET 'open",
        "",
    ] {
        refused(Redis, command, "");
    }
}
