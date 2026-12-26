//! Jenkins console — design `jenkins-devops.md` (§0 decision 2, §4 "Layer 4").
//!
//! Controllers are DB rows (`jenkins_controllers`, migration 0243) with the
//! API token in the Keychain (`controllers.rs`); every request goes through
//! [`client::JenkinsClient`] (otto-netguard guarded, preemptive Basic auth,
//! no crumbs or cookies, same-origin redirects only, capped bodies). The
//! REST calls the console and the editor need are free functions over a
//! client, grouped by area (`jobs`, `builds`, `nodes`, `actions`,
//! `pipeline`). The `/jenkins/*` router (`http.rs`) is backed by
//! [`JenkinsCtx`]; otto-server implements it in `modules/ctx_impls.rs`.
pub mod actions;
pub mod agent;
pub mod assist;
pub mod builds;
pub mod catalog;
pub mod client;
pub mod console;
pub mod controllers;
pub mod diagnose;
pub mod dsl;
pub mod envs;
pub mod facts;
pub mod history;
pub mod http;
pub mod inputs;
pub mod joblog;
pub mod jobs;
pub mod kept;
pub mod lsp;
pub mod nodes;
pub mod pins;
pub mod pipeline;
pub mod reads;
pub mod registry;
pub mod replay;
pub mod rules;
pub mod save;
pub mod steps;

use std::sync::Arc;

use axum::Router;
use otto_core::secrets::SecretStore;
use otto_state::DbPool;

pub use client::{JenkinsClient, JenkinsError};
pub use controllers::{
    CreateControllerReq, JenkinsController, JenkinsTestResp, PatchControllerReq,
};
pub use http::route_capability;

/// Server-side context required by the Jenkins routes.
pub trait JenkinsCtx: Send + Sync + 'static {
    fn pool(&self) -> DbPool;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    /// The daemon's data dir (the Environments tab's git cache lives under it).
    fn data_dir(&self) -> &std::path::Path;
    /// Where a controller behind an access gate gets its sign-in.
    fn signins(&self) -> Option<Arc<dyn otto_core::signin::SigninSource>> {
        None
    }
    /// Where the Jenkins log cache lives (`<data_dir>/jenkins-logs`).
    fn log_cache_root(&self) -> Option<std::path::PathBuf> {
        Some(self.data_dir().join(joblog::cache::DIR))
    }
    /// Where Save to Downloads writes (the person's `~/Downloads`).
    fn downloads_dir(&self) -> Option<std::path::PathBuf> {
        save::downloads_dir()
    }
}

/// All `/jenkins/*` routes (handler-relative templates; nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn JenkinsCtx>) -> Router {
    kept::init(ctx.data_dir());
    http::api_router(ctx).layer(axum::middleware::from_fn(kept_reads))
}

/// Every route call reads through [`client::with_kept`] as its query asks
/// ([`client::Reading::of`]): only `kept=1` may get a saved copy that may be
/// old, marked `X-Otto-Refreshing: 1` (the UI asks again with `fresh=1`).
async fn kept_reads(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let reading = client::Reading::of(req.uri().query());
    let (mut resp, refreshing) = client::with_kept(reading, next.run(req)).await;
    if refreshing {
        resp.headers_mut().insert(
            "x-otto-refreshing",
            axum::http::HeaderValue::from_static("1"),
        );
    }
    resp
}

/// Drop what the Jenkins reads hold in memory, as a daemon restart does (tests).
#[doc(hidden)]
pub fn forget_memory() {
    client::forget_all();
    builds::forget_memory();
    controllers::forget_memory();
    joblog::cache::forget_memory();
}
