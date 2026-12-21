//! Review diff preparation, generated-file budgets and coverage snapshots.
//! The host retains permission checks, cancellation and reviewer launch.

use crate::engine::ReviewBranches;
use otto_core::{Error, Id, Result};
use otto_state::{ReviewsRepo, SettingsRepo};

/// Access to the same persisted run state for preparation, delivery, and retry.
pub trait ReviewData: Sync {
    fn review_runs(&self) -> &ReviewsRepo;
    fn review_settings(&self) -> SettingsRepo;
}

/// Resolve the immutable merge-base..HEAD diff for a PR review and append the
/// scope notice to `user_ctx`.
pub async fn resolve_causal_pr_diff(
    repo_path: &str,
    branches: Option<&ReviewBranches>,
    user_ctx: &mut String,
) -> Result<(String, String, String)> {
    let destination = branches
        .map(|b| b.dest.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Error::Invalid(
                "PR target branch is unavailable; causal scope cannot be established".into(),
            )
        })?;
    let git = otto_git::LocalGit::new(repo_path);
    let remote_target = format!("origin/{destination}");
    let target = if git.rev_parse(&remote_target).await.is_ok() {
        remote_target
    } else {
        destination.to_string()
    };
    let causal = git.causal_review_diff(&target).await?;
    {
        use std::fmt::Write as _;
        let _ = write!(
            user_ctx,
            "\nCausal PR scope is immutable merge-base {} to reviewed HEAD {}. The complete diff is in the supplied file; read in chunks as needed. Target-tip commits and worktree dirt are excluded.\n",
            causal.base_sha, causal.head_sha
        );
    }
    Ok((causal.text, causal.base_sha, causal.head_sha))
}

/// Apply the repository's generated-file policy to the reviewer copy only.
/// Coverage still needs the original diff, including every capped file.
pub async fn prepare_reviewer_diff(
    ctx: &impl ReviewData,
    repo_id: &Id,
    diff_text: &str,
    user_ctx: &mut String,
) -> (String, Vec<crate::scope_hygiene::GeneratedCapDecision>) {
    let policy = load_generated_file_cap_policy(ctx, repo_id).await;
    let counts = load_generated_file_counts(ctx, repo_id).await;
    let (capped_diff, decisions, reviewed_paths) =
        crate::scope_hygiene::apply_generated_file_cap_to_diff(diff_text, &counts, &policy);
    if !reviewed_paths.is_empty() {
        record_generated_file_reviews(ctx, repo_id, &reviewed_paths).await;
    }
    let capped_count = decisions.iter().filter(|d| d.capped).count();
    if capped_count > 0 {
        use std::fmt::Write as _;
        let _ = writeln!(
            user_ctx,
            "\n## Generated-file review cap\n{capped_count} generated file(s) reached their repeated-review limit ({}) and were omitted; all normal source files remain in full scope.\n",
            policy.max_reviews_per_generated_file
        );
    }
    (capped_diff, decisions)
}

// ---------------------------------------------------------------------------
// OT-15.18 — Per-repo generated-file review cap policy & counts
// ---------------------------------------------------------------------------

fn gen_cap_policy_key(repo_id: &str) -> String {
    format!("review_gen_cap_policy:{repo_id}")
}

fn gen_cap_counts_key(repo_id: &str) -> String {
    format!("review_gen_counts:{repo_id}")
}

fn coverage_snapshot_key(review_id: &str) -> String {
    format!("review_coverage:{review_id}")
}

pub async fn load_generated_file_cap_policy(
    ctx: &impl ReviewData,
    repo_id: &str,
) -> crate::scope_hygiene::GeneratedFileCapPolicy {
    let settings = ctx.review_settings();
    match settings.get(&gen_cap_policy_key(repo_id)).await {
        Ok(Some(v)) => serde_json::from_value(v).unwrap_or_default(),
        _ => crate::scope_hygiene::GeneratedFileCapPolicy::default(),
    }
}

pub async fn save_generated_file_cap_policy(
    ctx: &impl ReviewData,
    repo_id: &str,
    policy: &crate::scope_hygiene::GeneratedFileCapPolicy,
) -> Result<()> {
    let settings = ctx.review_settings();
    let val = serde_json::to_value(policy)
        .map_err(|e| Error::Internal(format!("serialize generated cap policy: {e}")))?;
    settings.put(&gen_cap_policy_key(repo_id), &val).await?;
    Ok(())
}

