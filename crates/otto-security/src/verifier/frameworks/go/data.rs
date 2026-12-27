//! Go database, ORM, NoSQL, graph, search, LDAP, and XML/XPath/XXE sinks.
//!
//! Soundness invariants:
//! - Parameterized SQL/ORM APIs check ONLY the SQL template argument (`SinkArgScope::Index(i)`),
//!   never bound values.
//! - Prepared statements (`stmt.Exec`, `stmt.Query`) and structured conditions (`db.Where(&User{})`,
//!   `db.Where(map[string]any{})`) are explicitly exempted.
//! - Safe KV/JSON stores (`badger`, `bbolt`, `gjson`, `sjson`) and `go-redis` `Get`/`Set` are
//!   never misclassified as SQLi or SSRF.

use crate::verifier::eval::{CWE_MASK_LDAPI, CWE_MASK_XXE};
use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

use super::{
    code, hit, is_literal_arg, is_request_chain, looks_like_context, nosqli, root_ident, segments,
    split_callee, sqli, xpath, CTX_ROOTS,
};

/// Dispatches Go data-layer sinks (ORM constructors, LDAP/XML/XPath, NoSQL/graph/search, SQL).
pub(super) fn match_go_data_sink(
    f: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    match_go_orm_pkg_sink(f)
        .or_else(|| match_go_ldap_xml_sink(f, mname, args_txt))
        .or_else(|| match_go_nosql_sink(f, mname, args_txt))
        .or_else(|| match_go_sql_sink(f, mname, args_txt))
}

/// Package-level raw-SQL constructors: SQLBoiler, Jet, Ent, Bun, Squirrel, GORM, go-pg, dbr,
/// bob, goqu, and go-sqlbuilder.
fn match_go_orm_pkg_sink(f: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let msg = match f {
        "queries.Raw" => "Tainted raw SQL reaches SQLBoiler queries.Raw.",
        "qm.Where" | "qm.Or" | "qm.And" | "qm.OrderBy" | "qm.GroupBy" | "qm.Having"
        | "qm.Select" | "qm.SQL" | "qm.InnerJoin" | "qm.LeftOuterJoin" | "qm.From" => {
            "Tainted SQL clause reaches SQLBoiler query mod."
        }
        "postgres.RawStatement"
        | "mysql.RawStatement"
        | "sqlite.RawStatement"
        | "postgres.Raw"
        | "mysql.Raw"
        | "sqlite.Raw"
        | "postgres.RawBool"
        | "postgres.RawInt"
        | "postgres.RawString"
        | "jet.Raw" => "Tainted raw SQL reaches go-jet Raw/RawStatement.",
        "sql.Expr" | "sql.ExprP" | "sql.Raw" => {
            "Tainted SQL fragment reaches Ent dialect/sql expression."
        }
        "bun.Safe" => "Tainted SQL marked safe via bun.Safe.",
        "sq.Expr" | "squirrel.Expr" => "Tainted raw SQL reaches squirrel.Expr.",
        "gorm.Expr" => "Tainted SQL fragment reaches gorm.Expr.",
        "pg.Safe" | "pg.SafeQuery" => "Tainted SQL marked safe via go-pg Safe/SafeQuery.",
        "dbr.Expr" => "Tainted SQL fragment reaches gocraft/dbr Expr.",
        "bob.RawQuery" | "psql.Raw" | "sm.Where" | "sm.OrderBy" | "sm.Having" => {
            "Tainted SQL fragment reaches stephenafamo/bob query mod."
        }
        "goqu.L" | "goqu.Literal" => "Tainted SQL literal reaches goqu.L/Literal.",
        "sqlbuilder.Build" | "sqlbuilder.Buildf" => {
            "Tainted SQL template reaches go-sqlbuilder Build."
        }
        _ => return None,
    };
    Some(sqli(Index(0), msg))
}

