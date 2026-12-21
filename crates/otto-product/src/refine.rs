//! The story Chat: one conversation on a Product story (the merged Chat and
//! Refine tabs).
//!
//! The PO talks to an agent that sees a relevance-bounded context bundle (the
//! story's best body, its mockups and attachments with text ones inlined, open
//! questions and notes — `chat::assemble_context`) plus the replayed thread
//! history. Two kinds of output, both explicit:
//! - a proposed story body ALWAYS becomes a new `suggested` version
//!   (`ProductService::propose_story_body`), never an in-place edit; Rewrite
//!   reviews and publishes it;
//! - `actions` (questions, notes, a design diagram) come back as cards the PO
//!   applies one at a time (`chat_actions`, `POST …/apply`).
//!
//! Each turn is one managed `run_session_turn` (provider-selectable), driven
//! with the **last `HISTORY_TURN_CAP` messages replayed in the prompt**. The
//! agent returns `{reply, updated_story_md?, summary?, actions?}`; a reply in
//! the earlier Discovery Chat shape (prose + a fenced `{actions:[…]}` block)
//! is read too, and its `apply_draft` folds into the suggested body.
//!
//! Routes (registered in `orchestrator_routes()` because the turn engine needs the
//! product repo, the refinement repo, and the orchestrator together):
//!   POST /api/v1/product/stories/{sid}/refinement-threads   (ws editor) → RefinementThread
//!   GET  /api/v1/product/stories/{sid}/refinement-threads   (ws viewer) → RefinementThread[]
//!   GET  /api/v1/product/refinement-threads/{tid}           (ws viewer) → {thread, messages}
//!   POST /api/v1/product/refinement-threads/{tid}/messages  (ws editor) → TurnResp
//!   POST /api/v1/product/refinement-threads/{tid}/apply     (ws editor) → ApplyResult
//!   POST /api/v1/product/refinement-threads/{tid}/archive   (ws editor) → RefinementThread

use std::path::Path as FsPath;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::Json;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{new_id, Error, Id};
use otto_state::{NewRefinementMessage, NewRefinementThread, RefinementMessage, RefinementThread};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::warn;

use crate::chat::{GroundedAttachment, InaccessibleMaterial};
use crate::chat_actions::{apply_story_action, card_actions, ActionTarget, ApplyReq, ApplyResult};
use crate::host::ProductStudioHost;
use crate::http::{ApiError, ApiResult, CurrentUser};

/// No-progress window for a refinement turn — a *stuck* window, NOT a wall-clock
/// cap (the hard PTY cap lives in `claude_pty.rs`). Matches the discovery planner.
const REFINE_NO_PROGRESS: Duration = Duration::from_secs(150);
/// Replay at most the last N messages into the prompt (bound prompt growth).
const HISTORY_TURN_CAP: usize = 40;

// ---------------------------------------------------------------------------
// Request / response bodies
// ---------------------------------------------------------------------------

/// Request body for `POST /product/stories/{sid}/refinement-threads`.
#[derive(Debug, Default, Deserialize)]
pub struct CreateThreadReq {
    /// Optionally link a discovery run so its findings seed the agent's context.
    #[serde(default)]
    pub discovery_run_id: Option<String>,
    /// Override the thread title (defaults to `"Refinement"`).
    #[serde(default)]
    pub title: Option<String>,
    /// Optional repository path override (validated against the workspace root
    /// or git checkout). When omitted, binds to `story.cwd` if configured.
    #[serde(default)]
    pub cwd: Option<String>,
}

/// A thread plus its full message transcript and read-only repo branch snapshot.
#[derive(Debug, Serialize)]
pub struct ThreadDetail {
    pub thread: RefinementThread,
    pub messages: Vec<RefinementMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_snapshot: Option<RepoSnapshot>,
}

/// Request body for `POST /product/refinement-threads/{tid}/messages`.
#[derive(Debug, Deserialize)]
pub struct SendMessageReq {
    pub body: String,
    /// Unique per-request identity used by Stop; omit for legacy callers.
    #[serde(default)]
    pub turn_id: Option<String>,
    /// Agent provider to run this turn on (built-in or custom, e.g. grok).
    /// Empty/absent = default agent (resolved request → workspace → global →
    /// claude). Each turn replays the whole thread history in the prompt, so a
    /// per-turn provider is self-contained.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional model alias for this turn (empty = the thread's model, else the
    /// provider default).
    #[serde(default)]
    pub model: Option<String>,
    /// Optional user-selected git branch or ref to pin for this turn. Resolved
    /// strictly read-only without mutating working-tree files.
    #[serde(default)]
    pub branch: Option<String>,
    /// Optional explicit allowlist of approved attachment IDs for this turn.
    /// Unlisted attachments are excluded; missing/unreadable IDs are flagged.
    #[serde(default)]
    pub approved_attachment_ids: Option<Vec<String>>,
}

/// Pinned, strictly read-only snapshot of the repository bound to a Story Chat
/// thread/turn (OT-32.26).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSnapshot {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_out_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_branches: Vec<String>,
    pub dirty: bool,
    pub read_only: bool,
    pub is_repo_bound: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inaccessible_reason: Option<String>,
}

/// Complete grounding record attached to a Story Chat turn so answers cite
/// exact branch revisions and approved mockup versions while flagging
/// inaccessible or unapproved material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnGrounding {
    pub repo: RepoSnapshot,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_attachments: Vec<GroundedAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inaccessible_materials: Vec<InaccessibleMaterial>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_unapproved_attachments: Vec<String>,
}

/// Result of one conversational turn: the persisted user + agent messages,
/// whether a `suggested` version was written (with its number), the action
/// cards the agent proposed, and the pinned grounding snapshot.
#[derive(Debug, Serialize)]
pub struct TurnResp {
    pub user_message: RefinementMessage,
    pub agent_message: RefinementMessage,
    pub story_updated: bool,
    pub version_no: Option<i64>,
    pub actions: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grounding: Option<TurnGrounding>,
}

