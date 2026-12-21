//! The module routers' ctx-trait impls on [`ServerCtx`] and the PTY-backed
//! connection [`Spawner`].

use super::*;

impl otto_sessions::SessionsCtx for ServerCtx {
    fn check_resource<'a>(
        &'a self,
        user: &'a otto_core::domain::User,
        session: &'a otto_core::domain::Session,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(crate::resource_sessions::check(self, user, session))
    }

    fn check_resources<'a>(
        &'a self,
        user: &'a otto_core::domain::User,
        sessions: Vec<otto_core::domain::Session>,
    ) -> BoxFuture<'a, Vec<otto_core::domain::Session>> {
        Box::pin(crate::resource_sessions::check_many(self, user, sessions))
    }

    fn resource_bound(&self, session: &otto_core::domain::Session) -> bool {
        crate::resource_sessions::binding(session).is_some()
    }

    fn manager(&self) -> &Arc<SessionManager> {
        &self.manager
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
}

impl PtySpawner {
    pub(crate) async fn spawn_adhoc(
        &self,
        ws_id: &Id,
        user_id: &Id,
        provider: &str,
        spec: CommandSpec,
        title: String,
        meta: Option<serde_json::Value>,
    ) -> Result<Session> {
        let ws = self.workspaces.get(ws_id).await?;
        let req = CreateSessionReq {
            kind: SessionKind::Connection,
            provider: Some(provider.to_string()),
            title: Some(title),
            cwd: None,
            connection_id: None,
            model: None,
            meta,
        };
        self.manager.create(&ws, user_id, req, Some(spec)).await
    }
}

impl otto_phone::PhoneCtx for ServerCtx {
    fn active_sessions_for_device(
        &self,
        user_id: &Id,
        device_id: &Id,
    ) -> BoxFuture<'_, Vec<otto_phone::mobile_ops::AffectedSessionPreview>> {
        let ids = self.manager.device_session_ids(user_id, device_id);
        Box::pin(async move {
            ids.into_iter()
                .enumerate()
                .map(|(index, id)| {
                    // Keep potentially sensitive session titles and paths out of
                    // this preview, even if a workspace grant just changed.
                    otto_phone::mobile_ops::AffectedSessionPreview {
                        id,
                        kind: "session".into(),
                        title: format!("Terminal {}", index + 1),
                        workspace_id: None,
                    }
                })
                .collect()
        })
    }

    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn is_human(&self, auth: &otto_core::auth::AuthContext) -> bool {
        crate::ui_bridge::is_human(auth)
    }
    fn audit(&self, entry: otto_state::NewAuditEntry) -> BoxFuture<'_, ()> {
        Box::pin(ServerCtx::audit(self, entry))
    }
}

impl otto_storage::StorageCtx for ServerCtx {
    fn pool(&self) -> &otto_state::DbPool {
        &self.pool
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
    fn clickhouse(&self) -> Option<Arc<otto_usage::ClickHouse>> {
        self.usage.clickhouse()
    }
    fn audit(&self, entry: otto_state::NewAuditEntry) -> BoxFuture<'_, ()> {
        Box::pin(ServerCtx::audit(self, entry))
    }
}

impl otto_simulators::SimulatorsCtx for ServerCtx {
    fn simulators(&self) -> &Arc<otto_simulators::SimulatorsService> {
        &self.simulators
    }
}

