//! The PTY spawn's safety pipeline, applied to a structured-runtime child
//! (`otto-agent-protocol`; design `docs/features/threads-structured-runtime.md`
//! §Safety). Same helpers, same order as [`SessionManager::create`]: folder
//! refusal, trust pre-seed, context provisioning, then the Seatbelt wrap as the
//! very last step over the fully-built spec. A named provider account
//! (`meta.account_id`) and a network profile (`meta.network_profile_id`)
//! apply exactly as for a terminal session: the account's home and
//! credentials, the profile's SSH tunnels and proxy env (kept up until the
//! child is retired).

use super::*;
use otto_core::hooks::SessionSpawnContext;

/// A missing or invalid fixture is a failed spawn. Never fall back to a
/// PATH lookup or splice a custom executable into the isolated directory.
pub(super) fn isolated_program(bin: &std::path::Path, family: &str) -> Option<String> {
    // The shell and other terminal tools also use SessionKind::Agent.
    let provider = otto_core::agent_runtime::RuntimeProvider::parse(family)?;
    Some(if bin.is_absolute() {
        bin.join(provider.as_str()).to_string_lossy().into_owned()
    } else {
        "/dev/null/invalid-otto-e2e-agent".into()
    })
}

/// How a structured driver hands MCP servers to its agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeMcpDelivery {
    /// The CLI's own launcher config + flags, exactly as its PTY session gets
    /// them (`.mcp.json` / `.agents/mcp_config.json` / codex `-c`), with
    /// Claude additionally pointed at Otto's managed entries via
    /// `--mcp-config` (SDK mode doesn't prompt for project-server approval).
    Launcher,
    /// Over the protocol itself (ACP `session/new|load.mcpServers`): no file
    /// in the work tree, each server's env (its credential) travels with it.
    Protocol,
}

/// One stdio MCP server for [`RuntimeMcpDelivery::Protocol`]. `command` is
/// absolute (ACP requires it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeMcpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Per-session `claude --mcp-config` document (`<tmp>/otto-mcp/<id>.claude-mcp.json`,
/// 0600). Identity-neutral (the token rides the process env), removed with
/// the session's other credentials.
pub(super) fn claude_mcp_config_path(session_id: &Id) -> std::path::PathBuf {
    std::env::temp_dir()
        .join("otto-mcp")
        .join(format!("{session_id}.claude-mcp.json"))
}

/// `command` as an absolute path: kept when it already names a path, else
/// looked up on `$PATH` (plus Homebrew's prefixes — a launchd daemon's PATH
/// is minimal). `None` when it doesn't resolve.
fn absolute_command(command: &str) -> Option<String> {
    if command.contains('/') {
        return Some(command.to_string());
    }
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(std::path::PathBuf::from));
    dirs.into_iter()
        .map(|d| d.join(command))
        .find(|p| crate::providers::resolves_on_path(&p.to_string_lossy()))
        .map(|p| p.to_string_lossy().into_owned())
}

/// A personal agent's session (`meta.personal_agent`): otto-assistant's
/// `ensure_agent_workspace` wrote its bundle (the workspace context plus the
/// agent's persona, rules and team) just before creating it.
fn carries_persona(meta: &serde_json::Value) -> bool {
    meta.get("personal_agent")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|a| !a.is_empty())
}

/// Before viewer scoping, a first-ever Codex launch could create the only
/// copy of a rollout in a shadow home. Retain that login for an exact resume
/// only, never the old instructions. Normal symlinks to ~/.codex/sessions
/// need no fallback and must not trigger a scan of the whole history.
#[allow(clippy::disallowed_methods)] // Called on the spawn blocking pool.
fn legacy_rollout_home(
    root: &std::path::Path,
    cwd: &str,
    namespace: Option<&str>,
    native_id: &str,
) -> Option<std::path::PathBuf> {
    let scope = match namespace {
        Some(id) => root
            .join("sessions")
            .join(otto_core::paths::safe_component(id)?),
        None => root.to_path_buf(),
    };
    let home = scope
        .join("codex")
        .join(otto_transcript::roots::encode_cwd(cwd))
        .join("codex-home");
    let sessions = home.join("sessions");
    if !std::fs::symlink_metadata(&sessions).ok()?.is_dir() {
        return None;
    }
    codex_rollout_path_under(&sessions, native_id).map(|_| home)
}

