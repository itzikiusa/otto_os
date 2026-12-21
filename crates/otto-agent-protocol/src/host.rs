//! What the runtime needs from the daemon: the workspace, the PTY path's
//! safety pipeline, and the event bus. [`SessionManagerHost`] is the
//! production implementation; tests supply their own.

use std::sync::Arc;

use otto_core::agent_runtime::{RuntimeAccessMode, RuntimeEvent, RuntimeProvider, RuntimeSession};
use otto_core::domain::{Session, SessionKind, SessionStatus, Workspace};
use otto_core::event::Event;
use otto_core::{Id, Result};
use otto_sessions::SessionManager;
use otto_state::WorkspacesRepo;

use crate::driver::{LaunchSpec, McpDelivery, McpServerDef};

#[async_trait::async_trait]
pub trait RuntimeHost: Send + Sync + 'static {
    async fn workspace(&self, id: &Id) -> Result<Workspace>;

    /// Whether the child will be Seatbelt-confined (drivers relax the
    /// provider's own nested sandbox accordingly).
    async fn sandboxed(&self, session: &RuntimeSession) -> bool;

    /// Apply the PTY sessions' safety pipeline to `spec` in place: cwd
    /// refusal, folder trust, MCP, context provisioning, Seatbelt wrap. An
    /// error refuses the spawn. Must move `spec.tail_args` behind the injected
    /// context flags (and leave `tail_args` empty). MCP follows `mcp`:
    /// `Launcher` applies it to `spec`; `Protocol` returns the servers for
    /// the driver's handshake.
    async fn prepare_spawn(
        &self,
        ws: &Workspace,
        session: &RuntimeSession,
        spec: &mut LaunchSpec,
        mcp: McpDelivery,
    ) -> Result<Vec<McpServerDef>>;

    /// The MCP servers the spawn just prepared for `session` gave its agent,
    /// and the enabled ones it could not take with why (its thread's server
    /// list). Empty by default (tests).
    fn mcp_status(
        &self,
        _session: &RuntimeSession,
    ) -> Vec<otto_core::agent_runtime::McpServerStatus> {
        Vec::new()
    }

    /// The child of `session` is gone (exited, stopped, closed): revoke what
    /// its spawn minted (the `otto` MCP credential). Best-effort.
    async fn retire(&self, _session: &RuntimeSession) {}

    /// Whether the spawn just prepared for `session` brought up a network
    /// profile. Its tunnels end with the daemon, so such a child is not
    /// held across a restart: it respawns (resumes) with fresh tunnels.
    fn network_profile_active(&self, _session: &RuntimeSession) -> bool {
        false
    }

    /// The access mode a new session starts in when the request names none —
    /// the default terminal sessions follow.
    fn default_access_mode(&self) -> RuntimeAccessMode {
        RuntimeAccessMode::ApprovalRequired
    }

    /// Resolve a custom provider slug (e.g. `"claudework"`) to its underlying
    /// structured [`RuntimeProvider`] when enabled in `ProviderRegistry`.
    fn resolve_custom_provider(&self, _slug: &str) -> Option<RuntimeProvider> {
        None
    }

    /// Model-specific effort check before persisting a Codex selection.
    /// Test drivers without a model catalog accept the wire vocabulary.
    async fn codex_takes_effort(
        &self,
        _owner: &Id,
        _account: Option<&str>,
        _model: &str,
        _effort: &str,
    ) -> Result<bool> {
        Ok(true)
    }

    /// The providers a thread's agent may delegate to (`SubagentTarget`).
    /// Unit-test hosts: none.
    async fn subagent_targets(&self) -> Vec<otto_core::agent_runtime::SubagentTarget> {
        Vec::new()
    }

    /// Whether a thread's first prompt carries the delegation rules
    /// (`runtime::delegation`). Off for unit-test hosts.
    fn teaches_delegation(&self) -> bool {
        false
    }

    /// Whether `slug` (built-in or custom) is enabled in `ProviderRegistry`.
    /// Defaults to `true` for unit tests without a registry.
    fn is_provider_enabled(&self, _slug: &str) -> bool {
        true
    }

    /// Workspace text sharing is limited to built-in providers. A custom
    /// command can reuse a built-in name or implement the same protocol.
    fn builtin_context_target(&self, _slug: &str) -> bool {
        false
    }

    /// Resolved custom `CLAUDE_CONFIG_DIR` for a Claude-family provider `slug`
    /// (including wrapper-script / `~/.zshrc` alias inference).
    fn claude_config_dir_for(&self, _slug: &str) -> Option<std::path::PathBuf> {
        None
    }

    /// Whether session persistence across daemon restarts is enabled.
    async fn session_persistence_enabled(&self) -> bool {
        true
    }

    /// Dynamic open sub-threads limit per linked group (interactive and
    /// workflow step threads). Defaults to [`crate::runtime::MAX_LINKED_OPEN`].
    async fn max_linked_open(&self) -> usize {
        crate::runtime::MAX_LINKED_OPEN
    }

    /// Dynamic agent-to-agent message limit per linked group before pausing
    /// (`0` = unlimited). Defaults to [`crate::runtime::AGENT_HOPS_MAX`].
    async fn max_agent_hops(&self) -> u32 {
        crate::runtime::AGENT_HOPS_MAX
    }

    /// Confine an agent-requested `cwd` for linked peer creation to
    /// `ws.root_path`, the calling thread's own `caller_cwd`, or (on
    /// `SessionManagerHost`) registered workspace repos / git worktrees.
    /// Returns `Error::Forbidden` for any path outside those roots.
    async fn check_agent_cwd(
        &self,
        ws: &Workspace,
        _caller_id: &Id,
        caller_cwd: &str,
        cwd: Option<&str>,
    ) -> Result<()> {
        check_agent_cwd_basic(ws, caller_cwd, cwd)
    }

    /// Workspace IDs `user_id` may view in a single query (`None` for hosts
    /// without a workspace listing, so callers fall back to `roles().check()`).
    async fn viewable_workspace_ids(&self, _user_id: &Id) -> Option<std::collections::HashSet<Id>> {
        None
    }

    /// Deliver one event to WebSocket clients (owner / admin / root).
    fn publish(&self, session: &RuntimeSession, event: Arc<RuntimeEvent>);

    /// The machine place for a spawn about to happen: claims the
    /// pre-admitted `permit_key`, else (a gated source) reserves one at once.
    /// Never waits. Held until [`Self::register_runtime`] returned.
    fn admit_spawn(&self, _session: &RuntimeSession, _permit_key: Option<String>) -> Box<dyn Send> {
        Box::new(())
    }

    /// Count a spawned (or adopted) agent process until `exit` closes.
    async fn register_runtime(
        &self,
        _session: &RuntimeSession,
        _pid: Option<u32>,
        _exit: tokio::sync::watch::Receiver<Option<i32>>,
    ) {
    }

    /// Memory pressure is critical: an engine thread opens no sub-thread.
    async fn memory_critical(&self) -> bool {
        false
    }

    /// Thread `session` began waiting on its person (`Some(what)`: what its
    /// approval, question or secret request asks) or stopped waiting
    /// (`None`) — once per waiting episode (`runtime/attention.rs`; never
    /// for a background thread). Production raises / settles the "Agent
    /// needs attention" notice ([`crate::attention`]). Called under the
    /// session lock: must not block.
    fn attention(&self, _session: &RuntimeSession, _what: Option<&str>) {}

    /// Provision a reviewable isolated git worktree for a delegated subagent
    /// thread (`otto/subagent/<short_id>`). Hosts wired to `otto-git` delegate
    /// to `otto_git::worktree_ready::try_provision_delegated_worktree` (or
    /// install a [`crate::DelegatedWorktreeProvisioner`] via
    /// [`crate::AgentRuntime::set_worktree_provisioner`]).
    async fn provision_delegated_worktree(
        &self,
        req: &crate::runtime::DelegatedWorktreeRequest,
    ) -> crate::runtime::DelegatedWorktreeProvisionResult {
        crate::runtime::DelegatedWorktreeProvisionResult::Fallback {
            fallback_cwd: req.repo_path.clone(),
            code: crate::runtime::WorktreeProvisionFallbackCode::Unavailable,
            reason: "isolated worktree provisioning is not configured on this runtime host".into(),
        }
    }

    /// Best-effort rollback if creating or prompting a delegated child thread
    /// fails immediately after [`Self::provision_delegated_worktree`] succeeded.
    async fn rollback_delegated_worktree(&self, _record: &crate::runtime::DelegatedWorktreeRecord) {
    }

    /// Configured adapter CLI executables from the host's provider registry
    /// (same program & path resolution as `prepare_runtime_spawn`, OT-04.19).
    fn configured_adapter_programs(&self) -> Vec<crate::runtime::ConfiguredAdapterEntry> {
        Vec::new()
    }

    /// Configured named provider accounts owned by `owner` (OT-04.16, OT-04.17,
    /// OT-04.21, OT-04.23).
    async fn list_provider_accounts(
        &self,
        _owner: &Id,
    ) -> Vec<otto_core::provider_accounts::ProviderAccount> {
        Vec::new()
    }

    /// Persist a provider account display-name rename against the real account
    /// record (`Ok(true)` if updated, `Ok(false)` if host has no DB store; OT-04.21).
    async fn rename_provider_account(
        &self,
        _owner: &Id,
        _account_id: &str,
        _new_label: &str,
    ) -> Result<bool> {
        Ok(false)
    }

    /// Persist account retirement against the real account record (`Ok(true)` if
    /// retired, `Ok(false)` if host has no DB store; OT-04.17).
    async fn retire_provider_account(&self, _owner: &Id, _account_id: &str) -> Result<bool> {
        Ok(false)
    }

    /// Persisted scheduled tasks bound to named accounts (OT-04.16, OT-04.17).
    async fn list_persisted_scheduled_jobs(
        &self,
        _owner: &Id,
    ) -> Vec<crate::runtime::AccountBoundJob> {
        Vec::new()
    }

    /// Persist account migration on real `scheduled_tasks` rows in SQLite
    /// (`to_account_id = None` clears/pauses account binding; OT-04.17).
    async fn migrate_persisted_scheduled_jobs(
        &self,
        _from_account_id: &str,
        _to_account_id: Option<&str>,
    ) -> Result<usize> {
        Ok(0)
    }

    /// Resolve MCP server names actually configured for a specific candidate
    /// `(provider, account_id)` from its isolated profile home (OT-04.14).
    async fn account_mcp_servers(
        &self,
        _owner: &Id,
        _workspace_id: &Id,
        _provider: &str,
        _account_id: Option<&str>,
    ) -> Option<Vec<String>> {
        None
    }

    /// Read live non-secret workspace defaults and native profile settings for
    /// `(workspace_id, provider, account_id)` (OT-04.20). Returns
    /// `(workspace_defaults, native_profile_settings, profile_home, source_file)`.
    async fn read_profile_non_secret_settings(
        &self,
        _workspace_id: &Id,
        _provider: &str,
        _account_id: &str,
    ) -> Option<(
        std::collections::BTreeMap<String, String>,
        std::collections::BTreeMap<String, String>,
        String,
        String,
    )> {
        None
    }
}

