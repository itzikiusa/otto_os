//! Observe present-tense postconditions only. A present column need not have
//! been created by the interrupted migration, so never generate runnable SQL.
use super::*;
use crate::{split_statements, DbViewerService, QueryRequest, SqlDialect};
use otto_core::Id;
use otto_state::database_changes::ChangeAttempt;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

static ADD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^ALTER\s+TABLE\s+([a-z_][a-z_0-9]{0,62})\s+ADD\s+(?:COLUMN\s+)?([a-z_][a-z_0-9]{0,62})\s+(?:INT|INTEGER|BIGINT|TEXT|BOOLEAN)$").unwrap()
});

fn postcondition(sql: &str) -> Option<(&str, &str)> {
    let parts = ADD.captures(sql)?;
    Some((parts.get(1)?.as_str(), parts.get(2)?.as_str()))
}

pub(super) async fn inspect(
    viewer: &DbViewerService,
    change: &DatabaseChange,
    attempt: &ChangeAttempt,
    actor: &Id,
) -> Result<Vec<&'static str>> {
    let ordinal = attempt.ordinal as usize;
    let fingerprint = viewer
        .change_target_fingerprint(
            &attempt.connection_id,
            &attempt.executor_id,
            attempt.node.as_deref(),
        )
        .await
        .map_err(|_| {
            Error::Conflict(
                "Could not verify the original target and credential. Check the execution profile."
                    .into(),
            )
        })?;
    if change.validation["targets"][ordinal]["connection_fingerprint"].as_str()
        != Some(fingerprint.as_str())
    {
        return Err(Error::Conflict(
            "The original connection changed. Verify the target independently.".into(),
        ));
    }
    let steps = split_statements(&change.script, SqlDialect::Generic);
    if steps.len() > 64 {
        return Err(Error::Invalid(
            "Inspect at most 64 statements at a time.".into(),
        ));
    }
    let mut tables = BTreeMap::<String, Vec<crate::Column>>::new();
    let mut checks = Vec::new();
    for step in steps {
        let Some((name, field)) = postcondition(&step.text) else {
            checks.push("unknown");
            continue;
        };
        if !tables.contains_key(name) {
            // The anchored grammar above admits only plain ASCII identifiers.
            // No expression or quoted SQL from the artifact enters the query.
            let request = QueryRequest {
                statement: format!(
                    "SELECT x.* FROM (SELECT 1 AS n) AS a LEFT JOIN {name} AS x ON 1=0"
                ),
                node: attempt.node.clone(),
                timeout_ms: Some(5000),
                max_rows: Some(1),
                ..Default::default()
            };
            let result=viewer.run_read_only(&attempt.connection_id,actor,&request).await
                .ok().filter(|r|!r.errored && !r.truncated && !r.columns.is_empty())
                .ok_or_else(|| Error::Conflict("Cannot inspect the current columns. Check your query permission and the table name.".into()))?;
            tables.insert(name.into(), result.columns);
        }
        checks.push(
            if tables[name]
                .iter()
                .any(|column| column.name.eq_ignore_ascii_case(field))
            {
                "present"
            } else {
                "absent"
            },
        );
    }
    Ok(checks)
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_arbitrary_sql_in_postcondition_probes() {
        assert_eq!(
            super::postcondition("ALTER TABLE orders ADD COLUMN active INT"),
            Some(("orders", "active"))
        );
        assert_eq!(
            super::postcondition("ALTER TABLE orders ADD COLUMN active INT; DELETE FROM users"),
            None
        );
        assert_eq!(
            super::postcondition("ALTER TABLE other.orders ADD COLUMN active INT"),
            None
        );
    }
}
