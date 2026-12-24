//! Security Review targets and their accounts (docs/contracts/api.md
//! "Security review targets"; design docs/design/security-review-flow.md §a,
//! §b, §f). Every write is a person's own: `policy.rs` refuses agent, MCP and
//! shared credentials on these prefixes. No read ever carries a secret.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::cancel_signal::CancelSignal;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Result};
use otto_security::review::cases::{self, Picks};
use otto_security::review::checks::{self, CheckFinding};
use otto_security::review::profiles::{self, ProfileSpec, Secret, SecurityProfile};
use otto_security::review::targets::{self, ConfirmTarget, Resolution, SecurityTarget, TargetSpec};
use otto_security::review::{LoginTest, SecurityClient};
use otto_security::routes_discovery::safe_audit_paths;
use otto_security::{CancellationToken, Check, ScanSettings, SecurityScans};
use serde::Serialize;
use serde_json::{json, Value};

use super::ApiResult;
use crate::IdeCtx;

/// A target as every read returns it: with its accounts, masked.
#[derive(Serialize)]
pub(super) struct TargetView {
    #[serde(flatten)]
    target: SecurityTarget,
    profiles: Vec<SecurityProfile>,
}

async fn view(ctx: &dyn IdeCtx, target: SecurityTarget) -> Result<TargetView> {
    let profiles = profiles::list(&ctx.pool(), &target.id).await?;
    Ok(TargetView { target, profiles })
}

async fn editor(ctx: &dyn IdeCtx, user: &User, workspace: &str) -> Result<()> {
    ctx.roles()
        .check(user, &workspace.to_string(), WorkspaceRole::Editor)
        .await
}

async fn target_of(ctx: &dyn IdeCtx, user: &User, id: &str) -> Result<SecurityTarget> {
    let target = targets::get(&ctx.pool(), id)
        .await?
        .ok_or_else(|| Error::NotFound("security target".into()))?;
    editor(ctx, user, &target.workspace_id).await?;
    Ok(target)
}

async fn profile_of(ctx: &dyn IdeCtx, user: &User, id: &str) -> Result<SecurityProfile> {
    let profile = profiles::get(&ctx.pool(), id)
        .await?
        .ok_or_else(|| Error::NotFound("security profile".into()))?;
    target_of(ctx, user, &profile.target_id).await?;
    Ok(profile)
}

/// A target's repository is a folder inside one of the person's workspaces
/// (this one or any other they may open), or inside a repository registered
/// in one of them; the refusal says so and names this workspace's folder.
async fn repo_in_workspaces(
    ctx: &dyn IdeCtx,
    user: &User,
    workspace: &str,
    spec: &TargetSpec,
) -> Result<()> {
    let path = spec.repo_path.trim();
    if path.is_empty() {
        return Ok(());
    }
    let repo = tokio::fs::canonicalize(path)
        .await
        .map_err(|_| Error::Invalid(format!("There is no folder at {path}.")))?;
    let workspaces = otto_state::WorkspacesRepo::new(ctx.pool());
    let own = workspaces.get(&workspace.to_string()).await?;
    let mut mine = vec![own.clone()];
    for ws in workspaces.list_user_all().await? {
        let viewer = ctx.roles().check(user, &ws.id, WorkspaceRole::Viewer);
        if ws.id != own.id && viewer.await.is_ok() {
            mine.push(ws);
        }
    }
    let registered = otto_state::GitStore::new(ctx.pool())
        .list_all_repos()
        .await?;
    let registered = (registered.into_iter())
        .filter(|r| mine.iter().any(|ws| ws.id == r.workspace_id))
        .map(|r| r.path);
    for root in mine.iter().map(|ws| ws.root_path.clone()).chain(registered) {
        if tokio::fs::canonicalize(&root)
            .await
            .is_ok_and(|root| repo.starts_with(root))
        {
            return Ok(());
        }
    }
    Err(Error::Invalid(format!(
        "The repository must be a folder inside one of your workspaces (this one is {}) or inside a repository registered in one; {path} is in none.",
        own.root_path
    )))
}

