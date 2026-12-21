//! Workflow trigger plumbing that needs no server internals: write-time spec
//! validation ([`validate_spec`], with the one [`FIREABLE_EVENT_KINDS`] list),
//! the event-trigger listener (event bus -> matching `event` triggers ->
//! admitted runs), the cadence-driven schedule tick ([`schedule`]) and the
//! run-input helpers they share. otto-server keeps only the supervisor loop
//! (`workflow_trigger_scheduler`) and the webhook route, both driving these
//! through its [`WorkflowCtx`] impl.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use otto_core::event::Event;
use otto_state::{
    workflow_triggers::inbox::{Admission, Delivery},
    TriggersRepo, WorkflowsRepo,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::trigger_outcome::{stamp_admitted, stamp_rejected};
use crate::WorkflowCtx;

pub mod schedule;

#[cfg(test)]
mod listener_tests;

/// Every `event_kind` a trigger may be configured with: exactly the kinds
/// [`event_to_kind`] maps (a test pins the two together, and another pins the
/// UI's `EVENT_KINDS` in `ui/src/modules/workflows/triggerForm.ts` to this
/// list). A kind the listener maps but validation rejects can't be configured;
/// one validation accepts but the listener drops never fires.
pub const FIREABLE_EVENT_KINDS: &[&str] = &[
    "review_changed",
    "budget_exceeded",
    "product_changed",
    "improvement_run_finished",
    "insight_ready",
];

/// Validate a trigger spec at WRITE time so misconfigurations fail loudly
/// instead of silently never firing:
/// - `schedule`: cadence/at/weekday/cron validated by the shared cadence
///   engine (an unknown cadence like "monthly" previously saved fine and then
///   `is_due` returned false forever, with no error anywhere).
/// - `event`: `event_kind` must be one of [`FIREABLE_EVENT_KINDS`], and
///   never `workflow_run_updated` (the engine emits it per node transition —
///   triggering on it is a recursive run explosion).
/// - `chat`: a slack|telegram channel and a chat id.
/// - every kind: a valid IANA `timezone`, a complete `result_channel` +
///   `result_chat` pair, and an HTTP(S) `result_webhook`.
pub fn validate_spec(kind: &str, spec: &Value) -> otto_core::Result<()> {
    use otto_core::Error;
    if !matches!(kind, "schedule" | "event" | "webhook" | "chat") {
        return Err(Error::Invalid("unsupported trigger kind".into()));
    }
    if let Some(timezone) = spec.get("timezone").and_then(Value::as_str) {
        if timezone.parse::<chrono_tz::Tz>().is_err() {
            return Err(Error::Invalid(format!(
                "Unknown IANA timezone '{timezone}'"
            )));
        }
    }
    if let Some(channel) = spec
        .get("result_channel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if !matches!(channel, "slack" | "telegram")
            || spec
                .get("result_chat")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
        {
            return Err(Error::Invalid(
                "Result delivery needs slack|telegram and a chat/channel ID".into(),
            ));
        }
    }
    if let Some(url) = spec
        .get("result_webhook")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if reqwest::Url::parse(url)
            .ok()
            .is_none_or(|url| !matches!(url.scheme(), "http" | "https") || url.host_str().is_none())
        {
            return Err(Error::Invalid(
                "Result webhook must be an HTTP(S) URL".into(),
            ));
        }
    }
    if let Some(age) = spec.get("max_queue_minutes") {
        if !matches!(kind, "event" | "schedule") || !matches!(age.as_u64(), Some(1..=1440)) {
            return Err(Error::Invalid("Use a maximum queue age of 1 to 1,440 whole minutes for schedule or event triggers".into()));
        }
    }
    if spec
        .get("queue_if_busy")
        .is_some_and(|b| kind != "event" || !b.is_boolean())
    {
        return Err(Error::Invalid(
            "queue_if_busy must be a boolean on an event trigger".into(),
        ));
    }
    match kind {
        "schedule" => otto_core::cadence::validate(spec),
        "event" => {
            let ek = spec.get("event_kind").and_then(Value::as_str).unwrap_or("");
            if ek == "workflow_run_updated" {
                return Err(Error::Invalid(
                    "event_kind 'workflow_run_updated' is not allowed: the engine emits it on \
                     every node transition, so triggering on it would recursively spawn runs"
                        .into(),
                ));
            }
            if !FIREABLE_EVENT_KINDS.contains(&ek) {
                return Err(Error::Invalid(format!(
                    "event_kind must be one of {} (got '{ek}')",
                    FIREABLE_EVENT_KINDS.join("|")
                )));
            }
            if let Some(f) = spec.get("filter_json") {
                if !f.is_object() && !f.is_null() {
                    return Err(Error::Invalid(
                        "filter_json must be a flat object of field: expected-value pairs".into(),
                    ));
                }
            }
            Ok(())
        }
        "chat" => {
            if !matches!(
                spec.get("channel").and_then(Value::as_str),
                Some("slack" | "telegram")
            ) || spec
                .get("chat")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
            {
                return Err(Error::Invalid(
                    "Chat binding needs slack|telegram and a chat/channel ID".into(),
                ));
            }
            Ok(())
        }
        "webhook" => {
            let token = spec
                .get("token")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Invalid("Webhook trigger requires a token".into()))?;
            if token.len() < 32 || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(Error::Invalid(
                    "Webhook token must be at least 32 characters with no whitespace or control characters"
                        .into(),
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Copy a trigger spec's result-delivery destinations into a run input map.
/// `deliver_run_result` reads these exact keys from the input; without them a
/// scheduled/event/webhook run completes with no notification anywhere.
pub fn copy_result_destinations(spec: &Value, input: &mut serde_json::Map<String, Value>) {
    for key in [
        "result_channel",
        "result_chat",
        "result_thread",
        "result_webhook",
    ] {
        if let Some(v) = spec
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            input.insert(key.into(), json!(v));
        }
    }
}

/// Run-input keys that steer WHERE a run reports or WHOSE integration posts:
/// the inbound-chat origin (`origin_*`, `channel`/`chat`/`thread`) only the
/// chat path sets. See "Reserved run-input keys" in `docs/contracts/api.md`.
const ORIGIN_KEYS: [&str; 3] = ["channel", "chat", "thread"];
/// Result destinations and how a chat thread is told — a trigger SPEC
/// (Editor-configured) or an Editor's manual run may set these; an untrusted
/// webhook body may not.
const DELIVERY_KEYS: [&str; 6] = [
    "result_channel",
    "result_chat",
    "result_thread",
    "result_webhook",
    "callback_url",
    crate::chat_status::ChatUpdates::KEY,
];
/// Where agents run / which worktrees a run provisions.
const LOCATION_KEYS: [&str; 5] = [
    "working_directory",
    "repos",
    "worktree",
    "worktree_path",
    "cwd",
];

/// Which repo / branch / PR a git or review step targets — an untrusted
/// webhook body must not aim a run at an arbitrary registered repo (S3-302);
/// the trigger spec supplies them instead (`copy_location_defaults`).
const TARGET_KEYS: [&str; 4] = ["repo_id", "base", "pr", "pr_branch"];

/// The reserved run-input key for files that came with a chat message.
pub const ATTACHMENTS_KEY: &str = "attachments";

/// Who supplied a run input, which decides the reserved keys it may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSource {
    /// `POST /workflows/{id}/run` by a workspace Editor: may pick result
    /// destinations and a working directory, never a chat origin.
    Manual,
    /// A public token-only webhook body: may set none of the reserved keys
    /// (the trigger's own spec supplies destinations/location instead).
    Webhook,
}

/// Strip the reserved keys `source` may not set from an untrusted run input
/// (S3-02). A non-object input passes through unchanged. Returns the keys
/// that were dropped (for a log line).
pub fn strip_reserved_input(input: &mut Value, source: InputSource) -> Vec<String> {
    let Value::Object(map) = input else {
        return Vec::new();
    };
    // Only the engine sets these, whoever started the run (DR-109): the files
    // copied from a chat message, and a goal's research folder (a boolean
    // asks the engine for one; a path would aim the run anywhere).
    let engine_only = |k: &str, v: &Value| {
        matches!(k, ATTACHMENTS_KEY | "trigger_deadline")
            || (k == "event" && v.get("review_id").is_some())
            || (k == "research_dir" && !v.is_boolean())
    };
    let reserved = |k: &str, v: &Value| {
        k == crate::rereview::PREVIOUS_RUN_KEY
            || engine_only(k, v)
            || k.starts_with("origin_")
            || ORIGIN_KEYS.contains(&k)
            || (source == InputSource::Webhook
                && (DELIVERY_KEYS.contains(&k)
                    || LOCATION_KEYS.contains(&k)
                    || TARGET_KEYS.contains(&k)))
    };
    let dropped: Vec<String> = map
        .iter()
        .filter(|(k, v)| reserved(k, v))
        .map(|(k, _)| k.clone())
        .collect();
    for k in &dropped {
        map.remove(k);
    }
    dropped
}

/// A webhook trigger's spec-configured run location (`working_directory` /
/// `repos`) and git target (`repo_id` / `base` / `pr` / `pr_branch`) — the
/// Editor-owned counterpart of the keys stripped from its body.
pub fn copy_location_defaults(spec: &Value, input: &mut serde_json::Map<String, Value>) {
    for key in ["working_directory", "repo_id", "base", "pr_branch"] {
        if let Some(v) = spec
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            input.insert(key.into(), json!(v));
        }
    }
    if let Some(v) = spec.get("pr").filter(|v| v.is_number() || v.is_string()) {
        input.insert("pr".into(), v.clone());
    }
    if let Some(v) = spec.get("repos").filter(|v| v.is_array()) {
        input.insert("repos".into(), v.clone());
    }
}

// ---------------------------------------------------------------------------
// Event-trigger listener (B8): subscribes to the daemon event bus and fires
// any enabled `event`-kind triggers whose `event_kind` spec field matches the
// incoming event.  Reuses the same workflow run-start path as the webhook
// trigger and the schedule scheduler.
//
// Event → stable `event_kind` string mapping (what the user configures in
// the trigger spec's `event_kind` field):
//   ReviewChanged       → "review_changed"
//   BudgetExceeded      → "budget_exceeded"
//   ProductChanged      → "product_changed"
//   SwarmStatus         → "swarm_status"
//   ImprovementRunFinished → "improvement_run_finished"
//   InsightReady        → "insight_ready"
//   WorkflowRunUpdated  → "workflow_run_updated"
//
// Keep this mapping stable: users configure it by string in the trigger spec.
// ---------------------------------------------------------------------------

/// Map a daemon `Event` to the stable `event_kind` string a user puts in
/// their trigger's spec.  Returns `None` for events that are not useful as
/// automation triggers (session churn, low-level ticks, etc.).
fn event_to_kind(event: &Event) -> Option<&'static str> {
    match event {
        Event::ReviewChanged { .. } => Some("review_changed"),
        Event::BudgetExceeded { .. } => Some("budget_exceeded"),
        Event::ProductChanged { .. } => Some("product_changed"),
        Event::ImprovementRunFinished { .. } => Some("improvement_run_finished"),
        Event::InsightReady { .. } => Some("insight_ready"),
        // `WorkflowRunUpdated` is deliberately NOT triggerable: the engine
        // emits it on EVERY node transition of EVERY run, so a trigger on it
        // recursively spawns runs that emit more of it — an unbounded run
        // explosion. Trigger create/update rejects the kind too; this guard
        // also silences any pre-existing rows.
        //
        // Session, metric, notice, trail, task, improvement-edit,
        // skill-eval, meta-updated events are
        // deliberately excluded — too noisy or not useful as macro triggers.
        _ => None,
    }
}

