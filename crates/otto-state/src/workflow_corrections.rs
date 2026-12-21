//! A correction and the transition to pending commit together. The graph
//! snapshot stays immutable and re-entry can replay these edits after restart.
use super::*;
use otto_core::workflows::{RunScope, TransformCorrection};
use serde_json::{Map, Value};

pub(super) async fn record(
    conn: &mut sqlx::SqliteConnection,
    run: &str,
    scope: &RunScope,
    actor: &str,
    edit: &TransformCorrection,
) -> Result<()> {
    let id = scope
        .start_node
        .as_deref()
        .ok_or_else(|| Error::Invalid("Select a transform.".into()))?;
    let fields = serde_json::to_string(&edit.fields).map_err(|e| Error::Invalid(e.to_string()))?;
    let inserted = sqlx::query(
        "INSERT INTO workflow_transform_corrections(run_id,node_id,revision,actor,corrected_at,patch_json)
         SELECT id, ?, rev, ?, ?, ? FROM workflow_runs WHERE id=? AND rev = ? + 1"
    ).bind(id).bind(actor).bind(fmt(Utc::now())).bind(fields).bind(run).bind(edit.expected_rev)
        .execute(conn).await.map_err(dberr("save transform correction"))?;
    if inserted.rows_affected() != 1 {
        return Err(Error::Conflict(
            "The run changed. Refresh before correcting it.".into(),
        ));
    }
    Ok(())
}

impl WorkflowsRepo {
    pub async fn prepare_operator_retry(
        &self,
        run: &Id,
        nodes: &[String],
        replay: bool,
        scope: &RunScope,
        actor: &str,
        correction: Option<&TransformCorrection>,
    ) -> Result<()> {
        self.prepare_reentry(
            run,
            nodes,
            replay,
            scope,
            None,
            correction.map(|edit| (actor, edit)),
        )
        .await
    }

    pub async fn apply_transform_corrections(
        &self,
        run: &Id,
        node: &str,
        output: &mut Map<String, Value>,
    ) -> Result<Vec<String>> {
        let records: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT actor,corrected_at,patch_json FROM workflow_transform_corrections
             WHERE run_id=? AND node_id=? ORDER BY revision",
        )
        .bind(run)
        .bind(node)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("read transform corrections"))?;
        let mut logs = Vec::with_capacity(records.len());
        for (actor, at, raw) in records {
            let fields: Map<String, Value> =
                serde_json::from_str(&raw).map_err(|e| Error::Internal(e.to_string()))?;
            logs.push(format!(
                "Run correction by {actor} at {at} · {}",
                fields.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
            output.extend(fields);
        }
        Ok(logs)
    }
}
