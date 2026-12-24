//! The routes, under `/workspaces/{wid}/api-client/saved-parts`: feature and
//! roles as for saved requests (View to read, Edit to change; Viewer or Editor
//! in the workspace a part lives in). Lists span every workspace in reach.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use otto_core::api::{
    ApiSavedKind, ApiSavedPart, ApiSavedPartUses, Problem, ScriptLang, UpsertApiSavedPartReq,
    UseApiSavedPartReq, UseApiSavedPartResp,
};
use otto_core::auth::AuthContext;
use otto_core::{Error, Id};
use serde::Deserialize;
use serde_json::Value;

use super::{Caller, Ctx};
use crate::engine::is_agent_caller;
use crate::script_run::http::saved_by_agent;

type Auth = Extension<AuthContext>;
type ApiResult<T> = std::result::Result<T, ApiError>;

pub fn api_router(ctx: Ctx) -> Router {
    Router::new()
        .route(
            "/workspaces/{wid}/api-client/saved-parts",
            get(list).post(create),
        )
        .route(
            "/workspaces/{wid}/api-client/saved-parts/{id}",
            get(get_one).patch(update).delete(remove),
        )
        .route(
            "/workspaces/{wid}/api-client/saved-parts/{id}/uses",
            get(uses),
        )
        .route(
            "/workspaces/{wid}/api-client/saved-parts/{id}/use",
            post(use_part),
        )
        .with_state(ctx)
}

pub struct ApiError(Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        // Never the text of the body: it can hold a key.
        ApiError(Error::Invalid(match e {
            JsonRejection::JsonDataError(_) => "the body has a member of the wrong type".into(),
            JsonRejection::JsonSyntaxError(_) => "the body is not JSON".into(),
            other => other.body_text(),
        }))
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
            tracing::error!("saved parts: {}", self.0);
        }
        let body = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

fn caller<'a>(headers: &HeaderMap, auth: &'a AuthContext) -> Caller<'a> {
    Caller {
        user: &auth.effective_user,
        agent: is_agent_caller(headers, auth),
    }
}

#[derive(Deserialize)]
struct Shape {
    /// `agent`: one line per part ([`super::brief`]), one part with what it
    /// holds ([`super::for_agent`]).
    shape: Option<String>,
    /// The list: only this kind.
    kind: Option<ApiSavedKind>,
    /// Instead of the list: how to write one ([`super::how`]).
    how: Option<String>,
}

impl Shape {
    /// `part` as it was asked for.
    fn of(&self, part: ApiSavedPart, full: bool) -> ApiResult<Json<Value>> {
        Ok(Json(match self.shape.as_deref() {
            Some("agent") => super::for_agent(&part, full),
            _ => serde_json::to_value(part)
                .map_err(|e| Error::Internal(format!("saved part: {e}")))?,
        }))
    }

    /// `part` right after it was saved. An agent also reads how the program
    /// of its script came out (`program`), to correct it; the page doesn't
    /// wait for that.
    async fn saved(
        &self,
        ctx: &Ctx,
        caller: Caller<'_>,
        wid: &Id,
        part: ApiSavedPart,
    ) -> ApiResult<Json<Value>> {
        let mut program = None;
        if self.shape.as_deref() == Some("agent") && part.kind == ApiSavedKind::Script {
            let lang = ScriptLang::of(&part.data["lang"]).map_err(Error::Invalid)?;
            let code = part.data["code"].as_str().unwrap_or("");
            program = saved_by_agent(ctx.as_ref(), wid, caller.user, lang, code).await?;
        }
        let mut out = self.of(part, false)?;
        if let Some(program) = program {
            let program = serde_json::to_value(program)
                .map_err(|e| Error::Internal(format!("saved part: {e}")))?;
            // The note is what to ask the person for: nothing, once approved.
            let waits = program["state"] == "needs_approval";
            if let Some(out) = out.0.as_object_mut().filter(|_| !waits) {
                out.remove("note");
            }
            out.0["program"] = program;
        }
        Ok(out)
    }
}

async fn list(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path(wid): Path<Id>,
    Query(shape): Query<Shape>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let mut parts = super::list(&ctx, caller(&headers, &auth), &wid).await?;
    if let Some(topic) = &shape.how {
        return Ok(Json(super::how::how(topic)?));
    }
    parts.retain(|part| shape.kind.is_none_or(|kind| part.kind == kind));
    let out = match shape.shape.as_deref() {
        Some("agent") => Ok(parts.iter().map(super::brief).collect()),
        _ => serde_json::to_value(parts),
    };
    Ok(Json(out.map_err(|e| {
        Error::Internal(format!("saved parts: {e}"))
    })?))
}

async fn get_one(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path((wid, id)): Path<(Id, String)>,
    Query(shape): Query<Shape>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let caller = caller(&headers, &auth);
    shape.of(super::get(&ctx, caller, &wid, &id).await?, true)
}

async fn create(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path(wid): Path<Id>,
    Query(shape): Query<Shape>,
    headers: HeaderMap,
    body: Result<Json<UpsertApiSavedPartReq>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(req) = body?;
    let caller = caller(&headers, &auth);
    let part = super::create(&ctx, caller, &wid, req).await?;
    let saved = shape.saved(&ctx, caller, &wid, part).await?;
    Ok((StatusCode::CREATED, saved))
}

async fn update(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path((wid, id)): Path<(Id, Id)>,
    Query(shape): Query<Shape>,
    headers: HeaderMap,
    body: Result<Json<UpsertApiSavedPartReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body?;
    let caller = caller(&headers, &auth);
    let part = super::update(&ctx, caller, &wid, &id, req).await?;
    shape.saved(&ctx, caller, &wid, part).await
}

#[derive(Deserialize)]
struct Remove {
    #[serde(default)]
    copy: bool,
}

async fn remove(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path((wid, id)): Path<(Id, Id)>,
    Query(how): Query<Remove>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    // To its end even when the client goes away half-way: the Keychain and
    // the rows change together.
    let agent = caller(&headers, &auth).agent;
    tokio::spawn(async move {
        let caller = Caller {
            user: &auth.effective_user,
            agent,
        };
        super::delete(&ctx, caller, &wid, &id, how.copy).await
    })
    .await
    .map_err(|e| Error::Internal(format!("delete saved part: {e}")))??;
    Ok(StatusCode::NO_CONTENT)
}

async fn uses(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path((wid, id)): Path<(Id, Id)>,
    headers: HeaderMap,
) -> ApiResult<Json<ApiSavedPartUses>> {
    let caller = caller(&headers, &auth);
    Ok(Json(super::uses(&ctx, caller, &wid, &id).await?))
}

async fn use_part(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path((wid, id)): Path<(Id, String)>,
    headers: HeaderMap,
    body: Result<Json<UseApiSavedPartReq>, JsonRejection>,
) -> ApiResult<Json<UseApiSavedPartResp>> {
    let Json(req) = body?;
    let caller = caller(&headers, &auth);
    Ok(Json(super::use_part(&ctx, caller, &wid, &id, req).await?))
}
