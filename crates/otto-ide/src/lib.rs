//! Full IDE engine for Otto (`crates/otto-ide`).
//!
//! Unifies Local and Remote SSH targets (`target`), OS/arch SDK & toolchain
//! installation (`toolchains`, `toolchains_catalog`), project environments &
//! run configurations (`environments`), multi-language gutter test/main runners
//! (`gutter`), a full Debug Adapter Protocol engine (`dap`), extended LSP
//! intelligence (`lsp_service`), "Share with Friends" live collaborative
//! sessions (`collab`), and zero-rebuild runtime IDE plugins (`plugins`).

pub(crate) mod atomic_fs;
pub mod build_tools;
pub mod collab;
pub mod dap;
pub mod db_watch;
pub mod deps_inspector;
pub mod environments;
pub mod fs_watch;
pub mod go_build_cache;
pub mod go_build_tags;
pub mod go_opt;
pub mod gutter;
pub mod http;
pub mod java_workspace;
pub mod jsonrpc_framing;
pub mod line_reader;
pub mod local_history;
pub mod lsp_host;
pub mod lsp_service;
pub mod netbridge;
pub mod notebooks;
pub mod plugins;
pub mod proc_group;
pub mod projects;
pub mod scratches;
pub mod script_tools;
pub mod spring_boot;
pub mod target;
pub mod terminal_env;
pub mod text_pos;
pub mod toolchains;
pub mod toolchains_catalog;
pub mod types;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use otto_core::auth::{BoxFuture, RoleChecker};
use otto_core::domain::User;
use otto_core::secrets::SecretStore;
use otto_core::{Id, Result};
/// The security engine, for the host glue that owns no direct dependency.
pub use otto_security;
use otto_state::DbPool;

pub use lsp_service::extract_go_file_build_tags;
pub use types::IdeSshSpec;

/// A notification-center notice from unattended IDE work (scheduled active
/// security checks); its click opens the IDE.
pub struct IdeNotice {
    /// De-dupe and streak key.
    pub key: String,
    pub severity: otto_core::domain::NoticeSeverity,
    pub title: String,
    pub body: String,
    pub user_id: String,
}

/// Host context required by `otto-ide`'s routers and services.
pub trait IdeCtx: Send + Sync + 'static {
    fn ide(&self) -> &Arc<IdeEngine>;
    fn pool(&self) -> DbPool;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    fn data_dir(&self) -> &Path;
    fn scratches_home(&self) -> PathBuf {
        self.data_dir().join("scratches")
    }
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn security_scan_busy(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { false })
    }
    /// Posts a notification-center notice about unattended work; with
    /// `streak`, only the first failure of a streak on `notice.key` posts.
    fn post_notice(&self, _notice: IdeNotice, _streak: bool) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    /// Ends the failure streak on `key`: the next failure notifies again.
    fn end_notice_streak(&self, _key: &str) {}
    /// The daemon event bus; `None` (contexts without one) disables the live
    /// project-tree watcher ([`fs_watch`]).
    fn events(&self) -> Option<&tokio::sync::broadcast::Sender<otto_core::event::Event>> {
        None
    }
    fn resolve_ssh_connection<'a>(
        &'a self,
        user: &'a User,
        connection_id: &'a Id,
    ) -> BoxFuture<'a, Result<IdeSshSpec>>;
    fn authorize_local_target<'a>(
        &'a self,
        _user: &'a User,
        _spec: &'a types::IdeTargetSpec,
        _write: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn list_saved_db_targets<'a>(
        &'a self,
        _user: &'a User,
    ) -> BoxFuture<'a, Result<Vec<db_watch::IdeSavedDbTarget>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn execute_db_watch_query<'a>(
        &'a self,
        _user: &'a User,
        _exec: db_watch::DbWatchQueryExec,
    ) -> BoxFuture<'a, Result<db_watch::DbWatchExecOutcome>> {
        Box::pin(async {
            Err(otto_core::Error::Invalid(
                "database watch query executor is not wired in this context".into(),
            ))
        })
    }
    fn resolve_k8s_cluster<'a>(
        &'a self,
        _user: &'a User,
        _cluster_id: &'a Id,
        _namespace: Option<&'a str>,
    ) -> BoxFuture<'a, Result<netbridge::IdeK8sSpec>> {
        Box::pin(async {
            Err(otto_core::Error::Invalid(
                "Kubernetes cluster resolver is not wired in this context".into(),
            ))
        })
    }
}

