//! Finding lineage & human-decision carryover across file renames and edits
//! (OT-15.01).
//!
//! Tracks each finding's stable content fingerprint (`normalized_snippet_hash`,
//! `symbol_anchor`, `rule_or_category`, `path`, `line_range`) across revisions:
//! - **Pure rename** (or rename + unrelated edits elsewhere in the file, or
//!   whitespace/re-indentation-only churn): carries over the prior human
//!   decision (`dismissed`, `wont_fix`, `accepted`, `resolved`) seamlessly to
//!   the new path and translated line range, recording
//!   `carried_over_from_path` and `decision_preserved: true`.
//! - **Rename + material behavioral change**: preserves decisions on untouched
//!   findings in the renamed file and reopens **only** the specific finding(s)
//!   whose anchored code / behavioral condition materially changed, recording
//!   `reopened_reason`, `previous_decision`, and `snippet_hash_delta`.

use std::collections::BTreeMap;

use otto_core::finding::{Finding, FindingStatus};
use otto_core::Result;
use otto_state::review_findings::{
    compute_finding_fingerprint, normalize_code_snippet, normalize_finding_path,
    normalized_snippet_hash, sha256_hex,
};
use otto_state::{FindingEventsRepo, ReviewFindingsRepo};
use serde::{Deserialize, Serialize};

use crate::diff::{compress_line_ranges, parse_unified_diff, LineRange, ParsedDiff};

// ---------------------------------------------------------------------------
// Public domain types
// ---------------------------------------------------------------------------

/// Human triage decision tracked across review revisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HumanDecision {
    Open,
    Dismissed,
    WontFix,
    Accepted,
    Resolved,
}

impl HumanDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Dismissed => "dismissed",
            Self::WontFix => "wont_fix",
            Self::Accepted => "accepted",
            Self::Resolved => "resolved",
        }
    }

    /// Whether a human has already recorded a non-open disposition.
    pub const fn is_decided(self) -> bool {
        !matches!(self, Self::Open)
    }

    /// Parse canonical lineage decision tokens as well as `FindingStatus` aliases.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "dismissed" | "false_positive" | "declined" => Some(Self::Dismissed),
            "wont_fix" | "wontfix" | "waived" => Some(Self::WontFix),
            "accepted" => Some(Self::Accepted),
            "resolved" | "fixed" | "verified" => Some(Self::Resolved),
            _ => None,
        }
    }

    /// Map a persisted [`FindingStatus`] onto its lineage [`HumanDecision`].
    pub const fn from_finding_status(status: FindingStatus) -> Self {
        match status {
            FindingStatus::Open => Self::Open,
            FindingStatus::FalsePositive => Self::Dismissed,
            FindingStatus::Waived => Self::WontFix,
            FindingStatus::Accepted => Self::Accepted,
            FindingStatus::Fixed | FindingStatus::Verified => Self::Resolved,
        }
    }

    /// Map a lineage [`HumanDecision`] back onto the persisted [`FindingStatus`].
    pub const fn to_finding_status(self) -> FindingStatus {
        match self {
            Self::Open => FindingStatus::Open,
            Self::Dismissed => FindingStatus::FalsePositive,
            Self::WontFix => FindingStatus::Waived,
            Self::Accepted => FindingStatus::Accepted,
            Self::Resolved => FindingStatus::Verified,
        }
    }
}

/// Stable content-anchored identity for a review finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentFingerprint {
    /// SHA-256 hex digest of the normalized anchored code snippet.
    pub normalized_snippet_hash: String,
    /// Optional enclosing symbol (function, method, struct, rule block).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_anchor: Option<String>,
    /// Optional rule id or category (e.g. `"security"`, `"auth-expiry"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_or_category: Option<String>,
    /// Normalized repo-relative file path.
    pub path: String,
    /// Inclusive 1-based line range `[start, end]` in `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_range: Option<LineRange>,
}

impl ContentFingerprint {
    /// Build a [`ContentFingerprint`] by hashing `snippet` via
    /// [`normalized_snippet_hash`] and normalizing path/anchor metadata.
    pub fn from_snippet(
        path: impl AsRef<str>,
        line_range: Option<LineRange>,
        snippet: &str,
        symbol_anchor: Option<String>,
        rule_or_category: Option<String>,
    ) -> Self {
        let norm_path = normalize_finding_path(path.as_ref()).to_string();
        let clean_symbol = symbol_anchor
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clean_rule = rule_or_category
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        Self {
            normalized_snippet_hash: normalized_snippet_hash(snippet),
            symbol_anchor: clean_symbol,
            rule_or_category: clean_rule,
            path: norm_path,
            line_range: line_range.filter(|r| !r.is_empty()),
        }
    }

    /// Path- and line-independent identity key for matching across renames and
    /// line shifts.
    pub fn stable_content_id(&self) -> String {
        let sym = self.symbol_anchor.as_deref().unwrap_or("");
        let rule = self.rule_or_category.as_deref().unwrap_or("");
        let payload = format!(
            "lineage:v1|{}|{}|{}",
            self.normalized_snippet_hash, sym, rule
        );
        sha256_hex(payload.as_bytes())
    }

    /// Return a relocated copy anchored at `new_path` / `new_line_range` (and
    /// optionally an updated snippet hash after a behavioral change).
    pub fn relocate(
        &self,
        new_path: String,
        new_line_range: Option<LineRange>,
        new_snippet_hash: Option<String>,
    ) -> Self {
        Self {
            normalized_snippet_hash: new_snippet_hash
                .unwrap_or_else(|| self.normalized_snippet_hash.clone()),
            symbol_anchor: self.symbol_anchor.clone(),
            rule_or_category: self.rule_or_category.clone(),
            path: normalize_finding_path(&new_path).to_string(),
            line_range: new_line_range.filter(|r| !r.is_empty()),
        }
    }

    /// Compute the persisted `review_findings.fingerprint` key for this location.
    pub fn storage_fingerprint(&self, repo_id: &str, pr_number: Option<u64>) -> String {
        let anchor = format!("lineage:{}", self.stable_content_id());
        compute_finding_fingerprint(
            repo_id,
            pr_number.unwrap_or(0),
            Some(self.path.as_str()),
            self.rule_or_category.as_deref(),
            &anchor,
        )
    }
}

/// A prior finding together with its recorded human decision and content anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriorFindingRecord {
    pub finding_id: String,
    pub fingerprint: ContentFingerprint,
    pub decision: HumanDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    /// Optional raw code snippet captured when the finding was originally anchored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_snippet: Option<String>,
}

impl PriorFindingRecord {
    /// Construct a [`PriorFindingRecord`] from a persisted [`Finding`] row and
    /// its anchored code snippet.
    pub fn from_finding(finding: &Finding, snippet: &str, symbol_anchor: Option<String>) -> Self {
        let line_range = finding
            .line
            .map(|start| LineRange::new(start, finding.line_end.unwrap_or(start).max(start)));
        let path = finding.path.as_deref().unwrap_or("");
        let fp = ContentFingerprint::from_snippet(
            path,
            line_range,
            snippet,
            symbol_anchor,
            finding.category.clone(),
        );
        Self {
            finding_id: finding.id.clone(),
            fingerprint: fp,
            decision: HumanDecision::from_finding_status(finding.status),
            decided_by: finding.approved_by.clone().or_else(|| {
                (!finding.reviewer.trim().is_empty()).then(|| finding.reviewer.clone())
            }),
            decision_note: finding.approval_decision.clone(),
            original_snippet: (!snippet.is_empty()).then(|| snippet.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Diff / rename representation for revision transitions
// ---------------------------------------------------------------------------

/// Contiguous edit cluster (consecutive `-`/`+` lines bounded by context lines)
/// inside a unified diff hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditBlock {
    /// Removed `(1-based old line, raw content without '-')`.
    pub old_lines: Vec<(u32, String)>,
    /// Added `(1-based new line, raw content without '+')`.
    pub new_lines: Vec<(u32, String)>,
}

impl EditBlock {
    fn old_range(&self) -> Option<LineRange> {
        let first = self.old_lines.first()?.0;
        let last = self.old_lines.last()?.0;
        Some(LineRange::new(first, last))
    }

    fn new_range(&self) -> Option<LineRange> {
        let first = self.new_lines.first()?.0;
        let last = self.new_lines.last()?.0;
        Some(LineRange::new(first, last))
    }

    fn is_material_change(&self) -> bool {
        let old_joined = self
            .old_lines
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let new_joined = self
            .new_lines
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        normalize_code_snippet(&old_joined) != normalize_code_snippet(&new_joined)
    }

    fn hash_pair(&self) -> (String, String) {
        let old_joined = self
            .old_lines
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let new_joined = self
            .new_lines
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        (
            normalized_snippet_hash(&old_joined),
            normalized_snippet_hash(&new_joined),
        )
    }
}

/// Exact hunk mapping extracted from a unified diff hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunkDetail {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    /// Exact `(old_line, new_line)` pairs for unmodified context lines in this hunk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_map: Vec<(u32, u32)>,
    /// Contiguous `-`/`+` replacement/insertion/deletion clusters inside this hunk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edit_blocks: Vec<EditBlock>,
}

/// Revision transition for a single file (`old_path` -> `new_path`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRevisionChange {
    pub old_path: String,
    pub new_path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<DiffHunkDetail>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_ranges: Vec<LineRange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_ranges: Vec<LineRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_content: Option<String>,
}

impl FileRevisionChange {
    pub fn is_rename(&self) -> bool {
        self.old_path != self.new_path
    }