/// LDAP (`go-ldap/ldap`), XPath (`xmlquery`, `htmlquery`, `xpath`, `etree`, `xmlpath`),
/// and XXE (`lestrrat-go/libxml2`).
fn match_go_ldap_xml_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Unconditional};
    match f {
        "ldap.NewSearchRequest" => {
            return Some(hit(
                "CWE-90",
                CWE_MASK_LDAPI,
                "otto.verifier.go.ldap-injection",
                "Tainted base DN or filter reaches ldap.NewSearchRequest.",
                All,
            ));
        }
        "xmlquery.Find"
        | "xmlquery.FindOne"
        | "xmlquery.Query"
        | "xmlquery.QueryAll"
        | "xmlquery.FindEach"
        | "xmlquery.FindEachWithBreak"
        | "xpath.Select"
        | "jsonquery.Find"
        | "jsonquery.FindOne"
        | "jsonquery.Query"
        | "jsonquery.QueryAll"
        | "htmlquery.Find"
        | "htmlquery.FindOne"
        | "htmlquery.Query"
        | "htmlquery.QueryAll" => {
            return Some(xpath(Index(1)));
        }
        "xpath.Compile"
        | "xpath.CompileWithNS"
        | "xpath.MustCompile"
        | "goxpath.Parse"
        | "goxpath.MustParse"
        | "goxpath.ParseExec"
        | "xpathparser.Parse"
        | "xpathparser.MustParse"
        | "etree.CompilePath"
        | "etree.MustCompilePath"
        | "xmlpath.Compile"
        | "xmlpath.MustCompile" => {
            return Some(xpath(Index(0)));
        }
        _ => {}
    }
    if matches!(
        mname,
        "FindElement"
            | "FindElements"
            | "SelectElement"
            | "SelectElements"
            | "EvalXPath"
            | "EvalXPathAsBoolean"
            | "SearchWithVariables"
    ) {
        return Some(xpath(Index(0)));
    }
    // lestrrat-go/libxml2 XXE when XMLParseNoEnt flag enables external entity substitution.
    if matches!(mname, "Parse" | "ParseString" | "ParseReader")
        && (f.contains("XMLParseNoEnt") || args_txt.iter().any(|a| a.contains("XMLParseNoEnt")))
    {
        return Some(hit(
            "CWE-611",
            CWE_MASK_XXE,
            "otto.verifier.go.xxe",
            "libxml2 parser enabled external entity resolution (XMLParseNoEnt).",
            Unconditional,
        ));
    }
    None
}

/// NoSQL, graph, and search sinks: `mongo-go-driver`, `go-redis`, `redigo`, `rueidis`, `gocql`,
/// `neo4j-go-driver`, `go-elasticsearch`, `olivere/elastic`, `opensearch-go`, plus safe KV
/// exemptions (`badger`, `bbolt`, `gjson`, `sjson`).
fn match_go_nosql_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    match f {
        "rueidis.NewLuaScript" => {
            return Some(code(
                Index(0),
                "Tainted Lua script reaches rueidis.NewLuaScript.",
            ));
        }
        "neo4j.ExecuteQuery" => {
            return Some(nosqli(
                Index(2),
                "Tainted Cypher query reaches neo4j.ExecuteQuery.",
            ));
        }
        "elastic.NewScript"
        | "elastic.NewScriptInline"
        | "elastic.NewQueryStringQuery"
        | "elastic.NewRawStringQuery" => {
            return Some(nosqli(
                Index(0),
                "Tainted query/script reaches olivere/elastic.",
            ));
        }
        _ => {}
    }
    // mongo-go-driver `$where` / `$function` / `$accumulator` NoSQL query filters (CWE-943, mask 0).
    let mongo_op = matches!(
        mname,
        "Find"
            | "FindOne"
            | "Aggregate"
            | "CountDocuments"
            | "DeleteOne"
            | "DeleteMany"
            | "UpdateOne"
            | "UpdateMany"
            | "FindOneAndUpdate"
            | "FindOneAndDelete"
            | "FindOneAndReplace"
    );
    if mongo_op {
        if let Some(where_at) = args_txt.iter().position(|a| {
            a.contains("\"$where\"")
                || a.contains("\"$function\"")
                || a.contains("\"$accumulator\"")
        }) {
            return Some(nosqli(
                Index(where_at),
                "Tainted JavaScript reaches a MongoDB $where/$function filter.",
            ));
        }
    }
    let (recv, _) = split_callee(f);
    let lower_root = root_ident(recv).to_ascii_lowercase();
    let lower_recv = recv.to_ascii_lowercase();
    // rueidis fluent `rdb.B().Eval().Script(script)`.
    if mname == "Script" && f.contains(".Eval()") {
        return Some(code(
            Index(0),
            "Tainted Lua script reaches rueidis Eval().Script.",
        ));
    }
    // go-redis `rdb.Eval(ctx, script, ...)` / `EvalRO`.
    let redis_like = contains_any(&lower_root, &["rdb", "redis", "client", "cache", "rc"]);
    if matches!(mname, "Eval" | "EvalRO")
        && redis_like
        && args_txt.first().is_some_and(|a| looks_like_context(a))
    {
        return Some(code(Index(1), "Tainted Lua script reaches go-redis Eval."));
    }
    // redigo `conn.Do("EVAL", script, ...)` / `conn.Send("EVAL", script, ...)` or dynamic cmd.
    if matches!(mname, "Do" | "Send") {
        let first = args_txt.first().copied().unwrap_or("").trim();
        let upper = first.to_ascii_uppercase();
        if upper == "\"EVAL\"" || upper == "\"EVAL_RO\"" {
            return Some(code(Index(1), "Tainted Lua script reaches redigo EVAL."));
        }
        if contains_any(&lower_recv, &["redigo", "redis"])
            && !first.is_empty()
            && !is_literal_arg(first)
        {
            return Some(code(
                Index(0),
                "Tainted Redis command name reaches redigo Do/Send.",
            ));
        }
    }
    // gocql `cqlSession.Query(cql, ...)` (CQL injection -> CWE-943).
    if mname == "Query" && contains_any(&lower_recv, &["gocql", "cql", "cass"]) {
        return Some(nosqli(
            Index(0),
            "Tainted CQL query reaches gocql Session.Query.",
        ));
    }
    // neo4j-go-driver `session.Run(ctx, cypher, params)` / `neo4jTx.Run(...)`.
    // Exclude SSH/shell sessions (`sshSession.Run(cmd)` is CWE-78 in `system.rs`, never Cypher).
    if mname == "Run"
        && !args_txt.is_empty()
        && contains_any(&lower_recv, &["neo4j", "cypher", "session"])
        && !contains_any(&lower_recv, &["otto", "vm", "ssh", "sh."])
    {
        let idx = usize::from(args_txt.first().is_some_and(|a| looks_like_context(a)));
        return Some(nosqli(
            Index(idx),
            "Tainted Cypher query reaches neo4j-go-driver Run.",
        ));
    }
    // go-elasticsearch & opensearch-go `es.Search.WithQuery(q)`.
    let is_es_recv = lower_root == "es"
        || lower_recv.ends_with(".es")
        || contains_any(&lower_recv, &["elastic", "opensearch"]);
    if mname == "WithQuery" && (f.contains("Search.") || is_es_recv) {
        return Some(nosqli(
            Index(0),
            "Tainted query reaches Elasticsearch/OpenSearch WithQuery.",
        ));
    }
    None
}

