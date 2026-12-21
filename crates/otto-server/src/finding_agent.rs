//! Openable agent sessions for fixing findings in isolated worktrees.
//! The review engine owns worktree provisioning, verification, and stamping.
//! Keep the existing public entry points for callers of this module.

use otto_core::api::CreateSessionReq;
use otto_core::domain::SessionKind;

use crate::state::ServerCtx;

pub use otto_review::finding_agent::{
    evaluate_baseline_revision, judge_verify, judge_verify_verdict, provision_worktree,
    provision_worktree_at, resolve_verify_checkout, FixWorktreeTarget, VerifyCheckout,
    VerifyVerdict,
};
pub use otto_review::fix_stamp::*;

/// Spawn an openable agent session in `cwd` running `provider`, inject `prompt`
/// after the TUI settles (the handoff pattern). Best-effort: returns the session
/// id on success, `None` on any failure (the action still records its intent).
#[allow(clippy::too_many_arguments)]
pub async fn spawn_session(
    ctx: &ServerCtx,
    workspace_id: &str,
    user_id: &str,
    provider: &str,
    cwd: &str,
    finding_id: &str,
    action: &str,
    prompt: String,
) -> Option<String> {
    let ws = ctx.workspaces.get(&workspace_id.to_string()).await.ok()?;
    let meta = serde_json::json!({
        "source": "finding",
        "finding_id": finding_id,
        "action": action,
    });
    let req = CreateSessionReq {
        kind: SessionKind::Agent,
        provider: Some(provider.to_string()),
        title: None,
        cwd: Some(cwd.to_string()),
        connection_id: None,
        model: None,
        meta: Some(meta),
    };
    let session = match ctx
        .manager
        .create(&ws, &user_id.to_string(), req, None)
        .await
    {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("finding agent: create session ({action}): {e}");
            return None;
        }
    };
    let sid = session.id.clone();
    // Inject the prompt through the shared submit path: wait for the TUI to
    // draw, paste, confirm the paste echoed, then Enter. A blind paste 1.5 s
    // after spawn landed before a cold CLI had drawn its input box, so the
    // fix/verify/regression agent sat idle with no prompt.
    let manager = ctx.manager.clone();
    let sid_for_task = sid.clone();
    otto_core::supervise::spawn_boxed(async move {
        if !otto_sessions::submit::submit_prompt(&manager, &sid_for_task, &prompt).await {
            tracing::warn!(
                "finding agent: session {sid_for_task} never drew its TUI; prompt not sent"
            );
        }
    });
    Some(sid)
}
