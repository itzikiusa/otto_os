//! Deterministic per-file, per-line, and per-reviewer code review coverage map.
//!
//! Combines a parsed diff ([`crate::diff::ParsedDiff`]), the active reviewer
//! rows ([`otto_core::domain::ReviewAgentState`]), and an optional
//! [`otto_core::domain::ReviewScopePlan`] into a [`ReviewCoverageMap`] that
//! records with exact arithmetic:
//! - which files and changed line ranges were reviewed vs omitted,
//! - which reviewers/lenses were assigned vs completed for each file,
//! - the explicit [`OmissionReason`] for every omission or partial read
//!   (lockfiles/generated code, binary files, diff budget caps/truncation,
//!   failed reviewers, skipped lenses, or out-of-scope paths), and
//! - rollup counts across files, changed lines, and individual reviewers.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use otto_core::api::DiffResp;
use otto_core::domain::{Review, ReviewAgentState, ReviewScopePlan};
use serde::{Deserialize, Serialize};

use crate::diff::{parse_diff_resp, parse_unified_diff, DiffFileEntry, LineRange, ParsedDiff};

/// Prefix for coverage notes formatted by [`ReviewCoverageMap::omission_notes`].
pub const FILE_COVERAGE_NOTE_PREFIX: &str = "Review coverage: ";

/// Coverage status of a single file in a review run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatus {
    /// Full file diff was available and every assigned lens completed cleanly.
    Covered,
    /// At least one reviewer inspected part or all of the file, but some
    /// changed lines were truncated or some assigned reviewers/lenses did not
    /// complete.
    Partial,
    /// No reviewer inspected this file (lockfile/generated, binary, diff
    /// budget omission, out-of-scope, or no assigned reviewer completed).
    Omitted,
}

impl CoverageStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Covered => "covered",
            Self::Partial => "partial",
            Self::Omitted => "omitted",
        }
    }
}

impl fmt::Display for CoverageStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Explicit machine-readable cause for a file omission or partial coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmissionReason {
    /// Lockfile or machine-generated artifact (excluded from inflating the
    /// large-PR line threshold and explicitly recorded here).
    GeneratedOrLockfile,
    /// Binary file whose diff hunks cannot be reviewed as text.
    Binary,
    /// File was omitted or clipped by diff line/byte/file caps or provider
    /// truncation.
    ExceededDiffBudget,
    /// One or more assigned reviewers errored, timed out, were cancelled, or
    /// did not finish.
    ReviewerFailed,
    /// A planned or assigned lens was skipped without a completing reviewer,
    /// or an orchestrator finished only a subset of its delegated lenses.
    LensSkipped,
    /// File was excluded as out of scope for this review.
    OutOfScope,
}

impl OmissionReason {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::GeneratedOrLockfile => "generated_or_lockfile",
            Self::Binary => "binary",
            Self::ExceededDiffBudget => "exceeded_diff_budget",
            Self::ReviewerFailed => "reviewer_failed",
            Self::LensSkipped => "lens_skipped",
            Self::OutOfScope => "out_of_scope",
        }
    }
}

impl fmt::Display for OmissionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured omission reason paired with a human-readable explanation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OmissionDetail {
    pub reason: OmissionReason,
    pub explanation: String,
}

impl OmissionDetail {
    pub fn new(reason: OmissionReason, explanation: impl Into<String>) -> Self {
        Self {
            reason,
            explanation: explanation.into(),
        }
    }
}

/// Reviewer/lens assignment entry recorded on a [`FileCoverage`] row.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ReviewerAssignment {
    /// Display name of the reviewer row (e.g. `"Correctness & bugs (claude)"`).
    pub reviewer: String,
    /// Logical lens name (e.g. `"Correctness & bugs"`).
    pub lens: String,
    /// Provider name (e.g. `"claude"`, `"codex"`).
    pub provider: String,
    /// Effective reviewer status (`"done"`, `"partial"`, `"skipped"`, `"error"`,
    /// `"pending"`, `"running"`, `"waiting"`).
    pub status: String,
}

/// A lens that was skipped during planning or execution.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SkippedLens {
    pub lens: String,
    pub reason: String,
}