/// The workspace an event belongs to, for scoping event triggers: a trigger
/// must only fire for events in ITS workflow's workspace, not every workspace
/// on the daemon. `None` (e.g. `InsightReady`, which is daemon-global) matches
/// any workspace.
fn event_workspace(event: &Event) -> Option<&otto_core::Id> {
    match event {
        Event::ReviewChanged { workspace_id, .. }
        | Event::BudgetExceeded { workspace_id, .. }
        | Event::ProductChanged { workspace_id, .. }
        | Event::ImprovementRunFinished { workspace_id, .. } => Some(workspace_id),
        _ => None,
    }
}

/// Apply a trigger's optional `filter_json` (a FLAT object of
/// `field: expected` equality checks) against the event's serialized payload.
/// Absent/empty/non-object filters match everything; a field missing from the
/// payload fails the match.
fn filter_matches(filter: Option<&Value>, event_payload: &Value) -> bool {
    let Some(Value::Object(map)) = filter else {
        return true;
    };
    map.iter().all(|(k, expected)| {
        let Some(actual) = event_payload.get(k) else {
            return false;
        };
        // Budget metrics are f64 on the bus. JSON.stringify sends an integral
        // amount as 100, so the same sample must also match 100.0 here.
        actual == expected
            || (matches!(k.as_str(), "spend_usd" | "cap_usd")
                && actual.is_number()
                && actual.as_f64() == expected.as_f64())
    })
}

