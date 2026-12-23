use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::{Error, Result};
use otto_security::routes_discovery::RouteDiscoveryReport;
use otto_security::{
    ManageScan, RuntimeHints, ScanDetail, ScanSettings, ScanSummary, SeverityCounts,
    StartScanRequest,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::ApiResult;
use crate::types::IdeTargetSpec;
use crate::IdeCtx;

async fn validate_local_root(
    ctx: &dyn IdeCtx,
    user: &User,
    data_dir: &std::path::Path,
    raw: String,
) -> Result<PathBuf> {
    let spec = IdeTargetSpec::local(raw.clone());
    ctx.authorize_local_target(user, &spec, false).await?;
    let root = tokio::fs::canonicalize(&raw)
        .await
        .map_err(|_| Error::Invalid("A project folder is unavailable.".into()))?;
    if !otto_core::auth::root_authority(user) {
        crate::target::enforce_non_root_path(&root)?;
    }
    if root.parent().is_none() || !tokio::fs::metadata(&root).await.is_ok_and(|m| m.is_dir()) {
        return Err(Error::Invalid("Choose a local project directory.".into()));
    }
    if data_dir.starts_with(&root) || root.starts_with(data_dir) {
        return Err(Error::Invalid(
            "Select a project folder outside Otto's data directory.".into(),
        ));
    }
    Ok(root)
}

async fn project_roots_with_name(
    ctx: &dyn IdeCtx,
    user: &User,
    id: &str,
) -> Result<(String, Vec<PathBuf>)> {
    let project = ctx
        .ide()
        .projects
        .list_for_user_with_ctx(ctx, user)
        .await?
        .into_iter()
        .find(|project| project.id == id)
        .ok_or_else(|| Error::NotFound("IDE project".into()))?;
    let project_name = if project.name.trim().is_empty() {
        id.to_owned()
    } else {
        project.name
    };
    let data_dir = tokio::fs::canonicalize(ctx.data_dir())
        .await
        .unwrap_or_else(|_| ctx.data_dir().to_path_buf());
    let primary_raw = project.primary_root.clone();
    let primary_spec = IdeTargetSpec::local(primary_raw);
    let primary_and_folders: Vec<String> = std::iter::once(project.primary_root)
        .chain(project.folders)
        .collect();
    let validate_primary_futs = primary_and_folders
        .into_iter()
        .map(|raw| validate_local_root(ctx, user, &data_dir, raw));
    let pool = ctx.pool();
    let (validated_primary, env_res) = tokio::join!(
        futures_util::future::try_join_all(validate_primary_futs),
        ctx.ide().environments.get_project_env(&pool, &primary_spec),
    );
    let mut roots = Vec::new();
    for root in validated_primary? {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    // Also merge roots attached via `ide_project_environments.additional_roots`.
    if let Ok(env) = env_res {
        if !env.additional_roots.is_empty() {
            let extra_futs = env
                .additional_roots
                .into_iter()
                .map(|extra| validate_local_root(ctx, user, &data_dir, extra));
            for res in futures_util::future::join_all(extra_futs).await {
                match res {
                    Ok(root) => {
                        if !roots.contains(&root) {
                            roots.push(root);
                        }
                    }
                    Err(error) => {
                        tracing::debug!(%error, project_id = %id, "skipping unavailable additional project root for security scan");
                    }
                }
            }
        }
    }
    Ok((project_name, roots))
}

pub(super) async fn project_roots(ctx: &dyn IdeCtx, user: &User, id: &str) -> Result<Vec<PathBuf>> {
    Ok(project_roots_with_name(ctx, user, id).await?.1)
}

pub(super) async fn project_runtime_hints(ctx: &dyn IdeCtx, roots: &[PathBuf]) -> RuntimeHints {
    ctx.ide().environments.ensure_hydrated(&ctx.pool()).await;
    let mut hints = RuntimeHints::default();
    let record =
        |hints: &mut RuntimeHints, key: String, env: &crate::types::IdeProjectEnvironment| {
            if let Some(go_root) = &env.go_root {
                hints.go_roots.insert(key.clone(), go_root.clone());
            }
            if let Some(node_home) = &env.node_home {
                hints.node_homes.insert(key.clone(), node_home.clone());
            }
            if let Some(py) = &env.python_interpreter {
                hints.python_interpreters.insert(key.clone(), py.clone());
            }
            if let Some(rust_tc) = &env.rust_toolchain {
                hints.rust_toolchains.insert(key.clone(), rust_tc.clone());
            }
            if let Some(java_home) = &env.java_home {
                hints.java_homes.insert(key, java_home.clone());
            }
        };
    for (idx, root) in roots.iter().enumerate() {
        let root_str = root.to_string_lossy().into_owned();
        let env = ctx
            .ide()
            .environments
            .cached_project_env(&root_str)
            .or_else(|| {
                ctx.ide()
                    .environments
                    .cached_project_env(&format!("local:{root_str}"))
            });
        if let Some(env) = env {
            if idx == 0 {
                // Project primary env serves as fallback for sibling roots without explicit overrides.
                record(&mut hints, String::new(), &env);
            }
            record(&mut hints, root_str, &env);
        }
    }
    hints
}

async fn resolve_requested_roots(
    all_roots: &[PathBuf],
    requested: &[String],
) -> Result<Vec<PathBuf>> {
    let mut selected = Vec::with_capacity(requested.len());
    for raw in requested {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(Error::Invalid("Scan root path cannot be empty.".into()));
        }
        let canon = tokio::fs::canonicalize(trimmed)
            .await
            .map_err(|_| Error::Invalid("Requested scan root is outside this project.".into()))?;
        if !all_roots.contains(&canon) {
            return Err(Error::Invalid(
                "Requested scan root is outside this project.".into(),
            ));
        }
        if !selected.contains(&canon) {
            selected.push(canon);
        }
    }
    Ok(selected)
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub(super) struct ProjectOverviewQuery {
    #[serde(default = "default_true")]
    pub(super) include_engines: bool,
    #[serde(default = "default_true")]
    pub(super) include_dast: bool,
    #[serde(default)]
    pub(super) include_latest_detail: bool,
}

// Review notes can be project-wide, even when only one saved report is
// visible. Keep the previous report and baseline comparison keys intact.
fn retain_visible_rows(scan: &mut ScanDetail, roots: &[PathBuf]) {
    scan.findings.retain(|item| {
        roots
            .iter()
            .any(|root| root == std::path::Path::new(&item.root))
    });
    scan.by_severity = Some(SeverityCounts::from_findings(&scan.findings));
    scan.finding_count = Some(scan.findings.len() as u32);
    let notes = &mut scan.annotations;
    if notes.suppressions.is_empty()
        && notes.in_progress.is_empty()
        && notes.false_positives.is_empty()
        && notes.outcomes.is_empty()
    {
        return;
    }
    let visible: std::collections::HashSet<_> = scan
        .findings
        .iter()
        .map(|f| f.fingerprint.as_str())
        .collect();
    notes.outcomes.retain(|fp, _| visible.contains(fp.as_str()));
    notes
        .in_progress
        .retain(|fp, _| visible.contains(fp.as_str()));
    notes
        .suppressions
        .retain(|fp, _| visible.contains(fp.as_str()) && !notes.in_progress.contains_key(fp));
    notes
        .false_positives
        .retain(|fp| notes.suppressions.contains_key(fp));
}

pub(super) async fn project(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(query): Query<ProjectOverviewQuery>,
) -> ApiResult<Json<Value>> {
    let roots = project_roots(&ctx, &user, &id).await?;
    let mut overview = ctx
        .ide()
        .security
        .project_with_options(&ctx.pool(), &id, query.include_engines, query.include_dast)
        .await?;
    overview.roots = roots
        .iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect();
    if query.include_latest_detail {
        if let Some(latest_id) = overview.scans.first().map(|s| s.id.clone()) {
            let hints = if ctx.ide().security.is_scan_live(&latest_id) {
                RuntimeHints::default()
            } else {
                project_runtime_hints(&ctx, &roots).await
            };
            if let Ok(mut scan) = ctx
                .ide()
                .security
                .detail_with_hints(&ctx.pool(), &id, &latest_id, &hints)
                .await
            {
                retain_visible_rows(&mut scan, &roots);
                overview.latest_detail = Some(scan);
            }
        }
    }
    let mut body = serde_json::to_value(&overview)
        .map_err(|err| Error::Internal(format!("serialize security overview: {err}")))?;
    if let Some(obj) = body.as_object_mut() {
        let catalog = otto_security::verifier::framework_catalog_summary();
        let languages: Vec<Value> = catalog
            .languages
            .iter()
            .map(|entry| {
                json!({
                    "language": entry.language,
                    "module": entry.module,
                    "count": entry.count,
                })
            })
            .collect();
        obj.insert(
            "verifier_catalog".to_owned(),
            json!({
                "verifier_version": catalog.verifier_version,
                "total_frameworks": catalog.total_frameworks,
                "languages": languages,
            }),
        );
    }
    Ok(Json(body))
}

pub(super) async fn configure(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(settings): Json<ScanSettings>,
) -> ApiResult<Json<ScanSettings>> {
    project_roots(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.ide()
            .security
            .configure(&ctx.pool(), &id, settings)
            .await?,
    ))
}

pub(super) async fn start(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<ScanSummary>)> {
    let request: StartScanRequest = if body.is_empty() {
        StartScanRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| Error::Invalid("Invalid scan request options.".into()))?
    };
    let scan = enqueue(&ctx, user, id, request.roots).await?;
    Ok((StatusCode::ACCEPTED, Json(scan)))
}

