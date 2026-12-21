//! Usage & metrics endpoints, backed by the embedded ClickHouse engine.
//!
//! Reads (`status` / `summary` / `by-kind` / `report`) need `Usage:View` (the
//! policy layer checks it): root sees every session, anyone else only the
//! sessions they created (`scope: "own"`, external sessions excluded) — so a
//! member granted Usage no longer lands on a dead end (U3). Config, install,
//! budget writes, system metrics and the ccusage cross-check stay root-only. The
//! `/ingest/usage` route is unauthenticated but gated by the per-session token
//! Otto sets on the agent PTY, so injected provider hooks can report token
//! usage without a user bearer token.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use otto_core::api::{UsageBudgetConfig, UsageBudgetStatus};
use otto_core::workref::WorkRef;
use otto_core::Id;
use otto_state::SettingsRepo;
use otto_usage::{
    AttributionDimension, CcusageCheck, CcusageCheckReq, FeatureUsage, ForecastReq, ForecastResp,
    MetricPoint, SessionTotals, UsageConfig, UsageEvent, UsageReport, UsageScope, UsageStatus,
    UsageSummary,
};
use serde::Deserialize;

use crate::auth::{require_root, CurrentUser};
use crate::budget::{self, BudgetGate};
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;

/// `settings` key the usage config is persisted under.
const SETTINGS_KEY: &str = "usage";

async fn load_config(ctx: &ServerCtx) -> UsageConfig {
    SettingsRepo::new(ctx.pool.clone())
        .get(SETTINGS_KEY)
        .await
        .ok()
        .flatten()
        .as_ref()
        .map(|v| UsageConfig::from_json(Some(v)))
        .unwrap_or_default()
}

async fn save_config(ctx: &ServerCtx, cfg: &UsageConfig) -> Result<(), ApiError> {
    let value = serde_json::to_value(cfg).map_err(|e| {
        ApiError(otto_core::Error::Internal(format!(
            "serialize usage config: {e}"
        )))
    })?;
    SettingsRepo::new(ctx.pool.clone())
        .put(SETTINGS_KEY, &value)
        .await
        .map_err(ApiError)
}

