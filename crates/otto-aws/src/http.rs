//! `/aws/*` REST router (contract: `docs/design/aws-k8s-consoles.md` §2,
//! mirrored in `docs/contracts/api.md` "AWS console").
//!
//! Resource authorization is checked before loading credentials or invoking AWS.
//! Page-level authorization is the server's policy table (`otto-server/src/policy.rs`,
//! "AWS console" block). Handlers additionally enforce resource grants, with one
//! exception: `import-kubeconfig` also creates a Kubernetes cluster row, so it
//! additionally requires `kubernetes:Admin` (checked here via
//! `GrantsRepo::check_global`). Mutations write audit rows.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::AuthUser;
use otto_core::domain::{Capability, Feature, Session};
use otto_core::{Error, Id};
use otto_state::{AuditRepo, GrantsRepo, NewAuditEntry};
use serde::{Deserialize, Serialize};

use crate::accounts::{
    AwsAccount, AwsPermissions, AwsService, AwsTestResp, LoginReq, UpsertAwsAccountReq,
};
use crate::discover::{self, DiscoverResp};
use crate::install::{self, AwsStatus, InstallJob};
use crate::regions::{self, RegionError};
use crate::{athena, ec2, eks, logs, metrics, rds, s3, sqs, AwsCtx};

/// Local problem-details mapper (orphan rule: cannot impl IntoResponse for
/// `otto_core::Error` here). Same table as otto-connections.
pub(crate) struct ApiErr(pub Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        ApiErr(e)
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiErr>;

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router(ctx: Arc<dyn AwsCtx>) -> Router {
    Router::new()
        // --- plumbing ---
        .route("/aws/status", get(status))
        .route("/aws/install", post(install_cli))
        .route("/aws/discover", get(discover_profiles))
        .route("/aws/regions", get(regions))
        // --- accounts ---
        .route("/aws/accounts", get(list_accounts).post(create_account))
        .route(
            "/aws/accounts/{id}",
            get(get_account)
                .patch(update_account)
                .delete(delete_account),
        )
        .route("/aws/accounts/{id}/test", post(test_account))
        .route("/aws/accounts/{id}/permissions", get(permissions))
        .route("/aws/accounts/{id}/login", post(login))
        // --- S3 (View) ---
        .route("/aws/accounts/{id}/s3/buckets", get(s3_buckets))
        .route(
            "/aws/accounts/{id}/s3/buckets/{bucket}/objects",
            get(s3_objects),
        )
        .route(
            "/aws/accounts/{id}/s3/buckets/{bucket}/object",
            get(s3_head).put(s3_upload).delete(s3_delete),
        )
        .route(
            "/aws/accounts/{id}/s3/buckets/{bucket}/presign",
            post(s3_presign),
        )
        .route(
            "/aws/accounts/{id}/s3/buckets/{bucket}/preview",
            get(s3_preview),
        )
        .route(
            "/aws/accounts/{id}/s3/buckets/{bucket}/download",
            get(s3_download),
        )
        .route(
            "/aws/accounts/{id}/s3/buckets/{bucket}/download-to",
            post(s3_download_to),
        )
        .route(
            "/aws/accounts/{id}/s3/download-jobs/{job}",
            get(s3_download_job),
        )
        .route(
            "/aws/accounts/{id}/s3/download-jobs/{job}/cancel",
            post(s3_download_cancel),
        )
        // --- SQS ---
        .route("/aws/accounts/{id}/sqs/queues", get(sqs_queues))
        .route(
            "/aws/accounts/{id}/sqs/queues/attributes",
            get(sqs_attributes),
        )
        .route("/aws/accounts/{id}/sqs/queues/peek", post(sqs_peek))
        .route("/aws/accounts/{id}/sqs/queues/send", post(sqs_send))
        .route(
            "/aws/accounts/{id}/sqs/queues/delete-message",
            post(sqs_delete_message),
        )
        .route("/aws/accounts/{id}/sqs/queues/purge", post(sqs_purge))
        .route(
            "/aws/accounts/{id}/sqs/queues/redrive",
            post(sqs_redrive).get(sqs_moves),
        )
        .route(
            "/aws/accounts/{id}/sqs/queues/redrive/cancel",
            post(sqs_stop),
        )
        // --- EC2 ---
        .route("/aws/accounts/{id}/ec2/instances", get(ec2_instances))
        .route(
            "/aws/accounts/{id}/ec2/instances/{instance_id}",
            get(ec2_instance),
        )
        .route(
            "/aws/accounts/{id}/ec2/instances/{instance_id}/start",
            post(ec2_start),
        )
        .route(
            "/aws/accounts/{id}/ec2/instances/{instance_id}/stop",
            post(ec2_stop),
        )
        .route(
            "/aws/accounts/{id}/ec2/instances/{instance_id}/reboot",
            post(ec2_reboot),
        )
        // --- Athena ---
        .route(
            "/aws/accounts/{id}/athena/workgroups",
            get(athena_workgroups),
        )
        .route(
            "/aws/accounts/{id}/athena/workgroups/{name}",
            get(athena_workgroup_detail),
        )
        .route("/aws/accounts/{id}/athena/databases", get(athena_databases))
        .route("/aws/accounts/{id}/athena/tables", get(athena_tables))
        .route("/aws/accounts/{id}/athena/history", get(athena_history))
        .route("/aws/accounts/{id}/athena/query", post(athena_query))
        .route("/aws/accounts/{id}/athena/query/{qid}", get(athena_status))
        .route(
            "/aws/accounts/{id}/athena/query/{qid}/cancel",
            post(athena_cancel),
        )
        // --- EKS ---
        .route("/aws/accounts/{id}/eks/clusters", get(eks_clusters))
        .route("/aws/accounts/{id}/eks/clusters/{name}", get(eks_cluster))
        .route(
            "/aws/accounts/{id}/eks/clusters/{name}/import-kubeconfig",
            post(eks_import_kubeconfig),
        )
        // --- RDS (View) ---
        .route("/aws/accounts/{id}/rds/instances", get(rds_instances))
        .route(
            "/aws/accounts/{id}/rds/instances/{identifier}",
            get(rds_instance),
        )
        // --- CloudWatch metrics (View) ---
        .route("/aws/accounts/{id}/metrics", get(cloudwatch_metrics))
        // --- CloudWatch Logs (View; Insights start/stop are read-only POSTs) ---
        .route("/aws/accounts/{id}/logs/groups", get(logs_groups))
        .route("/aws/accounts/{id}/logs/streams", get(logs_streams))
        .route("/aws/accounts/{id}/logs/events", get(logs_events))
        .route(
            "/aws/accounts/{id}/logs/insights",
            post(logs_insights_start),
        )
        .route(
            "/aws/accounts/{id}/logs/insights/{qid}",
            get(logs_insights_results),
        )
        .route(
            "/aws/accounts/{id}/logs/insights/{qid}/stop",
            post(logs_insights_stop),
        )
        .with_state(ctx)
}

/// One row of an "All regions" list: the per-region DTO plus its region.
#[derive(Debug, Clone, Serialize)]
pub struct Regional<T> {
    #[serde(flatten)]
    pub item: T,
    pub region: String,
}

/// Flatten a fan-out into region-tagged rows.
fn tag<T>(per_region: Vec<(String, Vec<T>)>) -> Vec<Regional<T>> {
    per_region
        .into_iter()
        .flat_map(|(region, items)| {
            items.into_iter().map(move |item| Regional {
                item,
                region: region.clone(),
            })
        })
        .collect()
}

/// Session info is computed for profile accounts only (keys accounts have no
/// sign-in to expire).
fn attach_session(index: &crate::creds::SsoIndex, account: &mut AwsAccount) {
    if account.auth_mode == crate::accounts::AuthMode::Profile {
        account.session = index.session_info(&account.id, account.profile.as_deref());
    }
    if let Some(exp) = crate::accounts::assumed_expiry(&account.id) {
        if account.session.as_ref().is_none_or(|s| s.expires_at > exp) {
            account.session = Some(crate::creds::SessionInfo {
                expires_at: exp,
                source: "credentials",
                refreshable: true,
            });
        }
    }
}

/// Best-effort audit row (failure is logged, never propagated).
async fn audit(
    ctx: &dyn AwsCtx,
    user: &Id,
    action: &str,
    target: String,
    detail: serde_json::Value,
) {
    if let Err(e) = AuditRepo::new(ctx.pool())
        .insert(NewAuditEntry {
            user_id: Some(user.clone()),
            action: action.to_string(),
            target: Some(target),
            detail: Some(detail),
            ip: None,
        })
        .await
    {
        tracing::warn!(action, "aws audit insert failed: {e}");
    }
}

/// Audit a write's OUTCOME — success and failure / refusal alike, as the k8s
/// console does: a refused (e.g. an agent's confirm) or failed mutation
/// attempt is as interesting as a successful one. `detail` gains `ok` and,
/// on failure, `error`.
async fn audit_outcome<T>(
    ctx: &dyn AwsCtx,
    user: &Id,
    action: &str,
    target: String,
    mut detail: serde_json::Value,
    result: &otto_core::Result<T>,
) {
    detail["ok"] = serde_json::json!(result.is_ok());
    if let Err(e) = result {
        if matches!(e, Error::Internal(_)) {
            tracing::error!(action = %action, target = %target, error = %e, "aws action internal error");
        }
        detail["error"] = serde_json::json!(e.public_message());
    }
    audit(ctx, user, action, target, detail).await;
}

// ---------------------------------------------------------------------------
// Plumbing
// ---------------------------------------------------------------------------

/// GET /aws/status — Aws:View
async fn status(State(ctx): State<Arc<dyn AwsCtx>>) -> Json<AwsStatus> {
    Json(install::status(ctx.data_dir()).await)
}

/// POST /aws/install — Aws:Admin. Idempotent while a job is running.
async fn install_cli(State(ctx): State<Arc<dyn AwsCtx>>) -> (StatusCode, Json<InstallJob>) {
    let job = install::installer().start(ctx.data_dir().to_path_buf(), ctx.events().clone());
    (StatusCode::ACCEPTED, Json(job))
}

/// GET /aws/discover — Aws:View. Names + metadata only, never key values.
async fn discover_profiles(
    State(_ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<DiscoverResp>> {
    crate::access::require_setup_authority(&user)?;
    let profiles = tokio::task::spawn_blocking(discover::discover)
        .await
        .map_err(|e| Error::Internal(format!("discover profiles: {e}")))?;
    Ok(Json(DiscoverResp { profiles }))
}

#[derive(Debug, Clone, Serialize)]
pub struct Region {
    pub code: &'static str,
    pub name: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegionsResp {
    pub regions: Vec<Region>,
}

/// Static commercial-partition region list (plus GovCloud).
pub const REGIONS: &[(&str, &str)] = &[
    ("us-east-1", "US East (N. Virginia)"),
    ("us-east-2", "US East (Ohio)"),
    ("us-west-1", "US West (N. California)"),
    ("us-west-2", "US West (Oregon)"),
    ("af-south-1", "Africa (Cape Town)"),
    ("ap-east-1", "Asia Pacific (Hong Kong)"),
    ("ap-south-1", "Asia Pacific (Mumbai)"),
    ("ap-south-2", "Asia Pacific (Hyderabad)"),
    ("ap-southeast-1", "Asia Pacific (Singapore)"),
    ("ap-southeast-2", "Asia Pacific (Sydney)"),
    ("ap-southeast-3", "Asia Pacific (Jakarta)"),
    ("ap-southeast-4", "Asia Pacific (Melbourne)"),
    ("ap-southeast-5", "Asia Pacific (Malaysia)"),
    ("ap-northeast-1", "Asia Pacific (Tokyo)"),
    ("ap-northeast-2", "Asia Pacific (Seoul)"),
    ("ap-northeast-3", "Asia Pacific (Osaka)"),
    ("ca-central-1", "Canada (Central)"),
    ("ca-west-1", "Canada West (Calgary)"),
    ("eu-central-1", "Europe (Frankfurt)"),
    ("eu-central-2", "Europe (Zurich)"),
    ("eu-west-1", "Europe (Ireland)"),
    ("eu-west-2", "Europe (London)"),
    ("eu-west-3", "Europe (Paris)"),
    ("eu-north-1", "Europe (Stockholm)"),
    ("eu-south-1", "Europe (Milan)"),
    ("eu-south-2", "Europe (Spain)"),
    ("il-central-1", "Israel (Tel Aviv)"),
    ("me-south-1", "Middle East (Bahrain)"),
    ("me-central-1", "Middle East (UAE)"),
    ("sa-east-1", "South America (São Paulo)"),
    ("us-gov-east-1", "AWS GovCloud (US-East)"),
    ("us-gov-west-1", "AWS GovCloud (US-West)"),
];

/// GET /aws/regions — Aws:View
async fn regions(State(_ctx): State<Arc<dyn AwsCtx>>) -> Json<RegionsResp> {
    Json(RegionsResp {
        regions: REGIONS
            .iter()
            .map(|(code, name)| Region { code, name })
            .collect(),
    })
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

/// GET /aws/accounts — Aws:View
async fn list_accounts(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<AwsAccount>>> {
    let pool = ctx.pool();
    let aws_cap = GrantsRepo::new(pool.clone())
        .capability_of(&user, Feature::Aws)
        .await?;
    if aws_cap < Capability::View {
        return Ok(Json(Vec::new()));
    }
    let accounts = AwsService::from_ctx(&ctx).list().await?;
    if accounts.is_empty() {
        return Ok(Json(Vec::new()));
    }
    // Load every enforced AWS account policy once (1 SQLite query instead of 2×N).
    let ra = otto_state::resource_access::ResourceAccessRepo::new(pool);
    let enforced = ra
        .enforced_policies(otto_core::access::ResourceKind::AwsAccount)
        .await?;
    let groups = if !user.disabled && !user.is_root && !enforced.is_empty() {
        ra.groups_for_user(&user.id).await?
    } else {
        Vec::new()
    };
    let mut visible = Vec::with_capacity(accounts.len());
    // One off-worker read of the ini files + SSO cache for the whole list.
    let index = crate::creds::SsoIndex::load_async().await;
    for mut account in accounts {
        let legacy;
        let policy = match enforced.get(&account.id) {
            Some(p) => p,
            None => {
                legacy = otto_core::access::AccessPolicy::legacy(
                    otto_core::access::ResourceKind::AwsAccount,
                    account.id.clone(),
                );
                &legacy
            }
        };
        let resource = otto_core::access::ResourceRef {
            kind: otto_core::access::ResourceKind::AwsAccount,
            id: account.id.clone(),
            child: None,
        };
        let can_discover = otto_rbac::resource_access::ResourceAccess::evaluate_policy(
            &user.id,
            user.is_root,
            user.disabled,
            &groups,
            policy,
            &resource,
            "discover",
        )?
        .allowed;
        if can_discover {
            attach_session(&index, &mut account);
            let can_cfg = otto_rbac::resource_access::ResourceAccess::evaluate_policy(
                &user.id,
                user.is_root,
                user.disabled,
                &groups,
                policy,
                &resource,
                "configure",
            )?
            .allowed
                && (policy.mode != otto_core::access::AccessMode::Legacy
                    || aws_cap >= Capability::Admin);
            if !can_cfg {
                account.redact_configuration();
            }
            visible.push(account);
        }
    }
    Ok(Json(visible))
}

/// POST /aws/accounts — Aws:Admin
async fn create_account(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<UpsertAwsAccountReq>,
) -> ApiResult<(StatusCode, Json<AwsAccount>)> {
    let a = AwsService::from_ctx(&ctx).create(&user.id, req).await?;
    Ok((StatusCode::CREATED, Json(a)))
}

/// GET /aws/accounts/{id} — Aws:View
async fn get_account(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<AwsAccount>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let mut account = AwsService::from_ctx(&ctx).get(&id).await?;
    let idx = crate::creds::SsoIndex::load_async().await;
    attach_session(&idx, &mut account);
    if !crate::access::can_configure(&ctx.pool(), &user, &id).await? {
        account.redact_configuration();
    }
    Ok(Json(account))
}

/// PATCH /aws/accounts/{id} — Aws:Admin
async fn update_account(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpsertAwsAccountReq>,
) -> ApiResult<Json<AwsAccount>> {
    crate::access::check(&ctx.pool(), &user, &id, "configure", None).await?;
    Ok(Json(
        AwsService::from_ctx(&ctx).update(&id, &user, req).await?,
    ))
}

/// DELETE /aws/accounts/{id} — Aws:Admin → 204
async fn delete_account(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "configure", None).await?;
    AwsService::from_ctx(&ctx).delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /aws/accounts/{id}/test — Aws:View
async fn test_account(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<AwsTestResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let mut result = AwsService::from_ctx(&ctx).test(&id).await?;
    if !crate::access::can_configure(&ctx.pool(), &user, &id).await? {
        result.identity = None;
        result.message = if result.ok {
            "Connection succeeded"
        } else {
            "Connection failed"
        }
        .into();
    }
    Ok(Json(result))
}

#[derive(Debug, Deserialize, Default)]
struct RefreshQuery {
    region: Option<String>,
    refresh: Option<bool>,
}

/// GET /aws/accounts/{id}/permissions?refresh= — Aws:View
async fn permissions(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<RefreshQuery>,
) -> ApiResult<Json<AwsPermissions>> {
    crate::access::check(&ctx.pool(), &user, &id, "configure", None).await?;
    Ok(Json(
        AwsService::from_ctx(&ctx)
            .permissions_in(&id, q.refresh.unwrap_or(false), q.region.as_deref())
            .await?,
    ))
}

/// POST /aws/accounts/{id}/login — Aws:Edit → Session (`aws sso login` PTY)
async fn login(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<LoginReq>,
) -> ApiResult<Json<Session>> {
    crate::access::check(&ctx.pool(), &user, &id, "configure", None).await?;
    Ok(Json(
        AwsService::from_ctx(&ctx)
            .login(&id, &req.workspace_id, &user.id)
            .await?,
    ))
}

// ---------------------------------------------------------------------------
// S3
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct TargetQ {
    target_revision: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct RegionQ {
    region: Option<String>,
}

/// GET /aws/accounts/{id}/s3/buckets?token=&max= — AwsS3:View
async fn s3_buckets(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<s3::BucketsQuery>,
) -> ApiResult<Json<s3::BucketsResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let mut response = s3::list_buckets_paged(&svc, &a, &q).await?;
    // Load caller grants, groups, and live account policy once before filtering
    // every bucket scope locally (M05).
    let authz = crate::access::AccountAuthorizer::load(&ctx.pool(), &user, &id).await?;
    let mut visible = Vec::with_capacity(response.buckets.len());
    for bucket in response.buckets {
        if authz.allowed("s3_list", Some(&bucket.name))? {
            visible.push(bucket);
        }
    }
    response.buckets = visible;
    Ok(Json(response))
}

/// GET /aws/accounts/{id}/s3/buckets/{bucket}/objects?prefix=&token=&max= — AwsS3:View
async fn s3_objects(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, bucket)): Path<(Id, String)>,
    Query(q): Query<s3::ObjectsQuery>,
) -> ApiResult<Json<s3::ObjectsResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "s3_list", Some(&bucket)).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(s3::list_objects(&svc, &a, &bucket, &q).await?))
}

/// GET /aws/accounts/{id}/s3/buckets/{bucket}/object?key= — AwsS3:View
async fn s3_head(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, bucket)): Path<(Id, String)>,
    Query(q): Query<s3::KeyQuery>,
) -> ApiResult<Json<s3::HeadResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "s3_read", Some(&bucket)).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        s3::head_object(&svc, &a, &bucket, &q.key, q.region.as_deref()).await?,
    ))
}

