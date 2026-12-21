//! Multi-lens duplicate clustering, first-finder attribution, summarizer
//! omission recovery, and human report splitting (OT-15.05, OT-15.06,
//! OT-15.21, OT-15.22).
//!
//! Every finding record retains its exact reviewed `revision`, diff `side`
//! (`old` for deletions / left side, `new` for additions / right side), and
//! human `decision` through clustering, recovery, splitting, and serialization
//! refreshes.

use std::collections::{BTreeMap, BTreeSet};

use otto_core::api::PrCommentSide;
use otto_state::review_findings::{normalize_anchor_text, normalize_finding_path, sha256_hex};
use serde::{Deserialize, Serialize};

use crate::lineage::HumanDecision;

/// Side of a changed line on a unified diff.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    /// Base / left side of a diff (deleted or prior-revision line).
    Old,
    /// Head / right side of a diff (added or current-revision line).
    #[default]
    New,
}

impl DiffSide {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Old => "old",
            Self::New => "new",
        }
    }
}

impl From<PrCommentSide> for DiffSide {
    fn from(side: PrCommentSide) -> Self {
        match side {
            PrCommentSide::Old => Self::Old,
            PrCommentSide::New => Self::New,
        }
    }
}

impl From<DiffSide> for PrCommentSide {
    fn from(side: DiffSide) -> Self {
        match side {
            DiffSide::Old => Self::Old,
            DiffSide::New => Self::New,
        }
    }
}

/// A review finding anchored to a concrete reviewed revision, diff side, and
/// human decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredFinding {
    pub id: String,
    pub path: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Reviewed commit SHA / revision identifier.
    pub revision: String,
    /// Diff side of the changed line (`old` vs `new`).
    pub side: DiffSide,
    /// Recorded human triage decision.
    pub decision: HumanDecision,
    pub severity: String,
    pub lens: String,
    pub reviewer: String,
    /// ISO-8601 timestamp when this reviewer reported the finding.
    pub reported_at: String,
    /// Deterministic sequence number for tie-breaking identical timestamps.
    #[serde(default)]
    pub report_seq: u64,
    /// Canonical description of the triggering condition (e.g., `"null-deref on empty session"`).
    pub trigger_condition: String,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_claim_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_from_group_id: Option<String>,
}

impl AnchoredFinding {
    /// Deterministic anchor key distinguishing opposite sides of a changed line.
    pub fn line_side_key(&self) -> (String, u32, DiffSide) {
        (
            normalize_finding_path(&self.path).to_string(),
            self.line,
            self.side,
        )
    }

    /// Normalized triggering condition key shared across lenses.
    pub fn normalized_trigger(&self) -> String {
        let base = if !self.trigger_condition.trim().is_empty() {
            &self.trigger_condition
        } else if !self.title.trim().is_empty() {
            &self.title
        } else {
            &self.body
        };
        normalize_anchor_text(base)
    }

    /// Exact claim identity key used to detect summarizer omissions without
    /// ever collapsing opposite-side findings on the same changed line.
    pub fn claim_identity_key(&self) -> String {
        if let Some(claim_id) = self
            .source_claim_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!(
                "claim:{}|{}|{}",
                claim_id,
                self.revision.trim(),
                self.side.as_str()
            );
        }
        let norm_path = normalize_finding_path(&self.path);
        let norm_trigger = self.normalized_trigger();
        let payload = format!(
            "anchored:v1|{}|{}|{}|{}|{}",
            norm_path,
            self.line,
            self.side.as_str(),
            self.revision.trim(),
            norm_trigger
        );
        sha256_hex(payload.as_bytes())
    }
}

/// Deterministic cluster of duplicate or corroborating reports across lenses
/// (OT-15.05) with first-finder attribution (OT-15.06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingCluster {
    pub cluster_id: String,
    pub path: String,
    pub trigger_condition: String,
    pub normalized_trigger: String,
    /// Reviewer who first identified this shared issue (earliest `reported_at`,
    /// tie-broken by `(report_seq, reviewer, id)`).
    pub first_identified_by: String,
    pub first_identified_lens: String,
    pub first_identified_at: String,
    /// Other reviewers who corroborated the same triggering condition.
    pub corroborated_by: Vec<String>,
    /// Distinct lenses represented in this cluster.
    pub lenses: Vec<String>,
    /// Member findings retaining their individual `revision`, `side`, and `decision`.
    pub members: Vec<AnchoredFinding>,
}