    pub fn is_pure_rename(&self) -> bool {
        self.is_rename()
            && self.hunks.is_empty()
            && self.added_ranges.is_empty()
            && self.deleted_ranges.is_empty()
    }
}

/// Revision changeset combining git rename mappings, hunk change ranges, and
/// optional file contents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionChangeset {
    /// Changes keyed by normalized `old_path`.
    pub files: BTreeMap<String, FileRevisionChange>,
    /// Explicit `old_path -> new_path` rename map.
    pub rename_map: BTreeMap<String, String>,
}

impl RevisionChangeset {
    /// Parse a unified git diff (including `rename from` / `rename to` headers
    /// and hunk bodies) into a [`RevisionChangeset`].
    pub fn from_unified_diff(diff: &str) -> Self {
        let parsed = parse_unified_diff(diff);
        let mut cs = Self::from_parsed_diff(&parsed);
        let hunks_by_old = parse_hunk_details_by_old_path(diff);
        for (old_path, hunks) in hunks_by_old {
            if let Some(entry) = cs.files.get_mut(&old_path) {
                entry.hunks = hunks;
            }
        }
        cs
    }

    /// Build a [`RevisionChangeset`] from an already-parsed [`ParsedDiff`].
    pub fn from_parsed_diff(parsed: &ParsedDiff) -> Self {
        let mut cs = Self::default();
        for f in &parsed.files {
            let new_path = normalize_finding_path(&f.path).to_string();
            let old_path = f
                .old_path
                .as_deref()
                .map(normalize_finding_path)
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| new_path.clone());
            if old_path.is_empty() {
                continue;
            }
            if old_path != new_path {
                cs.rename_map.insert(old_path.clone(), new_path.clone());
            }
            cs.files.insert(
                old_path.clone(),
                FileRevisionChange {
                    old_path,
                    new_path,
                    hunks: Vec::new(),
                    added_ranges: f.added_ranges.clone(),
                    deleted_ranges: f.deleted_ranges.clone(),
                    old_content: None,
                    new_content: None,
                },
            );
        }
        cs
    }

    /// Build a [`RevisionChangeset`] from explicit `old_path -> new_path` rename pairs.
    pub fn from_renames(renames: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut cs = Self::default();
        for (raw_old, raw_new) in renames {
            let old_path = normalize_finding_path(&raw_old).to_string();
            let new_path = normalize_finding_path(&raw_new).to_string();
            if old_path.is_empty() || new_path.is_empty() {
                continue;
            }
            if old_path != new_path {
                cs.rename_map.insert(old_path.clone(), new_path.clone());
            }
            cs.files
                .entry(old_path.clone())
                .or_insert_with(|| FileRevisionChange {
                    old_path,
                    new_path,
                    ..Default::default()
                });
        }
        cs
    }

    /// Attach or merge explicit hunk ranges for a file transition.
    pub fn with_hunk_ranges(
        &mut self,
        old_path: &str,
        new_path: &str,
        deleted_ranges: Vec<LineRange>,
        added_ranges: Vec<LineRange>,
    ) -> &mut Self {
        let old_norm = normalize_finding_path(old_path).to_string();
        let new_norm = normalize_finding_path(new_path).to_string();
        if old_norm.is_empty() || new_norm.is_empty() {
            return self;
        }
        if old_norm != new_norm {
            self.rename_map.insert(old_norm.clone(), new_norm.clone());
        }
        let entry = self
            .files
            .entry(old_norm.clone())
            .or_insert_with(|| FileRevisionChange {
                old_path: old_norm,
                new_path: new_norm.clone(),
                ..Default::default()
            });
        entry.new_path = new_norm;
        entry.deleted_ranges = deleted_ranges;
        entry.added_ranges = added_ranges;
        self
    }

    /// Attach full old/new file contents for exact snippet-hash verification.
    pub fn with_file_contents(
        &mut self,
        old_path: &str,
        old_content: Option<String>,
        new_content: Option<String>,
    ) -> &mut Self {
        let old_norm = normalize_finding_path(old_path).to_string();
        let new_norm = self
            .rename_map
            .get(&old_norm)
            .cloned()
            .unwrap_or_else(|| old_norm.clone());
        let entry = self
            .files
            .entry(old_norm.clone())
            .or_insert_with(|| FileRevisionChange {
                old_path: old_norm,
                new_path: new_norm,
                ..Default::default()
            });
        entry.old_content = old_content;
        entry.new_content = new_content;
        self
    }

    /// Resolve the destination path for `old_path` if renamed.
    pub fn new_path_for(&self, old_path: &str) -> Option<&str> {
        let norm = normalize_finding_path(old_path);
        self.rename_map.get(norm).map(String::as_str)
    }
}

// ---------------------------------------------------------------------------
// Lineage evaluation outcomes
// ---------------------------------------------------------------------------

/// Action taken by the lineage engine for a prior finding on the new revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineageAction {
    /// Finding's anchored code did not materially change; prior human decision
    /// carries over seamlessly (including across renames and unrelated edits).
    PreserveDecision,
    /// Finding's anchored code / behavioral condition materially changed;
    /// reopen ONLY this finding so it must be re-reviewed.
    Reopen,
    /// Finding was already open; relocate its path/line range through any
    /// rename or line shift.
    KeepOpen,
}

/// Recorded hash and line-range delta when a finding's anchored code changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetHashDelta {
    pub before_hash: String,
    pub after_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_old_ranges: Vec<LineRange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_new_ranges: Vec<LineRange>,
}

/// Per-finding evaluation produced by [`evaluate_finding_lineage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingLineageOutcome {
    pub finding_id: String,
    pub action: LineageAction,
    pub previous_path: String,
    pub new_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_line_range: Option<LineRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line_range: Option<LineRange>,
    pub previous_decision: HumanDecision,
    pub resulting_decision: HumanDecision,
    /// Populated when carried over across a file rename (`previous_path != new_path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_over_from_path: Option<String>,
    /// True when a prior human decision was preserved intact.
    pub decision_preserved: bool,
    /// Human-readable reason when `action == LineageAction::Reopen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_reason: Option<String>,
    /// Diff/snippet hash delta when the anchored region materially changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet_hash_delta: Option<SnippetHashDelta>,
    /// Updated content fingerprint at the new revision.
    pub updated_fingerprint: ContentFingerprint,
}

/// Summary report for a batch of prior findings evaluated against a revision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageBatchReport {
    pub outcomes: Vec<FindingLineageOutcome>,
    pub preserved_count: usize,
    pub reopened_count: usize,
    pub kept_open_count: usize,
    pub renamed_count: usize,
}

// ---------------------------------------------------------------------------
// Core lineage evaluation engine
// ---------------------------------------------------------------------------