/// GET /aws/accounts/{id}/s3/buckets/{bucket}/preview?key=&max_bytes= — AwsS3:View
async fn s3_preview(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, bucket)): Path<(Id, String)>,
    Query(q): Query<s3::KeyQuery>,
) -> ApiResult<Json<s3::PreviewResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "s3_read", Some(&bucket)).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        s3::preview(&svc, &a, &bucket, &q.key, q.max_bytes, q.region.as_deref()).await?,
    ))
}

/// Filename for `Content-Disposition` — the key's last segment, quotes and
/// control chars stripped.
fn attachment_name(key: &str) -> String {
    let base = key
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("download");
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
        .collect();
    if clean.is_empty() {
        "download".into()
    } else {
        clean
    }
}

/// Build a valid RFC 5987 `Content-Disposition` header value for an S3 object
/// key, preserving `inline` vs `attachment` even when the filename contains
/// non-ASCII characters (e.g. macOS screenshot `\u{202f}` or Hebrew/CJK names).
fn s3_content_disposition(inline: bool, key: &str) -> String {
    let kind = if inline { "inline" } else { "attachment" };
    let raw = attachment_name(key);
    let ascii: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii()
                && (0x20..=0x7e).contains(&(ch as u8))
                && !matches!(ch, '"' | '\\' | ';')
            {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if raw.is_ascii() {
        format!("{kind}; filename=\"{ascii}\"")
    } else {
        let mut encoded = String::with_capacity(raw.len() * 3);
        for b in raw.as_bytes() {
            if b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'&'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
            {
                encoded.push(*b as char);
            } else {
                use std::fmt::Write;
                let _ = write!(&mut encoded, "%{b:02X}");
            }
        }
        format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
    }
}

/// GET /aws/accounts/{id}/s3/buckets/{bucket}/download?key= — AwsS3:View.
/// Streams `aws s3 cp s3://… -`; the child dies with the response body.
async fn s3_download(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, bucket)): Path<(Id, String)>,
    Query(q): Query<s3::KeyQuery>,
) -> ApiResult<Response> {
    crate::access::check(&ctx.pool(), &user, &id, "s3_read", Some(&bucket)).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let inline = q.inline.unwrap_or(false);
    let svc = if inline {
        svc
    } else {
        svc.verified_for(
            &a,
            q.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?
    };
    let mut dl = s3::download_with_cap(
        &svc,
        &a,
        &bucket,
        &q.key,
        q.region.as_deref(),
        inline,
        q.max_bytes,
    )
    .await?;
    dl.body = crate::access::guard_body(dl.body, ctx.pool(), user, id, Some(bucket), "s3_read");
    let ct = if inline {
        s3::inline_content_type(dl.head.content_type.as_deref(), &q.key)
    } else {
        dl.head
            .content_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".into())
    };
    let disposition = s3_content_disposition(inline, &q.key);
    let mut resp = Response::new(dl.body);
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&ct).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).unwrap_or(HeaderValue::from_static(if inline {
            "inline"
        } else {
            "attachment"
        })),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(dl.head.size));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    // An inline SVG/PDF must never run script or reach the network with the
    // daemon's origin: the sandbox CSP applies even when opened directly.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'",
        ),
    );
    Ok(resp)
}