async fn enqueue(
    ctx: &Arc<dyn IdeCtx>,
    user: User,
    id: String,
    requested_roots: Vec<String>,
) -> Result<ScanSummary> {
    let all_roots = project_roots(ctx, &user, &id).await?;
    let explicit_subset = if requested_roots.is_empty() {
        None
    } else {
        Some(resolve_requested_roots(&all_roots, &requested_roots).await?)
    };
    let initial_roots = match &explicit_subset {
        Some(subset) => subset.clone(),
        None => {
            let settings = ctx.ide().security.settings(&ctx.pool(), &id).await?;
            let filtered: Vec<PathBuf> = all_roots
                .into_iter()
                .filter(|root| !settings.is_root_excluded(root))
                .collect();
            if filtered.is_empty() {
                return Err(Error::Invalid(
                    "All project roots are excluded in scan settings.".into(),
                ));
            }
            filtered
        }
    };
    let initial_root_strings: Vec<String> = initial_roots
        .iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect();
    let hints = project_runtime_hints(ctx, &initial_roots).await;

    let service = ctx.ide().security.clone();
    let pool = ctx.pool();
    let job_project = id.clone();
    let host = Arc::clone(ctx);
    let load_host = Arc::clone(ctx);
    service
        .enqueue_with_options(
            pool,
            id,
            initial_root_strings,
            hints,
            move || async move {
                let current_roots = project_roots(&host, &user, &job_project).await?;
                match explicit_subset {
                    Some(subset) => {
                        for root in &subset {
                            if !current_roots.contains(root) {
                                return Err(Error::Invalid(
                                    "Requested scan root is no longer part of this project.".into(),
                                ));
                            }
                        }
                        Ok(subset)
                    }
                    None => {
                        let settings = host
                            .ide()
                            .security
                            .settings(&host.pool(), &job_project)
                            .await?;
                        let filtered: Vec<PathBuf> = current_roots
                            .into_iter()
                            .filter(|root| !settings.is_root_excluded(root))
                            .collect();
                        if filtered.is_empty() {
                            return Err(Error::Invalid(
                                "All project roots are excluded in scan settings.".into(),
                            ));
                        }
                        Ok(filtered)
                    }
                }
            },
            move || {
                let ctx = load_host.clone();
                async move { ctx.security_scan_busy().await }
            },
        )
        .await
}