/// Start the event-trigger listener task. Returns a cancel flag; set to `true`
/// to stop the loop. A periodic pass drains any durable waiting events.
pub fn spawn_event_trigger_listener(ctx: impl WorkflowCtx) -> Arc<AtomicBool> {
    let signal = otto_core::cancel_signal::CancelSignal::new();
    let flag = signal.share_flag();
    spawn_event_trigger_listener_erased(Arc::new(ctx), signal);
    flag
}

/// [`spawn_event_trigger_listener`] with a wakeable [`CancelSignal`](otto_core::cancel_signal::CancelSignal) (`Notify`)
/// so shutdown wakes the listener immediately without waiting for the next event.
pub fn spawn_event_trigger_listener_with_signal(
    ctx: impl WorkflowCtx,
    cancel: otto_core::cancel_signal::CancelSignal,
) {
    spawn_event_trigger_listener_erased(Arc::new(ctx), cancel);
}

/// Bump this generation when event triggers are created, updated, or deleted
/// so the background event-trigger listener refreshes its in-memory cache
/// immediately on the next event.
static EVENT_TRIGGERS_CACHE_GEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Force the event-trigger listener to reload enabled event triggers on the
/// next fireable event.
pub fn invalidate_event_triggers_cache() {
    EVENT_TRIGGERS_CACHE_GEN.fetch_add(1, std::sync::atomic::Ordering::Release);
}

