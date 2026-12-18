//! Daemon capability & health registry + downloadable support bundle.
//!
//! Routes:
//!   GET /api/v1/capabilities    → Vec<ModuleCapability> (root only)
//!   GET /api/v1/support-bundle  → SupportBundle JSON (root only)
//!
//! Both routes are read-only aggregators: they gate with `require_root` (like
//! `/audit-log` and `/security-posture`) and never touch mutable state.
//!
//! ## Signal sources (all read-only)
//! - **providers / CLIs**: `ctx.manager.providers().names()` + `which` PATH check
//! - **MCP servers**: `McpServersRepo::list_for_ws` across all workspaces
//! - **Channels**: `IntegrationsRepo::list` across all workspaces
//! - **Git accounts**: `GitStore::list_all_accounts`
//! - **Issue accounts**: `IssuesRepo::list_all_accounts`
//! - **DB / broker connections**: `ConnectionsRepo::list_visible` + `BrokerClustersRepo::list_visible`
//! - **LSP servers**: `crate::lsp::servers::detect_all` (sync, sub-ms)
//! - **Settings redaction**: `otto_core::redact::redact_json` strips secrets before
//!   they leave the trust boundary

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::Json;
use axum::Router;
use otto_core::redact::redact_json;
use otto_state::{AuditRepo, SettingsRepo};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::auth::{require_root, CurrentUser};
use crate::error::ApiResult;
use crate::fast_routing::{get, FastRouter};
use crate::state::ServerCtx;

// ---------------------------------------------------------------------------
// DTOs (module-local; intentionally not added to otto-core's api.rs per spec)
// ---------------------------------------------------------------------------

/// A dependency signal: one external service, tool, or account this module
/// depends on, and whether it was detected as usable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityDep {
    /// Coarse kind: "provider" | "cli" | "lsp" | "mcp" | "channel" | "git"
    ///              | "issue" | "db" | "broker"
    pub kind: String,
    /// Human-readable name (provider/CLI name, account handle, connection name, …).
    pub name: String,
    /// Whether the dep is considered usable (on PATH / has token refs / configured).
    pub ok: bool,
    /// Optional detail — binary path, account provider, connection kind, …
    pub detail: Option<String>,
}

/// Status value for a capability module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    /// All required deps are present and usable.
    Ready,
    /// One or more deps are present but some expected dep is degraded.
    Degraded,
    /// Not set up at all (no accounts, no CLI, etc.).
    MissingSetup,
}

impl CapabilityStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Degraded => "degraded",
            Self::MissingSetup => "missing_setup",
        }
    }
}

/// One module's capability snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleCapability {
    /// Feature slug, e.g. "sessions", "git", "channels", "brokers", "lsp".
    pub feature: String,
    /// "ready" | "degraded" | "missing_setup"
    pub status: String,
    /// Human-readable reasons (e.g. "claude not found on PATH").
    pub reasons: Vec<String>,
    /// Actionable fix instructions matching the reasons.
    pub fixes: Vec<String>,
    /// Per-dep breakdown.
    pub deps: Vec<CapabilityDep>,
}

/// Support bundle: everything a user would attach to a bug report, with all
/// secrets stripped via `redact_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupportBundle {
    /// Daemon version (CARGO_PKG_VERSION).
    pub version: String,
    /// All settings with secrets replaced by `"[redacted]"`.
    pub settings: serde_json::Value,
    /// The capability snapshot (same as GET /capabilities).
    pub capabilities: Vec<ModuleCapability>,
    /// The 25 most-recent audit log entries (newest first), redacted like
    /// the settings (targets, details and IPs can carry emails or tokens).
    pub recent_audit: Vec<serde_json::Value>,
    /// Current SQLite migration version (number of applied migrations).
    pub migration_level: i64,
    /// Number of redaction hits applied to settings and audit entries.
    pub redaction_hits: usize,
    /// Workflow runs the runtime orphan sweep errored since this daemon
    /// started (driverless `pending`/`running` rows) — non-zero means engine
    /// drivers are dying in production (S3-305).
    pub orphaned_workflow_runs_swept: u64,
}

