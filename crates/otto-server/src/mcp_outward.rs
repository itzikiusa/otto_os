//! "Otto as an MCP server" — the OUTWARD surface. External agents (Claude Code,
//! Copilot, …) connect to `ottod mcp-server` over stdio with a **restricted**
//! `kind='mcp'` token and call the `otto.*` tools. Every call funnels
//! through `POST /mcp/otto-tools/invoke` (the only route that token may reach —
//! see feature_guard, design §14 F1), which governs (enabled? allowlisted?
//! dangerous→approval?), audits (`mcp_call_log`, direction='inbound'), then
//! executes the capability **as the token's user** by self-calling the real
//! endpoint with a short-lived ephemeral token — so each tool reuses its
//! endpoint's native RBAC (no privilege escalation). It also hosts the live-agent
//! **gateway** (`/mcp/gateway/*`).
//!
//! The state-free half — the tool catalog + policy lists, `route_for` and the
//! self-call executor, the reference/pin tables — lives in
//! [`otto_mcp::outward`] and is re-exported here; this module keeps only the
//! glue that needs [`ServerCtx`] (settings, approvals, audit, ref lookups).

pub mod rest;
use otto_mcp::code_mode::native;
use otto_mcp::outward::settings::*;
use rest::REST;
mod workflow;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::Json;
use otto_core::api::CreateMcpTokenReq;
use otto_core::auth::{AuthContext, McpScope};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_mcp::governance::{self, Approval};
use otto_mcp::{auto_approve as aa, canonical_hash, InvokeCtx};
use otto_rbac::AuthRepo;
use otto_state::{NewApproval, NewCallLog, SettingsRepo};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{CurrentAuthContext, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::mcp_auto_approve::slack;
use crate::state::ServerCtx;

use otto_assistant::personal_agent_admin::approval_detail as admin_detail;
use otto_assistant::personal_agent_admin::governed_call_is_person_only;
pub use otto_mcp::outward::*;

/// The longest a governed call may wait on a person (a thread's agent waits
/// this long for the answer given in its attention dock).
const MAX_WAIT_SECS: u64 = otto_core::mcp_budgets::GOVERNED_WAIT_SECS;

// ===========================================================================
// POST /mcp/otto-tools/invoke  (the governed choke point for every otto.* tool)
// ===========================================================================

#[derive(Deserialize)]
pub struct OttoInvokeReq {
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub wait_seconds: Option<u64>,
    #[serde(default)]
    pub profile: Option<String>,
}

pub async fn otto_tools_invoke(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: axum::http::HeaderMap,
    untimed: Option<axum::Extension<crate::telemetry::UntimedMark>>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    Json(req): Json<OttoInvokeReq>,
) -> ApiResult<Json<Value>> {
    // `wait_session` parks up to ~14 min: not an operation latency (S9-304).
    if let Some(axum::Extension(mark)) = &untimed {
        if crate::telemetry::long_poll_tool(&req.tool) {
            mark.mark();
        }
    }
    let client = ctx
        .mcp
        .register_bridge_client(&headers, &auth, crate::ui_bridge::calling_session(&auth))
        .await;

    enforce_invoke_profile(&ctx.pool, &q, req.profile.as_deref(), &req.tool).await?;
    let mut env = governed_invoke(
        &ctx,
        &auth,
        &req.tool,
        &req.arguments,
        req.dry_run,
        req.wait_seconds,
        q.get("mode").is_some_and(|m| m == "code"),
    )
    .await?;
    ctx.mcp
        .record_bridge_invocation(client, &req.tool, &env)
        .await;
    let bare = req.tool.strip_prefix("otto.").unwrap_or(&req.tool);
    // perf2/10-mcp R4: a UI tool's reply carries the calling session's UI
    // grant AFTER the call (it may just have been allowed or revoked), so the
    // stdio bridge re-lists from this field instead of a second request to
    // `GET /mcp/otto-server/enabled`.
    if crate::ui_commands::is_ui_tool(bare) {
        if let (Some(sid), Some(obj)) = (
            crate::ui_bridge::calling_session(&auth),
            env.as_object_mut(),
        ) {
            let granted = crate::ui_bridge::caller_granted(&ctx, sid).await;
            obj.insert("ui_granted".into(), json!(granted));
        }
    }
    Ok(Json(env))
}

/// The governed choke point for every `otto.*` tool call, shared by the bespoke
/// `POST /mcp/otto-tools/invoke` endpoint AND the MCP HTTP transport's
/// `tools/call`. It enforces — in order — the **per-token scope** (multi-token
/// access control), the global enable + per-tool allow-list, dangerous→approval,
/// dry-run, then executes the capability AS `auth.effective_user` (native RBAC
/// reused via an ephemeral self-call) and audits the whole thing.
///
/// Returns the governed envelope `Value` (`{decision, executed, content, …}`).
// A Threads thread asking to open a session gets a linked thread instead.
async fn in_thread(ctx: &ServerCtx, auth: &AuthContext, tool: &str) -> bool {
    match crate::ui_bridge::calling_session(auth) {
        Some(s) if tool.ends_with("open_session") => ctx.agent_runtime.get(s).await.is_ok(),
        _ => false,
    }
}

pub(crate) async fn governed_invoke(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    arguments: &Value,
    dry_run: bool,
    wait_seconds: Option<u64>,
    code_mode: bool,
) -> ApiResult<Value> {
    let user = &auth.effective_user;
    let aliased =
        otto_mcp::outward::thread_alias(tool, arguments, in_thread(ctx, auth, tool).await);
    let (tool, arguments) = aliased
        .as_ref()
        .map_or((tool, arguments), |(t, a)| (t.as_str(), a));
    let short = tool.strip_prefix("otto.").unwrap_or(tool).to_string();
    // Vault calls may omit `workspace_id` (vaults are a global library) —
    // resolve the effective workspace up front so the token's workspace pin,
    // the audit record, and the approval args-hash all see the same scoped
    // arguments.
    let filled = fill_vault_workspace(ctx, auth, &short, arguments)
        .await
        .map_err(ApiError)?;
    let arguments = filled.as_ref().unwrap_or(arguments);
    // `pr_number` / `number` aliases and stringified integers settle into the
    // one canonical spelling each route reads, before anything hashes them.
    let normalized = normalize_args(&short, arguments);
    let arguments = normalized.as_ref().unwrap_or(arguments);
    let mut audit = NewCallLog {
        tool: tool.to_string(),
        direction: "inbound".into(),
        server_name: Some("otto".into()),
        caller_user_id: Some(user.id.clone()),
        caller_kind: Some("mcp_server".into()),
        args_redacted_json: otto_core::redact::redact_json(arguments).value.to_string(),
        // The agent session behind an Otto-minted credential, so the audit
        // can be split per agent (and scoped to its workspace below).
        caller_session_id: crate::ui_bridge::calling_session(auth).cloned(),
        ..Default::default()
    };
    // The calling session's workspace: the audit row's workspace when the
    // call itself names none, so the row is scoped to a workspace (and never
    // falls into the NULL-workspace bucket every MCP viewer could read).
    // The calling session's row, read ONCE per call: its workspace here, and
    // the personal-agent policy below (which used to read it again).
    let calling_session = match &audit.caller_session_id {
        Some(sid) => ctx.manager.get(sid).await.ok(),
        None => None,
    };
    let session_ws = match &calling_session {
        Some(s) => Some(s.workspace_id.clone()),
        // Structured sessions live outside the PTY table. Reuse the binding
        // that the feature guard and personal-agent policy also consult.
        None => crate::agent_refs::caller_session_ws(ctx, auth).await,
    };
    audit.workspace_id = arguments
        .get("workspace_id")
        .and_then(Value::as_str)
        .filter(|w| crate::agent_refs::looks_like_id(w))
        .map(str::to_string)
        .or_else(|| session_ws.clone());

    // PER-TOKEN SCOPE (multi-token access control). A `kind='mcp'` token carries an
    // [`McpScope`]; a NULL column resolved to the unrestricted scope, so legacy
    // tokens are unaffected. Normal (session/api) tokens have `mcp_scope == None`
    // and are bounded only by the global enable + the user's own RBAC below. This
    // is the gate that makes different tokens / users have different accesses, and
    // it is identical for the HTTP transport and the legacy stdio path.
    if let Some(scope) = &auth.mcp_scope {
        let mutating = tool_is_mutating(&short);
        // A workspace NAME is resolved below and the pin re-checked on the
        // resolved id (`pin_verdict`); only a literal id is comparable here.
        let ws_arg = arguments
            .get("workspace_id")
            .and_then(Value::as_str)
            .filter(|w| crate::agent_refs::looks_like_id(w));
        if let Some(reason) = scope.deny_reason(&short, mutating, ws_arg) {
            return Ok(deny_audit(ctx, &mut audit, &format!("token scope: {reason}")).await);
        }
    }

    let outward_on = outward_enabled(&ctx.pool).await;
    let api = short.starts_with("rest_");
    let native_approval = native::approval(&short);
    let enabled = if native_approval.is_some() {
        if !code_mode
            || auth.mcp_scope.is_some()
            || !native::enabled(&ctx.pool).await?.contains(&short)
        {
            return Ok(deny_audit(ctx, &mut audit, "Session tool not available").await);
        }
        vec![short.clone()]
    } else if api {
        if !code_mode || !REST.visible(&ctx.pool, auth).await.contains(&short) {
            return Ok(deny_audit(
                ctx,
                &mut audit,
                "REST operation not available to this client",
            )
            .await);
        }
        if let Err(e) = REST.validate(&short, arguments) {
            return Ok(unresolved_audit(ctx, &mut audit, &e).await);
        }
        vec![short.clone()]
    } else {
        enabled_tools(&ctx.pool).await
    };
    let is_ui = crate::ui_commands::is_ui_tool(&short);
    // An Otto session skips the outward switch (outside clients'), never the enable list.
    let managed = auth.managed_session_id.is_some();
    // A session's native irreversible writers reach the governed path even
    // when not ticked in the catalog (see `NATIVE_SESSION_WRITERS`).
    let native_writer = managed && NATIVE_SESSION_WRITERS.contains(&short.as_str());
    if !mcp_tool_enabled_for_token(
        !api && (auth.mcp_internal || native_writer),
        managed,
        outward_on,
        &enabled,
        &short,
    ) {
        let reason = if outward_on || managed {
            "this tool is not enabled on the Otto MCP server"
        } else {
            "the Otto MCP server is disabled"
        };
        return Ok(deny_audit(ctx, &mut audit, reason).await);
    }

    // PERSONAL-AGENT POLICY (crate::personal_agent_policy): a read-only agent
    // session (proactive / read-only schedule) is refused every mutating tool
    // and send; an agent's enforceable custom rules deny or force approval; and
    // an account / credential / sharing action ALWAYS needs a human approval —
    // no auto-approve rule or token write grant skips it. Right after the
    // enable gate and BEFORE reference resolution (like the scope check, a
    // refused call never resolves anything); rules and the sensitive check
    // read the caller's own arguments (the names it typed, e.g. `prod-api`).
    let (agent_gate, calling_agent) = crate::personal_agent_policy::evaluate_with(
        ctx,
        auth,
        &short,
        arguments,
        calling_session.as_ref(),
    )
    .await;
    if let crate::personal_agent_policy::AgentGate::Deny(reason) = &agent_gate {
        return Ok(deny_audit(ctx, &mut audit, reason).await);
    }
    // S8-305: an agent's governed self-call carries its own session binding,
    // so a person-only target refuses it. Deciding an improvement edit is
    // therefore ALWAYS a person's call for a non-human caller: force the
    // approval (never covered by an auto-approve rule or a token grant), and
    // only the approved call replays as that person (`SelfCallAs` below).
    // Same for a typed confirm, an outward routine / task, … (`governed_call_is_person_only`).
    let person_only_by_agent = !crate::ui_bridge::is_human(auth)
        && governed_call_is_person_only(ctx, &short, arguments).await;
    let forced_approval = REST
        .approval(&short)
        .or(native_approval.clone())
        .or_else(|| forced_approval_for(&agent_gate, person_only_by_agent, &short));

    // Git tools take a FRIENDLY repo reference (name / path / remote, or none
    // → the calling session's repo), resolved across every workspace the
    // caller can read. Deliberately AFTER the scope + enable gates above, so a
    // token that may not call this tool never learns the repo directory from a
    // resolution error. Like `fill_vault_workspace`, the resolved arguments
    // (canonical `repo_id` + the repo's own `workspace_id`) replace the
    // caller's for everything below — audit, approval scope, args-hash (so a
    // name and an id for the same repo reuse one approval), and execution.
    let repo_fill = match fill_repo_ref(ctx, auth, &short, arguments).await {
        Ok(fill) => fill,
        Err(Error::Forbidden(reason)) => {
            return Ok(deny_audit(ctx, &mut audit, &reason).await);
        }
        Err(e) => return Ok(unresolved_audit(ctx, &mut audit, &e).await),
    };
    let repo_label = repo_fill.as_ref().and_then(|f| f.label.clone());
    let arguments = repo_fill.as_ref().map_or(arguments, |f| &f.args);

    // Every OTHER friendly reference — a workspace / workflow / connection /
    // swarm / scheduled-task / cluster / account / vault / artifact NAME, a
    // Jira key for a story, a Confluence page URL, a Jira transition name —
    // resolved the same way (`agent_refs`: across every workspace the caller
    // can read, as the caller, candidates listed on a miss), plus the owning
    // workspace of an id-only object for a workspace-pinned token. Same
    // placement and contract as the repo fill: after the scope + enable gates,
    // and the resolved arguments replace the caller's for everything below.
    let ref_fill = match fill_refs(ctx, auth, &short, arguments, forced_approval.is_some()).await {
        Ok(fill) => fill,
        Err(Error::Forbidden(reason)) => {
            return Ok(deny_audit(ctx, &mut audit, &reason).await);
        }
        Err(e) => return Ok(unresolved_audit(ctx, &mut audit, &e).await),
    };
    let arguments = ref_fill.as_ref().unwrap_or(arguments);
    // Design calls carry the ARTIFACT's workspace (never a caller-supplied
    // one), so a workspace-pinned token, the audit row and the approval scope
    // all see where the call really lands.
    let design_filled = fill_design_workspace(ctx, &short, arguments).await;
    let arguments = design_filled.as_ref().unwrap_or(arguments);
    if repo_fill.is_some() || ref_fill.is_some() || design_filled.is_some() {
        audit.args_redacted_json = otto_core::redact::redact_json(arguments).value.to_string();
    }
    // The workspace pin, re-checked against the RESOLVED arguments — the
    // workspace a named object, a repo or an artifact actually lives in. A
    // pinned token calling a tool whose workspace Otto cannot establish is
    // denied (fail closed) rather than let through unchecked.
    if let Some(scope) = &auth.mcp_scope {
        if let Some(reason) = pin_verdict(scope, &short, arguments) {
            return Ok(deny_audit(ctx, &mut audit, &reason).await);
        }
    }

    let edit = if short == "update_workflow" {
        match workflow::prepare(ctx, user, arguments).await {
            Ok(edit) => Some(edit),
            Err(Error::Forbidden(reason)) => return Ok(deny_audit(ctx, &mut audit, &reason).await),
            Err(e) => return Ok(unresolved_audit(ctx, &mut audit, &e).await),
        }
    } else {
        None
    };
    let dangerous = edit.as_ref().is_none_or(|e| e.save)
        && DANGEROUS.contains(&short.as_str())
        && !otto_mcp::outward::jenkins::is_preview(&short, arguments);
    // A `kind='mcp'` token carrying an EXPLICIT write grant (`allow_writes`) has
    // already cleared this decision at issue time: someone deliberately minted a
    // read+write token for this caller. Re-prompting per call asks the same
    // question twice and strands automation (a workflow step posting 21 review
    // comments filed 21 approvals and posted none). The scope check above still
    // runs first, so a read-only token, a tool outside the token's allowed set,
    // or a workspace-pinned mismatch is denied outright rather than reaching here.
    // Session/api callers have `mcp_scope == None` — no explicit grant, so they
    // stay gated. Governed by `mcp_trust_token_write_grant` for operators who
    // want the belt-and-braces prompt back. Calls remain audited either way.
    // The CI actions that act outward as the person (`GOVERNED_AS_PERSON`: an
    // Argo CD sync / rollback, a Jenkins build / abort / input answer — a
    // production deploy among them) are not covered by a grant: each asks
    // unless an auto-approve rule covers that call.
    let token_write_grant = auth
        .mcp_scope
        .as_ref()
        .is_some_and(|scope| scope.allow_writes)
        && !GOVERNED_AS_PERSON.contains(&short.as_str())
        && trust_token_write_grant(&ctx.pool).await;
    let slack = match slack::bind_call(ctx, auth, &short, arguments, &mut audit).await {
        Ok(resolved) => resolved,
        Err(Error::Forbidden(reason)) => return Ok(deny_audit(ctx, &mut audit, &reason).await),
        Err(e) => return Ok(unresolved_audit(ctx, &mut audit, &e).await),
    };
    let arguments = slack.as_ref().map_or(arguments, |s| &s.write.arguments);
    let (identity_gate, personal_rule) = identity_gate(
        ctx,
        auth,
        &short,
        arguments,
        person_only_by_agent,
        &agent_gate,
    )
    .await;
    let args_hash = canonical_hash(arguments);
    // The DECISION workspace (auto-approve scope, approval card, audit) is
    // established server-side, never taken from a caller's say-so: by here a
    // `workspace_id` is either one the executor consumes (the self-call's
    // own RBAC checks it) or one resolution filled in / verified (a repo, an
    // artifact, a vault, a workspace-scoped object looked up within it, a
    // probed id-only object). Global-row tools and the unverifiable ones
    // ignore the argument entirely, so a caller-sent value there would only
    // pick which workspace's rules apply — it is dropped.
    let ws = if pin_global(&short) || PIN_UNVERIFIABLE.contains(&short.as_str()) {
        None
    } else {
        arguments
            .get("workspace_id")
            .and_then(Value::as_str)
            .filter(|w| !w.is_empty())
            .map(str::to_string)
    };
    // The RESOLVED workspace (a named object / repo / artifact's own) wins.
    // A probed tool's caller-sent `workspace_id` was dropped by `fill_refs`
    // (the executor never reads it), so it must not survive as the audit
    // row's workspace either.
    match ws.clone().or_else(|| session_ws.clone()) {
        Some(w) => audit.workspace_id = Some(w),
        None if PIN_PROBES.iter().any(|(t, ..)| *t == short) => audit.workspace_id = None,
        None => {}
    }
    // The decision tail — the dangerous gate (an operator's auto-approve rule
    // may clear it, never a forced approval), the human approval, dry-run and
    // the fail-closed audit insert — is the shared stage runner, with this
    // entry point's stage set (`otto_mcp::governance::OTTO_TOOLS`).
    let mut stages = OttoStages {
        ctx,
        auth,
        tool,
        short: &short,
        arguments,
        slack: slack.as_ref(),
        approval_explanation: None,
        ws: ws.as_deref(),
        args_hash: &args_hash,
        audit,
        repo_label: repo_label.as_deref(),
        workflow_detail: edit.as_ref().filter(|e| e.save).map(|e| e.detail()),
        forced_approval: forced_approval.as_ref(),
        calling_agent: calling_agent.as_ref(),
        wait_seconds,
        dangerous,
        token_write_grant,
        auto_rule: personal_rule,
    };
    let (audit_id, decision) =
        match governance::run(governance::OTTO_TOOLS, &mut stages, dry_run).await? {
            governance::Verdict::Done(envelope) => return Ok(envelope),
            governance::Verdict::Execute { row, decision } => (row, decision),
        };
    let auto_approved_by = stages.auto_rule.as_ref().map(aa::envelope_ref);
    // Armed until a finalize below runs: a call dropped mid-flight (the
    // client cancelled or timed out on `/mcp/http`, the bridge gave up) used
    // to leave its row `allowed`, `ok=0`, with no error, forever.
    let pending_audit = otto_mcp::PendingAuditRow::new(ctx.mcp.call_log(), audit_id);

    let started = std::time::Instant::now();
    // An internal per-session MCP credential carries an immutable session
    // binding; for the room tools it OVERRIDES any client-supplied session_id
    // so a bound token can only ever speak as its own session's agent. The
    // room tools bind ANY agent-session credential (an Otto-issued API token
    // carries only `managed_session_id`): without it such a session could
    // omit `session_id` and post as the human, or read a room it is not a
    // member of. The route then refuses a session that is not a room-member
    // personal agent.
    let bound = bound_arguments(auth, &short, arguments);
    let arguments = bound.as_ref().unwrap_or(arguments);
    // Agent UI control: routed to the session owner's Otto window by the
    // bridge (session-bound, grant-gated, target-picked), not a self-call —
    // it needs `auth`'s session binding, which `execute_otto_tool` discards.
    if is_ui {
        return Ok(dispatch_ui_call(
            &stages,
            arguments,
            calling_session.as_ref(),
            pending_audit,
            started,
        )
        .await);
    }
    let result = if native_approval.is_some() {
        // This row records the authorization. The bridge uses the original
        // session credential and records the actual native result via CP26a.
        if decision == governance::Decision::Approved
            && native::enabled(&ctx.pool).await?.contains(&short)
        {
            Ok(json!({"authorized":short}))
        } else {
            Err(Error::Forbidden(
                "Session tool disabled or missing approval".into(),
            ))
        }
    } else if api {
        // Even a valid approval cannot outlive a revoked operation switch.
        if decision != governance::Decision::Approved
            || !REST.visible(&ctx.pool, auth).await.contains(&short)
            || (!managed && !outward_enabled(&ctx.pool).await)
        {
            Err(Error::Forbidden(
                "REST permission or approval unavailable".into(),
            ))
        } else {
            execute_otto_tool(ctx, user, &short, arguments, self_call_binding(auth)).await
        }
    } else if let Some(edit) = edit {
        edit.execute(ctx, user, decision).await
    } else {
        execute_decided(
            ctx,
            auth,
            &short,
            arguments,
            decision,
            identity_gate,
            session_ws.as_deref(),
        )
        .await
    };
    Ok(pending_audit
        .finish_outward(result, started, auto_approved_by.as_ref())
        .await)
}

/// Apply structured turn transitions as the runtime publishes them, before
/// any UI command can arrive for that turn. The runtime supplies the owner.
pub(crate) fn observe_runtime_turn(
    guard: &otto_mcp::ui_control_guard::UiControlGuard,
    event: &otto_core::event::Event,
) {
    use otto_core::agent_runtime::RuntimeEventBody;
    let otto_core::event::Event::AgentRuntimeEvent {
        owner_id,
        session_id,
        event,
        ..
    } = event
    else {
        return;
    };
    let RuntimeEventBody::ProviderTurnUpdated { provider_turn } = &event.body else {
        return;
    };
    if provider_turn.status.is_terminal() {
        if guard
            .active_turn_for_session_for_owner(owner_id, session_id)
            .as_deref()
            == Some(provider_turn.id.as_str())
        {
            guard.clear_session_turn_for_owner(owner_id, session_id);
        }
    } else {
        guard.set_session_turn_for_owner(owner_id, session_id, &provider_turn.id);
    }
}

/// Announce the focus change before dispatch and close the matching intent
/// and audit entry for each bridge outcome.
async fn dispatch_ui_call(
    stages: &OttoStages<'_>,
    arguments: &Value,
    calling_session: Option<&otto_core::domain::Session>,
    pending_audit: otto_mcp::PendingAuditRow,
    started: std::time::Instant,
) -> Value {
    let (ctx, auth, tool, short) = (stages.ctx, stages.auth, stages.tool, stages.short);
    let sid = crate::ui_bridge::calling_session(auth)
        .map(String::as_str)
        .unwrap_or("anonymous-ui-session");
    // The turn belongs to the runtime. An extra argument cannot retag
    // activity under a different turn in the owner's audit trail.
    let mut intent_arguments;
    let intent_args = if arguments.get("turn_id").is_some() {
        intent_arguments = arguments.clone();
        if let Some(obj) = intent_arguments.as_object_mut() {
            obj.remove("turn_id");
        }
        &intent_arguments
    } else {
        arguments
    };
    let intent = ctx.mcp.ui_control().begin_session_intent_for_owner(
        &auth.effective_user.id,
        sid,
        calling_session,
        tool,
        short,
        intent_args,
    );
    if !intent.executed {
        pending_audit
            .finish_error(&format!("{}: {}", intent.decision, intent.reason), started)
            .await;
        return ui_error_envelope(&intent.decision, &intent.reason);
    }
    match crate::ui_bridge::run(ctx, auth, short, arguments).await {
        Ok(value) => {
            ctx.mcp.ui_control().finish_pane_intent_for_owner(
                &auth.effective_user.id,
                &intent.intent_id,
                true,
                Some("allowed"),
                None,
            );
            pending_audit.finish_outward(Ok(value), started, None).await
        }
        Err(e) => {
            let msg = otto_core::redact::redact_text(&e.message).value;
            ctx.mcp.ui_control().finish_pane_intent_for_owner(
                &auth.effective_user.id,
                &intent.intent_id,
                false,
                Some(&e.code),
                Some(&msg),
            );
            pending_audit
                .finish_error(&format!("{}: {msg}", e.code), started)
                .await;
            ui_error_envelope(&e.code, &msg)
        }
    }
}

fn bound_arguments(auth: &AuthContext, short: &str, arguments: &Value) -> Option<Value> {
    let binds = matches!(short, "room_post" | "room_read")
        || short.starts_with("thread_")
        || short.starts_with("personal_agent_")
        || is_agent_own_tool(short);
    let bound_session = crate::ui_bridge::calling_session(auth).filter(|_| binds);
    match bound_session.map(String::as_str) {
        Some(sid) => {
            let mut a = arguments.clone();
            if let Some(o) = a.as_object_mut() {
                o.insert("session_id".into(), json!(sid));
            }
            Some(a)
        }
        _ => None,
    }
}
fn forced_approval_for(
    agent_gate: &crate::personal_agent_policy::AgentGate,
    person_only_by_agent: bool,
    short: &str,
) -> Option<(String, &'static str)> {
    match agent_gate {
        crate::personal_agent_policy::AgentGate::ForceApproval { reason, risk } => {
            Some((reason.clone(), *risk))
        }
        _ if person_only_by_agent => Some((
            otto_mcp::outward::person_only_reason(short).to_string(),
            // Keep the sensitive gate even when ordinary approvals are off.
            // A personal Slack grant is checked after binding the recipient.
            "sensitive",
        )),
        _ => None,
    }
}

#[derive(PartialEq)]
enum IdentityGate {
    None,
    Approval,
    SlackGrant,
}

/// A person's explicit grant for their own Slack account and channel
/// can satisfy only the identity gate, never a personal-agent policy.
async fn identity_gate(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
    person_only: bool,
    policy: &crate::personal_agent_policy::AgentGate,
) -> (IdentityGate, Option<otto_state::McpAutoApproveRule>) {
    if !person_only {
        return (IdentityGate::None, None);
    }
    if matches!(policy, crate::personal_agent_policy::AgentGate::Pass) {
        if let Some(rule) = slack::personal_rule(ctx, auth, tool, args).await {
            return (IdentityGate::SlackGrant, Some(rule));
        }
    }
    (IdentityGate::Approval, None)
}

/// Run a call the governance stages let through: a cross-workspace list tool
/// reads the `agent_refs` directory; any other tool is the self-call, as
/// the caller or — when a person (or their auto-approve rule) decided THIS
/// call — as the person.
async fn execute_decided(
    ctx: &ServerCtx,
    auth: &AuthContext,
    short: &str,
    arguments: &Value,
    decision: governance::Decision,
    identity_gate: IdentityGate,
    session_ws: Option<&str>,
) -> otto_core::Result<Value> {
    if let Some(kind) = directory_kind(short) {
        // Cross-workspace list tools: the `agent_refs` directory (as the
        // caller, pin applied), not a single-workspace route.
        let ws = arguments
            .get("workspace_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        return crate::agent_refs::directory_json(ctx, auth, kind, ws, session_ws.or(ws)).await;
    }
    // A tool whose route refuses an agent credential
    // (`GOVERNED_AS_PERSON`) runs as the person once a person or
    // their auto-approve rule approved THIS call; ungoverned, it
    // keeps the agent binding and the route refuses it.
    let as_person = GOVERNED_AS_PERSON.contains(&short)
        && matches!(
            decision,
            governance::Decision::Approved | governance::Decision::AutoApproved
        );
    let as_ = if as_person && identity_gate == IdentityGate::None {
        SelfCallAs::Caller(None)
    } else if identity_gate == IdentityGate::None {
        SelfCallAs::Caller(self_call_binding(auth))
    } else if decision == governance::Decision::Approved
        || (identity_gate == IdentityGate::SlackGrant
            && decision == governance::Decision::AutoApproved)
    {
        // The person who approved THIS call (single-use card, bound to
        // the args hash and the requesting session) decided it.
        SelfCallAs::Caller(None)
    } else {
        SelfCallAs::Refused
    };
    match as_ {
        SelfCallAs::Caller(binding) => {
            execute_otto_tool(ctx, &auth.effective_user, short, arguments, binding).await
        }
        SelfCallAs::Refused => Err(Error::Forbidden(format!(
            "{short} needs a person's approval when an agent calls it"
        ))),
    }
}

/// `governed_invoke`'s stage bodies for the shared runner
/// ([`otto_mcp::governance`], stage set `OTTO_TOOLS`): the dangerous gate,
/// the operator's auto-approve rules, the human approval (a bounded wait on
/// one reusable card), dry-run and the fail-closed audit insert. Moved out of
/// `governed_invoke` unchanged; the runner owns their order.
struct OttoStages<'a> {
    ctx: &'a ServerCtx,
    auth: &'a AuthContext,
    /// The full `otto.*` name (approval cards are keyed by it).
    tool: &'a str,
    short: &'a str,
    arguments: &'a Value,
    slack: Option<&'a slack::BoundWrite>,
    approval_explanation: Option<String>,
    /// The decision workspace (auto-approve scope, approval card).
    ws: Option<&'a str>,
    args_hash: &'a str,
    /// The call's audit row, inserted by exactly one terminal stage.
    audit: NewCallLog,
    repo_label: Option<&'a str>,
    workflow_detail: Option<String>,
    forced_approval: Option<&'a (String, &'static str)>,
    calling_agent: Option<&'a crate::personal_agent_policy::CallingAgent>,
    wait_seconds: Option<u64>,
    dangerous: bool,
    token_write_grant: bool,
    /// The auto-approve rule that cleared the gate, if one did.
    auto_rule: Option<otto_state::McpAutoApproveRule>,
}

