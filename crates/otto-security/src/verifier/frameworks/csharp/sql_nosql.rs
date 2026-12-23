//! SQL, ORM, ADO.NET driver, NoSQL, search, and cache sink matchers for C# / .NET.

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{
    hit, is_ctor_of, is_interpolated_literal, last_segment, lower_contains_any, type_or_recv_is,
    NON_SQL_RECVS,
};

const RULE_SQL: &str = "otto.verifier.csharp.sql-injection";
const RULE_NOSQL: &str = "otto.verifier.csharp.nosql-injection";

const ADO_COMMAND_TYPES: &[&str] = &[
    "SqlCommand",
    "NpgsqlCommand",
    "NpgsqlBatchCommand",
    "MySqlCommand",
    "MySqlBatchCommand",
    "SqliteCommand",
    "SQLiteCommand",
    "OdbcCommand",
    "OleDbCommand",
    "OracleCommand",
    "DB2Command",
    "FbCommand",
    "ClickHouseCommand",
    "DuckDBCommand",
    "SnowflakeDbCommand",
    "SqlDataAdapter",
    "NpgsqlDataAdapter",
    "MySqlDataAdapter",
    "SqliteDataAdapter",
    "SQLiteDataAdapter",
    "OdbcDataAdapter",
    "OleDbDataAdapter",
    "OracleDataAdapter",
    "DB2DataAdapter",
    "FbDataAdapter",
    "DuckDBDataAdapter",
    "SnowflakeDbDataAdapter",
];

/// `SqlConnection`, `NpgsqlConnection`: takes a connection string.
pub(crate) fn is_db_connection_type(ty: &str) -> bool {
    matches!(
        ty,
        "SqlConnection"
            | "NpgsqlConnection"
            | "MySqlConnection"
            | "SqliteConnection"
            | "SQLiteConnection"
            | "OdbcConnection"
            | "OleDbConnection"
            | "OracleConnection"
            | "DB2Connection"
            | "FbConnection"
    )
}

const DAPPER_METHODS: &[&str] = &[
    "Query",
    "QueryAsync",
    "QueryFirst",
    "QueryFirstAsync",
    "QueryFirstOrDefault",
    "QueryFirstOrDefaultAsync",
    "QuerySingle",
    "QuerySingleAsync",
    "QuerySingleOrDefault",
    "QuerySingleOrDefaultAsync",
    "QueryMultiple",
    "QueryMultipleAsync",
    "Execute",
    "ExecuteAsync",
    "ExecuteScalar",
    "ExecuteScalarAsync",
    "ExecuteReader",
    "ExecuteReaderAsync",
];

/// Matches ORM raw-SQL helpers and NoSQL/cache/search query sinks.
pub(super) fn match_cs_orm_nosql(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_cs_orm_extra(func_txt, m, recv, recv_type, args, raw_args)
        .or_else(|| match_cs_nosql(func_txt, m, recv, recv_type, args, raw_args))
}