// ---------------------------------------------------------------------------
// Workspace resolution helper
// ---------------------------------------------------------------------------

/// Load a thread, resolve its story → workspace, and role-check the caller.
/// Returns the loaded thread on success (404 when the thread is absent).
async fn thread_with_role(
    ctx: &dyn ProductStudioHost,
    user: &User,
    tid: &Id,
    role: WorkspaceRole,
) -> ApiResult<RefinementThread> {
    let thread = ctx
        .refinement_repo()
        .get_thread(tid)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("refinement thread {tid}"))))?;
    let story = ctx
        .product_repo()
        .get_story(&thread.story_id)
        .await
        .map_err(ApiError)?;
    ctx.roles().check(user, &story.workspace_id, role).await?;
    Ok(thread)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `POST /product/stories/{sid}/refinement-threads` — create a refinement thread
/// on a story (Editor). Binds the thread to the user-selected repository path
/// (`req.cwd` → `story.cwd`, validated against the workspace root or a git
/// checkout) so Story Chat is grounded in the real repository snapshot instead
/// of an empty scratch folder; falls back to an isolated scratch dir under
/// `data_dir/product/refine/` only when no valid repo is configured.
pub async fn create_thread(
    Path(sid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<CreateThreadReq>>,
) -> ApiResult<Json<RefinementThread>> {
    let req = body.map(|b| b.0).unwrap_or_default();

    // Resolve the story + Editor role-check via its workspace.
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;

    let ws_root = ctx
        .workspaces()
        .get(&story.workspace_id)
        .await
        .ok()
        .map(|w| w.root_path);
    let discovery_run_id = req.discovery_run_id.filter(|r| !r.trim().is_empty());
    let cwd = resolve_thread_cwd(
        req.cwd.as_deref(),
        story.cwd.as_deref(),
        ws_root.as_deref(),
        ctx.data_dir(),
    )
    .map_err(ApiError)?;

    let title = req
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "Refinement".to_string());

    let thread = ctx
        .refinement_repo()
        .create_thread(NewRefinementThread {
            story_id: story.id.clone(),
            workspace_id: story.workspace_id.clone(),
            discovery_run_id,
            cwd,
            title,
            model: None,
            created_by: user.id.clone(),
        })
        .await
        .map_err(ApiError)?;
    Ok(Json(thread))
}

