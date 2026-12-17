//! Stable finding lineage for reruns, independent of server routes.
use crate::engine::ReviewBranches;
use otto_core::domain::ReviewStatus;
use otto_core::{Error, Id, Result};

/// Prior issues are verifier inputs even when every fresh lens overlooks them.
/// Rebuild from the persisted scope on retry, so restart cannot erase coverage.
pub async fn prior_claims(
    review_id: &str,
    plan: &otto_core::domain::ReviewScopePlan,
    findings: &otto_state::ReviewFindingsRepo,
) -> Result<Vec<otto_core::domain::ReviewFinding>> {
    let frozen = findings.frozen_prior(review_id).await?;
    let fetched = if frozen.is_none() {
        let ids: Vec<&str> = plan
            .prior_findings
            .iter()
            .map(|p| p.finding_id.as_str())
            .collect();
        Some(findings.get_many_full(&ids).await?)
    } else {
        None
    };
    let mut claims = Vec::with_capacity(plan.prior_findings.len());
    for prior in &plan.prior_findings {
        let original = match (&frozen, &fetched) {
            (Some(items), _) => items
                .iter()
                .find(|f| f.id == prior.finding_id)
                .cloned()
                .ok_or_else(|| {
                    Error::Internal("prior evidence missing from review snapshot".into())
                })?,
            (None, Some(map)) => map
                .get(&prior.finding_id)
                .cloned()
                .ok_or_else(|| Error::NotFound(format!("finding {}", prior.finding_id)))?,
            (None, None) => unreachable!(),
        };
        claims.push(otto_core::domain::ReviewFinding {
            path: original.path,
            line: original.line,
            line_end: original.line_end,
            severity: original.severity.as_str().into(),
            body: format!("Prior finding {}: {}\nEarlier scope disposition (re-verify independently): {} — {}\nOriginal evidence: {}", prior.finding_id, original.body, prior.disposition, prior.evidence, original.evidence),
            lens: Some("prior-finding-verification".into()),
        });
    }
    Ok(claims)
}

/// Resolved prior `Done` review plus its recorded head SHA, findings, and
/// formatted prompt context.
pub struct PriorReviewSnapshot {
    pub review_id: Id,
    pub prev_head_sha: Option<String>,
    pub findings: Vec<otto_core::finding::Finding>,
    pub context: String,
    pub finding_ids: Vec<String>,
}

/// Resolve the most recent prior `Done` review (or `explicit` review) together
/// with its recorded `head_sha` and findings lineage.
pub async fn load_prior_review(
    reviews: &otto_state::ReviewsRepo,
    findings_store: &otto_state::ReviewFindingsRepo,
    repo_id: &Id,
    pr: u64,
    current: &Id,
    branches: Option<&ReviewBranches>,
    explicit: Option<&Id>,
) -> Result<Option<PriorReviewSnapshot>> {
    let review = if let Some(id) = explicit {
        let prior = reviews.get_prior_candidate(id).await?;
        let legacy = pr != 0
            && prior.pr_number == 0
            && branches.is_some_and(|b| !b.source.is_empty())
            && prior
                .run_context
                .as_ref()
                .and_then(|c| c.source_branch.as_deref())
                == branches.map(|b| b.source.as_str());
        if prior.repo_id != *repo_id || (prior.pr_number != pr && !legacy) || prior.id == *current {
            return Err(Error::Invalid(
                "Previous review must belong to the same repository and PR".into(),
            ));
        }
        if prior.status != ReviewStatus::Done {
            return Ok(None);
        }
        prior
    } else {
        let source_branch = branches.map(|b| b.source.as_str());
        let Some(prior) = reviews
            .find_prior_done_for_pr(repo_id, pr, current, source_branch)
            .await?
        else {
            return Ok(None);
        };
        prior
    };

    let prev_head_sha = review
        .run_context
        .and_then(|c| c.head_sha)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            review
                .scope_plan
                .as_ref()
                .map(|p| p.head_sha.trim().to_string())
                .filter(|s| !s.is_empty())
        });
    let (mut findings, inherited) = tokio::try_join!(
        findings_store.list_seen_for_review(&review.id),
        findings_store.frozen_prior(&review.id),
    )?;
    let inherited = inherited.unwrap_or_default();
    if let Some(plan) = &review.scope_plan {
        let mut seen_ids: std::collections::HashSet<String> =
            findings.iter().map(|f| f.id.clone()).collect();
        let inherited_by_id: std::collections::HashMap<&str, _> =
            inherited.iter().map(|f| (f.id.as_str(), f)).collect();
        let mut missing_ids: Vec<&str> = Vec::new();
        for prior in &plan.prior_findings {
            let pid = prior.finding_id.as_str();
            if !seen_ids.contains(pid) && !inherited_by_id.contains_key(pid) {
                missing_ids.push(pid);
            }
        }
        let fetched = if missing_ids.is_empty() {
            std::collections::HashMap::new()
        } else {
            findings_store.get_many_full(&missing_ids).await?
        };
        for prior in &plan.prior_findings {
            let pid = prior.finding_id.as_str();
            if !seen_ids.insert(pid.to_string()) {
                continue;
            }
            let found = match inherited_by_id.get(pid) {
                Some(f) => (*f).clone(),
                None => fetched
                    .get(pid)
                    .cloned()
                    .ok_or_else(|| Error::NotFound(format!("finding {pid}")))?,
            };
            findings.push(found);
        }
    }
    findings_store.freeze_prior(current, &findings).await?;
    let finding_ids = findings.iter().map(|f| f.id.clone()).collect();
    let prior_decisions = review
        .scope_plan
        .as_ref()
        .map(|plan| (&plan.prior_findings, &plan.verification_notes));
    let context = format!(
        "\n## Prior review {} — verify before fresh review\nFor EACH prior finding, cite its ID and record fixed + concrete current-code/check evidence, still_open + trigger/evidence, or not_relevant + causal-scope reason. Missing from fresh output is NOT proof of a fix. Do not inherit earlier claims without rechecking. Then perform an additional fresh review of the current causal diff.\n{}\n",
        review.id,
        serde_json::to_string(&(findings.as_slice(), prior_decisions))
            .map_err(|e| Error::Internal(e.to_string()))?
    );
    Ok(Some(PriorReviewSnapshot {
        review_id: review.id,
        prev_head_sha,
        findings,
        context,
        finding_ids,
    }))
}