impl otto_ide::IdeCtx for ServerCtx {
    fn scratches_home(&self) -> std::path::PathBuf {
        self.scratches_home.clone()
    }
    fn ide(&self) -> &Arc<otto_ide::IdeEngine> {
        &self.ide
    }
    fn security_scan_busy(&self) -> BoxFuture<'_, bool> {
        Box::pin(self.manager.security_scan_busy())
    }
    fn post_notice(&self, n: otto_ide::IdeNotice, streak: bool) -> BoxFuture<'_, ()> {
        let n = crate::run_notices::RunNotice {
            key: n.key,
            severity: n.severity,
            title: n.title,
            body: n.body,
            route: "ide".into(),
            workspace_id: None,
            user_id: Some(n.user_id),
        };
        Box::pin(async move {
            if streak {
                crate::run_notices::notify_failure(self, n).await
            } else {
                crate::run_notices::post(self, n).await
            }
        })
    }
    fn end_notice_streak(&self, key: &str) {
        crate::run_notices::clear_streak(key)
    }
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn otto_core::secrets::SecretStore> {
        &self.secrets
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn events(&self) -> Option<&tokio::sync::broadcast::Sender<Event>> {
        Some(&self.events)
    }
    fn resolve_ssh_connection<'a>(
        &'a self,
        user: &'a User,
        connection_id: &'a Id,
    ) -> BoxFuture<'a, Result<otto_ide::IdeSshSpec>> {
        Box::pin(async move {
            let (conn, params) = otto_connections::http::resolve_ssh_params_for(
                self,
                user,
                connection_id,
                WorkspaceRole::Editor,
                "shell",
            )
            .await?;
            if let Some(ws) = &conn.workspace_id {
                self.roles.check(user, ws, WorkspaceRole::Editor).await?;
            }
            Ok(otto_ide::IdeSshSpec {
                connection_id: conn.id,
                name: conn.name,
                host: params.host,
                port: params.port,
                user: params.user.unwrap_or_default(),
                identity_file: params.identity_file,
                proxy_jump: params.jump,
                environment: Some(conn.environment.as_str().to_string()),
            })
        })
    }
    fn authorize_local_target<'a>(
        &'a self,
        user: &'a User,
        spec: &'a otto_ide::types::IdeTargetSpec,
        write: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let has_root = if write {
                otto_core::auth::root_authority(user)
            } else {
                user.is_root
            };
            if has_root || spec.kind != otto_ide::types::IdeTargetKind::Local {
                return Ok(());
            }
            let raw_root = spec.root.trim();
            if raw_root.is_empty() {
                return Err(Error::Invalid("target root must not be empty".into()));
            }
            let mut candidates = vec![raw_root.to_string()];
            for extra in spec.merged_extra_roots() {
                let t = extra.trim();
                if !t.is_empty() {
                    candidates.push(t.to_string());
                }
            }
            for raw in candidates {
                let expanded =
                    otto_core::paths::expand_home_strict(&raw).map_err(Error::Invalid)?;
                if !crate::lsp::ide_local_root_authorized(self, user, &expanded, write).await? {
                    return Err(Error::Forbidden(
                        "target root is not inside a workspace you have permission to access"
                            .into(),
                    ));
                }
            }
            Ok(())
        })
    }
    fn list_saved_db_targets<'a>(
        &'a self,
        user: &'a User,
    ) -> BoxFuture<'a, Result<Vec<otto_ide::db_watch::IdeSavedDbTarget>>> {
        Box::pin(async move {
            let items = self
                .db_explorer
                .list_saved_watch_targets(&self.roles, user)
                .await?;
            Ok(items
                .into_iter()
                .map(|t| otto_ide::db_watch::IdeSavedDbTarget {
                    target_kind: "saved".into(),
                    connection_id: t.connection_id,
                    name: t.name,
                    engine: map_dbviewer_engine(t.engine),
                    host: t.host,
                    port: t.port,
                    database: t.database,
                    environment: Some(t.environment),
                    local: t.local,
                })
                .collect())
        })
    }
    fn execute_db_watch_query<'a>(
        &'a self,
        user: &'a User,
        exec: otto_ide::db_watch::DbWatchQueryExec,
    ) -> BoxFuture<'a, Result<otto_ide::db_watch::DbWatchExecOutcome>> {
        // The two crates mirror one shape field for field (no shared crate).
        // Stream via bytes instead of building an intermediate serde_json::Value DOM.
        fn convert<T: serde::Serialize, U: serde::de::DeserializeOwned>(v: T) -> Result<U> {
            let bytes = serde_json::to_vec(&v)?;
            Ok(serde_json::from_slice(&bytes)?)
        }
        Box::pin(async move {
            let req = convert(exec)?;
            let res = self.db_explorer.execute_watch_query(&self.roles, user, req);
            convert(res.await?)
        })
    }

    fn resolve_k8s_cluster<'a>(
        &'a self,
        user: &'a otto_core::domain::User,
        cluster_id: &'a otto_core::Id,
        namespace: Option<&'a str>,
    ) -> otto_core::auth::BoxFuture<'a, Result<otto_ide::netbridge::IdeK8sSpec>> {
        Box::pin(async move {
            let cluster = otto_k8s::clusters::Clusters::new(self)
                .get(cluster_id)
                .await?;
            let ns = namespace
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    cluster
                        .default_namespace
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("default")
                .to_ascii_lowercase();
            otto_k8s::access::check(&self.pool, user, cluster_id, "exec", Some(&ns)).await?;
            let policy = otto_state::resource_access::ResourceAccessRepo::new(self.pool.clone())
                .get_policy(otto_core::access::ResourceKind::K8sCluster, cluster_id)
                .await?;
            if policy.mode == otto_core::access::AccessMode::Legacy
                && otto_state::GrantsRepo::new(self.pool.clone())
                    .capability_of(user, otto_core::domain::Feature::Kubernetes)
                    .await?
                    < otto_core::domain::Capability::Edit
            {
                return Err(otto_core::Error::Forbidden(
                    "Kubernetes Edit grant required to open cluster network bridge".into(),
                ));
            }
            let allow_cross_namespace =
                otto_k8s::access::allowed(&self.pool, user, cluster_id, "exec", None).await?;
            let cluster_env = serde_json::to_value(&cluster).ok().and_then(|v| {
                v.get("environment")
                    .and_then(|e| e.as_str())
                    .map(str::to_string)
            });
            let k = otto_k8s::clusters::kubectl_for(self, &cluster).await?;
            Ok(otto_ide::netbridge::IdeK8sSpec {
                cluster_id: cluster.id,
                cluster_name: cluster.name,
                environment: cluster_env,
                namespace: ns,
                allow_cross_namespace,
                kubectl_program: k.program,
                kubectl_query_args: k.base,
                kubectl_base_args: k.base_stream,
                kubectl_env: k.env,
            })
        })
    }
}

fn map_dbviewer_engine(e: otto_dbviewer::Engine) -> otto_ide::db_watch::IdeDbEngine {
    match e {
        otto_dbviewer::Engine::Mysql => otto_ide::db_watch::IdeDbEngine::Mysql,
        otto_dbviewer::Engine::Postgres => otto_ide::db_watch::IdeDbEngine::Postgres,
        otto_dbviewer::Engine::Mongodb => otto_ide::db_watch::IdeDbEngine::Mongodb,
        otto_dbviewer::Engine::Redis => otto_ide::db_watch::IdeDbEngine::Redis,
        otto_dbviewer::Engine::Clickhouse => otto_ide::db_watch::IdeDbEngine::Clickhouse,
    }
}

