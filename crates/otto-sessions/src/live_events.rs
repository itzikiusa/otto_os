//! Invalidation events derived from successful HTTP writes (zero-alloc path
//! segment matching).

use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use otto_core::event::Event;
use tokio::sync::broadcast;

fn segs<'a, const N: usize>(method: &Method, path: &'a str) -> Option<[Option<&'a str>; N]> {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return None;
    }
    let mut it = path
        .strip_prefix("/api/v1/")?
        .trim_end_matches('/')
        .split('/');
    Some(std::array::from_fn(|_| it.next()))
}

pub fn access_change_for(method: &Method, path: &str) -> Option<(Option<String>, Option<String>)> {
    match segs::<4>(method, path)? {
        [Some("access"), Some("groups" | "roles"), _, _] => Some((None, None)),
        [Some("access"), Some(kind), Some(id), None] => {
            Some((Some(kind.to_string()), Some(id.to_string())))
        }
        [Some("users"), Some(_), None | Some("grants" | "plugin-grants"), None] => {
            Some((None, None))
        }
        [Some("workspaces"), Some(_), Some("members"), _] => Some((None, None)),
        _ => None,
    }
}

pub fn connections_change_for(method: &Method, path: &str) -> bool {
    let Some(s) = segs::<6>(method, path) else {
        return false;
    };
    matches!(
        s,
        [
            Some("workspaces"),
            Some(_),
            Some("connections"),
            None,
            None,
            None
        ] | [
            Some("workspaces"),
            Some(_),
            Some("connections"),
            Some("import"),
            Some("create"),
            None
        ] | [Some("workspaces"), Some(_), Some("connection-sections"), ..]
            | [Some("connection-sections"), ..]
            | [
                Some("connections"),
                Some(_),
                None | Some("duplicate" | "pin" | "open" | "opened"),
                None,
                None,
                None
            ]
    )
}

pub async fn notify_access_changes(
    State(tx): State<broadcast::Sender<Event>>,
    req: Request,
    next: Next,
) -> Response {
    let hit = access_change_for(req.method(), req.uri().path());
    let conns = connections_change_for(req.method(), req.uri().path());
    let resp = next.run(req).await;
    if resp.status().is_success() {
        if let Some((kind, resource_id)) = hit {
            let _ = tx.send(Event::ResourceAccessChanged { kind, resource_id });
        }
        if conns {
            let _ = tx.send(Event::ConnectionsChanged {});
        }
    }
    resp
}