/// Coverage record for a single file touched by the reviewed diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCoverage {
    /// Repo-relative normalized path (new path for adds/renames; old path for deletes).
    pub path: String,
    /// Previous repo-relative path when renamed (`old_path != path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// 1-based inclusive line ranges added in the new file (observed in hunks).
    pub added_ranges: Vec<LineRange>,
    /// 1-based inclusive line ranges deleted from the old file (observed in hunks).
    pub deleted_ranges: Vec<LineRange>,
    /// Total added lines for this file.
    pub added_lines: u64,
    /// Total deleted lines for this file.
    pub deleted_lines: u64,
    /// Total changed lines (`added_lines + deleted_lines`).
    pub changed_lines: u64,
    /// Changed lines inspected by at least one completed reviewer.
    pub covered_lines: u64,
    /// Changed lines NOT inspected by any completed reviewer
    /// (`changed_lines - covered_lines`).
    pub omitted_lines: u64,
    /// Reviewers assigned to inspect this file.
    pub assigned_reviewers: Vec<ReviewerAssignment>,
    /// Reviewers that completed inspection of this file.
    pub completed_reviewers: Vec<ReviewerAssignment>,
    /// Distinct logical lenses assigned to this file (deterministic first-seen order).
    pub assigned_lenses: Vec<String>,
    /// Distinct logical lenses with at least one completed reviewer for this file.
    pub completed_lenses: Vec<String>,
    /// Final coverage status for this file.
    pub status: CoverageStatus,
    /// Explicit omission explanations (empty iff `status == CoverageStatus::Covered`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omissions: Vec<OmissionDetail>,
}

impl FileCoverage {
    /// Highest-priority omission reason on this file, if any.
    pub fn primary_omission(&self) -> Option<OmissionReason> {
        self.omissions.first().map(|o| o.reason)
    }

    /// Whether this file carries the given omission reason.
    pub fn has_omission(&self, reason: OmissionReason) -> bool {
        self.omissions.iter().any(|o| o.reason == reason)
    }
}

/// Per-reviewer coverage rollup across all files assigned to that reviewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerCoverageSummary {
    pub reviewer: String,
    pub lens: String,
    pub provider: String,
    pub status: String,
    /// True when the reviewer finished cleanly (`status == "done"`, not partial).
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Total reviewable files assigned to this reviewer.
    pub files_assigned: usize,
    /// Assigned files fully covered by this reviewer.
    pub files_covered: usize,
    /// Assigned files partially covered by this reviewer (clipped diff or
    /// partial orchestrator completion).
    pub files_partial: usize,
    /// Assigned files not covered by this reviewer.
    pub files_omitted: usize,
    /// Changed lines inspected by this reviewer across its assigned files.
    pub lines_covered: u64,
    /// Changed lines not inspected by this reviewer across its assigned files.
    pub lines_omitted: u64,
    /// Number of raw findings produced by this reviewer.
    pub findings_count: usize,
}

/// Aggregate coverage counts across the entire review.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageRollup {
    pub total_files: usize,
    pub files_covered: usize,
    pub files_partial: usize,
    pub files_omitted: usize,
    /// Total changed lines across every file in the diff (including generated/lockfiles).
    pub total_changed_lines: u64,
    /// Changed lines excluding lockfiles, generated files, and binaries (the
    /// basis for the large-PR threshold).
    pub reviewable_changed_lines: u64,
    /// Changed lines inside lockfiles and generated files.
    pub generated_or_lockfile_lines: u64,
    /// Changed lines in [`CoverageStatus::Covered`] files (inspected by every
    /// assigned lens with a complete diff).
    pub lines_fully_covered: u64,
    /// Covered lines in [`CoverageStatus::Partial`] files (inspected by some
    /// lenses or before diff clipping).
    pub lines_partially_covered: u64,
    /// Total changed lines inspected by at least one reviewer
    /// (`lines_fully_covered + lines_partially_covered`).
    pub lines_covered: u64,
    /// Total changed lines NOT inspected by any reviewer
    /// (`total_changed_lines - lines_covered`).
    pub lines_omitted: u64,
    /// Omitted files known only via aggregate diff truncation trailer.
    pub unlisted_omitted_files: u64,
    /// True if any file or global trailer reported diff budget truncation.
    pub diff_truncated: bool,
    /// True iff zero files were omitted or partial and the diff was not truncated.
    pub fully_covered: bool,
    /// True iff every reviewable in-scope file (excluding lockfiles/generated,
    /// binaries, and explicitly out-of-scope files) was [`CoverageStatus::Covered`]
    /// and the diff was not truncated.
    pub reviewable_fully_covered: bool,
    /// Count of files affected by each [`OmissionReason`] (deterministic order).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub omissions_by_reason: BTreeMap<OmissionReason, usize>,
}

/// Complete, deterministic coverage map for a code review run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewCoverageMap {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head_sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pr_size: String,
    /// Per-file coverage entries, sorted deterministically by [`FileCoverage::path`].
    pub files: Vec<FileCoverage>,
    /// Per-reviewer coverage rollups, in reviewer execution order.
    pub reviewers: Vec<ReviewerCoverageSummary>,
    /// Lenses planned or explicitly recorded as skipped without coverage.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_lenses: Vec<SkippedLens>,
    /// Review-wide omissions not bound to a single listed file (e.g., provider
    /// truncation trailer or unlisted untracked files past file cap).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_omissions: Vec<OmissionDetail>,
    /// Aggregate counts across files and changed lines.
    pub rollup: CoverageRollup,
}

