//! Message Brokers REST router. Nested under `/api/v1` by the server, which
//! supplies state via [`BrokersCtx`]. Reads require workspace `Viewer`; cluster
//! management and mutations require `Editor` (global clusters: root only).
//! Read-only blocks mutations outright. Production writes need confirmation.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{Feature, User, WorkspaceRole};
use otto_core::{Error, Id};
use otto_state::BrokerClusterRow;
use serde::Deserialize;

use crate::service::BrokersService;
use crate::types::*;

/// Server-side context required by the Message Brokers routes.
pub trait BrokersCtx: Send + Sync + 'static {
    fn brokers(&self) -> &Arc<BrokersService>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;

    /// SQLite pool used to resolve per-user feature grants for **global**
    /// (workspace-less) clusters. `None` — the default, for check-only test
    /// contexts with no state DB — keeps that branch root-only.
    fn pool(&self) -> Option<otto_state::DbPool> {
        None
    }
}

/// Local problem mapper (orphan rule: can't impl `IntoResponse` for `Error`).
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

pub fn api_router(ctx: Arc<dyn BrokersCtx>) -> Router {
    Router::new()
        .route(
            "/workspaces/{wid}/brokers/clusters",
            get(list_clusters).post(create_cluster),
        )
        .route(
            "/brokers/clusters/{id}",
            get(get_cluster)
                .patch(update_cluster)
                .delete(delete_cluster),
        )
        .route("/brokers/clusters/{id}/test", post(test))
        .route("/brokers/clusters/{id}/overview", get(overview))
        .route("/brokers/clusters/{id}/metrics", get(metrics))
        .route(
            "/brokers/clusters/{id}/topics",
            get(list_topics).post(create_topic),
        )
        .route(
            "/brokers/clusters/{id}/topics/{topic}",
            get(topic_detail).delete(delete_topic),
        )
        .route(
            "/brokers/clusters/{id}/topics/{topic}/stats",
            get(topic_stats),
        )
        .route(
            "/brokers/clusters/{id}/topics/stats",
            post(batch_topic_stats),
        )
        .route(
            "/brokers/clusters/{id}/topics/{topic}/configs",
            get(get_configs).put(put_configs),
        )
        .route(
            "/brokers/clusters/{id}/topics/{topic}/consume",
            post(consume),
        )
        .route(
            "/brokers/clusters/{id}/topics/{topic}/validate",
            post(validate_record),
        )
        .route(
            "/brokers/clusters/{id}/topics/{topic}/produce",
            post(produce),
        )
        .route("/brokers/clusters/{id}/groups", get(list_groups))
        .route("/brokers/clusters/{id}/groups/{group}", get(describe_group))
        .route(
            "/brokers/clusters/{id}/groups/{group}/reset",
            post(reset_group_offsets),
        )
        .route("/brokers/clusters/{id}/replay", post(replay))
        .route(
            "/brokers/clusters/{id}/schema-registry/subjects",
            get(schema_subjects),
        )
        .route(
            "/brokers/clusters/{id}/schema-registry/subjects/{subject}/versions",
            get(schema_subject_versions),
        )
        .route(
            "/brokers/clusters/{id}/schema-registry/subjects/{subject}/versions/{version}",
            get(schema_subject_version_detail),
        )
        .route(
            "/brokers/clusters/{id}/schema-registry/subjects/{subject}/compatibility",
            post(schema_check_compatibility),
        )
        .route(
            "/brokers/clusters/{id}/lag-alerts",
            get(list_lag_alerts).post(create_lag_alert),
        )
        .route(
            "/brokers/clusters/{id}/lag-alerts/{alert_id}",
            axum::routing::delete(delete_lag_alert),
        )
        .with_state(ctx)
}

// ---- authorization helpers ------------------------------------------------

/// Fetch the cluster row and enforce the workspace role; for **global**
/// (workspace-less) clusters the caller's `Database` grant answers instead.
///
/// Same shape as the connections / DB Explorer gates: a row with no workspace
/// has no workspace role to check, and falling back to root-only made every
/// global cluster unusable for every other account. Brokers have no dedicated
/// Feature key — `policy.rs` gates them on `Database` (read=View, mutate=Edit),
/// so that's the axis here too. A context without a pool fails closed.
async fn authorize(
    ctx: &dyn BrokersCtx,
    user: &User,
    id: &Id,
    min: WorkspaceRole,
) -> Result<BrokerClusterRow, Error> {
    let row = ctx.brokers().get_row(id).await?;
    match &row.workspace_id {
        Some(ws) => ctx.roles().check(user, ws, min).await?,
        None => match ctx.pool() {
            Some(pool) => {
                let need = otto_state::capability_for_role(min);
                otto_state::GrantsRepo::new(pool)
                    .check_global(
                        user,
                        Feature::Database,
                        need,
                        &format!(
                            "global broker clusters need the Database '{}' grant",
                            need.as_str()
                        ),
                    )
                    .await?;
            }
            None if user.is_root => {}
            None => {
                return Err(Error::Forbidden(
                    "global broker clusters are managed by root".into(),
                ));
            }
        },
    }
    Ok(row)
}