impl FindingCluster {
    pub fn duplicate_count(&self) -> usize {
        self.members.len()
    }
}

/// Cluster duplicate reports across lenses by `(normalized_path, normalized_trigger)`
/// while preserving each member finding's `revision`, `side`, and `decision`,
/// and recording which reviewer first identified each shared issue (OT-15.05, OT-15.06).
pub fn cluster_duplicate_reports(findings: &[AnchoredFinding]) -> Vec<FindingCluster> {
    let mut grouped: BTreeMap<(String, String), Vec<AnchoredFinding>> = BTreeMap::new();
    for f in findings {
        let norm_path = normalize_finding_path(&f.path).to_string();
        let norm_trigger = f.normalized_trigger();
        grouped
            .entry((norm_path, norm_trigger))
            .or_default()
            .push(f.clone());
    }

    let mut clusters = Vec::with_capacity(grouped.len());
    for ((path, norm_trigger), mut members) in grouped {
        members.sort_by(|a, b| {
            a.reported_at
                .cmp(&b.reported_at)
                .then(a.report_seq.cmp(&b.report_seq))
                .then(a.reviewer.cmp(&b.reviewer))
                .then(a.id.cmp(&b.id))
        });

        let first = &members[0];
        let first_identified_by = first.reviewer.clone();
        let first_identified_lens = first.lens.clone();
        let first_identified_at = first.reported_at.clone();

        let mut corroborated_set = BTreeSet::new();
        let mut lenses_set = BTreeSet::new();
        for m in &members {
            lenses_set.insert(m.lens.clone());
            if m.reviewer != first_identified_by {
                corroborated_set.insert(m.reviewer.clone());
            }
        }

        let cluster_payload = format!("cluster:v1|{path}|{norm_trigger}");
        let cluster_id = format!("clu-{}", &sha256_hex(cluster_payload.as_bytes())[..12]);

        clusters.push(FindingCluster {
            cluster_id,
            path,
            trigger_condition: first.trigger_condition.clone(),
            normalized_trigger: norm_trigger,
            first_identified_by,
            first_identified_lens,
            first_identified_at,
            corroborated_by: corroborated_set.into_iter().collect(),
            lenses: lenses_set.into_iter().collect(),
            members,
        });
    }
    clusters
}

/// Result of comparing raw reviewer findings against a summarizer output and
/// recovering omitted individual findings (OT-15.21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmissionRecoveryReport {
    pub raw_count: usize,
    pub summarized_count: usize,
    /// Individual findings that were omitted by the summarizer and recovered.
    pub recovered: Vec<AnchoredFinding>,
    /// Complete reconciled list: summarized findings plus recovered omissions,
    /// every entry retaining its exact `revision`, `side`, and `decision`.
    pub complete_findings: Vec<AnchoredFinding>,
}

/// Recover individual findings dropped by a summarizer (OT-15.21).
///
/// Matching is side- and revision-aware so a summarizer that keeps a `new`-side
/// finding while dropping an `old`-side finding on the same changed line still
/// triggers recovery of the omitted side.
pub fn recover_omitted_findings(
    raw_findings: &[AnchoredFinding],
    summarized: &[AnchoredFinding],
) -> OmissionRecoveryReport {
    let mut covered_keys: BTreeSet<String> = BTreeSet::new();
    let mut covered_claim_ids: BTreeSet<(String, DiffSide)> = BTreeSet::new();

    for s in summarized {
        covered_keys.insert(s.claim_identity_key());
        if let Some(cid) = s
            .source_claim_id
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            covered_claim_ids.insert((cid.to_string(), s.side));
        }
    }

    let mut recovered = Vec::new();
    let mut seen_recovered: BTreeSet<String> = BTreeSet::new();

    for raw in raw_findings {
        let key = raw.claim_identity_key();
        let matched_claim = raw
            .source_claim_id
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .is_some_and(|cid| covered_claim_ids.contains(&(cid.to_string(), raw.side)));

        if !covered_keys.contains(&key) && !matched_claim && seen_recovered.insert(key) {
            let mut item = raw.clone();
            item.recovery_reason = Some(format!(
                "summarizer_omitted (recovered from {} / {})",
                raw.reviewer, raw.lens
            ));
            recovered.push(item);
        }
    }

    let mut complete_findings = Vec::with_capacity(summarized.len() + recovered.len());
    complete_findings.extend(summarized.iter().cloned());
    complete_findings.extend(recovered.iter().cloned());

    OmissionRecoveryReport {
        raw_count: raw_findings.len(),
        summarized_count: summarized.len(),
        recovered,
        complete_findings,
    }
}