// ---------------------------------------------------------------------------
// Short-lived cache (5 s) so repeated page loads don't re-probe PATH
// ---------------------------------------------------------------------------

struct CacheEntry {
    body: Bytes,
    born: Instant,
}

static CACHE: OnceLock<RwLock<Option<CacheEntry>>> = OnceLock::new();
static REFRESH_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn cached_response() -> Option<Response> {
    let body = CACHE
        .get_or_init(|| RwLock::new(None))
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|e| e.born.elapsed() < CACHE_TTL)?
        .body
        .clone();
    Some(([(CONTENT_TYPE, "application/json")], body).into_response())
}

const CACHE_TTL: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Helpers — shared cached PATH resolver (no `which` subprocess spawns)
// ---------------------------------------------------------------------------

struct PathCache {
    path_var: String,
    born: Instant,
    entries: HashMap<String, Option<String>>,
}

fn path_cache() -> &'static std::sync::Mutex<Option<PathCache>> {
    static PATH_CACHE: OnceLock<std::sync::Mutex<Option<PathCache>>> = OnceLock::new();
    PATH_CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

fn is_executable_file(p: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_executable_sync(name: &str, path_var: &str) -> Option<String> {
    if name.contains('/') {
        let p = std::path::Path::new(name);
        return is_executable_file(p).then(|| p.to_string_lossy().into_owned());
    }
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        let candidate = std::path::Path::new(dir).join(name);
        if is_executable_file(&candidate) {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn resolve_provider_batch(
    specs: Vec<(String, String, String)>,
) -> Vec<(String, String, bool, Option<String>)> {
    let path_var = std::env::var("PATH").unwrap_or_default();
    let mut guard = path_cache().lock().unwrap_or_else(|e| e.into_inner());
    let stale = guard
        .as_ref()
        .is_none_or(|c| c.path_var != path_var || c.born.elapsed() >= CACHE_TTL);
    let cache = if stale {
        guard.insert(PathCache {
            path_var: path_var.clone(),
            born: Instant::now(),
            entries: HashMap::new(),
        })
    } else {
        guard.get_or_insert_with(|| PathCache {
            path_var: path_var.clone(),
            born: Instant::now(),
            entries: HashMap::new(),
        })
    };
    specs
        .into_iter()
        .map(|(name, raw_cmd, binary)| {
            let path = cache
                .entries
                .entry(binary.clone())
                .or_insert_with(|| resolve_executable_sync(&binary, &path_var))
                .clone();
            if path.is_some() {
                return (name, binary, true, path);
            }
            let found = otto_sessions::tool_probe::command_resolves_fast(&raw_cmd);
            let fallback_path =
                (found && std::path::Path::new(&binary).is_file()).then(|| binary.clone());
            (name, binary, found, fallback_path)
        })
        .collect()
}

fn module_cap(
    feature: &str,
    reasons: Vec<String>,
    fixes: Vec<String>,
    deps: Vec<CapabilityDep>,
) -> ModuleCapability {
    let status = if deps.is_empty() {
        CapabilityStatus::MissingSetup
    } else if deps.iter().all(|d| d.ok) {
        CapabilityStatus::Ready
    } else if deps.iter().any(|d| d.ok) {
        CapabilityStatus::Degraded
    } else {
        CapabilityStatus::MissingSetup
    };
    ModuleCapability {
        feature: feature.into(),
        status: status.as_str().into(),
        reasons,
        fixes,
        deps,
    }
}

async fn cap_sessions(ctx: &ServerCtx) -> ModuleCapability {
    let names = ctx.manager.providers().names();
    let mut reasons = Vec::new();
    let mut fixes = Vec::new();
    if names.is_empty() {
        reasons.push("No agent providers are registered.".into());
        fixes.push("Add a provider in Settings → Providers.".into());
    }
    let specs: Vec<(String, String, String)> = names
        .into_iter()
        .map(|name| {
            let raw_cmd = ctx
                .manager
                .providers()
                .program_for(&name)
                .unwrap_or_else(|| name.clone());
            let binary = otto_sessions::tool_probe::extract_custom_cmd_executable(&raw_cmd)
                .unwrap_or_else(|| raw_cmd.clone());
            (name, raw_cmd, binary)
        })
        .collect();
    let probed = tokio::task::spawn_blocking(move || resolve_provider_batch(specs))
        .await
        .unwrap_or_default();
    let mut deps = Vec::with_capacity(probed.len());
    for (name, binary, found, path) in probed {
        if !found {
            reasons.push(format!("Agent CLI '{name}' ({binary}) not found on PATH."));
            fixes.push(format!(
                "Install '{name}' or update its PATH in Settings → Providers."
            ));
        }
        deps.push(CapabilityDep {
            kind: "provider".into(),
            name,
            ok: found,
            detail: path,
        });
    }
    module_cap("sessions", reasons, fixes, deps)
}

/// **LSP language servers** — cached PATH check offloaded via `spawn_blocking`.
async fn cap_lsp() -> ModuleCapability {
    let resolved = tokio::task::spawn_blocking(crate::lsp::servers::detect_all)
        .await
        .unwrap_or_default();
    let (mut reasons, mut fixes, mut deps) =
        (Vec::new(), Vec::new(), Vec::with_capacity(resolved.len()));
    for r in &resolved {
        if !r.available {
            reasons.push(format!("LSP server for '{}' not found on PATH.", r.lang));
            fixes.push(match &r.install_command {
                Some(cmd) => format!("Run: {cmd}"),
                None => format!(
                    "Install a language server for '{}' and add it to PATH.",
                    r.lang
                ),
            });
        }
        deps.push(CapabilityDep {
            kind: "lsp".into(),
            name: r.lang.clone(),
            ok: r.available,
            detail: r.available.then(|| r.command.clone()),
        });
    }
    module_cap("lsp", reasons, fixes, deps)
}

/// **MCP servers** — projected in one query across all workspaces.
async fn cap_mcp(ctx: &ServerCtx) -> ModuleCapability {
    let rows: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT s.name, s.enabled, w.name \
         FROM mcp_servers s JOIN workspaces w ON w.id = s.workspace_id \
         ORDER BY w.id, s.name",
    )
    .fetch_all(&ctx.pool)
    .await
    .unwrap_or_default();
    let (mut deps, mut reasons, mut fixes) =
        (Vec::with_capacity(rows.len()), Vec::new(), Vec::new());
    for (name, enabled, ws_name) in rows {
        let ok = enabled != 0;
        if !ok {
            reasons.push(format!("MCP server '{name}' is configured but disabled."));
            fixes.push(format!("Enable '{name}' in Settings → MCP Servers."));
        }
        deps.push(CapabilityDep {
            kind: "mcp".into(),
            name,
            ok,
            detail: Some(format!("workspace:{ws_name}")),
        });
    }
    module_cap("mcp", reasons, fixes, deps)
}

/// **Channels** (Slack / Telegram) — projected in one query across all workspaces.
async fn cap_channels(ctx: &ServerCtx) -> ModuleCapability {
    let rows: Vec<(String, i64, bool, bool, String)> = sqlx::query_as(
        "SELECT i.channel, i.enabled, COALESCE(i.bot_token_ref, '') <> '', \
                COALESCE(i.app_token_ref, '') <> '', w.name \
         FROM workspace_integrations i JOIN workspaces w ON w.id = i.workspace_id \
         ORDER BY w.id, i.channel",
    )
    .fetch_all(&ctx.pool)
    .await
    .unwrap_or_default();
    let (mut deps, mut reasons, mut fixes) =
        (Vec::with_capacity(rows.len()), Vec::new(), Vec::new());
    for (channel, enabled, has_bot, has_app, ws_name) in rows {
        let enabled = enabled != 0;
        let ok = enabled && has_bot && (channel != "slack" || has_app);
        if !ok {
            if !has_bot {
                reasons.push(format!(
                    "Channel '{channel}' in workspace '{ws_name}' is missing a bot token."
                ));
                fixes.push(format!(
                    "Add a bot token for '{channel}' in Settings → Channels."
                ));
            } else if !enabled {
                reasons.push(format!(
                    "Channel '{channel}' in workspace '{ws_name}' is disabled."
                ));
                fixes.push(format!("Enable '{channel}' in Settings → Channels."));
            }
        }
        deps.push(CapabilityDep {
            kind: "channel".into(),
            name: format!("{channel}/{ws_name}"),
            ok,
            detail: Some(channel),
        });
    }
    module_cap("channels", reasons, fixes, deps)
}

/// **Git** — configured git provider accounts.
async fn cap_git(ctx: &ServerCtx) -> ModuleCapability {
    let accounts = ctx.git_store.list_all_accounts().await.unwrap_or_default();
    let (mut deps, mut reasons, mut fixes) =
        (Vec::with_capacity(accounts.len()), Vec::new(), Vec::new());
    if accounts.is_empty() {
        reasons.push("No git accounts are configured.".into());
        fixes.push("Add a GitHub or Bitbucket account in Settings → Git.".into());
    }
    for acct in &accounts {
        let has_token = !acct.token_ref.is_empty();
        if !has_token {
            reasons.push(format!(
                "Git account '{}' ({:?}) is missing a token.",
                acct.username, acct.provider
            ));
            fixes.push(format!(
                "Re-authenticate '{}' in Settings → Git.",
                acct.username
            ));
        }
        deps.push(CapabilityDep {
            kind: "git".into(),
            name: acct.username.clone(),
            ok: has_token,
            detail: Some(format!("{:?}", acct.provider)),
        });
    }
    module_cap("git", reasons, fixes, deps)
}

/// **Issue trackers** (Jira / Confluence) — configured issue accounts.
async fn cap_issues(ctx: &ServerCtx) -> ModuleCapability {
    let accounts = ctx
        .issues_store
        .list_all_accounts()
        .await
        .unwrap_or_default();
    let (mut deps, mut reasons, mut fixes) =
        (Vec::with_capacity(accounts.len()), Vec::new(), Vec::new());
    if accounts.is_empty() {
        reasons.push("No issue-tracker accounts are configured.".into());
        fixes.push("Add a Jira or Confluence account in Settings → Integrations.".into());
    }
    for acct in &accounts {
        let has_token = !acct.token_ref.is_empty();
        if !has_token {
            reasons.push(format!(
                "Issue account '{}' ({:?}) is missing a token.",
                acct.base_url, acct.provider
            ));
            fixes.push(format!(
                "Re-authenticate '{}' in Settings → Integrations.",
                acct.base_url
            ));
        }
        deps.push(CapabilityDep {
            kind: "issue".into(),
            name: acct.base_url.clone(),
            ok: has_token,
            detail: Some(format!("{:?}", acct.provider)),
        });
    }
    module_cap("issues", reasons, fixes, deps)
}

/// **DB connections** — projected in one bulk query across all workspaces + globals.
async fn cap_db(ctx: &ServerCtx) -> ModuleCapability {
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT c.name, c.kind, COALESCE(c.secret_ref, '') <> '' \
         FROM connections c \
         WHERE c.workspace_id IS NULL \
            OR EXISTS (SELECT 1 FROM workspaces w WHERE w.id = c.workspace_id) \
         ORDER BY c.pinned DESC, c.last_opened_at DESC NULLS LAST, c.name",
    )
    .fetch_all(&ctx.pool)
    .await
    .unwrap_or_default();
    let (mut deps, mut reasons, mut fixes) =
        (Vec::with_capacity(rows.len()), Vec::new(), Vec::new());
    for (name, kind, has_secret) in rows {
        let ok = kind == "custom" || has_secret;
        if !ok {
            reasons.push(format!(
                "Connection '{name}' ({kind}) may be missing credentials."
            ));
            fixes.push(format!("Edit '{name}' in Connections and add credentials."));
        }
        deps.push(CapabilityDep {
            kind: "db".into(),
            name,
            ok,
            detail: Some(kind),
        });
    }
    module_cap("db", reasons, fixes, deps)
}

/// **Message brokers** (Kafka) — projected in one bulk query across all workspaces + globals.
async fn cap_brokers(ctx: &ServerCtx) -> ModuleCapability {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT b.name, b.bootstrap_servers, b.security_protocol \
         FROM broker_clusters b \
         WHERE b.workspace_id IS NULL \
            OR EXISTS (SELECT 1 FROM workspaces w WHERE w.id = b.workspace_id) \
         ORDER BY b.name",
    )
    .fetch_all(&ctx.pool)
    .await
    .unwrap_or_default();
    let (mut deps, mut reasons, mut fixes) =
        (Vec::with_capacity(rows.len()), Vec::new(), Vec::new());
    for (name, bootstrap, proto) in rows {
        let ok = !bootstrap.trim().is_empty();
        if !ok {
            reasons.push(format!(
                "Broker cluster '{name}' has no bootstrap servers configured."
            ));
            fixes.push(format!(
                "Edit '{name}' in Brokers and add broker addresses."
            ));
        }
        deps.push(CapabilityDep {
            kind: "broker".into(),
            name,
            ok,
            detail: Some(proto),
        });
    }
    module_cap("brokers", reasons, fixes, deps)
}