async fn audit(ctx: &dyn IdeCtx, user: &User, action: &str, target: &str, detail: Value) {
    let entry = otto_state::NewAuditEntry {
        user_id: Some(user.id.to_string()),
        action: format!("security.{action}"),
        target: Some(format!("security_target:{target}")),
        detail: Some(detail),
        ip: None,
    };
    if let Err(error) = otto_state::AuditRepo::new(ctx.pool()).insert(entry).await {
        tracing::warn!(%error, "could not audit a security target change");
    }
}

/// A Security Review's targets (`(target_id, primary, secondary)` profile
/// ids), each in `workspace` and confirmed, with the chosen accounts (which
/// must be its own). The daemon's `SecurityHost` reads them.
pub async fn run_targets(
    pool: &otto_state::DbPool,
    workspace: &str,
    picks: &[(String, Option<String>, Option<String>)],
) -> Result<Vec<(SecurityTarget, Vec<SecurityProfile>)>> {
    let mut out = Vec::new();
    for (id, primary, secondary) in picks {
        let target = (targets::get(pool, id).await?)
            .filter(|t| t.workspace_id == workspace)
            .ok_or_else(|| Error::NotFound("security target".into()))?;
        target.live_confirmation()?;
        let all = profiles::list(pool, &target.id).await?;
        let mut chosen = Vec::new();
        for id in [primary, secondary].into_iter().flatten() {
            let p = all.iter().find(|p| &p.id == id).ok_or_else(|| {
                let name = &target.spec.name;
                Error::Invalid(format!("That account does not belong to target {name}."))
            })?;
            chosen.push(p.clone());
        }
        out.push((target, chosen));
    }
    Ok(out)
}

/// The authorization context every agent prompt of the run states, and the
/// targets' repositories (the source checks may read them wherever they are).
pub fn admission(loaded: &[(SecurityTarget, Vec<SecurityProfile>)]) -> (String, Vec<String>) {
    let mut repos = Vec::new();
    let mut text = String::from(
        "AUTHORIZED SECURITY REVIEW. The owner of these systems confirmed testing them, in this run only:",
    );
    for (t, accounts) in loaded {
        let names: Vec<_> = accounts.iter().map(|p| p.spec.name.as_str()).collect();
        let confirmed = t
            .confirmation
            .as_ref()
            .map_or("", |c| c.confirmed_at.as_str());
        text.push_str(&format!(
            "\n- {} = {} ({:?}), confirmed by the owner on {confirmed}; methods {}; never {}; accounts: {}.",
            t.spec.name,
            t.spec.base_url,
            t.spec.environment,
            t.spec.allowed_methods.join(", "),
            t.spec.path_excludes.join(", "),
            if names.is_empty() { "none".into() } else { names.join(", ") },
        ));
        repos.extend(Some(t.spec.repo_path.clone()).filter(|r| !r.is_empty()));
    }
    (text, repos)
}

/// The targets as the agents see them (names and each one's repository,
/// which may sit in another of the person's workspaces), never a credential.
pub fn agent_view(loaded: &[(SecurityTarget, Vec<SecurityProfile>)]) -> Value {
    let view = |(t, accounts): &(SecurityTarget, Vec<SecurityProfile>)| {
        json!({"name": t.spec.name, "base_url": t.spec.base_url, "repo_path": t.spec.repo_path,
            "environment": t.spec.environment,
            "allowed_methods": t.spec.allowed_methods, "path_excludes": t.spec.path_excludes,
            "expected": t.spec.expected, "request_budget": t.spec.request_budget,
            "accounts": accounts.iter().map(|p| json!({"name": p.spec.name, "role": p.spec.role}))
                .collect::<Vec<_>>()})
    };
    Value::Array(loaded.iter().map(view).collect())
}

/// The run's targets with the accounts picked for each, by name (the checks'
/// and cases' `Picks`); `picks` as for [`run_targets`].
pub async fn review_targets(
    pool: &otto_state::DbPool,
    workspace: &str,
    picks: &[(String, Option<String>, Option<String>)],
) -> Result<Vec<(SecurityTarget, Picks)>> {
    let loaded = run_targets(pool, workspace, picks).await?;
    let named = |chosen: &[SecurityProfile], id: &Option<String>| {
        let found = id
            .as_ref()
            .and_then(|id| chosen.iter().find(|p| &p.id == id));
        found.map(|p| p.spec.name.clone())
    };
    Ok((loaded.into_iter().zip(picks))
        .map(|((t, chosen), (_, primary, secondary))| {
            let (primary, secondary) = (named(&chosen, primary), named(&chosen, secondary));
            (t, Picks { primary, secondary })
        })
        .collect())
}