/// NHibernate, ServiceStack.OrmLite, Linq2DB, Marten, Npgsql/MySql data sources, RepoDb,
/// PetaPoco, NPoco, SqlKata, Insight.Database, SqlSugar, FreeSql, Tortuga.Chain,
/// MightyORM, SubSonic, and LLBLGen Pro.
fn match_cs_orm_extra(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let seg = last_segment(recv);
    let has_args = !args.is_empty() || !raw_args.is_empty();
    let raw0 = raw_args.first().copied().unwrap_or("");
    let is_session =
        lower_contains_any(seg, &["session"]) && !lower_contains_any(seg, NON_SQL_RECVS);
    let db_like = (lower_contains_any(seg, &["conn", "db", "chain", "mighty"]) || is_session)
        && !lower_contains_any(seg, NON_SQL_RECVS);
    match m {
        // NHibernate native SQL / HQL text (`session.Query<T>()` LINQ takes no string).
        "CreateSQLQuery" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches NHibernate CreateSQLQuery.",
                SinkArgScope::Index(0),
            );
        }
        "CreateQuery" if is_session => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted HQL reaches NHibernate ISession.CreateQuery.",
                SinkArgScope::Index(0),
            );
        }
        // ServiceStack.OrmLite & Insight.Database raw SQL helpers.
        "SqlList" | "SqlListAsync" | "SqlColumn" | "SqlColumnAsync" | "SqlScalar"
        | "SqlScalarAsync" | "ExecuteSql" | "ExecuteSqlAsync" | "QuerySql" | "QuerySqlAsync"
        | "SingleSql" | "SingleSqlAsync" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches OrmLite/Insight.Database raw SQL API.",
                SinkArgScope::Index(0),
            );
        }
        // OrmLite `db.Select<T>("Age > " + x)` string overload (typed expressions/lambdas are safe).
        "Select" | "SelectAsync" | "Single" | "SingleAsync"
            if db_like && raw0.contains('"') && !raw0.contains("=>") =>
        {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL fragment reaches OrmLite Select/Single string overload.",
                SinkArgScope::Index(0),
            );
        }
        // Linq2DB `db.SetCommand(sql)` and `Sql.Expr<T>(rawSql)`.
        "SetCommand" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches Linq2DB SetCommand.",
                SinkArgScope::Index(0),
            );
        }
        "Expr" if seg == "Sql" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL fragment reaches Linq2DB Sql.Expr.",
                SinkArgScope::Index(0),
            );
        }
        // Npgsql / MySqlConnector `dataSource.CreateCommand(sql)`.
        "CreateCommand" if has_args && lower_contains_any(seg, &["source"]) => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches DbDataSource.CreateCommand.",
                SinkArgScope::Index(0),
            );
        }
        // Marten `session.Query<T>("where data ->> 'x' = ...")` raw SQL (no-arg LINQ is safe).
        "Query" | "QueryAsync" if is_session && has_args && !raw0.contains("=>") => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches Marten session raw Query.",
                SinkArgScope::Index(0),
            );
        }
        // RepoDb raw SQL execution (`ExecuteQuery`, `ExecuteQueryMultiple`, `ExecuteNonQuery`).
        "ExecuteQuery"
        | "ExecuteQueryAsync"
        | "ExecuteQueryMultiple"
        | "ExecuteQueryMultipleAsync"
            if db_like =>
        {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches RepoDb ExecuteQuery.",
                SinkArgScope::Index(0),
            );
        }
        "ExecuteNonQuery" | "ExecuteNonQueryAsync" if db_like && has_args => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches RepoDb/connection ExecuteNonQuery.",
                SinkArgScope::Index(0),
            );
        }
        // PetaPoco / NPoco raw SQL `Fetch` / `Sql.Builder.Append`.
        "Fetch" | "FetchAsync" if db_like && has_args && !raw0.contains("=>") => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches PetaPoco/NPoco Fetch.",
                SinkArgScope::Index(0),
            );
        }
        "Append"
            if recv.contains("Sql.Builder")
                || type_or_recv_is(recv_type, recv, &["PetaPoco.Sql", "NPoco.Sql"]) =>
        {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL fragment appended to PetaPoco/NPoco Sql.Builder.",
                SinkArgScope::Index(0),
            );
        }
        // SqlKata raw clause builders (`Where("col", val)` is parameterized and safe).
        "WhereRaw" | "OrWhereRaw" | "SelectRaw" | "OrderByRaw" | "HavingRaw" | "GroupByRaw"
        | "FromRaw" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL fragment reaches SqlKata raw clause method.",
                SinkArgScope::Index(0),
            );
        }
        // SqlSugar & FreeSql `Ado.*` and `SqlQueryable`.
        "SqlQueryable" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches SqlSugar SqlQueryable.",
                SinkArgScope::Index(0),
            );
        }
        "SqlQuery"
        | "SqlQueryAsync"
        | "GetDataTable"
        | "GetDataTableAsync"
        | "ExecuteCommand"
        | "ExecuteCommandAsync"
        | "Query"
        | "QueryAsync"
        | "ExecuteNonQuery"
        | "ExecuteNonQueryAsync"
        | "ExecuteScalar"
        | "ExecuteScalarAsync"
        | "ExecuteDataTable"
        | "ExecuteDataTableAsync"
            if seg == "Ado" =>
        {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches SqlSugar/FreeSql Ado execution API.",
                SinkArgScope::Index(0),
            );
        }
        // Tortuga.Chain `dataSource.Sql(sql)`.
        "Sql" if has_args && lower_contains_any(seg, &["source", "chain", "db", "conn"]) => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches Tortuga.Chain Sql.",
                SinkArgScope::Index(0),
            );
        }
        // MightyORM `QueryFromSql` / `ExecuteFromSql`.
        "QueryFromSql" | "QueryFromSqlAsync" | "ExecuteFromSql" | "ExecuteFromSqlAsync" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches MightyORM raw SQL API.",
                SinkArgScope::Index(0),
            );
        }
        // SubSonic `InlineQuery.Execute(sql)`.
        "Execute" if lower_contains_any(seg, &["inlinequery"]) => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches SubSonic InlineQuery.Execute.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }
    // SubSonic `new CodingHorror(sql)`, LLBLGen Pro raw query constructors, and PetaPoco/NPoco `Sql`.
    if is_ctor_of(
        func_txt,
        m,
        &[
            "CodingHorror",
            "PlainSQLRetrievalQuery",
            "RetrievalQuery",
            "ActionQuery",
        ],
    ) || (is_ctor_of(func_txt, m, &["Sql"])
        && (func_txt.contains("PetaPoco") || func_txt.contains("NPoco")))
    {
        return hit(
            "CWE-89",
            RULE_SQL,
            "Tainted SQL reaches ORM raw SQL constructor.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// MongoDB.Driver, StackExchange.Redis, ServiceStack.Redis, CSRedis, CouchbaseNetClient,
/// CassandraCSharpDriver, Neo4j.Driver, NEST / Elastic.Clients.Elasticsearch, RavenDB,
/// Azure.Cosmos, LiteDB, and Amazon.DynamoDBv2.
fn match_cs_nosql(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let seg = last_segment(recv);
    let has_args = !args.is_empty() || !raw_args.is_empty();
    let raw0 = raw_args.first().copied().unwrap_or("");
    let is_redis = lower_contains_any(seg, &["redis"]);
    match m {
        "ScriptEvaluate"
        | "ScriptEvaluateAsync"
        | "ExecLua"
        | "ExecLuaAsString"
        | "ExecLuaAsInt"
        | "ExecLuaAsList"
        | "ExecLuaSha" => {
            return hit(
                "CWE-94",
                "otto.verifier.csharp.redis-lua-injection",
                "Tainted Lua script text reaches Redis Lua evaluation (keys/values are safe).",
                SinkArgScope::Index(0),
            );
        }
        "Eval" | "EvalAsync" if is_redis || seg == "RedisHelper" => {
            return hit(
                "CWE-94",
                "otto.verifier.csharp.redis-lua-injection",
                "Tainted Lua script text reaches CSRedis Eval.",
                SinkArgScope::Index(0),
            );
        }
        "Execute" | "ExecuteAsync" | "Custom" if is_redis => {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted command name reaches StackExchange/ServiceStack Redis Execute.",
                SinkArgScope::Index(0),
            );
        }
        "Parse" if seg == "BsonDocument" => {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted JSON parsed into a MongoDB filter document.",
                SinkArgScope::Index(0),
            );
        }
        "Find"
        | "FindAsync"
        | "FindSync"
        | "CountDocuments"
        | "CountDocumentsAsync"
        | "DeleteOne"
        | "DeleteMany"
        | "DeleteOneAsync"
        | "DeleteManyAsync"
            if lower_contains_any(seg, &["collection", "coll"])
                && raw0.contains('"')
                && !raw0.contains("=>")
                && !raw0.contains("Builders") =>
        {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted JSON string filter reaches MongoDB.Driver collection query.",
                SinkArgScope::Index(0),
            );
        }
        // CouchbaseNetClient N1QL `cluster.QueryAsync(n1ql)` / `scope.QueryAsync(n1ql)`.
        "QueryAsync"
            if has_args
                && (type_or_recv_is(
                    recv_type,
                    recv,
                    &["ICluster", "IScope", "CouchbaseCluster"],
                ) || lower_contains_any(seg, &["couchbase", "cluster", "scope"])) =>
        {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted N1QL query reaches CouchbaseNetClient QueryAsync.",
                SinkArgScope::Index(0),
            );
        }
        // CassandraCSharpDriver `cassandraSession.Execute(cql)` / LiteDB `liteDb.Execute(sql)`.
        "Execute" | "ExecuteAsync"
            if has_args
                && (lower_contains_any(seg, &["cassandra", "cql", "litedb"])
                    || type_or_recv_is(recv_type, recv, &["LiteDatabase"])) =>
        {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted query reaches Cassandra CQL / LiteDB Execute.",
                SinkArgScope::Index(0),
            );
        }
        // Neo4j.Driver Cypher `session.RunAsync(cypher)` / `driver.ExecutableQuery(cypher)`.
        "ExecutableQuery" if has_args => {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted Cypher query reaches Neo4j.Driver ExecutableQuery.",
                SinkArgScope::Index(0),
            );
        }
        "RunAsync" | "Run"
            if has_args
                && (type_or_recv_is(
                    recv_type,
                    recv,
                    &["IAsyncSession", "IAsyncTransaction", "IQueryRunner"],
                ) || lower_contains_any(seg, &["neo4j", "cypher"])
                    || {
                        let l = seg.trim_start_matches('_').to_ascii_lowercase();
                        matches!(l.as_str(), "tx" | "txn")
                            || l.ends_with("_tx")
                            || l.starts_with("tx_")
                    }) =>
        {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted Cypher query reaches Neo4j.Driver RunAsync.",
                SinkArgScope::Index(0),
            );
        }
        // RavenDB `session.Advanced.RawQuery(rql)` / `AsyncRawQuery(rql)`.
        "RawQuery" | "AsyncRawQuery" => {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted RQL reaches RavenDB RawQuery.",
                SinkArgScope::Index(0),
            );
        }
        // NEST low-level search / Elastic.Clients.Elasticsearch transport & painless Script.Inline.
        "Search" if lower_contains_any(recv, &["lowlevel"]) => {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted query body reaches NEST LowLevel.Search.",
                SinkArgScope::All,
            );
        }
        "RequestAsync" if lower_contains_any(recv, &["transport", "elastic"]) => {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted query body reaches Elasticsearch Transport.RequestAsync.",
                SinkArgScope::All,
            );
        }
        "Inline" if seg == "Script" || recv.contains("Script") => {
            return hit(
                "CWE-94",
                "otto.verifier.csharp.code-injection",
                "Tainted Painless script reaches Elasticsearch Script.Inline.",
                SinkArgScope::Index(0),
            );
        }
        // Azure.Cosmos `container.GetItemQueryIterator(queryText)`.
        "GetItemQueryIterator" | "GetItemQueryStreamIterator"
            if has_args && !raw0.contains("QueryDefinition") =>
        {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted Cosmos SQL reaches Azure.Cosmos GetItemQueryIterator.",
                SinkArgScope::Index(0),
            );
        }
        // Amazon.DynamoDBv2 PartiQL `ExecuteStatementAsync`.
        "ExecuteStatement" | "ExecuteStatementAsync" => {
            return hit(
                "CWE-943",
                RULE_NOSQL,
                "Tainted PartiQL statement reaches DynamoDB ExecuteStatement.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }
    if is_ctor_of(func_txt, m, &["BsonDocument"])
        && (raw0.contains("$where") || raw0.contains("$function") || raw0.contains("$accumulator"))
    {
        return hit(
            "CWE-943",
            "otto.verifier.csharp.mongodb-where-injection",
            "Tainted JavaScript reaches a MongoDB $where/$function filter.",
            SinkArgScope::Index(1),
        );
    }
    if is_ctor_of(
        func_txt,
        m,
        &[
            "JsonCommand",
            "BsonDocumentCommand",
            "SimpleStatement",
            "QueryDefinition",
            "RawQuery",
            "QueryStringQuery",
            "ExecuteStatementRequest",
        ],
    ) {
        return hit(
            "CWE-943",
            RULE_NOSQL,
            "Tainted query reaches a NoSQL/search command or statement constructor.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// EF Core / EF6, Dapper and ADO.NET drivers (SQL template argument only, never bound parameters).
pub(super) fn match_cs_sql(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let seg = last_segment(recv);
    match m {
        // Parameterized FormattableString APIs: never sinks.
        "FromSqlInterpolated"
        | "ExecuteSqlInterpolated"
        | "ExecuteSqlInterpolatedAsync"
        | "FromSql" => return None,
        "FromSqlRaw" | "ExecuteSqlRaw" | "ExecuteSqlRawAsync" | "SqlQueryRaw" => {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches Entity Framework raw SQL API (FromSqlRaw/ExecuteSqlRaw).",
                SinkArgScope::Index(0),
            );
        }
        // EF Core 2 / EF6 overloads: an interpolated literal binds as FormattableString.
        "ExecuteSqlCommand" | "ExecuteSqlCommandAsync" | "SqlQuery"
            if (m != "SqlQuery" || recv.contains("Database"))
                && !is_interpolated_literal(raw_args.first()) =>
        {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches Entity Framework ExecuteSqlCommand/SqlQuery.",
                SinkArgScope::Index(0),
            );
        }
        // MySql.Data static `MySqlHelper.Execute*(conn, sql, ...)`.
        "ExecuteReader" | "ExecuteDataset" | "ExecuteNonQuery" | "ExecuteScalar"
            if seg == "MySqlHelper" =>
        {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL reaches MySql.Data MySqlHelper.",
                SinkArgScope::Index(1),
            );
        }
        _ => {}
    }
    if is_ctor_of(func_txt, m, ADO_COMMAND_TYPES) {
        return hit(
            "CWE-89",
            RULE_SQL,
            "Tainted SQL reaches an ADO.NET command/data-adapter constructor.",
            SinkArgScope::Index(0),
        );
    }
    if DAPPER_METHODS.contains(&m) {
        if recv == "SqlMapper" {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL template reaches Dapper SqlMapper.",
                SinkArgScope::Index(1),
            );
        }
        let is_conn = (recv_type
            .is_some_and(|t| t.contains("Connection") || t.contains("Transaction"))
            || lower_contains_any(seg, &["conn", "cnn", "transaction"])
            || matches!(seg, "db" | "_db" | "Db" | "database" | "_database"))
            && !lower_contains_any(seg, NON_SQL_RECVS);
        if is_conn {
            return hit(
                "CWE-89",
                RULE_SQL,
                "Tainted SQL template reaches Dapper query/execute (bound parameters are safe).",
                SinkArgScope::Index(0),
            );
        }
    }
    if matches!(
        m,
        "ExecuteReader"
            | "ExecuteReaderAsync"
            | "ExecuteNonQuery"
            | "ExecuteNonQueryAsync"
            | "ExecuteScalar"
            | "ExecuteScalarAsync"
            | "Fill"
    ) {
        let is_cmd = recv_type
            .is_some_and(|t| t.ends_with("Command") || t.ends_with("DataAdapter"))
            || lower_contains_any(seg, &["cmd", "command", "adapter"]);
        if is_cmd {
            return hit(
                "CWE-89",
                RULE_SQL,
                "ADO.NET command built from tainted SQL is executed.",
                SinkArgScope::Receiver,
            );
        }
    }
    None
}
