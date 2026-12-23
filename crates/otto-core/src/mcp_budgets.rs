//! Wall-clock budgets of Otto's MCP tool calls, shared by the stdio bridge
//! (`ottod mcp-tools`, which enforces them per upstream request) and the
//! session spawner (`otto-sessions::mcp`, which tells a client such as codex
//! how long to wait for one tool call). One home so the client-side cap can
//! never fall below a bridge budget again (integrations-4-03: codex's 60 s
//! default cut `browser_summarize`, governed runs and log fetches off while
//! the daemon kept working, and a mutating call invited a duplicate retry).

use std::time::Duration;

/// Default budget of one upstream daemon request from the bridge.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(20);

/// For a call that is work, not one request (a database statement, an API
/// automation, a page summary by an agent, a tool of a connected MCP server,
/// `otto_execute` around them): it may take as long as it needs. It ends when
/// its caller is gone, never by a clock; this only fills in for "no budget".
pub const NO_CALL_LIMIT: Duration = Duration::from_secs(7 * 24 * 3600);

/// A text (pod log) fetch: the non-follow logs route runs kubectl with a 60 s
/// budget of its own.
pub const TEXT_CALL_TIMEOUT: Duration = Duration::from_secs(65);

/// How long a governed call waits for a human decision before returning
/// `pending_approval`. The person answers in the thread (its attention dock)
/// and the call then runs — so long enough to read and decide, while the
/// wait plus [`GOVERNED_RUN_BUDGET`] stays under the shortest client cap
/// ([`SHORTEST_CLIENT_CAP`]).
pub const GOVERNED_WAIT_SECS: u64 = 300;

/// The shortest per-call MCP timeout Otto plans for in an agent CLI it can't
/// tell one: 10 min (ACP agents get no per-server timeout field). Codex is
/// told [`CLIENT_TOOL_TIMEOUT_SECS`].
pub const SHORTEST_CLIENT_CAP: Duration = Duration::from_secs(600);

/// What the governed proxy allows the tool's own run after the approval wait:
/// the longest per-tool self-call budget (`slack_upload_file`, 180 s) plus a
/// margin. A tool that is work gets [`NO_CALL_LIMIT`] instead.
pub const GOVERNED_RUN_BUDGET: Duration = Duration::from_secs(190);

/// The per-tool timeout a client is told to allow for Otto's own MCP servers
/// (`otto`, `otto-browser`): the longest bridge budget plus a minute, so the
/// bridge (and the daemon behind it) always answers before the client gives up.
pub const CLIENT_TOOL_TIMEOUT_SECS: u64 = NO_CALL_LIMIT.as_secs() + GOVERNED_WAIT_SECS + 60;

/// The per-tool timeout a client is told to allow for a user-configured MCP
/// server that states none: what its tools do is work too. A server that died
/// ends the call, and a person can stop the turn.
pub const USER_SERVER_TOOL_TIMEOUT_SECS: u64 = CLIENT_TOOL_TIMEOUT_SECS;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_cap_covers_every_bridge_budget() {
        let client = Duration::from_secs(CLIENT_TOOL_TIMEOUT_SECS);
        for budget in [
            CALL_TIMEOUT,
            NO_CALL_LIMIT,
            TEXT_CALL_TIMEOUT,
            Duration::from_secs(GOVERNED_WAIT_SECS) + GOVERNED_RUN_BUDGET,
            Duration::from_secs(GOVERNED_WAIT_SECS) + NO_CALL_LIMIT,
        ] {
            assert!(client > budget, "{client:?} <= {budget:?}");
        }
        // A thread's approval wait plus the run still ends before the
        // shortest client gives up on the call.
        assert!(
            Duration::from_secs(GOVERNED_WAIT_SECS) + GOVERNED_RUN_BUDGET < SHORTEST_CLIENT_CAP
        );
    }
}