/// Receivers whose `Exec`/`Query` take bound VALUES, not SQL (`stmt.Exec(userId)`).
fn is_prepared_stmt(root: &str) -> bool {
    let l = root.to_ascii_lowercase();
    l == "ps" || l.contains("stmt") || l.contains("prepared")
}

/// Safe embedded KV / JSON receivers that never execute SQL.
fn is_safe_kv_or_json(recv: &str) -> bool {
    let l = recv.to_ascii_lowercase();
    matches!(l.as_str(), "gjson" | "sjson") || contains_any(&l, &["badger", "bbolt", "bucket"])
}

/// Query-builder receivers for GORM / Bun / go-pg / Squirrel / xorm / pop / sqlbuilder
/// (`db.Where`, `s.db.Model(&u).Order`, `engine.Where`, `db.NewSelect().Model(&u).OrderExpr`).
/// Uses segment boundaries for `tx` so `ctx`/`context` never match.
fn is_query_builder(recv: &str) -> bool {
    if recv.contains(".Model(") || recv.contains(".Table(") || recv.contains(".SQL()") {
        return true;
    }
    let chain = recv.to_ascii_lowercase();
    let matched = segments(&chain).any(|seg| {
        matches!(seg, "db" | "tx" | "sq" | "orm" | "sb")
            || seg.ends_with("db")
            || seg.starts_with("db")
            || seg.ends_with("_tx")
            || seg.starts_with("tx_")
            || contains_any(
                seg,
                &[
                    "gorm", "xorm", "squirrel", "engine", "conn", "query", "session", "builder",
                    "pop",
                ],
            )
    });
    matched
}

/// `u.Name.Eq(input)`: a comparison of a generated column (gorm/gen, ent, jet), which binds its
/// values. `helpers.Like(input)` has no column and may return any text.
fn is_typed_condition(arg: &str) -> bool {
    let Some((column, comparison)) = arg.split_once('(').and_then(|(f, _)| f.rsplit_once('.'))
    else {
        return false;
    };
    let compares = matches!(
        comparison,
        "Eq" | "EQ"
            | "Neq"
            | "NEQ"
            | "NotEq"
            | "Gt"
            | "GT"
            | "Gte"
            | "GTE"
            | "Lt"
            | "LT"
            | "Lte"
            | "LTE"
            | "Between"
            | "NotBetween"
            | "In"
            | "NotIn"
            | "Like"
            | "NotLike"
    );
    // The call is the whole argument.
    let mut depth = 0;
    let end = arg.find(|c: char| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        c == ')' && depth == 0
    });
    compares
        && end == Some(arg.len() - 1)
        && column.contains('.')
        && column
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_'))
}

