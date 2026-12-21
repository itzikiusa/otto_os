//! Deterministic summarizer FALLBACK for the multi-agent review engine.
//!
//! When the claude summarizer can't run (CLI missing, spawn failure), the
//! review used to degrade to raw concatenation of per-agent findings — no
//! dedupe, no ranking, no cap. This module is the Rust-side floor under that
//! degradation: it merges the per-agent batches deterministically and emits
//! JSON in the exact shape the summarizer would have produced, so the rest of
//! the pipeline (parse → comments → tracked findings → merge-readiness) is
//! untouched. It is strictly a floor — never a replacement for the claude
//! summarizer, which still owns the quality path.

use otto_core::domain::ReviewFinding;
use otto_core::finding::FindingSeverity;
use otto_state::review_findings::fallback_dedupe_key;

use crate::engine::DraftComment;

// No cap. This mirrored the summarizer's old "at most 20 items" rule, which
// has been removed — a fixed ceiling silently discarded real defects on large
// PRs, and because the ranking is severity-first the survivors were ALL bugs,
// so the output looked like a clean high-severity list rather than a truncated
// one. Keep the ordering (it decides what a reader sees first); drop the
// truncation. Dedupe still bounds the list to distinct findings.

/// Per-claim provenance preserved across fallback and omitted-claim recovery
/// so opposite sides (`old` vs `new`) or distinct revisions of the same line
/// never collapse (OT-15.06, OT-15.15, OT-15.21).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FallbackClaimContext {
    pub source_id: Option<String>,
    pub reviewer: Option<String>,
    pub lens: Option<String>,
    pub report_order: Option<u32>,
    pub reported_at: Option<String>,
    pub diff_side: Option<String>,
    pub reviewed_revision: Option<String>,
    pub disposition: Option<String>,
    pub trigger_condition: Option<String>,
}

/// Extract an optional explicit diff-side tag (`old` | `new`) from finding text/lens
/// when no structured side context was supplied.
pub(crate) fn infer_diff_side(lens: Option<&str>, body: &str) -> Option<String> {
    let check = |raw: &str| -> Option<String> {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("[side:old]")
            || lower.contains("side=old")
            || lower.contains("(old side)")
            || lower.contains("(left)")
        {
            Some("old".to_string())
        } else if lower.contains("[side:new]")
            || lower.contains("side=new")
            || lower.contains("(new side)")
            || lower.contains("(right)")
        {
            Some("new".to_string())
        } else {
            None
        }
    };
    lens.and_then(check).or_else(|| check(body))
}

/// Extract an optional explicit revision tag (`[rev:<sha>]` / `rev=<sha>`) when present.
pub(crate) fn infer_reviewed_revision(lens: Option<&str>, body: &str) -> Option<String> {
    let extract = |raw: &str| -> Option<String> {
        for prefix in ["[rev:", "rev="] {
            if let Some(pos) = raw.find(prefix) {
                let rest = &raw[pos + prefix.len()..];
                let token: String = rest
                    .chars()
                    .take_while(|c| {
                        c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.'
                    })
                    .collect();
                if !token.is_empty() {
                    return Some(token);
                }
            }
        }
        None
    };
    lens.and_then(extract).or_else(|| extract(body))
}

/// One merged finding, pre-serialization (summarizer output shape).
#[derive(serde::Serialize)]
struct MergedFinding {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    source_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disposition: Option<String>,
    path: Option<String>,
    line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_end: Option<u32>,
    severity: String,
    category: Option<String>,
    title: String,
    body: String,
    evidence: String,
    reasoning: String,
    suggested_fix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    produced_by_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_lens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    report_order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff_side: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewed_revision: Option<String>,
}

fn sev_rank(s: &str) -> u8 {
    match FindingSeverity::normalize(s) {
        FindingSeverity::Critical => 0,
        FindingSeverity::High => 1,
        FindingSeverity::Medium => 2,
        FindingSeverity::Low => 3,
        FindingSeverity::Info => 4,
    }
}