// ---------------------------------------------------------------------------
// Aggregate
// ---------------------------------------------------------------------------

async fn build_capabilities(ctx: &ServerCtx) -> Vec<ModuleCapability> {
    let (sessions, lsp, mcp, channels, git, issues, db, brokers) = tokio::join!(
        cap_sessions(ctx),
        cap_lsp(),
        cap_mcp(ctx),
        cap_channels(ctx),
        cap_git(ctx),
        cap_issues(ctx),
        cap_db(ctx),
        cap_brokers(ctx),
    );
    vec![sessions, lsp, mcp, channels, git, issues, db, brokers]
}

// ---------------------------------------------------------------------------
// Route handlers
// ---------------------------------------------------------------------------

/// `GET /api/v1/capabilities` (root only)
///
/// Returns a snapshot of every Otto module's health: what deps it needs,
/// which are present, and how to fix missing ones. Cached for 5 s to avoid
/// repeated PATH scans on successive page loads.
pub async fn get_capabilities(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Response> {
    require_root(&user)?;
    if let Some(resp) = cached_response() {
        return Ok(resp);
    }
    let _refresh = REFRESH_LOCK.get_or_init(|| Mutex::new(())).lock().await;
    if let Some(resp) = cached_response() {
        return Ok(resp);
    }
    let caps = build_capabilities(&ctx).await;
    let body = Bytes::from(
        serde_json::to_vec(&caps)
            .map_err(|e| otto_core::Error::Internal(format!("serialize capabilities: {e}")))?,
    );
    *CACHE
        .get_or_init(|| RwLock::new(None))
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(CacheEntry {
        body: body.clone(),
        born: Instant::now(),
    });
    Ok(([(CONTENT_TYPE, "application/json")], body).into_response())
}

/// `GET /api/v1/support-bundle` (root only)
///
/// Returns a single JSON object the user can attach to a bug report:
/// - daemon version + migration level
/// - all daemon settings with secrets stripped by `redact_json`
/// - a full capability snapshot (same as GET /capabilities)
/// - the 25 most-recent audit log entries, redacted the same way
///
/// Settings and audit entries both pass through `otto_core::redact::redact_json`
/// (sensitive keys, emails, bearer/JWT/AWS/PEM shapes) before they leave the
/// trust boundary; `tests::support_bundle_redacts_settings_and_audit` pins it.
pub async fn get_support_bundle(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SupportBundle>> {
    require_root(&user)?;

    let audit_repo = AuditRepo::new(ctx.pool.clone());
    let (settings_raw, capabilities, audit_entries, migration_level) = tokio::join!(
        async {
            SettingsRepo::new(ctx.pool.clone())
                .all()
                .await
                .unwrap_or_default()
        },
        build_capabilities(&ctx),
        async {
            audit_repo
                .list(&otto_core::api::AuditLogQuery {
                    limit: Some(25),
                    ..Default::default()
                })
                .await
                .unwrap_or_default()
        },
        async {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM _sqlx_migrations WHERE success = TRUE",
            )
            .fetch_one(&ctx.pool)
            .await
            .unwrap_or(0)
        },
    );
    let settings_value = serde_json::Value::Object(settings_raw);
    let redacted = redact_json(&settings_value);
    let redaction_hits: usize = redacted.hits.iter().map(|h| h.count).sum();
    let audit_value = serde_json::Value::Array(
        audit_entries
            .into_iter()
            .map(|e| serde_json::to_value(e).unwrap_or(serde_json::Value::Null))
            .collect(),
    );
    let audit = redact_json(&audit_value);
    let redaction_hits = redaction_hits + audit.hits.iter().map(|h| h.count).sum::<usize>();
    let recent_audit = match audit.value {
        serde_json::Value::Array(rows) => rows,
        _ => Vec::new(),
    };

    Ok(Json(SupportBundle {
        version: ctx.version.clone(),
        settings: redacted.value,
        capabilities,
        recent_audit,
        migration_level,
        redaction_hits,
        orphaned_workflow_runs_swept: crate::workflow_engine::ORPHANED_RUNS_SWEPT
            .load(std::sync::atomic::Ordering::Relaxed),
    }))
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Capability + support-bundle routes: mounted as api_extras in `module_routers`.
pub fn capabilities_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/capabilities", get(get_capabilities))
        .route("/support-bundle", get(get_support_bundle))
        .into_router()
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_state::NewAuditEntry;
    use serde_json::json;

    /// test-quality-1-09: the support bundle is an export meant to leave the
    /// machine — no seeded secret or email may survive into it, and only
    /// root may build it.
    #[tokio::test]
    async fn support_bundle_redacts_settings_and_audit() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = crate::test_support::mem_pool().await;
        let ctx = ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
        let users = otto_state::UsersRepo::new(pool.clone());
        let root = users.create("root", "x", "Root", true).await.unwrap();
        let member = users.create("member", "x", "Member", false).await.unwrap();

        const PASSWORD: &str = "hunter2-smtp-pass";
        const BEARER: &str = "sk9f8e7d6c5b4a3f2e1d0c9b8a7";
        const EMAIL: &str = "alice.leak@example.com";
        const TOKEN: &str = "detailtok-5a4b3c2d1e0f";
        let settings = SettingsRepo::new(pool.clone());
        settings
            .put(
                "mailer",
                &json!({"smtp": {"host": "smtp.example.com", "password": PASSWORD}}),
            )
            .await
            .unwrap();
        settings
            .put("webhook_auth", &json!(format!("Bearer {BEARER}")))
            .await
            .unwrap();
        ctx.audit(NewAuditEntry {
            user_id: Some(root.id.clone()),
            action: "user.invite".into(),
            target: Some(EMAIL.into()),
            detail: Some(json!({"token": TOKEN, "note": "kept"})),
            ip: None,
        })
        .await;

        let Json(bundle) = get_support_bundle(State(ctx.clone()), CurrentUser(root))
            .await
            .unwrap();
        let text = serde_json::to_string(&bundle).unwrap();
        for raw in [PASSWORD, BEARER, EMAIL, TOKEN] {
            assert!(!text.contains(raw), "{raw} leaked into the support bundle");
        }
        // Redacted, not dropped: the rows and their harmless fields remain.
        assert_eq!(
            bundle.settings["mailer"]["smtp"]["host"],
            "smtp.example.com"
        );
        let row = bundle
            .recent_audit
            .iter()
            .find(|r| r["action"] == "user.invite")
            .expect("the audit row is in the bundle");
        assert_eq!(row["detail"]["note"], "kept");
        assert!(
            bundle.redaction_hits >= 4,
            "hits: {}",
            bundle.redaction_hits
        );

        // Root only.
        let Err(err) = get_support_bundle(State(ctx), CurrentUser(member)).await else {
            panic!("a non-root caller must be refused");
        };
        assert!(
            matches!(err.0, otto_core::Error::Forbidden(_)),
            "{:?}",
            err.0
        );
    }
}