/// Evaluate one prior finding against a [`RevisionChangeset`], determining
/// whether its prior human decision carries over or whether a material
/// behavioral change in its anchored region requires reopening it.
pub fn evaluate_finding_lineage(
    prior: &PriorFindingRecord,
    changeset: &RevisionChangeset,
) -> FindingLineageOutcome {
    let old_path = normalize_finding_path(&prior.fingerprint.path).to_string();
    let old_range = prior.fingerprint.line_range;

    let (file_change, matched_by_new_path) = match changeset.files.get(&old_path) {
        Some(fc) => (fc, false),
        None => match changeset.files.values().find(|fc| fc.new_path == old_path) {
            // Cumulative PR diff fallback: if the finding was already carried
            // over to `new_path` in an earlier review of the same PR, a later
            // cumulative `merge-base..HEAD` diff still keys the file by its
            // pre-rename `old_path`. Match on `new_path` so subsequent edits on
            // the renamed file still trigger selective reopening (OT-15.01).
            Some(fc) => (fc, true),
            None => {
                // File was not touched in this revision at all.
                let preserved = prior.decision.is_decided();
                let action = if preserved {
                    LineageAction::PreserveDecision
                } else {
                    LineageAction::KeepOpen
                };
                return FindingLineageOutcome {
                    finding_id: prior.finding_id.clone(),
                    action,
                    previous_path: old_path.clone(),
                    new_path: old_path,
                    previous_line_range: old_range,
                    new_line_range: old_range,
                    previous_decision: prior.decision,
                    resulting_decision: prior.decision,
                    carried_over_from_path: None,
                    decision_preserved: preserved,
                    reopened_reason: None,
                    snippet_hash_delta: None,
                    updated_fingerprint: prior.fingerprint.clone(),
                };
            }
        },
    };

    let new_path = file_change.new_path.clone();
    let carried_over_from_path = (new_path != old_path).then(|| old_path.clone());

    // Pure rename (zero hunks, zero line edits, and no conflicting content hash).
    if file_change.is_pure_rename() && file_change.new_content.is_none() {
        return build_preserved_or_open(
            prior,
            old_path,
            new_path,
            old_range,
            old_range,
            carried_over_from_path,
            None,
        );
    }

    // Translate the finding's anchored line range across hunks (when already
    // relocated to `new_path`, coordinates are already in `new_path` space).
    let translated_range = if matched_by_new_path {
        old_range
    } else {
        old_range.map(|r| translate_line_range(r, file_change))
    };

    // Detect whether the anchored code / behavioral condition materially changed.
    let material = detect_material_change(prior, file_change, old_range, translated_range);

    match material {
        MaterialChangeCheck::Unchanged { effective_range } => build_preserved_or_open(
            prior,
            old_path,
            new_path,
            old_range,
            effective_range,
            carried_over_from_path,
            None,
        ),
        MaterialChangeCheck::Changed {
            effective_range,
            delta,
            detail,
        } => {
            let updated_fp = prior.fingerprint.relocate(
                new_path.clone(),
                effective_range,
                Some(delta.after_hash.clone()),
            );
            if prior.decision.is_decided() {
                let rename_prefix = match carried_over_from_path.as_deref() {
                    Some(from) => format!("after rename `{from}` -> `{new_path}`: "),
                    None => format!("in `{new_path}`: "),
                };
                let reason = format!(
                    "Reopened prior `{}` decision {rename_prefix}{detail}",
                    prior.decision.as_str()
                );
                FindingLineageOutcome {
                    finding_id: prior.finding_id.clone(),
                    action: LineageAction::Reopen,
                    previous_path: old_path,
                    new_path,
                    previous_line_range: old_range,
                    new_line_range: effective_range,
                    previous_decision: prior.decision,
                    resulting_decision: HumanDecision::Open,
                    carried_over_from_path,
                    decision_preserved: false,
                    reopened_reason: Some(reason),
                    snippet_hash_delta: Some(delta),
                    updated_fingerprint: updated_fp,
                }
            } else {
                FindingLineageOutcome {
                    finding_id: prior.finding_id.clone(),
                    action: LineageAction::KeepOpen,
                    previous_path: old_path,
                    new_path,
                    previous_line_range: old_range,
                    new_line_range: effective_range,
                    previous_decision: prior.decision,
                    resulting_decision: HumanDecision::Open,
                    carried_over_from_path,
                    decision_preserved: false,
                    reopened_reason: None,
                    snippet_hash_delta: Some(delta),
                    updated_fingerprint: updated_fp,
                }
            }
        }
    }
}

/// Evaluate a slice of prior findings against a [`RevisionChangeset`].
pub fn evaluate_lineage_batch(
    priors: &[PriorFindingRecord],
    changeset: &RevisionChangeset,
) -> LineageBatchReport {
    let mut report = LineageBatchReport {
        outcomes: Vec::with_capacity(priors.len()),
        ..Default::default()
    };
    for prior in priors {
        let outcome = evaluate_finding_lineage(prior, changeset);
        if outcome.carried_over_from_path.is_some() {
            report.renamed_count += 1;
        }
        match outcome.action {
            LineageAction::PreserveDecision => report.preserved_count += 1,
            LineageAction::Reopen => report.reopened_count += 1,
            LineageAction::KeepOpen => report.kept_open_count += 1,
        }
        report.outcomes.push(outcome);
    }
    report
}

/// Evaluate lineage and persist rename carryovers + material-change reopens to
/// SQLite (`review_findings` + immutable `finding_events` audit entries) with
/// zero schema changes.
#[allow(clippy::too_many_arguments)]
pub async fn apply_lineage_to_store(
    findings: &ReviewFindingsRepo,
    events: &FindingEventsRepo,
    workspace_id: &str,
    repo_id: &str,
    pr_number: Option<u64>,
    priors: &[PriorFindingRecord],
    changeset: &RevisionChangeset,
    actor: &str,
) -> Result<LineageBatchReport> {
    let report = evaluate_lineage_batch(priors, changeset);
    for outcome in &report.outcomes {
        let new_fp = outcome
            .updated_fingerprint
            .storage_fingerprint(repo_id, pr_number);
        let new_line = outcome.new_line_range.map(|r| r.start);
        let new_line_end = outcome
            .new_line_range
            .and_then(|r| (r.end > r.start).then_some(r.end));

        match outcome.action {
            LineageAction::PreserveDecision => {
                let relocated = outcome.carried_over_from_path.is_some()
                    || outcome.new_line_range != outcome.previous_line_range;
                if relocated {
                    findings
                        .apply_rename_carryover(
                            &outcome.finding_id,
                            &outcome.new_path,
                            new_line,
                            new_line_end,
                            &new_fp,
                        )
                        .await?;
                    let status_str = outcome.resulting_decision.to_finding_status().as_str();
                    events
                        .append(
                            &outcome.finding_id,
                            workspace_id,
                            "decision_carried_over",
                            actor,
                            Some(status_str),
                            Some(status_str),
                            serde_json::json!({
                                "carried_over_from_path": outcome.carried_over_from_path,
                                "new_path": outcome.new_path,
                                "previous_line_range": outcome.previous_line_range,
                                "new_line_range": outcome.new_line_range,
                                "decision": outcome.resulting_decision.as_str(),
                                "decision_preserved": outcome.decision_preserved,
                            }),
                        )
                        .await?;
                }
            }
            LineageAction::Reopen => {
                findings
                    .reopen_after_material_change(
                        &outcome.finding_id,
                        &outcome.new_path,
                        new_line,
                        new_line_end,
                        &new_fp,
                        actor,
                    )
                    .await?;
                let from_status = outcome.previous_decision.to_finding_status().as_str();
                events
                    .append(
                        &outcome.finding_id,
                        workspace_id,
                        "reopened_material_change",
                        actor,
                        Some(from_status),
                        Some(FindingStatus::Open.as_str()),
                        serde_json::json!({
                            "carried_over_from_path": outcome.carried_over_from_path,
                            "new_path": outcome.new_path,
                            "previous_line_range": outcome.previous_line_range,
                            "new_line_range": outcome.new_line_range,
                            "previous_decision": outcome.previous_decision.as_str(),
                            "reopened_reason": outcome.reopened_reason,
                            "snippet_hash_delta": outcome.snippet_hash_delta,
                        }),
                    )
                    .await?;
            }
            LineageAction::KeepOpen => {
                let relocated = outcome.carried_over_from_path.is_some()
                    || outcome.new_line_range != outcome.previous_line_range;
                if relocated {
                    findings
                        .apply_rename_carryover(
                            &outcome.finding_id,
                            &outcome.new_path,
                            new_line,
                            new_line_end,
                            &new_fp,
                        )
                        .await?;
                }
            }
        }
    }
    Ok(report)
}

