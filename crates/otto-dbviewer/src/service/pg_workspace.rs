//! Explicit, human-initiated PostgreSQL work only. No ordinary EXPLAIN,
//! scheduled run, agent or reviewed-change path can open a write lease.
use super::*;
use crate::types::{PgWorkspaceAction, PgWorkspaceRequest};
use sqlparser::{ast::Statement, dialect::PostgreSqlDialect, parser::Parser};

fn validate(statement: &str, measure: bool) -> Result<()> {
    if statement.len() > 128 * 1024 {
        return Err(Error::Invalid("Statement exceeds 128 KiB".into()));
    }
    let parsed = Parser::parse_sql(&PostgreSqlDialect {}, statement)
        .map_err(|_| Error::Invalid("Expected one complete PostgreSQL statement".into()))?;
    match parsed.as_slice() {
        [Statement::Query(_)] => ensure_read_only_request(Engine::Postgres, statement)?,
        [Statement::Update(_) | Statement::Delete(_) | Statement::Insert(_)] if !measure => {}
        _ => return Err(Error::Invalid("Use a single SELECT for measurement, or SELECT, INSERT, UPDATE or DELETE in a transaction".into())),
    }
    // The same conservative function and nested-expression checks used
    // for restricted scripts apply even on a development connection.
    crate::access::operations(Engine::Postgres, statement)?;
    Ok(())
}

impl DbViewerService {
    pub(crate) async fn pg_workspace(
        &self,
        snap: &AccessSnapshot,
        user: &Id,
        mut req: PgWorkspaceRequest,
    ) -> Result<Value> {
        use PgWorkspaceAction::*;
        let conn = &snap.conn;
        if Engine::from_kind(conn.kind) != Some(Engine::Postgres)
            || conn.is_write_guarded()
            || snap.enforced()
        {
            return Err(Error::Forbidden(
                "Use a writable, nonproduction PostgreSQL connection with legacy access".into(),
            ));
        }
        req.node = crate::access::canonical_node(req.node.as_deref());
        let statement = match &req.action {
            Measure { statement } | Run { statement, .. } => {
                validate(statement, matches!(&req.action, Measure { .. }))?;
                statement.clone()
            }
            _ => "SELECT 1".to_owned(),
        };
        let query = QueryRequest {
            statement,
            node: req.node.clone(),
            ..Default::default()
        };
        self.execution_access_snap(snap, user, &query).await?;
        Self::guard_write_conn(conn, &query)?;
        let child = crate::access::child(req.node.as_deref());
        let r = self
            .resolve_snap(
                snap,
                &conn.id,
                user,
                child.as_deref(),
                "db_query",
                SecretRead::Fresh,
            )
            .await?;
        self.verify_native_snap(snap, &conn.id, user, &r).await?;
        // The ordinary legacy execution path intentionally accepts profile
        // changes. A lease also binds commit/rollback to the original guard
        // state. Recheck it after credential resolution, immediately before
        // dispatch, including actions represented by a read-only sentinel.
        let current = self.access_snapshot(&conn.id).await?;
        if current.enforced()
            || current.conn.is_write_guarded()
            || current.conn.environment != conn.environment
            || current.conn.kind != conn.kind
            || current.conn.workspace_id != conn.workspace_id
            || current.conn.params != conn.params
            || current.conn.secret_ref != conn.secret_ref
        {
            return Err(Error::Forbidden(
                "Transaction profile changed. Reopen the connection.".into(),
            ));
        }
        self.query_eligible(&conn.id, user, &query, &r).await?;
        let owner =
            serde_json::json!([user, conn.id, conn.environment, conn.workspace_id, req.node])
                .to_string();
        let out = r
            .with_lifecycle(r.driver.pg_workspace(&r.config, &owner, &req))
            .await?;
        self.query_eligible(&conn.id, user, &query, &r).await?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measurements_are_reads_and_transaction_control_stays_server_owned() {
        assert!(validate("SELECT id FROM orders WHERE id = 4", true).is_ok());
        assert!(validate("UPDATE orders SET status='paid' WHERE id=4", false).is_ok());
        for sql in [
            "DELETE FROM orders",
            "UPDATE orders SET status='paid'",
            "WITH d AS (DELETE FROM orders RETURNING id) SELECT * FROM d",
        ] {
            assert!(validate(sql, true).is_err(), "{sql}");
        }
        for sql in [
            "COMMIT",
            "BEGIN",
            "SELECT 1; COMMIT",
            "PREPARE TRANSACTION 'x'",
            "SET statement_timeout=0",
            "ALTER TABLE orders ADD x int",
            "SELECT pg_terminate_backend(4)",
        ] {
            assert!(validate(sql, false).is_err(), "{sql}");
        }
    }
}
