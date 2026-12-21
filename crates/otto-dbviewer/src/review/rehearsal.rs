//! Rehearsals have no target connection. Only the common, single-table subset
//! below reaches an in-memory SQLite connection. Fixture cells are bound values.
use super::*;
use crate::{split_statements, SqlDialect};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Connection, SqliteConnection};
use std::sync::LazyLock;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    name: String,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    #[serde(default)]
    primary_key: Option<String>,
    #[serde(default)]
    unique: Vec<String>,
    #[serde(default)]
    not_null: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct Observation {
    pub statement: usize,
    pub affected: Option<u64>,
    pub lock_us: u64,
    /// Only a read-back after COMMIT can confirm an effect. None means
    /// unverified or not applicable, including every failed statement.
    pub verified: Option<bool>,
    pub failure: Option<&'static str>,
    pub row_bytes: Option<u64>,
}

const NAME: &str = "[A-Za-z_][A-Za-z_0-9]{0,62}";
const LITERAL: &str = r"(?:-?[0-9]{1,16}|true|false|null|'[A-Za-z0-9 _.-]{0,128}')";
static DML: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i-u)^(?:UPDATE\s+(?P<update>{NAME})\s+SET\s+(?P<column>{NAME})\s*=\s*(?P<value>{LITERAL})|DELETE\s+FROM\s+(?P<delete>{NAME}))(?P<filter>\s+WHERE\s+(?P<key>{NAME})\s*(?:=|<>|!=|<=?|>=?)\s*{LITERAL}(?:\s+AND\s+{NAME}\s*(?:=|<>|!=|<=?|>=?)\s*{LITERAL})*)?$"
    )).unwrap()
});
static DDL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i-u)^(?:ALTER\s+TABLE\s+({NAME})\s+ADD\s+(?:COLUMN\s+)?(?P<added>{NAME})\s+(?:INT|INTEGER|TEXT|BOOLEAN|BIGINT)|CREATE\s+(?:UNIQUE\s+)?INDEX\s+(?P<index>{NAME})\s+ON\s+(?P<indexed>{NAME})\s*\(\s*{NAME}\s*\))$"
    )).unwrap()
});

/// Derive only a bounded grammar of read-only probes, never execute an
/// expression, subquery, quoted identifier, function or arbitrary WHERE body.
pub fn probe(sql: &str) -> Option<(String, String)> {
    // A reviewer can include an expected row range in a leading comment.
    let sql = sql.trim_start_matches('\u{feff}').trim_start();
    let sql = if sql.starts_with("-- ") {
        sql.split_once('\n')?.1
    } else {
        sql
    };
    let sql = sql.trim().strip_suffix(';').unwrap_or(sql.trim()).trim();
    let parts = DML.captures(sql)?;
    let name = parts
        .name("update")
        .or_else(|| parts.name("delete"))?
        .as_str();
    let filter = parts.name("filter").map_or("", |m| m.as_str());
    Some((name.into(), format!("SELECT COUNT(*) FROM {name}{filter}")))
}

fn invalid_fixture(_: sqlx::Error) -> Error {
    Error::Invalid("Check fixture column names, value types and table definitions.".into())
}

