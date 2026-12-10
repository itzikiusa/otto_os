//! GitHub Actions in the daemon — the CI/CD page's third provider, next to
//! Jenkins and Argo CD (design `otto-ci-redesign` §3–§7, §10, §13).
//!
//! A connection is one of the person's own GitHub accounts (Settings ▸ Git
//! accounts: the row and its Keychain token are otto-git's) plus the
//! repositories to show (`conns.rs`, migration 0273). Every GitHub request
//! goes through [`client::Gh`] (otto-netguard, Bearer token, ETag
//! revalidation, the rate limit read off every answer). `runs.rs` maps
//! GitHub's runs, jobs and workflow files to what the page shows (the jobs
//! graph, the dispatch form, history); `log.rs` puts a finished job's log
//! through the Jenkins log engine (`otto_jenkins::joblog`: the same outline,
//! detectors, reads and routes) with a GitHub front end; `http.rs` is the
//! `/gha/*` router, backed by [`GhaCtx`], which otto-server implements in
//! `modules/ctx_impls.rs`.
pub mod client;
pub mod conns;
pub mod http;
pub mod log;
pub mod runs;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use otto_core::secrets::SecretStore;
use otto_state::DbPool;

pub use http::route_capability;

/// Server-side context required by the GitHub Actions routes.
pub trait GhaCtx: Send + Sync + 'static {
    fn pool(&self) -> DbPool;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    fn data_dir(&self) -> &Path;
    /// GitHub's API root (a test points it at a stand-in on loopback;
    /// `OTTO_GHA_API_BASE` does the same for a whole daemon, loopback only).
    fn api_base(&self) -> String {
        std::env::var("OTTO_GHA_API_BASE")
            .ok()
            .filter(|b| b.starts_with("http://127.0.0.1:"))
            .unwrap_or_else(|| client::API.into())
    }
    /// Where Save to Downloads writes (the person's `~/Downloads`).
    fn downloads_dir(&self) -> Option<PathBuf> {
        otto_jenkins::save::downloads_dir()
    }
}

/// All `/gha/*` routes (handler-relative templates; nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn GhaCtx>) -> Router {
    http::api_router(ctx)
}
