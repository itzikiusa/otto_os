//! Counts and chat summaries share the same per-review observations.
use crate::engine::{is_blocking_severity, severity_rank};

/// Open/blocker/total finding counts for a review, from the persistent store.
pub fn review_findings_counts(all: &[otto_state::ReviewFindingRow]) -> (u64, u64, u64) {
    let total = all.len() as u64;
    let is_open = |f: &otto_state::ReviewFindingRow| {
        matches!(
            f.state,
            otto_state::FindingState::Open | otto_state::FindingState::Regressed
        )
    };
    let open = all.iter().filter(|f| is_open(f)).count() as u64;
    let blocker = all
        .iter()
        .filter(|f| is_blocking_severity(&f.severity) && is_open(f))
        .count() as u64;
    (total, open, blocker)
}

/// Short, human-facing one-liners for a review's OPEN findings (severity dot + a
/// truncated first line + path:line), highest-severity first, capped at `max`.
/// Used to stream a review step's findings into a chat thread.
pub fn review_finding_briefs(all: &[otto_state::ReviewFindingRow], max: usize) -> Vec<String> {
    let is_open = |f: &otto_state::ReviewFindingRow| {
        matches!(
            f.state,
            otto_state::FindingState::Open | otto_state::FindingState::Regressed
        )
    };
    let mut open: Vec<&otto_state::ReviewFindingRow> = all.iter().filter(|f| is_open(f)).collect();
    open.sort_by_key(|f| severity_rank(&f.severity));
    open.into_iter()
        .take(max)
        .map(|f| {
            let sev = match severity_rank(&f.severity) {
                0 | 1 => "🔴",
                2 => "🟡",
                _ => "🔵",
            };
            let first = f
                .body
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim();
            let body = if first.chars().count() > 140 {
                format!("{}…", first.chars().take(140).collect::<String>())
            } else {
                first.to_string()
            };
            match &f.path {
                Some(p) if !p.is_empty() => {
                    let loc = f.line.map(|l| format!(":{l}")).unwrap_or_default();
                    format!("{sev} {body} (`{p}{loc}`)")
                }
                _ => format!("{sev} {body}"),
            }
        })
        .collect()
}

/// Open-finding counts for a review bucketed by the reviewer severity vocabulary
/// (`bug`/`warn`/`info`). Backs the workflow `review_run` configurable scoring.
pub fn review_open_counts_by_severity(all: &[otto_state::ReviewFindingRow]) -> (u64, u64, u64) {
    let is_open = |f: &otto_state::ReviewFindingRow| {
        matches!(
            f.state,
            otto_state::FindingState::Open | otto_state::FindingState::Regressed
        )
    };
    let mut bug = 0u64;
    let mut warn = 0u64;
    let mut info = 0u64;
    for f in all.iter().filter(|f| is_open(f)) {
        // Findings arrive in two severity vocabularies depending on which agent
        // wrote them: the reviewer contract (bug/warn/info) and the summarizer's
        // comment tiers (high/medium/info, plus occasional blocker/critical/
        // major/minor). Bucket by synonym — an unrecognized severity counts as
        // the middle tier, NOT info: silently down-weighting unknown severities
        // let 5-high/10-medium reviews score 80 "passed".
        match f.severity.to_ascii_lowercase().as_str() {
            "bug" | "blocker" | "critical" | "high" => bug += 1,
            "warn" | "warning" | "major" | "medium" | "minor" => warn += 1,
            "info" | "nit" | "note" | "low" => info += 1,
            _ => warn += 1,
        }
    }
    (bug, warn, info)
}
