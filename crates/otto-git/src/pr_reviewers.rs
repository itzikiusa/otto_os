//! Reviewers on an existing PR — routes merged into `crate::http::router`.
//!
//! `PUT /repos/{id}/prs/{number}/reviewers` `{add, remove}` requests and
//! un-requests reviewers by name (GitHub login; Bitbucket nickname, display
//! name or uuid; GitLab username, or a current reviewer's name). Outward:
//! the forge notifies the people added, so the UI confirms who first.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::put;
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::Deserialize;

use crate::http::{provider_ctx, repo_ctx, ApiResult, GitCtx};

/// At most this many names per call — a reviewer edit, not a bulk import.
const MAX_NAMES: usize = 30;

/// Body of `PUT …/prs/{number}/reviewers`.
#[derive(Debug, Default, Deserialize)]
pub struct EditPrReviewersReq {
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
    /// Optional reviewed head SHA pin (OT-14.09): when set, the server checks
    /// the live PR head before updating reviewers and refuses drift with 409.
    #[serde(default)]
    pub expected_head_sha: Option<String>,
}

/// Routes owned by this module.
pub fn router() -> Router<Arc<dyn GitCtx>> {
    Router::new().route("/repos/{id}/prs/{number}/reviewers", put(edit))
}

/// Trimmed, de-duplicated (case-insensitively) names; 400 for an empty
/// edit, a name on both sides, or more than [`MAX_NAMES`].
pub(crate) fn normalize(req: EditPrReviewersReq) -> Result<(Vec<String>, Vec<String>), Error> {
    let clean = |names: Vec<String>| {
        let mut out: Vec<String> = Vec::with_capacity(names.len());
        let mut seen: std::collections::HashSet<String> =
            std::collections::HashSet::with_capacity(names.len());
        for n in names {
            let trimmed = n.trim().trim_start_matches('@');
            if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
                out.push(trimmed.to_string());
            }
        }
        out
    };
    let (add, remove) = (clean(req.add), clean(req.remove));
    if add.is_empty() && remove.is_empty() {
        return Err(Error::Invalid(
            "name at least one reviewer to add or remove".into(),
        ));
    }
    if add.len() + remove.len() > MAX_NAMES {
        return Err(Error::Invalid(format!(
            "at most {MAX_NAMES} reviewers per change"
        )));
    }
    if let Some(both) = add
        .iter()
        .find(|a| remove.iter().any(|r| r.eq_ignore_ascii_case(a)))
    {
        return Err(Error::Invalid(format!("{both} is both added and removed")));
    }
    Ok((add, remove))
}

async fn edit(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Json(req): Json<EditPrReviewersReq>,
) -> ApiResult<StatusCode> {
    let expected_head = req
        .expected_head_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let (add, remove) = normalize(req)?;
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider
        .set_reviewers_pinned(&remote, number, &add, &remove, expected_head.as_deref())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(add: &[&str], remove: &[&str]) -> EditPrReviewersReq {
        EditPrReviewersReq {
            add: add.iter().map(|s| s.to_string()).collect(),
            remove: remove.iter().map(|s| s.to_string()).collect(),
            expected_head_sha: None,
        }
    }

    #[test]
    fn names_are_trimmed_and_deduplicated() {
        let (add, remove) = normalize(req(&[" ann ", "@Ann", "bob"], &["carl"])).unwrap();
        assert_eq!(add, vec!["ann".to_string(), "bob".to_string()]);
        assert_eq!(remove, vec!["carl".to_string()]);
    }

    #[test]
    fn empty_conflicting_or_oversized_edits_are_400() {
        assert!(matches!(
            normalize(req(&[" "], &[])),
            Err(Error::Invalid(_))
        ));
        let both = normalize(req(&["ann"], &["ANN"])).expect_err("on both sides");
        assert!(
            both.to_string().contains("both added and removed"),
            "{both}"
        );
        let many: Vec<String> = (0..31).map(|i| format!("u{i}")).collect();
        let too_many = EditPrReviewersReq {
            add: many,
            remove: Vec::new(),
            expected_head_sha: None,
        };
        assert!(matches!(normalize(too_many), Err(Error::Invalid(_))));
    }
}