async fn seed(db: &mut SqliteConnection, tables: &[Table]) -> Result<()> {
    let name = Regex::new(&format!("^{NAME}$")).unwrap();
    if tables.is_empty()
        || tables.len() > 16
        || tables.iter().map(|t| t.rows.len()).sum::<usize>() > 10_000
    {
        return Err(Error::Invalid(
            "Provide 1–16 synthetic tables and at most 10,000 rows in total.".into(),
        ));
    }
    let mut tx = db.begin().await.map_err(invalid_fixture)?;
    for table in tables {
        if !name.is_match(&table.name)
            || table.columns.is_empty()
            || table.columns.len() > 64
            || !table.columns.iter().all(|c| name.is_match(c))
            || table
                .unique
                .iter()
                .chain(&table.not_null)
                .chain(table.primary_key.iter())
                .any(|c| !table.columns.contains(c))
        {
            return Err(Error::Invalid(
                "Use short, unqualified names and 1–64 columns per fixture table.".into(),
            ));
        }
        let fields = table
            .columns
            .iter()
            .map(|c| {
                let mut def = format!("\"{c}\"");
                if Some(c) == table.primary_key.as_ref() {
                    def.push_str(" PRIMARY KEY NOT NULL");
                }
                if table.unique.contains(c) {
                    def.push_str(" UNIQUE");
                }
                if table.not_null.contains(c) {
                    def.push_str(" NOT NULL");
                }
                def
            })
            .collect::<Vec<_>>()
            .join(",");
        let ddl = format!("CREATE TABLE \"{}\" ({fields})", table.name);
        sqlx::query(sqlx::AssertSqlSafe(ddl))
            .execute(&mut *tx)
            .await
            .map_err(invalid_fixture)?;
        let insert = format!(
            "INSERT INTO \"{}\" VALUES ({})",
            table.name,
            vec!["?"; table.columns.len()].join(",")
        );
        for row in &table.rows {
            if row.len() != table.columns.len() {
                return Err(Error::Invalid(
                    "Each fixture row needs one value per column.".into(),
                ));
            }
            let mut query = sqlx::query(sqlx::AssertSqlSafe(insert.as_str()));
            for value in row {
                query = match value {
                    Value::Null => query.bind(None::<i64>),
                    Value::Number(n) if n.is_i64() => query.bind(n.as_i64()),
                    Value::Bool(b) => query.bind(*b),
                    Value::String(s) if s.len() <= 4096 => query.bind(s.as_str()),
                    _ => {
                        return Err(Error::Invalid(
                            "Use integers, short text, booleans or null in fixture cells.".into(),
                        ))
                    }
                };
            }
            query.execute(&mut *tx).await.map_err(invalid_fixture)?;
        }
    }
    tx.commit().await.map_err(invalid_fixture)
}

async fn verify_effect(
    db: &mut SqliteConnection,
    sql: &str,
    affected: u64,
) -> Result<Option<bool>> {
    if let Some(def) = DDL.captures(sql) {
        let found: i64 = if let Some(col) = def.name("added") {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM pragma_table_info(?) WHERE lower(name)=lower(?)",
            )
            .bind(&def[1])
            .bind(col.as_str())
            .fetch_one(&mut *db)
            .await
        } else {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='index' AND lower(name)=lower(?)",
            )
            .bind(&def["index"])
            .fetch_one(&mut *db)
            .await
        }
        .map_err(invalid_fixture)?;
        return Ok(Some(found == 1));
    }
    let Some(parts) = DML.captures(sql) else {
        return Ok(None);
    };
    let Some((_, mut count)) = probe(sql) else {
        return Ok(None);
    };
    let expected = if let Some(column) = parts.name("column") {
        let filter = parts.name("filter").map_or("", |s| s.as_str());
        // A changed predicate can no longer identify the pre-change rows.
        if filter
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .any(|token| token.eq_ignore_ascii_case(column.as_str()))
        {
            return Ok(None);
        }
        count.push_str(if filter.is_empty() {
            " WHERE "
        } else {
            " AND "
        });
        count.push_str(column.as_str());
        count.push_str(" IS ");
        count.push_str(&parts["value"]);
        affected
    } else {
        0
    };
    let matched: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(count))
        .fetch_one(&mut *db)
        .await
        .map_err(invalid_fixture)?;
    Ok(Some(matched as u64 == expected))
}