/// Recover omitted raw claims into standalone [`DraftComment`]s while strictly
/// preserving each claim's `source_ids`, `produced_by_agent`, `source_lens`,
/// `report_order`, `reported_at`, `diff_side`, `reviewed_revision`, and
/// `disposition` (OT-15.21).
///
/// Opposite diff sides (`old` vs `new`), different revisions, or claims with
/// ambiguous side/revision identity at the same `(path, line)` with identical
/// plain body text are NEVER collapsed into one draft.
pub fn recover_omitted_claims(
    omitted: &[(ReviewFinding, FallbackClaimContext)],
    why: &str,
) -> Vec<DraftComment> {
    recover_omitted_claims_inner(omitted, why, true)
}

fn is_earlier_report(candidate: &FallbackClaimContext, current: &FallbackClaimContext) -> bool {
    match (
        candidate.reported_at.as_deref(),
        current.reported_at.as_deref(),
    ) {
        (Some(a), Some(b)) if a != b => return a < b,
        _ => {}
    }
    match (candidate.report_order, current.report_order) {
        (Some(a), Some(b)) => a < b,
        (Some(_), None) => true,
        _ => false,
    }
}

fn recover_omitted_claims_inner(
    omitted: &[(ReviewFinding, FallbackClaimContext)],
    why: &str,
    preserve_ambiguous_ids: bool,
) -> Vec<DraftComment> {
    struct Slot {
        finding: ReviewFinding,
        ctx: FallbackClaimContext,
        source_ids: Vec<String>,
        rank: u8,
        agreement: usize,
        order: usize,
    }

    let mut slots: Vec<Slot> = Vec::with_capacity(omitted.len());
    let mut by_key: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(omitted.len());

    for (f, raw_ctx) in omitted {
        let mut ctx = raw_ctx.clone();
        if ctx.diff_side.is_none() {
            ctx.diff_side = infer_diff_side(f.lens.as_deref(), &f.body);
        }
        if ctx.reviewed_revision.is_none() {
            ctx.reviewed_revision = infer_reviewed_revision(f.lens.as_deref(), &f.body);
        }
        if ctx.lens.is_none() {
            ctx.lens = f.lens.clone();
        }
        let base_key = fallback_dedupe_key(f.path.as_deref(), f.line, &f.body);
        let side_part = ctx.diff_side.as_deref().unwrap_or("");
        let rev_part = ctx.reviewed_revision.as_deref().unwrap_or("");
        // Include side & revision in the dedupe key so opposite sides of the
        // same changed line never collapse into one recovered finding. When
        // recovering omitted claims whose side or revision identity is missing
        // (ambiguous), preserve each distinct source_id separately so plain
        // same-text opposite-side claims never collide (OT-15.21).
        let ambiguous_id = if preserve_ambiguous_ids
            && (ctx.diff_side.is_none() || ctx.reviewed_revision.is_none())
        {
            ctx.source_id.as_deref().unwrap_or("")
        } else {
            ""
        };
        let key = format!("{base_key}\0side:{side_part}\0rev:{rev_part}\0ambig:{ambiguous_id}");

        match by_key.get(&key) {
            Some(&i) => {
                slots[i].agreement += 1;
                if let Some(sid) = ctx.source_id.as_ref() {
                    if !slots[i].source_ids.contains(sid) {
                        slots[i].source_ids.push(sid.clone());
                    }
                }
                // Preserve earliest reporter for first-finder attribution (OT-15.06).
                if is_earlier_report(&ctx, &slots[i].ctx) {
                    if ctx.reported_at.is_some() {
                        slots[i].ctx.reported_at = ctx.reported_at.clone();
                    }
                    if ctx.report_order.is_some() {
                        slots[i].ctx.report_order = ctx.report_order;
                    }
                    if ctx.reviewer.is_some() {
                        slots[i].ctx.reviewer = ctx.reviewer.clone();
                    }
                    if ctx.lens.is_some() {
                        slots[i].ctx.lens = ctx.lens.clone();
                    }
                }
                let rank = sev_rank(&f.severity);
                if rank < slots[i].rank {
                    slots[i].rank = rank;
                    slots[i].finding = f.clone();
                }
            }
            None => {
                by_key.insert(key, slots.len());
                let source_ids = ctx.source_id.clone().into_iter().collect();
                slots.push(Slot {
                    finding: f.clone(),
                    ctx,
                    source_ids,
                    rank: sev_rank(&f.severity),
                    agreement: 1,
                    order: slots.len(),
                });
            }
        }
    }

    slots.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then(b.agreement.cmp(&a.agreement))
            .then(a.finding.path.cmp(&b.finding.path))
            .then(a.finding.line.cmp(&b.finding.line))
            .then(a.ctx.diff_side.cmp(&b.ctx.diff_side))
            .then(a.ctx.reviewed_revision.cmp(&b.ctx.reviewed_revision))
            .then(a.order.cmp(&b.order))
    });

    slots
        .into_iter()
        .map(|s| {
            let f = s.finding;
            let title: String = f
                .body
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(120)
                .collect();
            let reporter_note = format!(
                "deterministic fallback — reported by {} agent{}",
                s.agreement,
                if s.agreement == 1 { "" } else { "s" }
            );
            let reasoning = if why.trim().is_empty() {
                reporter_note
            } else {
                format!("unverified: {why} ({reporter_note})")
            };
            DraftComment {
                source_ids: s.source_ids,
                disposition: Some(
                    s.ctx
                        .disposition
                        .unwrap_or_else(|| crate::verification::UNVERIFIED.to_string()),
                ),
                path: f.path,
                line: f.line,
                line_end: f.line_end,
                severity: f.severity,
                category: s.ctx.lens.clone().or(f.lens.clone()),
                title: Some(title),
                evidence: Some(f.body.clone()),
                body: f.body,
                reasoning: Some(reasoning),
                suggested_fix: None,
                produced_by_agent: s.ctx.reviewer,
                source_lens: s.ctx.lens.or(f.lens),
                report_order: s.ctx.report_order,
                reported_at: s.ctx.reported_at,
                diff_side: s.ctx.diff_side,
                reviewed_revision: s.ctx.reviewed_revision,
                trigger_condition: s.ctx.trigger_condition,
                reproducible_evidence: None,
                counter_evidence: None,
            }
        })
        .collect()
}

