//! Product Story Analysis REST router.
//!
//! Two-tier routing:
//!   - Collection routes: `/workspaces/{ws}/product/...` (workspace in path)
//!   - Item routes:       `/product/<entity>/{id}`       (flat; workspace resolved from row)
//!
//! Reads require workspace `Viewer`; mutations require workspace `Editor`.
//! The server nests this under `/api/v1`.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_state::{
    LearningPatch, NewEvent, NewLearning, NewNote, NewQuestion, NewTranscript, ProductRepo,
    QuestionPatch, StoryPatch, TestcasePatch,
};
use serde::Deserialize;

use crate::host::ProductStudioHost;
use crate::service::ProductService;
use crate::types::{
    BulkApproveTestcasesReq, ConfirmAssumptionReq, CreateChildReq, FormatPreviewReq, NewDraftReq,
    NewLearningReq, NewNoteReq, NewQuestionReq, NewTranscriptReq, PlanImpactReq, PostQuestionsReq,
    PublishAsRfcReq, PublishAsStoryReq, PublishTestsReq, RedactedPreviewReq, ReleaseNotesTraceReq,
    ReorderTestcasesReq, StoryIntelligenceReport, StoryIntelligenceReq, TerminologyCheckReq,
    UpdateDraftReq, UpdateLearningReq, UpdateNoteReq, UpdateQuestionReq, UpdateStoryReq,
    UpdateTestcaseReq,
};

// ---------------------------------------------------------------------------
// Context trait
// ---------------------------------------------------------------------------

/// Host-application context required by the product router.
pub trait ProductCtx: Send + Sync + 'static {
    fn product(&self) -> &Arc<ProductService>;
    fn product_repo(&self) -> &ProductRepo;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    /// Root directory of story attachment files
    /// (`data_dir/product/attachments`). `DELETE /product/stories/{sid}` removes
    /// `<root>/<sid>/` best-effort after the rows are gone; implementors without
    /// a filesystem (tests) return `None` and only the rows are deleted.
    fn attachments_root(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// Root of the design-assist scratch dirs (`data_dir/product/mockup_assist`,
    /// one `<attachment_id>/` per artifact — see `otto-server::mockup_assist`).
    /// Removed best-effort with the story's attachments on delete.
    fn mockup_scratch_root(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// Attachment repo, used only to enumerate a story's attachment ids before
    /// the rows go (for the scratch-dir cleanup above). `None` = skip.
    fn attachment_repo(&self) -> Option<&otto_state::ProductAttachmentRepo> {
        None
    }
    /// The workspace's root folder, for validating a story `cwd` on PATCH
    /// (S4-13). Default `None` (then only temp dirs / git checkouts pass).
    fn workspace_root<'a>(
        &'a self,
        _ws: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async { None })
    }
    /// Stop every live agent of `story_id` — analysis agents AND the
    /// rewrite / test-generation / plan sessions (trip their cancel flags so
    /// the recovery loop does not retry, then kill the sessions) — called by
    /// `DELETE /product/stories/{sid}` BEFORE the rows go (S4-23), so deleted
    /// stories don't keep agents burning budget until the next restart.
    /// Default: no-op (hosts without sessions).
    fn stop_story_agents<'a>(
        &'a self,
        _story_id: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

impl ProductCtx for Arc<dyn ProductCtx> {
    fn product(&self) -> &Arc<ProductService> {
        (**self).product()
    }
    fn product_repo(&self) -> &ProductRepo {
        (**self).product_repo()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn attachments_root(&self) -> Option<std::path::PathBuf> {
        (**self).attachments_root()
    }
    fn mockup_scratch_root(&self) -> Option<std::path::PathBuf> {
        (**self).mockup_scratch_root()
    }
    fn attachment_repo(&self) -> Option<&otto_state::ProductAttachmentRepo> {
        (**self).attachment_repo()
    }
    fn workspace_root<'a>(
        &'a self,
        ws: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        (**self).workspace_root(ws)
    }
    fn stop_story_agents<'a>(
        &'a self,
        story_id: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        (**self).stop_story_agents(story_id)
    }
}

// ---------------------------------------------------------------------------
// Error → response
// ---------------------------------------------------------------------------

/// `otto_core::Error` as an RFC-7807-ish `Problem` response (same status
/// mapping as `otto-server`'s `ApiError`).
#[derive(Debug)]
pub struct ApiError(pub Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!("internal error: {}", self.0);
        }
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiError>;

/// Extractor for the authenticated user (the [`AuthUser`] extension the
/// host's auth middleware inserts); rejects with 401 when absent. Mirrors
/// `otto-server`'s `auth::CurrentUser` for the handlers that moved here.
#[derive(Debug, Clone)]
pub struct CurrentUser(pub otto_core::domain::User);

impl<S> axum::extract::FromRequestParts<S> for CurrentUser
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<AuthUser>()
            .map(|a| CurrentUser(a.0.clone()))
            .ok_or(ApiError(Error::Unauthorized))
    }
}

// ---------------------------------------------------------------------------
// Path extractors — collection tier (workspace-scoped)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct WsPath {
    ws: Id,
}

// ---------------------------------------------------------------------------
// Path extractors — item tier (flat)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct StoryId {
    sid: Id,
}

#[derive(Deserialize)]
struct VersionId {
    vid: Id,
}

#[derive(Deserialize)]
struct AnalysisId {
    aid: Id,
}

#[derive(Deserialize)]
struct QuestionId {
    qid: Id,
}

#[derive(Deserialize)]
struct NoteId {
    nid: Id,
}

#[derive(Deserialize)]
struct TestcaseId {
    tid: Id,
}

#[derive(Deserialize)]
struct RunId {
    rid: Id,
}

#[derive(Deserialize)]
struct LearningId {
    lid: Id,
}

#[derive(Deserialize)]
struct TranscriptItemId {
    trid: Id,
}

// ---------------------------------------------------------------------------
// Query extractors
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ActiveQuery {
    #[serde(default)]
    active: Option<bool>,
}

#[derive(Deserialize)]
struct SectionQuery {
    #[serde(default)]
    section: Option<String>,
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the product router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn ProductCtx>) -> Router {
    Router::new()
        // ---- Collection routes (workspace-prefixed) ----
        // Stories
        .route(
            "/workspaces/{ws}/product/stories",
            get(list_stories).post(import_story),
        )
        // Learnings
        .route(
            "/workspaces/{ws}/product/learnings",
            get(list_learnings).post(create_learning),
        )
        // ---- Item routes (flat /product/<entity>/{id}) ----
        // Stories
        .route(
            "/product/stories/{sid}",
            get(get_story).patch(patch_story).delete(delete_story),
        )
        .route("/product/stories/{sid}/refresh", post(refresh_story))
        // Epic tree: file a `story` / `doc` child under an epic.
        .route("/product/stories/{sid}/children", post(create_child))
        // Versions (under-story collection + flat version item)
        .route("/product/stories/{sid}/versions", get(list_versions))
        .route("/product/versions/{vid}", get(get_version))
        .route("/product/versions/{vid}/publish", post(publish_version))
        .route(
            "/product/versions/{vid}/merge-preview",
            post(preview_publish_merge),
        )
        // Requirement-revision impact review against existing plan / tests / designs (OT-32.01)
        .route(
            "/product/stories/{sid}/plan/impact",
            get(get_plan_impact).post(post_plan_impact),
        )
        // Provenance classification: supported requirements vs agent assumptions (OT-32.03)
        .route(
            "/product/stories/{sid}/provenance",
            get(get_story_provenance),
        )
        .route(
            "/product/stories/{sid}/provenance/confirm",
            post(confirm_story_assumption),
        )
        // Pass 5 local intelligence & preflight routes (OT-32.04 .. OT-32.25; zero external writes)
        .route(
            "/product/stories/{sid}/intelligence",
            get(get_story_intelligence).post(post_story_intelligence),
        )
        .route(
            "/product/stories/{sid}/format-preview",
            post(post_story_format_preview),
        )
        .route(
            "/product/stories/{sid}/redacted-preview",
            post(post_story_redacted_preview),
        )
        .route(
            "/product/stories/{sid}/terminology-check",
            post(post_story_terminology_check),
        )
        .route(
            "/product/stories/{sid}/release-notes-trace",
            post(post_story_release_notes_trace),
        )
        // Analyses (under-story collection + flat analysis item)
        .route("/product/stories/{sid}/analyses", get(list_analyses))
        .route("/product/analyses/{aid}", get(get_analysis))
        // Questions (under-story collection + flat question item)
        .route(
            "/product/stories/{sid}/questions",
            get(list_questions).post(create_question),
        )
        .route(
            "/product/stories/{sid}/questions/post",
            post(post_questions),
        )
        .route(
            "/product/questions/{qid}",
            patch(update_question).delete(delete_question),
        )
        // Notes (under-story collection + flat note item)
        .route(
            "/product/stories/{sid}/notes",
            get(list_notes).post(create_note),
        )
        .route(
            "/product/notes/{nid}",
            patch(update_note).delete(delete_note),
        )
        // Events
        .route("/product/stories/{sid}/events", get(list_events))
        // Testcases
        .route("/product/stories/{sid}/testcases", get(list_testcase_runs))
        .route("/product/testcases/{tid}", patch(update_testcase))
        // NOTE: /product/testcase-runs/{rid}/approve is registered in otto-server
        // (modules.rs) so it can trigger skill self-improvement. Registering it
        // here too would cause an axum duplicate-route panic at startup.
        .route("/product/testcase-runs/{rid}/publish", post(publish_tests))
        // Bulk-approve a selected subset of draft test cases within a run.
        .route(
            "/product/testcase-runs/{rid}/testcases/bulk-approve",
            post(bulk_approve_testcases),
        )
        // Persist a new display ordering for the run's cases.
        .route(
            "/product/testcase-runs/{rid}/testcases/reorder",
            post(reorder_testcases),
        )
        // Inject bundle
        .route("/product/stories/{sid}/inject", get(get_inject))
        // Learnings (flat item)
        .route(
            "/product/learnings/{lid}",
            patch(update_learning).delete(delete_learning),
        )
        .route("/product/learnings/{lid}/accept", post(accept_learning))
        // Drafts
        .route("/workspaces/{ws}/product/drafts", post(create_draft))
        // Draft body update
        .route("/product/stories/{sid}/draft", patch(update_draft_body))
        // Transcripts
        .route(
            "/product/stories/{sid}/transcripts",
            get(list_transcripts).post(create_transcript),
        )
        .route(
            "/product/stories/{sid}/transcripts/search",
            get(search_transcripts),
        )
        .route(
            "/product/transcripts/{trid}",
            get(get_transcript).delete(delete_transcript),
        )
        // Publish discovery
        .route(
            "/product/stories/{sid}/publish-as-rfc",
            post(publish_as_rfc),
        )
        .route(
            "/product/stories/{sid}/publish-as-story",
            post(publish_as_story),
        )
        .with_state(ctx)
}

/// Build the story-studio router (analysis/rewrite/tests/plan launchers,
/// linked canvases, refinement threads, discovery chats, attachments and
/// annotations). Paths are relative to the `/api/v1` mount point.
pub fn studio_router(ctx: Arc<dyn ProductStudioHost>) -> Router {
    Router::new()
        .route(
            "/workspaces/{id}/product/stories/{sid}/analyze",
            post(crate::analysis::analyze),
        )
        .route(
            "/workspaces/{id}/product/lenses",
            get(crate::analysis::product_lenses),
        )
        .route(
            "/workspaces/{id}/product/stories/{sid}/rewrite",
            post(crate::analysis::rewrite),
        )
        .route(
            "/workspaces/{id}/product/stories/{sid}/testcases/generate",
            post(crate::analysis::generate_tests),
        )
        .route(
            "/workspaces/{id}/product/stories/{sid}/plan/generate",
            post(crate::analysis::generate_plan),
        )
        .route(
            "/workspaces/{id}/product/stories/{sid}/plan",
            post(crate::analysis::save_plan),
        )
        .route(
            "/product/stories/{sid}/linked-canvases",
            get(list_linked_canvases),
        )
        .route(
            "/product/stories/{sid}/refinement-threads",
            post(crate::refine::create_thread).get(crate::refine::list_threads),
        )
        .route(
            "/product/refinement-threads/{tid}",
            get(crate::refine::get_thread),
        )
        .route(
            "/product/refinement-threads/{tid}/messages",
            post(crate::refine::send_message),
        )
        .route(
            "/product/refinement-threads/{tid}/stop",
            post(crate::refine::stop_turn),
        )
        .route(
            "/product/refinement-threads/{tid}/apply",
            post(crate::refine::apply_action),
        )
        .route(
            "/product/refinement-threads/{tid}/archive",
            post(crate::refine::archive_thread),
        )
        .route(
            "/product/stories/{sid}/discovery-chats",
            post(crate::chat::create_chat).get(crate::chat::list_chats),
        )
        .route("/product/discovery-chats/{cid}", get(crate::chat::get_chat))
        .route(
            "/product/discovery-chats/{cid}/messages",
            post(crate::chat::send_message),
        )
        .route(
            "/product/discovery-chats/{cid}/stop",
            post(crate::chat::stop_turn),
        )
        .route(
            "/product/discovery-chats/{cid}/archive",
            post(crate::chat::archive_chat),
        )
        .route(
            "/product/discovery-chats/{cid}/apply",
            post(crate::chat::apply_action),
        )
        .route(
            "/product/stories/{sid}/attachments",
            post(crate::media::upload_attachment)
                .layer(DefaultBodyLimit::max(40 * 1024 * 1024))
                .get(crate::media::list_attachments),
        )
        .route(
            "/product/attachments/{aid}",
            get(crate::media::serve_attachment)
                .patch(crate::media::patch_attachment)
                .delete(crate::media::delete_attachment),
        )
        .route(
            "/product/attachments/{aid}/content",
            put(crate::media::put_attachment_content)
                .layer(DefaultBodyLimit::max(40 * 1024 * 1024)),
        )
        .route(
            "/product/attachments/{aid}/annotations",
            get(crate::media::list_annotations).post(crate::media::create_annotation),
        )
        .route(
            "/product/annotations/{id}",
            patch(crate::media::patch_annotation).delete(crate::media::delete_annotation),
        )
        .route(
            "/product/testcase-runs/{rid}/approve",
            post(crate::analysis::approve_testcase_run),
        )
        .route(
            "/product/analyses/{aid}/agents/{agent_id}/retry",
            post(crate::analysis::retry_analysis_agent),
        )
        .route(
            "/product/analyses/{aid}/agents/{agent_id}/stop",
            post(crate::analysis::stop_analysis_agent),
        )
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// Helper: resolve workspace from a story id, then role-check
// ---------------------------------------------------------------------------

async fn ws_from_story(
    ctx: &dyn ProductCtx,
    user: &otto_core::domain::User,
    story_id: &Id,
    role: WorkspaceRole,
) -> ApiResult<Id> {
    let story = ctx.product_repo().get_story(story_id).await?;
    ctx.roles().check(user, &story.workspace_id, role).await?;
    Ok(story.workspace_id)
}

// ---------------------------------------------------------------------------
// Stories — collection (workspace-scoped)
// ---------------------------------------------------------------------------

async fn list_stories(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
) -> ApiResult<Response> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Viewer).await?;
    // Product is a global library — list every story regardless of workspace.
    let stories = ctx.product_repo().list_stories().await?;
    Ok(Json(stories).into_response())
}

