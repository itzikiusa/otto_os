//! `/signins*` (docs/contracts/api.md, "Sign-ins"). For people only: an agent
//! session, an MCP token or a share link gets 403 before anything is read.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::AuthContext;
use otto_core::domain::User;
use otto_core::signin::SigninConsumer;
use otto_core::Error;

use crate::repo::Binding;
use crate::service::PASSWORD_MARKED;
use crate::types::{
    BindingView, CreateSignin, PutBinding, SigninCode, SigninView, StartSignin, UpdateSignin,
};
use crate::SigninCtx;

pub struct Fail(Error);

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for Fail {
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
            Error::Internal(e) => {
                tracing::error!(error = %e, "sign-in route");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        // The one conflict a person can answer with "try it again".
        let code = match &self.0 {
            Error::Conflict(m) if m == PASSWORD_MARKED => "password_refused",
            e => e.code(),
        };
        let body = Problem {
            code: code.to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

type Out<T> = Result<Json<T>, Fail>;

pub fn router<S>() -> Router<S>
where
    S: SigninCtx + Clone,
{
    Router::new()
        .route("/signins", get(list::<S>).post(create::<S>))
        .route(
            "/signins/{id}",
            get(one::<S>).patch(update::<S>).delete(remove::<S>),
        )
        .route("/signins/{id}/start", post(start::<S>))
        .route("/signins/{id}/cancel", post(cancel::<S>))
        .route("/signins/{id}/code", post(code::<S>))
        .route("/signins/{id}/sign-out", post(sign_out::<S>))
        .route(
            "/signins/bindings/{kind}/{consumer_id}",
            get(binding::<S>).put(bind::<S>).delete(unbind::<S>),
        )
}

/// The person behind the request, or 403.
fn person<S: SigninCtx>(ctx: &S, auth: &AuthContext) -> Result<User, Fail> {
    // Nobody signs in as someone else, an impersonating admin included.
    if ctx.is_human(auth) && auth.real_user.id == auth.effective_user.id {
        Ok(auth.effective_user.clone())
    } else {
        Err(Fail(Error::Forbidden(
            "sign-ins are for people, not for agents or shared links".into(),
        )))
    }
}

fn kind(raw: &str) -> Result<SigninConsumer, Fail> {
    SigninConsumer::parse(raw).ok_or_else(|| Fail(Error::NotFound("kind of connection".into())))
}

async fn list<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
) -> Out<Vec<SigninView>> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().list(&user.id).await?))
}

async fn create<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateSignin>,
) -> Out<SigninView> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().create(&user.id, req).await?))
}

async fn one<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Out<SigninView> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().get(&user.id, &id).await?))
}

async fn update<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(req): Json<UpdateSignin>,
) -> Out<SigninView> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().update(&user.id, &id, req).await?))
}

async fn remove<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Result<StatusCode, Fail> {
    let user = person(&ctx, &auth)?;
    ctx.signins().delete(&user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(req): Json<StartSignin>,
) -> Out<SigninView> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().start(&user.id, &id, req).await?))
}

async fn cancel<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Out<SigninView> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().cancel(&user.id, &id).await?))
}

async fn code<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(req): Json<SigninCode>,
) -> Out<SigninView> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().code(&user.id, &id, req.code).await?))
}

async fn sign_out<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Out<SigninView> {
    let user = person(&ctx, &auth)?;
    Ok(Json(ctx.signins().sign_out(&user.id, &id).await?))
}

async fn binding<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path((k, consumer_id)): Path<(String, String)>,
) -> Out<Option<BindingView>> {
    let user = person(&ctx, &auth)?;
    let k = kind(&k)?;
    ctx.consumer(&user, k, &consumer_id, false).await?;
    Ok(Json(
        ctx.signins()
            .binding_view(&user.id, k, &consumer_id)
            .await?,
    ))
}

async fn bind<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path((k, consumer_id)): Path<(String, String)>,
    Json(req): Json<PutBinding>,
) -> Out<BindingView> {
    let user = person(&ctx, &auth)?;
    let k = kind(&k)?;
    let url = ctx.consumer(&user, k, &consumer_id, true).await?;
    let b = Binding {
        kind: k,
        consumer_id,
        signin_id: req.signin_id,
        options: req.options,
    };
    Ok(Json(ctx.signins().bind(&user.id, b, url.as_deref()).await?))
}

async fn unbind<S: SigninCtx>(
    State(ctx): State<S>,
    Extension(auth): Extension<AuthContext>,
    Path((k, consumer_id)): Path<(String, String)>,
) -> Result<StatusCode, Fail> {
    let user = person(&ctx, &auth)?;
    let k = kind(&k)?;
    ctx.consumer(&user, k, &consumer_id, true).await?;
    ctx.signins().unbind(&user.id, k, &consumer_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
