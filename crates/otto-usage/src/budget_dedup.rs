//! Budget-exceeded de-duplication logic extracted from the monitor so it can be
//! unit-tested without a running daemon context.
//!
//! The sampler in `otto-server::monitor::spawn_budget_sampler` uses
//! [`BudgetDedup`] to ensure that a crossing emits exactly one "exceeded"
//! event per window (and exactly one "recovered" event when spend drops back),
//! rather than re-firing on every metrics tick.

use otto_core::api::{BudgetStatusRow, UsageBudgetStatus};
use otto_state::{DbPool, SettingsRepo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const BUDGET_CROSSINGS: &str = "usage_budget_crossings_v1";

/// The result of one budget-check for a single `(scope, key)`.
#[derive(Debug, PartialEq, Eq)]
pub enum BudgetSignal {
    /// First time this `(scope, key)` has been seen above its cap — emit once.
    Exceeded,
    /// Was alerted above the cap but has now dropped back — emit once.
    Recovered,
    /// No state change (still below cap, or still above cap but already alerted).
    NoChange,
}

/// Last measured event-day split per configured cap. Never store prompts,
/// session identifiers or raw turns in the alert checkpoint.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Sample {
    day: String,
    limit: f64,
    window: u32,
    total: f64,
    today: Option<f64>,
    historical: bool,
}

/// The monitor saves the crossing state before broadcasting. Its generation
/// stamp is process-local so the first successful read after a restart always
/// checks whether any of the standing caps have recovered.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetDedup {
    alerted: HashSet<String>,
    samples: HashMap<String, Sample>,
    #[serde(skip)]
    checked: Option<BudgetCheckStamp>,
}

/// Everything a budget check's outcome depends on besides the stored spend:
/// the usage generation (bumped per usage-event write,
/// [`crate::UsageEngine::usage_generation`]), the budget config, and the
/// calendar day (the `today() - N` window rolls daily, so a capped key can
/// recover with no new usage). An unchanged stamp means the previous result
/// still holds, so the sampler skips the spend scan — which would otherwise
/// wake an idle-stopped ClickHouse on every metrics tick (perf3 N1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetCheckStamp {
    usage_gen: u64,
    config: String,
    /// Local and UTC dates — the window rolls on the server's `today()`.
    days: (chrono::NaiveDate, chrono::NaiveDate),
}

impl BudgetCheckStamp {
    /// Stamp for a check now. `config` is any stable rendering of the budget
    /// config (its JSON), so an edited cap or window re-checks immediately.
    pub fn now(usage_gen: u64, config: String) -> Self {
        Self::at(usage_gen, config, chrono::Utc::now())
    }

    fn at(usage_gen: u64, config: String, now: chrono::DateTime<chrono::Utc>) -> Self {
        Self {
            usage_gen,
            config,
            days: (
                now.with_timezone(&chrono::Local).date_naive(),
                now.date_naive(),
            ),
        }
    }
}