/// Reject every read-only mutation, including confirmed requests.
/// `confirm` is a flag the client asserts, so an agent session's own
/// credential never gives it (S6-304, the rule the k8s/AWS confirms apply):
/// only a person's request, or a governed tool call a person approved (it
/// replays as that person), gets past a guarded cluster.
fn guard(row: &BrokerClusterRow, confirmed: bool) -> Result<(), Error> {
    if row.read_only {
        return Err(Error::Forbidden(format!(
            "cluster '{}' is read-only. Confirmation cannot enable writes.",
            row.name
        )));
    }
    if row.environment != "prod" {
        return Ok(());
    }
    let why = "production";
    if !confirmed {
        return Err(Error::Forbidden(format!(
            "cluster '{}' is {why}; set confirm=true to proceed",
            row.name
        )));
    }
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(format!(
            "cluster '{}' is {why}; an agent session's credential cannot confirm a change \
             there — a person signed in to Otto must run it",
            row.name
        )));
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
struct ConfirmQuery {
    #[serde(default)]
    confirm: bool,
}

#[derive(Debug, Default, Deserialize)]
struct ResetQuery {
    /// Set to true to preview what the reset would do without committing.
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Default, Deserialize)]
struct BatchStatsQuery {
    /// When true, fetch only `cleanup.policy` (no watermark sweep).
    #[serde(default)]
    policies_only: bool,
}

#[derive(Debug, Default, Deserialize)]
struct ListGroupsQuery {
    /// Return incremental lag deltas landed after `since` using the cached catalog.
    since: Option<u64>,
    /// Expected catalog generation when polling deltas.
    generation: Option<u64>,
    /// Set `view=catalog` to return `{ generation, seq, lag_pending, groups }`.
    view: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SchemaSubjectsQuery {
    offset: Option<usize>,
    limit: Option<usize>,
    q: Option<String>,
    #[serde(default)]
    summary: bool,
}

// ---- cluster CRUD ---------------------------------------------------------

async fn list_clusters(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Viewer)
        .await?;
    let clusters = ctx.brokers().list_clusters(&wid).await?;
    Ok(Json(clusters).into_response())
}

async fn create_cluster(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<Id>,
    Json(req): Json<UpsertClusterReq>,
) -> ApiResult<Response> {
    ctx.roles()
        .check(&user, &wid, WorkspaceRole::Editor)
        .await?;
    // Broker clusters are a global infrastructure library (like DB connections):
    // created workspace-independent so they appear in every workspace. The path
    // workspace is used only to authorize the caller.
    let cluster = ctx
        .brokers()
        .create_cluster(None, user.id.clone(), req)
        .await?;
    Ok((StatusCode::CREATED, Json(cluster)).into_response())
}

async fn get_cluster(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().get_cluster(&id).await?).into_response())
}

async fn update_cluster(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpsertClusterReq>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    refuse_agent_unguard(&row, &req)?;
    Ok(Json(ctx.brokers().update_cluster(&id, req).await?).into_response())
}

/// Read-only and Production are what [`guard`] holds an agent to, so an agent
/// session's own credential may not loosen them (turn Read-only off, move the
/// cluster out of Production); a person changes them in Message Brokers.
/// Tightening removes no guard and stays open. Absent fields keep the stored
/// value, so they are no change.
fn refuse_agent_unguard(row: &BrokerClusterRow, req: &UpsertClusterReq) -> Result<(), Error> {
    let unlocks = row.read_only && req.read_only == Some(false);
    let leaves_prod = row.environment == "prod"
        && req
            .environment
            .is_some_and(|e| e != otto_core::domain::Environment::Prod);
    if (unlocks || leaves_prod) && otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(format!(
            "an agent session's credential cannot turn off Read-only or move cluster '{}' out \
             of Production — a person must change it in Message Brokers",
            row.name
        )));
    }
    Ok(())
}

/// An agent credential cannot delete a guarded (`read_only` or `prod`) broker
/// cluster — mirrors [`refuse_agent_unguard`].
fn refuse_agent_delete_guarded(row: &BrokerClusterRow) -> Result<(), Error> {
    if (row.read_only || row.environment == "prod") && otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(format!(
            "an agent session's credential cannot delete guarded cluster '{}' (Read-only or \
             Production) — a person must delete it in Message Brokers",
            row.name
        )));
    }
    Ok(())
}

