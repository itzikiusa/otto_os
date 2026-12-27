//! otto-sessions — workspace terminal sessions: provider registry, the
//! `SessionManager` (PTY lifecycle + status detection), the sessions REST
//! router and the terminal WebSocket.

pub mod accounts;
pub mod admission;
mod agy;
pub mod attention;
pub mod build_budget;
pub mod grid;
pub mod host_util;
pub mod http;
pub mod lifecycle;
pub mod live_cues;
pub mod live_events;
pub mod live_resources;
pub mod login_throttle;
pub mod machine_load;
pub mod manager;
pub mod mcp;
mod muse;
pub mod names;
pub mod nested;
pub mod nested_open_fds;
pub mod prompt_guard;
pub mod provider_models;
pub mod providers;
pub mod room_authority;
pub mod screen;
pub mod share_throttle;
pub mod slash_commands;
pub mod submit;
pub mod tail_scan;
#[cfg(test)]
pub(crate) mod test_tmp;
mod titles;
pub mod tool_probe;
pub mod trust;
pub mod ws;

pub use http::{api_router, SessionsCtx};
pub use lifecycle::{
    check_resumability, transcript_path_in, transcript_path_in_roots, Resumability,
};
pub use manager::SESSION_PERSISTENCE_SETTING;
pub use manager::{codex_rollout_path, codex_rollout_path_under, codex_sessions_root};
pub use manager::{OutputScanner, RestoreSummary, SessionManager};
pub use prompt_guard::{CompositeScanner, PromptGuard};
pub use providers::{ProviderRegistry, ProviderSpec};
pub use ws::ws_router;

/// PTY holders (sessions that survive a daemon restart): the daemon binary
/// serves `ottod pty-holder` from here and configures the manager with it.
pub use otto_pty::holder as pty_holder;

pub mod network;
