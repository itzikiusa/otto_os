//! What an agent nobody watches (a flow's fact collector) may not read, though
//! the statement only reads: other people's queries and password hashes. How
//! much a query reads is its own decision; nothing here ends a slow one.

use std::ops::ControlFlow;

use sqlparser::ast::{
    Expr, InTarget, ObjectName, Query, SetExpr, Statement, TableFactor, Visit, Visitor,
};
use sqlparser::dialect::{ClickHouseDialect, Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use crate::types::Engine;

/// Why a fact collector may not run `statement`; `scope` is the database (the
/// schema on PostgreSQL) of a table named without one.
pub fn refuses(engine: Engine, scope: Option<&str>, statement: &str) -> Option<String> {
    let why = match engine {
        Engine::Mysql | Engine::Postgres | Engine::Clickhouse => {
            sql(engine, scope, statement).err()?
        }
        Engine::Mongodb => crate::drivers::mongodb::withheld(statement)?,
        Engine::Redis => crate::drivers::redis::withheld(statement)?,
    };
    Some(format!(
        "a fact collector may not run this query: {why}. Allowed is one statement that reads. If \
         the answer needs more, list it under not_found"
    ))
}

type Checked = Result<(), &'static str>;

const OTHERS: &str = "that system table can hold other people's queries or password hashes";

fn sql(engine: Engine, scope: Option<&str>, statement: &str) -> Checked {
    let dialect: &dyn Dialect = match engine {
        Engine::Mysql => &MySqlDialect {},
        Engine::Clickhouse => &ClickHouseDialect {},
        _ => &PostgreSqlDialect {},
    };
    // MySQL runs what such a comment holds.
    if statement.contains("/*!") || statement.contains("/*M!") {
        return Err("it has code in a comment");
    }
    let parsed = Parser::parse_sql(dialect, statement).map_err(|_| "Otto cannot parse it")?;
    let [one] = parsed.as_slice() else {
        return Err("it is not exactly one statement");
    };
    match one {
        Statement::Query(q) => query(engine, scope, q),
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
        // Any other SHOW; on PostgreSQL that is a setting.
        Statement::ShowVariable { variable } => {
            let words: Vec<String> = variable.iter().map(|i| i.value.to_lowercase()).collect();
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            match words.as_slice() {
                _ if engine == Engine::Postgres => Ok(()),
                ["index" | "indexes" | "keys" | "engines", ..] | ["table", "status", ..] => Ok(()),
                _ => Err("that SHOW can tell about other people's work"),
            }
        }
        Statement::Explain { statement, .. } => match statement.as_ref() {
            Statement::Query(q) => query(engine, scope, q),
            _ => Err("it explains something other than a SELECT"),
        },
        _ => Err("it is not a SELECT, SHOW, DESCRIBE or EXPLAIN"),
    }
}

fn query(engine: Engine, scope: Option<&str>, query: &Query) -> Checked {
    match query.visit(&mut Reads { engine, scope }) {
        ControlFlow::Break(why) => Err(why),
        ControlFlow::Continue(()) => Ok(()),
    }
}

/// Is `table` one of the server's own (its schema, or `scope` without one), and
/// not known to be harmless? Such tables quote other people's queries, or hold
/// password hashes and samples of column values.
fn withheld(engine: Engine, scope: Option<&str>, name: &ObjectName) -> bool {
    let parts: Option<Vec<String>> = (name.0.iter())
        .map(|p| p.as_ident().map(|i| i.value.to_lowercase()))
        .collect();
    let parts = parts.unwrap_or_default();
    let scope = scope.unwrap_or_default().to_lowercase();
    let (schema, table) = match parts.as_slice() {
        [.., schema, table] => (schema.as_str(), table.as_str()),
        [table] => (scope.as_str(), table.as_str()),
        [] => return true,
    };
    let own = match engine {
        Engine::Mysql => &["information_schema", "mysql", "performance_schema", "sys"][..],
        Engine::Clickhouse => &["information_schema", "system"],
        // An extension can put its views, such as the statistics of all
        // statements, into any schema.
        _ if table.starts_with("pg_") => &[schema],
        _ => &["information_schema", "pg_catalog"],
    };
    own.contains(&schema) && !harmless(engine, schema, table)
}

fn harmless(engine: Engine, schema: &str, table: &str) -> bool {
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
        (Engine::Postgres, _) => {
            table.starts_with("pg_stat_user_")
                || table.starts_with("pg_stat_all_")
                || table.starts_with("pg_statio_")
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
                    "pg_stat_database",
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
            "disks",
            "functions",
            "merge_tree_settings",
            "metrics",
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

/// Every part of a statement: what no read of a collector may have ends the walk.
struct Reads<'a> {
    engine: Engine,
    scope: Option<&'a str>,
}

impl Visitor for Reads<'_> {
    type Break = &'static str;

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        if !query.locks.is_empty() {
            return ControlFlow::Break("it would lock rows");
        }
        if query.settings.is_some() {
            return ControlFlow::Break("it changes settings");
        }
        body(&query.body)
    }

    /// Also the table of an IN, a TABLE statement and a join.
    fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<Self::Break> {
        match withheld(self.engine, self.scope, name) {
            true => ControlFlow::Break(OTHERS),
            false => ControlFlow::Continue(()),
        }
    }

    fn pre_visit_table_factor(&mut self, table: &TableFactor) -> ControlFlow<Self::Break> {
        // Such a function can read a file, another server or a system table.
        let harmless = |name: &ObjectName| {
            ["generate_series", "numbers", "unnest"].contains(&name.to_string().as_str())
        };
        match table {
            TableFactor::Table {
                name,
                args: Some(_),
                ..
            }
            | TableFactor::Function { name, .. }
                if !harmless(name) =>
            {
                ControlFlow::Break("it reads from a function")
            }
            TableFactor::TableFunction { .. } => ControlFlow::Break("it reads from a function"),
            _ => ControlFlow::Continue(()),
        }
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        // ClickHouse reads the table that an IN names without brackets.
        if let (Engine::Clickhouse, Expr::In { target, .. }) = (self.engine, expr) {
            let name = match target {
                InTarget::List(list) => match list.as_slice() {
                    [Expr::CompoundIdentifier(parts)] => Some(parts.clone()),
                    [Expr::Identifier(one)] => Some(vec![one.clone()]),
                    _ => None,
                },
                _ => None,
            };
            if name.is_some_and(|n| withheld(self.engine, self.scope, &ObjectName::from(n))) {
                return ControlFlow::Break(OTHERS);
            }
        }
        if let Expr::Function(f) = expr {
            let name = f.name.to_string().to_lowercase();
            let name = name.trim_start_matches("pg_catalog.");
            if name.starts_with("pg_stat_get_") {
                return ControlFlow::Break(OTHERS);
            }
            if name == "file" {
                return ControlFlow::Break("it reads a file of the server");
            }
        }
        ControlFlow::Continue(())
    }
}

fn body(body: &SetExpr) -> ControlFlow<&'static str> {
    match body {
        SetExpr::Select(s) if s.into.is_some() => ControlFlow::Break("it writes its result"),
        SetExpr::Select(s) if !s.optimizer_hints.is_empty() => {
            ControlFlow::Break("it has an optimizer hint, which can change a setting")
        }
        SetExpr::Select(_) | SetExpr::Query(_) | SetExpr::Values(_) | SetExpr::Table(_) => {
            ControlFlow::Continue(())
        }
        SetExpr::SetOperation { left, right, .. } => {
            self::body(left)?;
            self::body(right)
        }
        _ => ControlFlow::Break("it is not a plain SELECT"),
    }
}

#[cfg(test)]
#[path = "bounded_tests.rs"]
mod tests;
