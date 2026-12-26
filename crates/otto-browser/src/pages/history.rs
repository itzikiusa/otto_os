//! History is one person's own: every route takes the caller's rows only, and
//! an agent's credential is refused (what a person opened is not a tool). The
//! address is cleaned before it is stored ([`history_url`]).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_state::{BrowserHistoryEntry, BrowserHistoryRepo};
use serde::Deserialize;

use super::{require_role, Caller, Ctx, PagesErr, PagesResult};
use crate::tab_input::clean_title;

const HISTORY_PAGE_MAX: i64 = 200;
const HISTORY_URL_MAX_CHARS: usize = 2_048;

/// Query names whose value signs a person in (or once did).
const SECRET_PARAMS: &[&str] = &[
    "code",
    "state",
    "sig",
    "signature",
    "key",
    "auth",
    "assertion",
    "ticket",
    "otp",
    "nonce",
    "jwt",
    "session",
    "sid",
    "pwd",
    "samlrequest",
    "samlresponse",
    "relaystate",
];
const SECRET_PARAM_PARTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "credential",
    "api_key",
    "apikey",
    "x-amz-",
];

fn carries_secret(params: &str) -> bool {
    reqwest::Url::parse(&format!("http://q/?{params}")).map_or(true, |u| {
        u.query_pairs().any(|(name, _)| {
            let name = name.to_lowercase();
            SECRET_PARAMS.contains(&name.as_str())
                || SECRET_PARAM_PARTS.iter().any(|p| name.contains(p))
        })
    })
}

/// The address as History keeps it: `http(s)` only, no `user:password@`, no
/// query that carries a sign-in code or a token, and a fragment only when it is
/// a page's own route (`#/board/7`). `None`: not an address to remember.
fn history_url(raw: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    if url.query().is_some_and(carries_secret) {
        url.set_query(None);
    }
    let keep_fragment = url.fragment().is_some_and(|f| {
        (f.starts_with('/') || f.starts_with("!/"))
            && !carries_secret(f.split_once('?').map_or("", |(_, q)| q))
    });
    if !keep_fragment {
        url.set_fragment(None);
    }
    let out = url.to_string();
    (out.chars().count() <= HISTORY_URL_MAX_CHARS).then_some(out)
}

#[derive(Deserialize)]
pub(super) struct HistoryQuery {
    #[serde(default)]
    q: String,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Deserialize)]
pub(super) struct VisitReq {
    url: String,
    #[serde(default)]
    title: String,
    /// The title of a visit already recorded: not a second visit.
    #[serde(default)]
    retitle: bool,
}

#[derive(Deserialize)]
pub(super) struct ClearQuery {
    since: Option<DateTime<Utc>>,
}

/// `GET /workspaces/{wid}/browser/history?q=&limit=&offset=`
pub(super) async fn list_history(
    Path(wid): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
    Query(q): Query<HistoryQuery>,
) -> PagesResult<Json<Vec<BrowserHistoryEntry>>> {
    auth.require_human()?;
    let user = &auth.effective_user;
    require_role(&ctx, user, &wid, WorkspaceRole::Viewer).await?;
    let rows = BrowserHistoryRepo::new(ctx.pool())
        .list(
            &wid,
            &user.id,
            &q.q,
            q.limit.unwrap_or(50).clamp(1, HISTORY_PAGE_MAX),
            q.offset.unwrap_or(0).max(0),
        )
        .await?;
    Ok(Json(rows))
}

/// `POST /workspaces/{wid}/browser/history` — `{url, title?, retitle?}`. An
/// address that is not kept (not `http(s)`, too long) answers 204 as well.
pub(super) async fn record_visit(
    Path(wid): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
    Json(req): Json<VisitReq>,
) -> PagesResult<StatusCode> {
    auth.require_human()?;
    let user = &auth.effective_user;
    require_role(&ctx, user, &wid, WorkspaceRole::Viewer).await?;
    if let Some(url) = history_url(&req.url) {
        BrowserHistoryRepo::new(ctx.pool())
            .record(
                &wid,
                &user.id,
                &url,
                &clean_title(&req.title),
                !req.retitle,
                Utc::now(),
            )
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /workspaces/{wid}/browser/history?since=` — everything, or what was
/// visited at or after `since`.
pub(super) async fn clear_history(
    Path(wid): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
    Query(q): Query<ClearQuery>,
) -> PagesResult<StatusCode> {
    auth.require_human()?;
    let user = &auth.effective_user;
    require_role(&ctx, user, &wid, WorkspaceRole::Viewer).await?;
    BrowserHistoryRepo::new(ctx.pool())
        .clear(&wid, &user.id, q.since)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /browser/history/{id}` — one address, of the caller's own only.
pub(super) async fn delete_visit(
    Path(id): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
) -> PagesResult<StatusCode> {
    auth.require_human()?;
    let gone = BrowserHistoryRepo::new(ctx.pool())
        .delete(&auth.effective_user.id, &id)
        .await?;
    if gone {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(PagesErr(Error::NotFound(format!("history entry {id}"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_no_sign_in_material() {
        let kept = |raw: &str| history_url(raw);
        assert_eq!(
            kept("https://me:pw@a.example/x#top").as_deref(),
            Some("https://a.example/x")
        );
        for secret in [
            "https://a.example/cb?code=abc&state=1",
            "https://a.example/cb?access_token=abc",
            "https://a.example/cb?SAMLResponse=abc",
            "https://a.example/cb?x=1&X-Amz-Signature=abc",
            "https://a.example/cb#access_token=abc",
            "https://a.example/cb#/route?id_token=abc",
        ] {
            assert_eq!(
                kept(secret).as_deref(),
                Some("https://a.example/cb"),
                "{secret}"
            );
        }
        // What a person looks for again stays: a search, a page's own route.
        assert_eq!(
            kept("https://a.example/s?q=otto#/board/7").as_deref(),
            Some("https://a.example/s?q=otto#/board/7")
        );
        for no in [
            "file:///Users/me/a.html",
            "about:blank",
            "data:text/html,x",
            "nonsense",
        ] {
            assert_eq!(kept(no), None, "{no}");
        }
        assert_eq!(
            kept(&format!("https://a.example/{}", "x".repeat(3000))),
            None
        );
    }
}