async fn import_story(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<crate::types::ImportStoryReq>,
) -> ApiResult<Response> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Editor).await?;
    // S4: the caller may only bind a story to an issue account they own (or root).
    ctx.product()
        .authorize_account_id(&req.account_id, &user)
        .await?;
    let detail = ctx.product().import_story(&ws, &req, &user.id).await?;
    Ok(Json(detail).into_response())
}

// ---------------------------------------------------------------------------
// Stories — item (flat)
// ---------------------------------------------------------------------------

async fn get_story(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    // Resolve workspace from row, then role-check
    let story = ctx.product_repo().get_story(&sid).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let detail = ctx.product().story_detail_for(story).await?;
    Ok(Json(detail).into_response())
}

async fn patch_story(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<UpdateStoryReq>,
) -> ApiResult<Response> {
    let ws = ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    // Epic tree: one level only. A new parent must be a top-level story and this
    // story must not have children of its own; `tree_kind` is a closed enum.
    let tree_kind = match req.tree_kind.as_deref() {
        Some(k) => Some(crate::service::validate_tree_kind(k)?.to_string()),
        None => None,
    };
    if let Some(Some(pid)) = req.parent_id.as_ref() {
        ctx.product().validate_parent(pid, Some(&sid)).await?;
    }
    let updated = ctx
        .product_repo()
        .update_story(
            &sid,
            StoryPatch {
                title: None,
                url: None,
                issue_type: None,
                stage: req.stage,
                cwd: match req.cwd {
                    // Agents are spawned (and pre-trusted) here — validate (S4-13).
                    Some(c) if !c.trim().is_empty() => {
                        let root = ctx.workspace_root(&ws).await;
                        Some(Some(crate::service::validate_agent_cwd(
                            &c,
                            root.as_deref(),
                        )?))
                    }
                    other => other.map(Some),
                },
                watch_enabled: req.watch_enabled,
                watch_cadence_min: req.watch_cadence_min,
                confluence_tests_page_id: None,
                confluence_tests_url: None,
                tags: req.tags,
                parent_id: req.parent_id,
                tree_kind,
                folder: req.folder.map(|f| f.trim().to_string()),
                ..Default::default()
            },
        )
        .await?;
    ctx.product_repo()
        .add_event(NewEvent {
            story_id: sid.clone(),
            section: "story".into(),
            kind: "patch".into(),
            summary: "Story settings updated".into(),
            actor_id: Some(user.id),
            meta_json: None,
        })
        .await?;
    let _ = ws; // ws used for role-check only
    Ok(Json(updated).into_response())
}

