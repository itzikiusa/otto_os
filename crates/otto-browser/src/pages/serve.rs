//! The bytes: `GET /browser/file/{ticket}/{*path}`.

use std::io::SeekFrom;
use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::stream::{self, StreamExt};
use otto_core::domain::{Capability, Feature, User, WorkspaceRole};
use otto_core::fs_work::{file_version, filesystem_error};
use otto_core::Error;
use otto_state::{GrantsRepo, StatusPagesRepo};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::files::{page_file_work, page_mime, resolve_request};
use super::tickets::{use_file_ticket, FileTicket};
use super::{require_role, Ctx, PagesErr, PagesResult};

/// Root-mounted (outside `/api/v1`): an `<iframe>` and the files of its page
/// cannot send a bearer token, so the ticket in the address stands for one.
pub fn file_router(ctx: Ctx) -> Router {
    Router::new()
        .route("/browser/file/{ticket}/{*path}", get(serve_file))
        .with_state(ctx)
}

/// Scripts run, in an origin that is nobody's: the page cannot read Otto's
/// storage, call its API as the person, open windows or leave its frame.
const PAGE_CSP: &str = "sandbox allow-scripts";

/// Appended only to full iframe HTML document responses (`Sec-Fetch-Dest: iframe`) so
/// `PageFrame` preserves scroll position, inner scrollable containers, and `#hash` across
/// live file refreshes without relaxing the opaque-origin sandbox.
const IFRAME_SCROLL_SCRIPT: &[u8] = br#"<script>(function(){if(window.parent===window)return;var s=function(){var e=document.scrollingElement||document.documentElement;var b=[];var q=document.querySelectorAll('*');for(var i=0;i<q.length&&b.length<32;i++){var n=q[i];if((n.scrollTop>0||n.scrollLeft>0)&&(n.scrollHeight>n.clientHeight||n.scrollWidth>n.clientWidth))b.push([i,n.scrollLeft,n.scrollTop]);}parent.postMessage({__ottoPageScroll:1,x:window.scrollX||e.scrollLeft||0,y:window.scrollY||e.scrollTop||0,h:location.hash||'',b:b},'*');};var r=0;var p=function(){if(r)return;r=requestAnimationFrame(function(){r=0;s();});};addEventListener('scroll',p,{capture:true,passive:true});addEventListener('hashchange',p,{passive:true});addEventListener('message',function(ev){if(ev.source!==window.parent||!ev.data||ev.data.__ottoPageRestore!==1)return;var d=ev.data;var apply=function(){if(d.h&&location.hash!==d.h)try{history.replaceState(null,'',d.h);}catch(_){}window.scrollTo(d.x||0,d.y||0);if(Array.isArray(d.b)){var q=document.querySelectorAll('*');for(var j=0;j<d.b.length;j++){var t=d.b[j],el=q[t[0]];if(el){el.scrollLeft=t[1]||0;el.scrollTop=t[2]||0;}}}};apply();requestAnimationFrame(function(){apply();parent.postMessage({__ottoPageReady:1},'*');});});})();</script>"#;

/// One `Range: bytes=…` against `total`: `None` = send everything (no range, a
/// form we do not serve, several ranges), `Some(Err)` = 416.
fn byte_range(value: &str, total: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty() {
        let last: u64 = end.parse().ok()?;
        return Some(if last == 0 || total == 0 {
            Err(())
        } else {
            Ok((total.saturating_sub(last), total - 1))
        });
    }
    let start: u64 = start.parse().ok()?;
    let end: u64 = if end.is_empty() {
        u64::MAX
    } else {
        end.parse().ok()?
    };
    Some(if start >= total || end < start {
        Err(())
    } else {
        Ok((start, end.min(total - 1)))
    })
}