/// Baseline agent `cwd` confinement used by [`RuntimeHost::check_agent_cwd`]:
/// `cwd` must be absolute, exist, and canonicalize under `ws.root_path` or
/// `caller_cwd`.
pub(crate) fn check_agent_cwd_basic(
    ws: &Workspace,
    caller_cwd: &str,
    cwd: Option<&str>,
) -> Result<()> {
    let Some(raw) = cwd.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(());
    };
    let want = std::path::Path::new(raw);
    if !want.is_absolute() {
        return Err(otto_core::Error::Forbidden(
            "an agent may only open sessions at an absolute folder".into(),
        ));
    }
    let want = std::fs::canonicalize(want).map_err(|_| {
        otto_core::Error::Forbidden(format!("an agent may not open a session in {raw}"))
    })?;
    let mut bases = vec![std::path::PathBuf::from(&ws.root_path)];
    if !caller_cwd.trim().is_empty() {
        bases.push(std::path::PathBuf::from(caller_cwd));
    }
    let allowed = bases
        .iter()
        .filter_map(|b| std::fs::canonicalize(b).ok())
        .any(|b| want.starts_with(b));
    if allowed {
        Ok(())
    } else {
        Err(otto_core::Error::Forbidden(format!(
            "an agent may only open linked threads inside the workspace or its own folder (not {raw})"
        )))
    }
}

