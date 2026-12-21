//! The `human_approval` workflow node, moved verbatim out of
//! `execute_node`'s match (see `nodes/mod.rs`).

use super::super::*;
use super::NodeCall;

/// The gate each run waits at and the output it exposes meanwhile (a
/// publication preview), for the run's board: a sibling's publish must not
/// compute the run as if nobody were asked (CR1-007), nor drop the preview
/// the approval is checked against.
type Gate = (String, Option<Value>);
fn gates() -> &'static std::sync::Mutex<HashMap<Id, Gate>> {
    static G: OnceLock<std::sync::Mutex<HashMap<Id, Gate>>> = OnceLock::new();
    G.get_or_init(Default::default)
}

pub(in crate::workflow_engine) fn waiting_gate(run_id: &str) -> Option<Gate> {
    gates().lock().ok()?.get(run_id).cloned()
}

/// Leaves the gate on any end of the wait (decision, timeout, cancel).
struct Waiting<'a>(&'a Id);
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Ok(mut g) = gates().lock() {
            g.remove(self.0);
        }
    }
}

pub(in crate::workflow_engine) async fn execute(
    call: NodeCall<'_>,
) -> Result<(Value, Vec<String>)> {
    let NodeCall {
        ctx,
        ws,
        node,
        input,
        env,
        ..
    } = call;
    let run_id: &Id = &env.run_id;
    let p = &node.params;
    let park = env.budget.park();
    let slot = otto_workflows::approval::enter(run_id).await;
    let exposed = product_publication::expose_pending(ctx, run_id, node, &input).await?;
    let prompt = p
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("Please review and approve to continue");

    // Mark the run as paused-for-approval.  The resume handler sets
    // `waiting_approval = 0` and records the decision. Bump `rev` so
    // clients treat the pause as a fresh state, and announce it over
    // WS immediately — the approval banner/badge must not wait on a poll.
    // Subscribe BEFORE the gate opens so a decision announced the moment
    // it does is never missed.
    let mut decisions = ctx.events.subscribe();
    let pool = &ctx.pool;
    // The board knows the gate before the row says "waiting": a sibling's
    // publish in between would store the run as working again (CR2-007).
    if let Ok(mut g) = gates().lock() {
        g.insert(run_id.clone(), (node.id.clone(), exposed));
    }
    let waiting = Waiting(run_id);
    let timeout_s = p
        .get("timeout_s")
        .and_then(Value::as_u64)
        .unwrap_or(86_400)
        .max(60);
    let timeout = Duration::from_secs(timeout_s);
    let deadline = tokio::time::Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| otto_core::Error::Invalid("approval timeout is too large".into()))?;
    let deadline_ms = chrono::Utc::now()
        .timestamp_millis()
        .saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX));
    let rev: i64 = sqlx::query_scalar(
        "UPDATE workflow_runs
                 SET waiting_approval = 1, approval_node_id = ?,
                     approved_by = NULL, approval_note = NULL, approved_at = NULL,
                     approval_deadline_ms = ?, rev = rev + 1
                 WHERE id = ? AND status = 'running'
                 RETURNING rev",
    )
    .bind(&node.id)
    .bind(deadline_ms)
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| otto_core::Error::Internal(format!("human_approval mark: {e}")))?
    .ok_or_else(|| otto_core::Error::Conflict("human_approval: run is no longer running".into()))?;
    // The stored overview and the event say "needs you" at once.
    let repo = WorkflowsRepo::new(pool.clone());
    let wf = repo
        .definition_for_run(&repo.get_run(run_id).await?)
        .await?;
    let ov = super::super::run::finalize::store_overview(&repo, &wf, run_id, rev).await;
    let at = (&ws.id, run_id, "running", rev);
    emit_run_updated_with(ctx, at, Some(&node.id), None, &[], true, ov.as_ref());

    let decision = loop {
        // Wake on THIS gate's decision (`approve_run` emits a
        // non-waiting update for the gate node), else re-read on the
        // safety cadence. It used to read the row every 2 s for up to
        // 24 h (~43 k reads per parked run).
        let wake_at = (tokio::time::Instant::now() + APPROVAL_SAFETY_RECHECK).min(deadline);
        wake_on_event(
            &mut decisions,
            |ev| is_gate_decision(ev, run_id, &node.id),
            wake_at,
        )
        .await;
        // Read the current state of the run row.
        let row = match sqlx::query(
            "SELECT status, waiting_approval, approved_by, approval_note
                     FROM workflow_runs WHERE id = ?",
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(e) => {
                break Err(otto_core::Error::Internal(format!(
                    "human_approval poll: {e}"
                )))
            }
        };

        let Some(row) = row else {
            break Err(otto_core::Error::Internal(
                "human_approval: run row disappeared".into(),
            ));
        };

        use sqlx::Row as _;
        let status: String = row.get("status");
        if status != "running" {
            break Err(otto_core::Error::Conflict(
                "human_approval: run is no longer running".into(),
            ));
        }
        let still_waiting: i64 = row.get("waiting_approval");
        if still_waiting == 0 {
            // The resume handler cleared the flag; read the decision.
            // We look for `approved_by` being non-null as "approved".
            let approved_by: Option<String> = row.get("approved_by");
            let note: Option<String> = row.get("approval_note");
            // A null `approved_by` after the wait means the operator
            // explicitly rejected (the resume handler only clears
            // `approved_by` on rejection, leaving it NULL).  Check
            // the `approved_at` column for the "approved" path.
            match approved_by {
                None => {
                    break Err(otto_core::Error::Upstream(format!(
                        "human_approval: rejected — {}",
                        note.as_deref().unwrap_or("no note")
                    )));
                }
                Some(by) => {
                    let mut output =
                        json!({"approved":true,"approved_by":by,"note":note,"prompt":prompt});
                    if let Some(preview) = input.get("publication_preview") {
                        output["publication_preview"] = preview.clone();
                        output["approval_node_id"] = json!(node.id);
                        output["approval_run_id"] = json!(run_id);
                    }
                    break Ok((output, vec![format!("human_approval: approved by {by}")]));
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            // Race the approval CAS. If it won after our read, consume that
            // decision on the next pass even though its deadline has elapsed.
            let expired = sqlx::query(
                "UPDATE workflow_runs SET waiting_approval=0
                 WHERE id=? AND status='running' AND approval_node_id=? AND waiting_approval=1",
            )
            .bind(run_id)
            .bind(&node.id)
            .execute(pool)
            .await
            .map_err(|e| otto_core::Error::Internal(format!("human_approval expiry: {e}")))?;
            if expired.rows_affected() == 1 {
                break Err(otto_core::Error::Upstream(
                    "human_approval: timed out waiting for operator decision".into(),
                ));
            }
        }
    };
    // Decided: no sibling's publish says "waiting" while this step waits
    // for the run's slot.
    drop(waiting);
    drop(slot);
    park.unpark().await;
    decision
}