pub async fn load_generated_file_counts(
    ctx: &impl ReviewData,
    repo_id: &str,
) -> std::collections::BTreeMap<String, u32> {
    let settings = ctx.review_settings();
    match settings.get(&gen_cap_counts_key(repo_id)).await {
        Ok(Some(v)) => serde_json::from_value(v).unwrap_or_default(),
        _ => std::collections::BTreeMap::new(),
    }
}

pub async fn record_generated_file_reviews(
    ctx: &impl ReviewData,
    repo_id: &str,
    reviewed_paths: &[String],
) {
    if reviewed_paths.is_empty() {
        return;
    }
    let mut counts = load_generated_file_counts(ctx, repo_id).await;
    for p in reviewed_paths {
        let entry = counts.entry(p.clone()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    let settings = ctx.review_settings();
    if let Ok(val) = serde_json::to_value(&counts) {
        let _ = settings.put(&gen_cap_counts_key(repo_id), &val).await;
    }
}

// ---------------------------------------------------------------------------
/// Preserve the observed completion order independently of each reviewer's assigned slot.
pub async fn collect_reviewer_results(
    ctx: &impl ReviewData,
    review_id: &Id,
    mut set: tokio::task::JoinSet<(usize, crate::session::AgentRunResult)>,
    run_count: usize,
) -> Vec<Vec<otto_core::domain::ReviewFinding>> {
    let mut agent_findings: Vec<Vec<otto_core::domain::ReviewFinding>> =
        vec![Vec::new(); run_count];
    let mut ingestion_seq: u32 = 0;
    let mut claim_meta_map: std::collections::BTreeMap<usize, PersistedAgentClaimMeta> =
        std::collections::BTreeMap::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((i, res)) = joined {
            if !res.errored {
                ingestion_seq = ingestion_seq.saturating_add(1);
                let reported_at = chrono::Utc::now().to_rfc3339();
                let claims = read_agent_raw_claim_meta(review_id, i);
                claim_meta_map.insert(
                    i,
                    PersistedAgentClaimMeta {
                        reported_at,
                        ingestion_seq,
                        claims,
                    },
                );
                agent_findings[i] = res.findings;
            }
        }
    }
    if !claim_meta_map.is_empty() {
        persist_agent_claim_meta(ctx, review_id, &claim_meta_map).await;
    }
    agent_findings
}

// OT-15.06 & OT-15.21 — Ingestion-time claim metadata & report ordering
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PersistedAgentClaimMeta {
    pub reported_at: String,
    pub ingestion_seq: u32,
    #[serde(default)]
    pub claims: Vec<crate::session::RawClaimMeta>,
}

fn claim_meta_key(review_id: &str) -> String {
    format!("review_claim_meta:{review_id}")
}

pub fn read_agent_raw_claim_meta(
    review_id: &str,
    agent_index: usize,
) -> Vec<crate::session::RawClaimMeta> {
    let path = crate::session::findings_path(review_id, agent_index);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|txt| crate::session::read_findings_with_metadata(&txt))
        .map(|(_, metas, _)| metas)
        .unwrap_or_default()
}

pub async fn persist_agent_claim_meta(
    ctx: &impl ReviewData,
    review_id: &str,
    map: &std::collections::BTreeMap<usize, PersistedAgentClaimMeta>,
) {
    let settings = ctx.review_settings();
    if let Ok(val) = serde_json::to_value(map) {
        let _ = settings.put(&claim_meta_key(review_id), &val).await;
    }
}

pub async fn load_agent_claim_meta(
    ctx: &impl ReviewData,
    review_id: &str,
) -> std::collections::BTreeMap<usize, PersistedAgentClaimMeta> {
    let settings = ctx.review_settings();
    match settings.get(&claim_meta_key(review_id)).await {
        Ok(Some(v)) => serde_json::from_value(v).unwrap_or_default(),
        _ => std::collections::BTreeMap::new(),
    }
}