/// The synthetic PTY-shaped [`Session`] the safety helpers read (never
/// persisted to `sessions`). Its meta carries the structured runtime driver
/// and the thread's server-owned [`RuntimeSession::meta`] — so a personal agent's
/// thread spawns confined exactly as its terminal session would (`read_only`
/// forces the Seatbelt profile and the read-only tool list, `browser` adds
/// the browser MCP, `personal_agent` binds its `otto` tools to the agent).
pub fn as_agent_session(s: &RuntimeSession) -> Session {
    let mut meta = serde_json::json!({
        "runtime": "structured",
        "runtime_driver": s.provider.as_str(),
    });
    if let Some(serde_json::Value::Object(extra)) = &s.meta {
        for (k, v) in extra {
            if k != "runtime" && k != "runtime_driver" {
                meta[k.as_str()] = v.clone();
            }
        }
    }
    Session {
        id: s.id.clone(),
        workspace_id: s.workspace_id.clone(),
        kind: SessionKind::Agent,
        provider: s.provider_slug().to_string(),
        title: s.title.clone(),
        status: SessionStatus::Running,
        cwd: s.cwd.clone(),
        provider_session_id: s.native_thread_id.clone(),
        connection_id: None,
        created_by: s.created_by.clone(),
        created_at: s.created_at,
        last_active_at: s.last_active_at,
        archived: false,
        meta,
    }
}

