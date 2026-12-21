use super::*;
use otto_core::Error;

impl ScheduledTasksRepo {
    /// Two-party handoff. Edits clear an outstanding offer and accepting it
    /// clears all delivery configuration, including any webhook or sender.
    pub async fn stewardship(
        &self,
        task: &ScheduledTask,
        actor: &str,
        offer: Option<&str>,
        accept: bool,
    ) -> Result<ScheduledTask> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin stewardship"))?;
        let recipient: Option<String> = if let Some(username) = offer {
            let id:Option<String>=sqlx::query_scalar("SELECT u.id FROM users u JOIN workspace_members m ON m.user_id=u.id WHERE m.workspace_id=? AND m.role IN ('editor','admin') AND u.username=? AND u.disabled=0 AND u.id!=?")
                .bind(&task.workspace_id).bind(username).bind(actor).fetch_optional(&mut *tx).await.map_err(dberr("select new task owner"))?;
            Some(
                id.ok_or_else(|| Error::Invalid("Choose another active workspace editor.".into()))?,
            )
        } else {
            None
        };
        let owner = task.created_by.as_deref();
        if (accept && task.pending_owner_id.as_deref() != Some(actor))
            || (!accept && owner != Some(actor))
        {
            return Err(Error::Forbidden(
                "Only the owner can offer a transfer and only the chosen editor can accept.".into(),
            ));
        }
        if !accept && recipient.is_none() && task.pending_owner_id.is_none() {
            return Err(Error::Conflict(
                "There is no pending transfer to withdraw.".into(),
            ));
        }
        let row=sqlx::query("UPDATE scheduled_tasks SET enabled=0, pending_owner_id=?, next_run_at=NULL, created_by=CASE WHEN ? THEN ? ELSE created_by END, destination_json=CASE WHEN ? THEN '{\"type\":\"none\"}' ELSE destination_json END, admission_generation=admission_generation+1, updated_at=? WHERE id=? AND updated_at=? AND created_by IS ? AND pending_owner_id IS ? AND NOT EXISTS(SELECT 1 FROM scheduled_task_runs WHERE task_id=? AND status='running') RETURNING *")
            .bind(if accept{None}else{recipient}).bind(accept).bind(actor).bind(accept).bind(fmt(Utc::now()))
            .bind(&task.id).bind(&task.updated_at).bind(owner).bind(&task.pending_owner_id).bind(&task.id)
            .fetch_optional(&mut *tx).await.map_err(dberr("transfer schedule"))?.ok_or_else(||Error::Conflict("The task changed or is still running. Refresh and try again.".into()))?;
        let result = row_to_task(&row)?;
        tx.commit().await.map_err(dberr("commit stewardship"))?;
        self.changed.notify_one();
        Ok(result)
    }

    /// Keep the count on the latest completed report. A change of owner,
    /// destination or period starts a fresh bundle.
    pub async fn previous_heartbeat(&self, task: &ScheduledTask) -> Result<i64> {
        let row=sqlx::query("SELECT heartbeat_count,admitted_task_json FROM scheduled_task_runs WHERE task_id=? AND trigger='schedule' AND status IN ('ok','error','canceled') ORDER BY started_at DESC,id DESC LIMIT 1")
            .bind(&task.id).fetch_optional(&self.pool).await.map_err(dberr("load heartbeat count"))?;
        let Some(row) = row else {
            return Ok(0);
        };
        let raw: Option<String> = row.get("admitted_task_json");
        let snapshot = raw.and_then(|s| serde_json::from_str::<AdmittedTaskSnapshot>(&s).ok());
        if snapshot.is_some_and(|s| {
            s.task.created_by == task.created_by
                && s.task.destination == task.destination
                && s.schedule_generation == task.schedule_generation
        }) {
            return Ok(row.get("heartbeat_count"));
        }
        Ok(0)
    }
}