async fn delete_story(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<StatusCode> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    // Hold deletion ownership through row/file cleanup. Studio turns are
    // cancelled first and fully drained, including their final DB writes.
    let _deleting = crate::story_lifecycle::begin_delete(&sid).await;
    // Stop the story's running agents first (S4-23): once the rows are gone
    // their writes fail silently while they keep spending.
    ctx.stop_story_agents(&sid).await;
    // Attachment ids BEFORE the rows go: each may own an assist scratch dir.
    let attachment_ids: Vec<Id> = match ctx.attachment_repo() {
        Some(repo) => repo
            .list_for_story(&sid)
            .await
            .map(|atts| atts.into_iter().map(|a| a.id).collect())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    ctx.product_repo().delete_story(&sid).await?;
    // Best-effort file cleanup: the story's attachment dir + each artifact's
    // assist scratch dir. The rows are already gone (source of truth); ids are
    // route params / daemon-minted, so confine every join before touching the fs.
    if let Some(root) = ctx.attachments_root() {
        if let Some(dir) = otto_core::paths::confine_join(&root, &sid) {
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
    }
    if let Some(root) = ctx.mockup_scratch_root() {
        for aid in &attachment_ids {
            if let Some(dir) = otto_core::paths::confine_join(&root, aid) {
                let _ = tokio::fs::remove_dir_all(&dir).await;
            }
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /product/stories/{sid}/children` — Editor on the epic's workspace.
async fn create_child(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<CreateChildReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    let detail = ctx
        .product()
        .create_child(
            &sid,
            &user.id,
            req.title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty()),
            req.tree_kind.as_deref().unwrap_or("doc"),
            req.folder.as_deref().unwrap_or(""),
        )
        .await?;
    Ok(Json(detail).into_response())
}

async fn refresh_story(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    // S4: refreshing re-fetches via the story's bound credential — owner/root only.
    ctx.product().authorize_story_account(&sid, &user).await?;
    let detail = ctx.product().refresh_story(&sid, &user.id).await?;
    Ok(Json(detail).into_response())
}

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

async fn list_versions(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let versions = ctx.product_repo().list_versions(&sid).await?;
    Ok(Json(versions).into_response())
}

async fn get_version(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(VersionId { vid }): Path<VersionId>,
) -> ApiResult<Response> {
    // Resolve workspace via version → story chain
    let version = ctx.product_repo().get_version(&vid).await?;
    let story = ctx.product_repo().get_story(&version.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(version).into_response())
}

async fn publish_version(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(VersionId { vid }): Path<VersionId>,
    body: Option<Json<crate::types::PublishVersionReq>>,
) -> ApiResult<Response> {
    // Resolve workspace via version → story chain, then role-check.
    let version = ctx.product_repo().get_version(&vid).await?;
    let story = ctx.product_repo().get_story(&version.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    // S4: publishing pushes through the story's bound credential — owner/root only.
    ctx.product()
        .authorize_story_account(&version.story_id, &user)
        .await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    // Delegate to service: push to issue tracker + record publish event.
    let (url, source_ref) = ctx
        .product()
        .publish_version_with_options(&vid, &user.id, &req)
        .await?;
    Ok(Json(serde_json::json!({ "url": url, "ref": source_ref })).into_response())
}

/// `POST /product/versions/{vid}/merge-preview` — read-only 3-way merge preview
/// against the saved sync base and live remote Jira/Confluence issue (OT-32.02).
async fn preview_publish_merge(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(VersionId { vid }): Path<VersionId>,
    body: Option<Json<crate::types::PreviewMergeReq>>,
) -> ApiResult<Response> {
    let version = ctx.product_repo().get_version(&vid).await?;
    let story = ctx.product_repo().get_story(&version.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;
    // Reads live remote tracker state through the story's bound credential.
    ctx.product()
        .authorize_story_account(&version.story_id, &user)
        .await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let merge = ctx
        .product()
        .preview_publish_merge_with_body(&vid, req.body_md.as_deref())
        .await?;
    Ok(Json(merge).into_response())
}

// ---------------------------------------------------------------------------
// Plan impact review (OT-32.01) & Provenance gate (OT-32.03)
// ---------------------------------------------------------------------------

fn is_story_body_version_kind(kind: &str) -> bool {
    matches!(kind, "source" | "draft" | "suggested" | "published")
}

/// Load a full `ProductStoryVersion` (with real `body_md` and `raw_json`) from
/// a `list_versions` summary, enforcing that it belongs to `sid`.
async fn load_full_version(
    ctx: &Arc<dyn ProductCtx>,
    sid: &Id,
    summary: &otto_state::ProductStoryVersion,
) -> ApiResult<otto_state::ProductStoryVersion> {
    let full = ctx.product_repo().get_version(&summary.id).await?;
    if full.story_id != *sid {
        return Err(ApiError(Error::NotFound(format!(
            "version {} does not belong to story {sid}",
            summary.id
        ))));
    }
    Ok(full)
}

/// Load the newest body version matching `preferred_kinds` order (falling back
/// to the latest body version overall), fetching the full `body_md`.
async fn load_latest_body_md(
    ctx: &Arc<dyn ProductCtx>,
    sid: &Id,
    versions: &[otto_state::ProductStoryVersion],
    preferred_kinds: &[&str],
) -> ApiResult<String> {
    for kind in preferred_kinds {
        if let Some(summary) = versions.iter().rev().find(|v| v.kind == *kind) {
            let full = load_full_version(ctx, sid, summary).await?;
            if !full.body_md.trim().is_empty() {
                return Ok(full.body_md);
            }
        }
    }
    if let Some(summary) = versions
        .iter()
        .rev()
        .find(|v| is_story_body_version_kind(&v.kind))
    {
        return Ok(load_full_version(ctx, sid, summary).await?.body_md);
    }
    Ok(String::new())
}

async fn compute_plan_impact(
    ctx: &Arc<dyn ProductCtx>,
    sid: &Id,
    req: PlanImpactReq,
) -> ApiResult<crate::plan_impact::PlanImpactReport> {
    let plan = ctx
        .product_repo()
        .latest_plan_version(sid)
        .await?
        .ok_or_else(|| ApiError(Error::NotFound("no plan version for story".into())))?;

    let mut versions = ctx.product_repo().list_versions(sid).await?;
    versions.sort_by_key(|v| v.version_no);

    let body_versions: Vec<&otto_state::ProductStoryVersion> = versions
        .iter()
        .filter(|v| is_story_body_version_kind(&v.kind))
        .collect();

    // Resolve explicit IDs strictly inside THIS story's body versions BEFORE
    // loading full rows (OT-32.01: prevents cross-story / cross-workspace leaks).
    let base_md = if let Some(ref base_id) = req.base_version_id {
        let summary = body_versions
            .iter()
            .copied()
            .find(|v| v.id == *base_id)
            .ok_or_else(|| {
                ApiError(Error::NotFound(format!(
                    "version {base_id} does not belong to story {sid}"
                )))
            })?;
        load_full_version(ctx, sid, summary).await?.body_md
    } else if let Some(summary) = body_versions
        .iter()
        .rev()
        .copied()
        .find(|v| v.version_no <= plan.version_no)
        .or_else(|| body_versions.first().copied())
    {
        load_full_version(ctx, sid, summary).await?.body_md
    } else {
        String::new()
    };

    let updated_md = if let Some(inline) = req.updated_body_md {
        inline
    } else if let Some(ref target_id) = req.target_version_id {
        let summary = body_versions
            .iter()
            .copied()
            .find(|v| v.id == *target_id)
            .ok_or_else(|| {
                ApiError(Error::NotFound(format!(
                    "version {target_id} does not belong to story {sid}"
                )))
            })?;
        load_full_version(ctx, sid, summary).await?.body_md
    } else if let Some(summary) = body_versions.last().copied() {
        load_full_version(ctx, sid, summary).await?.body_md
    } else {
        String::new()
    };

    let runs = ctx.product_repo().list_testcase_runs(sid).await?;
    let tests: Vec<crate::plan_impact::TestCaseRef> = if let Some(latest_run) = runs.first() {
        ctx.product_repo()
            .list_testcases(&latest_run.id)
            .await?
            .into_iter()
            .map(|tc| crate::plan_impact::TestCaseRef {
                id: tc.id,
                title: tc.title,
                category: tc.category,
                status: tc.status,
                body_text: tc.steps_json,
            })
            .collect()
    } else {
        Vec::new()
    };

    let designs: Vec<crate::plan_impact::DesignRef> = if let Some(att_repo) = ctx.attachment_repo()
    {
        att_repo
            .list_for_story(sid)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|a| crate::plan_impact::DesignRef {
                id: a.id,
                name: a.filename,
                kind: a.kind,
                summary: a.meta_json.unwrap_or_default(),
            })
            .collect()
    } else {
        Vec::new()
    };

    Ok(crate::plan_impact::analyze_plan_impact(
        &base_md,
        &updated_md,
        &plan.body_md,
        &tests,
        &designs,
    ))
}

async fn get_plan_impact(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let report = compute_plan_impact(&ctx, &sid, PlanImpactReq::default()).await?;
    Ok(Json(report).into_response())
}

async fn post_plan_impact(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    body: Option<Json<PlanImpactReq>>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let report = compute_plan_impact(&ctx, &sid, req).await?;
    Ok(Json(report).into_response())
}

async fn build_story_provenance_report(
    ctx: &Arc<dyn ProductCtx>,
    sid: &Id,
) -> ApiResult<crate::provenance::ProvenanceReport> {
    let mut versions = ctx.product_repo().list_versions(sid).await?;
    versions.sort_by_key(|v| v.version_no);

    // Fetch FULL rows (including `body_md` and `raw_json`) — `list_versions`
    // projects empty `body_md` and omits `raw_json` (OT-32.03).
    let latest_body = match versions
        .iter()
        .rev()
        .find(|v| is_story_body_version_kind(&v.kind))
    {
        Some(summary) => Some(load_full_version(ctx, sid, summary).await?),
        None => None,
    };
    let latest_plan = match versions.iter().rev().find(|v| v.kind == "plan") {
        Some(summary) => Some(load_full_version(ctx, sid, summary).await?),
        None => None,
    };

    let questions = ctx.product_repo().list_questions(sid).await?;
    let answered_questions: Vec<crate::provenance::EvidenceItem> = questions
        .into_iter()
        .filter(|q| {
            q.status == "answered" && q.answer.as_deref().is_some_and(|a| !a.trim().is_empty())
        })
        .map(|q| crate::provenance::EvidenceItem {
            id: q.id,
            label: q.text,
            text: q.answer.unwrap_or_default(),
        })
        .collect();

    let all_notes = ctx.product_repo().list_notes(sid).await?;
    let mut notes = Vec::new();
    let mut owner_decisions = Vec::new();
    for n in all_notes {
        if n.section.as_deref() == Some(crate::provenance::OWNER_DECISION_NOTE_SECTION) {
            if let Some(dec) = crate::provenance::parse_owner_decision_note(&n.body) {
                owner_decisions.push(dec);
                continue;
            }
        }
        notes.push(crate::provenance::EvidenceItem {
            id: n.id,
            label: n.section.unwrap_or_else(|| "note".into()),
            text: n.body,
        });
    }

    let attachments: Vec<crate::provenance::EvidenceItem> =
        if let Some(att_repo) = ctx.attachment_repo() {
            att_repo
                .list_for_story(sid)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|a| crate::provenance::EvidenceItem {
                    id: a.id,
                    label: a.filename,
                    text: a.meta_json.unwrap_or_default(),
                })
                .collect()
        } else {
            Vec::new()
        };

    // Collect structured provenance entries emitted by the latest plan or analysis agents.
    let mut raw_entries: Vec<crate::provenance::RawProvenanceEntry> = Vec::new();
    if let Some(ref plan) = latest_plan {
        if let Some(raw_json) = plan.raw_json.as_deref() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw_json) {
                if let Some(arr) = v.get("provenance") {
                    if let Ok(parsed) = serde_json::from_value::<
                        Vec<crate::provenance::RawProvenanceEntry>,
                    >(arr.clone())
                    {
                        raw_entries.extend(parsed);
                    }
                }
            }
        }
    }
    if let Some(latest_analysis) = ctx.product_repo().list_analyses(sid).await?.first() {
        let agents = ctx
            .product_repo()
            .list_analysis_agents(&latest_analysis.id)
            .await?;
        for agent in agents {
            if let Some(fj) = agent.findings_json.as_deref() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(fj) {
                    if let Some(arr) = v.get("provenance") {
                        if let Ok(parsed) = serde_json::from_value::<
                            Vec<crate::provenance::RawProvenanceEntry>,
                        >(arr.clone())
                        {
                            raw_entries.extend(parsed);
                        }
                    }
                }
            }
        }
    }

    let corpus = crate::provenance::StoryEvidenceCorpus {
        story_version_id: latest_body.as_ref().map(|v| v.id.clone()),
        story_body_md: latest_body
            .as_ref()
            .map(|v| v.body_md.clone())
            .unwrap_or_default(),
        answered_questions,
        notes,
        attachments,
        owner_decisions,
    };

    Ok(crate::provenance::classify_provenance(
        &corpus,
        latest_plan.as_ref().map(|v| v.body_md.as_str()),
        &raw_entries,
    ))
}

async fn get_story_provenance(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let report = build_story_provenance_report(&ctx, &sid).await?;
    Ok(Json(report).into_response())
}

async fn confirm_story_assumption(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<ConfirmAssumptionReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    if req.criterion_id.trim().is_empty() {
        return Err(ApiError(Error::Invalid(
            "criterion_id must not be empty".into(),
        )));
    }
    if req.decision_note.trim().is_empty() {
        return Err(ApiError(Error::Invalid(
            "decision_note must not be empty".into(),
        )));
    }
    let criterion_id = req.criterion_id.trim().to_string();
    // Bind the persisted decision to the exact verified criterion text so a
    // later plan revision replacing this criterion cannot inherit the old sign-off.
    let resolved_text = match req.criterion_text.filter(|t| !t.trim().is_empty()) {
        Some(t) => Some(t),
        None => {
            let current = build_story_provenance_report(&ctx, &sid).await?;
            current
                .items
                .into_iter()
                .find(|i| i.id == criterion_id)
                .map(|i| i.text)
        }
    };
    let decision = crate::provenance::OwnerDecision {
        criterion_id,
        criterion_text: resolved_text,
        decided_by: user.id.clone(),
        decision_note: req.decision_note.trim().to_string(),
        confirmed: req.confirmed,
    };
    let body = serde_json::to_string(&decision)
        .map_err(|e| ApiError(Error::Internal(format!("serialize owner decision: {e}"))))?;
    ctx.product_repo()
        .create_note(NewNote {
            story_id: sid.clone(),
            section: Some(crate::provenance::OWNER_DECISION_NOTE_SECTION.into()),
            body,
            author_id: user.id.clone(),
        })
        .await?;
    let _ = ctx
        .product_repo()
        .add_event(NewEvent {
            story_id: sid.clone(),
            section: "provenance".into(),
            kind: if req.confirmed {
                "assumption_confirmed".into()
            } else {
                "assumption_rejected".into()
            },
            summary: format!(
                "{} assumption {}: {}",
                if req.confirmed {
                    "Confirmed"
                } else {
                    "Rejected"
                },
                decision.criterion_id,
                decision.decision_note
            ),
            actor_id: Some(user.id.clone()),
            meta_json: None,
        })
        .await;

    let report = build_story_provenance_report(&ctx, &sid).await?;
    Ok(Json(report).into_response())
}

// ---------------------------------------------------------------------------
// Pass 5 Story Intelligence & Read-Only Preflight (OT-32.04 .. OT-32.25)
// ---------------------------------------------------------------------------

async fn build_story_intelligence_report(
    ctx: &Arc<dyn ProductCtx>,
    sid: &Id,
    req: StoryIntelligenceReq,
) -> ApiResult<StoryIntelligenceReport> {
    let story = ctx.product_repo().get_story(sid).await?;
    let mut versions = ctx.product_repo().list_versions(sid).await?;
    versions.sort_by_key(|v| v.version_no);

    let latest_body = match versions
        .iter()
        .rev()
        .find(|v| is_story_body_version_kind(&v.kind))
    {
        Some(summary) => Some(load_full_version(ctx, sid, summary).await?),
        None => None,
    };
    let reviewed_summary = versions
        .iter()
        .rev()
        .find(|v| {
            v.kind == "published"
                || v.change_notes
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_lowercase().contains("review"))
        })
        .or_else(|| {
            versions
                .iter()
                .find(|v| is_story_body_version_kind(&v.kind))
        });
    let earliest_body = match reviewed_summary {
        Some(summary) => Some(load_full_version(ctx, sid, summary).await?),
        None => None,
    };
    let local_draft_md = req.local_draft_md.clone().unwrap_or_else(|| {
        latest_body
            .as_ref()
            .map(|v| v.body_md.clone())
            .unwrap_or_default()
    });
    let remote_ref = req.remote_revision_md.as_deref();

    // Linked stories from same epic AND same authorized workspace (OT-32.06),
    // fetching each sibling's FULL body via `get_version`.
    let all_stories = ctx.product_repo().list_stories().await.unwrap_or_default();
    let mut linked_docs = Vec::new();
    for sibling in all_stories {
        if sibling.id == story.id || sibling.workspace_id != story.workspace_id {
            continue;
        }
        let same_epic = story.parent_id.is_some() && sibling.parent_id == story.parent_id
            || sibling.parent_id.as_ref() == Some(&story.id)
            || story.parent_id.as_ref() == Some(&sibling.id);
        if !same_epic {
            continue;
        }
        if let Ok(mut sv) = ctx.product_repo().list_versions(&sibling.id).await {
            sv.sort_by_key(|v| v.version_no);
            if let Some(body_summary) = sv
                .iter()
                .rev()
                .find(|v| is_story_body_version_kind(&v.kind))
            {
                if let Ok(full_body) = ctx.product_repo().get_version(&body_summary.id).await {
                    if full_body.story_id == sibling.id {
                        linked_docs.push(crate::story_quality::LinkedStoryDoc {
                            key: sibling.source_key.clone(),
                            title: sibling.title.clone(),
                            body_md: full_body.body_md,
                        });
                    }
                }
            }
        }
    }

    let primary_doc = crate::story_quality::LinkedStoryDoc {
        key: story.source_key.clone(),
        title: story.title.clone(),
        body_md: local_draft_md.clone(),
    };

    // Existing test case titles for OT-32.16
    let runs = ctx
        .product_repo()
        .list_testcase_runs(sid)
        .await
        .unwrap_or_default();
    let existing_test_titles: Vec<String> = if let Some(latest_run) = runs.first() {
        ctx.product_repo()
            .list_testcases(&latest_run.id)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.title)
            .collect()
    } else {
        Vec::new()
    };

    // Questions & notes for OT-32.04, OT-32.14, OT-32.19, OT-32.25
    let questions: Vec<crate::discovery_intel::QuestionSnapshot> = ctx
        .product_repo()
        .list_questions(sid)
        .await?
        .into_iter()
        .map(|q| crate::discovery_intel::QuestionSnapshot {
            id: q.id,
            text: q.text,
            rationale: if q.rationale.is_empty() {
                None
            } else {
                Some(q.rationale)
            },
            category: if q.category.is_empty() {
                None
            } else {
                Some(q.category)
            },
            status: q.status,
            answer: q.answer,
        })
        .collect();

    let all_notes = ctx.product_repo().list_notes(sid).await?;
    let mut messages: Vec<crate::discovery_intel::DiscoveryMessage> =
        req.discussion_messages.clone();
    // Include persisted refinement/discovery conversation messages recorded on
    // story events (OT-32.04 / OT-32.19) before falling back to notes.
    if let Ok(refine_events) = ctx.product_repo().list_events(sid, Some("refine")).await {
        for ev in refine_events {
            if let Some(meta_raw) = ev.meta_json.as_deref() {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(meta_raw) {
                    if let Some(arr) = val.get("messages").and_then(|m| m.as_array()) {
                        for item in arr {
                            if let Ok(msg) = serde_json::from_value::<
                                crate::discovery_intel::DiscoveryMessage,
                            >(item.clone())
                            {
                                if !messages.iter().any(|m| m.id == msg.id) {
                                    messages.push(msg);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    for n in all_notes
        .iter()
        .filter(|n| n.section.as_deref() != Some(crate::provenance::OWNER_DECISION_NOTE_SECTION))
    {
        if !messages.iter().any(|m| m.id == n.id) {
            messages.push(crate::discovery_intel::DiscoveryMessage {
                id: n.id.clone(),
                source_kind: n.section.clone().unwrap_or_else(|| "note".into()),
                author: n.author_id.clone(),
                created_at: n.created_at.to_rfc3339(),
                body: n.body.clone(),
            });
        }
    }
    if let Some(remote_md) = remote_ref {
        messages.push(crate::discovery_intel::DiscoveryMessage {
            id: "remote-revision".into(),
            source_kind: "remote_revision".into(),
            author: "Remote issue revision".into(),
            created_at: String::new(),
            body: remote_md.to_string(),
        });
    }

    // Attachments & retained snapshot for latest analysis (OT-32.12)
    let analyses = ctx
        .product_repo()
        .list_analyses(sid)
        .await
        .unwrap_or_default();
    let latest_analysis = analyses.first();
    let latest_analysis_at =
        latest_analysis.map(|a| a.finished_at.unwrap_or(a.created_at).to_rfc3339());
    let current_atts: Vec<crate::delivery_intel::AttachmentSnapshot> =
        if let Some(att_repo) = ctx.attachment_repo() {
            att_repo
                .list_for_story(sid)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|a| crate::delivery_intel::AttachmentSnapshot {
                    id: a.id,
                    filename: a.filename,
                    sha256: a.sha256,
                    size_bytes: a.size_bytes,
                    updated_at: a.updated_at.to_rfc3339(),
                    revision_label: None,
                })
                .collect()
        } else {
            Vec::new()
        };
    let retained_snapshot: Option<Vec<crate::delivery_intel::AttachmentSnapshot>> = ctx
        .product_repo()
        .list_events(sid, Some("analysis"))
        .await
        .ok()
        .and_then(|evs| {
            evs.into_iter()
                .rev()
                .filter(|e| e.kind == "analysis_attachments_snapshot")
                .find_map(|e| {
                    let meta =
                        serde_json::from_str::<serde_json::Value>(e.meta_json.as_deref()?).ok()?;
                    if let Some(la) = latest_analysis {
                        if meta.get("analysis_id").and_then(|v| v.as_str()) != Some(la.id.as_str())
                        {
                            return None;
                        }
                    }
                    serde_json::from_value(meta.get("attachments")?.clone()).ok()
                })
        });
    let analyzed_atts: Vec<crate::delivery_intel::AttachmentSnapshot> = match retained_snapshot {
        Some(snap) => snap,
        None => match &latest_analysis_at {
            Some(ts) => current_atts
                .iter()
                .filter(|a| a.updated_at.as_str() <= ts.as_str())
                .cloned()
                .collect(),
            None => Vec::new(),
        },
    };

    // Source access preflight (OT-32.18): include linked Confluence/Jira/URL
    // refs mentioned in the story so unchecked sources report `unknown`.
    let source_refs = if req.source_refs.is_empty() {
        let mut refs = vec![crate::delivery_intel::SourceDocumentRef {
            kind: story.source_kind.clone(),
            reference: story.source_key.clone(),
            accessible: !local_draft_md.trim().is_empty(),
            http_status: None,
            error_reason: if local_draft_md.trim().is_empty() {
                Some("Story body is empty or not yet synced".into())
            } else {
                None
            },
        }];
        refs.extend(crate::delivery_intel::extract_linked_source_refs(
            &local_draft_md,
            &story.source_key,
        ));
        refs
    } else {
        req.source_refs.clone()
    };

    let reviewed_body = req
        .reviewed_body_md
        .as_deref()
        .or_else(|| earliest_body.as_ref().map(|v| v.body_md.as_str()))
        .unwrap_or(local_draft_md.as_str());
    let reviewed_label = req
        .reviewed_label
        .as_deref()
        .unwrap_or("Last stakeholder review");

    let extra_redaction_sections: Vec<(String, String)> = all_notes
        .iter()
        .filter(|n| n.section.as_deref() != Some(crate::provenance::OWNER_DECISION_NOTE_SECTION))
        .map(|n| {
            (
                n.section.clone().unwrap_or_else(|| "Note".into()),
                n.body.clone(),
            )
        })
        .collect();

    let mutually_exclusive_examples =
        crate::story_quality::find_mutually_exclusive_examples(&local_draft_md, remote_ref);
    let undefined_domain_terms = crate::story_quality::find_undefined_domain_terms(
        &primary_doc,
        &linked_docs,
        &req.glossary_terms,
    );
    let delivery_splits =
        crate::story_quality::suggest_delivery_splits(&local_draft_md, remote_ref);
    let negative_test_gaps = crate::story_quality::find_missing_negative_test_cases(
        &local_draft_md,
        &existing_test_titles,
        remote_ref,
    );
    let numeric_limit_conflicts =
        crate::story_quality::detect_numeric_limit_conflicts(&local_draft_md, remote_ref);
    let requirement_lifecycle =
        crate::story_quality::classify_requirement_lifecycle(&local_draft_md, remote_ref);

    let discovery_answer_links =
        crate::discovery_intel::link_discovery_answers(&questions, &messages);
    let grouped_open_questions = crate::discovery_intel::group_open_questions_by_owner(&questions);
    let stakeholder_review_diff = crate::discovery_intel::track_section_changes_since_review(
        reviewed_label,
        reviewed_body,
        &local_draft_md,
        remote_ref,
    );
    let discussion_summary = crate::discovery_intel::summarize_discussion_points(&messages);
    let redacted_preview = crate::discovery_intel::build_redacted_discovery_preview(
        &local_draft_md,
        &extra_redaction_sections,
        &req.custom_redaction_terms,
    );

    let external_dependencies = otto_issues::preflight::analyze_external_team_dependencies(
        &story.source_key,
        &req.links,
        &local_draft_md,
        remote_ref,
    );
    let formatting_loss =
        otto_issues::preflight::preview_jira_formatting_loss(&local_draft_md, remote_ref);
    let status_transition_mapping = otto_issues::preflight::resolve_status_transition_mapping(
        &story.stage,
        req.remote_status.as_deref().unwrap_or(&story.stage),
        &req.transitions,
        None,
    );

    let replaced_attachments = crate::delivery_intel::detect_replaced_attachments(
        latest_analysis_at.as_deref(),
        &analyzed_atts,
        &current_atts,
    );
    let source_access_preflight = crate::delivery_intel::check_source_access_gaps(&source_refs);
    let scope_estimate_comparison =
        crate::delivery_intel::compare_scope_estimates(reviewed_body, &local_draft_md, None, None);
    let release_notes_traceability = req.release_notes_md.as_deref().map(|rn| {
        crate::delivery_intel::link_release_notes_to_outcomes(
            rn,
            &story.source_key,
            &local_draft_md,
            remote_ref,
        )
    });
    let admin_setup_readiness = crate::delivery_intel::evaluate_admin_setup_only(
        &local_draft_md,
        remote_ref,
        &questions,
        &req.links,
    );

    Ok(StoryIntelligenceReport {
        story_id: story.id,
        story_key: story.source_key,
        mutually_exclusive_examples,
        undefined_domain_terms,
        delivery_splits,
        negative_test_gaps,
        numeric_limit_conflicts,
        requirement_lifecycle,
        discovery_answer_links,
        grouped_open_questions,
        stakeholder_review_diff,
        discussion_summary,
        redacted_preview,
        external_dependencies,
        formatting_loss,
        status_transition_mapping,
        replaced_attachments,
        source_access_preflight,
        scope_estimate_comparison,
        release_notes_traceability,
        admin_setup_readiness,
        external_update_sent: false,
    })
}

async fn get_story_intelligence(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let report =
        build_story_intelligence_report(&ctx, &sid, StoryIntelligenceReq::default()).await?;
    Ok(Json(report).into_response())
}

async fn post_story_intelligence(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    body: Option<Json<StoryIntelligenceReq>>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let report =
        build_story_intelligence_report(&ctx, &sid, body.map(|b| b.0).unwrap_or_default()).await?;
    Ok(Json(report).into_response())
}

async fn post_story_format_preview(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    body: Option<Json<FormatPreviewReq>>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let md = match req.markdown {
        Some(m) => m,
        None => {
            let mut versions = ctx.product_repo().list_versions(&sid).await?;
            versions.sort_by_key(|v| v.version_no);
            load_latest_body_md(&ctx, &sid, &versions, &["suggested", "draft", "source"]).await?
        }
    };
    let preview = otto_issues::preflight::preview_jira_formatting_loss(
        &md,
        req.remote_revision_md.as_deref(),
    );
    Ok(Json(preview).into_response())
}

async fn post_story_redacted_preview(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    body: Option<Json<RedactedPreviewReq>>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let draft_md = match req.draft_md {
        Some(m) => m,
        None => {
            let mut versions = ctx.product_repo().list_versions(&sid).await?;
            versions.sort_by_key(|v| v.version_no);
            // Match `chat.rs:333-351` candidate context precedence: suggested -> draft -> source.
            load_latest_body_md(&ctx, &sid, &versions, &["suggested", "draft", "source"]).await?
        }
    };
    let notes: Vec<(String, String)> = ctx
        .product_repo()
        .list_notes(&sid)
        .await?
        .into_iter()
        .filter(|n| n.section.as_deref() != Some(crate::provenance::OWNER_DECISION_NOTE_SECTION))
        .map(|n| (n.section.unwrap_or_else(|| "Note".into()), n.body))
        .collect();
    let preview = crate::discovery_intel::build_redacted_discovery_preview(
        &draft_md,
        &notes,
        &req.custom_terms,
    );
    Ok(Json(preview).into_response())
}

async fn post_story_terminology_check(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<TerminologyCheckReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let original = match req.original_draft_md {
        Some(m) => m,
        None => {
            let mut versions = ctx.product_repo().list_versions(&sid).await?;
            versions.sort_by_key(|v| v.version_no);
            match versions
                .iter()
                .find(|v| v.kind == "draft" || v.kind == "source")
            {
                Some(summary) => load_full_version(&ctx, &sid, summary).await?.body_md,
                None => String::new(),
            }
        }
    };
    let result = crate::story_quality::check_and_restore_terminology(
        &original,
        &req.candidate_rewrite_md,
        &req.explicit_terms,
        &[],
    );
    Ok(Json(result).into_response())
}

async fn post_story_release_notes_trace(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<ReleaseNotesTraceReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let story = ctx.product_repo().get_story(&sid).await?;
    let draft_md = match req.local_draft_md {
        Some(m) => m,
        None => {
            let mut versions = ctx.product_repo().list_versions(&sid).await?;
            versions.sort_by_key(|v| v.version_no);
            load_latest_body_md(&ctx, &sid, &versions, &["suggested", "draft", "source"]).await?
        }
    };
    let report = crate::delivery_intel::link_release_notes_to_outcomes(
        &req.release_notes_md,
        &story.source_key,
        &draft_md,
        req.remote_revision_md.as_deref(),
    );
    Ok(Json(report).into_response())
}

// ---------------------------------------------------------------------------
// Analyses
// ---------------------------------------------------------------------------

async fn list_analyses(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let analyses = ctx.product_repo().list_analyses(&sid).await?;
    Ok(Json(analyses).into_response())
}

async fn get_analysis(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(AnalysisId { aid }): Path<AnalysisId>,
) -> ApiResult<Response> {
    // Resolve workspace via analysis → story
    let analysis = ctx.product_repo().get_analysis(&aid).await?;
    let story = ctx.product_repo().get_story(&analysis.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let agents = ctx.product_repo().list_analysis_agents(&aid).await?;
    let detail = crate::types::ProductAnalysisDetail { analysis, agents };
    Ok(Json(detail).into_response())
}

// ---------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------

async fn list_questions(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let questions = ctx.product_repo().list_questions(&sid).await?;
    Ok(Json(questions).into_response())
}

async fn create_question(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<NewQuestionReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    let question = ctx
        .product_repo()
        .create_question(NewQuestion {
            story_id: sid.clone(),
            analysis_id: None,
            text: req.text.clone(),
            rationale: req.rationale.unwrap_or_default(),
            category: req.category.unwrap_or_else(|| "general".into()),
            created_by: user.id.clone(),
        })
        .await?;
    ctx.product_repo()
        .add_event(NewEvent {
            story_id: sid.clone(),
            section: "questions".into(),
            kind: "create".into(),
            summary: format!("Question added: {}", req.text),
            actor_id: Some(user.id),
            meta_json: None,
        })
        .await?;
    Ok(Json(question).into_response())
}

async fn update_question(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(QuestionId { qid }): Path<QuestionId>,
    Json(req): Json<UpdateQuestionReq>,
) -> ApiResult<Response> {
    // Resolve workspace via question → story
    let q = ctx.product_repo().get_question(&qid).await?;
    let story = ctx.product_repo().get_story(&q.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx
        .product_repo()
        .update_question(
            &qid,
            QuestionPatch {
                text: req.text,
                rationale: req.rationale,
                category: req.category,
                status: req.status,
                answer: req.answer.map(Some),
                posted_ref: None,
            },
        )
        .await?;
    Ok(Json(updated).into_response())
}

async fn delete_question(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(QuestionId { qid }): Path<QuestionId>,
) -> ApiResult<StatusCode> {
    // Resolve workspace via question → story
    let q = ctx.product_repo().get_question(&qid).await?;
    let story = ctx.product_repo().get_story(&q.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.product_repo().delete_question(&qid).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_questions(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<PostQuestionsReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    // S4: posting comments uses the story's bound credential — owner/root only.
    ctx.product().authorize_story_account(&sid, &user).await?;
    let results = ctx
        .product()
        .post_questions(&sid, &req.ids, req.format.as_deref(), &user.id)
        .await?;
    let posted: Vec<serde_json::Value> = results
        .into_iter()
        .map(|(id, cref)| {
            serde_json::json!({
                "id": id,
                "ref": cref.id,
                "url": cref.url,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "posted": posted })).into_response())
}

// ---------------------------------------------------------------------------
// Notes
// ---------------------------------------------------------------------------

async fn list_notes(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let notes = ctx.product_repo().list_notes(&sid).await?;
    Ok(Json(notes).into_response())
}

async fn create_note(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<NewNoteReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    let note = ctx
        .product_repo()
        .create_note(NewNote {
            story_id: sid.clone(),
            section: req.section.clone(),
            body: req.body.clone(),
            author_id: user.id.clone(),
        })
        .await?;
    ctx.product_repo()
        .add_event(NewEvent {
            story_id: sid.clone(),
            section: req.section.unwrap_or_else(|| "notes".into()),
            kind: "create".into(),
            summary: "Note added".into(),
            actor_id: Some(user.id),
            meta_json: None,
        })
        .await?;
    Ok(Json(note).into_response())
}

async fn update_note(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(NoteId { nid }): Path<NoteId>,
    Json(req): Json<UpdateNoteReq>,
) -> ApiResult<Response> {
    // Resolve workspace via note → story
    let note = ctx.product_repo().get_note(&nid).await?;
    let story = ctx.product_repo().get_story(&note.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx.product_repo().update_note(&nid, &req.body).await?;
    Ok(Json(updated).into_response())
}

async fn delete_note(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(NoteId { nid }): Path<NoteId>,
) -> ApiResult<StatusCode> {
    // Resolve workspace via note → story
    let note = ctx.product_repo().get_note(&nid).await?;
    let story = ctx.product_repo().get_story(&note.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.product_repo().delete_note(&nid).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

async fn list_events(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Query(q): Query<SectionQuery>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let events = ctx
        .product_repo()
        .list_events(&sid, q.section.as_deref())
        .await?;
    Ok(Json(events).into_response())
}

// ---------------------------------------------------------------------------
// Learnings — collection (workspace-scoped)
// ---------------------------------------------------------------------------

async fn list_learnings(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Query(q): Query<ActiveQuery>,
) -> ApiResult<Response> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Viewer).await?;
    let active_only = q.active.unwrap_or(false);
    // Global learnings knowledge base — shared across every workspace.
    let learnings = ctx.product_repo().list_learnings(active_only).await?;
    Ok(Json(learnings).into_response())
}

async fn create_learning(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<NewLearningReq>,
) -> ApiResult<Response> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Editor).await?;
    let learning = ctx
        .product_repo()
        .create_learning(NewLearning {
            workspace_id: ws.clone(),
            kind: req.kind,
            title: req.title,
            body: req.body,
            tags: req.tags.unwrap_or_default(),
            refs_json: req
                .refs
                .map(|v| v.to_string())
                .unwrap_or_else(|| "[]".into()),
            source_story_id: req.source_story_id,
            created_by: user.id.clone(),
        })
        .await?;
    Ok(Json(learning).into_response())
}

// ---------------------------------------------------------------------------
// Learnings — item (flat)
// ---------------------------------------------------------------------------

async fn update_learning(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(LearningId { lid }): Path<LearningId>,
    Json(req): Json<UpdateLearningReq>,
) -> ApiResult<Response> {
    // Resolve workspace directly from learning row
    let learning = ctx.product_repo().get_learning(&lid).await?;
    ctx.roles()
        .check(&user, &learning.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx
        .product_repo()
        .update_learning(
            &lid,
            LearningPatch {
                kind: req.kind,
                title: req.title,
                body: req.body,
                tags: req.tags,
                refs_json: req.refs.map(|v| v.to_string()),
                active: req.active,
            },
        )
        .await?;
    Ok(Json(updated).into_response())
}

async fn delete_learning(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(LearningId { lid }): Path<LearningId>,
) -> ApiResult<StatusCode> {
    let learning = ctx.product_repo().get_learning(&lid).await?;
    ctx.roles()
        .check(&user, &learning.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.product_repo().delete_learning(&lid).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn accept_learning(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(LearningId { lid }): Path<LearningId>,
) -> ApiResult<Response> {
    let learning = ctx.product_repo().get_learning(&lid).await?;
    ctx.roles()
        .check(&user, &learning.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx
        .product_repo()
        .update_learning(
            &lid,
            LearningPatch {
                kind: None,
                title: None,
                body: None,
                tags: None,
                refs_json: None,
                active: Some(true),
            },
        )
        .await?;
    Ok(Json(updated).into_response())
}

// ---------------------------------------------------------------------------
// Testcase runs
// ---------------------------------------------------------------------------

/// `GET /product/stories/{sid}/testcases` — returns a list of `ProductTestcaseRunDetail`
/// (each run bundled with its cases).
async fn list_testcase_runs(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let runs = ctx.product_repo().list_testcase_runs(&sid).await?;
    // One batched query for every run's cases (it was one query per run).
    let ids: Vec<Id> = runs.iter().map(|r| r.id.clone()).collect();
    let mut by_run = ctx.product_repo().list_testcases_for_runs(&ids).await?;
    let details: Vec<_> = runs
        .into_iter()
        .map(|run| {
            let cases = by_run.remove(&run.id).unwrap_or_default();
            crate::types::ProductTestcaseRunDetail { run, cases }
        })
        .collect();
    Ok(Json(details).into_response())
}

async fn update_testcase(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(TestcaseId { tid }): Path<TestcaseId>,
    Json(req): Json<UpdateTestcaseReq>,
) -> ApiResult<Response> {
    // Resolve workspace via testcase → run → story
    let tc = ctx.product_repo().get_testcase(&tid).await?;
    let run = ctx.product_repo().get_testcase_run(&tc.run_id).await?;
    let story = ctx.product_repo().get_story(&run.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx
        .product_repo()
        .update_testcase(
            &tid,
            TestcasePatch {
                title: req.title,
                category: req.category,
                priority: req.priority,
                steps_json: req.steps.map(|v| v.to_string()),
                status: req.status,
                review_note: req.review_note.map(Some),
                order_idx: req.order_idx,
            },
        )
        .await?;
    Ok(Json(updated).into_response())
}

async fn publish_tests(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(RunId { rid }): Path<RunId>,
    Json(req): Json<PublishTestsReq>,
) -> ApiResult<Response> {
    // Resolve workspace via run → story, then role-check.
    let run = ctx.product_repo().get_testcase_run(&rid).await?;
    let story = ctx.product_repo().get_story(&run.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    // S4: publishing tests writes through the story's bound credential — owner/root only.
    ctx.product()
        .authorize_story_account(&run.story_id, &user)
        .await?;
    let url = ctx
        .product()
        .publish_testcases(
            &rid,
            &user.id,
            req.space_key.as_deref(),
            req.parent_id.as_deref(),
        )
        .await?;
    Ok(Json(serde_json::json!({ "url": url })).into_response())
}

/// `POST /product/testcase-runs/{rid}/testcases/bulk-approve` — approve a
/// caller-selected subset of draft test cases in a run.  Already-approved or
/// rejected cases are left unchanged.  Returns the number of rows flipped.
async fn bulk_approve_testcases(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(RunId { rid }): Path<RunId>,
    Json(req): Json<BulkApproveTestcasesReq>,
) -> ApiResult<Response> {
    // Resolve workspace via run → story, then role-check.
    let run = ctx.product_repo().get_testcase_run(&rid).await?;
    let story = ctx.product_repo().get_story(&run.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    let count = ctx
        .product_repo()
        .bulk_approve_testcases(&rid, &req.ids)
        .await?;
    Ok(Json(serde_json::json!({ "approved": count })).into_response())
}

/// `POST /product/testcase-runs/{rid}/testcases/reorder` — persist a new
/// display ordering for the run's test cases.  The request body supplies the
/// full ordered list of ids; each id receives an `order_idx` equal to its
/// zero-based position.  Ids not included are left at their current index.
async fn reorder_testcases(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(RunId { rid }): Path<RunId>,
    Json(req): Json<ReorderTestcasesReq>,
) -> ApiResult<Response> {
    let run = ctx.product_repo().get_testcase_run(&rid).await?;
    let story = ctx.product_repo().get_story(&run.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.product_repo()
        .reorder_testcases(&rid, &req.ordered_ids)
        .await?;
    // Return the updated list so the UI can reflect the persisted order.
    let cases = ctx.product_repo().list_testcases(&rid).await?;
    Ok(Json(cases).into_response())
}

// ---------------------------------------------------------------------------
// Inject bundle
// ---------------------------------------------------------------------------

async fn get_inject(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let bundle = ctx.product().build_inject_bundle(&sid).await?;
    Ok(Json(bundle).into_response())
}

// ---------------------------------------------------------------------------
// Drafts
// ---------------------------------------------------------------------------

async fn create_draft(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(WsPath { ws }): Path<WsPath>,
    Json(req): Json<NewDraftReq>,
) -> ApiResult<Response> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Editor).await?;
    let detail = ctx
        .product()
        .create_draft(&ws, &user.id, req.title.as_deref())
        .await?;
    Ok(Json(detail).into_response())
}

async fn update_draft_body(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<UpdateDraftReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    let detail = ctx
        .product()
        .update_draft_body(&sid, &req.title, &req.body_md, &user.id)
        .await?;
    Ok(Json(detail).into_response())
}

// ---------------------------------------------------------------------------
// Transcripts
// ---------------------------------------------------------------------------

#[derive(Default, Deserialize)]
struct TranscriptQuery {
    #[serde(default)]
    summary: bool,
    limit: Option<usize>,
    cursor: Option<String>,
    q: Option<String>,
    max_matches: Option<usize>,
}

async fn list_transcripts(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Query(query): Query<TranscriptQuery>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    if query.summary {
        let page = ctx
            .product_repo()
            .transcript_summaries(&sid, query.limit.unwrap_or(50), query.cursor.as_deref())
            .await?;
        return Ok(Json(page).into_response());
    }
    // Preserve the full-array contract for existing agent/context callers.
    Ok(Json(ctx.product_repo().list_transcripts(&sid).await?).into_response())
}

async fn search_transcripts(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Query(query): Query<TranscriptQuery>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    let page = ctx
        .product_repo()
        .search_transcripts(
            &sid,
            query.q.as_deref().unwrap_or_default(),
            query.limit.unwrap_or(100),
            query.max_matches.unwrap_or(5000),
            query.cursor.as_deref(),
        )
        .await?;
    Ok(Json(page).into_response())
}

async fn get_transcript(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(TranscriptItemId { trid }): Path<TranscriptItemId>,
) -> ApiResult<Response> {
    let sid = ctx.product_repo().transcript_story_id(&trid).await?;
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.product_repo().get_transcript(&trid).await?).into_response())
}

async fn create_transcript(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<NewTranscriptReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    let transcript = ctx
        .product_repo()
        .create_transcript(NewTranscript {
            story_id: sid.clone(),
            title: req.title.unwrap_or_default(),
            body: req.body,
            created_by: user.id.clone(),
        })
        .await?;
    Ok(Json(transcript).into_response())
}

async fn delete_transcript(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(TranscriptItemId { trid }): Path<TranscriptItemId>,
) -> ApiResult<StatusCode> {
    let transcript = ctx.product_repo().get_transcript(&trid).await?;
    let story = ctx.product_repo().get_story(&transcript.story_id).await?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.product_repo().delete_transcript(&trid).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Publish discovery
// ---------------------------------------------------------------------------

async fn publish_as_rfc(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<PublishAsRfcReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    // S4: publish through a user-supplied account — owner/root only.
    ctx.product()
        .authorize_account_id(&req.account_id, &user)
        .await?;
    let detail = ctx.product().publish_as_rfc(&sid, &req, &user.id).await?;
    Ok(Json(detail).into_response())
}

async fn publish_as_story(
    State(ctx): State<Arc<dyn ProductCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(StoryId { sid }): Path<StoryId>,
    Json(req): Json<PublishAsStoryReq>,
) -> ApiResult<Response> {
    ws_from_story(&ctx, &user, &sid, WorkspaceRole::Editor).await?;
    // S4: publish through a user-supplied account — owner/root only.
    ctx.product()
        .authorize_account_id(&req.account_id, &user)
        .await?;
    let detail = ctx.product().publish_as_story(&sid, &req, &user.id).await?;
    Ok(Json(detail).into_response())
}

// ---------------------------------------------------------------------------
// Linked canvases  (GET /product/stories/{sid}/linked-canvases)
// ---------------------------------------------------------------------------

/// `GET /api/v1/product/stories/{sid}/linked-canvases` — list the Canvas scenes
/// linked to a story (newest first). Requires Viewer on the story's workspace.
pub async fn list_linked_canvases(
    Path(sid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<otto_state::CanvasSceneSummary>>> {
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;

    let scenes = ctx
        .canvas_repo()
        .list_for_story(&story.id)
        .await
        .map_err(ApiError)?;
    Ok(Json(scenes))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use axum::{Extension, Router};
    use http_body_util::BodyExt;
    use otto_core::auth::{AuthUser, BoxFuture, RoleChecker};
    use otto_core::domain::{User, WorkspaceRole};
    use otto_core::secrets::SecretStore;
    use otto_core::{Id, Result};
    use otto_state::DbPool;
    use otto_state::{IssuesRepo, NewStory, ProductRepo};
    use tower::ServiceExt;

    use crate::service::ProductService;

    use super::{router, ProductCtx};

    // -----------------------------------------------------------------------
    // In-memory pool helper — mirrors otto-state's test setup
    // -----------------------------------------------------------------------

    async fn mem_pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    // Seed a minimal user row
    async fn seed_user(pool: &DbPool) -> Id {
        use chrono::Utc;
        let uid = otto_core::new_id();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
             VALUES (?, ?, ?, ?, 0, ?)",
        )
        .bind(&uid)
        .bind("testuser")
        .bind("hash")
        .bind("Test User")
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        uid
    }

    // Seed a minimal workspace row
    async fn seed_workspace(pool: &DbPool) -> Id {
        use chrono::Utc;
        let wid = otto_core::new_id();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(&wid)
        .bind("ws")
        .bind("/tmp")
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        wid
    }

    // -----------------------------------------------------------------------
    // Stub implementations
    // -----------------------------------------------------------------------

    /// A RoleChecker that always authorizes (admin).
    struct AllowAll;

    impl RoleChecker for AllowAll {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            _workspace_id: &'a Id,
            _min: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    /// A SecretStore that always returns None.
    struct NoopSecrets;

    impl SecretStore for NoopSecrets {
        fn put(&self, _key: &str, _value: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _key: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _key: &str) -> Result<()> {
            Ok(())
        }
    }

    /// A fake user with a stable ID used by every test request.
    fn test_user(id: &Id) -> User {
        use chrono::Utc;
        User {
            id: id.clone(),
            username: "tester".into(),
            display_name: "Tester".into(),
            is_root: true,
            disabled: false,
            created_at: Utc::now(),
        }
    }

    // -----------------------------------------------------------------------
    // TestCtx
    // -----------------------------------------------------------------------

    #[derive(Clone)]
    struct TestCtx {
        repo: ProductRepo,
        issues: IssuesRepo,
        svc: Arc<ProductService>,
        roles: Arc<dyn RoleChecker>,
    }

    impl TestCtx {
        fn new(pool: impl Into<DbPool>) -> Self {
            let pool: DbPool = pool.into();
            let repo = ProductRepo::new(pool.clone());
            let issues = IssuesRepo::new(pool.clone());
            let secrets: Arc<dyn SecretStore> = Arc::new(NoopSecrets);
            let svc = Arc::new(ProductService::new(repo.clone(), issues.clone(), secrets));
            let roles: Arc<dyn RoleChecker> = Arc::new(AllowAll);
            Self {
                repo,
                issues,
                svc,
                roles,
            }
        }
    }

    impl ProductCtx for TestCtx {
        fn product(&self) -> &Arc<ProductService> {
            &self.svc
        }
        fn product_repo(&self) -> &ProductRepo {
            &self.repo
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    fn app(ctx: TestCtx, user_id: &Id) -> Router {
        let user = test_user(user_id);
        router(Arc::new(ctx)).layer(Extension(AuthUser(user)))
    }

    /// Build the app with an explicit (possibly non-root) user, so S4 credential
    /// ownership can be exercised at the HTTP boundary.
    fn app_as(ctx: TestCtx, user_id: &Id, is_root: bool) -> Router {
        use chrono::Utc;
        let user = User {
            id: user_id.clone(),
            username: "tester".into(),
            display_name: "Tester".into(),
            is_root,
            disabled: false,
            created_at: Utc::now(),
        };
        router(Arc::new(ctx)).layer(Extension(AuthUser(user)))
    }

    /// Seed a user row with a specific id + username (distinct usernames avoid the
    /// UNIQUE collision `seed_user` hits when called twice).
    async fn seed_named_user(pool: &DbPool, username: &str) -> Id {
        use chrono::Utc;
        let uid = otto_core::new_id();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
             VALUES (?, ?, ?, ?, 0, ?)",
        )
        .bind(&uid)
        .bind(username)
        .bind("hash")
        .bind(username)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        uid
    }

    /// Seed an issue account owned by `user_id`.
    async fn seed_issue_account(pool: &DbPool, user_id: &Id) -> Id {
        use otto_core::domain::IssueProviderKind;
        let repo = IssuesRepo::new(pool.clone());
        repo.create_account(otto_state::NewIssueAccount {
            user_id: user_id.clone(),
            provider: IssueProviderKind::Jira,
            label: "work".into(),
            email: "owner@example.com".into(),
            token_ref: "issueacct-1".into(),
            base_url: "https://example.atlassian.net".into(),
            token_expires_at: None,
        })
        .await
        .unwrap()
        .id
    }

    async fn body_json(resp: axum::response::Response) -> serde_json::Value {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
    }

    struct PublishTestSecret;
    impl SecretStore for PublishTestSecret {
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(Some("isolated-test-token".into()))
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    struct TranscriptFixture {
        pool: DbPool,
        ctx: TestCtx,
        user: Id,
        workspace: Id,
        story: Id,
        rows: Vec<otto_state::ProductTranscript>,
    }

    async fn transcript_fixture(count: usize, body_bytes: usize) -> TranscriptFixture {
        let pool = mem_pool().await;
        let user = seed_user(&pool).await;
        let workspace = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool.clone());
        let story = ctx
            .svc
            .create_draft(&workspace, &user, Some("Transcript fixture"))
            .await
            .unwrap()
            .story
            .id;
        let mut rows = Vec::new();
        for index in 0..count {
            let row = ctx
                .repo
                .create_transcript(otto_state::NewTranscript {
                    story_id: story.clone(),
                    title: format!("Transcript {index}"),
                    body: format!("{}\nbody-{index}", "x".repeat(body_bytes)),
                    created_by: user.clone(),
                })
                .await
                .unwrap();
            // Equal timestamps deliberately exercise the stable ID tie-breaker.
            sqlx::query("UPDATE product_transcripts SET created_at = ? WHERE id = ?")
                .bind("2026-01-01T00:00:00+00:00")
                .bind(&row.id)
                .execute(&pool)
                .await
                .unwrap();
            rows.push(row);
        }
        rows.sort_by(|a, b| b.id.cmp(&a.id));
        TranscriptFixture {
            pool,
            ctx,
            user,
            workspace,
            story,
            rows,
        }
    }

    #[tokio::test]
    async fn transcript_summary_page_excludes_100_large_bodies() {
        let fixture = transcript_fixture(100, 256 * 1024).await;
        let response = app(fixture.ctx, &fixture.user)
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/product/stories/{}/transcripts?summary=true&limit=25",
                        fixture.story
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(
            bytes.len() < 64 * 1024,
            "summary endpoint transferred {} bytes",
            bytes.len()
        );
        let page: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let items = page["items"].as_array().expect("summary envelope");
        assert_eq!(items.len(), 25);
        assert!(items.iter().all(|item| item.get("body").is_none()));
        assert!(items
            .iter()
            .all(|item| item["body_bytes"].as_u64().unwrap() >= 256 * 1024));
        assert!(page["next_cursor"].is_string());
    }

    #[tokio::test]
    async fn transcript_legacy_list_keeps_full_body_compatibility() {
        let fixture = transcript_fixture(1, 32).await;
        let response = app(fixture.ctx, &fixture.user)
            .oneshot(
                Request::builder()
                    .uri(format!("/product/stories/{}/transcripts", fixture.story))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let rows = body_json(response).await;
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["body"], fixture.rows[0].body);
    }

    #[tokio::test]
    async fn transcript_summary_cursor_survives_timestamp_ties_and_new_imports() {
        let fixture = transcript_fixture(8, 32).await;
        let routes = app(fixture.ctx.clone(), &fixture.user);
        let mut cursor = String::new();
        let mut seen = Vec::new();
        for page_number in 0..3 {
            let response = routes
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!(
                            "/product/stories/{}/transcripts?summary=true&limit=3{cursor}",
                            fixture.story
                        ))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let page = body_json(response).await;
            let items = page["items"].as_array().expect("bounded summary envelope");
            assert!(items.len() <= 3);
            seen.extend(
                items
                    .iter()
                    .map(|item| item["id"].as_str().unwrap().to_string()),
            );
            if page_number == 0 {
                fixture
                    .ctx
                    .repo
                    .create_transcript(otto_state::NewTranscript {
                        story_id: fixture.story.clone(),
                        title: "Imported after page one".into(),
                        body: "Newer body".into(),
                        created_by: fixture.user.clone(),
                    })
                    .await
                    .unwrap();
            }
            cursor = page["next_cursor"]
                .as_str()
                .map(|value| format!("&cursor={value}"))
                .unwrap_or_default();
        }
        assert_eq!(
            seen,
            fixture
                .rows
                .iter()
                .map(|row| row.id.clone())
                .collect::<Vec<_>>()
        );
        assert!(cursor.is_empty());
        let response = routes
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/product/stories/{}/transcripts?summary=true&cursor=not-a-cursor",
                        fixture.story
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn transcript_search_reaches_old_collapsed_body_with_literal_unicode_counts() {
        let fixture = transcript_fixture(105, 16).await;
        let target = fixture.rows.last().unwrap();
        let body = "First CAFÉ.[x] then café.[x], plus unrelated caféx.";
        // This is an old row beyond the first two 50-summary pages.
        sqlx::query("UPDATE product_transcripts SET body = ? WHERE id = ?")
            .bind(body)
            .bind(&target.id)
            .execute(&fixture.pool)
            .await
            .unwrap();
        let routes = app(fixture.ctx.clone(), &fixture.user);
        let mut cursor = String::new();
        let mut found = Vec::new();
        for _ in 0..120 {
            let response = routes.clone().oneshot(Request::builder()
                .uri(format!("/product/stories/{}/transcripts/search?q=caf%C3%A9.%5Bx%5D&limit=7&max_matches=5000{cursor}", fixture.story))
                .body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let page = body_json(response).await;
            let items = page["items"].as_array().expect("bounded search envelope");
            assert!(items.len() <= 7);
            assert!(items.iter().all(|item| item.get("body").is_none()));
            found.extend(items.iter().cloned());
            let Some(next) = page["next_cursor"].as_str() else {
                break;
            };
            cursor = format!("&cursor={next}");
        }
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["id"], target.id);
        assert_eq!(
            found[0]["match_count"], 2,
            "literal, case-insensitive, non-overlapping occurrences"
        );
        let response = routes
            .oneshot(
                Request::builder()
                    .uri(format!("/product/transcripts/{}", target.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await["body"], body);
    }

    struct TranscriptRoleCheck {
        expected_workspace: Id,
        observed: Arc<std::sync::Mutex<usize>>,
    }
    impl RoleChecker for TranscriptRoleCheck {
        fn check<'a>(
            &'a self,
            _: &'a User,
            workspace: &'a Id,
            role: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                assert_eq!(workspace, &self.expected_workspace);
                assert_eq!(role, WorkspaceRole::Viewer);
                *self.observed.lock().unwrap() += 1;
                Err(otto_core::Error::Forbidden(
                    "no access to transcript workspace".into(),
                ))
            })
        }
    }

    #[tokio::test]
    async fn transcript_summary_search_and_detail_authorize_owning_story() {
        let mut fixture = transcript_fixture(1, 32).await;
        let observed = Arc::new(std::sync::Mutex::new(0));
        fixture.ctx.roles = Arc::new(TranscriptRoleCheck {
            expected_workspace: fixture.workspace,
            observed: observed.clone(),
        });
        let routes = app(fixture.ctx, &fixture.user);
        for uri in [
            format!(
                "/product/stories/{}/transcripts?summary=true",
                fixture.story
            ),
            format!(
                "/product/stories/{}/transcripts/search?q=body",
                fixture.story
            ),
            format!("/product/transcripts/{}", fixture.rows[0].id),
        ] {
            let response = routes
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(*observed.lock().unwrap(), 3);
    }

    /// Exercise the real preview HTTP reads, request deserialization, auth,
    /// service, and outbound clients. Every account points only at wiremock.
    async fn reviewed_publish_case(mode: &str, mutation: &str) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let remote = MockServer::start().await;
        let outbound_path = if mode == "story" {
            "/rest/api/3/issue"
        } else {
            "/wiki/rest/api/content"
        };
        Mock::given(method("POST"))
            .and(path(outbound_path))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": "101", "key": "TEST-1", "title": "Reviewed title",
                "self": format!("{}/rest/api/3/issue/101", remote.uri()),
                "space": {"key": "TEST"}, "version": {"number": 1},
                "_links": {"webui": "/spaces/TEST/pages/101"}
            })))
            .mount(&remote)
            .await;
        let pool = mem_pool().await;
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let mut ctx = TestCtx::new(pool.clone());
        ctx.svc = Arc::new(ProductService::new(
            ctx.repo.clone(),
            ctx.issues.clone(),
            Arc::new(PublishTestSecret),
        ));
        let account = ctx
            .issues
            .create_account(otto_state::NewIssueAccount {
                user_id: user.clone(),
                provider: otto_core::domain::IssueProviderKind::Jira,
                label: "Isolated publish capture".into(),
                email: "test@example.invalid".into(),
                token_ref: "publish-test".into(),
                base_url: remote.uri(),
                token_expires_at: None,
            })
            .await
            .unwrap();
        let created = ctx
            .svc
            .create_draft(&ws, &user, Some("Reviewed title"))
            .await
            .unwrap();
        let sid = created.story.id;
        let original_body = "Reviewed body\nSecond line with café.";
        let saved = ctx
            .svc
            .update_draft_body(&sid, "Reviewed title", original_body, &user)
            .await
            .unwrap();
        let vid = saved.source.unwrap().id;
        let reference = format!("{}/wiki/spaces/TEST/pages/100", remote.uri());
        ctx.repo
            .update_story(
                &sid,
                otto_state::StoryPatch {
                    source_kind: Some("confluence".into()),
                    source_key: Some("100".into()),
                    account_id: Some(account.id.clone()),
                    url: Some(reference.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let routes = app(ctx.clone(), &user);
        let preview_response = routes
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/product/versions/{vid}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(preview_response.status(), StatusCode::OK);
        let preview = body_json(preview_response).await;
        assert_eq!(preview["body_md"], original_body);
        let reviewed = serde_json::json!({
            "version_id": vid, "body_sha256": otto_core::text::content_sha256(preview["body_md"].as_str().unwrap()),
            "title": "Reviewed title", "source_kind": "confluence", "url": reference,
        });
        match mutation {
            "same_version_body" => {
                ctx.svc
                    .update_draft_body(&sid, "Reviewed title", "UNREVIEWED same-ID body", &user)
                    .await
                    .unwrap();
                assert_eq!(ctx.repo.list_versions(&sid).await.unwrap()[0].id, vid);
            }
            "new_version" => {
                ctx.repo
                    .add_version(otto_state::NewVersion {
                        story_id: sid.clone(),
                        kind: "suggested".into(),
                        title: "Reviewed title".into(),
                        body_md: "UNREVIEWED newer version".into(),
                        raw_json: None,
                        change_notes: None,
                        created_by: user.clone(),
                    })
                    .await
                    .unwrap();
            }
            "title" | "reference" => {
                ctx.repo
                    .update_story(
                        &sid,
                        otto_state::StoryPatch {
                            title: (mutation == "title").then(|| "UNREVIEWED title".into()),
                            url: (mutation == "reference")
                                .then(|| format!("{}/UNREVIEWED-reference", remote.uri())),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            "unchanged" | "missing_review" => {}
            _ => panic!("unknown test mutation"),
        }
        let mut payload = serde_json::json!({
            "account_id": account.id, "project_key": "TEST", "issue_type": "Story",
            "space_key": "TEST", "parent_id": "42", "reviewed_content": reviewed,
        });
        if mutation == "missing_review" {
            payload.as_object_mut().unwrap().remove("reviewed_content");
        }
        let response = routes
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/product/stories/{sid}/publish-as-{mode}"))
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let detail = body_json(response).await;
        let requests = remote.received_requests().await.unwrap();
        let publications: Vec<_> = requests
            .iter()
            .filter(|request| request.url.path() == outbound_path)
            .collect();
        if mutation != "unchanged" {
            assert_eq!(status, StatusCode::CONFLICT,
                "{mode}/{mutation}: stale review must require rereview; sent {} outbound publications; response {detail}", publications.len());
            assert!(requests.is_empty(), "reject before any outbound request");
            return;
        }
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(publications.len(), 1);
        let sent: serde_json::Value = serde_json::from_slice(&publications[0].body).unwrap();
        if mode == "story" {
            assert_eq!(sent["fields"]["summary"], "Reviewed title");
            assert_eq!(
                sent["fields"]["description"],
                otto_issues::markdown_to_adf(&format!("> RFC: {reference}\n\n{original_body}"))
                    .unwrap()
            );
        } else {
            assert_eq!(sent["title"], "Reviewed title");
            assert_eq!(
                sent["body"]["storage"]["value"],
                otto_issues::md_storage::markdown_to_storage(original_body).unwrap()
            );
            assert_eq!(sent["ancestors"][0]["id"], "42");
        }
    }

    macro_rules! reviewed_publish_test {
        ($name:ident, $mode:literal, $mutation:literal) => {
            #[tokio::test]
            async fn $name() {
                reviewed_publish_case($mode, $mutation).await;
            }
        };
    }
    reviewed_publish_test!(
        reviewed_jira_same_version_body,
        "story",
        "same_version_body"
    );
    reviewed_publish_test!(reviewed_jira_new_version, "story", "new_version");
    reviewed_publish_test!(reviewed_jira_title, "story", "title");
    reviewed_publish_test!(reviewed_jira_reference, "story", "reference");
    reviewed_publish_test!(reviewed_jira_missing_review, "story", "missing_review");
    reviewed_publish_test!(reviewed_jira_unchanged_payload, "story", "unchanged");
    reviewed_publish_test!(
        reviewed_confluence_same_version_body,
        "rfc",
        "same_version_body"
    );
    reviewed_publish_test!(reviewed_confluence_new_version, "rfc", "new_version");
    reviewed_publish_test!(reviewed_confluence_title, "rfc", "title");
    reviewed_publish_test!(reviewed_confluence_reference, "rfc", "reference");
    reviewed_publish_test!(reviewed_confluence_missing_review, "rfc", "missing_review");
    reviewed_publish_test!(reviewed_confluence_unchanged_payload, "rfc", "unchanged");

    // -----------------------------------------------------------------------
    // Tests — collection routes (unchanged paths)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn list_stories_empty() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool);
        let a = app(ctx, &user_id);

        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("/workspaces/{ws}/product/stories"))
            .body(Body::empty())
            .unwrap();
        let resp = a.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_json(resp).await;
        assert_eq!(body, serde_json::json!([]));
    }

    #[tokio::test]
    async fn create_and_list_learning() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool);
        let a = app(ctx, &user_id);

        let body = serde_json::json!({
            "kind": "pattern",
            "title": "Use strong types",
            "body": "Always wrap primitives in newtype structs"
        });

        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/workspaces/{ws}/product/learnings"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = a.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let created = body_json(resp).await;
        assert_eq!(created["kind"], "pattern");
        assert_eq!(created["title"], "Use strong types");

        // Now list and check it's there
        let req2 = Request::builder()
            .method(Method::GET)
            .uri(format!("/workspaces/{ws}/product/learnings"))
            .body(Body::empty())
            .unwrap();
        let resp2 = a.oneshot(req2).await.unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let list = body_json(resp2).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
    }

    // -----------------------------------------------------------------------
    // Tests — flat item routes
    // -----------------------------------------------------------------------

    /// Create a learning via the collection POST, then PATCH it via the flat
    /// `/product/learnings/{lid}` route. Exercises the workspace-from-row
    /// role-check path for learnings.
    #[tokio::test]
    async fn flat_patch_learning() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool);
        let a = app(ctx, &user_id);

        // 1. Create via collection POST
        let create_body = serde_json::json!({
            "kind": "anti-pattern",
            "title": "Global mutable state",
            "body": "Avoid shared mutable state"
        });
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/workspaces/{ws}/product/learnings"))
            .header("content-type", "application/json")
            .body(Body::from(create_body.to_string()))
            .unwrap();
        let resp = a.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let created = body_json(resp).await;
        let lid = created["id"].as_str().expect("id field").to_string();

        // 2. PATCH via flat route — workspace resolved from row
        let patch_body = serde_json::json!({"title": "Avoid global mutable state"});
        let req2 = Request::builder()
            .method(Method::PATCH)
            .uri(format!("/product/learnings/{lid}"))
            .header("content-type", "application/json")
            .body(Body::from(patch_body.to_string()))
            .unwrap();
        let resp2 = a.clone().oneshot(req2).await.unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let updated = body_json(resp2).await;
        assert_eq!(updated["title"], "Avoid global mutable state");
        assert_eq!(updated["kind"], "anti-pattern");
    }

    /// Insert a story directly via the repo, then `GET /product/stories/{sid}`
    /// and verify the response is a `ProductStoryDetail` with the correct shape.
    /// Exercises the workspace-from-row role-check path for stories.
    #[tokio::test]
    async fn get_story_detail_flat() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool);

        // Insert story via repo directly
        let story = ctx
            .repo
            .create_story(NewStory {
                workspace_id: ws.clone(),
                source_kind: "jira".into(),
                account_id: user_id.clone(),
                source_key: "PROJ-1".into(),
                title: "My Feature".into(),
                url: "https://jira.example.com/PROJ-1".into(),
                issue_type: None,
                stage: "draft".into(),
                cwd: None,
                parent_id: None,
                tree_kind: "story".into(),
                folder: String::new(),
                created_by: user_id.clone(),
            })
            .await
            .unwrap();

        let sid = story.id.clone();
        let a = app(ctx, &user_id);

        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("/product/stories/{sid}"))
            .body(Body::empty())
            .unwrap();
        let resp = a.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_json(resp).await;
        // Response must have the ProductStoryDetail shape
        assert_eq!(body["story"]["id"], sid.as_str());
        assert_eq!(body["story"]["title"], "My Feature");
        // counts block must be present
        assert!(body["counts"]["versions"].is_number());
        assert!(body["counts"]["analyses"].is_number());
        assert!(body["counts"]["open_questions"].is_number());
        assert!(body["counts"]["notes"].is_number());
        assert!(body["counts"]["testcases"].is_number());
    }

    // -----------------------------------------------------------------------
    // S4: credential ownership at the HTTP boundary
    // -----------------------------------------------------------------------

    /// `POST /product/stories/{sid}/publish-as-story` with an `account_id` the
    /// caller does not own must be rejected with 403 *before* any network call —
    /// even though the workspace RoleChecker (AllowAll) would let them through.
    #[tokio::test]
    async fn publish_as_story_rejects_non_owner_account() {
        let pool = mem_pool().await;
        let owner = seed_named_user(&pool, "owner").await;
        let attacker = seed_named_user(&pool, "attacker").await;
        let ws = seed_workspace(&pool).await;
        // Account belongs to `owner`.
        let account_id = seed_issue_account(&pool, &owner).await;

        let ctx = TestCtx::new(pool);
        // A draft story to publish.
        let draft = ctx
            .repo
            .create_story(NewStory {
                workspace_id: ws.clone(),
                source_kind: "draft".into(),
                account_id: String::new(),
                source_key: String::new(),
                title: "Draft".into(),
                url: String::new(),
                issue_type: None,
                stage: "draft".into(),
                cwd: None,
                parent_id: None,
                tree_kind: "story".into(),
                folder: String::new(),
                created_by: attacker.clone(),
            })
            .await
            .unwrap();
        let sid = draft.id.clone();

        let body = serde_json::json!({
            "account_id": account_id,
            "project_key": "NEW",
            "issue_type": "Story",
        });

        // Attacker (non-root, not the account owner) → 403 Forbidden.
        let attacker_app = app_as(ctx.clone(), &attacker, false);
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/product/stories/{sid}/publish-as-story"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = attacker_app.oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "non-owner must be forbidden before using the credential"
        );

        // Owner passes the ownership guard (then fails later at the network step,
        // which is NOT a 403) — proving the guard does not block the legit owner.
        let owner_app = app_as(ctx, &owner, false);
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/product/stories/{sid}/publish-as-story"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = owner_app.oneshot(req).await.unwrap();
        assert_ne!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "owner must clear the ownership guard"
        );
    }
    // -----------------------------------------------------------------------
    // Epic tree routes
    // -----------------------------------------------------------------------

    async fn seed_draft(ctx: &TestCtx, ws: &Id, user_id: &Id, title: &str) -> Id {
        ctx.repo
            .create_story(NewStory {
                workspace_id: ws.clone(),
                source_kind: "draft".into(),
                account_id: String::new(),
                source_key: String::new(),
                title: title.into(),
                url: String::new(),
                issue_type: None,
                stage: "draft".into(),
                cwd: None,
                parent_id: None,
                tree_kind: "story".into(),
                folder: String::new(),
                created_by: user_id.clone(),
            })
            .await
            .unwrap()
            .id
    }

    fn json_req(method: Method, uri: String, body: serde_json::Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn deleting_story_waits_for_cancelled_studio_publication_to_drain() {
        let pool = mem_pool().await;
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool);
        let id = seed_draft(&ctx, &ws, &user, "Active studio").await;
        let turn = crate::story_lifecycle::claim(&id).await.unwrap();
        let cancelled = crate::story_lifecycle::cancellation(&id);
        let router = app(ctx.clone(), &user);
        let request = Request::builder()
            .method(Method::DELETE)
            .uri(format!("/product/stories/{id}"))
            .body(Body::empty())
            .unwrap();
        let deletion = tokio::spawn(async move { router.oneshot(request).await.unwrap() });
        cancelled.cancelled().await;
        assert!(!deletion.is_finished());
        assert!(
            ctx.repo.get_story(&id).await.is_ok(),
            "no deletion before publication owner releases"
        );
        drop(turn);
        assert_eq!(deletion.await.unwrap().status(), StatusCode::NO_CONTENT);
        assert!(ctx.repo.get_story(&id).await.is_err());
    }

    #[tokio::test]
    async fn children_route_files_a_doc_under_the_epic() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool);
        let epic = seed_draft(&ctx, &ws, &user_id, "Loyalty").await;
        let a = app(ctx.clone(), &user_id);

        let resp = a
            .clone()
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{epic}/children"),
                serde_json::json!({ "title": "Tier ladder", "folder": "Design" }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_json(resp).await;
        assert_eq!(body["story"]["parent_id"], epic.as_str());
        assert_eq!(body["story"]["tree_kind"], "doc");
        assert_eq!(body["story"]["folder"], "Design");
        assert_eq!(body["story"]["workspace_id"], ws.as_str());
        let child: Id = body["story"]["id"].as_str().unwrap().to_string();

        // A child of a child is rejected (one level), as is an `epic` child.
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{child}/children"),
                serde_json::json!({ "title": "too deep" }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = a
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{epic}/children"),
                serde_json::json!({ "title": "x", "tree_kind": "epic" }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn patch_moves_marks_and_detaches_with_one_level_guard() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool);
        let epic = seed_draft(&ctx, &ws, &user_id, "Epic").await;
        let s1 = seed_draft(&ctx, &ws, &user_id, "S1").await;
        let s2 = seed_draft(&ctx, &ws, &user_id, "S2").await;
        let a = app(ctx.clone(), &user_id);

        // Mark as epic.
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{epic}"),
                serde_json::json!({ "tree_kind": "epic" }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_json(resp).await["tree_kind"], "epic");
        // Unknown tree_kind → 400.
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{epic}"),
                serde_json::json!({ "tree_kind": "saga" }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Move s1 under the epic in folder PO.
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{s1}"),
                serde_json::json!({ "parent_id": epic, "folder": "PO" }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let b = body_json(resp).await;
        assert_eq!(b["parent_id"], epic.as_str());
        assert_eq!(b["folder"], "PO");

        // s2 under s1 (a child) → 400; epic (has children) under s2 → 400.
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{s2}"),
                serde_json::json!({ "parent_id": s1 }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{epic}"),
                serde_json::json!({ "parent_id": s2 }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        // Self-parent → 400.
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{s2}"),
                serde_json::json!({ "parent_id": s2 }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Absent key leaves the parent alone; explicit null detaches.
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{s1}"),
                serde_json::json!({ "folder": "Design" }),
            ))
            .await
            .unwrap();
        assert_eq!(body_json(resp).await["parent_id"], epic.as_str());
        let resp = a
            .oneshot(json_req(
                Method::PATCH,
                format!("/product/stories/{s1}"),
                serde_json::json!({ "parent_id": null }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(body_json(resp).await["parent_id"].is_null());
    }

    #[tokio::test]
    async fn plan_impact_route_flags_affected_tasks_and_preserves_unrelated_approvals() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws_id = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool.clone());
        let story_id = seed_draft(&ctx, &ws_id, &user_id, "Auth").await;
        let repo = ProductRepo::new(pool);

        // v1: baseline requirements
        repo.add_version(otto_state::NewVersion {
            story_id: story_id.clone(),
            kind: "source".into(),
            title: "Auth".into(),
            body_md: "## Acceptance Criteria\n- AC-1: Lock after 5 failed attempts.\n- AC-2: Send reset email valid for 30 minutes.\n".into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();

        // v2: implementation plan built against v1
        repo.add_version(otto_state::NewVersion {
            story_id: story_id.clone(),
            kind: "plan".into(),
            title: "Implementation Plan".into(),
            body_md: "\
### Task 1: Account lockout policy (AC-1)
**Goal:** Lock account after 5 failed attempts.
- [x] Enforce failed attempt counter

### Task 2: Password reset email (AC-2)
**Goal:** Send password reset email valid for 30 minutes.
- [x] Issue signed 30-minute reset email token
"
            .into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();

        // v3: approved requirement revision changing only AC-1
        repo.add_version(otto_state::NewVersion {
            story_id: story_id.clone(),
            kind: "suggested".into(),
            title: "Auth".into(),
            body_md: "## Acceptance Criteria\n- AC-1: Lock after 3 failed attempts and notify SOC.\n- AC-2: Send reset email valid for 30 minutes.\n".into(),
            raw_json: None,
            change_notes: Some("Tightened lockout threshold".into()),
            created_by: user_id.clone(),
        })
        .await
        .unwrap();

        // Seed two approved test cases: one for AC-1, one for AC-2.
        let run = repo.create_testcase_run(&story_id, &user_id).await.unwrap();
        let tc1 = repo
            .add_testcase(otto_state::NewTestcase {
                run_id: run.id.clone(),
                story_id: story_id.clone(),
                title: "Lockout after failed attempts (AC-1)".into(),
                category: "security".into(),
                priority: "high".into(),
                steps_json: r#"{"expected":"account locked after 5 failed attempts"}"#.into(),
                order_idx: 0,
            })
            .await
            .unwrap();
        let tc2 = repo
            .add_testcase(otto_state::NewTestcase {
                run_id: run.id.clone(),
                story_id: story_id.clone(),
                title: "Reset email token expiry (AC-2)".into(),
                category: "happy".into(),
                priority: "medium".into(),
                steps_json: r#"{"expected":"reset email valid for 30 minutes"}"#.into(),
                order_idx: 1,
            })
            .await
            .unwrap();
        repo.approve_run_testcases(&run.id).await.unwrap();

        let a = app(ctx, &user_id);
        let resp = a
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/product/stories/{story_id}/plan/impact"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_json(resp).await;
        assert_eq!(body["has_changes"], true);
        assert_eq!(body["tasks"][0]["review_status"], "needs_replan");
        assert_eq!(body["tasks"][0]["preserve_approval"], false);
        assert_eq!(body["tasks"][1]["review_status"], "unchanged");
        assert_eq!(body["tasks"][1]["preserve_approval"], true);

        let tests = body["tests"].as_array().unwrap();
        let t1 = tests.iter().find(|t| t["id"] == tc1.id.as_str()).unwrap();
        let t2 = tests.iter().find(|t| t["id"] == tc2.id.as_str()).unwrap();
        assert_ne!(t1["review_status"], "unchanged");
        assert_eq!(t1["preserve_approval"], false);
        assert_eq!(t2["review_status"], "unchanged");
        assert_eq!(t2["preserve_approval"], true);
    }

    #[tokio::test]
    async fn story_provenance_and_owner_confirmation_routes_gate_ready_to_start() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws_id = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool.clone());
        let story_id = seed_draft(&ctx, &ws_id, &user_id, "CSV Export").await;
        let repo = ProductRepo::new(pool);

        repo.add_version(otto_state::NewVersion {
            story_id: story_id.clone(),
            kind: "source".into(),
            title: "CSV Export".into(),
            body_md:
                "## Acceptance Criteria\n- AC-1: Admins can export workspace audit logs as CSV.\n"
                    .into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();

        repo.add_version(otto_state::NewVersion {
            story_id: story_id.clone(),
            kind: "plan".into(),
            title: "Implementation Plan".into(),
            body_md: "\
## Assumptions
- Assumption: Cap CSV exports at 50000 rows per request.

### Task 1: Audit CSV Export (AC-1)
- [ ] Allow workspace admins to export audit logs as CSV (AC-1)
"
            .into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();

        let a = app(ctx, &user_id);
        let resp = a
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/product/stories/{story_id}/provenance"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let initial = body_json(resp).await;
        assert_eq!(initial["ready_to_start"], false);
        let blocking = initial["blocking_assumption_ids"].as_array().unwrap();
        assert_eq!(blocking.len(), 1);
        let assump_id = blocking[0].as_str().unwrap().to_string();

        // Owner explicitly confirms the assumption → ready_to_start flips true!
        let resp = a
            .clone()
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{story_id}/provenance/confirm"),
                serde_json::json!({
                    "criterion_id": assump_id,
                    "decision_note": "Approved 50k row cap for launch",
                    "confirmed": true
                }),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let confirmed = body_json(resp).await;
        assert_eq!(confirmed["ready_to_start"], true);
        assert_eq!(confirmed["summary"]["confirmed_assumption_count"], 1);

        // OT-32.03 regression: replacing the first assumption in a new plan must
        // NOT inherit the old confirmation even though it occupies slot 1.
        repo.add_version(otto_state::NewVersion {
            story_id: story_id.clone(),
            kind: "plan".into(),
            title: "Implementation Plan v2".into(),
            body_md: "\
## Assumptions
- Assumption: Retain exported CSV files in unencrypted local disk for 14 days.

### Task 1: Audit CSV Export (AC-1)
- [ ] Allow workspace admins to export audit logs as CSV (AC-1)
"
            .into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();

        let resp2 = a
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/product/stories/{story_id}/provenance"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let replaced = body_json(resp2).await;
        assert_eq!(replaced["ready_to_start"], false);
        assert_eq!(replaced["summary"]["confirmed_assumption_count"], 0);
        assert_ne!(
            replaced["blocking_assumption_ids"][0].as_str().unwrap(),
            assump_id.as_str()
        );
    }

    #[tokio::test]
    async fn ot_32_01_plan_impact_rejects_cross_story_and_cross_workspace_version_ids() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws_a = seed_workspace(&pool).await;
        let ws_b = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool.clone());
        let story_a = seed_draft(&ctx, &ws_a, &user_id, "Story A").await;
        let story_same_ws = seed_draft(&ctx, &ws_a, &user_id, "Story B Same WS").await;
        let story_other_ws = seed_draft(&ctx, &ws_b, &user_id, "Story C Other WS").await;
        let repo = ProductRepo::new(pool);

        repo.add_version(otto_state::NewVersion {
            story_id: story_a.clone(),
            kind: "source".into(),
            title: "Story A".into(),
            body_md: "## Acceptance Criteria\n- AC-1: Lock after 5 failed attempts.\n".into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();
        repo.add_version(otto_state::NewVersion {
            story_id: story_a.clone(),
            kind: "plan".into(),
            title: "Plan A".into(),
            body_md: "### Task 1: Lockout (AC-1)\n- [x] Enforce 5 failed attempts\n".into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();
        let v_same_ws = repo
            .add_version(otto_state::NewVersion {
                story_id: story_same_ws.clone(),
                kind: "source".into(),
                title: "Story B".into(),
                body_md: "## Secret B\n- AC-99: Confidential same-workspace criterion.\n".into(),
                raw_json: None,
                change_notes: None,
                created_by: user_id.clone(),
            })
            .await
            .unwrap();
        let v_other_ws = repo
            .add_version(otto_state::NewVersion {
                story_id: story_other_ws.clone(),
                kind: "source".into(),
                title: "Story C".into(),
                body_md: "## Secret C\n- AC-88: Confidential other-workspace criterion.\n".into(),
                raw_json: None,
                change_notes: None,
                created_by: user_id.clone(),
            })
            .await
            .unwrap();

        let a = app(ctx, &user_id);
        for payload in [
            serde_json::json!({ "base_version_id": v_same_ws.id }),
            serde_json::json!({ "target_version_id": v_same_ws.id }),
            serde_json::json!({ "base_version_id": v_other_ws.id }),
            serde_json::json!({ "target_version_id": v_other_ws.id }),
        ] {
            let resp = a
                .clone()
                .oneshot(json_req(
                    Method::POST,
                    format!("/product/stories/{story_a}/plan/impact"),
                    payload,
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn ot_32_intelligence_and_preflight_routes_load_full_bodies_siblings_and_snapshots() {
        let pool = mem_pool().await;
        let user_id = seed_user(&pool).await;
        let ws_id = seed_workspace(&pool).await;
        let ctx = TestCtx::new(pool.clone());
        let epic_id = seed_draft(&ctx, &ws_id, &user_id, "Payments Epic").await;
        let repo = ProductRepo::new(pool.clone());

        let story_a = repo
            .create_story(otto_state::NewStory {
                workspace_id: ws_id.clone(),
                source_kind: "jira".into(),
                account_id: "acc-1".into(),
                source_key: "PAY-101".into(),
                title: "Settlement hold".into(),
                url: "https://jira.example.com/PAY-101".into(),
                issue_type: None,
                stage: "draft".into(),
                cwd: None,
                parent_id: Some(epic_id.clone()),
                tree_kind: "story".into(),
                folder: String::new(),
                created_by: user_id.clone(),
            })
            .await
            .unwrap();
        let story_b = repo
            .create_story(otto_state::NewStory {
                workspace_id: ws_id.clone(),
                source_kind: "jira".into(),
                account_id: "acc-1".into(),
                source_key: "PAY-102".into(),
                title: "Payout release".into(),
                url: "https://jira.example.com/PAY-102".into(),
                issue_type: None,
                stage: "draft".into(),
                cwd: None,
                parent_id: Some(epic_id.clone()),
                tree_kind: "story".into(),
                folder: String::new(),
                created_by: user_id.clone(),
            })
            .await
            .unwrap();

        // Story A baseline (5 pts) + revised (8 pts) with KYB, list heading, and inline secret
        repo.add_version(otto_state::NewVersion {
            story_id: story_a.id.clone(),
            kind: "source".into(),
            title: "Settlement hold".into(),
            body_md: "Estimate: 5 points\n## Security\n- Workspace Member holds funds until KYB clears.\n- [ ] AC-1: Export monthly invoices.\n".into(),
            raw_json: None,
            change_notes: Some("Stakeholder review baseline".into()),
            created_by: user_id.clone(),
        })
        .await
        .unwrap();
        repo.add_version(otto_state::NewVersion {
            story_id: story_a.id.clone(),
            kind: "suggested".into(),
            title: "Settlement hold".into(),
            body_md: "Estimate: 8 points\n## Security\n- Workspace Member holds funds until KYB clears with `sk-secret1234567890`.\n- ## Approval rules\n- [ ] AC-1: Export monthly invoices.\n- [ ] AC-2: Notify finance on hold.\n".into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();
        // Sibling story B also uses KYB (full body must be loaded, not empty list_versions summary!)
        repo.add_version(otto_state::NewVersion {
            story_id: story_b.id.clone(),
            kind: "source".into(),
            title: "Payout release".into(),
            body_md: "Release payout once KYB status is approved.\n".into(),
            raw_json: None,
            change_notes: None,
            created_by: user_id.clone(),
        })
        .await
        .unwrap();

        let a = app(ctx, &user_id);

        // GET /intelligence: sibling KYB term, estimate delta +3, formatting loss on list heading
        let intel_resp = a
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/product/stories/{}/intelligence", story_a.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(intel_resp.status(), StatusCode::OK);
        let intel = body_json(intel_resp).await;
        assert!(
            intel["undefined_domain_terms"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["term"] == "KYB" && t["story_count"] == 2),
            "expected KYB across PAY-101 and PAY-102: {intel}"
        );
        assert_eq!(intel["scope_estimate_comparison"]["baseline_estimate"], 5.0);
        assert_eq!(intel["scope_estimate_comparison"]["revised_estimate"], 8.0);
        assert_eq!(intel["scope_estimate_comparison"]["delta"], 3.0);

        // POST /format-preview with omitted markdown loads full body and flags `- ## Approval rules`
        let fmt_resp = a
            .clone()
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{}/format-preview", story_a.id),
                serde_json::json!({}),
            ))
            .await
            .unwrap();
        assert_eq!(fmt_resp.status(), StatusCode::OK);
        let fmt_json = body_json(fmt_resp).await;
        assert_eq!(fmt_json["safe_to_publish_lossless"], false);

        // POST /terminology-check with omitted original loads full source body and detects Workspace Member drift
        let term_resp = a
            .clone()
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{}/terminology-check", story_a.id),
                serde_json::json!({
                    "candidate_rewrite_md": "A Team User holds funds until KYB clears."
                }),
            ))
            .await
            .unwrap();
        assert_eq!(term_resp.status(), StatusCode::OK);
        let term_json = body_json(term_resp).await;
        assert!(term_json["drift_count"].as_u64().unwrap() >= 1);
        assert!(term_json["preserved_rewrite_md"]
            .as_str()
            .unwrap()
            .contains("Workspace Member"));

        // POST /redacted-preview with omitted draft loads full suggested body and masks inline-code token
        let red_resp = a
            .clone()
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{}/redacted-preview", story_a.id),
                serde_json::json!({}),
            ))
            .await
            .unwrap();
        assert_eq!(red_resp.status(), StatusCode::OK);
        let red_json = body_json(red_resp).await;
        assert!(!red_json["redacted_markdown"]
            .as_str()
            .unwrap()
            .contains("sk-secret1234567890"));
        assert!(red_json["redacted_markdown"]
            .as_str()
            .unwrap()
            .contains("`[REDACTED:SECRET_TOKEN#1]`"));

        // POST /release-notes-trace with omitted draft loads full body; unfinished AC-1 is tentative, 0% delivered
        let rel_resp = a
            .oneshot(json_req(
                Method::POST,
                format!("/product/stories/{}/release-notes-trace", story_a.id),
                serde_json::json!({
                    "release_notes_md": "- Export monthly invoices."
                }),
            ))
            .await
            .unwrap();
        assert_eq!(rel_resp.status(), StatusCode::OK);
        let rel_json = body_json(rel_resp).await;
        assert_eq!(rel_json["links"].as_array().unwrap().len(), 0);
        assert_eq!(rel_json["tentative_links"].as_array().unwrap().len(), 1);
        assert_eq!(rel_json["delivered_outcome_coverage_pct"], 0);
    }
}