/// Production host: `SessionManager` for safety, the daemon bus for events.
pub struct SessionManagerHost {
    pub manager: Arc<SessionManager>,
    pub workspaces: WorkspacesRepo,
    /// Publishes on the WS streaming path (otto-server's `publish_stream`).
    pub publish: Box<dyn Fn(Event) + Send + Sync>,
    /// The "Agent needs attention" notices ([`RuntimeHost::attention`]).
    pub notices: crate::attention::AttentionNotices,
}

#[async_trait::async_trait]
impl RuntimeHost for SessionManagerHost {
    async fn workspace(&self, id: &Id) -> Result<Workspace> {
        self.workspaces.get(id).await
    }

    async fn viewable_workspace_ids(&self, user_id: &Id) -> Option<std::collections::HashSet<Id>> {
        self.workspaces
            .list_for_user(user_id)
            .await
            .ok()
            .map(|ws| ws.into_iter().map(|(w, _)| w.id).collect())
    }

    async fn sandboxed(&self, session: &RuntimeSession) -> bool {
        self.manager
            .runtime_session_sandboxed(&as_agent_session(session))
            .await
    }

    async fn prepare_spawn(
        &self,
        ws: &Workspace,
        session: &RuntimeSession,
        spec: &mut LaunchSpec,
        mcp: McpDelivery,
    ) -> Result<Vec<McpServerDef>> {
        let mut cmd = otto_pty::CommandSpec {
            program: std::mem::take(&mut spec.program),
            args: std::mem::take(&mut spec.args),
            cwd: Some(session.cwd.clone()),
            env: std::mem::take(&mut spec.env),
        };
        let tail = std::mem::take(&mut spec.tail_args);
        let delivery = match mcp {
            McpDelivery::Launcher => otto_sessions::manager::RuntimeMcpDelivery::Launcher,
            McpDelivery::Protocol => otto_sessions::manager::RuntimeMcpDelivery::Protocol,
        };
        let res = self
            .manager
            .prepare_runtime_spawn(ws, &as_agent_session(session), &mut cmd, tail, delivery)
            .await;
        spec.program = cmd.program;
        spec.args = cmd.args;
        spec.env = cmd.env;
        res.map(|servers| {
            servers
                .into_iter()
                .map(|s| McpServerDef {
                    name: s.name,
                    command: s.command,
                    args: s.args,
                    env: s.env,
                })
                .collect()
        })
    }

    async fn retire(&self, session: &RuntimeSession) {
        self.manager
            .retire_runtime_credentials(&as_agent_session(session))
            .await;
    }

    fn mcp_status(
        &self,
        session: &RuntimeSession,
    ) -> Vec<otto_core::agent_runtime::McpServerStatus> {
        self.manager.runtime_mcp_status(&session.id)
    }

    fn network_profile_active(&self, session: &RuntimeSession) -> bool {
        self.manager
            .network_status(session.id.as_str())
            .profile_id
            .is_some()
    }

    /// Full access while Settings › Providers skips permission prompts (the
    /// default) — what a terminal session launches with.
    fn default_access_mode(&self) -> RuntimeAccessMode {
        if self.manager.providers().skip_permissions() {
            RuntimeAccessMode::FullAccess
        } else {
            RuntimeAccessMode::ApprovalRequired
        }
    }

    fn resolve_custom_provider(&self, slug: &str) -> Option<RuntimeProvider> {
        self.manager.providers().runtime_provider_for(slug)
    }

    fn is_provider_enabled(&self, slug: &str) -> bool {
        self.manager.providers().is_enabled(slug)
    }

    fn builtin_context_target(&self, slug: &str) -> bool {
        matches!(slug, "gemini" | "muse")
            && self
                .manager
                .providers()
                .get(slug)
                .is_some_and(|p| !p.shell_fallback)
    }

    fn teaches_delegation(&self) -> bool {
        true
    }

    async fn codex_takes_effort(
        &self,
        owner: &Id,
        account: Option<&str>,
        model: &str,
        effort: &str,
    ) -> Result<bool> {
        use otto_sessions::provider_models as pm;
        let catalog = if let Some(id) = account {
            self.manager
                .codex_account_models(owner, &id.to_owned())
                .await?
        } else {
            pm::probe_provider_models_cached(&pm::ModelProbe::for_registry(
                self.manager.providers(),
            ))
            .await
            .remove("codex")
            .unwrap_or_default()
        };
        // Custom model IDs remain usable, but Persistent requires an
        // affirmative advertisement from this login, even for custom IDs.
        Ok(catalog.iter().find(|m| m.id == model).map_or_else(
            || !effort.eq_ignore_ascii_case("persistent"),
            |m| m.supported_efforts.iter().any(|e| e == effort),
        ))
    }

