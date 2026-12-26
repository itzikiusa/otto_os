//! The API client's REST execute engine (moved out of `otto-server`'s
//! `routes/api_client.rs`, architecture-1-07r): environment + Keychain secret
//! resolution, the secret ↔ host binding, per-(workspace, user) cookie jars
//! and pooled clients, SSH/SOCKS tunnels, the outbound send itself, history
//! recording + retention, and the automation step runner.
//!
//! Everything the engine needs from the daemon goes through [`ApiClientCtx`]
//! (repo, secret store, workspace settings, role check, tunnel connection
//! lookup, the event broadcast and the response cache); `otto-server`
//! implements it for its server context and keeps only the HTTP handlers. Failures
//! are an [`EngineError`], which the route maps 1:1 onto `otto_core::Error`
//! (so every status and body stays what the handlers always returned).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use http::HeaderMap;
use otto_core::api::{
    ApiClientStorage, ApiResolvedRequest, ApiResponse, ApiRunStepResult, ApiSavedKind,
    ApiSavedPart, ExecuteApiReq, RunSavedRequestReq, RunSavedRequestResp, ScriptLang,
};
use otto_core::auth::AuthContext;
#[cfg(test)]
use otto_core::domain::ApiHistoryEntry;
use otto_core::domain::{ApiEnvironment, ApiRequest, Connection, ConnectionKind, User};
use otto_core::event::Event;
use otto_core::k8s_route::{OpenRoute, RouteAsk};
use otto_core::secrets::SecretStore;
use otto_core::signin::SigninSource;
use otto_core::Id;
use otto_ssh::{SshTunnel, SshTunnelConfig};
use otto_state::{ApiClientRepo, NewApiHistory};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::rest::{eval_assertion_with, header_value, json_path, percent_decode, StepOutcome};
use crate::script_run::{Phase, ScriptRunner};
use crate::scripts::{self as api_scripts, ScriptRequest, ScriptResponse};
use crate::secrets as api_secrets;

mod auth;
mod binding;
mod client;
mod env;
mod execute;
mod history;
mod links;
mod message;
mod multipart;
mod pinned_proxy;
mod route;
mod runs;
mod script_secrets;
mod send;
mod settings_guard;
mod signin;
mod steps;
mod tunnel;
mod vars;

pub use binding::*;
pub use client::*;
pub use env::*;
pub use execute::*;
pub use history::*;
pub use links::*;
pub use message::*;
pub use route::*;
pub use runs::*;
pub use script_secrets::*;
pub use send::*;
pub use settings_guard::*;
pub use steps::*;
pub use tunnel::*;
pub use vars::*;
// Engine-internal only (nothing public to re-export).
use auth::*;
use multipart::*;
use signin::*;

#[cfg(test)]
mod binding_tests;
#[cfg(test)]
mod route_tests;
#[cfg(test)]
mod tests;

/// Agent-facing request/response body cap.
pub const AGENT_BODY_MAX: usize = 64 * 1024;
/// Execution timeout for outbound requests.
const EXECUTE_TIMEOUT: Duration = Duration::from_secs(60);

/// What the engine needs from the daemon. `otto-server` implements it for
/// server context (`routes/api_client/ctx.rs`); tests can implement it over a
/// bare pool. Type-erased via `&dyn ApiClientCtx` so the engine compiles once
/// inside this crate; [`Self::clone_arc`] lets history retention run off the
/// response path on a spawned task.
#[async_trait::async_trait]
pub trait ApiClientCtx: Send + Sync + 'static {
    /// Clone this context behind an `Arc<dyn ApiClientCtx>` for spawned tasks.
    fn clone_arc(&self) -> Arc<dyn ApiClientCtx>;
    /// The API-client tables.
    fn repo(&self) -> ApiClientRepo;
    /// [`Self::repo`] within every workspace `actor` holds Editor in: the
    /// API client is app-wide, so a send may use any saved request,
    /// environment or secret the person reaches. Hosts without workspace
    /// roles: the unscoped repo (only the path's workspace).
    async fn repo_for(&self, _actor: &Id) -> otto_core::Result<ApiClientRepo> {
        Ok(self.repo())
    }
    /// [`Self::repo`] within every workspace `user` may read: what a list shows.
    async fn view_repo_for(&self, user: &User) -> otto_core::Result<ApiClientRepo> {
        self.repo_for(&user.id).await
    }
    /// The Keychain-backed secret store (request / environment blobs).
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    /// Where an environment behind an access gate gets its sign-in.
    fn signins(&self) -> Option<Arc<dyn SigninSource>> {
        None
    }
    /// The workspace's `settings` object, `None` when it can't be read.
    async fn workspace_settings(&self, wid: &Id) -> Option<Value>;
    /// Editor role (or better) on `wid` for `user`.
    async fn require_editor(&self, user: &User, wid: &Id) -> otto_core::Result<()>;
    /// Viewer role (or better) on `wid` for `user`.
    async fn require_viewer(&self, user: &User, wid: &Id) -> otto_core::Result<()> {
        self.require_editor(user, wid).await
    }
    /// The `ssh`-kind connection `conn_id` a request tunnels through, after
    /// checking `actor` may use it as a shell. Errors are human-readable
    /// (surfaced as a 502).
    async fn tunnel_connection(&self, conn_id: &Id, actor: &Id) -> Result<Connection, String>;
    /// Open a port-forward into a Kubernetes cluster for `actor`, after the
    /// checks of the Kubernetes page (`otto-k8s` in the daemon). Hosts without
    /// it: refused.
    async fn open_k8s_route(
        &self,
        _ask: RouteAsk<'_>,
        _actor: &Id,
    ) -> otto_core::Result<OpenRoute> {
        Err(otto_core::Error::Invalid(
            "Kubernetes routes can't be opened from here".into(),
        ))
    }
    /// Broadcast an event to connected clients (history appends).
    fn broadcast(&self, event: Event);
    /// Park a response body in the bounded download cache for `(wid, user)`;
    /// returns its `body_id`.
    fn park_body(&self, wid: &Id, user: &Id, content_type: Option<String>, raw: Vec<u8>) -> Id;
    /// `debug_id` is a live IDE debug session `user` may drive (an agent's
    /// debug request rides on it). Hosts without an IDE: none.
    fn live_debug_session(&self, _user: &User, _debug_id: &str) -> bool {
        false
    }
    /// Deliver a saved message to its broker (`otto-messaging` in the
    /// daemon). An error means nothing was sent; anything after that is in the
    /// answer. Hosts without messaging: refused.
    async fn send_message(&self, _message: MessageSend<'_>) -> EngineResult<MessageSent> {
        Err(EngineError::Invalid(
            "messages can't be sent from here".into(),
        ))
    }
}