/// Called by the existing scheduled-task supervisor. The scheduled user is
/// re-authorized at each occurrence and again when the job leaves the queue.
pub async fn scheduled_tick<S: IdeCtx + Clone>(ctx: &S) -> Result<()> {
    scheduled_tick_dyn(Arc::new(ctx.clone())).await
}

async fn scheduled_tick_dyn(ctx: Arc<dyn IdeCtx>) -> Result<()> {
    otto_security::schedule::tick(&ctx.pool(), chrono::Utc::now(), |user, project| {
        super::security_dast::enqueue_scheduled(&ctx, user, project)
    })
    .await
}

pub(super) async fn detail(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, scan_id)): Path<(String, String)>,
) -> ApiResult<Json<ScanDetail>> {
    let roots = project_roots(&ctx, &user, &id).await?;
    let hints = if ctx.ide().security.is_scan_live(&scan_id) {
        RuntimeHints::default()
    } else {
        project_runtime_hints(&ctx, &roots).await
    };
    let mut scan = ctx
        .ide()
        .security
        .detail_with_hints(&ctx.pool(), &id, &scan_id, &hints)
        .await?;
    retain_visible_rows(&mut scan, &roots);
    Ok(Json(scan))
}

#[derive(Deserialize)]
pub(super) struct HistoryQuery {
    fingerprint: String,
    before: Option<i64>,
}

