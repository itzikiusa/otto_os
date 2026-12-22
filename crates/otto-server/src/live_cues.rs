//! `resource_changed` cues for changes no HTTP write stands for: an MCP audit
//! row, a server's health, a query-history row, a schema change. The services
//! report them through hooks; here they become events (ws.md
//! § `resource_changed`). Ids only, and none on a cue everyone gets — the
//! re-read applies visibility.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
    let tx = events.clone();
    db.on_change(move |change| match change {
        otto_dbviewer::DbChange::History => history(),
        otto_dbviewer::DbChange::Schema {
            connection_id,
            workspace_id,
        } => {
            // A shared connection has no workspace to scope to: no id then.
            let id = workspace_id.is_some().then_some(connection_id);
            let _ = tx.send(cue("db_schema", workspace_id, id));
        }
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
}