pub async fn record_single_agent_claim_meta(
    ctx: &impl ReviewData,
    review_id: &str,
    agent_index: usize,
) {
    let mut map = load_agent_claim_meta(ctx, review_id).await;
    let next_seq = map
        .values()
        .map(|m| m.ingestion_seq)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let claims = read_agent_raw_claim_meta(review_id, agent_index);
    map.insert(
        agent_index,
        PersistedAgentClaimMeta {
            reported_at: chrono::Utc::now().to_rfc3339(),
            ingestion_seq: next_seq,
            claims,
        },
    );
    persist_agent_claim_meta(ctx, review_id, &map).await;
}

// ---------------------------------------------------------------------------
// OT-15.02 & OT-15.19 & OT-15.20 — Coverage map, recovered ranges & line bounds
// ---------------------------------------------------------------------------

/// Persisted targeted-resume range coverage on a review's pinned revision (OT-15.02).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RecoveredRangeCoverage {
    #[serde(default)]
    pub pinned_revision: Option<String>,
    #[serde(default)]
    pub pending_by_agent: std::collections::BTreeMap<usize, Vec<String>>,
    #[serde(default)]
    pub covered_paths: Vec<String>,
}

fn recovered_coverage_key(review_id: &str) -> String {
    format!("review_recovered_coverage:{review_id}")
}

pub async fn load_recovered_range_coverage(
    ctx: &impl ReviewData,
    review_id: &str,
) -> RecoveredRangeCoverage {
    let settings = ctx.review_settings();
    match settings.get(&recovered_coverage_key(review_id)).await {
        Ok(Some(v)) => serde_json::from_value(v).unwrap_or_default(),
        _ => RecoveredRangeCoverage::default(),
    }
}

async fn save_recovered_range_coverage(
    ctx: &impl ReviewData,
    review_id: &str,
    rec: &RecoveredRangeCoverage,
) {
    let settings = ctx.review_settings();
    if let Ok(val) = serde_json::to_value(rec) {
        let _ = settings.put(&recovered_coverage_key(review_id), &val).await;
    }
}

pub async fn record_pending_resume_coverage(
    ctx: &impl ReviewData,
    review_id: &str,
    agent_index: usize,
    pinned_revision: Option<String>,
    targeted_paths: &[String],
) {
    let mut rec = load_recovered_range_coverage(ctx, review_id).await;
    if rec.pinned_revision.is_none() {
        rec.pinned_revision = pinned_revision;
    }
    rec.pending_by_agent
        .insert(agent_index, targeted_paths.to_vec());
    save_recovered_range_coverage(ctx, review_id, &rec).await;
}

pub async fn clear_pending_resume_coverage(
    ctx: &impl ReviewData,
    review_id: &str,
    agent_index: usize,
) {
    let mut rec = load_recovered_range_coverage(ctx, review_id).await;
    if rec.pending_by_agent.remove(&agent_index).is_some() {
        save_recovered_range_coverage(ctx, review_id, &rec).await;
    }
}

/// Record that a targeted retry completed cleanly on the review's pinned
/// revision, promoting its pending omitted paths into `covered_paths` and
/// refreshing the persisted coverage snapshot (OT-15.02).
pub async fn record_completed_resume_coverage(
    ctx: &impl ReviewData,
    review_id: &Id,
    agent_index: usize,
) {
    let Ok(review) = ctx.review_runs().get_review(review_id).await else {
        return;
    };
    let current_head = crate::delivery::resolve_review_head_sha(ctx, &review).await;
    let mut rec = load_recovered_range_coverage(ctx, review_id).await;
    let Some(paths) = rec.pending_by_agent.remove(&agent_index) else {
        return;
    };
    let rev_ok = match (rec.pinned_revision.as_deref(), current_head.as_deref()) {
        (Some(pin), Some(cur)) => {
            otto_git::causal_diff::sha_matches(pin, cur)
                || otto_git::causal_diff::sha_matches(cur, pin)
        }
        _ => true,
    };
    if rev_ok {
        for p in paths {
            let norm = otto_state::review_findings::normalize_finding_path(&p).to_string();
            if !norm.is_empty() && !rec.covered_paths.contains(&norm) {
                rec.covered_paths.push(norm);
            }
        }
    }
    save_recovered_range_coverage(ctx, review_id, &rec).await;
    if let Ok(Some(diff_text)) = ctx.review_runs().get_diff(review_id).await {
        let reviewers = &review.agents[..review.agents.len().saturating_sub(1)];
        let _ = persist_review_coverage_snapshot(
            ctx,
            review_id,
            &diff_text,
            reviewers,
            review.scope_plan.as_ref(),
            &[],
        )
        .await;
    }
}

