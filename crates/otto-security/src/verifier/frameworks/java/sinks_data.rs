//! Data-layer Java framework sinks: SQL, ORMs, BigData SQL engines, NoSQL, search, cache,
//! graph databases, and GraphQL query execution.

use super::sanitizers::is_exact_class_receiver;
use super::{hit, Call, CODE_MSG, NOSQL_MSG, SQL_MSG};
use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

/// Dispatches all SQL, ORM, BigData, NoSQL, search, graph, and GraphQL method sinks.
pub(super) fn match_data_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match_spring_sql_sink(c)
        .or_else(|| match_orm_sql_sink(c))
        .or_else(|| match_lightweight_sql_sink(c))
        .or_else(|| match_datastore_sql_sink(c))
        .or_else(|| match_extended_sql_sink(c))
        .or_else(|| match_nosql_sink(c))
        .or_else(|| match_extended_nosql_sink(c))
}

/// MongoDB JavaScript operators that execute server-side code.
fn is_mongo_js_operator(v: Option<&AbstractValue>) -> bool {
    matches!(v, Some(AbstractValue::ConstStr(k)) if matches!(k.as_str(), "$where" | "$function" | "$accumulator"))
}

/// Database / data-store constructors: raw SQL / CQL call objects, raw query documents,
/// Redis Lua scripts, Ignite/Hazelcast SQL objects, and Solr queries.
pub(super) fn match_datastore_constructor_sink(
    simple: &str,
    args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    match simple {
        // EclipseLink raw SQL calls / queries, DataStax driver 3.x statements,
        // Apache Ignite `SqlFieldsQuery`, Hazelcast `SqlStatement`
        "SQLCall" | "DataReadQuery" | "DataModifyQuery" | "SimpleStatement" | "SqlFieldsQuery"
        | "SqlStatement" => hit(
            "CWE-89",
            "otto.verifier.java.raw-sql-object",
            SQL_MSG,
            Index(0),
        ),
        // Apache Ignite `new SqlQuery(Entity.class, sql)`
        "SqlQuery" => hit(
            "CWE-89",
            "otto.verifier.java.ignite-sqli",
            SQL_MSG,
            Index(1),
        ),
        // Spring Data MongoDB `BasicQuery`
        "BasicQuery" => hit(
            "CWE-943",
            "otto.verifier.java.spring-data-mongo-nosqli",
            "Tainted JSON query text reaches a Spring Data MongoDB BasicQuery.",
            All,
        ),
        // Spring Data Elasticsearch / Neo4j raw string queries, Apache SolrJ `SolrQuery`
        "StringQuery" | "SolrQuery" => hit(
            "CWE-943",
            "otto.verifier.java.raw-nosql-query",
            NOSQL_MSG,
            Index(0),
        ),
        // MongoDB `new BasicDBObject("$where", js)` / `new Document("$where", js)`
        "BasicDBObject" | "Document" | "BsonDocument" if is_mongo_js_operator(args.first()) => hit(
            "CWE-943",
            "otto.verifier.java.mongo-where-injection",
            NOSQL_MSG,
            Index(1),
        ),
        // Spring Data Redis Lua script
        "DefaultRedisScript" => hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(0),
        ),
        _ => None,
    }
}

const SPRING_JDBC_METHODS: &[&str] = &[
    "query",
    "queryForObject",
    "queryForList",
    "queryForMap",
    "queryForRowSet",
    "queryForStream",
    "queryForLong",
    "queryForInt",
    "update",
    "execute",
];

fn match_spring_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let jdbc = c.low.contains("jdbc") || c.recv_has("Jdbc") || c.recv_has("JDBC");
    // `batchUpdate(String... sql)` accepts multiple SQL statements across positional args.
    if jdbc && !c.low.contains(".sql(") && c.m == "batchUpdate" {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-jdbc-sqli",
            SQL_MSG,
            All,
        );
    }
    if jdbc && !c.low.contains(".sql(") && c.m_in(SPRING_JDBC_METHODS) {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-jdbc-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if c.m == "sql" && (jdbc || c.recv_is(&["DatabaseClient"]) || c.low.contains("databaseclient"))
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-jdbc-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.obj == "JpaSort" || c.obj.ends_with(".JpaSort")) && c.m == "unsafe" {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-data-jpasort-sqli",
            SQL_MSG,
            All,
        );
    }
    if c.m == "executeCommand"
        && (c.recv_has("MongoTemplate")
            || c.recv_is(&["MongoOperations", "ReactiveMongoOperations"])
            || c.low.contains("mongotemplate"))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.spring-data-mongo-nosqli",
            "Tainted command JSON reaches MongoTemplate.executeCommand.",
            Index(0),
        );
    }
    None
}