impl ReviewCoverageMap {
    /// Look up one file's coverage entry by path (normalized).
    pub fn file(&self, path: &str) -> Option<&FileCoverage> {
        let norm = otto_state::review_findings::normalize_finding_path(path);
        self.files.iter().find(|f| f.path == norm)
    }

    /// Apply targeted-resume range recoveries on the pinned revision, clearing
    /// `ExceededDiffBudget` omissions for recovered paths and recomputing the
    /// aggregate [`CoverageRollup`] cleanly (OT-15.02).
    pub fn apply_recovered_paths(&mut self, recovered_paths: &[String]) {
        if recovered_paths.is_empty() {
            return;
        }
        let recovered_set: HashSet<&str> = recovered_paths
            .iter()
            .map(|p| otto_state::review_findings::normalize_finding_path(p))
            .collect();
        for f in &mut self.files {
            let norm = otto_state::review_findings::normalize_finding_path(&f.path);
            if !recovered_set.contains(norm) {
                continue;
            }
            f.omissions
                .retain(|o| o.reason != OmissionReason::ExceededDiffBudget);
            if f.omissions.is_empty() {
                f.status = CoverageStatus::Covered;
                f.covered_lines = f.changed_lines;
                f.omitted_lines = 0;
            }
        }

        // Recompute rollup counters from updated per-file statuses.
        self.rollup.files_covered = 0;
        self.rollup.files_partial = 0;
        self.rollup.files_omitted = 0;
        self.rollup.lines_fully_covered = 0;
        self.rollup.lines_partially_covered = 0;
        self.rollup.lines_covered = 0;
        self.rollup.lines_omitted = 0;
        self.rollup.omissions_by_reason.clear();

        let mut any_file_truncated = false;
        let mut reviewable_gaps =
            self.rollup.unlisted_omitted_files > 0 || !self.global_omissions.is_empty();

        for f in &self.files {
            match f.status {
                CoverageStatus::Covered => {
                    self.rollup.files_covered += 1;
                    self.rollup.lines_fully_covered = self
                        .rollup
                        .lines_fully_covered
                        .saturating_add(f.covered_lines);
                }
                CoverageStatus::Partial => {
                    self.rollup.files_partial += 1;
                    self.rollup.lines_partially_covered = self
                        .rollup
                        .lines_partially_covered
                        .saturating_add(f.covered_lines);
                }
                CoverageStatus::Omitted => {
                    self.rollup.files_omitted += 1;
                }
            }
            self.rollup.lines_covered = self.rollup.lines_covered.saturating_add(f.covered_lines);
            self.rollup.lines_omitted = self.rollup.lines_omitted.saturating_add(f.omitted_lines);

            let mut seen_reasons: HashSet<OmissionReason> = HashSet::new();
            for o in &f.omissions {
                if o.reason == OmissionReason::ExceededDiffBudget {
                    any_file_truncated = true;
                }
                if seen_reasons.insert(o.reason) {
                    *self.rollup.omissions_by_reason.entry(o.reason).or_insert(0) += 1;
                }
            }

            let is_non_reviewable_exclusion = !f.omissions.is_empty()
                && f.omissions.iter().all(|o| {
                    matches!(
                        o.reason,
                        OmissionReason::Binary
                            | OmissionReason::GeneratedOrLockfile
                            | OmissionReason::OutOfScope
                    )
                });
            if !is_non_reviewable_exclusion && f.status != CoverageStatus::Covered {
                reviewable_gaps = true;
            }
        }

        self.rollup.diff_truncated = any_file_truncated || !self.global_omissions.is_empty();
        if self.rollup.diff_truncated {
            reviewable_gaps = true;
        }
        self.rollup.fully_covered = self.rollup.files_partial == 0
            && self.rollup.files_omitted == 0
            && self.rollup.unlisted_omitted_files == 0
            && !self.rollup.diff_truncated;
        self.rollup.reviewable_fully_covered = !reviewable_gaps;
    }

    /// Concise single-line human summary of review coverage and omissions.
    pub fn summary_line(&self) -> String {
        let r = &self.rollup;
        let completed_reviewers = self.reviewers.iter().filter(|rev| rev.completed).count();
        let total_reviewers = self.reviewers.len();
        let mut parts = vec![format!(
            "{}/{} files covered",
            r.files_covered, r.total_files
        )];
        if r.files_partial > 0 {
            parts.push(format!("{} partial", r.files_partial));
        }
        if r.files_omitted > 0 {
            parts.push(format!("{} omitted", r.files_omitted));
        }
        if r.unlisted_omitted_files > 0 {
            parts.push(format!("{} unlisted omitted", r.unlisted_omitted_files));
        }
        let mut line = format!(
            "{FILE_COVERAGE_NOTE_PREFIX}{} ({}/{} changed lines covered",
            parts.join(", "),
            r.lines_covered,
            r.total_changed_lines
        );
        if r.generated_or_lockfile_lines > 0 {
            line.push_str(&format!(
                "; {} generated/lockfile lines excluded from large-PR threshold",
                r.generated_or_lockfile_lines
            ));
        }
        line.push_str(&format!(
            ") across {completed_reviewers}/{total_reviewers} reviewers"
        ));
        if !r.omissions_by_reason.is_empty() {
            let breakdown: Vec<String> = r
                .omissions_by_reason
                .iter()
                .map(|(reason, count)| format!("{count} {reason}"))
                .collect();
            line.push_str(&format!(" — omissions: {}", breakdown.join(", ")));
        }
        line
    }