impl otto_aws::AwsCtx for ServerCtx {
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn otto_core::secrets::SecretStore> {
        &self.secrets
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<otto_core::event::Event> {
        &self.events
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        &self.spawner
    }
}

#[async_trait::async_trait]
impl otto_flows::FlowsCtx for ServerCtx {
    fn flows(&self) -> &Arc<otto_flows::FlowsService> {
        &self.flows
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn git(&self) -> Option<&dyn otto_git::GitCtx> {
        Some(self)
    }
    async fn run_api_check(
        &self,
        user: &otto_core::domain::User,
        wid: &otto_core::Id,
        flow_run: &otto_core::Id,
        collection: &str,
        automation: &str,
        automation_id: Option<&otto_core::Id>,
        requests: &[otto_core::api::ApiPlannedRequest],
        base_url: &str,
    ) -> otto_core::Result<otto_core::api::ApiAutomationRun> {
        use otto_apiclient::engine::{run_planned, ApiClientCtx};
        use otto_core::domain::{Capability, Feature};
        // The run writes a collection, requests and an automation.
        let grants = otto_state::GrantsRepo::new(self.pool.clone());
        if grants.capability_of(user, Feature::ApiClient).await? < Capability::Edit {
            return Err(otto_core::Error::Forbidden(
                "API Client edit access is required to run an api check".into(),
            ));
        }
        let (ctx, actor) = (self.clone_arc(), &user.id);
        Ok(run_planned(
            ctx,
            wid,
            actor,
            flow_run,
            collection,
            automation,
            automation_id,
            requests,
            base_url,
        )
        .await?)
    }
}

/// The Security Review's daemon side for otto-flows (which keeps no
/// otto-security dependency): the job (D1–D10) and the agents' test cases run
/// in otto-ide's `http::security_targets`, through the daemon's one client.
pub struct SecurityReviewHost {
    pub pool: otto_state::DbPool,
    pub data_dir: std::path::PathBuf,
    pub ide: Arc<otto_ide::IdeEngine>,
    pub secrets: Arc<dyn otto_core::secrets::SecretStore>,
}

/// The run's `(target, primary, secondary)` ids.
fn picks(cfg: &SecurityRunConfig) -> Vec<(String, Option<String>, Option<String>)> {
    (cfg.targets.iter())
        .map(|t| (t.target_id.clone(), t.primary.clone(), t.secondary.clone()))
        .collect()
}

impl SecurityReviewHost {
    async fn load(
        &self,
        workspace: &str,
        cfg: &otto_flows::SecurityRunConfig,
    ) -> otto_core::Result<Vec<(SecTarget, Vec<SecProfile>)>> {
        otto_ide::http::security_targets::run_targets(&self.pool, workspace, &picks(cfg)).await
    }
}

type SecTarget = otto_ide::otto_security::review::targets::SecurityTarget;
type SecProfile = otto_ide::otto_security::review::profiles::SecurityProfile;
use otto_flows::{security::ScanReport, types::ThreadFlowRun, SecurityRunConfig};
use otto_ide::http::security_targets::{review_job, review_targets};

#[async_trait::async_trait]
impl otto_flows::SecurityHost for SecurityReviewHost {
    async fn admit(
        &self,
        ws: &otto_core::Id,
        cfg: &SecurityRunConfig,
    ) -> otto_core::Result<(String, Vec<String>)> {
        let loaded = self.load(ws, cfg).await?;
        Ok(otto_ide::http::security_targets::admission(&loaded))
    }

    async fn targets(
        &self,
        run: &ThreadFlowRun,
        cfg: &SecurityRunConfig,
    ) -> otto_core::Result<serde_json::Value> {
        let loaded = self.load(&run.workspace_id, cfg).await?;
        Ok(otto_ide::http::security_targets::agent_view(&loaded))
    }

    async fn scan(
        &self,
        run: &ThreadFlowRun,
        cfg: &SecurityRunConfig,
        cancel: &otto_core::cancel_signal::CancelSignal,
    ) -> otto_core::Result<ScanReport> {
        let loaded = review_targets(&self.pool, &run.workspace_id, &picks(cfg)).await?;
        let repos = if cfg.repos.is_empty() {
            vec![run.cwd.clone()]
        } else {
            cfg.repos.clone()
        };
        let roots: Vec<_> = repos.into_iter().map(std::path::PathBuf::from).collect();
        let client = self.ide.review_client(&self.pool, &self.secrets);
        let (scans, checks) = (&self.ide.security, &cfg.checks);
        let job = review_job(scans, &client, &run.id, &loaded, checks, &roots, cancel).await;
        Ok(serde_json::from_value(job)?)
    }

    async fn run_cases(
        &self,
        run: &ThreadFlowRun,
        cfg: &SecurityRunConfig,
        caller: &otto_core::Id,
        cases: serde_json::Value,
    ) -> otto_core::Result<serde_json::Value> {
        let loaded = review_targets(&self.pool, &run.workspace_id, &picks(cfg)).await?;
        let client = self.ide.review_client(&self.pool, &self.secrets);
        otto_ide::http::security_targets::run_cases(&client, &run.id, caller, &loaded, cases).await
    }