/// Persisted / live coverage + scope-hygiene report for a review run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReviewCoverageSnapshot {
    pub review_id: Id,
    pub coverage: crate::coverage::ReviewCoverageMap,
    pub content_classification: crate::scope_hygiene::ContentClassificationReport,
    #[serde(default)]
    pub generated_cap_decisions: Vec<crate::scope_hygiene::GeneratedCapDecision>,
    /// Indices of reviewer agent rows that failed or finished partial (eligible for targeted resume).
    #[serde(default)]
    pub failed_reviewer_indices: Vec<usize>,
    /// Files with omitted or truncated diff ranges eligible for targeted resume.
    #[serde(default)]
    pub omitted_file_ranges: Vec<OmittedRangeGap>,
    /// Actual per-file line counts at the reviewed head SHA (OT-15.20).
    #[serde(default)]
    pub head_file_line_counts: std::collections::BTreeMap<String, u32>,
    /// Actual per-file line counts at the reviewed base SHA (OT-15.20).
    #[serde(default)]
    pub base_file_line_counts: std::collections::BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OmittedRangeGap {
    pub path: String,
    pub omitted_lines: u64,
    pub reasons: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn build_coverage_snapshot_with_recovered(
    review_id: &Id,
    diff_text: &str,
    reviewer_states: &[otto_core::domain::ReviewAgentState],
    scope_plan: Option<&otto_core::domain::ReviewScopePlan>,
    gen_cap_decisions: &[crate::scope_hygiene::GeneratedCapDecision],
    recovered_paths: &[String],
    head_file_line_counts: std::collections::BTreeMap<String, u32>,
    base_file_line_counts: std::collections::BTreeMap<String, u32>,
) -> ReviewCoverageSnapshot {
    let mut coverage = crate::coverage::build_coverage_map(diff_text, reviewer_states, scope_plan);

    // Apply completed targeted-resume range recoveries on the pinned revision
    // when at least one reviewer completed cleanly (OT-15.02).
    let has_completed_reviewer = reviewer_states
        .iter()
        .any(|a| a.status == "done" && !a.note.starts_with("partial"));
    if has_completed_reviewer && !recovered_paths.is_empty() {
        coverage.apply_recovered_paths(recovered_paths);
    }

    // OT-15.19: Join content type to actual coverage so unseen text files are
    // NEVER counted as reviewed text alongside skipped binary files.
    let content_classification =
        crate::scope_hygiene::classify_diff_binary_vs_text_with_coverage(diff_text, &coverage);

    let failed_reviewer_indices: Vec<usize> = reviewer_states
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            !matches!(a.status.as_str(), "done" | "skipped") || a.note.starts_with("partial")
        })
        .map(|(i, _)| i)
        .collect();

    let omitted_file_ranges: Vec<OmittedRangeGap> = coverage
        .files
        .iter()
        .filter(|f| {
            f.status != crate::coverage::CoverageStatus::Covered
                && !f.omissions.iter().all(|o| {
                    matches!(
                        o.reason,
                        crate::coverage::OmissionReason::Binary
                            | crate::coverage::OmissionReason::GeneratedOrLockfile
                            | crate::coverage::OmissionReason::OutOfScope
                    )
                })
        })
        .map(|f| OmittedRangeGap {
            path: f.path.clone(),
            omitted_lines: f.omitted_lines,
            reasons: f.omissions.iter().map(|o| o.explanation.clone()).collect(),
        })
        .collect();

    ReviewCoverageSnapshot {
        review_id: review_id.clone(),
        coverage,
        content_classification,
        generated_cap_decisions: gen_cap_decisions.to_vec(),
        failed_reviewer_indices,
        omitted_file_ranges,
        head_file_line_counts,
        base_file_line_counts,
    }
}