/// A flow finding (otto-flows' `JobFinding`, as data) from one daemon finding.
fn job_finding(f: CheckFinding) -> Value {
    let (check, finding) = (f.check.to_ascii_lowercase(), f.finding);
    json!({
        "finding": {"lens": format!("security:{check}"), "severity": finding.severity,
            "title": finding.title, "file_path": finding.path, "line_start": finding.line,
            "claim": finding.description,
            "evidence": if f.rule.is_empty() { finding.fix } else { f.rule }},
        "verdict": f.verdict,
        "meta": {"severity": finding.severity, "target": f.target, "engine": format!("otto:{check}"),
            "check": f.check, "rule": finding.rule, "request_ids": f.request_ids,
            "cwe": finding.cwe_ids.first(), "cve": finding.cve_ids.first()},
    })
}

/// A source finding as a daemon finding of check `D1` (no target, no verdict).
fn source_finding(check: &'static str, target: &str, finding: otto_security::Finding) -> Value {
    job_finding(CheckFinding {
        check,
        target: target.into(),
        verdict: None,
        rule: String::new(),
        request_ids: Vec::new(),
        finding,
    })
}

/// The Security Review's deterministic job for one run (design §c): D1 source
/// checks over `roots`, then per target D2 routes (from its repository, or
/// the first root), D3–D8 ([`checks::run`]), D9 Nuclei and D10 ZAP, as
/// picked in `checks` (the wizard's keys). Returns otto-flows' `ScanReport`
/// as data: findings, one Coverage note per check, and the route files.
pub async fn review_job(
    scans: &SecurityScans,
    client: &SecurityClient,
    run_id: &str,
    targets: &[(SecurityTarget, Picks)],
    checks: &[String],
    roots: &[PathBuf],
    cancel: &CancelSignal,
) -> Value {
    let picked = |k: &str| checks.iter().any(|c| c == k);
    // The engines stop on a token; the flow's signal ends it.
    let token = CancellationToken::new();
    let watch = tokio::spawn({
        let (signal, token) = (cancel.clone(), token.clone());
        async move {
            while !signal.sleep(std::time::Duration::from_secs(60)).await {}
            token.cancel();
        }
    });
    let idle = || async { false };
    let defaults = ScanSettings::default();
    let (mut findings, mut notes, mut context) = (Vec::new(), Vec::new(), Vec::new());

    let source: Vec<Check> = [
        ("deps", Check::Vulnerability),
        ("secrets", Check::Secret),
        ("iac", Check::Misconfiguration),
        ("sast", Check::Sast),
    ]
    .into_iter()
    .filter_map(|(k, c)| picked(k).then_some(c))
    .collect();
    if !source.is_empty() {
        let settings = ScanSettings {
            checks: source,
            ..defaults.clone()
        };
        match scans.scan_sources(roots, &settings, &token, &idle).await {
            Ok((_, found)) => {
                notes.push(format!("D1 source checks: {} findings", found.len()));
                findings.extend(found.into_iter().map(|f| source_finding("D1", "", f)));
            }
            Err(e) => notes.push(format!("D1 source checks did not run: {e}")),
        }
    }

    for (target, picks) in targets {
        let name = &target.spec.name;
        if cancel.is_cancelled() {
            notes.push(format!("D2–D10 {name}: the run was cancelled"));
            continue;
        }
        let repo = match target.spec.repo_path.trim() {
            "" => roots.first().cloned().unwrap_or_default(),
            path => path.into(),
        };
        let discovery =
            scans.discover_routes_cached(vec![repo.clone()], name.clone(), defaults.clone(), false);
        let routes = match token.run_until_cancelled(discovery).await {
            Some(Ok(routes)) => routes,
            Some(Err(e)) => {
                notes.push(format!("D2–D10 {name}: routes not discovered: {e}"));
                continue;
            }
            None => {
                notes.push(format!("D2–D10 {name}: the run was cancelled"));
                continue;
            }
        };
        notes.push(format!("D2 {name}: {} routes", routes.endpoints.len()));
        notes.extend(routes.notes.iter().map(|note| format!("D2 {name}: {note}")));
        let items: Vec<Value> = (routes.endpoints.iter())
            .map(|e| {
                json!({"title": format!("{} {}", e.method, e.path), "file": e.file,
                "line": e.line, "auth_hint": e.auth_hint})
            })
            .collect();
        let slug: String = (name.chars())
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        context.push(json!([format!("security-routes-{slug}.json"), items]));

        if picked("dast") {
            match checks::run(client, run_id, target, picks, &routes.endpoints).await {
                Ok(report) => {
                    notes.push(format!("{name}: ran {}", report.ran.join(", ")));
                    notes.extend(report.skipped);
                    findings.extend(report.findings.into_iter().map(job_finding));
                }
                Err(e) => notes.push(format!("D3–D8 {name} did not run: {e}")),
            }
        }
        for (key, check, label) in [("nuclei", "D9", "Nuclei"), ("zap", "D10", "ZAP")] {
            if !picked(key) {
                continue;
            }
            if cancel.is_cancelled() {
                notes.push(format!("{check} {label} {name}: the run was cancelled"));
                continue;
            }
            let ran = if key == "nuclei" {
                let paths: Vec<String> = safe_audit_paths(&routes, 50)
                    .into_iter()
                    .map(|e| e.path.clone())
                    .collect();
                checks::nuclei(
                    scans, client, run_id, target, picks, &repo, &paths, &defaults, &token,
                )
                .await
            } else {
                let spec = Some(&routes.openapi_spec);
                checks::zap(
                    scans, client, run_id, target, picks, &repo, spec, &defaults, &token,
                )
                .await
            };
            match ran {
                Ok((_, found)) => {
                    notes.push(format!("{check} {label} {name}: {} findings", found.len()));
                    findings.extend(found.into_iter().map(|f| source_finding(check, name, f)));
                }
                Err(e) => notes.push(format!("{check} {label} {name} did not run: {e}")),
            }
        }
    }
    watch.abort();
    json!({"findings": findings, "notes": notes, "context": context})
}

