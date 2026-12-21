//! Reviewer precision analytics, escaped-defect correlation, lens cost
//! efficiency, concise unresolved-only maintainer briefs, and recurring
//! component defect tracking across releases (OT-15.15, OT-15.16, OT-15.17,
//! OT-15.24, OT-15.25).

use std::collections::{BTreeMap, BTreeSet};

use otto_core::finding::FindingSeverity;
use otto_state::review_findings::{normalize_anchor_text, normalize_finding_path};
use serde::{Deserialize, Serialize};

use crate::clustering::{AnchoredFinding, DiffSide};
use crate::governance::path_matches_glob;
use crate::lineage::HumanDecision;

fn is_confirmed_true_positive(decision: HumanDecision) -> bool {
    matches!(decision, HumanDecision::Accepted | HumanDecision::Resolved)
}

fn is_false_positive(decision: HumanDecision) -> bool {
    matches!(decision, HumanDecision::Dismissed)
}

fn is_unresolved(decision: HumanDecision) -> bool {
    matches!(decision, HumanDecision::Open | HumanDecision::Accepted)
}

// ---------------------------------------------------------------------------
// OT-15.15 — Compare reviewer precision using adjudicated results
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewerPrecisionRow {
    pub reviewer: String,
    pub lens: String,
    pub true_positives: usize,
    pub false_positives: usize,
    pub waived_count: usize,
    pub unadjudicated_count: usize,
    /// `true_positives / (true_positives + false_positives)`, or `None` when
    /// no adjudicated TP/FP decisions exist yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<f64>,
}

/// Compute per-(reviewer, lens) precision strictly from adjudicated results
/// (`accepted`/`resolved` = TP, `dismissed` = FP, `wont_fix` = waived, `open` =
/// unadjudicated), sorted highest-precision first (OT-15.15).
pub fn compare_reviewer_precision(findings: &[AnchoredFinding]) -> Vec<ReviewerPrecisionRow> {
    let mut buckets: BTreeMap<(String, String), ReviewerPrecisionRow> = BTreeMap::new();
    for f in findings {
        let key = (f.reviewer.clone(), f.lens.clone());
        let row = buckets.entry(key).or_insert_with(|| ReviewerPrecisionRow {
            reviewer: f.reviewer.clone(),
            lens: f.lens.clone(),
            true_positives: 0,
            false_positives: 0,
            waived_count: 0,
            unadjudicated_count: 0,
            precision: None,
        });
        if is_confirmed_true_positive(f.decision) {
            row.true_positives += 1;
        } else if is_false_positive(f.decision) {
            row.false_positives += 1;
        } else if matches!(f.decision, HumanDecision::WontFix) {
            row.waived_count += 1;
        } else {
            row.unadjudicated_count += 1;
        }
    }

    let mut rows: Vec<ReviewerPrecisionRow> = buckets
        .into_values()
        .map(|mut r| {
            let denom = r.true_positives + r.false_positives;
            r.precision = if denom == 0 {
                None
            } else {
                Some(r.true_positives as f64 / denom as f64)
            };
            r
        })
        .collect();

    rows.sort_by(|a, b| {
        let a_prec = a.precision.unwrap_or(-1.0);
        let b_prec = b.precision.unwrap_or(-1.0);
        b_prec
            .total_cmp(&a_prec)
            .then(b.true_positives.cmp(&a.true_positives))
            .then(a.reviewer.cmp(&b.reviewer))
            .then(a.lens.cmp(&b.lens))
    });
    rows
}