pub(super) async fn review_history(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, scan_id)): Path<(String, String)>,
    Query(query): Query<HistoryQuery>,
) -> ApiResult<Json<otto_security::triage::ReviewHistory>> {
    let roots = project_roots(&ctx, &user, &id).await?;
    Ok(Json(
        otto_security::triage::history(
            &ctx.pool(),
            &id,
            &scan_id,
            &query.fingerprint,
            &roots,
            query.before,
        )
        .await?,
    ))
}

/// Apply the same project authorization and root scope as report detail.
pub(super) async fn review_status(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, scan_id)): Path<(String, String)>,
) -> ApiResult<Json<otto_security::triage::ReviewStatus>> {
    let roots = project_roots(&ctx, &user, &id).await?;
    Ok(Json(
        otto_security::triage::review_status(&ctx.pool(), &id, &scan_id, &roots).await?,
    ))
}

pub(super) async fn cancel(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, scan_id)): Path<(String, String)>,
) -> ApiResult<Json<ScanSummary>> {
    project_roots(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.ide()
            .security
            .cancel(&ctx.pool(), &id, &scan_id)
            .await?,
    ))
}

pub(super) async fn manage(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(command): Json<ManageScan>,
) -> ApiResult<Json<Value>> {
    let roots = project_roots(&ctx, &user, &id).await?;
    let pool = ctx.pool();
    let reply = match command {
        ManageScan::PreviewSchedule { schedule } => json!(otto_security::schedule::preview(
            schedule,
            chrono::Utc::now()
        )?),
        ManageScan::SetSchedule { schedule } => {
            json!(otto_security::schedule::save(&pool, &id, &user.id, schedule).await?)
        }
        ManageScan::DismissFindings {
            scan_id,
            fingerprints,
            reason,
            false_positive,
        } => {
            otto_security::triage::dismiss_by(
                &pool,
                &id,
                &scan_id,
                &fingerprints,
                &reason,
                false_positive,
                Some(&user.id),
            )
            .await?;
            Value::Null
        }
        ManageScan::ReviewFinding {
            scan_id,
            fingerprint,
            decision,
            previous,
            expires_at,
            outcome,
            expected_event,
        } => {
            otto_security::triage::review_by(
                &pool,
                &id,
                &scan_id,
                &fingerprint,
                decision,
                previous,
                otto_security::triage::ReviewOptions {
                    actor: Some(&user.id),
                    expires_at,
                    outcome,
                    expected_event,
                },
            )
            .await?;
            Value::Null
        }
        ManageScan::SetSuppression {
            fingerprint,
            reason,
        } => {
            otto_security::preferences::set_suppression_by(
                &pool,
                &id,
                &fingerprint,
                reason.as_deref(),
                Some(&user.id),
            )
            .await?;
            Value::Null
        }
        ManageScan::SetBaseline { scan_id } => {
            otto_security::preferences::set_baseline(&pool, &id, scan_id.as_deref()).await?;
            Value::Null
        }
        ManageScan::ImportSarif { sarif } => {
            let (scan_id, counts) =
                otto_security::sarif::import_with_counts(&pool, &id, &roots, sarif).await?;
            json!({"scan_id": scan_id, "counts": counts})
        }
    };
    Ok(Json(reply))
}