/// Shared by terminal create/restart and structured launches. A Codex
/// override's expanded CODEX_HOME selects its login just as a named account
/// does. Pass that home to the provisioner so the default login's shadow
/// home cannot replace it when the workspace has context to inject.
pub(super) async fn inject(
    hook: &Arc<dyn PreSpawnHook>,
    ws: &Workspace,
    session: &Session,
    provider: &str,
    spec: &mut CommandSpec,
    account_home: Option<&std::path::Path>,
    project_context: Option<&str>,
) -> Result<()> {
    let persona = carries_persona(&session.meta);
    let configured_home = spec
        .env
        .iter()
        .rev()
        .find(|(k, _)| provider == "codex" && k == "CODEX_HOME")
        .filter(|(_, v)| !v.is_empty())
        .map(|(_, v)| std::path::PathBuf::from(v));
    let preserve_home = configured_home.is_some();
    // A personal agent's provisioned persona bundle still takes priority
    // over generic workspace context, including on a custom Codex command.
    let keep_persona = persona && account_home.is_none() && project_context.is_none();
    // Inbound channel sessions run under the daemon's root account, which
    // does not identify the person sending the message. Untrusted reviewers
    // must not receive personal notes either. Never take a user id from meta.
    let untrusted = session.meta.get("read_only").and_then(|v| v.as_bool()) == Some(true)
        && session
            .meta
            .get("project_settings")
            .and_then(|v| v.as_bool())
            == Some(false);
    let channel = session.meta.get("source").and_then(|v| v.as_str()) == Some("channel");
    let viewer = otto_core::paths::safe_component(&session.created_by)
        .filter(|id| !untrusted && !channel && id.trim() == *id)
        .map(str::to_owned);
    let mut context = SessionSpawnContext {
        workspace_id: session.workspace_id.clone(),
        viewer,
        namespace: session.id.clone(),
        provider_home: account_home
            .map(std::path::Path::to_path_buf)
            .or(configured_home),
        extra_context_md: project_context
            .filter(|_| !untrusted)
            .unwrap_or_default()
            .to_string(),
    };
    let hook = Arc::clone(hook);
    let ws = ws.clone();
    let cwd = session.cwd.clone();
    let codex = provider == "codex";
    let old_project = project_context.is_some();
    let resume = session
        .provider_session_id
        .clone()
        .filter(|id| codex && !id.is_empty() && !keep_persona && context.provider_home.is_none());
    let provider = provider.to_string();
    let mut injection = tokio::task::spawn_blocking(move || {
        if let Some(id) = resume {
            let root = std::env::var_os("OTTO_CONTEXT_ROOT")
                .filter(|root| !root.is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| otto_transcript::roots::home_dir().join(".otto/context"));
            context.provider_home = legacy_rollout_home(
                &root,
                &cwd,
                old_project.then_some(context.namespace.as_str()),
                &id,
            );
        }
        context_injection(hook.as_ref(), &ws, &cwd, &provider, keep_persona, &context)
    })
    .await
    .map_err(|_| Error::Internal("context preflight worker failed".into()))??;
    if preserve_home {
        // Persona bundles and older hooks can still supply a shadow home.
        // Named accounts are applied last and keep their normal precedence.
        injection.env.retain(|(key, _)| key != "CODEX_HOME");
    }
    if codex {
        codex_instructions::append_context(spec, injection.args);
    } else {
        spec.args.extend(injection.args);
    }
    spec.env.extend(injection.env);
    Ok(())
}

/// The context injection of a structured spawn. A persona session launches
/// on the bundle already on disk: re-materializing `(provider, cwd)` from the
/// workspace settings alone would overwrite it and start the agent without
/// its persona. With no bundle to read back it falls back to the workspace
/// context, as every other session gets.
fn context_injection(
    hook: &dyn PreSpawnHook,
    ws: &Workspace,
    cwd: &str,
    provider: &str,
    persona: bool,
    context: &SessionSpawnContext,
) -> Result<otto_core::hooks::SpawnInjection> {
    if persona {
        let kept = hook.resume_injection(cwd, provider);
        if !kept.args.is_empty() || !kept.env.is_empty() {
            return Ok(kept);
        }
    }
    hook.try_before_spawn_session(ws, cwd, provider, context)
}

/// Rewrite a structured driver's `spec` when `session.provider` resolves to a
/// custom or overridden [`crate::providers::ProviderSpec`] (e.g. `claudework` ->
/// `claude-work`). Strips PTY-only `--session-id`/`--resume` flags and strips
/// unconditional skip-permissions flags unless the structured runtime session's
/// `RuntimeAccessMode` (`FullAccess`) already requested skip-permissions.
fn apply_custom_provider_spec(
    pspec: Option<&crate::providers::ProviderSpec>,
    session: &Session,
    spec: &mut CommandSpec,
    tail_args: &[String],
) -> bool {
    let Some(pspec) = pspec.filter(|p| p.shell_fallback) else {
        return false;
    };
    let is_skip_flag = |a: &str| {
        matches!(
            a,
            "--dangerously-skip-permissions"
                | "--dangerously-bypass-approvals-and-sandbox"
                | "--yolo"
                | "--always-approve"
                | "--auto"
        )
    };
    let driver_allows_skip = spec
        .args
        .iter()
        .chain(tail_args.iter())
        .any(|a| is_skip_flag(a.as_str()));
    let driver_sets_perm_mode = spec
        .args
        .iter()
        .chain(tail_args.iter())
        .any(|a| a == "--permission-mode" || a.starts_with("--permission-mode="));
    spec.program = crate::providers::expand_template(&pspec.cmd, &session.id, &session.cwd);
    let home = otto_transcript::roots::home_dir();
    for (k, v) in &pspec.env {
        let expanded = crate::providers::expand_template(v, &session.id, &session.cwd);
        let expanded = if expanded.starts_with("~/") || expanded == "~" {
            otto_transcript::claude_config::expand_home_path(&expanded, &home)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(expanded)
        } else {
            expanded
        };
        spec.env.retain(|(ek, _)| ek != k);
        spec.env.push((k.clone(), expanded));
    }
    let mut prefix = Vec::with_capacity(pspec.args.len());
    let mut i = 0;
    while i < pspec.args.len() {
        let raw = &pspec.args[i];
        if raw == "--session-id"
            || raw == "--resume"
            || raw == "--conversation"
            || (driver_sets_perm_mode && raw == "--permission-mode")
        {
            i += 2;
            continue;
        }
        if raw.starts_with("--session-id=")
            || raw.starts_with("--resume=")
            || raw.starts_with("--conversation=")
            || (driver_sets_perm_mode && raw.starts_with("--permission-mode="))
        {
            i += 1;
            continue;
        }
        let expanded = crate::providers::expand_template(raw, &session.id, &session.cwd);
        if is_skip_flag(&expanded)
            && (!driver_allows_skip
                || driver_sets_perm_mode
                || spec.args.contains(&expanded)
                || prefix.contains(&expanded))
        {
            i += 1;
            continue;
        }
        prefix.push(expanded);
        i += 1;
    }
    if !prefix.is_empty() {
        prefix.extend(std::mem::take(&mut spec.args));
        spec.args = prefix;
    }
    true
}