/// Result of a human splitting a grouped report into independent findings with
/// separate decisions (OT-15.22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitReportResult {
    pub original_cluster_id: String,
    pub split_by: String,
    pub split_at: String,
    /// Standalone findings emitted from the split, each retaining its own
    /// `revision`, `side`, and independent human `decision`.
    pub split_findings: Vec<AnchoredFinding>,
}

/// Split a grouped/clustered finding report into separate findings so a human
/// can record an independent decision on each member (OT-15.22).
pub fn split_grouped_report(
    cluster: &FindingCluster,
    decisions: &BTreeMap<String, HumanDecision>,
    split_by: impl Into<String>,
    split_at: impl Into<String>,
) -> SplitReportResult {
    let split_by = split_by.into();
    let split_at = split_at.into();
    let mut split_findings = Vec::with_capacity(cluster.members.len());
    for member in &cluster.members {
        let mut standalone = member.clone();
        if let Some(&decision) = decisions.get(&member.id) {
            standalone.decision = decision;
        }
        standalone.split_from_group_id = Some(cluster.cluster_id.clone());
        split_findings.push(standalone);
    }

    SplitReportResult {
        original_cluster_id: cluster.cluster_id.clone(),
        split_by,
        split_at,
        split_findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_finding(
        id: &str,
        side: DiffSide,
        revision: &str,
        decision: HumanDecision,
        (lens, reviewer): (&str, &str),
        reported_at: &str,
        trigger: &str,
    ) -> AnchoredFinding {
        AnchoredFinding {
            id: id.to_string(),
            path: "src/auth/token.rs".to_string(),
            line: 42,
            line_end: Some(42),
            revision: revision.to_string(),
            side,
            decision,
            severity: "high".to_string(),
            lens: lens.to_string(),
            reviewer: reviewer.to_string(),
            reported_at: reported_at.to_string(),
            report_seq: 0,
            trigger_condition: trigger.to_string(),
            title: format!("Token check ({})", side.as_str()),
            body: format!("Body for {id}"),
            source_claim_id: Some(format!("claim-{id}")),
            recovery_reason: None,
            split_from_group_id: None,
        }
    }

    fn roundtrip<T: Serialize + for<'de> Deserialize<'de>>(value: &T) -> T {
        let json = serde_json::to_string(value).expect("serialize");
        serde_json::from_str(&json).expect("deserialize")
    }

    #[test]
    fn ot_15_05_and_06_cluster_across_lenses_and_show_first_finder_across_refresh() {
        // Two findings on opposite sides (Old vs New) of line 42 sharing the
        // same triggering condition across two different lenses.
        let old_f = sample_finding(
            "f-old",
            DiffSide::Old,
            "rev-111aaa",
            HumanDecision::Dismissed,
            ("correctness", "claude-correctness"),
            "2026-12-20T10:00:00Z",
            "empty bearer token bypasses expiry validation",
        );
        let new_f = sample_finding(
            "f-new",
            DiffSide::New,
            "rev-222bbb",
            HumanDecision::Accepted,
            ("security", "codex-security"),
            "2026-12-20T10:01:30Z",
            "empty bearer token bypasses expiry validation",
        );

        let clusters = cluster_duplicate_reports(&[new_f.clone(), old_f.clone()]);
        assert_eq!(clusters.len(), 1);
        let refreshed = roundtrip(&clusters);
        let c = &refreshed[0];
        assert_eq!(c.duplicate_count(), 2);
        assert_eq!(c.first_identified_by, "claude-correctness");
        assert_eq!(c.first_identified_lens, "correctness");
        assert_eq!(c.corroborated_by, vec!["codex-security"]);
        assert_eq!(c.lenses, vec!["correctness", "security"]);

        let m_old = c.members.iter().find(|m| m.id == "f-old").unwrap();
        let m_new = c.members.iter().find(|m| m.id == "f-new").unwrap();
        assert_eq!(m_old.revision, "rev-111aaa");
        assert_eq!(m_old.side, DiffSide::Old);
        assert_eq!(m_old.decision, HumanDecision::Dismissed);
        assert_eq!(m_new.revision, "rev-222bbb");
        assert_eq!(m_new.side, DiffSide::New);
        assert_eq!(m_new.decision, HumanDecision::Accepted);
    }

    #[test]
    fn ot_15_21_recover_omitted_opposite_side_finding_across_refresh() {
        let old_f = sample_finding(
            "f-old",
            DiffSide::Old,
            "rev-111aaa",
            HumanDecision::WontFix,
            ("correctness", "claude-correctness"),
            "2026-12-20T10:00:00Z",
            "legacy fallback drops signature check",
        );
        let new_f = sample_finding(
            "f-new",
            DiffSide::New,
            "rev-222bbb",
            HumanDecision::Accepted,
            ("security", "codex-security"),
            "2026-12-20T10:00:10Z",
            "new branch panics on malformed header",
        );

        // Summarizer emitted only the New-side finding and omitted the Old-side finding.
        let report = recover_omitted_findings(&[old_f, new_f.clone()], &[new_f]);
        let refreshed = roundtrip(&report);
        assert_eq!(refreshed.raw_count, 2);
        assert_eq!(refreshed.summarized_count, 1);
        assert_eq!(refreshed.recovered.len(), 1);
        assert_eq!(refreshed.recovered[0].id, "f-old");
        assert!(refreshed.recovered[0]
            .recovery_reason
            .as_deref()
            .unwrap_or("")
            .contains("summarizer_omitted"));

        let complete_old = refreshed
            .complete_findings
            .iter()
            .find(|f| f.id == "f-old")
            .unwrap();
        let complete_new = refreshed
            .complete_findings
            .iter()
            .find(|f| f.id == "f-new")
            .unwrap();
        assert_eq!(complete_old.revision, "rev-111aaa");
        assert_eq!(complete_old.side, DiffSide::Old);
        assert_eq!(complete_old.decision, HumanDecision::WontFix);
        assert_eq!(complete_new.revision, "rev-222bbb");
        assert_eq!(complete_new.side, DiffSide::New);
        assert_eq!(complete_new.decision, HumanDecision::Accepted);
    }

    #[test]
    fn ot_15_22_human_splits_grouped_report_into_separate_decisions_across_refresh() {
        let old_f = sample_finding(
            "f-old",
            DiffSide::Old,
            "rev-111aaa",
            HumanDecision::Open,
            ("correctness", "claude"),
            "2026-12-20T10:00:00Z",
            "shared expiry guard regression",
        );
        let new_f = sample_finding(
            "f-new",
            DiffSide::New,
            "rev-222bbb",
            HumanDecision::Open,
            ("security", "codex"),
            "2026-12-20T10:00:05Z",
            "shared expiry guard regression",
        );
        let clusters = cluster_duplicate_reports(&[old_f, new_f]);
        assert_eq!(clusters.len(), 1);

        let mut decisions = BTreeMap::new();
        decisions.insert("f-old".to_string(), HumanDecision::Dismissed);
        decisions.insert("f-new".to_string(), HumanDecision::Accepted);

        let split = split_grouped_report(
            &clusters[0],
            &decisions,
            "maintainer@team",
            "2026-12-20T10:05:00Z",
        );
        let refreshed = roundtrip(&split);
        assert_eq!(refreshed.split_findings.len(), 2);

        let s_old = refreshed
            .split_findings
            .iter()
            .find(|f| f.id == "f-old")
            .unwrap();
        let s_new = refreshed
            .split_findings
            .iter()
            .find(|f| f.id == "f-new")
            .unwrap();
        assert_eq!(
            s_old.split_from_group_id.as_deref(),
            Some(clusters[0].cluster_id.as_str())
        );
        assert_eq!(s_old.revision, "rev-111aaa");
        assert_eq!(s_old.side, DiffSide::Old);
        assert_eq!(s_old.decision, HumanDecision::Dismissed);

        assert_eq!(s_new.revision, "rev-222bbb");
        assert_eq!(s_new.side, DiffSide::New);
        assert_eq!(s_new.decision, HumanDecision::Accepted);
    }
}
