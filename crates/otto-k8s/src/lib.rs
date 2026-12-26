//! Kubernetes console — see `docs/features/kubernetes-console.md` and the build
//! contract `docs/design/aws-k8s-consoles.md` (§3, §4).
//!
//! Everything goes through the `kubectl` binary (`-o json`, normalised in
//! Rust); no kube-rs, no `argocd` CLI, no rollouts plugin. Module map:
//!
//! | module | responsibility |
//! |---|---|
//! | [`cli`] | kubectl runner: base flags (§4.1), timeouts, `forbidden` → 403, `not installed` |
//! | [`install`] | locate ladder + background installers for `kubectl` / `k9s` |
//! | [`clusters`] | registry CRUD, kubeconfig discovery / import, test, capability probe |
//! | [`eks_token`] | EKS exec-plugin token cache (0600 kubeconfig overlay until expiry) |
//! | [`resources`] | `get -o json` → `K8sRow` per kind (pods health rules, Argo extras, secret redaction, metrics merge) |
//! | [`logs`] | one-shot + `follow` streaming pod logs |
//! | [`actions`] | every §4.6 verb as a planned kubectl argv list |
//! | [`sessions`] | `exec` + k9s PTY sessions via `Spawner::spawn_command` |
//! | [`pod_http`] | HTTP requests to a pod / every pod of a workload (actuator actions) |
//! | [`forward`] | shared port-forwards other features send through (API requests, messages) |
//! | [`http`] | the `/k8s/*` axum router |
//!
//! Server-side wiring: the ctx trait impl lives in
//! `crates/otto-server/src/modules/ctx_impls.rs`, the router merge in
//! `modules.rs::module_routers`.
use std::sync::Arc;

use axum::Router;
use otto_connections::Spawner;
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_state::DbPool;
use tokio::sync::broadcast;

pub mod access;
pub mod actions;
pub mod cli;
pub mod clusters;
pub mod eks_token;
pub mod forward;
pub mod gate;
pub mod http;
pub mod install;
pub mod list_cache;
pub mod list_gateway;
pub mod logs;
pub mod monitor;
pub mod pod_http;
pub mod resources;
pub mod sessions;

pub use actions::{K8sActionReq, K8sActionResp};
pub use clusters::{DiscoveredContext, K8sCapabilities, K8sTestResp};
pub use forward::{ForwardKind, ForwardTarget, K8sService, LeasedForward};
pub use install::{InstallJob, InstallState, Tool, ToolStatus};
pub use resources::{Health, K8sRow, Kind, NodeRow};

/// Server-side context required by the Kubernetes routes.
pub trait K8sCtx: Send + Sync + 'static {
    fn pool(&self) -> DbPool;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    fn events(&self) -> &broadcast::Sender<Event>;
    /// Daemon data dir (`~/Library/Application Support/Otto`); auto-installed
    /// binaries go under `<data_dir>/bin`, Otto-owned kubeconfigs under
    /// `<data_dir>/kube`.
    fn data_dir(&self) -> &std::path::Path;
    fn spawner(&self) -> &Arc<dyn Spawner>;
    /// Where a cluster behind an access gate gets its sign-in.
    fn signins(&self) -> Option<Arc<dyn otto_core::signin::SigninSource>> {
        None
    }
    /// Host dispatch keeps the AWS service out of the Kubernetes crate.
    fn refresh_eks<'a>(
        &'a self,
        user: &'a otto_core::domain::User,
        cluster: &'a otto_state::K8sCluster,
    ) -> BoxFut<'a, otto_core::Result<otto_state::K8sCluster>> {
        let _ = (user, cluster);
        Box::pin(async {
            Err(otto_core::Error::Invalid(
                "EKS refresh is unavailable".into(),
            ))
        })
    }
    /// Time-series store for the monitoring module (`None` = the daemon has
    /// no usage engine; monitoring cannot be enabled).
    fn monitor_sink(&self) -> Option<Arc<dyn MonitorSink>>;
}

impl K8sCtx for Arc<dyn K8sCtx> {
    fn pool(&self) -> DbPool {
        (**self).pool()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        (**self).secrets()
    }
    fn events(&self) -> &broadcast::Sender<Event> {
        (**self).events()
    }
    fn data_dir(&self) -> &std::path::Path {
        (**self).data_dir()
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        (**self).spawner()
    }
    fn signins(&self) -> Option<Arc<dyn otto_core::signin::SigninSource>> {
        (**self).signins()
    }
    fn refresh_eks<'a>(
        &'a self,
        user: &'a otto_core::domain::User,
        cluster: &'a otto_state::K8sCluster,
    ) -> BoxFut<'a, otto_core::Result<otto_state::K8sCluster>> {
        (**self).refresh_eks(user, cluster)
    }
    fn monitor_sink(&self) -> Option<Arc<dyn MonitorSink>> {
        (**self).monitor_sink()
    }
}

/// Boxed `Send` future used by the object-safe [`MonitorSink`].
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Time-series store the monitor writes to / the dashboard reads from. The
/// server implements it over the embedded ClickHouse usage engine; tests use
/// an in-memory recorder.
pub trait MonitorSink: Send + Sync {
    fn available(&self) -> bool;
    fn exec<'a>(&'a self, sql: &'a str) -> BoxFut<'a, otto_core::Result<()>>;
    fn insert_ndjson<'a>(
        &'a self,
        table: &'a str,
        ndjson: &'a str,
    ) -> BoxFut<'a, otto_core::Result<()>>;
    fn query_rows<'a>(
        &'a self,
        sql: &'a str,
    ) -> BoxFut<'a, otto_core::Result<Vec<serde_json::Value>>>;
}

/// All `/k8s/*` routes (handler-relative templates; nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn K8sCtx>) -> Router {
    http::api_router(ctx)
}