async fn delete_cluster(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    refuse_agent_delete_guarded(&row)?;
    ctx.brokers().delete_cluster(&id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn test(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    Ok(Json(ctx.brokers().test(&id).await?).into_response())
}

// ---- cluster reads --------------------------------------------------------

async fn overview(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().overview(&id).await?).into_response())
}

async fn metrics(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().metrics(&id).await?).into_response())
}

// ---- topics ---------------------------------------------------------------

async fn list_topics(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().list_topics(&id).await?).into_response())
}

async fn create_topic(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CreateTopicReq>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    guard(&row, req.confirm)?;
    let topic = ctx.brokers().create_topic(&id, &req).await?;
    Ok((StatusCode::CREATED, Json(topic)).into_response())
}

async fn topic_detail(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().topic_detail(&id, &topic).await?).into_response())
}

async fn topic_stats(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().topic_stats(&id, &topic).await?).into_response())
}

/// Batch-load message counts for multiple topics in one call. The UI uses this
/// instead of N×1 `/topics/{name}/stats` calls to reduce round-trips.
async fn batch_topic_stats(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<BatchStatsQuery>,
    Json(req): Json<BatchStatsReq>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    if req.names.len() > 500 {
        return Err(Error::Invalid("batch stats: at most 500 names per call".into()).into());
    }
    if q.policies_only {
        Ok(Json(ctx.brokers().batch_topic_policies(&id, req.names).await?).into_response())
    } else {
        Ok(Json(ctx.brokers().batch_topic_stats(&id, req.names).await?).into_response())
    }
}

async fn delete_topic(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
    Query(q): Query<ConfirmQuery>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    guard(&row, q.confirm)?;
    ctx.brokers().delete_topic(&id, &topic).await?;
    ctx.brokers()
        .audit_write(
            &id,
            &user.id,
            "delete_topic",
            serde_json::json!({ "topic": topic }),
        )
        .await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct ConfigQuery {
    defaults_for: Option<i32>,
}

async fn get_configs(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
    Query(options): Query<ConfigQuery>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    if let Some(broker) = options.defaults_for {
        return Ok(Json(ctx.brokers().topic_defaults(&id, &topic, broker).await?).into_response());
    }
    Ok(Json(ctx.brokers().topic_configs(&id, &topic).await?).into_response())
}

async fn put_configs(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
    Json(req): Json<AlterConfigsReq>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    guard(&row, req.confirm)?;
    let configs = ctx
        .brokers()
        .alter_configs(&id, &topic, &req.configs)
        .await?;
    ctx.brokers()
        .audit_write(
            &id,
            &user.id,
            "alter_configs",
            serde_json::json!({ "topic": topic, "count": req.configs.len() }),
        )
        .await;
    Ok(Json(configs).into_response())
}

async fn consume(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
    Json(body): Json<ConsumeHttpReq>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(
        ctx.brokers()
            .consume_with(&id, &topic, &body.req, &body.opts)
            .await?,
    )
    .into_response())
}

async fn validate_record(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
    Json(req): Json<ProduceReq>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    Ok(Json(ctx.brokers().validate_record(&id, &topic, &req).await?).into_response())
}

async fn produce(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, topic)): Path<(Id, String)>,
    Json(req): Json<ProduceReq>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    guard(&row, req.confirm)?;
    let resp = ctx.brokers().produce(&id, &topic, &req).await?;
    ctx.brokers()
        .audit_write(
            &id,
            &user.id,
            "produce",
            serde_json::json!({ "topic": topic }),
        )
        .await;
    Ok(Json(resp).into_response())
}

// ---- consumer groups + schema registry ------------------------------------

async fn list_groups(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ListGroupsQuery>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    if let Some(since) = q.since {
        return Ok(
            Json(ctx.brokers().list_groups_deltas(&id, q.generation, since)?).into_response(),
        );
    }
    if q.view.as_deref() == Some("catalog") {
        return Ok(Json(ctx.brokers().list_groups_catalog(&id).await?).into_response());
    }
    Ok(Json(ctx.brokers().list_groups(&id).await?).into_response())
}

async fn describe_group(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, group)): Path<(Id, String)>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().describe_group(&id, &group).await?).into_response())
}