impl OttoStages<'_> {
    async fn stop_denied(&mut self, reason: &str) -> Approval<Value> {
        Approval::Stop(deny_audit(self.ctx, &mut self.audit, reason).await)
    }
}

#[async_trait::async_trait]
impl governance::Stages for OttoStages<'_> {
    type Outcome = Value;
    type Row = String;
    type Error = ApiError;

    /// Not in `OTTO_TOOLS`; never called.
    async fn policy(&mut self) -> ApiResult<governance::PolicyVerdict> {
        Ok(governance::PolicyVerdict::Allow)
    }

    async fn deny(&mut self, reason: &str) -> ApiResult<Value> {
        Ok(deny_audit(self.ctx, &mut self.audit, reason).await)
    }

    async fn approval_gate(&mut self, _policy_requires: bool) -> governance::ApprovalGate {
        // The gate applies (before any opt-out rule) to a DANGEROUS tool
        // without a trusted token grant, under the global
        // `mcp_require_approval_dangerous`. A forced approval (sensitive
        // action / agent rule) never consults ordinary rules. Only a bound
        // personal Slack grant can already be present at this stage.
        // Writing future instructions requires a decision even with a broad write grant.
        let gate_applies = self.forced_approval.is_none()
            && (self.workflow_detail.is_some()
                || (approval_gated(self.dangerous, false, self.token_write_grant)
                    && require_approval_dangerous(&self.ctx.pool).await));
        governance::ApprovalGate {
            needed: gate_applies || self.forced_approval.is_some(),
            auto_approvable: gate_applies || self.auto_rule.is_some(),
        }
    }

    /// An operator who explicitly auto-approved this tool (or its category)
    /// for this scope — global, the call's workspace, or the calling agent
    /// session — has already made the decision: don't ask a second time.
    /// Opt-in, off by default; irreversible tools need a per-tool rule with
    /// the second toggle. A lookup failure resolves to None ⇒ the call stays
    /// gated (fail closed).
    async fn auto_approve(&mut self) -> bool {
        if self.forced_approval.is_none() {
            (self.auto_rule, self.approval_explanation) =
                crate::mcp_auto_approve::resolve_for_call(
                    self.ctx,
                    self.auth,
                    self.short,
                    self.ws,
                    self.slack.map_or(self.arguments, |s| &s.policy),
                )
                .await;
        }
        if let Some(rule) = &self.auto_rule {
            // Recorded on every terminal row below (dry-run and execution alike).
            self.audit.decision_reason = Some(otto_mcp::auto_approve::audit_reason(rule));
        }
        self.auto_rule.is_some()
    }

    async fn approval(&mut self) -> ApiResult<Approval<Value>> {
        let (ctx, tool) = (self.ctx, self.tool);
        let user_id = &self.auth.effective_user.id;
        match ctx
            .mcp
            .approvals()
            .find_usable_in(
                self.ws,
                None,
                tool,
                self.args_hash,
                Some(user_id),
                // Bound to the requesting session: a sibling agent session
                // of the same owner cannot spend this session's approval.
                Some(self.audit.caller_session_id.as_deref()),
            )
            .await
            .map_err(ApiError)?
        {
            Some(appr_id) => {
                if !ctx
                    .mcp
                    .approvals()
                    .consume(&appr_id)
                    .await
                    .map_err(ApiError)?
                {
                    return Ok(self.stop_denied("approval already used").await);
                }
                self.audit.approval_id = Some(appr_id);
                Ok(Approval::Granted)
            }
            None => {
                // A retry of a call that is still waiting reuses its card
                // (same tool + args + workspace + requester) instead of
                // stacking a duplicate per poll.
                let pending = ctx
                    .mcp
                    .approvals()
                    .find_pending_in(
                        self.ws,
                        None,
                        tool,
                        self.args_hash,
                        user_id,
                        Some(self.audit.caller_session_id.as_deref()),
                    )
                    .await
                    .map_err(ApiError)?;
                let appr_id = match pending {
                    Some(id) => id,
                    None => {
                        let detail = match self.repo_label {
                            // The repo the git-tool resolution already found, by name
                            // ("repo demo (workspace: ws)"), so the approver isn't
                            // judging an opaque id — no second lookup.
                            Some(label) => {
                                let rid = self.arguments["repo_id"].as_str().unwrap_or_default();
                                let base = dangerous_detail(tool, self.arguments);
                                match base
                                    .replace(&format!("repo '{rid}'"), &format!("repo {label}"))
                                {
                                    named if named != base => named,
                                    _ => format!("{base} — repo {label}"),
                                }
                            }
                            // A personal-agent write names exactly what changes.
                            None => match admin_detail(&ctx.pool, tool, self.arguments).await {
                                Some(d) => d,
                                None => detail_with_target(&ctx.pool, tool, self.arguments).await,
                            },
                        };
                        // A saved request's id says nothing: name its method and host.
                        let rid = self.arguments.get("request_id").and_then(Value::as_str);
                        let detail = match (self.short, self.ws, rid) {
                            ("api_execute", Some(ws), Some(rid)) => {
                                // Any workspace's request the caller reaches.
                                let repo =
                                    otto_apiclient::engine::ApiClientCtx::repo_for(ctx, user_id)
                                        .await
                                        .unwrap_or_else(|_| {
                                            otto_state::ApiClientRepo::new(ctx.pool.clone())
                                        });
                                let env =
                                    self.arguments.get("environment_id").and_then(Value::as_str);
                                let (ws, rid, env) =
                                    (ws.to_string(), rid.to_string(), env.map(str::to_string));
                                match otto_apiclient::engine::saved_request_target(
                                    &repo,
                                    &ws,
                                    &rid,
                                    env.as_ref(),
                                )
                                .await
                                {
                                    Some(target) => format!("{target} — {detail}"),
                                    None => detail,
                                }
                            }
                            _ => detail,
                        };
                        let detail = match &self.slack {
                            Some(s) => format!("{}{detail}", s.write.display),
                            None => detail,
                        };
                        let detail = self.workflow_detail.clone().unwrap_or(detail);
                        ctx.mcp
                            .approvals()
                            .create(NewApproval {
                                workspace_id: self.ws.map(str::to_string),
                                kind: "tool_call".into(),
                                server_id: None,
                                server_name: Some("otto".into()),
                                tool: Some(tool.to_string()),
                                title: format!("otto MCP server → {tool}"),
                                detail: Some(match self.forced_approval {
                                    Some((why, _)) => format!("{why}. {detail}"),
                                    None => match &self.approval_explanation {
                                        Some(note) => format!("{note} {detail}"),
                                        None => detail,
                                    },
                                }),
                                args_redacted_json: self.audit.args_redacted_json.clone(),
                                args_hash: Some(self.args_hash.to_string()),
                                risk_label: Some(
                                    self.forced_approval
                                        .map_or("dangerous", |(_, risk)| *risk)
                                        .into(),
                                ),
                                requested_by: Some(user_id.clone()),
                                requested_by_kind: Some("mcp_server".into()),
                                requested_by_session_id: self.audit.caller_session_id.clone(),
                                expires_at: Some(
                                    (chrono::Utc::now() + chrono::Duration::minutes(120))
                                        .to_rfc3339(),
                                ),
                            })
                            .await
                            .map_err(ApiError)?
                            .id
                    }
                };
                if let Some(a) = self.calling_agent {
                    crate::personal_agent_activity::record_approval_waiting(
                        ctx,
                        &a.workspace_id,
                        &a.agent_id,
                        Some(&a.session_id),
                        self.short,
                        &appr_id,
                    );
                }
                match wait_for_decision(
                    ctx,
                    &appr_id,
                    self.wait_seconds,
                    self.audit.caller_session_id.as_deref(),
                )
                .await
                {
                    Some(true) => {
                        // Single use: two calls waiting on the SAME card (a
                        // shared pending card, parallel tool calls) both wake on
                        // one decision — only the one that consumes it runs. An
                        // approval that expired since the read is not used.
                        let consumed = ctx
                            .mcp
                            .approvals()
                            .consume(&appr_id)
                            .await
                            .map_err(ApiError)?;
                        self.audit.approval_id = Some(appr_id);
                        if !consumed {
                            return Ok(self.stop_denied("approval already used").await);
                        }
                        Ok(Approval::Granted)
                    }
                    Some(false) => {
                        let mut audit = std::mem::take(&mut self.audit);
                        audit.decision = "denied".into();
                        audit.decision_reason = Some("human denied the request".into());
                        let _ = ctx.mcp.call_log().insert(audit).await;
                        Ok(Approval::Stop(
                            json!({"decision":"denied","executed":false,"reason":"human denied the request"}),
                        ))
                    }
                    None => {
                        let mut audit = std::mem::take(&mut self.audit);
                        audit.decision = "pending_approval".into();
                        audit.approval_id = Some(appr_id.clone());
                        let _ = ctx.mcp.call_log().insert(audit).await;
                        Ok(Approval::Stop(
                            json!({"decision":"pending_approval","executed":false,
                            "approval_id":appr_id,"reason":"awaiting human approval — resubmit after it is approved"}),
                        ))
                    }
                }
            }
        }
    }

    async fn dry_run(&mut self) -> ApiResult<Value> {
        let mut audit = std::mem::take(&mut self.audit);
        audit.decision = "dry_run".into();
        audit.dry_run = true;
        audit.ok = true;
        let _ = self.ctx.mcp.call_log().insert(audit).await;
        Ok(json!({"decision":"dry_run","executed":false,"dry_run":true,
            "preview":{"tool":self.tool,"arguments":otto_core::redact::redact_json(self.arguments).value,
                       "note":"dry-run: the tool was NOT executed"}}))
    }

    /// Fail-closed audit: insert before executing. An auto-approved row is
    /// never silent: it names the rule (`decision_reason`, set above).
    async fn audit(&mut self, decision: governance::Decision) -> ApiResult<String> {
        let mut audit = std::mem::take(&mut self.audit);
        audit.decision = decision.as_str().into();
        self.ctx
            .mcp
            .call_log()
            .insert(audit)
            .await
            .map_err(ApiError)
    }
}

