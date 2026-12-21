//! Validation and clock-change previews shared by scheduled tasks.
use crate::{cadence, scheduled_delivery::recipients};
use chrono::{DateTime, NaiveDate, NaiveTime, Offset, Utc};
use otto_core::Error;
use serde_json::Value;

pub fn validate(s: &Value) -> otto_core::Result<()> {
    if let Some(policy) = s.get("missed") {
        if s["cadence"] == "once"
            || !matches!(policy.as_str(), Some("skip" | "latest" | "catch_up"))
        {
            return Err(Error::Invalid(
                "Choose a missed-run policy for a recurring schedule.".into(),
            ));
        }
        if policy == "catch_up" && !matches!(s["catch_up"].as_u64(), Some(1..=10)) {
            return Err(Error::Invalid("Catch up between 1 and 10 runs.".into()));
        }
    }
    if let Some(list) = s.get("holidays") {
        if s["cadence"] == "once"
            || !list.as_array().is_some_and(|a| {
                a.len() <= 100
                    && a.iter().all(|d| {
                        d.as_str()
                            .and_then(|s| s.parse::<NaiveDate>().ok())
                            .is_some_and(|day| d.as_str() == Some(day.to_string().as_str()))
                    })
            })
        {
            return Err(Error::Invalid(
                "Enter up to 100 holiday dates in YYYY-MM-DD format.".into(),
            ));
        }
    }
    Ok(())
}

