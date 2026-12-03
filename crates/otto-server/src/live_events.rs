//! Invalidation events derived from successful HTTP writes (implemented
//! zero-alloc in [`otto_sessions::live_events`]).

pub use otto_sessions::live_events::{
    access_change_for, connections_change_for, notify_access_changes,
};

#[cfg(test)]
use {axum::extract::Request, axum::http::Method, otto_core::event::Event, tokio::sync::broadcast};

// Keep fixture routers in the test tree so production route inventories exclude them.
#[cfg(test)]
#[path = "live_events/tests/mod.rs"]
mod tests;
