//! One claim per UTC instant, including holidays and deliberately missed runs.
//! Bound each scan so a clock jump never holds SQLite for an unbounded backlog.
use super::*;
use chrono::{DateTime, Duration};
use otto_core::cadence;

pub(super) struct Occurrence {
    pub at: String,
    pub next: Option<String>,
    pub skip: Option<&'static str>,
}

/// Pick the oldest of the newest N eligible slots. For large backlogs, keep
/// one extra batch as lookahead and only commit the skipped prefix this tick.
pub(super) fn plan(task: &ScheduledTask, now: DateTime<Utc>) -> Vec<Occurrence> {
    let s = &task.schedule;
    let tz = cadence::task_tz(&task.timezone);
    let parse = |v: &str| v.parse::<DateTime<Utc>>().ok();
    let mut cursor = [
        task.last_run_at.as_deref(),
        task.armed_at.as_deref(),
        Some(&task.created_at),
    ]
    .into_iter()
    .flatten()
    .filter_map(parse)
    .max()
    .unwrap_or(now);
    let mut due = Vec::new();
    let mut eligible = 0usize;
    let limit = if s["missed"] == "catch_up" {
        s["catch_up"].as_u64().unwrap_or(3).clamp(1, 10) as usize
    } else {
        1
    };
    for _ in 0..128 {
        let Some(at) = cadence::next_run(s, cursor, tz).filter(|at| *at > cursor && *at <= now)
        else {
            break;
        };
        let skip = if is_holiday(s, at.with_timezone(&tz).date_naive()) {
            Some("Local holiday")
        } else if s["missed"] == "skip" && now - at >= Duration::seconds(90) {
            Some("Missed by at least 90 seconds")
        } else {
            eligible += 1;
            None
        };
        due.push(Occurrence {
            at: fmt(at),
            next: cadence::next_run(s, at, tz).map(fmt),
            skip,
        });
        cursor = at;
    }
    // Count eligible slots beyond this batch, hopping over excluded local
    // days. Ten raw slots of lookahead are insufficient around holidays.
    if due.len() == 128 && eligible > 0 && s["missed"] != "skip" {
        for _ in 0..limit {
            let Some(at) = cadence::next_run(s, cursor, tz)
                .and_then(|first| next_eligible(s, &task.timezone, first))
                .filter(|at| *at > cursor && *at <= now)
            else {
                break;
            };
            eligible += 1;
            cursor = at;
        }
    }
    let mut batch = Vec::new();
    for mut slot in due {
        if slot.skip.is_none() && eligible > limit {
            slot.skip = Some("Outside the catch-up limit");
            eligible -= 1;
        }
        let launch = slot.skip.is_none();
        batch.push(slot);
        if launch {
            break;
        }
    }
    batch
}

pub fn next_eligible(s: &Value, timezone: &str, mut at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let tz = cadence::task_tz(timezone);
    // At most 100 excluded dates. Jump to the last second of each
    // excluded local date, preserving phase for elapsed-time intervals.
    for _ in 0..=100 {
        if !is_holiday(s, at.with_timezone(&tz).date_naive()) {
            return Some(at);
        }
        let midnight = at
            .with_timezone(&tz)
            .date_naive()
            .succ_opt()?
            .and_hms_opt(0, 0, 0)?;
        let boundary = (0..=180).find_map(|m| {
            let instant = midnight.checked_add_signed(chrono::Duration::minutes(m))?;
            instant
                .and_local_timezone(tz)
                .earliest()
                .map(|t| t.with_timezone(&Utc))
        })?;
        let mut anchor = boundary - chrono::Duration::seconds(1);
        if s["cadence"] == "interval" {
            let min = s["every_min"]
                .as_i64()
                .unwrap_or(60)
                .max(cadence::MIN_INTERVAL_MIN);
            anchor = at + chrono::Duration::minutes((anchor - at).num_minutes().max(0) / min * min);
        }
        at = cadence::next_run(s, anchor, tz)?;
    }
    None
}

pub fn is_holiday(s: &Value, date: chrono::NaiveDate) -> bool {
    s["holidays"].as_array().is_some_and(|days| {
        let local = date.to_string();
        days.iter().any(|day| day == &local)
    })
}
