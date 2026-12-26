//! `ServerCtx` as the REST engine's [`ApiClientCtx`], and the engine's error
//! as an HTTP error (every variant maps onto the same `otto_core::Error`, so
//! statuses and bodies are what the handlers returned before the move).

use std::sync::Arc;

use otto_apiclient::engine::{EngineResult, MessageSend, MessageSent};
use otto_core::domain::{Connection, User, WorkspaceRole};
use otto_core::event::Event;
use otto_core::k8s_route::{OpenRoute, RouteAsk};
use otto_core::secrets::SecretStore;
use otto_core::Id;
use otto_state::ApiClientRepo;
use serde_json::Value;

use super::{ApiClientCtx, EngineError};
use crate::auth::require_ws_role;
use crate::error::ApiError;
use crate::state::ServerCtx;

#[async_trait::async_trait]
impl ApiClientCtx for ServerCtx {
    fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
        Arc::new(self.clone())
    }

    fn repo(&self) -> ApiClientRepo {
        super::repo(self)
    }

    async fn repo_for(&self, actor: &Id) -> otto_core::Result<ApiClientRepo> {
        // No user row (a synthetic actor): the path's workspace only, as before.
        let Ok(user) = otto_state::UsersRepo::new(self.pool.clone())
            .get(actor)
            .await
        else {
            return Ok(super::repo(self));
        };
        Ok(super::repo(self).within(super::reach(self, &user, WorkspaceRole::Editor).await?))
    }

    async fn view_repo_for(&self, user: &User) -> otto_core::Result<ApiClientRepo> {
        Ok(super::repo(self).within(super::reach(self, user, WorkspaceRole::Viewer).await?))
    }

    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    fn signins(&self) -> Option<Arc<dyn otto_core::signin::SigninSource>> {
        Some(self.signins.clone())
    }

    fn live_debug_session(&self, user: &User, debug_id: &str) -> bool {
        self.ide.live_debug_session(user, debug_id)
    }

    async fn workspace_settings(&self, wid: &Id) -> Option<Value> {
        self.workspaces.get(wid).await.ok().map(|ws| ws.settings)
    }

    async fn require_editor(&self, user: &User, wid: &Id) -> otto_core::Result<()> {
        require_ws_role(self, user, wid, WorkspaceRole::Editor)
            .await
            .map_err(|e| e.0)
    }

    async fn require_viewer(&self, user: &User, wid: &Id) -> otto_core::Result<()> {
        require_ws_role(self, user, wid, WorkspaceRole::Viewer)
            .await
            .map_err(|e| e.0)
    }

    async fn tunnel_connection(&self, conn_id: &Id, actor: &Id) -> Result<Connection, String> {
        self.connections
            .authorize(conn_id, actor, "shell")
            .await
            .map_err(|e| e.to_string())?;
        self.connections
            .get(conn_id)
            .await
            .map_err(|_| "SSH tunnel connection not found".to_string())
    }

    async fn open_k8s_route(&self, ask: RouteAsk<'_>, actor: &Id) -> otto_core::Result<OpenRoute> {
        let users = otto_state::UsersRepo::new(self.pool.clone());
        let user = users.get(actor).await?;
        otto_k8s::K8sService::new(Arc::new(self.clone()))
            .open_forward(&user, ask)
            .await
    }

    async fn send_message(&self, message: MessageSend<'_>) -> EngineResult<MessageSent> {
        otto_messaging::send_saved(Arc::new(self.clone()), message).await
    }

    fn broadcast(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn park_body(&self, wid: &Id, user: &Id, content_type: Option<String>, raw: Vec<u8>) -> Id {
        crate::routes::api_response_cache::put(wid, user, content_type, raw)
    }
}

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> Self {
        ApiError(e.into())
    }
}