/// One-shot snapshot of the `process_sandbox` setting for a single spawn,
/// avoiding duplicate SQLite reads across cwd checks, CLI flag assembly, and
/// `apply_sandbox_with`.
pub(super) enum SandboxSetting {
    Unsupported,
    Loaded(Option<serde_json::Value>),
    Error,
}

impl SandboxSetting {
    pub(super) fn is_enabled(&self) -> bool {
        match self {
            Self::Loaded(Some(cfg)) => cfg.get("enabled").and_then(|v| v.as_bool()) == Some(true),
            Self::Error => true,
            Self::Unsupported | Self::Loaded(None) => false,
        }
    }

    pub(super) fn decision(
        &self,
        kind: SessionKind,
        provider: &str,
    ) -> Option<otto_sandbox::NetworkPolicy> {
        match self {
            Self::Loaded(Some(cfg)) => sandbox_decision(cfg, kind, provider),
            _ => None,
        }
    }
}

enum GitCommonDirLookup {
    Found(std::path::PathBuf),
    NotARepo,
    Fallback,
}

/// Fast pure-Rust walk for `resolve_git_common_dir`: handles normal `.git/`
/// dirs and linked worktree / submodule `.git` files (`gitdir:` + optional
/// `commondir`) without spawning a `git` subprocess. Falls back to `git` only
/// when git env vars, bare repos, or unusual `.git` files are encountered.
fn resolve_git_common_dir_fast(cwd: &std::path::Path) -> GitCommonDirLookup {
    if std::env::var_os("GIT_DIR").is_some() || std::env::var_os("GIT_COMMON_DIR").is_some() {
        return GitCommonDirLookup::Fallback;
    }
    if !cwd.is_dir() {
        return GitCommonDirLookup::NotARepo;
    }
    let mut dir = Some(cwd);
    while let Some(cur) = dir {
        let dot_git = cur.join(".git");
        if let Ok(meta) = std::fs::metadata(&dot_git) {
            if meta.is_dir() {
                return GitCommonDirLookup::Found(
                    std::fs::canonicalize(&dot_git).unwrap_or(dot_git),
                );
            }
            if meta.is_file() {
                let Ok(contents) = std::fs::read_to_string(&dot_git) else {
                    return GitCommonDirLookup::Fallback;
                };
                let Some(raw) = contents.trim().strip_prefix("gitdir:").map(str::trim) else {
                    return GitCommonDirLookup::Fallback;
                };
                if raw.is_empty() {
                    return GitCommonDirLookup::Fallback;
                }
                let raw_path = std::path::Path::new(raw);
                let gitdir = if raw_path.is_absolute() {
                    raw_path.to_path_buf()
                } else {
                    cur.join(raw_path)
                };
                let commondir_file = gitdir.join("commondir");
                if commondir_file.is_file() {
                    let Ok(rel) = std::fs::read_to_string(&commondir_file) else {
                        return GitCommonDirLookup::Fallback;
                    };
                    let rel = rel.trim();
                    if rel.is_empty() {
                        return GitCommonDirLookup::Fallback;
                    }
                    let rel_path = std::path::Path::new(rel);
                    let common = if rel_path.is_absolute() {
                        rel_path.to_path_buf()
                    } else {
                        gitdir.join(rel_path)
                    };
                    return GitCommonDirLookup::Found(
                        std::fs::canonicalize(&common).unwrap_or(common),
                    );
                }
                if gitdir.is_dir() {
                    return GitCommonDirLookup::Found(
                        std::fs::canonicalize(&gitdir).unwrap_or(gitdir),
                    );
                }
                return GitCommonDirLookup::Fallback;
            }
            return GitCommonDirLookup::Fallback;
        }
        dir = cur.parent();
    }
    if cwd.join("HEAD").is_file() && cwd.join("objects").is_dir() {
        return GitCommonDirLookup::Fallback;
    }
    GitCommonDirLookup::NotARepo
}