pub fn validate_destination(d: &Value) -> otto_core::Result<()> {
    if d.get("heartbeat")
        .is_some_and(|v| !matches!(v.as_u64(), Some(2..=100)))
    {
        return Err(Error::Invalid(
            "Bundle 2 to 100 empty reports at a time.".into(),
        ));
    }
    if let Some(list) = d.get("also") {
        if !matches!(
            d["type"].as_str(),
            Some("slack" | "telegram" | "email" | "webhook")
        ) || !list.as_array().is_some_and(|a| {
            a.len() <= 7
                && a.iter().all(|r| {
                    let key = match r["type"].as_str() {
                        Some("email") => "to",
                        Some("slack" | "telegram") => "chat_id",
                        Some("webhook") => "url",
                        _ => return false,
                    };
                    r.get("also").is_none()
                        && r[key]
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty() && !s.contains(['\r', '\n']))
                })
        }) {
            return Err(Error::Invalid(
                "Choose up to seven additional delivery addresses.".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for address in recipients(d) {
            if !seen.insert((
                address["type"].as_str(),
                address["to"].as_str(),
                address["url"].as_str(),
                address["chat_id"].as_str(),
            )) {
                return Err(Error::Invalid(
                    "Remove the duplicate delivery address.".into(),
                ));
            }
        }
    }
    if let Some(q) = d.get("quiet") {
        if !q.as_array().is_some_and(|r| {
            r.len() == 2
                && r[0] != r[1]
                && r.iter().all(|v| {
                    v.as_str().is_some_and(|s| {
                        s.len() == 5 && NaiveTime::parse_from_str(s, "%H:%M").is_ok()
                    })
                })
        }) {
            return Err(Error::Invalid(
                "Choose two different times for quiet hours.".into(),
            ));
        }
    }
    if d.get("max_age_min")
        .is_some_and(|v| !matches!(v.as_u64(), Some(1..=43200)))
    {
        return Err(Error::Invalid(
            "Choose a report lifetime of 1 to 43,200 minutes.".into(),
        ));
    }
    Ok(())
}

pub fn holiday(s: &Value, tz: chrono_tz::Tz, at: DateTime<Utc>) -> bool {
    otto_state::scheduled_tasks::is_holiday(s, at.with_timezone(&tz).date_naive())
}

/// Keep the durable wake-up (needed to record holiday skips) independent
/// from the eligible instant shown on task lists and after a manual run.
pub fn display_next(task: &mut otto_core::domain::ScheduledTask) {
    if !task.enabled || task.schedule.get("holidays").is_none() {
        return;
    }
    let Some(first) = task
        .next_run_at
        .as_deref()
        .and_then(|t| t.parse::<DateTime<Utc>>().ok())
    else {
        return;
    };
    let tz = cadence::task_tz(&task.timezone);
    if holiday(&task.schedule, tz, first) {
        task.next_run_at = eligible(&task.schedule, tz, first).map(|at| at.to_rfc3339());
    }
}

pub fn eligible(s: &Value, tz: chrono_tz::Tz, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    otto_state::scheduled_tasks::next_eligible(s, tz.name(), at)
}

/// Compare the actual schedule on either side of the next UTC offset change.
/// Search by day, then step the scheduler only within the transition window.
pub fn transition(s: &Value, tz: chrono_tz::Tz, now: DateTime<Utc>) -> Vec<String> {
    if s["cadence"] == "once" {
        return vec![];
    }
    let offset = |at: DateTime<Utc>| at.with_timezone(&tz).offset().fix().local_minus_utc();
    let initial = offset(now);
    let Some(day) = (1..=370)
        .map(|i| now + chrono::Duration::days(i))
        .find(|&d| offset(d) != initial)
    else {
        return vec![];
    };
    let mut cursor = day - chrono::Duration::days(1);
    for _ in 0..12 {
        let midpoint = cursor + (day - cursor) / 2;
        if offset(midpoint) == initial {
            cursor = midpoint;
        } else {
            break;
        }
    }
    let mut anchor = now;
    if s["cadence"] == "interval" {
        let min = s["every_min"].as_i64().unwrap_or(60).max(5);
        anchor += chrono::Duration::minutes((cursor - now).num_minutes().max(0) / min * min);
    } else {
        // Start near the transition for dense cron schedules. If the
        // first occurrence is already on the new offset, widen the
        // lookback to include a monthly occurrence on the old offset.
        anchor = (cursor - chrono::Duration::days(1)).max(now);
        if s["cadence"] != "cron"
            || cadence::next_run(s, anchor, tz).is_some_and(|at| offset(at) != initial)
        {
            anchor = (cursor - chrono::Duration::days(35)).max(now);
        }
    }
    let mut before = None;
    for _ in 0..3200 {
        let Some(at) = cadence::next_run(s, anchor, tz) else {
            break;
        };
        anchor = at;
        if holiday(s, tz, at) {
            continue;
        }
        if at >= now && offset(at) != initial {
            return before.map_or_else(Vec::new, |b| vec![b, at.to_rfc3339()]);
        }
        if at >= now {
            before = Some(at.to_rfc3339());
        }
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn next_eligible_preserves_the_interval_phase_after_a_short_local_day() {
        let s = json!({"cadence":"interval","every_min":60,"holidays":["2026-03-08"]});
        let at = "2026-03-08T05:37:00Z".parse().unwrap();
        assert_eq!(
            eligible(&s, chrono_tz::America::New_York, at),
            Some("2026-03-09T04:37:00Z".parse().unwrap())
        );
    }
    #[test]
    fn preview_monthly_cron_keeps_the_previous_offset() {
        let schedule = json!({"cadence":"cron","expr":"0 9 15 * *"});
        let now = "2026-02-02T00:00:00Z".parse().unwrap();
        assert_eq!(
            transition(&schedule, chrono_tz::America::New_York, now),
            vec!["2026-02-15T14:00:00+00:00", "2026-03-15T13:00:00+00:00"]
        );
    }

    #[test]
    fn preview_steps_local_calendar_across_the_spring_jump() {
        let s = json!({"cadence":"daily","at":"09:00","holidays":["2026-03-07"]});
        assert!(validate(&s).is_ok());
        assert_eq!(
            transition(
                &s,
                chrono_tz::America::New_York,
                "2026-03-02T00:00:00Z".parse().unwrap()
            ),
            vec!["2026-03-06T14:00:00+00:00", "2026-03-08T13:00:00+00:00"]
        );
        assert!(validate(&json!({"missed":"catch_up","catch_up":0})).is_err());
        assert!(validate(&json!({"holidays":["2026-02-30"]})).is_err());
        assert!(validate_destination(
            &json!({"type":"email","to":"a","also":[{"type":"email","to":"a"}]})
        )
        .is_err());
    }
}
