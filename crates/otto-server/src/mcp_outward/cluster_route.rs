//! API calls that leave through a Kubernetes cluster. An agent may send one only
//! where it could have called `k8s_pod_http` itself: the same tool switch, token
//! scope, agent rules and auto-approve rules. (Cluster access, namespace limits
//! and the production rule are checked again when the forward opens.)

use super::*;
use crate::personal_agent_policy::{evaluate_with, AgentGate};

const TOOL: &str = "k8s_pod_http";

/// The pod calls an API call amounts to; empty when no cluster is involved.
#[derive(Default)]
pub(super) struct Through {
    calls: Vec<Value>,
    /// An agent rule wants a person to decide.
    pub forced: Option<(String, &'static str)>,
}

pub(super) async fn check(
    ctx: &ServerCtx,
    auth: &AuthContext,
    short: &str,
    args: &Value,
    enabled: &[String],
    session: Option<&otto_core::domain::Session>,
) -> Result<Through, String> {
    let mut through = Through::default();
    // Every other tool pays nothing for this check.
    if !matches!(short, "api_execute" | "api_run_automation") {
        return Ok(through);
    }
    let Some(ws) = args.get("workspace_id").and_then(Value::as_str) else {
        return Ok(through);
    };
    let actor = &auth.effective_user.id;
    let repo = otto_apiclient::engine::ApiClientCtx::repo_for(ctx, actor)
        .await
        .map_err(|e| e.public_message())?;
    let routes = otto_apiclient::engine::governed_routes(&repo, &ws.to_string(), short, args).await;
    if routes.is_empty() {
        return Ok(through);
    }
    let managed = auth.managed_session_id.is_some();
    let on = outward_enabled(&ctx.pool).await;
    if !mcp_tool_enabled_for_token(auth.mcp_internal || managed, managed, on, enabled, TOOL) {
        return Err(format!(
            "this request goes through a Kubernetes cluster, and {TOOL} is not enabled on the Otto MCP server"
        ));
    }
    if let Some(reason) = (auth.mcp_scope.as_ref()).and_then(|s| s.deny_reason(TOOL, true, None)) {
        return Err(format!(
            "the request goes through a Kubernetes cluster: {reason}"
        ));
    }
    for route in routes {
        let call = json!({"cluster_id": route.cluster_id, "namespace": route.namespace,
            "workload": {"kind": route.kind, "name": route.name}, "port": route.port});
        match evaluate_with(ctx, auth, TOOL, &call, session).await.0 {
            AgentGate::Deny(reason) => return Err(reason),
            AgentGate::ForceApproval { reason, risk } => through.forced = Some((reason, risk)),
            AgentGate::Pass => {}
        }
        through.calls.push(call);
    }
    Ok(through)
}

/// Whether the operator's rules auto-approve every pod call behind this one.
pub(super) async fn auto_approved(ctx: &ServerCtx, auth: &AuthContext, through: &Through) -> bool {
    for call in &through.calls {
        let rule = crate::mcp_auto_approve::resolve_for_call(ctx, auth, TOOL, None, call).await;
        if rule.0.is_none() {
            return false;
        }
    }
    true
}