const JPA_QUERY_METHODS: &[&str] = &[
    "createQuery",
    "createNativeQuery",
    "createSQLQuery",
    "createSelectionQuery",
    "createMutationQuery",
    "createNativeMutationQuery",
];

const MYBATIS_SQL_BUILDER: &[&str] = &[
    "SELECT",
    "SELECT_DISTINCT",
    "FROM",
    "JOIN",
    "INNER_JOIN",
    "LEFT_OUTER_JOIN",
    "RIGHT_OUTER_JOIN",
    "OUTER_JOIN",
    "WHERE",
    "GROUP_BY",
    "HAVING",
    "ORDER_BY",
    "SET",
    "VALUES",
    "INTO_COLUMNS",
    "INTO_VALUES",
    "UPDATE",
    "DELETE_FROM",
    "INSERT_INTO",
    "LIMIT",
    "OFFSET",
];

fn match_orm_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    if c.m_in(JPA_QUERY_METHODS) {
        let orm_recv = c.m_in(&[
            "createNativeQuery",
            "createSQLQuery",
            "createNativeMutationQuery",
        ]) || c.recv_is(&[
            "EntityManager",
            "Session",
            "StatelessSession",
            "SharedSessionContract",
        ]) || c.low.contains("entitymanager")
            || c.low.contains("session")
            || c.low == "em"
            || c.low.ends_with(".em");
        if orm_recv {
            return hit(
                "CWE-89",
                "otto.verifier.java.jpa-hibernate-sqli",
                SQL_MSG,
                Index(0),
            );
        }
    }
    if c.obj.ends_with("Restrictions") && c.m == "sqlRestriction" {
        return hit(
            "CWE-89",
            "otto.verifier.java.jpa-hibernate-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["SqlRunner"]) || c.low.contains("sqlrunner"))
        && c.m_in(&[
            "selectOne",
            "selectAll",
            "insert",
            "update",
            "delete",
            "run",
        ])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.mybatis-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["SQL", "AbstractSQL"]) || c.obj.contains("new SQL()"))
        && c.m_in(MYBATIS_SQL_BUILDER)
    {
        return hit("CWE-89", "otto.verifier.java.mybatis-sqli", SQL_MSG, All);
    }
    if c.recv_has("Wrapper") || c.low.contains("wrapper") {
        // Every MyBatis-Plus raw-SQL wrapper method has a `(boolean condition, ...)` overload
        // that shifts all arguments by 1; use `All` so shifted SQL arguments are never refuted.
        if c.m_in(&[
            "apply",
            "last",
            "exists",
            "notExists",
            "having",
            "setSql",
            "inSql",
            "notInSql",
            "eqSql",
            "gtSql",
            "geSql",
            "ltSql",
            "leSql",
        ]) {
            return hit(
                "CWE-89",
                "otto.verifier.java.mybatis-plus-sqli",
                SQL_MSG,
                All,
            );
        }
    }
    None
}

const VERTX_SQL_TYPES: &[&str] = &[
    "SqlClient",
    "Pool",
    "SqlConnection",
    "PgPool",
    "MySQLPool",
    "JDBCPool",
    "PgConnection",
    "MySQLConnection",
    "OraclePool",
    "OracleConnection",
    "MSSQLPool",
    "MSSQLConnection",
    "DB2Pool",
];