/// `otto.security_run_cases` for a run's targets: `caller` is its thread.
pub async fn run_cases(
    client: &SecurityClient,
    run_id: &str,
    caller: &str,
    targets: &[(SecurityTarget, Picks)],
    cases: Value,
) -> Result<Value> {
    let Value::Array(cases) = cases else {
        return Err(Error::Invalid("cases is a list".into()));
    };
    let outcome = cases::run_cases(client, run_id, caller, targets, cases).await?;
    Ok(serde_json::to_value(outcome)?)
}

/// The body of a profile write: the spec, plus the write-only `secret`.
fn profile_body(mut body: Value) -> Result<(ProfileSpec, Option<Secret>)> {
    let secret = body
        .as_object_mut()
        .and_then(|o| o.remove("secret"))
        .filter(|s| !s.is_null())
        .map(serde_json::from_value::<Secret>)
        .transpose()
        .map_err(|_| Error::Invalid("The secret is a username and password, or a value.".into()))?;
    let spec = serde_json::from_value(body)
        .map_err(|e| Error::Invalid(format!("invalid account: {e}")))?;
    Ok((spec, secret))
}

pub(super) async fn list(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<String>,
) -> ApiResult<Json<Vec<TargetView>>> {
    editor(ctx.as_ref(), &user, &wid).await?;
    let mut out = Vec::new();
    for target in targets::list(&ctx.pool(), &wid).await? {
        out.push(view(ctx.as_ref(), target).await?);
    }
    Ok(Json(out))
}