    /// Human-readable verification notes explaining every omission category and
    /// naming affected files (capped per category to keep notes concise).
    pub fn omission_notes(&self) -> Vec<String> {
        const MAX_LISTED_FILES: usize = 5;
        let mut notes = Vec::new();
        for (&reason, &count) in &self.rollup.omissions_by_reason {
            let paths: Vec<&str> = self
                .files
                .iter()
                .filter(|f| f.has_omission(reason))
                .map(|f| f.path.as_str())
                .collect();
            let listed = if paths.len() <= MAX_LISTED_FILES {
                paths.join(", ")
            } else {
                format!(
                    "{}, and {} more",
                    paths[..MAX_LISTED_FILES].join(", "),
                    paths.len() - MAX_LISTED_FILES
                )
            };
            let s = if count == 1 { "" } else { "s" };
            notes.push(format!(
                "{FILE_COVERAGE_NOTE_PREFIX}{count} file{s} affected by {reason}: {listed}."
            ));
        }
        for skipped in &self.skipped_lenses {
            notes.push(format!(
                "{FILE_COVERAGE_NOTE_PREFIX}lens '{}' skipped ({}).",
                skipped.lens, skipped.reason
            ));
        }
        for global in &self.global_omissions {
            notes.push(format!(
                "{FILE_COVERAGE_NOTE_PREFIX}{} ({}).",
                global.explanation, global.reason
            ));
        }
        notes
    }
}

/// Optional tuning parameters for [`build_coverage_map_with_options`].
#[derive(Debug, Default)]
pub struct CoverageOptions<'a> {
    /// Assessed or fallback scope plan (used for SHAs, size tier, and
    /// detecting planned lenses that never executed).
    pub scope_plan: Option<&'a ReviewScopePlan>,
    /// Files explicitly marked out of scope (`repo-relative path -> explanation`).
    pub out_of_scope: BTreeMap<String, String>,
    /// Lenses explicitly skipped (recorded as [`OmissionReason::LensSkipped`]).
    pub skipped_lenses: Vec<SkippedLens>,
    /// Optional per-file lens scoping (`repo-relative path -> allowed lens names`).
    /// Files absent from this map are assigned every active reviewer/lens.
    pub file_lenses: BTreeMap<String, Vec<String>>,
}

/// Extract the reviewer rows from a full `Review.agents` slice, excluding the
/// trailing summarizer row (when present) or a lone `"Scope assessment"` row.
pub fn extract_reviewer_rows(agents: &[ReviewAgentState]) -> &[ReviewAgentState] {
    match agents {
        [] => &[],
        [single]
            if single.lens.is_empty()
                && (single.name == "Scope assessment"
                    || single.name.eq_ignore_ascii_case("Summarizer")
                    || single.fallback) =>
        {
            &[]
        }
        many if many.len() >= 2 => {
            let last = &many[many.len() - 1];
            if last.lens.is_empty()
                && (last.name.eq_ignore_ascii_case("Summarizer")
                    || last.name.is_empty()
                    || last.fallback)
            {
                &many[..many.len() - 1]
            } else {
                many
            }
        }
        other => other,
    }
}

/// Build a [`ReviewCoverageMap`] from unified diff text, reviewer state rows,
/// and an optional [`ReviewScopePlan`].
pub fn build_coverage_map(
    diff_text: &str,
    reviewers: &[ReviewAgentState],
    scope_plan: Option<&ReviewScopePlan>,
) -> ReviewCoverageMap {
    let parsed = parse_unified_diff(diff_text);
    let options = CoverageOptions {
        scope_plan,
        ..Default::default()
    };
    build_coverage_map_with_options(&parsed, reviewers, &options)
}

/// Build a [`ReviewCoverageMap`] directly for a [`Review`] record (extracting
/// reviewer rows before the summarizer and using `review.scope_plan`).
pub fn build_coverage_map_for_review(diff_text: &str, review: &Review) -> ReviewCoverageMap {
    let reviewers = extract_reviewer_rows(&review.agents);
    build_coverage_map(diff_text, reviewers, review.scope_plan.as_ref())
}