/// Production review pipeline hook (OT-15.01): load prior findings for
/// `(workspace_id, repo_id, pr_number)`, parse `diff_text` into a
/// [`RevisionChangeset`], run [`apply_lineage_to_store`] BEFORE finding
/// promotion, and return `(LineageBatchReport, updated_scope_findings)` so
/// carried-over / selectively reopened findings are matched directly during
/// promotion without requiring explicit prior claim IDs.
#[allow(clippy::too_many_arguments)]
pub async fn apply_review_lineage_from_diff(
    findings: &ReviewFindingsRepo,
    events: &FindingEventsRepo,
    workspace_id: &str,
    repo_id: &str,
    pr_number: u64,
    current_review_id: &str,
    diff_text: &str,
    actor: &str,
) -> Result<(LineageBatchReport, Vec<Finding>)> {
    let pr_opt = (pr_number != 0).then_some(pr_number);
    let existing = findings
        .list_for_scope(workspace_id, repo_id, pr_opt)
        .await?;
    let prior_rows: Vec<Finding> = existing
        .into_iter()
        .filter(|f| f.review_id != current_review_id)
        .collect();
    if prior_rows.is_empty() || diff_text.trim().is_empty() {
        let refreshed = findings
            .list_for_scope(workspace_id, repo_id, pr_opt)
            .await?;
        return Ok((LineageBatchReport::default(), refreshed));
    }

    let changeset = RevisionChangeset::from_unified_diff(diff_text);
    let priors: Vec<PriorFindingRecord> = prior_rows
        .iter()
        .map(|f| {
            let snippet = if !f.evidence.trim().is_empty() {
                f.evidence.as_str()
            } else {
                f.body.as_str()
            };
            PriorFindingRecord::from_finding(f, snippet, None)
        })
        .collect();

    let report = apply_lineage_to_store(
        findings,
        events,
        workspace_id,
        repo_id,
        pr_opt,
        &priors,
        &changeset,
        actor,
    )
    .await?;

    let refreshed = findings
        .list_for_scope(workspace_id, repo_id, pr_opt)
        .await?;
    Ok((report, refreshed))
}

// ---------------------------------------------------------------------------
// Internal helpers — material change detection, line translation, hunk parsing
// ---------------------------------------------------------------------------

enum MaterialChangeCheck {
    Unchanged {
        effective_range: Option<LineRange>,
    },
    Changed {
        effective_range: Option<LineRange>,
        delta: SnippetHashDelta,
        detail: String,
    },
}

fn build_preserved_or_open(
    prior: &PriorFindingRecord,
    old_path: String,
    new_path: String,
    old_range: Option<LineRange>,
    new_range: Option<LineRange>,
    carried_over_from_path: Option<String>,
    new_snippet_hash: Option<String>,
) -> FindingLineageOutcome {
    let preserved = prior.decision.is_decided();
    let action = if preserved {
        LineageAction::PreserveDecision
    } else {
        LineageAction::KeepOpen
    };
    let updated_fp = prior
        .fingerprint
        .relocate(new_path.clone(), new_range, new_snippet_hash);
    FindingLineageOutcome {
        finding_id: prior.finding_id.clone(),
        action,
        previous_path: old_path,
        new_path,
        previous_line_range: old_range,
        new_line_range: new_range,
        previous_decision: prior.decision,
        resulting_decision: prior.decision,
        carried_over_from_path,
        decision_preserved: preserved,
        reopened_reason: None,
        snippet_hash_delta: None,
        updated_fingerprint: updated_fp,
    }
}

fn detect_material_change(
    prior: &PriorFindingRecord,
    change: &FileRevisionChange,
    old_range: Option<LineRange>,
    translated_range: Option<LineRange>,
) -> MaterialChangeCheck {
    // 1. If full new file content is provided, compare the exact normalized
    //    snippet hash at the translated (or full-file) anchor region.
    if let Some(new_content) = change.new_content.as_deref() {
        let effective_range =
            expand_range_for_overlapping_blocks(old_range, translated_range, &change.hunks);
        let candidate_snippet = match effective_range {
            Some(r) => extract_line_range(new_content, r),
            None => new_content.to_string(),
        };
        let after_hash = normalized_snippet_hash(&candidate_snippet);
        if after_hash == prior.fingerprint.normalized_snippet_hash {
            return MaterialChangeCheck::Unchanged { effective_range };
        }
        let changed_old = overlapping_ranges(old_range, &change.deleted_ranges);
        let changed_new = overlapping_ranges(effective_range, &change.added_ranges);
        let detail = format!(
            "anchored snippet hash changed ({} -> {})",
            short_hash(&prior.fingerprint.normalized_snippet_hash),
            short_hash(&after_hash),
        );
        return MaterialChangeCheck::Changed {
            effective_range,
            delta: SnippetHashDelta {
                before_hash: prior.fingerprint.normalized_snippet_hash.clone(),
                after_hash,
                changed_old_ranges: changed_old,
                changed_new_ranges: changed_new,
            },
            detail,
        };
    }

    // 2. Diff-hunk mode with exact EditBlocks parsed from unified diff text.
    if !change.hunks.is_empty() {
        let mut material_old_ranges: Vec<LineRange> = Vec::new();
        let mut material_new_ranges: Vec<LineRange> = Vec::new();
        let mut block_before_snippets: Vec<String> = Vec::new();
        let mut block_after_snippets: Vec<String> = Vec::new();
        let effective_range =
            expand_range_for_overlapping_blocks(old_range, translated_range, &change.hunks);

        for hunk in &change.hunks {
            for block in &hunk.edit_blocks {
                let hits_old = match (old_range, block.old_range()) {
                    (Some(anchor), Some(br)) => ranges_overlap(anchor, br),
                    (None, Some(_)) => true,
                    _ => false,
                };
                let hits_new = match (effective_range, block.new_range()) {
                    (Some(anchor), Some(br)) => ranges_overlap(anchor, br),
                    (None, Some(_)) => true,
                    _ => false,
                };
                if (hits_old || hits_new) && block.is_material_change() {
                    if let Some(r) = block.old_range() {
                        material_old_ranges.push(r);
                    }
                    if let Some(r) = block.new_range() {
                        material_new_ranges.push(r);
                    }
                    let (b_old, b_new) = block.hash_pair();
                    block_before_snippets.push(b_old);
                    block_after_snippets.push(b_new);
                }
            }
        }

        if material_old_ranges.is_empty() && material_new_ranges.is_empty() {
            return MaterialChangeCheck::Unchanged { effective_range };
        }

        let after_hash = sha256_hex(
            format!(
                "hunk-delta|{}|{}|{}",
                prior.fingerprint.normalized_snippet_hash,
                block_before_snippets.join(","),
                block_after_snippets.join(",")
            )
            .as_bytes(),
        );
        let detail = format!(
            "anchored code modified by material diff hunk (old lines {}, new lines {}; hash {} -> {})",
            format_ranges(&material_old_ranges),
            format_ranges(&material_new_ranges),
            short_hash(&prior.fingerprint.normalized_snippet_hash),
            short_hash(&after_hash),
        );
        return MaterialChangeCheck::Changed {
            effective_range,
            delta: SnippetHashDelta {
                before_hash: prior.fingerprint.normalized_snippet_hash.clone(),
                after_hash,
                changed_old_ranges: material_old_ranges,
                changed_new_ranges: material_new_ranges,
            },
            detail,
        };
    }

    // 3. Range-only mode (constructed via `from_parsed_diff` / `with_hunk_ranges`).
    let changed_old = overlapping_ranges(old_range, &change.deleted_ranges);
    let changed_new = overlapping_ranges(translated_range, &change.added_ranges);
    if changed_old.is_empty() && changed_new.is_empty() {
        return MaterialChangeCheck::Unchanged {
            effective_range: translated_range,
        };
    }

    let after_hash = sha256_hex(
        format!(
            "range-delta|{}|{}|{}",
            prior.fingerprint.normalized_snippet_hash,
            format_ranges(&changed_old),
            format_ranges(&changed_new),
        )
        .as_bytes(),
    );
    let detail = format!(
        "anchored range overlapped changed lines (old {}, new {}; hash {} -> {})",
        format_ranges(&changed_old),
        format_ranges(&changed_new),
        short_hash(&prior.fingerprint.normalized_snippet_hash),
        short_hash(&after_hash),
    );
    MaterialChangeCheck::Changed {
        effective_range: translated_range,
        delta: SnippetHashDelta {
            before_hash: prior.fingerprint.normalized_snippet_hash.clone(),
            after_hash,
            changed_old_ranges: changed_old,
            changed_new_ranges: changed_new,
        },
        detail,
    }
}

fn expand_range_for_overlapping_blocks(
    old_range: Option<LineRange>,
    translated_range: Option<LineRange>,
    hunks: &[DiffHunkDetail],
) -> Option<LineRange> {
    let mut range = translated_range?;
    let anchor_old = old_range?;
    for hunk in hunks {
        for block in &hunk.edit_blocks {
            let hits_old = block
                .old_range()
                .is_some_and(|br| ranges_overlap(anchor_old, br));
            if hits_old {
                if let Some(nr) = block.new_range() {
                    range.start = range.start.min(nr.start);
                    range.end = range.end.max(nr.end);
                }
            }
        }
    }
    Some(range)
}

