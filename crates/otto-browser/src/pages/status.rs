//! Status pages belong to a workspace. An agent publishes one with the
//! `browser_publish_status_page` tool; the publisher's name comes from its
//! credential, never from the request.

use std::path::Path as FsPath;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::Json;
use otto_core::auth::BearerToken;
use otto_core::domain::{Capability, Feature, SessionStatus, WorkspaceRole};
use otto_core::fs_work::file_version;
use otto_core::{Error, Id};
use otto_state::{GrantsRepo, NewStatusPage, StatusPage, StatusPagesRepo};
use serde::{Deserialize, Serialize};

use super::files::{is_page, page_facts, page_file_work, resolve_page_file};
use super::tickets::ticket_address;
use super::{require_role, Caller, Ctx, PagesErr, PagesResult};
use crate::tab_input::{clean_title, validate_tab_url};

const STATUS_PAGES_MAX: i64 = 40;

#[derive(Deserialize)]
pub(super) struct PublishStatusReq {
    /// An HTML file on this Mac, or…
    path: Option<String>,
    /// …an `http(s)` address.
    url: Option<String>,
    #[serde(default)]
    title: String,
}

/// A status page as its list shows it.
#[derive(Serialize)]
pub(super) struct StatusPageItem {
    #[serde(flatten)]
    page: StatusPage,
    /// `agent` or `person`.
    publisher: &'static str,
    /// `ready`; for a file also `missing` (moved, deleted) and `refused` (this
    /// person may not read it).
    state: &'static str,
    /// Changes when the file does; `null` for an address.
    version: Option<String>,
}

fn status_item(page: StatusPage, restricted: bool, data_dir: &FsPath) -> StatusPageItem {
    let (state, version) = if page.kind == "file" {
        match resolve_page_file(&page.target, restricted, data_dir) {
            Ok((_, metadata)) => ("ready", file_version(&metadata)),
            Err(Error::Forbidden(_)) => ("refused", None),
            Err(_) => ("missing", None),
        }
    } else {
        ("ready", None)
    };
    StatusPageItem {
        publisher: if page.session_id.is_some() {
            "agent"
        } else {
            "person"
        },
        page,
        state,
        version,
    }
}