/// PUT /aws/accounts/{id}/s3/buckets/{bucket}/object?key=&overwrite= — AwsS3:Edit
/// (`s3_write`, audited). A body with a Content-Length (≤ 5 GiB) streams into
/// `aws s3 cp - …` with no temp copy; a chunked body is spooled to an
/// Otto-owned temp file first. An existing key is a 409 unless `overwrite=true`.
async fn s3_upload(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, bucket)): Path<(Id, String)>,
    Query(q): Query<s3::UploadQuery>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> ApiResult<(StatusCode, Json<s3::UploadResp>)> {
    crate::access::check(&ctx.pool(), &user, &id, "s3_write", Some(&bucket)).await?;
    s3::validate_bucket(&bucket)?;
    s3::validate_key(&q.key)?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            q.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let overwrite = q.overwrite.unwrap_or(false);
    // HEAD only when the answer matters: a plain upload refuses an existing
    // key, and an agent replacing one on a production account needs a person.
    if s3::upload_needs_existence_check(a.environment, overwrite) {
        let exists = s3::object_exists(&svc, &a, &bucket, &q.key, q.region.as_deref()).await;
        if !overwrite {
            if exists? {
                return Err(Error::Conflict(format!(
                    "s3://{bucket}/{} already exists — confirm to replace it",
                    q.key
                ))
                .into());
            }
        } else {
            s3::check_overwrite_confirm(a.environment, overwrite, exists)?;
        }
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|c| !c.starts_with("application/x-www-form-urlencoded"));
    let too_large = || {
        Error::PayloadTooLarge(format!(
            "in-app uploads are capped at {} GiB — use `aws s3 cp` for bigger files",
            s3::UPLOAD_CAP / (1024 * 1024 * 1024)
        ))
    };
    let declared_len = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    // F9: a body with a known length streams straight into `s3 cp -` — no
    // temp copy of up to 5 GiB first. An interrupted body (client gone) kills
    // the child before EOF and aborts the multipart upload it started.
    let size = if let Some(len) = declared_len {
        if len > s3::UPLOAD_CAP {
            return Err(too_large().into());
        }
        s3::upload_stream(
            &svc,
            &a,
            &bucket,
            &q.key,
            body.into_data_stream(),
            len,
            content_type,
            q.region.as_deref(),
        )
        .await?
    } else {
        spool_and_upload(
            &svc,
            &a,
            &bucket,
            &q.key,
            body,
            content_type,
            q.region.as_deref(),
        )
        .await?
    };
    audit(
        &ctx,
        &user.id,
        "aws.s3.upload",
        format!("s3://{bucket}/{}", q.key),
        serde_json::json!({ "account_id": id, "bytes": size, "overwrite": overwrite }),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(s3::UploadResp {
            key: q.key.clone(),
            size,
        }),
    ))
}