fn translate_line_range(range: LineRange, change: &FileRevisionChange) -> LineRange {
    let new_start = translate_line(range.start, change);
    let new_end = translate_line(range.end, change).max(new_start);
    LineRange::new(new_start, new_end)
}

fn translate_line(old_line: u32, change: &FileRevisionChange) -> u32 {
    if !change.hunks.is_empty() {
        let mut delta: i64 = 0;
        for hunk in &change.hunks {
            // Check exact context mapping first (survives edits adjacent to the anchor).
            if let Some(&(_, mapped_new)) = hunk.context_map.iter().find(|&&(o, _)| o == old_line) {
                return mapped_new;
            }
            if hunk.old_count == 0 {
                // Pure insertion at `old_start`: lines strictly after `old_start` shift.
                if hunk.old_start < old_line {
                    delta += i64::from(hunk.new_count);
                }
                continue;
            }
            let hunk_old_end = hunk
                .old_start
                .saturating_add(hunk.old_count.saturating_sub(1));
            if hunk_old_end < old_line {
                delta += i64::from(hunk.new_count) - i64::from(hunk.old_count);
            } else if old_line >= hunk.old_start && old_line <= hunk_old_end {
                // Deleted/modified line inside this hunk: map onto the hunk's new span.
                if hunk.new_count == 0 {
                    return hunk.new_start.max(1);
                }
                let off = old_line.saturating_sub(hunk.old_start);
                return hunk
                    .new_start
                    .saturating_add(off.min(hunk.new_count.saturating_sub(1)))
                    .max(1);
            }
        }
        return (i64::from(old_line) + delta).max(1) as u32;
    }

    // Fallback when only compressed ranges are available (no full hunk headers).
    let deleted_before: i64 = change
        .deleted_ranges
        .iter()
        .filter(|r| r.end < old_line)
        .map(|r| r.len() as i64)
        .sum();
    let added_before: i64 = change
        .added_ranges
        .iter()
        .filter(|r| r.end < old_line)
        .map(|r| r.len() as i64)
        .sum();
    (i64::from(old_line) + added_before - deleted_before).max(1) as u32
}

fn ranges_overlap(a: LineRange, b: LineRange) -> bool {
    !a.is_empty() && !b.is_empty() && a.start <= b.end && b.start <= a.end
}

fn overlapping_ranges(anchor: Option<LineRange>, ranges: &[LineRange]) -> Vec<LineRange> {
    match anchor {
        Some(a) => ranges
            .iter()
            .copied()
            .filter(|&r| ranges_overlap(a, r))
            .collect(),
        None => ranges.to_vec(),
    }
}

fn extract_line_range(content: &str, range: LineRange) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() || range.is_empty() {
        return String::new();
    }
    let start_idx = range.start.saturating_sub(1) as usize;
    if start_idx >= lines.len() {
        return String::new();
    }
    let end_idx = (range.end.saturating_sub(1) as usize).min(lines.len() - 1);
    lines[start_idx..=end_idx].join("\n")
}

fn short_hash(hash: &str) -> &str {
    let end = hash
        .char_indices()
        .nth(12)
        .map(|(i, _)| i)
        .unwrap_or(hash.len());
    &hash[..end]
}

fn format_ranges(ranges: &[LineRange]) -> String {
    if ranges.is_empty() {
        return "none".to_string();
    }
    ranges
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

// ---------------------------------------------------------------------------
// Unified-diff hunk detail parser (exact context + edit blocks)
// ---------------------------------------------------------------------------

fn parse_hunk_details_by_old_path(diff: &str) -> BTreeMap<String, Vec<DiffHunkDetail>> {
    let mut out: BTreeMap<String, Vec<DiffHunkDetail>> = BTreeMap::new();
    let lines: Vec<&str> = diff.lines().collect();
    let mut idx = 0usize;

    let mut cur_old: Option<String> = None;
    let mut cur_new: Option<String> = None;
    let mut cur_hunks: Vec<DiffHunkDetail> = Vec::new();
    let mut active_hunk: Option<HunkBuilder> = None;

    let flush_file = |old_p: &mut Option<String>,
                      new_p: &mut Option<String>,
                      hunks: &mut Vec<DiffHunkDetail>,
                      active: &mut Option<HunkBuilder>,
                      map: &mut BTreeMap<String, Vec<DiffHunkDetail>>| {
        if let Some(hb) = active.take() {
            hunks.push(hb.finish());
        }
        let key = old_p.take().or_else(|| new_p.take());
        *new_p = None;
        if let Some(path) = key {
            if !hunks.is_empty() {
                map.entry(path).or_default().append(hunks);
            }
        }
        hunks.clear();
    };

    while idx < lines.len() {
        let line = lines[idx];

        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_file(
                &mut cur_old,
                &mut cur_new,
                &mut cur_hunks,
                &mut active_hunk,
                &mut out,
            );
            let (o, n) = parse_git_diff_paths(rest);
            cur_old = o;
            cur_new = n;
            idx += 1;
            continue;
        }

        if let Some(hb) = active_hunk.as_mut() {
            if hb.in_hunk() {
                if let Some(content) = line.strip_prefix('+') {
                    hb.push_added(content);
                    idx += 1;
                    continue;
                }
                if let Some(content) = line.strip_prefix('-') {
                    hb.push_deleted(content);
                    idx += 1;
                    continue;
                }
                if line.starts_with(' ') {
                    hb.push_context();
                    idx += 1;
                    continue;
                }
                if line.starts_with("\\ ") {
                    idx += 1;
                    continue;
                }
                if line.is_empty() && hb.old_rem > 0 && hb.new_rem > 0 {
                    hb.push_context();
                    idx += 1;
                    continue;
                }
            }
            if let Some(done) = active_hunk.take() {
                cur_hunks.push(done.finish());
            }
        }

        if let Some(p) = line.strip_prefix("rename from ") {
            cur_old = clean_simple_path(p, false);
            idx += 1;
            continue;
        }
        if let Some(p) = line.strip_prefix("rename to ") {
            cur_new = clean_simple_path(p, false);
            idx += 1;
            continue;
        }
        if let Some(old_raw) = line.strip_prefix("--- ") {
            if let Some(new_raw) = lines.get(idx + 1).and_then(|n| n.strip_prefix("+++ ")) {
                let o = clean_simple_path(old_raw, true);
                let n = clean_simple_path(new_raw, true);
                if cur_old.is_none() && cur_new.is_none() {
                    cur_old = o;
                    cur_new = n;
                } else {
                    if o.is_some() && cur_old.is_none() {
                        cur_old = o;
                    }
                    if n.is_some() && cur_new.is_none() {
                        cur_new = n;
                    }
                }
                idx += 2;
                continue;
            }
        }

        if let Some((os, oc, ns, nc)) = parse_hunk_hdr(line) {
            if let Some(done) = active_hunk.take() {
                cur_hunks.push(done.finish());
            }
            active_hunk = Some(HunkBuilder::new(os, oc, ns, nc));
            idx += 1;
            continue;
        }

        idx += 1;
    }

    flush_file(
        &mut cur_old,
        &mut cur_new,
        &mut cur_hunks,
        &mut active_hunk,
        &mut out,
    );

    // Ensure hunks per file are sorted by old_start for deterministic line translation.
    for hunks in out.values_mut() {
        hunks.sort_by_key(|h| (h.old_start, h.new_start));
    }
    out
}

struct HunkBuilder {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    cur_old: u32,
    cur_new: u32,
    old_rem: u32,
    new_rem: u32,
    context_map: Vec<(u32, u32)>,
    edit_blocks: Vec<EditBlock>,
    cur_block: Option<EditBlock>,
}

impl HunkBuilder {
    fn new(old_start: u32, old_count: u32, new_start: u32, new_count: u32) -> Self {
        Self {
            old_start,
            old_count,
            new_start,
            new_count,
            cur_old: old_start,
            cur_new: new_start,
            old_rem: old_count,
            new_rem: new_count,
            context_map: Vec::new(),
            edit_blocks: Vec::new(),
            cur_block: None,
        }
    }

    const fn in_hunk(&self) -> bool {
        self.old_rem > 0 || self.new_rem > 0
    }