    async fn request(&self, run: &otto_core::Id, id: &str) -> otto_core::Result<serde_json::Value> {
        let log = otto_ide::otto_security::review::log::find(&self.data_dir, run, id).await?;
        let record = log.ok_or_else(|| otto_core::Error::NotFound("request".into()))?;
        Ok(serde_json::to_value(record)?)
    }
}

impl otto_agent_protocol::RuntimeCtx for ServerCtx {
    fn agent_runtime(&self) -> &otto_agent_protocol::AgentRuntime {
        &self.agent_runtime
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn is_human(&self, auth: &otto_core::auth::AuthContext) -> bool {
        crate::ui_bridge::is_human(auth)
    }
}

impl otto_k8s::K8sCtx for ServerCtx {
    fn refresh_eks<'a>(
        &'a self,
        user: &'a otto_core::domain::User,
        cluster: &'a otto_state::K8sCluster,
    ) -> otto_k8s::BoxFut<'a, otto_core::Result<otto_state::K8sCluster>> {
        Box::pin(otto_aws::eks::refresh_kubeconfig(self, user, cluster))
    }
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn otto_core::secrets::SecretStore> {
        &self.secrets
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<otto_core::event::Event> {
        &self.events
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        &self.spawner
    }
    fn monitor_sink(&self) -> Option<Arc<dyn otto_k8s::MonitorSink>> {
        Some(Arc::new(UsageSink(self.usage.clone())))
    }
}

impl otto_containers::ContainersCtx for ServerCtx {
    fn containers(&self) -> &Arc<otto_containers::ContainersService> {
        &self.containers
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        &self.spawner
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
}

impl otto_jenkins::JenkinsCtx for ServerCtx {
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn otto_core::secrets::SecretStore> {
        &self.secrets
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
}

impl otto_gha::GhaCtx for ServerCtx {
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn otto_core::secrets::SecretStore> {
        &self.secrets
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
}

impl otto_argocd::ArgoCdCtx for ServerCtx {
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn otto_core::secrets::SecretStore> {
        &self.secrets
    }
}

/// `otto_k8s::MonitorSink` over the embedded ClickHouse usage engine.
pub(crate) struct UsageSink(Arc<otto_usage::UsageEngine>);

impl otto_k8s::MonitorSink for UsageSink {
    fn available(&self) -> bool {
        self.0.available()
    }
    fn exec<'a>(&'a self, sql: &'a str) -> otto_k8s::BoxFut<'a, otto_core::Result<()>> {
        Box::pin(async move { self.0.exec_sql(sql).await })
    }
    fn insert_ndjson<'a>(
        &'a self,
        table: &'a str,
        ndjson: &'a str,
    ) -> otto_k8s::BoxFut<'a, otto_core::Result<()>> {
        Box::pin(async move { self.0.insert_ndjson(table, ndjson).await })
    }
    fn query_rows<'a>(
        &'a self,
        sql: &'a str,
    ) -> otto_k8s::BoxFut<'a, otto_core::Result<Vec<serde_json::Value>>> {
        Box::pin(async move { self.0.query_rows(sql).await })
    }
}

impl otto_connections::ConnectionsCtx for ServerCtx {
    fn connections(&self) -> &Arc<ConnectionsService> {
        &self.connections
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        &self.spawner
    }
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn grant_cache(&self) -> Option<otto_state::GrantCache> {
        self.auth_cache.grant_cache()
    }
    fn warm_api_tunnel<'a>(
        &'a self,
        id: &'a Id,
        actor: &'a Id,
        expected: &'a serde_json::Value,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<()>> {
        Box::pin(async move {
            otto_apiclient::engine::warm_saved_tunnel(self, id, actor, expected)
                .await
                .map_err(|_| {
                    otto_core::Error::Upstream(
                        "API tunnel unavailable. Check the saved SSH route and shell access."
                            .into(),
                    )
                })
        })
    }
    fn db_tester(&self) -> Option<Arc<dyn otto_connections::DbTester>> {
        Some(Arc::new(DbViewerTester {
            db: Arc::clone(&self.db_explorer),
        }))
    }
}

/// Bridges `DbTester` (from `otto-connections`) to `DbViewerService::test`,
/// so `POST /connections/{id}/test` on a DB-kind connection reuses the warm
/// SSH tunnel cache (`ssh -L` local forward cached per connection id) instead
/// of spawning a fresh `ssh -J` child per probe.
pub(crate) struct DbViewerTester {
    pub(crate) db: Arc<otto_dbviewer::DbViewerService>,
}

impl otto_connections::DbTester for DbViewerTester {
    fn test_db_connection<'a>(
        &'a self,
        id: &'a Id,
        user_id: &'a Id,
    ) -> BoxFuture<'a, Result<otto_core::api::TestConnectionResp>> {
        Box::pin(async move {
            let r = self.db.test(id, user_id).await?;
            Ok(otto_core::api::TestConnectionResp {
                ok: r.ok,
                latency_ms: r.latency_ms,
                // Include the server version in the message when the probe
                // succeeds (the CLI path's message is just "ok" with no detail).
                message: if r.ok {
                    r.server_version
                        .map(|v| format!("ok — {v}"))
                        .unwrap_or(r.message)
                } else {
                    r.message
                },
                // Driver-backed probes never pass a secret through argv.
                warn_argv: false,
                // The SSH key-permission warning is filled by the `test_connection`
                // handler (it has the Connection + covers both this cached-tunnel
                // path and the CLI path uniformly), so leave it None here.
                warn_key_perms: None,
                // A tunnel failure's fix hint is already part of `message`
                // (otto-ssh diagnoses it); drivers report their own text.
                hint: None,
            })
        })
    }

    fn forget_secret(&self, secret_ref: &str) {
        self.db.forget_secret(secret_ref);
    }
}

