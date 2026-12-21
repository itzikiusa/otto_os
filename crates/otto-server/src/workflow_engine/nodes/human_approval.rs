//! One versioned approval request per run. Expiry pauses the run durably.
//! Only an explicit denial may take a configured rejection branch.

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
    // Release the gate before competing for a slot, including on validation
    // or polling errors. Dropping an unfinished driver still cancels the park.
    let park = call.env.budget.park();
    let decision = await_decision(call).await;
    park.unpark().await;
    decision
}

async fn await_decision(call: NodeCall<'_>) -> Result<(Value, Vec<String>)> {
    let NodeCall {
        ctx,
        ws,
        user,
        node,
        input,
        env,
        ..
    } = call;
    let run_id: &Id = &env.run_id;
    let p = &node.params;
    let _slot = otto_workflows::approval::enter(run_id).await;
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let wf = repo
        .definition_for_run(&repo.get_run(run_id).await?)
        .await?;
    let route_denial = p.get("route_rejection").and_then(Value::as_bool) == Some(true)
        && wf.graph.edges.iter().any(|edge| {
            edge.source == node.id
                && otto_workflows::approval::denial_condition(edge.condition.as_deref())
        });
    let owner = match p.get("approval_owner_id") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let id = value.as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
                otto_core::Error::Invalid("Choose a valid approval owner.".into())
            })?;
            let owner = otto_state::UsersRepo::new(ctx.pool.clone())
                .get(&id.to_owned())
                .await?;
            if owner.disabled {
                return Err(otto_core::Error::Forbidden(
                    "The approval owner is disabled.".into(),
                ));
            }
            ctx.roles
                .check(&owner, &ws.id, otto_core::domain::WorkspaceRole::Editor)
                .await?;
            Some(owner)
        }
    };
    if let Some(preview) = input.get("publication_preview") {
        product_publication::check_pending(ctx, ws, user, preview).await?;
    }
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
    let timeout_s = p
        .get("timeout_s")
        .and_then(Value::as_u64)
        .unwrap_or(86_400)
        .max(60);
    let (generation, previous) = repo.approval_generation(run_id, &node.id).await?;
    let deadline_ms = previous.unwrap_or_else(|| {
        chrono::Utc::now()
            .timestamp_millis()
            .saturating_add(i64::try_from(timeout_s.saturating_mul(1000)).unwrap_or(i64::MAX))
    });
    let mut exposed = json!({"approval_request":{
        "id":otto_core::new_id(), "generation":generation, "deadline_ms":deadline_ms,
        "owner_id":owner.as_ref().map(|u| &u.id),
        "owner_name":owner.as_ref().map(|u| &u.display_name),
        "route_rejection":route_denial
    }});
    if let Some(preview) = input.get("publication_preview") {
        exposed["publication_preview"] = preview.clone();
    }
    // Register before marking the row, so a concurrent board publish cannot
    // discard the pending request. Patch only the gate in the current row.
    let write = otto_workflows::approval::PUBLISH.lock(run_id).await;
    if let Ok(mut g) = gates().lock() {
        g.insert(run_id.clone(), (node.id.clone(), Some(exposed.clone())));
    }
    let _waiting = Waiting(run_id);
    let rev = repo
        .open_approval(run_id, &node.id, deadline_ms, &exposed)
        .await?;
    drop(write);
    // The stored overview and the event say "needs you" at once.
    let ov = super::super::run::finalize::store_overview(&repo, &wf, run_id, rev).await;
    let at = (&ws.id, run_id, "running", rev);
    emit_run_updated_with(ctx, at, Some(&node.id), None, &[], true, ov.as_ref());

    loop {
        // Wake on THIS gate's decision (`approve_run` emits a
        // non-waiting update for the gate node), else re-read on the
        // safety cadence. It used to read the row every 2 s for up to
        // 24 h (~43 k reads per parked run).
        let remaining = deadline_ms
            .saturating_sub(chrono::Utc::now().timestamp_millis())
            .max(0);
        let wake_at = tokio::time::Instant::now()
            + APPROVAL_SAFETY_RECHECK.min(Duration::from_millis(remaining as u64));
        wake_on_event(
            &mut decisions,
            |ev| is_gate_decision(ev, run_id, &node.id),
            wake_at,
        )
        .await;
        if let Some((approved_by, note)) = repo.approval_decision(run_id, &node.id).await? {
            match approved_by {
                None if route_denial => {
                    break Ok((
                        json!({"approved":false, "approved_by": null, "decision":"denied", "note":note, "prompt":prompt}),
                        vec!["human_approval: denied, following the denial branch".into()],
                    ));
                }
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
        if chrono::Utc::now().timestamp_millis() >= deadline_ms
            && repo
                .expire_approval(run_id, &node.id, deadline_ms)
                .await?
                .is_some()
        {
            // As with a manual pause, request_pause wakes the driver. Its
            // finalizer retains completed work and queues the gate again.
            break Err(otto_core::Error::Conflict(
                "Approval expired. The run is paused.".into(),
            ));
        }
    }
}