fn match_lightweight_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    // JDBI (Dropwizard)
    if (c.recv_is(&["Handle"])
        || c.low == "handle"
        || c.low.ends_with(".handle")
        || c.low.contains("jdbi"))
        && c.m_in(&[
            "createQuery",
            "createUpdate",
            "createCall",
            "createScript",
            "prepareBatch",
            "execute",
            "select",
        ])
        && !c.is_http_or_executor()
    {
        return hit("CWE-89", "otto.verifier.java.jdbi-sqli", SQL_MSG, Index(0));
    }
    // Vert.x reactive SQL clients
    if (c.recv_is(VERTX_SQL_TYPES)
        || c.low_has(&["pool", "sqlclient", "sqlconnection", "pgclient"]))
        && c.m_in(&["query", "preparedQuery"])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.vertx-sql-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Vert.x legacy JDBC client
    if c.recv_is(&["JDBCClient", "SQLClient", "SQLConnection", "SQLOperations"])
        && c.m_in(&[
            "query",
            "queryWithParams",
            "querySingle",
            "querySingleWithParams",
            "update",
            "updateWithParams",
            "call",
            "callWithParams",
            "execute",
        ])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.vertx-sql-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // jOOQ plain-SQL API
    let dsl_static = c.obj == "DSL" || c.obj.ends_with(".DSL");
    if dsl_static && c.m_in(&["condition", "field", "table", "sql", "query", "resultQuery"]) {
        return hit("CWE-89", "otto.verifier.java.jooq-sqli", SQL_MSG, Index(0));
    }
    if !dsl_static
        && (c.recv_is(&["DSLContext"]) || c.low.contains("dsl"))
        && c.m_in(&[
            "fetch",
            "fetchOne",
            "fetchOptional",
            "fetchSingle",
            "fetchLazy",
            "fetchStream",
            "fetchValue",
            "fetchMany",
            "execute",
            "resultQuery",
            "query",
        ])
    {
        return hit("CWE-89", "otto.verifier.java.jooq-sqli", SQL_MSG, Index(0));
    }
    None
}

const EBEAN_SQL_METHODS: &[&str] = &[
    "sqlQuery",
    "createSqlQuery",
    "sqlUpdate",
    "createSqlUpdate",
    "createCallableSql",
];

const QUERYDSL_TYPED_TEMPLATES: &[&str] = &[
    "numberTemplate",
    "dateTemplate",
    "dateTimeTemplate",
    "timeTemplate",
    "comparableTemplate",
    "simpleTemplate",
    "enumTemplate",
    "template",
];

