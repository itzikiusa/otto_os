//! What the API page asks, under `/workspaces/{wid}/api-client/scripts`: which
//! languages run here, a run of one script, how far its program is, and a
//! person's approval of one.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use otto_core::api::ScriptLang;
use otto_core::auth::AuthContext;
use otto_core::domain::User;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{host, langs, rights, Phase, Program, MOST_CODE};
use crate::engine::{is_agent_caller, ApiClientCtx};
use crate::saved_parts::http::ApiError;
use crate::scripts::{ScriptOutcome, ScriptRequest, ScriptResponse};

type Ctx = Arc<dyn ApiClientCtx>;
type Auth = Extension<AuthContext>;
type ApiResult<T> = std::result::Result<T, ApiError>;
type Body<T> = std::result::Result<Json<T>, JsonRejection>;

/// What the page looks for in the answer to a run that needs a person's yes.
const NEEDS_CONFIRM: &str = "needs_confirm=script";
/// How long an agent's save waits for the compiler; its call has 30 s in all.
const AGENT_WAITS: Duration = Duration::from_secs(20);
const NOT_COMPILED: &str = "It is not compiled yet: only a text a person has approved is.";

pub fn api_router(ctx: Ctx) -> Router {
    Router::new()
        .route(
            "/workspaces/{wid}/api-client/scripts/languages",
            get(languages),
        )
        .route("/workspaces/{wid}/api-client/scripts/run", post(run))
        .route(
            "/workspaces/{wid}/api-client/scripts/compile",
            post(compile),
        )
        .route(
            "/workspaces/{wid}/api-client/scripts/approve",
            post(approve),
        )
        .with_state(ctx)
}

#[derive(Serialize)]
struct Languages {
    /// This person may run programs here.
    allowed: bool,
    reason: Option<String>,
    languages: Vec<Language>,
}

#[derive(Serialize)]
struct Language {
    lang: ScriptLang,
    available: bool,
    version: Option<String>,
    /// What is missing and where to get it.
    hint: Option<String>,
}

#[derive(Deserialize)]
struct Script {
    #[serde(default)]
    lang: Value,
    code: String,
}

#[derive(Deserialize)]
struct Run {
    #[serde(flatten)]
    script: Script,
    phase: String,
    #[serde(default)]
    vars: BTreeMap<String, String>,
    request: Option<ScriptRequest>,
    response: Option<ScriptResponse>,
    #[serde(default)]
    approve: bool,
}

impl Script {
    fn lang(&self) -> Result<ScriptLang, Error> {
        if self.code.len() > MOST_CODE {
            let most = MOST_CODE / 1024;
            return Err(Error::Invalid(format!("a script has at most {most} KiB")));
        }
        match ScriptLang::of(&self.lang).map_err(Error::Invalid)? {
            ScriptLang::Js => Err(Error::Invalid(
                "scripts in JavaScript run on the page, not here".into(),
            )),
            lang => Ok(lang),
        }
    }
}

async fn languages(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path(wid): Path<Id>,
) -> ApiResult<Json<Languages>> {
    let user = &auth.effective_user;
    ctx.require_viewer(user, &wid).await?;
    let refused = rights::may_run(ctx.as_ref(), &wid, user).await.err();
    let host = host();
    let host = &host;
    let ask = |lang: ScriptLang| async move {
        let tool = match host {
            Ok(host) => host.tool(lang).await,
            Err(error) => Err(error.clone()),
        };
        let (version, hint) = match tool {
            Ok(tool) => (Some(tool.version), None),
            Err(hint) => (None, Some(hint)),
        };
        Language {
            lang,
            available: hint.is_none(),
            version,
            hint,
        }
    };
    let all = ScriptLang::ALL
        .into_iter()
        .filter(|lang| *lang != ScriptLang::Js);
    Ok(Json(Languages {
        allowed: refused.is_none(),
        reason: refused.map(rights::reason),
        languages: futures_util::future::join_all(all.map(ask)).await,
    }))
}

