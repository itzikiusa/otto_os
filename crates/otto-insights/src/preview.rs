//! Read-only projection of the scheduler's calendar and durable eligibility.
//! Never reserve a slot, wake the scheduler, or charge an attempt here.

use super::{
    catch_up_allowed, ctx, due_period, insights_dir, local_today, period_done, period_key,
    period_no_activity, read_config, read_schedule_status, requested_period, run_alive,
    InsightsConfig, InsightsConfigView, InsightsCtx, Kind, ScheduleAttempt, ACTIVE_RUNS,
};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Due,
    Running,
    Complete,
    NoActivity,
    Paused,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleRow {
    cadence: &'static str,
    start: NaiveDate,
    end: NaiveDate,
    state: State,
    next_at: Option<DateTime<Utc>>,
}

fn project(
    dir: &Path,
    cfg: &InsightsConfig,
    now: DateTime<Utc>,
    zone: &impl TimeZone,
    active: &[String],
) -> Vec<ScheduleRow> {
    let today = local_today(now, zone);
    Kind::ALL
        .into_iter()
        .filter(|&kind| cfg.enabled(kind))
        .map(|kind| {
            let (start, end) = due_period(kind, today);
            let key = period_key(kind, start, end);
            let state = if active.contains(&key) {
                State::Running
            } else if period_done(dir, kind, start, end) {
                State::Complete
            } else if period_no_activity(dir, kind, start, end) {
                State::NoActivity
            } else if catch_up_allowed(dir, &key) {
                State::Due
            } else {
                State::Paused
            };
            // Midnight is a calendar boundary, not an appointment. Resolve
            // the offset for that date, including changes since today.
            let next_at = requested_period(kind, 0, today)
                .and_then(|(_, end)| end.succ_opt())
                .and_then(|day| day.and_hms_opt(0, 0, 0))
                .and_then(|at| zone.from_local_datetime(&at).earliest())
                .map(|at| at.with_timezone(&Utc));
            ScheduleRow {
                cadence: kind.word(),
                start,
                end,
                state,
                next_at,
            }
        })
        .collect()
}

fn visible_attempts(dir: &Path) -> std::collections::BTreeMap<String, ScheduleAttempt> {
    // A manual Run can resolve the failed period without another scheduler
    // tick. Keep history on disk and hide only superseded rows in the UI.
    let mut attempts = read_schedule_status(dir);
    attempts.retain(|_, attempt| {
        !crate::report_status_checked(dir, &attempt.period, false, true)
            .is_ok_and(|status| status.complete && !(status.no_activity && attempt.no_activity))
    });
    attempts
}