/// Resolve a repo's git **common dir** (absolute, canonicalized) for `cwd`, so
/// the sandbox can grant write access to it. For a linked worktree this is the
/// main repo's `.git` (which holds the objects + the worktree's gitdir), which
/// lives OUTSIDE `cwd` — without it a sandboxed agent in a worktree couldn't
/// commit. Best-effort: `None` when `cwd` isn't a git repo.
pub(crate) async fn resolve_git_common_dir(cwd: &std::path::Path) -> Option<std::path::PathBuf> {
    let cwd_owned = cwd.to_path_buf();
    let fast = tokio::task::spawn_blocking(move || resolve_git_common_dir_fast(&cwd_owned))
        .await
        .ok()?;
    match fast {
        GitCommonDirLookup::Found(p) => return Some(p),
        GitCommonDirLookup::NotARepo => return None,
        GitCommonDirLookup::Fallback => {}
    }
    let out = otto_git_cmd::hardened_command()
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--git-common-dir"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        return None;
    }
    let p = std::path::Path::new(&s);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    tokio::task::spawn_blocking(move || std::fs::canonicalize(&abs).unwrap_or(abs))
        .await
        .ok()
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn wrap_process_sandbox(
    spec: &mut CommandSpec,
    cwd: std::path::PathBuf,
    home: std::path::PathBuf,
    data_dir: std::path::PathBuf,
    account_home: Option<std::path::PathBuf>,
    custom_homes: Vec<std::path::PathBuf>,
    session_id: Id,
    mcp_prefix: String,
    network: otto_sandbox::NetworkPolicy,
    forced: bool,
) {
    let gitdir = resolve_git_common_dir(&cwd).await;
    let program = spec.program.clone();
    let args = spec.args.clone();
    let res = tokio::task::spawn_blocking(move || {
        let mut extra: Vec<std::path::PathBuf> = Vec::new();
        if let Some(g) = gitdir {
            extra.push(g);
        }
        if let Some(ah) = account_home {
            extra.push(ah);
        }
        let mut policy = sandbox_policy(&cwd, &home, &data_dir, &extra, network, forced);
        for dir in custom_homes {
            policy = policy.allow_provider_home_safe(&dir, &home, &data_dir, forced);
        }
        let mut own = vec![format!("{session_id}.")];
        if !forced {
            own.push(mcp_prefix);
        }
        policy = policy.private_dir(&std::env::temp_dir().join("otto-mcp"), &own);
        let cache = agent_cache_dir(&session_id);
        otto_sandbox::seed_agent_cache(&cache, &home, |k| std::env::var(k).ok());
        let cache_env = otto_sandbox::agent_cache_env(&cache);
        let (wrapped_prog, wrapped_args) = policy.wrap(&program, &args);
        (wrapped_prog, wrapped_args, cache_env)
    })
    .await;
    if let Ok((wrapped_prog, wrapped_args, cache_env)) = res {
        spec.env.extend(cache_env);
        spec.program = wrapped_prog;
        spec.args = wrapped_args;
    }
}

impl SessionManager {
    /// Resolve the account through its owner, just as at spawn. Never probe
    /// the default CLI's home when the named login has no cache.
    pub async fn codex_account_models(
        &self,
        owner: &Id,
        id: &Id,
    ) -> Result<Vec<otto_core::api::ProviderModelOption>> {
        Ok(self.codex_account_catalog(owner, id).await?.0)
    }

    /// Read the profile cache and its timestamp from the same file handle.
    pub async fn codex_account_catalog(
        &self,
        owner: &Id,
        id: &Id,
    ) -> Result<(
        Vec<otto_core::api::ProviderModelOption>,
        Option<std::time::SystemTime>,
    )> {
        let (repo, root) = self
            .provider_accounts
            .as_ref()
            .ok_or_else(|| Error::Invalid("provider account support is unavailable".into()))?;
        let account = repo.get(owner, id).await?;
        if account.provider != "codex" {
            return Err(Error::Invalid("expected a Codex account".into()));
        }
        let home = crate::accounts::account_home(root, &account.id)?;
        Ok(crate::provider_models::account_codex_models(home).await)
    }

    pub(super) async fn load_process_sandbox(&self) -> SandboxSetting {
        if !otto_sandbox::is_supported() {
            return SandboxSetting::Unsupported;
        }
        let Some(sr) = &self.settings else {
            return SandboxSetting::Loaded(None);
        };
        match sr.get("process_sandbox").await {
            Ok(cfg) => SandboxSetting::Loaded(cfg),
            Err(_) => SandboxSetting::Error,
        }
    }

