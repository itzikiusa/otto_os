//! Persist only a local receipt for an explicitly keyed Jira request. A lost
//! response must not turn a second click into a second issue.
use super::{
    load_authorized_account, ApiResult, AuthUser, CreateIssueResp, Error, Extension, Id,
    IssueAccount, IssueProviderKind, IssuesCtx, IssuesRepo, Json, Path, Query, State, Tracker,
};
use otto_state::issues::follow_up::{Receipt, Scope};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{future::Future, sync::Arc};

#[derive(Deserialize)]
pub(super) struct Options {
    pub(super) follow_up_id: Option<String>,
    pub(super) retry_attempt_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recovery {
    follow_up_id: String,
    attempt_id: String,
    key: String,
}

pub(super) fn scope<'a>(
    account: &'a IssueAccount,
    user: &'a AuthUser,
    id: &'a str,
) -> otto_core::Result<Scope<'a>> {
    if account.provider != IssueProviderKind::Jira {
        return Err(Error::Invalid("Follow-up receipts require Jira.".into()));
    }
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid("Invalid follow-up ID.".into()));
    }
    Ok(Scope {
        account: &account.id,
        base_url: account.base_url.trim_end_matches('/'),
        user: &user.0.id,
        follow_up_id: id,
    })
}

fn linked(scope: &Scope<'_>, key: String) -> CreateIssueResp {
    CreateIssueResp {
        url: format!("{}/browse/{key}", scope.base_url),
        key,
        verification: None,
    }
}

pub(super) async fn read(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(account_id): Path<Id>,
    Query(options): Query<Options>,
) -> ApiResult<Json<Value>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    let scope = scope(
        &account,
        &user,
        options.follow_up_id.as_deref().unwrap_or_default(),
    )?;
    Ok(Json(match s.issues().read_follow_up(&scope).await? {
        Receipt::Clear => json!({"status":"clear"}),
        Receipt::Pending {
            project_key,
            attempt_id,
            can_retry,
        } => json!({
            "status":"pending", "project_key":project_key, "attempt_id":attempt_id, "can_retry":can_retry
        }),
        Receipt::Linked { key } => json!({"status":"linked", "issue": linked(&scope, key)}),
    }))
}

// Pass an unpolled future. No network request starts before the reservation
// commits. Cancellation, transport failures and malformed replies stay pending.
pub(super) async fn submit(
    repo: &IssuesRepo,
    scope: &Scope<'_>,
    project: &str,
    retry: Option<&str>,
    create: impl Future<Output = otto_core::Result<CreateIssueResp>>,
) -> otto_core::Result<CreateIssueResp> {
    if retry.is_some() && !otto_core::auth::request_is_person() {
        return Err(Error::Forbidden(
            "Check Jira before retrying in person.".into(),
        ));
    }
    let attempt = repo.reserve_follow_up(scope, project, retry).await?;
    match create.await {
        Ok(issue) => {
            repo.finish_follow_up(scope, &attempt, &issue.key).await?;
            Ok(issue)
        }
        Err(e @ Error::Invalid(_)) if retry.is_none() => {
            // The checked Jira creator rejects invalid input before its POST.
            // A retry still has an earlier, unresolved attempt.
            repo.release_follow_up(scope, &attempt).await?;
            Err(e)
        }
        Err(e) => Err(e),
    }
}

pub(super) async fn recover(
    State(s): State<Arc<dyn IssuesCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(account_id): Path<Id>,
    Json(input): Json<Recovery>,
) -> ApiResult<Json<CreateIssueResp>> {
    let account = load_authorized_account(s.as_ref(), &account_id, &user).await?;
    if !otto_core::auth::request_is_person() {
        return Err(Error::Forbidden("Review the existing ticket in person.".into()).into());
    }
    let scope = scope(&account, &user, &input.follow_up_id)?;
    let key = input.key.trim().to_ascii_uppercase();
    let receipt = s.issues().read_follow_up(&scope).await?;
    verify_target(receipt, &input.attempt_id, &key)?;
    let token = otto_core::secrets::get_async(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid("Reconnect the Jira account.".into()))?;
    let detail = Tracker::for_account(&account, &token)
        .get_issue(&key)
        .await?;
    if detail.key != key {
        return Err(
            Error::Conflict("The issue moved. Check its current key in Jira.".into()).into(),
        );
    }
    s.issues()
        .finish_follow_up(&scope, &input.attempt_id, &key)
        .await?;
    Ok(Json(linked(&scope, key)))
}

fn verify_target(receipt: Receipt, attempt: &str, key: &str) -> otto_core::Result<()> {
    if let Receipt::Pending {
        project_key,
        attempt_id,
        ..
    } = receipt
    {
        if attempt == attempt_id {
            if crate::jira::is_issue_key(key)
                && key
                    .split_once('-')
                    .is_some_and(|(project, _)| project.eq_ignore_ascii_case(&project_key))
            {
                return Ok(());
            }
            return Err(Error::Invalid(
                "Use an issue key from the original Jira project.".into(),
            ));
        }
    }
    Err(Error::Conflict(
        "The follow-up changed. Check its status again.".into(),
    ))
}

#[cfg(test)]
mod tests;