impl IdeCtx for Arc<dyn IdeCtx> {
    fn ide(&self) -> &Arc<IdeEngine> {
        (**self).ide()
    }
    fn pool(&self) -> DbPool {
        (**self).pool()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        (**self).secrets()
    }
    fn data_dir(&self) -> &Path {
        (**self).data_dir()
    }
    fn scratches_home(&self) -> PathBuf {
        (**self).scratches_home()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn security_scan_busy(&self) -> BoxFuture<'_, bool> {
        (**self).security_scan_busy()
    }
    fn post_notice(&self, notice: IdeNotice, streak: bool) -> BoxFuture<'_, ()> {
        (**self).post_notice(notice, streak)
    }
    fn end_notice_streak(&self, key: &str) {
        (**self).end_notice_streak(key)
    }
    fn events(&self) -> Option<&tokio::sync::broadcast::Sender<otto_core::event::Event>> {
        (**self).events()
    }
    fn resolve_ssh_connection<'a>(
        &'a self,
        user: &'a User,
        connection_id: &'a Id,
    ) -> BoxFuture<'a, Result<IdeSshSpec>> {
        (**self).resolve_ssh_connection(user, connection_id)
    }
    fn authorize_local_target<'a>(
        &'a self,
        user: &'a User,
        spec: &'a types::IdeTargetSpec,
        write: bool,
    ) -> BoxFuture<'a, Result<()>> {
        (**self).authorize_local_target(user, spec, write)
    }
    fn list_saved_db_targets<'a>(
        &'a self,
        user: &'a User,
    ) -> BoxFuture<'a, Result<Vec<db_watch::IdeSavedDbTarget>>> {
        (**self).list_saved_db_targets(user)
    }
    fn execute_db_watch_query<'a>(
        &'a self,
        user: &'a User,
        exec: db_watch::DbWatchQueryExec,
    ) -> BoxFuture<'a, Result<db_watch::DbWatchExecOutcome>> {
        (**self).execute_db_watch_query(user, exec)
    }
    fn resolve_k8s_cluster<'a>(
        &'a self,
        user: &'a User,
        cluster_id: &'a Id,
        namespace: Option<&'a str>,
    ) -> BoxFuture<'a, Result<netbridge::IdeK8sSpec>> {
        (**self).resolve_k8s_cluster(user, cluster_id, namespace)
    }
}

/// Shared stateful IDE engine mounted on `ServerCtx`.
pub struct IdeEngine {
    pub data_dir: PathBuf,
    pub targets: target::TargetManager,
    pub toolchains: toolchains::ToolchainManager,
    pub environments: environments::EnvironmentManager,
    pub dap: dap::DapManager,
    pub collab: collab::CollabHub,
    pub plugins: plugins::IdePluginRegistry,
    pub history: local_history::LocalHistoryStore,
    pub projects: projects::ProjectStore,
    pub security: Arc<otto_security::SecurityScans>,
    /// The Security Review's guarded client: one per daemon (it holds the
    /// in-memory sessions, limiters and run budgets).
    review: std::sync::OnceLock<Arc<otto_security::review::SecurityClient>>,
    pub lsp_pool: Arc<lsp_host::pool::LspPool>,
    pub db_watch: db_watch::DbWatchRegistry,
    /// Live DB Watches (`db_watch/watch.rs`).
    pub watches: db_watch::WatchRegistry,
    pub fs_watch: fs_watch::FsWatchRegistry,
    pub netbridge: netbridge::NetBridgeManager,
    pub notebooks: notebooks::NotebookManager,
}

impl IdeEngine {
    pub fn new(data_dir: PathBuf) -> Self {
        let shell_env = Arc::new(environments::ShellEnvResolver::with_cache_dir(&data_dir));
        shell_env.ensure_warming_in_background();
        let history = local_history::LocalHistoryStore::new(data_dir.clone());
        let projects = projects::ProjectStore::new(data_dir.clone());
        let environments = environments::EnvironmentManager::with_shell_env(
            data_dir.clone(),
            Arc::clone(&shell_env),
        );
        let toolchains =
            toolchains::ToolchainManager::with_shell_env(data_dir.clone(), Arc::clone(&shell_env));
        let lsp_pool = lsp_host::pool::LspPool::new_managed(
            data_dir.clone(),
            lsp_host::pool::IDLE_TIMEOUT,
            environments.clone(),
        );
        let targets = target::TargetManager::with_services(
            history.clone(),
            Arc::clone(&lsp_pool),
            environments.clone(),
        );
        let dap = dap::DapManager::with_environments(data_dir.clone(), environments.clone());
        // Files a terminal, an agent or git wrote: the language servers don't watch
        // the disk, so a file closed in the editor stayed as they first read it.
        let fs_watch = fs_watch::FsWatchRegistry::new();
        let pool = Arc::downgrade(&lsp_pool);
        fs_watch.on_files_changed(Arc::new(move |paths| {
            if let Some(pool) = pool.upgrade() {
                pool.notify_watched_files(paths);
            }
        }));
        Self {
            targets,
            toolchains,
            environments,
            dap,
            collab: collab::CollabHub::new(),
            plugins: plugins::IdePluginRegistry::new(data_dir.clone()),
            history,
            projects,
            security: Arc::new(otto_security::SecurityScans::new(
                &data_dir.join("toolchains"),
            )),
            review: std::sync::OnceLock::new(),
            lsp_pool,
            db_watch: db_watch::DbWatchRegistry::new(),
            watches: db_watch::WatchRegistry::new(),
            fs_watch,
            netbridge: netbridge::NetBridgeManager::new(data_dir.clone()),
            notebooks: notebooks::NotebookManager::new(),
            data_dir,
        }
    }

