//! Scope hygiene: capping repeated review of generated files, distinguishing
//! skipped binary content from reviewed text, and marking source citations
//! pointing outside the reviewed revision (OT-15.18, OT-15.19, OT-15.20).

use std::collections::BTreeMap;

use otto_state::review_findings::normalize_finding_path;
use serde::{Deserialize, Serialize};

use crate::clustering::{AnchoredFinding, DiffSide};
use crate::diff::classify_generated_or_lockfile;
use crate::governance::path_matches_glob;

// ---------------------------------------------------------------------------
// OT-15.18 — Cap repeated review of generated files
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedFileCapPolicy {
    /// Maximum number of automated reviews allowed for a generated/lockfile
    /// before subsequent reviews skip it (0 = always skip generated files).
    pub max_reviews_per_generated_file: u32,
    /// Optional path globs that explicitly override the cap and force review.
    #[serde(default)]
    pub always_review_globs: Vec<String>,
    /// When true, a user's manual force flag bypasses the generated-file cap.
    #[serde(default)]
    pub manual_force: bool,
}

impl Default for GeneratedFileCapPolicy {
    fn default() -> Self {
        Self {
            max_reviews_per_generated_file: 1,
            always_review_globs: Vec::new(),
            manual_force: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedFileCandidate {
    pub path: String,
    #[serde(default)]
    pub header_lines: Vec<String>,
    pub prior_review_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedCapDecision {
    pub path: String,
    pub is_generated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_reason: Option<String>,
    pub prior_review_count: u32,
    pub capped: bool,
    pub decision_reason: String,
}

/// Evaluate each candidate file against the user's generated-file review cap
/// (OT-15.18). Non-generated source files are never capped; generated files
/// past `max_reviews_per_generated_file` are capped unless overridden or forced.
pub fn evaluate_generated_file_cap(
    candidates: &[GeneratedFileCandidate],
    policy: &GeneratedFileCapPolicy,
) -> Vec<GeneratedCapDecision> {
    candidates
        .iter()
        .map(|cand| {
            let norm_path = normalize_finding_path(&cand.path).to_string();
            let header_refs: Vec<&str> = cand.header_lines.iter().map(String::as_str).collect();
            let generated_reason = classify_generated_or_lockfile(&norm_path, &header_refs);
            let is_generated = generated_reason.is_some();

            if !is_generated {
                return GeneratedCapDecision {
                    path: norm_path,
                    is_generated: false,
                    generated_reason: None,
                    prior_review_count: cand.prior_review_count,
                    capped: false,
                    decision_reason: "source file (not generated)".to_string(),
                };
            }

            if policy.manual_force {
                return GeneratedCapDecision {
                    path: norm_path,
                    is_generated: true,
                    generated_reason,
                    prior_review_count: cand.prior_review_count,
                    capped: false,
                    decision_reason: "manual_force enabled — reviewing generated file".to_string(),
                };
            }

            if policy
                .always_review_globs
                .iter()
                .any(|g| path_matches_glob(&norm_path, g))
            {
                return GeneratedCapDecision {
                    path: norm_path,
                    is_generated: true,
                    generated_reason,
                    prior_review_count: cand.prior_review_count,
                    capped: false,
                    decision_reason: "matched always_review_globs override".to_string(),
                };
            }

            if cand.prior_review_count >= policy.max_reviews_per_generated_file {
                GeneratedCapDecision {
                    path: norm_path,
                    is_generated: true,
                    generated_reason,
                    prior_review_count: cand.prior_review_count,
                    capped: true,
                    decision_reason: format!(
                        "capped_generated_file: already reviewed {} time(s) (cap: {})",
                        cand.prior_review_count, policy.max_reviews_per_generated_file
                    ),
                }
            } else {
                GeneratedCapDecision {
                    path: norm_path,
                    is_generated: true,
                    generated_reason,
                    prior_review_count: cand.prior_review_count,
                    capped: false,
                    decision_reason: format!(
                        "within generated-file review budget ({} of {})",
                        cand.prior_review_count, policy.max_reviews_per_generated_file
                    ),
                }
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-15.19 — Distinguish skipped binary content from reviewed text
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentEntryInput {
    pub path: String,
    pub is_binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_indicator: Option<String>,
    pub added_lines: u64,
    pub deleted_lines: u64,
    #[serde(default)]
    pub byte_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedTextEntry {
    pub path: String,
    pub added_lines: u64,
    pub deleted_lines: u64,
    pub reviewed_as_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnseenTextEntry {
    pub path: String,
    pub added_lines: u64,
    pub deleted_lines: u64,
    pub reviewed_as_text: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedBinaryEntry {
    pub path: String,
    pub byte_size: u64,
    pub skip_reason: String,
    pub reviewed_as_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentClassificationReport {
    pub reviewed_text: Vec<ReviewedTextEntry>,
    #[serde(default)]
    pub unseen_text: Vec<UnseenTextEntry>,
    pub skipped_binary: Vec<SkippedBinaryEntry>,
    pub reviewed_text_lines: u64,
    #[serde(default)]
    pub unseen_text_lines: u64,
    pub skipped_binary_bytes: u64,
}

/// Partition review inputs cleanly into `reviewed_text` vs `skipped_binary`
/// so binary artifacts are never reported as reviewed text (OT-15.19).
pub fn classify_binary_vs_text(entries: &[ContentEntryInput]) -> ContentClassificationReport {
    let mut reviewed_text = Vec::new();
    let mut skipped_binary = Vec::new();
    let mut reviewed_text_lines = 0u64;
    let mut skipped_binary_bytes = 0u64;

    for e in entries {
        let norm_path = normalize_finding_path(&e.path).to_string();
        if e.is_binary {
            skipped_binary_bytes = skipped_binary_bytes.saturating_add(e.byte_size);
            let reason = e
                .binary_indicator
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("binary diff omitted from text review")
                .to_string();
            skipped_binary.push(SkippedBinaryEntry {
                path: norm_path,
                byte_size: e.byte_size,
                skip_reason: reason,
                reviewed_as_text: false,
            });
        } else {
            reviewed_text_lines = reviewed_text_lines
                .saturating_add(e.added_lines)
                .saturating_add(e.deleted_lines);
            reviewed_text.push(ReviewedTextEntry {
                path: norm_path,
                added_lines: e.added_lines,
                deleted_lines: e.deleted_lines,
                reviewed_as_text: true,
            });
        }
    }

    ContentClassificationReport {
        reviewed_text,
        unseen_text: Vec::new(),
        skipped_binary,
        reviewed_text_lines,
        unseen_text_lines: 0,
        skipped_binary_bytes,
    }
}

/// Apply [`evaluate_generated_file_cap`] directly to a unified diff before
/// dispatching to reviewers (OT-15.18).
///
/// - Normal source files pass through untouched with full hunk coverage.
/// - Generated files within budget pass through and are returned in
///   `reviewed_generated_paths` so the caller increments their persisted review
///   count.
/// - Generated files at or over `policy.max_reviews_per_generated_file` have
///   their hunks omitted with an explicit `(diff omitted: capped_generated_file …)`
///   marker.
pub fn apply_generated_file_cap_to_diff(
    diff_text: &str,
    prior_counts: &BTreeMap<String, u32>,
    policy: &GeneratedFileCapPolicy,
) -> (String, Vec<GeneratedCapDecision>, Vec<String>) {
    let parsed = crate::diff::parse_unified_diff(diff_text);
    if parsed.files.is_empty() {
        return (diff_text.to_string(), Vec::new(), Vec::new());
    }

    // Split raw diff into per-file blocks keyed by normalized path.
    let mut blocks: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut current_path: Option<String> = None;
    let mut current_buf = String::new();
    let mut current_headers: Vec<String> = Vec::new();

    let flush = |blocks: &mut Vec<(String, String, Vec<String>)>,
                 path: &mut Option<String>,
                 buf: &mut String,
                 headers: &mut Vec<String>| {
        if let Some(p) = path.take() {
            blocks.push((p, std::mem::take(buf), std::mem::take(headers)));
        } else {
            buf.clear();
            headers.clear();
        }
    };

    for line in diff_text.lines() {
        if line.starts_with("diff --git ") {
            flush(
                &mut blocks,
                &mut current_path,
                &mut current_buf,
                &mut current_headers,
            );
            let p = line
                .split_whitespace()
                .nth(3)
                .map(|s| s.strip_prefix("b/").unwrap_or(s))
                .map(normalize_finding_path)
                .unwrap_or("")
                .to_string();
            current_path = Some(p);
        } else if current_path.is_none() && line.starts_with("+++ ") {
            let p = line
                .trim_start_matches("+++ ")
                .trim()
                .strip_prefix("b/")
                .unwrap_or(line.trim_start_matches("+++ ").trim());
            if p != "/dev/null" {
                current_path = Some(normalize_finding_path(p).to_string());
            }
        }
        if line.starts_with("+++ ") {
            let p = line
                .trim_start_matches("+++ ")
                .trim()
                .strip_prefix("b/")
                .unwrap_or(line.trim_start_matches("+++ ").trim());
            if p != "/dev/null" {
                current_path = Some(normalize_finding_path(p).to_string());
            }
        }
        if (line.starts_with('+') || line.starts_with(' '))
            && !line.starts_with("+++ ")
            && current_headers.len() < 12
        {
            current_headers.push(line[1..].to_string());
        }
        current_buf.push_str(line);
        current_buf.push('\n');
    }
    flush(
        &mut blocks,
        &mut current_path,
        &mut current_buf,
        &mut current_headers,
    );

    if blocks.is_empty() {
        return (diff_text.to_string(), Vec::new(), Vec::new());
    }

    let candidates: Vec<GeneratedFileCandidate> = blocks
        .iter()
        .map(|(path, _, headers)| GeneratedFileCandidate {
            path: path.clone(),
            header_lines: headers.clone(),
            prior_review_count: prior_counts.get(path).copied().unwrap_or(0),
        })
        .collect();
    let decisions = evaluate_generated_file_cap(&candidates, policy);

    let mut out = String::with_capacity(diff_text.len());
    let mut reviewed_generated_paths = Vec::new();
    for ((path, raw_block, _), dec) in blocks.into_iter().zip(decisions.iter()) {
        if dec.capped {
            use std::fmt::Write as _;
            let _ = writeln!(
                out,
                "--- a/{path}\n+++ b/{path}\n{}{})",
                crate::engine::DIFF_OMITTED_MARKER,
                dec.decision_reason
            );
        } else {
            if dec.is_generated {
                reviewed_generated_paths.push(path);
            }
            out.push_str(&raw_block);
        }
    }

    (out, decisions, reviewed_generated_paths)
}

/// Parse a unified diff into reviewed text vs skipped binary entries using
/// [`classify_binary_vs_text`] (OT-15.19).
pub fn classify_diff_binary_vs_text(diff_text: &str) -> ContentClassificationReport {
    let parsed = crate::diff::parse_unified_diff(diff_text);
    let entries: Vec<ContentEntryInput> = parsed
        .files
        .iter()
        .map(|f| ContentEntryInput {
            path: f.path.clone(),
            is_binary: f.is_binary,
            binary_indicator: f
                .is_binary
                .then(|| "binary file omitted from text review".to_string()),
            added_lines: f.added_lines,
            deleted_lines: f.deleted_lines,
            byte_size: 0,
        })
        .collect();
    classify_binary_vs_text(&entries)
}

/// Join unified-diff content types with actual [`crate::coverage::ReviewCoverageMap`]
/// outcomes so unseen/failed/omitted text files are NEVER counted as reviewed
/// text alongside skipped binary files (OT-15.19).
pub fn classify_diff_binary_vs_text_with_coverage(
    diff_text: &str,
    coverage: &crate::coverage::ReviewCoverageMap,
) -> ContentClassificationReport {
    let parsed = crate::diff::parse_unified_diff(diff_text);
    let cov_by_path: BTreeMap<String, &crate::coverage::FileCoverage> = coverage
        .files
        .iter()
        .map(|f| (normalize_finding_path(&f.path).to_string(), f))
        .collect();

    let mut reviewed_text = Vec::new();
    let mut unseen_text = Vec::new();
    let mut skipped_binary = Vec::new();
    let mut reviewed_text_lines = 0u64;
    let mut unseen_text_lines = 0u64;
    let mut skipped_binary_bytes = 0u64;

    for f in &parsed.files {
        let norm_path = normalize_finding_path(&f.path).to_string();
        if f.is_binary {
            skipped_binary_bytes = skipped_binary_bytes.saturating_add(0);
            skipped_binary.push(SkippedBinaryEntry {
                path: norm_path,
                byte_size: 0,
                skip_reason: "binary file omitted from text review".to_string(),
                reviewed_as_text: false,
            });
            continue;
        }

        let total_lines = f.added_lines.saturating_add(f.deleted_lines);
        let fc = cov_by_path.get(&norm_path).copied();
        let was_inspected = fc.is_some_and(|c| {
            c.status != crate::coverage::CoverageStatus::Omitted
                && !c.completed_reviewers.is_empty()
                && (c.covered_lines > 0 || c.changed_lines == 0)
        });

        if !was_inspected {
            let reason = fc
                .and_then(|c| c.omissions.first())
                .map(|o| o.explanation.clone())
                .unwrap_or_else(|| "no reviewer inspected this text file".to_string());
            unseen_text_lines = unseen_text_lines.saturating_add(total_lines);
            unseen_text.push(UnseenTextEntry {
                path: norm_path,
                added_lines: f.added_lines,
                deleted_lines: f.deleted_lines,
                reviewed_as_text: false,
                reason,
            });
        } else if let Some(c) = fc {
            let covered = c.covered_lines.min(total_lines);
            let omitted = total_lines.saturating_sub(covered);
            reviewed_text_lines = reviewed_text_lines.saturating_add(covered);
            reviewed_text.push(ReviewedTextEntry {
                path: norm_path.clone(),
                added_lines: f.added_lines,
                deleted_lines: f.deleted_lines,
                reviewed_as_text: true,
            });
            if omitted > 0 {
                let reason = c
                    .omissions
                    .first()
                    .map(|o| o.explanation.clone())
                    .unwrap_or_else(|| "truncated or partially unseen text lines".to_string());
                unseen_text_lines = unseen_text_lines.saturating_add(omitted);
                unseen_text.push(UnseenTextEntry {
                    path: norm_path,
                    added_lines: omitted,
                    deleted_lines: 0,
                    reviewed_as_text: false,
                    reason,
                });
            }
        }
    }

    ContentClassificationReport {
        reviewed_text,
        unseen_text,
        skipped_binary,
        reviewed_text_lines,
        unseen_text_lines,
        skipped_binary_bytes,
    }
}

// ---------------------------------------------------------------------------
// OT-15.20 — Mark source citations pointing outside the reviewed revision
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCitation {
    pub citation_id: String,
    pub path: String,
    pub line: u32,
    pub side: DiffSide,
    pub cited_revision: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CitationMismatchReason {
    RevisionMismatch,
    PathNotInRevision,
    LineOutOfBounds,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationValidation {
    pub citation: SourceCitation,
    pub outside_reviewed_revision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mismatch_reason: Option<CitationMismatchReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Reviewed revision scope used to validate source citations (OT-15.20).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedRevisionScope {
    /// Head revision reviewed (`DiffSide::New`).
    pub reviewed_revision: String,
    /// Optional base revision reviewed (`DiffSide::Old`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<String>,
    /// Max line count per normalized file path in the reviewed revision.
    pub file_line_bounds: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingCitationAudit {
    pub finding: AnchoredFinding,
    pub citations: Vec<CitationValidation>,
    pub outside_count: usize,
}

/// Validate all source citations attached to a finding against the reviewed
/// revision scope, explicitly marking citations outside the reviewed revision
/// while preserving the finding's `revision`, `side`, and `decision` (OT-15.20).
pub fn validate_source_citations(
    finding: &AnchoredFinding,
    citations: &[SourceCitation],
    scope: &ReviewedRevisionScope,
) -> FindingCitationAudit {
    let mut results = Vec::with_capacity(citations.len());
    let mut outside_count = 0usize;

    for cit in citations {
        let norm_path = normalize_finding_path(&cit.path);
        let expected_rev = match cit.side {
            DiffSide::New => Some(scope.reviewed_revision.as_str()),
            DiffSide::Old => scope
                .base_revision
                .as_deref()
                .or(Some(scope.reviewed_revision.as_str())),
        };

        let mut outside = false;
        let mut mismatch_reason = None;
        let mut detail = None;

        if let Some(exp) = expected_rev {
            if cit.cited_revision.trim() != exp.trim() {
                outside = true;
                mismatch_reason = Some(CitationMismatchReason::RevisionMismatch);
                detail = Some(format!(
                    "citation points to revision '{}' instead of reviewed '{}' ({} side)",
                    cit.cited_revision,
                    exp,
                    cit.side.as_str()
                ));
            }
        }

        if !outside {
            match scope.file_line_bounds.get(norm_path) {
                None => {
                    outside = true;
                    mismatch_reason = Some(CitationMismatchReason::PathNotInRevision);
                    detail = Some(format!(
                        "path '{}' is not part of reviewed revision '{}'",
                        norm_path, scope.reviewed_revision
                    ));
                }
                Some(&max_line) if cit.line == 0 || cit.line > max_line => {
                    outside = true;
                    mismatch_reason = Some(CitationMismatchReason::LineOutOfBounds);
                    detail = Some(format!(
                        "line {} exceeds file bound ({}) in reviewed revision",
                        cit.line, max_line
                    ));
                }
                Some(_) => {}
            }
        }

        if outside {
            outside_count += 1;
        }
        results.push(CitationValidation {
            citation: cit.clone(),
            outside_reviewed_revision: outside,
            mismatch_reason,
            detail,
        });
    }

    FindingCitationAudit {
        finding: finding.clone(),
        citations: results,
        outside_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lineage::HumanDecision;

    fn pair() -> (AnchoredFinding, AnchoredFinding) {
        let old_f = AnchoredFinding {
            id: "f-old".to_string(),
            path: "src/parser.rs".to_string(),
            line: 24,
            line_end: Some(24),
            revision: "rev-base-a".to_string(),
            side: DiffSide::Old,
            decision: HumanDecision::Dismissed,
            severity: "medium".to_string(),
            lens: "correctness".to_string(),
            reviewer: "claude".to_string(),
            reported_at: "2026-12-20T12:00:00Z".to_string(),
            report_seq: 1,
            trigger_condition: "off-by-one slice".to_string(),
            title: "Old slice end".to_string(),
            body: "Old slice off-by-one".to_string(),
            source_claim_id: None,
            recovery_reason: None,
            split_from_group_id: None,
        };
        let new_f = AnchoredFinding {
            id: "f-new".to_string(),
            path: "src/parser.rs".to_string(),
            line: 24,
            line_end: Some(24),
            revision: "rev-head-b".to_string(),
            side: DiffSide::New,
            decision: HumanDecision::Accepted,
            severity: "high".to_string(),
            lens: "security".to_string(),
            reviewer: "codex".to_string(),
            reported_at: "2026-12-20T12:01:00Z".to_string(),
            report_seq: 2,
            trigger_condition: "unchecked UTF-8 byte boundary".to_string(),
            title: "New UTF-8 slice".to_string(),
            body: "Panics on multibyte char".to_string(),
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
    fn ot_15_18_cap_repeated_generated_file_reviews() {
        let (old_f, new_f) = pair();
        let policy = GeneratedFileCapPolicy {
            max_reviews_per_generated_file: 1,
            always_review_globs: vec![],
            manual_force: false,
        };
        let decisions = evaluate_generated_file_cap(
            &[
                GeneratedFileCandidate {
                    path: "src/proto/types.pb.go".to_string(),
                    header_lines: vec!["// Code generated by protoc-gen-go. DO NOT EDIT.".into()],
                    prior_review_count: 1,
                },
                GeneratedFileCandidate {
                    path: "src/parser.rs".to_string(),
                    header_lines: vec!["pub fn parse() {}".into()],
                    prior_review_count: 5,
                },
            ],
            &policy,
        );
        let refreshed = roundtrip(&(old_f, new_f, decisions));
        assert!(refreshed.2[0].is_generated);
        assert!(refreshed.2[0].capped);
        assert!(!refreshed.2[1].is_generated);
        assert!(!refreshed.2[1].capped);
        assert_eq!(refreshed.0.revision, "rev-base-a");
        assert_eq!(refreshed.0.side, DiffSide::Old);
        assert_eq!(refreshed.0.decision, HumanDecision::Dismissed);
        assert_eq!(refreshed.1.revision, "rev-head-b");
        assert_eq!(refreshed.1.side, DiffSide::New);
        assert_eq!(refreshed.1.decision, HumanDecision::Accepted);
    }

    #[test]
    fn ot_15_19_distinguish_skipped_binary_from_reviewed_text() {
        let (old_f, new_f) = pair();
        let report = classify_binary_vs_text(&[
            ContentEntryInput {
                path: "src/parser.rs".to_string(),
                is_binary: false,
                binary_indicator: None,
                added_lines: 12,
                deleted_lines: 4,
                byte_size: 400,
            },
            ContentEntryInput {
                path: "assets/logo.png".to_string(),
                is_binary: true,
                binary_indicator: Some("GIT binary patch (image/png)".to_string()),
                added_lines: 0,
                deleted_lines: 0,
                byte_size: 48_000,
            },
        ]);
        let refreshed = roundtrip(&(old_f, new_f, report));
        assert_eq!(refreshed.2.reviewed_text.len(), 1);
        assert!(refreshed.2.reviewed_text[0].reviewed_as_text);
        assert_eq!(refreshed.2.reviewed_text_lines, 16);
        assert_eq!(refreshed.2.skipped_binary.len(), 1);
        assert!(!refreshed.2.skipped_binary[0].reviewed_as_text);
        assert_eq!(refreshed.2.skipped_binary_bytes, 48_000);
        assert_eq!(refreshed.0.side, DiffSide::Old);
        assert_eq!(refreshed.1.side, DiffSide::New);
    }

    #[test]
    fn ot_15_20_mark_citations_pointing_outside_reviewed_revision() {
        let (old_f, new_f) = pair();
        let mut bounds = BTreeMap::new();
        bounds.insert("src/parser.rs".to_string(), 120);
        let scope = ReviewedRevisionScope {
            reviewed_revision: "rev-head-b".to_string(),
            base_revision: Some("rev-base-a".to_string()),
            file_line_bounds: bounds,
        };

        let audit_old = validate_source_citations(
            &old_f,
            &[SourceCitation {
                citation_id: "c1".to_string(),
                path: "src/parser.rs".to_string(),
                line: 24,
                side: DiffSide::Old,
                cited_revision: "rev-base-a".to_string(),
                excerpt: "let s = &buf[..n];".to_string(),
            }],
            &scope,
        );
        let audit_new = validate_source_citations(
            &new_f,
            &[
                SourceCitation {
                    citation_id: "c2".to_string(),
                    path: "src/parser.rs".to_string(),
                    line: 24,
                    side: DiffSide::New,
                    cited_revision: "rev-head-b".to_string(),
                    excerpt: "let s = &buf[..n];".to_string(),
                },
                SourceCitation {
                    citation_id: "c3".to_string(),
                    path: "src/parser.rs".to_string(),
                    line: 24,
                    side: DiffSide::New,
                    cited_revision: "rev-unreviewed-future-c".to_string(),
                    excerpt: "stale reference from later commit".to_string(),
                },
            ],
            &scope,
        );

        let refreshed = roundtrip(&(audit_old, audit_new));
        assert_eq!(refreshed.0.outside_count, 0);
        assert_eq!(refreshed.0.finding.revision, "rev-base-a");
        assert_eq!(refreshed.0.finding.side, DiffSide::Old);
        assert_eq!(refreshed.0.finding.decision, HumanDecision::Dismissed);

        assert_eq!(refreshed.1.outside_count, 1);
        assert!(!refreshed.1.citations[0].outside_reviewed_revision);
        assert!(refreshed.1.citations[1].outside_reviewed_revision);
        assert_eq!(
            refreshed.1.citations[1].mismatch_reason,
            Some(CitationMismatchReason::RevisionMismatch)
        );
        assert_eq!(refreshed.1.finding.revision, "rev-head-b");
        assert_eq!(refreshed.1.finding.side, DiffSide::New);
        assert_eq!(refreshed.1.finding.decision, HumanDecision::Accepted);
    }

    /// OT-15.19: When every reviewer fails on a text file alongside a PNG,
    /// the text file MUST be counted under `unseen_text` (NOT `reviewed_text`)
    /// and the PNG under `skipped_binary`.
    #[test]
    fn ot_15_19_all_reviewers_failed_counts_unseen_text_separately_from_reviewed_and_binary() {
        let diff = "\
diff --git a/src/app.rs b/src/app.rs
--- a/src/app.rs
+++ b/src/app.rs
@@ -1,2 +1,3 @@
 fn main() {
+    println!(\"hi\");
 }
diff --git a/assets/logo.png b/assets/logo.png
Binary files /dev/null and b/assets/logo.png differ
";
        let failed_agent: otto_core::domain::ReviewAgentState =
            serde_json::from_value(serde_json::json!({
                "name": "claude-security",
                "lens": "security",
                "provider": "claude",
                "model": "sonnet",
                "status": "error",
                "note": "timed out",
                "comment_count": 0
            }))
            .unwrap();
        let cov = crate::coverage::build_coverage_map(diff, &[failed_agent], None);
        let report = classify_diff_binary_vs_text_with_coverage(diff, &cov);

        assert!(
            report.reviewed_text.is_empty(),
            "failed review must not report unseen text as reviewed"
        );
        assert_eq!(report.reviewed_text_lines, 0);
        assert_eq!(report.unseen_text.len(), 1);
        assert_eq!(report.unseen_text[0].path, "src/app.rs");
        assert!(!report.unseen_text[0].reviewed_as_text);
        assert_eq!(report.unseen_text_lines, 1);
        assert_eq!(report.skipped_binary.len(), 1);
        assert_eq!(report.skipped_binary[0].path, "assets/logo.png");
        assert!(!report.skipped_binary[0].reviewed_as_text);
    }
}
