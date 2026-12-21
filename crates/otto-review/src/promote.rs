//! Promoting a summarized draft comment into a tracked workflow Finding (the
//! board and Proof Pack read these): the stable fingerprint, the line span
//! and the `created` audit event that links the originating comment.

use otto_core::Id;

/// Where a finding lands: `(review_id, workspace_id, repo_id, pr_number,
/// repo_path)`. The checked-out line alone cannot identify a cause.
pub type FindingAt<'a> = (&'a Id, &'a str, &'a Id, u64, &'a str);

/// Promote one draft comment into a tracked workflow Finding (created →
/// audit event linking the comment). Returns its fingerprint.
pub async fn promote_finding(
    (findings, events): (
        &otto_state::ReviewFindingsRepo,
        &otto_state::FindingEventsRepo,
    ),
    (review_id, workspace_id, repo_id, pr_number, _repo_path): FindingAt<'_>,
    c: &crate::engine::DraftComment,
    comment_id: &Id,
    seen_fingerprints: &[String],
    prior: Option<&otto_core::finding::Finding>,
) -> otto_core::Result<String> {
    // PR #0 is the local-review sentinel, separate from every numbered PR.
    let pr_opt = if pr_number == 0 {
        None
    } else {
        Some(pr_number)
    };
    // Derive the enriched fields from the comment when the summarizer didn't
    // emit them (back-compat; §15.9).
    let title = c
        .title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| c.body.lines().next().unwrap_or("").trim().to_string());
    let evidence = c
        .evidence
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| c.body.clone());
    let reasoning = c.reasoning.clone().unwrap_or_default();
    // A line identifies a place, not a defect. An explicit, verified
    // prior source id is the evidence for a reworded or moved claim.
    // Otherwise match the cause and remedy, independent of line and title.
    let fix = c.suggested_fix.as_deref().unwrap_or("");
    let mut identity = String::with_capacity(6 + c.body.len() + 1 + fix.len());
    identity.push_str("claim:");
    let mut first = true;
    for w in c.body.split_whitespace() {
        if !first {
            identity.push(' ');
        }
        first = false;
        identity.push_str(w);
    }
    identity.push('\0');
    first = true;
    for w in fix.split_whitespace() {
        if !first {
            identity.push(' ');
        }
        first = false;
        identity.push_str(w);
    }
    let fingerprint = |key: &str| {
        otto_state::review_findings::compute_finding_fingerprint(
            repo_id,
            pr_number,
            c.path.as_deref(),
            c.category.as_deref(),
            key,
        )
    };
    let mut fp = prior
        .filter(|f| {
            f.repo_id == *repo_id
                && f.workspace_id == workspace_id
                && f.pr_number == pr_opt
                && !seen_fingerprints.contains(&f.fingerprint)
        })
        .map(|f| f.fingerprint.clone())
        .unwrap_or_else(|| fingerprint(&identity));
    if seen_fingerprints.contains(&fp) {
        fp = fingerprint(&format!(
            "{identity}\0{}\0{:?}\0{}",
            evidence,
            c.line,
            seen_fingerprints.len()
        ));
    }
    // Anchor the finding to a sane (line, line_end) span — an end without a
    // start, or an inverted/degenerate range, collapses appropriately.
    let (line, line_end) = otto_core::finding::normalize_line_range(c.line, c.line_end);
    let nf = otto_state::NewFinding {
        review_id,
        workspace_id,
        repo_id,
        pr_number: pr_opt,
        path: c.path.as_deref(),
        line: line.map(|l| l as i64),
        line_end: line_end.map(|l| l as i64),
        severity: &c.severity,
        category: c.category.as_deref(),
        title: &title,
        body: &c.body,
        evidence: &evidence,
        agent_reasoning_summary: &reasoning,
        suggested_fix: c.suggested_fix.as_deref(),
        produced_by_agent: Some("review"),
        reviewer: "review",
        fingerprint: &fp,
        run_id: review_id,
    };
    let (f, created) = findings.record(&nf, None, Some(comment_id)).await?;
    if created {
        events
            .append(
                &f.id,
                &f.workspace_id,
                "created",
                "review",
                None,
                Some("open"),
                serde_json::json!({ "comment_id": comment_id }),
            )
            .await?;
    }
    Ok(fp)
}