impl otto_dbviewer::DbViewerCtx for ServerCtx {
    fn db(&self) -> &Arc<otto_dbviewer::DbViewerService> {
        &self.db_explorer
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn pool(&self) -> Option<otto_state::DbPool> {
        Some(self.pool.clone())
    }
    fn grant_cache(&self) -> Option<otto_state::GrantCache> {
        self.auth_cache.grant_cache()
    }
    fn drafter(&self) -> Option<std::sync::Arc<dyn otto_dbviewer::nl::SqlDrafter>> {
        // Wire the verified NL→SQL loop to the real agent/LLM via the same
        // one-shot orchestrator path the commit-/PR-draft endpoints use. The
        // planner turn needs no repo files (it's grounded by the schema
        // summary), so a neutral temp dir is the working directory.
        Some(std::sync::Arc::new(crate::db_drafter::AgentSqlDrafter {
            orchestrator: std::sync::Arc::clone(&self.orchestrator),
            cwd: std::env::temp_dir().to_string_lossy().to_string(),
        }))
    }
    fn on_confirmed_write(
        &self,
        user: &otto_core::domain::User,
        conn: &otto_core::domain::Connection,
        statement: &str,
    ) {
        // The audit write is async + best-effort; the route must not block on
        // it, so spawn a detached task off a cheap ctx clone.
        let ctx = self.clone();
        let user_id = user.id.clone();
        let conn_name = conn.name.clone();
        let environment = conn.environment.as_str().to_string();
        // Keep a bounded statement preview (audit detail, not a query log).
        let preview: String = statement.chars().take(512).collect();
        otto_core::supervise::spawn_boxed(async move {
            ctx.audit(otto_state::NewAuditEntry {
                user_id: Some(user_id),
                action: "db.write_confirmed".into(),
                target: Some(conn_name),
                detail: Some(serde_json::json!({
                    "environment": environment,
                    "statement": preview,
                })),
                ip: None,
            })
            .await;
        });
    }
    fn on_mcp_activity<'a>(
        &'a self,
        auth: Option<&'a otto_core::auth::AuthContext>,
        conn: &'a otto_core::domain::Connection,
        ev: otto_dbviewer::McpDbEvent,
    ) -> BoxFuture<'a, ()> {
        let manager = Arc::clone(&self.manager);
        let events = self.events.clone();
        let agent_sid = auth.and_then(|a| crate::feature_guard::agent_session_of(a).cloned());
        let conn_id = conn.id.clone();
        let conn_ws = conn.workspace_id.clone();
        Box::pin(async move {
            let (ws_id, session_id, session_title) = match agent_sid {
                Some(sid) => match manager.get(&sid).await {
                    Ok(s) => (Some(s.workspace_id), Some(s.id), Some(s.title)),
                    Err(_) => (conn_ws, Some(sid), None),
                },
                None => (conn_ws, None, None),
            };
            let Some(workspace_id) = ws_id else {
                return;
            };
            let _ = events.send(otto_core::event::Event::DbMcpActivity {
                workspace_id,
                connection_id: conn_id,
                session_id,
                session_title,
                activity_id: ev.activity_id,
                tool: ev.tool.to_string(),
                sql: ev.sql,
                node: ev.node,
                status: ev.status.to_string(),
                row_count: ev.row_count,
                duration_ms: ev.duration_ms,
                columns: ev.columns,
                rows_preview: ev.rows_preview,
                error: ev.error,
                ts: chrono::Utc::now().to_rfc3339(),
            });
        })
    }
}

impl otto_brokers::BrokersCtx for ServerCtx {
    fn brokers(&self) -> &Arc<otto_brokers::BrokersService> {
        &self.brokers
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn pool(&self) -> Option<otto_state::DbPool> {
        // Lets the global-cluster branch consult the caller's `Database` grant
        // instead of falling back to root-only.
        Some(self.pool.clone())
    }
}

impl otto_mcp::McpCtx for ServerCtx {
    fn mcp(&self) -> &Arc<otto_mcp::McpService> {
        &self.mcp
    }
    fn mcp_pool(&self) -> &otto_state::DbPool {
        &self.pool
    }
    fn mcp_secrets(&self) -> &Arc<dyn otto_core::secrets::SecretStore> {
        &self.secrets
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
}

#[async_trait::async_trait]
impl otto_git::GitCtx for ServerCtx {
    fn store(&self) -> &GitStore {
        &self.git_store
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<Event> {
        &self.events
    }

    async fn cleanup_base_branch(&self, repo_id: &Id) -> Option<String> {
        let settings = otto_state::SettingsRepo::new(self.pool.clone());
        match settings.get(&cleanup_base_key(repo_id)).await {
            Ok(Some(v)) => v.as_str().map(str::to_string).filter(|s| !s.is_empty()),
            _ => None,
        }
    }

    async fn set_cleanup_base_branch(
        &self,
        repo_id: &Id,
        base: Option<String>,
    ) -> otto_core::Result<()> {
        let settings = otto_state::SettingsRepo::new(self.pool.clone());
        let key = cleanup_base_key(repo_id);
        match base.map(|b| b.trim().to_string()).filter(|b| !b.is_empty()) {
            Some(b) => settings.put(&key, &serde_json::Value::String(b)).await,
            None => settings.delete(&key).await,
        }
    }
    fn worktree_files_changed(&self, paths: Vec<std::path::PathBuf>) {
        self.ide.lsp_pool.notify_watched_files(&paths);
    }
}

/// Settings key holding one repo's cleanup base branch override (drives the
/// "safe to delete (merged)" branch indicators). `None`/absent = detected default.
pub(crate) fn cleanup_base_key(repo_id: &Id) -> String {
    format!("cleanup_base:{repo_id}")
}

impl otto_issues::IssuesCtx for ServerCtx {
    fn issues(&self) -> &IssuesRepo {
        &self.issues_store
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
}

impl otto_channels::ChannelsCtx for ServerCtx {
    fn slack_api_base(&self) -> String {
        self.outbound.slack_api_base()
    }
    fn integrations(&self) -> &IntegrationsRepo {
        &self.integrations_store
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
}

impl otto_improve::ImproveCtx for ServerCtx {
    fn engine(&self) -> &Arc<otto_improve::ImprovementEngine> {
        &self.improve_engine
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
}

impl otto_context::ContextCtx for ServerCtx {
    fn context_session<'a>(
        &'a self,
        user: &'a User,
        sid: &'a Id,
    ) -> BoxFuture<'a, Result<Session>> {
        Box::pin(async move {
            // PTYs and structured threads use separate stores. Only a missing
            // PTY is grounds to try the runtime, never a failed lookup or ACL.
            let session = match self.manager.get(sid).await {
                Ok(session) => session,
                Err(Error::NotFound(_)) => self.agent_runtime.get(sid).await?.into_session(),
                Err(err) => return Err(err),
            };
            crate::resource_sessions::check(self, user, &session).await?;
            Ok(session)
        })
    }

