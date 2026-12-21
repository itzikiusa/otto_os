//! The `db_query` (read) and `db_execute` (Write SQL) workflow steps, plus
//! the load-time migration of pre-change `db_query` writes (decision 1).

use super::super::*;
use super::NodeCall;
use otto_dbviewer::multirun::params::{
    find_placeholders, render_value, substitute, PlaceholderMode, VarType,
};
use otto_dbviewer::service::READ_ONLY_PREFIX;
use otto_dbviewer::types::{statement_is_write, Engine};

/// The longest statement deadline a DB step may set.
const MAX_TIMEOUT_MS: u64 = 3_600_000;
/// Who `allow_write` names on a step the migration rewrote.
pub(crate) const MIGRATED: &str = "migrated from db_query";

pub(in crate::workflow_engine) async fn execute(
    call: NodeCall<'_>,
) -> Result<(Value, Vec<String>)> {
    let NodeCall {
        ctx,
        ws,
        user,
        node,
        input,
        env,
        ..
    } = call;
    let kind = node.kind.as_str();
    let need = if kind == "db_execute" {
        otto_core::domain::Capability::Edit
    } else {
        otto_core::domain::Capability::View
    };
    otto_state::GrantsRepo::new(ctx.pool.clone())
        .with_opt_cache(ctx.auth_cache.grant_cache())
        .check_global(user, otto_core::domain::Feature::Database, need, kind)
        .await?;
    let p = &node.params;
    let conn_id: Id = p
        .get("connection_id")
        .and_then(Value::as_str)
        .ok_or_else(|| otto_core::Error::Invalid(format!("{kind}: missing connection_id")))?
        .to_string();
    let conn = otto_state::ConnectionsRepo::new(ctx.pool.clone())
        .get(&conn_id)
        .await?;
    if conn.workspace_id.as_deref().is_some_and(|w| w != ws.id) {
        return Err(otto_core::Error::Forbidden(format!(
            "{kind}: connection belongs to another workspace"
        )));
    }
    let engine = Engine::from_kind(conn.kind).ok_or_else(|| {
        otto_core::Error::Invalid(format!("{kind}: '{}' is not a database", conn.name))
    })?;
    if kind == "db_execute" && conn.environment.is_production() {
        return Err(otto_core::Error::Forbidden(format!(
            "db_execute: '{}' is a Production connection; workflows do not write to production yet — use a reviewed Database Change",
            conn.name
        )));
    }
    let run = super::super::run::state::run_data(&env.files, &env.run_input);
    let root = json!({"input": input, "run": run});
    let mut req = request(engine, kind, p, &root)?;
    // Registered in the in-flight map, so a cancelled run stops the statement.
    let qid = format!("wf-{}-{}", env.run_id, otto_core::id::new_id());
    req.query_id = Some(qid.clone());
    // Its own task: a dropped step leaves the statement registered until the
    // cancel below reaches it (inline, the drop would unregister it first).
    let (svc, c, u) = (ctx.db_explorer.clone(), conn_id.clone(), user.id.clone());
    let task = tokio::spawn(otto_core::auth::carry_request_credential(async move {
        svc.run(&c, &u, &req).await
    }));
    let mut cancel = CancelOnDrop(Some((
        ctx.db_explorer.clone(),
        conn_id,
        user.id.clone(),
        qid,
    )));
    let result = task
        .await
        .map_err(|e| otto_core::Error::Internal(format!("{kind}: {e}")))?;
    cancel.0 = None;
    // The workflow persists the step error. Use the same safe diagnostic as
    // database HTTP responses, including the Keychain recovery instruction.
    let result = result.map_err(|e| match e.public_message() {
        m if m.contains(READ_ONLY_PREFIX) => otto_core::Error::Forbidden(format!(
            "db_query is read-only: use a Write SQL step for this statement ({m})"
        )),
        // Preserve a revoked or expired grant as an authorization failure
        // instead of reporting a database outage to the workflow operator.
        _ if matches!(
            e,
            otto_core::Error::Forbidden(_) | otto_core::Error::NotFound(_)
        ) =>
        {
            e
        }
        m => otto_core::Error::Upstream(format!("{kind}: {m}")),
    })?;
    let rows_returned = result.rows.len();
    let out = json!({
        "columns": result.columns,
        "rows": result.rows,
        "rows_returned": rows_returned,
        "rows_affected": result.rows_affected,
        "truncated": result.truncated,
    });
    Ok((out, vec![format!("{kind}: {rows_returned} rows returned")]))
}

/// Cancels the statement when the step's future is dropped mid-run (the run
/// was cancelled or hit its deadline); emptied once the run returned.
struct CancelOnDrop(
    Option<(
        std::sync::Arc<otto_dbviewer::DbViewerService>,
        Id,
        Id,
        String,
    )>,
);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some((svc, conn, user, qid)) = self.0.take() {
            tokio::spawn(async move { svc.cancel(&conn, &user, &qid).await });
        }
    }
}