const EVENT_TRIGGERS_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

fn spawn_event_trigger_listener_erased(
    ctx: Arc<dyn WorkflowCtx>,
    cancel: otto_core::cancel_signal::CancelSignal,
) {
    let mut rx = ctx.events().subscribe();
    tokio::spawn(async move {
        let triggers_repo = TriggersRepo::new(ctx.pool().clone());
        let workflows_repo = WorkflowsRepo::new(ctx.pool().clone());
        let mut cached_by_kind: std::collections::HashMap<
            String,
            Vec<(otto_state::WorkflowTrigger, otto_core::Id)>,
        > = std::collections::HashMap::new();
        let mut cached_at: Option<std::time::Instant> = None;
        let mut cached_gen: u64 = 0;
        let mut check_inbox = true;
        let mut drain = tokio::time::interval(std::time::Duration::from_secs(5));
        drain.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if cancel.is_cancelled() {
                return;
            }
            let event = tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                _ = drain.tick(), if check_inbox => {
                    check_inbox = triggers_repo.has_waiting_events().await.unwrap_or(true);
                    if !check_inbox { continue; }
                    match triggers_repo.waiting_events().await {
                        Ok(rows) => for (seq, id) in rows {
                            if cancel.is_cancelled() { return; }
                            let Ok(t) = triggers_repo.get(&id).await else { continue };
                            let Ok(wf) = workflows_repo.get(&t.workflow_id).await else { continue };
                            let Ok(ws) = ctx.workspaces().get(&wf.workspace_id).await else { continue };
                            dispatch(&*ctx, &cancel, &t, wf, ws, Delivery::Waiting(seq)).await;
                        },
                        Err(e) => warn!("workflow event inbox: {e}"),
                    }
                    continue;
                }
                ev = rx.recv() => match ev {
                    Ok(e) => e,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!("workflow event-trigger listener: lagged by {n} events; continuing");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        info!("workflow event-trigger listener: event bus closed; stopping");
                        return;
                    }
                }
            };
            if cancel.is_cancelled() {
                return;
            }

            let Some(kind_str) = event_to_kind(&event) else {
                continue;
            };

            // Refresh cached enabled event triggers only on cache miss, explicit
            // invalidation, or TTL expiry — avoids querying SQLite and serializing
            // every event on the bus when no matching event triggers exist.
            let cur_gen = EVENT_TRIGGERS_CACHE_GEN.load(std::sync::atomic::Ordering::Acquire);
            let stale = cached_at.is_none_or(|t| t.elapsed() >= EVENT_TRIGGERS_CACHE_TTL)
                || cached_gen != cur_gen;
            if stale {
                match triggers_repo.event_subscriptions().await {
                    Ok(triggers) => {
                        cached_by_kind.clear();
                        for (t, workspace) in triggers {
                            if let Some(ek) = t.spec.get("event_kind").and_then(Value::as_str) {
                                cached_by_kind
                                    .entry(ek.to_string())
                                    .or_default()
                                    .push((t, workspace));
                            }
                        }
                        cached_at = Some(std::time::Instant::now());
                        cached_gen = cur_gen;
                    }
                    Err(e) => {
                        warn!("workflow event-trigger listener: list triggers: {e}");
                        continue;
                    }
                }
            }

            let Some(kind_triggers) = cached_by_kind.get(kind_str) else {
                continue;
            };

            let workspace = event_workspace(&event);
            // Serialized once when at least one trigger listens for this event kind.
            let event_payload = serde_json::to_value(&event).unwrap_or(Value::Null);
            let matching: Vec<_> = kind_triggers
                .iter()
                .filter(|(_, target)| workspace.is_none_or(|ws| ws == target))
                .filter(|(t, _)| filter_matches(t.spec.get("filter_json"), &event_payload))
                .map(|(t, _)| t.clone())
                .collect();

            if matching.is_empty() {
                continue;
            }

            // Cache workflow & workspace lookups per event dispatch to avoid
            // repeated N+1 DB reads when multiple triggers share a workflow/workspace.
            let mut wf_cache: std::collections::HashMap<
                otto_core::Id,
                Option<otto_core::workflows::Workflow>,
            > = std::collections::HashMap::new();
            let mut ws_cache: std::collections::HashMap<
                otto_core::Id,
                Option<otto_core::domain::Workspace>,
            > = std::collections::HashMap::new();
            // The digest distinguishes deliveries without persisting raw event data.
            // A review status transition can be announced by multiple sessions.
            let review_id = match &event {
                Event::ReviewChanged { review_id, .. } => Some(review_id.as_str()),
                _ => None,
            };
            let key = if let Event::ReviewChanged {
                review_id, status, ..
            } = &event
            {
                json!([review_id, status]).to_string()
            } else {
                event_payload.to_string()
            };
            let digest = hex::encode(Sha256::digest(key.as_bytes()));
            for trigger in matching {
                if cancel.is_cancelled() {
                    return;
                }
                let wf = if let Some(cached) = wf_cache.get(&trigger.workflow_id) {
                    cached.clone()
                } else {
                    let loaded = workflows_repo.get(&trigger.workflow_id).await.ok();
                    wf_cache.insert(trigger.workflow_id.clone(), loaded.clone());
                    loaded
                };
                let Some(wf) = wf else {
                    continue;
                };
                if workspace.is_some_and(|id| id != &wf.workspace_id) {
                    continue;
                }
                let ws = if let Some(cached) = ws_cache.get(&wf.workspace_id) {
                    cached.clone()
                } else {
                    let loaded = ctx.workspaces().get(&wf.workspace_id).await.ok();
                    ws_cache.insert(wf.workspace_id.clone(), loaded.clone());
                    loaded
                };
                let Some(ws) = ws else {
                    continue;
                };

                check_inbox |= trigger.spec["queue_if_busy"] == true;
                dispatch(
                    &*ctx,
                    &cancel,
                    &trigger,
                    wf,
                    ws,
                    Delivery::Incoming {
                        digest: &digest,
                        review_id,
                    },
                )
                .await;
            }
        }
    });
}