    fn workspace_vault_roots<'a>(
        &'a self,
        ws_id: &'a Id,
    ) -> BoxFuture<'a, Vec<std::path::PathBuf>> {
        Box::pin(async move {
            // VaultEngine::list is global. Never attach another workspace's
            // registered roots to the current context.
            self.vault
                .list(ws_id)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|v| &v.ws_id == ws_id)
                .map(|v| std::path::PathBuf::from(v.root_path))
                .collect()
        })
    }

    fn memories(&self) -> Option<otto_state::MemoriesRepo> {
        Self::context_memories(&self.pool)
    }
    fn library(&self) -> &otto_context::Library {
        &self.context_library
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
}

impl otto_product::ProductCtx for ServerCtx {
    fn product(&self) -> &Arc<otto_product::ProductService> {
        &self.product
    }
    fn product_repo(&self) -> &otto_state::ProductRepo {
        &self.product_repo
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn attachments_root(&self) -> Option<std::path::PathBuf> {
        Some(self.data_dir.join(otto_product::media::ATTACH_ROOT))
    }
    fn mockup_scratch_root(&self) -> Option<std::path::PathBuf> {
        Some(self.data_dir.join(crate::mockup_assist::SCRATCH_ROOT))
    }
    fn attachment_repo(&self) -> Option<&otto_state::ProductAttachmentRepo> {
        Some(&self.attachment_repo)
    }
    fn workspace_root<'a>(
        &'a self,
        ws: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move { self.workspaces.get(ws).await.ok().map(|w| w.root_path) })
    }
    fn stop_story_agents<'a>(
        &'a self,
        story_id: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            // Rewrite / test-generation / plan sessions have no agent row:
            // trip their story-keyed cancel flags (so recovery does not
            // respawn) and kill every live session attributed to the story.
            // (Killed last, after the analysis agents' flags are tripped too.)
            otto_product::run::signal_story_cancels(&self.product_agent_cancels, story_id);
            let analyses = self
                .product_repo
                .list_analyses(story_id)
                .await
                .unwrap_or_default();
            for a in analyses {
                let agents = self
                    .product_repo
                    .list_analysis_agents(&a.id)
                    .await
                    .unwrap_or_default();
                for ag in agents {
                    if !matches!(ag.status.as_str(), "running" | "waiting" | "pending") {
                        continue;
                    }
                    otto_product::run::signal_cancel(&self.product_agent_cancels, &ag.id);
                    if let Some(sid) = ag.session_id.as_ref() {
                        let _ = self.manager.kill_session(sid).await;
                    }
                }
            }
            if let Ok(story) = self.product_repo.get_story(story_id).await {
                // Legacy studio metadata used top-level story_id; analysis and
                // plan sessions use work.story_id. Both belong to this story.
                for key in ["work.story_id", "story_id"] {
                    let live = self
                        .manager
                        .list_live_by_meta(&story.workspace_id, None, key, story_id)
                        .await
                        .unwrap_or_default();
                    for session in live {
                        let _ = self.manager.kill_session(&session.id).await;
                    }
                }
            }
        })
    }
}

impl otto_memory::MemoryCtx for ServerCtx {
    fn memory(&self) -> &Arc<otto_memory::MemoryService> {
        &self.memory
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
}

impl otto_vault::VaultCtx for ServerCtx {
    fn vault(&self) -> &Arc<otto_vault::VaultEngine> {
        &self.vault
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
}

impl otto_canvas::CanvasCtx for ServerCtx {
    fn canvas_repo(&self) -> &otto_state::CanvasRepo {
        &self.canvas_repo
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
}

impl otto_canvas::CanvasAssistCtx for ServerCtx {
    fn workspaces(&self) -> &otto_state::WorkspacesRepo {
        &self.workspaces
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<otto_core::event::Event> {
        &self.events
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
    fn resolve_provider<'a>(
        &'a self,
        ws: Option<&'a otto_core::domain::Workspace>,
        requested: Option<&'a str>,
    ) -> BoxFuture<'a, otto_core::Result<String>> {
        Box::pin(ServerCtx::resolve_provider(self, ws, requested))
    }
    fn ensure_trusted(&self, provider: &str, cwd: &str) {
        otto_sessions::trust::ensure_trusted(provider, cwd);
    }
    fn ensure_trusted_scratch(&self, provider: &str, root: &std::path::Path, cwd: &str) {
        otto_sessions::trust::ensure_trusted_scratch(provider, root, cwd);
    }
    fn sessions(&self) -> &Arc<otto_sessions::SessionManager> {
        &self.manager
    }
}

impl otto_insights::InsightsCtx for ServerCtx {
    fn library(&self) -> &otto_context::Library {
        &self.context_library
    }
    fn manager(&self) -> &Arc<otto_sessions::SessionManager> {
        &self.manager
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<otto_core::event::Event> {
        &self.events
    }
    fn workspaces(&self) -> &otto_state::WorkspacesRepo {
        &self.workspaces
    }
    fn resolve_provider<'a>(
        &'a self,
        ws: Option<&'a otto_core::domain::Workspace>,
        requested: Option<&'a str>,
    ) -> BoxFuture<'a, otto_core::Result<String>> {
        Box::pin(ServerCtx::resolve_provider(self, ws, requested))
    }
    fn submit_prompt<'a>(&'a self, sid: &'a otto_core::Id, prompt: &'a str) -> BoxFuture<'a, bool> {
        // The one locked submit (paste → Enter → re-Enter under the session's
        // submit lock, re-Enter covering a TUI that ate the first Enter).
        Box::pin(self.manager.submit_prompt(
            sid,
            prompt,
            otto_sessions::submit::SubmitOpts::default(),
        ))
    }
}