    async fn subagent_targets(&self) -> Vec<otto_core::agent_runtime::SubagentTarget> {
        use otto_sessions::provider_models as pm;
        let reg = self.manager.providers();
        let (models, _) =
            pm::probe_provider_models_cached_with_status(&pm::ModelProbe::for_registry(reg)).await;
        reg.names()
            .into_iter()
            .filter(|slug| reg.is_enabled(slug))
            .filter_map(|slug| {
                let p = reg
                    .runtime_provider_for(&slug)
                    .or_else(|| RuntimeProvider::parse(&slug))?;
                let ids = models.get(&slug).into_iter().flatten();
                Some(otto_core::agent_runtime::SubagentTarget {
                    models: ids.take(12).map(|m| m.id.clone()).collect(),
                    efforts: otto_core::agent_runtime::RuntimeCapabilities::for_provider(p).efforts,
                    provider: slug,
                })
            })
            .collect()
    }

    fn claude_config_dir_for(&self, slug: &str) -> Option<std::path::PathBuf> {
        self.manager.claude_config_dir_for(slug)
    }

    async fn session_persistence_enabled(&self) -> bool {
        self.manager.session_persistence_enabled().await
    }

    async fn max_linked_open(&self) -> usize {
        self.manager.thread_max_linked_open().await
    }

    async fn max_agent_hops(&self) -> u32 {
        self.manager.thread_max_agent_hops().await
    }

    async fn check_agent_cwd(
        &self,
        ws: &Workspace,
        caller_id: &Id,
        caller_cwd: &str,
        cwd: Option<&str>,
    ) -> Result<()> {
        if check_agent_cwd_basic(ws, caller_cwd, cwd).is_ok() {
            return Ok(());
        }
        self.manager.check_agent_cwd(ws, caller_id, cwd).await
    }

    fn attention(&self, session: &RuntimeSession, what: Option<&str>) {
        self.notices.signal(session, what);
    }

    fn admit_spawn(&self, session: &RuntimeSession, permit_key: Option<String>) -> Box<dyn Send> {
        Box::new(
            self.manager
                .admit_runtime_spawn(&as_agent_session(session), permit_key.as_deref()),
        )
    }

    async fn register_runtime(
        &self,
        session: &RuntimeSession,
        pid: Option<u32>,
        exit: tokio::sync::watch::Receiver<Option<i32>>,
    ) {
        self.manager
            .register_runtime_child(&as_agent_session(session), pid, exit)
            .await;
    }

    async fn memory_critical(&self) -> bool {
        self.manager.memory_pressure_critical().await
    }

    fn publish(&self, session: &RuntimeSession, event: Arc<RuntimeEvent>) {
        (self.publish)(Event::AgentRuntimeEvent {
            workspace_id: session.workspace_id.clone(),
            session_id: session.id.clone(),
            owner_id: session.created_by.clone(),
            event,
        });
    }

    fn configured_adapter_programs(&self) -> Vec<crate::runtime::ConfiguredAdapterEntry> {
        let reg = self.manager.providers();
        let mut out = Vec::new();
        for (slug, spec) in reg.enabled_specs() {
            let Some(provider) = reg
                .runtime_provider_for(&slug)
                .or_else(|| RuntimeProvider::parse(&slug))
            else {
                continue;
            };
            let program = reg
                .program_for(&slug)
                .or_else(|| (!spec.cmd.trim().is_empty()).then(|| spec.cmd.clone()))
                .or_else(|| reg.resolved_family_program(&reg.cli_family(&slug)));
            out.push(crate::runtime::ConfiguredAdapterEntry {
                provider,
                adapter_id: slug,
                account_id: None,
                configured_program: program,
            });
        }
        out
    }
}

/// Extract non-secret key-value settings and MCP server names from a JSON
/// settings file (`settings.json`, `.claude/settings.json`, `.mcp.json`).
fn parse_json_profile_file(
    path: &std::path::Path,
    settings_out: &mut std::collections::BTreeMap<String, String>,
    mcp_out: &mut Vec<String>,
) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    for (k, v) in &map {
        if k == "mcpServers" || k == "mcp_servers" {
            if let Some(obj) = v.as_object() {
                for name in obj.keys() {
                    if !mcp_out.contains(name) {
                        mcp_out.push(name.clone());
                    }
                }
            }
            continue;
        }
        match v {
            serde_json::Value::String(s) => {
                settings_out.insert(k.clone(), s.clone());
            }
            serde_json::Value::Bool(b) => {
                settings_out.insert(k.clone(), b.to_string());
            }
            serde_json::Value::Number(n) => {
                settings_out.insert(k.clone(), n.to_string());
            }
            _ => {}
        }
    }
    true
}