/// Chunked body without a Content-Length: spool to an Otto-owned temp file
/// (≤ 5 GiB), then `aws s3 cp <tmp>` outside the CLI cap.
async fn spool_and_upload(
    svc: &AwsService,
    a: &otto_state::AwsAccountRow,
    bucket: &str,
    key: &str,
    body: axum::body::Body,
    content_type: Option<&str>,
    region: Option<&str>,
) -> otto_core::Result<u64> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let tmp_dir = crate::paths::owned_dir(&svc.data_dir, "tmp")?;
    let tmp = crate::paths::owned_file(&tmp_dir, &otto_core::new_id(), "")?;
    // Remove the spool file however this handler exits.
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(tmp.clone());
    let file = tokio::fs::File::create(&tmp)
        .await
        .map_err(|e| Error::Internal(format!("create upload spool file: {e}")))?;
    let mut writer = tokio::io::BufWriter::with_capacity(256 * 1024, file);
    let mut size: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Error::Invalid(format!("upload interrupted: {e}")))?;
        size += chunk.len() as u64;
        if size > s3::UPLOAD_CAP {
            return Err(Error::PayloadTooLarge(format!(
                "in-app uploads are capped at {} GiB — use `aws s3 cp` for bigger files",
                s3::UPLOAD_CAP / (1024 * 1024 * 1024)
            )));
        }
        writer
            .write_all(&chunk)
            .await
            .map_err(|e| Error::Internal(format!("write upload spool file: {e}")))?;
    }
    writer
        .flush()
        .await
        .map_err(|e| Error::Internal(format!("flush upload spool file: {e}")))?;
    drop(writer);
    s3::upload_file(svc, a, bucket, key, &tmp, content_type, region).await?;
    Ok(size)
}