impl otto_design::DesignCtx for ServerCtx {
    /// A per-request handle over the shared pool, `<data>/design` and the
    /// event bus — no ServerCtx field, so the test harnesses that build a
    /// literal ServerCtx are unaffected.
    fn design(&self) -> otto_design::DesignService {
        crate::design_hall::service(self)
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn validate_content(&self, format: &str, bytes: &[u8]) -> otto_core::Result<()> {
        crate::design_hall::validate_content(format, bytes)
    }
}

impl otto_media::MediaCtx for ServerCtx {
    fn media(&self) -> &Arc<otto_media::MediaService> {
        &self.media
    }
    fn design(&self) -> otto_design::DesignService {
        crate::design_hall::service(self)
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn workspaces(&self) -> &otto_state::WorkspacesRepo {
        &self.workspaces
    }
    fn production_planner<'a>(
        &'a self,
        ws: &'a otto_core::domain::Workspace,
        user: &'a otto_core::domain::User,
        pick: &'a otto_media::productions::AgentPick,
    ) -> BoxFuture<'a, otto_core::Result<Arc<dyn otto_media::productions::ProductionPlanner>>> {
        Box::pin(async move {
            if otto_core::e2e::isolated() {
                return Ok(Arc::new(otto_media::productions::e2e::FixedPlanner)
                    as Arc<dyn otto_media::productions::ProductionPlanner>);
            }
            let provider =
                ServerCtx::resolve_provider(self, Some(ws), pick.provider.as_deref()).await?;
            let (ws, user, m) = (ws.clone(), user.clone(), self.manager.clone());
            otto_media::productions::agent::agent_planner(
                m,
                ws,
                user,
                provider,
                pick,
                &self.data_dir,
            )
            .await
        })
    }
}

impl otto_design_assist::DesignAssistCtx for ServerCtx {
    fn events(&self) -> &tokio::sync::broadcast::Sender<otto_core::event::Event> {
        &self.events
    }
    fn workspaces(&self) -> &otto_state::WorkspacesRepo {
        &self.workspaces
    }
    fn product_repo(&self) -> &otto_state::ProductRepo {
        &self.product_repo
    }
    fn improve_engine(&self) -> &Arc<otto_improve::ImprovementEngine> {
        &self.improve_engine
    }
    fn memory(&self) -> &Arc<otto_memory::MemoryService> {
        &self.memory
    }
    fn resolve_provider_or_fallback<'a>(
        &'a self,
        ws: Option<&'a otto_core::domain::Workspace>,
        requested: Option<&'a str>,
        site: &'static str,
    ) -> BoxFuture<'a, String> {
        Box::pin(ServerCtx::resolve_provider_or_fallback(
            self, ws, requested, site,
        ))
    }
    fn sessions(&self) -> &Arc<otto_sessions::SessionManager> {
        &self.manager
    }
}

// ---------------------------------------------------------------------------
// Connection spawner: ConnectionsService -> SessionManager bridge
// ---------------------------------------------------------------------------

/// Spawns connection sessions through the [`SessionManager`], writing the
/// profile's first command into the PTY shortly after connect.
pub struct PtySpawner {
    pub manager: Arc<SessionManager>,
    pub workspaces: WorkspacesRepo,
    pub pool: otto_state::DbPool,
}

impl Spawner for PtySpawner {
    fn spawn_connection<'a>(
        &'a self,
        ws_id: &'a Id,
        user_id: &'a Id,
        conn: &'a Connection,
        spec: CommandSpec,
        first_command: Option<String>,
        title: Option<String>,
    ) -> BoxFuture<'a, Result<Session>> {
        Box::pin(async move {
            let ws = self.workspaces.get(ws_id).await?;
            let req = CreateSessionReq {
                kind: SessionKind::Connection,
                provider: Some(conn.kind.as_str().to_string()),
                title: title.or_else(|| Some(conn.name.clone())),
                cwd: None,
                connection_id: Some(conn.id.clone()),
                model: None,
                meta: None,
            };
            let session = self.manager.create(&ws, user_id, req, Some(spec)).await?;

            if let Some(cmd) = first_command {
                let (manager, session_id, user_id, pool) = (
                    Arc::clone(&self.manager),
                    session.id.clone(),
                    user_id.clone(),
                    self.pool.clone(),
                );
                let (has_out, pty_rx) = manager
                    .live_handle(&session_id)
                    .map(|h| (!h.scrollback(4).is_empty(), h.subscribe()))
                    .unzip();
                otto_core::supervise::spawn_boxed(async move {
                    otto_connections::service::wait_for_first_command_ready(
                        has_out.unwrap_or(false),
                        pty_rx,
                    )
                    .await;
                    let result: Result<()> = async {
                        let current = manager.get(&session_id).await?;
                        input_user(&pool, &user_id, &current).await?;
                        manager
                            .human_input(
                                &session_id,
                                &user_id,
                                false,
                                true,
                                format!("{cmd}\n").as_bytes(),
                            )
                            .await
                    }
                    .await;
                    if let Err(e) = result {
                        tracing::warn!(session = %session_id, "first_command denied or failed: {e}");
                    }
                });
            }
            Ok(session)
        })
    }

    fn spawn_command<'a>(
        &'a self,
        ws_id: &'a Id,
        user_id: &'a Id,
        provider: &'a str,
        spec: CommandSpec,
        title: String,
        meta: Option<serde_json::Value>,
    ) -> BoxFuture<'a, Result<Session>> {
        Box::pin(self.spawn_adhoc(ws_id, user_id, provider, spec, title, meta))
    }
}