/// Extract simple non-secret key-value settings and `[mcp_servers.<name>]`
/// sections from a TOML config file (`config.toml`, `.codex/config.toml`).
fn parse_toml_profile_file(
    path: &std::path::Path,
    settings_out: &mut std::collections::BTreeMap<String, String>,
    mcp_out: &mut Vec<String>,
) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let mut section = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_string();
            if let Some(rest) = section.strip_prefix("mcp_servers.") {
                let name = rest
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .trim_matches('"')
                    .trim();
                if !name.is_empty() && !mcp_out.contains(&name.to_string()) {
                    mcp_out.push(name.to_string());
                }
            }
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let val = v
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
            if !key.is_empty() && !val.is_empty() {
                let full_key = if section.is_empty() {
                    key.to_string()
                } else {
                    format!("{section}.{key}")
                };
                settings_out.insert(full_key, val);
            }
        }
    }
    true
}

/// Read isolated profile home settings & MCP servers for `account_id` under `data_dir`.
pub(crate) fn read_isolated_profile_files(
    data_dir: &std::path::Path,
    provider: &str,
    account_id: &str,
) -> (
    std::collections::BTreeMap<String, String>,
    Vec<String>,
    std::path::PathBuf,
    String,
) {
    let accounts_root = data_dir.join("provider-accounts");
    let home = otto_sessions::accounts::account_home(&accounts_root, &account_id.to_string())
        .unwrap_or_else(|_| accounts_root.join(account_id));
    let mut settings = std::collections::BTreeMap::new();
    let mut mcp_servers = Vec::new();
    let mut source_file = String::new();

    let json_candidates = [
        home.join("settings.json"),
        home.join(".claude").join("settings.json"),
        home.join(".mcp.json"),
        home.join(".claude.json"),
    ];
    for candidate in &json_candidates {
        if parse_json_profile_file(candidate, &mut settings, &mut mcp_servers)
            && source_file.is_empty()
        {
            source_file = candidate.to_string_lossy().into_owned();
        }
    }
    let toml_candidates = [
        home.join("config.toml"),
        home.join(".codex").join("config.toml"),
    ];
    for candidate in &toml_candidates {
        if parse_toml_profile_file(candidate, &mut settings, &mut mcp_servers)
            && source_file.is_empty()
        {
            source_file = candidate.to_string_lossy().into_owned();
        }
    }
    if source_file.is_empty() {
        source_file = match provider {
            "codex" => home.join("config.toml").to_string_lossy().into_owned(),
            _ => home.join("settings.json").to_string_lossy().into_owned(),
        };
    }
    (settings, mcp_servers, home, source_file)
}

/// Production daemon host wrapping [`SessionManagerHost`] with live SQLite and
/// data-dir access so governance routes read and persist real accounts,
/// scheduled tasks, native profile overrides, and per-account MCP configs
/// without altering [`SessionManagerHost`]'s public struct layout.
pub(crate) struct DaemonHost {
    pub inner: SessionManagerHost,
    pub pool: otto_state::DbPool,
    pub data_dir: std::path::PathBuf,
}

