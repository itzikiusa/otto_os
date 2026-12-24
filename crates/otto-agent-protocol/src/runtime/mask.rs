//! In-place secret masking over [`RuntimeEventBody`] without JSON
//! `to_value` / `from_value` round-tripping.

use otto_core::agent_runtime::{ProviderFailure, QuestionAnswer, RuntimeEventBody, TurnItemKind};

/// `body` with every occurrence of each secret replaced by a mask in place.
/// Fast-paths when no secret substring matches (zero allocations).
pub(super) fn mask_secrets(mut body: RuntimeEventBody, secrets: &[String]) -> RuntimeEventBody {
    match &mut body {
        RuntimeEventBody::ProviderSessionUpdated { provider_session } => {
            mask_str(&mut provider_session.cwd, secrets);
            mask_opt(&mut provider_session.model, secrets);
            mask_opt(&mut provider_session.last_error, secrets);
            mask_opt(&mut provider_session.title, secrets);
            if let Some(thread) = provider_session.thread.as_mut() {
                mask_val(thread, secrets);
            }
            for t in &mut provider_session.background_tasks {
                mask_str(&mut t.label, secrets);
                mask_opt(&mut t.stop_error, secrets);
            }
        }
        RuntimeEventBody::ProviderThreadUpdated { provider_thread } => {
            mask_opt(&mut provider_thread.native_thread_id, secrets);
            if let Some(goal) = &mut provider_thread.goal {
                mask_str(&mut goal.objective, secrets);
                mask_str(&mut goal.status, secrets);
            }
        }
        RuntimeEventBody::ProviderTurnUpdated { provider_turn } => {
            mask_opt(&mut provider_turn.model, secrets);
            mask_opt(&mut provider_turn.effort, secrets);
        }
        RuntimeEventBody::TurnItemUpdated { turn_item } => {
            mask_opt(&mut turn_item.title, secrets);
            mask_opt(&mut turn_item.error, secrets);
            match &mut turn_item.kind {
                TurnItemKind::UserMessage { text, attachments } => {
                    mask_str(text, secrets);
                    for a in attachments {
                        mask_opt(&mut a.name, secrets);
                    }
                }
                TurnItemKind::AssistantMessage { text, .. }
                | TurnItemKind::Reasoning { text, .. } => mask_str(text, secrets),
                TurnItemKind::TodoList {
                    steps, explanation, ..
                } => {
                    mask_opt(explanation, secrets);
                    for s in steps {
                        mask_str(&mut s.text, secrets);
                    }
                }
                TurnItemKind::FileChange {
                    file_name,
                    diff_str,
                    old_str,
                    new_str,
                } => {
                    mask_str(file_name, secrets);
                    mask_opt(diff_str, secrets);
                    mask_opt(old_str, secrets);
                    mask_opt(new_str, secrets);
                }
                TurnItemKind::CommandExecution { input, output, .. } => {
                    mask_str(input, secrets);
                    mask_opt(output, secrets);
                }
                TurnItemKind::DynamicTool {
                    tool_name,
                    input,
                    output,
                    image_files,
                    ..
                } => {
                    mask_str(tool_name, secrets);
                    mask_val(input, secrets);
                    mask_opt(output, secrets);
                    for f in image_files {
                        mask_str(f, secrets);
                    }
                }
                TurnItemKind::WebSearch { patterns } => {
                    for p in patterns {
                        mask_str(p, secrets);
                    }
                }
                TurnItemKind::ApprovalRequest {
                    prompt,
                    reason,
                    options,
                    ..
                } => {
                    mask_opt(prompt, secrets);
                    mask_opt(reason, secrets);
                    for o in options {
                        mask_str(&mut o.label, secrets);
                    }
                }
                TurnItemKind::SessionBoundary { handoff } => {
                    if let Some(h) = handoff.as_mut() {
                        mask_str(&mut h.text, secrets);
                    }
                }
                TurnItemKind::SystemNotice {
                    message,
                    task_settlement,
                } => {
                    mask_str(message, secrets);
                    if let Some(ts) = task_settlement.as_mut() {
                        mask_str(&mut ts.label, secrets);
                    }
                }
                TurnItemKind::Subagent {
                    tool_name,
                    description,
                    subagent_type,
                    prompt,
                    output,
                    last_tool,
                    ..
                } => {
                    mask_str(tool_name, secrets);
                    mask_opt(description, secrets);
                    mask_opt(subagent_type, secrets);
                    mask_opt(prompt, secrets);
                    mask_opt(output, secrets);
                    mask_opt(last_tool, secrets);
                }
                TurnItemKind::Error { failure } => mask_failure(failure, secrets),
            }
        }
        RuntimeEventBody::RuntimeRequestUpdated { runtime_request } => {
            mask_opt(&mut runtime_request.question_title, secrets);
            for q in &mut runtime_request.questions {
                mask_str(&mut q.prompt, secrets);
                mask_str(&mut q.header, secrets);
                mask_opt(&mut q.open_url, secrets);
                for o in &mut q.options {
                    mask_str(&mut o.value, secrets);
                    mask_str(&mut o.label, secrets);
                    mask_opt(&mut o.description, secrets);
                }
            }
            if let Some(answers) = runtime_request.answers.as_mut() {
                for a in answers {
                    match a {
                        QuestionAnswer::Single { value, .. } => mask_str(value, secrets),
                        QuestionAnswer::Multi { values, .. } => {
                            for v in values {
                                mask_str(v, secrets);
                            }
                        }
                        QuestionAnswer::Text { text, .. } => mask_str(text, secrets),
                    }
                }
            }
        }
        RuntimeEventBody::PlanUpdated { plan } => {
            mask_opt(&mut plan.explanation, secrets);
            for s in &mut plan.steps {
                mask_str(&mut s.text, secrets);
            }
        }
        RuntimeEventBody::QueueUpdated { queued_prompts } => {
            for q in queued_prompts {
                mask_str(&mut q.text, secrets);
                mask_opt(&mut q.error, secrets);
            }
        }
        RuntimeEventBody::CommandsUpdated { commands } => {
            for c in commands {
                mask_str(&mut c.name, secrets);
                mask_str(&mut c.description, secrets);
                mask_opt(&mut c.hint, secrets);
            }
        }
        RuntimeEventBody::McpServersUpdated { mcp_servers } => {
            for s in mcp_servers {
                mask_str(&mut s.name, secrets);
                mask_opt(&mut s.reason, secrets);
            }
        }
        RuntimeEventBody::CommandOutputDelta { chunk, .. } => mask_str(chunk, secrets),
        RuntimeEventBody::TurnTerminal {
            failure, reason, ..
        } => {
            if let Some(f) = failure.as_mut() {
                mask_failure(f, secrets);
            }
            mask_opt(reason, secrets);
        }
        RuntimeEventBody::SessionClosed | RuntimeEventBody::SessionDeleted => {}
    }
    body
}

pub(super) fn mask_str(s: &mut String, secrets: &[String]) {
    for secret in secrets {
        if !secret.is_empty() && s.contains(secret.as_str()) {
            *s = s.replace(secret.as_str(), "••••••");
        }
    }
}

pub(super) fn mask_opt(s: &mut Option<String>, secrets: &[String]) {
    if let Some(v) = s.as_mut() {
        mask_str(v, secrets);
    }
}

fn mask_val(v: &mut serde_json::Value, secrets: &[String]) {
    match v {
        serde_json::Value::String(s) => mask_str(s, secrets),
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| mask_val(x, secrets)),
        serde_json::Value::Object(o) => o.values_mut().for_each(|x| mask_val(x, secrets)),
        _ => {}
    }
}

fn mask_failure(f: &mut ProviderFailure, secrets: &[String]) {
    mask_str(&mut f.class, secrets);
    mask_str(&mut f.message, secrets);
    mask_opt(&mut f.code, secrets);
}
