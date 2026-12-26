//! Browser history, the pages pinned to Home's Status box, and local pages
//! shown through the daemon (docs/features/browser.md, docs/features/home.md).
//!
//! | module | what |
//! |---|---|
//! | [`history`] | the pages one person opened |
//! | [`status`] | the pages pinned to a workspace's Home |
//! | [`files`] | which file a local page and the files beside it are |
//! | [`tickets`] | the address a frame loads a local page by |
//! | [`serve`] | `GET /browser/file/{ticket}/{*path}`: who asks, and the bytes |
//!
//! **Local pages**: a person's request mints a ticket
//! (`/browser/file-ticket`, `/browser/status-pages/{id}/view`), and
//! `GET /browser/file/{ticket}/{*path}` streams the page and the files beside
//! it. The ticket stands for the login that asked, not for a permission: every
//! request asks again whether that login is still good, whether the person may
//! read this file and, for a pinned page, whether it is still pinned. The page
//! runs its scripts in an opaque origin (`sandbox allow-scripts`), so it can
//! never act as Otto.
//!
//! The host's side is [`PagesCtx`] (`otto-server`'s `modules/ctx_impls.rs`).

mod files;
mod history;
mod serve;
mod status;
mod tickets;

use std::path::Path;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{AuthContext, BoxFuture, RoleChecker, TokenAuthenticator};
use otto_core::domain::{Session, User, WorkspaceRole};
use otto_core::{Error, Id, Result};
use otto_state::DbPool;

pub use serve::file_router;
pub use tickets::ticket_login;

/// What the host (otto-server) hands these routes.
pub trait PagesCtx: Send + Sync + 'static {
    fn pool(&self) -> DbPool;
    fn data_dir(&self) -> &Path;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    /// Is the login behind a ticket still good, and whose is it?
    fn authenticator(&self) -> &Arc<dyn TokenAuthenticator>;
    /// The host's rule for the root-mounted file route: no share link, no MCP
    /// token, no agent session.
    fn may_open_files<'a>(&'a self, auth: &'a AuthContext) -> BoxFuture<'a, Result<()>>;
    /// A terminal session or a thread. `closed_ok`: also a closed thread.
    fn session<'a>(&'a self, id: &'a Id, closed_ok: bool) -> BoxFuture<'a, Result<Session>>;
}

type Ctx = Arc<dyn PagesCtx>;

/// The `/api/v1` routes.
pub fn api_router(ctx: Arc<dyn PagesCtx>) -> Router {
    Router::new()
        .route(
            "/workspaces/{wid}/browser/history",
            get(history::list_history)
                .post(history::record_visit)
                .delete(history::clear_history),
        )
        .route("/browser/history/{id}", delete(history::delete_visit))
        .route(
            "/workspaces/{wid}/browser/status-pages",
            get(status::list_status_pages).post(status::publish_status_page),
        )
        .route(
            "/browser/status-pages/{id}",
            delete(status::remove_status_page),
        )
        .route(
            "/browser/status-pages/{id}/view",
            post(status::view_status_page),
        )
        .route("/browser/file-ticket", post(tickets::file_ticket))
        .with_state(ctx)
}

async fn require_role(ctx: &Ctx, user: &User, workspace: &Id, min: WorkspaceRole) -> Result<()> {
    ctx.roles().check(user, workspace, min).await
}

/// `otto_core::Error` as the daemon answers it everywhere.
#[derive(Debug)]
struct PagesErr(Error);

type PagesResult<T> = std::result::Result<T, PagesErr>;

impl From<Error> for PagesErr {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for PagesErr {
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
        let body = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

/// Who asks, as the host's auth middleware found out. 401 without it.
struct Caller(AuthContext);

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = PagesErr;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<AuthContext>()
            .cloned()
            .map(Caller)
            .ok_or(PagesErr(Error::Unauthorized))
    }
}
