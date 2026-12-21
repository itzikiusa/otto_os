//! Convert activity-trail entries into usage events.
use crate::UsageEvent;
use otto_core::{workref::WorkRef, Id};
use serde_json::Value;

/// Map a session's activity-trail entry to a usage row, mining token counts /
/// model / cost from the entry's `detail` payload when present. Returns `None`
/// for noise (task-tracker churn, human notes). This is the automatic path —
/// every meaningful agent action becomes a usage event (with tokens when the
/// provider reports them, otherwise an activity count).
///
/// The optional `work` reference is flattened into the work-graph attribution
/// columns (B1). Pass `None` or `Some(&WorkRef::default())` for sessions that
/// have no work attribution.
pub fn trail_to_usage(
    workspace_id: &Id,
    session_id: &Id,
    provider: &str,
    event: &otto_core::domain::TrailEvent,
) -> Option<UsageEvent> {
    trail_to_usage_with_work(workspace_id, session_id, provider, event, None)
}

/// Like [`trail_to_usage`] but stamps work-graph dims from `work` when provided.
/// Callers that have the session's `WorkRef` in scope should prefer this.
pub fn trail_to_usage_with_work(
    workspace_id: &Id,
    session_id: &Id,
    provider: &str,
    event: &otto_core::domain::TrailEvent,
    work: Option<&WorkRef>,
) -> Option<UsageEvent> {
    use otto_core::domain::TrailKind;

    let kind = match event.kind {
        TrailKind::Prompt => "prompt",
        TrailKind::Command => "command",
        TrailKind::Skill => "skill",
        TrailKind::Tool => "tool",
        TrailKind::File => "file",
        TrailKind::Web => "web",
        TrailKind::Session => "session",
        TrailKind::Other => "other",
        // Task-tracker updates and human notes aren't agent "usage".
        TrailKind::Task | TrailKind::Note => return None,
    };

    let detail = event.detail.as_ref();
    let usage = detail.and_then(|d| d.get("usage"));
    let num = |obj: Option<&Value>, key: &str| -> u64 {
        obj.and_then(|o| o.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let input = num(usage, "input_tokens");
    let output = num(usage, "output_tokens");
    let cache_read = num(usage, "cache_read_input_tokens").max(num(usage, "cache_read_tokens"));
    let cache_write =
        num(usage, "cache_creation_input_tokens").max(num(usage, "cache_write_tokens"));
    let model = detail
        .and_then(|d| d.get("model"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reported = detail
        .and_then(|d| d.get("cost_usd"))
        .and_then(Value::as_f64)
        .filter(|c| c.is_finite() && *c >= 0.0);
    let measured = input > 0 || output > 0 || cache_read > 0 || cache_write > 0;
    let hour = num(
        usage.and_then(|u| u.get("cache_creation")),
        "ephemeral_1h_input_tokens",
    )
    .min(cache_write);
    let cost = reported.unwrap_or_else(|| {
        crate::estimate_cost_with_1h(&model, input, output, cache_read, cache_write, hour)
    });

    // Flatten work-ref dims (empty when no work ref supplied).
    let empty = WorkRef::default();
    let wr = work.unwrap_or(&empty);
    let dims = wr.dimensions();
    let dim_val = |key: &str| -> String {
        dims.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };

    Some(UsageEvent {
        ts: None,
        workspace_id: workspace_id.clone(),
        session_id: session_id.clone(),
        provider: provider.to_string(),
        price_basis: crate::price_basis(&model, reported, measured).into(),
        priced_as_of: if reported.is_none() && measured {
            crate::PRICED_AS_OF.into()
        } else {
            String::new()
        },
        cache_write_1h_tokens: hour,
        model,
        kind: kind.to_string(),
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        cost_usd: cost,
        duration_ms: 0,
        repo_id: dim_val("repo_id"),
        branch: dim_val("branch"),
        pr_number: dim_val("pr_number"),
        story_id: dim_val("story_id"),
        swarm_task_id: dim_val("swarm_task_id"),
        workflow_id: dim_val("workflow_id"),
        channel: dim_val("channel"),
        review_id: dim_val("review_id"),
        origin: dim_val("origin"),
        ..Default::default()
    })
}