async fn reset_group_offsets(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, group)): Path<(Id, String)>,
    Query(q): Query<ResetQuery>,
    Json(req): Json<GroupResetReq>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;

    if q.dry_run {
        // Dry-run: compute target offsets and lag delta without committing.
        // Guard is still checked (the operator should know they're touching a
        // guarded cluster), but a `confirm=false` is accepted because nothing
        // is written.
        let preview = ctx.brokers().dry_run_reset(&id, &group, &req).await?;
        return Ok(Json(preview).into_response());
    }

    guard(&row, req.confirm)?;
    // The service audits every committed attempt (success or failure) and
    // refuses (409) a group that still has live members.
    let detail = ctx
        .brokers()
        .reset_group_offsets(&id, &group, &req, &user.id)
        .await?;
    Ok(Json(detail).into_response())
}

async fn schema_subjects(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SchemaSubjectsQuery>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    if q.offset.is_some() || q.limit.is_some() || q.q.is_some() || q.summary {
        let page = ctx
            .brokers()
            .schema_subjects_page(
                &id,
                q.offset.unwrap_or(0),
                q.limit.unwrap_or(50),
                q.q.as_deref(),
                q.summary,
            )
            .await?;
        return Ok(Json(page).into_response());
    }
    Ok(Json(ctx.brokers().schema_subjects(&id).await?).into_response())
}

// ---- schema version history + compat -------------------------------------

async fn schema_subject_versions(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, subject)): Path<(Id, String)>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(ctx.brokers().schema_subject_versions(&id, &subject).await?).into_response())
}

async fn schema_subject_version_detail(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, subject, version)): Path<(Id, String, String)>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(
        ctx.brokers()
            .schema_subject_version_detail(&id, &subject, &version)
            .await?,
    )
    .into_response())
}

async fn schema_check_compatibility(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, subject)): Path<(Id, String)>,
    Json(req): Json<CompatCheckReq>,
) -> ApiResult<Response> {
    // Compatibility check is a read (calls the registry read endpoint); Viewer is enough.
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(
        ctx.brokers()
            .schema_check_compatibility(&id, &subject, &req)
            .await?,
    )
    .into_response())
}

// ---- DLQ / replay --------------------------------------------------------

async fn replay(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ReplayReq>,
) -> ApiResult<Response> {
    let row = authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    guard(&row, req.confirm)?;
    // Own the publication even if the client disconnects (concurrency-async-5-01,
    // the `state_archive` convention): hyper drops this handler's future on
    // client EOF, which used to stop the produce loop mid-way, leave the row
    // `running` and skip the closing audit entry. The task finishes the loop,
    // records the final status and writes the audit entry either way.
    let svc = Arc::clone(ctx.brokers());
    let user_id = user.id.clone();
    let task = tokio::spawn(async move {
        let resp = svc.replay(&id, &req, &user_id).await?;
        svc.audit_write(
            &id,
            &user_id,
            "replay",
            serde_json::json!({
                "source_topic": req.source_topic,
                "target_topic": req.target_topic,
                "count": resp.count,
                "replay_id": resp.replay_id,
                "error": resp.error,
                "evidence_saved": resp.evidence_saved,
            }),
        )
        .await;
        Ok::<_, Error>(resp)
    });
    let resp = task
        .await
        .map_err(|e| Error::Internal(format!("replay task failed: {e}")))??;
    Ok((StatusCode::CREATED, Json(resp)).into_response())
}

// ---- lag alerts ----------------------------------------------------------

async fn list_lag_alerts(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Viewer).await?;
    // Evaluated on read (bounded): no background evaluator exists yet.
    Ok(Json(ctx.brokers().evaluate_lag_alerts(&id).await?).into_response())
}

async fn create_lag_alert(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<NewLagAlertReq>,
) -> ApiResult<Response> {
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    let alert = ctx.brokers().create_lag_alert(&id, &req).await?;
    Ok((StatusCode::CREATED, Json(alert)).into_response())
}