pub(super) async fn config_view(
    ctx: &dyn InsightsCtx,
    saved: Option<InsightsConfig>,
) -> InsightsConfigView {
    let dir = insights_dir(ctx);
    // Include pending reservations. Unlike the attachable-runs list we must
    // not show a report as due during the short session startup window.
    let candidates = ACTIVE_RUNS.lock().await.all_live(&dir, |_| true);
    let mut active = Vec::new();
    for run in candidates {
        if run_alive(ctx, &dir, &run).await {
            active.push(run.report_key);
        }
    }
    ctx::blocking(move || {
        let config = saved.unwrap_or_else(|| read_config(&dir));
        let schedule_preview = project(&dir, &config, Utc::now(), &chrono::Local, &active);
        InsightsConfigView {
            config,
            schedule_status: visible_attempts(&dir),
            schedule_preview,
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manually_completed_period_clears_only_its_own_failure_in_config() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let daily = dir.join("daily");
        std::fs::create_dir(&daily).unwrap();
        for (word, period) in [
            ("daily", "daily:20261201_20261201"),
            ("weekly", "weekly:20261123_20261129"),
        ] {
            crate::write_schedule_status(
                dir,
                word,
                Some(ScheduleAttempt {
                    period: period.into(),
                    attempts: 3,
                    last_error: Some("failed".into()),
                    gave_up: true,
                    no_activity: false,
                    at: Utc::now(),
                }),
            );
        }
        let manifest = daily.join("completion-daily-20261201_20261201.json");
        std::fs::write(&manifest, r#"{"complete":false}"#).unwrap();
        assert_eq!(visible_attempts(dir).len(), 2);
        std::fs::write(&manifest, r#"{"complete":true,"no_activity":true}"#).unwrap();
        assert!(!visible_attempts(dir).contains_key("daily"));
        std::fs::write(
            dir.join("index.json"),
            r#"{"series":[{"period_key":"daily:20261201_20261201"}]}"#,
        )
        .unwrap();
        for (prefix, ext) in [("report", "html"), ("metrics", "json"), ("summary", "md")] {
            std::fs::write(
                daily.join(format!("{prefix}-daily-20261201_20261201.{ext}")),
                "data",
            )
            .unwrap();
        }
        std::fs::write(&manifest, r#"{"complete":true}"#).unwrap();
        let attempts = visible_attempts(dir);
        assert!(attempts.contains_key("weekly"));
        assert!(!attempts.contains_key("daily"));
        assert_eq!(
            read_schedule_status(dir).len(),
            2,
            "projection is read-only"
        );
    }

    #[test]
    fn preview_matches_local_rollover_without_admitting_a_run() {
        let dir = tempfile::tempdir().unwrap();
        let east = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
        let monday = Utc.with_ymd_and_hms(2027, 1, 31, 15, 0, 0).unwrap();
        let cfg = InsightsConfig {
            daily: true,
            weekly: true,
            monthly: true,
            ..Default::default()
        };
        let before = project(
            dir.path(),
            &cfg,
            monday - chrono::Duration::seconds(1),
            &east,
            &[],
        );
        assert!(before.iter().all(|row| row.next_at == Some(monday)));
        let active = ["daily:20270131_20270131".to_string()];
        for _ in 0..2 {
            let rows = project(dir.path(), &cfg, monday, &east, &active);
            assert_eq!(rows[0].state, State::Running);
            assert_eq!(rows[1].state, State::Due);
            assert_eq!(rows[1].start.to_string(), "2027-01-25");
            assert_eq!(rows[1].next_at, Some(monday + chrono::Duration::days(7)));
            assert_eq!(rows[2].state, State::Due);
            assert_eq!(rows[2].start.to_string(), "2027-01-01");
            assert_eq!(rows[2].next_at, Some(monday + chrono::Duration::days(28)));
        }
        assert!(!dir.path().join("monthly").exists());
    }

    #[test]
    fn preview_excludes_complete_stopped_exhausted_and_inactive_periods() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc.with_ymd_and_hms(2027, 2, 1, 6, 0, 0).unwrap();
        let cfg = InsightsConfig {
            daily: true,
            ..Default::default()
        };
        let daily = dir.path().join("daily");
        std::fs::create_dir_all(&daily).unwrap();
        let check = |expected| {
            let rows = project(dir.path(), &cfg, now, &Utc, &[]);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].state, expected);
        };
        let manifest = daily.join("completion-daily-20270131_20270131.json");
        std::fs::write(&manifest, r#"{"stopped":true}"#).unwrap();
        check(State::Paused);
        std::fs::write(&manifest, r#"{"attempt":3}"#).unwrap();
        check(State::Paused);
        std::fs::write(&manifest, r#"{"complete":true,"no_activity":true}"#).unwrap();
        check(State::NoActivity);
        std::fs::write(
            dir.path().join("index.json"),
            r#"{"series":[{"period_key":"daily:20270131_20270131"}]}"#,
        )
        .unwrap();
        for file in [
            "report-daily-20270131_20270131.html",
            "metrics-daily-20270131_20270131.json",
            "summary-daily-20270131_20270131.md",
        ] {
            std::fs::write(daily.join(file), "data").unwrap();
        }
        std::fs::write(&manifest, r#"{"complete":true}"#).unwrap();
        check(State::Complete);
    }
}