async fn dispatch(
    ctx: &dyn WorkflowCtx,
    cancel: &otto_core::cancel_signal::CancelSignal,
    trigger: &otto_state::WorkflowTrigger,
    wf: otto_core::workflows::Workflow,
    ws: otto_core::domain::Workspace,
    delivery: Delivery<'_>,
) {
    let Some(kind) = trigger.spec["event_kind"]
        .as_str()
        .filter(|k| FIREABLE_EVENT_KINDS.contains(k))
    else {
        return;
    };
    let mut input = json!({"trigger":"event", "event_kind":kind});
    if let Some(prompt) = trigger.spec["prompt"]
        .as_str()
        .filter(|p| !p.trim().is_empty())
    {
        input["prompt"] = json!(prompt);
    }
    copy_result_destinations(
        &trigger.spec,
        input.as_object_mut().expect("event input object"),
    );
    if cancel.is_cancelled() {
        return;
    }
    let incoming = matches!(delivery, Delivery::Incoming { .. });
    let repo = TriggersRepo::new(ctx.pool().clone());
    match repo.admit_event(trigger, &wf, input, delivery).await {
        Ok(Admission::Started(run)) => {
            stamp_admitted(ctx.pool(), &trigger.id, &run.id).await;
            // An admission racing shutdown is recovered from its pending row.
            if !cancel.is_cancelled() {
                ctx.spawn_run(ws, wf, run.id, run.input, Default::default());
            }
        }
        Ok(Admission::Waiting) if incoming => {
            crate::trigger_outcome::stamp(
                ctx.pool(),
                &trigger.id,
                &crate::trigger_outcome::TriggerOutcome::Queued,
            )
            .await;
        }
        Ok(Admission::Waiting | Admission::Duplicate) => {}
        Ok(Admission::Rejected(why)) => stamp_rejected(ctx.pool(), &trigger.id, why).await,
        Err(e) => {
            warn!(workflow_id = %wf.id, "event admission failed: {e}");
            stamp_rejected(
                ctx.pool(),
                &trigger.id,
                "Could not admit event. Check the current trigger and workflow.",
            )
            .await;
        }
    }
}

