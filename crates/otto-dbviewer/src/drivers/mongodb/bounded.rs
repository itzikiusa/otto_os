//! The bounded reads of a fact collector on MongoDB.

use super::{parse_command, split_statements, MongoOp};

/// Why `statement` is not a bounded read (see [`crate::bounded`]).
pub(crate) fn unbounded(statement: &str) -> Option<&'static str> {
    let statements = split_statements(statement);
    let [one] = statements.as_slice() else {
        return Some("it is not exactly one statement");
    };
    let Ok(parsed) = parse_command(one) else {
        return Some("Otto cannot parse it");
    };
    let runs = |v: &String| v != "queryPlanner";
    match parsed.op {
        MongoOp::GetIndexes => None,
        // Without a filter the server answers from the collection's metadata.
        MongoOp::Count if parsed.filter.is_none() => None,
        MongoOp::Find => {
            let filter = parsed.filter.unwrap_or_default();
            let script = format!("{filter} {}", parsed.projection.unwrap_or_default());
            if script.contains("$where") || script.contains("$function") {
                Some("it runs JavaScript")
            } else if !filter.keys().any(|k| !k.starts_with('$')) {
                Some("it has no filter on a field")
            } else if !(parsed.limit)
                .is_some_and(|n| (1..=crate::bounded::ROWS as i64).contains(&n))
            {
                Some("it needs a limit of 100 or less")
            } else if parsed.skip.is_some_and(|n| n > crate::bounded::SKIP) {
                Some("its skip is above 1000")
            } else if parsed.explain_verbosity.as_ref().is_some_and(runs) {
                Some("this explain runs the query; use explain() alone")
            } else {
                None
            }
        }
        _ => Some("it may read the whole collection"),
    }
}
