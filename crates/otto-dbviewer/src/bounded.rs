//! The queries of an agent nobody watches (a flow's fact collector), which may
//! reach production: an allow-list over the parsed statement. What does not
//! parse, or is not on the list, is refused. A WHERE cannot be proven to use an
//! index here, so such a query also ends after [`TIMEOUT_MS`].

use std::ops::ControlFlow;

use sqlparser::ast::{
    BinaryOperator, Expr, GroupByExpr, InTarget, LimitClause, ObjectName, Query, Select,
    SelectItem, SetExpr, Statement, TableFactor, Value, Visit, Visitor,
};
use sqlparser::dialect::{ClickHouseDialect, Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use crate::types::Engine;

/// The server stops a bounded query after this.
pub const TIMEOUT_MS: u64 = 5_000;
/// The most rows (documents, entries) one may ask for, and skip.
pub(crate) const ROWS: u64 = 100;
pub(crate) const SKIP: u64 = 1_000;

/// Why `statement` is not one of the bounded reads of `engine`.
pub fn refuses(engine: Engine, statement: &str) -> Option<String> {
    let (why, allowed) = match engine {
        Engine::Mysql | Engine::Postgres | Engine::Clickhouse => (
            sql(engine, statement).err()?,
            "one statement: SHOW, DESCRIBE, EXPLAIN, a read of the server's own schema views, or \
             a SELECT whose every WHERE compares a column with a value and whose LIMIT is 100 or \
             less, without DISTINCT, GROUP BY, UNION or aggregates",
        ),
        Engine::Mongodb => (
            crate::drivers::mongodb::unbounded(statement)?,
            "one find() with a filter on a field and a limit of 100 or less, getIndexes(), or \
             count() without a filter, which is an estimate",
        ),
        Engine::Redis => (
            crate::drivers::redis::unbounded(statement)?,
            "one command that reads one key and at most 100 entries of it, such as GET, HGET, \
             TTL, LLEN or LRANGE k 0 99",
        ),
    };
    Some(format!(
        "a fact collector may not run this query: {why}. Allowed is {allowed}. It is stopped \
         after {} seconds, so filter on an indexed column: Otto does not check that. If the \
         answer needs more, list it under not_found",
        TIMEOUT_MS / 1000
    ))
}

type Checked = Result<(), &'static str>;

fn sql(engine: Engine, statement: &str) -> Checked {
    let dialect: &dyn Dialect = match engine {
        Engine::Mysql => &MySqlDialect {},
        Engine::Clickhouse => &ClickHouseDialect {},
        _ => &PostgreSqlDialect {},
    };
    let parsed = Parser::parse_sql(dialect, statement).map_err(|_| "Otto cannot parse it")?;
    let [one] = parsed.as_slice() else {
        return Err("it is not exactly one statement");
    };
    match one {
        Statement::Query(q) => query(engine, q),
        Statement::ExplainTable { .. }
        | Statement::ShowTables { .. }
        | Statement::ShowColumns { .. }
        | Statement::ShowCreate { .. }
        | Statement::ShowDatabases { .. }
        | Statement::ShowSchemas { .. }
        | Statement::ShowViews { .. }
        | Statement::ShowVariables { .. }
        | Statement::ShowStatus { .. }
        | Statement::ShowCollation { .. } => Ok(()),
        // Any other SHOW; a process list quotes other people's queries.
        Statement::ShowVariable { variable } => {
            let process = |i: &sqlparser::ast::Ident| i.value.to_lowercase().contains("process");
            match variable.iter().any(process) {
                true => Err("it shows other people's queries"),
                false => Ok(()),
            }
        }
        Statement::Explain {
            analyze,
            options,
            statement,
            ..
        } => {
            let named = |o: &sqlparser::ast::UtilityOption| {
                o.name.value.to_lowercase().starts_with("analy")
            };
            if *analyze || options.as_ref().is_some_and(|o| o.iter().any(named)) {
                return Err("EXPLAIN ANALYZE runs the statement; use EXPLAIN");
            }
            match statement.as_ref() {
                // ClickHouse runs scalar subqueries to explain a query.
                Statement::Query(q) if engine == Engine::Clickhouse => query(engine, q),
                Statement::Query(_) => Ok(()),
                _ => Err("it explains something other than a SELECT"),
            }
        }
        _ => Err("it is not a SELECT, SHOW, DESCRIBE or EXPLAIN"),
    }
}

fn query(engine: Engine, query: &Query) -> Checked {
    let mut sources = Sources {
        engine,
        data: false,
    };
    if let ControlFlow::Break(why) = query.visit(&mut sources) {
        return Err(why);
    }
    if !sources.data {
        return Ok(());
    }
    // First what a WHERE and a LIMIT would not help.
    if let ControlFlow::Break(why) = query.visit(&mut Calls) {
        return Err(why);
    }
    if let ControlFlow::Break(why) = query.visit(&mut Reads { engine }) {
        return Err(why);
    }
    let (limit, offset) = match &query.limit_clause {
        Some(LimitClause::LimitOffset {
            limit: Some(limit),
            offset,
            limit_by,
        }) if limit_by.is_empty() => (limit, offset.as_ref().map(|o| &o.value)),
        Some(LimitClause::OffsetCommaLimit { offset, limit }) => (limit, Some(offset)),
        _ => return Err("the outermost SELECT needs a LIMIT of 100 or less"),
    };
    if number(limit).is_none_or(|n| n > ROWS) {
        return Err("the outermost SELECT needs a LIMIT of 100 or less");
    }
    if offset.is_some_and(|o| number(o).is_none_or(|n| n > SKIP)) {
        return Err("its OFFSET is above 1000");
    }
    Ok(())
}

fn number(expr: &Expr) -> Option<u64> {
    match expr {
        Expr::Value(v) => match &v.value {
            Value::Number(n, _) => n.to_string().parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

/// Is `name` a view of the server's own schema or settings? Those that quote
/// other people's queries, or hold sampled column values, are not here.
fn describes_schema(engine: Engine, name: &ObjectName) -> bool {
    let parts: Option<Vec<String>> = (name.0.iter())
        .map(|p| p.as_ident().map(|i| i.value.to_lowercase()))
        .collect();
    let parts = parts.unwrap_or_default();
    let (schema, table) = match parts.as_slice() {
        [schema, table] => (schema.as_str(), table.as_str()),
        [table] if engine == Engine::Postgres && table.starts_with("pg_") => {
            ("pg_catalog", table.as_str())
        }
        _ => return false,
    };
    match (engine, schema) {
        (_, "information_schema") => [
            "check_constraints",
            "columns",
            "events",
            "key_column_usage",
            "parameters",
            "partitions",
            "referential_constraints",
            "routines",
            "schemata",
            "statistics",
            "table_constraints",
            "tables",
            "triggers",
            "views",
        ]
        .contains(&table),
        (Engine::Mysql, "performance_schema") => {
            table.starts_with("table_io_waits_summary_by_")
                || table.starts_with("global_")
                || table == "variables_info"
        }
        (Engine::Postgres, "pg_catalog") => {
            table.starts_with("pg_stat_user_")
                || table.starts_with("pg_stat_all_")
                || [
                    "pg_attribute",
                    "pg_class",
                    "pg_constraint",
                    "pg_database",
                    "pg_description",
                    "pg_index",
                    "pg_indexes",
                    "pg_inherits",
                    "pg_namespace",
                    "pg_partitioned_table",
                    "pg_sequences",
                    "pg_settings",
                    "pg_tables",
                    "pg_type",
                    "pg_views",
                ]
                .contains(&table)
        }
        (Engine::Clickhouse, "system") => [
            "clusters",
            "columns",
            "data_skipping_indices",
            "databases",
            "dictionaries",
            "functions",
            "merge_tree_settings",
            "one",
            "parts",
            "parts_columns",
            "projections",
            "replicas",
            "settings",
            "table_engines",
            "tables",
        ]
        .contains(&table),
        _ => false,
    }
}

/// What a statement reads: `data` is set by anything but a schema view. What no
/// bounded read may have, whatever it reads, ends the walk.
struct Sources {
    engine: Engine,
    data: bool,
}

impl Visitor for Sources {
    type Break = &'static str;

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        if !query.locks.is_empty() {
            return ControlFlow::Break("it would lock rows");
        }
        if query.settings.is_some() {
            return ControlFlow::Break("it changes settings");
        }
        if query.for_clause.is_some() || !query.pipe_operators.is_empty() || query.fetch.is_some() {
            return ControlFlow::Break("Otto cannot check its form; use a plain SELECT");
        }
        self.body(&query.body)
    }

    fn pre_visit_table_factor(&mut self, table: &TableFactor) -> ControlFlow<Self::Break> {
        match table {
            // A CTE's name counts as data: it can hide a table of that name.
            TableFactor::Table {
                name, args: None, ..
            } => self.data |= !describes_schema(self.engine, name),
            TableFactor::Derived { .. } | TableFactor::NestedJoin { .. } => {}
            _ => return ControlFlow::Break("it reads from a function"),
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        match expr {
            Expr::In {
                target: InTarget::Table { .. } | InTarget::Unnest(_),
                ..
            } => ControlFlow::Break("its IN reads a whole table"),
            _ => ControlFlow::Continue(()),
        }
    }
}

impl Sources {
    fn body(&self, body: &SetExpr) -> ControlFlow<&'static str> {
        match body {
            SetExpr::Select(s) if s.into.is_some() => ControlFlow::Break("it writes its result"),
            SetExpr::Select(s) if !s.optimizer_hints.is_empty() => {
                ControlFlow::Break("it has an optimizer hint, which can lift the time limit")
            }
            SetExpr::Select(_) | SetExpr::Query(_) | SetExpr::Values(_) => {
                ControlFlow::Continue(())
            }
            SetExpr::SetOperation { left, right, .. } => {
                self.body(left)?;
                self.body(right)
            }
            _ => ControlFlow::Break("it is not a plain SELECT"),
        }
    }
}

/// The functions a statement that reads data may call.
struct Calls;

impl Visitor for Calls {
    type Break = &'static str;

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        let Expr::Function(f) = expr else {
            return ControlFlow::Continue(());
        };
        let name = f.name.to_string().to_lowercase();
        if f.over.is_some() || !SCALARS.contains(&name.as_str()) {
            return ControlFlow::Break(
                "it calls a function that may read the whole table (COUNT, SUM and other \
                 aggregates) or that Otto does not know; use the estimated row count",
            );
        }
        ControlFlow::Continue(())
    }
}

/// The rules of a statement that reads data, for every SELECT in it.
struct Reads {
    engine: Engine,
}

impl Visitor for Reads {
    type Break = &'static str;

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        match query.body.as_ref() {
            SetExpr::Select(s) => match self.select(s) {
                Ok(()) => ControlFlow::Continue(()),
                Err(why) => ControlFlow::Break(why),
            },
            SetExpr::Query(_) | SetExpr::Values(_) => ControlFlow::Continue(()),
            _ => ControlFlow::Break("it has a UNION; ask in separate queries"),
        }
    }
}

impl Reads {
    fn select(&self, s: &Select) -> Checked {
        let grouped = match &s.group_by {
            GroupByExpr::Expressions(by, with) => !by.is_empty() || !with.is_empty(),
            GroupByExpr::All(_) => true,
        };
        if grouped || s.having.is_some() || s.distinct.is_some() {
            return Err("DISTINCT, GROUP BY and HAVING read every matching row");
        }
        let odd = s.top.is_some()
            || s.qualify.is_some()
            || !s.lateral_views.is_empty()
            || !s.connect_by.is_empty()
            || !s.cluster_by.is_empty()
            || !s.distribute_by.is_empty()
            || !s.sort_by.is_empty()
            || !s.named_window.is_empty();
        if odd {
            return Err("Otto cannot check its form; use a plain SELECT");
        }
        let table = |t: &TableFactor| !matches!(t, TableFactor::Derived { .. });
        let reads = (s.from.iter())
            .any(|t| table(&t.relation) || t.joins.iter().any(|j| table(&j.relation)));
        // ClickHouse knows the SELECT list's aliases in WHERE.
        let aliases: Vec<&str> = match self.engine {
            Engine::Clickhouse => (s.projection.iter())
                .filter_map(|item| match item {
                    SelectItem::ExprWithAlias { alias, .. } => Some(alias.value.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let narrow = |e: &Expr| narrows(e, &aliases);
        if reads && !s.selection.as_ref().is_some_and(narrow) {
            return Err("a SELECT in it has no WHERE that compares a column with a value");
        }
        Ok(())
    }
}

/// Does `expr` compare a column with a value, in every branch of an OR?
fn narrows(expr: &Expr, aliases: &[&str]) -> bool {
    use BinaryOperator as Op;
    let column = |e: &Expr| has_column(e, aliases);
    match expr {
        Expr::Nested(e) => narrows(e, aliases),
        Expr::BinaryOp { left, op, right } => match op {
            Op::And => narrows(left, aliases) || narrows(right, aliases),
            Op::Or => narrows(left, aliases) && narrows(right, aliases),
            Op::Eq | Op::Lt | Op::Gt | Op::LtEq | Op::GtEq | Op::Spaceship => {
                column(left) != column(right)
            }
            _ => false,
        },
        Expr::In {
            expr,
            target,
            negated: false,
            ..
        } => {
            let values = match target {
                InTarget::List(list) => !list.iter().any(column),
                InTarget::Subquery(_) => true,
                _ => false,
            };
            column(expr) && values
        }
        Expr::Between {
            expr,
            negated: false,
            low,
            high,
        } => column(expr) && !column(low) && !column(high),
        Expr::Like {
            expr,
            negated: false,
            pattern,
            ..
        } => {
            let text = match pattern.as_ref() {
                Expr::Value(v) => v.value.clone().into_string().unwrap_or_default(),
                _ => String::new(),
            };
            column(expr) && !text.is_empty() && !text.starts_with(['%', '_'])
        }
        Expr::IsNull(e) => column(e),
        _ => false,
    }
}

/// Names `expr` a column of this SELECT, outside a subquery?
fn has_column(expr: &Expr, aliases: &[&str]) -> bool {
    struct Columns<'a> {
        aliases: &'a [&'a str],
        depth: usize,
    }
    impl Visitor for Columns<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            let named = match expr {
                // `@@version` is a server variable.
                Expr::Identifier(i) => {
                    !i.value.starts_with('@') && !self.aliases.contains(&i.value.as_str())
                }
                Expr::CompoundIdentifier(parts) => {
                    !parts.first().is_some_and(|i| i.value.starts_with('@'))
                }
                _ => false,
            };
            match named && self.depth == 0 {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        }
    }
    expr.visit(&mut Columns { aliases, depth: 0 }).is_break()
}

/// Functions of one row's values.
const SCALARS: &[&str] = &[
    "abs",
    "ceil",
    "char_length",
    "coalesce",
    "concat",
    "convert_tz",
    "curdate",
    "current_date",
    "current_timestamp",
    "date",
    "date_add",
    "date_format",
    "date_sub",
    "date_trunc",
    "datediff",
    "floor",
    "formatdatetime",
    "from_unixtime",
    "hex",
    "if",
    "ifnull",
    "json_extract",
    "json_unquote",
    "json_value",
    "jsonextractstring",
    "left",
    "length",
    "lower",
    "md5",
    "now",
    "nullif",
    "octet_length",
    "replace",
    "right",
    "round",
    "substr",
    "substring",
    "timestampdiff",
    "to_char",
    "to_timestamp",
    "today",
    "todate",
    "todatetime",
    "tostring",
    "trim",
    "unix_timestamp",
    "upper",
    "utc_timestamp",
    "year",
];

#[cfg(test)]
#[path = "bounded_tests.rs"]
mod tests;
