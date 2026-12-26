//! otto-signin: Otto signs in to services behind an access gate (Cloudflare
//! Access with Microsoft Entra ID or another provider) by itself, and the person
//! only answers the second factor (docs/features/sign-ins.md).
//!
//! * [`page`]: recognises a sign-in page and does the few things allowed there;
//! * [`flow`]: decides the next step, with the hard rules, apart from any browser;
//! * [`policy`]: keeps a silent renewal away from every page that could prompt;
//! * [`jar`]: the cookies, handed out for one exact https origin;
//! * [`service`]: runs, renewals, notices and the `SigninSource` of the consumers;
//! * [`http`]: the `/signins*` routes, for people only.
//!
//! The password is read from the Keychain for the one call that types it. The
//! cookies live in the Keychain and in memory; no route, log, notice or audit
//! entry carries either.

pub mod flow;
pub mod http;
pub mod jar;
pub mod page;
pub mod policy;
pub mod repo;
pub mod service;
pub mod types;

use std::sync::Arc;

use otto_browser::live::{signin_tab_id, LiveRuntime, OpenParams, Viewport, EPHEMERAL_PROFILE};
use otto_core::auth::{AuthContext, BoxFuture};
use otto_core::domain::User;
use otto_core::signin::SigninConsumer;
use otto_core::{Error, Result};

pub use http::router;
pub use service::{OpenPage, SigninHost, SigninNotice, Signins};

/// What the host (otto-server) hands the routes.
pub trait SigninCtx: Send + Sync + 'static {
    fn signins(&self) -> &Arc<Signins>;
    /// A person's own credential (not an agent session, MCP or share token).
    fn is_human(&self, auth: &AuthContext) -> bool;
    /// Check that `user` may see (`edit`: configure) this connection, and give
    /// its address when it has one.
    fn consumer<'a>(
        &'a self,
        user: &'a User,
        kind: SigninConsumer,
        id: &'a str,
        edit: bool,
    ) -> BoxFuture<'a, Result<Option<String>>>;
}

/// Open the page of a run in Otto's own Chromium: a throwaway session, the
/// policy first, then the cookies, and only then a navigation.
pub async fn open_live_page(
    runtime: Arc<LiveRuntime>,
    open: OpenPage,
) -> Result<Arc<dyn page::SigninPage>> {
    let fail = |e: otto_browser::live::LiveError| Error::Upstream(e.to_string());
    // Never one that is there: it carries another run's cookies, and that run
    // closes it.
    let session = runtime
        .open_fresh(OpenParams {
            tab_id: signin_tab_id(&open.signin_id),
            workspace_id: open.workspace_id,
            owner_id: open.owner_id,
            profile: EPHEMERAL_PROFILE.into(),
            viewport: Viewport::default(),
            url: None,
        })
        .await
        .map_err(fail)?;
    if let Some(policy) = open.policy {
        if !session.set_nav_policy(policy) {
            runtime.close_session(&session, "replaced").await;
            return Err(Error::Internal("the renewal rules are not in place".into()));
        }
    }
    if let Err(e) = session.set_cookies(&open.cookies).await {
        runtime.close_session(&session, "replaced").await;
        return Err(fail(e));
    }
    Ok(Arc::new(page::LivePage { runtime, session }))
}