/// Build a [`ReviewCoverageMap`] from a structured [`DiffResp`] (optionally
/// applying the same byte `cap` as [`crate::engine::render_diff`] while
/// preserving exact omitted line counts).
pub fn build_coverage_map_from_diff_resp(
    diff: &DiffResp,
    cap: Option<usize>,
    reviewers: &[ReviewAgentState],
    scope_plan: Option<&ReviewScopePlan>,
) -> ReviewCoverageMap {
    let parsed = parse_diff_resp(diff, cap);
    let options = CoverageOptions {
        scope_plan,
        ..Default::default()
    };
    build_coverage_map_with_options(&parsed, reviewers, &options)
}

/// Build a [`ReviewCoverageMap`] with full customization (out-of-scope paths,
/// explicit skipped lenses, and per-file lens scoping).
pub fn build_coverage_map_with_options(
    parsed: &ParsedDiff,
    reviewers: &[ReviewAgentState],
    options: &CoverageOptions<'_>,
) -> ReviewCoverageMap {
    let normalized_out_of_scope: BTreeMap<String, String> = options
        .out_of_scope
        .iter()
        .map(|(k, v)| {
            (
                otto_state::review_findings::normalize_finding_path(k).to_string(),
                v.clone(),
            )
        })
        .collect();
    let normalized_file_lenses: BTreeMap<String, Vec<String>> = options
        .file_lenses
        .iter()
        .map(|(k, v)| {
            (
                otto_state::review_findings::normalize_finding_path(k).to_string(),
                v.clone(),
            )
        })
        .collect();

    // Classify every reviewer row once.
    let classified: Vec<ClassifiedReviewer<'_>> = reviewers.iter().map(classify_reviewer).collect();

    // Lenses that have at least one cleanly completed reviewer row (used to
    // tell whether a `skipped` sibling row was covered by another provider).
    let cleanly_covered_lenses: HashSet<String> = classified
        .iter()
        .filter(|r| r.kind == ReviewerOutcome::Done)
        .map(|r| r.lens.to_ascii_lowercase())
        .collect();

    // Collect skipped lenses: explicit caller-supplied skipped lenses, plus
    // any lens planned in `scope_plan` with no reviewer row, plus any
    // `skipped` reviewer whose lens had no completing sibling.
    let mut skipped_lenses: Vec<SkippedLens> = Vec::new();
    let mut skipped_lens_keys: HashSet<String> = HashSet::new();

    let mut push_skipped_lens = |lens: String, reason: String| {
        let key = lens.to_ascii_lowercase();
        if skipped_lens_keys.insert(key) {
            skipped_lenses.push(SkippedLens { lens, reason });
        }
    };

    for s in &options.skipped_lenses {
        push_skipped_lens(s.lens.clone(), s.reason.clone());
    }

    if let Some(plan) = options.scope_plan {
        let present_lenses: HashSet<String> = classified
            .iter()
            .map(|r| r.lens.to_ascii_lowercase())
            .collect();
        for lens in &plan.lenses {
            if !present_lenses.contains(&lens.name.to_ascii_lowercase()) {
                push_skipped_lens(
                    lens.name.clone(),
                    "selected in scope plan but no reviewer executed it".to_string(),
                );
            }
        }
    }

    for r in &classified {
        if r.kind == ReviewerOutcome::Skipped
            && !cleanly_covered_lenses.contains(&r.lens.to_ascii_lowercase())
        {
            let why = r
                .note
                .as_deref()
                .filter(|n| !n.is_empty())
                .map(|n| format!("skipped without a completing sibling ({n})"))
                .unwrap_or_else(|| "skipped without a completing sibling reviewer".to_string());
            push_skipped_lens(r.lens.clone(), why);
        }
    }

    // Seed per-reviewer summaries.
    let mut reviewer_summaries: Vec<ReviewerCoverageSummary> = classified
        .iter()
        .map(|r| ReviewerCoverageSummary {
            reviewer: r.reviewer.clone(),
            lens: r.lens.clone(),
            provider: r.provider.clone(),
            status: r.effective_status.to_string(),
            completed: r.kind == ReviewerOutcome::Done,
            note: r.note.clone(),
            files_assigned: 0,
            files_covered: 0,
            files_partial: 0,
            files_omitted: 0,
            lines_covered: 0,
            lines_omitted: 0,
            findings_count: r.findings_count,
        })
        .collect();

    // Global omissions from aggregate truncation trailers.
    let global_omissions: Vec<OmissionDetail> = parsed
        .global_omission_notes
        .iter()
        .map(|note| OmissionDetail::new(OmissionReason::ExceededDiffBudget, note.clone()))
        .collect();

    // Evaluate every file deterministically (parsed.files is already sorted by path).
    let mut file_coverages: Vec<FileCoverage> = Vec::with_capacity(parsed.files.len());
    let mut rollup = CoverageRollup {
        total_files: parsed.files.len(),
        unlisted_omitted_files: parsed.unlisted_omitted_files,
        diff_truncated: parsed.diff_truncated,
        ..Default::default()
    };
    let mut reviewable_gaps = parsed.diff_truncated || parsed.unlisted_omitted_files > 0;

    let eval_ctx = EvalCtx {
        reviewers: &classified,
        cleanly_covered_lenses: &cleanly_covered_lenses,
        skipped_lenses: &skipped_lenses,
        out_of_scope: &normalized_out_of_scope,
        file_lenses: &normalized_file_lenses,
    };

    for file in &parsed.files {
        let fc = evaluate_file(file, &eval_ctx, &mut reviewer_summaries);

        rollup.total_changed_lines = rollup.total_changed_lines.saturating_add(fc.changed_lines);
        if file.is_generated_or_lockfile() {
            rollup.generated_or_lockfile_lines = rollup
                .generated_or_lockfile_lines
                .saturating_add(fc.changed_lines);
        } else if !file.is_binary {
            rollup.reviewable_changed_lines = rollup
                .reviewable_changed_lines
                .saturating_add(fc.changed_lines);
        }

        match fc.status {
            CoverageStatus::Covered => {
                rollup.files_covered += 1;
                rollup.lines_fully_covered =
                    rollup.lines_fully_covered.saturating_add(fc.covered_lines);
            }
            CoverageStatus::Partial => {
                rollup.files_partial += 1;
                rollup.lines_partially_covered = rollup
                    .lines_partially_covered
                    .saturating_add(fc.covered_lines);
            }
            CoverageStatus::Omitted => {
                rollup.files_omitted += 1;
            }
        }
        rollup.lines_covered = rollup.lines_covered.saturating_add(fc.covered_lines);
        rollup.lines_omitted = rollup.lines_omitted.saturating_add(fc.omitted_lines);

        // Count each distinct omission reason once per affected file.
        let mut seen_reasons: HashSet<OmissionReason> = HashSet::new();
        for o in &fc.omissions {
            if seen_reasons.insert(o.reason) {
                *rollup.omissions_by_reason.entry(o.reason).or_insert(0) += 1;
            }
        }

        let is_non_reviewable_exclusion = file.is_generated_or_lockfile()
            || file.is_binary
            || normalized_out_of_scope.contains_key(&file.path);
        if !is_non_reviewable_exclusion && fc.status != CoverageStatus::Covered {
            reviewable_gaps = true;
        }

        file_coverages.push(fc);
    }

    rollup.fully_covered = rollup.files_partial == 0
        && rollup.files_omitted == 0
        && rollup.unlisted_omitted_files == 0
        && !rollup.diff_truncated;
    rollup.reviewable_fully_covered = !reviewable_gaps;

    let (base_sha, head_sha, pr_size) = match options.scope_plan {
        Some(plan) => (
            plan.base_sha.clone(),
            plan.head_sha.clone(),
            plan.size.clone(),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    ReviewCoverageMap {
        base_sha,
        head_sha,
        pr_size,
        files: file_coverages,
        reviewers: reviewer_summaries,
        skipped_lenses,
        global_omissions,
        rollup,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewerOutcome {
    /// Cleanly completed (`status == "done"`, not partial).
    Done,
    /// Orchestrator finished only part of its delegated lenses (`note` starts with `"partial"`).
    Partial,
    /// Skipped (either covered by a sibling provider or skipped without coverage).
    Skipped,
    /// Errored, cancelled, stuck, or still unfinished (`error`, `pending`, `running`, `waiting`).
    Failed,
}

struct ClassifiedReviewer<'a> {
    reviewer: String,
    lens: String,
    provider: String,
    effective_status: &'a str,
    kind: ReviewerOutcome,
    note: Option<String>,
    findings_count: usize,
}

fn classify_reviewer(agent: &ReviewAgentState) -> ClassifiedReviewer<'_> {
    let lens = if !agent.lens.trim().is_empty() {
        agent.lens.trim().to_string()
    } else {
        agent.name.trim().to_string()
    };
    let reviewer = if !agent.name.trim().is_empty() {
        agent.name.trim().to_string()
    } else {
        lens.clone()
    };
    let note = (!agent.note.trim().is_empty()).then(|| agent.note.trim().to_string());
    let (kind, effective_status) = match agent.status.as_str() {
        "done" if agent.note.starts_with("partial") => (ReviewerOutcome::Partial, "partial"),
        "done" => (ReviewerOutcome::Done, "done"),
        "skipped" => (ReviewerOutcome::Skipped, "skipped"),
        other => (ReviewerOutcome::Failed, other),
    };
    ClassifiedReviewer {
        reviewer,
        lens,
        provider: agent.provider.clone(),
        effective_status,
        kind,
        note,
        findings_count: agent.findings.len(),
    }
}

struct EvalCtx<'a> {
    reviewers: &'a [ClassifiedReviewer<'a>],
    cleanly_covered_lenses: &'a HashSet<String>,
    skipped_lenses: &'a [SkippedLens],
    out_of_scope: &'a BTreeMap<String, String>,
    file_lenses: &'a BTreeMap<String, Vec<String>>,
}

