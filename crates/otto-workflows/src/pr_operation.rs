use otto_core::{
    api::{CreatePrReq, PrState, PrSummary},
    domain::Repo,
    Error, Result,
};
use otto_git::{GitProvider, RemoteRef};
use otto_state::{workflows::pr_operation::Operation, DbPool};
use serde_json::Value;

/// A claimed create is dispatched once. A missing response may still mean
/// success. Preserve actionable forge refusals if recovery is inconclusive.
pub async fn create_or_recover(
    operation: &Operation,
    pool: &DbPool,
    provider: &dyn GitProvider,
    remote: &RemoteRef,
    repo: &Repo,
    request: &CreatePrReq,
) -> Result<Value> {
    match provider.create_pr(remote, request).await {
        Ok(summary) => operation.record(pool, repo, &summary).await,
        Err(rejected) => recover(operation, pool, provider, remote, repo)
            .await
            .map_err(|failure| {
                // The git HTTP client maps 401/403 to Forbidden and 409/422 to
                // Conflict. Never include raw transports, credentials or bodies.
                match rejected {
                    Error::Forbidden(_)
                    | Error::Unauthorized
                    | Error::NotFound(_)
                    | Error::Conflict(_)
                    | Error::Invalid(_) => {
                        let detail =
                            otto_core::redact::redact_text(&rejected.public_message()).value;
                        let detail = otto_core::text::clip_chars(&detail, 240);
                        Error::Conflict(format!("PR creation was rejected ({detail}). {failure}"))
                    }
                    _ => failure,
                }
            }),
    }
}

/// Do not guess from a branch name or reuse stale provider-list cache.
/// Bound the read work, failing closed when pagination is incomplete.
pub async fn recover(
    operation: &Operation,
    pool: &DbPool,
    provider: &dyn GitProvider,
    remote: &RemoteRef,
    repo: &Repo,
) -> Result<Value> {
    if let Some(json) = &operation.receipt {
        return serde_json::from_str(json).map_err(|_| operation.uncertain());
    }
    provider.invalidate_repo_reads(remote);
    let mut found = None;
    let mut inspected = 0;
    for page in 1..=5 {
        let prs = provider
            .list_prs(remote, PrState::Open, page, 50)
            .await
            .map_err(|_| operation.uncertain())?;
        for pr in prs.items {
            if pr.source_branch != operation.source || pr.target_branch != operation.target {
                continue;
            }
            inspected += 1;
            if inspected > 8 {
                return Err(operation.uncertain());
            }
            let detail = provider
                .get_pr(remote, pr.number)
                .await
                .map_err(|_| operation.uncertain())?;
            identify(
                operation,
                &detail.description_md,
                detail.summary,
                &mut found,
            )?;
        }
        if !prs.has_more {
            return operation
                .record(pool, repo, &found.ok_or_else(|| operation.uncertain())?)
                .await;
        }
    }
    Err(operation.uncertain())
}

fn identify(
    operation: &Operation,
    description: &str,
    summary: PrSummary,
    found: &mut Option<PrSummary>,
) -> Result<()> {
    let marker = operation.marker();
    if !description.lines().any(|line| line.trim() == marker) {
        return Ok(());
    }
    if found.is_some()
        || !matches!(summary.state, PrState::Open)
        || summary.source_branch != operation.source
        || summary.target_branch != operation.target
        || !summary
            .head_sha
            .as_deref()
            .is_some_and(|sha| sha.len() >= 12 && operation.head.starts_with(sha))
        || summary.url.is_empty()
    {
        return Err(operation.uncertain());
    }
    *found = Some(summary);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_response_recovers_only_one_exact_operation_at_the_expected_head() {
        let op = Operation::new("feature", "main", "b".repeat(40));
        let pr: PrSummary = serde_json::from_value(serde_json::json!({
            "number":1,"title":"update","author":"a","state":"open",
            "source_branch":"feature","target_branch":"main","updated_at":"2026-12-20T00:00:00Z",
            "url":"https://forge.test/pr/1","head_sha":"b".repeat(40)
        }))
        .unwrap();
        let mut found = None;
        identify(&op, "no marker", pr.clone(), &mut found).unwrap();
        assert!(found.is_none());
        let mut incorrect = pr.clone();
        incorrect.head_sha = Some("a".repeat(40));
        assert!(identify(&op, &op.marker(), incorrect, &mut found).is_err());
        identify(
            &op,
            &format!("Details\n{}", op.marker()),
            pr.clone(),
            &mut found,
        )
        .unwrap();
        assert_eq!(found.as_ref().unwrap().url, "https://forge.test/pr/1");
        let mut duplicate = pr;
        duplicate.number = 2;
        assert!(identify(&op, &op.marker(), duplicate, &mut found).is_err());
    }
}