    /// The daemon's one Security Review client (created on first use).
    pub fn review_client(
        &self,
        pool: &DbPool,
        secrets: &Arc<dyn SecretStore>,
    ) -> Arc<otto_security::review::SecurityClient> {
        self.review
            .get_or_init(|| {
                Arc::new(otto_security::review::SecurityClient::new(
                    pool.clone(),
                    secrets.clone(),
                    self.data_dir.clone(),
                ))
            })
            .clone()
    }

    /// Live root PIDs of active local IDE runs and DAP debug sessions, used by
    /// [`db_watch::DbWatchRegistry`] to discover in-process `miniredis` servers.
    pub fn active_local_pids(&self) -> Vec<u32> {
        let mut pids = self.environments.active_local_pids();
        pids.extend(self.dap.active_local_pids());
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    /// What a daemon restart ends here (the restart dialog): running runs and
    /// dev servers, and debug sessions that are still alive.
    pub fn restart_impact(&self) -> Vec<otto_core::restart::ImpactItem> {
        use otto_core::restart::ImpactItem;
        let debug = self
            .dap
            .list_sessions()
            .into_iter()
            .filter(|s| {
                !matches!(
                    s.state,
                    types::IdeDebugState::Terminated | types::IdeDebugState::Error
                )
            })
            .map(|s| s.title)
            .collect();
        let runs = self.environments.running_titles();
        vec![
            ImpactItem::named(
                false,
                "ide_runs",
                ("IDE run or dev server", "IDE runs and dev servers"),
                runs,
            ),
            ImpactItem::named(
                false,
                "debug_sessions",
                ("debug session", "debug sessions"),
                debug,
            ),
        ]
    }

    pub fn authorize_debug_session(&self, user: &User, debug_id: &str) -> Result<()> {
        self.dap.authorize_session(user, debug_id)
    }

    /// `user` may use debug session `debug_id` and it is still running.
    pub fn live_debug_session(&self, user: &User, debug_id: &str) -> bool {
        use types::IdeDebugState::{Error, Terminated};
        self.authorize_debug_session(user, debug_id).is_ok()
            && (self.dap.get_session(debug_id))
                .is_ok_and(|s| !matches!(s.state, Terminated | Error))
    }

    pub fn filter_debug_sessions(
        &self,
        user: &User,
        sessions: Vec<types::IdeDebugSessionSnapshot>,
    ) -> Vec<types::IdeDebugSessionSnapshot> {
        self.dap.filter_sessions_for_user(user, sessions)
    }

    /// Gracefully terminate all active IDE runs, DAP debuggers, pooled LSP servers,
    /// network bridges and build helpers on daemon shutdown.
    ///
    /// The host gives this a few seconds. Pooled servers go first (synchronous,
    /// instant), then runs, debug sessions and bridges stop concurrently so a
    /// debug session that is still booting cannot use up the slot and leave
    /// bridge children behind. Helper process groups (builds, `before_launch`)
    /// are killed last, after their owners had the chance to stop them.
    pub async fn shutdown(&self) {
        self.security.shutdown().await;
        self.lsp_pool.shutdown();
        tokio::join!(
            self.environments.shutdown(),
            self.dap.shutdown(),
            self.netbridge.shutdown(),
        );
        proc_group::kill_all_helper_groups();
    }
}

/// Protected `/ide/*` REST & SSE routes (nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn IdeCtx>) -> Router {
    http::api_router(ctx)
}

/// Public capability-token `/ide/collab/guest/*` routes (nested under `/api/v1`).
pub fn public_router(ctx: Arc<dyn IdeCtx>) -> Router {
    http::public_router(ctx)
}