    fn flush_block(&mut self) {
        if let Some(block) = self.cur_block.take() {
            if !block.old_lines.is_empty() || !block.new_lines.is_empty() {
                self.edit_blocks.push(block);
            }
        }
    }

    fn push_context(&mut self) {
        self.flush_block();
        self.context_map.push((self.cur_old, self.cur_new));
        self.cur_old = self.cur_old.saturating_add(1);
        self.cur_new = self.cur_new.saturating_add(1);
        self.old_rem = self.old_rem.saturating_sub(1);
        self.new_rem = self.new_rem.saturating_sub(1);
    }

    fn push_deleted(&mut self, content: &str) {
        let block = self.cur_block.get_or_insert_with(|| EditBlock {
            old_lines: Vec::new(),
            new_lines: Vec::new(),
        });
        block.old_lines.push((self.cur_old, content.to_string()));
        self.cur_old = self.cur_old.saturating_add(1);
        self.old_rem = self.old_rem.saturating_sub(1);
    }

    fn push_added(&mut self, content: &str) {
        let block = self.cur_block.get_or_insert_with(|| EditBlock {
            old_lines: Vec::new(),
            new_lines: Vec::new(),
        });
        block.new_lines.push((self.cur_new, content.to_string()));
        self.cur_new = self.cur_new.saturating_add(1);
        self.new_rem = self.new_rem.saturating_sub(1);
    }

    fn finish(mut self) -> DiffHunkDetail {
        self.flush_block();
        DiffHunkDetail {
            old_start: self.old_start,
            old_count: self.old_count,
            new_start: self.new_start,
            new_count: self.new_count,
            context_map: self.context_map,
            edit_blocks: self.edit_blocks,
        }
    }
}

fn parse_hunk_hdr(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let end_idx = rest.find(" @@")?;
    let span = &rest[..end_idx];
    let (old_part, new_part) = span.split_once(" +")?;
    let (os, oc) = parse_span_pair(old_part)?;
    let (ns, nc) = parse_span_pair(new_part)?;
    Some((os, oc, ns, nc))
}

fn parse_span_pair(spec: &str) -> Option<(u32, u32)> {
    match spec.split_once(',') {
        Some((s, c)) => Some((s.parse().ok()?, c.parse().ok()?)),
        None => Some((spec.parse().ok()?, 1)),
    }
}

fn parse_git_diff_paths(rest: &str) -> (Option<String>, Option<String>) {
    let rest = rest.trim();
    if let Some(after_a) = rest.strip_prefix("a/") {
        if let Some((left, right)) = after_a.rsplit_once(" b/") {
            return (
                clean_simple_path(left, false),
                clean_simple_path(right, false),
            );
        }
    }
    if let Some((left, right)) = rest.split_once(' ') {
        return (
            clean_simple_path(left, true),
            clean_simple_path(right, true),
        );
    }
    (None, None)
}

fn clean_simple_path(raw: &str, strip_side: bool) -> Option<String> {
    let raw = raw.split('\t').next().unwrap_or(raw).trim();
    if raw.is_empty() || raw == "/dev/null" {
        return None;
    }
    let trimmed = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw);
    if trimmed.is_empty() || trimmed == "/dev/null" {
        return None;
    }
    let stripped = if strip_side {
        trimmed
            .strip_prefix("a/")
            .or_else(|| trimmed.strip_prefix("b/"))
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    let norm = normalize_finding_path(stripped);
    (!norm.is_empty()).then(|| norm.to_string())
}

/// Build compressed [`LineRange`]s from raw 1-based line numbers (convenience
/// re-export for lineage callers).
pub fn line_ranges_from_numbers(lines: &[u32]) -> Vec<LineRange> {
    compress_line_ranges(lines)
}