/// Cassandra, ClickHouse, QueryDSL, EclipseLink, Ebean, Sql2o, Commons DbUtils and R2DBC raw
/// SQL / CQL entry points (bound values are never checked).
fn match_datastore_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let cassandra = c.recv_is(&["CqlSession", "Session", "AsyncCqlSession"])
        || c.recv_has("Cassandra")
        || c.low_has(&["cqlsession", "cassandra"]);
    if cassandra
        && c.m_in(&[
            "execute",
            "executeAsync",
            "executeReactive",
            "prepare",
            "prepareAsync",
            "select",
            "selectOne",
            "stream",
            "slice",
        ])
        && !c.is_http_or_executor()
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.cassandra-cqli",
            SQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("SimpleStatement") && c.m_in(&["newInstance", "builder"]) {
        return hit(
            "CWE-89",
            "otto.verifier.java.cassandra-cqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Cassandra `QueryBuilder.raw(cql)`, Ebean `where().raw(sql)`
    if c.m == "raw"
        && (c.obj.ends_with("QueryBuilder") || c.obj.contains("where()") || c.obj.ends_with("Expr"))
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.raw-sql-fragment",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.recv_has("ClickHouse") || c.low.contains("clickhouse"))
        && c.m_in(&["query", "queryAll", "queryRecords", "execute", "sql"])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.clickhouse-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("Expressions") {
        if c.m_in(&["stringTemplate", "booleanTemplate"]) {
            return hit(
                "CWE-89",
                "otto.verifier.java.querydsl-template-sqli",
                SQL_MSG,
                Index(0),
            );
        }
        if c.m_in(QUERYDSL_TYPED_TEMPLATES) {
            return hit(
                "CWE-89",
                "otto.verifier.java.querydsl-template-sqli",
                SQL_MSG,
                Index(1),
            );
        }
    }
    if c.m_in(&["executeSQL", "executeNonSelectingSQL"]) {
        return hit(
            "CWE-89",
            "otto.verifier.java.eclipselink-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    let ebean = matches!(c.obj, "DB" | "Ebean")
        || c.recv_is(&["Database", "EbeanServer"])
        || c.low.contains("ebean");
    if ebean && c.m_in(EBEAN_SQL_METHODS) {
        return hit("CWE-89", "otto.verifier.java.ebean-sqli", SQL_MSG, Index(0));
    }
    if ebean && c.m_in(&["findNative", "createQuery"]) {
        return hit("CWE-89", "otto.verifier.java.ebean-sqli", SQL_MSG, Index(1));
    }
    if c.m_in(&["createQuery", "createQueryWithParams"])
        && (c.recv_is(&["Sql2o", "Connection"])
            || c.low.contains("sql2o")
            || matches!(c.low.as_ref(), "con" | "conn" | "connection"))
    {
        return hit("CWE-89", "otto.verifier.java.sql2o-sqli", SQL_MSG, Index(0));
    }
    // Commons DbUtils: `query(sql, rsh, params)` / `update(sql, param)` or
    // `query(conn, sql, rsh, params)` / `update(conn, sql, param)`.
    // Disambiguate using arg 0: a `Connection` is never `ConstStr` or tainted.
    if (c.recv_is(&["QueryRunner", "AsyncQueryRunner"])
        || c.low.contains("queryrunner")
        || c.low == "run")
        && c.m_in(&[
            "query",
            "update",
            "insert",
            "execute",
            "batch",
            "insertBatch",
        ])
    {
        let scope = if matches!(c.args.first(), Some(AbstractValue::ConstStr(_)))
            || c.args.first().is_some_and(AbstractValue::is_any_tainted)
            || c.args.len() < 2
        {
            Index(0)
        } else {
            Index(1)
        };
        return hit("CWE-89", "otto.verifier.java.dbutils-sqli", SQL_MSG, scope);
    }
    // R2DBC `connection.createStatement(sql)` (JDBC's no-argument form has nothing to check)
    if c.m == "createStatement" && (c.recv_has("Connection") || c.low.contains("conn")) {
        return hit("CWE-89", "otto.verifier.java.r2dbc-sqli", SQL_MSG, Index(0));
    }
    None
}

/// Extended JVM SQL / ORM / BigData sinks: JetBrains Exposed, ActiveJDBC, ORMLite, Doma2,
/// Apache Torque, Apache Ignite, Hazelcast SQL, Trino/Presto, Apache Calcite, Hive, Spark SQL.
fn match_extended_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    // JetBrains Exposed `TransactionManager.current().exec(sql)` / `tx.exec(sql)`
    if c.m == "exec"
        && (c.recv_is(&["Transaction", "JdbcTransaction"])
            || c.obj.contains("TransactionManager")
            || c.low.contains("exposed"))
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.exposed-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // ActiveJDBC `Base.find(sql, params...)` / `Base.exec(sql, params...)`
    if is_exact_class_receiver(c.obj, "Base")
        && c.m_in(&["find", "findAll", "firstCell", "exec", "count", "findBySQL"])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.activejdbc-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // ORMLite `dao.queryRaw(sql, args...)` / `dao.executeRaw(sql, args...)`
    if c.m_in(&[
        "queryRaw",
        "queryRawValue",
        "executeRaw",
        "executeRawNoArgs",
        "updateRaw",
    ]) {
        return hit(
            "CWE-89",
            "otto.verifier.java.ormlite-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Doma2 `SelectBuilder.newInstance(config).sql(raw)`
    if c.m == "sql"
        && (c.recv_is(&[
            "SelectBuilder",
            "UpdateBuilder",
            "InsertBuilder",
            "DeleteBuilder",
        ]) || c.low_has(&[
            "selectbuilder",
            "updatebuilder",
            "insertbuilder",
            "deletebuilder",
            "doma",
        ]))
    {
        return hit("CWE-89", "otto.verifier.java.doma2-sqli", SQL_MSG, Index(0));
    }
    // Apache Torque `BasePeer.executeQuery(sql)` / `Criteria.whereVerbatimSql(sql)`
    if ((is_exact_class_receiver(c.obj, "BasePeer")
        || is_exact_class_receiver(c.obj, "BasePeerImpl")
        || c.recv_is(&["BasePeerImpl"]))
        && c.m_in(&["executeQuery", "executeStatement"]))
        || c.m_in(&["whereVerbatimSql", "andVerbatimSql", "orVerbatimSql"])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.torque-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Apache Ignite `igniteSql.execute(tx, sql, args...)`
    if (c.recv_is(&["IgniteSql"]) || c.low.contains("ignitesql"))
        && c.m_in(&["execute", "executeAsync", "createStatement"])
    {
        let scope = if c.m == "createStatement"
            || matches!(c.args.first(), Some(AbstractValue::ConstStr(_)))
            || c.args.first().is_some_and(AbstractValue::is_any_tainted)
            || c.args.len() < 2
        {
            Index(0)
        } else {
            Index(1)
        };
        return hit("CWE-89", "otto.verifier.java.ignite-sqli", SQL_MSG, scope);
    }
    // Hazelcast SQL `hazelcast.getSql().execute(sql, args...)`
    if (c.recv_is(&["SqlService"]) || c.obj.ends_with("getSql()") || c.low.contains("hazelcast"))
        && c.m == "execute"
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.hazelcast-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Trino / Presto JDBC statements and StatementClientFactory
    if c.recv_is(&["TrinoStatement", "PrestoStatement"])
        && c.m_in(&["execute", "executeQuery", "executeUpdate"])
    {
        return hit("CWE-89", "otto.verifier.java.trino-sqli", SQL_MSG, Index(0));
    }
    if is_exact_class_receiver(c.obj, "StatementClientFactory") && c.m == "newStatementClient" {
        return hit("CWE-89", "otto.verifier.java.trino-sqli", SQL_MSG, Index(2));
    }
    // Apache Calcite `SqlParser.create(sql)` / `planner.parse(sql)`
    if (is_exact_class_receiver(c.obj, "SqlParser") && c.m == "create")
        || (c.m == "parse" && (c.recv_is(&["Planner"]) || c.low.contains("calcite")))
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.calcite-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Apache Hive JDBC `HiveStatement.execute(hql)`
    if (c.recv_is(&["HiveStatement"]) || c.low.contains("hivestatement"))
        && c.m_in(&["execute", "executeQuery", "executeUpdate", "executeAsync"])
    {
        return hit("CWE-89", "otto.verifier.java.hive-sqli", SQL_MSG, Index(0));
    }
    // Apache Spark SQL `spark.sql(query)` / `sqlContext.sql(query)`
    if c.m == "sql"
        && (c.recv_is(&["SparkSession", "SQLContext", "HiveContext"])
            || c.low == "spark"
            || c.low.ends_with(".spark")
            || c.low.contains("sparksession")
            || c.low.contains("sqlcontext"))
    {
        return hit("CWE-89", "otto.verifier.java.spark-sqli", SQL_MSG, Index(0));
    }
    None
}

const REDIS_COMMAND_TYPES: &[&str] = &[
    "Jedis",
    "JedisCluster",
    "JedisPooled",
    "UnifiedJedis",
    "RedisCommands",
    "RedisAsyncCommands",
    "RedisReactiveCommands",
    "RedisClusterCommands",
];

/// MongoDB, Redis, Neo4j and Elasticsearch raw query / script entry points.
fn match_nosql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    if c.m == "parse"
        && (c.obj.ends_with("Document")
            || c.obj.ends_with("BasicDBObject")
            || c.obj.ends_with("BsonDocument"))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.mongo-raw-json",
            NOSQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("Filters") && c.m == "where" {
        return hit(
            "CWE-943",
            "otto.verifier.java.mongo-where-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    if c.m_in(&["put", "append"]) && is_mongo_js_operator(c.args.first()) {
        return hit(
            "CWE-943",
            "otto.verifier.java.mongo-where-injection",
            NOSQL_MSG,
            Index(1),
        );
    }
    // Redisson `redisson.getScript().eval(mode, lua, returnType)` (script is argument 1)
    if c.m == "eval" && (c.obj.ends_with("getScript()") || c.recv_is(&["RScript"])) {
        return hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(1),
        );
    }
    let redis =
        c.recv_is(REDIS_COMMAND_TYPES) || c.low_has(&["jedis", "redis", "lettuce", "commands"]);
    if redis && c.m_in(&["eval", "evalReadonly", "scriptLoad"]) {
        return hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("RedisScript") && c.m == "of" {
        return hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "executableQuery"
        || ((c.recv_has("Neo4j") || c.low.contains("neo4j")) && c.m_in(&["query", "run"]))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.neo4j-cypher-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("QueryBuilders") && c.m == "wrapperQuery" {
        return hit(
            "CWE-943",
            "otto.verifier.java.elasticsearch-raw-query",
            NOSQL_MSG,
            Index(0),
        );
    }
    None
}

/// Extended NoSQL, search, cache, graph and GraphQL sinks: Couchbase N1QL, ArangoDB AQL,
/// Amazon DynamoDB PartiQL, Apache SolrJ, OpenSearch, Infinispan, OrientDB/JanusGraph
/// (Gremlin), and GraphQL Java.
fn match_extended_nosql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    // Couchbase Java SDK (N1QL / SQL++)
    if (c.recv_is(&[
        "Cluster",
        "Scope",
        "AsyncCluster",
        "ReactiveCluster",
        "AsyncScope",
        "ReactiveScope",
    ]) || c.low_has(&["couchbase", "cluster"]))
        && c.m_in(&["query", "analyticsQuery"])
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.couchbase-n1ql-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    if is_exact_class_receiver(c.obj, "N1qlQuery") && c.m_in(&["simple", "parameterized"]) {
        return hit(
            "CWE-943",
            "otto.verifier.java.couchbase-n1ql-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    // ArangoDB Java Driver (AQL)
    if (c.recv_has("Arango") || c.low.contains("arango"))
        && c.m_in(&["query", "explainQuery", "parseQuery"])
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.arangodb-aql-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    // Amazon DynamoDB SDK (PartiQL)
    if c.m_in(&["statement", "withStatement"])
        && (c.obj.contains("ExecuteStatementRequest")
            || c.obj.contains("BatchStatementRequest")
            || c.recv_is(&[
                "ExecuteStatementRequest",
                "BatchStatementRequest",
                "ParameterizedStatement",
            ]))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.dynamodb-partiql-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    // Apache SolrJ `solrQuery.setQuery(...)` / `addFilterQuery(...)`
    if (c.recv_is(&["SolrQuery"]) || c.low.contains("solrquery"))
        && c.m_in(&["setQuery", "addFilterQuery", "setFilterQueries"])
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.solr-query-injection",
            NOSQL_MSG,
            All,
        );
    }
    // OpenSearch Java Client raw JSON / query-string query
    if ((c.recv_has("OpenSearch") || c.low.contains("opensearch")) && c.m == "withJson")
        || (c.m == "query"
            && (c.obj.contains("WrapperQuery")
                || c.obj.contains("QueryStringQuery")
                || c.recv_is(&["WrapperQuery", "QueryStringQuery"])))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.opensearch-query-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    // Infinispan Ickle query `queryFactory.create(ickle)`
    if c.m == "create"
        && (c.recv_is(&["QueryFactory"]) || c.low_has(&["queryfactory", "infinispan"]))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.infinispan-ickle-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    // JanusGraph / Apache TinkerPop Gremlin script submission
    if (c.recv_is(&["GremlinClient", "GremlinExecutor"]) || c.low.contains("gremlin"))
        && c.m_in(&["submit", "submitAsync", "eval"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.gremlin-script-injection",
            CODE_MSG,
            Index(0),
        );
    }
    // OrientDB SQL/script execution
    if c.recv_is(&["ODatabaseSession", "ODatabaseDocument"]) || c.low.contains("orientdb") {
        if c.m_in(&["query", "command"]) {
            return hit(
                "CWE-943",
                "otto.verifier.java.orientdb-query-injection",
                NOSQL_MSG,
                Index(0),
            );
        }
        if c.m == "execute" {
            return hit(
                "CWE-94",
                "otto.verifier.java.orientdb-script-injection",
                CODE_MSG,
                Index(1),
            );
        }
    }
    // GraphQL Java dynamic query string execution
    if (c.recv_is(&["GraphQL"]) || c.low == "graphql" || c.low.ends_with(".graphql"))
        && c.m_in(&["execute", "executeAsync"])
        && !c.is_http_or_executor()
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.graphql-query-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    if is_exact_class_receiver(c.obj, "ExecutionInput") && c.m == "newExecutionInput" {
        return hit(
            "CWE-943",
            "otto.verifier.java.graphql-query-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    None
}
