//! A session can be real even when its CLI supplies no token counters.
//! This projection stays separate from the token rollup and never guesses usage.
use crate::{SessionTotals, SessionUsage};
use otto_state::UsageLabelRow;
use std::collections::HashSet;

/// Count the entire caller-visible set before applying the independent history
/// cap. Use all measured IDs here, never the truncated leaderboard.
pub fn unmetered_history(
    labels: &[UsageLabelRow],
    totals: &[SessionTotals],
    owner: Option<&str>,
    days: u32,
    limit: usize,
    offset: usize,
) -> (usize, Vec<SessionUsage>) {
    let measured: HashSet<_> = totals
        .iter()
        .filter(|t| t.total_tokens > 0 || t.cost_usd > 0.0)
        .map(|t| t.session_id.as_str())
        .collect();
    let start =
        chrono::Local::now().date_naive() - chrono::Days::new(u64::from(days.clamp(1, 3650) - 1));
    let eligible = labels
        .iter()
        .filter(|s| {
            matches!(s.kind.as_str(), "agent" | "thread")
                && owner.is_none_or(|id| s.created_by == id)
                && !measured.contains(s.id.as_str())
        })
        .filter_map(|s| {
            let last = chrono::DateTime::parse_from_rfc3339(&s.last_active_at).ok()?;
            (last.with_timezone(&chrono::Local).date_naive() >= start).then_some((last, s))
        });
    if limit == 0 {
        return (eligible.count(), vec![]);
    }
    let mut rows: Vec<_> = eligible.collect();
    let count = rows.len();
    rows.sort_unstable_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.id.cmp(&y.id)));
    let rows = rows
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(_, s)| SessionUsage {
            session_id: s.id.clone(),
            workspace_id: s.workspace_id.clone(),
            provider: s.provider.clone(),
            last_active: s.last_active_at.clone(),
            historical: s.historical,
            ..Default::default()
        })
        .collect();
    (count, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_provider_independent_owner_scoped_and_disjoint_from_measured_ids() {
        let now = chrono::Utc::now().to_rfc3339();
        let mut labels: Vec<_> = [
            "agy",
            "grok",
            "muse",
            "opencode",
            "pi",
            "claude-work",
            "claudework",
            "codex",
            "gemini",
            "other",
        ]
        .into_iter()
        .map(|p| UsageLabelRow {
            provider: p.into(),
            provider_slug: None,
            last_active_at: now.clone(),
            historical: true,
            created_at: now.clone(),
            id: p.into(),
            workspace_id: "w".into(),
            title: "T".into(),
            created_by: "a".into(),
            kind: "thread".into(),
            source: None,
        })
        .collect();
        let mut old = labels[0].clone();
        old.id = "old".into();
        old.last_active_at = "2000-01-01T00:00:00Z".into();
        labels.push(old);
        labels[1].created_by = "b".into();
        labels[2].kind = "agent".into();
        let totals = [SessionTotals {
            session_id: "codex".into(),
            total_tokens: 1,
            ..Default::default()
        }];
        assert_eq!(unmetered_history(&labels, &totals, None, 1, 0, 0).0, 9);
        let (count, rows) = unmetered_history(&labels, &totals, Some("a"), 1, 100, 0);
        assert_eq!(count, 8);
        assert_eq!(rows.len(), 8);
        assert_eq!(
            unmetered_history(&labels, &totals, Some("a"), 1, 2, 2).1[0].session_id,
            rows[2].session_id
        );
        assert!(rows
            .iter()
            .all(|r| r.historical && !matches!(r.session_id.as_str(), "old" | "codex" | "grok")));
        assert_eq!(
            unmetered_history(&labels, &totals, Some("a"), 1, 2, 0)
                .1
                .len(),
            2
        );
    }
}
