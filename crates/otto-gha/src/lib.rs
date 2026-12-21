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
pub mod analysis;
pub mod client;
pub mod conns;
pub mod diagnose;
pub mod http;
pub mod log;
pub mod p5_workflow;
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
    /// `OTTO_GHA_API_BASE` does the same for a whole daemon, see [`api_base_from`]).
    fn api_base(&self) -> String {
        api_base_from(
            std::env::var("OTTO_GHA_API_BASE").ok(),
            otto_core::e2e::isolated(),
        )
    }
    /// Where Save to Downloads writes (the person's `~/Downloads`).
    fn downloads_dir(&self) -> Option<PathBuf> {
        otto_jenkins::save::downloads_dir()
    }
}

/// `OTTO_GHA_API_BASE` counts only inside the isolated e2e harness
/// (`OTTO_E2E=1`) and only on loopback: a normal daemon sends the person's
/// GitHub token to GitHub and nowhere else.
fn api_base_from(over: Option<String>, isolated: bool) -> String {
    over.filter(|b| isolated && b.starts_with("http://127.0.0.1:"))
        .unwrap_or_else(|| client::API.into())
}

/// All `/gha/*` routes (handler-relative templates; nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn GhaCtx>) -> Router {
    http::api_router(ctx)
}

#[cfg(test)]
mod api_base_tests {
    use super::{api_base_from, client::API};

    #[test]
    fn the_override_needs_the_isolated_harness_and_loopback() {
        let local = || Some("http://127.0.0.1:7914/".to_string());
        assert_eq!(api_base_from(local(), false), API, "a normal daemon");
        assert_eq!(api_base_from(local(), true), "http://127.0.0.1:7914/");
        let remote = Some("https://example.test/".to_string());
        assert_eq!(api_base_from(remote, true), API, "not loopback");
        assert_eq!(api_base_from(None, true), API);
    }
}