/// Dedupe + rank the per-agent finding batches into the summarizer's JSON
/// output shape. Deterministic: same input → same output, always.
///
/// - **Dedupe** by [`fallback_dedupe_key`] plus explicit diff-side and revision
///   identity (so opposite sides of the same line never collapse); the
///   highest-severity representative wins and the agreement count is recorded
///   in `reasoning`.
/// - **Rank** by normalized severity (blockers first), then cross-agent
///   agreement (more agents = higher confidence), then `(path, line, side)` for
///   a stable total order.
pub fn deterministic_summary(batches: &[Vec<ReviewFinding>]) -> String {
    let items: Vec<(ReviewFinding, FallbackClaimContext)> = batches
        .iter()
        .enumerate()
        .flat_map(|(b, batch)| {
            batch.iter().enumerate().map(move |(j, f)| {
                (
                    f.clone(),
                    FallbackClaimContext {
                        source_id: Some(crate::engine::raw_claim_id(b, j)),
                        reviewer: None,
                        lens: f.lens.clone(),
                        report_order: Some((b * 1000 + j) as u32),
                        reported_at: None,
                        diff_side: infer_diff_side(f.lens.as_deref(), &f.body),
                        reviewed_revision: infer_reviewed_revision(f.lens.as_deref(), &f.body),
                        disposition: None,
                        trigger_condition: None,
                    },
                )
            })
        })
        .collect();

    let recovered = recover_omitted_claims_inner(&items, "", false);
    let merged: Vec<MergedFinding> = recovered
        .into_iter()
        .map(|d| MergedFinding {
            source_ids: d.source_ids,
            disposition: None,
            path: d.path,
            line: d.line,
            line_end: d.line_end,
            severity: d.severity,
            category: d.source_lens.clone(),
            title: d.title.unwrap_or_default(),
            evidence: d.evidence.unwrap_or_else(|| d.body.clone()),
            body: d.body,
            reasoning: d.reasoning.unwrap_or_default(),
            suggested_fix: d.suggested_fix,
            produced_by_agent: d.produced_by_agent,
            source_lens: d.source_lens,
            report_order: d.report_order,
            diff_side: d.diff_side,
            reviewed_revision: d.reviewed_revision,
        })
        .collect();
    serde_json::to_string(&merged).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, line: u32, severity: &str, body: &str) -> ReviewFinding {
        ReviewFinding {
            path: Some(path.to_string()),
            line: Some(line),
            line_end: None,
            severity: severity.to_string(),
            body: body.to_string(),
            lens: None,
        }
    }

    fn parse(json: &str) -> Vec<serde_json::Value> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn empty_batches_yield_empty_array() {
        assert_eq!(deterministic_summary(&[]), "[]");
        assert_eq!(deterministic_summary(&[vec![], vec![]]), "[]");
    }

    #[test]
    fn duplicates_across_agents_collapse_with_agreement() {
        // Same path, same 10-line bucket (13 and 17 → bucket 1), same body →
        // one merged finding that records both reporters; the higher-severity
        // wording wins.
        let out = parse(&deterministic_summary(&[
            vec![f("a.rs", 13, "warn", "Unchecked unwrap here")],
            vec![f("a.rs", 17, "bug", "Unchecked unwrap here")],
        ]));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["severity"], "bug");
        assert_eq!(
            out[0]["reasoning"],
            "deterministic fallback — reported by 2 agents"
        );
        // Summarizer output shape: enriched fields present.
        assert_eq!(out[0]["title"], "Unchecked unwrap here");
        assert_eq!(out[0]["evidence"], "Unchecked unwrap here");
        assert!(out[0]["category"].is_null());
    }

    #[test]
    fn rank_is_severity_then_agreement_then_location_and_stable() {
        let batches = vec![
            vec![
                f("z.rs", 5, "info", "note z"),
                f("b.rs", 40, "warn", "warn b"),
                f("a.rs", 9, "warn", "agreed warn"),
            ],
            vec![
                f("a.rs", 9, "warn", "agreed warn"),
                f("c.rs", 1, "bug", "the bug"),
            ],
        ];
        let expect = |o: &[serde_json::Value]| {
            // bug first; among warns the 2-agent one beats the 1-agent one;
            // info last.
            assert_eq!(o[0]["body"], "the bug");
            assert_eq!(o[1]["body"], "agreed warn");
            assert_eq!(o[2]["body"], "warn b");
            assert_eq!(o[3]["body"], "note z");
        };
        let once = parse(&deterministic_summary(&batches));
        assert_eq!(once.len(), 4);
        expect(&once);
        // Deterministic: identical input → byte-identical output.
        assert_eq!(
            deterministic_summary(&batches),
            deterministic_summary(&batches)
        );
    }

    #[test]
    fn never_truncates_however_many_findings() {
        // Regression: this used to assert a hard cap of 20. A real review of a
        // 180-file / 36k-line PR fell back to this path and emitted exactly 20
        // findings — all `high`, no warns or infos — because the cap cut a
        // severity-ranked list. The truncation is gone; every distinct finding
        // must survive.
        let many: Vec<ReviewFinding> = (0..25)
            .map(|i| f(&format!("f{i}.rs"), i, "warn", &format!("finding {i}")))
            .collect();
        let out = parse(&deterministic_summary(&[many]));
        assert_eq!(out.len(), 25);

        let lots: Vec<ReviewFinding> = (0..150)
            .map(|i| f(&format!("g{i}.rs"), i, "info", &format!("nit {i}")))
            .collect();
        assert_eq!(parse(&deterministic_summary(&[lots])).len(), 150);
    }
}
