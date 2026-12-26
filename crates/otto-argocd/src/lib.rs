//! Argo CD in the daemon — design CI redesign §8 / §10.
//!
//! Connections are DB rows (`argocd_connections`, migration 0268) with the
//! API token in the Keychain (`connections.rs`); every request goes through
//! [`client::ArgoClient`] (otto-netguard guarded, Bearer token, same-origin
//! redirects only, capped bodies). The reads map Argo CD's objects to the
//! fields the page shows (`apps.rs`); the `/argocd/*` router (`http.rs`)
//! is backed by [`ArgoCdCtx`], which otto-server implements in
//! `modules/ctx_impls.rs`. It does not replace the Kubernetes console's
//! kubectl-based Argo views.
pub mod apps;
pub mod client;
pub mod connections;
pub mod http;

use std::sync::Arc;

use axum::Router;
use otto_core::secrets::SecretStore;
use otto_state::DbPool;

pub use client::{ArgoClient, ArgoError};
pub use connections::{ArgoCdConnection, CreateConnectionReq, PatchConnectionReq};
pub use http::route_capability;

/// Server-side context required by the Argo CD routes.
pub trait ArgoCdCtx: Send + Sync + 'static {
    fn pool(&self) -> DbPool;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    /// Where a connection behind an access gate gets its sign-in.
    fn signins(&self) -> Option<Arc<dyn otto_core::signin::SigninSource>> {
        None
    }
}

/// All `/argocd/*` routes (handler-relative templates; nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn ArgoCdCtx>) -> Router {
    http::api_router(ctx)
}
