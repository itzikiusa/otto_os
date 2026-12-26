//! Sign-ins (`/signins*`, otto-signin) on the daemon: the live browser that runs
//! them, their notices, and who may point a connection at one.

use std::sync::Arc;

use otto_core::auth::{AuthContext, BoxFuture, RoleChecker};
use otto_core::domain::{
    Capability, Feature, NoticeAction, NoticeKind, NoticeSeverity, User, WorkspaceRole,
};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::signin::SigninConsumer;
use otto_core::{Error, Id, Result};
use otto_signin::page::SigninPage;
use otto_signin::{OpenPage, SigninCtx, SigninHost, SigninNotice, Signins};
use otto_state::{
    AuditRepo, DbPool, GrantsRepo, NewAuditEntry, NewNotice, NoticeAccess, UsersRepo,
};
use tokio::sync::broadcast;

use crate::routes::browser::BrowserEngineHandle;
use crate::state::{NotificationService, ServerCtx};

/// The pieces the service uses. Not a `ServerCtx`, which owns the service.
pub struct Host {
    pub pool: DbPool,
    pub secrets: Arc<dyn SecretStore>,
    pub events: broadcast::Sender<Event>,
    pub browser: Arc<BrowserEngineHandle>,
    pub mcp: Arc<otto_mcp::McpService>,
    pub roles: Arc<dyn RoleChecker>,
}

fn notice_key(signin_id: &str) -> String {
    format!("signin:{signin_id}")
}

impl SigninHost for Host {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }

    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    fn open_page(&self, open: OpenPage) -> BoxFuture<'_, Result<Arc<dyn SigninPage>>> {
        Box::pin(async move {
            let runtime = crate::routes::browser_live::runtime_of(
                &self.browser,
                &self.pool,
                &self.events,
                &self.mcp,
            )
            .await;
            otto_signin::open_live_page(runtime, open).await
        })
    }

    fn may_use_credentials<'a>(
        &'a self,
        user_id: &'a Id,
        workspace_id: &'a Id,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            // The same rule as the Credentials panel, asked again before a run and
            // before every use of the session: a role taken away ends both.
            let user = match UsersRepo::new(self.pool.clone()).get(user_id).await {
                Ok(user) => user,
                Err(Error::NotFound(_)) => return Ok(false),
                Err(e) => return Err(e),
            };
            let capability = GrantsRepo::new(self.pool.clone())
                .capability_of(&user, Feature::Browser)
                .await?;
            if user.disabled || capability < Capability::Edit {
                return Ok(false);
            }
            let role = self
                .roles
                .check(&user, workspace_id, WorkspaceRole::Editor)
                .await;
            match role {
                Ok(_) => Ok(true),
                Err(Error::Forbidden(_) | Error::NotFound(_) | Error::Unauthorized) => Ok(false),
                Err(e) => Err(e),
            }
        })
    }

    fn changed(&self, owner: &Id) {
        let _ = self
            .events
            .send(Event::resource_cue_for("signin", owner.clone()));
    }

    fn notify(&self, n: SigninNotice) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let sent = NotificationService::new(self.pool.clone(), self.events.clone())
                .create(NewNotice {
                    kind: NoticeKind::System,
                    severity: NoticeSeverity::Warn,
                    title: n.title,
                    body: n.body,
                    source_key: Some(notice_key(&n.signin_id)),
                    action: Some(NoticeAction::OpenRoute {
                        route: "settings/sign-ins".into(),
                        workspace_id: None,
                    }),
                    user_id: Some(n.owner),
                })
                .await;
            if let Err(e) = sent {
                tracing::warn!("sign-in notice: {e}");
            }
        })
    }

    fn clear_notice<'a>(&'a self, signin_id: &'a Id, owner: &'a Id) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let service = NotificationService::new(self.pool.clone(), self.events.clone());
            let repo = service.repo();
            if let Ok(Some(n)) = repo.by_source_key(&notice_key(signin_id), owner).await {
                let _ = repo
                    .dismiss(&n.id, &NoticeAccess::User(owner.clone()))
                    .await;
                let _ = self.events.send(Event::NotificationsChanged {
                    user_id: owner.clone(),
                });
            }
        })
    }

    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let action = entry.action.clone();
            if let Err(e) = AuditRepo::new(self.pool.clone()).insert(entry).await {
                tracing::warn!(%action, "audit insert failed (best-effort): {e}");
            }
        })
    }
}

impl SigninCtx for ServerCtx {
    fn signins(&self) -> &Arc<Signins> {
        &self.signins
    }

    fn is_human(&self, auth: &AuthContext) -> bool {
        crate::ui_bridge::is_human(auth)
    }

    fn consumer<'a>(
        &'a self,
        user: &'a User,
        kind: SigninConsumer,
        id: &'a str,
        edit: bool,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move {
            let id: Id = id.to_string();
            let feature = match kind {
                SigninConsumer::Jenkins | SigninConsumer::Argocd => Feature::Ci,
                SigninConsumer::K8s => Feature::Kubernetes,
                SigninConsumer::ApiEnv => Feature::ApiClient,
            };
            // What editing the connection itself takes.
            let needed = match (kind, edit) {
                (_, false) => Capability::View,
                (SigninConsumer::ApiEnv, true) => Capability::Edit,
                (_, true) => Capability::Admin,
            };
            let has = GrantsRepo::new(self.pool.clone())
                .capability_of(user, feature)
                .await?;
            if has < needed {
                return Err(Error::Forbidden(
                    "you cannot configure this connection".into(),
                ));
            }
            match kind {
                SigninConsumer::Jenkins => {
                    let c = otto_jenkins::controllers::get(&self.pool, &id).await?;
                    Ok(Some(c.url))
                }
                SigninConsumer::Argocd => {
                    let c = otto_argocd::connections::get(&self.pool, &id).await?;
                    Ok(Some(c.url))
                }
                SigninConsumer::K8s => {
                    let op = if edit { "configure" } else { "resources_view" };
                    // Its address is in the kubeconfig: checked at each use.
                    otto_k8s::access::check(&self.pool, user, &id, op, None).await?;
                    Ok(None)
                }
                SigninConsumer::ApiEnv => {
                    let env = otto_state::ApiClientRepo::new(self.pool.clone())
                        .get_environment(&id)
                        .await?;
                    let role = if edit {
                        WorkspaceRole::Editor
                    } else {
                        WorkspaceRole::Viewer
                    };
                    self.roles.check(user, &env.workspace_id, role).await?;
                    // An environment spans hosts: only the sign-in's own gets it.
                    Ok(None)
                }
            }
        })
    }
}