async fn measure_revision_file_line_counts(
    repo_path: &str,
    rev: &str,
    paths: &[String],
) -> std::collections::BTreeMap<String, u32> {
    let mut out = std::collections::BTreeMap::new();
    let rev = rev.trim();
    if rev.is_empty() || paths.is_empty() {
        return out;
    }
    let git = otto_git::LocalGit::new(repo_path);
    for path in paths.iter().take(128) {
        let norm = otto_state::review_findings::normalize_finding_path(path).to_string();
        if norm.is_empty() {
            continue;
        }
        let spec = format!("{rev}:{norm}");
        if let Ok(content) = git.run(&["show", &spec]).await {
            let count = content.lines().count().min(u32::MAX as usize) as u32;
            out.insert(norm, count);
        }
    }
    out
}

pub async fn persist_review_coverage_snapshot(
    ctx: &impl ReviewData,
    review_id: &Id,
    diff_text: &str,
    reviewer_states: &[otto_core::domain::ReviewAgentState],
    scope_plan: Option<&otto_core::domain::ReviewScopePlan>,
    gen_cap_decisions: &[crate::scope_hygiene::GeneratedCapDecision],
) -> Result<ReviewCoverageSnapshot> {
    let settings = ctx.review_settings();
    // Preserve previously recorded generated-file cap decisions when a later
    // stage (such as summarizer completion) refreshes coverage with `&[]`.
    let carried_decisions;
    let effective_decisions = if gen_cap_decisions.is_empty() {
        carried_decisions = settings
            .get(&coverage_snapshot_key(review_id))
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value::<ReviewCoverageSnapshot>(v).ok())
            .map(|s| s.generated_cap_decisions)
            .unwrap_or_default();
        carried_decisions.as_slice()
    } else {
        gen_cap_decisions
    };
    let recovered = load_recovered_range_coverage(ctx, review_id).await;
    let snap = build_coverage_snapshot_with_recovered(
        review_id,
        diff_text,
        reviewer_states,
        scope_plan,
        effective_decisions,
        &recovered.covered_paths,
        std::collections::BTreeMap::new(),
        std::collections::BTreeMap::new(),
    );
    if let Ok(val) = serde_json::to_value(&snap) {
        let _ = settings.put(&coverage_snapshot_key(review_id), &val).await;
    }
    Ok(snap)
}

/// Load a review's coverage snapshot, recomputing from the stored diff,
/// completed targeted-resume recoveries, actual per-revision file line counts,
/// and live agent states so retries and resumptions always reflect the latest
/// outcomes (OT-15.02, OT-15.19, OT-15.20).
pub async fn load_or_build_review_coverage(
    ctx: &impl crate::delivery::DeliveryCtx,
    review: &otto_core::domain::Review,
) -> ReviewCoverageSnapshot {
    let settings = ctx.review_settings();
    let stored: Option<ReviewCoverageSnapshot> = settings
        .get(&coverage_snapshot_key(&review.id))
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok());
    let diff_text = ctx
        .review_runs()
        .get_diff(&review.id)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let reviewers = &review.agents[..review.agents.len().saturating_sub(1)];
    let gen_decisions = stored
        .as_ref()
        .map(|s| s.generated_cap_decisions.as_slice())
        .unwrap_or(&[]);
    let recovered = load_recovered_range_coverage(ctx, &review.id).await;
    let head_sha = crate::delivery::resolve_review_head_sha(ctx, review).await;
    let base_sha = review
        .scope_plan
        .as_ref()
        .map(|p| p.base_sha.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let rev_matches = match (recovered.pinned_revision.as_deref(), head_sha.as_deref()) {
        (Some(pin), Some(cur)) => {
            otto_git::causal_diff::sha_matches(pin, cur)
                || otto_git::causal_diff::sha_matches(cur, pin)
        }
        _ => true,
    };
    let effective_recovered = if rev_matches {
        recovered.covered_paths.as_slice()
    } else {
        &[]
    };

    // Measure actual per-revision line counts (never cap at the last diff hunk — OT-15.20).
    let (head_counts, base_counts) =
        if let Ok(repo) = ctx.review_git_store().get_repo(&review.repo_id).await {
            let parsed = crate::diff::parse_unified_diff(&diff_text);
            let text_paths: Vec<String> = parsed
                .files
                .iter()
                .filter(|f| !f.is_binary)
                .map(|f| f.path.clone())
                .collect();
            let hc = match head_sha.as_deref() {
                Some(h) => measure_revision_file_line_counts(&repo.path, h, &text_paths).await,
                None => std::collections::BTreeMap::new(),
            };
            let bc = match base_sha.as_deref() {
                Some(b) => measure_revision_file_line_counts(&repo.path, b, &text_paths).await,
                None => std::collections::BTreeMap::new(),
            };
            (hc, bc)
        } else {
            (
                std::collections::BTreeMap::new(),
                std::collections::BTreeMap::new(),
            )
        };

    let fresh = build_coverage_snapshot_with_recovered(
        &review.id,
        &diff_text,
        reviewers,
        review.scope_plan.as_ref(),
        gen_decisions,
        effective_recovered,
        head_counts,
        base_counts,
    );
    if diff_text.is_empty() {
        if let Some(prev) = stored {
            return prev;
        }
    }
    fresh
}