impl BudgetDedup {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn load(pool: &DbPool) -> otto_core::Result<Self> {
        let value = SettingsRepo::new(pool.clone())
            .get(BUDGET_CROSSINGS)
            .await?;
        value
            .map(serde_json::from_value)
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|e| otto_core::Error::Internal(format!("budget checkpoint: {e}")))
    }

    pub async fn disable(&mut self, pool: &DbPool) -> otto_core::Result<()> {
        if *self != Self::default() {
            SettingsRepo::new(pool.clone())
                .delete(BUDGET_CROSSINGS)
                .await?;
            self.clear();
        }
        Ok(())
    }

    /// Commit before publishing. A failed write retains the previous sample
    /// and stamp, so the next tick can retry without replaying a signal.
    pub async fn checkpoint(
        &mut self,
        pool: &DbPool,
        status: &UsageBudgetStatus,
    ) -> otto_core::Result<Vec<BudgetSignal>> {
        let mut next = self.clone();
        let signals = next.observe(status);
        if next != *self {
            let value = serde_json::to_value(&next)
                .map_err(|e| otto_core::Error::Internal(format!("budget checkpoint: {e}")))?;
            SettingsRepo::new(pool.clone())
                .put(BUDGET_CROSSINGS, &value)
                .await?;
            *self = next;
        }
        Ok(signals)
    }

    /// Apply one budget row's `exceeded` flag.
    ///
    /// - `exceeded = true, not in set` → insert + return `Exceeded`.
    /// - `exceeded = true, already in set` → return `NoChange`.
    /// - `exceeded = false, in set` → remove + return `Recovered`.
    /// - `exceeded = false, not in set` → return `NoChange`.
    pub fn apply(&mut self, scope: &str, key: &str, exceeded: bool) -> BudgetSignal {
        let entry = format!("{scope}:{key}");
        if exceeded {
            if self.alerted.insert(entry) {
                BudgetSignal::Exceeded
            } else {
                BudgetSignal::NoChange
            }
        } else if self.alerted.remove(&entry) {
            BudgetSignal::Recovered
        } else {
            BudgetSignal::NoChange
        }
    }

    /// A late import can push the rolling total over the cap even with no
    /// new work today. Preserve that verdict for admission and display. Avoid
    /// live interruptions when current-day spend alone could not have crossed.
    pub fn observe(&mut self, status: &UsageBudgetStatus) -> Vec<BudgetSignal> {
        if status.spend_unavailable {
            return status.rows.iter().map(|_| BudgetSignal::NoChange).collect();
        }
        let mut active = HashSet::new();
        let mut signals = Vec::with_capacity(status.rows.len());
        for row in &status.rows {
            let id = format!("{}:{}", row.scope, row.key);
            active.insert(id.clone());
            let previous = self.samples.get(&id);
            let was_historical = previous.is_some_and(|p| p.historical);
            let late = previous.is_some_and(|p| {
                if p.window != status.window_days || p.limit != row.limit_usd || p.total >= p.limit
                {
                    return false;
                }
                // No event today means none of the newly *recorded* dollars
                // came from today. Retain None on the row for display.
                let today = row.today_usd.unwrap_or_default();
                let live = if p.day == status.as_of {
                    (today - p.today.unwrap_or_default()).max(0.0)
                } else {
                    today
                };
                p.total + live + 0.000001 < p.limit
            });
            let signal = self.apply(&row.scope, &row.key, row.exceeded);
            let historical = row.exceeded && (was_historical || late);
            self.samples.insert(
                id,
                Sample {
                    day: status.as_of.clone(),
                    limit: row.limit_usd,
                    window: status.window_days,
                    total: row.spent_usd,
                    today: row.today_usd,
                    historical,
                },
            );
            // A silent crossing should also recover silently.
            signals.push(if historical || was_historical {
                BudgetSignal::NoChange
            } else {
                signal
            });
        }
        self.samples.retain(|k, _| active.contains(k));
        self.alerted.retain(|k| active.contains(k));
        signals
    }

    pub fn historical_crossing(&self, row: &BudgetStatusRow, window: u32) -> bool {
        row.exceeded
            && self
                .samples
                .get(&format!("{}:{}", row.scope, row.key))
                .is_some_and(|p| p.historical && p.window == window && p.limit == row.limit_usd)
    }

    /// True if the given `(scope, key)` pair is currently alerted.
    #[cfg(test)]
    pub fn is_alerted(&self, scope: &str, key: &str) -> bool {
        self.alerted.contains(&format!("{scope}:{key}"))
    }

    /// Clear all alerts (called when enforcement is turned off mid-session).
    pub fn clear(&mut self) {
        self.alerted.clear();
        self.samples.clear();
        self.checked = None;
    }

    /// True when a check with `stamp` would only repeat the last one: no
    /// usage written, same config, same day. Take the stamp BEFORE the
    /// check, so usage landing mid-check re-checks on the next tick.
    pub fn unchanged_since_last_check(&self, stamp: &BudgetCheckStamp) -> bool {
        self.checked.as_ref() == Some(stamp)
    }

    /// Record that a check with `stamp` completed.
    pub fn mark_checked(&mut self, stamp: BudgetCheckStamp) {
        self.checked = Some(stamp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(key: &str, total: f64, today: Option<f64>) -> BudgetStatusRow {
        BudgetStatusRow {
            key: key.into(),
            scope: "provider".into(),
            limit_usd: 100.0,
            spent_usd: total,
            today_usd: today,
            exceeded: total >= 100.0,
            ..Default::default()
        }
    }

    fn restart(state: &BudgetDedup) -> BudgetDedup {
        serde_json::from_value(serde_json::to_value(state).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn persistent_checkpoint_survives_database_reopen() {
        use BudgetSignal::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.sqlite");
        let db = otto_state::open(&path).await.unwrap();
        let mut status = UsageBudgetStatus {
            rows: vec![sample("work", 101.0, Some(11.0))],
            ..Default::default()
        };
        let mut state = BudgetDedup::load(&db).await.unwrap();
        assert_eq!(state.checkpoint(&db, &status).await.unwrap(), [Exceeded]);
        db.close().await;
        let db = otto_state::open(&path).await.unwrap();
        let mut state = BudgetDedup::load(&db).await.unwrap();
        assert_eq!(state.checkpoint(&db, &status).await.unwrap(), [NoChange]);
        status.rows[0] = sample("work", 92.0, Some(2.0));
        assert_eq!(state.checkpoint(&db, &status).await.unwrap(), [Recovered]);
        status.rows[0] = sample("work", 104.0, Some(14.0));
        assert_eq!(state.checkpoint(&db, &status).await.unwrap(), [Exceeded]);
        assert_eq!(state.checkpoint(&db, &status).await.unwrap(), [NoChange]);
        state.disable(&db).await.unwrap();
        assert!(!BudgetDedup::load(&db)
            .await
            .unwrap()
            .is_alerted("provider", "work"));
        db.close().await;
    }

    #[test]
    fn restart_suppresses_repeat_until_recovery_and_one_new_crossing() {
        use BudgetSignal::*;
        let mut state = BudgetDedup::new();
        let mut status = UsageBudgetStatus {
            as_of: "2026-12-09".into(),
            rows: vec![sample("a", 100.0, Some(10.0))],
            ..Default::default()
        };
        assert_eq!(state.observe(&status), [Exceeded]);
        let mut state = restart(&state);
        assert_eq!(state.observe(&status), [NoChange]);
        status.rows[0] = sample("a", 99.6, Some(9.6));
        assert_eq!(state.observe(&status), [Recovered]);
        let mut state = restart(&state);
        status.rows[0] = sample("a", 101.0, Some(11.0));
        assert_eq!(state.observe(&status), [Exceeded]);
        assert_eq!(state.observe(&status), [NoChange]);
    }

    #[test]
    fn historical_and_live_crossings_are_independent() {
        use BudgetSignal::*;
        let mut state = BudgetDedup::new();
        let mut status = UsageBudgetStatus {
            window_days: 30,
            as_of: "2026-12-09".into(),
            rows: vec![sample("a", 95.0, Some(0.0)), sample("b", 95.0, Some(7.0))],
            ..Default::default()
        };
        assert_eq!(state.observe(&status), [NoChange, NoChange]);
        let mut state = restart(&state);
        status.rows = vec![
            sample("a", 105.0, Some(0.0)),
            sample("b", 105.0, Some(17.0)),
        ];
        assert_eq!(state.observe(&status), [NoChange, Exceeded]);
        let mut state = restart(&state);
        assert!(state.historical_crossing(&status.rows[0], 30));
        assert!(!state.historical_crossing(&status.rows[1], 30));
        status.rows = vec![sample("a", 90.0, Some(0.0)), sample("b", 90.0, None)];
        assert_eq!(state.observe(&status), [NoChange, Recovered]);
        status.rows[0] = sample("a", 101.0, Some(11.0));
        assert_eq!(state.observe(&status), [Exceeded, NoChange]);
    }

    #[test]
    fn missing_day_does_not_create_a_live_alert_or_a_false_recovery() {
        use BudgetSignal::*;
        let mut state = BudgetDedup::new();
        let mut status = UsageBudgetStatus {
            window_days: 30,
            as_of: "2026-12-09".into(),
            rows: vec![sample("work", 95.0, None)],
            ..Default::default()
        };
        assert_eq!(state.observe(&status), [NoChange]);
        status.rows[0] = sample("work", 105.0, None);
        assert_eq!(state.observe(&status), [NoChange]);
        assert!(state.historical_crossing(&status.rows[0], 30));
        status.spend_unavailable = true;
        status.rows[0] = sample("work", 0.0, None);
        assert_eq!(state.observe(&status), [NoChange]);
        assert!(state.is_alerted("provider", "work"));
    }

    /// perf3 N1: the sampler re-checks only when usage was written, the
    /// config changed, or the day rolled — otherwise every metrics tick ran
    /// a spend scan that woke an idle-stopped ClickHouse.
    #[test]
    fn budget_check_skips_until_usage_config_or_day_changes() {
        let t0 = chrono::Utc::now();
        let mut dd = BudgetDedup::new();
        let first = BudgetCheckStamp::at(3, "{cap:10}".into(), t0);
        assert!(!dd.unchanged_since_last_check(&first), "first check runs");
        dd.mark_checked(first.clone());
        let tick = BudgetCheckStamp::at(3, "{cap:10}".into(), t0 + chrono::Duration::seconds(60));
        assert!(dd.unchanged_since_last_check(&tick), "idle tick skips");
        assert!(!dd.unchanged_since_last_check(&BudgetCheckStamp::at(4, "{cap:10}".into(), t0)));
        assert!(!dd.unchanged_since_last_check(&BudgetCheckStamp::at(3, "{cap:5}".into(), t0)));
        let tomorrow = BudgetCheckStamp::at(3, "{cap:10}".into(), t0 + chrono::Duration::days(1));
        assert!(!dd.unchanged_since_last_check(&tomorrow), "window rolled");
        dd.clear();
        assert!(
            !dd.unchanged_since_last_check(&first),
            "re-enable re-checks"
        );
    }

    #[test]
    fn first_crossing_emits_exceeded_once() {
        let mut dd = BudgetDedup::new();
        // First tick above cap → Exceeded.
        assert_eq!(dd.apply("provider", "claude", true), BudgetSignal::Exceeded);
        // Second + third tick still above cap → no repeat.
        assert_eq!(dd.apply("provider", "claude", true), BudgetSignal::NoChange);
        assert_eq!(dd.apply("provider", "claude", true), BudgetSignal::NoChange);
        assert!(dd.is_alerted("provider", "claude"));
    }

    #[test]
    fn recovery_emits_once_then_stops() {
        let mut dd = BudgetDedup::new();
        // Cross the cap.
        assert_eq!(dd.apply("workspace", "ws1", true), BudgetSignal::Exceeded);
        // Drop back below cap → single Recovered.
        assert_eq!(dd.apply("workspace", "ws1", false), BudgetSignal::Recovered);
        // Stay below cap → no repeat.
        assert_eq!(dd.apply("workspace", "ws1", false), BudgetSignal::NoChange);
        assert!(!dd.is_alerted("workspace", "ws1"));
    }

    #[test]
    fn re_crossing_after_recovery_emits_again() {
        let mut dd = BudgetDedup::new();
        dd.apply("provider", "codex", true); // exceeded
        dd.apply("provider", "codex", false); // recovered
                                              // Re-cross — should emit Exceeded again (set was cleared on recovery).
        assert_eq!(dd.apply("provider", "codex", true), BudgetSignal::Exceeded);
    }

    #[test]
    fn independent_keys_do_not_interfere() {
        let mut dd = BudgetDedup::new();
        assert_eq!(dd.apply("provider", "claude", true), BudgetSignal::Exceeded);
        // Different key — independent state.
        assert_eq!(dd.apply("provider", "codex", true), BudgetSignal::Exceeded);
        // First key — already alerted.
        assert_eq!(dd.apply("provider", "claude", true), BudgetSignal::NoChange);
        // Workspace scope is a separate namespace.
        assert_eq!(dd.apply("workspace", "ws1", true), BudgetSignal::Exceeded);
    }

    #[test]
    fn no_crossing_never_emits() {
        let mut dd = BudgetDedup::new();
        for _ in 0..5 {
            assert_eq!(
                dd.apply("provider", "claude", false),
                BudgetSignal::NoChange
            );
        }
    }

    #[test]
    fn clear_resets_all_alerts() {
        let mut dd = BudgetDedup::new();
        dd.apply("provider", "claude", true);
        dd.apply("workspace", "ws1", true);
        dd.clear();
        assert!(!dd.is_alerted("provider", "claude"));
        assert!(!dd.is_alerted("workspace", "ws1"));
        // After clear, a previously-exceeded key is eligible for Exceeded again.
        assert_eq!(dd.apply("provider", "claude", true), BudgetSignal::Exceeded);
    }
}