    /// Prepare `spec` (the runtime driver's launch command) for spawning as
    /// agent session `session` in `ws`. `tail_args` go after the context
    /// hook's injected flags (e.g. `agent stdio` for `grok`). `session` is a synthetic, never
    /// persisted [`Session`] (`kind = Agent`) carrying the runtime session's
    /// id, provider, cwd, owner and meta — exactly the fields the PTY path's
    /// helpers read.
    ///
    /// MCP (`delivery`): Otto's `otto` tool server (when the workspace has it
    /// on — a fresh per-session token each spawn) and the workspace's enabled
    /// user servers, the same set a terminal session gets. `Launcher` applies
    /// them to `spec` and returns nothing; `Protocol` returns them for the
    /// driver's handshake.
    ///
    /// Errors: the cwd is refused (`/`, `$HOME` while confined, the data dir —
    /// [`Self::check_session_cwd`]); the daemon is shutting down; the named
    /// account is unknown, someone else's or another provider's; the network
    /// profile is not usable (another workspace's, archived, its connection
    /// refused) — never a silent fallback to the default account or a direct
    /// connection.
    pub async fn prepare_runtime_spawn(
        &self,
        ws: &Workspace,
        session: &Session,
        spec: &mut CommandSpec,
        tail_args: Vec<String>,
        delivery: RuntimeMcpDelivery,
    ) -> Result<Vec<RuntimeMcpServer>> {
        self.refuse_while_shutting_down()?;
        if session.kind != SessionKind::Agent {
            return Err(Error::Invalid("runtime sessions are agent sessions".into()));
        }
        if ws.id != session.workspace_id {
            return Err(Error::Forbidden("runtime workspace mismatch".into()));
        }
        // As for PTY restart, use the registered spec even when disabled for
        // new sessions. A removed alias must never run the default CLI, and
        // an edited alias cannot resume a conversation on a different wire
        // protocol. Check the same spec we'll use before any side effects.
        let custom_spec = self.providers.get(&session.provider);
        if custom_spec.is_none()
            && otto_core::agent_runtime::RuntimeProvider::parse(&session.provider).is_none()
        {
            return Err(Error::Invalid(format!(
                "unknown provider '{}'",
                session.provider
            )));
        }
        let cli_family = custom_spec
            .as_ref()
            .and_then(|s| s.model_family.clone())
            .unwrap_or_else(|| session.provider.clone());
        if let Some(driver) = session.meta.get("runtime_driver").and_then(|v| v.as_str()) {
            if driver != cli_family {
                return Err(Error::Invalid(format!(
                    "provider '{}' no longer uses the {driver} driver for this thread",
                    session.provider
                )));
            }
        }
        // Match the terminal's project binding, including workspace
        // validation, before minting credentials or starting a tunnel.
        let (account, project_context) = tokio::try_join!(
            self.resolve_account(&session.created_by, &session.provider, &session.meta),
            self.repo
                .project_context(&session.workspace_id, &session.meta),
        )?;
        let network = self.networks.prepare(session).await?;
        let read_only = session.meta.get("read_only").and_then(|v| v.as_bool()) == Some(true);
        let sandbox_cfg = if read_only {
            None
        } else {
            Some(self.load_process_sandbox().await)
        };
        let unconfined =
            !read_only && !sandbox_cfg.as_ref().is_some_and(SandboxSetting::is_enabled);
        self.check_session_cwd(ws, &session.cwd, unconfined)?;
        if let Err(e) = tokio::fs::create_dir_all(&session.cwd).await {
            tracing::warn!(session_id = %session.id, cwd = %session.cwd, error = %e, "runtime_spawn: create session cwd failed");
        }
        let shell_fallback =
            apply_custom_provider_spec(custom_spec.as_ref(), session, spec, &tail_args);
        // A named account's CLI keeps trust in its own home (as `create`).
        if account.is_none() {
            crate::trust::ensure_trusted_with_claude_dir_async(
                &cli_family,
                &session.cwd,
                self.claude_config_dir_for(&session.provider),
            )
            .await;
        }
        // MCP before the context hook — the PTY spawn's order. An untrusted
        // read-only thread (a PR's reviewer) gets no servers at all, as its
        // terminal would: no `otto`, none of the workspace's.
        let _mcp_activation = crate::mcp::activation_gate().read().await;
        let untrusted = read_only
            && session
                .meta
                .get("project_settings")
                .and_then(|v| v.as_bool())
                == Some(false);
        let protocol_mcp = match delivery {
            _ if untrusted => Vec::new(),
            RuntimeMcpDelivery::Launcher => {
                self.apply_launcher_mcp(session, spec).await;
                Vec::new()
            }
            RuntimeMcpDelivery::Protocol => self.protocol_mcp_servers(session).await,
        };
        if let Some(hook) = &self.pre_spawn_hook {
            if let Err(error) = inject(
                hook,
                ws,
                session,
                &cli_family,
                spec,
                account.as_ref().map(|(_, home)| home.as_path()),
                project_context.as_deref(),
            )
            .await
            {
                // The MCP step above may already have issued a session token.
                self.retire_credentials(session).await;
                return Err(error);
            }
        }
        // A read-only session's tool list (claude: no shell, no subagents) and
        // the extra folders it may read — what its terminal spawn adds.
        spec.args
            .extend(cli_flags::read_only_args(&cli_family, &session.meta));
        // Only Claude's stream-json mode takes `--add-dir` (an app-server or
        // an ACP agent has no such flag).
        if cli_family == "claude" {
            spec.args
                .extend(cli_flags::add_dir_args(&cli_family, &session.meta));
        }
        cli_flags::read_only_strip(&cli_family, &session.meta, &mut spec.args);
        // A subcommand that must follow the injected top-level flags (unless a
        // custom provider spec already carried it).
        if !tail_args.is_empty()
            && !spec
                .args
                .windows(tail_args.len())
                .any(|w| w == tail_args.as_slice())
        {
            spec.args.extend(tail_args);
        }
        // The PTY spawn's build budget (`manager/resources.rs`); priority and
        // admission stay with the runtime, which spawns the child itself.
        self.apply_machine_budget(session, spec).await;
        apply_flow_cli_env(&cli_family, &session.meta, spec);
        if let Some((account, home)) = &account {
            crate::accounts::apply_account(spec, account, home)?;
        }
        if let Some(network) = &network {
            let mapped: std::collections::HashSet<&str> =
                network.env.iter().map(|(k, _)| k.as_str()).collect();
            spec.env.retain(|(key, _)| !mapped.contains(key.as_str()));
            spec.env.extend(network.env.clone());
        }
        // The profile's tunnels live until this child is retired (`clear`):
        // the exit signal never fires, its sender lives as long as the
        // profile's monitor holds the receiver.
        let (exit_tx, exit_rx) = tokio::sync::watch::channel(None);
        tokio::spawn(async move { exit_tx.closed().await });
        self.networks.activate(session.id.clone(), network, exit_rx);
        // Wrap shell aliases/functions (e.g. `claude-work` in `~/.zshrc`) BEFORE
        // Seatbelt so the outer sandbox wraps the login shell cleanly.
        if shell_fallback && !crate::providers::resolves_on_path(&spec.program) {
            let (prog, wrapped_args) =
                crate::providers::shell_wrapped(&spec.program, std::mem::take(&mut spec.args));
            spec.program = prog;
            spec.args = wrapped_args;
        }
        // Last, over the fully-built spec — as `create` does.
        self.apply_sandbox_with(spec, session, sandbox_cfg.as_ref())
            .await;
        Ok(protocol_mcp)
    }

