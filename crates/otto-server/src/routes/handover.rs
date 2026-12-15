//! Agent handover: pass one agent's working context into another agent in the
//! same workspace — either a freshly spawned CLI or an already-running one — so
//! work a previous agent started can continue elsewhere.
//!
//! Endpoints:
//!  - `POST /api/v1/sessions/{id}/handover`       — deliver the handover
//!  - `POST /api/v1/sessions/{id}/handover/brief` — generate the brief for review
//!
//! Brief sources, best-effort and in order: the source agent's claude JSONL
//! transcript (or live PTY scrollback for other CLIs), plus the repo's git state
//! (branch / changed files / recent commits). That digest, weighted toward the
//! user's focus note, is summarized by the headless-claude planner. On any
//! summarizer failure it degrades to the raw digest rather than dropping context.
//!
//! Progress is visible live: the target carries `meta.handover_pending` while the
//! brief is prepared (cleared via `SessionMetaUpdated` when done), and a `Notice`
//! toast fires on completion/failure.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::Json;
use otto_core::api::{
    CreateSessionReq, HandoverBriefReq, HandoverBriefResp, HandoverReq, HandoverTarget,
};
use otto_core::domain::{Session, SessionKind, WorkspaceRole};
use otto_core::event::Event;
use otto_core::{Error, Id};
use otto_git::LocalGit;
use otto_sessions::SessionManager;

use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;

/// Upper bound on the raw context digest we feed the summarizer (chars). We keep
/// the *tail* (most recent work) when trimming.
const CONTEXT_CAP: usize = 24_000;
/// Total wait for the summarizer turn. A cold claude spawn alone can take
/// ~25-30s before it starts answering, so this is deliberately generous.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(120);