/// The request a DB step sends: `db_query` runs read-only on every connection
/// (C-505), rows are masked with `mask: true` (C-504), `binds` fill the
/// statement's `:name` placeholders (C-506), `database` and `timeout_ms`
/// scope and bound it (C-507). The editor gives a new step `mask: true` and
/// `timeout_ms: 60000`; a step stored before 0.7.12 has neither and keeps
/// raw rows and no statement deadline, as it ran then.
fn request(engine: Engine, kind: &str, p: &Value, root: &Value) -> Result<QueryRequest> {
    let statement = p
        .get("statement")
        .and_then(Value::as_str)
        .ok_or_else(|| otto_core::Error::Invalid(format!("{kind}: missing statement")))?;
    let timeout = p.get("timeout_ms").and_then(Value::as_u64);
    Ok(QueryRequest {
        statement: bind(engine, statement, p.get("binds"), root)?,
        max_rows: Some(otto_workflows::http::clamp_db_max_rows(
            p.get("max_rows").and_then(Value::as_u64),
        )),
        node: p
            .get("database")
            .and_then(Value::as_str)
            .filter(|d| !d.trim().is_empty())
            .map(str::to_string),
        timeout_ms: timeout.map(|t| t.clamp(1, MAX_TIMEOUT_MS)),
        mask: p.get("mask").and_then(Value::as_bool),
        read_only: kind == "db_query",
        ..Default::default()
    })
}

/// Fill the statement's placeholders from `binds` (name → a literal, or
/// `{"expr": …}` evaluated on the step's input), each rendered as a typed,
/// escaped literal for `engine` by the multi-run renderer. No binds: the
/// statement is sent as written.
fn bind(engine: Engine, statement: &str, binds: Option<&Value>, root: &Value) -> Result<String> {
    let Some(binds) = binds.filter(|b| !b.is_null()) else {
        return Ok(statement.to_string());
    };
    let invalid = |m: String| otto_core::Error::Invalid(format!("binds: {m}"));
    let binds = binds
        .as_object()
        .ok_or_else(|| invalid("must be an object of name → value".into()))?;
    let mode = PlaceholderMode::for_engine(engine);
    let mut rendered = std::collections::HashMap::new();
    for name in find_placeholders(statement, mode)
        .into_iter()
        .map(|p| p.name)
    {
        let raw = binds
            .get(&name)
            .ok_or_else(|| invalid(format!("no value for :{name}")))?;
        let value = match raw.get("expr").and_then(Value::as_str) {
            Some(expr) => {
                otto_core::expr::eval(expr, root).map_err(|e| invalid(format!("{name}: {e}")))?
            }
            None => raw.clone(),
        };
        let text = match &value {
            Value::String(s) => render_value(&name, s, VarType::String, true, engine)?,
            Value::Number(n) => render_value(&name, &n.to_string(), VarType::Number, true, engine)?,
            Value::Bool(b) => b.to_string(),
            Value::Null => "null".into(),
            _ => return Err(invalid(format!("{name}: a list or object cannot be bound"))),
        };
        rendered.insert(name, text);
    }
    Ok(substitute(statement, mode, &rendered))
}

/// Decision 1: `db_query` became read-only, so a stored step whose statement
/// writes (the engine's write classifier, so a Redis `KEYS` read stays a
/// read) is rewritten into the Write
/// SQL step it always was, with `allow_write` recorded as [`MIGRATED`] at
/// `at` (run and display call this on load; nothing is persisted until the
/// next save). `at = None` is the save path: the step becomes a Write SQL
/// step WITHOUT `allow_write`, so the run gate asks for an approval or the
/// confirm sheet — only pre-change steps are ever allowed by the migration.
pub(crate) async fn legacy_writes(ctx: &ServerCtx, graph: &mut WorkflowGraph, at: Option<&str>) {
    let repo = otto_state::ConnectionsRepo::new(ctx.pool.clone());
    for node in &mut graph.nodes {
        if node.kind == "db_query" && writes(&repo, &node.params).await {
            node.kind = migrate(&mut node.params, at);
        }
        if node.kind != "loop" {
            continue;
        }
        for step in node
            .params
            .get_mut("steps")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if step["kind"] == "db_query" && writes(&repo, &step["params"]).await {
                step["kind"] = json!(migrate(&mut step["params"], at));
            }
        }
    }
}

async fn writes(repo: &otto_state::ConnectionsRepo, p: &Value) -> bool {
    let (Some(id), Some(stmt)) = (p["connection_id"].as_str(), p["statement"].as_str()) else {
        return false;
    };
    let Ok(conn) = repo.get(&id.to_string()).await else {
        return false;
    };
    !stmt.trim().is_empty()
        && Engine::from_kind(conn.kind).is_some_and(|e| statement_is_write(e, stmt))
}

fn migrate(params: &mut Value, at: Option<&str>) -> String {
    if let Some(at) = at {
        params["allow_write"] = json!({"by": MIGRATED, "at": at});
    }
    "db_execute".into()
}

#[cfg(test)]
#[path = "db_query_tests.rs"]
mod tests;