    /// [`RuntimeMcpDelivery::Launcher`]: the PTY spawn's MCP steps (Claude's
    /// `--mcp-config` included).
    async fn apply_launcher_mcp(&self, session: &Session, spec: &mut CommandSpec) {
        let otto_tools = self.maybe_enable_otto_tools(session).await;
        let codex_otto = !otto_tools.args.is_empty();
        spec.args.extend(otto_tools.args);
        spec.env.extend(otto_tools.env);
        let codex_user_args = self
            .sync_workspace_mcp(session, otto_tools.server, codex_otto)
            .await;
        spec.args.extend(codex_user_args);
    }

    /// [`RuntimeMcpDelivery::Protocol`]: `otto` + the enabled user servers,
    /// each with its own env. Best-effort — a server that can't be resolved
    /// is skipped (logged), never fails the spawn.
    async fn protocol_mcp_servers(&self, session: &Session) -> Vec<RuntimeMcpServer> {
        let mut out = Vec::new();
        let mut skipped = Vec::new();
        if let Some((_token, server)) = self.mint_otto_tools(session).await {
            out.push(RuntimeMcpServer {
                name: crate::mcp::OTTO_TOOLS_KEY.to_string(),
                command: server.command,
                args: server.args,
                env: server.env.into_iter().collect(),
            });
        }
        // A thread opted into the browser tools gets them as a PTY session does.
        if session.meta.get("browser").and_then(|v| v.as_bool()) == Some(true) {
            let (program, args) = crate::mcp::browser_command();
            if let Some(command) = absolute_command(&program) {
                out.push(RuntimeMcpServer {
                    name: crate::mcp::SERVER_KEY.to_string(),
                    command,
                    args,
                    env: Vec::new(),
                });
            }
        }
        let (users, lookup_error) = self.resolve_user_mcp_servers(session).await;
        if let Some(e) = &lookup_error {
            tracing::warn!(session = %session.id, "enabled MCP servers unavailable: {e}");
        }
        for s in users.into_iter().flatten() {
            if s.name == crate::mcp::SERVER_KEY || s.name == crate::mcp::OTTO_TOOLS_KEY {
                continue;
            }
            let Some(command) = absolute_command(&s.command) else {
                tracing::warn!(session = %session.id, server = %s.name, "MCP server command not found; skipped");
                let why = format!("its command “{}” isn’t on the daemon’s PATH", s.command);
                skipped.push(serde_json::json!({ "server": s.name, "reason": why }));
                continue;
            };
            out.push(RuntimeMcpServer {
                name: s.name,
                command,
                args: s.args,
                env: s.env.into_iter().collect(),
            });
        }
        let names: Vec<String> = out.iter().map(|s| s.name.clone()).collect();
        let otto_on = self.otto_mcp_enabled(&session.workspace_id).await;
        let family = self.cli_family(&session.provider);
        // A terminal session's project file may hold a tokenless `otto` of
        // its own: this thread gets Otto's servers here, so it comes out.
        let (fam, cwd) = (family.clone(), session.cwd.clone());
        match tokio::task::spawn_blocking(move || crate::mcp::strip_otto_entries(&fam, &cwd)).await
        {
            Ok(Err(e)) => {
                tracing::warn!(session = %session.id, "strip Otto's entries from the project MCP file: {e}")
            }
            Err(e) => {
                tracing::warn!(session = %session.id, "strip Otto's MCP entries task failed: {e}")
            }
            Ok(Ok(())) => {}
        }
        let status = super::mcp_sync::spawn_mcp_status(
            &family,
            otto_on,
            &names,
            &skipped,
            lookup_error.as_deref(),
        );
        self.runtime_mcp.insert(session.id.clone(), status);
        out
    }