#[derive(Debug, Deserialize)]
pub struct WindowDays {
    /// Days of history to roll up (default 30).
    pub days: Option<u32>,
    /// When true (default), exclude externally-recorded (non-Otto) sessions.
    pub otto_only: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct WindowMinutes {
    /// Minutes of metrics history (default 60).
    pub minutes: Option<u32>,
}

/// `GET /usage/status` — engine + ClickHouse health. Non-root callers get
/// the health bits only (paths, version, sizes and row counts redacted).
pub async fn status(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<UsageStatus>> {
    let mut st = ctx.usage.status().await;
    if !otto_core::auth::root_authority(&user) {
        st.scan = None;
        st.binary = None;
        st.version = None;
        st.data_dir = String::new();
        st.usage_rows = 0;
        st.metric_rows = 0;
        st.disk_bytes = 0;
    }
    Ok(Json(st))
}

const USAGE_LABELS_TTL: Duration = Duration::from_secs(5);
type UsageLabels = Arc<Vec<otto_state::UsageLabelRow>>;
type LabelsCache = (Instant, Weak<otto_usage::UsageEngine>, UsageLabels);
static USAGE_LABELS_CACHE: Mutex<Option<LabelsCache>> = Mutex::new(None);

async fn all_sessions(ctx: &ServerCtx) -> ApiResult<UsageLabels> {
    let engine = Arc::downgrade(&ctx.usage);
    if let Some((at, owner, rows)) = USAGE_LABELS_CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
    {
        if at.elapsed() < USAGE_LABELS_TTL && Weak::ptr_eq(owner, &engine) {
            return Ok(Arc::clone(rows));
        }
    }
    match otto_state::SessionsRepo::new(ctx.pool.clone())
        .list_usage_labels()
        .await
    {
        Ok(rows) => {
            let rows = Arc::new(rows);
            *USAGE_LABELS_CACHE.lock().unwrap_or_else(|p| p.into_inner()) =
                Some((Instant::now(), engine, Arc::clone(&rows)));
            Ok(rows)
        }
        Err(e) => {
            tracing::warn!("usage: could not list sessions for enrichment: {e}");
            Err(ApiError(otto_core::Error::internal_public(
                "Couldn’t verify session ownership. Retry in a moment.",
            )))
        }
    }
}

/// Session ids a non-root caller may see (the ones they created); `None` for
/// root (everything).
fn own_session_ids(
    user: &otto_core::domain::User,
    all: &[otto_state::UsageLabelRow],
) -> Option<Vec<String>> {
    own_ids(
        user.is_root,
        &user.id,
        all.iter().map(|s| (s.id.as_str(), s.created_by.as_str())),
    )
}

/// [`own_session_ids`] over `(session_id, created_by)` pairs.
fn own_ids<'a>(
    is_root: bool,
    user_id: &str,
    sessions: impl Iterator<Item = (&'a str, &'a str)>,
) -> Option<Vec<String>> {
    if is_root {
        return None;
    }
    Some(
        sessions
            .filter(|(_, by)| *by == user_id)
            .map(|(id, _)| id.to_string())
            .collect(),
    )
}

/// `GET /usage/summary?days=N` — provider/day/session/model/feature rollups.
/// Root: every session; others: their own sessions (`scope: "own"`).
pub async fn summary(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<WindowDays>,
) -> ApiResult<Json<UsageSummary>> {
    let days = q.days.unwrap_or(30).clamp(1, 3650);
    // ONE unfiltered sessions scan feeds the enrichment, the per-kind rollup
    // and the scope (it used to run twice per summary — perf O6). Root needs
    // no scope from it, so the label read and both ClickHouse scans (the
    // grouped one + the per-session totals the by-kind rollup reuses) run
    // CONCURRENTLY (R4); a non-root scope must know its own ids first.
    let (all_sessions, snapshot, active_providers) = if user.is_root {
        let (all, snapshot, active) = tokio::join!(
            all_sessions(&ctx),
            ctx.usage
                .summary_with_totals(days, q.otto_only.unwrap_or(true), UsageScope::All),
            active_limit_providers_cached(&ctx.manager),
        );
        (all?, snapshot?, active)
    } else {
        let (all, active) = tokio::join!(
            all_sessions(&ctx),
            active_limit_providers_cached(&ctx.manager),
        );
        let all = all?;
        let own = own_session_ids(&user, &all).unwrap_or_default();
        // A non-root view never includes external (machine-wide) sessions.
        let snapshot = ctx
            .usage
            .summary_with_totals(days, true, UsageScope::Sessions(&own))
            .await?;
        (all, snapshot, active)
    };
    let (mut summary, totals) = snapshot;
    if ctx.usage.recording_enabled() {
        summary.unmetered_session_count = otto_usage::history::unmetered_history(
            &all_sessions,
            &totals,
            (!user.is_root).then_some(user.id.as_str()),
            days,
            0,
            0,
        )
        .0;
    }
    enrich_sessions(&ctx, &user.id, &mut summary.sessions, &all_sessions).await;
    active_providers.0.canonicalize_summary(&mut summary);
    summary.by_kind = classify_features(&totals, &all_sessions, &user);
    Ok(Json(summary))
}

#[derive(Debug, Deserialize)]
pub struct ReportQuery {
    pub days: Option<u32>,
    pub otto_only: Option<bool>,
    /// Session leaderboard cap (default 100, max 1000 — the export's).
    pub sessions_limit: Option<u32>,
    pub sessions_offset: Option<u32>,
    /// Comma list of opt-in tables: daily_models, unmetered_sessions, breakdown.
    pub include: Option<String>,
}

/// Default report session cap: the page renders 100 at a time.
const REPORT_DEFAULT_SESSIONS: u32 = 100;

/// `GET /usage/report?days=N&otto_only=B&sessions_limit=N&include=daily_models`
/// — the ccusage-style report (daily / monthly / model / session tables).
/// Scoped like the summary. Slim by default (100 sessions, no day×model).
pub async fn report(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Json<UsageReport>> {
    let days = q.days.unwrap_or(30).clamp(1, 3650);
    let opts = otto_usage::ReportOptions {
        sessions_limit: q
            .sessions_limit
            .unwrap_or(REPORT_DEFAULT_SESSIONS)
            .clamp(1, otto_usage::REPORT_SESSION_LIMIT),
        daily_models: q
            .include
            .as_deref()
            .is_some_and(|i| i.split(',').any(|t| t.trim() == "daily_models")),
    };
    let all_sessions = all_sessions(&ctx).await?;
    let own = own_session_ids(&user, &all_sessions);
    let otto_only = own.is_some() || q.otto_only.unwrap_or(true);
    let scope = match &own {
        Some(ids) => UsageScope::Sessions(ids),
        None => UsageScope::All,
    };
    let offset = q.sessions_offset.unwrap_or_default();
    let history = q
        .include
        .as_deref()
        .is_some_and(|i| i.split(',').any(|t| t.trim() == "unmetered_sessions"))
        && ctx.usage.recording_enabled();
    let (mut report, totals) = ctx
        .usage
        .report_snapshot(days, otto_only, scope, opts, history, offset)
        .await
        .map_err(ApiError)?;
    if q.include
        .as_deref()
        .is_some_and(|i| i.split(',').any(|t| t.trim() == "breakdown"))
    {
        // The opt-in detail scan may be unavailable on older stores. Keep
        // the main report usable and distinguish unavailable from empty.
        if ctx
            .usage
            .add_report_breakdown(&mut report, scope, &all_sessions, &ctx.pool, &user.id)
            .await
            .is_err()
        {
            tracing::warn!("usage: detailed report unavailable");
        }
    }
    enrich_sessions(&ctx, &user.id, &mut report.sessions, &all_sessions).await;
    if history {
        let (count, mut rows) = otto_usage::history::unmetered_history(
            &all_sessions,
            &totals,
            (!user.is_root).then_some(user.id.as_str()),
            days,
            opts.sessions_limit as usize,
            offset as usize,
        );
        enrich_sessions(&ctx, &user.id, &mut rows, &all_sessions).await;
        report.unmetered_sessions = Some(rows);
        report.unmetered_session_count = Some(count);
    }
    active_limit_providers_cached(&ctx.manager)
        .await
        .0
        .canonicalize_report(&mut report);
    Ok(Json(report))
}

/// `POST /usage/ccusage-check {days?}` — opt-in cross-check against
/// sandboxed local ccusage (root only, includes external sessions).
/// Problems come back as `ran: false` + `error`.
pub async fn ccusage_check(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<CcusageCheckReq>>,
) -> ApiResult<Json<CcusageCheck>> {
    require_root(&user)?;
    let days = body.and_then(|Json(b)| b.days).unwrap_or(7);
    Ok(Json(ctx.usage.ccusage_check(days).await))
}

/// `GET /usage/by-kind?days=N` — per-feature (review / product / channel /
/// agent / …) token + cost rollup over the window (scoped like the summary). Same classification
/// as the top-session `kind` badge; pricing is reused untouched.
pub async fn by_kind(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<WindowDays>,
) -> ApiResult<Json<Vec<FeatureUsage>>> {
    let days = q.days.unwrap_or(30).clamp(1, 3650);
    let all_sessions = all_sessions(&ctx).await?;
    let own = own_session_ids(&user, &all_sessions);
    let totals = if let Some(ids) = own {
        ctx.usage
            .summary_with_totals(days, true, UsageScope::Sessions(&ids))
            .await?
            .1
    } else {
        ctx.usage
            .session_totals_shared(days, q.otto_only.unwrap_or(true))
            .await?
    };
    Ok(Json(classify_features(&totals, &all_sessions, &user)))
}

/// The scoped query has already excluded other sessions. Only build labels
/// for this caller, and never issue a second machine-wide query to classify.
fn classify_features(
    totals: &[SessionTotals],
    all_sessions: &[otto_state::UsageLabelRow],
    user: &otto_core::domain::User,
) -> Vec<FeatureUsage> {
    let active: HashSet<&str> = totals.iter().map(|t| t.session_id.as_str()).collect();
    let labels: HashMap<String, String> = all_sessions
        .iter()
        .filter(|s| (user.is_root || s.created_by == user.id) && active.contains(s.id.as_str()))
        .map(|s| (s.id.clone(), session_kind_label(s)))
        .collect();
    otto_usage::UsageEngine::classify_features(totals, |t| feature_label(&labels, t))
}

fn feature_label(labels: &HashMap<String, String>, t: &SessionTotals) -> String {
    match labels.get(&t.session_id) {
        Some(label) => label.clone(),
        None if t.workspace_id == otto_usage::EXTERNAL_WORKSPACE => "external".to_string(),
        None => "deleted".to_string(),
    }
}

// ClickHouse renders last_ts in the host's calendar with millisecond precision.
// Apply the same clock to SQLite times, including when the browser is remote.
fn host_time(stamp: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(stamp)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S%.3f")
                .to_string()
        })
        .unwrap_or_else(|_| stamp.to_owned())
}

