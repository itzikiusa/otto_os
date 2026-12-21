//! Per-check PR CI status (git batch WP4) — routes are merged into `crate::http::router`.
//!
//! The PR header already shows the aggregate (`CiStatus`); the merge modal
//! needs the rows behind it, so this endpoint returns both from one round trip.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::Id;
use serde::Serialize;

use crate::http::{provider_ctx, repo_ctx, ApiResult, GitCtx};
use crate::providers::PrCheck;

/// Response of `GET /repos/{id}/prs/{number}/checks`.
#[derive(Debug, Serialize)]
pub struct PrChecksResp {
    /// Aggregate state/counts — the same value `PrDetail` carries.
    pub ci: crate::types::CiStatus,
    /// One row per check-run / job / commit status (empty when there is no CI).
    pub checks: Vec<PrCheck>,
    /// Live PR head SHA that BOTH `ci` and `checks` were queried against (OT-14.18).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// Live PR base branch SHA on the forge, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    /// Verified commit SHA CI actually tested (raw PR head or synthetic merge commit, OT-14.19).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tested_sha: Option<String>,
    /// Forge ref CI executed on (e.g. `refs/pull/{n}/merge` vs `refs/pull/{n}/head`, OT-14.19).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_ref: Option<String>,
    /// Live synthetic merge commit SHA reported by the forge, when available (OT-14.19).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit_sha: Option<String>,
    /// Re-evaluated forge merge requirements bound to the same head (OT-14.18).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merge_checks: Vec<otto_core::api::MergeCheck>,
}

/// Routes owned by this module.
pub fn router() -> Router<Arc<dyn GitCtx>> {
    Router::new().route("/repos/{id}/prs/{number}/checks", get(pr_checks))
}

async fn pr_checks(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
) -> ApiResult<Json<PrChecksResp>> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    let snap = provider.pr_checks_snapshot(&remote, number).await?;
    Ok(Json(PrChecksResp {
        ci: snap.ci,
        checks: snap.checks,
        head_sha: snap.head_sha,
        base_sha: snap.base_sha,
        tested_sha: snap.tested_sha,
        ci_ref: snap.ci_ref,
        merge_commit_sha: snap.merge_commit_sha,
        merge_checks: snap.merge_checks,
    }))
}