/// `db.Where(…)`, `tx.Or(…)`: adds to a query and returns its builder. The clause itself is checked
/// where it is added.
pub(crate) fn is_query_clause(owner: &str, method: &str) -> bool {
    matches!(
        method,
        "Select"
            | "Where"
            | "Or"
            | "Not"
            | "Order"
            | "OrderBy"
            | "Having"
            | "Group"
            | "GroupBy"
            | "Joins"
            | "Distinct"
            | "Limit"
            | "Offset"
            | "Values"
            | "Set"
            | "SetMap"
            | "Preload"
            | "Session"
            | "WithContext"
    ) && is_query_builder(owner)
}

/// database/sql, pgx, sqlx, GORM, Bun, go-pg, ClickHouse-go, go-sqlite3, go-sql-driver/mysql,
/// lib/pq, xorm, upper/db, dbr, ksql, pop, go-zero sqlx.SqlConn, Squirrel: ONLY the SQL template
/// argument is checked.
fn match_go_sql_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let (recv, _) = split_callee(f);
    if recv.is_empty() || is_safe_kv_or_json(recv) {
        return None;
    }
    let root = root_ident(recv);
    if (recv == root && CTX_ROOTS.contains(&root))
        || is_request_chain(recv)
        || is_prepared_stmt(root)
    {
        return None;
    }
    let first = args_txt.first().copied().unwrap_or("").trim();
    let second = args_txt.get(1).copied().unwrap_or("").trim();
    let ctx_first = looks_like_context(first);
    let msg = "Tainted SQL reaches Go database query execution.";
    let idx = match mname {
        // ksql `db.Query(ctx, &records, sql)` / go-zero `conn.QueryRowCtx(ctx, &v, sql)`.
        "Query" | "QueryOne" | "QueryRow" | "QueryChunks"
            if ctx_first && second.starts_with('&') =>
        {
            2
        }
        // go-pg `db.Query(&model, sql, params)` / `db.Query(pg.Scan(&n), sql)`
        // and go-zero `conn.QueryRow(&v, sql)`.
        "Query" | "QueryOne" | "QueryRow" | "QueryRows" | "QueryRowPartial"
        | "QueryRowsPartial"
            if first.starts_with('&') || first.starts_with("pg.Scan(") =>
        {
            1
        }
        // go-zero `sqlx.SqlConn` context variants: `(ctx, &v, query, args...)`.
        "QueryRowCtx" | "QueryRowsCtx" | "QueryRowPartialCtx" | "QueryRowsPartialCtx" => 2,
        "ExecCtx" => 1,
        // database/sql (go-sqlite3, go-sql-driver/mysql, lib/pq) + pgx / ClickHouse-go / upper/db
        // (`conn.Query(ctx, sql)`) + GORM / go-pg / xorm `db.Exec(sql, vals...)`.
        "Query" | "QueryRow" | "Exec" | "Prepare" | "ExecOne" => usize::from(ctx_first),
        "QueryContext" | "QueryRowContext" | "ExecContext" | "PrepareContext" => 1,
        // ClickHouse-go v2 `conn.Select(ctx, &dest, sql)`, batches and async inserts.
        "Select" if ctx_first => 2,
        "PrepareBatch" | "AsyncInsert" => 1,
        // sqlx.
        "Queryx" | "QueryRowx" | "MustExec" | "NamedQuery" | "NamedExec" | "Preparex"
        | "PrepareNamed" => usize::from(ctx_first),
        "QueryxContext"
        | "QueryRowxContext"
        | "MustExecContext"
        | "NamedQueryContext"
        | "NamedExecContext"
        | "PreparexContext"
        | "PrepareNamedContext" => 1,
        // sqlx `db.Get(&u, sql, args...)` / `db.Select(&us, sql)`; GORM `db.Select("cols")`.
        "Get" if first.starts_with('&') => 1,
        "Select" if first.starts_with('&') => 1,
        "GetContext" | "SelectContext" => 2,
        // gocraft/dbr, gobuffalo/pop, xorm raw SQL entry points.
        "SelectBySql" | "InsertBySql" | "UpdateBySql" | "DeleteBySql" | "RawQuery"
        | "QueryString" | "QueryInterface" => 0,
        "SQL" if is_query_builder(recv) && !args_txt.is_empty() => 0,
        // GORM / Bun / Squirrel / xorm / pop / sqlbuilder string conditions: struct/map args safe.
        "Raw" | "Where" | "Or" | "Not" | "Order" | "OrderBy" | "Having" | "Group" | "Joins"
        | "Select" | "Distinct" | "Pluck" | "Table" | "NewRaw" | "OrderExpr" | "ColumnExpr"
        | "TableExpr" | "WhereOr" | "GroupExpr" | "ModelTableExpr" | "Join" | "JoinOn" | "Set"
            if is_query_builder(recv) =>
        {
            if first.starts_with('&')
                || first.starts_with("map[")
                || first.contains('{')
                || is_typed_condition(first)
            {
                return None;
            }
            0
        }
        _ => return None,
    };
    Some(sqli(Index(idx), msg))
}
