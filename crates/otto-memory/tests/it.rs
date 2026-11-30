//! otto-memory integration tests consolidated into a single test binary.
#![allow(clippy::disallowed_methods)]

#[path = "collections_graph.rs"]
mod collections_graph;
#[path = "integrity.rs"]
mod integrity;
#[path = "needle.rs"]
mod needle;
#[path = "remote_share.rs"]
mod remote_share;
#[path = "sharing.rs"]
mod sharing;
#[path = "vault.rs"]
mod vault;
