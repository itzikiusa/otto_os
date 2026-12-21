//! Axum router for issue-tracking endpoints.
//! All paths are relative to the `/api/v1` mount point.

mod follow_up;

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Extension, Json, Router};
use otto_core::api::{
    AddConfluenceCommentReq, ConfluencePageResp, CreateConfluencePageReq, CreateIssueAccountReq,
    Problem, UpdateConfluencePageReq, UpdateIssueAccountReq,
};
use otto_core::auth::{authorize_owner, AuthUser};
use otto_core::domain::{IssueAccount, IssueDetail, IssueProviderKind, IssueSummary, MyWorkIssue};
use otto_core::secrets::SecretStore;
use otto_core::{new_id, Error, Id};
use otto_state::{IssuesRepo, NewIssueAccount};

use crate::confluence::{
    CommentWriteResp, ConfluenceClient, ConfluencePageSummary, PageComment, PageExpect,
    PageWriteResp,
};
use crate::issue_create::{local_problems, problems_error, CreateIssueReq, CreateIssueResp};
use crate::issue_update::{
    update_problems, update_problems_error, UpdateIssueReq, UpdateIssueResp,
};
use crate::jira::{CommentRef, DevStatus, EditableField, IssueFull, JiraTransition, JiraUser};
use crate::md_storage::markdown_to_storage;
use crate::tracker::{RawQuery, Tracker};

/// The base URL stored for a Linear account created without one.
const LINEAR_WEB: &str = "https://linear.app";

/// Dependencies the issues router needs from the host application state.
pub trait IssuesCtx: Send + Sync + 'static {
    fn issues(&self) -> &IssuesRepo;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
}

// ---------------------------------------------------------------------------
// Error → response
// ---------------------------------------------------------------------------

