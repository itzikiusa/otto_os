//! "API from a repository": one saved API-client collection read out of a
//! repository's code.
//!
//! A reading ([`jobs`]) runs in the background, its reader in a process of its
//! own ([`reader`]), and ends in a review; nothing is made before the person
//! agrees. Applying it ([`make`], [`update`]) saves
//! requests, an environment without secret values and the whole OpenAPI
//! document, and keeps what was generated beside them, so a later update
//! follows the code without touching what the person edited. Two optional
//! steps start only when the person asks: [`gaps`] lets an agent look for what
//! the reader could not tell (a draft until accepted) and [`trial`] sends GET
//! requests to an environment that is not production.
//!
//! No request leaves this crate while a collection is built or updated. The
//! host is reached through [`ApiRepoCtx`] (impl in otto-server's
//! `modules/ctx_impls.rs`).

use std::path::Path;
use std::sync::Arc;

use otto_agent_run::session_turn::SessionManager;
use otto_apiclient::engine::ApiClientCtx;
use otto_core::auth::{BoxFuture, RoleChecker};
use otto_core::domain::Workspace;
use otto_state::{DbPool, GitStore, WorkspacesRepo};
use otto_vault::VaultEngine;

mod diff;
pub mod export;
mod gaps;
mod http;
mod jobs;
mod make;
mod plan;
mod prod;
mod read;
pub mod reader;
mod save;
mod spec;
mod store;
mod trial;
pub mod types;
mod update;
mod view;

pub use http::api_router;

/// The live-update cue of this feature (`resource_changed`).
pub const CUE: &str = "api_repo";

/// What the feature needs from the host daemon.
pub trait ApiRepoCtx: Send + Sync + 'static {
    /// The API-client engine: its tables, the Keychain and the guarded send.
    fn engine(&self) -> Arc<dyn ApiClientCtx>;
    fn pool(&self) -> DbPool;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn git(&self) -> &GitStore;
    fn vault(&self) -> &Arc<VaultEngine>;
    fn sessions(&self) -> &Arc<SessionManager>;
    fn workspaces(&self) -> &WorkspacesRepo;
    fn data_dir(&self) -> &Path;
    /// Resolves when the daemon starts to stop; never without that.
    fn stopping(&self) -> BoxFuture<'static, ()>;
    /// The picked agent, else the workspace's, else the default one.
    fn resolve_provider<'a>(
        &'a self,
        ws: &'a Workspace,
        requested: Option<&'a str>,
    ) -> BoxFuture<'a, otto_core::Result<String>>;
}