    /// A structured thread's MCP servers as its last spawn left them (see
    /// [`super::mcp_sync::spawn_mcp_status`]); empty before its first spawn.
    pub fn runtime_mcp_status(&self, id: &str) -> Vec<otto_core::agent_runtime::McpServerStatus> {
        self.runtime_mcp
            .get(id)
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    /// A structured session's process ended (exit, close): revoke its `otto`
    /// MCP credential and remove its per-session MCP files (the claude
    /// `--mcp-config` included), as a PTY session's retirement does. Every
    /// respawn mints a fresh one. Best-effort.
    pub async fn retire_runtime_credentials(&self, session: &Session) {
        self.networks.clear(&session.id);
        self.retire_credentials(session).await;
    }

    /// Whether the structured child of `session` will run Seatbelt-confined:
    /// a read-only session ALWAYS is (`apply_sandbox`'s forced profile),
    /// otherwise per the `process_sandbox` setting.
    pub async fn runtime_session_sandboxed(&self, session: &Session) -> bool {
        let read_only = session.meta.get("read_only").and_then(|v| v.as_bool()) == Some(true);
        (read_only && otto_sandbox::is_supported())
            || self.runtime_has_process_sandbox(&session.provider).await
    }

    /// Whether `provider` would run Seatbelt-confined (the runtime's drivers
    /// pass this to the provider's own sandbox flags, as
    /// `interaction_mode_apply` does for PTY sessions).
    pub async fn runtime_has_process_sandbox(&self, provider: &str) -> bool {
        self.has_process_sandbox(SessionKind::Agent, provider).await
    }
}

/// Thread Flow workers (`source: thread_flow`, every CLI) get an empty
/// `CDPATH`, so a profile's value cannot send a gate's `cd ui` elsewhere.
/// Claude Code's Bash tool defaults to a 2-minute timeout (10-minute max),
/// which kills long builds/tests inside unattended workers: raise both to
/// 4 hours for Claude workers unless already overridden.
fn apply_flow_cli_env(cli_family: &str, meta: &serde_json::Value, spec: &mut CommandSpec) {
    if meta.get("source").and_then(|v| v.as_str()) != Some("thread_flow") {
        return;
    }
    spec.env.retain(|(k, _)| k != "CDPATH");
    spec.env.push(("CDPATH".into(), String::new()));
    if cli_family != "claude" {
        return;
    }
    const FOUR_HOURS_MS: &str = "14400000";
    for key in ["BASH_DEFAULT_TIMEOUT_MS", "BASH_MAX_TIMEOUT_MS"] {
        if !spec.env.iter().any(|(k, _)| k == key) {
            spec.env.push((key.into(), FOUR_HOURS_MS.into()));
        }
    }
}

#[cfg(test)]
mod persona_tests {
    use super::*;
    use otto_core::hooks::SpawnInjection;
    use serde_json::json;

    #[test]
    fn only_an_exact_resume_can_reuse_a_legacy_shadow_with_local_history() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("sessions/one/codex/-repo/codex-home");
        let day = old.join("sessions/2025/09/01");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-stamp-thread-id.jsonl"), "{}").unwrap();
        let lookup = |ns, id| legacy_rollout_home(tmp.path(), "/repo", ns, id);
        assert_eq!(lookup(Some("one"), "thread-id"), Some(old));
        assert_eq!(lookup(Some("two"), "thread-id"), None);
        assert_eq!(lookup(Some("one"), "different-id"), None);
        assert_eq!(lookup(None, "thread-id"), None);
    }

    #[test]
    fn isolated_agent_launch_uses_only_absolute_shims_for_each_family() {
        let root = std::path::Path::new("/fixtures/agent bin");
        for provider in otto_core::agent_runtime::RuntimeProvider::ALL {
            assert_eq!(
                isolated_program(root, provider.as_str()),
                Some(format!("/fixtures/agent bin/{}", provider.as_str()))
            );
        }
        for other in ["shell", "ssh", "../../other"] {
            assert!(isolated_program(root, other).is_none());
        }
        assert_eq!(
            isolated_program(std::path::Path::new(""), "gemini").as_deref(),
            Some("/dev/null/invalid-otto-e2e-agent")
        );
    }

    /// A bundle on disk (`resume_injection` reads it back) or not; records
    /// whether the spawn re-materialized from the workspace settings.
    struct Hook {
        bundle: bool,
        rematerialized: std::sync::Mutex<bool>,
    }

    impl PreSpawnHook for Hook {
        fn before_spawn(&self, _ws: &Workspace, _cwd: &str, _p: &str) -> SpawnInjection {
            *self.rematerialized.lock().unwrap() = true;
            SpawnInjection {
                args: vec!["--workspace-only".into()],
                env: Vec::new(),
            }
        }
        fn resume_injection(&self, cwd: &str, _p: &str) -> SpawnInjection {
            SpawnInjection {
                args: if self.bundle {
                    vec![format!("--persona-bundle={cwd}")]
                } else {
                    Vec::new()
                },
                env: Vec::new(),
            }
        }
    }

