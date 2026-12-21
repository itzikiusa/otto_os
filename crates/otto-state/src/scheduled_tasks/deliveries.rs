use super::*;

impl ScheduledTasksRepo {
    pub async fn receipts(&self, run_id: &str) -> Result<Vec<Value>> {
        let rows = sqlx::query("SELECT recipient,state,attempts,updated_at FROM scheduled_deliveries WHERE run_id=? ORDER BY recipient")
            .bind(run_id).fetch_all(&self.pool).await.map_err(dberr("load delivery receipts"))?;
        Ok(rows.iter().map(|r| serde_json::json!({
            "recipient":r.get::<i64,_>("recipient"),"state":r.get::<String,_>("state"),
            "attempts":r.get::<i64,_>("attempts"),"updated_at":r.get::<String,_>("updated_at")
        })).collect())
    }

    /// A send in flight at shutdown might already have succeeded. Never
    /// automatically repeat it. Require an explicit human retry.
    pub async fn interrupt_deliveries(&self) -> Result<()> {
        sqlx::query(
            "UPDATE scheduled_deliveries SET state='unknown',updated_at=? WHERE state='sending'",
        )
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("interrupt delivery"))?;
        Ok(())
    }

    pub async fn pending_deliveries(&self) -> Result<Vec<(String, i64)>> {
        sqlx::query_as("SELECT run_id,recipient FROM scheduled_deliveries WHERE state='pending' ORDER BY updated_at LIMIT 32")
            .fetch_all(&self.pool).await.map_err(dberr("pending deliveries"))
    }

    pub async fn claim_delivery(&self, run: &str, index: i64, retry: bool) -> Result<String> {
        sqlx::query_scalar("UPDATE scheduled_deliveries SET state='sending',attempts=attempts+1,updated_at=? WHERE run_id=? AND recipient=? AND ((? AND state IN ('failed','unknown')) OR (NOT ? AND state='pending')) RETURNING digest")
            .bind(fmt(Utc::now())).bind(run).bind(index).bind(retry).bind(retry)
            .fetch_optional(&self.pool).await.map_err(dberr("claim report delivery"))?
            .ok_or_else(||otto_core::Error::Conflict("This destination is no longer waiting for delivery.".into()))
    }

    pub async fn settle_delivery(&self, run: &str, index: i64, state: &str) -> Result<()> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin delivery"))?;
        sqlx::query("UPDATE scheduled_deliveries SET state=?,updated_at=? WHERE run_id=? AND recipient=? AND state='sending'")
            .bind(state).bind(fmt(Utc::now())).bind(run).bind(index).execute(&mut *tx)
            .await.map_err(dberr("save delivery receipt"))?;
        sqlx::query("UPDATE scheduled_task_runs SET delivered=NOT EXISTS(SELECT 1 FROM scheduled_deliveries WHERE run_id=? AND state NOT IN ('sent','body_only')), delivery_error=CASE WHEN EXISTS(SELECT 1 FROM scheduled_deliveries WHERE run_id=? AND state IN ('failed','unknown','expired','body_only','changed')) THEN 'Check delivery receipts in the report' END WHERE id=?")
            .bind(run).bind(run).bind(run).execute(&mut *tx).await.map_err(dberr("summarize deliveries"))?;
        tx.commit().await.map_err(dberr("commit delivery"))
    }

    pub async fn defer_delivery(&self, run: &str, index: i64) -> Result<()> {
        sqlx::query("UPDATE scheduled_deliveries SET updated_at=? WHERE run_id=? AND recipient=? AND state='pending'")
            .bind(fmt(Utc::now())).bind(run).bind(index).execute(&self.pool).await.map_err(dberr("defer report delivery"))?;
        Ok(())
    }
}
