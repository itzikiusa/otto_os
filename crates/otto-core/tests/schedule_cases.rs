//! When a saved schedule runs, checked against the calendar.
//!
//! The cases live in `docs/contracts/schedule-cases.json` and are shared: this
//! test checks `otto_core::cadence` (what the daemon fires on), and
//! `ui/unit/scheduleWeek.test.ts` checks `ui/src/lib/scheduleWeek.ts` (the week
//! the Schedule page draws). The page may never show a time the daemon would
//! not run at, so a new cadence or rule gets its case there first.

use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use otto_core::cadence::{
    effective_cursor, is_due_since, next_run, rearms, served_occurrence, task_tz, validate,
};
use serde::Deserialize;
use serde_json::Value;

const CASES: &str = include_str!("../../../docs/contracts/schedule-cases.json");

#[derive(Deserialize)]
struct Cases {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    schedule: Value,
    timezone: String,
    #[serde(default = "yes")]
    enabled: bool,
    last_run_at: Option<DateTime<Utc>>,
    armed_at: DateTime<Utc>,
    next_run_at: Option<DateTime<Utc>>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    runs: Vec<DateTime<Utc>>,
}

fn yes() -> bool {
    true
}

fn cases() -> Vec<Case> {
    serde_json::from_str::<Cases>(CASES).unwrap().cases
}

impl Case {
    fn tz(&self) -> Tz {
        task_tz(&self.timezone)
    }

    /// The cursor the schedulers pass on, after the run at `last`.
    fn cursor(&self, last: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
        effective_cursor(&self.schedule, last, Some(self.armed_at))
    }

    /// The next run the daemon stores after the run at `last`.
    fn next(&self, last: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
        let from = self.cursor(last).unwrap_or(self.armed_at);
        next_run(&self.schedule, from, self.tz())
    }

    fn due(&self, last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
        let cursor = self.cursor(last);
        is_due_since(&self.schedule, cursor, Some(self.armed_at), now, self.tz())
    }

    fn served(&self, last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
        let cursor = self.cursor(last);
        served_occurrence(&self.schedule, cursor, Some(self.armed_at), now, self.tz())
    }

    /// Every run in `[from, to)`, following the scheduler from one run to the
    /// next: not due a minute early, due on the minute, serving that minute.
    fn walk(&self) -> Vec<DateTime<Utc>> {
        let name = &self.name;
        let minute = Duration::minutes(1);
        let mut last = self.last_run_at;
        let mut runs = Vec::new();
        // Nothing ran until `from` (the Mac slept): one run makes up for all
        // that was missed.
        if self.next(last).is_some_and(|next| next < self.from) {
            assert!(self.due(last, self.from), "{name}: overdue but not due");
            last = Some(self.served(last, self.from));
        }
        while let Some(next) = self.next(last).filter(|next| *next < self.to) {
            assert!(!self.due(last, next - minute), "{name}: early at {next}");
            assert!(self.due(last, next), "{name}: not due at {next}");
            assert_eq!(self.served(last, next), next, "{name}: serves another run");
            assert!(last.is_none_or(|l| l < next), "{name}: stuck at {next}");
            runs.push(next);
            last = Some(next);
        }
        assert!(!self.due(last, self.to - minute), "{name}: missed a run");
        runs.retain(|run| *run >= self.from);
        runs
    }
}

#[test]
fn the_daemon_runs_at_the_shared_times() {
    for case in cases().iter().filter(|c| c.enabled) {
        let name = &case.name;
        assert!(validate(&case.schedule).is_ok(), "{name}: can't be saved");
        let next = case.next(case.last_run_at);
        assert_eq!(next, case.next_run_at, "{name}: next run");
        assert_eq!(case.walk(), case.runs, "{name}: runs");
    }
}

/// The schedulers read enabled rows only, so a paused schedule never reaches
/// the cadence. Resuming re-arms it, which is what drops the runs it missed.
#[test]
fn a_paused_schedule_has_no_runs_and_resuming_rearms_it() {
    let paused: Vec<Case> = cases().into_iter().filter(|c| !c.enabled).collect();
    assert!(!paused.is_empty());
    for case in paused {
        assert!(case.runs.is_empty(), "{}", case.name);
        let tz = &case.timezone;
        assert!(rearms(false, Some(true), &case.schedule, None, tz, None));
    }
}

/// The first run in the range is the stored next run, whenever it is in it.
#[test]
fn the_shared_cases_hold_together_and_cover_every_cadence() {
    let all = cases();
    for case in all.iter().filter(|c| c.enabled) {
        let range = case.from..case.to;
        if let Some(next) = case.next_run_at.filter(|n| range.contains(n)) {
            assert_eq!(case.runs.first(), Some(&next), "{}", case.name);
        }
    }
    for kind in ["interval", "daily", "weekly", "cron", "once"] {
        let covered = all.iter().any(|c| c.schedule["cadence"] == kind);
        assert!(covered, "no case for {kind}");
    }
}
