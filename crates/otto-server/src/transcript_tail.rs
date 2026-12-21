//! Live transcript tails use the same fold permits, image store and prices
//! as conversation reads. Keep the existing route-facing API here.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use otto_agent_run::transcript_tail::{self as engine, TailHost};
use otto_core::domain::Session;
use otto_core::event::Event;
use otto_sessions::SessionManager;
use otto_transcript::{FoldOpts, Provider};

use crate::state::ServerCtx;

pub use otto_agent_run::transcript_tail::{
    active, find_tool_block, git_branch, live_artifacts, live_draft, live_page, live_page_settled,
    live_tool, screen_parts, stop, ScreenParts, BRANCH_EVERY, DELTA_MAX, EVENT_CAP, EXIT_GRACE,
    IDLE_STOP, LIVE_CAP, MAX_TAILS, POLL, SETTLE_WAIT, TRIM_TEXT,
};

/// Coalesce repeated `oversize: true` (`turns: []`) invalidations on >512 KiB turns.
pub const OVERSIZE_COOLDOWN: Duration = Duration::from_secs(4);

impl TailHost for ServerCtx {
    fn manager(&self) -> &SessionManager {
        &self.manager
    }

    fn fold_workers(&self) -> Arc<tokio::sync::Semaphore> {
        crate::transcript_cache::fold_workers()
    }

    fn fold_opts(&self, provider: Provider, path: &Path) -> FoldOpts<'static> {
        crate::transcript::fold::fold_opts(self, provider, path)
    }

    fn publish(&self, event: Event) {
        // The fanout routes live/appended deltas to stream subscribers and
        // sends non-stream events (ArtifactAdded) directly to the event bus.
        crate::ws_fanout::publish_stream(&self.events, event);
    }
}

/// A subscriber fetched the session's transcript. Refresh its tail or start one.
pub fn touch(ctx: &ServerCtx, session: &Session, provider: Provider, path: &Path) {
    engine::touch(ctx, session, provider, path, OVERSIZE_COOLDOWN);
}

#[cfg(test)]
#[path = "../tests/unit/transcript_tail.rs"]
mod tests;