/// `GET /workspaces/{wid}/browser/status-pages`
pub(super) async fn list_status_pages(
    Path(wid): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
) -> PagesResult<Json<Vec<StatusPageItem>>> {
    let user = &auth.effective_user;
    require_role(&ctx, user, &wid, WorkspaceRole::Viewer).await?;
    let rows = StatusPagesRepo::new(ctx.pool()).list(&wid).await?;
    let (restricted, data_dir) = (!user.is_root, ctx.data_dir().to_path_buf());
    let items = page_file_work(move || {
        Ok(rows
            .into_iter()
            .map(|p| status_item(p, restricted, &data_dir))
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(items))
}

/// `POST /workspaces/{wid}/browser/status-pages` — `{path | url, title?}`. The
/// same file or address again updates its one page; an agent cannot take over
/// a page a person or another running agent pinned. Naming a file takes the
/// `/fs/*` tier (Agents Edit) on top of the route's own.
pub(super) async fn publish_status_page(
    Path(wid): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
    Json(req): Json<PublishStatusReq>,
) -> PagesResult<Json<StatusPageItem>> {
    let user = &auth.effective_user;
    require_role(&ctx, user, &wid, WorkspaceRole::Editor).await?;
    let restricted = !user.is_root;
    let (kind, target, fallback) = match (req.path, req.url) {
        (Some(path), None) => {
            let may_read = GrantsRepo::new(ctx.pool())
                .capability_of(user, Feature::Agents)
                .await?
                >= Capability::Edit;
            if !may_read {
                return Err(PagesErr(Error::Forbidden(
                    "requires agents:edit to pin a file of this Mac".into(),
                )));
            }
            let data_dir = ctx.data_dir().to_path_buf();
            let (file, _) =
                page_file_work(move || resolve_page_file(&path, restricted, &data_dir)).await?;
            if !is_page(&file) {
                return Err(PagesErr(Error::UnsupportedMedia(
                    "a status page is an HTML file (.html, .htm, .xhtml)".into(),
                )));
            }
            let name = file.file_name().map(|n| n.to_string_lossy().into_owned());
            ("file", file.to_string_lossy().into_owned(), name)
        }
        (None, Some(url)) => {
            validate_tab_url(&url)?;
            let parsed = reqwest::Url::parse(url.trim())
                .map_err(|e| Error::Invalid(format!("invalid url: {e}")))?;
            if parsed.host_str().is_none() {
                return Err(PagesErr(Error::Invalid(
                    "a status page needs an http(s) address".into(),
                )));
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(PagesErr(Error::Invalid(
                    "leave the user name and password out of the address: everyone in the \
                     workspace sees it"
                        .into(),
                )));
            }
            let host = parsed.host_str().map(str::to_string);
            ("url", parsed.to_string(), host)
        }
        _ => {
            return Err(PagesErr(Error::Invalid(
                "give either a path or a url".into(),
            )))
        }
    };
    let mut title = clean_title(&req.title);
    if title.is_empty() {
        title = fallback.unwrap_or_else(|| "Status".into());
    }
    let session_id = auth.agent_session().cloned();
    let publisher_name = match &session_id {
        Some(sid) => ctx
            .session(sid, true)
            .await
            .map(|s| clean_title(&s.title))
            .ok()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Agent".into()),
        None if user.display_name.trim().is_empty() => user.username.clone(),
        None => user.display_name.clone(),
    };
    let repo = StatusPagesRepo::new(ctx.pool());
    let known = repo
        .list(&wid)
        .await?
        .into_iter()
        .find(|p| p.kind == kind && p.target == target);
    if known.is_none() && repo.count(&wid).await? >= STATUS_PAGES_MAX {
        return Err(PagesErr(Error::Conflict(format!(
            "this workspace already has {STATUS_PAGES_MAX} status pages; remove one first"
        ))));
    }
    // Tonight's run of the same agent is another session than last night's.
    let before = known
        .filter(|p| session_id.is_some() && p.created_by == user.id)
        .and_then(|p| p.session_id);
    let replaces = match before {
        Some(before) => ctx
            .session(&before, false)
            .await
            .map_or(true, |s| s.archived || s.status == SessionStatus::Exited)
            .then_some(before),
        None => None,
    };
    let page = repo
        .upsert(NewStatusPage {
            replaces,
            workspace_id: wid,
            title,
            kind: kind.into(),
            target,
            session_id,
            publisher_name,
            created_by: user.id.clone(),
        })
        .await?
        .ok_or_else(|| {
            Error::Conflict(
                "someone else already pinned this page. It follows the file by itself, so \
                 there is nothing to publish again"
                    .into(),
            )
        })?;
    let data_dir = ctx.data_dir().to_path_buf();
    let item = page_file_work(move || Ok(status_item(page, restricted, &data_dir))).await?;
    Ok(Json(item))
}

async fn status_page(ctx: &Ctx, id: &str) -> PagesResult<StatusPage> {
    StatusPagesRepo::new(ctx.pool())
        .get(id)
        .await?
        .ok_or_else(|| PagesErr(Error::NotFound(format!("status page {id}"))))
}

/// `DELETE /browser/status-pages/{id}` — unpins it; the file stays. An agent
/// removes only what its own session published.
pub(super) async fn remove_status_page(
    Path(id): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
) -> PagesResult<StatusCode> {
    let page = status_page(&ctx, &id).await?;
    require_role(
        &ctx,
        &auth.effective_user,
        &page.workspace_id,
        WorkspaceRole::Editor,
    )
    .await?;
    if let Some(sid) = auth.agent_session() {
        if page.session_id.as_ref() != Some(sid) {
            return Err(PagesErr(Error::Forbidden(
                "an agent can remove only the status pages it published".into(),
            )));
        }
    }
    StatusPagesRepo::new(ctx.pool()).delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub(super) struct StatusPageView {
    /// For a file, a path below the daemon's address; for an address, itself.
    url: String,
    version: Option<String>,
    /// Will the site let itself be shown in a frame? `allowed`, `refused`, or
    /// `unknown` (Otto's daemon does not call private addresses, and a site may
    /// not answer).
    embed: &'static str,
    /// Why the files beside a file's page are not served, or `null`.
    alone: Option<&'static str>,
    /// A file's page loads module scripts, which do not run in this frame.
    modules: bool,
}

/// `POST /browser/status-pages/{id}/view` — what Home's frame loads. A person
/// only: a file's ticket hands out its bytes.
pub(super) async fn view_status_page(
    Path(id): Path<Id>,
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
    axum::Extension(bearer): axum::Extension<BearerToken>,
) -> PagesResult<Json<StatusPageView>> {
    auth.require_human()?;
    ctx.may_open_files(&auth).await?;
    let user = &auth.effective_user;
    let page = status_page(&ctx, &id).await?;
    require_role(&ctx, user, &page.workspace_id, WorkspaceRole::Viewer).await?;
    if page.kind != "file" {
        return Ok(Json(StatusPageView {
            embed: embed_verdict(&page.target).await,
            url: page.target,
            version: None,
            alone: None,
            modules: false,
        }));
    }
    let (restricted, data_dir) = (!user.is_root, ctx.data_dir().to_path_buf());
    let pin = Some((page.id, page.workspace_id));
    let facts =
        page_file_work(move || page_facts(&page.target, restricted, &data_dir, false)).await?;
    Ok(Json(StatusPageView {
        version: facts.version,
        embed: "allowed",
        alone: facts.folder.as_ref().err().map(|why| why.name()),
        modules: facts.modules,
        url: ticket_address(
            &auth,
            bearer,
            (Feature::Browser, Capability::View),
            pin,
            facts.page,
            facts.folder.ok(),
        ),
    }))
}

/// Do these response headers keep the page out of a frame of another site?
fn refuses_frames(headers: &HeaderMap) -> bool {
    let ancestors: Vec<String> = headers
        .get_all(header::CONTENT_SECURITY_POLICY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split([';', ',']))
        .filter_map(|d| {
            let d = d.trim().to_ascii_lowercase();
            d.strip_prefix("frame-ancestors")
                .map(|rest| rest.trim().to_string())
        })
        .collect();
    if !ancestors.is_empty() {
        // frame-ancestors takes X-Frame-Options' place. Otto's own origin is
        // never in a site's list, so only an open one lets the frame in.
        return !ancestors.iter().all(|a| {
            a.split_whitespace()
                .any(|s| matches!(s, "*" | "http:" | "https:"))
        });
    }
    headers
        .get(header::X_FRAME_OPTIONS)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            let v = v.trim().to_ascii_lowercase();
            v.starts_with("deny") || v.starts_with("sameorigin")
        })
}

async fn embed_verdict(url: &str) -> &'static str {
    if otto_netguard::check_url(url).await.is_err() {
        return "unknown";
    }
    let Ok(client) = otto_netguard::shared_guarded_client_30s() else {
        return "unknown";
    };
    // The headers answer; the body is dropped unread.
    match client.get(url).timeout(Duration::from_secs(6)).send().await {
        Ok(resp) if refuses_frames(resp.headers()) => "refused",
        Ok(_) => "allowed",
        Err(_) => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn a_site_that_refuses_frames_is_known_by_its_headers() {
        let with = |name: header::HeaderName, value: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(name, HeaderValue::from_static(value));
            h
        };
        let csp = |v| with(header::CONTENT_SECURITY_POLICY, v);
        assert!(refuses_frames(&with(header::X_FRAME_OPTIONS, "DENY")));
        assert!(refuses_frames(&with(header::X_FRAME_OPTIONS, "SameOrigin")));
        assert!(refuses_frames(&csp(
            "default-src *; frame-ancestors 'none'"
        )));
        assert!(refuses_frames(&csp(
            "frame-ancestors 'self' https://a.example"
        )));
        assert!(!refuses_frames(&csp("frame-ancestors *")));
        assert!(!refuses_frames(&csp("default-src 'none'")));
        assert!(!refuses_frames(&HeaderMap::new()));
    }
}