/// DELETE /aws/accounts/{id}/s3/buckets/{bucket}/object?key=&confirm= — AwsS3:Edit
/// (`s3_delete`, audited). Prod accounts require `confirm` == the key.
async fn s3_delete(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, bucket)): Path<(Id, String)>,
    Query(q): Query<s3::DeleteQuery>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "s3_delete", Some(&bucket)).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            q.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let result = match s3::check_delete_confirm(a.environment, &a.name, &q) {
        Ok(()) => s3::delete_object(&svc, &a, &bucket, &q.key, q.region.as_deref()).await,
        Err(e) => Err(e),
    };
    audit_outcome(
        &ctx,
        &user.id,
        "aws.s3.delete",
        format!("s3://{bucket}/{}", q.key),
        serde_json::json!({ "account_id": id }),
        &result,
    )
    .await;
    result?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /aws/accounts/{id}/s3/buckets/{bucket}/presign — AwsS3:View
/// (`s3_read`: the link grants exactly the read the caller already has;
/// audited because it hands that read to whoever holds the URL).
async fn s3_presign(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, bucket)): Path<(Id, String)>,
    Query(rq): Query<RegionQ>,
    Json(req): Json<s3::PresignReq>,
) -> ApiResult<Json<s3::PresignResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "s3_read", Some(&bucket)).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let resp = s3::presign(&svc, &a, &bucket, &req, rq.region.as_deref()).await?;
    audit(
        &ctx,
        &user.id,
        "aws.s3.presign",
        format!("s3://{bucket}/{}", req.key),
        serde_json::json!({ "account_id": id, "expires_at": resp.expires_at }),
    )
    .await;
    Ok(Json(resp))
}

/// POST /aws/accounts/{id}/s3/buckets/{bucket}/download-to — AwsS3:View.
/// Large objects: the daemon writes `aws s3 cp` output straight to a file in
/// `local_dir` (never overwriting); poll the returned job for progress.
async fn s3_download_to(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, bucket)): Path<(Id, String)>,
    Json(req): Json<crate::s3_download::DownloadToReq>,
) -> ApiResult<Json<crate::s3_download::DownloadJob>> {
    crate::access::require_host_download_root(&ctx.pool(), &user).await?;
    crate::access::check(&ctx.pool(), &user, &id, "s3_read", Some(&bucket)).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            req.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    Ok(Json(
        crate::s3_download::start(&svc, &a, &bucket, &req).await?,
    ))
}

/// GET /aws/accounts/{id}/s3/download-jobs/{job} — AwsS3:View.
async fn s3_download_job(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, job)): Path<(Id, String)>,
) -> ApiResult<Json<crate::s3_download::DownloadJob>> {
    let j = crate::s3_download::status(&id, &job)?;
    crate::access::check(&ctx.pool(), &user, &id, "s3_read", Some(&j.bucket)).await?;
    Ok(Json(j))
}

/// POST /aws/accounts/{id}/s3/download-jobs/{job}/cancel — AwsS3:View.
async fn s3_download_cancel(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, job)): Path<(Id, String)>,
) -> ApiResult<Json<crate::s3_download::DownloadJob>> {
    let j = crate::s3_download::status(&id, &job)?;
    crate::access::check(&ctx.pool(), &user, &id, "s3_read", Some(&j.bucket)).await?;
    Ok(Json(crate::s3_download::cancel(&id, &job).await?))
}

// ---------------------------------------------------------------------------
// SQS
// ---------------------------------------------------------------------------

/// GET /aws/accounts/{id}/sqs/queues?prefix= — AwsSqs:View
async fn sqs_queues(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<sqs::QueuesQuery>,
) -> ApiResult<Json<sqs::QueuesResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(sqs::list_queues(&svc, &a, &q).await?))
}

/// GET /aws/accounts/{id}/sqs/queues/attributes?url= — AwsSqs:View
async fn sqs_attributes(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<sqs::UrlQuery>,
) -> ApiResult<Json<sqs::AttributesResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        sqs::attributes(&svc, &a, &q.url, q.region.as_deref()).await?,
    ))
}

/// POST /aws/accounts/{id}/sqs/queues/peek — AwsSqs:Edit. The receive pins
/// visibility timeout 0 (nothing is hidden), but SQS still bumps each
/// message's receive count — enough to dead-letter it on a queue with a
/// redrive policy — so the policy table grades the POST Edit, plus the
/// account's own `sqs_receive` operation, which is not `sqs_send` (S6-12).
/// For an Enforced account the feature guard lowers the tier to View and the
/// per-resource grant decides, exactly as for `sqs_send` — no extra global
/// check here, or a `sqs_receive` grant alone could never peek (S6-303).
async fn sqs_peek(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path(id): Path<Id>,
    Query(rq): Query<sqs::RegionQuery>,
    Json(req): Json<sqs::PeekReq>,
) -> ApiResult<Json<sqs::PeekResp>> {
    crate::access::check(&ctx.pool(), &user, &id, sqs::PEEK_OPERATION, None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    Ok(Json(sqs::peek(&svc, &a, &req, rq.region.as_deref()).await?))
}

/// POST /aws/accounts/{id}/sqs/queues/send — AwsSqs:Edit (audited)
async fn sqs_send(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path(id): Path<Id>,
    Query(rq): Query<sqs::RegionQuery>,
    Json(req): Json<sqs::SendReq>,
) -> ApiResult<Json<sqs::SendResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_send", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let result = sqs::send(&svc, &a, &req, rq.region.as_deref()).await;
    let message_id = result.as_ref().ok().map(|r| r.message_id.clone());
    audit_outcome(
        &ctx,
        &user.id,
        "aws.sqs.send",
        req.url.clone(),
        serde_json::json!({ "account_id": id, "message_id": message_id, "bytes": req.body.len() }),
        &result,
    )
    .await;
    Ok(Json(result?))
}

/// POST /aws/accounts/{id}/sqs/queues/delete-message — AwsSqs:Edit → 204
async fn sqs_delete_message(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path(id): Path<Id>,
    Query(rq): Query<sqs::RegionQuery>,
    Json(req): Json<sqs::DeleteMessageReq>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_delete", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let result = sqs::delete_message(&svc, &a, &req, rq.region.as_deref()).await;
    audit_outcome(
        &ctx,
        &user.id,
        "aws.sqs.delete_message",
        req.url.clone(),
        serde_json::json!({ "account_id": id }),
        &result,
    )
    .await;
    result?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /aws/accounts/{id}/sqs/queues/purge — AwsSqs:Edit (typed confirm) → 204
async fn sqs_purge(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path(id): Path<Id>,
    Query(rq): Query<sqs::RegionQuery>,
    Json(req): Json<sqs::PurgeReq>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_purge", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let result = sqs::purge(&svc, &a, &req, rq.region.as_deref()).await;
    audit_outcome(
        &ctx,
        &user.id,
        "aws.sqs.purge",
        req.url.clone(),
        serde_json::json!({ "account_id": id }),
        &result,
    )
    .await;
    result?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sqs_moves(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<sqs::MoveQuery>,
) -> ApiResult<Json<Vec<sqs::Move>>> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_redrive", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        sqs::moves(&svc, &a, &q.source_arn, q.region.as_deref()).await?,
    ))
}