#[async_trait::async_trait]
impl ApiClientCtx for Arc<dyn ApiClientCtx> {
    fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
        Arc::clone(self)
    }

    fn repo(&self) -> ApiClientRepo {
        (**self).repo()
    }

    async fn repo_for(&self, actor: &Id) -> otto_core::Result<ApiClientRepo> {
        (**self).repo_for(actor).await
    }

    async fn view_repo_for(&self, user: &User) -> otto_core::Result<ApiClientRepo> {
        (**self).view_repo_for(user).await
    }

    fn secrets(&self) -> &Arc<dyn SecretStore> {
        (**self).secrets()
    }

    fn signins(&self) -> Option<Arc<dyn SigninSource>> {
        (**self).signins()
    }

    async fn workspace_settings(&self, wid: &Id) -> Option<Value> {
        (**self).workspace_settings(wid).await
    }

    async fn require_editor(&self, user: &User, wid: &Id) -> otto_core::Result<()> {
        (**self).require_editor(user, wid).await
    }

    async fn require_viewer(&self, user: &User, wid: &Id) -> otto_core::Result<()> {
        (**self).require_viewer(user, wid).await
    }

    async fn tunnel_connection(&self, conn_id: &Id, actor: &Id) -> Result<Connection, String> {
        (**self).tunnel_connection(conn_id, actor).await
    }

    async fn open_k8s_route(&self, ask: RouteAsk<'_>, actor: &Id) -> otto_core::Result<OpenRoute> {
        (**self).open_k8s_route(ask, actor).await
    }

    fn broadcast(&self, event: Event) {
        (**self).broadcast(event)
    }

    fn park_body(&self, wid: &Id, user: &Id, content_type: Option<String>, raw: Vec<u8>) -> Id {
        (**self).park_body(wid, user, content_type, raw)
    }

    fn live_debug_session(&self, user: &User, debug_id: &str) -> bool {
        (**self).live_debug_session(user, debug_id)
    }

    async fn send_message(&self, message: MessageSend<'_>) -> EngineResult<MessageSent> {
        (**self).send_message(message).await
    }
}

/// An engine failure. Each variant maps onto the same-named
/// `otto_core::Error` variant (400 / 409 / 502 / 404 / 500 in the route),
/// `Core` passes a storage or role error through unchanged.
#[derive(Debug)]
pub enum EngineError {
    /// Bad input: an unknown secret ref, malformed vars, a failed script.
    Invalid(String),
    /// Needs a confirmation (`needs_confirm=…`).
    Conflict(String),
    /// The send, tunnel or upstream failed.
    Upstream(String),
    /// An entity outside the caller's workspace.
    NotFound(String),
    /// An unexpected internal failure (serialization).
    Internal(String),
    /// A storage / role error, unchanged.
    Core(otto_core::Error),
}

/// Engine result alias.
pub type EngineResult<T> = Result<T, EngineError>;

impl From<otto_core::Error> for EngineError {
    fn from(e: otto_core::Error) -> Self {
        EngineError::Core(e)
    }
}

impl From<EngineError> for otto_core::Error {
    fn from(e: EngineError) -> Self {
        use otto_core::Error as E;
        match e {
            EngineError::Invalid(m) => E::Invalid(m),
            EngineError::Conflict(m) => E::Conflict(m),
            EngineError::Upstream(m) => E::Upstream(m),
            EngineError::NotFound(m) => E::NotFound(m),
            EngineError::Internal(m) => E::Internal(m),
            EngineError::Core(e) => e,
        }
    }
}

impl fmt::Display for EngineError {
    /// The `otto_core::Error` text the route would put in the body.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use otto_core::Error as E;
        let owned = match self {
            EngineError::Core(e) => return e.fmt(f),
            EngineError::Invalid(m) => E::Invalid(m.clone()),
            EngineError::Conflict(m) => E::Conflict(m.clone()),
            EngineError::Upstream(m) => E::Upstream(m.clone()),
            EngineError::NotFound(m) => E::NotFound(m.clone()),
            EngineError::Internal(m) => E::Internal(m.clone()),
        };
        owned.fmt(f)
    }
}

impl std::error::Error for EngineError {}

/// 404 when an entity lives in a workspace `repo` does not reach from `wid`.
pub fn ensure_in_workspace(repo: &ApiClientRepo, entity_ws: &Id, wid: &Id) -> EngineResult<()> {
    if repo.reaches(entity_ws, wid) {
        Ok(())
    } else {
        Err(EngineError::NotFound("not in this workspace".into()))
    }
}

/// Truncate UTF-8 text at a byte cap without splitting a character.
pub fn truncate_string(value: &mut String, max: usize) {
    if value.len() <= max {
        return;
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
}
