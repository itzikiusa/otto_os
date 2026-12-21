//! Pre-spawn extension hook.
//!
//! Lets a higher layer (otto-context) materialize a workspace's active skills,
//! soul and context into an Otto-owned bundle OUTSIDE the working tree right
//! before a session is spawned — without otto-sessions depending on that layer.
//! The hook returns the launch flags (and env) the CLI needs to load that bundle
//! (e.g. `--add-dir`, `--append-system-prompt-file`, codex `-c
//! developer_instructions=…`), which the manager appends to the spawn command.

use crate::domain::Workspace;

/// Resolved by the session manager, never accepted as an arbitrary client path.
#[derive(Debug, Clone, Default)]
pub struct SessionSpawnContext {
    /// Required to resolve the same bundle on resume, without a Workspace.
    pub workspace_id: String,
    /// Persisted session owner. None restricts automatic recall to shared notes.
    pub viewer: Option<String>,
    pub namespace: String,
    pub provider_home: Option<std::path::PathBuf>,
    pub extra_context_md: String,
}

/// Extra launch configuration a provider needs so its CLI loads the out-of-tree
/// context bundle: CLI args appended to the spawn (and resume) command, plus env
/// vars added to the child's environment. Empty when nothing was materialized.
#[derive(Debug, Clone, Default)]
pub struct SpawnInjection {
    /// Args appended to the provider's launch command (after its own flags).
    pub args: Vec<String>,
    /// Env vars added to the child process (e.g. a swapped `CODEX_HOME`).
    pub env: Vec<(String, String)>,
}

/// Called by `SessionManager` just before spawning an agent CLI session.
///
/// Materialization is best-effort. Log ordinary failures and return an empty
/// [`SpawnInjection`]. The checked hook can explicitly refuse a launch.
pub trait PreSpawnHook: Send + Sync {
    /// Return [`crate::Error::Conflict`] for unresolved blocking instructions.
    /// The message crosses the API boundary, so omit private text and paths.
    fn try_before_spawn_session(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        context: &SessionSpawnContext,
    ) -> crate::Result<SpawnInjection> {
        Ok(self.before_spawn_session(ws, cwd, provider, context))
    }

    fn before_spawn_session(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        _context: &SessionSpawnContext,
    ) -> SpawnInjection {
        self.before_spawn(ws, cwd, provider)
    }

    fn resume_session(
        &self,
        cwd: &str,
        provider: &str,
        _context: &SessionSpawnContext,
    ) -> SpawnInjection {
        self.resume_injection(cwd, provider)
    }

    /// Materialize the workspace's active context for `provider` into its
    /// out-of-tree bundle and return the launch injection needed to load it.
    fn before_spawn(&self, ws: &Workspace, cwd: &str, provider: &str) -> SpawnInjection;

    /// Recompute the launch injection for a RESUME, reading the already-
    /// materialized bundle for callers without workspace settings. The session
    /// manager re-materializes current workspace settings on restart instead.
    /// Returns empty if no bundle
    /// exists for `(provider, cwd)`.
    fn resume_injection(&self, cwd: &str, provider: &str) -> SpawnInjection;
}

/// One user-configured MCP server to merge into a workspace's `.mcp.json`.
/// A plain transport struct so `otto-sessions` (which writes `.mcp.json`) need
/// not depend on `otto-state` (which persists the rows).
#[derive(Debug, Clone)]
pub struct McpServerSpec {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
}

/// The project environment an IDE terminal starts with: the merged Run env
/// (login shell → SDK → `.env` → project vars) of the IDE project at `root`,
/// resolved for `user_id`. Implemented by the server (otto-ide owns the
/// layers); best-effort — an unauthorized root or a failure yields no vars.
pub trait TerminalEnvSource: Send + Sync {
    fn ide_terminal_env<'a>(
        &'a self,
        user_id: &'a str,
        root: &'a str,
    ) -> crate::auth::BoxFuture<'a, Vec<(String, String)>>;
}