pub(super) async fn export(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, scan_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let roots = project_roots(&ctx, &user, &id).await?;
    let hints = project_runtime_hints(&ctx, &roots).await;
    let scan = ctx
        .ide()
        .security
        .detail_with_hints(&ctx.pool(), &id, &scan_id, &hints)
        .await?;
    Ok(Json(
        otto_security::sarif::export_saved(&ctx.pool(), &id, &scan, &roots).await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ReportQuery {
    #[serde(default)]
    pub(super) format: Option<String>,
    #[serde(default)]
    pub(super) include_routes: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct DiscoverRoutesQuery {
    #[serde(default)]
    pub(super) refresh: bool,
}

pub(super) async fn discover_routes(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(query): Query<DiscoverRoutesQuery>,
) -> ApiResult<Json<RouteDiscoveryReport>> {
    let (project_name, roots) = project_roots_with_name(&*ctx, &user, &id).await?;
    let settings = ctx.ide().security.settings(&ctx.pool(), &id).await?;
    let report = ctx
        .ide()
        .security
        .discover_routes_cached(roots, project_name, settings, query.refresh)
        .await?;
    Ok(Json((*report).clone()))
}

pub(super) async fn report(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, scan_id)): Path<(String, String)>,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Response> {
    let (project_name, roots) = project_roots_with_name(&*ctx, &user, &id).await?;
    let hints = if ctx.ide().security.is_scan_live(&scan_id) {
        RuntimeHints::default()
    } else {
        project_runtime_hints(&ctx, &roots).await
    };
    let mut scan = ctx
        .ide()
        .security
        .detail_with_hints(&ctx.pool(), &id, &scan_id, &hints)
        .await?;
    retain_visible_rows(&mut scan, &roots);
    let include_routes = query.include_routes.unwrap_or(false);
    let routes = if include_routes {
        let settings = ctx.ide().security.settings(&ctx.pool(), &id).await?;
        Some(
            ctx.ide()
                .security
                .discover_routes_cached(roots, project_name.clone(), settings, false)
                .await?,
        )
    } else {
        None
    };

    match query
        .format
        .as_deref()
        .unwrap_or("markdown")
        .to_ascii_lowercase()
        .as_str()
    {
        "markdown" | "md" => {
            let body = otto_security::report_export::render_markdown(
                &project_name,
                &scan,
                routes.as_deref(),
            );
            Ok((
                [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
                body,
            )
                .into_response())
        }
        "json" => {
            let body =
                otto_security::report_export::render_json(&project_name, &scan, routes.as_deref());
            Ok(Json(body).into_response())
        }
        other => Err(Error::Invalid(format!(
            "Unsupported report format '{other}'. Use 'markdown' or 'json'."
        ))
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use super::super::security_dast::tests::{send_json, setup_fixture};
    use crate::IdeCtx;

    #[tokio::test]
    async fn review_status_contains_only_counts_for_saved_project_findings() {
        let (_tmp, ws, ctx, app, user) = setup_fixture().await;
        let (_, created) = send_json(
            &app,
            &user,
            Method::POST,
            "/ide/projects",
            Some(json!({"name":"Review","primary_root":ws.to_string_lossy()})),
        )
        .await;
        let project = created["project"]["id"].as_str().unwrap();
        let rows = json!([{
            "fingerprint":"example", "check":"sast", "engine":"fixture", "severity":"medium",
            "path":"example", "root":ws, "rule":"demo", "title":"Title", "description":"Details", "fix":""
        }]);
        sqlx::query(
            "INSERT INTO ide_security_scans(id,project_id,status,created_at,count,findings)
            VALUES ('saved',?,'completed','2026-01-01T00:00:00Z',1,?)",
        )
        .bind(project)
        .bind(rows.to_string())
        .execute(&ctx.pool())
        .await
        .unwrap();
        let base = format!("/ide/projects/{project}/security");
        let (status, _) = send_json(
            &app,
            &user,
            Method::POST,
            &format!("{base}/manage"),
            Some(json!({
                "action":"review_finding", "scan_id":"saved", "fingerprint":"example",
                "decision":{"state":"in_progress","repo_id":"repo","number":123}
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = send_json(
            &app,
            &user,
            Method::GET,
            &format!("{base}/scans/saved/review-status"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"total":1,"open":0,"in_progress":1,"not_relevant":0,"false_positives":0,"truncated":false,"skipped_engines":0})
        );
        let history_path = format!("{base}/scans/saved/review-history?fingerprint=example");
        let (status, events) = send_json(&app, &user, Method::GET, &history_path, None).await;
        assert_eq!(status, StatusCode::OK);
        let event = &events["events"][0];
        assert_eq!(event["actor_id"], user.id);
        assert_eq!(event["decision"]["number"], 123);
        assert_eq!(event["scope"], "report");
        assert!(event["previous"].is_null());
        // A saved row from a removed folder cannot turn into a clean CI pass.
        sqlx::query("UPDATE ide_security_scans SET findings = json_set(findings, '$[0].root', 'removed') WHERE id='saved'")
            .execute(&ctx.pool()).await.unwrap();
        let (status, _) = send_json(&app, &user, Method::GET, &history_path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, body) = send_json(
            &app,
            &user,
            Method::GET,
            &format!("{base}/scans/saved/review-status"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"total":0,"open":0,"in_progress":0,"not_relevant":0,
            "false_positives":0,"truncated":false,"skipped_engines":0,"scope_changed":true})
        );
        for suffix in ["", "/report?format=json"] {
            let path = format!("{base}/scans/saved{suffix}");
            let (status, body) = send_json(&app, &user, Method::GET, &path, None).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["findings"], json!([]));
            assert_eq!(body["annotations"]["in_progress"], json!({}));
            if !suffix.is_empty() {
                assert_eq!(body["summary"]["review"]["in_progress"], 0);
            }
        }
        ctx.ide().security.shutdown().await;
    }

    #[tokio::test]
    async fn overview_merges_additional_roots_and_start_validates_scope_and_excluded_roots() {
        let (_tmp, ws, ctx, app, user) = setup_fixture().await;
        let sibling = ws.parent().unwrap().join("sibling-repo");
        let outside = ws.parent().unwrap().join("outside-repo");
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // Create named project with primary_root = ws.
        let (status, created) = send_json(
            &app,
            &user,
            Method::POST,
            "/ide/projects",
            Some(json!({
                "name": "Multi Repo",
                "primary_root": ws.to_string_lossy(),
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "create project: {created}");
        let project_id = created["project"]["id"].as_str().unwrap().to_string();

        // Attach sibling via `ide_project_environments.additional_roots`.
        let (status, attach_resp) = send_json(
            &app,
            &user,
            Method::POST,
            "/ide/projects/folders",
            Some(json!({
                "target": { "kind": "local", "root": ws.to_string_lossy() },
                "folder_path": sibling.to_string_lossy(),
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "attach folder: {attach_resp}");

        let ws_str = ws.to_string_lossy().to_string();
        let sibling_str = sibling.to_string_lossy().to_string();

        // Overview lists both primary_root and additional_roots.
        let (status, overview) = send_json(
            &app,
            &user,
            Method::GET,
            &format!("/ide/projects/{project_id}/security"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "overview: {overview}");
        let listed_roots: Vec<String> = overview["roots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(listed_roots, vec![ws_str.clone(), sibling_str.clone()]);

        // Requesting a root outside the project is rejected with 400.
        let (status, err) = send_json(
            &app,
            &user,
            Method::POST,
            &format!("/ide/projects/{project_id}/security/scans"),
            Some(json!({ "roots": [outside.to_string_lossy()] })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "outside root: {err}");

        // Excluding ALL roots rejects a default whole-project scan with 400.
        let (status, cfg) = send_json(
            &app,
            &user,
            Method::PUT,
            &format!("/ide/projects/{project_id}/security"),
            Some(json!({
                "checks": ["secret"],
                "excludes": [],
                "parallelism": 1,
                "memory_mib": 1024,
                "timeout_secs": 180,
                "include_tests": false,
                "excluded_roots": [ws_str.clone(), sibling_str.clone()],
                "root_excludes": { sibling_str.clone(): ["generated/**"] }
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "configure: {cfg}");

        let (status, err) = send_json(
            &app,
            &user,
            Method::POST,
            &format!("/ide/projects/{project_id}/security/scans"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "all excluded: {err}");

        // Explicitly requesting an excluded root still accepts and records scanned_roots.
        let (status, started) = send_json(
            &app,
            &user,
            Method::POST,
            &format!("/ide/projects/{project_id}/security/scans"),
            Some(json!({ "roots": [sibling_str.clone()] })),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "explicit root: {started}");
        let scan_id = started["id"].as_str().unwrap().to_string();
        assert_eq!(started["scanned_roots"], json!([sibling_str]));

        // Clean up running scan.
        let _ = ctx
            .ide()
            .security
            .cancel(&ctx.pool(), &project_id, &scan_id)
            .await;
        ctx.ide().security.shutdown().await;
    }

    #[tokio::test]
    async fn discover_routes_aggregates_multi_repo_endpoints_and_synthesizes_openapi() {
        let (_tmp, ws, ctx, app, user) = setup_fixture().await;
        let sibling = ws.parent().unwrap().join("service-b");
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(
            ws.join("routes.go"),
            "package main\n\nimport \"github.com/gofiber/fiber/v2\"\n\nfunc getUser(c *fiber.Ctx) error { return nil }\n\nfunc main() {\n\tapp := fiber.New()\n\tapp.Get(\"/v1/users/:id\", getUser)\n\t_ = app.Listen(\":3000\")\n}\n",
        )
        .unwrap();
        std::fs::write(
            sibling.join("router.rs"),
            "fn r() { Router::new().route(\"/v1/payments\", post(pay)); }\n",
        )
        .unwrap();

        let (status, created) = send_json(
            &app,
            &user,
            Method::POST,
            "/ide/projects",
            Some(json!({
                "name": "Platform",
                "primary_root": ws.to_string_lossy(),
                "folders": [sibling.to_string_lossy()],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "create project: {created}");
        let project_id = created["project"]["id"].as_str().unwrap().to_string();

        let (status, routes) = send_json(
            &app,
            &user,
            Method::GET,
            &format!("/ide/projects/{project_id}/security/routes"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "routes: {routes}");
        assert_eq!(routes["roots_scanned"].as_array().unwrap().len(), 2);
        let endpoints = routes["endpoints"].as_array().unwrap();
        assert!(endpoints
            .iter()
            .any(|e| e["method"] == "GET" && e["path"] == "/v1/users/:id"));
        assert!(endpoints
            .iter()
            .any(|e| e["method"] == "POST" && e["path"] == "/v1/payments"));
        assert_eq!(routes["openapi_spec"]["openapi"], "3.0.3");
        assert!(routes["openapi_spec"]["paths"]["/v1/users/{id}"]["get"].is_object());

        // Security overview exposes programmatic Stage-2 verifier framework coverage.
        let (status, overview) = send_json(
            &app,
            &user,
            Method::GET,
            &format!(
                "/ide/projects/{project_id}/security?include_engines=false&include_dast=false"
            ),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "overview: {overview}");
        let expected = otto_security::verifier::framework_catalog_summary();
        let cat = &overview["verifier_catalog"];
        assert_eq!(cat["verifier_version"], json!(expected.verifier_version));
        assert_eq!(cat["total_frameworks"], json!(expected.total_frameworks));
        assert_eq!(
            cat["languages"].as_array().map(Vec::len),
            Some(expected.languages.len())
        );

        ctx.ide().security.shutdown().await;
    }
}