// ---------------------------------------------------------------------------
// OT-15.16 — Track missed defects later traced to reviewed changes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedChangeRecord {
    pub review_id: String,
    pub revision: String,
    pub covered_paths: Vec<String>,
    #[serde(default)]
    pub omitted_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscapedDefect {
    pub defect_id: String,
    pub issue_ref: String,
    pub introduced_in_revision: String,
    pub path: String,
    pub line: u32,
    pub side: DiffSide,
    pub summary: String,
    pub severity: String,
    pub detected_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscapedDefectCause {
    MissedByCoveredReview,
    FileOmittedFromReview,
    PriorFindingDismissed,
    UnreviewedRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscapedDefectTrace {
    pub defect: EscapedDefect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traced_review_id: Option<String>,
    pub cause: EscapedDefectCause,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_finding_id: Option<String>,
}

/// Trace post-review escaped defects back to the review that inspected their
/// introducing revision and classify why each defect escaped (OT-15.16).
pub fn track_missed_defects(
    defects: &[EscapedDefect],
    reviews: &[ReviewedChangeRecord],
    findings: &[AnchoredFinding],
) -> Vec<EscapedDefectTrace> {
    defects
        .iter()
        .map(|d| {
            let norm_path = normalize_finding_path(&d.path);
            let matching_review = reviews
                .iter()
                .find(|r| r.revision.trim() == d.introduced_in_revision.trim());

            let matching_dismissed = findings.iter().find(|f| {
                f.revision.trim() == d.introduced_in_revision.trim()
                    && normalize_finding_path(&f.path) == norm_path
                    && f.side == d.side
                    && f.line.abs_diff(d.line) <= 5
                    && matches!(
                        f.decision,
                        HumanDecision::Dismissed | HumanDecision::WontFix
                    )
            });

            let (traced_review_id, cause, related_finding_id) = match matching_review {
                None => (None, EscapedDefectCause::UnreviewedRevision, None),
                Some(rev) => {
                    if let Some(dismissed) = matching_dismissed {
                        (
                            Some(rev.review_id.clone()),
                            EscapedDefectCause::PriorFindingDismissed,
                            Some(dismissed.id.clone()),
                        )
                    } else if rev
                        .omitted_paths
                        .iter()
                        .any(|p| normalize_finding_path(p) == norm_path)
                    {
                        (
                            Some(rev.review_id.clone()),
                            EscapedDefectCause::FileOmittedFromReview,
                            None,
                        )
                    } else {
                        (
                            Some(rev.review_id.clone()),
                            EscapedDefectCause::MissedByCoveredReview,
                            None,
                        )
                    }
                }
            };

            EscapedDefectTrace {
                defect: d.clone(),
                traced_review_id,
                cause,
                related_finding_id,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-15.17 — Show review cost per confirmed finding by lens
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LensRunCost {
    pub lens: String,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LensCostRow {
    pub lens: String,
    pub total_cost_usd: f64,
    pub total_tokens: u64,
    pub total_duration_ms: u64,
    pub confirmed_findings: usize,
    /// Total cost divided by confirmed findings, or `None` when 0 findings were confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_per_confirmed_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_confirmed: Option<u64>,
    pub zero_confirmed_warning: bool,
}

/// Compute review cost per confirmed (`accepted` / `resolved`) finding by lens
/// (OT-15.17). Lenses with 0 confirmed findings return `cost_per_confirmed_usd:
/// None` and `zero_confirmed_warning: true` rather than dividing by zero.
pub fn compute_lens_cost_per_confirmed(
    runs: &[LensRunCost],
    findings: &[AnchoredFinding],
) -> Vec<LensCostRow> {
    let mut by_lens: BTreeMap<String, LensCostRow> = BTreeMap::new();

    for run in runs {
        let row = by_lens
            .entry(run.lens.clone())
            .or_insert_with(|| LensCostRow {
                lens: run.lens.clone(),
                total_cost_usd: 0.0,
                total_tokens: 0,
                total_duration_ms: 0,
                confirmed_findings: 0,
                cost_per_confirmed_usd: None,
                tokens_per_confirmed: None,
                zero_confirmed_warning: false,
            });
        row.total_cost_usd += run.cost_usd.max(0.0);
        row.total_tokens = row
            .total_tokens
            .saturating_add(run.input_tokens)
            .saturating_add(run.output_tokens);
        row.total_duration_ms = row.total_duration_ms.saturating_add(run.duration_ms);
    }

    for f in findings {
        if is_confirmed_true_positive(f.decision) {
            let row = by_lens
                .entry(f.lens.clone())
                .or_insert_with(|| LensCostRow {
                    lens: f.lens.clone(),
                    total_cost_usd: 0.0,
                    total_tokens: 0,
                    total_duration_ms: 0,
                    confirmed_findings: 0,
                    cost_per_confirmed_usd: None,
                    tokens_per_confirmed: None,
                    zero_confirmed_warning: false,
                });
            row.confirmed_findings += 1;
        }
    }

    let mut rows: Vec<LensCostRow> = by_lens
        .into_values()
        .map(|mut r| {
            if r.confirmed_findings == 0 {
                r.cost_per_confirmed_usd = None;
                r.tokens_per_confirmed = None;
                r.zero_confirmed_warning = r.total_cost_usd > 0.0 || r.total_tokens > 0;
            } else {
                r.cost_per_confirmed_usd = Some(r.total_cost_usd / r.confirmed_findings as f64);
                r.tokens_per_confirmed = Some(r.total_tokens / r.confirmed_findings as u64);
                r.zero_confirmed_warning = false;
            }
            r
        })
        .collect();

    rows.sort_by(|a, b| {
        let a_cost = a.cost_per_confirmed_usd.unwrap_or(f64::INFINITY);
        let b_cost = b.cost_per_confirmed_usd.unwrap_or(f64::INFINITY);
        a_cost.total_cmp(&b_cost).then(a.lens.cmp(&b.lens))
    });
    rows
}

// ---------------------------------------------------------------------------
// OT-15.24 — Export a concise unresolved-only brief for maintainers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedBriefItem {
    pub finding_id: String,
    pub severity: String,
    pub path: String,
    pub line: u32,
    pub side: DiffSide,
    pub revision: String,
    pub decision: HumanDecision,
    pub lens: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedBrief {
    pub title: String,
    pub reviewed_revision: String,
    pub total_findings: usize,
    pub omitted_resolved_count: usize,
    pub items: Vec<UnresolvedBriefItem>,
    pub markdown: String,
}

fn severity_sort_rank(sev: &str) -> u8 {
    match FindingSeverity::normalize(sev) {
        FindingSeverity::Critical => 0,
        FindingSeverity::High => 1,
        FindingSeverity::Medium => 2,
        FindingSeverity::Low => 3,
        FindingSeverity::Info => 4,
    }
}

/// Export a concise unresolved-only brief for maintainers (OT-15.24).
/// Excludes `resolved`, `dismissed`, and `wont_fix` findings and retains each
/// unresolved item's exact `revision`, `side`, and `decision`.
pub fn export_unresolved_brief(
    title: impl Into<String>,
    reviewed_revision: impl Into<String>,
    findings: &[AnchoredFinding],
) -> UnresolvedBrief {
    let title = title.into();
    let reviewed_revision = reviewed_revision.into();

    let mut items: Vec<UnresolvedBriefItem> = findings
        .iter()
        .filter(|f| is_unresolved(f.decision))
        .map(|f| UnresolvedBriefItem {
            finding_id: f.id.clone(),
            severity: FindingSeverity::normalize(&f.severity).as_str().to_string(),
            path: normalize_finding_path(&f.path).to_string(),
            line: f.line,
            side: f.side,
            revision: f.revision.clone(),
            decision: f.decision,
            lens: f.lens.clone(),
            summary: if !f.title.trim().is_empty() {
                f.title.trim().to_string()
            } else {
                f.body.lines().next().unwrap_or("").trim().to_string()
            },
        })
        .collect();

    items.sort_by(|a, b| {
        severity_sort_rank(&a.severity)
            .cmp(&severity_sort_rank(&b.severity))
            .then(a.path.cmp(&b.path))
            .then(a.line.cmp(&b.line))
            .then(a.side.cmp(&b.side))
            .then(a.finding_id.cmp(&b.finding_id))
    });

    let omitted_resolved_count = findings.len().saturating_sub(items.len());
    let mut md = format!(
        "# {title}\n\nReviewed revision: `{reviewed_revision}` · {} unresolved ({omitted_resolved_count} resolved/dismissed omitted)\n",
        items.len()
    );
    if items.is_empty() {
        md.push_str("\nNo unresolved findings.\n");
    } else {
        md.push('\n');
        for item in &items {
            md.push_str(&format!(
                "- **[{}]** `{}:{}` ({} side · rev `{}` · `{}` · {}) — {}\n",
                item.severity,
                item.path,
                item.line,
                item.side.as_str(),
                item.revision,
                item.decision.as_str(),
                item.lens,
                item.summary
            ));
        }
    }

    UnresolvedBrief {
        title,
        reviewed_revision,
        total_findings: findings.len(),
        omitted_resolved_count,
        items,
        markdown: md,
    }
}

// ---------------------------------------------------------------------------
// OT-15.25 — Surface recurring defects by component across releases
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentRule {
    pub component: String,
    pub path_glob: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseFindingRecord {
    pub release: String,
    pub finding: AnchoredFinding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefectTrend {
    Increasing,
    Stable,
    Decreasing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurringComponentDefect {
    pub component: String,
    pub defect_signature: String,
    pub distinct_releases: Vec<String>,
    pub total_occurrences: usize,
    pub trend: DefectTrend,
    pub findings: Vec<AnchoredFinding>,
}

fn infer_component(path: &str, rules: &[ComponentRule]) -> String {
    let norm = normalize_finding_path(path);
    for rule in rules {
        if path_matches_glob(norm, &rule.path_glob) {
            return rule.component.clone();
        }
    }
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 && matches!(parts[0], "crates" | "src" | "packages" | "services") {
        parts[1].to_string()
    } else if let Some(&first) = parts.first() {
        first.to_string()
    } else {
        "root".to_string()
    }
}

/// Surface defects that recur in the same component across 2+ releases
/// (OT-15.25), preserving every underlying finding's `revision`, `side`, and
/// `decision`.
pub fn surface_recurring_component_defects(
    records: &[ReleaseFindingRecord],
    release_order: &[String],
    component_rules: &[ComponentRule],
) -> Vec<RecurringComponentDefect> {
    let release_rank: BTreeMap<&str, usize> = release_order
        .iter()
        .enumerate()
        .map(|(i, r)| (r.as_str(), i))
        .collect();

    let mut groups: BTreeMap<(String, String), Vec<&ReleaseFindingRecord>> = BTreeMap::new();
    for rec in records {
        let component = infer_component(&rec.finding.path, component_rules);
        let sig = normalize_anchor_text(&rec.finding.trigger_condition);
        groups.entry((component, sig)).or_default().push(rec);
    }

    let mut out = Vec::new();
    for ((component, defect_signature), entries) in groups {
        let mut by_release: BTreeMap<String, usize> = BTreeMap::new();
        for e in &entries {
            *by_release.entry(e.release.clone()).or_insert(0) += 1;
        }
        if by_release.len() < 2 {
            continue;
        }

        let mut distinct_releases: Vec<String> = by_release.keys().cloned().collect();
        distinct_releases.sort_by(|a, b| {
            let ra = release_rank.get(a.as_str()).copied().unwrap_or(usize::MAX);
            let rb = release_rank.get(b.as_str()).copied().unwrap_or(usize::MAX);
            ra.cmp(&rb).then(a.cmp(b))
        });

        let first_count = by_release
            .get(distinct_releases.first().map(String::as_str).unwrap_or(""))
            .copied()
            .unwrap_or(0);
        let last_count = by_release
            .get(distinct_releases.last().map(String::as_str).unwrap_or(""))
            .copied()
            .unwrap_or(0);
        let trend = if last_count > first_count {
            DefectTrend::Increasing
        } else if last_count < first_count {
            DefectTrend::Decreasing
        } else {
            DefectTrend::Stable
        };

        let mut seen_ids = BTreeSet::new();
        let findings: Vec<AnchoredFinding> = entries
            .iter()
            .filter(|e| seen_ids.insert(e.finding.id.clone()))
            .map(|e| e.finding.clone())
            .collect();

        out.push(RecurringComponentDefect {
            component,
            defect_signature,
            distinct_releases,
            total_occurrences: entries.len(),
            trend,
            findings,
        });
    }

    out.sort_by(|a, b| {
        b.distinct_releases
            .len()
            .cmp(&a.distinct_releases.len())
            .then(b.total_occurrences.cmp(&a.total_occurrences))
            .then(a.component.cmp(&b.component))
            .then(a.defect_signature.cmp(&b.defect_signature))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (AnchoredFinding, AnchoredFinding) {
        let old_f = AnchoredFinding {
            id: "f-old".to_string(),
            path: "src/billing/invoice.rs".to_string(),
            line: 77,
            line_end: Some(77),
            revision: "rev-rel-1".to_string(),
            side: DiffSide::Old,
            decision: HumanDecision::Dismissed,
            severity: "medium".to_string(),
            lens: "correctness".to_string(),
            reviewer: "claude".to_string(),
            reported_at: "2026-11-01T10:00:00Z".to_string(),
            report_seq: 1,
            trigger_condition: "rounding drift on tax split".to_string(),
            title: "Old tax rounding".to_string(),
            body: "Old tax rounding mismatch".to_string(),
            source_claim_id: None,
            recovery_reason: None,
            split_from_group_id: None,
        };
        let new_f = AnchoredFinding {
            id: "f-new".to_string(),
            path: "src/billing/invoice.rs".to_string(),
            line: 77,
            line_end: Some(77),
            revision: "rev-rel-2".to_string(),
            side: DiffSide::New,
            decision: HumanDecision::Accepted,
            severity: "high".to_string(),
            lens: "security".to_string(),
            reviewer: "codex".to_string(),
            reported_at: "2026-12-01T10:00:00Z".to_string(),
            report_seq: 2,
            trigger_condition: "rounding drift on tax split".to_string(),
            title: "New tax rounding".to_string(),
            body: "New tax rounding mismatch".to_string(),
            source_claim_id: None,
            recovery_reason: None,
            split_from_group_id: None,
        };
        (old_f, new_f)
    }

    fn roundtrip<T: Serialize + for<'de> Deserialize<'de>>(value: &T) -> T {
        let json = serde_json::to_string(value).expect("serialize");
        serde_json::from_str(&json).expect("deserialize")
    }

    #[test]
    fn ot_15_15_16_17_24_25_analytics_brief_and_recurring_defects() {
        let (old_f, new_f) = pair();

        // OT-15.15: Precision comparison
        let precision = compare_reviewer_precision(&[old_f.clone(), new_f.clone()]);
        let refreshed_prec = roundtrip(&precision);
        assert_eq!(refreshed_prec.len(), 2);
        assert_eq!(refreshed_prec[0].reviewer, "codex");
        assert_eq!(refreshed_prec[0].precision, Some(1.0));
        assert_eq!(refreshed_prec[1].reviewer, "claude");
        assert_eq!(refreshed_prec[1].precision, Some(0.0));

        // OT-15.16: Track missed defects
        let traces = track_missed_defects(
            &[
                EscapedDefect {
                    defect_id: "esc-1".to_string(),
                    issue_ref: "INC-401".to_string(),
                    introduced_in_revision: "rev-rel-1".to_string(),
                    path: "src/billing/invoice.rs".to_string(),
                    line: 77,
                    side: DiffSide::Old,
                    summary: "Tax rounding mismatch in prod".to_string(),
                    severity: "high".to_string(),
                    detected_at: "2026-12-10T08:00:00Z".to_string(),
                },
                EscapedDefect {
                    defect_id: "esc-2".to_string(),
                    issue_ref: "INC-402".to_string(),
                    introduced_in_revision: "rev-rel-2".to_string(),
                    path: "src/billing/invoice.rs".to_string(),
                    line: 120,
                    side: DiffSide::New,
                    summary: "Negative discount overflow".to_string(),
                    severity: "critical".to_string(),
                    detected_at: "2026-12-15T08:00:00Z".to_string(),
                },
            ],
            &[
                ReviewedChangeRecord {
                    review_id: "rev-1".to_string(),
                    revision: "rev-rel-1".to_string(),
                    covered_paths: vec!["src/billing/invoice.rs".to_string()],
                    omitted_paths: vec![],
                },
                ReviewedChangeRecord {
                    review_id: "rev-2".to_string(),
                    revision: "rev-rel-2".to_string(),
                    covered_paths: vec!["src/billing/invoice.rs".to_string()],
                    omitted_paths: vec![],
                },
            ],
            &[old_f.clone(), new_f.clone()],
        );
        let refreshed_traces = roundtrip(&traces);
        assert_eq!(
            refreshed_traces[0].cause,
            EscapedDefectCause::PriorFindingDismissed
        );
        assert_eq!(
            refreshed_traces[0].related_finding_id.as_deref(),
            Some("f-old")
        );
        assert_eq!(
            refreshed_traces[1].cause,
            EscapedDefectCause::MissedByCoveredReview
        );

        // OT-15.17: Cost per confirmed finding by lens
        let cost = compute_lens_cost_per_confirmed(
            &[
                LensRunCost {
                    lens: "security".to_string(),
                    cost_usd: 0.42,
                    input_tokens: 10_000,
                    output_tokens: 2_000,
                    duration_ms: 4_500,
                },
                LensRunCost {
                    lens: "correctness".to_string(),
                    cost_usd: 0.35,
                    input_tokens: 8_000,
                    output_tokens: 1_500,
                    duration_ms: 3_200,
                },
            ],
            &[old_f.clone(), new_f.clone()],
        );
        let refreshed_cost = roundtrip(&cost);
        assert_eq!(refreshed_cost[0].lens, "security");
        assert_eq!(refreshed_cost[0].confirmed_findings, 1);
        assert_eq!(refreshed_cost[0].cost_per_confirmed_usd, Some(0.42));
        assert_eq!(refreshed_cost[1].lens, "correctness");
        assert_eq!(refreshed_cost[1].confirmed_findings, 0);
        assert!(refreshed_cost[1].cost_per_confirmed_usd.is_none());
        assert!(refreshed_cost[1].zero_confirmed_warning);

        // OT-15.24: Concise unresolved-only brief
        let brief = export_unresolved_brief(
            "Billing PR #88",
            "rev-rel-2",
            &[old_f.clone(), new_f.clone()],
        );
        let refreshed_brief = roundtrip(&brief);
        assert_eq!(refreshed_brief.items.len(), 1);
        assert_eq!(refreshed_brief.omitted_resolved_count, 1);
        assert_eq!(refreshed_brief.items[0].finding_id, "f-new");
        assert_eq!(refreshed_brief.items[0].side, DiffSide::New);
        assert_eq!(refreshed_brief.items[0].revision, "rev-rel-2");
        assert_eq!(refreshed_brief.items[0].decision, HumanDecision::Accepted);
        assert!(refreshed_brief.markdown.contains("new side"));
        assert!(!refreshed_brief.markdown.contains("Old tax rounding"));

        // OT-15.25: Recurring defects by component across releases
        let recurring = surface_recurring_component_defects(
            &[
                ReleaseFindingRecord {
                    release: "v1.1".to_string(),
                    finding: old_f.clone(),
                },
                ReleaseFindingRecord {
                    release: "v1.2".to_string(),
                    finding: new_f.clone(),
                },
            ],
            &["v1.1".to_string(), "v1.2".to_string()],
            &[ComponentRule {
                component: "billing".to_string(),
                path_glob: "src/billing/**".to_string(),
            }],
        );
        let refreshed_rec = roundtrip(&recurring);
        assert_eq!(refreshed_rec.len(), 1);
        assert_eq!(refreshed_rec[0].component, "billing");
        assert_eq!(refreshed_rec[0].distinct_releases, vec!["v1.1", "v1.2"]);
        assert_eq!(refreshed_rec[0].findings.len(), 2);
        assert_eq!(refreshed_rec[0].findings[0].side, DiffSide::Old);
        assert_eq!(refreshed_rec[0].findings[0].revision, "rev-rel-1");
        assert_eq!(
            refreshed_rec[0].findings[0].decision,
            HumanDecision::Dismissed
        );
        assert_eq!(refreshed_rec[0].findings[1].side, DiffSide::New);
        assert_eq!(refreshed_rec[0].findings[1].revision, "rev-rel-2");
        assert_eq!(
            refreshed_rec[0].findings[1].decision,
            HumanDecision::Accepted
        );
    }
}