async fn sqs_stop(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<sqs::RegionQuery>,
    Query(target): Query<TargetQ>,
    Json(req): Json<sqs::StopReq>,
) -> ApiResult<Json<Option<u64>>> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_redrive", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            q.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let result = sqs::stop(&svc, &a, &req, q.region.as_deref()).await;
    audit_outcome(
        &ctx,
        &user.id,
        "aws.sqs.redrive.cancel",
        req.source_arn,
        serde_json::json!({"account_id":id,"region":q.region}),
        &result,
    )
    .await;
    Ok(Json(result?))
}

/// POST /aws/accounts/{id}/sqs/queues/redrive — AwsSqs:Edit
async fn sqs_redrive(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path(id): Path<Id>,
    Query(rq): Query<sqs::RegionQuery>,
    Json(req): Json<sqs::RedriveReq>,
) -> ApiResult<Json<sqs::RedriveResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "sqs_redrive", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let result = sqs::redrive(&svc, &a, &req, rq.region.as_deref()).await;
    let task_handle = result.as_ref().ok().map(|r| r.task_handle.clone());
    audit_outcome(
        &ctx,
        &user.id,
        "aws.sqs.redrive",
        req.source_arn.clone(),
        serde_json::json!({ "account_id": id, "destination_arn": req.destination_arn, "task_handle": task_handle }),
        &result,
    )
    .await;
    Ok(Json(result?))
}

// ---------------------------------------------------------------------------
// EC2
// ---------------------------------------------------------------------------

/// GET /aws/accounts/{id}/ec2/instances?region=&state=&q= — AwsEc2:View
async fn ec2_instances(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ec2::InstancesQuery>,
) -> ApiResult<Json<Arc<serde_json::Value>>> {
    crate::access::check(&ctx.pool(), &user, &id, "ec2_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    if regions::is_all(q.region.as_deref()) {
        let key = regions::all_key(&id, "ec2", &q);
        let v = regions::cached_all(key, || async {
            let (list, note) = regions::enabled_regions(&svc, &a).await?;
            let (ok, mut region_errors) = regions::fan_out(list, |region| {
                let (svc, a, mut q) = (svc.clone(), a.clone(), q.clone());
                q.region = Some(region);
                async move { ec2::list_instances(&svc, &a, &q).await }
            })
            .await?;
            region_errors.extend(note);
            // A region whose list hit the page cap is partial, not complete.
            region_errors.extend(
                ok.iter()
                    .filter(|(_, r)| r.truncated)
                    .map(|(region, _)| RegionError::truncated(region, ec2::TRUNCATED_WHAT)),
            );
            let ok = ok.into_iter().map(|(region, r)| (region, r.instances));
            serde_json::to_value(AllRegions {
                instances: tag(ok.collect()),
                region_errors,
            })
            .map_err(Error::from)
        })
        .await?;
        return Ok(Json(v));
    }
    let r = ec2::list_instances(&svc, &a, &q).await?;
    let mut v = serde_json::to_value(&r).map_err(Error::from)?;
    if r.truncated {
        // The list views show `region_errors` inline: the same note here.
        let region = q.region.as_deref().filter(|r| !r.is_empty());
        let region = region.unwrap_or(&a.region);
        v["region_errors"] =
            serde_json::json!([RegionError::truncated(region, ec2::TRUNCATED_WHAT)]);
    }
    Ok(Json(Arc::new(v)))
}

/// `?region=all` response for EC2 / RDS (`instances`) — rows carry `region`.
#[derive(Debug, Serialize)]
struct AllRegions<T> {
    instances: Vec<Regional<T>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    region_errors: Vec<RegionError>,
}

/// `?region=all` response for EKS (`clusters`).
#[derive(Debug, Serialize)]
struct AllRegionsClusters<T> {
    clusters: Vec<Regional<T>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    region_errors: Vec<RegionError>,
}

/// GET /aws/accounts/{id}/ec2/instances/{instance_id}?region= — AwsEc2:View
async fn ec2_instance(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, instance_id)): Path<(Id, String)>,
    Query(q): Query<ec2::RegionQuery>,
) -> ApiResult<Json<ec2::InstanceDetail>> {
    crate::access::check(&ctx.pool(), &user, &id, "ec2_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        ec2::describe_instance(&svc, &a, &instance_id, q.region.as_deref()).await?,
    ))
}

async fn ec2_power(
    ctx: &dyn AwsCtx,
    user: &otto_core::domain::User,
    id: &Id,
    instance_id: &str,
    action: ec2::PowerAction,
    region: Option<&str>,
    body: Option<Json<ec2::ConfirmReq>>,
) -> ApiResult<Json<ec2::StateChangeResp>> {
    let svc = AwsService::from_ctx(ctx);
    let a = svc.get_row(id).await?;
    let revision = body.as_ref().and_then(|b| b.target_revision.as_deref());
    let svc = svc.verified_for(&a, region, revision, user).await?;
    let confirm = body.and_then(|Json(b)| b.confirm_id);
    let result = ec2::power(&svc, &a, instance_id, action, confirm.as_deref(), region).await;
    // The next all-regions refresh must show the new state, not a cached one.
    regions::invalidate(id);
    let (previous, current) = match &result {
        Ok(r) => (
            Some(r.previous_state.clone()),
            Some(r.current_state.clone()),
        ),
        Err(_) => (None, None),
    };
    audit_outcome(
        ctx,
        &user.id,
        &format!("aws.ec2.{}", action.as_str()),
        instance_id.to_string(),
        serde_json::json!({ "account_id": id, "region": region, "previous_state": previous, "current_state": current }),
        &result,
    )
    .await;
    Ok(Json(result?))
}

/// POST /aws/accounts/{id}/ec2/instances/{instance_id}/start?region= — AwsEc2:Edit
async fn ec2_start(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, instance_id)): Path<(Id, String)>,
    Query(q): Query<ec2::RegionQuery>,
    body: Option<Json<ec2::ConfirmReq>>,
) -> ApiResult<Json<ec2::StateChangeResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "ec2_start", None).await?;
    ec2_power(
        &ctx,
        &user,
        &id,
        &instance_id,
        ec2::PowerAction::Start,
        q.region.as_deref(),
        body,
    )
    .await
}

/// POST /aws/accounts/{id}/ec2/instances/{instance_id}/stop?region= — AwsEc2:Edit (typed confirm)
async fn ec2_stop(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, instance_id)): Path<(Id, String)>,
    Query(q): Query<ec2::RegionQuery>,
    body: Option<Json<ec2::ConfirmReq>>,
) -> ApiResult<Json<ec2::StateChangeResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "ec2_stop", None).await?;
    ec2_power(
        &ctx,
        &user,
        &id,
        &instance_id,
        ec2::PowerAction::Stop,
        q.region.as_deref(),
        body,
    )
    .await
}

