//! `resource_changed` cues for changes no HTTP write stands for: an MCP audit
//! row, a server's health, a query-history row, a schema change. The services
//! report them through hooks; here they become events (ws.md
//! § `resource_changed`), one per burst ([`otto_sessions::live_cues`]).

use otto_core::event::Event;
use otto_sessions::live_cues::{coalesced, schema_cues};
use tokio::sync::broadcast;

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