async fn deny_audit(ctx: &ServerCtx, audit: &mut NewCallLog, reason: &str) -> Value {
    audit.decision = "denied".into();
    audit.decision_reason = Some(reason.to_string());
    let _ = ctx.mcp.call_log().insert(audit.clone()).await;
    // Record refused UI commands into the grouped agent UI activity trail (OT-24.16).
    let bare = audit.tool.strip_prefix("otto.").unwrap_or(&audit.tool);
    if let (Some(owner), Some(spec)) = (
        audit.caller_user_id.as_deref(),
        crate::ui_commands::by_tool(bare),
    ) {
        let sid = audit
            .caller_session_id
            .as_deref()
            .unwrap_or("anonymous-ui-session");
        ctx.mcp.ui_control().evaluate_pane_intent_for_owner(
            owner,
            sid,
            audit.caller_kind.as_deref().unwrap_or("Agent"),
            "active-turn",
            &audit.tool,
            &spec.route,
            reason,
            !matches!(spec.risk, crate::ui_commands::Risk::Read),
            false,
        );
    }
    json!({"decision":"denied","executed":false,"reason":reason})
}

/// Audit + envelope for a reference (repo, workflow, account, …) that did not resolve (unknown or
/// ambiguous). Nothing executed, so it is an `error` row, not a denial; the
/// message lists the candidates / what IS available so the agent can retry
/// with a concrete id in one step.
async fn unresolved_audit(ctx: &ServerCtx, audit: &mut NewCallLog, err: &Error) -> Value {
    let msg = otto_core::redact::redact_text(&err.to_string()).value;
    audit.decision = "error".into();
    audit.decision_reason = Some("reference did not resolve".into());
    audit.error = Some(msg.clone());
    let _ = ctx.mcp.call_log().insert(audit.clone()).await;
    json!({"decision":"error","executed":false,"is_error":true,"content":{"error":msg}})
}