    fn ws() -> Workspace {
        serde_json::from_value(json!({
            "id": "w1", "name": "W", "root_path": "/tmp", "settings": {},
            "archived": false, "created_at": "2026-11-12T00:00:00Z"
        }))
        .unwrap()
    }

    fn hook(bundle: bool) -> Hook {
        Hook {
            bundle,
            rematerialized: std::sync::Mutex::new(false),
        }
    }

    #[test]
    fn a_personal_agent_thread_keeps_the_persona_bundle() {
        assert!(carries_persona(
            &json!({"source": "personal_agent", "personal_agent": "a1"})
        ));
        let h = hook(true);
        let inj = context_injection(
            &h,
            &ws(),
            "/agents/a1",
            "claude",
            true,
            &SessionSpawnContext::default(),
        )
        .unwrap();
        assert_eq!(inj.args, vec!["--persona-bundle=/agents/a1".to_string()]);
        assert!(
            !*h.rematerialized.lock().unwrap(),
            "the persona bundle must not be overwritten from the workspace settings"
        );
    }

    #[test]
    fn other_sessions_and_a_missing_bundle_get_the_workspace_context() {
        for meta in [
            json!({}),
            json!({"personal_agent": ""}),
            json!({"personal_agent": 5}),
        ] {
            assert!(!carries_persona(&meta), "{meta}");
        }
        let h = hook(true);
        let inj = context_injection(
            &h,
            &ws(),
            "/repo",
            "claude",
            false,
            &SessionSpawnContext::default(),
        )
        .unwrap();
        assert_eq!(inj.args, vec!["--workspace-only".to_string()]);
        assert!(*h.rematerialized.lock().unwrap());
        let h = hook(false);
        let inj = context_injection(
            &h,
            &ws(),
            "/agents/a1",
            "codex",
            true,
            &SessionSpawnContext::default(),
        )
        .unwrap();
        assert_eq!(inj.args, vec!["--workspace-only".to_string()]);
    }

    #[test]
    fn fast_git_common_dir_handles_repo_worktree_and_non_repo() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(matches!(
            resolve_git_common_dir_fast(&plain),
            GitCommonDirLookup::NotARepo
        ));

        let repo = dir.path().join("repo");
        let dot_git = repo.join(".git");
        let nested = repo.join("a/b");
        std::fs::create_dir_all(&dot_git).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        let expected_common = std::fs::canonicalize(&dot_git).unwrap();
        assert!(matches!(
            resolve_git_common_dir_fast(&nested),
            GitCommonDirLookup::Found(p) if p == expected_common
        ));

        let wt_gitdir = dot_git.join("worktrees/feat");
        std::fs::create_dir_all(&wt_gitdir).unwrap();
        std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        let wt = dir.path().join("wt-feat");
        let wt_sub = wt.join("src");
        std::fs::create_dir_all(&wt_sub).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .unwrap();
        assert!(matches!(
            resolve_git_common_dir_fast(&wt_sub),
            GitCommonDirLookup::Found(p) if p == expected_common
        ));
    }

    #[test]
    fn thread_flow_workers_get_an_empty_cdpath_and_claude_long_bash_timeouts() {
        let mk = |prog: &str| CommandSpec {
            program: prog.into(),
            args: vec![],
            cwd: None,
            env: vec![],
        };
        let mut spec = mk("claude");
        apply_flow_cli_env("claude", &json!({"source": "thread_flow"}), &mut spec);
        assert!(spec
            .env
            .contains(&("BASH_DEFAULT_TIMEOUT_MS".into(), "14400000".into())));
        assert!(spec
            .env
            .contains(&("BASH_MAX_TIMEOUT_MS".into(), "14400000".into())));

        // Respects explicit timeout overrides; a profile's CDPATH is emptied.
        let mut custom = mk("claude");
        custom
            .env
            .push(("BASH_MAX_TIMEOUT_MS".into(), "60000".into()));
        custom.env.push(("CDPATH".into(), "/Users/me/src".into()));
        apply_flow_cli_env("claude", &json!({"source": "thread_flow"}), &mut custom);
        assert_eq!(
            custom
                .env
                .iter()
                .filter(|(k, _)| k == "CDPATH")
                .collect::<Vec<_>>(),
            [&("CDPATH".to_string(), String::new())]
        );
        assert!(custom
            .env
            .contains(&("BASH_MAX_TIMEOUT_MS".into(), "60000".into())));
        assert_eq!(
            custom
                .env
                .iter()
                .filter(|(k, _)| k == "BASH_MAX_TIMEOUT_MS")
                .count(),
            1
        );

        // Other CLIs' flow workers get only the empty CDPATH; non-flow
        // sessions get nothing.
        let mut other = mk("codex");
        apply_flow_cli_env("codex", &json!({"source": "thread_flow"}), &mut other);
        assert_eq!(other.env, [("CDPATH".to_string(), String::new())]);
        let mut manual = mk("claude");
        apply_flow_cli_env("claude", &json!({"source": "manual"}), &mut manual);
        assert!(manual.env.is_empty());
    }
}
