//! Atomic writes and decision reads for a workflow approval.
use super::*;

impl WorkflowsRepo {
    pub async fn approval_generation(
        &self,
        run_id: &Id,
        node_id: &str,
    ) -> Result<(i64, Option<i64>)> {
        // A restart may re-enter this gate while the daemon was asleep. Keep
        // its wall-clock expiry until a person explicitly resumes (new generation).
        sqlx::query_as(
            "SELECT checkpoint_generation,
                (SELECT json_extract(value,'$.output.approval_request.deadline_ms')
                 FROM json_each(nodes_json) WHERE json_extract(value,'$.node_id')=?
                   AND json_extract(value,'$.output.approval_request.generation')=checkpoint_generation)
             FROM workflow_runs WHERE id=?",
        )
        .bind(node_id)
        .bind(run_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("approval generation"))
    }

    /// Patch only the gate, preserving concurrent progress on other branches.
    pub async fn open_approval(
        &self,
        run_id: &Id,
        node_id: &str,
        deadline_ms: i64,
        exposed: &serde_json::Value,
    ) -> Result<i64> {
        sqlx::query_scalar(
            "UPDATE workflow_runs
                 SET waiting_approval = 1, approval_node_id = ?1,
                     approved_by = NULL, approval_note = NULL, approved_at = NULL,
                     approval_deadline_ms = ?2, rev = rev + 1, progress_json = NULL,
                     nodes_json = json_set(nodes_json,
                        (SELECT '$[' || key || '].output' FROM json_each(nodes_json)
                         WHERE json_extract(value,'$.node_id')=?1 LIMIT 1), json(?3))
                 WHERE id = ?4 AND status = 'running'
                   AND EXISTS (SELECT 1 FROM json_each(nodes_json) WHERE json_extract(value,'$.node_id')=?1)
                 RETURNING rev",
        )
        .bind(node_id)
        .bind(deadline_ms)
        .bind(exposed.to_string())
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("open approval"))?
        .ok_or_else(|| Error::Conflict("The approval step is no longer running.".into()))
    }

    /// The decision timestamp distinguishes a denial from a cleared wait.
    pub async fn approval_decision(
        &self,
        run_id: &Id,
        node_id: &str,
    ) -> Result<Option<(Option<Id>, Option<String>)>> {
        let row = sqlx::query(
            "SELECT status, waiting_approval, approved_by, approval_note, approved_at, approval_node_id
             FROM workflow_runs WHERE id = ?",
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("poll approval"))?;
        if row.get::<String, _>("status") != "running"
            || row.get::<Option<String>, _>("approval_node_id").as_deref() != Some(node_id)
        {
            return Err(Error::Conflict(
                "The approval step is no longer running.".into(),
            ));
        }
        if row.get::<i64, _>("waiting_approval") != 0 {
            return Ok(None);
        }
        if row.get::<Option<String>, _>("approved_at").is_none() {
            return Err(Error::Conflict("Approval ended without a decision.".into()));
        }
        Ok(Some((row.get("approved_by"), row.get("approval_note"))))
    }

    /// Record a decision only for the pending run/gate snapshot read here.
    /// Product and renewed gates require the full node-body version actually displayed by
    /// the client. A revision CAS binds the subsequent write to that exact
    /// read, so a reject/retry or gate replacement cannot reuse an old click.
    pub async fn record_approval(
        &self,
        id: &Id,
        node_id: &str,
        approved_by: Option<&Id>,
        note: &str,
        expected_detail_version: Option<&str>,
    ) -> Result<i64> {
        self.record_approval_decision(
            id,
            node_id,
            approved_by,
            approved_by.is_some(),
            note,
            expected_detail_version,
        )
        .await
    }

    /// Keep the authenticated actor even for a denial. Only the owner can
    /// decide an assigned request, whichever answer they choose.
    pub async fn record_approval_decision(
        &self,
        id: &Id,
        node_id: &str,
        actor: Option<&Id>,
        approved: bool,
        note: &str,
        expected_detail_version: Option<&str>,
    ) -> Result<i64> {
        if approved && actor.is_none() {
            return Err(Error::Forbidden("A human approver is required.".into()));
        }
        let row = sqlx::query(
            "SELECT rev, status, waiting_approval, approval_node_id, checkpoint_generation,
                interrupted_at, approval_deadline_ms,
                (SELECT value FROM json_each(nodes_json)
                 WHERE json_extract(value, '$.node_id') = ? LIMIT 1) AS node_json
             FROM workflow_runs WHERE id = ?",
        )
        .bind(node_id)
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("read pending approval"))?;
        if row.get::<String, _>("status") != "running" {
            return Err(Error::Conflict(
                "only a running run can be approved or rejected".into(),
            ));
        }
        if row.get::<i64, _>("waiting_approval") == 0 {
            return Err(Error::Invalid(
                "run is not currently waiting for approval".into(),
            ));
        }
        if row.get::<Option<String>, _>("approval_node_id").as_deref() != Some(node_id) {
            return Err(Error::Invalid(
                "approval node_id does not match the pending gate".into(),
            ));
        }
        let node = row
            .get::<Option<String>, _>("node_json")
            .map(|raw| serde_json::from_str::<serde_json::Value>(&raw))
            .transpose()
            .map_err(|e| Error::Internal(format!("approval node JSON: {e}")))?;
        if let Some(deadline) = row.get::<Option<i64>, _>("approval_deadline_ms") {
            let pending = node
                .as_ref()
                .and_then(|n| n.pointer("/output/approval_request"));
            if pending.and_then(|p| p["deadline_ms"].as_i64()) != Some(deadline) {
                return Err(Error::Conflict(
                    "Reload the current approval request before deciding.".into(),
                ));
            }
            if let Some(owner) = pending.and_then(|p| p["owner_id"].as_str()) {
                if actor.map(String::as_str) != Some(owner) {
                    return Err(Error::Forbidden(
                        "Only the assigned approval owner can decide this request.".into(),
                    ));
                }
            }
        }
        let product_preview = node
            .as_ref()
            .and_then(|node| node.pointer("/output/publication_preview"))
            .is_some_and(|preview| !preview.is_null());
        // A replacement gate on the same run/node must never accept an old,
        // unversioned click. First-time non-product callers stay compatible.
        let renewed = row.get::<i64, _>("checkpoint_generation") > 0
            || row.get::<Option<String>, _>("interrupted_at").is_some();
        if renewed
            && row.get::<Option<i64>, _>("approval_deadline_ms").is_some()
            && expected_detail_version.is_none()
        {
            return Err(Error::Conflict(
                "This approval was renewed. Review the new request before deciding.".into(),
            ));
        }
        if product_preview || expected_detail_version.is_some() {
            // Same Value serialization and SHA-256 as workflow_progress::detail.
            let version = node
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|e| Error::Internal(format!("approval node version: {e}")))?
                .map(|json| otto_core::text::content_sha256(&json));
            if expected_detail_version.is_none() || expected_detail_version != version.as_deref() {
                return Err(Error::Conflict("The approval request changed or was not reviewed. Reload and review it before deciding.".into()));
            }
        }
        let revision: i64 = row.get("rev");
        sqlx::query_scalar(
            "UPDATE workflow_runs SET waiting_approval = 0, approved_by = ?,
                approval_note = ?, approved_at = ?, overview_json = NULL, rev = rev + 1
             WHERE id = ? AND rev = ? AND status = 'running'
                AND waiting_approval = 1 AND approval_node_id = ?
                AND (approval_deadline_ms IS NULL OR approval_deadline_ms > CAST(strftime('%s','now') || substr(strftime('%f','now'),4,3) AS INTEGER))
             RETURNING rev",
        )
        .bind(if approved { actor } else { None })
        .bind(note)
        .bind(fmt(Utc::now()))
        .bind(id)
        .bind(revision)
        .bind(node_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("record approval"))?
        .ok_or_else(|| {
            Error::Conflict(
                "The pending approval changed. Reload and review it before deciding.".into(),
            )
        })
    }
}