/// Wait (bounded) for a human decision on an approval. `Some(true)`=approved,
/// `Some(false)`=denied/expired/cancelled, `None`=still pending after the wait
/// (caller resubmits later).
///
/// Event-driven: see [`otto_mcp::approval_wait::wait_for_decision`].
/// Test-only override for [`HEADLESS_WAIT_SECS`] (in milliseconds; `0` = use
/// the real 15 s constant). Lets integration tests verify the headless vs
/// interactive hold split in ~200 ms instead of sleeping 35 real seconds.
#[cfg(any(test, debug_assertions, feature = "test-util"))]
static TEST_HEADLESS_WAIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(any(test, debug_assertions, feature = "test-util"))]
pub struct TestHeadlessWaitGuard(u64);

#[cfg(any(test, debug_assertions, feature = "test-util"))]
impl Drop for TestHeadlessWaitGuard {
    fn drop(&mut self) {
        TEST_HEADLESS_WAIT_MS.store(self.0, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Override the headless approval hold duration for the lifetime of the
/// returned RAII guard (dev/test/`test-util` only; never compiled in release builds).
#[cfg(any(test, debug_assertions, feature = "test-util"))]
pub fn override_headless_wait_for_test(ms: u64) -> TestHeadlessWaitGuard {
    let prev = TEST_HEADLESS_WAIT_MS.swap(ms, std::sync::atomic::Ordering::Relaxed);
    TestHeadlessWaitGuard(prev)
}

async fn wait_for_decision(
    ctx: &ServerCtx,
    approval_id: &str,
    wait_seconds: Option<u64>,
    caller_session: Option<&str>,
) -> Option<bool> {
    let asked = wait_seconds.unwrap_or(0);
    // A short ask needs no session lookup (the statement budgets stay put).
    let cap = match caller_session {
        Some(id) if asked > otto_mcp::approval_wait::HEADLESS_WAIT_SECS => {
            session_hold_cap(ctx, id).await
        }
        _ => MAX_WAIT_SECS,
    };
    #[cfg(any(test, debug_assertions, feature = "test-util"))]
    let budget = {
        let test_ms = TEST_HEADLESS_WAIT_MS.load(std::sync::atomic::Ordering::Relaxed);
        if test_ms > 0 && cap == otto_mcp::approval_wait::HEADLESS_WAIT_SECS && asked > cap {
            Duration::from_millis(test_ms)
        } else {
            Duration::from_secs(asked.min(cap))
        }
    };
    #[cfg(not(any(test, debug_assertions, feature = "test-util")))]
    let budget = Duration::from_secs(asked.min(cap));
    let approvals = ctx.mcp.approvals();
    let wait = otto_mcp::approval_wait::wait_for_decision(
        &approvals,
        &ctx.events,
        approval_id,
        budget,
        APPROVAL_FALLBACK_TICK,
    );
    // Undecided on daemon shutdown: the caller gets its normal "still
    // pending" answer instead of pinning the HTTP drain.
    tokio::select! {
        decided = wait => decided,
        _ = crate::shutdown::cancelled() => None,
    }
}

/// A calling session's hold ([`otto_mcp::approval_wait::hold_secs`]; unknown id: short).
async fn session_hold_cap(ctx: &ServerCtx, id: &str) -> u64 {
    let id = id.to_string();
    let (family, session) = match ctx.agent_runtime.get(&id).await {
        Ok(rt) => (
            rt.provider.as_str().to_string(),
            otto_agent_protocol::host::as_agent_session(&rt),
        ),
        Err(_) => match ctx.manager.get(&id).await {
            Ok(s) => (ctx.manager.cli_family(&s.provider), s),
            Err(_) => return otto_mcp::approval_wait::HEADLESS_WAIT_SECS,
        },
    };
    let interactive = otto_mcp::approval_wait::interactive_hold(&session);
    otto_mcp::approval_wait::hold_secs(&family, interactive)
}

/// Fallback re-read period for [`wait_for_decision`] when no event arrives.
const APPROVAL_FALLBACK_TICK: Duration = Duration::from_secs(5);

// ===========================================================================
// The executor — runs each tool AS the user via an ephemeral self-call.
// ===========================================================================

/// Vaults are a GLOBAL library (`otto_vault::VaultEngine::list`): the `{ws}`
/// segment on the vault REST routes only picks the workspace the caller's role
/// is checked in — it never narrows which vault a `vault_id` addresses. Outward
/// callers therefore don't have to know a workspace at all: when a `vault_*`
/// call omits `workspace_id`, scope it to the token's workspace pin when one is
/// set, else the caller's first accessible workspace (preferring one they can
/// write in when the tool mutates). Returns `None` when the args need no
/// filling. Runs BEFORE the scope check so a pinned token's filled call still
/// faces `McpScope::deny_reason` with the pin satisfied — never bypassed.
/// [`DESIGN_WS_TOOLS`] arguments with `workspace_id` set to the target
/// artifact's own workspace (overriding any caller value). `None` when the
/// tool doesn't address one artifact or it doesn't resolve (the self-call then
/// answers 404 under the caller's own RBAC).
async fn fill_design_workspace(ctx: &ServerCtx, tool: &str, args: &Value) -> Option<Value> {
    if !DESIGN_WS_TOOLS.contains(&tool) || !args.is_object() {
        return None;
    }
    let id = args
        .get("artifact_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let a = crate::design_hall::service(ctx)
        .store()
        .get_artifact(id)
        .await
        .ok()
        .flatten()?;
    let mut filled = args.clone();
    filled["workspace_id"] = json!(a.workspace_id);
    Some(filled)
}

async fn fill_vault_workspace(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
) -> Result<Option<Value>, Error> {
    let has_ws = args
        .get("workspace_id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    if !tool.starts_with("vault_") || has_ws {
        return Ok(None);
    }
    let user = &auth.effective_user;
    if let Some(pin) = auth
        .mcp_scope
        .as_ref()
        .and_then(|s| s.workspace_id.as_deref())
        .filter(|s| !s.is_empty())
    {
        let mut filled = args.clone();
        filled["workspace_id"] = json!(pin);
        return Ok(Some(filled));
    }
    let repo = otto_state::WorkspacesRepo::new(ctx.pool.clone());
    // User-facing variants: the system-owned scratch workspace must never be
    // picked here — for root it is the oldest row, and a vault rooted at
    // `$HOME` is not what an omitted `workspace_id` means.
    let rows: Vec<(otto_core::domain::Workspace, WorkspaceRole)> = if user.is_root {
        repo.list_user_all()
            .await?
            .into_iter()
            .map(|w| (w, WorkspaceRole::Admin))
            .collect()
    } else {
        repo.list_user_for_user(&user.id).await?
    };
    let ws = pick_vault_workspace(&rows, tool_is_mutating(tool)).ok_or_else(|| {
        Error::Invalid(
            "no accessible workspace to scope this vault call — pass 'workspace_id'".into(),
        )
    })?;
    let mut filled = args.clone();
    filled["workspace_id"] = json!(ws);
    Ok(Some(filled))
}

// ===========================================================================
// Friendly references + the workspace pin for every non-git tool
// ===========================================================================

/// The directory kind a governed list tool is served by, if any.
fn directory_kind(tool: &str) -> Option<&'static crate::agent_refs::RefKind> {
    DIRECTORY_TOOLS
        .iter()
        .find(|(t, _)| *t == tool)
        .and_then(|(_, k)| crate::agent_refs::kind_of(k))
}

/// Whether a WORKSPACE-scoped auto-approve rule can never apply to `short`:
/// a global-row tool ([`pin_global`]), one whose target's workspace Otto
/// cannot verify ([`PIN_UNVERIFIABLE`] — the calling session's workspace is
/// not the object's), and one addressing a global LIBRARY (vaults, product
/// stories), whose `workspace_id` only selects the role check — a "Sandbox"
/// rule would otherwise auto-approve writes to every vault. Only global and
/// session rules apply to these. Pure — unit-tested.
pub(crate) fn workspace_rules_never_apply(short: &str) -> bool {
    pin_global(short)
        || PIN_UNVERIFIABLE.contains(&short)
        || REF_ARGS.iter().any(|(t, _, k)| {
            *t == short
                && crate::agent_refs::kind_of(k)
                    .is_some_and(|k| k.scope == crate::agent_refs::Scope::Library)
        })
}

/// Whether the call's DECISION workspace must be learned from the object it
/// addresses: under a workspace pin (checked against it), for an
/// approval-gated tool (the auto-approve scope and the approval card key on
/// it — the calling session's workspace is not the object's), and when a
/// forced approval (agent rule) files a card. Pure.
fn must_learn_ws(tool: &str, pinned: bool, forced: bool) -> bool {
    pinned || forced || tool_is_dangerous(tool)
}

/// Whether [`fill_refs`] needs directory lookups for this call (so a plain-id
/// read from an unpinned caller costs nothing extra). Pure — unit-tested.
fn refs_need_lookup(tool: &str, args: &Value, pinned: bool, forced: bool) -> bool {
    let s = |k: &str| -> Option<String> {
        match args.get(k)? {
            Value::String(v) if !v.trim().is_empty() => Some(v.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    };
    if s("workspace_id").is_some_and(|w| !crate::agent_refs::looks_like_id(&w)) {
        return true;
    }
    let has_ws = s("workspace_id").is_some();
    let learn = must_learn_ws(tool, pinned, forced);
    for (t, arg, kind) in REF_ARGS {
        if *t != tool {
            continue;
        }
        let Some(k) = crate::agent_refs::kind_of(kind) else {
            continue;
        };
        match s(arg) {
            None => {
                if k.sole_default {
                    return true;
                }
            }
            Some(v) => {
                // A workspace-owned object is looked up whenever its
                // workspace matters: under a pin, for an approval-gated call
                // (a bare id must not inherit the CALLING session's
                // workspace as the decision scope), or when the caller NAMES
                // one — which then scopes the decision, so it is verified.
                if !crate::agent_refs::looks_like_id(&v)
                    || ((learn || has_ws) && k.scope == crate::agent_refs::Scope::Workspace)
                {
                    return true;
                }
            }
        }
    }
    if tool == "transition_issue"
        && s("transition_id").is_some_and(|t| !t.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    // An id-only object is probed for a pinned token ALWAYS (a caller-supplied
    // `workspace_id`, which the executor ignores, proves nothing), and for any
    // caller of an approval-gated (or force-approved) call — the probed
    // workspace is what the approval / auto-approve decision keys on.
    PIN_PROBES
        .iter()
        .any(|(t, arg, ..)| *t == tool && (pinned || (learn && s(arg).is_some())))
}

/// Resolve every friendly reference in a governed call (see [`REF_ARGS`]), a
/// workspace NAME in `workspace_id`, a Confluence page URL, a Jira transition
/// name, and — for a pinned token — an id-only object's workspace
/// ([`PIN_PROBES`]) and the pin narrowing of [`PIN_NARROW_TOOLS`]. `None` when
/// the arguments are already canonical. Errors: `Forbidden` (pin / RBAC),
/// `NotFound` / `Conflict` listing the candidates.
async fn fill_refs(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
    forced: bool,
) -> Result<Option<Value>, Error> {
    let Some(obj) = args.as_object() else {
        return Ok(None);
    };
    let pin = crate::agent_refs::pin_of(auth);
    let mut out = obj.clone();
    let mut changed = false;

    // Pure normalizations first (no lookups).
    for key in ["page_id", "parent_id"] {
        if let Some(raw) = out.get(key).and_then(Value::as_str) {
            if let Some(id) = confluence_page_id(raw).filter(|id| id != raw) {
                out.insert(key.to_string(), json!(id));
                changed = true;
            }
        }
    }
    // A probed tool's executor never reads `workspace_id`: a caller-sent one
    // is only a claim, so it is dropped — never the audit row's workspace or
    // a forced-approval card's. The probe below re-learns the real one when
    // the decision needs it.
    if PIN_PROBES.iter().any(|(t, ..)| *t == tool) && out.remove("workspace_id").is_some() {
        changed = true;
    }
    let has_ws = out
        .get("workspace_id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    if let (Some(p), false) = (pin, has_ws) {
        if PIN_NARROW_TOOLS.contains(&tool) {
            out.insert("workspace_id".into(), json!(p));
            changed = true;
        }
    }

    let current = Value::Object(out.clone());
    if !refs_need_lookup(tool, &current, pin.is_some(), forced) {
        return Ok(changed.then_some(current));
    }
    let learn = must_learn_ws(tool, pin.is_some(), forced);
    let prefer = crate::agent_refs::caller_session_ws(ctx, auth).await;
    let caller = crate::agent_refs::SelfCaller::open(ctx, auth).await?;
    let r = fill_refs_with(&caller, auth, tool, out, prefer.as_deref(), learn).await;
    caller.close().await;
    r.map(Some)
}

/// The lookup half of [`fill_refs`], over an open caller.
async fn fill_refs_with(
    caller: &crate::agent_refs::SelfCaller,
    auth: &AuthContext,
    tool: &str,
    mut out: serde_json::Map<String, Value>,
    prefer: Option<&str>,
    learn: bool,
) -> Result<Value, Error> {
    use crate::agent_refs::{kind_of, looks_like_id, resolve_with, Scope};
    let pinned = crate::agent_refs::pin_of(auth).is_some();
    let text = |m: &serde_json::Map<String, Value>, k: &str| -> Option<String> {
        match m.get(k)? {
            Value::String(v) if !v.trim().is_empty() => Some(v.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    };

    // 1. A workspace given by NAME.
    if let Some(ws) = text(&out, "workspace_id").filter(|w| !looks_like_id(w)) {
        let kind = kind_of("workspace").ok_or_else(|| Error::Internal("kind workspace".into()))?;
        let (c, _) = resolve_with(
            caller,
            auth,
            kind,
            "workspace_id",
            Some(ws.as_str()),
            None,
            prefer,
        )
        .await?;
        out.insert("workspace_id".into(), json!(c.id));
    }

    // 2. Friendly id arguments.
    for (t, arg, kind_key) in REF_ARGS {
        if *t != tool {
            continue;
        }
        let Some(kind) = kind_of(kind_key) else {
            continue;
        };
        let value = text(&out, arg);
        let needs = match &value {
            None => kind.sole_default,
            Some(v) => {
                !looks_like_id(v)
                    || ((learn || text(&out, "workspace_id").is_some())
                        && kind.scope == Scope::Workspace)
            }
        };
        if !needs {
            continue;
        }
        let ws_filter = match kind.scope {
            Scope::Workspace => text(&out, "workspace_id"),
            _ => None,
        };
        let (c, _) = resolve_with(
            caller,
            auth,
            kind,
            arg,
            value.as_deref(),
            ws_filter.as_deref(),
            prefer,
        )
        .await?;
        let id = if kind.key == "vault" {
            c.id.parse::<i64>()
                .map(|n| json!(n))
                .unwrap_or_else(|_| json!(c.id))
        } else {
            json!(c.id)
        };
        out.insert((*arg).to_string(), id);
        if kind.scope == Scope::Workspace && ws_filter.is_none() {
            if let Some(ws) = &c.workspace_id {
                out.insert("workspace_id".into(), json!(ws));
            }
        }
    }

    // 3. A Jira transition given by name / target status.
    if tool == "transition_issue" {
        if let (Some(acc), Some(key), Some(tr)) = (
            text(&out, "account_id"),
            text(&out, "key"),
            text(&out, "transition_id"),
        ) {
            if !tr.bytes().all(|b| b.is_ascii_digit()) {
                let list = caller
                    .get(&format!(
                        "/api/v1/issue/{}/{}/transitions",
                        seg(&acc),
                        seg(&key)
                    ))
                    .await?;
                out.insert("transition_id".into(), json!(match_transition(&list, &tr)?));
            }
        }
    }

    // 4. Pinned token, id-only object: learn its real workspace. The probed
    // value REPLACES any caller-supplied one (the executor ignores it, so
    // echoing the pin back must not pass the pin check); no id, a failed
    // probe or a probe without a workspace leaves none ⇒ `pin_verdict`
    // denies (fail closed).
    // Unpinned callers of an approval-gated (or force-approved) call are
    // probed too (when they name the object), so the approval decision keys
    // on the object's workspace, never a spoofed one.
    if let Some((_, arg, prefix, ptr)) = PIN_PROBES.iter().find(|(t, ..)| *t == tool) {
        if pinned || (learn && text(&out, arg).is_some()) {
            out.remove("workspace_id");
            if let Some(id) = text(&out, arg) {
                let v = caller.get(&format!("{prefix}{}", seg(&id))).await?;
                if let Some(ws) = v.pointer(ptr).and_then(Value::as_str) {
                    out.insert("workspace_id".into(), json!(ws));
                }
            }
        }
    }
    Ok(Value::Object(out))
}

/// Resolved arguments for a git tool (see [`fill_repo_ref`]).
struct RepoFill {
    args: Value,
    /// `name (workspace: X)` of the resolved repo, for the approval prompt.
    label: Option<String>,
}

/// The repo analogue of [`fill_vault_workspace`]. A repo is registered in
/// exactly ONE workspace, but the caller (often an agent session opened in a
/// different one) knows it by name, path or remote — so for
/// [`REPO_REF_TOOLS`] the `repo_id` argument is resolved across every
/// workspace the caller can read (`repo_directory::resolve_repo`: Git:View +
/// workspace Viewer, narrowed to a token's workspace pin; omitted → the
/// calling session's cwd) and rewritten to the canonical id, with the repo's
/// OWN `workspace_id` added so the pin check, the approval's workspace and
/// the args-hash all key on where the repo actually lives. `list_repos`
/// without a `workspace_id` from a pinned token is narrowed to the pin — the
/// executor's self-call is unpinned and would otherwise list every workspace.
/// `None` when the tool needs no filling.
async fn fill_repo_ref(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
) -> Result<Option<RepoFill>, Error> {
    let ws_arg = args
        .get("workspace_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if tool == "list_repos" {
        let pin = auth
            .mcp_scope
            .as_ref()
            .and_then(|s| s.workspace_id.as_deref())
            .filter(|s| !s.is_empty());
        return Ok(match (ws_arg, pin) {
            (None, Some(pin)) => {
                let mut filled = args.clone();
                filled["workspace_id"] = json!(pin);
                Some(RepoFill {
                    args: filled,
                    label: None,
                })
            }
            _ => None,
        });
    }
    if !REPO_REF_TOOLS.contains(&tool) {
        return Ok(None);
    }
    let reference = args.get("repo_id").and_then(Value::as_str);
    let resolved = crate::repo_directory::resolve_repo(ctx, auth, reference, ws_arg).await?;
    let mut filled = args.clone();
    filled["repo_id"] = json!(resolved.entry.repo.id);
    filled["workspace_id"] = json!(resolved.entry.repo.workspace_id);
    Ok(Some(RepoFill {
        args: filled,
        label: Some(resolved.label()),
    }))
}

/// Which credential a governed self-call replays with (S8-305).
enum SelfCallAs<'a> {
    /// The caller's own class: bound to its agent session (`Some`), or a
    /// person-classed token for a person's own call (`None`).
    Caller(Option<&'a otto_core::Id>),
    /// A person-only tool an agent called without a person's approval.
    Refused,
}

/// The agent session a governed self-call for `auth` is bound to: the
/// calling session of any non-human credential (an agent session's API
/// token or its internal MCP credential). `None` for a person's own
/// credential — and for an external MCP token, which has no session to bind
/// (its person-only tools are force-approved instead, see `governed_invoke`).
pub(crate) fn self_call_binding(auth: &AuthContext) -> Option<&otto_core::Id> {
    if crate::ui_bridge::is_human(auth) {
        None
    } else {
        crate::ui_bridge::calling_session(auth)
    }
}

/// Run a governed tool as a self-call. `session` binds the credential to the
/// calling agent session ([`self_call_binding`]); `None` replays it as the
/// person `user` (their own call, or a person-only tool they approved).
pub(crate) async fn execute_otto_tool(
    ctx: &ServerCtx,
    user: &otto_core::domain::User,
    tool: &str,
    args: &Value,
    session: Option<&otto_core::Id>,
) -> Result<Value, Error> {
    if tool == "ask_human_approval" {
        return ask_human_approval(ctx, user, args).await;
    }
    if tool == "request_secret" {
        return crate::secret_request::execute(ctx, user, args, session).await;
    }
    // A short-lived token of the effective user, so the self-call reuses the
    // target endpoint's native RBAC. Reused across calls for a minute and
    // revoked once aged out and released (see `self_call`), and the HTTP
    // client — with its keep-alive loopback connections — is shared: a call
    // no longer costs a token INSERT + DELETE, an auth-cache miss, a TLS
    // config build and a TCP connect (r3-06-04).
    let lease = crate::self_call::lease(
        &ctx.pool,
        &ctx.base_url,
        &user.id,
        crate::self_call::LABEL_EXEC,
        session,
    )
    .await?;
    let client = crate::self_call::client();
    let base = ctx.base_url.trim_end_matches('/').to_string();
    let budget = call_timeout(tool, args);
    let call = async {
        if tool.starts_with("rest_") {
            REST.execute(client, &base, lease.token(), tool, args).await
        } else if tool == "api_upsert_request" {
            upsert_request_preserving(client, &base, lease.token(), args).await
        } else {
            run_tool(client, &base, lease.token(), tool, args).await
        }
    };
    let result = match tokio::time::timeout(budget, call).await {
        Ok(r) => r,
        Err(_) => Err(Error::Upstream(otto_mcp::outward::timeout_error(
            tool, args, budget,
        ))),
    };
    drop(lease);
    result
}

async fn ask_human_approval(
    ctx: &ServerCtx,
    user: &otto_core::domain::User,
    args: &Value,
) -> Result<Value, Error> {
    let title = arg_str(args, "title")?;
    let ws = args
        .get("workspace_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let detail = args
        .get("detail")
        .and_then(Value::as_str)
        .map(str::to_string);
    let appr = ctx
        .mcp
        .approvals()
        .create(NewApproval {
            workspace_id: ws,
            kind: "human_ask".into(),
            server_id: None,
            server_name: Some("otto".into()),
            tool: Some("otto.ask_human_approval".into()),
            title,
            detail,
            args_redacted_json: otto_core::redact::redact_json(args).value.to_string(),
            args_hash: None,
            risk_label: None,
            requested_by: Some(user.id.clone()),
            requested_by_kind: Some("mcp_server".into()),
            requested_by_session_id: None,
            expires_at: Some((chrono::Utc::now() + chrono::Duration::hours(24)).to_rfc3339()),
        })
        .await?;
    let wait = args.get("wait_seconds").and_then(u64_lenient);
    let decided = wait_for_decision(ctx, &appr.id, wait, None).await;
    Ok(json!({
        "approval_id": appr.id,
        "status": match decided { Some(true) => "approved", Some(false) => "denied", None => "pending" },
        "note": format!("poll the MCP approvals queue, or pass wait_seconds (≤{MAX_WAIT_SECS}) to block briefly"),
    }))
}

// ===========================================================================
// GET / PATCH /mcp/otto-server  (status + config + token mint)
// ===========================================================================

pub async fn otto_server_status(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Value>> {
    let mut value = settings::status(&ctx.pool, &user.id).await?;
    value["code_mode_default"] =
        json!(otto_sessions::mcp::code_mode_default(&SettingsRepo::new(ctx.pool.clone())).await?);
    value["code_native"] = native::status(&ctx.pool).await?;
    value["code_apis"] = Value::Array(REST.status(&ctx.pool).await);
    Ok(Json(value))
}

/// `GET /mcp/otto-server/enabled` — the LIGHT read behind every agent
/// session's `tools/list` and governed stdio call: just the ENABLED full
/// `otto.*` names (catalog order), the master switch, and whether the CALLING
/// session holds the per-session "Allow UI control" grant (`ui_granted`;
/// false for a credential not bound to a session). Same MCP View policy as
/// [`otto_server_status`], which also builds per-tool rule badges, the token
/// prefix and ~100 KB of descriptions the bridge threw away. Never a gate by
/// itself: `governed_invoke` re-checks the enable list on every call, and the
/// UI bridge re-checks the grant.
pub async fn otto_server_enabled(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: axum::http::HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    // `?profiles=a,b`: the resolved `ToolFilter` a stdio bridge narrows by.
    let code_mode = q.get("mode").is_some_and(|m| m == "code");
    let raw = q.get("profiles").map(String::as_str);
    let profile = if code_mode {
        otto_mcp::profiles::resolve_param_strict(&ctx.pool, raw).await?
    } else {
        otto_mcp::profiles::resolve_param(&ctx.pool, raw).await?
    };
    let on = enabled_tools(&ctx.pool).await;
    let outward_on = outward_enabled(&ctx.pool).await;
    let enabled: Vec<&str> = otto_tool_specs_cached()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .filter(|name| {
            on.iter()
                .any(|e| e == name.strip_prefix("otto.").unwrap_or(name))
        })
        .collect();
    let ui_granted = match crate::ui_bridge::calling_session(&auth) {
        Some(sid) => crate::ui_bridge::caller_granted(&ctx, sid).await,
        None => false,
    };
    let mut enabled: Vec<String> = enabled.into_iter().map(str::to_owned).collect();
    if code_mode {
        if auth.mcp_scope.is_none() {
            enabled.extend(native::enabled(&ctx.pool).await?);
        }
        enabled.extend(
            REST.visible(&ctx.pool, &auth)
                .await
                .into_iter()
                .map(|s| format!("otto.{s}")),
        );
    }
    let client = ctx
        .mcp
        .register_bridge_client(&headers, &auth, crate::ui_bridge::calling_session(&auth))
        .await;
    ctx.mcp.record_bridge_catalog(client, enabled.len()).await;
    Ok(Json(json!({
        "enabled": enabled,
        "outward_enabled": outward_on,
        "ui_granted": ui_granted,
        "profile": profile,
    })))
}

/// Body of `POST /mcp/tool-calls` — one stdio-bridge tool call.
#[derive(Deserialize)]
pub struct ToolCallAuditReq {
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
    pub ok: bool,
    #[serde(default)]
    pub rows: Option<i64>,
}

/// `POST /mcp/tool-calls` — append one row to the stdio bridge's tool-call
/// ledger (`mcp_tool_calls`), on behalf of the CALLING agent session
/// (perf2/10-mcp R7). The bridge used to open its own writer connection to
/// the live database for this — one per agent session, contending with the
/// daemon's writers. Only a session credential may append, and the row is
/// stamped with that session and its workspace (never a body field), so a
/// session cannot write rows for another. Arguments are redacted here and
/// capped by the repo. `204` on success.
pub async fn record_tool_call(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<ToolCallAuditReq>,
) -> ApiResult<axum::http::StatusCode> {
    let Some(sid) = crate::ui_bridge::calling_session(&auth) else {
        return Err(ApiError(otto_core::Error::Forbidden(
            "only an agent session's credential records its tool calls".into(),
        )));
    };
    let tool = req.tool.trim();
    if tool.is_empty() || tool.len() > 200 {
        return Err(ApiError(otto_core::Error::Invalid(
            "tool must be 1–200 characters".into(),
        )));
    }
    let workspace_id = crate::agent_refs::caller_session_ws(&ctx, &auth).await;
    otto_state::McpAuditRepo::new(ctx.pool.clone())
        .record(otto_state::NewMcpToolCall {
            workspace_id,
            session_id: Some(sid.clone()),
            tool: tool.to_string(),
            args_json: otto_core::redact::redact_json(&req.arguments)
                .value
                .to_string(),
            ok: req.ok,
            rows: req.rows,
        })
        .await
        .map_err(ApiError)?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct OttoServerConfigReq {
    pub code_mode_default: Option<bool>,
    pub code_apis: Option<Vec<String>>,
    pub code_native: Option<Vec<String>>,
    pub enabled: Option<bool>,
    pub tools: Option<Vec<String>>,
    /// Compatibility shim over the auto-approve rules: the COMPLETE set of
    /// mutating tools auto-approved EVERYWHERE (global per-tool rules); missing
    /// rules are created, enabled ones not listed are deleted. Bare or
    /// `otto.`-prefixed names; non-mutating/unknown names are a 400, and so is
    /// an irreversible tool without an existing rule (that needs the second
    /// toggle — `POST /mcp/auto-approve {allow_irreversible:true}`).
    pub approval_exempt_tools: Option<Vec<String>>,
    #[serde(default)]
    pub rotate_token: bool,
}

async fn current_exempt_tools(ctx: &ServerCtx) -> ApiResult<Vec<String>> {
    let rules = otto_state::McpAutoApproveRepo::new(ctx.pool.clone())
        .cached_list()
        .await
        .map_err(ApiError)?;
    Ok(aa::approval_exempt_tools(&rules))
}

pub async fn otto_server_config(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<OttoServerConfigReq>,
) -> ApiResult<Json<Value>> {
    if req.code_mode_default.is_some() {
        crate::auth::require_human(&auth)?;
    }
    // Auto-approving tools is a person's decision (never an agent session's own).
    if req.approval_exempt_tools.is_some() {
        crate::mcp_auto_approve::require_human(&auth).map_err(ApiError)?;
    }
    let settings = SettingsRepo::new(ctx.pool.clone());
    // Validate the exemption list BEFORE any write, so a bad name never
    // leaves a half-applied config behind.
    let requested_exempt = req
        .approval_exempt_tools
        .as_deref()
        .map(normalize_exempt_tools)
        .transpose()
        .map_err(ApiError)?;
    if let Some(list) = &requested_exempt {
        // The irreversible guardrail: this shim cannot carry the second toggle,
        // so it may only KEEP an irreversible tool that is already auto-approved.
        let current = current_exempt_tools(&ctx).await?;
        if let Some(t) = list
            .iter()
            .find(|t| tool_is_irreversible(t) && !current.contains(t))
        {
            return Err(ApiError(Error::Invalid(format!(
                "'{t}' is irreversible — auto-approving it needs the second explicit toggle: \
                 POST /mcp/auto-approve with allow_irreversible: true"
            ))));
        }
    }
    if let Some(names) = req.code_native.as_ref() {
        crate::mcp_auto_approve::require_human(&auth).map_err(ApiError)?;
        ctx.audit(native::configure(&ctx.pool, &auth, names).await?)
            .await;
    }
    if let Some(apis) = req.code_apis.as_ref() {
        if !crate::ui_bridge::is_human(&auth) {
            return Err(Error::Forbidden("A person must enable REST operations".into()).into());
        }
        ctx.audit(REST.configure(&ctx.pool, &auth, apis).await?)
            .await;
    }
    if let Some(en) = req.enabled {
        settings
            .put("mcp_otto_server_enabled", &json!(en))
            .await
            .map_err(ApiError)?;
    }
    if let Some(tools) = &req.tools {
        let known: Vec<String> = otto_tool_specs_cached()
            .iter()
            .filter_map(|t| {
                t["name"]
                    .as_str()
                    .map(|n| n.strip_prefix("otto.").unwrap_or(n).to_string())
            })
            .collect();
        // The UI sends full `otto.*` names; the read path (`enabled_tools`) keys on
        // the bare name. Accept either form, validate + STORE the bare name so the
        // stored set matches what the dispatcher/status compare against.
        let mut normalized: Vec<String> = Vec::with_capacity(tools.len());
        for t in tools {
            let bare = t.strip_prefix("otto.").unwrap_or(t).to_string();
            if !known.contains(&bare) {
                return Err(ApiError(Error::Invalid(format!("unknown otto tool '{t}'"))));
            }
            normalized.push(bare);
        }
        settings
            .put("mcp_otto_server_tools", &json!(normalized))
            .await
            .map_err(ApiError)?;
        // The operator has now seen every current UI tool: from here on only
        // the ones left checked are enabled (see `merge_enabled`).
        settings
            .put(UI_TOOLS_KNOWN_KEY, &json!(crate::ui_commands::tool_names()))
            .await
            .map_err(ApiError)?;
    }
    // Auto-approve, everywhere-per-tool: an explicit list replaces the set of
    // global per-tool rules (audited — it loosens the posture); either way every
    // per-tool rule (any scope) of a tool that is no longer enabled is dropped,
    // so re-enabling a tool starts from the secure default (gated).
    if requested_exempt.is_some() || req.tools.is_some() {
        let current_exempt = current_exempt_tools(&ctx).await?;
        let enabled_now = enabled_tools(&ctx.pool).await;
        let next = prune_exempt_tools(
            requested_exempt.as_ref().unwrap_or(&current_exempt),
            &enabled_now,
        );
        aa::catalog::sync_toggles(
            &otto_state::McpAutoApproveRepo::new(ctx.pool.clone()),
            &user,
            &next,
            &enabled_now,
            |entry| ctx.audit(entry),
        )
        .await
        .map_err(ApiError)?;
        if next != current_exempt {
            ctx.audit(otto_state::NewAuditEntry {
                user_id: Some(user.id.clone()),
                action: "mcp.otto_server.approval_exempt".into(),
                target: None,
                detail: Some(json!({ "from": current_exempt, "to": next })),
                ip: None,
            })
            .await;
        }
    }
    if let Some(mode) = req.code_mode_default {
        settings
            .put(otto_sessions::mcp::CODE_MODE_DEFAULT_KEY, &json!(mode))
            .await?;
        let summary = if mode {
            "Enabled Code Mode as default MCP surface"
        } else {
            "Switched default MCP surface to Classic tools"
        };
        ctx.mcp
            .config_revisions()
            .record_config_change("code_mode_default", summary);
        let _ = ctx.mcp.mark_external_clients_needing_update(summary).await;
        ctx.audit(otto_state::NewAuditEntry {
            user_id: Some(user.id.clone()),
            action: "mcp.code_mode.default".into(),
            target: None,
            detail: Some(json!({ "code_mode_default": mode })),
            ip: None,
        })
        .await;
    }
    let mut minted: Option<String> = None;
    if req.rotate_token {
        let repo = AuthRepo::new(ctx.pool.clone());
        repo.revoke_mcp_tokens(&user.id).await.map_err(ApiError)?;
        minted = Some(
            repo.issue_mcp_token(&user.id, Some("otto-mcp-server"))
                .await
                .map_err(ApiError)?,
        );
        let _ = ctx
            .mcp
            .mark_external_clients_needing_update("Rotated Otto MCP bearer token")
            .await;
        ctx.audit(otto_state::NewAuditEntry {
            user_id: Some(user.id.clone()),
            action: "mcp.otto_server.token_mint".into(),
            target: None,
            detail: None,
            ip: None,
        })
        .await;
    }
    let mut status = otto_server_status(State(ctx), CurrentUser(user)).await?;
    if let Some(tok) = minted {
        status.0["token"] = json!(tok);
    }
    Ok(status)
}

// ===========================================================================
// MCP token management — multiple scoped tokens per user (the access layer).
//   GET    /mcp/tokens        list all (admin)
//   POST   /mcp/tokens        mint a scoped token (admin)
//   DELETE /mcp/tokens/{id}   revoke one (admin)
// ===========================================================================

pub async fn list_mcp_tokens(
    State(ctx): State<ServerCtx>,
    CurrentUser(_user): CurrentUser,
) -> ApiResult<Json<Value>> {
    let tokens = AuthRepo::new(ctx.pool.clone())
        .list_mcp_tokens()
        .await
        .map_err(ApiError)?;
    Ok(Json(json!({ "tokens": tokens })))
}

pub async fn create_mcp_token(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<CreateMcpTokenReq>,
) -> ApiResult<Json<Value>> {
    // Owner: defaults to the caller. Minting a token for ANOTHER user hands out a
    // credential that authenticates AS that user, so only root may do it (a non-root
    // mcp:admin minting a root-owned token would otherwise be a privilege
    // escalation — mirrors the impersonation "no minting up/sideways" rule).
    let owner = req.user_id.clone().unwrap_or_else(|| user.id.clone());
    if owner != user.id && !user.is_root {
        return Err(ApiError(Error::Forbidden(
            "only root may mint an MCP token owned by another user".into(),
        )));
    }
    // Validate the scope's tool list against the live catalog so a typo can't
    // silently produce a token that reaches nothing / drifts from the UI.
    let scope = req.scope.clone().unwrap_or_else(McpScope::unrestricted);
    if let Some(tools) = &scope.tools {
        let known: std::collections::HashSet<&str> = otto_tool_specs_cached()
            .iter()
            .filter_map(|t| {
                t["name"]
                    .as_str()
                    .map(|n| n.strip_prefix("otto.").unwrap_or(n))
            })
            .collect();
        for t in tools {
            let bare = t.strip_prefix("otto.").unwrap_or(t);
            if !known.contains(bare) && REST.spec(bare).is_none() {
                return Err(ApiError(Error::Invalid(format!("unknown otto tool '{t}'"))));
            }
        }
    }
    // Normalize tool names to bare form so enforcement (which keys on bare names)
    // matches regardless of whether the UI sent `otto.x` or `x`.
    let scope = McpScope {
        tools: scope.tools.map(|ts| {
            ts.iter()
                .map(|t| t.strip_prefix("otto.").unwrap_or(t).to_string())
                .collect()
        }),
        allow_writes: scope.allow_writes,
        workspace_id: scope.workspace_id.filter(|w| !w.is_empty()),
    };
    let (token, info) = AuthRepo::new(ctx.pool.clone())
        .issue_mcp_token_with_scope(&owner, req.label.as_deref(), &scope)
        .await
        .map_err(ApiError)?;
    ctx.audit(otto_state::NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "mcp.token.create".into(),
        target: Some(info.id.clone()),
        detail: Some(json!({ "owner": owner, "allow_writes": scope.allow_writes })),
        ip: None,
    })
    .await;
    Ok(Json(json!({ "token": token, "info": info })))
}

pub async fn revoke_mcp_token(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<axum::http::StatusCode> {
    // Use the SHARED auth cache so the revocation takes effect immediately: the
    // authenticator caches mcp tokens by hash, and `revoke_mcp_token_by_id`
    // evicts the owner from this same cache once it knows who owned the token.
    let removed = AuthRepo::with_cache(ctx.pool.clone(), ctx.auth_cache.clone())
        .revoke_mcp_token_by_id(&id)
        .await
        .map_err(ApiError)?;
    if !removed {
        return Err(ApiError(Error::NotFound("mcp token not found".into())));
    }
    ctx.audit(otto_state::NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "mcp.token.revoke".into(),
        target: Some(id),
        detail: None,
        ip: None,
    })
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

// ===========================================================================
// Gateway — governs LIVE-AGENT downstream calls through the same pipeline.
// ===========================================================================

#[derive(Deserialize)]
pub struct GatewayToolsQuery {
    pub workspace_id: String,
}

/// `GET /mcp/gateway/tools?workspace_id=` — the governed downstream tools for a
/// workspace, namespaced `mcp__<server>__<tool>`. The inward `ottod mcp-tools`
/// surfaces these to the agent and proxies each call through `/mcp/gateway/invoke`.
pub async fn gateway_tools(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<GatewayToolsQuery>,
) -> ApiResult<Json<Value>> {
    crate::auth::require_ws_role(&ctx, &user, &q.workspace_id, WorkspaceRole::Viewer).await?;
    let servers = ctx.mcp.registry().list_for_ws(&q.workspace_id).await?;
    let mut tools: Vec<Value> = Vec::new();
    // The caller's capability / groups / membership: read once for every
    // server below, not once per server (perf2/10-mcp R1).
    let mut access = otto_mcp::CallerAccess::default();
    for s in servers.into_iter().filter(|s| s.enabled) {
        let policy = otto_state::ResourceAccessRepo::new(ctx.pool.clone())
            .get_live_policy(otto_core::access::ResourceKind::McpServer, &s.id)
            .await?;
        if !s.managed && policy.mode == otto_core::access::AccessMode::Legacy {
            continue;
        }
        // The live policy loaded above serves every check for this server
        // (server discover + per-tool discover/invoke/configure), so a server
        // costs a fixed handful of statements, not ~5–8 per tool × op.
        if !ctx
            .mcp
            .resource_allowed_with(&mut access, &policy, &s, &user, &[("discover", None)])
            .await?[0]
        {
            continue;
        }
        for t in ctx
            .mcp
            .visible_tools_with(&mut access, &policy, &s, &user)
            .await
            .map_err(ApiError)?
            .into_iter()
            .filter(|t| t.enabled)
        {
            tools.push(json!({
                "name": format!("mcp__{}__{}", s.name, t.name),
                "server_id": s.id,
                "server_name": s.name,
                "tool": t.name,
                "description": t.description,
                "inputSchema": t.input_schema,
                "risk_label": t.risk_label,
            }));
        }
    }
    Ok(Json(json!({ "tools": tools })))
}

#[derive(Deserialize)]
pub struct GatewayInvokeReq {
    pub server_id: Id,
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub dry_run: bool,
    pub workspace_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// How long a pending approval holds the call (≤ [`MAX_WAIT_SECS`]).
    #[serde(default)]
    pub wait_seconds: Option<u64>,
}

/// `POST /mcp/gateway/invoke` — run a downstream call through the SAME governance
/// pipeline (allowlist→policy→approval→dry-run→execute→audit), tagged
/// `caller_kind='gateway'`. This is what puts the control plane in the path of a
/// live agent's every downstream MCP call.
pub async fn gateway_invoke(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    headers: axum::http::HeaderMap,
    Json(req): Json<GatewayInvokeReq>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp.registry().get(&req.server_id).await?;
    let policy = otto_state::ResourceAccessRepo::new(ctx.pool.clone())
        .get_policy(otto_core::access::ResourceKind::McpServer, &server.id)
        .await?;
    let role = if policy.mode == otto_core::access::AccessMode::Legacy {
        WorkspaceRole::Editor
    } else {
        WorkspaceRole::Viewer
    };
    crate::auth::require_ws_role(&ctx, &user, &req.workspace_id, role).await?;
    if policy.mode == otto_core::access::AccessMode::Legacy {
        otto_state::GrantsRepo::new(ctx.pool.clone())
            .check_global(
                &user,
                otto_core::domain::Feature::Mcp,
                otto_core::domain::Capability::Edit,
                "legacy MCP invocation requires edit",
            )
            .await?;
    }
    if !ctx
        .mcp
        .resource_allowed(&server, &user, "invoke", Some(&req.tool))
        .await?
    {
        return Err(Error::Forbidden("MCP tool access denied".into()).into());
    }
    let ictx = InvokeCtx {
        workspace_id: Some(req.workspace_id.clone()),
        dry_run: req.dry_run,
        caller_user_id: Some(user.id.clone()),
        caller_kind: "gateway".into(),
        direction: "outbound".into(),
        caller_session_id: req.session_id.clone(),
        client_transport: Some(otto_mcp::ClientTransport::for_gateway(&headers)),
    };
    let invoke = || {
        ctx.mcp
            .invoke(&req.server_id, &req.tool, &req.arguments, &ictx)
    };
    let mut outcome = invoke().await.map_err(ApiError)?;
    if let otto_mcp::InvokeOutcome::Pending { approval_id, .. } = &outcome {
        let _ = ctx.events.send(otto_core::event::Event::Notice {
            level: "warn".into(),
            title: "MCP approval needed".into(),
            body: format!("A governed MCP tool '{}' is awaiting approval.", req.tool),
        });
        // A live agent waits (`wait_seconds`) for the answer — given in its
        // thread — and then runs on that approval: no "resubmit" round trip.
        outcome = match wait_for_decision(
            &ctx,
            &approval_id.clone(),
            req.wait_seconds,
            req.session_id.as_deref(),
        )
        .await
        {
            Some(true) => invoke().await.map_err(ApiError)?,
            Some(false) => otto_mcp::InvokeOutcome::Denied {
                reason: "human denied the request".into(),
            },
            None => outcome,
        };
    }
    Ok(Json(
        serde_json::to_value(otto_mcp::outcome_to_resp(outcome)).unwrap_or(Value::Null),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_turns_scope_allowed_and_refused_ui_actions_to_the_owner() {
        use otto_core::agent_runtime::{
            ProviderTurn, ProviderTurnStatus, RuntimeEvent, RuntimeEventBody, TurnOrigin,
        };
        let guard = otto_mcp::ui_control_guard::UiControlGuard::new();
        let publish = |id: &str, status: ProviderTurnStatus| {
            let provider_turn = ProviderTurn {
                id: id.into(),
                ordinal: 1,
                status,
                started_at: None,
                completed_at: None,
                turn_token_usage: None,
                context_used_tokens: None,
                origin: TurnOrigin::User,
                model: None,
                effort: None,
                input: None,
            };
            let event = RuntimeEvent {
                session_id: "session".into(),
                sequence: 1,
                ts: chrono::Utc::now(),
                body: RuntimeEventBody::ProviderTurnUpdated { provider_turn },
            };
            observe_runtime_turn(
                &guard,
                &otto_core::event::Event::AgentRuntimeEvent {
                    workspace_id: "workspace".into(),
                    owner_id: "alice".into(),
                    session_id: "session".into(),
                    event: std::sync::Arc::new(event),
                },
            );
        };
        publish("first", ProviderTurnStatus::Running);
        guard.begin_session_intent_for_owner(
            "alice",
            "session",
            None,
            "otto.ui_state",
            "ui_state",
            &json!({}),
        );
        publish("first", ProviderTurnStatus::Completed);
        publish("second", ProviderTurnStatus::Running);
        publish("first", ProviderTurnStatus::Completed);
        guard.evaluate_pane_intent_for_owner(
            "alice",
            "session",
            "Agent",
            "active-turn",
            "otto.ui_open",
            "git",
            "denied",
            true,
            false,
        );
        publish("second", ProviderTurnStatus::Cancelled);
        let groups = guard.activity_trail_for_owner("alice");
        assert_eq!(groups.len(), 2);
        assert!(groups
            .iter()
            .any(|g| g.turn_id == "first" && g.actions[0].executed));
        assert!(groups
            .iter()
            .any(|g| g.turn_id == "second" && !g.actions[0].executed));
        assert!(guard
            .active_turn_for_session_for_owner("alice", "session")
            .is_none());
        assert!(guard.activity_trail_for_owner("bob").is_empty());
    }

    // The pure catalog / routing / pin tests moved with the code to
    // `otto_mcp::outward`; these need `agent_refs` (server-side).

    #[test]
    fn every_ref_arg_names_a_real_tool_argument_and_kind() {
        let specs = otto_tool_specs();
        for (tool, arg, kind) in REF_ARGS {
            let spec = specs
                .iter()
                .find(|s| s["name"] == format!("otto.{tool}"))
                .unwrap_or_else(|| panic!("REF_ARGS names unknown tool {tool}"));
            assert!(
                spec["inputSchema"]["properties"].get(*arg).is_some(),
                "{tool}: REF_ARGS arg '{arg}' is not in its schema"
            );
            assert!(
                crate::agent_refs::kind_of(kind).is_some(),
                "{tool}: unknown kind {kind}"
            );
        }
        for (tool, kind) in DIRECTORY_TOOLS {
            let spec = specs
                .iter()
                .find(|s| s["name"] == format!("otto.{tool}"))
                .unwrap_or_else(|| panic!("DIRECTORY_TOOLS names unknown tool {tool}"));
            assert!(crate::agent_refs::kind_of(kind).is_some(), "{tool}");
            // Cross-workspace by default: never REQUIRES a workspace.
            let reqd = spec["inputSchema"]["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert!(
                !reqd.contains(&json!("workspace_id")),
                "{tool} must not require workspace_id"
            );
            assert_eq!(spec["mutating"], json!(false), "{tool}");
        }
        // An issue account may be omitted (sole account), so no Issues tool
        // requires it any more.
        for s in &specs {
            if s["category"] == json!("Issues") {
                let reqd = s["inputSchema"]["required"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                assert!(!reqd.contains(&json!("account_id")), "{}", s["name"]);
            }
        }
    }

    /// The workspace pin must be verifiable for EVERY tool: it either carries
    /// a workspace, resolves one (a named object / repo / artifact / probe),
    /// addresses no workspace-owned object, or is consciously denied to
    /// pinned tokens. A new tool that fits none of these fails here.
    #[test]
    fn every_tool_has_a_workspace_pin_story() {
        for spec in otto_tool_specs() {
            let name = spec["name"].as_str().unwrap();
            let short = name.strip_prefix("otto.").unwrap();
            let has_ws = spec["inputSchema"]["properties"]
                .get("workspace_id")
                .is_some();
            let ws_kind_ref = REF_ARGS.iter().any(|(t, _, k)| {
                *t == short
                    && crate::agent_refs::kind_of(k)
                        .is_some_and(|k| k.scope == crate::agent_refs::Scope::Workspace)
            });
            let covered = has_ws
                || ws_kind_ref
                || REPO_REF_TOOLS.contains(&short)
                || short == "list_repos"
                || DESIGN_WS_TOOLS.contains(&short)
                || PIN_PROBES.iter().any(|(t, ..)| *t == short)
                || pin_global(short)
                || PIN_UNVERIFIABLE.contains(&short);
            assert!(covered, "{short}: no workspace-pin classification");
        }
    }

    #[test]
    fn plain_ids_from_an_unpinned_caller_need_no_lookup() {
        let id = "01KZTKNK3Z8N6VD9Q0MTDQSJ3V";
        assert!(!refs_need_lookup(
            "get_workflow",
            &json!({"workflow_id": id}),
            false,
            false
        ));
        assert!(refs_need_lookup(
            "get_workflow",
            &json!({"workflow_id": "Nightly"}),
            false,
            false
        ));
        // A pinned token must learn a workspace-owned object's workspace.
        assert!(refs_need_lookup(
            "get_workflow",
            &json!({"workflow_id": id}),
            true,
            false
        ));
        // …but not a global row's.
        assert!(!refs_need_lookup(
            "k8s_top",
            &json!({"cluster_id": id}),
            true,
            false
        ));
        // Omitted issue account → the sole account is looked up.
        assert!(refs_need_lookup(
            "search_issues",
            &json!({"query":"x"}),
            false,
            false
        ));
        // A workspace NAME, a transition NAME, a pinned probe.
        assert!(refs_need_lookup(
            "list_sessions",
            &json!({"workspace_id":"Casino"}),
            false,
            false
        ));
        assert!(refs_need_lookup(
            "transition_issue",
            &json!({"account_id": id, "key":"K-1", "transition_id":"Done"}),
            false,
            false
        ));
        assert!(refs_need_lookup(
            "get_session",
            &json!({"session_id": id}),
            true,
            false
        ));
        // A pinned probe runs even when the caller names a workspace (the
        // pin-echo bypass): the executor ignores it for every probed tool.
        for (t, arg, ..) in PIN_PROBES {
            assert!(
                refs_need_lookup(
                    t,
                    &json!({ (*arg): id, "workspace_id": "ws-pin" }),
                    true,
                    false
                ),
                "{t}"
            );
        }
        // Unpinned: only an approval-gated tool (the probed workspace keys
        // the approval decision); a plain read is not probed.
        assert!(!refs_need_lookup(
            "get_session",
            &json!({"session_id": id}),
            false,
            false
        ));
        assert!(refs_need_lookup(
            "send_message",
            &json!({"session_id": id}),
            false,
            false
        ));
        // …and a read an agent rule force-approves: its card keys on the
        // probed workspace too (S5-305).
        assert!(refs_need_lookup(
            "get_session",
            &json!({"session_id": id}),
            false,
            true
        ));
    }

    /// S5-301: an approval-gated call naming a workspace-owned object by bare
    /// id (and no `workspace_id`) is looked up, so the decision keys on the
    /// OBJECT's workspace — never the calling session's.
    #[test]
    fn a_gated_bare_id_call_learns_the_objects_workspace() {
        let id = "01KZTKNK3Z8N6VD9Q0MTDQSJ3V";
        for (tool, arg) in [
            ("run_workflow", "workflow_id"),
            ("run_scheduled_task", "task_id"),
            ("update_scheduled_task", "task_id"),
            ("delete_scheduled_task", "task_id"),
        ] {
            assert!(tool_is_dangerous(tool), "{tool}");
            assert!(
                refs_need_lookup(tool, &json!({ arg: id }), false, false),
                "{tool}"
            );
        }
        // A plain read by id still costs nothing.
        assert!(!refs_need_lookup(
            "get_scheduled_task",
            &json!({"task_id": id}),
            false,
            false
        ));
    }

    /// S5-301 / S5-306: workspace-scoped auto-approve rules never apply to a
    /// tool whose target Otto cannot place in a workspace, nor to the global
    /// vault library (whose `workspace_id` only picks the role check).
    #[test]
    fn workspace_rules_skip_unverifiable_and_library_tools() {
        for t in [
            "approve_improvement_edit",
            "rollback_improvement_edit",
            "vault_write",
            "vault_delete",
            "vault_rename",
            "k8s_action",
        ] {
            assert!(workspace_rules_never_apply(t), "{t}");
        }
        for t in [
            "run_workflow",
            "run_scheduled_task",
            "send_message",
            "create_pr",
        ] {
            assert!(!workspace_rules_never_apply(t), "{t}");
        }
    }

    #[tokio::test]
    async fn otto_tools_invoke_enforces_profile_server_side_and_fails_closed() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let db: otto_state::DbPool = pool.into();
        let empty_q = std::collections::HashMap::new();

        // No profile: untouched.
        assert!(
            enforce_invoke_profile(&db, &empty_q, None, "otto.run_workflow")
                .await
                .is_ok()
        );

        // Built-in `git` profile allows git tools and forbids workflows.
        assert!(
            enforce_invoke_profile(&db, &empty_q, Some("git"), "otto.list_repos")
                .await
                .is_ok()
        );
        let denied = enforce_invoke_profile(&db, &empty_q, Some("git"), "otto.run_workflow")
            .await
            .expect_err("workflow must be denied under git profile");
        assert!(matches!(denied, Error::Forbidden(_)));

        // Query `?profile=` also enforced; unknown profile fails closed.
        let mut q = std::collections::HashMap::new();
        q.insert("profile".into(), "nonexistent-profile".into());
        let missing = enforce_invoke_profile(&db, &q, None, "otto.list_repos")
            .await
            .expect_err("unknown profile must fail closed");
        assert!(matches!(missing, Error::Invalid(_) | Error::NotFound(_)));

        // Conflicting query + body profiles fail closed with Invalid (400).
        q.insert("profile".into(), "git".into());
        let conflict = enforce_invoke_profile(&db, &q, Some("database"), "otto.list_repos")
            .await
            .expect_err("conflicting profile params must fail closed");
        assert!(matches!(conflict, Error::Invalid(_)));
    }
}
