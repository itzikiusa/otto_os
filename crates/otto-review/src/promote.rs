//! Promoting a summarized draft comment into a tracked workflow Finding (the
//! board and Proof Pack read these): the stable fingerprint, the line span
//! and the `created` audit event that links the originating comment.

use otto_core::finding::Finding;
use otto_core::Id;
use otto_state::review_findings::normalize_finding_path;

/// Where a finding lands: `(review_id, workspace_id, repo_id, pr_number,
/// repo_path)`. The checked-out line alone cannot identify a cause.
pub type FindingAt<'a> = (&'a Id, &'a str, &'a Id, u64, &'a str);

fn normalize_claim_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut first = true;
    for w in raw.split_whitespace() {
        if !first {
            out.push(' ');
        }
        first = false;
        out.push_str(w);
    }
    out
}

/// Match a lineage-carried-over or reopened prior finding in `scope_findings`
/// when the verifier did not supply an explicit prior source id (OT-15.01).
/// Matches on normalized path (post-rename) plus identical normalized claim
/// body (and compatible category when both specify one), excluding fingerprints
/// already claimed in this promotion pass.
pub fn match_carried_over_prior<'a>(
    scope_findings: &'a [Finding],
    c: &crate::engine::DraftComment,
    seen_fingerprints: &[String],
) -> Option<&'a Finding> {
    let draft_path = c
        .path
        .as_deref()
        .map(normalize_finding_path)
        .filter(|p| !p.is_empty())?;
    let draft_body = normalize_claim_text(&c.body);
    if draft_body.is_empty() {
        return None;
    }
    let draft_cat = c
        .category
        .as_deref()
        .or(c.source_lens.as_deref())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    scope_findings.iter().find(|f| {
        if seen_fingerprints.contains(&f.fingerprint) {
            return false;
        }
        let f_path = f.path.as_deref().map(normalize_finding_path).unwrap_or("");
        if f_path != draft_path {
            return false;
        }
        if normalize_claim_text(&f.body) != draft_body {
            return false;
        }
        if let (Some(dc), Some(fc)) = (
            draft_cat.as_deref(),
            f.category
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty()),
        ) {
            if dc != fc {
                return false;
            }
        }
        true
    })
}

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
    // prior source id (or lineage-carried-over match) is the evidence for a
    // reworded or moved claim. Otherwise match the cause and remedy,
    // independent of line and title.
    let fix = c.suggested_fix.as_deref().unwrap_or("");
    let mut identity = String::with_capacity(6 + c.body.len() + 1 + fix.len());
    identity.push_str("claim:");
    identity.push_str(&normalize_claim_text(&c.body));
    identity.push('\0');
    identity.push_str(&normalize_claim_text(fix));
    let category = c
        .category
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| c.source_lens.as_deref().filter(|s| !s.trim().is_empty()));
    let fingerprint = |key: &str| {
        otto_state::review_findings::compute_finding_fingerprint(
            repo_id,
            pr_number,
            c.path.as_deref(),
            category,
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
    // Preserve real originating reviewer and lens from the underlying claims
    // rather than flattening every promoted finding to generic `"review"`
    // (OT-15.06, OT-15.15).
    let produced_by = c
        .produced_by_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("review");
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
        category,
        title: &title,
        body: &c.body,
        evidence: &evidence,
        agent_reasoning_summary: &reasoning,
        suggested_fix: c.suggested_fix.as_deref(),
        produced_by_agent: Some(produced_by),
        reviewer: produced_by,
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
                produced_by,
                None,
                Some("open"),
                serde_json::json!({
                    "comment_id": comment_id,
                    "produced_by_agent": produced_by,
                    "source_lens": c.source_lens.as_deref().or(category),
                    "report_order": c.report_order,
                    "reported_at": c.reported_at,
                    "source_ids": c.source_ids,
                    "diff_side": c.diff_side,
                    "reviewed_revision": c.reviewed_revision,
                    "trigger_condition": c.trigger_condition,
                }),
            )
            .await?;
    }
    Ok(fp)
}