/// POST /aws/accounts/{id}/ec2/instances/{instance_id}/reboot?region= — AwsEc2:Edit (typed confirm)
async fn ec2_reboot(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, instance_id)): Path<(Id, String)>,
    Query(q): Query<ec2::RegionQuery>,
    body: Option<Json<ec2::ConfirmReq>>,
) -> ApiResult<Json<ec2::StateChangeResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "ec2_reboot", None).await?;
    ec2_power(
        &ctx,
        &user,
        &id,
        &instance_id,
        ec2::PowerAction::Reboot,
        q.region.as_deref(),
        body,
    )
    .await
}

// ---------------------------------------------------------------------------
// Athena
// ---------------------------------------------------------------------------

/// GET /aws/accounts/{id}/athena/workgroups — AwsAthena:View
async fn athena_workgroups(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<athena::RegionQuery>,
) -> ApiResult<Json<athena::WorkgroupsResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        athena::workgroups(&svc, &a, q.region.as_deref()).await?,
    ))
}

/// GET /aws/accounts/{id}/athena/workgroups/{name}?region= — AwsAthena:View
async fn athena_workgroup_detail(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, name)): Path<(Id, String)>,
    Query(q): Query<athena::RegionQuery>,
) -> ApiResult<Json<athena::Workgroup>> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        athena::workgroup_detail(&svc, &a, &name, q.region.as_deref()).await?,
    ))
}

/// GET /aws/accounts/{id}/athena/databases?catalog= — AwsAthena:View
async fn athena_databases(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<athena::CatalogQuery>,
) -> ApiResult<Json<athena::DatabasesResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(athena::databases(&svc, &a, &q).await?))
}

/// GET /aws/accounts/{id}/athena/tables?database=&catalog= — AwsAthena:View
async fn athena_tables(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<athena::CatalogQuery>,
) -> ApiResult<Json<athena::TablesResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(athena::tables(&svc, &a, &q).await?))
}

/// GET /aws/accounts/{id}/athena/history?workgroup=&max= — AwsAthena:View
async fn athena_history(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<athena::HistoryQuery>,
) -> ApiResult<Json<athena::HistoryResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(athena::history(&svc, &a, &q).await?))
}

/// POST /aws/accounts/{id}/athena/query — AwsAthena:Edit (audited)
async fn athena_query(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path(id): Path<Id>,
    Query(rq): Query<athena::RegionQuery>,
    Json(req): Json<athena::QueryReq>,
) -> ApiResult<Json<athena::QueryStartedResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_query", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let resp = athena::start_query(&svc, &a, &req, rq.region.as_deref()).await?;
    audit(
        &ctx,
        &user.id,
        "aws.athena.execute",
        resp.query_execution_id.clone(),
        serde_json::json!({
            "account_id": id,
            "database": req.database,
            "workgroup": req.workgroup,
            "sql": req.sql.chars().take(2000).collect::<String>(),
        }),
    )
    .await;
    Ok(Json(resp))
}

/// GET /aws/accounts/{id}/athena/query/{qid}?token=&max= — AwsAthena:View
async fn athena_status(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, qid)): Path<(Id, String)>,
    Query(q): Query<athena::StatusQuery>,
) -> ApiResult<Json<athena::AthenaQueryStatus>> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(athena::status(&svc, &a, &qid, &q).await?))
}

/// POST /aws/accounts/{id}/athena/query/{qid}/cancel — AwsAthena:View → 204
async fn athena_cancel(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, qid)): Path<(Id, String)>,
    Query(q): Query<athena::RegionQuery>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "athena_query", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            q.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    athena::cancel(&svc, &a, &qid, q.region.as_deref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// EKS
// ---------------------------------------------------------------------------

/// GET /aws/accounts/{id}/eks/clusters?region=&token=&max= — AwsEks:View
async fn eks_clusters(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<eks::ClustersQuery>,
) -> ApiResult<Json<Arc<serde_json::Value>>> {
    crate::access::check(&ctx.pool(), &user, &id, "eks_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    if regions::is_all(q.region.as_deref()) {
        let key = regions::all_key(&id, "eks", &q);
        let v = regions::cached_all(key, || async {
            let (list, note) = regions::enabled_regions(&svc, &a).await?;
            let (ok, mut region_errors) = regions::fan_out(list, |region| {
                let (svc, a) = (svc.clone(), a.clone());
                async move { eks::list_clusters(&svc, &a, Some(&region)).await }
            })
            .await?;
            region_errors.extend(note);
            region_errors.extend(
                ok.iter()
                    .filter(|(_, r)| r.truncated || r.next_token.is_some())
                    .map(|(region, _)| RegionError::truncated(region, "100 clusters")),
            );
            let ok = ok.into_iter().map(|(region, r)| (region, r.clusters));
            serde_json::to_value(AllRegionsClusters {
                clusters: tag(ok.collect()),
                region_errors,
            })
            .map_err(Error::from)
        })
        .await?;
        return Ok(Json(v));
    }
    Ok(Json(Arc::new(
        serde_json::to_value(eks::list_clusters_paged(&svc, &a, &q).await?).map_err(Error::from)?,
    )))
}

/// GET /aws/accounts/{id}/eks/clusters/{name}?region= — AwsEks:View
async fn eks_cluster(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, name)): Path<(Id, String)>,
    Query(q): Query<eks::RegionQuery>,
) -> ApiResult<Json<eks::ClusterDetail>> {
    crate::access::check(&ctx.pool(), &user, &id, "eks_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        eks::describe_cluster(&svc, &a, &name, q.region.as_deref()).await?,
    ))
}

/// POST /aws/accounts/{id}/eks/clusters/{name}/import-kubeconfig?region= —
/// AwsEks:Edit **and** Kubernetes:Admin (creates a cluster row) → K8sCluster (201)
async fn eks_import_kubeconfig(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, name)): Path<(Id, String)>,
    Query(q): Query<eks::RegionQuery>,
    body: Option<Json<eks::ImportReq>>,
) -> ApiResult<(StatusCode, Json<eks::K8sCluster>)> {
    crate::access::check(&ctx.pool(), &user, &id, "eks_import", None).await?;
    GrantsRepo::new(ctx.pool())
        .check_global(
            &user,
            Feature::Kubernetes,
            Capability::Admin,
            "importing an EKS kubeconfig creates a Kubernetes cluster entry — requires kubernetes:Admin",
        )
        .await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            q.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let pool = ctx.pool();
    let cluster =
        eks::import_kubeconfig(&svc, &pool, &a, &name, &req, q.region.as_deref(), &user.id).await?;
    audit(
        &ctx,
        &user.id,
        "aws.eks.import_kubeconfig",
        name.clone(),
        serde_json::json!({ "account_id": id, "cluster_id": cluster.id, "kubeconfig_path": cluster.kubeconfig_path }),
    )
    .await;
    let _ = ctx
        .events()
        .send(otto_core::event::Event::K8sClusterUpdated {
            cluster_id: cluster.id.clone(),
            deleted: false,
        });
    Ok((StatusCode::CREATED, Json(cluster)))
}