pub async fn rehearse(script: &str, tables: &[Table]) -> Result<Vec<Observation>> {
    let steps = split_statements(script, SqlDialect::Generic);
    if steps.is_empty() || steps.len() > 64 || script.contains("/*!") {
        return Err(Error::Invalid(
            "Rehearse 1–64 simple statements without executable comments.".into(),
        ));
    }
    let mut db = SqliteConnection::connect("sqlite::memory:")
        .await
        .map_err(invalid_fixture)?;
    seed(&mut db, tables).await?;
    let mut report = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let mut item = Observation {
            statement: i + 1,
            affected: None,
            lock_us: 0,
            verified: None,
            failure: None,
            row_bytes: None,
        };
        let dml = probe(&step.text);
        let ddl = DDL.captures(&step.text);
        let table = dml.as_ref().map(|(name, _)| name.as_str()).or_else(|| {
            ddl.as_ref()
                .and_then(|c| c.get(1).or_else(|| c.name("indexed")))
                .map(|m| m.as_str())
        });
        let Some(table) = tables
            .iter()
            .find(|t| table.is_some_and(|n| n.eq_ignore_ascii_case(&t.name)))
        else {
            item.failure = Some("Missing fixture table or unsupported SQL. Use simple UPDATE, DELETE, ADD COLUMN or CREATE INDEX.");
            report.push(item);
            break;
        };
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut db)
            .await
            .map_err(invalid_fixture)?;
        let acquired = std::time::Instant::now();
        // Anchored ASCII grammars above allow no additional statements or functions.
        let result = sqlx::query(sqlx::AssertSqlSafe(step.text.as_str()))
            .execute(&mut db)
            .await;
        let close = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
        sqlx::query(close)
            .execute(&mut db)
            .await
            .map_err(invalid_fixture)?;
        item.lock_us = acquired.elapsed().as_micros() as u64;
        match result {
            Ok(r) => {
                let n = if dml.is_some() { r.rows_affected() } else { 0 };
                item.affected = Some(n);
                item.verified = verify_effect(&mut db, &step.text, n).await?;
                if n > 0 {
                    item.row_bytes = Some(
                        serde_json::to_vec(&table.rows).map_or(0, |b| b.len() as u64) * n
                            / table.rows.len().max(1) as u64,
                    );
                }
            }
            Err(e) => {
                item.failure = Some(if e.to_string().contains("duplicate column") {
                    "Column already exists."
                } else if e.to_string().contains("UNIQUE constraint failed") {
                    "Duplicate values prevent a unique index."
                } else {
                    "Statement conflicts with the fixture. Check columns, constraints and names."
                });
            }
        }
        let failed = item.failure.is_some();
        report.push(item);
        if failed {
            break;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn two_commits_then_conflict_stop_without_touching_input() {
        let tables = vec![Table {
            name: "orders".into(),
            columns: vec!["id".into(), "active".into()],
            rows: vec![vec![1.into(), 0.into()], vec![2.into(), 0.into()]],
            primary_key: Some("id".into()),
            unique: vec![],
            not_null: vec!["active".into()],
        }];
        let result = rehearse("UPDATE orders SET active=1 WHERE id=2; ALTER TABLE orders ADD x INT; ALTER TABLE orders ADD x INT; DELETE FROM orders", &tables).await.unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].affected, Some(1));
        // One of two rows matched. Project the measured mean JSON row size
        // only when there is at least one observed write.
        let encoded = serde_json::to_vec(&tables[0].rows).unwrap().len() as u64;
        assert_eq!(result[0].row_bytes, Some(encoded / 2));
        let missed = rehearse("UPDATE orders SET active=1 WHERE id=3", &tables)
            .await
            .unwrap();
        assert_eq!(missed[0].affected, Some(0));
        assert_eq!(missed[0].row_bytes, None);
        assert_eq!(result[1].affected, Some(0));
        assert_eq!(result[2].failure, Some("Column already exists."));
        assert_eq!(result[0].verified, Some(true));
        assert_eq!(result[1].verified, Some(true));
        assert_eq!(result[2].verified, None);
        println!("Conflicting third statement rehearsal: {result:?}");
        assert_eq!(tables[0].rows[1][1], 0);
        assert!(
            rehearse("ATTACH DATABASE 'a' AS b", &tables).await.unwrap()[0]
                .failure
                .is_some()
        );
    }

    #[test]
    fn matching_probe_cannot_include_subqueries_or_multiple_statements() {
        assert_eq!(
            probe("UPDATE orders SET active=1 WHERE id<=10;").unwrap().1,
            "SELECT COUNT(*) FROM orders WHERE id<=10"
        );
        for sql in [
            "UPDATE t SET a=1; DELETE FROM t",
            "DELETE FROM t WHERE id=fn()",
            "DELETE FROM t WHERE a='x' OR 1=1",
            "DELETE FROM t WHERE a=(SELECT 1)",
            "DELETE FROM t /* comment */",
        ] {
            assert!(probe(sql).is_none());
        }
    }
}
