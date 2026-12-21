//! Domain actions for an authorized review finding.
//!
//! The HTTP host checks workspace roles and approval before starting each
//! action. Background watchers recheck the approval gate before stamping a fix.

use std::path::Path;
use std::time::Duration;

use otto_core::event::Event;
use otto_core::finding::{Finding, FindingActionResp, FindingStatus};
use otto_state::{FindingEventsRepo, FindingPatch, ReviewFindingsRepo, ReviewsRepo};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::{finding_agent, fix_stamp};

/// Broadcast a `finding_updated` so the board refetches live.
pub fn emit_updated(bus: &broadcast::Sender<Event>, f: &Finding) {
    let _ = bus.send(Event::FindingUpdated {
        workspace_id: f.workspace_id.clone(),
        review_id: f.review_id.clone(),
        finding_id: f.id.clone(),
        status: f.status.as_str().to_string(),
    });
}

/// Append one audit-trail event (best-effort log on failure).
pub async fn audit(
    events: &FindingEventsRepo,
    f: &Finding,
    kind: &str,
    actor: &str,
    from: Option<&str>,
    to: Option<&str>,
    detail: serde_json::Value,
) {
    if let Err(e) = events
        .append(&f.id, &f.workspace_id, kind, actor, from, to, detail)
        .await
    {
        tracing::warn!("finding audit append ({kind}): {e}");
    }
}

/// Build the Jira issue description (Atlassian wiki markup) from a finding.
pub fn jira_description_md(f: &Finding) -> String {
    let range = match (&f.path, f.line, f.line_end) {
        (Some(p), Some(a), Some(b)) if b != a => format!("{p}:{a}-{b}"),
        (Some(p), Some(a), _) => format!("{p}:{a}"),
        (Some(p), _, _) => p.clone(),
        _ => "(no location)".to_string(),
    };
    format!(
        "*Otto code-review finding* (`{}`)\n\n*Severity:* {}\n*Location:* {{{{{}}}}}\n\n*Evidence:*\n{{code}}\n{}\n{{code}}\n\n*Reasoning:* {}\n\n*Suggested fix:* {}",
        f.id,
        f.severity.as_str(),
        range,
        f.evidence.trim(),
        f.agent_reasoning_summary.trim(),
        f.suggested_fix.clone().unwrap_or_else(|| "(none)".to_string()).trim(),
    )
}

/// Process-wide set of findings with a Jira create in flight; the claim is
/// released on drop (success, error or a dropped request alike).
pub struct JiraCreateClaim(String);

impl JiraCreateClaim {
    fn inflight() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
        static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
            std::sync::OnceLock::new();
        SET.get_or_init(Default::default)
    }

    pub fn take(finding_id: &str) -> Option<Self> {
        let mut set = Self::inflight()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        set.insert(finding_id.to_string())
            .then(|| Self(finding_id.to_string()))
    }
}

impl Drop for JiraCreateClaim {
    fn drop(&mut self) {
        let mut set = Self::inflight()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        set.remove(&self.0);
    }
}

pub fn fix_prompt(f: &Finding) -> String {
    format!(
        "You are fixing a code-review finding in this repository.\n\nTitle: {}\nSeverity: {}\nLocation: {}\n\nEvidence:\n{}\n\nWhy it's a problem: {}\n\nSuggested fix: {}\n\nMake the MINIMAL change that resolves it, then commit it with a clear message. Do not change unrelated code.",
        f.title,
        f.severity.as_str(),
        f.path.clone().unwrap_or_default(),
        f.evidence,
        f.agent_reasoning_summary,
        f.suggested_fix.clone().unwrap_or_default(),
    )
}

pub fn regression_prompt(f: &Finding) -> String {
    format!(
        "Write a regression test that FAILS on the bug described below and PASSES once it is fixed. Add it to this repo's test suite and commit it.\n\nTitle: {}\nLocation: {}\nEvidence:\n{}\n\nReasoning: {}",
        f.title,
        f.path.clone().unwrap_or_default(),
        f.evidence,
        f.agent_reasoning_summary,
    )
}

