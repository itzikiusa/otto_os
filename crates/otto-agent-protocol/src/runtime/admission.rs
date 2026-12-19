//! Bounds on getting a message to the agent: how long a starting CLI may
//! take to answer its handshake, and how much may wait in a thread's queue.
use super::*;

/// How long a spawned CLI may take to answer its handshake before the thread
/// says so instead of showing "Starting" forever. Generous: a cold CLI
/// (first run after an update, a slow MCP server, a big repo) can take tens
/// of seconds.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(90);

/// At most this many messages wait in one thread's queue …
pub const MAX_QUEUED_PROMPTS: usize = 20;
/// … holding at most this much attachment data (base64) together.
pub const MAX_QUEUED_BYTES: usize = 64 * 1024 * 1024;

/// Most requests already contain clean picks. Avoid copying their text
/// and base64 attachments just to trim two optional strings. Keep `""` as
/// an explicit request to clear the pin (`selection::Pick::Clear`).
pub(super) fn normalize(req: &RuntimePromptReq) -> std::borrow::Cow<'_, RuntimePromptReq> {
    let model = req.model.as_deref().map(str::trim);
    let effort = req.effort.as_deref().map(str::trim);
    if model == req.model.as_deref() && effort == req.effort.as_deref() {
        return std::borrow::Cow::Borrowed(req);
    }
    std::borrow::Cow::Owned(RuntimePromptReq {
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        ..req.clone()
    })
}

pub(super) fn attachment_bytes(req: &RuntimePromptReq) -> usize {
    let img_bytes = req
        .images
        .iter()
        .fold(0usize, |acc, i| acc.saturating_add(i.data_base64.len()));
    let file_bytes = req
        .files
        .iter()
        .fold(0usize, |acc, f| acc.saturating_add(f.data_base64.len()));
    img_bytes.saturating_add(file_bytes)
}

/// Refuse queueing `req` behind what already waits (a clear 4xx, never a
/// silently dropped message).
pub(super) fn check_queue_room(queue: &[QueuedRecord], req: &RuntimePromptReq) -> Result<()> {
    if queue.len() >= MAX_QUEUED_PROMPTS {
        return Err(Error::Conflict(format!(
            "{MAX_QUEUED_PROMPTS} messages are already queued — wait for the agent, or remove one"
        )));
    }
    let held = queue.iter().fold(0usize, |acc, q| {
        acc.saturating_add(attachment_bytes(&q.req))
    });
    if held.saturating_add(attachment_bytes(req)) > MAX_QUEUED_BYTES {
        return Err(Error::PayloadTooLarge(format!(
            "the queued messages' attachments would exceed {} MiB — wait for the agent, or remove one",
            MAX_QUEUED_BYTES / (1024 * 1024)
        )));
    }
    Ok(())
}

/// A queued prompt shared, not copied: publishing and persisting the queue
/// clone the `Arc`, and the row is serialized on the persister task, off the
/// session lock (attachments can be tens of MiB).
pub(super) mod shared_req {
    use std::sync::Arc;

    use otto_core::agent_runtime::RuntimePromptReq;

    pub fn serialize<S: serde::Serializer>(
        v: &Arc<RuntimePromptReq>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&**v, s)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Arc<RuntimePromptReq>, D::Error> {
        <RuntimePromptReq as serde::Deserialize>::deserialize(d).map(Arc::new)
    }
}

/// Fail the spawn of `live`'s current process if it has not answered its
/// handshake within `config.handshake_timeout` (a CLI waiting on a login or
/// a browser step, a hung language server). The `Fatal` stops it and fails
/// a turn already waiting on it; the next message respawns.
pub(super) fn watch_handshake(inner: &Arc<Inner>, live: &Arc<Live>) {
    watch_reply(inner, live, None);
}

/// A control request (model, permissions, effort) can be outstanding after
/// the CLI is already ready. A late timer must never stop the following turn.
pub(super) fn watch_dispatch(inner: &Arc<Inner>, live: &Arc<Live>) {
    let turn = live
        .lock()
        .proc
        .as_ref()
        .and_then(|p| p.driver.pending_dispatch().map(str::to_owned));
    if turn.is_some() {
        watch_reply(inner, live, turn);
    }
}

fn waiting(st: &State, turn: Option<&Id>) -> Option<u64> {
    let p = st.proc.as_ref()?;
    match turn {
        Some(id) => (st.turn.is_some() && p.driver.pending_dispatch() == Some(id.as_str()))
            .then_some(p.epoch),
        None => p.handshake_pending.then_some(p.epoch),
    }
}

fn watch_reply(inner: &Arc<Inner>, live: &Arc<Live>, turn: Option<Id>) {
    let after = inner.config.handshake_timeout;
    if after.is_zero() {
        return;
    }
    let Some(epoch) = waiting(&live.lock(), turn.as_ref()) else {
        return;
    };
    // Weak: a watchdog never keeps an evictable session loaded.
    let (inner, live) = (Arc::downgrade(inner), Arc::downgrade(live));
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        let (Some(inner), Some(live)) = (inner.upgrade(), live.upgrade()) else {
            return;
        };
        let mut st = live.lock();
        if waiting(&st, turn.as_ref()) != Some(epoch) {
            return;
        }
        let cli = st.session.provider_slug();
        let mut failure = handshake_timeout_failure(cli, after);
        if turn.is_some() && st.proc.as_ref().is_some_and(|p| !p.handshake_pending) {
            failure.class = "configuration_timeout".into();
            failure.message = format!(
                "{cli} did not confirm the turn settings within {} s. No message was sent.",
                after.as_secs()
            );
        }
        tracing::warn!(session = %st.session.id, "{}", failure.message);
        let step = DriverStep {
            events: vec![DriverEvent::Fatal(failure)],
            ..DriverStep::default()
        };
        apply_step(&inner, &live, &mut st, step);
    });
}

pub(super) fn handshake_timeout_failure(cli: &str, after: Duration) -> ProviderFailure {
    ProviderFailure {
        class: "handshake_timeout".into(),
        message: format!(
            "{cli} did not answer within {} s — is it installed and signed in?",
            after.as_secs()
        ),
        code: None,
        retryable: Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_admission_borrows_clean_input_and_preserves_explicit_clears() {
        let mut req = RuntimePromptReq {
            model: Some("one".into()),
            effort: Some("".into()),
            ..RuntimePromptReq::of("follow up")
        };
        assert!(matches!(normalize(&req), std::borrow::Cow::Borrowed(_)));
        req.model = Some("  one  ".into());
        req.effort = Some("  ".into());
        let normalized = normalize(&req);
        assert_eq!(normalized.model.as_deref(), Some("one"));
        assert_eq!(normalized.effort.as_deref(), Some(""));
    }

    #[test]
    fn check_queue_room_rejects_oversized_attachments() {
        let big = "x".repeat(MAX_QUEUED_BYTES + 1);
        let mut req = RuntimePromptReq::of("attach");
        req.files.push(otto_core::agent_runtime::PromptFile {
            mime: "application/octet-stream".into(),
            name: "big.bin".into(),
            data_base64: big,
            path: None,
        });
        assert_eq!(attachment_bytes(&req), MAX_QUEUED_BYTES + 1);
        assert!(matches!(
            check_queue_room(&[], &req),
            Err(Error::PayloadTooLarge(_))
        ));
    }
}