#[async_trait::async_trait]
impl RuntimeHost for DaemonHost {
    async fn workspace(&self, id: &Id) -> Result<Workspace> {
        self.inner.workspace(id).await
    }
    async fn sandboxed(&self, session: &RuntimeSession) -> bool {
        self.inner.sandboxed(session).await
    }
    async fn prepare_spawn(
        &self,
        ws: &Workspace,
        session: &RuntimeSession,
        spec: &mut LaunchSpec,
        mcp: McpDelivery,
    ) -> Result<Vec<McpServerDef>> {
        self.inner.prepare_spawn(ws, session, spec, mcp).await
    }
    fn mcp_status(
        &self,
        session: &RuntimeSession,
    ) -> Vec<otto_core::agent_runtime::McpServerStatus> {
        self.inner.mcp_status(session)
    }
    async fn retire(&self, session: &RuntimeSession) {
        self.inner.retire(session).await;
    }
    fn network_profile_active(&self, session: &RuntimeSession) -> bool {
        self.inner.network_profile_active(session)
    }
    fn default_access_mode(&self) -> RuntimeAccessMode {
        self.inner.default_access_mode()
    }
    fn resolve_custom_provider(&self, slug: &str) -> Option<RuntimeProvider> {
        self.inner.resolve_custom_provider(slug)
    }
    async fn codex_takes_effort(
        &self,
        owner: &Id,
        account: Option<&str>,
        model: &str,
        effort: &str,
    ) -> Result<bool> {
        self.inner
            .codex_takes_effort(owner, account, model, effort)
            .await
    }
    async fn subagent_targets(&self) -> Vec<otto_core::agent_runtime::SubagentTarget> {
        self.inner.subagent_targets().await
    }
    fn teaches_delegation(&self) -> bool {
        self.inner.teaches_delegation()
    }
    fn is_provider_enabled(&self, slug: &str) -> bool {
        self.inner.is_provider_enabled(slug)
    }
    fn builtin_context_target(&self, slug: &str) -> bool {
        self.inner.builtin_context_target(slug)
    }
    fn claude_config_dir_for(&self, slug: &str) -> Option<std::path::PathBuf> {
        self.inner.claude_config_dir_for(slug)
    }
    async fn session_persistence_enabled(&self) -> bool {
        self.inner.session_persistence_enabled().await
    }
    async fn max_linked_open(&self) -> usize {
        self.inner.max_linked_open().await
    }
    async fn max_agent_hops(&self) -> u32 {
        self.inner.max_agent_hops().await
    }
    async fn check_agent_cwd(
        &self,
        ws: &Workspace,
        caller_id: &Id,
        caller_cwd: &str,
        cwd: Option<&str>,
    ) -> Result<()> {
        self.inner
            .check_agent_cwd(ws, caller_id, caller_cwd, cwd)
            .await
    }
    async fn viewable_workspace_ids(&self, user_id: &Id) -> Option<std::collections::HashSet<Id>> {
        self.inner.viewable_workspace_ids(user_id).await
    }
    fn publish(&self, session: &RuntimeSession, event: Arc<RuntimeEvent>) {
        self.inner.publish(session, event);
    }
    fn admit_spawn(&self, session: &RuntimeSession, permit_key: Option<String>) -> Box<dyn Send> {
        self.inner.admit_spawn(session, permit_key)
    }
    async fn register_runtime(
        &self,
        session: &RuntimeSession,
        pid: Option<u32>,
        exit: tokio::sync::watch::Receiver<Option<i32>>,
    ) {
        self.inner.register_runtime(session, pid, exit).await;
    }
    async fn memory_critical(&self) -> bool {
        self.inner.memory_critical().await
    }
    fn attention(&self, session: &RuntimeSession, what: Option<&str>) {
        self.inner.attention(session, what);
    }
    fn configured_adapter_programs(&self) -> Vec<crate::runtime::ConfiguredAdapterEntry> {
        self.inner.configured_adapter_programs()
    }

    async fn list_provider_accounts(
        &self,
        owner: &Id,
    ) -> Vec<otto_core::provider_accounts::ProviderAccount> {
        otto_state::provider_accounts::ProviderAccountsRepo::new(self.pool.clone())
            .list(owner)
            .await
            .unwrap_or_default()
    }

    async fn rename_provider_account(
        &self,
        owner: &Id,
        account_id: &str,
        new_label: &str,
    ) -> Result<bool> {
        let trimmed = new_label.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 80 {
            return Err(otto_core::Error::Invalid(
                "account label must be 1–80 characters".into(),
            ));
        }
        let res =
            sqlx::query("UPDATE provider_accounts SET label = ? WHERE id = ? AND user_id = ?")
                .bind(trimmed)
                .bind(account_id)
                .bind(owner)
                .execute(&self.pool)
                .await
                .map_err(|e| {
                    if e.as_database_error()
                        .is_some_and(|db| db.is_unique_violation())
                    {
                        otto_core::Error::Conflict(
                            "an account with this label already exists for that provider".into(),
                        )
                    } else {
                        otto_core::Error::Internal(format!("rename provider account failed: {e}"))
                    }
                })?;
        Ok(res.rows_affected() > 0)
    }