async fn delete_lag_alert(
    State(ctx): State<Arc<dyn BrokersCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, alert_id)): Path<(Id, Id)>,
) -> ApiResult<Response> {
    // Verify the cluster is accessible (authorization) but the alert delete is
    // just a record removal — Editor required to modify cluster operations.
    authorize(ctx.as_ref(), &user, &id, WorkspaceRole::Editor).await?;
    ctx.brokers().delete_lag_alert(&alert_id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod lag_alert_route_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use futures_util::future::BoxFuture;
    use otto_state::{BrokerClustersRepo, BrokerOpsRepo};
    use tower::ServiceExt;

    struct NoSecrets;
    impl otto_core::secrets::SecretStore for NoSecrets {
        fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
            Ok(None)
        }
        fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
            Ok(())
        }
        fn delete(&self, _: &str) -> otto_core::Result<()> {
            Ok(())
        }
    }
    struct AllowAll;
    impl RoleChecker for AllowAll {
        fn check<'a>(
            &'a self,
            _u: &'a User,
            _ws: &'a Id,
            _m: WorkspaceRole,
        ) -> BoxFuture<'a, otto_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }
    #[derive(Clone)]
    struct Ctx {
        brokers: Arc<BrokersService>,
        roles: Arc<dyn RoleChecker>,
        pool: Option<otto_state::DbPool>,
    }
    impl BrokersCtx for Ctx {
        fn brokers(&self) -> &Arc<BrokersService> {
            &self.brokers
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn pool(&self) -> Option<otto_state::DbPool> {
            self.pool.clone()
        }
    }

    /// The wiring the daemon uses (`new(..).with_ops(..)`) serves the lag
    /// alerts list: 200 with an empty list, not the "ops repo not
    /// initialised" 500 the unwired service returned.
    #[tokio::test]
    async fn lag_alerts_list_is_200_when_wired_like_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("b.db")).await.unwrap();
        let user = otto_core::new_id();
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Fixture',1,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
            .bind(&user).bind(&user).execute(&pool).await.unwrap();
        let svc = BrokersService::new(
            BrokerClustersRepo::new(pool.clone()),
            Arc::new(NoSecrets),
            None,
        )
        .with_ops(BrokerOpsRepo::new(pool.clone()));
        let req: UpsertClusterReq = serde_json::from_value(serde_json::json!({
            "name":"c", "bootstrap_servers":"127.0.0.1:1", "security_protocol":"plaintext"
        }))
        .unwrap();
        let cluster = svc.create_cluster(None, user.clone(), req).await.unwrap();
        let ctx = Ctx {
            brokers: Arc::new(svc),
            roles: Arc::new(AllowAll),
            pool: None,
        };
        let root = User {
            id: user,
            username: "root".into(),
            display_name: "Root".into(),
            is_root: true,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        let app = api_router(Arc::new(ctx)).layer(Extension(AuthUser(root)));
        let res = app
            .oneshot(
                Request::get(format!("/brokers/clusters/{}/lag-alerts", cluster.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    // ---- test-quality-3-03: the prod / read-only guard and the global grant ----

    /// A state DB with one user; `is_root` picks the account kind.
    async fn fixture(is_root: bool) -> (tempfile::TempDir, otto_state::DbPool, User) {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("b.db")).await.unwrap();
        let id = otto_core::new_id();
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Fixture',?,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
            .bind(&id).bind(&id).bind(is_root).execute(&pool).await.unwrap();
        let user = User {
            id,
            username: "u".into(),
            display_name: "U".into(),
            is_root,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        (dir, pool, user)
    }

    /// A global cluster at an unreachable broker: the guard runs before any
    /// broker call, so no Kafka is needed to see it refuse.
    async fn cluster(svc: &BrokersService, owner: &User, extra: serde_json::Value) -> Id {
        let mut body = serde_json::json!({
            "name": "c", "bootstrap_servers": "127.0.0.1:1", "security_protocol": "plaintext"
        });
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let req: UpsertClusterReq = serde_json::from_value(body).unwrap();
        svc.create_cluster(None, owner.id.clone(), req)
            .await
            .unwrap()
            .id
    }

    fn app_for(svc: BrokersService, user: User, pool: Option<otto_state::DbPool>) -> Router {
        let ctx = Ctx {
            brokers: Arc::new(svc),
            roles: Arc::new(AllowAll),
            pool,
        };
        api_router(Arc::new(ctx)).layer(Extension(AuthUser(user)))
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, String) {
        let mut req = Request::builder().method(method).uri(uri);
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = http_body_util::BodyExt::collect(res.into_body())
            .await
            .unwrap()
            .to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn headers_only_route_omits_bodies_and_rejects_payload_options() {
        let mock = rdkafka::mocking::MockCluster::new(1).unwrap();
        mock.create_topic("orders", 1, 1).unwrap();
        let (_dir, pool, root) = fixture(true).await;
        let svc = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        let id = cluster(
            &svc,
            &root,
            serde_json::json!({"bootstrap_servers":mock.bootstrap_servers()}),
        )
        .await;
        let req: ProduceReq = serde_json::from_value(serde_json::json!({
            "partition":0,"key":"private-key","value":"private-value",
            "headers":[{"key":"trace","value":"xyz"}]
        }))
        .unwrap();
        svc.produce(&id, "orders", &req).await.unwrap();
        let app = app_for(svc, root, None);
        let url = format!("/brokers/clusters/{id}/topics/orders/consume");
        let query = serde_json::json!({
            "partition":0, "start":{"type":"beginning"}, "limit":1, "max_wait_ms":5000,
            "headers_only":true, "preview":true
        });
        let (status, text) = call(&app, "POST", &url, Some(query.clone())).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let result: serde_json::Value = serde_json::from_str(&text).unwrap();
        let row = &result["messages"][0];
        assert_eq!(row["headers"][0]["value"], "xyz");
        assert_eq!(row.get("key"), Some(&serde_json::Value::Null));
        assert_eq!(row.get("value"), Some(&serde_json::Value::Null));
        assert!(!text.contains("private-"));
        for (key, value) in [
            ("value_filter", serde_json::json!("needle")),
            (
                "exact_offsets",
                serde_json::json!([{"partition":0,"offset":0}]),
            ),
        ] {
            let mut invalid = query.clone();
            invalid[key] = value;
            let (status, reason) = call(&app, "POST", &url, Some(invalid)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(reason.contains("Header reads"), "{reason}");
        }
    }

    #[tokio::test]
    async fn read_only_cluster_allows_consume_but_refuses_confirmed_writes_for_people_and_agents() {
        let mock = rdkafka::mocking::MockCluster::new(1).unwrap();
        mock.create_topic("orders", 1, 1).unwrap();
        let (_dir, pool, root) = fixture(true).await;
        let svc = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        let seed = cluster(
            &svc,
            &root,
            serde_json::json!({"bootstrap_servers":mock.bootstrap_servers()}),
        )
        .await;
        let req: ProduceReq = serde_json::from_value(serde_json::json!({
            "partition":0,"value":"visible","headers":[{"key":"trace","value":"xyz"}]
        }))
        .unwrap();
        svc.produce(&seed, "orders", &req).await.unwrap();
        let id = cluster(
            &svc,
            &root,
            serde_json::json!({"name":"viewer","bootstrap_servers":mock.bootstrap_servers(),"read_only":true}),
        ).await;
        let app = app_for(svc, root, None);
        let uri = format!("/brokers/clusters/{id}/topics/orders/consume");
        for agent in [false, true] {
            let read = call(
                &app,
                "POST",
                &uri,
                Some(serde_json::json!({
                    "partition":0, "start":{"type":"beginning"}, "limit":1,
                    "max_wait_ms":5000, "headers_only":true, "preview":true
                })),
            );
            let (status, text) = if agent {
                as_agent(read).await
            } else {
                as_person(read).await
            };
            assert_eq!(status, StatusCode::OK, "{text}");
            let result: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(result["messages"][0]["headers"][0]["value"], "xyz");
            for (method, uri, body) in mutations(&id, true) {
                let write = call(&app, method, &uri, body);
                let (status, text) = if agent {
                    as_agent(write).await
                } else {
                    as_person(write).await
                };
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
                assert!(text.contains("Confirmation cannot enable writes"), "{text}");
            }
        }
    }

    #[tokio::test]
    async fn defaults_for_route_rejects_a_broker_outside_topic_replicas() {
        let mock = rdkafka::mocking::MockCluster::new(1).unwrap();
        mock.create_topic("orders", 1, 1).unwrap();
        let (_dir, pool, root) = fixture(true).await;
        let svc = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        let id = cluster(
            &svc,
            &root,
            serde_json::json!({"bootstrap_servers":mock.bootstrap_servers()}),
        )
        .await;
        let app = app_for(svc, root, None);
        let url = format!("/brokers/clusters/{id}/topics/orders/configs?defaults_for=999");
        let (status, reason) = call(&app, "GET", &url, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reason}");
        assert!(reason.contains("Choose a replica"), "{reason}");
    }

    /// The six mutating routes, each with a body that deserializes. The replay
    /// selector is out of range, so once past the guard it fails validation
    /// (400) before any broker connection.
    fn mutations(
        id: &str,
        confirm: bool,
    ) -> Vec<(&'static str, String, Option<serde_json::Value>)> {
        let q = if confirm { "?confirm=true" } else { "" };
        vec![
            (
                "POST",
                format!("/brokers/clusters/{id}/topics"),
                Some(serde_json::json!({"name": "t", "confirm": confirm})),
            ),
            (
                "DELETE",
                format!("/brokers/clusters/{id}/topics/t{q}"),
                None,
            ),
            (
                "PUT",
                format!("/brokers/clusters/{id}/topics/t/configs"),
                Some(serde_json::json!({"configs": [], "confirm": confirm})),
            ),
            (
                "POST",
                format!("/brokers/clusters/{id}/topics/t/produce"),
                Some(serde_json::json!({"value": "v", "confirm": confirm})),
            ),
            (
                "POST",
                format!("/brokers/clusters/{id}/groups/g/reset"),
                Some(serde_json::json!({"mode": "earliest", "confirm": confirm})),
            ),
            (
                "POST",
                format!("/brokers/clusters/{id}/replay"),
                Some(serde_json::json!({
                    "source_topic": "a", "target_topic": "b",
                    "selector": {"type": "latest", "count": 0}, "confirm": confirm
                })),
            ),
        ]
    }

    #[tokio::test]
    async fn guarded_clusters_refuse_every_mutation_without_confirm() {
        for (extra, why) in [
            (serde_json::json!({"environment": "prod"}), "production"),
            (serde_json::json!({"read_only": true}), "read-only"),
        ] {
            let (_dir, pool, root) = fixture(true).await;
            let svc = BrokersService::new(
                BrokerClustersRepo::new(pool.clone()),
                Arc::new(NoSecrets),
                None,
            );
            let id = cluster(&svc, &root, extra).await;
            let app = app_for(svc, root, None);
            for (method, uri, body) in mutations(&id, false) {
                let (status, text) = call(&app, method, &uri, body).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
                assert!(text.contains(why), "{method} {uri} names the guard: {text}");
            }
            if why == "read-only" {
                for (method, uri, body) in mutations(&id, true) {
                    let (status, text) = as_person(call(&app, method, &uri, body)).await;
                    assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
                    assert!(text.contains("read-only"));
                    assert!(!text.contains("confirm=true"));
                }
                continue;
            }
            // A confirmed production replay reaches selector validation.
            let (method, uri, body) = mutations(&id, true).pop().unwrap();
            let (status, text) = as_person(call(&app, method, &uri, body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "confirmed replay: {text}");
        }
    }

    fn as_person<F: std::future::Future>(fut: F) -> impl std::future::Future<Output = F::Output> {
        otto_core::auth::with_request_credential(otto_core::auth::RequestCredential::default(), fut)
    }

    fn as_agent<F: std::future::Future>(fut: F) -> impl std::future::Future<Output = F::Output> {
        let agent = otto_core::auth::RequestCredential {
            agent: true,
            root_withheld: true,
        };
        otto_core::auth::with_request_credential(agent, fut)
    }

    /// F9: `confirm` is a flag the client asserts, so an agent session's own
    /// `confirm=true` is no confirmation on a guarded cluster — every one of
    /// the six mutations needs a person (or a governed call a person approved).
    #[tokio::test]
    async fn an_agents_own_confirm_does_not_pass_a_guarded_cluster() {
        for (extra, why) in [
            (serde_json::json!({"environment": "prod"}), "production"),
            (serde_json::json!({"read_only": true}), "read-only"),
        ] {
            let (_dir, pool, root) = fixture(true).await;
            let svc = BrokersService::new(
                BrokerClustersRepo::new(pool.clone()),
                Arc::new(NoSecrets),
                None,
            );
            let id = cluster(&svc, &root, extra).await;
            let app = app_for(svc, root, None);
            for (method, uri, body) in mutations(&id, true) {
                let (status, text) = as_agent(call(&app, method, &uri, body)).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
                assert!(text.contains(why), "{method} {uri} names the guard: {text}");
                assert!(
                    text.contains(if why == "read-only" {
                        "Confirmation cannot enable writes"
                    } else {
                        "a person signed in to Otto must run it"
                    }),
                    "{method} {uri} says who may: {text}"
                );
            }
        }
        // A dev cluster has no guard, so an agent's work there is unchanged.
        let (_dir, pool, root) = fixture(true).await;
        let svc = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        let dev = cluster(&svc, &root, serde_json::json!({"environment": "dev"})).await;
        let app = app_for(svc, root, None);
        let (method, uri, body) = mutations(&dev, false).pop().unwrap();
        let (status, text) = as_agent(call(&app, method, &uri, body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "dev replay: {text}");
    }

    /// F9: an agent may not clear Read-only or move a cluster out of
    /// Production (then produce unconfirmed); a rename, or tightening, is open.
    #[tokio::test]
    async fn an_agent_cannot_loosen_a_clusters_guard_but_a_person_can() {
        let (_dir, pool, root) = fixture(true).await;
        let svc = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        let id = cluster(
            &svc,
            &root,
            serde_json::json!({"environment": "prod", "read_only": true}),
        )
        .await;
        let app = app_for(svc, root, None);
        let uri = format!("/brokers/clusters/{id}");
        let patch = |extra: serde_json::Value| {
            let mut body = serde_json::json!({
                "name": "c", "bootstrap_servers": "127.0.0.1:1", "security_protocol": "plaintext"
            });
            for (k, v) in extra.as_object().unwrap() {
                body[k] = v.clone();
            }
            Some(body)
        };
        for extra in [
            serde_json::json!({"read_only": false}),
            serde_json::json!({"environment": "dev"}),
        ] {
            let (status, text) = as_agent(call(&app, "PATCH", &uri, patch(extra.clone()))).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{extra}: {text}");
            assert!(
                text.contains("a person must change it in Message Brokers"),
                "{extra}: {text}"
            );
        }
        let (status, text) = as_agent(call(
            &app,
            "PATCH",
            &uri,
            patch(serde_json::json!({"name": "renamed", "environment": "prod", "read_only": true})),
        ))
        .await;
        assert_eq!(status, StatusCode::OK, "a rename is open: {text}");
        let (status, text) = as_person(call(
            &app,
            "PATCH",
            &uri,
            patch(serde_json::json!({"environment": "dev", "read_only": false})),
        ))
        .await;
        assert_eq!(status, StatusCode::OK, "a person loosens it: {text}");
        assert!(text.contains(r#""read_only":false"#), "{text}");
    }

    #[tokio::test]
    async fn a_dev_cluster_and_a_guarded_dry_run_pass_the_guard() {
        let (_dir, pool, root) = fixture(true).await;
        let svc = BrokersService::new(
            BrokerClustersRepo::new(pool.clone()),
            Arc::new(NoSecrets),
            None,
        );
        let dev = cluster(&svc, &root, serde_json::json!({"environment": "dev"})).await;
        let prod = cluster(&svc, &root, serde_json::json!({"environment": "prod"})).await;
        let app = app_for(svc, root, None);
        // Dev: no confirm needed — replay reaches its selector validation.
        let (method, uri, body) = mutations(&dev, false).pop().unwrap();
        let (status, text) = call(&app, method, &uri, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "dev replay: {text}");
        // A dry-run reset on prod writes nothing, so the guard lets it through
        // without confirm. It then talks to the unreachable broker: any
        // non-403 answer, or still waiting on the broker, is past the guard.
        let dry_run = format!("/brokers/clusters/{prod}/groups/g/reset?dry_run=true");
        let fut = call(
            &app,
            "POST",
            &dry_run,
            Some(serde_json::json!({"mode": "earliest"})),
        );
        if let Ok((status, text)) =
            tokio::time::timeout(std::time::Duration::from_secs(3), fut).await
        {
            assert_ne!(status, StatusCode::FORBIDDEN, "dry run refused: {text}");
        }
    }

    /// A global (workspace-less) cluster answers to the caller's Database
    /// grant: View can't delete it, Edit can.
    #[tokio::test]
    async fn global_cluster_mutations_need_the_database_edit_grant() {
        let (_dir, pool, user) = fixture(false).await;
        let svc = BrokersService::new(
            BrokerClustersRepo::new(pool.clone()),
            Arc::new(NoSecrets),
            None,
        );
        let id = cluster(&svc, &user, serde_json::json!({})).await;
        let grants = otto_state::GrantsRepo::new(pool.clone());
        grants
            .set_grants(
                &user.id,
                &[(Feature::Database, otto_core::domain::Capability::View)],
            )
            .await
            .unwrap();
        let app = app_for(svc, user.clone(), Some(pool.clone()));
        let uri = format!("/brokers/clusters/{id}");
        let (status, text) = call(&app, "DELETE", &uri, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
        assert!(text.contains("Database"), "{text}");
        grants
            .set_grants(
                &user.id,
                &[(Feature::Database, otto_core::domain::Capability::Edit)],
            )
            .await
            .unwrap();
        let (status, text) = call(&app, "DELETE", &uri, None).await;
        assert_ne!(status, StatusCode::FORBIDDEN, "{text}");
        assert!(status.is_success(), "{status}: {text}");
    }

    #[tokio::test]
    async fn agent_cannot_delete_guarded_broker_cluster() {
        let (_dir, pool, user) = fixture(true).await;
        let svc = BrokersService::new(
            BrokerClustersRepo::new(pool.clone()),
            Arc::new(NoSecrets),
            None,
        );
        let prod_id = cluster(&svc, &user, serde_json::json!({"environment": "prod"})).await;
        let ro_id = cluster(&svc, &user, serde_json::json!({"read_only": true})).await;
        let dev_id = cluster(&svc, &user, serde_json::json!({})).await;
        let app = app_for(svc, user, Some(pool));
        let agent = otto_core::auth::RequestCredential {
            agent: true,
            root_withheld: false,
        };
        for guarded in [&prod_id, &ro_id] {
            let uri = format!("/brokers/clusters/{guarded}");
            let (status, text) =
                otto_core::auth::with_request_credential(agent, call(&app, "DELETE", &uri, None))
                    .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
        }
        let dev_uri = format!("/brokers/clusters/{dev_id}");
        let (status, text) =
            otto_core::auth::with_request_credential(agent, call(&app, "DELETE", &dev_uri, None))
                .await;
        assert!(status.is_success(), "{status}: {text}");
    }
}