async fn enrich_sessions(
    ctx: &ServerCtx,
    caller: &str,
    sessions: &mut [otto_usage::SessionUsage],
    all_sessions: &[otto_state::UsageLabelRow],
) {
    if sessions.is_empty() {
        return;
    }
    let needed_ids: HashSet<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
    let mut names = otto_state::SessionsRepo::new(ctx.pool.clone())
        .usage_display_names(caller, &needed_ids)
        .await
        .unwrap_or_default();
    let sess_map: HashMap<&str, &otto_state::UsageLabelRow> = all_sessions
        .iter()
        .filter(|s| needed_ids.contains(s.id.as_str()))
        .map(|s| (s.id.as_str(), s))
        .collect();
    for s in sessions.iter_mut() {
        s.fallback_priced = s.price_bases.iter().any(|b| b == "fallback");
        let Some(sess) = sess_map.get(s.session_id.as_str()) else {
            s.historical = s.workspace_id != otto_usage::EXTERNAL_WORKSPACE;
            continue;
        };
        s.historical = sess.historical;
        if sess.created_by == caller
            && (s.provider == sess.provider || sess.provider_slug.as_ref() == Some(&s.provider))
        {
            s.provider_slug = sess.provider_slug.clone();
        }
        s.first_active = Some(host_time(&sess.created_at));
        if s.last_active.contains('T') {
            s.last_active = host_time(&s.last_active);
        }
        let title = sess.title.trim();
        if !title.is_empty() {
            s.title = Some(title.to_string());
        }
        s.kind = Some(session_kind_label(sess));
        if let Some(row) = names.remove(&s.session_id) {
            if row.provider == s.provider {
                s.account_label = row.account_label;
            }
            s.workspace_name = row.workspace_name;
        }
    }
}

/// Derive a short usage-kind label for an Otto session: prefer the meta `source`
/// tag set by the review/product/channel runners (a review's summarizer is part
/// of that review), else the lowercase `sessions.kind` (`agent` / `connection`).
fn session_kind_label(s: &otto_state::UsageLabelRow) -> String {
    match s.source.as_deref() {
        Some("product-analysis" | "product-plan") => "product".to_string(),
        Some("review_summarizer") => "review".to_string(),
        Some(other) => other.to_string(), // "review", "channel"
        None => s.kind.clone(),
    }
}

