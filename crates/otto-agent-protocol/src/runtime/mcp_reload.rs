//! Reconnect the existing Codex process without starting it or sending a turn.

use super::{apply_step, has_pending, is_busy, AgentRuntime, State};
use otto_core::agent_runtime::{
    McpServerSource, McpServerState, RuntimeProvider, RuntimeSessionStatus,
};
use otto_core::{Error, Id, Result};
use std::time::Duration;
use tokio::sync::oneshot;

pub(super) fn check_pending(st: &State) -> Result<()> {
    if st
        .proc
        .as_ref()
        .is_some_and(|p| p.driver.mcp_reload_pending())
    {
        return Err(Error::Conflict(
            "Otto is reconnecting. Try again in a moment.".into(),
        ));
    }
    Ok(())
}

impl AgentRuntime {
    pub async fn reload_mcp(&self, id: &Id) -> Result<usize> {
        let live = self.live(id).await?;
        let unavailable =
            || Error::Conflict("Reconnect Otto from a live, idle Codex thread.".into());
        let (epoch, rx) = {
            // Admit under the same lock as a prompt, including a provider switch.
            // Drop both locks before waiting for the pump to process the reply.
            let _admission = live.prompt_lock.try_lock().map_err(|_| unavailable())?;
            let mut st = live.lock();
            if st.session.provider != RuntimeProvider::Codex
                || st.session.status != RuntimeSessionStatus::Idle
                || st.starting != 0
                || st.fresh_starting
                || is_busy(&st)
                || has_pending(&st)
                || !st.proj.queue.is_empty()
            {
                return Err(unavailable());
            }
            check_pending(&st)?;
            if !st.proj.mcp_servers.iter().any(|s| {
                s.name == "otto"
                    && s.source == McpServerSource::Otto
                    && !matches!(
                        s.state,
                        McpServerState::Disabled | McpServerState::Unsupported
                    )
            }) {
                return Err(Error::Conflict(
                    "Otto MCP is unavailable in this thread.".into(),
                ));
            }
            let proc = st.proc.as_mut().ok_or_else(unavailable)?;
            let epoch = proc.epoch;
            let (tx, rx) = oneshot::channel();
            let step = proc
                .driver
                .reload_mcp(tx)
                .map_err(|e| Error::Conflict(e.0))?;
            apply_step(&self.inner, &live, &mut st, step);
            (epoch, rx)
        };
        let ended = || Error::Upstream("Codex stopped while reconnecting Otto.".into());
        let count = tokio::time::timeout(Duration::from_secs(30), rx)
            .await
            .map_err(|_| Error::Upstream("Codex did not confirm the connection in time.".into()))?
            .map_err(|_| ended())?
            .map_err(|e| Error::Upstream(e.0))?;
        if live.lock().proc.as_ref().map(|p| p.epoch) != Some(epoch) {
            return Err(ended());
        }
        Ok(count)
    }
}