struct ApiErr(Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiErr {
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
        let body = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiErr>;

// ---------------------------------------------------------------------------
// Ownership authorization
// ---------------------------------------------------------------------------

/// Reject access to an issue account that the caller does not own.
///
/// The caller is permitted only when they are the account owner or root. This
/// guard is the single chokepoint for every handler that resolves an
/// `account_id` and acts with that account's Atlassian credentials — without it,
/// any authenticated user could read or write through another user's Jira /
/// Confluence identity. Delegates to [`otto_core::auth::authorize_owner`] so the
/// same ownership semantics are shared with the product and git use-paths.
fn authorize_account(account: &IssueAccount, user: &AuthUser) -> Result<(), Error> {
    authorize_owner(account, &user.0)
}

/// Load an issue account by id and authorize the caller in one step.
///
/// Returns the account only when the caller owns it (or is root). Every read /
/// use handler must obtain accounts through this helper so the ownership check
/// can never be forgotten.
async fn load_authorized_account(
    s: &dyn IssuesCtx,
    id: &Id,
    user: &AuthUser,
) -> Result<IssueAccount, Error> {
    let account = s.issues().get_account(id).await?;
    authorize_account(&account, user)?;
    Ok(account)
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the issues router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn IssuesCtx>) -> Router {
    Router::new()
        .route("/issue/accounts", get(list_accounts).post(create_account))
        .route(
            "/issue/accounts/{id}",
            patch(update_account).delete(delete_account),
        )
        .route("/issue/projects", get(list_projects))
        .route("/issue/search", get(search_issues))
        .route("/issue/my-work", get(my_work))
        .route("/issue/confluence/spaces", get(list_spaces_cf))
        .route("/issue/confluence/search", get(search_pages_cf))
        // Page read/write. Static `confluence` outranks the `/issue/{account_id}/{key}`
        // patterns below, exactly as the two routes above already rely on.
        .route("/issue/confluence/pages", post(create_page_cf))
        .route(
            "/issue/confluence/pages/{page_id}",
            get(get_page_cf).put(update_page_cf),
        )
        .route(
            "/issue/confluence/pages/{page_id}/comments",
            get(list_page_comments_cf).post(add_page_comment_cf),
        )
        .route("/issue/preflight/format-loss", post(preflight_format_loss))
        .route("/issue/{account_id}/{key}", get(get_issue))
        // Static `issues` outranks `{key}` (no tracker key is a bare word).
        .route(
            "/issue/{account_id}/issues",
            get(follow_up::read)
                .post(create_issue)
                .put(follow_up::recover),
        )
        .route("/issue/{account_id}/issues/{key}", patch(update_issue))
        // Extended issue view + write operations
        .route("/issue/{account_id}/{key}/full", get(get_issue_full))
        .route("/issue/{account_id}/{key}/devstatus", get(get_devstatus))
        .route(
            "/issue/{account_id}/{key}/transitions",
            get(list_transitions).post(do_transition),
        )
        .route(
            "/issue/{account_id}/{key}/transitions/preflight",
            post(preflight_transition),
        )
        .route("/issue/{account_id}/{key}/assignable", get(list_assignable))
        .route("/issue/{account_id}/{key}/assignee", put(assign_issue))
        .route(
            "/issue/{account_id}/{key}/attachment/{attachment_id}",
            get(get_attachment),
        )
        .route(
            "/issue/{account_id}/{project_key}/issue-types",
            get(list_issue_types_handler),
        )
        .route("/issue/{account_id}/{key}/comment", post(add_comment))
        .route("/issue/{account_id}/{key}/editmeta", get(list_editmeta))
        .route("/issue/{account_id}/{key}/fields", put(update_fields))
        .route(
            "/issue/{account_id}/{key}/description",
            put(update_description),
        )
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list_accounts(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<IssueAccount>>> {
    let accounts = s.issues().list_accounts(&user.0.id).await?;
    Ok(Json(accounts))
}

async fn create_account(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(mut req): Json<CreateIssueAccountReq>,
) -> ApiResult<Json<IssueAccount>> {
    if req.token.trim().is_empty() {
        return Err(Error::Invalid("token must not be empty".into()).into());
    }
    match req.provider {
        // Jira authenticates `email:token` against the site's own host.
        IssueProviderKind::Jira => {
            if req.email.trim().is_empty() {
                return Err(Error::Invalid("email must not be empty".into()).into());
            }
            if req.base_url.trim().is_empty() {
                return Err(Error::Invalid("base_url must not be empty".into()).into());
            }
        }
        // Linear is one SaaS API keyed by the API key alone: no email, and
        // the base URL is only the workspace link shown in the UI.
        IssueProviderKind::Linear => {
            if req.base_url.trim().is_empty() {
                req.base_url = LINEAR_WEB.to_string();
            }
        }
    }
    crate::atlassian::validate_account_base_url(&req.base_url)
        .map_err(|e| Error::Invalid(format!("base_url: {e}")))?;
    let token_ref = format!("issueacct-{}", new_id());
    otto_core::secrets::put_async(s.secrets(), &token_ref, &req.token).await?;
    let created = s
        .issues()
        .create_account(NewIssueAccount {
            user_id: user.0.id.clone(),
            provider: req.provider,
            label: req.label,
            email: req.email,
            token_ref: token_ref.clone(),
            base_url: req.base_url,
            token_expires_at: req.token_expires_at,
        })
        .await;
    match created {
        Ok(a) => Ok(Json(a)),
        Err(e) => {
            // Don't leave an orphan secret behind.
            let _ = otto_core::secrets::delete_async(s.secrets(), &token_ref).await;
            Err(e.into())
        }
    }
}

async fn update_account(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpdateIssueAccountReq>,
) -> ApiResult<Json<IssueAccount>> {
    let account = load_authorized_account(s.as_ref(), &id, &user).await?;

    // Merge: absent field keeps current value; present field overwrites.
    let label = req.label.as_deref().unwrap_or(&account.label);
    let email = req.email.as_deref().unwrap_or(&account.email);
    let base_url = req.base_url.as_deref().unwrap_or(&account.base_url);
    crate::atlassian::validate_account_base_url(base_url)
        .map_err(|e| Error::Invalid(format!("base_url: {e}")))?;
    // Repointing the account at another HOST must come with a fresh token:
    // the stored one would otherwise be sent (as `email:token` Basic auth) to
    // whatever host the caller names — a PAT or a prompt-injected agent could
    // exfiltrate the credential with one PATCH.
    require_token_for_host_change(&account.base_url, base_url, req.token.as_deref())?;

    // Token rotation: non-empty → store new ref, delete old; empty/absent → keep.
    let token_ref = if let Some(tok) = req.token.as_deref().filter(|t| !t.is_empty()) {
        let new_ref = format!("issueacct-{}", new_id());
        otto_core::secrets::put_async(s.secrets(), &new_ref, tok).await?;
        let _ = otto_core::secrets::delete_async(s.secrets(), &account.token_ref).await;
        new_ref
    } else {
        account.token_ref.clone()
    };

    // token_expires_at: absent → keep current; `null` → clear; value → set.
    let token_expires_at = match req.token_expires_at {
        Some(v) => v,
        None => account.token_expires_at,
    };

    let updated = s
        .issues()
        .update_account(&id, label, email, &token_ref, base_url, token_expires_at)
        .await?;
    Ok(Json(updated))
}

/// The scheme + host + port a Jira / Confluence base URL sends credentials to
/// (host lower-cased). `None` when it does not parse.
fn credential_origin(base_url: &str) -> Option<(String, String, Option<u16>)> {
    let u = reqwest::Url::parse(base_url.trim()).ok()?;
    Some((
        u.scheme().to_string(),
        u.host_str()?.to_ascii_lowercase(),
        u.port_or_known_default(),
    ))
}

/// Refuse a base-URL change that moves the stored token to a different
/// origin unless the update carries a new, non-empty token. A path-only
/// change on the same host keeps the token. Pure — unit-tested.
fn require_token_for_host_change(
    current: &str,
    next: &str,
    token: Option<&str>,
) -> Result<(), Error> {
    let fresh = token.is_some_and(|t| !t.trim().is_empty());
    let moved = match (credential_origin(current), credential_origin(next)) {
        (Some(a), Some(b)) => a != b,
        // Unparseable either side: only an identical string is "the same".
        _ => current.trim() != next.trim(),
    };
    if moved && !fresh {
        return Err(Error::Invalid(
            "changing the account's host requires a new token — the stored token is only \
             ever sent to the host it was saved for"
                .into(),
        ));
    }
    Ok(())
}

async fn delete_account(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let account = load_authorized_account(s.as_ref(), &id, &user).await?;
    let _ = otto_core::secrets::delete_async(s.secrets(), &account.token_ref).await;
    s.issues().delete_account(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `?meta=1` asks for `{items, truncated}` instead of the bare array, so a
/// picker can say "not every result is shown" when a listing stopped at its
/// page cap (S5-22). Without it the response is unchanged.
fn wants_meta(params: &HashMap<String, String>) -> bool {
    params
        .get("meta")
        .is_some_and(|v| matches!(v.as_str(), "1" | "true"))
}

/// The listing body for [`wants_meta`]: the bare array, or `{items, truncated}`.
fn listing<T: serde::Serialize>(items: Vec<T>, truncated: bool, meta: bool) -> serde_json::Value {
    if meta {
        serde_json::json!({ "items": items, "truncated": truncated })
    } else {
        serde_json::json!(items)
    }
}

fn wants_refresh(params: &HashMap<String, String>) -> bool {
    matches!(
        params.get("refresh").map(|s| s.trim()),
        Some("1" | "true" | "yes")
    )
}

async fn list_projects(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let account_id: Id = params
        .get("account_id")
        .ok_or_else(|| Error::Invalid("account_id query param required".into()))?
        .clone();
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let (projects, truncated) = client
        .list_projects_paged_opts(wants_refresh(&params))
        .await?;
    Ok(Json(listing(projects, truncated, wants_meta(&params))))
}

async fn search_issues(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<IssueSummary>>> {
    let account_id: Id = params
        .get("account_id")
        .ok_or_else(|| Error::Invalid("account_id query param required".into()))?
        .clone();
    // `q` defaults to "" — empty triggers the recency-default JQL.
    let q = params.get("q").cloned().unwrap_or_default();
    let project = params
        .get("project")
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // `start_at` supports cursor-style "load more" pagination (default 0).
    let start_at: u32 = params
        .get("start_at")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    // A raw provider-native query wins over `q`/`project`: `jql` (Jira),
    // `filter` (a Linear IssueFilter JSON object) or `query` (whichever the
    // account speaks). The account's provider decides where it goes; a query
    // in the other provider's language is refused with a clear message, and
    // the provider's own error explains a bad one.
    let raw = |k: &str| params.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
    let raw_query = raw("jql")
        .map(RawQuery::Jql)
        .or_else(|| raw("filter").map(RawQuery::LinearFilter))
        .or_else(|| raw("query").map(RawQuery::Native));
    let limit = limit_param(&params, 25);
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let results = match raw_query {
        Some(rq) => client.search_raw(rq, start_at, limit).await?,
        None => {
            client
                .search(&q, project.as_deref(), start_at, limit)
                .await?
        }
    };
    Ok(Json(results))
}

/// Optional `limit` query param (page window), defaulting to `default`.
fn limit_param(params: &HashMap<String, String>, default: u32) -> u32 {
    params
        .get("limit")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(default)
}

/// The caller's open assigned issues for the Focus view. `account_id` picks
/// which Jira identity to ask; "mine" is Jira's `currentUser()` for it.
async fn my_work(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<MyWorkIssue>>> {
    let account_id: Id = params
        .get("account_id")
        .ok_or_else(|| Error::Invalid("account_id query param required".into()))?
        .clone();
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let results = client.my_work().await?;
    Ok(Json(results))
}

async fn get_issue(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
) -> ApiResult<Json<IssueDetail>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let detail = client.get_issue(&key).await?;
    Ok(Json(detail))
}

async fn list_spaces_cf(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let account_id: Id = params
        .get("account_id")
        .ok_or_else(|| Error::Invalid("account_id query param required".into()))?
        .clone();
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = ConfluenceClient::for_account(&account, &token)?;
    let (spaces, truncated) = client
        .list_spaces_paged_opts(wants_refresh(&params))
        .await?;
    Ok(Json(listing(spaces, truncated, wants_meta(&params))))
}

async fn search_pages_cf(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<ConfluencePageSummary>>> {
    let account_id: Id = params
        .get("account_id")
        .ok_or_else(|| Error::Invalid("account_id query param required".into()))?
        .clone();
    let space = params
        .get("space")
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // `cql` runs verbatim; otherwise `q` is a title search, or title + body
    // with `mode=text`.
    let cql = match params
        .get("cql")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => raw.to_string(),
        None => {
            let q = params
                .get("q")
                .ok_or_else(|| Error::Invalid("q (or cql) query param required".into()))?;
            if params.get("mode").is_some_and(|m| m == "text") {
                crate::confluence::build_page_text_cql(space.as_deref(), q)
            } else {
                crate::confluence::build_page_cql(space.as_deref(), q)
            }
        }
    };
    let start: u32 = params
        .get("start")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let limit = limit_param(&params, 25);
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = ConfluenceClient::for_account(&account, &token)?;
    let results = client
        .search_cql(&cql, space.as_deref(), start, limit)
        .await?;
    Ok(Json(results))
}

// ─────────────────────────────────────────────────────────────────────────────
// Confluence page read/write
//
// Bodies cross this boundary as Markdown in both directions — callers (agents,
// skills, the UI) never handle Confluence storage XHTML. `account_id` is a query
// param here, matching the two Confluence endpoints above.
// ─────────────────────────────────────────────────────────────────────────────

/// Resolve the caller's authorized Confluence client from an `account_id` query param.
async fn confluence_client_for(
    s: &dyn IssuesCtx,
    params: &HashMap<String, String>,
    user: &AuthUser,
) -> Result<ConfluenceClient, Error> {
    let account_id: Id = params
        .get("account_id")
        .ok_or_else(|| Error::Invalid("account_id query param required".into()))?
        .clone();
    let account = load_authorized_account(s, &account_id, user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    ConfluenceClient::for_account(&account, &token)
}

/// Resolve a request body that may arrive as Markdown or as Confluence storage
/// XHTML. `body_html` wins: it is the escape hatch for macros/layouts Markdown
/// cannot express, so a caller that sends both means the richer one. Either
/// way nothing malformed is sent: Markdown converts to validated storage, and
/// `body_html` must at least be well-formed XHTML.
fn resolve_body(
    body_md: Option<&str>,
    body_html: Option<&str>,
    field: &str,
) -> Result<String, Error> {
    if let Some(h) = body_html.map(str::trim).filter(|s| !s.is_empty()) {
        crate::storage_check::check_well_formed(h).map_err(|e| {
            Error::Invalid(format!("{field}: body_html is not well-formed XHTML ({e})"))
        })?;
        return Ok(h.to_string());
    }
    match body_md.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => markdown_to_storage(m),
        None => Err(Error::Invalid(format!(
            "{field}: supply body_md (Markdown) or body_html (Confluence storage XHTML)"
        ))),
    }
}

/// The page response with its body converted off the runtime when big (SE-18).
async fn page_resp(p: crate::confluence::ConfluencePage) -> ConfluencePageResp {
    let body_md = crate::confluence::storage_to_markdown_async(p.body_storage).await;
    ConfluencePageResp {
        body_md,
        id: p.id,
        title: p.title,
        space_key: p.space_key,
        url: p.url,
        version: p.version,
    }
}

/// `GET /issue/confluence/pages/{page_id}?account_id=`
async fn get_page_cf(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(page_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<ConfluencePageResp>> {
    let client = confluence_client_for(s.as_ref(), &params, &user).await?;
    Ok(Json(page_resp(client.get_page(&page_id).await?).await))
}

/// `POST /issue/confluence/pages?account_id=` — the created page plus its
/// read-back `verification`.
async fn create_page_cf(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HashMap<String, String>>,
    Json(req): Json<CreateConfluencePageReq>,
) -> ApiResult<Json<PageWriteResp>> {
    if req.space_key.trim().is_empty() {
        return Err(Error::Invalid("space_key must not be empty".into()).into());
    }
    if req.title.trim().is_empty() {
        return Err(Error::Invalid("title must not be empty".into()).into());
    }
    let client = confluence_client_for(s.as_ref(), &params, &user).await?;
    let storage = resolve_body(
        req.body_md.as_deref(),
        req.body_html.as_deref(),
        "create page",
    )?;
    let parent_id = req
        .parent_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let page = client
        .create_page(req.space_key.trim(), req.title.trim(), &storage, parent_id)
        .await?;
    let verification = client
        .verify_page(
            &page.id,
            &PageExpect {
                title: req.title.trim(),
                space_key: Some(req.space_key.trim()),
                parent_id,
                version: 1,
                storage: &storage,
            },
        )
        .await;
    Ok(Json(PageWriteResp {
        page: page_resp(page).await,
        verification,
    }))
}

/// `PUT /issue/confluence/pages/{page_id}?account_id=`
///
/// Reads the page first to resolve its current version and (when the request
/// omits a title) preserve the existing one. Writing on top of whatever the
/// current version is would silently discard an edit made after the caller
/// read the page, so a caller that passes `base_version` (the version it read)
/// gets 409 when the page has moved on; Confluence's own 409 on a racing write
/// is surfaced the same way (see `ConfluenceClient::update_page`).
async fn update_page_cf(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(page_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    Json(req): Json<UpdateConfluencePageReq>,
) -> ApiResult<Json<PageWriteResp>> {
    let client = confluence_client_for(s.as_ref(), &params, &user).await?;
    let current = client.get_page_meta(&page_id).await?;
    if let Some(base) = req.base_version {
        if base != current.version {
            return Err(Error::Conflict(format!(
                "page {page_id} changed since version {base} (now version {}) — re-read it and \
                 re-apply the edit",
                current.version
            ))
            .into());
        }
    }
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&current.title);
    let storage = resolve_body(
        req.body_md.as_deref(),
        req.body_html.as_deref(),
        "update page",
    )?;
    let page = client
        .update_page(&page_id, title, &storage, current.version)
        .await?;
    let verification = client
        .verify_page(
            &page_id,
            &PageExpect {
                title,
                space_key: Some(&current.space_key)
                    .filter(|k| !k.is_empty())
                    .map(String::as_str),
                parent_id: None,
                version: current.version + 1,
                storage: &storage,
            },
        )
        .await;
    Ok(Json(PageWriteResp {
        page: page_resp(page).await,
        verification,
    }))
}

/// `GET /issue/confluence/pages/{page_id}/comments?account_id=`
async fn list_page_comments_cf(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(page_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<PageComment>>> {
    let client = confluence_client_for(s.as_ref(), &params, &user).await?;
    Ok(Json(client.list_comments(&page_id).await?))
}

/// `POST /issue/confluence/pages/{page_id}/comments?account_id=` — the new
/// comment plus its read-back `verification`.
async fn add_page_comment_cf(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(page_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    Json(req): Json<AddConfluenceCommentReq>,
) -> ApiResult<Json<CommentWriteResp>> {
    let storage = resolve_body(req.body_md.as_deref(), req.body_html.as_deref(), "comment")?;
    let client = confluence_client_for(s.as_ref(), &params, &user).await?;
    let comment = client.add_comment(&page_id, &storage).await?;
    let verification = client.verify_comment(&comment.id, &page_id, &storage).await;
    Ok(Json(CommentWriteResp {
        comment,
        verification,
    }))
}

// ─────────────────────────────────────────────────────────────────────────────
// Extended issue view + write handlers
// ─────────────────────────────────────────────────────────────────────────────

/// `GET /issue/{account_id}/{key}/full`
///
/// Returns a fully-expanded [`IssueFull`] containing description, comments,
/// changelog, attachments, links, and all non-empty fields with display labels.
async fn get_issue_full(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
) -> ApiResult<Json<IssueFull>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let full = client.get_issue_full(&key).await?;
    Ok(Json(full))
}

/// `GET /issue/{account_id}/{key}/devstatus?issueId=<id>`
///
/// Best-effort: returns the branches / commits / PRs linked to the issue across
/// every detected dev tool (GitHub / Bitbucket / GitLab / Stash). Returns an
/// empty [`DevStatus`] when no integration is connected — it never hard-errors on
/// a missing dev tool. The dev-status API keys on the numeric issue id; when the
/// optional `issueId` query param is present it is used directly, skipping the
/// lightweight id-resolution round-trip.
async fn get_devstatus(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<DevStatus>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    // Jira: the numeric id from the query param, when supplied, skips a
    // round-trip. Linear keys on the identifier.
    let dev = client
        .dev_status(&key, params.get("issueId").map(String::as_str))
        .await?;
    Ok(Json(dev))
}

/// `GET /issue/{account_id}/{key}/transitions`
///
/// Returns the list of status transitions available for the issue.
async fn list_transitions(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
) -> ApiResult<Json<Vec<JiraTransition>>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let transitions = client.list_transitions(&key).await?;
    Ok(Json(transitions))
}

/// `POST /issue/preflight/format-loss` (OT-32.09)
///
/// Local read-only preview of Jira ADF formatting degradations before
/// publishing a rewrite. Never mutates local drafts or calls Jira.
async fn preflight_format_loss(
    Extension(_user): Extension<AuthUser>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<Json<crate::preflight::FormattingLossPreview>> {
    let markdown = body
        .get("markdown")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Invalid("markdown is required".into()))?;
    let remote = body.get("remote_markdown").and_then(|v| v.as_str());
    Ok(Json(crate::preflight::preview_jira_formatting_loss(
        markdown, remote,
    )))
}

/// `POST /issue/{account_id}/{key}/transitions/preflight` (OT-32.11)
///
/// Checks required transition fields locally without submitting a transition.
/// If `transition` is supplied inline (e.g. fixture/cached transition), no
/// outbound network call is made at all.
async fn preflight_transition(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<Json<crate::preflight::TransitionPreflightResult>> {
    let current_fields: std::collections::BTreeMap<String, serde_json::Value> = body
        .get("current_fields")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let pending_updates: std::collections::BTreeMap<String, serde_json::Value> = body
        .get("fields")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let transition: JiraTransition = if let Some(inline) = body.get("transition") {
        serde_json::from_value(inline.clone())
            .map_err(|e| Error::Invalid(format!("invalid inline transition: {e}")))?
    } else {
        let transition_id = body
            .get("transition_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                Error::Invalid("transition_id or inline transition is required".into())
            })?;
        let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
        let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
            .await?
            .ok_or_else(|| {
                Error::Invalid(format!("token missing for issue account {}", account.id))
            })?;
        let client = Tracker::for_account(&account, &token);
        let transitions = client.list_transitions(&key).await?;
        transitions
            .into_iter()
            .find(|t| t.id == transition_id)
            .ok_or_else(|| {
                Error::NotFound(format!(
                    "transition {transition_id} not available for {key}"
                ))
            })?
    };

    Ok(Json(crate::preflight::check_transition_required_fields(
        &transition,
        &current_fields,
        &pending_updates,
    )))
}

/// `POST /issue/{account_id}/{key}/transitions`
///
/// Body: `{"transition_id": "21", "fields": {...}}` — move the issue to the
/// target status, optionally forwarding transition screen fields (OT-32.11).
/// Returns `204 No Content` on success.
async fn do_transition(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<StatusCode> {
    let transition_id = body
        .get("transition_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Invalid("transition_id is required".into()))?
        .to_string();
    let fields = body.get("fields").and_then(|v| v.as_object());
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    client
        .transition_issue_with_fields(&key, &transition_id, fields)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /issue/{account_id}/{key}/assignable`
///
/// Returns users that can be assigned to the issue.
async fn list_assignable(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
) -> ApiResult<Json<Vec<JiraUser>>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let users = client.list_assignable(&key).await?;
    Ok(Json(users))
}

/// `PUT /issue/{account_id}/{key}/assignee`
///
/// Body: `{"account_id": "..."}` — assign the issue to a user. `null`,
/// `"-1"` or `"none"` unassigns (sent to Jira as `accountId: null`; Jira's own
/// `"-1"` would assign the project's default assignee).
/// Returns `204 No Content` on success.
async fn assign_issue(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<StatusCode> {
    let assignee_account_id = match body.get("account_id") {
        Some(serde_json::Value::Null) => "none".to_string(),
        Some(serde_json::Value::String(id)) => id.clone(),
        _ => {
            return Err(Error::Invalid(
                "account_id is required (a user id, or null / \"none\" to unassign)".into(),
            )
            .into())
        }
    };
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    client.assign_issue(&key, &assignee_account_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// True only for passive media types that browsers can render inline without
/// active script execution (safe raster images, audio/video streams, PDF).
/// Active or sniffable formats (`text/html`, `image/svg+xml`, `application/xml`,
/// `text/javascript`, etc.) return `false` so responses carry a strict sandbox
/// CSP and `Content-Disposition: attachment`.
pub(crate) fn is_passive_attachment_mime(mime: &str) -> bool {
    let essence = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif" | "image/bmp"
        | "image/x-icon" | "application/pdf" => true,
        _ => {
            (essence.starts_with("audio/") && essence.len() > "audio/".len())
                || (essence.starts_with("video/") && essence.len() > "video/".len())
        }
    }
}

fn attachment_etag(account_id: &str, key: &str, attachment_id: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    account_id.hash(&mut h);
    key.hash(&mut h);
    attachment_id.hash(&mut h);
    format!("\"att-{:016x}\"", h.finish())
}

fn etag_matches(headers: &axum::http::HeaderMap, etag: &str) -> bool {
    let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    inm.split(',').any(|part| {
        let p = part.trim();
        let stripped = p.strip_prefix("W/").unwrap_or(p);
        stripped == "*" || stripped == etag
    })
}

#[cfg(test)]
fn build_attachment_response(mime: &str, bytes: Vec<u8>) -> Response {
    build_attachment_response_with_etag(mime, bytes, None)
}

fn build_attachment_response_with_etag(mime: &str, bytes: Vec<u8>, etag: Option<&str>) -> Response {
    let (content_type, passive) = match HeaderValue::from_str(mime) {
        Ok(hv) => (hv, is_passive_attachment_mime(mime)),
        Err(_) => (HeaderValue::from_static("application/octet-stream"), false),
    };

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, max-age=3600");
    if let Some(tag) = etag {
        if let Ok(hv) = HeaderValue::from_str(tag) {
            builder = builder.header(header::ETAG, hv);
        }
    }
    if !passive {
        builder = builder
            .header(
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            )
            .header(header::CONTENT_DISPOSITION, "attachment");
    }

    builder.body(Body::from(bytes)).unwrap_or_else(|_| {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        resp
    })
}

#[cfg(test)]
fn verify_attachment_belongs_to_issue(
    attachments: &[crate::jira::JiraAttachment],
    key: &str,
    attachment_id: &str,
) -> Result<(), Error> {
    if attachments.iter().any(|a| a.id == attachment_id) {
        Ok(())
    } else {
        Err(Error::NotFound(format!(
            "attachment {attachment_id} does not belong to issue {key}"
        )))
    }
}

fn verify_attachment_id_belongs_to_issue(
    attachment_ids: &[String],
    key: &str,
    attachment_id: &str,
) -> Result<(), Error> {
    if attachment_ids.iter().any(|id| id == attachment_id) {
        Ok(())
    } else {
        Err(Error::NotFound(format!(
            "attachment {attachment_id} does not belong to issue {key}"
        )))
    }
}

/// `GET /issue/{account_id}/{key}/attachment/{attachment_id}`
///
/// Proxies the attachment bytes from Jira (keeping the auth token server-side).
/// Verifies that `attachment_id` actually belongs to `{key}`, and sets the
/// correct `Content-Type` header from the upstream response so the browser can
/// render safe images / PDFs directly while sandboxing active types (HTML, SVG,
/// XML, JS, …) as downloadable attachments.
async fn get_attachment(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key, attachment_id)): Path<(Id, String, String)>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    // Only Jira proxies attachments: a Linear account must get its 400 from
    // `attachment_bytes` without first sending its key upstream for this lookup.
    if let Some(jira) = client.as_jira() {
        let attachment_ids = jira.get_attachment_ids(&key).await?;
        verify_attachment_id_belongs_to_issue(&attachment_ids, &key, &attachment_id)?;
    }
    let etag = attachment_etag(&account_id, &key, &attachment_id);
    if etag_matches(&headers, &etag) {
        let mut resp = Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::CACHE_CONTROL, "private, max-age=3600");
        if let Ok(hv) = HeaderValue::from_str(&etag) {
            resp = resp.header(header::ETAG, hv);
        }
        return Ok(resp.body(Body::empty()).unwrap_or_else(|_| {
            let mut r = Response::new(Body::empty());
            *r.status_mut() = StatusCode::NOT_MODIFIED;
            r
        }));
    }
    let (mime, bytes) = client.attachment_bytes(&attachment_id).await?;

    Ok(build_attachment_response_with_etag(
        &mime,
        bytes,
        Some(&etag),
    ))
}

/// `GET /issue/{account_id}/{project_key}/issue-types`
///
/// List issue types, or preview the Jira create screen for `requirements_for`.
async fn list_issue_types_handler(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, project_key)): Path<(Id, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let refresh = wants_refresh(&params);
    if let Some(issue_type) = params.get("requirements_for") {
        let jira = client.as_jira().ok_or_else(|| {
            Error::Invalid("Issue type requirements are not available for Linear accounts".into())
        })?;
        return Ok(Json(
            jira.create_requirements_opts(&project_key, issue_type, refresh)
                .await?,
        )
        .into_response());
    }
    let types = client.list_issue_types_opts(&project_key, refresh).await?;
    Ok(Json(types).into_response())
}

/// `POST /issue/{account_id}/issues`
///
/// Body: [`CreateIssueReq`]. Jira: pre-checked against createmeta (one `400`
/// listing every problem and the valid values), created with the Markdown
/// description as validated ADF, then read back — the response's
/// `verification` reports each comparison. Linear: the four core fields only.
async fn create_issue(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(account_id): Path<Id>,
    Query(options): Query<follow_up::Options>,
    Json(req): Json<CreateIssueReq>,
) -> ApiResult<Json<CreateIssueResp>> {
    let problems = local_problems(&req);
    if !problems.is_empty() {
        return Err(
            problems_error(req.project_key.trim(), req.issue_type.trim(), &problems).into(),
        );
    }
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let create = client.create_issue_checked(&req);
    let Some(id) = options.follow_up_id.as_deref() else {
        if options.retry_attempt_id.is_some() {
            return Err(Error::Invalid("Retry requires a follow-up ID.".into()).into());
        }
        return Ok(Json(create.await?));
    };
    let scope = follow_up::scope(&account, &user, id)?;
    Ok(Json(
        follow_up::submit(
            s.issues(),
            &scope,
            req.project_key.trim(),
            options.retry_attempt_id.as_deref(),
            create,
        )
        .await?,
    ))
}

/// `PATCH /issue/{account_id}/issues/{key}`
///
/// Body: [`UpdateIssueReq`] — edit summary / description (Markdown → ADF) /
/// labels (replace, or `add_labels` / `remove_labels`) / priority / assignee /
/// parent / epic in one call. Jira only. Returns [`UpdateIssueResp`].
async fn update_issue(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Json(req): Json<UpdateIssueReq>,
) -> ApiResult<Json<UpdateIssueResp>> {
    let problems = update_problems(&req);
    if !problems.is_empty() {
        return Err(update_problems_error(key.trim(), &problems).into());
    }
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    Ok(Json(client.update_issue_checked(&key, &req).await?))
}

/// `POST /issue/{account_id}/{key}/comment`
///
/// Body: `{"body": "Comment text"}` — post a comment on the issue.
/// Returns a [`CommentRef`] containing the new comment's `id` and optional URL.
async fn add_comment(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<Json<CommentRef>> {
    let comment_body = body
        .get("body")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Invalid("body is required".into()))?
        .to_string();
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let comment_ref = client.add_comment(&key, &comment_body).await?;
    Ok(Json(comment_ref))
}

/// `GET /issue/{account_id}/{key}/editmeta`
///
/// Returns the fields the caller may edit on the issue (the generic
/// editmeta-driven field editor). Fields with dedicated UI controls
/// (status / assignee / summary / description) are filtered out upstream.
async fn list_editmeta(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
) -> ApiResult<Json<Vec<EditableField>>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    let fields = client.editmeta(&key).await?;
    Ok(Json(fields))
}

/// `PUT /issue/{account_id}/{key}/fields`
///
/// Body: `{"fields": { <jiraFieldId>: <jiraShapedValue>, … }}` — update arbitrary
/// editable fields in Jira's native shape (e.g. number, `{"id":"…"}`, `["a","b"]`).
/// Re-fetches and returns the updated [`IssueFull`] so the UI can swap state in
/// one round-trip.
async fn update_fields(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<Json<IssueFull>> {
    let fields = body
        .get("fields")
        .cloned()
        .ok_or_else(|| Error::Invalid("fields is required".into()))?;
    if !fields.is_object() {
        return Err(Error::Invalid("fields must be an object".into()).into());
    }
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    client.update_fields(&key, fields).await?;
    let full = client.get_issue_full(&key).await?;
    Ok(Json(full))
}

/// `PUT /issue/{account_id}/{key}/description`
///
/// Body: `{"body_md": "…markdown…"}` — replace the issue description. The
/// markdown is converted to Atlassian Document Format (ADF) server-side before
/// it is sent to Jira, so callers pass plain markdown (the same body_md the rest
/// of Otto stores). Re-fetches and returns the updated [`IssueFull`] so the UI
/// can swap state in one round-trip. A dedicated route (rather than the generic
/// `/fields` path) is required because `description` must be ADF-wrapped — the
/// generic `update_fields` sends values verbatim and would reject a raw string.
async fn update_description(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((account_id, key)): Path<(Id, String)>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<Json<IssueFull>> {
    // `body_md` is required but may be empty (clearing the description).
    let body_md = body
        .get("body_md")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Invalid("body_md is required".into()))?
        .to_string();
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for issue account {}", account.id)))?;
    let client = Tracker::for_account(&account, &token);
    client.update_description(&key, &body_md).await?;
    let full = client.get_issue_full(&key).await?;
    Ok(Json(full))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use otto_core::domain::{IssueProviderKind, User};

    fn account_owned_by(owner: &str) -> IssueAccount {
        IssueAccount {
            id: "acct-1".into(),
            user_id: owner.into(),
            provider: IssueProviderKind::Jira,
            label: "work".into(),
            email: "owner@example.com".into(),
            token_ref: "issueacct-1".into(),
            base_url: "https://example.atlassian.net".into(),
            token_expires_at: None,
            created_at: Utc::now(),
        }
    }

    fn user(id: &str, is_root: bool) -> AuthUser {
        AuthUser(User {
            id: id.into(),
            username: id.into(),
            display_name: id.into(),
            is_root,
            disabled: false,
            created_at: Utc::now(),
        })
    }

    #[test]
    fn owner_is_authorized() {
        let account = account_owned_by("alice");
        assert!(authorize_account(&account, &user("alice", false)).is_ok());
    }

    #[test]
    fn non_owner_is_forbidden() {
        let account = account_owned_by("alice");
        let err = authorize_account(&account, &user("mallory", false)).unwrap_err();
        assert!(
            matches!(err, Error::Forbidden(_)),
            "expected Forbidden, got {err:?}"
        );
    }

    #[test]
    fn root_can_access_any_account() {
        let account = account_owned_by("alice");
        assert!(authorize_account(&account, &user("root", true)).is_ok());
    }

    /// S5-22: `?meta=1` wraps a listing with its truncation flag; without it
    /// the bare array is unchanged.
    #[test]
    fn a_listing_carries_truncation_only_when_asked() {
        let mut params = HashMap::new();
        assert!(!wants_meta(&params));
        assert_eq!(listing(vec![1, 2], true, false), serde_json::json!([1, 2]));
        params.insert("meta".to_string(), "1".to_string());
        assert!(wants_meta(&params));
        assert_eq!(
            listing(vec![1], true, true),
            serde_json::json!({"items": [1], "truncated": true})
        );
    }

    /// S17-06: a host change without a fresh token is refused; the same
    /// host (any path / case), or a new token, is fine.
    #[test]
    fn a_host_change_needs_a_fresh_token() {
        let cur = "https://acme.atlassian.net";
        assert!(require_token_for_host_change(cur, "https://evil.example", None).is_err());
        assert!(require_token_for_host_change(cur, "https://evil.example", Some("  ")).is_err());
        assert!(require_token_for_host_change(cur, "http://acme.atlassian.net", None).is_err());
        assert!(
            require_token_for_host_change(cur, "https://acme.atlassian.net:8443", None).is_err()
        );
        assert!(require_token_for_host_change(cur, "https://evil.example", Some("new")).is_ok());
        assert!(
            require_token_for_host_change(cur, "https://ACME.atlassian.net/wiki/", None).is_ok()
        );
        assert!(require_token_for_host_change(cur, cur, None).is_ok());
    }

    #[test]
    fn attachment_response_sets_nosniff_and_sandboxes_active_types() {
        for passive in [
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/avif",
            "image/bmp",
            "image/x-icon",
            "application/pdf",
            "audio/mpeg",
            "video/mp4",
        ] {
            let resp = build_attachment_response(passive, b"ok".to_vec());
            assert_eq!(
                resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
                "nosniff",
                "{passive}"
            );
            assert!(
                resp.headers()
                    .get(header::CONTENT_SECURITY_POLICY)
                    .is_none(),
                "{passive}"
            );
            assert!(
                resp.headers().get(header::CONTENT_DISPOSITION).is_none(),
                "{passive}"
            );
        }

        for active in [
            "text/html",
            "text/html; charset=utf-8",
            "image/svg+xml",
            "application/xml",
            "text/xml",
            "text/javascript",
            "application/javascript",
            "application/octet-stream",
            "invalid\r\nheader",
        ] {
            let resp = build_attachment_response(active, b"<svg/>".to_vec());
            assert_eq!(
                resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
                "nosniff",
                "{active}"
            );
            assert_eq!(
                resp.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(),
                "sandbox; default-src 'none'",
                "{active}"
            );
            assert_eq!(
                resp.headers().get(header::CONTENT_DISPOSITION).unwrap(),
                "attachment",
                "{active}"
            );
        }
    }

    #[test]
    fn verify_attachment_belongs_to_issue_checks_membership() {
        let attachments = vec![crate::jira::JiraAttachment {
            id: "1001".into(),
            filename: "diagram.png".into(),
            mime: "image/png".into(),
            size: 42,
            created: String::new(),
            author: String::new(),
        }];
        assert!(verify_attachment_belongs_to_issue(&attachments, "ENG-1", "1001").is_ok());
        assert!(matches!(
            verify_attachment_belongs_to_issue(&attachments, "ENG-1", "9999"),
            Err(Error::NotFound(_))
        ));
    }
}