pub async fn prior_review_context(
    reviews: &otto_state::ReviewsRepo,
    findings_store: &otto_state::ReviewFindingsRepo,
    repo_id: &Id,
    pr: u64,
    current: &Id,
    branches: Option<&ReviewBranches>,
    explicit: Option<&Id>,
) -> Result<(String, Vec<String>)> {
    Ok(load_prior_review(
        reviews,
        findings_store,
        repo_id,
        pr,
        current,
        branches,
        explicit,
    )
    .await?
    .map_or_else(|| (String::new(), vec![]), |s| (s.context, s.finding_ids)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn three_run_lineage_keeps_an_inherited_issue_without_a_fresh_comment() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::open(&dir.path().join("state.sqlite"))
            .await
            .unwrap();
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("reviewer", "hash", "Reviewer", true)
            .await
            .unwrap();
        let workspace = otto_state::WorkspacesRepo::new(pool.clone())
            .create("Review", "/tmp", &user.id)
            .await
            .unwrap();
        let repo = otto_state::GitStore::new(pool.clone())
            .create_repo(otto_state::NewRepo {
                workspace_id: workspace.id.clone(),
                name: "Repo".into(),
                path: "/tmp/review-fixture".into(),
                remote_url: None,
                provider: None,
                git_account_id: None,
            })
            .await
            .unwrap();
        let reviews = otto_state::ReviewsRepo::new(pool.clone());
        let findings = otto_state::ReviewFindingsRepo::new(pool);
        let first = reviews.create_review(&repo.id, 7).await.unwrap();
        let mut original = otto_state::NewFinding {
            review_id: &first.id,
            workspace_id: &workspace.id,
            repo_id: &repo.id,
            pr_number: Some(7),
            path: Some("auth.rs"),
            line: Some(2),
            line_end: None,
            severity: "bug",
            category: Some("security"),
            title: "Permission bypass",
            body: "Anonymous access reaches protected data",
            evidence: "auth.rs:2 → api.rs:8",
            agent_reasoning_summary: "Reachable caller",
            suggested_fix: None,
            produced_by_agent: Some("review"),
            reviewer: "review",
            fingerprint: "stable",
            run_id: &first.id,
        };
        let (finding, _) = findings.upsert(&original).await.unwrap();
        reviews
            .set_status(&first.id, ReviewStatus::Done, None)
            .await
            .unwrap();
        let second = reviews.create_review(&repo.id, 7).await.unwrap();
        let mut plan =
            crate::scope::documentation_plan("--- a/docs/a.md\n+++ b/docs/a.md\n+change", "head")
                .unwrap();
        plan.prior_findings
            .push(otto_core::domain::ReviewFindingDisposition {
                finding_id: finding.id.clone(),
                disposition: "still_open".into(),
                evidence: "auth.rs:2 still bypasses the check".into(),
            });
        reviews.set_scope_plan(&second.id, &plan).await.unwrap();
        reviews
            .set_status(&second.id, ReviewStatus::Done, None)
            .await
            .unwrap();
        let third = reviews.create_review(&repo.id, 7).await.unwrap();
        assert!(findings
            .list_full_for_review(&second.id)
            .await
            .unwrap()
            .is_empty());
        let (context, ids) = prior_review_context(
            &reviews,
            &findings,
            &repo.id,
            7,
            &third.id,
            None,
            Some(&second.id),
        )
        .await
        .unwrap();
        assert_eq!(ids, vec![finding.id.clone()]);
        assert!(context.contains("Anonymous access reaches protected data"));
        let injected = prior_claims(&second.id, &plan, &findings).await.unwrap();
        assert_eq!(injected.len(), 1);
        assert!(injected[0].body.contains(&finding.id));
        assert_eq!(injected[0].severity, "high");
        original.review_id = &third.id;
        findings.upsert(&original).await.unwrap();
        let (_, original_ids) = prior_review_context(
            &reviews,
            &findings,
            &repo.id,
            7,
            &third.id,
            None,
            Some(&first.id),
        )
        .await
        .unwrap();
        assert_eq!(original_ids, vec![finding.id]);
    }
}
