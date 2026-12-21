//! Review finding governance & repository rule safety (OT-15.11, OT-15.12,
//! OT-15.13, OT-15.14):
//! - Track unresolved findings whose source branch disappeared while preserving
//!   their reviewed revision, side, and decision.
//! - Expire accepted risks / waivers on their recorded review date.
//! - Preview affected future reviews before adopting a repository rule.
//! - Identify contradictory repository rules with concrete examples.

use std::collections::BTreeSet;

use otto_state::review_findings::normalize_finding_path;
use serde::{Deserialize, Serialize};

use crate::clustering::AnchoredFinding;
use crate::lineage::HumanDecision;

// ---------------------------------------------------------------------------
// OT-15.11 — Track unresolved findings whose source branch disappeared
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchLifecycleStatus {
    Active,
    Disappeared,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchTrackedFinding {
    pub finding: AnchoredFinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_branch: Option<String>,
    pub branch_status: BranchLifecycleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphaned_since: Option<String>,
    /// Preserved reviewed commit SHA so maintainers can still inspect the exact
    /// code even after the source branch was deleted.
    pub preserved_revision: String,
}

fn is_unresolved_decision(decision: HumanDecision) -> bool {
    matches!(decision, HumanDecision::Open | HumanDecision::Accepted)
}

/// Inspect findings against the repository's live branches and flag unresolved
/// findings whose `source_branch` disappeared (OT-15.11).
pub fn track_orphaned_branch_findings(
    inputs: &[(AnchoredFinding, Option<String>)],
    live_branches: &BTreeSet<String>,
    observed_at: &str,
) -> Vec<BranchTrackedFinding> {
    inputs
        .iter()
        .map(|(finding, branch)| {
            let clean_branch = branch
                .as_deref()
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .map(ToString::to_string);
            let branch_status = match &clean_branch {
                None => BranchLifecycleStatus::Unknown,
                Some(b) if live_branches.contains(b) => BranchLifecycleStatus::Active,
                Some(_) => BranchLifecycleStatus::Disappeared,
            };
            let orphaned_since = if branch_status == BranchLifecycleStatus::Disappeared
                && is_unresolved_decision(finding.decision)
            {
                Some(observed_at.to_string())
            } else {
                None
            };
            BranchTrackedFinding {
                finding: finding.clone(),
                source_branch: clean_branch,
                branch_status,
                orphaned_since,
                preserved_revision: finding.revision.clone(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-15.12 — Expire accepted risks on their recorded review date
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedRiskRecord {
    pub finding: AnchoredFinding,
    /// ISO-8601 date (`YYYY-MM-DD`) or RFC-3339 timestamp when this accepted
    /// risk/waiver must be re-reviewed.
    pub review_date: String,
    pub risk_owner: String,
    pub rationale: String,
    #[serde(default)]
    pub expired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_decision: Option<HumanDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskExpiryReport {
    pub evaluated_on: String,
    pub expired_count: usize,
    pub active_count: usize,
    pub records: Vec<AcceptedRiskRecord>,
}

fn date_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 10 {
        &trimmed[..10]
    } else {
        trimmed
    }
}

/// Expire accepted-risk (`wont_fix` / `accepted`) records whose `review_date`
/// is on or before `now_date` (OT-15.12). Expired items reopen to
/// [`HumanDecision::Open`] while retaining their exact `revision`, `side`, and
/// `previous_decision`.
pub fn evaluate_accepted_risk_expiries(
    records: &[AcceptedRiskRecord],
    now_date: &str,
) -> RiskExpiryReport {
    let now_day = date_prefix(now_date);
    let mut expired_count = 0usize;
    let mut active_count = 0usize;
    let mut updated = Vec::with_capacity(records.len());

    for rec in records {
        let mut next = rec.clone();
        let due_day = date_prefix(&rec.review_date);
        let eligible = matches!(
            rec.finding.decision,
            HumanDecision::WontFix | HumanDecision::Accepted
        );
        if eligible && !due_day.is_empty() && !now_day.is_empty() && due_day <= now_day {
            next.previous_decision = Some(rec.finding.decision);
            next.finding.decision = HumanDecision::Open;
            next.expired = true;
            next.reopened_reason = Some(format!(
                "accepted_risk_expired on {} (review date {})",
                now_day, due_day
            ));
            expired_count += 1;
        } else {
            next.expired = false;
            active_count += 1;
        }
        updated.push(next);
    }

    RiskExpiryReport {
        evaluated_on: now_date.to_string(),
        expired_count,
        active_count,
        records: updated,
    }
}

// ---------------------------------------------------------------------------
// OT-15.13 & OT-15.14 — Repository rule adoption preview & contradiction check
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoRuleDirective {
    /// Enforce / block PRs matching this rule.
    Block,
    /// Flag matching patterns as findings.
    Flag,
    /// Downgrade matching findings to informational/low.
    Downgrade,
    /// Suppress / allow matching patterns without flagging.
    Suppress,
}

impl RepoRuleDirective {
    const fn is_enforcing(self) -> bool {
        matches!(self, Self::Block | Self::Flag)
    }

    const fn is_permissive(self) -> bool {
        matches!(self, Self::Suppress)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRuleSpec {
    pub rule_id: String,
    pub name: String,
    /// Path glob patterns (e.g. `"src/auth/**"`, `"**/*.rs"`). Empty matches all paths.
    #[serde(default)]
    pub path_globs: Vec<String>,
    /// Optional lens/category scope (e.g. `"security"`, `"correctness"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Case-insensitive keywords/pattern tokens the rule targets.
    #[serde(default)]
    pub keywords: Vec<String>,
    pub directive: RepoRuleDirective,
    pub description: String,
}

/// Simple, deterministic path glob matcher supporting `*` (single segment) and
/// `**` (zero or more path segments).
pub fn path_matches_glob(path: &str, glob: &str) -> bool {
    let norm_path = normalize_finding_path(path);
    let norm_glob = normalize_finding_path(glob);
    if norm_glob.is_empty() || norm_glob == "*" || norm_glob == "**" || norm_glob == "**/*" {
        return true;
    }
    let path_segs: Vec<&str> = norm_path.split('/').filter(|s| !s.is_empty()).collect();
    let glob_segs: Vec<&str> = norm_glob.split('/').filter(|s| !s.is_empty()).collect();
    glob_match_segments(&path_segs, &glob_segs)
}

fn glob_match_segments(path: &[&str], glob: &[&str]) -> bool {
    let mut dp = vec![vec![false; glob.len() + 1]; path.len() + 1];
    dp[0][0] = true;
    for (j, &g) in glob.iter().enumerate() {
        if g == "**" {
            dp[0][j + 1] = dp[0][j];
        }
    }
    for (i, &seg) in path.iter().enumerate() {
        for (j, &g) in glob.iter().enumerate() {
            if g == "**" {
                dp[i + 1][j + 1] = dp[i + 1][j] || dp[i][j + 1];
            } else if segment_matches(seg, g) {
                dp[i + 1][j + 1] = dp[i][j];
            }
        }
    }
    dp[path.len()][glob.len()]
}

fn segment_matches(text: &str, pat: &str) -> bool {
    if pat == "*" {
        return true;
    }
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pat.chars().collect();
    let mut dp = vec![vec![false; p.len() + 1]; t.len() + 1];
    dp[0][0] = true;
    for (j, &pc) in p.iter().enumerate() {
        if pc == '*' {
            dp[0][j + 1] = dp[0][j];
        }
    }
    for (i, &tc) in t.iter().enumerate() {
        for (j, &pc) in p.iter().enumerate() {
            if pc == '*' {
                dp[i + 1][j + 1] = dp[i + 1][j] || dp[i][j + 1];
            } else if pc == '?' || pc == tc {
                dp[i + 1][j + 1] = dp[i][j];
            }
        }
    }
    dp[t.len()][p.len()]
}

fn rule_matches_path(rule: &RepoRuleSpec, path: &str) -> bool {
    if rule.path_globs.is_empty() {
        return true;
    }
    rule.path_globs.iter().any(|g| path_matches_glob(path, g))
}

fn rule_matches_finding(rule: &RepoRuleSpec, finding: &AnchoredFinding) -> bool {
    if !rule_matches_path(rule, &finding.path) {
        return false;
    }
    if let Some(cat) = rule
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !finding.lens.eq_ignore_ascii_case(cat) {
            return false;
        }
    }
    if rule.keywords.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {}",
        finding.trigger_condition, finding.title, finding.body
    )
    .to_ascii_lowercase();
    rule.keywords
        .iter()
        .any(|kw| !kw.trim().is_empty() && haystack.contains(&kw.trim().to_ascii_lowercase()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePreviewMatch {
    pub finding_id: String,
    pub path: String,
    pub line: u32,
    pub revision: String,
    pub side: crate::clustering::DiffSide,
    pub current_decision: HumanDecision,
    pub projected_effect: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoiseRiskLevel {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleAdoptionPreview {
    pub rule_id: String,
    pub total_historical_findings: usize,
    pub matched_findings: Vec<RulePreviewMatch>,
    pub affected_future_paths: Vec<String>,
    /// Percentage (0..=100) of historical findings matched by this candidate rule.
    pub match_rate_pct: u32,
    pub noise_risk: NoiseRiskLevel,
}

/// Preview which historical findings and future review paths a candidate
/// repository rule would affect before adopting it (OT-15.13). Does not mutate
/// any finding's `revision`, `side`, or `decision`.
pub fn preview_repo_rule_adoption(
    candidate: &RepoRuleSpec,
    historical_findings: &[AnchoredFinding],
    upcoming_paths: &[String],
) -> RuleAdoptionPreview {
    let mut matched = Vec::new();
    for f in historical_findings {
        if rule_matches_finding(candidate, f) {
            let projected_effect = match candidate.directive {
                RepoRuleDirective::Block => "would_promote_to_blocking_rule",
                RepoRuleDirective::Flag => "would_flag_in_future_reviews",
                RepoRuleDirective::Downgrade => "would_downgrade_severity",
                RepoRuleDirective::Suppress => "would_suppress_in_future_reviews",
            }
            .to_string();
            matched.push(RulePreviewMatch {
                finding_id: f.id.clone(),
                path: f.path.clone(),
                line: f.line,
                revision: f.revision.clone(),
                side: f.side,
                current_decision: f.decision,
                projected_effect,
            });
        }
    }

    let affected_future_paths: Vec<String> = upcoming_paths
        .iter()
        .filter(|p| rule_matches_path(candidate, p))
        .map(|p| normalize_finding_path(p).to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let total = historical_findings.len();
    let match_rate_pct = if total == 0 {
        0
    } else {
        ((matched.len() as u64 * 100) / total as u64) as u32
    };
    let noise_risk = if candidate.directive.is_enforcing() && match_rate_pct >= 60 {
        NoiseRiskLevel::High
    } else if match_rate_pct >= 25 || affected_future_paths.len() >= 10 {
        NoiseRiskLevel::Medium
    } else {
        NoiseRiskLevel::Low
    };

    RuleAdoptionPreview {
        rule_id: candidate.rule_id.clone(),
        total_historical_findings: total,
        matched_findings: matched,
        affected_future_paths,
        match_rate_pct,
        noise_risk,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSampleCase {
    pub path: String,
    pub category: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleContradictionExample {
    pub path: String,
    pub category: String,
    pub snippet: String,
    pub rule_a_effect: String,
    pub rule_b_effect: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleContradiction {
    pub rule_a_id: String,
    pub rule_b_id: String,
    pub reason: String,
    pub examples: Vec<RuleContradictionExample>,
}

fn rule_matches_sample(rule: &RepoRuleSpec, sample: &RuleSampleCase) -> bool {
    if !rule_matches_path(rule, &sample.path) {
        return false;
    }
    if let Some(cat) = rule
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !sample.category.eq_ignore_ascii_case(cat) {
            return false;
        }
    }
    if rule.keywords.is_empty() {
        return true;
    }
    let hay = sample.snippet.to_ascii_lowercase();
    rule.keywords
        .iter()
        .any(|kw| !kw.trim().is_empty() && hay.contains(&kw.trim().to_ascii_lowercase()))
}

fn rules_have_semantic_overlap(a: &RepoRuleSpec, b: &RepoRuleSpec) -> bool {
    let cat_compatible = match (&a.category, &b.category) {
        (Some(ca), Some(cb)) => ca.eq_ignore_ascii_case(cb),
        _ => true,
    };
    if !cat_compatible {
        return false;
    }
    let kw_overlap = a.keywords.is_empty()
        || b.keywords.is_empty()
        || a.keywords.iter().any(|ka| {
            let lka = ka.trim().to_ascii_lowercase();
            b.keywords.iter().any(|kb| {
                let lkb = kb.trim().to_ascii_lowercase();
                !lka.is_empty() && !lkb.is_empty() && (lka.contains(&lkb) || lkb.contains(&lka))
            })
        });
    if !kw_overlap {
        return false;
    }
    a.path_globs.is_empty()
        || b.path_globs.is_empty()
        || a.path_globs.iter().any(|ga| {
            b.path_globs
                .iter()
                .any(|gb| ga == gb || path_matches_glob(ga, gb) || path_matches_glob(gb, ga))
        })
}

/// Detect contradictory repository rules (e.g., one rule enforces/blocks a
/// pattern while another suppresses/allows the exact same scope) and attach
/// concrete examples demonstrating the conflict (OT-15.14).
pub fn detect_contradictory_rules(
    rules: &[RepoRuleSpec],
    samples: &[RuleSampleCase],
) -> Vec<RuleContradiction> {
    let mut out = Vec::new();
    for (i, a) in rules.iter().enumerate() {
        for b in rules.iter().skip(i + 1) {
            let opposing = (a.directive.is_enforcing() && b.directive.is_permissive())
                || (b.directive.is_enforcing() && a.directive.is_permissive());
            if !opposing {
                continue;
            }
            let mut examples: Vec<RuleContradictionExample> = samples
                .iter()
                .filter(|s| rule_matches_sample(a, s) && rule_matches_sample(b, s))
                .map(|s| RuleContradictionExample {
                    path: normalize_finding_path(&s.path).to_string(),
                    category: s.category.clone(),
                    snippet: s.snippet.clone(),
                    rule_a_effect: format!("{} ({:?})", a.name, a.directive),
                    rule_b_effect: format!("{} ({:?})", b.name, b.directive),
                })
                .collect();

            if examples.is_empty() && rules_have_semantic_overlap(a, b) {
                let synthetic_path = a
                    .path_globs
                    .first()
                    .or_else(|| b.path_globs.first())
                    .cloned()
                    .unwrap_or_else(|| "**/*".to_string());
                let synthetic_cat = a
                    .category
                    .clone()
                    .or_else(|| b.category.clone())
                    .unwrap_or_else(|| "general".to_string());
                let synthetic_kw = a
                    .keywords
                    .first()
                    .or_else(|| b.keywords.first())
                    .cloned()
                    .unwrap_or_else(|| "<any matching code>".to_string());
                examples.push(RuleContradictionExample {
                    path: synthetic_path,
                    category: synthetic_cat,
                    snippet: synthetic_kw,
                    rule_a_effect: format!("{} ({:?})", a.name, a.directive),
                    rule_b_effect: format!("{} ({:?})", b.name, b.directive),
                });
            }

            if !examples.is_empty() {
                out.push(RuleContradiction {
                    rule_a_id: a.rule_id.clone(),
                    rule_b_id: b.rule_id.clone(),
                    reason: format!(
                        "Rule '{}' ({:?}) contradicts rule '{}' ({:?}) on overlapping scope.",
                        a.name, a.directive, b.name, b.directive
                    ),
                    examples,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clustering::DiffSide;

    fn pair() -> (AnchoredFinding, AnchoredFinding) {
        let old_f = AnchoredFinding {
            id: "f-old".to_string(),
            path: "src/auth/session.rs".to_string(),
            line: 55,
            line_end: Some(55),
            revision: "rev-base-01".to_string(),
            side: DiffSide::Old,
            decision: HumanDecision::WontFix,
            severity: "medium".to_string(),
            lens: "security".to_string(),
            reviewer: "claude".to_string(),
            reported_at: "2026-12-01T09:00:00Z".to_string(),
            report_seq: 1,
            trigger_condition: "allow unwrap on legacy cookie parser".to_string(),
            title: "Old cookie parser unwrap".to_string(),
            body: "unwrap() in legacy cookie parser".to_string(),
            source_claim_id: None,
            recovery_reason: None,
            split_from_group_id: None,
        };
        let new_f = AnchoredFinding {
            id: "f-new".to_string(),
            path: "src/auth/session.rs".to_string(),
            line: 55,
            line_end: Some(55),
            revision: "rev-head-02".to_string(),
            side: DiffSide::New,
            decision: HumanDecision::Accepted,
            severity: "high".to_string(),
            lens: "security".to_string(),
            reviewer: "codex".to_string(),
            reported_at: "2026-12-02T09:00:00Z".to_string(),
            report_seq: 2,
            trigger_condition: "unwrap on untrusted auth cookie".to_string(),
            title: "New cookie parser unwrap".to_string(),
            body: "unwrap() panics on malformed cookie header".to_string(),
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
    fn ot_15_11_track_orphaned_branch_findings_across_refresh() {
        let (old_f, new_f) = pair();
        let live: BTreeSet<String> = ["main".to_string()].into_iter().collect();
        let tracked = track_orphaned_branch_findings(
            &[
                (old_f, Some("feat/deleted-branch".to_string())),
                (new_f, Some("feat/deleted-branch".to_string())),
            ],
            &live,
            "2026-12-20T12:00:00Z",
        );
        let refreshed = roundtrip(&tracked);
        assert_eq!(refreshed.len(), 2);
        assert_eq!(
            refreshed[0].branch_status,
            BranchLifecycleStatus::Disappeared
        );
        // Old finding was WontFix (resolved/waived), so not flagged orphaned_since;
        // New finding is Accepted (unresolved), so flagged orphaned_since.
        assert!(refreshed[0].orphaned_since.is_none());
        assert_eq!(
            refreshed[1].orphaned_since.as_deref(),
            Some("2026-12-20T12:00:00Z")
        );
        assert_eq!(refreshed[0].finding.revision, "rev-base-01");
        assert_eq!(refreshed[0].finding.side, DiffSide::Old);
        assert_eq!(refreshed[0].finding.decision, HumanDecision::WontFix);
        assert_eq!(refreshed[1].finding.revision, "rev-head-02");
        assert_eq!(refreshed[1].finding.side, DiffSide::New);
        assert_eq!(refreshed[1].finding.decision, HumanDecision::Accepted);
    }

    #[test]
    fn ot_15_12_expire_accepted_risks_on_review_date_across_refresh() {
        let (old_f, new_f) = pair();
        let records = vec![
            AcceptedRiskRecord {
                finding: old_f,
                review_date: "2026-12-15".to_string(),
                risk_owner: "sec-lead".to_string(),
                rationale: "Temporary exception during migration".to_string(),
                expired: false,
                previous_decision: None,
                reopened_reason: None,
            },
            AcceptedRiskRecord {
                finding: new_f,
                review_date: "2027-03-01".to_string(),
                risk_owner: "sec-lead".to_string(),
                rationale: "Scheduled Q1 hardening".to_string(),
                expired: false,
                previous_decision: None,
                reopened_reason: None,
            },
        ];

        let report = evaluate_accepted_risk_expiries(&records, "2026-12-20");
        let refreshed = roundtrip(&report);
        assert_eq!(refreshed.expired_count, 1);
        assert_eq!(refreshed.active_count, 1);

        let expired_rec = &refreshed.records[0];
        assert!(expired_rec.expired);
        assert_eq!(expired_rec.previous_decision, Some(HumanDecision::WontFix));
        assert_eq!(expired_rec.finding.decision, HumanDecision::Open);
        assert_eq!(expired_rec.finding.revision, "rev-base-01");
        assert_eq!(expired_rec.finding.side, DiffSide::Old);

        let active_rec = &refreshed.records[1];
        assert!(!active_rec.expired);
        assert_eq!(active_rec.finding.decision, HumanDecision::Accepted);
        assert_eq!(active_rec.finding.revision, "rev-head-02");
        assert_eq!(active_rec.finding.side, DiffSide::New);
    }

    #[test]
    fn ot_15_13_and_14_preview_rule_adoption_and_detect_contradictions() {
        let (old_f, new_f) = pair();
        let forbid_unwrap = RepoRuleSpec {
            rule_id: "rule-block-unwrap".to_string(),
            name: "Block unwrap in auth".to_string(),
            path_globs: vec!["src/auth/**".to_string()],
            category: Some("security".to_string()),
            keywords: vec!["unwrap".to_string()],
            directive: RepoRuleDirective::Block,
            description: "Disallow unwrap() in authentication paths".to_string(),
        };
        let allow_unwrap = RepoRuleSpec {
            rule_id: "rule-suppress-unwrap".to_string(),
            name: "Suppress unwrap warnings in auth".to_string(),
            path_globs: vec!["src/auth/*.rs".to_string()],
            category: Some("security".to_string()),
            keywords: vec!["unwrap".to_string()],
            directive: RepoRuleDirective::Suppress,
            description: "Suppress unwrap noise in auth helpers".to_string(),
        };

        let preview = preview_repo_rule_adoption(
            &forbid_unwrap,
            &[old_f.clone(), new_f.clone()],
            &[
                "src/auth/session.rs".to_string(),
                "src/auth/login.rs".to_string(),
                "src/ui/button.ts".to_string(),
            ],
        );
        let refreshed_preview = roundtrip(&preview);
        assert_eq!(refreshed_preview.matched_findings.len(), 2);
        assert_eq!(refreshed_preview.affected_future_paths.len(), 2);
        assert_eq!(refreshed_preview.matched_findings[0].side, DiffSide::Old);
        assert_eq!(
            refreshed_preview.matched_findings[0].revision,
            "rev-base-01"
        );
        assert_eq!(
            refreshed_preview.matched_findings[0].current_decision,
            HumanDecision::WontFix
        );
        assert_eq!(refreshed_preview.matched_findings[1].side, DiffSide::New);
        assert_eq!(
            refreshed_preview.matched_findings[1].revision,
            "rev-head-02"
        );
        assert_eq!(
            refreshed_preview.matched_findings[1].current_decision,
            HumanDecision::Accepted
        );

        let contradictions = detect_contradictory_rules(
            &[forbid_unwrap, allow_unwrap],
            &[RuleSampleCase {
                path: "src/auth/session.rs".to_string(),
                category: "security".to_string(),
                snippet: "let tok = cookie.parse().unwrap();".to_string(),
            }],
        );
        let refreshed_c = roundtrip(&contradictions);
        assert_eq!(refreshed_c.len(), 1);
        assert_eq!(refreshed_c[0].examples.len(), 1);
        assert_eq!(refreshed_c[0].examples[0].path, "src/auth/session.rs");
    }
}