/// Resolve `(pr_number, reviewed_head_sha)` for a finding from its review row
/// (`review_run_context.head_sha`, falling back to `scope_plan.head_sha`).
/// Only PR reviews (`pr_number > 0`) pin a reviewed commit `B`; local reviews
/// (`pr_number == 0`) continue to branch from local `HEAD`.
pub async fn resolve_finding_reviewed_head(
    reviews: &ReviewsRepo,
    f: &Finding,
) -> (Option<u64>, Option<String>) {
    let review = reviews.review_head(&f.review_id).await.ok();
    let pr_number = f.pr_number.filter(|n| *n > 0).or_else(|| {
        review
            .as_ref()
            .and_then(|r| (r.pr_number > 0).then_some(r.pr_number))
    });
    if pr_number.is_none() {
        return (None, None);
    }
    let from_ctx = reviews
        .get_run_context(&f.review_id)
        .await
        .ok()
        .flatten()
        .and_then(|c| c.head_sha)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let from_scope = review
        .and_then(|r| r.scope_plan)
        .map(|p| p.head_sha.trim().to_string())
        .filter(|s| !s.is_empty());
    (pr_number, from_ctx.or(from_scope))
}

/// Structured verify response: backwards-compatible with [`FindingActionResp`]
/// (all fields flattened) while explicitly separating the **latest verification
/// outcome** (`verified` | `failed` | `unverified`) from historical
/// `finding.status` (OT-15.28) and surfacing before-and-after verification
/// behavior (OT-15.10).
#[derive(Debug, Clone, Serialize)]
pub struct VerifyFindingResp {
    #[serde(flatten)]
    base: FindingActionResp,
    /// Explicit outcome of THIS verification attempt: `"verified"`, `"failed"`, or `"unverified"`.
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_outcome: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fixed_exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fixed_summary: Option<String>,
}

impl VerifyFindingResp {
    /// Match the isolated test route's deterministic response after it stamps the finding.
    pub fn isolated(f: Finding) -> Self {
        let verified_commit = f.linked_commit.clone();
        Self {
            base: FindingActionResp {
                finding: f,
                session_id: None,
                note: Some("e2e".to_string()),
            },
            outcome: "verified",
            verified_commit,
            baseline_commit: None,
            baseline_outcome: None,
            baseline_exit_code: None,
            baseline_summary: None,
            fixed_exit_code: Some(0),
            fixed_summary: Some("e2e".to_string()),
        }
    }
}

/// Store and event handles shared by the verification run and its background watchers.
pub struct FindingActions {
    pub findings: ReviewFindingsRepo,
    pub events: FindingEventsRepo,
    pub bus: broadcast::Sender<Event>,
}

