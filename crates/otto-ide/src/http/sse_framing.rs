//! Server-Sent Events (`text/event-stream`) framing helpers for IDE debug,
//! process-run, and live collaboration streams.

use std::convert::Infallible;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderName, HeaderValue};
use axum::response::Response;
use bytes::Bytes;
use futures_util::stream;
use serde::Serialize;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::collab::SharedCollabFrame;
use crate::types::{
    IdeCollabEvent, IdeCollabRoom, IdeDebugSessionSnapshot, IdeDebugState, IdeRunState,
    IdeRunStatus, IdeRunsResp,
};

const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

fn sse_headers_response(body: Body) -> Response {
    let mut resp = Response::new(body);
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

fn format_sse_data<T: Serialize>(value: &T) -> Bytes {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(b"data: ");
    if serde_json::to_writer(&mut buf, value).is_err() {
        buf.truncate(6);
        buf.extend_from_slice(b"{}");
    }
    buf.extend_from_slice(b"\n\n");
    Bytes::from(buf)
}

fn build_json_sse_response<T, F>(
    initial: T,
    rx: broadcast::Receiver<T>,
    latest_snapshot: F,
    stop_after: fn(&T) -> bool,
) -> Response
where
    T: Serialize + Clone + Send + 'static,
    F: Fn() -> Option<T> + Send + 'static,
{
    build_json_sse_response_many(
        initial,
        rx,
        move || latest_snapshot().into_iter().collect(),
        stop_after,
        |_| None,
    )
}

fn build_json_sse_response_many<T, F>(
    initial: T,
    rx: broadcast::Receiver<T>,
    latest_snapshots: F,
    stop_after: fn(&T) -> bool,
    output_seq: fn(&T) -> Option<u64>,
) -> Response
where
    T: Serialize + Clone + Send + 'static,
    F: Fn() -> Vec<T> + Send + 'static,
{
    struct StreamState<T, F> {
        initial: Option<T>,
        rx: broadcast::Receiver<T>,
        latest_snapshots: F,
        stop_after: fn(&T) -> bool,
        done: bool,
        output_seq: fn(&T) -> Option<u64>,
        snapshot_seq: u64,
    }

    let stream = stream::unfold(
        StreamState {
            initial: Some(initial),
            rx,
            latest_snapshots,
            stop_after,
            done: false,
            output_seq,
            snapshot_seq: 0,
        },
        |mut st| async move {
            if st.done {
                return None;
            }
            if let Some(first) = st.initial.take() {
                if (st.stop_after)(&first) {
                    st.done = true;
                }
                return Some((Ok::<Bytes, Infallible>(format_sse_data(&first)), st));
            }
            loop {
                return match tokio::time::timeout(SSE_KEEPALIVE_INTERVAL, st.rx.recv()).await {
                    Ok(Ok(item)) => {
                        if (st.output_seq)(&item).is_some_and(|seq| seq <= st.snapshot_seq) {
                            continue;
                        }
                        if (st.stop_after)(&item) {
                            st.done = true;
                        }
                        Some((Ok(format_sse_data(&item)), st))
                    }
                    Ok(Err(RecvError::Lagged(skipped))) => {
                        let lag_frame = format!(
                            "event: lagged\ndata: {{\"lagged\":true,\"skipped\":{skipped}}}\n\n"
                        );
                        let snapshots = (st.latest_snapshots)();
                        if !snapshots.is_empty() {
                            let mut combined =
                                Vec::with_capacity(lag_frame.len() + snapshots.len() * 128);
                            combined.extend_from_slice(lag_frame.as_bytes());
                            for latest in &snapshots {
                                if let Some(seq) = (st.output_seq)(latest) {
                                    st.snapshot_seq = st.snapshot_seq.max(seq);
                                }
                                if (st.stop_after)(latest) {
                                    st.done = true;
                                }
                                combined.extend_from_slice(&format_sse_data(latest));
                            }
                            Some((Ok(Bytes::from(combined)), st))
                        } else {
                            st.done = true;
                            Some((Ok(Bytes::from(lag_frame)), st))
                        }
                    }
                    Ok(Err(RecvError::Closed)) => None,
                    Err(_) => Some((Ok(Bytes::from_static(b": keepalive\n\n")), st)),
                };
            }
        },
    );

    sse_headers_response(Body::from_stream(stream))
}

pub(super) fn build_debug_sse_response<F>(
    initial: IdeDebugSessionSnapshot,
    rx: broadcast::Receiver<IdeDebugSessionSnapshot>,
    latest_snapshot: F,
) -> Response
where
    F: Fn() -> Option<IdeDebugSessionSnapshot> + Send + 'static,
{
    build_json_sse_response(initial, rx, latest_snapshot, |s| {
        matches!(s.state, IdeDebugState::Terminated | IdeDebugState::Error)
    })
}

pub(super) fn build_debug_delta_sse_response<F>(
    initial: IdeDebugSessionSnapshot,
    rx: broadcast::Receiver<Arc<IdeDebugSessionSnapshot>>,
    latest_snapshot: F,
) -> Response
where
    F: Fn() -> Option<IdeDebugSessionSnapshot> + Send + 'static,
{
    struct StreamState<F> {
        initial: Option<IdeDebugSessionSnapshot>,
        rx: broadcast::Receiver<Arc<IdeDebugSessionSnapshot>>,
        latest_snapshot: F,
        done: bool,
        output_seq: u64,
    }

    let stream = stream::unfold(
        StreamState {
            output_seq: initial.output_seq,
            initial: Some(initial),
            rx,
            latest_snapshot,
            done: false,
        },
        |mut st| async move {
            if st.done {
                return None;
            }
            if let Some(first) = st.initial.take() {
                if matches!(
                    first.state,
                    IdeDebugState::Terminated | IdeDebugState::Error
                ) {
                    st.done = true;
                }
                return Some((Ok::<Bytes, Infallible>(format_sse_data(&first)), st));
            }
            match tokio::time::timeout(SSE_KEEPALIVE_INTERVAL, st.rx.recv()).await {
                Ok(Ok(item)) => {
                    if matches!(item.state, IdeDebugState::Terminated | IdeDebugState::Error) {
                        st.done = true;
                    }
                    let frame = if item.output_delta
                        && item
                            .output
                            .first()
                            .is_some_and(|entry| entry.seq <= st.output_seq)
                    {
                        let mut filtered = (*item).clone();
                        filtered.output.retain(|entry| entry.seq > st.output_seq);
                        format_sse_data(&filtered)
                    } else {
                        format_sse_data(&*item)
                    };
                    if !item.output_omitted {
                        st.output_seq = st.output_seq.max(item.output_seq);
                    }
                    Some((Ok(frame), st))
                }
                Ok(Err(RecvError::Lagged(skipped))) => {
                    let lag_frame = format!(
                        "event: lagged\ndata: {{\"lagged\":true,\"skipped\":{skipped}}}\n\n"
                    );
                    if let Some(latest) = (st.latest_snapshot)() {
                        if matches!(
                            latest.state,
                            IdeDebugState::Terminated | IdeDebugState::Error
                        ) {
                            st.done = true;
                        }
                        st.output_seq = latest.output_seq;
                        let snap_frame = format_sse_data(&latest);
                        let mut combined = Vec::with_capacity(lag_frame.len() + snap_frame.len());
                        combined.extend_from_slice(lag_frame.as_bytes());
                        combined.extend_from_slice(&snap_frame);
                        Some((Ok(Bytes::from(combined)), st))
                    } else {
                        st.done = true;
                        Some((Ok(Bytes::from(lag_frame)), st))
                    }
                }
                Ok(Err(RecvError::Closed)) => None,
                Err(_) => Some((Ok(Bytes::from_static(b": keepalive\n\n")), st)),
            }
        },
    );

    sse_headers_response(Body::from_stream(stream))
}

/// A notebook's kernel events: never ends on its own (the kernel restarts
/// under the same stream); a lagged reader gets `event: lagged` and a resync
/// snapshot when available.
pub(super) fn build_notebook_sse_response_with_resync<F>(
    initial: Value,
    rx: broadcast::Receiver<Value>,
    resync_events: F,
) -> Response
where
    F: Fn() -> Vec<Value> + Send + 'static,
{
    build_json_sse_response_many(
        initial,
        rx,
        move || {
            let mut events = resync_events();
            if events.is_empty() {
                events.push(json!({ "kind": "lagged" }));
            }
            events
        },
        |_| false,
        |event| event.get("output_seq").and_then(Value::as_u64),
    )
}

#[allow(dead_code)]
pub(super) fn build_notebook_sse_response(
    initial: Value,
    rx: broadcast::Receiver<Value>,
) -> Response {
    build_notebook_sse_response_with_resync(initial, rx, Vec::new)
}

pub(super) fn build_run_sse_response<F>(
    initial: IdeRunState,
    rx: broadcast::Receiver<IdeRunState>,
    latest_snapshot: F,
) -> Response
where
    F: Fn() -> Option<IdeRunState> + Send + 'static,
{
    build_json_sse_response(initial, rx, latest_snapshot, |s| {
        s.status != IdeRunStatus::Running
    })
}

/// `GET /ide/runs/events`: `list()` now, then again on each change `rx` signals
/// (only when it differs from the last frame sent).
pub(super) fn build_runs_list_sse_response<F>(rx: broadcast::Receiver<()>, list: F) -> Response
where
    F: Fn() -> IdeRunsResp + Send + 'static,
{
    let stream = stream::unfold((rx, list, None), |(mut rx, list, last)| async move {
        loop {
            if last.is_some() {
                match tokio::time::timeout(SSE_KEEPALIVE_INTERVAL, rx.recv()).await {
                    Ok(Ok(())) | Ok(Err(RecvError::Lagged(_))) => {}
                    Ok(Err(RecvError::Closed)) => return None,
                    Err(_) => {
                        let ka = Bytes::from_static(b": keepalive\n\n");
                        return Some((Ok::<Bytes, Infallible>(ka), (rx, list, last)));
                    }
                }
            }
            let now = list();
            if last.as_ref() != Some(&now) {
                return Some((Ok(format_sse_data(&now)), (rx, list, Some(now))));
            }
        }
    });
    sse_headers_response(Body::from_stream(stream))
}

pub(super) fn build_run_delta_sse_response<F>(
    initial: IdeRunState,
    rx: broadcast::Receiver<Arc<IdeRunState>>,
    latest_snapshot: F,
) -> Response
where
    F: Fn() -> Option<IdeRunState> + Send + 'static,
{
    struct StreamState<F> {
        initial: Option<IdeRunState>,
        rx: broadcast::Receiver<Arc<IdeRunState>>,
        latest_snapshot: F,
        done: bool,
    }

    let stream = stream::unfold(
        StreamState {
            initial: Some(initial),
            rx,
            latest_snapshot,
            done: false,
        },
        |mut st| async move {
            if st.done {
                return None;
            }
            if let Some(first) = st.initial.take() {
                if first.status != IdeRunStatus::Running {
                    st.done = true;
                }
                return Some((Ok::<Bytes, Infallible>(format_sse_data(&first)), st));
            }
            match tokio::time::timeout(SSE_KEEPALIVE_INTERVAL, st.rx.recv()).await {
                Ok(Ok(item)) => {
                    if item.status != IdeRunStatus::Running {
                        st.done = true;
                    }
                    Some((Ok(format_sse_data(&*item)), st))
                }
                Ok(Err(RecvError::Lagged(skipped))) => {
                    let lag_frame = format!(
                        "event: lagged\ndata: {{\"lagged\":true,\"skipped\":{skipped}}}\n\n"
                    );
                    if let Some(latest) = (st.latest_snapshot)() {
                        if latest.status != IdeRunStatus::Running {
                            st.done = true;
                        }
                        let snap_frame = format_sse_data(&latest);
                        let mut combined = Vec::with_capacity(lag_frame.len() + snap_frame.len());
                        combined.extend_from_slice(lag_frame.as_bytes());
                        combined.extend_from_slice(&snap_frame);
                        Some((Ok(Bytes::from(combined)), st))
                    } else {
                        st.done = true;
                        Some((Ok(Bytes::from(lag_frame)), st))
                    }
                }
                Ok(Err(RecvError::Closed)) => None,
                Err(_) => Some((Ok(Bytes::from_static(b": keepalive\n\n")), st)),
            }
        },
    );

    sse_headers_response(Body::from_stream(stream))
}

pub(crate) fn format_collab_event_frame(ev: &IdeCollabEvent) -> Bytes {
    let extra_kind = match ev {
        IdeCollabEvent::CursorMoved { .. } => Some("cursor"),
        IdeCollabEvent::BufferUpdated { .. } => Some("edit"),
        IdeCollabEvent::BufferPatched { .. } => Some("patch"),
        _ => None,
    };
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(b"data: ");
    if serde_json::to_writer(&mut buf, ev).is_err() {
        buf.truncate(6);
        buf.extend_from_slice(b"{}");
    } else if let Some(kind) = extra_kind {
        if buf.last() == Some(&b'}') {
            buf.pop();
            if buf.last() != Some(&b'{') {
                buf.push(b',');
            }
            buf.extend_from_slice(b"\"kind\":\"");
            buf.extend_from_slice(kind.as_bytes());
            buf.extend_from_slice(b"\"}");
        }
    }
    buf.extend_from_slice(b"\n\n");
    Bytes::from(buf)
}

/// Runs its callback when dropped: with the stream state, i.e. when the
/// client goes away or the stream ends.
struct OnClose(Option<Box<dyn FnOnce() + Send>>);

impl Drop for OnClose {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

pub(super) fn build_collab_frame_sse_response(
    room: IdeCollabRoom,
    rx: broadcast::Receiver<SharedCollabFrame>,
    on_close: Option<Box<dyn FnOnce() + Send>>,
) -> Response {
    struct State {
        initial_room: Option<IdeCollabRoom>,
        rx: broadcast::Receiver<SharedCollabFrame>,
        done: bool,
        _on_close: OnClose,
    }

    let stream = stream::unfold(
        State {
            initial_room: Some(room),
            rx,
            done: false,
            _on_close: OnClose(on_close),
        },
        |mut st| async move {
            if st.done {
                return None;
            }
            if let Some(r) = st.initial_room.take() {
                let val = json!({ "type": "room_state", "room": r });
                return Some((Ok::<Bytes, Infallible>(format_sse_data(&val)), st));
            }
            match tokio::time::timeout(SSE_KEEPALIVE_INTERVAL, st.rx.recv()).await {
                Ok(Ok(shared)) => {
                    if shared.is_room_closed {
                        st.done = true;
                    }
                    Some((Ok(shared.frame), st))
                }
                Ok(Err(RecvError::Lagged(skipped))) => Some((
                    Ok(Bytes::from(format!(
                        "event: lagged\ndata: {{\"lagged\":true,\"skipped\":{skipped}}}\n\n"
                    ))),
                    st,
                )),
                Ok(Err(RecvError::Closed)) => None,
                Err(_) => Some((Ok(Bytes::from_static(b": keepalive\n\n")), st)),
            }
        },
    );

    sse_headers_response(Body::from_stream(stream))
}

#[allow(dead_code)]
pub(super) fn build_collab_sse_response(
    room: IdeCollabRoom,
    rx: broadcast::Receiver<IdeCollabEvent>,
    on_close: Option<Box<dyn FnOnce() + Send>>,
) -> Response {
    struct State {
        initial_room: Option<IdeCollabRoom>,
        rx: broadcast::Receiver<IdeCollabEvent>,
        done: bool,
        _on_close: OnClose,
    }

    let stream = stream::unfold(
        State {
            initial_room: Some(room),
            rx,
            done: false,
            _on_close: OnClose(on_close),
        },
        |mut st| async move {
            if st.done {
                return None;
            }
            if let Some(r) = st.initial_room.take() {
                let val = json!({ "type": "room_state", "room": r });
                return Some((Ok::<Bytes, Infallible>(format_sse_data(&val)), st));
            }
            match tokio::time::timeout(SSE_KEEPALIVE_INTERVAL, st.rx.recv()).await {
                Ok(Ok(ev)) => {
                    if matches!(ev, IdeCollabEvent::RoomClosed { .. }) {
                        st.done = true;
                    }
                    let frame = format_collab_event_frame(&ev);
                    Some((Ok(frame), st))
                }
                Ok(Err(RecvError::Lagged(skipped))) => Some((
                    Ok(Bytes::from(format!(
                        "event: lagged\ndata: {{\"lagged\":true,\"skipped\":{skipped}}}\n\n"
                    ))),
                    st,
                )),
                Ok(Err(RecvError::Closed)) => None,
                Err(_) => Some((Ok(Bytes::from_static(b": keepalive\n\n")), st)),
            }
        },
    );

    sse_headers_response(Body::from_stream(stream))
}