/// `GET /browser/file/{ticket}/{*path}` — streamed from disk, any size.
async fn serve_file(
    State(ctx): State<Ctx>,
    Path((ticket, rel)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let mut resp = match file_response(&ctx, &ticket, &rel, &headers).await {
        Ok(resp) => resp,
        Err(e) => e.into_response(),
    };
    let h = resp.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, PAGE_CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        // The address holds the ticket: no other site is told it.
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "private, no-cache"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    resp
}

/// The person behind a ticket as they are now, and whether they may read files
/// at all (Agents Edit) or only see this pinned page. Everything that let them
/// ask is asked again; any no is the same 401.
async fn ticket_person(ctx: &Ctx, ticket: &FileTicket) -> otto_core::Result<(User, bool)> {
    let ended = || Error::Unauthorized;
    let auth = ctx
        .authenticator()
        .authenticate(&ticket.bearer)
        .await
        .map_err(|_| ended())?;
    if auth.effective_user.id != ticket.user_id || auth.device_id != ticket.device_id {
        return Err(ended());
    }
    ctx.may_open_files(&auth).await.map_err(|_| ended())?;
    let user = auth.effective_user;
    let grants = GrantsRepo::new(ctx.pool());
    let (feature, needed) = ticket.needs;
    let holds = |have: otto_core::Result<Capability>, need| have.is_ok_and(|have| have >= need);
    if user.disabled || !holds(grants.capability_of(&user, feature).await, needed) {
        return Err(ended());
    }
    if let Some((id, workspace)) = &ticket.pin {
        let pinned = StatusPagesRepo::new(ctx.pool())
            .get(id)
            .await?
            .is_some_and(|p| p.workspace_id == *workspace && p.kind == "file");
        if !pinned {
            return Err(ended());
        }
        require_role(ctx, &user, workspace, WorkspaceRole::Viewer)
            .await
            .map_err(|_| ended())?;
    }
    let reader = holds(
        grants.capability_of(&user, Feature::Agents).await,
        Capability::Edit,
    );
    Ok((user, reader))
}

async fn file_response(
    ctx: &Ctx,
    ticket: &str,
    rel: &str,
    headers: &HeaderMap,
) -> PagesResult<Response> {
    let ticket = use_file_ticket(ticket, Instant::now()).ok_or(Error::Unauthorized)?;
    let (user, reader) = ticket_person(ctx, &ticket).await?;
    let ticket_page = ticket.page.clone();
    let (rel, data_dir, restricted) =
        (rel.to_string(), ctx.data_dir().to_path_buf(), !user.is_root);
    let path =
        page_file_work(move || resolve_request(&ticket, &rel, reader, restricted, &data_dir))
            .await?;
    let mime = page_mime(&path).unwrap_or("application/octet-stream");
    let mut file = tokio::fs::File::open(&path)
        .await
        .map_err(|e| filesystem_error("read file", &path, e))?;
    let metadata = file
        .metadata()
        .await
        .map_err(|e| filesystem_error("inspect file", &path, e))?;
    if !metadata.is_file() {
        return Err(PagesErr(Error::NotFound(
            "no such file beside this page".into(),
        )));
    }
    let total = metadata.len();
    let is_html_page = path == ticket_page && mime.starts_with("text/html");
    let is_iframe_html = is_html_page
        && headers
            .get("sec-fetch-dest")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("iframe"));
    let asked = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    // The version alone (time and size) is the same for two files unpacked
    // together. Nothing that keeps answers by ETag, as `compression` does for
    // whole bodies, may take one for the other.
    let name = hex::encode(&Sha256::digest(path.as_os_str().as_encoded_bytes())[..8]);
    let raw_etag = format!("\"{}-{name}\"", file_version(&metadata).unwrap_or_default());
    let range_hdr = asked(header::RANGE);
    let append_scroll = is_iframe_html && range_hdr.is_none();
    let etag = if append_scroll {
        format!(
            "\"{}-{name}-s\"",
            file_version(&metadata).unwrap_or_default()
        )
    } else {
        raw_etag
    };
    let mut base = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::ACCEPT_RANGES, "bytes");
    if is_html_page {
        base = base.header(header::VARY, "Sec-Fetch-Dest");
    }
    let built = |r: axum::http::Result<Response>| {
        r.map_err(|e| PagesErr(Error::Internal(format!("file response: {e}"))))
    };
    if asked(header::IF_NONE_MATCH).is_some_and(|v| {
        v.split(',')
            .any(|t| t.trim().trim_start_matches("W/") == etag)
    }) {
        return built(base.status(StatusCode::NOT_MODIFIED).body(Body::empty()));
    }
    // A range of another version of the file would splice two files together.
    let same_file = asked(header::IF_RANGE).is_none_or(|v| v.trim() == etag);
    let range = range_hdr
        .filter(|_| same_file)
        .and_then(|v| byte_range(v, total));
    let (status, start, len) = match range {
        None => (StatusCode::OK, 0, total),
        Some(Ok((start, end))) => (StatusCode::PARTIAL_CONTENT, start, end - start + 1),
        Some(Err(())) => {
            return built(
                base.status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                    .body(Body::empty()),
            )
        }
    };
    let content_len = if append_scroll && status == StatusCode::OK {
        len.saturating_add(IFRAME_SCROLL_SCRIPT.len() as u64)
    } else {
        len
    };
    let mut resp = base
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, content_len);
    if status == StatusCode::PARTIAL_CONTENT {
        resp = resp.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{total}", start + len - 1),
        );
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| filesystem_error("read file", &path, e))?;
    }
    let stream = tokio_util::io::ReaderStream::with_capacity(file.take(len), 64 * 1024);
    if append_scroll && status == StatusCode::OK {
        let with_scroll = stream.chain(stream::once(async {
            Ok::<Bytes, std::io::Error>(Bytes::from_static(IFRAME_SCROLL_SCRIPT))
        }));
        built(resp.body(Body::from_stream(with_scroll)))
    } else {
        built(resp.body(Body::from_stream(stream)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_clamped_and_odd_ones_send_the_whole_file() {
        assert_eq!(byte_range("bytes=0-", 10), Some(Ok((0, 9))));
        assert_eq!(byte_range("bytes=-3", 10), Some(Ok((7, 9))));
        assert_eq!(byte_range("bytes=4-400", 10), Some(Ok((4, 9))));
        assert_eq!(byte_range("bytes=10-", 10), Some(Err(())));
        assert_eq!(byte_range("bytes=5-4", 10), Some(Err(())));
        assert_eq!(byte_range("bytes=0-", 0), Some(Err(())));
        assert_eq!(byte_range("bytes=-0", 10), Some(Err(())));
        assert_eq!(byte_range("bytes=0-1,4-5", 10), None);
        assert_eq!(byte_range("lines=0-1", 10), None);
    }
}