// ---------------------------------------------------------------------------
// RDS
// ---------------------------------------------------------------------------

/// GET /aws/accounts/{id}/rds/instances?region=&q= — AwsRds:View
async fn rds_instances(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<rds::InstancesQuery>,
) -> ApiResult<Json<Arc<serde_json::Value>>> {
    crate::access::check(&ctx.pool(), &user, &id, "rds_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    if regions::is_all(q.region.as_deref()) {
        let key = regions::all_key(&id, "rds", &q);
        let v = regions::cached_all(key, || async {
            let (list, note) = regions::enabled_regions(&svc, &a).await?;
            let (ok, mut region_errors) = regions::fan_out(list, |region| {
                let (svc, a, mut q) = (svc.clone(), a.clone(), q.clone());
                q.region = Some(region);
                async move { rds::list_instances(&svc, &a, &q).await.map(|r| r.instances) }
            })
            .await?;
            region_errors.extend(note);
            serde_json::to_value(AllRegions {
                instances: tag(ok),
                region_errors,
            })
            .map_err(Error::from)
        })
        .await?;
        return Ok(Json(v));
    }
    Ok(Json(Arc::new(
        serde_json::to_value(rds::list_instances(&svc, &a, &q).await?).map_err(Error::from)?,
    )))
}

/// GET /aws/accounts/{id}/rds/instances/{identifier}?region= — AwsRds:View
async fn rds_instance(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, identifier)): Path<(Id, String)>,
    Query(q): Query<rds::RegionQuery>,
) -> ApiResult<Json<rds::InstanceDetail>> {
    crate::access::check(&ctx.pool(), &user, &id, "rds_view", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        rds::describe_instance(&svc, &a, &identifier, q.region.as_deref()).await?,
    ))
}

// ---------------------------------------------------------------------------
// CloudWatch metrics
// ---------------------------------------------------------------------------

/// GET /aws/accounts/{id}/metrics?namespace=&dim_name=&dim_value=&range=&region=&instance_type=
/// — Aws:View (policy) **and** View on the namespace's service key
/// (`aws_sqs` / `aws_ec2` / `aws_rds`, checked here: the path alone cannot
/// tell which service the metrics belong to).
async fn cloudwatch_metrics(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<metrics::MetricsQuery>,
) -> ApiResult<Json<Arc<metrics::MetricsResp>>> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", None).await?;
    let (ns, _) = metrics::resolve(&q)?;
    let feature = ns.feature();
    GrantsRepo::new(ctx.pool())
        .check_global(
            &user,
            feature,
            Capability::View,
            &format!("{} metrics require {}:View", ns.as_str(), feature.as_str()),
        )
        .await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(metrics::get_metrics(&svc, &a, &q).await?))
}

// ---------------------------------------------------------------------------
// CloudWatch Logs — authorised by the account's `metrics` (CloudWatch read)
// operation; the policy table grades every `/logs/*` route Aws:View.
// ---------------------------------------------------------------------------

/// GET /aws/accounts/{id}/logs/groups?prefix=&token=&max=&region=
async fn logs_groups(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<logs::GroupsQuery>,
) -> ApiResult<Json<logs::GroupsResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(logs::list_groups(&svc, &a, &q).await?))
}

/// GET /aws/accounts/{id}/logs/streams?group=&prefix=&token=&max=&region=
async fn logs_streams(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<logs::StreamsQuery>,
) -> ApiResult<Json<logs::StreamsResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(logs::list_streams(&svc, &a, &q).await?))
}

/// GET /aws/accounts/{id}/logs/events?group=&streams=&pattern=&start=&end=&token=&max=&region=
async fn logs_events(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<logs::EventsQuery>,
) -> ApiResult<Json<logs::EventsResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(logs::filter_events(&svc, &a, &q).await?))
}

/// POST /aws/accounts/{id}/logs/insights?region= — start a Logs Insights query.
async fn logs_insights_start(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path(id): Path<Id>,
    Query(rq): Query<logs::RegionQuery>,
    Json(req): Json<logs::InsightsReq>,
) -> ApiResult<Json<logs::InsightsStartedResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    Ok(Json(
        logs::start_insights(&svc, &a, &req, rq.region.as_deref()).await?,
    ))
}

/// GET /aws/accounts/{id}/logs/insights/{qid}?region=
async fn logs_insights_results(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, qid)): Path<(Id, String)>,
    Query(rq): Query<logs::RegionQuery>,
) -> ApiResult<Json<logs::InsightsResultsResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    Ok(Json(
        logs::insights_results(&svc, &a, &qid, rq.region.as_deref()).await?,
    ))
}

/// POST /aws/accounts/{id}/logs/insights/{qid}/stop?region= → 204
async fn logs_insights_stop(
    State(ctx): State<Arc<dyn AwsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(target): Query<TargetQ>,
    Path((id, qid)): Path<(Id, String)>,
    Query(rq): Query<logs::RegionQuery>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", None).await?;
    let svc = AwsService::from_ctx(&ctx);
    let a = svc.get_row(&id).await?;
    let svc = svc
        .verified_for(
            &a,
            rq.region.as_deref(),
            target.target_revision.as_deref(),
            &user,
        )
        .await?;
    logs::stop_insights(&svc, &a, &qid, rq.region.as_deref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_name_is_last_segment_and_sanitized() {
        assert_eq!(attachment_name("logs/2024/app.log"), "app.log");
        assert_eq!(attachment_name("weird\"name\n.txt"), "weirdname.txt");
        assert_eq!(attachment_name("dir/"), "dir");
        assert_eq!(attachment_name("\"\""), "download");
    }

    #[test]
    fn s3_content_disposition_encodes_non_ascii_and_preserves_inline() {
        let mac = s3_content_disposition(true, "shots/Screenshot 2026\u{202f}AM.png");
        assert!(mac.starts_with("inline; filename=\""), "{mac}");
        assert!(mac.contains("filename*=UTF-8''"), "{mac}");
        assert!(HeaderValue::from_str(&mac).is_ok(), "{mac}");

        let heb = s3_content_disposition(false, "docs/דוח.pdf");
        assert!(heb.starts_with("attachment; filename=\""), "{heb}");
        assert!(heb.contains("filename*=UTF-8''"), "{heb}");
        assert!(HeaderValue::from_str(&heb).is_ok(), "{heb}");
    }

    #[test]
    fn region_list_is_static_and_plentiful() {
        assert!(REGIONS.len() >= 30);
        assert!(REGIONS.iter().any(|(c, _)| *c == "eu-west-1"));
        // Duplicate codes would confuse a select box.
        let mut codes: Vec<&str> = REGIONS.iter().map(|(c, _)| *c).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), REGIONS.len());
    }
}
