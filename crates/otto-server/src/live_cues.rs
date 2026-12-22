//! `resource_changed` cues for changes no HTTP write stands for: an MCP audit
//! row, a server's health, a query-history row, a schema change. The services
//! report them through hooks; here they become events (ws.md
//! § `resource_changed`). Ids only, and none on a cue everyone gets — the
//! re-read applies visibility.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::event::{Event, ResourceOp};
use otto_core::Id;
use tokio::sync::broadcast;

/// A burst (an agent's tool loop writes two audit rows a call) is one cue.
const COALESCE: Duration = Duration::from_millis(500);

fn cue(kind: &str, workspace_id: Option<Id>, id: Option<Id>) -> Event {
    Event::ResourceChanged {
        kind: kind.to_string(),
        op: ResourceOp::Updated,
        workspace_id,
        id,
        user_id: None,
        origin: None,
    }
}

/// A hook that sends one id-less `kind` cue per burst, always AFTER the last
/// change of the burst: a change during the wait is covered by the cue that
/// follows it, one after the cue starts the next wait.
fn coalesced(events: &broadcast::Sender<Event>, kind: &'static str) -> Arc<dyn Fn() + Send + Sync> {
    let tx = events.clone();
    let waiting = Arc::new(AtomicBool::new(false));
    Arc::new(move || {
        if waiting.swap(true, Ordering::AcqRel) {
            return;
        }
        let (tx, waiting) = (tx.clone(), Arc::clone(&waiting));
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            waiting.store(false, Ordering::Release);
            let _ = tx.send(cue(kind, None, None));
            return;
        };
        rt.spawn(async move {
            tokio::time::sleep(COALESCE).await;
            waiting.store(false, Ordering::Release);
            let _ = tx.send(cue(kind, None, None));
        });
    })
}

/// A hook that sends one `db_schema` cue per connection and burst, after the
/// burst like [`coalesced`]: a migration run statement by statement is not one
/// cue each.
fn schema_cues(
    events: &broadcast::Sender<Event>,
) -> impl Fn(Id, Option<Id>) + Send + Sync + 'static {
    let tx = events.clone();
    let waiting: Arc<Mutex<HashSet<Id>>> = Arc::default();
    move |connection_id, workspace_id| {
        // A shared connection has no workspace to scope to: no id then.
        let id = workspace_id.is_some().then(|| connection_id.clone());
        let ev = cue("db_schema", workspace_id, id);
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            let _ = tx.send(ev);
            return;
        };
        let first = waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(connection_id.clone());
        if !first {
            return;
        }
        let (tx, waiting) = (tx.clone(), Arc::clone(&waiting));
        rt.spawn(async move {
            tokio::time::sleep(COALESCE).await;
            waiting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&connection_id);
            let _ = tx.send(ev);
        });
    }
}

/// Point the services' change hooks at the event bus.
pub(crate) fn wire(
    events: &broadcast::Sender<Event>,
    mcp: &otto_mcp::McpService,
    db: &otto_dbviewer::DbViewerService,
) {
    mcp.set_live_hooks(
        coalesced(events, "mcp_audit"),
        coalesced(events, "mcp_server"),
    );
    let history = coalesced(events, "db_history");
    let schema = schema_cues(events);
    db.on_change(move |change| match change {
        otto_dbviewer::DbChange::History => history(),
        otto_dbviewer::DbChange::Schema {
            connection_id,
            workspace_id,
        } => schema(connection_id, workspace_id),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(rx: &mut broadcast::Receiver<Event>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                Event::ResourceChanged {
                    kind,
                    workspace_id: None,
                    id: None,
                    user_id: None,
                    ..
                } => out.push(kind),
                other => panic!("{other:?}"),
            }
        }
        out
    }

    #[tokio::test]
    async fn a_burst_is_one_cue_and_a_later_change_another() {
        let (tx, mut rx) = broadcast::channel(16);
        let hook = coalesced(&tx, "mcp_audit");
        for _ in 0..20 {
            hook();
        }
        assert!(
            kinds(&mut rx).is_empty(),
            "sent after the burst, not before"
        );
        tokio::time::sleep(COALESCE * 2).await;
        assert_eq!(kinds(&mut rx), ["mcp_audit"]);
        hook();
        tokio::time::sleep(COALESCE * 2).await;
        assert_eq!(kinds(&mut rx), ["mcp_audit"]);
    }

    #[tokio::test]
    async fn a_migration_is_one_schema_cue_per_connection() {
        let (tx, mut rx) = broadcast::channel(16);
        let hook = schema_cues(&tx);
        for _ in 0..20 {
            hook("c1".into(), Some("w".into()));
            hook("c2".into(), Some("w".into()));
            hook("shared".into(), None);
        }
        assert!(rx.try_recv().is_err(), "sent after the burst");
        tokio::time::sleep(COALESCE * 2).await;
        let mut got = Vec::new();
        while let Ok(Event::ResourceChanged {
            kind,
            workspace_id,
            id,
            ..
        }) = rx.try_recv()
        {
            assert_eq!(kind, "db_schema");
            got.push((workspace_id, id));
        }
        got.sort();
        let w = || Some(Id::from("w"));
        assert_eq!(
            got,
            [
                (None, None),
                (w(), Some("c1".into())),
                (w(), Some("c2".into()))
            ]
        );
    }
}