/// Closing the connection ends the script.
async fn run(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path(wid): Path<Id>,
    headers: HeaderMap,
    body: Body<Run>,
) -> ApiResult<Json<ScriptOutcome>> {
    let Json(req) = body?;
    let (lang, user) = (req.script.lang()?, &auth.effective_user);
    let code = &req.script.code;
    rights::may_run(ctx.as_ref(), &wid, user).await?;
    let phase = match (req.phase.as_str(), &req.request, &req.response) {
        ("pre", Some(request), _) => Phase::Pre(request),
        ("post", _, Some(response)) => Phase::Post(response),
        _ => {
            return Err(Error::Invalid(
                "phase is `pre` with a request or `post` with a response".into(),
            )
            .into())
        }
    };
    if req.approve {
        only_a_person(&headers, &auth)?;
        rights::approve(ctx.as_ref(), &user.id, lang, code).await?;
    } else if !rights::approved(ctx.as_ref(), &user.id, lang, code).await? {
        return Err(Error::Conflict(format!(
            "{NEEDS_CONFIRM}: you have not approved this script yet"
        ))
        .into());
    }
    let host = host().map_err(Error::Invalid)?;
    Ok(Json(host.run(lang, code, phase, &req.vars).await.0))
}

#[derive(Serialize)]
pub(crate) struct ProgramState {
    state: &'static str,
    error: Option<String>,
    error_line: Option<u32>,
}

impl From<Program> for ProgramState {
    fn from(program: Program) -> Self {
        let (state, wrong) = match program {
            Program::Ready => ("ready", None),
            Program::Compiling => ("compiling", None),
            Program::Failed(failure) => ("failed", Some(failure.wrong)),
        };
        Self {
            state,
            error_line: wrong.as_ref().and_then(|wrong| wrong.line),
            error: wrong.map(|wrong| wrong.text),
        }
    }
}

/// The program of a script an agent saved for `user`, once it is known how it
/// came out; `None` for a language that has none. As everywhere, only a text
/// `user` approved is compiled.
pub(crate) async fn saved_by_agent(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    user: &User,
    lang: ScriptLang,
    code: &str,
) -> Result<Option<ProgramState>, Error> {
    if !langs::is_compiled(lang) {
        return Ok(None);
    }
    let refused = |state, error| ProgramState {
        state,
        error: Some(error),
        error_line: None,
    };
    if let Err(error) = rights::may_run(ctx, wid, user).await {
        return Ok(Some(refused("failed", rights::reason(error))));
    }
    if !rights::approved(ctx, &user.id, lang, code).await? {
        return Ok(Some(refused("needs_approval", NOT_COMPILED.into())));
    }
    let host = host().map_err(Error::Invalid)?;
    let program = host.prepare_within(lang, code, AGENT_WAITS).await;
    Ok(Some(program.into()))
}

/// How far the program of a script is. Compiles one this person approved.
async fn compile(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path(wid): Path<Id>,
    body: Body<Script>,
) -> ApiResult<Json<ProgramState>> {
    let Json(script) = body?;
    let (lang, user) = (script.lang()?, &auth.effective_user);
    rights::may_run(ctx.as_ref(), &wid, user).await?;
    let approved = rights::approved(ctx.as_ref(), &user.id, lang, &script.code).await?;
    if approved {
        let host = host().map_err(Error::Invalid)?;
        return Ok(Json(host.prepare(lang, &script.code).await.into()));
    }
    Ok(Json(ProgramState {
        state: "needs_approval",
        error: None,
        error_line: None,
    }))
}

/// A person wrote this script here, or read it: it may run for them from now on.
async fn approve(
    State(ctx): State<Ctx>,
    Extension(auth): Auth,
    Path(wid): Path<Id>,
    headers: HeaderMap,
    body: Body<Script>,
) -> ApiResult<StatusCode> {
    let Json(script) = body?;
    let lang = script.lang()?;
    only_a_person(&headers, &auth)?;
    rights::may_run(ctx.as_ref(), &wid, &auth.effective_user).await?;
    rights::approve(ctx.as_ref(), &auth.effective_user.id, lang, &script.code).await?;
    if let Ok(host) = host() {
        // Ready before the first send.
        tokio::spawn(async move { host.prepare(lang, &script.code).await });
    }
    Ok(StatusCode::NO_CONTENT)
}

fn only_a_person(headers: &HeaderMap, auth: &AuthContext) -> Result<(), Error> {
    if is_agent_caller(headers, auth) || !auth.is_human() || otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(
            "only a person can approve a script, on the API page of Otto".into(),
        ));
    }
    if auth.real_user.id != auth.effective_user.id {
        return Err(Error::Forbidden(
            "nobody can approve a script for another person: they have to do it themselves".into(),
        ));
    }
    Ok(())
}