impl FindingActions {
    /// Background watcher: when the fix agent's worktree HEAD advances, stamp
    /// `linked_commit` + transition `accepted → fixed` (respecting the approval gate).
    pub fn spawn_fix_watcher(self, finding_id: String, worktree: String, base_head: String) {
        otto_core::supervise::spawn_boxed(async move {
            let dir = std::path::PathBuf::from(&worktree);
            let mut waited = 0u64;
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                waited += 5;
                if let Some(sha) =
                    fix_stamp::stamp_fix_async(Some(base_head.clone()), dir.clone()).await
                {
                    if let Ok(f) = self.findings.get_full(&finding_id).await {
                        // Gate: never auto-advance a finding awaiting human approval.
                        if f.requires_human_approval && f.approved_at.is_none() {
                            break;
                        }
                        let _ = self
                            .findings
                            .set_fields(
                                &finding_id,
                                &FindingPatch {
                                    linked_commit: Some(sha.clone()),
                                    ..Default::default()
                                },
                            )
                            .await;
                        if matches!(f.status, FindingStatus::Accepted | FindingStatus::Open) {
                            if let Ok(f2) = self
                                .findings
                                .set_status(&finding_id, FindingStatus::Fixed, "fix-agent")
                                .await
                            {
                                audit(
                                    &self.events,
                                    &f2,
                                    "fix_applied",
                                    "fix-agent",
                                    Some(f.status.as_str()),
                                    Some("fixed"),
                                    serde_json::json!({ "commit": sha }),
                                )
                                .await;
                                emit_updated(&self.bus, &f2);
                            }
                        }
                    }
                    break;
                }
                if waited >= 360 {
                    break; // ~6 min — give up watching
                }
            }
        });
    }

    /// Background watcher: when the regression agent adds a new test file, set
    /// `linked_test` + append the `regression_test_added` event.
    pub fn spawn_regression_watcher(
        self,
        finding_id: String,
        worktree: String,
        before: std::collections::HashSet<String>,
    ) {
        let before = std::sync::Arc::new(before);
        otto_core::supervise::spawn_boxed(async move {
            let dir = std::path::PathBuf::from(&worktree);
            let mut waited = 0u64;
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                waited += 5;
                if let Some(test) =
                    fix_stamp::detect_new_test_async(before.clone(), dir.clone()).await
                {
                    let _ = self
                        .findings
                        .set_fields(
                            &finding_id,
                            &FindingPatch {
                                linked_test: Some(test.clone()),
                                ..Default::default()
                            },
                        )
                        .await;
                    if let Ok(f) = self.findings.get_full(&finding_id).await {
                        audit(
                            &self.events,
                            &f,
                            "regression_test_added",
                            "test-agent",
                            None,
                            None,
                            serde_json::json!({ "test": test }),
                        )
                        .await;
                        emit_updated(&self.bus, &f);
                    }
                    break;
                }
                if waited >= 360 {
                    break;
                }
            }
        });
    }

    /// Verify the resulting fix revision. Record the latest attempt separately
    /// from historical status, so failures never erase a previous verification.
    pub async fn verify(
        &self,
        data_dir: &Path,
        repo_path: &str,
        cur: &Finding,
        who: &str,
        target: finding_agent::FixWorktreeTarget<'_>,
    ) -> otto_core::Result<VerifyFindingResp> {
        let id = cur.id.as_str();
        let reviewed_head_sha = target.reviewed_head_sha;
        let checkout =
            finding_agent::resolve_verify_checkout(data_dir, repo_path, cur, target).await;

        let (verdict, verified_commit) = match checkout {
            Ok(co) => {
                let commit_sha = co.commit_sha.clone();
                let v = finding_agent::judge_verify_verdict(cur, Some(&co.path)).await;
                co.cleanup().await;
                (v, Some(commit_sha))
            }
            Err(reason) => (finding_agent::VerifyVerdict::Unverified { reason }, None),
        };

        // Best-effort baseline comparison (OT-15.10): when the fixed revision
        // verified, compare against the reviewed head B (or parent commit C~1) so
        // before-and-after behavior is recorded alongside the verification.
        let baseline_target = reviewed_head_sha
            .map(str::to_owned)
            .or_else(|| verified_commit.as_deref().map(|c| format!("{c}~1")));
        let baseline = match (&verdict, baseline_target.as_deref()) {
            (finding_agent::VerifyVerdict::Verified { .. }, Some(base_rev)) => {
                finding_agent::evaluate_baseline_revision(data_dir, repo_path, cur, base_rev).await
            }
            _ => None,
        };
        let (baseline_commit, baseline_outcome, baseline_exit_code, baseline_summary) =
            match baseline {
                Some((sha, finding_agent::VerifyVerdict::Failed { reason, .. })) => {
                    (Some(sha), Some("failed"), Some(1), Some(reason))
                }
                Some((sha, finding_agent::VerifyVerdict::Verified { evidence, .. })) => {
                    (Some(sha), Some("passed"), Some(0), Some(evidence))
                }
                Some((sha, finding_agent::VerifyVerdict::Unverified { reason })) => {
                    (Some(sha), Some("unverified"), None, Some(reason))
                }
                None => (None, None, None, None),
            };

        let resp = match verdict {
            finding_agent::VerifyVerdict::Verified {
                evidence,
                runner,
                tests_passed,
            } => {
                if let Some(ref commit_sha) = verified_commit {
                    let _ = self
                        .findings
                        .set_fields(
                            id,
                            &FindingPatch {
                                linked_commit: Some(commit_sha.clone()),
                                ..Default::default()
                            },
                        )
                        .await;
                }
                let f = self
                    .findings
                    .set_status(id, FindingStatus::Verified, who)
                    .await?;
                let short = verified_commit
                    .as_deref()
                    .map(|s| s.get(..12).unwrap_or(s))
                    .unwrap_or("");
                let note = if short.is_empty() {
                    evidence.clone()
                } else {
                    format!("{evidence} at {short}")
                };
                audit(
                    &self.events,
                    &f,
                    "verified",
                    who,
                    Some(cur.status.as_str()),
                    Some("verified"),
                    serde_json::json!({
                        "commit": f.linked_commit,
                        "verified_commit": verified_commit,
                        "evidence": evidence,
                        "runner": runner,
                        "tests_passed": tests_passed,
                        "outcome": "verified",
                        "fixed_exit_code": 0,
                        "fixed_summary": note,
                        "baseline_commit": baseline_commit,
                        "baseline_outcome": baseline_outcome,
                        "baseline_exit_code": baseline_exit_code,
                        "baseline_summary": baseline_summary,
                    }),
                )
                .await;
                emit_updated(&self.bus, &f);
                VerifyFindingResp {
                    base: FindingActionResp {
                        finding: f,
                        session_id: None,
                        note: Some(note.clone()),
                    },
                    outcome: "verified",
                    verified_commit,
                    baseline_commit,
                    baseline_outcome,
                    baseline_exit_code,
                    baseline_summary,
                    fixed_exit_code: Some(0),
                    fixed_summary: Some(note),
                }
            }
            finding_agent::VerifyVerdict::Unverified { reason } => {
                let f = self.findings.get_full(id).await?;
                audit(
                    &self.events,
                    &f,
                    "verify_unverified",
                    who,
                    None,
                    None,
                    serde_json::json!({
                        "outcome": "unverified",
                        "reason": reason,
                        "commit": verified_commit,
                        "historical_status": f.status.as_str(),
                    }),
                )
                .await;
                emit_updated(&self.bus, &f);
                VerifyFindingResp {
                    base: FindingActionResp {
                        finding: f,
                        session_id: None,
                        note: Some(reason.clone()),
                    },
                    outcome: "unverified",
                    verified_commit,
                    baseline_commit: None,
                    baseline_outcome: None,
                    baseline_exit_code: None,
                    baseline_summary: None,
                    fixed_exit_code: None,
                    fixed_summary: Some(reason),
                }
            }
            finding_agent::VerifyVerdict::Failed { reason, runner } => {
                let f = self.findings.get_full(id).await?;
                audit(
                    &self.events,
                    &f,
                    "verify_failed",
                    who,
                    None,
                    None,
                    serde_json::json!({
                        "outcome": "failed",
                        "runner": runner,
                        "reason": reason,
                        "commit": verified_commit,
                        "exit_code": 1,
                        "historical_status": f.status.as_str(),
                    }),
                )
                .await;
                emit_updated(&self.bus, &f);
                VerifyFindingResp {
                    base: FindingActionResp {
                        finding: f,
                        session_id: None,
                        note: Some(reason.clone()),
                    },
                    outcome: "failed",
                    verified_commit,
                    baseline_commit: None,
                    baseline_outcome: None,
                    baseline_exit_code: None,
                    baseline_summary: None,
                    fixed_exit_code: Some(1),
                    fixed_summary: Some(reason),
                }
            }
        };

        Ok(resp)
    }
}