// ---------------------------------------------------------------------------
// Unit tests — OT-15.01 verification scenarios
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn make_prior(
        id: &str,
        path: &str,
        range: LineRange,
        snippet: &str,
        symbol: &str,
        rule: &str,
        decision: HumanDecision,
    ) -> PriorFindingRecord {
        PriorFindingRecord {
            finding_id: id.to_string(),
            fingerprint: ContentFingerprint::from_snippet(
                path,
                Some(range),
                snippet,
                Some(symbol.to_string()),
                Some(rule.to_string()),
            ),
            decision,
            decided_by: Some("alice".to_string()),
            decision_note: Some("reviewed".to_string()),
            original_snippet: Some(snippet.to_string()),
        }
    }

    #[test]
    fn pure_rename_preserves_all_human_decisions_seamlessly() {
        let diff = "\
diff --git a/src/auth.rs b/src/security/auth_guard.rs
similarity index 100%
rename from src/auth.rs
rename to src/security/auth_guard.rs
";
        let changeset = RevisionChangeset::from_unified_diff(diff);
        assert_eq!(
            changeset.new_path_for("src/auth.rs"),
            Some("src/security/auth_guard.rs")
        );

        let cases = [
            ("f-dismissed", HumanDecision::Dismissed),
            ("f-wont-fix", HumanDecision::WontFix),
            ("f-accepted", HumanDecision::Accepted),
            ("f-resolved", HumanDecision::Resolved),
        ];
        let priors: Vec<PriorFindingRecord> = cases
            .iter()
            .enumerate()
            .map(|(idx, (id, dec))| {
                let start = (idx as u32 + 1) * 10;
                make_prior(
                    id,
                    "src/auth.rs",
                    LineRange::new(start, start + 2),
                    "if token.is_expired(now) { return Err(AuthErr::Expired); }",
                    "verify_token",
                    "security",
                    *dec,
                )
            })
            .collect();

        let report = evaluate_lineage_batch(&priors, &changeset);
        assert_eq!(report.preserved_count, 4);
        assert_eq!(report.reopened_count, 0);
        assert_eq!(report.renamed_count, 4);

        for (outcome, (_, expected_dec)) in report.outcomes.iter().zip(cases.iter()) {
            assert_eq!(outcome.action, LineageAction::PreserveDecision);
            assert!(outcome.decision_preserved);
            assert_eq!(
                outcome.carried_over_from_path.as_deref(),
                Some("src/auth.rs")
            );
            assert_eq!(outcome.new_path, "src/security/auth_guard.rs");
            assert_eq!(outcome.previous_decision, *expected_dec);
            assert_eq!(outcome.resulting_decision, *expected_dec);
            assert!(outcome.reopened_reason.is_none());
            assert!(outcome.snippet_hash_delta.is_none());
            assert_eq!(
                outcome.updated_fingerprint.path,
                "src/security/auth_guard.rs"
            );
        }
    }

    #[test]
    fn rename_plus_edit_elsewhere_in_file_preserves_unrelated_finding_and_shifts_lines() {
        let diff = concat!(
            "diff --git a/src/auth.rs b/src/security/auth_guard.rs\n",
            "similarity index 85%\n",
            "rename from src/auth.rs\n",
            "rename to src/security/auth_guard.rs\n",
            "--- a/src/auth.rs\n",
            "+++ b/src/security/auth_guard.rs\n",
            "@@ -1,4 +1,7 @@\n",
            " use crate::error::AuthErr;\n",
            "+use crate::metrics::counter;\n",
            "+use crate::audit::record;\n",
            "+use std::time::SystemTime;\n",
            " \n",
            " pub fn check_rate_limit(req: &Req) -> bool {\n",
            "     req.count < 100\n",
        );
        let changeset = RevisionChangeset::from_unified_diff(diff);
        let prior = make_prior(
            "f-rate",
            "src/auth.rs",
            LineRange::new(6, 8),
            "pub fn check_rate_limit(req: &Req) -> bool {\n    req.count < 100\n}",
            "check_rate_limit",
            "rate-limit",
            HumanDecision::Dismissed,
        );

        let outcome = evaluate_finding_lineage(&prior, &changeset);
        assert_eq!(outcome.action, LineageAction::PreserveDecision);
        assert!(outcome.decision_preserved);
        assert_eq!(outcome.resulting_decision, HumanDecision::Dismissed);
        assert_eq!(
            outcome.carried_over_from_path.as_deref(),
            Some("src/auth.rs")
        );
        assert_eq!(outcome.new_path, "src/security/auth_guard.rs");
        // Three added import lines above line 6 shift [6, 8] -> [9, 11].
        assert_eq!(outcome.new_line_range, Some(LineRange::new(9, 11)));
        assert!(outcome.reopened_reason.is_none());
        assert!(outcome.snippet_hash_delta.is_none());
    }

    #[test]
    fn rename_plus_behavioral_edit_reopens_only_changed_finding_while_preserving_sibling() {
        // Rename `src/auth.rs` -> `src/security/auth_guard.rs` AND modify ONLY
        // `verify_token_expiry` (lines 12..=14) while leaving `check_rate_limit`
        // (lines 3..=5) completely untouched.
        let diff = concat!(
            "diff --git a/src/auth.rs b/src/security/auth_guard.rs\n",
            "similarity index 78%\n",
            "rename from src/auth.rs\n",
            "rename to src/security/auth_guard.rs\n",
            "--- a/src/auth.rs\n",
            "+++ b/src/security/auth_guard.rs\n",
            "@@ -10,7 +10,7 @@\n",
            " pub fn verify_token_expiry(now: u64, exp: u64) -> bool {\n",
            "     let skew = 5;\n",
            "-    now > exp\n",
            "+    now >= exp.saturating_add(skew)\n",
            " }\n",
            " \n",
            " pub fn footer() {}\n",
        );
        let changeset = RevisionChangeset::from_unified_diff(diff);

        let sibling_untouched = make_prior(
            "f-rate-limit",
            "src/auth.rs",
            LineRange::new(3, 5),
            "pub fn check_rate_limit(req: &Req) -> bool {\n    req.count < 100\n}",
            "check_rate_limit",
            "rate-limit",
            HumanDecision::Dismissed,
        );
        let changed_condition = make_prior(
            "f-token-expiry",
            "src/auth.rs",
            LineRange::new(11, 13),
            "    let skew = 5;\n    now > exp\n}",
            "verify_token_expiry",
            "auth-expiry",
            HumanDecision::WontFix,
        );

        let report = evaluate_lineage_batch(&[sibling_untouched, changed_condition], &changeset);
        assert_eq!(report.preserved_count, 1);
        assert_eq!(report.reopened_count, 1);
        assert_eq!(report.renamed_count, 2);

        // 1. Untouched sibling preserves its prior Dismissed decision across the rename.
        let o_sibling = &report.outcomes[0];
        assert_eq!(o_sibling.finding_id, "f-rate-limit");
        assert_eq!(o_sibling.action, LineageAction::PreserveDecision);
        assert!(o_sibling.decision_preserved);
        assert_eq!(o_sibling.previous_decision, HumanDecision::Dismissed);
        assert_eq!(o_sibling.resulting_decision, HumanDecision::Dismissed);
        assert_eq!(
            o_sibling.carried_over_from_path.as_deref(),
            Some("src/auth.rs")
        );
        assert_eq!(o_sibling.new_path, "src/security/auth_guard.rs");
        assert!(o_sibling.reopened_reason.is_none());
        assert!(o_sibling.snippet_hash_delta.is_none());

        // 2. Materially changed finding is reopened with full audit metadata.
        let o_changed = &report.outcomes[1];
        assert_eq!(o_changed.finding_id, "f-token-expiry");
        assert_eq!(o_changed.action, LineageAction::Reopen);
        assert!(!o_changed.decision_preserved);
        assert_eq!(o_changed.previous_decision, HumanDecision::WontFix);
        assert_eq!(o_changed.resulting_decision, HumanDecision::Open);
        assert_eq!(
            o_changed.carried_over_from_path.as_deref(),
            Some("src/auth.rs")
        );
        assert_eq!(o_changed.new_path, "src/security/auth_guard.rs");
        let reason = o_changed
            .reopened_reason
            .as_deref()
            .expect("reopened_reason recorded");
        assert!(reason.contains("wont_fix"));
        assert!(reason.contains("src/auth.rs"));
        assert!(reason.contains("src/security/auth_guard.rs"));
        let delta = o_changed
            .snippet_hash_delta
            .as_ref()
            .expect("snippet_hash_delta recorded");
        assert_ne!(delta.before_hash, delta.after_hash);
        assert_eq!(delta.changed_old_ranges, vec![LineRange::new(12, 12)]);
        assert_eq!(delta.changed_new_ranges, vec![LineRange::new(12, 12)]);
    }

    #[test]
    fn pure_reindentation_inside_anchor_does_not_falsely_reopen() {
        let diff = "\
diff --git a/src/auth.rs b/src/security/auth_guard.rs
rename from src/auth.rs
rename to src/security/auth_guard.rs
--- a/src/auth.rs
+++ b/src/security/auth_guard.rs
@@ -10,4 +10,4 @@
 pub fn verify(now: u64, exp: u64) -> bool {
-    now > exp
+        now > exp
 }
";
        let changeset = RevisionChangeset::from_unified_diff(diff);
        let prior = make_prior(
            "f-indent",
            "src/auth.rs",
            LineRange::new(10, 12),
            "pub fn verify(now: u64, exp: u64) -> bool {\n    now > exp\n}",
            "verify",
            "auth",
            HumanDecision::Accepted,
        );

        let outcome = evaluate_finding_lineage(&prior, &changeset);
        assert_eq!(outcome.action, LineageAction::PreserveDecision);
        assert!(outcome.decision_preserved);
        assert_eq!(outcome.resulting_decision, HumanDecision::Accepted);
        assert!(outcome.reopened_reason.is_none());
    }

    #[test]
    fn two_step_rename_then_behavior_change_with_full_file_contents() {
        let file_v1 = "\
fn guard_a(x: i32) -> bool {
    x > 0
}

fn guard_b(x: i32) -> bool {
    x < 100
}
";
        let file_v2_behavioral = "\
fn guard_a(x: i32) -> bool {
    x > 0
}

fn guard_b(x: i32) -> bool {
    x <= 250
}
";

        let p_a = make_prior(
            "f-a",
            "src/guards.rs",
            LineRange::new(1, 3),
            "fn guard_a(x: i32) -> bool {\n    x > 0\n}",
            "guard_a",
            "bounds",
            HumanDecision::Dismissed,
        );
        let p_b = make_prior(
            "f-b",
            "src/guards.rs",
            LineRange::new(5, 7),
            "fn guard_b(x: i32) -> bool {\n    x < 100\n}",
            "guard_b",
            "bounds",
            HumanDecision::Resolved,
        );

        // Step 1: pure rename (`src/guards.rs` -> `src/policy/guards.rs`).
        let mut rename_only = RevisionChangeset::from_renames([(
            "src/guards.rs".to_string(),
            "src/policy/guards.rs".to_string(),
        )]);
        rename_only.with_file_contents(
            "src/guards.rs",
            Some(file_v1.to_string()),
            Some(file_v1.to_string()),
        );
        let step1 = evaluate_lineage_batch(&[p_a.clone(), p_b.clone()], &rename_only);
        assert_eq!(step1.preserved_count, 2);
        assert_eq!(step1.reopened_count, 0);

        // Step 2: behavioral edit on `guard_b` in the renamed file.
        let carried_priors: Vec<PriorFindingRecord> = step1
            .outcomes
            .iter()
            .map(|o| PriorFindingRecord {
                finding_id: o.finding_id.clone(),
                fingerprint: o.updated_fingerprint.clone(),
                decision: o.resulting_decision,
                decided_by: Some("alice".to_string()),
                decision_note: None,
                original_snippet: None,
            })
            .collect();
        let mut step2_cs = RevisionChangeset::default();
        step2_cs.with_hunk_ranges(
            "src/policy/guards.rs",
            "src/policy/guards.rs",
            vec![LineRange::new(6, 6)],
            vec![LineRange::new(6, 6)],
        );
        step2_cs.with_file_contents(
            "src/policy/guards.rs",
            Some(file_v1.to_string()),
            Some(file_v2_behavioral.to_string()),
        );

        let step2 = evaluate_lineage_batch(&carried_priors, &step2_cs);
        assert_eq!(step2.preserved_count, 1);
        assert_eq!(step2.reopened_count, 1);
        assert_eq!(step2.outcomes[0].action, LineageAction::PreserveDecision);
        assert_eq!(
            step2.outcomes[0].resulting_decision,
            HumanDecision::Dismissed
        );
        assert_eq!(step2.outcomes[1].action, LineageAction::Reopen);
        assert_eq!(step2.outcomes[1].previous_decision, HumanDecision::Resolved);
        assert_eq!(step2.outcomes[1].resulting_decision, HumanDecision::Open);
        assert_ne!(
            step2.outcomes[1]
                .snippet_hash_delta
                .as_ref()
                .unwrap()
                .before_hash,
            step2.outcomes[1]
                .snippet_hash_delta
                .as_ref()
                .unwrap()
                .after_hash,
        );
    }

    #[tokio::test]
    async fn apply_lineage_to_store_persists_carryover_and_reopen_audit_events() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::open(&dir.path().join("lineage.sqlite"))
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
                path: "/tmp/lineage-fixture".into(),
                remote_url: None,
                provider: None,
                git_account_id: None,
            })
            .await
            .unwrap();
        let review = otto_state::ReviewsRepo::new(pool.clone())
            .create_review(&repo.id, 42)
            .await
            .unwrap();
        let findings_repo = ReviewFindingsRepo::new(pool.clone());
        let events_repo = FindingEventsRepo::new(pool);

        let review_id = review.id.as_str();
        let workspace_id = workspace.id.as_str();
        let repo_id = repo.id.as_str();
        let mk_new = |fp: &'static str, path: &'static str, line: i64, line_end: i64| {
            otto_state::NewFinding {
                review_id,
                workspace_id,
                repo_id,
                pr_number: Some(42),
                path: Some(path),
                line: Some(line),
                line_end: Some(line_end),
                severity: "high",
                category: Some("security"),
                title: "Guard check",
                body: "Potential bypass",
                evidence: "line evidence",
                agent_reasoning_summary: "reasoning",
                suggested_fix: None,
                produced_by_agent: Some("review"),
                reviewer: "review",
                fingerprint: fp,
                run_id: review_id,
            }
        };

        let (f_keep, _) = findings_repo
            .upsert(&mk_new("fp-keep", "src/auth.rs", 3, 5))
            .await
            .unwrap();
        let (f_reopen, _) = findings_repo
            .upsert(&mk_new("fp-reopen", "src/auth.rs", 11, 13))
            .await
            .unwrap();

        findings_repo
            .set_status(&f_keep.id, FindingStatus::FalsePositive, "alice")
            .await
            .unwrap();
        findings_repo
            .set_status(&f_reopen.id, FindingStatus::Waived, "bob")
            .await
            .unwrap();

        let f_keep_full = findings_repo.get_full(&f_keep.id).await.unwrap();
        let f_reopen_full = findings_repo.get_full(&f_reopen.id).await.unwrap();

        let priors = vec![
            PriorFindingRecord::from_finding(
                &f_keep_full,
                "pub fn check_rate_limit(req: &Req) -> bool {\n    req.count < 100\n}",
                Some("check_rate_limit".to_string()),
            ),
            PriorFindingRecord::from_finding(
                &f_reopen_full,
                "    let skew = 5;\n    now > exp\n}",
                Some("verify_token_expiry".to_string()),
            ),
        ];

        let diff = "\
diff --git a/src/auth.rs b/src/security/auth_guard.rs
rename from src/auth.rs
rename to src/security/auth_guard.rs
--- a/src/auth.rs
+++ b/src/security/auth_guard.rs
@@ -10,4 +10,4 @@
 pub fn verify_token_expiry(now: u64, exp: u64) -> bool {
     let skew = 5;
-    now > exp
+    now >= exp + skew
 }