pub(super) async fn create(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<String>,
    Json(spec): Json<TargetSpec>,
) -> ApiResult<Json<TargetView>> {
    editor(ctx.as_ref(), &user, &wid).await?;
    repo_in_workspaces(ctx.as_ref(), &user, &wid, &spec).await?;
    let target = targets::create(&ctx.pool(), &wid, &user.id, spec).await?;
    let detail = json!({"name": target.spec.name, "base_url": target.spec.base_url});
    audit(ctx.as_ref(), &user, "target.create", &target.id, detail).await;
    Ok(Json(view(ctx.as_ref(), target).await?))
}

pub(super) async fn update(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(spec): Json<TargetSpec>,
) -> ApiResult<Json<TargetView>> {
    let old = target_of(ctx.as_ref(), &user, &id).await?;
    repo_in_workspaces(ctx.as_ref(), &user, &old.workspace_id, &spec).await?;
    let target = targets::update(&ctx.pool(), &id, spec).await?;
    let detail = json!({"name": target.spec.name, "base_url": target.spec.base_url,
        "confirmed": target.confirmation.is_some()});
    audit(ctx.as_ref(), &user, "target.update", &id, detail).await;
    Ok(Json(view(ctx.as_ref(), target).await?))
}

pub(super) async fn remove(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let target = target_of(ctx.as_ref(), &user, &id).await?;
    targets::delete(&ctx.pool(), ctx.secrets(), &id).await?;
    audit(
        ctx.as_ref(),
        &user,
        "target.delete",
        &id,
        json!({"name": target.spec.name}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn resolve(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<Resolution>> {
    let target = target_of(ctx.as_ref(), &user, &id).await?;
    Ok(Json(targets::resolve(&target.spec).await?))
}

pub(super) async fn confirm(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<ConfirmTarget>,
) -> ApiResult<Json<TargetView>> {
    target_of(ctx.as_ref(), &user, &id).await?;
    let target = targets::confirm(&ctx.pool(), &id, &user.id, req).await?;
    let addresses = target.confirmation.as_ref().map(|c| c.addresses.clone());
    let detail =
        json!({"name": target.spec.name, "base_url": target.spec.base_url, "addresses": addresses});
    audit(ctx.as_ref(), &user, "target.confirm", &id, detail).await;
    Ok(Json(view(ctx.as_ref(), target).await?))
}

pub(super) async fn create_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(target_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<SecurityProfile>> {
    target_of(ctx.as_ref(), &user, &target_id).await?;
    let (spec, secret) = profile_body(body)?;
    let secret = secret.ok_or_else(|| Error::Invalid("Enter the account's secret.".into()))?;
    let profile = profiles::create(&ctx.pool(), ctx.secrets(), &target_id, spec, secret).await?;
    let detail = json!({"profile": profile.spec.name, "role": profile.spec.role});
    audit(ctx.as_ref(), &user, "profile.create", &target_id, detail).await;
    Ok(Json(profile))
}

pub(super) async fn update_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<SecurityProfile>> {
    let old = profile_of(ctx.as_ref(), &user, &id).await?;
    let (spec, secret) = profile_body(body)?;
    let replaced = secret.is_some();
    let profile = profiles::update(&ctx.pool(), ctx.secrets(), &id, spec, secret).await?;
    let detail = json!({"profile": profile.spec.name, "secret_replaced": replaced});
    audit(
        ctx.as_ref(),
        &user,
        "profile.update",
        &old.target_id,
        detail,
    )
    .await;
    Ok(Json(profile))
}

pub(super) async fn delete_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let old = profile_of(ctx.as_ref(), &user, &id).await?;
    profiles::delete(&ctx.pool(), ctx.secrets(), &id).await?;
    let detail = json!({"profile": old.spec.name});
    audit(
        ctx.as_ref(),
        &user,
        "profile.delete",
        &old.target_id,
        detail,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn test_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<LoginTest>> {
    let profile = profile_of(ctx.as_ref(), &user, &id).await?;
    let client = ctx.ide().review_client(&ctx.pool(), ctx.secrets());
    let test = client.test_login(&id).await?;
    let detail = json!({"profile": profile.spec.name, "ok": test.ok, "status": test.status});
    audit(
        ctx.as_ref(),
        &user,
        "profile.test",
        &profile.target_id,
        detail,
    )
    .await;
    Ok(Json(test))
}