/// `GET /product/stories/{sid}/refinement-threads` — list a story's refinement
/// threads, newest first (Viewer).
pub async fn list_threads(
    Path(sid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<RefinementThread>>> {
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let threads = ctx
        .refinement_repo()
        .list_threads_for_story(&sid)
        .await
        .map_err(ApiError)?;
    Ok(Json(threads))
}

/// `GET /product/refinement-threads/{tid}` — a thread + its full transcript
/// (Viewer).
pub async fn get_thread(
    Path(tid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<ThreadDetail>> {
    let thread = thread_with_role(&ctx, &user, &tid, WorkspaceRole::Viewer).await?;
    let messages = ctx
        .refinement_repo()
        .list_messages(&tid)
        .await
        .map_err(ApiError)?;
    let repo_snapshot = Some(inspect_repo_snapshot(&thread.cwd, None).await);
    Ok(Json(ThreadDetail {
        thread,
        messages,
        repo_snapshot,
    }))
}

/// `POST /product/refinement-threads/{tid}/archive` — archive a thread (Editor),
/// returning the reloaded (archived) thread.
pub async fn archive_thread(
    Path(tid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<RefinementThread>> {
    thread_with_role(&ctx, &user, &tid, WorkspaceRole::Editor).await?;
    ctx.refinement_repo()
        .archive_thread(&tid)
        .await
        .map_err(ApiError)?;
    let thread = ctx
        .refinement_repo()
        .get_thread(&tid)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("refinement thread {tid}"))))?;
    Ok(Json(thread))
}

/// `POST /product/refinement-threads/{tid}/messages` — one conversational turn
/// (Editor). The synchronous turn engine:
///   1. Resolve thread + Editor.
///   2. Persist the user message.
///   3. Gather context: the story bundle (`chat::assemble_context`) and the
///      history (last `HISTORY_TURN_CAP`, without the new message).
///   4. Build the one-shot prompt.
///   5. `create_dir_all(&thread.cwd)` (best-effort) BEFORE the agent run.
///   6. `run_session_turn` (history replayed in the prompt).
///   7. Parse the reply (tolerant; malformed → reply=raw, no update, no cards).
///   8. On a proposed body: write a `suggested` version + emit `ProductChanged`.
///   9. Persist the agent message (meta `{story_updated, version_no, actions?}`)
///      + record a Product event.
///  10. Return the user + agent messages, the update result and the cards.
pub async fn send_message(
    Path(tid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<SendMessageReq>,
) -> ApiResult<Json<TurnResp>> {
    // Dropping the HTTP response must not release the turn while its managed
    // session still owns cleanup. Stop continues to address the same task.
    crate::studio_turn::complete(async move {
        send_message_inner(Path(tid), State(ctx), CurrentUser(user), Json(req)).await
    })
    .await
}

async fn send_message_inner(
    Path(tid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<SendMessageReq>,
) -> ApiResult<Json<TurnResp>> {
    // 1. Resolve thread + Editor role-check.
    let thread = thread_with_role(&ctx, &user, &tid, WorkspaceRole::Editor).await?;
    let _story_turn = crate::story_lifecycle::claim(&thread.story_id).await?;
    let turn = crate::studio_turn::claim_with_id(
        "refinement",
        &thread.workspace_id,
        &tid,
        req.turn_id.as_deref(),
    )?;
    let thread = thread_with_role(&ctx, &user, &tid, WorkspaceRole::Editor).await?;

    let story = ctx
        .product_repo()
        .get_story(&thread.story_id)
        .await
        .map_err(ApiError)?;

    // 2. Persist the user message.
    let user_message = ctx
        .refinement_repo()
        .create_message(NewRefinementMessage {
            thread_id: tid.clone(),
            role: "user".into(),
            body: req.body.clone(),
            meta_json: None,
        })
        .await
        .map_err(ApiError)?;

    // 3. Gather grounded story bundle (approved attachments + version tags),
    //    read-only repo snapshot (pinned branch + commit SHA, never mutating
    //    source files), and bounded tail history concurrently.
    let (bundle, repo_snapshot, history) = tokio::join!(
        crate::chat::assemble_grounded_context(
            &ctx,
            &thread.story_id,
            req.approved_attachment_ids.as_deref(),
        ),
        inspect_repo_snapshot(&thread.cwd, req.branch.as_deref()),
        async {
            ctx.refinement_repo()
                .list_recent_messages(&tid, Some(&user_message.id), HISTORY_TURN_CAP)
                .await
                .unwrap_or_default()
        },
    );

    let mut inaccessible_materials = bundle.inaccessible_materials;
    if let Some(reason) = &repo_snapshot.inaccessible_reason {
        let (kind, identifier) = match repo_snapshot.selected_branch.as_deref() {
            Some(b) => ("branch".to_string(), b.to_string()),
            None => ("repository".to_string(), repo_snapshot.cwd.clone()),
        };
        inaccessible_materials.push(InaccessibleMaterial {
            kind,
            identifier,
            reason: reason.clone(),
        });
    }
    let grounding = TurnGrounding {
        repo: repo_snapshot,
        approved_attachments: bundle.approved_attachments,
        inaccessible_materials,
        excluded_unapproved_attachments: bundle.excluded_unapproved_attachments,
    };

    // 4. Build the one-shot grounded prompt.
    let prompt =
        build_grounded_turn_prompt(&bundle.context_md, Some(&grounding), &history, &req.body);

    // 5. Ensure scratch thread cwd exists (only for scratch dirs under
    //    `data_dir/product/refine`; never mutate or create arbitrary repo paths).
    let scratch_root = ctx.data_dir().join("product/refine");
    if FsPath::new(&thread.cwd).starts_with(&scratch_root) {
        if let Err(e) = tokio::fs::create_dir_all(&thread.cwd).await {
            warn!("product_refine: create_dir_all({}) failed: {e}", thread.cwd);
        }
    }

    // 6. Run the agent as a managed, provider-aware Otto session (history
    //    replayed in the prompt, so each turn is self-contained): `existing:
    //    None` gives a fresh session per turn, visible in Agents and drivable by
    //    any configured provider. Provider precedence: request → workspace
    //    default → global default → claude.
    let ws = ctx
        .workspaces()
        .get(&story.workspace_id)
        .await
        .map_err(ApiError)?;
    let provider = ctx
        .resolve_provider(Some(&ws), req.provider.as_deref())
        .await
        .map_err(ApiError)?;
    let mut meta = json!({
        "source": "product_refine",
        "story_id": thread.story_id,
        "thread_id": tid,
        "read_only_snapshot": true,
    });
    if let Some(ref b) = grounding.repo.selected_branch {
        meta["selected_branch"] = json!(b);
    }
    if let Some(ref sha) = grounding.repo.commit_sha {
        meta["commit_sha"] = json!(sha);
    }
    // Model: this turn's override, else the thread's stored model.
    if let Some(m) = req
        .model
        .as_deref()
        .or(thread.model.as_deref())
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        meta["model"] = json!(m);
    }
    turn.check_running()?;
    let (raw, _sid) = ctx
        .run_session_turn(
            &ws,
            &user,
            None,
            &format!("Chat: {}", story.title),
            &thread.cwd,
            &provider,
            meta,
            &prompt,
            REFINE_NO_PROGRESS,
            turn.cancel(),
        )
        .await?;

    turn.check_running()?;
    // 7. Parse — tolerant; malformed/missing → reply=raw, no update, no cards.
    let parsed = parse_turn(&raw);

    // 8. A proposed body becomes a `suggested` version (never an in-place edit).
    let mut version_no: Option<i64> = None;
    if let Some(updated) = parsed.updated_story_md.as_deref() {
        let v = ctx
            .product()
            .propose_story_body(
                &thread.story_id,
                parsed.title.as_deref(),
                updated,
                parsed.summary.clone(),
                &user.id,
            )
            .await
            .map_err(ApiError)?;
        version_no = Some(v.version_no);
        let _ = ctx.events().send(otto_core::event::Event::ProductChanged {
            workspace_id: story.workspace_id.clone(),
            story_id: thread.story_id.clone(),
            section: "refine".into(),
            status: "suggested".into(),
        });
    }
    let story_updated = version_no.is_some();

    // 9. Persist the agent message (with the turn-outcome + grounding meta) + a Product event.
    let agent_message = ctx
        .refinement_repo()
        .create_message(NewRefinementMessage {
            thread_id: tid.clone(),
            role: "agent".into(),
            body: parsed.reply,
            meta_json: Some(
                turn_meta_with_grounding(version_no, &parsed.actions, Some(&grounding)).to_string(),
            ),
        })
        .await
        .map_err(ApiError)?;
    let _ = ctx
        .product_repo()
        .add_event(otto_state::NewEvent {
            story_id: thread.story_id.clone(),
            section: "refine".into(),
            kind: "refined".into(),
            summary: parsed.summary.unwrap_or_else(|| "Chat turn".into()),
            actor_id: Some(user.id.clone()),
            meta_json: Some(
                json!({
                    "thread_id": tid,
                    "version_no": version_no,
                    "messages": [
                        {
                            "id": user_message.id,
                            "source_kind": "refinement_thread",
                            "author": user.id,
                            "created_at": user_message.created_at.to_rfc3339(),
                            "body": user_message.body,
                        },
                        {
                            "id": agent_message.id,
                            "source_kind": "refinement_thread",
                            "author": "agent",
                            "created_at": agent_message.created_at.to_rfc3339(),
                            "body": agent_message.body,
                        },
                    ],
                })
                .to_string(),
            ),
        })
        .await;

    // 10. Return both messages, the update result, the cards, and the grounding snapshot.
    Ok(Json(TurnResp {
        user_message,
        agent_message,
        story_updated,
        version_no,
        actions: parsed.actions,
        grounding: Some(grounding),
    }))
}

/// `POST /product/refinement-threads/{tid}/apply` — apply ONE card the agent
/// proposed in this conversation (Editor): questions, notes or a diagram, on
/// the shared rules in `chat_actions`.
pub async fn apply_action(
    Path(tid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<ApplyReq>,
) -> ApiResult<Json<ApplyResult>> {
    let thread = thread_with_role(&ctx, &user, &tid, WorkspaceRole::Editor).await?;
    let target = ActionTarget {
        story_id: &thread.story_id,
        workspace_id: &thread.workspace_id,
        user_id: &user.id,
    };
    let result = apply_story_action(ctx.product(), ctx.canvas_repo(), &target, &req.action)
        .await
        .map_err(ApiError)?;
    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// Repository snapshot & grounding helpers (OT-32.26)
// ---------------------------------------------------------------------------

/// Resolve the working directory for a Story Chat thread:
/// 1. Explicit `req_cwd` (validated; 400 on invalid path),
/// 2. Story's configured `story_cwd` (validated; falls back to scratch with a
///    warning only if the stored path is stale/invalid),
/// 3. Fresh scratch dir under `data_dir/product/refine/<ulid>`.
pub(crate) fn resolve_thread_cwd(
    req_cwd: Option<&str>,
    story_cwd: Option<&str>,
    ws_root: Option<&str>,
    data_dir: &FsPath,
) -> Result<String, Error> {
    if let Some(c) = req_cwd.map(str::trim).filter(|c| !c.is_empty()) {
        return crate::service::validate_agent_cwd(c, ws_root);
    }
    if let Some(c) = story_cwd.map(str::trim).filter(|c| !c.is_empty()) {
        match crate::service::validate_agent_cwd(c, ws_root) {
            Ok(valid) => return Ok(valid),
            Err(e) => {
                warn!(
                    "product_refine: stored story cwd rejected ({e}); falling back to scratch dir"
                )
            }
        }
    }
    Ok(data_dir
        .join("product/refine")
        .join(new_id())
        .to_string_lossy()
        .to_string())
}

async fn run_git_readonly(cwd: &str, args: &[&str]) -> Option<String> {
    let out = otto_git_cmd::hardened_command()
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Inspect a repository snapshot strictly read-only (never checks out a branch
/// and never writes to the working tree). Resolves the pinned commit SHA for
/// `selected_branch` (or `HEAD` when omitted) and enumerates competing local
/// branches so Story Chat answers cite exact branch revisions and flag
/// inaccessible branches.
pub async fn inspect_repo_snapshot(cwd: &str, selected_branch: Option<&str>) -> RepoSnapshot {
    let requested_branch = selected_branch
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string);

    let path = FsPath::new(cwd);
    if !path.is_dir() {
        return RepoSnapshot {
            cwd: cwd.to_string(),
            repo_root: None,
            checked_out_branch: None,
            selected_branch: requested_branch.clone(),
            commit_sha: None,
            short_sha: None,
            other_branches: Vec::new(),
            dirty: false,
            read_only: true,
            is_repo_bound: false,
            inaccessible_reason: Some(format!("repository directory '{cwd}' is not accessible")),
        };
    }

    let Some(repo_root) = run_git_readonly(cwd, &["rev-parse", "--show-toplevel"]).await else {
        let inaccessible_reason = requested_branch
            .as_ref()
            .map(|b| format!("branch '{b}' was requested, but '{cwd}' is not a git repository"));
        return RepoSnapshot {
            cwd: cwd.to_string(),
            repo_root: None,
            checked_out_branch: None,
            selected_branch: requested_branch,
            commit_sha: None,
            short_sha: None,
            other_branches: Vec::new(),
            dirty: false,
            read_only: true,
            is_repo_bound: false,
            inaccessible_reason,
        };
    };

    let checked_out_branch = run_git_readonly(cwd, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .filter(|s| !s.is_empty());
    let branches_raw = run_git_readonly(
        cwd,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
    )
    .await
    .unwrap_or_default();
    let all_branches: Vec<String> = branches_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let dirty = run_git_readonly(cwd, &["status", "--porcelain"])
        .await
        .is_some_and(|s| !s.is_empty());

    let (effective_branch, commit_sha, inaccessible_reason) = if let Some(ref req_b) =
        requested_branch
    {
        // Guard against option injection in git rev-parse.
        if req_b.starts_with('-') {
            (
                Some(req_b.clone()),
                None,
                Some(format!("invalid branch/ref '{req_b}'")),
            )
        } else {
            let rev_expr = format!("{req_b}^{{commit}}");
            match run_git_readonly(cwd, &["rev-parse", "--verify", "--quiet", &rev_expr]).await {
                Some(sha) if !sha.is_empty() => (Some(req_b.clone()), Some(sha), None),
                _ => (
                    Some(req_b.clone()),
                    None,
                    Some(format!(
                        "selected branch/ref '{req_b}' was not found or is inaccessible in repository"
                    )),
                ),
            }
        }
    } else {
        let sha = run_git_readonly(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .await
            .filter(|s| !s.is_empty());
        (checked_out_branch.clone(), sha, None)
    };

    let short_sha = commit_sha
        .as_deref()
        .map(|s| s[..s.len().min(12)].to_string());
    let other_branches = all_branches
        .into_iter()
        .filter(|b| effective_branch.as_deref() != Some(b.as_str()))
        .collect();

    RepoSnapshot {
        cwd: cwd.to_string(),
        repo_root: Some(repo_root),
        checked_out_branch,
        selected_branch: effective_branch,
        commit_sha,
        short_sha,
        other_branches,
        dirty,
        read_only: true,
        is_repo_bound: true,
        inaccessible_reason,
    }
}

/// Render the grounding block injected into the Story Chat prompt so the agent
/// cites the exact selected branch/revision and approved mockup versions,
/// respects read-only source boundaries, and flags inaccessible material.
pub(crate) fn format_grounding_section(grounding: &TurnGrounding) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    out.push_str("## Grounded Context (Read-Only Snapshot)\n");
    out.push_str(
        "- STRICT READ-ONLY RULE: Never modify, create, delete, or checkout files in the user's repository.\n",
    );
    out.push_str(
        "- CITATION RULE: Cite the exact selected branch/commit revision and approved mockup/attachment version tags in your answer. Explicitly flag any inaccessible or unapproved material instead of guessing.\n",
    );

    let r = &grounding.repo;
    if r.is_repo_bound {
        let _ = writeln!(
            out,
            "- Repository snapshot: {}",
            r.repo_root.as_deref().unwrap_or(&r.cwd)
        );
        match (&r.selected_branch, &r.short_sha) {
            (Some(branch), Some(sha)) => {
                let _ = writeln!(out, "- Selected branch & revision: `{branch}` @ `{sha}`");
                if r.checked_out_branch.as_deref() != Some(branch.as_str()) {
                    let _ = writeln!(
                        out,
                        "- Working tree is currently on `{}`; inspect `{branch}` read-only via `git show {sha}:<path>` without running `git checkout`.",
                        r.checked_out_branch.as_deref().unwrap_or("HEAD")
                    );
                }
            }
            (Some(branch), None) => {
                let _ = writeln!(
                    out,
                    "- Selected branch: `{branch}` (UNRESOLVED / INACCESSIBLE)"
                );
            }
            (None, Some(sha)) => {
                let _ = writeln!(out, "- Pinned commit: `{sha}`");
            }
            (None, None) => {
                let _ = writeln!(out, "- Repository has no resolved HEAD commit.");
            }
        }
        if !r.other_branches.is_empty() {
            let _ = writeln!(
                out,
                "- Other branches present (do NOT conflate with selected branch): {}",
                r.other_branches.join(", ")
            );
        }
        if r.dirty {
            out.push_str("- Working tree status: dirty (uncommitted changes present; rely on pinned revision when citing branch state).\n");
        }
    } else {
        let _ = writeln!(
            out,
            "- Repository snapshot: none bound (scratch working dir `{}`)",
            r.cwd
        );
    }

    if !grounding.approved_attachments.is_empty() {
        out.push_str("### Approved Attachments & Mockups (cite exact versions)\n");
        for a in &grounding.approved_attachments {
            let _ = writeln!(
                out,
                "- `{}` · version `{}` ({})",
                a.filename, a.version, a.mime
            );
        }
    }

    if !grounding.excluded_unapproved_attachments.is_empty() {
        out.push_str("### Unapproved Attachments (excluded — do not assume contents)\n");
        for name in &grounding.excluded_unapproved_attachments {
            let _ = writeln!(out, "- {name}");
        }
    }

    if !grounding.inaccessible_materials.is_empty() {
        out.push_str("### Inaccessible Material (flag these gaps in your answer)\n");
        for m in &grounding.inaccessible_materials {
            let _ = writeln!(out, "- [{}] `{}`: {}", m.kind, m.identifier, m.reason);
        }
    }

    out.push('\n');
    out
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested, no DB)
// ---------------------------------------------------------------------------

/// The agent message's meta: the turn outcome, plus the cards when there are
/// any (the UI renders them from here when it reloads the thread).
#[allow(dead_code)]
fn turn_meta(version_no: Option<i64>, actions: &[Value]) -> Value {
    turn_meta_with_grounding(version_no, actions, None)
}

fn turn_meta_with_grounding(
    version_no: Option<i64>,
    actions: &[Value],
    grounding: Option<&TurnGrounding>,
) -> Value {
    let mut meta = json!({ "story_updated": version_no.is_some(), "version_no": version_no });
    if !actions.is_empty() {
        meta["actions"] = Value::Array(actions.to_vec());
    }
    if let Some(g) = grounding {
        if let Ok(v) = serde_json::to_value(g) {
            meta["grounding"] = v;
        }
    }
    meta
}

/// Build the one-shot turn prompt: framing + the JSON contract, the story
/// bundle, the replayed history and the new PO message last. The contract is
/// load-bearing (`parse_turn` reads the reply against it). The first line is
/// the `OTTO_TASK: discovery_chat` sentinel, which routes the deterministic
/// E2E stub (whose prose + `actions` reply `parse_turn` also reads).
#[cfg_attr(not(test), allow(dead_code))]
fn build_turn_prompt(context: &str, history: &[RefinementMessage], new_message: &str) -> String {
    build_grounded_turn_prompt(context, None, history, new_message)
}

fn build_grounded_turn_prompt(
    context: &str,
    grounding: Option<&TurnGrounding>,
    history: &[RefinementMessage],
    new_message: &str,
) -> String {
    let mut s = String::new();

    // 1. Framing + the JSON contract (verbatim — load-bearing).
    s.push_str(
        "OTTO_TASK: discovery_chat\n\
         You are the Product Owner's partner on this story. The story may be empty — \
         help research, ask the right questions, surface edge cases, and improve \
         clarity, completeness and acceptance criteria. When the PO asks for changes, \
         produce an improved FULL story body; it is saved as a suggestion the PO reviews, \
         never applied directly. Respond ONLY as a single JSON object: \
         {\"reply\": \"conversational reply to the PO, in markdown\", \"updated_story_md\": \
         \"full new story markdown, or null if no change this turn\", \"summary\": \"≤1 line \
         of what changed, or null\", \"actions\": [optional concrete proposals the PO \
         approves one by one]}.\n\
         Supported actions:\n\
           {\"type\":\"add_questions\",\"questions\":[{\"text\":\"…\",\"rationale\":\"…\",\"category\":\"…\"}]}\n\
           {\"type\":\"add_notes\",\"notes\":[{\"body\":\"…\"}]}\n\
           {\"type\":\"create_canvas\",\"title\":\"…\",\"mermaid\":\"sequenceDiagram…\"}\n\
         Omit `actions` when you have no concrete proposal. A story body goes in \
         `updated_story_md`, never in an action.\n\n",
    );

    // 2. Grounding snapshot + the story bundle.
    let has_grounding = grounding.is_some();
    if has_grounding || !context.trim().is_empty() {
        s.push_str("# Context\n");
        if let Some(g) = grounding {
            s.push_str(&format_grounding_section(g));
        }
        if !context.trim().is_empty() {
            s.push_str(context);
            s.push('\n');
        }
    }

    // 3. Replayed history (chronological).
    if !history.is_empty() {
        s.push_str("## Conversation so far\n");
        use std::fmt::Write as _;
        for m in history {
            let who = if m.role == "agent" { "Agent" } else { "PO" };
            let _ = writeln!(s, "{who}: {}", m.body);
        }
        s.push('\n');
    }

    // 4. The new PO message, last.
    s.push_str("## New message from the PO\nPO: ");
    s.push_str(new_message);
    s.push('\n');

    s
}

/// One parsed turn reply.
#[derive(Debug, Default, PartialEq)]
struct ParsedTurn {
    reply: String,
    /// A proposed full story body (→ a `suggested` version).
    updated_story_md: Option<String>,
    /// The proposal's title, when the agent named one (an `apply_draft`).
    title: Option<String>,
    summary: Option<String>,
    /// Card actions only (see `chat_actions::CARD_ACTIONS`).
    actions: Vec<Value>,
}

/// Parse a turn reply. Tolerant, never panics, never loses the agent's words:
/// - a `{reply, updated_story_md?, summary?, actions?}` object is the contract;
/// - otherwise prose + a fenced/bare `{actions:[…]}` block (the earlier
///   Discovery Chat shape) is split by `chat::split_actions`;
/// - anything else is `reply = raw` with no update and no cards.
///
/// An `apply_draft` action never becomes a card: its `body_md` is the
/// proposed body when `updated_story_md` is absent (Refine's rule: a body is
/// always a suggestion). JSON `null` / empty strings are `None`.
fn parse_turn(raw: &str) -> ParsedTurn {
    let text = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
    };
    // Shape predicate: a quoted `{…}` before the real object (a config
    // snippet, an example) must not shadow it — taking the first span fell
    // back to the raw text and DROPPED `updated_story_md`.
    let mut turn = ParsedTurn::default();
    let raw_actions: Vec<Value> = match otto_core::text::extract_json_where(raw, |v| {
        v.get("reply").is_some_and(Value::is_string)
    }) {
        Some(v) => {
            turn.reply = v["reply"].as_str().unwrap_or_default().to_string();
            turn.updated_story_md = text(&v, "updated_story_md");
            turn.summary = text(&v, "summary");
            v.get("actions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        }
        None => {
            let (markdown, actions_json) = crate::chat::split_actions(raw);
            turn.reply = if actions_json.is_some() {
                markdown
            } else {
                raw.to_string()
            };
            actions_json
                .and_then(|j| serde_json::from_str::<Vec<Value>>(&j).ok())
                .unwrap_or_default()
        }
    };
    if turn.updated_story_md.is_none() {
        if let Some(draft) = raw_actions
            .iter()
            .find(|a| a.get("type").and_then(Value::as_str) == Some("apply_draft"))
        {
            turn.updated_story_md = text(draft, "body_md");
            if turn.updated_story_md.is_some() {
                turn.title = text(draft, "title");
            }
        }
    }
    turn.actions = card_actions(&raw_actions);
    turn
}

/// Stop exactly the caller's turn and wait for managed-session cleanup.
pub async fn stop_turn(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<crate::chat::StopTurnReq>,
) -> ApiResult<Json<crate::chat::StopTurnResp>> {
    let conversation = thread_with_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let stopped =
        crate::studio_turn::stop("refinement", &conversation.workspace_id, &id, &req.turn_id).await;
    Ok(Json(crate::chat::StopTurnResp { stopped }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use otto_state::RefinementMessage;

    fn msg(role: &str, body: &str) -> RefinementMessage {
        RefinementMessage {
            id: "m".into(),
            thread_id: "t".into(),
            role: role.into(),
            body: body.into(),
            meta_json: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn prompt_includes_context_history_and_the_actions_contract() {
        let history = vec![msg("user", "add edge cases"), msg("agent", "sure, which?")];
        let context = "## Latest version\n# Login flow\n\nAs a user I log in.\n\n## Open questions\n- lockout?\n";
        let p = build_turn_prompt(context, &history, "tighten the AC for lockout");
        assert!(p.starts_with("OTTO_TASK: discovery_chat\n")); // E2E stub sentinel
        assert!(p.contains("single JSON object")); // framing + JSON contract
        for kind in ["add_questions", "add_notes", "create_canvas"] {
            assert!(p.contains(kind), "contract names {kind}");
        }
        assert!(!p.contains("apply_draft"), "a body is never an action");
        assert!(p.contains("As a user I log in.")); // story bundle
        assert!(p.contains("- lockout?"));
        assert!(p.contains("PO: add edge cases")); // replayed history
        assert!(p.contains("Agent: sure, which?"));
        assert!(p.ends_with("PO: tighten the AC for lockout\n")); // new message last
    }

    #[test]
    fn parse_extracts_reply_and_updated_body() {
        let raw = r##"Here you go: {"reply":"updated the ACs","updated_story_md":"# New body","summary":"added lockout AC"}"##;
        let t = parse_turn(raw);
        assert_eq!(t.reply, "updated the ACs");
        assert_eq!(t.updated_story_md.as_deref(), Some("# New body"));
        assert_eq!(t.summary.as_deref(), Some("added lockout AC"));
        assert!(t.actions.is_empty());
    }

    #[test]
    fn parse_malformed_preserves_reply_no_update() {
        let raw = "I couldn't format JSON but here are my thoughts...";
        let t = parse_turn(raw);
        assert_eq!(t.reply, raw); // whole raw reply preserved
        assert!(t.updated_story_md.is_none()); // no story update
        assert!(t.summary.is_none());
        assert!(t.actions.is_empty());
    }

    #[test]
    fn parse_null_updated_is_none() {
        let raw = r#"{"reply":"no change needed","updated_story_md":null,"summary":null}"#;
        let t = parse_turn(raw);
        assert_eq!(t.reply, "no change needed");
        assert!(t.updated_story_md.is_none()); // JSON null → None (no version written)
    }

    #[test]
    fn parse_skips_a_decoy_object_before_the_reply() {
        // A quoted config object comes first; the turn object follows. The
        // first-span parse fell back to raw text and dropped the update.
        let raw = r##"The flag lives in `{"feature":"lockout","enabled":true}`. {"reply":"added the lockout AC","updated_story_md":"# Body v2"}"##;
        let t = parse_turn(raw);
        assert_eq!(t.reply, "added the lockout AC");
        assert_eq!(t.updated_story_md.as_deref(), Some("# Body v2"));
    }

    #[test]
    fn a_turn_returns_card_actions_beside_the_reply() {
        let raw = r##"{"reply":"Two things to pin down.","updated_story_md":null,"actions":[
            {"type":"add_questions","questions":[{"text":"Who can unlock?","category":"security"}]},
            {"type":"add_notes","notes":[{"body":"billing has a lockout too"}]},
            {"type":"create_canvas","title":"Lockout","mermaid":"flowchart TD\n A-->B"},
            {"type":"delete_everything"}
        ]}"##;
        let t = parse_turn(raw);
        assert_eq!(t.reply, "Two things to pin down.");
        assert!(t.updated_story_md.is_none());
        let kinds: Vec<_> = t
            .actions
            .iter()
            .map(|a| a["type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["add_questions", "add_notes", "create_canvas"]);
        // The cards ride on the agent message so a reload renders them.
        let meta = turn_meta(None, &t.actions);
        assert_eq!(meta["story_updated"], false);
        assert_eq!(meta["actions"].as_array().unwrap().len(), 3);
        assert!(turn_meta(Some(4), &[]).get("actions").is_none());
    }

    #[test]
    fn a_discovery_style_apply_draft_becomes_the_suggested_body_not_a_card() {
        // The earlier Discovery Chat shape (and the E2E stub's reply): prose +
        // a fenced actions block whose `apply_draft` carries the body.
        let raw = "Here's a first cut.\n\n```json\n{\"actions\":[\
            {\"type\":\"apply_draft\",\"title\":\"Lockout\",\"body_md\":\"## Summary\\nLock after 5 tries\"},\
            {\"type\":\"add_questions\",\"questions\":[{\"text\":\"SLA?\"}]}]}\n```";
        let t = parse_turn(raw);
        assert_eq!(t.reply, "Here's a first cut.");
        assert_eq!(
            t.updated_story_md.as_deref(),
            Some("## Summary\nLock after 5 tries")
        );
        assert_eq!(t.title.as_deref(), Some("Lockout"));
        assert_eq!(t.actions.len(), 1, "only the question card remains");
        assert_eq!(t.actions[0]["type"], "add_questions");
    }

    #[test]
    fn an_explicit_body_wins_over_an_apply_draft_action() {
        let raw = r##"{"reply":"ok","updated_story_md":"# From the contract","actions":[{"type":"apply_draft","title":"X","body_md":"# From the action"}]}"##;
        let t = parse_turn(raw);
        assert_eq!(t.updated_story_md.as_deref(), Some("# From the contract"));
        assert!(t.title.is_none());
        assert!(t.actions.is_empty());
    }

    #[test]
    fn resolve_thread_cwd_binds_to_story_repo_instead_of_empty_scratch() {
        let td = tempfile::tempdir().unwrap();
        let repo_dir = td.path().join("repo");
        std::fs::create_dir_all(repo_dir.join(".git")).unwrap();
        let data_dir = td.path().join("data");

        let bound =
            resolve_thread_cwd(None, Some(repo_dir.to_str().unwrap()), None, &data_dir).unwrap();
        let canon_repo = std::fs::canonicalize(&repo_dir).unwrap();
        assert_eq!(bound, canon_repo.to_string_lossy());

        // Missing/unset story.cwd falls back to a fresh scratch directory.
        let scratch = resolve_thread_cwd(None, None, None, &data_dir).unwrap();
        assert!(
            FsPath::new(&scratch).starts_with(data_dir.join("product/refine")),
            "expected scratch fallback, got {scratch}"
        );

        // Explicit invalid request cwd is rejected with 400 (Invalid).
        let err = resolve_thread_cwd(
            Some("/nonexistent/otto/repo/path"),
            Some(repo_dir.to_str().unwrap()),
            None,
            &data_dir,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn inspect_repo_snapshot_pins_selected_conflicting_branch_without_touching_files() {
        let td = tempfile::tempdir().unwrap();
        let repo = td.path();
        let run_git = |args: &[&str]| {
            let repo = repo.to_path_buf();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                let out = otto_git_cmd::hardened_command()
                    .arg("-C")
                    .arg(&repo)
                    .args(&args)
                    .env("GIT_AUTHOR_NAME", "Otto Test")
                    .env("GIT_AUTHOR_EMAIL", "test@otto.local")
                    .env("GIT_COMMITTER_NAME", "Otto Test")
                    .env("GIT_COMMITTER_EMAIL", "test@otto.local")
                    .output()
                    .await
                    .unwrap();
                assert!(
                    out.status.success(),
                    "git {:?} failed: {}",
                    args,
                    String::from_utf8_lossy(&out.stderr)
                );
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            }
        };

        run_git(&["init", "-b", "branch-a"]).await;
        tokio::fs::write(repo.join("rules.txt"), "limit = 3\n")
            .await
            .unwrap();
        run_git(&["add", "rules.txt"]).await;
        run_git(&["commit", "-m", "initial branch-a"]).await;
        let sha_a = run_git(&["rev-parse", "HEAD"]).await;

        // Create a conflicting second branch with different rule value.
        run_git(&["checkout", "-b", "branch-b"]).await;
        tokio::fs::write(repo.join("rules.txt"), "limit = 10\n")
            .await
            .unwrap();
        run_git(&["add", "rules.txt"]).await;
        run_git(&["commit", "-m", "conflicting branch-b"]).await;
        let sha_b = run_git(&["rev-parse", "HEAD"]).await;
        assert_ne!(sha_a, sha_b);

        // Return working tree to branch-a, then pin Story Chat to branch-b.
        run_git(&["checkout", "branch-a"]).await;
        let snap_b = inspect_repo_snapshot(repo.to_str().unwrap(), Some("branch-b")).await;
        assert!(snap_b.is_repo_bound);
        assert!(snap_b.read_only);
        assert_eq!(snap_b.checked_out_branch.as_deref(), Some("branch-a"));
        assert_eq!(snap_b.selected_branch.as_deref(), Some("branch-b"));
        assert_eq!(snap_b.commit_sha.as_deref(), Some(sha_b.as_str()));
        assert_eq!(snap_b.other_branches, vec!["branch-a".to_string()]);
        assert!(snap_b.inaccessible_reason.is_none());

        // Working tree files and checked-out branch MUST remain untouched.
        let disk_contents = tokio::fs::read_to_string(repo.join("rules.txt"))
            .await
            .unwrap();
        assert_eq!(disk_contents, "limit = 3\n");
        assert_eq!(
            run_git(&["rev-parse", "--abbrev-ref", "HEAD"]).await,
            "branch-a"
        );

        // Requesting a missing branch flags it as inaccessible without crashing.
        let missing = inspect_repo_snapshot(repo.to_str().unwrap(), Some("no-such-branch")).await;
        assert!(missing.commit_sha.is_none());
        assert!(missing
            .inaccessible_reason
            .as_deref()
            .is_some_and(|r| r.contains("no-such-branch")));
    }

    #[test]
    fn grounded_turn_prompt_cites_branch_mockup_version_and_flags_inaccessible_material() {
        let grounding = TurnGrounding {
            repo: RepoSnapshot {
                cwd: "/work/app".into(),
                repo_root: Some("/work/app".into()),
                checked_out_branch: Some("branch-a".into()),
                selected_branch: Some("branch-b".into()),
                commit_sha: Some("abcdef0123456789abcdef0123456789abcdef01".into()),
                short_sha: Some("abcdef012345".into()),
                other_branches: vec!["branch-a".into()],
                dirty: false,
                read_only: true,
                is_repo_bound: true,
                inaccessible_reason: None,
            },
            approved_attachments: vec![GroundedAttachment {
                id: "att-1".into(),
                filename: "checkout-flow.mmd".into(),
                mime: "text/vnd.mermaid".into(),
                version: "v2 (sha256:998877665544)".into(),
                sha256: Some("99887766554433221100".into()),
                path: "/data/product/attachments/s1/checkout-flow.mmd".into(),
                inlined: true,
            }],
            inaccessible_materials: vec![InaccessibleMaterial {
                kind: "attachment".into(),
                identifier: "att-missing".into(),
                reason: "requested attachment was not found on this story".into(),
            }],
            excluded_unapproved_attachments: vec!["draft-unapproved.png (att-9)".into()],
        };

        let prompt = build_grounded_turn_prompt(
            "## Latest version\n# Checkout\n",
            Some(&grounding),
            &[],
            "Which retry limit applies?",
        );
        assert!(prompt.contains("STRICT READ-ONLY RULE"));
        assert!(prompt.contains("`branch-b` @ `abcdef012345`"));
        assert!(prompt.contains("git show abcdef012345:<path>"));
        assert!(prompt.contains("Other branches present"));
        assert!(prompt.contains("branch-a"));
        assert!(prompt.contains("`checkout-flow.mmd` · version `v2 (sha256:998877665544)`"));
        assert!(prompt.contains("draft-unapproved.png (att-9)"));
        assert!(prompt.contains("[attachment] `att-missing`"));

        let meta = turn_meta_with_grounding(None, &[], Some(&grounding));
        assert_eq!(meta["grounding"]["repo"]["selected_branch"], "branch-b");
        assert_eq!(meta["grounding"]["repo"]["short_sha"], "abcdef012345");
        assert_eq!(
            meta["grounding"]["approved_attachments"][0]["version"],
            "v2 (sha256:998877665544)"
        );
    }
}