    async fn retire_provider_account(&self, owner: &Id, account_id: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM provider_accounts WHERE id = ? AND user_id = ?")
            .bind(account_id)
            .bind(owner)
            .execute(&self.pool)
            .await
            .map_err(|e| {
                otto_core::Error::Internal(format!("retire provider account failed: {e}"))
            })?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_persisted_scheduled_jobs(
        &self,
        owner: &Id,
    ) -> Vec<crate::runtime::AccountBoundJob> {
        use sqlx::Row as _;
        let visible = self.inner.viewable_workspace_ids(owner).await;
        let Ok(rows) = sqlx::query(
            "SELECT id, workspace_id, name, provider, schedule, destination, next_run_at FROM scheduled_tasks",
        )
        .fetch_all(&self.pool)
        .await
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for row in rows {
            let id: String = row.get("id");
            let workspace_id: String = row.get("workspace_id");
            if let Some(ref allowed) = visible {
                if !allowed.contains(&workspace_id) {
                    continue;
                }
            }
            let name: String = row.get("name");
            let provider: String = row.get("provider");
            let schedule_raw: String = row.get("schedule");
            let dest_raw: String = row.get("destination");
            let next_run_at: Option<String> = row.get("next_run_at");
            let sched_val: serde_json::Value =
                serde_json::from_str(&schedule_raw).unwrap_or(serde_json::Value::Null);
            let dest_val: serde_json::Value =
                serde_json::from_str(&dest_raw).unwrap_or(serde_json::Value::Null);
            let acct = sched_val
                .get("account_id")
                .and_then(|v| v.as_str())
                .or_else(|| dest_val.get("account_id").and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(account_id) = acct else {
                continue;
            };
            let next_run_at_ms = next_run_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis());
            out.push(crate::runtime::AccountBoundJob {
                job_id: id,
                title: name,
                kind: crate::runtime::JobKind::ScheduledTask,
                provider,
                account_id: account_id.to_string(),
                account_alias: None,
                workspace_id,
                next_run_at_ms,
                migrated_from_account_id: sched_val
                    .get("migrated_from_account_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
            });
        }
        out
    }

    async fn migrate_persisted_scheduled_jobs(
        &self,
        from_account_id: &str,
        to_account_id: Option<&str>,
    ) -> Result<usize> {
        use sqlx::Row as _;
        let rows = sqlx::query("SELECT id, schedule FROM scheduled_tasks")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| otto_core::Error::Internal(format!("read scheduled_tasks: {e}")))?;
        let mut updated = 0usize;
        for row in rows {
            let id: String = row.get("id");
            let schedule_raw: String = row.get("schedule");
            let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&schedule_raw) else {
                continue;
            };
            let matches = val
                .get("account_id")
                .and_then(|v| v.as_str())
                .is_some_and(|a| a == from_account_id);
            if !matches {
                continue;
            }
            if let Some(obj) = val.as_object_mut() {
                if let Some(target) = to_account_id.map(str::trim).filter(|s| !s.is_empty()) {
                    obj.insert("account_id".into(), serde_json::json!(target));
                    obj.insert(
                        "migrated_from_account_id".into(),
                        serde_json::json!(from_account_id),
                    );
                } else {
                    obj.remove("account_id");
                }
            }
            let encoded = serde_json::to_string(&val).unwrap_or(schedule_raw);
            let _ = sqlx::query("UPDATE scheduled_tasks SET schedule = ? WHERE id = ?")
                .bind(encoded)
                .bind(&id)
                .execute(&self.pool)
                .await;
            updated += 1;
        }
        Ok(updated)
    }

    async fn account_mcp_servers(
        &self,
        _owner: &Id,
        _workspace_id: &Id,
        provider: &str,
        account_id: Option<&str>,
    ) -> Option<Vec<String>> {
        let acct = account_id?.trim();
        if acct.is_empty() {
            return None;
        }
        let (_, mcp_servers, _, _) = read_isolated_profile_files(&self.data_dir, provider, acct);
        Some(mcp_servers)
    }

    async fn read_profile_non_secret_settings(
        &self,
        workspace_id: &Id,
        provider: &str,
        account_id: &str,
    ) -> Option<(
        std::collections::BTreeMap<String, String>,
        std::collections::BTreeMap<String, String>,
        String,
        String,
    )> {
        use sqlx::Row as _;
        let mut ws_defaults = std::collections::BTreeMap::new();
        // Collect workspace-level defaults from persisted settings and provider registry.
        ws_defaults.insert(
            "access_mode".into(),
            match self.inner.default_access_mode() {
                RuntimeAccessMode::FullAccess => "full-access",
                RuntimeAccessMode::AutoAcceptEdits => "auto-accept-edits",
                RuntimeAccessMode::ApprovalRequired => "approval-required",
            }
            .to_string(),
        );
        if let Ok(rows) = sqlx::query(
            "SELECT key, value FROM settings WHERE key LIKE 'default_%' OR key LIKE ? OR key = 'providers'",
        )
        .bind(format!("workspace:{workspace_id}:%"))
        .fetch_all(&self.pool)
        .await
        {
            for row in rows {
                let k: String = row.get("key");
                let v: String = row.get("value");
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&v) {
                    if let Some(s) = parsed.as_str() {
                        ws_defaults.insert(k, s.to_string());
                    } else if let Some(b) = parsed.as_bool() {
                        ws_defaults.insert(k, b.to_string());
                    } else if let Some(obj) = parsed.as_object() {
                        if let Some(prov_obj) = obj.get(provider).and_then(|x| x.as_object()) {
                            for (pk, pv) in prov_obj {
                                if let Some(s) = pv.as_str() {
                                    ws_defaults.insert(pk.clone(), s.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        let (profile_settings, _, home, source_file) =
            read_isolated_profile_files(&self.data_dir, provider, account_id);
        Some((
            ws_defaults,
            profile_settings,
            home.to_string_lossy().into_owned(),
            source_file,
        ))
    }
}