// One delivery/acknowledgement at a time per target. Persistent state lives in
// session metadata; this claim only prevents concurrent in-process workers.
static DELIVERIES: OnceLock<Mutex<HashSet<Id>>> = OnceLock::new();
struct DeliveryClaim(Id);
impl DeliveryClaim {
    fn acquire(id: &Id) -> Result<Self, ApiError> {
        let mut active = DELIVERIES
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !active.insert(id.clone()) {
            return Err(ApiError(Error::Conflict(
                "a handover operation is already active for this target".into(),
            )));
        }
        Ok(Self(id.clone()))
    }
}
impl Drop for DeliveryClaim {
    fn drop(&mut self) {
        DELIVERIES
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Delivery {
    id: Id,
    source_id: Id,
    state: String,
    brief: String,
    focus: String,
    archive_source: bool,
    include_git: bool,
    fast: bool,
    error: Option<String>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

async fn save_delivery(
    ctx: &ServerCtx,
    target: &Id,
    delivery: &mut Delivery,
    state: &str,
    error: Option<String>,
) -> ApiResult<Session> {
    delivery.state = state.into();
    delivery.error = error;
    delivery.updated_at = chrono::Utc::now();
    ctx.manager
        .update_meta(
            target,
            serde_json::json!({
                "handover_from": delivery.source_id,
                "handover_pending": matches!(state, "preparing" | "awaiting_target"),
                "handover": delivery,
            }),
        )
        .await
        .map_err(ApiError)
}

// ---------------------------------------------------------------------------
// Endpoint: deliver a handover
// ---------------------------------------------------------------------------

/// `POST /sessions/{id}/handover`
pub async fn handover_session(
    Path(source_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<HandoverReq>,
) -> ApiResult<Json<Session>> {
    begin_handover(source_id, ctx, user, req, None).await
}

async fn begin_handover(
    source_id: Id,
    ctx: ServerCtx,
    user: otto_core::domain::User,
    req: HandoverReq,
    expected: Option<Id>,
) -> ApiResult<Json<Session>> {
    let source = ctx.manager.get(&source_id).await.map_err(ApiError)?;
    require_agent(&source)?;
    crate::auth::require_ws_role(&ctx, &user, &source.workspace_id, WorkspaceRole::Editor).await?;
    // Owner-or-admin on the SOURCE: the brief digests the source's transcript /
    // scrollback, so handing it over is a read of that session's content — same
    // confinement as the terminal WS gate and the activity trail.
    crate::auth::require_session_owner_or_admin(&ctx, &user, &source).await?;

    // Resolve the target: spawn a new agent, or claim an existing one. Both end
    // up carrying `handover_from` (breadcrumb) and `handover_pending` (badge).
    let target = match &req.target {
        HandoverTarget::NewAgent { provider } => {
            let provider = provider.trim();
            if provider.is_empty() || provider == "shell" {
                return Err(ApiError(Error::Invalid(
                    "choose a reasoning agent provider; plain shells cannot receive handovers"
                        .into(),
                )));
            }
            let workspace = ctx
                .workspaces
                .get(&source.workspace_id)
                .await
                .map_err(ApiError)?;
            let title = req
                .title
                .as_ref()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| format!("Handover from {}", source.provider));
            let create_req = CreateSessionReq {
                kind: SessionKind::Agent,
                provider: Some(provider.to_string()),
                title: Some(title),
                cwd: Some(source.cwd.clone()),
                connection_id: None,
                model: None,
                meta: Some(serde_json::json!({
                    "handover_from": source.id,
                    "handover_pending": true,
                })),
            };
            ctx.manager
                .create(&workspace, &user.id, create_req, None)
                .await
                .map_err(ApiError)?
        }
        HandoverTarget::ExistingSession { session_id } => {
            let existing = ctx.manager.get(session_id).await.map_err(ApiError)?;
            require_agent(&existing)?;
            if existing.id == source.id {
                return Err(ApiError(Error::Invalid(
                    "cannot hand a session over to itself".into(),
                )));
            }
            if existing.workspace_id != source.workspace_id {
                return Err(ApiError(Error::Invalid(
                    "target session is in a different workspace".into(),
                )));
            }
            // The handover injects a prompt into the target's PTY — owner-or-admin
            // there too, or an Editor could drive another user's agent.
            crate::auth::require_session_owner_or_admin(&ctx, &user, &existing).await?;
            existing
        }
    };

    let claim = DeliveryClaim::acquire(&target.id)?;
    if let Some(expected) = expected {
        let current = ctx.manager.get(&target.id).await.map_err(ApiError)?;
        if current
            .meta
            .pointer("/handover/id")
            .and_then(serde_json::Value::as_str)
            != Some(expected.as_str())
        {
            return Err(ApiError(Error::Conflict(
                "handover changed; refresh before retrying".into(),
            )));
        }
        if !matches!(
            current
                .meta
                .pointer("/handover/state")
                .and_then(serde_json::Value::as_str),
            Some("failed" | "preparing" | "awaiting_target")
        ) {
            return Err(ApiError(Error::Conflict(
                "this handover has already been sent; confirm receipt instead".into(),
            )));
        }
    }
    let params = HandoverParams {
        focus: req.focus.unwrap_or_default(),
        brief: req.brief.filter(|b| !b.trim().is_empty()),
        include_git: req.include_git.unwrap_or(true),
        fast: req.fast.unwrap_or(false),
        archive_source: req.archive_source.unwrap_or(false),
    };
    let mut delivery = Delivery {
        id: otto_core::new_id(),
        source_id: source.id.clone(),
        state: "preparing".into(),
        brief: params.brief.clone().unwrap_or_default(),
        focus: params.focus.clone(),
        archive_source: params.archive_source,
        include_git: params.include_git,
        fast: params.fast,
        error: None,
        updated_at: chrono::Utc::now(),
    };
    let target = save_delivery(&ctx, &target.id, &mut delivery, "preparing", None).await?;
    spawn_handover_worker(ctx.clone(), source, target.clone(), params, delivery, claim);

    Ok(Json(target))
}

// ---------------------------------------------------------------------------
// Endpoint: generate the brief for review
// ---------------------------------------------------------------------------

/// `POST /sessions/{id}/handover/brief` — synchronous; blocks while summarizing.
pub async fn handover_brief(
    Path(source_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<HandoverBriefReq>,
) -> ApiResult<Json<HandoverBriefResp>> {
    let source = ctx.manager.get(&source_id).await.map_err(ApiError)?;
    require_agent(&source)?;
    crate::auth::require_ws_role(&ctx, &user, &source.workspace_id, WorkspaceRole::Editor).await?;
    // The brief exposes the source session's transcript — owner-or-admin only.
    crate::auth::require_session_owner_or_admin(&ctx, &user, &source).await?;

    let (brief, fallback, had_context) = generate_brief(
        &ctx,
        &source,
        &req.focus.unwrap_or_default(),
        req.include_git.unwrap_or(true),
        req.fast.unwrap_or(false),
    )
    .await;

    Ok(Json(HandoverBriefResp {
        brief,
        fallback,
        had_context,
    }))
}

fn require_agent(session: &Session) -> Result<(), ApiError> {
    if session.kind != SessionKind::Agent || session.provider == "shell" {
        return Err(ApiError(Error::Invalid(
            "handover requires a reasoning agent session; plain shells are not supported".into(),
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Background worker: build (or accept) the brief, inject it, signal completion
// ---------------------------------------------------------------------------

struct HandoverParams {
    focus: String,
    /// A pre-reviewed brief; when present, summarization is skipped.
    brief: Option<String>,
    include_git: bool,
    fast: bool,
    archive_source: bool,
}

fn spawn_handover_worker(
    ctx: ServerCtx,
    source: Session,
    target: Session,
    params: HandoverParams,
    mut delivery: Delivery,
    claim: DeliveryClaim,
) {
    otto_core::supervise::spawn_boxed(async move {
        let _claim = claim;
        let brief = match &params.brief {
            Some(b) => b.trim().to_string(),
            None => {
                let (brief, _fallback, _had) = generate_brief(
                    &ctx,
                    &source,
                    &params.focus,
                    params.include_git,
                    params.fast,
                )
                .await;
                brief
            }
        };
        let prompt = compose_handover_prompt(&source.provider, &brief, &params.focus);

        delivery.brief = brief;
        if save_delivery(&ctx, &target.id, &mut delivery, "awaiting_target", None)
            .await
            .is_err()
        {
            return; // Never send context we failed to preserve for recovery.
        }

        wait_for_ready(&ctx.manager, &target.id).await;
        let delivered = inject_handover_prompt(&ctx.manager, &target.id, &prompt).await;

        if delivered {
            let _ = save_delivery(&ctx, &target.id, &mut delivery, "sent", None).await;
            let _ = ctx.events.send(Event::Notice {
                level: "info".to_string(),
                title: "Handover sent".to_string(),
                body: format!(
                    "Brief sent to {}. Confirm receipt in the target's handover panel.",
                    target.title
                ),
            });
        } else {
            let _ = save_delivery(
                &ctx,
                &target.id,
                &mut delivery,
                "failed",
                Some("Could not submit the brief. Inspect the target before retrying.".into()),
            )
            .await;
            let _ = ctx.events.send(Event::Notice {
                level: "error".to_string(),
                title: "Handover failed".to_string(),
                body: format!("Could not deliver the brief to {}.", target.title),
            });
        }
    });
}

/// Retry a preserved failed/interrupted delivery. A sent delivery must be
/// acknowledged instead, so a double click cannot silently paste it twice.
#[derive(serde::Deserialize)]
pub struct DeliveryActionReq {
    pub delivery_id: Id,
}

pub async fn retry_handover(
    Path(target_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<DeliveryActionReq>,
) -> ApiResult<Json<Session>> {
    let target = ctx.manager.get(&target_id).await.map_err(ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &target.workspace_id, WorkspaceRole::Editor).await?;
    crate::auth::require_session_owner_or_admin(&ctx, &user, &target).await?;
    let delivery: Delivery =
        serde_json::from_value(target.meta.get("handover").cloned().unwrap_or_default())
            .map_err(|_| ApiError(Error::Invalid("no saved handover to retry".into())))?;
    if delivery.id != req.delivery_id {
        return Err(ApiError(Error::Conflict(
            "handover changed; refresh before retrying".into(),
        )));
    }
    if !matches!(
        delivery.state.as_str(),
        "failed" | "preparing" | "awaiting_target"
    ) {
        return Err(ApiError(Error::Conflict(
            "this handover has already been sent; confirm receipt instead".into(),
        )));
    }
    begin_handover(
        delivery.source_id,
        ctx,
        user,
        HandoverReq {
            target: HandoverTarget::ExistingSession {
                session_id: target_id,
            },
            title: None,
            focus: Some(delivery.focus),
            brief: Some(delivery.brief),
            include_git: Some(delivery.include_git),
            fast: Some(delivery.fast),
            archive_source: Some(delivery.archive_source),
        },
        Some(req.delivery_id),
    )
    .await
}

/// Explicit human confirmation establishes receipt, rather than pretending a
/// successful PTY write proves the target agent accepted a turn.
pub async fn acknowledge_handover(
    Path(target_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<DeliveryActionReq>,
) -> ApiResult<Json<Session>> {
    let _claim = DeliveryClaim::acquire(&target_id)?;
    let target = ctx.manager.get(&target_id).await.map_err(ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &target.workspace_id, WorkspaceRole::Editor).await?;
    crate::auth::require_session_owner_or_admin(&ctx, &user, &target).await?;
    let mut delivery: Delivery =
        serde_json::from_value(target.meta.get("handover").cloned().unwrap_or_default())
            .map_err(|_| ApiError(Error::Invalid("no saved handover to acknowledge".into())))?;
    if delivery.id != req.delivery_id {
        return Err(ApiError(Error::Conflict(
            "handover changed; refresh before acknowledging".into(),
        )));
    }
    if delivery.state == "acknowledged" {
        return Ok(Json(target));
    }
    if delivery.state != "sent" {
        return Err(ApiError(Error::Conflict(
            "only a sent handover can be acknowledged".into(),
        )));
    }
    if delivery.archive_source {
        let source = ctx
            .manager
            .get(&delivery.source_id)
            .await
            .map_err(ApiError)?;
        crate::auth::require_session_owner_or_admin(&ctx, &user, &source).await?;
        if source.workspace_id != target.workspace_id {
            return Err(ApiError(Error::Invalid(
                "handover source workspace changed".into(),
            )));
        }
        ctx.manager.archive(&source.id).await.map_err(ApiError)?;
    }
    Ok(Json(
        save_delivery(&ctx, &target_id, &mut delivery, "acknowledged", None).await?,
    ))
}

// ---------------------------------------------------------------------------
// Brief generation (shared by both endpoints)
// ---------------------------------------------------------------------------

/// Gather context (transcript/scrollback + optional git) and summarize it.
/// Returns `(brief, fallback, had_context)`. `fallback` is true when the
/// summarizer was unavailable and the brief is raw context; `had_context` is
/// false when nothing at all could be recovered.
async fn generate_brief(
    ctx: &ServerCtx,
    source: &Session,
    focus: &str,
    include_git: bool,
    fast: bool,
) -> (String, bool, bool) {
    let mut parts: Vec<String> = Vec::new();
    if let Some(work) = gather_source_context(ctx, source).await {
        parts.push(work);
    }
    if include_git {
        if let Some(git) = git_digest(ctx, &source.workspace_id, &source.cwd).await {
            parts.push(format!("=== GIT STATE ===\n{git}"));
        }
    }
    if parts.is_empty() {
        return (String::new(), false, false);
    }
    let context = parts.join("\n\n");

    let model = if fast { Some("haiku") } else { None };
    match ctx
        .orchestrator
        .run_agent(
            &summary_prompt(&context, focus),
            &source.cwd,
            model,
            SUMMARY_TIMEOUT,
        )
        .await
    {
        Ok(text) if !text.trim().is_empty() => (text.trim().to_string(), false, true),
        Ok(_) => (fallback_brief(&context), true, true),
        Err(e) => {
            tracing::warn!("handover: summary failed, using raw digest: {e}");
            (fallback_brief(&context), true, true)
        }
    }
}

// ---------------------------------------------------------------------------
// Context gathering: agent transcript / scrollback
// ---------------------------------------------------------------------------

#[cfg(test)]
use otto_transcript::handover::transcript_digest;
use otto_transcript::handover::{
    compose_handover_prompt, fallback_brief, find_claude_transcript, summary_prompt, tail_cap,
    transcript_digest_file,
};

/// A readable digest of what the source agent has been doing, or `None` when we
/// can't recover anything. Prefers the claude transcript (richer, survives an
/// exited session); falls back to the live terminal scrollback for other CLIs.
async fn gather_source_context(ctx: &ServerCtx, source: &Session) -> Option<String> {
    if ctx.manager.cli_family(&source.provider) == "claude" {
        if let Some(sid) = source.provider_session_id.as_deref() {
            // The project-dir scan and tail-seek digest are sync fs + CPU work:
            // run them on the blocking pool, not a worker.
            let (cwd, sid) = (source.cwd.clone(), sid.to_string());
            let digest = tokio::task::spawn_blocking(move || {
                let path = find_claude_transcript(&cwd, &sid)?;
                transcript_digest_file(&path, CONTEXT_CAP)
            })
            .await
            .ok()
            .flatten();
            if let Some(digest) = digest.filter(|d| !d.trim().is_empty()) {
                return Some(digest);
            }
        }
    }
    live_scrollback_digest(&ctx.manager, &source.id)
}

/// Best-effort plain text of the source agent's live terminal scrollback.
fn live_scrollback_digest(manager: &SessionManager, id: &Id) -> Option<String> {
    let handle = manager.live_handle(id)?;
    let bytes = handle.scrollback(600);
    if bytes.is_empty() {
        return None;
    }
    let text = strip_ansi(&String::from_utf8_lossy(&bytes));
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(tail_cap(text, CONTEXT_CAP))
    }
}

// ---------------------------------------------------------------------------
// Context gathering: git state
// ---------------------------------------------------------------------------

/// Component-wise: `~/repo-flows` is not inside `~/repo` (G-300).
fn repo_contains(repo: &str, cwd: &str) -> bool {
    std::path::Path::new(cwd).starts_with(repo)
}

/// Compact git orientation for the repo containing `cwd`: current branch,
/// changed files, and recent commit subjects. `None` when `cwd` isn't inside any
/// registered repo, or git can't be read. The summarizer runs in `cwd` so it can
/// dig into actual diffs itself — this is just the high-signal orientation.
async fn git_digest(ctx: &ServerCtx, workspace_id: &Id, cwd: &str) -> Option<String> {
    let repos = ctx.git_store.list_repos(workspace_id).await.ok()?;
    // Longest path prefix wins when nested repos share a workspace.
    let repo = repos
        .into_iter()
        .filter(|r| repo_contains(&r.path, cwd))
        .max_by_key(|r| r.path.len())?;

    let git = LocalGit::new(&repo.path);
    let status = git.status().await.ok()?;
    let commits = git.log(8, 0, false).await.unwrap_or_default();

    let mut out = format!("Branch: {}", status.branch);
    if status.ahead > 0 || status.behind > 0 {
        out.push_str(&format!(
            " (ahead {}, behind {})",
            status.ahead, status.behind
        ));
    }
    out.push('\n');

    if status.changes.is_empty() {
        out.push_str("Working tree clean.\n");
    } else {
        out.push_str(&format!("Changed files ({}):\n", status.changes.len()));
        for c in status.changes.iter().take(40) {
            out.push_str(&format!("  {} {}\n", c.kind, c.path));
        }
        if status.changes.len() > 40 {
            out.push_str(&format!("  …and {} more\n", status.changes.len() - 40));
        }
    }

    if !commits.is_empty() {
        out.push_str("Recent commits:\n");
        for c in commits.iter().take(8) {
            out.push_str(&format!("  {} {}\n", c.short_sha, c.subject));
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Prompt assembly + injection
// ---------------------------------------------------------------------------

/// Wait for a freshly spawned agent's TUI to draw and go quiet before typing.
/// Mirrors the planner's settle logic; bails after a cap so we still try to
/// inject even if the CLI never produces the expected idle window.
async fn wait_for_ready(manager: &SessionManager, id: &Id) {
    const SETTLE: Duration = Duration::from_millis(500);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(handle) = manager.live_handle(id) {
            if !handle.scrollback(1).is_empty() && handle.last_output_at().elapsed() >= SETTLE {
                return;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Type the brief into the receiving agent as a single message. Bracketed paste
/// (`ESC[200~ … ESC[201~`) keeps the multi-line brief from submitting on its
/// first newline; a trailing `\r` then sends it. Returns whether it landed.
///
/// `SessionManager::submit_text` does exactly that (the same control-byte strip
/// — the brief quotes another session's transcript, so an embedded `ESC[201~`
/// must not end the paste — and the same 200 ms paste-to-Enter wait) while
/// holding the session's submit lock, so a broadcast or `/message` can't land
/// its paste or Enter between ours.
#[doc(hidden)]
pub async fn inject_handover_prompt(manager: &SessionManager, id: &Id, prompt: &str) -> bool {
    if let Err(e) = manager.submit_text(id, prompt).await {
        tracing::warn!(session = %id, "handover: submit failed: {e}");
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

/// Strip ANSI/VT control sequences from terminal scrollback, leaving readable
/// text. Handles CSI (`ESC[…`), OSC (`ESC]…` ended by BEL or ST) and lone
/// two-char escapes; passes printable text, tabs, and newlines through.
fn strip_ansi(s: &str) -> String {
    otto_core::text::strip_ansi(s)
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sibling_checkout_is_not_inside_the_repo() {
        assert!(repo_contains("/x/repo", "/x/repo/src"));
        assert!(repo_contains("/x/repo", "/x/repo"));
        assert!(!repo_contains("/x/repo", "/x/repo-flows/src"));
    }

    #[test]
    fn a_target_has_only_one_delivery_claim_until_it_is_released() {
        let id = otto_core::new_id();
        let first = DeliveryClaim::acquire(&id).unwrap_or_else(|_| panic!("first claim"));
        assert!(DeliveryClaim::acquire(&id).is_err());
        drop(first);
        assert!(DeliveryClaim::acquire(&id).is_ok());
    }

    #[test]
    fn plain_shell_is_not_a_handover_agent() {
        let session = Session {
            id: "target".into(),
            workspace_id: "workspace".into(),
            kind: SessionKind::Agent,
            provider: "shell".into(),
            title: "Terminal".into(),
            status: otto_core::domain::SessionStatus::Running,
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "user".into(),
            created_at: chrono::Utc::now(),
            last_active_at: chrono::Utc::now(),
            archived: false,
            meta: serde_json::json!({"nested_provider": "claude"}),
        };
        assert!(
            require_agent(&session).is_err(),
            "shell metadata is not proof of an active reasoning agent"
        );
        let mut reasoning = session;
        reasoning.provider = "codex".into();
        assert!(require_agent(&reasoning).is_ok());
    }

    #[test]
    fn tail_cap_keeps_recent_and_marks_truncation() {
        assert_eq!(tail_cap("short", 100), "short");
        let capped = tail_cap("0123456789", 4);
        assert!(capped.ends_with("6789"));
        assert!(capped.starts_with("…(earlier context trimmed)"));
    }

    #[test]
    fn tail_cap_respects_char_boundaries() {
        // 5 × 2-byte chars; cap mid-char must not panic.
        let _ = tail_cap("ααααα", 3);
    }

    #[test]
    fn strip_ansi_removes_color_and_cursor_moves() {
        let raw = "\x1b[1;32mhello\x1b[0m\r\n\x1b[2Kworld\x07";
        assert_eq!(strip_ansi(raw), "hello\nworld");
    }

    #[test]
    fn strip_ansi_removes_osc_titles() {
        let raw = "\x1b]0;window title\x07kept";
        assert_eq!(strip_ansi(raw), "kept");
    }

    #[test]
    fn transcript_digest_extracts_roles_and_tools() {
        let jsonl = concat!(
            r#"{"type":"summary","summary":"meta"}"#,
            "\n",
            r#"{"message":{"role":"user","content":[{"type":"text","text":"add a feature"}]}}"#,
            "\n",
            r#"{"message":{"role":"assistant","content":[{"type":"text","text":"on it"},{"type":"tool_use","name":"Edit"}]}}"#,
            "\n",
        );
        let d = transcript_digest(jsonl, 10_000);
        assert!(d.contains("USER: add a feature"), "got: {d}");
        assert!(d.contains("ASSISTANT: on it"), "got: {d}");
        assert!(d.contains("[tools: Edit]"), "got: {d}");
    }

    #[test]
    fn transcript_digest_handles_string_content() {
        let jsonl = r#"{"message":{"role":"user","content":"plain string"}}"#;
        assert!(transcript_digest(jsonl, 1000).contains("USER: plain string"));
    }

    #[test]
    fn transcript_digest_file_matches_full_parse_across_tail_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.jsonl");
        let mut full = String::new();
        // > 1 MiB prefix with multi-byte UTF-8 so the 512 KiB seek lands mid-line/UTF-8.
        for i in 0..1200 {
            full.push_str(&format!(
                r#"{{"message":{{"role":"user","content":"turn {i} — αβγδ {} "}}}}"#,
                "x".repeat(900)
            ));
            full.push('\n');
        }
        // Append trailing metadata noise + real turns.
        for i in 0..40 {
            full.push_str(&format!(
                r#"{{"type":"progress","payload":"{}"}}"#,
                "p".repeat(500)
            ));
            full.push('\n');
            full.push_str(&format!(
                r#"{{"message":{{"role":"assistant","content":[{{"type":"text","text":"reply {i} with details"}},{{"type":"tool_use","name":"Read"}}]}}}}"#
            ));
            full.push('\n');
        }
        std::fs::write(&path, &full).unwrap();
        let expected = transcript_digest(&full, CONTEXT_CAP);
        let actual = transcript_digest_file(&path, CONTEXT_CAP).unwrap();
        assert_eq!(
            actual, expected,
            "tail-seek digest must match full digest byte-for-byte"
        );

        // Also verify window expansion when the final 512 KiB is mostly metadata.
        let path2 = dir.path().join("sparse_tail.jsonl");
        let mut sparse = String::new();
        for i in 0..60 {
            sparse.push_str(&format!(
                r#"{{"message":{{"role":"user","content":"earlier turn {i} {}"}}}}"#,
                "y".repeat(600)
            ));
            sparse.push('\n');
        }
        for _ in 0..600 {
            sparse.push_str(&format!(
                r#"{{"type":"progress","blob":"{}"}}"#,
                "z".repeat(1000)
            ));
            sparse.push('\n');
        }
        sparse.push_str(r#"{"message":{"role":"assistant","content":"final answer"}}"#);
        sparse.push('\n');
        std::fs::write(&path2, &sparse).unwrap();
        assert_eq!(
            transcript_digest_file(&path2, CONTEXT_CAP).unwrap(),
            transcript_digest(&sparse, CONTEXT_CAP)
        );
    }

    #[test]
    fn compose_prompt_includes_brief_and_focus() {
        let p = compose_handover_prompt("claude", "the brief", "ship the API");
        assert!(p.contains("another agent (claude)"));
        assert!(p.contains("=== HANDOVER BRIEF ===\nthe brief"));
        assert!(p.contains("ship the API"));
    }

    #[test]
    fn compose_prompt_omits_empty_sections() {
        let p = compose_handover_prompt("codex", "", "   ");
        assert!(!p.contains("HANDOVER BRIEF"));
        assert!(!p.contains("WHAT TO FOCUS ON"));
        assert!(p.contains("taking over an in-progress task"));
    }

    #[test]
    fn summary_prompt_weaves_in_focus() {
        let p = summary_prompt("some context", "the auth layer");
        assert!(p.contains("prioritize: the auth layer"));
        assert!(p.contains("some context"));
    }

    #[test]
    fn summary_prompt_without_focus_has_no_priority_line() {
        let p = summary_prompt("ctx", "  ");
        assert!(!p.contains("prioritize:"));
    }
}