/// Build the targeted prompt addendum instructing a resumed reviewer to focus
/// on omitted/truncated diff ranges while preserving already-completed verdicts
/// (OT-15.02).
fn targeted_resume_prompt_addendum(omitted: &[OmittedRangeGap]) -> String {
    if omitted.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n\n## Targeted Resume — Unseen / Omitted Files & Ranges\n\
         Already-completed reviewers' verdicts are preserved. Focus on inspecting these omitted/unseen files and ranges on disk:\n",
    );
    for gap in omitted {
        use std::fmt::Write as _;
        let _ = writeln!(
            out,
            "- `{}` ({} omitted lines): {}",
            gap.path,
            gap.omitted_lines,
            gap.reasons.join("; ")
        );
    }
    out
}

/// Only the first target is launched by the host. Every target gets the same
/// omitted-range instructions in its durable prompt for subsequent retries.
pub struct ResumePlan {
    pub target_indices: Vec<usize>,
    pub targeted_omitted_paths: Vec<String>,
    pub preserved_completed_reviewers: Vec<String>,
}

/// Prepare a targeted retry after the host has authorized a settled review.
pub async fn prepare_gap_resume(
    ctx: &impl crate::delivery::DeliveryCtx,
    review: &otto_core::domain::Review,
) -> ResumePlan {
    let review_id = &review.id;
    let snap = load_or_build_review_coverage(ctx, review).await;
    let reviewers_len = review.agents.len().saturating_sub(1);
    let preserved_completed_reviewers: Vec<String> = review.agents[..reviewers_len]
        .iter()
        .filter(|a| a.status == "done" && !a.note.starts_with("partial"))
        .map(|a| a.name.clone())
        .collect();
    let targeted_omitted_paths: Vec<String> = snap
        .omitted_file_ranges
        .iter()
        .map(|g| g.path.clone())
        .collect();

    // Determine target reviewer indices: failed/partial reviewers, OR if all
    // reviewers completed but diff ranges were omitted, pick the first settled
    // reviewer to inspect the omitted files/ranges while keeping other rows intact.
    let mut target_indices = snap.failed_reviewer_indices.clone();
    if target_indices.is_empty() && !targeted_omitted_paths.is_empty() && reviewers_len > 0 {
        target_indices.push(0);
    }

    // Append targeted omitted-range focus instructions to each target reviewer's
    // durable prompt so retrying them covers the omitted lines/files without
    // discarding already-completed reviewers' findings.
    let addendum = targeted_resume_prompt_addendum(&snap.omitted_file_ranges);
    if !addendum.is_empty() {
        for &idx in &target_indices {
            if let Ok(Some(mut prompt)) = ctx.review_runs().get_agent_prompt(review_id, idx).await {
                if !prompt.contains("## Targeted Resume — Unseen / Omitted Files & Ranges") {
                    prompt.push_str(&addendum);
                    let _ = ctx
                        .review_runs()
                        .set_agent_prompt(review_id, idx, &prompt)
                        .await;
                }
            }
        }
    }

    ResumePlan {
        target_indices,
        targeted_omitted_paths,
        preserved_completed_reviewers,
    }
}