// ---------------------------------------------------------------------------
// Orchestrator routes (contract #23, #24)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod context_session_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use otto_core::agent_runtime::{RuntimeAccessMode, RuntimeProvider};
    use otto_core::auth::{AuthContext, AuthUser};
    use serde_json::json;
    use tower::ServiceExt;

    async fn request(
        app: &Router,
        auth: &AuthContext,
        path: &str,
        body: Option<&Value>,
    ) -> StatusCode {
        let req = Request::builder()
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(path)
            .extension(AuthUser(auth.effective_user.clone()))
            .extension(auth.clone())
            .header("content-type", "application/json")
            .body(Body::from(body.map(Value::to_string).unwrap_or_default()))
            .unwrap();
        app.clone().oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn session_context_requires_owner_workspace_role_and_agent_binding() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = crate::test_support::mem_pool().await;
        let ctx = Arc::new(ServerCtx::for_tests(&pool, tmp.path()).await);
        let users = otto_state::UsersRepo::new(pool.clone());
        let alice = users.create("alice", "x", "Alice", false).await.unwrap();
        let bob = users.create("bob", "x", "Bob", false).await.unwrap();
        let cwd = tmp.path().to_string_lossy().into_owned();
        let a = ctx.workspaces.create("a", &cwd, &alice.id).await.unwrap();
        let b = ctx
            .workspaces
            .create("b", &format!("{cwd}/b"), &alice.id)
            .await
            .unwrap();
        for ws in [&a, &b] {
            ctx.workspaces
                .set_member(&ws.id, &bob.id, WorkspaceRole::Admin)
                .await
                .unwrap();
        }
        let pty = otto_state::SessionsRepo::new(pool)
            .create(otto_state::NewSession {
                workspace_id: a.id.clone(),
                created_by: alice.id.clone(),
                kind: SessionKind::Agent,
                provider: "claude".into(),
                title: "pty".into(),
                cwd,
                provider_session_id: None,
                connection_id: None,
                meta: json!({}),
            })
            .await
            .unwrap();
        let thread = ctx
            .agent_runtime
            .repo()
            .create(otto_state::NewRuntimeSession {
                id: otto_core::new_id(),
                workspace_id: b.id.clone(),
                created_by: alice.id.clone(),
                provider: RuntimeProvider::Claude,
                title: "thread".into(),
                cwd: b.root_path.clone(),
                model: None,
                access_mode: RuntimeAccessMode::FullAccess,
                parent_id: None,
                meta: None,
            })
            .await
            .unwrap()
            .session;
        let app = otto_context::router(ctx.clone());
        let owner = AuthContext::automation(&alice, "test");
        let other = AuthContext::automation(&bob, "test");
        let mut impersonating = owner.clone();
        impersonating.real_user = bob;
        let tracker = otto_context::global_decision_tracker();
        for (ws, wrong_ws, sid, other_sid) in
            [(&a, &b, &pty.id, &thread.id), (&b, &a, &thread.id, &pty.id)]
        {
            let base = format!("/workspaces/{}/context", ws.id);
            let path = format!("{base}/sessions/{sid}");
            let wrong = format!("/workspaces/{}/context/sessions/{sid}", wrong_ws.id);
            // Both users hold Admin, which still grants ordinary context reads.
            assert_eq!(request(&app, &other, &base, None).await, StatusCode::OK);
            let mut agent = owner.clone();
            agent.managed_session_id = Some(other_sid.clone());
            let mut old = otto_context::config::from_settings(&ws.settings);
            old.decisions_md = "previous rule".into();
            tracker.record_launch_config(sid, &ws.id, &old);
            let pending = tracker.check_for_update(sid, ws).unwrap();
            let action = json!({"packet_id": pending.packet_id});
            let omit = json!({"sections": ["references"]});
            for (route, body) in [
                ("decision-delta/check", Some(json!({}))),
                ("decision-delta/approve", Some(action.clone())),
                ("decision-delta/defer", Some(action.clone())),
                (
                    "decision-delta/deliver-turn",
                    Some(json!({"turn_number":1})),
                ),
                ("decision-delta/history", None),
                ("omit-next-turn", Some(omit.clone())),
                ("omit-next-turn", None),
                ("render-turn", Some(json!({}))),
            ] {
                for (caller, prefix) in [(&other, &path), (&owner, &wrong), (&agent, &path)] {
                    let uri = format!("{prefix}/{route}");
                    assert_eq!(
                        request(&app, caller, &uri, body.as_ref()).await,
                        StatusCode::FORBIDDEN,
                        "{uri}"
                    );
                }
            }
            agent.managed_session_id = Some(sid.clone());
            let history = format!("{path}/decision-delta/history");
            assert_eq!(request(&app, &agent, &history, None).await, StatusCode::OK);
            let mut conflicting = agent.clone();
            conflicting.mcp_session_id = Some(other_sid.clone());
            assert_eq!(
                request(&app, &conflicting, &history, None).await,
                StatusCode::FORBIDDEN
            );
            for decision in ["approve", "defer"] {
                let uri = format!("{path}/decision-delta/{decision}");
                for caller in [&agent, &impersonating] {
                    assert_eq!(
                        request(&app, caller, &uri, Some(&action)).await,
                        StatusCode::FORBIDDEN
                    );
                }
            }
            assert_eq!(tracker.pending_update(sid), Some(pending));
            let approve = format!("{path}/decision-delta/approve");
            assert_eq!(
                request(&app, &owner, &approve, Some(&action)).await,
                StatusCode::OK
            );
            tracker.forget_session(sid);

            ctx.workspaces
                .set_member(&ws.id, &alice.id, WorkspaceRole::Viewer)
                .await
                .unwrap();
            assert_eq!(request(&app, &owner, &history, None).await, StatusCode::OK);
            assert_eq!(
                request(&app, &owner, &format!("{path}/omit-next-turn"), Some(&omit)).await,
                StatusCode::FORBIDDEN
            );
            let missing = format!("{base}/sessions/missing/decision-delta/history");
            assert_eq!(
                request(&app, &owner, &missing, None).await,
                StatusCode::NOT_FOUND
            );
            ctx.workspaces
                .set_member(&ws.id, &alice.id, WorkspaceRole::Admin)
                .await
                .unwrap();
        }
    }
}