/// `GET /usage/metrics?minutes=N` — system metrics time-series (root).
pub async fn metrics(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<WindowMinutes>,
) -> ApiResult<Json<Vec<MetricPoint>>> {
    require_root(&user)?;
    let minutes = q.minutes.unwrap_or(60).clamp(1, 60 * 24 * 30);
    Ok(Json(ctx.usage.metrics(minutes).await.map_err(ApiError)?))
}

/// The read-only usage routes (`protected_routes` is at its size limit).
pub fn read_routes() -> axum::Router<ServerCtx> {
    use crate::fast_routing::{get, post, put, FastRouter};
    FastRouter::new()
        .route("/usage/status", get(status))
        .route("/usage/summary", get(summary))
        .route("/usage/by-kind", get(by_kind))
        .route("/usage/report", get(report))
        .route("/usage/metrics", get(metrics))
        .route("/usage/limits", get(limits))
        .route(
            "/usage/budgets/unattended",
            get(unattended).put(put_unattended),
        )
        .route("/usage/limits/claude-check", put(limits_claude_check))
        .route("/usage/limits/claude-check/run", post(limits_claude_run))
        .into_router()
}

const ACTIVE_PROVIDERS_TTL: Duration = Duration::from_secs(60);
const LIMIT_FAMILIES: [&str; 5] = ["claude", "codex", "agy", "grok", "muse"];

type ActiveProvidersSnap = (
    Arc<otto_usage::limits::ActiveLimitProviders>,
    Arc<HashMap<&'static str, Option<String>>>,
);
struct ActiveProvidersEntry(
    Weak<otto_sessions::SessionManager>,
    u64,
    Instant,
    ActiveProvidersSnap,
);
static ACTIVE_PROVIDERS_CACHE: Mutex<Option<ActiveProvidersEntry>> = Mutex::new(None);

pub(crate) async fn active_limit_providers_cached(
    manager: &Arc<otto_sessions::SessionManager>,
) -> ActiveProvidersSnap {
    let (rev, weak) = (manager.providers().revision(), Arc::downgrade(manager));
    if let Some(ActiveProvidersEntry(w, r, at, val)) = ACTIVE_PROVIDERS_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        if w.strong_count() > 0
            && Weak::ptr_eq(w, &weak)
            && *r == rev
            && at.elapsed() < ACTIVE_PROVIDERS_TTL
        {
            return val.clone();
        }
    }
    let mgr = Arc::clone(manager);
    let computed = tokio::task::spawn_blocking(move || {
        let (reg, specs) = (mgr.providers(), mgr.providers().enabled_specs());
        let programs: HashMap<&'static str, Option<String>> = LIMIT_FAMILIES
            .into_iter()
            .map(|f| (f, reg.resolved_family_program(f)))
            .collect();
        let installed = LIMIT_FAMILIES
            .into_iter()
            .filter(|f| programs.get(f).is_some_and(Option::is_some));
        let active = otto_usage::limits::ActiveLimitProviders::from_specs_with_env(
            specs.iter().map(|(n, s)| {
                (
                    n.as_str(),
                    s.cmd.as_str(),
                    s.args.as_slice(),
                    s.model_family.as_deref(),
                    Some(&s.env),
                )
            }),
        )
        .with_installed_families(installed);
        (Arc::new(active), Arc::new(programs))
    })
    .await
    .unwrap_or_else(|_| (Arc::default(), Arc::default()));
    if manager.providers().revision() == rev {
        *ACTIVE_PROVIDERS_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(ActiveProvidersEntry(
            weak,
            rev,
            Instant::now(),
            computed.clone(),
        ));
    }
    computed
}

use otto_usage::limits as ul;

type Limits = ApiResult<Json<ul::LimitsResp>>;

/// `GET /usage/limits` — plan allowance left per provider login (`otto_usage::limits`).
pub async fn limits(
    State(ctx): State<ServerCtx>,
    CurrentUser(u): CurrentUser,
    Query(q): Query<ul::LimitsQuery>,
) -> Limits {
    let (rev, gen) = (ctx.manager.providers().revision(), ul::write_generation());
    if q.force_refresh() {
        ul::invalidate_response_cache();
    } else if let Some(r) = ul::cached_response(&u.id, u.is_root, &ctx.data_dir, rev) {
        return Ok(Json(r));
    }
    let (active, programs) = active_limit_providers_cached(&ctx.manager).await;
    if u.is_root {
        let p = Arc::clone(&programs);
        ul::refresh_cli_limits(&otto_transcript::roots::home_dir(), move |k| {
            p.get(k)?.clone()
        })
        .await;
    }
    let r =
        ul::remaining_limits_filtered(&ctx.pool, &u.id, u.is_root, &ctx.data_dir, Some(&active))
            .await
            .map_err(ApiError)?;
    ul::store_cached_response(&u.id, u.is_root, &ctx.data_dir, rev, gen, &r);
    Ok(Json(r))
}