fn evaluate_file(
    file: &DiffFileEntry,
    ctx: &EvalCtx<'_>,
    reviewer_summaries: &mut [ReviewerCoverageSummary],
) -> FileCoverage {
    let changed_lines = file.changed_lines();
    let rendered_changed = file.rendered_changed_lines().min(changed_lines);

    // 1. Non-reviewable / excluded files: explicitly recorded as Omitted
    //    without being assigned to reviewers.
    if let Some(reason_text) = ctx.out_of_scope.get(&file.path) {
        return excluded_file(
            file,
            changed_lines,
            OmissionDetail::new(OmissionReason::OutOfScope, reason_text.clone()),
        );
    }
    if let Some(gen_reason) = &file.generated_reason {
        return excluded_file(
            file,
            changed_lines,
            OmissionDetail::new(OmissionReason::GeneratedOrLockfile, gen_reason.clone()),
        );
    }
    if file.is_binary {
        return excluded_file(
            file,
            changed_lines,
            OmissionDetail::new(
                OmissionReason::Binary,
                "binary file cannot be reviewed as a text diff",
            ),
        );
    }

    // 2. Determine which reviewers & skipped lenses apply to this file.
    let lens_filter: Option<HashSet<String>> = ctx
        .file_lenses
        .get(&file.path)
        .map(|ls| ls.iter().map(|l| l.to_ascii_lowercase()).collect());

    let applies = |lens: &str| match &lens_filter {
        Some(allowed) => allowed.contains(&lens.to_ascii_lowercase()),
        None => true,
    };

    let mut assigned_reviewers: Vec<ReviewerAssignment> = Vec::new();
    let mut completed_reviewers: Vec<ReviewerAssignment> = Vec::new();
    let mut assigned_lenses: Vec<String> = Vec::new();
    let mut assigned_lens_keys: HashSet<String> = HashSet::new();
    let mut completed_lenses: Vec<String> = Vec::new();
    let mut completed_lens_keys: HashSet<String> = HashSet::new();
    let mut noted_skipped_lenses: HashSet<String> = HashSet::new();
    let mut omissions: Vec<OmissionDetail> = Vec::new();

    let push_lens = |target: &mut Vec<String>, seen: &mut HashSet<String>, lens: &str| {
        if !lens.is_empty() && seen.insert(lens.to_ascii_lowercase()) {
            target.push(lens.to_string());
        }
    };

    let completely_unrendered = file.budget_omitted && rendered_changed == 0;
    let clipped = file.budget_omitted && rendered_changed > 0;

    if file.budget_omitted {
        let note = file
            .budget_omission_note
            .clone()
            .unwrap_or_else(|| "diff omitted due to size or line budget".to_string());
        omissions.push(OmissionDetail::new(
            OmissionReason::ExceededDiffBudget,
            note,
        ));
    }

    let mut any_reviewer_inspected = false;
    let mut any_reviewer_failed_or_partial = false;

    for (idx, r) in ctx.reviewers.iter().enumerate() {
        if !applies(&r.lens) {
            continue;
        }
        let assignment = ReviewerAssignment {
            reviewer: r.reviewer.clone(),
            lens: r.lens.clone(),
            provider: r.provider.clone(),
            status: r.effective_status.to_string(),
        };
        assigned_reviewers.push(assignment.clone());
        push_lens(&mut assigned_lenses, &mut assigned_lens_keys, &r.lens);

        let summary = &mut reviewer_summaries[idx];
        summary.files_assigned += 1;

        if completely_unrendered {
            summary.files_omitted += 1;
            summary.lines_omitted = summary.lines_omitted.saturating_add(changed_lines);
            continue;
        }

        match r.kind {
            ReviewerOutcome::Done => {
                any_reviewer_inspected = true;
                completed_reviewers.push(assignment);
                push_lens(&mut completed_lenses, &mut completed_lens_keys, &r.lens);
                if clipped {
                    summary.files_partial += 1;
                    summary.lines_covered = summary.lines_covered.saturating_add(rendered_changed);
                    summary.lines_omitted = summary
                        .lines_omitted
                        .saturating_add(changed_lines.saturating_sub(rendered_changed));
                } else {
                    summary.files_covered += 1;
                    summary.lines_covered = summary.lines_covered.saturating_add(changed_lines);
                }
            }
            ReviewerOutcome::Partial => {
                any_reviewer_inspected = true;
                any_reviewer_failed_or_partial = true;
                summary.files_partial += 1;
                summary.lines_covered = summary.lines_covered.saturating_add(rendered_changed);
                summary.lines_omitted = summary
                    .lines_omitted
                    .saturating_add(changed_lines.saturating_sub(rendered_changed));
                let detail = r
                    .note
                    .as_deref()
                    .map(|n| format!("reviewer '{}' finished only partially ({n})", r.reviewer))
                    .unwrap_or_else(|| {
                        format!("reviewer '{}' finished only partially", r.reviewer)
                    });
                omissions.push(OmissionDetail::new(OmissionReason::LensSkipped, detail));
            }
            ReviewerOutcome::Skipped => {
                summary.files_omitted += 1;
                summary.lines_omitted = summary.lines_omitted.saturating_add(changed_lines);
                let lens_key = r.lens.to_ascii_lowercase();
                let covered_by_sibling = ctx.cleanly_covered_lenses.contains(&lens_key);
                if !covered_by_sibling {
                    any_reviewer_failed_or_partial = true;
                    noted_skipped_lenses.insert(lens_key);
                    let detail = r
                        .note
                        .as_deref()
                        .map(|n| {
                            format!(
                                "lens '{}' skipped on '{}' without a completing sibling ({n})",
                                r.lens, r.reviewer
                            )
                        })
                        .unwrap_or_else(|| {
                            format!(
                                "lens '{}' skipped on '{}' without a completing sibling",
                                r.lens, r.reviewer
                            )
                        });
                    omissions.push(OmissionDetail::new(OmissionReason::LensSkipped, detail));
                }
            }
            ReviewerOutcome::Failed => {
                any_reviewer_failed_or_partial = true;
                summary.files_omitted += 1;
                summary.lines_omitted = summary.lines_omitted.saturating_add(changed_lines);
                let detail = match &r.note {
                    Some(n) => format!(
                        "reviewer '{}' (lens '{}', provider '{}') did not finish (status: {}: {n})",
                        r.reviewer, r.lens, r.provider, r.effective_status
                    ),
                    None => format!(
                        "reviewer '{}' (lens '{}', provider '{}') did not finish (status: {})",
                        r.reviewer, r.lens, r.provider, r.effective_status
                    ),
                };
                omissions.push(OmissionDetail::new(OmissionReason::ReviewerFailed, detail));
            }
        }
    }

    // Record any planned or explicitly skipped lenses applicable to this file.
    for s in ctx.skipped_lenses {
        if !applies(&s.lens) {
            continue;
        }
        let lens_key = s.lens.to_ascii_lowercase();
        push_lens(&mut assigned_lenses, &mut assigned_lens_keys, &s.lens);
        if !completed_lens_keys.contains(&lens_key) && !noted_skipped_lenses.contains(&lens_key) {
            omissions.push(OmissionDetail::new(
                OmissionReason::LensSkipped,
                format!("lens '{}' skipped: {}", s.lens, s.reason),
            ));
        }
    }

    if assigned_reviewers.is_empty() && omissions.is_empty() {
        omissions.push(OmissionDetail::new(
            OmissionReason::LensSkipped,
            "no reviewers were assigned to this file",
        ));
    }

    // Deduplicate and deterministically sort omissions.
    omissions.sort();
    omissions.dedup();

    let (status, covered_lines) = if completely_unrendered || !any_reviewer_inspected {
        (CoverageStatus::Omitted, 0)
    } else if clipped || any_reviewer_failed_or_partial || !omissions.is_empty() {
        (CoverageStatus::Partial, rendered_changed)
    } else {
        (CoverageStatus::Covered, changed_lines)
    };
    let omitted_lines = changed_lines.saturating_sub(covered_lines);

    FileCoverage {
        path: file.path.clone(),
        old_path: file.old_path.clone(),
        added_ranges: file.added_ranges.clone(),
        deleted_ranges: file.deleted_ranges.clone(),
        added_lines: file.added_lines,
        deleted_lines: file.deleted_lines,
        changed_lines,
        covered_lines,
        omitted_lines,
        assigned_reviewers,
        completed_reviewers,
        assigned_lenses,
        completed_lenses,
        status,
        omissions,
    }
}

fn excluded_file(
    file: &DiffFileEntry,
    changed_lines: u64,
    omission: OmissionDetail,
) -> FileCoverage {
    FileCoverage {
        path: file.path.clone(),
        old_path: file.old_path.clone(),
        added_ranges: file.added_ranges.clone(),
        deleted_ranges: file.deleted_ranges.clone(),
        added_lines: file.added_lines,
        deleted_lines: file.deleted_lines,
        changed_lines,
        covered_lines: 0,
        omitted_lines: changed_lines,
        assigned_reviewers: Vec::new(),
        completed_reviewers: Vec::new(),
        assigned_lenses: Vec::new(),
        completed_lenses: Vec::new(),
        status: CoverageStatus::Omitted,
        omissions: vec![omission],
    }
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod coverage_tests;