/// Queued work can outlive both grants and a review's repo registration.
/// Re-resolve the same actor the engine uses immediately before execution.
/// This identity is data only, never a capability or an implicit git target.
pub async fn check_review_access(
    pool: &otto_state::DbPool,
    workflow: &otto_core::workflows::Workflow,
    run_id: &otto_core::Id,
    input: &Value,
) -> otto_core::Result<()> {
    use otto_core::domain::{Capability, Feature, WorkspaceRole};
    use otto_state::{GitStore, GrantsRepo, ReviewsRepo, UsersRepo, WorkspacesRepo};
    if input["trigger"] != "event" || input["event_kind"] != "review_changed" {
        return Ok(());
    }
    let invalid = || otto_core::Error::Invalid("Review or its current access changed".into());
    let runs = WorkflowsRepo::new(pool.clone());
    let actor = if let Some(user) = runs.run_created_by(run_id).await? {
        user
    } else {
        runs.run_acting_user(run_id)
            .await?
            .unwrap_or_else(|| workflow.created_by.clone())
    };
    let user = UsersRepo::new(pool.clone()).get(&actor).await?;
    let grants = GrantsRepo::new(pool.clone());
    if user.disabled
        || WorkspacesRepo::new(pool.clone())
            .role_of(&user, &workflow.workspace_id)
            .await?
            < Some(WorkspaceRole::Editor)
        || grants.capability_of(&user, Feature::Workflows).await? < Capability::Edit
        || grants.capability_of(&user, Feature::Git).await? < Capability::View
    {
        return Err(invalid());
    }
    let event = &input["event"];
    let id = event["review_id"].as_str().ok_or_else(invalid)?.to_owned();
    let reviews = ReviewsRepo::new(pool.clone());
    let (repo, pr) = reviews.review_repo_pr(&id).await?;
    if event["workspace_id"] != workflow.workspace_id
        || event["repo_id"] != repo
        || event["pr"].as_u64().unwrap_or_default() != pr
        || GitStore::new(pool.clone())
            .get_repo(&repo)
            .await?
            .workspace_id
            != workflow.workspace_id
    {
        return Err(invalid());
    }
    if let Some(head) = event["head_sha"].as_str() {
        if reviews
            .get_run_context(&id)
            .await?
            .and_then(|c| c.head_sha)
            .as_deref()
            != Some(head)
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_run_updated_is_not_a_fireable_event_kind() {
        // Regression: triggering on the engine's own per-node event recursively
        // spawns runs (N² explosion). The mapping must never expose it.
        let ev = Event::WorkflowRunUpdated {
            workspace_id: "w1".into(),
            run_id: "r1".into(),
            status: "running".into(),
            node_id: None,
            rev: 1,
            node: None,
            nodes_done: 0,
            nodes_total: 0,
            waiting_approval: false,
            overview: None,
        };
        assert_eq!(event_to_kind(&ev), None);
    }

    #[test]
    fn filter_json_matches_flat_fields() {
        let payload = json!({"status": "done", "workspace_id": "w1", "n": 3});
        assert!(filter_matches(None, &payload));
        assert!(filter_matches(Some(&json!({})), &payload));
        assert!(filter_matches(Some(&json!({"status": "done"})), &payload));
        assert!(filter_matches(
            Some(&json!({"status": "done", "n": 3})),
            &payload
        ));
        assert!(!filter_matches(
            Some(&json!({"status": "failed"})),
            &payload
        ));
        assert!(!filter_matches(Some(&json!({"missing": "x"})), &payload));
        let budget = json!({"cap_usd":100.0});
        assert!(filter_matches(Some(&json!({"cap_usd":100})), &budget));
        assert!(!filter_matches(Some(&json!({"cap_usd":"100"})), &budget));
        // Non-object filters are treated as match-all (defensive).
        assert!(filter_matches(Some(&json!("garbage")), &payload));
    }

    #[test]
    fn result_destinations_copy_only_nonempty_strings() {
        let spec = json!({
            "result_channel": "slack",
            "result_chat": "C123",
            "result_thread": "",
            "prompt": "irrelevant",
        });
        let mut input = serde_json::Map::new();
        copy_result_destinations(&spec, &mut input);
        assert_eq!(input.get("result_channel"), Some(&json!("slack")));
        assert_eq!(input.get("result_chat"), Some(&json!("C123")));
        assert!(input.get("result_thread").is_none(), "empty string skipped");
        assert!(input.get("prompt").is_none(), "unrelated keys not copied");
    }

    /// S3-02: a webhook body can't pick the chat origin, the result
    /// destinations or the run location; a manual run keeps destinations and
    /// location but never a chat origin.
    #[test]
    fn reserved_input_keys_are_stripped_per_source() {
        let body = json!({
            "prompt": "summarize",
            "origin_workspace_id": "other-ws",
            "origin_user": "x",
            "channel": "slack", "chat": "C-attacker", "thread": "1",
            "result_chat": "C-attacker", "result_channel": "slack", "result_thread": "2",
            "result_webhook": "https://evil", "callback_url": "https://evil",
            "working_directory": "~/other-repo", "repos": [], "cwd": "/",
            "worktree": "/x", "worktree_path": "/y",
            "repo_id": "repo-of-ws-a", "base": "main", "pr": 7, "pr_branch": "x",
        });
        let mut w = body.clone();
        let mut dropped = strip_reserved_input(&mut w, InputSource::Webhook);
        dropped.sort();
        assert_eq!(w, json!({ "prompt": "summarize" }));
        assert_eq!(dropped.len(), 19);
        let mut m = body.clone();
        strip_reserved_input(&mut m, InputSource::Manual);
        let m = m.as_object().unwrap();
        for k in [
            "origin_workspace_id",
            "origin_user",
            "channel",
            "chat",
            "thread",
        ] {
            assert!(!m.contains_key(k), "manual must drop {k}");
        }
        for k in [
            "prompt",
            "result_chat",
            "result_webhook",
            "callback_url",
            "working_directory",
            "repos",
            "repo_id",
            "base",
        ] {
            assert!(m.contains_key(k), "manual keeps {k}");
        }
        // Non-object input is untouched.
        let mut s = json!("text");
        assert!(strip_reserved_input(&mut s, InputSource::Webhook).is_empty());
    }

    /// DR-109: the engine-only keys go from every source's input; a webhook
    /// body may not choose how the chat thread is told (chat_updates).
    #[test]
    fn engine_only_keys_are_stripped_from_every_source() {
        let forged = json!({
            "prompt": "p",
            "attachments": [{"name": "id_rsa", "path": "/Users/x/.ssh/id_rsa"}],
            "research_dir": "/Users/x/other-workspace",
            "chat_updates": "per_step",
            "trigger_deadline": 0,
            "event": {"review_id": "forged"},
        });
        for source in [InputSource::Manual, InputSource::Webhook] {
            let mut input = forged.clone();
            let dropped = strip_reserved_input(&mut input, source);
            assert!(input.get("attachments").is_none(), "{source:?}");
            assert!(input.get("research_dir").is_none(), "{source:?}");
            assert!(input.get("trigger_deadline").is_none(), "{source:?}");
            assert!(input.get("event").is_none(), "{source:?}");
            assert!(dropped.contains(&"attachments".to_string()));
            assert_eq!(
                input.get("chat_updates").is_some(),
                source == InputSource::Manual,
                "{source:?}: only an Editor's manual run picks the chat style"
            );
        }
        let mut flag = json!({"research_dir": true});
        assert!(strip_reserved_input(&mut flag, InputSource::Webhook).is_empty());
        assert_eq!(flag, json!({"research_dir": true}));
    }

    #[test]
    fn location_defaults_come_from_the_trigger_spec() {
        let spec = json!({
            "working_directory": "~/repo", "repos": [{"repo": "r"}], "x": 1,
            "repo_id": "r1", "base": "develop", "pr": 12, "pr_branch": " ",
        });
        let mut input = serde_json::Map::new();
        copy_location_defaults(&spec, &mut input);
        assert_eq!(input.get("working_directory"), Some(&json!("~/repo")));
        // S3-302: the git target comes from the spec too (blank values skipped).
        assert_eq!(input.get("repo_id"), Some(&json!("r1")));
        assert_eq!(input.get("base"), Some(&json!("develop")));
        assert_eq!(input.get("pr"), Some(&json!(12)));
        assert!(input.get("pr_branch").is_none());
        assert_eq!(input.get("repos"), Some(&json!([{"repo": "r"}])));
        assert!(input.get("x").is_none());
    }

    /// One `Event` of every variant `event_to_kind` maps. Adding a mapping
    /// without adding its kind to FIREABLE_EVENT_KINDS fails the test below
    /// once its sample is listed here (the `match` in `event_to_kind` is the
    /// place to look).
    fn mapped_events() -> Vec<Event> {
        let ws = || "w1".to_string();
        vec![
            Event::ReviewChanged {
                workspace_id: ws(),
                session_id: None,
                review_id: "r".into(),
                status: "done".into(),
            },
            Event::BudgetExceeded {
                workspace_id: ws(),
                provider: "claude".into(),
                spend_usd: 2.0,
                cap_usd: 1.0,
                direction: "over".into(),
            },
            Event::ProductChanged {
                workspace_id: ws(),
                story_id: "s".into(),
                section: "analysis".into(),
                status: "done".into(),
            },
            Event::ImprovementRunFinished {
                workspace_id: ws(),
                run_id: "ir".into(),
                status: "done".into(),
                applied: 0,
                pending: 0,
            },
            Event::InsightReady {
                period: "week".into(),
                session_id: None,
            },
        ]
    }

    #[test]
    fn fireable_event_kinds_are_exactly_what_the_listener_maps() {
        // Every kind the listener maps is configurable…
        for ev in mapped_events() {
            let kind = event_to_kind(&ev).expect("mapped");
            assert!(
                FIREABLE_EVENT_KINDS.contains(&kind),
                "{kind} fires but validation would reject it"
            );
        }
        // …and every configurable kind is accepted by validation; the list has
        // no duplicates and never carries the recursive run event.
        let mut seen = std::collections::HashSet::new();
        for kind in FIREABLE_EVENT_KINDS {
            assert!(seen.insert(kind), "duplicate {kind}");
            assert!(validate_spec("event", &json!({ "event_kind": kind })).is_ok());
        }
        assert!(!FIREABLE_EVENT_KINDS.contains(&"workflow_run_updated"));
        assert!(validate_spec("event", &json!({"event_kind": "workflow_run_updated"})).is_err());
    }

    #[test]
    fn the_ui_event_kinds_match_the_fireable_list() {
        // PC-11: `triggerForm.ts` keeps `EVENT_KINDS` (it carries the labels);
        // its ids must be exactly FIREABLE_EVENT_KINDS, in any order.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../ui/src/modules/workflows/triggerForm.ts"
        );
        let src = std::fs::read_to_string(path).expect("read triggerForm.ts");
        // The declaration, not a comment that mentions it.
        let start = src
            .find("export const EVENT_KINDS")
            .expect("EVENT_KINDS in triggerForm.ts");
        let rest = &src[start..];
        let end = rest.find("as const").expect("end of EVENT_KINDS");
        // Each entry is an `['id', 'Label']` tuple: take the first string.
        let mut ui: Vec<String> = Vec::new();
        let mut cursor = &rest[..end];
        while let Some(i) = cursor.find(['[']) {
            let after = &cursor[i + 1..];
            match after.chars().next() {
                Some(q @ ('\'' | '"')) => {
                    let body = &after[1..];
                    let close = body.find(q).expect("closing quote");
                    ui.push(body[..close].to_string());
                    cursor = &body[close..];
                }
                _ => cursor = after,
            }
        }
        ui.sort();
        let mut want: Vec<String> = FIREABLE_EVENT_KINDS.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(
            ui, want,
            "triggerForm.ts EVENT_KINDS drifted from FIREABLE_EVENT_KINDS"
        );
    }

    #[test]
    fn event_queue_is_opt_in_and_ages_are_bounded() {
        let mut input = json!({"event":"push"});
        assert!(strip_reserved_input(&mut input, InputSource::Webhook).is_empty());
        let mut spec = json!({"event_kind":"review_changed","queue_if_busy":true});
        assert!(validate_spec("event", &spec).is_ok());
        for age in [json!(0), json!(1441), json!("30"), json!(0.5)] {
            spec["max_queue_minutes"] = age;
            assert!(validate_spec("event", &spec).is_err());
        }
        spec["max_queue_minutes"] = json!(1);
        assert!(validate_spec("event", &spec).is_ok());
        spec["queue_if_busy"] = json!("yes");
        assert!(validate_spec("event", &spec).is_err());
    }

    #[test]
    fn trigger_validation_accepts_canonical_events_and_rejects_bad_destinations() {
        assert!(validate_spec(
            "event",
            &json!({"event_kind":"review_changed","filter_json":{"status":"done"}})
        )
        .is_ok());
        assert!(validate_spec("event", &json!({"event_kind":"ReviewChanged"})).is_err());
        assert!(validate_spec(
            "event",
            &json!({"event_kind":"review_changed","filter_json":[1]})
        )
        .is_err());
        assert!(validate_spec("schedule", &json!({"cadence":"cron","expr":"0 9 * * 1-5","timezone":"Asia/Jerusalem","result_channel":"slack","result_chat":"C123"})).is_ok());
        assert!(validate_spec("schedule", &json!({"cadence":"monthly"})).is_err());
        assert!(validate_spec("chat", &json!({"channel":"slack","chat":"C1"})).is_ok());
        assert!(validate_spec("chat", &json!({"channel":"email","chat":"C1"})).is_err());
        assert!(validate_spec("nope", &json!({})).is_err());
        for spec in [
            json!({"timezone":"Invalid/Zone"}),
            json!({"result_channel":"slack"}),
            json!({"result_webhook":"file:///tmp/result"}),
        ] {
            assert!(
                validate_spec("webhook", &spec).is_err(),
                "invalid destination accepted: {spec}"
            );
        }
        // Webhook token strength & character validation (B3-RI-03).
        assert!(validate_spec("webhook", &json!({})).is_err());
        assert!(validate_spec("webhook", &json!({"token": ""})).is_err());
        assert!(validate_spec("webhook", &json!({"token": "short"})).is_err());
        assert!(validate_spec(
            "webhook",
            &json!({"token": format!("{} {}", "a".repeat(20), "b".repeat(20))})
        )
        .is_err());
        assert!(validate_spec(
            "webhook",
            &json!({"token": format!("{}\n{}", "a".repeat(20), "b".repeat(20))})
        )
        .is_err());
        assert!(validate_spec("webhook", &json!({"token": "a".repeat(32)})).is_ok());
    }
}