/// `PUT /usage/limits/claude-check` — the opt-in "Check with Anthropic" switch.
pub async fn limits_claude_check(
    State(ctx): State<ServerCtx>,
    CurrentUser(u): CurrentUser,
    Json(req): Json<ul::ClaudeCheckReq>,
) -> Limits {
    ul::invalidate_response_cache();
    let (active, _) = active_limit_providers_cached(&ctx.manager).await;
    let r = ul::set_claude_check_filtered(
        &ctx.pool,
        &u.id,
        u.is_root,
        &ctx.data_dir,
        &req,
        Some(&active),
    )
    .await
    .map_err(ApiError)?;
    ul::invalidate_response_cache();
    Ok(Json(r))
}

/// `POST /usage/limits/claude-check/run` — run the opted-in check now (the login's own CLI).
pub async fn limits_claude_run(
    State(ctx): State<ServerCtx>,
    CurrentUser(u): CurrentUser,
    Json(req): Json<ul::ClaudeRunReq>,
) -> Limits {
    ul::invalidate_response_cache();
    let (active, programs) = active_limit_providers_cached(&ctx.manager).await;
    let cli = programs
        .get("claude")
        .and_then(|v| v.clone())
        .or_else(|| ctx.manager.provider_program("claude"));
    let res = ul::run_claude_check_filtered(
        &ctx.pool,
        &u.id,
        u.is_root,
        &ctx.data_dir,
        &req.key,
        cli,
        Some(&active),
    )
    .await
    .map_err(ApiError)?;
    ul::invalidate_response_cache();
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
pub struct UsageConfigReq {
    pub retain_session_titles: Option<bool>,
    pub enabled: Option<bool>,
    pub retention_days: Option<u32>,
    pub metrics_interval_secs: Option<u64>,
    pub clickhouse_path: Option<String>,
}

/// `PUT /usage/config` — update + persist config and apply it live (root).
pub async fn put_config(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<UsageConfigReq>,
) -> ApiResult<Json<UsageStatus>> {
    require_root(&user)?;

    let mut cfg = load_config(&ctx).await;
    if let Some(v) = req.retain_session_titles {
        cfg.retain_session_titles = v;
    }
    if let Some(v) = req.enabled {
        cfg.enabled = v;
    }
    if let Some(v) = req.retention_days {
        cfg.retention_days = v.clamp(1, 3650);
    }
    if let Some(v) = req.metrics_interval_secs {
        cfg.metrics_interval_secs = v.clamp(5, 3600);
    }
    if let Some(v) = req.clickhouse_path {
        cfg.clickhouse_path = Some(v).filter(|s| !s.trim().is_empty());
    }

    save_config(&ctx, &cfg).await?;
    *USAGE_LABELS_CACHE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    // Bring the engine up/down for enabled+path changes, then apply TTL (an
    // ALTER — CREATE IF NOT EXISTS won't change an existing table's TTL) and the
    // sampling interval.
    ctx.usage.reinit(cfg.clone()).await;
    ctx.usage.set_metrics_interval(cfg.metrics_interval_secs);
    let _ = ctx.usage.set_retention(cfg.retention_days).await;
    Ok(Json(ctx.usage.status().await))
}

/// `POST /usage/install` — verify the official ClickHouse release and
/// persist its path only after successful activation (root).
pub async fn install(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<UsageStatus>> {
    require_root(&user)?;
    let engine = Arc::clone(&ctx.usage);
    engine
        .install_clickhouse(move |cfg| async move {
            save_config(&ctx, &cfg).await.map_err(|error| error.0)?;
            *USAGE_LABELS_CACHE.lock().unwrap_or_else(|p| p.into_inner()) = None;
            Ok(())
        })
        .await
        .map_err(ApiError)?;
    Ok(Json(engine.status().await))
}

// ---------------------------------------------------------------------------
// Usage budgets (opt-in spend caps; secondary to MCP host config). The budget
// service itself — config, spend-vs-cap status and the admission check — is
// `crate::budget` (architecture-3-03); these are its two HTTP faces.
// ---------------------------------------------------------------------------

pub async fn unattended(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<otto_core::api::UnattendedStatus>> {
    require_root(&user)?;
    Ok(Json(
        budget::unattended::status(&ctx, &user.id, None).await?,
    ))
}

pub async fn put_unattended(
    auth: crate::auth::CurrentAuthContext,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(update): Json<otto_core::api::UnattendedUpdate>,
) -> ApiResult<Json<otto_core::api::UnattendedStatus>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    Ok(Json(
        budget::unattended::status(&ctx, &user.id, Some(update)).await?,
    ))
}

/// `GET /usage/budgets` — the budget config plus live status rows (spend vs cap)
/// over the configured window (root). Status is computed even when enforcement is
/// off, so the UI can preview caps before turning them on.
pub async fn budgets(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<UsageBudgetStatus>> {
    require_root(&user)?;
    let gate = BudgetGate::new(&ctx);
    // An unreadable stored config is an error (the page shows it with Retry),
    // never an empty, editable "no budgets" form (error-handling-5-07).
    let cfg = gate.try_config().await.map_err(ApiError)?;
    let status = gate.status(cfg).await;
    Ok(Json(ctx.usage.budget_view(&ctx.pool, status).await))
}

/// `PUT /usage/budgets` — replace + persist the budget config (root). Returns the
/// new config with refreshed status. Enforcement is whatever the body sets;
/// nothing is turned on implicitly.
pub async fn put_budgets(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(mut cfg): Json<UsageBudgetConfig>,
) -> ApiResult<Json<UsageBudgetStatus>> {
    require_root(&user)?;
    cfg.window_days = budget::budget_window(&cfg);
    let gate = BudgetGate::new(&ctx);
    gate.save_config(&cfg).await.map_err(ApiError)?;
    let status = gate.status(cfg).await;
    Ok(Json(ctx.usage.budget_view(&ctx.pool, status).await))
}

#[derive(Debug, Default, Deserialize)]
pub struct IngestUsageReq {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cache_write_1h_tokens: u64,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub billing_mode: String,
    #[serde(default)]
    pub duration_ms: u64,
}

/// `POST /ingest/usage` — record a token-usage event for the session named in
/// `X-Otto-Session` (verified against the per-session ingest token). Cost is
/// estimated from the model + tokens when not supplied. Always 204.
pub async fn ingest(
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
    Json(req): Json<IngestUsageReq>,
) -> StatusCode {
    let Some(sid) = headers
        .get("x-otto-session")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return StatusCode::NO_CONTENT;
    };
    let token = headers
        .get("x-otto-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !ctx.manager.verify_ingest_token(&sid, token) {
        return StatusCode::NO_CONTENT;
    }
    let Ok(session) = ctx.manager.get(&sid).await else {
        return StatusCode::NO_CONTENT;
    };

    ctx.usage.record(ingest_event(session, req));
    StatusCode::NO_CONTENT
}

fn ingest_event(session: otto_core::domain::Session, req: IngestUsageReq) -> UsageEvent {
    let reported = req.cost_usd.filter(|v| v.is_finite() && *v >= 0.0);
    let measured = req.input_tokens > 0
        || req.output_tokens > 0
        || req.cache_read_tokens > 0
        || req.cache_write_tokens > 0;
    let hour = req.cache_write_1h_tokens.min(req.cache_write_tokens);
    let cost = reported.unwrap_or_else(|| {
        otto_usage::estimate_cost_with_1h(
            &req.model,
            req.input_tokens,
            req.output_tokens,
            req.cache_read_tokens,
            req.cache_write_tokens,
            hour,
        )
    });

    // Resolve work-graph attribution from the session's meta_json["work"]. If
    // absent or malformed the WorkRef defaults to all-None (no dims written).
    let work_ref: WorkRef = session
        .meta
        .get("work")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let dims = work_ref.dimensions();
    let dim_val = |key: &str| -> String {
        dims.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };

    // Origin falls back to "ingest" so rows recorded through this endpoint are
    // never mistaken for transcript-tailer rows (which carry no dims at all —
    // the tailer's one-time dedup rebuild purges exactly that shape).
    let origin = {
        let o = dim_val("origin");
        if o.is_empty() {
            "ingest".to_string()
        } else {
            o
        }
    };
    UsageEvent {
        ts: None,
        workspace_id: session.workspace_id,
        session_id: session.id,
        provider: session.provider,
        price_basis: otto_usage::price_basis(&req.model, reported, measured).into(),
        priced_as_of: if reported.is_none() && measured {
            otto_usage::PRICED_AS_OF.into()
        } else {
            String::new()
        },
        cache_write_1h_tokens: hour,
        billing_mode: match req.billing_mode.as_str() {
            "api" | "subscription" => req.billing_mode,
            _ => String::new(),
        },
        account_id: req.account_id.trim().chars().take(128).collect(),
        model: req.model,
        kind: if req.kind.is_empty() {
            "completion".into()
        } else {
            req.kind
        },
        input_tokens: req.input_tokens,
        output_tokens: req.output_tokens,
        cache_read_tokens: req.cache_read_tokens,
        cache_write_tokens: req.cache_write_tokens,
        cost_usd: cost,
        duration_ms: req.duration_ms,
        // Work-graph dims (B1) — empty strings are omitted in JSON serialization
        // via `skip_serializing_if = "String::is_empty"` on each field.
        repo_id: dim_val("repo_id"),
        branch: dim_val("branch"),
        pr_number: dim_val("pr_number"),
        story_id: dim_val("story_id"),
        swarm_task_id: dim_val("swarm_task_id"),
        workflow_id: dim_val("workflow_id"),
        channel: dim_val("channel"),
        review_id: dim_val("review_id"),
        origin,
    }
}

#[cfg(test)]
mod ingest_tests;

// ---------------------------------------------------------------------------
// Work-graph attribution + cost forecast (B1)
// ---------------------------------------------------------------------------

mod reconciliation;

#[derive(Debug, Deserialize)]
pub struct AttributionQuery {
    pub detail: Option<String>,
    pub key: Option<String>,
    pub offset: Option<u32>,
    /// Include all sessions when absent for existing callers.
    pub otto_only: Option<bool>,
    /// Dimension to group by: repo|branch|pr|story|swarm_task|workflow|channel|review|origin
    pub by: Option<String>,
    /// Look-back window in days (default 30).
    pub days: Option<u32>,
}

/// `GET /usage/attribution?by=<dim>&days=N` — grouped cost/tokens by one
/// work-graph dimension (root). The empty key selects unassigned work.
pub async fn attribution(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<AttributionQuery>,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    require_root(&user)?;
    let by_str = q.by.as_deref().unwrap_or("origin");
    let dim = AttributionDimension::from_str(by_str).unwrap_or(AttributionDimension::Origin);
    let days = q.days.unwrap_or(30).clamp(1, 3650);
    let otto_only = q.otto_only.unwrap_or(false);
    if q.detail.as_deref() == Some("coverage") {
        return Ok(Json(reconciliation::coverage(&ctx, days, otto_only).await?).into_response());
    }
    if q.detail.as_deref() == Some("events") {
        let mut events = ctx
            .usage
            .attribution_events(
                &dim,
                days,
                otto_only,
                q.key.as_deref().unwrap_or_default(),
                q.offset.unwrap_or_default(),
            )
            .await
            .map_err(ApiError)?;
        let more = events.len() > 100;
        events.truncate(100);
        reconciliation::links(&ctx, &mut events).await?;
        return Ok(Json(serde_json::json!({"events":events,"more":more})).into_response());
    }
    let rows = ctx
        .usage
        .attribution_scoped(&dim, days, otto_only)
        .await
        .map_err(ApiError)?;
    Ok(Json(rows).into_response())
}

/// `POST /usage/forecast` — estimate cost before a run (root). Body:
/// `{feature, provider, est_tokens?}`. Returns `{projected_cost_usd, basis}`.
pub async fn forecast(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<ForecastReq>,
) -> ApiResult<Json<ForecastResp>> {
    require_root(&user)?;
    Ok(Json(ctx.usage.forecast(&req).await))
}

pub use otto_usage::activity::{trail_to_usage, trail_to_usage_with_work};

// ---------------------------------------------------------------------------
// Per-session tokens + cost (review A5)
// ---------------------------------------------------------------------------

/// `GET /sessions/{id}/usage` — this session's token + cost totals over its
/// whole recorded history (`null` when nothing was recorded or usage tracking
/// is unavailable — never a misleading 0). Session viewer (owner or workspace
/// admin, the transcript gate) + `Usage:View` (policy).
pub async fn session_usage(
    axum::extract::Path(id): axum::extract::Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Option<SessionTotals>>> {
    crate::routes::transcript::session_gate(
        &ctx,
        &user,
        &id,
        otto_core::domain::WorkspaceRole::Viewer,
    )
    .await?;
    if !ctx.usage.available() {
        return Ok(Json(None));
    }
    Ok(Json(ctx.usage.session_totals_for(&id, None).await))
}

#[derive(Debug, Deserialize)]
pub struct SessionsUsageQuery {
    /// Days of history to roll up (default 30, 1–365).
    pub days: Option<u32>,
}

/// `GET /workspaces/{wid}/sessions/usage` response.
#[derive(Debug, serde::Serialize)]
pub struct WorkspaceSessionsUsage {
    /// False when the usage engine is unavailable / disabled — the UI then
    /// hides every tokens/cost affordance instead of showing zeros.
    pub available: bool,
    pub days: u32,
    /// One row per session of this workspace the caller may see that has
    /// recorded usage in the window (sessions without usage are absent).
    pub sessions: Vec<SessionTotals>,
}

/// Keep the rollup rows for `visible` sessions only.
fn filter_session_totals(
    rows: &[SessionTotals],
    visible: &std::collections::HashSet<&str>,
) -> Vec<SessionTotals> {
    rows.iter()
        .filter(|r| visible.contains(r.session_id.as_str()))
        .cloned()
        .collect()
}

/// `GET /workspaces/{wid}/sessions/usage?days=30` — tokens + cost per session
/// of this workspace (the Agents sidebar's tokens sort / row tooltip). Same
/// visibility as the session list: a workspace admin (or root) sees every
/// session, anyone else only their own. Backed by `UsageEngine::sidebar_session_totals`.
/// `Usage:View` (policy) + workspace viewer (here).
pub async fn workspace_sessions_usage(
    axum::extract::Path(wid): axum::extract::Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<SessionsUsageQuery>,
) -> ApiResult<Json<WorkspaceSessionsUsage>> {
    use otto_core::domain::WorkspaceRole;
    crate::auth::require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    let days = q.days.unwrap_or(30).clamp(1, 365);
    if !ctx.usage.available() {
        return Ok(Json(WorkspaceSessionsUsage {
            available: false,
            days,
            sessions: Vec::new(),
        }));
    }
    let repo = otto_state::SessionsRepo::new(ctx.pool.clone());
    let admin = user.is_root
        || crate::auth::require_ws_role(&ctx, &user, &wid, WorkspaceRole::Admin)
            .await
            .is_ok();
    // Only the ids of the sessions the sidebar shows (live, foreground +
    // channel rows): it used to decode every row of the workspace — meta and
    // 1.9 k hidden review agents included — and return usage for all of them.
    let ids = repo
        .visible_ids(&wid, (!admin).then_some(&user.id))
        .await
        .map_err(ApiError)?;
    let visible: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    let rows = ctx
        .usage
        .sidebar_session_totals(days)
        .await
        .map_err(ApiError)?;
    Ok(Json(WorkspaceSessionsUsage {
        available: true,
        days,
        sessions: filter_session_totals(&rows, &visible),
    }))
}

#[cfg(test)]
mod session_usage_tests {
    use super::*;

    fn row(id: &str, tokens: u64) -> SessionTotals {
        SessionTotals {
            session_id: id.into(),
            workspace_id: "w".into(),
            provider: "claude".into(),
            events: 1,
            input_tokens: tokens,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            total_tokens: tokens,
            cost_usd: 0.5,
            ..Default::default()
        }
    }

    #[test]
    fn history_and_measurements_share_the_host_clock() {
        let utc = host_time("2026-12-11T23:15:00.321Z");
        assert_eq!(utc, host_time("2026-12-12T01:15:00.321+02:00"));
        assert_eq!(utc.len(), 23);
        assert_eq!(utc, host_time(&utc));
    }

    #[test]
    fn filter_keeps_only_visible_sessions() {
        let rows = vec![row("a", 10), row("b", 20), row("c", 30)];
        let visible: std::collections::HashSet<&str> = ["a", "c", "zzz"].into_iter().collect();
        let got = filter_session_totals(&rows, &visible);
        let ids: Vec<&str> = got.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(ids, vec!["a", "c"]);
    }
}

#[cfg(test)]
mod kind_label_tests {
    use super::{feature_label, session_kind_label};

    fn label(kind: &str, source: Option<&str>) -> String {
        session_kind_label(&otto_state::UsageLabelRow {
            id: "s".into(),
            provider: "codex".into(),
            provider_slug: None,
            last_active_at: "time".into(),
            historical: false,
            created_at: "time".into(),
            workspace_id: "w".into(),
            title: "t".into(),
            created_by: "u".into(),
            kind: kind.into(),
            source: source.map(str::to_string),
        })
    }

    #[test]
    fn the_review_summarizer_counts_as_review() {
        assert_eq!(label("agent", Some("review_summarizer")), "review");
        assert_eq!(label("agent", Some("review")), "review");
        assert_eq!(label("agent", Some("product-plan")), "product");
        assert_eq!(label("agent", Some("channel")), "channel");
        assert_eq!(label("connection", None), "connection");
    }

    /// A Threads session is labelled by its row (`thread`, or its source); a
    /// session with no row is `external` only when it ran outside Otto.
    #[test]
    fn threads_are_labelled_and_removed_sessions_are_not_external() {
        let totals = |session: &str, workspace: &str| otto_usage::SessionTotals {
            session_id: session.into(),
            workspace_id: workspace.into(),
            provider: "agy".into(),
            ..Default::default()
        };
        let labels: std::collections::HashMap<String, String> = [
            ("thread-1".to_string(), label("thread", None)),
            (
                "thread-2".to_string(),
                label("thread", Some("personal-agent")),
            ),
        ]
        .into();
        assert_eq!(feature_label(&labels, &totals("thread-1", "ws")), "thread");
        assert_eq!(
            feature_label(&labels, &totals("thread-2", "ws")),
            "personal-agent"
        );
        assert_eq!(feature_label(&labels, &totals("gone", "ws")), "deleted");
        assert_eq!(
            feature_label(&labels, &totals("cli-uuid", otto_usage::EXTERNAL_WORKSPACE)),
            "external"
        );
    }
}

#[cfg(test)]
mod scope_tests {
    use super::{all_sessions, own_ids, ServerCtx};

    #[tokio::test]
    async fn unavailable_session_labels_are_not_an_empty_scope() {
        let pool = crate::test_support::mem_pool().await;
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
        pool.close().await;
        let err = all_sessions(&ctx).await.unwrap_err();
        assert!(err.0.public_message().contains("session ownership"));
    }

    #[tokio::test]
    async fn report_with_breakdown_preserves_scope_when_storage_is_offline() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        let pool = crate::test_support::mem_pool().await;
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
        let app = super::read_routes().with_state(ctx);
        for is_root in [false, true] {
            let user = otto_core::domain::User {
                id: "reviewer".into(),
                username: "reviewer".into(),
                display_name: "Reviewer".into(),
                is_root,
                disabled: false,
                created_at: chrono::Utc::now(),
            };
            let req = Request::builder()
                .uri("/usage/report?days=7&otto_only=false&include=daily_models,breakdown")
                .extension(otto_core::auth::AuthUser(user))
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            let body: super::UsageReport = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body.days, 7);
            assert_eq!(body.scope, if is_root { "all" } else { "own" });
            assert_eq!(body.otto_only, !is_root);
            assert!(body.breakdown.is_none());
        }
    }

    #[test]
    fn root_sees_everything_others_only_their_sessions() {
        let rows = [("s1", "alice"), ("s2", "bob"), ("s3", "alice")];
        assert_eq!(own_ids(true, "alice", rows.iter().copied()), None);
        assert_eq!(
            own_ids(false, "alice", rows.iter().copied()),
            Some(vec!["s1".to_string(), "s3".to_string()])
        );
        assert_eq!(own_ids(false, "carol", rows.iter().copied()), Some(vec![]));
    }
}