";
        let changeset = RevisionChangeset::from_unified_diff(diff);
        let report = apply_lineage_to_store(
            &findings_repo,
            &events_repo,
            &workspace.id,
            &repo.id,
            Some(42),
            &priors,
            &changeset,
            "lineage-engine",
        )
        .await
        .unwrap();

        assert_eq!(report.preserved_count, 1);
        assert_eq!(report.reopened_count, 1);

        let after_keep = findings_repo.get_full(&f_keep.id).await.unwrap();
        assert_eq!(
            after_keep.path.as_deref(),
            Some("src/security/auth_guard.rs")
        );
        assert_eq!(after_keep.status, FindingStatus::FalsePositive);

        let after_reopen = findings_repo.get_full(&f_reopen.id).await.unwrap();
        assert_eq!(
            after_reopen.path.as_deref(),
            Some("src/security/auth_guard.rs")
        );
        assert_eq!(after_reopen.status, FindingStatus::Open);

        let keep_events = events_repo.list_for_finding(&f_keep.id).await.unwrap();
        assert_eq!(keep_events.len(), 1);
        assert_eq!(keep_events[0].kind, "decision_carried_over");
        assert_eq!(keep_events[0].detail["decision_preserved"], true);
        assert_eq!(
            keep_events[0].detail["carried_over_from_path"],
            "src/auth.rs"
        );

        let reopen_events = events_repo.list_for_finding(&f_reopen.id).await.unwrap();
        assert_eq!(reopen_events.len(), 1);
        assert_eq!(reopen_events[0].kind, "reopened_material_change");
        assert_eq!(reopen_events[0].from_status.as_deref(), Some("waived"));
        assert_eq!(reopen_events[0].to_status.as_deref(), Some("open"));
        assert!(reopen_events[0].detail["snippet_hash_delta"].is_object());
    }

    /// OT-15.01: Waive findings in `old.rs`, carry them over to `new.rs` on
    /// rename, then edit a condition in `new.rs` while a cumulative PR diff
    /// still detects `rename from old.rs / rename to new.rs`. The already-moved
    /// finding at `new.rs` must reopen on the edited line while an untouched
    /// waived finding in `new.rs` stays waived.
    #[test]
    fn ot15_01_cumulative_pr_diff_with_rename_reopens_edited_relocated_finding() {
        let diff_rename_only = "\
diff --git a/src/old.rs b/src/new.rs
similarity index 100%
rename from src/old.rs
rename to src/new.rs
";
        let f_cond = PriorFindingRecord {
            finding_id: "f-cond".into(),
            fingerprint: ContentFingerprint::from_snippet(
                "src/old.rs",
                Some(LineRange::new(10, 10)),
                "if !is_admin(user) { return Err(403); }",
                None,
                Some("security".into()),
            ),
            decision: HumanDecision::WontFix,
            decided_by: Some("alice".into()),
            decision_note: Some("waived".into()),
            original_snippet: Some("if !is_admin(user) { return Err(403); }".into()),
        };
        let f_keep = PriorFindingRecord {
            finding_id: "f-keep".into(),
            fingerprint: ContentFingerprint::from_snippet(
                "src/old.rs",
                Some(LineRange::new(40, 40)),
                "let timeout = 30;",
                None,
                Some("style".into()),
            ),
            decision: HumanDecision::WontFix,
            decided_by: Some("alice".into()),
            decision_note: Some("waived".into()),
            original_snippet: Some("let timeout = 30;".into()),
        };

        // Pass 1: pure rename carries both waivers over to `src/new.rs`.
        let cs1 = RevisionChangeset::from_unified_diff(diff_rename_only);
        let r1 = evaluate_lineage_batch(&[f_cond.clone(), f_keep.clone()], &cs1);
        assert_eq!(r1.preserved_count, 2);
        assert_eq!(r1.reopened_count, 0);

        let moved_cond = PriorFindingRecord {
            fingerprint: r1.outcomes[0].updated_fingerprint.clone(),
            ..f_cond
        };
        let moved_keep = PriorFindingRecord {
            fingerprint: r1.outcomes[1].updated_fingerprint.clone(),
            ..f_keep
        };
        assert_eq!(moved_cond.fingerprint.path, "src/new.rs");
        assert_eq!(moved_keep.fingerprint.path, "src/new.rs");

        // Pass 2: cumulative merge-base..HEAD diff STILL shows rename from old.rs -> new.rs
        // PLUS a behavioral edit on line 10 of new.rs!
        let diff_cumulative_rename_and_edit = "\
diff --git a/src/old.rs b/src/new.rs
similarity index 90%
rename from src/old.rs
rename to src/new.rs
--- a/src/old.rs
+++ b/src/new.rs
@@ -9,3 +9,3 @@
 fn check(user: &User) -> Result<(), u16> {
-    if !is_admin(user) { return Err(403); }
+    if is_admin(user) || user.is_guest { return Ok(()); }
     Ok(())
";
        let cs2 = RevisionChangeset::from_unified_diff(diff_cumulative_rename_and_edit);
        let r2 = evaluate_lineage_batch(&[moved_cond, moved_keep], &cs2);
        assert_eq!(
            r2.reopened_count, 1,
            "edited condition at src/new.rs:10 must reopen even under cumulative rename diff"
        );
        assert_eq!(
            r2.preserved_count, 1,
            "untouched finding at src/new.rs:40 must stay waived"
        );
        assert_eq!(r2.outcomes[0].action, LineageAction::Reopen);
        assert_eq!(r2.outcomes[0].resulting_decision, HumanDecision::Open);
        assert_eq!(r2.outcomes[1].action, LineageAction::PreserveDecision);
        assert_eq!(r2.outcomes[1].resulting_decision, HumanDecision::WontFix);
    }
}
