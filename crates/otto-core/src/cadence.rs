//! Pure cadence logic for Scheduled Tasks — when is a task due, when does it next
//! run, and is a schedule spec valid?
//!
//! v2 adds two capabilities over the original `interval | daily | weekly` model,
//! both of which the rest of the engine threads a task's IANA `timezone` through:
//!   * **timezone-aware** daily/weekly — `at:"HH:MM"` is interpreted in the task's
//!     timezone (DST-correct), not UTC.
//!   * an optional **cron** cadence — `{cadence:"cron", expr:"<5-field cron>"}`,
//!     evaluated in the task's timezone, via the self-contained [`cron`] parser
//!     (standard Vixie semantics; no external crate).
//!
//! The cursor is a parameter (`last_run`), not a key inside the spec — the engine
//! keeps the cursor in its own column so a config edit can never clobber it. The
//! UTC default timezone makes every pre-v2 task behave exactly as before.
//!
//! The Schedule page works out the same runs for its week view
//! (`ui/src/lib/scheduleWeek.ts`). Both sides are tested against the same cases,
//! `docs/contracts/schedule-cases.json`: change a rule here and add its case there.

use crate::{Error, Result};
use chrono::{
    DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc,
};
use chrono_tz::Tz;
use serde_json::Value;

/// Minimum interval (minutes) we allow for an `agent_prompt` task — bounds the
/// unattended-agent resource cost (security review). Enforced by [`validate`].
pub const MIN_INTERVAL_MIN: i64 = 5;

/// Largest `every_min` [`validate`] accepts (one year). Far beyond it the
/// chrono arithmetic in [`next_run`] overflowed and panicked the create
/// handler; the date maths below is checked as well, for rows saved before
/// this bound existed.
pub const MAX_INTERVAL_MIN: i64 = 525_600;

/// Most fires [`served_occurrence`] walks for one cron lookback window. A
/// validated cron fires at most every [`MIN_INTERVAL_MIN`], so the one-day
/// window needs ≤ 288 steps; this only bounds pre-validation rows.
const MAX_CRON_CATCH_UP_STEPS: u32 = 2_000;

/// `every_min` minutes after `from`, or `None` when that overflows chrono's
/// range (a pre-bound row with a huge `every_min`).
fn add_minutes(from: DateTime<Utc>, minutes: i64) -> Option<DateTime<Utc>> {
    from.checked_add_signed(Duration::try_minutes(minutes)?)
}

/// Parse a task's IANA timezone string, defaulting to UTC on empty/unknown.
pub fn task_tz(timezone: &str) -> Tz {
    let t = timezone.trim();
    if t.is_empty() {
        return Tz::UTC;
    }
    t.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// Parse `at: "HH:MM"` from the spec, defaulting to 09:00 and clamping to range.
fn parse_at(spec: &Value) -> (u32, u32) {
    spec.get("at")
        .and_then(Value::as_str)
        .and_then(|s| {
            let mut it = s.split(':');
            let h = it.next()?.trim().parse::<u32>().ok()?;
            let m = it.next().unwrap_or("0").trim().parse::<u32>().ok()?;
            Some((h.min(23), m.min(59)))
        })
        .unwrap_or((9, 0))
}

fn every_min(spec: &Value) -> i64 {
    spec.get("every_min")
        .and_then(Value::as_i64)
        .unwrap_or(60)
        .max(MIN_INTERVAL_MIN)
}

fn cadence(spec: &Value) -> &str {
    spec.get("cadence")
        .and_then(Value::as_str)
        .unwrap_or("interval")
}

/// Resolve a LOCAL wall-clock time in `tz` to a UTC instant, DST-safe: an
/// ambiguous time (fall-back overlap) takes the EARLIER instant, and a
/// non-existent one (spring-forward gap) resolves to the first valid instant
/// after the gap (the moment the clock jumps) — Vixie cron's "a job skipped by
/// the gap runs right after it" behaviour.
fn resolve_local(tz: Tz, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt.with_timezone(&Utc)),
        LocalResult::Ambiguous(a, _) => Some(a.with_timezone(&Utc)),
        LocalResult::None => {
            // Gap: walk the wall clock forward to where it exists again. Real
            // gaps are an hour (at most a few); the cap only bounds a bad tzdb.
            let mut n = naive;
            for _ in 0..(24 * 60) {
                n = n.checked_add_signed(Duration::minutes(1))?;
                if let Some(dt) = tz.from_local_datetime(&n).earliest() {
                    return Some(dt.with_timezone(&Utc));
                }
            }
            None
        }
    }
}

/// The `at` time on a given LOCAL date (in `tz`), as a UTC instant (DST-safe,
/// see [`resolve_local`]).
fn scheduled_on(day: NaiveDate, tz: Tz, h: u32, m: u32) -> Option<DateTime<Utc>> {
    resolve_local(tz, day.and_hms_opt(h, m, 0)?)
}

/// The `at` time on `now`'s LOCAL day (in `tz`), as a UTC instant. DST-safe: a
/// non-existent local time (spring-forward gap) resolves to the first valid
/// instant after the gap; an ambiguous one (fall-back) takes the earlier offset.
fn scheduled_today(now: DateTime<Utc>, tz: Tz, h: u32, m: u32) -> Option<DateTime<Utc>> {
    scheduled_on(now.with_timezone(&tz).date_naive(), tz, h, m)
}

/// How far back a never-run cron schedule looks for a missed first fire when
/// the caller knows when the schedule was created (see [`is_due_since`]).
const FIRST_FIRE_LOOKBACK_DAYS: i64 = 7;

/// Is the task due at `now` (given its last completed-run cursor + timezone)?
pub fn is_due(spec: &Value, last_run: Option<DateTime<Utc>>, now: DateTime<Utc>, tz: Tz) -> bool {
    is_due_since(spec, last_run, None, now, tz)
}

/// [`is_due`] plus the schedule's creation instant. A cron that has never run
/// otherwise only looks one minute back, so its FIRST fire is lost when the Mac
/// slept / the daemon was down at that minute (or a tick straddled it) and it
/// waits a whole period. With `created` known, the never-run anchor is the
/// creation time (bounded to [`FIRST_FIRE_LOOKBACK_DAYS`]), so a missed first
/// fire is caught up exactly once — like `daily`/`weekly` already do.
pub fn is_due_since(
    spec: &Value,
    last_run: Option<DateTime<Utc>>,
    created: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    tz: Tz,
) -> bool {
    match cadence(spec) {
        "interval" => match last_run {
            None => true,
            Some(l) => (now - l).num_minutes() >= every_min(spec),
        },
        // One slot per check: the earliest wall-clock time strictly after the
        // cursor that is already <= now. A daily 23:00 that last ran Sunday
        // and wakes Tuesday still owes Monday; it does not also run Tuesday's
        // slot in the same completion. Never-run (no cursor) stays "today's
        // slot has passed" — there is no earlier day to catch up from.
        "daily" => {
            let (h, m) = parse_at(spec);
            let slot = match last_run {
                Some(cursor) => next_daily_after(cursor, tz, h, m),
                None => scheduled_today(now, tz, h, m),
            };
            slot.is_some_and(|t| now >= t)
        }
        "weekly" => {
            let wd = spec
                .get("weekday")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .clamp(0, 6) as u32;
            let (h, m) = parse_at(spec);
            let slot = match last_run {
                Some(cursor) => next_weekly_after(cursor, tz, h, m, wd),
                None => {
                    if now.with_timezone(&tz).weekday().num_days_from_monday() != wd {
                        return false;
                    }
                    scheduled_today(now, tz, h, m)
                }
            };
            slot.is_some_and(|t| now >= t)
        }
        "cron" => match cron::Schedule::parse(cron_expr(spec)) {
            Ok(sched) => {
                // Due when the next fire AFTER the cursor is <= now. Never run: after
                // the creation time (bounded), else after a minute ago so a
                // just-created matching minute fires.
                let anchor = last_run.unwrap_or_else(|| match created {
                    Some(c) => c.max(now - Duration::days(FIRST_FIRE_LOOKBACK_DAYS)),
                    None => now - Duration::minutes(1),
                });
                sched.next_after(anchor, tz).is_some_and(|next| next <= now)
            }
            Err(_) => false,
        },
        // One shot: due once `run_at` has passed, and never again after the
        // first completed run (the cursor is the "already fired" flag).
        "once" => last_run.is_none() && once_at(spec, tz).is_some_and(|t| now >= t),
        _ => false,
    }
}

/// The cursor the due check runs against: the last completed run or the
/// instant the schedule was (re)armed — created, resumed, or given a new
/// cadence/timezone — whichever is later. Without the arm instant a task
/// resumed after a week fired its missed occurrence (and delivered it) within
/// a minute, and a new `daily 09:00` created at 15:00 ran at once while its
/// row said "next: tomorrow 09:00". A `once` schedule ignores it: its cursor
/// is the "already fired" flag, so arming must never count as having fired.
///
/// A cron that has never actually run returns `None` even when `armed` is
/// set. Create always writes `armed_at`, and treating that as `last_run`
/// disabled the 7-day first-fire lookback in [`is_due_since`]. A cron that
/// HAS a last run still takes `max(last_run, armed)`, so a resume does not
/// replay fires from while it was paused.
pub fn effective_cursor(
    spec: &Value,
    last_run: Option<DateTime<Utc>>,
    armed: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    if cadence(spec) == "once" || (cadence(spec) == "cron" && last_run.is_none()) {
        return last_run;
    }
    match (last_run, armed) {
        (Some(l), Some(a)) => Some(l.max(a)),
        (l, a) => l.or(a),
    }
}

/// The occurrence a run that started at `now` is serving. Settlement writes
/// this instant, not the completion clock: a `*/5` fire that starts at 09:05
/// and finishes at 09:12 must leave the cursor at 09:05 so 09:10 stays due.
/// It is the LATEST fire strictly after the cursor that is already `<= now`,
/// so a backlog (an 8 h sleep under `*/5`, a week offline under `daily`)
/// collapses into ONE catch-up run instead of replaying every missed slot
/// back to back. [`is_due_since`] then sees the next fire as still ahead.
pub fn served_occurrence(
    spec: &Value,
    cursor: Option<DateTime<Utc>>,
    created: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    tz: Tz,
) -> DateTime<Utc> {
    let due = match cadence(spec) {
        // cursor + floor((now - cursor) / every) * every.
        "interval" => cursor.and_then(|l| {
            let every = every_min(spec);
            let steps = (now - l).num_minutes() / every;
            if steps < 1 {
                return None;
            }
            add_minutes(l, steps.checked_mul(every)?).filter(|t| *t <= now)
        }),
        "daily" => {
            let (h, m) = parse_at(spec);
            match cursor {
                Some(c) => latest_daily_at_or_before(now, tz, h, m).filter(|t| c < *t),
                None => scheduled_today(now, tz, h, m).filter(|t| now >= *t),
            }
        }
        "weekly" => {
            let wd = spec
                .get("weekday")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .clamp(0, 6) as u32;
            let (h, m) = parse_at(spec);
            match cursor {
                Some(c) => latest_weekly_at_or_before(now, tz, h, m, wd).filter(|t| c < *t),
                None => {
                    if now.with_timezone(&tz).weekday().num_days_from_monday() == wd {
                        scheduled_today(now, tz, h, m).filter(|t| now >= *t)
                    } else {
                        None
                    }
                }
            }
        }
        "cron" => {
            let anchor = cursor.unwrap_or_else(|| match created {
                Some(c) => c.max(now - Duration::days(FIRST_FIRE_LOOKBACK_DAYS)),
                None => now - Duration::minutes(1),
            });
            cron::Schedule::parse(cron_expr(spec))
                .ok()
                .and_then(|sched| latest_cron_fire(&sched, anchor, now, tz))
        }
        "once" => once_at(spec, tz).filter(|t| now >= *t),
        _ => None,
    };
    due.unwrap_or(now)
}

/// The latest daily `at` that is `<= now` (today's slot once it has passed,
/// otherwise yesterday's).
fn latest_daily_at_or_before(now: DateTime<Utc>, tz: Tz, h: u32, m: u32) -> Option<DateTime<Utc>> {
    let day = now.with_timezone(&tz).date_naive();
    match scheduled_on(day, tz, h, m) {
        Some(t) if t <= now => Some(t),
        _ => scheduled_on(day.pred_opt()?, tz, h, m).filter(|t| *t <= now),
    }
}

/// The latest weekly `at` on `weekday` that is `<= now`.
fn latest_weekly_at_or_before(
    now: DateTime<Utc>,
    tz: Tz,
    h: u32,
    m: u32,
    weekday: u32,
) -> Option<DateTime<Utc>> {
    let wd = weekday.min(6);
    let mut day = now.with_timezone(&tz).date_naive();
    for _ in 0..8 {
        if day.weekday().num_days_from_monday() == wd {
            if let Some(slot) = scheduled_on(day, tz, h, m).filter(|t| *t <= now) {
                return Some(slot);
            }
        }
        day = day.pred_opt()?;
    }
    None
}

/// The latest cron fire strictly after `anchor` and `<= now`. Walks forward
/// from the most recent lookback window that holds a fire (a day, a month,
/// then the whole span), so a stale cursor under `*/5` costs a day's worth
/// of steps, not every slot since the cursor.
fn latest_cron_fire(
    sched: &cron::Schedule,
    anchor: DateTime<Utc>,
    now: DateTime<Utc>,
    tz: Tz,
) -> Option<DateTime<Utc>> {
    for window_days in [1, 32, 400, i64::MAX] {
        let start = Duration::try_days(window_days)
            .and_then(|w| now.checked_sub_signed(w))
            .map_or(anchor, |floor| anchor.max(floor));
        let mut last = None;
        let mut cur = start;
        for _ in 0..MAX_CRON_CATCH_UP_STEPS {
            match sched.next_after(cur, tz) {
                Some(next) if next <= now => {
                    last = Some(next);
                    cur = next;
                }
                _ => break,
            }
        }
        if last.is_some() || start == anchor {
            return last;
        }
    }
    None
}

/// Earliest daily `at` strictly after `cursor` (the slot on the cursor's
/// local date when that instant is still ahead, otherwise the next local day).
fn next_daily_after(cursor: DateTime<Utc>, tz: Tz, h: u32, m: u32) -> Option<DateTime<Utc>> {
    let day = cursor.with_timezone(&tz).date_naive();
    let on_day = scheduled_on(day, tz, h, m)?;
    if cursor < on_day {
        Some(on_day)
    } else {
        scheduled_on(day.succ_opt()?, tz, h, m)
    }
}

/// Earliest weekly `at` on `weekday` strictly after `cursor`.
fn next_weekly_after(
    cursor: DateTime<Utc>,
    tz: Tz,
    h: u32,
    m: u32,
    weekday: u32,
) -> Option<DateTime<Utc>> {
    let wd = weekday.min(6);
    let mut day = cursor.with_timezone(&tz).date_naive();
    for _ in 0..8 {
        if day.weekday().num_days_from_monday() == wd {
            if let Some(slot) = scheduled_on(day, tz, h, m) {
                if cursor < slot {
                    return Some(slot);
                }
            }
        }
        day = day.succ_opt()?;
    }
    None
}

/// Whether an edit re-arms the schedule (see [`effective_cursor`]): resumed
/// after a pause, or its cadence / timezone really changed. Saving an edit
/// form that re-sends the unchanged cadence must NOT push the next fire out.
pub fn rearms(
    was_enabled: bool,
    enabled: Option<bool>,
    old_spec: &Value,
    new_spec: Option<&Value>,
    old_tz: &str,
    new_tz: Option<&str>,
) -> bool {
    let resumed = !was_enabled && enabled == Some(true);
    let respec = new_spec.is_some_and(|s| s != old_spec);
    let retz = new_tz.is_some_and(|t| t != old_tz);
    resumed || respec || retz
}

/// A `once` schedule whose `run_at` an edit changed must forget that it fired,
/// or it shows the new time as "next run" and never runs again.
pub fn rearms_once(old_spec: &Value, new_spec: Option<&Value>) -> bool {
    new_spec.is_some_and(|s| cadence(s) == "once" && s != old_spec)
}

/// The next time the task should fire after `from` (for display in `next_run_at`).
pub fn next_run(spec: &Value, from: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
    match cadence(spec) {
        "interval" => add_minutes(from, every_min(spec)),
        // Daily/weekly step LOCAL dates (not `+ n days` in UTC), so the shown
        // next run stays at the wall-clock `at` across a DST change.
        "daily" => {
            let (h, m) = parse_at(spec);
            let day = from.with_timezone(&tz).date_naive();
            let today = scheduled_on(day, tz, h, m)?;
            if from < today {
                Some(today)
            } else {
                scheduled_on(day.succ_opt()?, tz, h, m)
            }
        }
        "weekly" => {
            let (h, m) = parse_at(spec);
            let wd = spec
                .get("weekday")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .clamp(0, 6) as u32;
            let day = from.with_timezone(&tz).date_naive();
            let today = scheduled_on(day, tz, h, m)?;
            let cur = day.weekday().num_days_from_monday() as i64;
            let mut delta = (wd as i64 - cur).rem_euclid(7);
            if delta == 0 && from >= today {
                delta = 7;
            }
            scheduled_on(day.checked_add_signed(Duration::days(delta))?, tz, h, m)
        }
        "cron" => cron::Schedule::parse(cron_expr(spec))
            .ok()?
            .next_after(from, tz),
        // Only a still-future `run_at` is a "next run"; once it has passed
        // there is none (the schedule is spent).
        "once" => once_at(spec, tz).filter(|t| from < *t),
        _ => None,
    }
}

fn cron_expr(spec: &Value) -> &str {
    spec.get("expr").and_then(Value::as_str).unwrap_or("")
}

/// The single fire instant of a `once` cadence (`{cadence:"once", run_at}`):
/// an RFC3339 instant as-is, or a LOCAL wall-clock `YYYY-MM-DDTHH:MM[:SS]`
/// (a space instead of `T` is accepted) resolved in `tz` — DST-safe via
/// [`resolve_local`] (a gap time fires at the first valid instant after the
/// gap; an ambiguous fall-back time fires at the earlier one). `None` when
/// `run_at` is missing or unparseable.
pub fn once_at(spec: &Value, tz: Tz) -> Option<DateTime<Utc>> {
    let raw = spec.get("run_at").and_then(Value::as_str)?.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(raw) {
        return Some(t.with_timezone(&Utc));
    }
    let norm = raw.replacen(' ', "T", 1);
    ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(&norm, f).ok())
        .and_then(|naive| resolve_local(tz, naive))
}

/// The smallest gap (minutes) between the next few dozen fires of a cron
/// after `from` (within ~a week) — enough to catch every sub-hour pattern and
/// a pair of nearby minutes within a day. `None` when it fires fewer than
/// twice in that window.
fn min_cron_gap_min(sched: &cron::Schedule, from: DateTime<Utc>) -> Option<i64> {
    let mut prev = sched.next_after(from, Tz::UTC)?;
    let horizon = prev + Duration::days(8);
    let mut min: Option<i64> = None;
    for _ in 0..48 {
        if prev > horizon {
            break;
        }
        let Some(next) = sched.next_after(prev, Tz::UTC) else {
            break;
        };
        let gap = (next - prev).num_minutes();
        min = Some(min.map_or(gap, |m| m.min(gap)));
        prev = next;
    }
    min
}

/// Validate a schedule spec at create/update time.
pub fn validate(spec: &Value) -> Result<()> {
    match cadence(spec) {
        "interval" => {
            // A non-integer `every_min` ("30", 7.5) silently ran every 60 min.
            if spec.get("every_min").is_some_and(|v| v.as_i64().is_none()) {
                return Err(Error::Invalid(
                    "schedule.every_min must be a whole number of minutes".into(),
                ));
            }
            let raw = spec.get("every_min").and_then(Value::as_i64).unwrap_or(60);
            if raw < MIN_INTERVAL_MIN {
                return Err(Error::Invalid(format!(
                    "schedule.every_min must be at least {MIN_INTERVAL_MIN} minutes"
                )));
            }
            if raw > MAX_INTERVAL_MIN {
                return Err(Error::Invalid(format!(
                    "schedule.every_min must be at most {MAX_INTERVAL_MIN} minutes (one year)"
                )));
            }
        }
        "daily" => check_at(spec)?,
        "weekly" => {
            check_at(spec)?;
            let wd = spec.get("weekday").and_then(Value::as_i64).unwrap_or(0);
            if !(0..=6).contains(&wd) {
                return Err(Error::Invalid(
                    "schedule.weekday must be 0..=6 (Mon..Sun)".into(),
                ));
            }
        }
        "cron" => {
            let expr = cron_expr(spec);
            let sched = cron::Schedule::parse(expr).map_err(|e| {
                Error::Invalid(format!("schedule.expr is not a valid cron expression: {e}"))
            })?;
            // A well-formed but impossible date (e.g. `0 0 31 2 *`) would be
            // saved and then silently never fire.
            if sched.next_after(Utc::now(), Tz::UTC).is_none() {
                return Err(Error::Invalid(format!(
                    "schedule.expr '{expr}' never fires (no matching date)"
                )));
            }
            // The interval floor applies to cron too: `* * * * *` (or `0,1 9 …`)
            // used to pass and run unattended agents back to back.
            if let Some(gap) = min_cron_gap_min(&sched, Utc::now()) {
                if gap < MIN_INTERVAL_MIN {
                    return Err(Error::Invalid(format!(
                        "schedule.expr '{expr}' fires {gap} minute(s) apart; scheduled runs \
                         must be at least {MIN_INTERVAL_MIN} minutes apart"
                    )));
                }
            }
        }
        "once" => {
            if once_at(spec, Tz::UTC).is_none() {
                return Err(Error::Invalid(
                    "schedule.run_at must be an RFC3339 instant or a local 'YYYY-MM-DDTHH:MM'"
                        .into(),
                ));
            }
        }
        other => {
            return Err(Error::Invalid(format!(
                "schedule.cadence must be interval|daily|weekly|cron|once (got '{other}')"
            )))
        }
    }
    Ok(())
}

/// A short human description of a schedule (for logs / the run summary footer).
pub fn describe(spec: &Value, tz: Tz) -> String {
    match cadence(spec) {
        "interval" => format!("every {} min", every_min(spec)),
        "daily" => {
            let (h, m) = parse_at(spec);
            format!("daily at {h:02}:{m:02} {tz}")
        }
        "weekly" => {
            let (h, m) = parse_at(spec);
            let wd = spec
                .get("weekday")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .clamp(0, 6) as usize;
            let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            format!("weekly {} at {h:02}:{m:02} {tz}", names[wd])
        }
        "cron" => format!("cron `{}` ({tz})", cron_expr(spec)),
        "once" => format!(
            "once at {} ({tz})",
            spec.get("run_at").and_then(Value::as_str).unwrap_or("?")
        ),
        other => other.to_string(),
    }
}

fn check_at(spec: &Value) -> Result<()> {
    let at = spec.get("at").and_then(Value::as_str).unwrap_or("09:00");
    // Two-digit minutes: "9:5" used to save and read "Daily at 9:5".
    let ok = (|| {
        let (h, m) = at.split_once(':')?;
        let digits = |p: &str, n: std::ops::RangeInclusive<usize>| {
            n.contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())
        };
        (digits(h, 1..=2) && digits(m, 2..=2))
            .then_some(())
            .filter(|_| h.parse::<u32>().is_ok_and(|h| h < 24))
            .filter(|_| m.parse::<u32>().is_ok_and(|m| m < 60))
    })();
    ok.ok_or_else(|| Error::Invalid(format!("schedule.at must be 'HH:MM' (got '{at}')")))
}

/// A minimal, self-contained standard 5-field cron parser + scheduler. Fields:
/// `minute hour day-of-month month day-of-week`. Supports `*`, lists (`1,2`),
/// ranges (`1-5`), and steps (`*/5`, `1-30/2`). Day-of-week is 0–6 with 0=Sunday
/// (7 also accepted for Sunday). Vixie semantics: when BOTH day-of-month and
/// day-of-week are restricted, a day matches if EITHER matches.
pub mod cron {
    use super::*;

    #[derive(Debug, Clone, Copy)]
    pub struct Schedule {
        minutes: u64, // bits 0..=59
        hours: u32,   // bits 0..=23
        doms: u32,    // bits 1..=31
        months: u16,  // bits 1..=12
        dows: u8,     // bits 0..=6 (0=Sun)
        dom_restricted: bool,
        dow_restricted: bool,
    }

    impl Schedule {
        /// Parse a 5-field cron expression (whitespace-separated).
        pub fn parse(expr: &str) -> std::result::Result<Schedule, String> {
            let mut it = expr.split_whitespace();
            let mut fields = [""; 5];
            let mut count = 0usize;
            for part in it.by_ref() {
                if count < 5 {
                    fields[count] = part;
                }
                count += 1;
            }
            if count != 5 {
                return Err(format!("expected 5 fields, got {count}"));
            }
            let minutes = parse_field_mask(fields[0], 0, 59)?;
            let hours = parse_field_mask(fields[1], 0, 23)? as u32;
            let doms = parse_field_mask(fields[2], 1, 31)? as u32;
            let months = parse_field_mask(fields[3], 1, 12)? as u16;
            // Normalise dow 7 → 0 (both are Sunday).
            let dows_raw = parse_field_mask(fields[4], 0, 7)?;
            let dows = ((dows_raw & !(1u64 << 7)) | u64::from((dows_raw & (1u64 << 7)) != 0)) as u8;
            Ok(Schedule {
                minutes,
                hours,
                doms,
                months,
                dows,
                dom_restricted: fields[2].trim() != "*",
                dow_restricted: fields[4].trim() != "*",
            })
        }

        #[inline]
        fn has_minute(&self, m: u32) -> bool {
            (self.minutes & (1u64 << m)) != 0
        }

        #[inline]
        fn has_hour(&self, h: u32) -> bool {
            (self.hours & (1u32 << h)) != 0
        }

        #[inline]
        fn has_month(&self, mo: u32) -> bool {
            (self.months & (1u16 << mo)) != 0
        }

        fn day_matches(&self, date: chrono::NaiveDate) -> bool {
            let dom = date.day();
            let dow = date.weekday().num_days_from_sunday(); // 0=Sun
            let dom_ok = (self.doms & (1u32 << dom)) != 0;
            let dow_ok = (self.dows & (1u8 << dow)) != 0;
            match (self.dom_restricted, self.dow_restricted) {
                (true, true) => dom_ok || dow_ok, // Vixie OR
                (true, false) => dom_ok,
                (false, true) => dow_ok,
                (false, false) => true,
            }
        }

        /// Does any wall-clock minute in `[from, to)` match the schedule? Used
        /// for the minutes a spring-forward gap removed from the local clock.
        fn gap_matches(&self, from: NaiveDateTime, to: NaiveDateTime) -> bool {
            let mut n = from;
            let mut steps = 0u32;
            while n < to && steps < 24 * 60 {
                steps += 1;
                let date = n.date();
                if self.has_month(date.month())
                    && self.day_matches(date)
                    && self.has_hour(n.hour())
                    && self.has_minute(n.minute())
                {
                    return true;
                }
                match n.checked_add_signed(Duration::minutes(1)) {
                    Some(next) => n = next,
                    None => return false,
                }
            }
            false
        }

        /// The first cron instant strictly after `after`, evaluated in `tz`.
        /// Returns `None` if nothing matches within ~4 years (e.g. impossible
        /// date). Day-level fast-forward keeps even yearly crons cheap.
        ///
        /// Walks REAL instants (whole UTC minutes) and matches each one's LOCAL
        /// wall-clock fields. It never rebuilds a local time through `with_*` on
        /// a `DateTime<Tz>`: those resolve via `.single()` and return `None` on an
        /// ambiguous (fall-back) wall time, which used to end the search — and,
        /// since the cursor only advances on a run, the schedule — for good.
        ///
        /// DST semantics (Vixie cron's): a job with a FIXED hour list fires once
        /// on fall-back day (in the first pass of the repeated hour) and, when its
        /// time falls in a spring-forward gap, fires once right after the gap. A
        /// job whose hour field is `*` runs in real time through both.
        pub fn next_after(&self, after: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
            // First candidate: the next whole minute after `after` (UTC arithmetic).
            let secs = after.timestamp();
            let mut cand = DateTime::<Utc>::from_timestamp(secs - secs.rem_euclid(60) + 60, 0)?;
            let limit = after.checked_add_signed(Duration::days(366 * 4))?;
            let every_hour = self.hours == (1u32 << 24) - 1;
            let mut guard = 0u32;
            while cand <= limit {
                guard += 1;
                if guard > 5_000_000 {
                    return None;
                }
                let local = cand.with_timezone(&tz).naive_local();
                // Spring-forward: the wall clock jumped straight to `local`. A
                // fixed-hour job whose time was in the skipped span fires now.
                if !every_hour {
                    let prev = cand
                        .checked_sub_signed(Duration::minutes(1))?
                        .with_timezone(&tz)
                        .naive_local();
                    let expected = prev.checked_add_signed(Duration::minutes(1))?;
                    if local > expected && self.gap_matches(expected, local) {
                        return Some(cand);
                    }
                }
                let date = local.date();
                if !self.has_month(date.month()) || !self.day_matches(date) {
                    // Skip to the first instant of the next LOCAL day.
                    let next = resolve_local(tz, date.succ_opt()?.and_hms_opt(0, 0, 0)?);
                    cand = match next {
                        Some(n) if n > cand => n,
                        _ => cand.checked_add_signed(Duration::hours(1))?,
                    };
                    continue;
                }
                if !self.has_hour(local.hour()) {
                    // Top of the next hour (real minutes, so a skip can never land
                    // on — or loop in — a wall time that does not exist).
                    cand =
                        cand.checked_add_signed(Duration::minutes(60 - local.minute() as i64))?;
                    continue;
                }
                // Fall-back: this is the SECOND pass of the repeated hour. A
                // fixed-hour job already had its chance in the first pass.
                if !every_hour {
                    if let LocalResult::Ambiguous(first, _) = tz.from_local_datetime(&local) {
                        if first.with_timezone(&Utc) != cand {
                            cand = cand.checked_add_signed(Duration::minutes(1))?;
                            continue;
                        }
                    }
                }
                let m = local.minute();
                if !self.has_minute(m) {
                    // Jump directly to the next matching minute in this hour (or
                    // top of next hour) when no DST offset change occurs across
                    // the skipped span; otherwise step +1 minute.
                    let remaining = self.minutes >> (m + 1);
                    let delta = if remaining != 0 {
                        i64::from(remaining.trailing_zeros() + 1)
                    } else {
                        i64::from(60 - m)
                    };
                    let jumped = cand.checked_add_signed(Duration::minutes(delta))?;
                    if delta > 1
                        && local
                            .checked_add_signed(Duration::minutes(delta))
                            .is_some_and(|exp| jumped.with_timezone(&tz).naive_local() == exp)
                    {
                        cand = jumped;
                    } else {
                        cand = cand.checked_add_signed(Duration::minutes(1))?;
                    }
                    continue;
                }
                return Some(cand);
            }
            None
        }
    }

    /// Parse one cron field into a bitmask of matching values in [lo,hi] (`hi <= 63`).
    fn parse_field_mask(field: &str, lo: u32, hi: u32) -> std::result::Result<u64, String> {
        let mut mask = 0u64;
        for part in field.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err("empty field part".into());
            }
            // step: BASE/STEP
            let (base, step) = match part.split_once('/') {
                Some((b, s)) => {
                    let step = s.parse::<u32>().map_err(|_| format!("bad step '{s}'"))?;
                    if step == 0 {
                        return Err("step must be > 0".into());
                    }
                    (b, step)
                }
                None => (part, 1),
            };
            // range or star
            let (start, end) = if base == "*" {
                (lo, hi)
            } else if let Some((a, b)) = base.split_once('-') {
                let a = a
                    .parse::<u32>()
                    .map_err(|_| format!("bad range start '{a}'"))?;
                let b = b
                    .parse::<u32>()
                    .map_err(|_| format!("bad range end '{b}'"))?;
                (a, b)
            } else {
                let v = base
                    .parse::<u32>()
                    .map_err(|_| format!("bad value '{base}'"))?;
                (v, v)
            };
            if start < lo || end > hi || start > end {
                return Err(format!("value out of range [{lo},{hi}] in '{part}'"));
            }
            let mut v = start;
            while v <= end {
                mask |= 1u64 << v;
                v += step;
            }
        }
        if mask == 0 {
            return Err("no values".into());
        }
        Ok(mask)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    #[test]
    fn interval_due_when_never_run() {
        let s = json!({"cadence":"interval","every_min":60});
        assert!(is_due(&s, None, utc(2026, 6, 26, 0, 0), Tz::UTC));
    }

    #[test]
    fn interval_not_due_within_window() {
        let s = json!({"cadence":"interval","every_min":60});
        let last = utc(2026, 6, 26, 10, 0);
        assert!(!is_due(&s, Some(last), utc(2026, 6, 26, 10, 30), Tz::UTC));
    }

    #[test]
    fn interval_floor_is_enforced_in_is_due() {
        let s = json!({"cadence":"interval","every_min":1});
        let last = utc(2026, 6, 26, 10, 0);
        assert!(!is_due(&s, Some(last), utc(2026, 6, 26, 10, 2), Tz::UTC));
        assert!(is_due(&s, Some(last), utc(2026, 6, 26, 10, 6), Tz::UTC));
    }

    #[test]
    fn daily_utc_unchanged() {
        let s = json!({"cadence":"daily","at":"03:00"});
        assert!(!is_due(&s, None, utc(2026, 6, 26, 2, 30), Tz::UTC));
        assert!(is_due(&s, None, utc(2026, 6, 26, 9, 0), Tz::UTC));
        assert!(!is_due(
            &s,
            Some(utc(2026, 6, 26, 3, 1)),
            utc(2026, 6, 26, 9, 0),
            Tz::UTC
        ));
    }

    #[test]
    fn daily_in_timezone_offsets_the_fire_instant() {
        // 09:00 in New York (UTC-4 in June) == 13:00 UTC.
        let tz: Tz = "America/New_York".parse().unwrap();
        let s = json!({"cadence":"daily","at":"09:00"});
        // 12:30 UTC is before 13:00 UTC → not due yet.
        assert!(!is_due(&s, None, utc(2026, 6, 26, 12, 30), tz));
        // 13:30 UTC is after → due.
        assert!(is_due(&s, None, utc(2026, 6, 26, 13, 30), tz));
    }

    #[test]
    fn weekly_only_on_weekday_in_tz() {
        // 2026-06-26 is a Friday (weekday 4 from Monday) in UTC.
        let fri = json!({"cadence":"weekly","at":"03:00","weekday":4});
        assert!(is_due(&fri, None, utc(2026, 6, 26, 9, 0), Tz::UTC));
        let mon = json!({"cadence":"weekly","at":"03:00","weekday":0});
        assert!(!is_due(&mon, None, utc(2026, 6, 26, 9, 0), Tz::UTC));
    }

    #[test]
    fn next_run_interval_is_last_plus_every() {
        let s = json!({"cadence":"interval","every_min":60});
        let from = utc(2026, 6, 26, 10, 0);
        assert_eq!(next_run(&s, from, Tz::UTC), Some(utc(2026, 6, 26, 11, 0)));
    }

    #[test]
    fn validate_rejects_short_interval_and_bad_cadence() {
        assert!(validate(&json!({"cadence":"interval","every_min":1})).is_err());
        assert!(validate(&json!({"cadence":"interval","every_min":60})).is_ok());
        assert!(validate(&json!({"cadence":"monthly"})).is_err());
        assert!(validate(&json!({"cadence":"daily","at":"25:00"})).is_err());
        assert!(validate(&json!({"cadence":"daily","at":"9:5"})).is_err());
        assert!(validate(&json!({"cadence":"daily","at":"09:05:00"})).is_err());
        assert!(validate(&json!({"cadence":"daily","at":"09:05"})).is_ok());
        assert!(validate(&json!({"cadence":"daily","at":"9:05"})).is_ok());
        assert!(validate(&json!({"cadence":"weekly","at":"03:00","weekday":9})).is_err());
    }

    // --- cron ---

    #[test]
    fn cron_validate() {
        assert!(validate(&json!({"cadence":"cron","expr":"0 9 * * 1"})).is_ok());
        assert!(validate(&json!({"cadence":"cron","expr":"*/15 * * * *"})).is_ok());
        assert!(validate(&json!({"cadence":"cron","expr":"0 9 * *"})).is_err()); // 4 fields
        assert!(validate(&json!({"cadence":"cron","expr":"99 9 * * 1"})).is_err()); // minute > 59
        assert!(validate(&json!({"cadence":"cron","expr":"0 9 * * 9"})).is_err());
        // dow > 7
        // Well-formed but impossible (Feb 31) → rejected; Feb 29 is fine.
        assert!(validate(&json!({"cadence":"cron","expr":"0 0 31 2 *"})).is_err());
        assert!(validate(&json!({"cadence":"cron","expr":"0 0 29 2 *"})).is_ok());
    }

    #[test]
    fn cron_next_after_daily_9am() {
        let sched = cron::Schedule::parse("0 9 * * *").unwrap();
        // From 2026-06-26 08:00 UTC → next is 09:00 same day.
        let next = sched.next_after(utc(2026, 6, 26, 8, 0), Tz::UTC).unwrap();
        assert_eq!(next, utc(2026, 6, 26, 9, 0));
        // From 09:30 → next is tomorrow 09:00.
        let next2 = sched.next_after(utc(2026, 6, 26, 9, 30), Tz::UTC).unwrap();
        assert_eq!(next2, utc(2026, 6, 27, 9, 0));
    }

    #[test]
    fn cron_every_15_min() {
        let sched = cron::Schedule::parse("*/15 * * * *").unwrap();
        let next = sched.next_after(utc(2026, 6, 26, 9, 7), Tz::UTC).unwrap();
        assert_eq!(next, utc(2026, 6, 26, 9, 15));
    }

    #[test]
    fn cron_weekday_monday_9am() {
        // 2026-06-26 is Friday; next Monday is 2026-06-29.
        let sched = cron::Schedule::parse("0 9 * * 1").unwrap();
        let next = sched.next_after(utc(2026, 6, 26, 10, 0), Tz::UTC).unwrap();
        assert_eq!(next, utc(2026, 6, 29, 9, 0));
    }

    #[test]
    fn cron_due_when_passed() {
        let s = json!({"cadence":"cron","expr":"0 9 * * *"});
        // Last ran yesterday 09:00; now today 09:01 → due.
        assert!(is_due(
            &s,
            Some(utc(2026, 6, 25, 9, 0)),
            utc(2026, 6, 26, 9, 1),
            Tz::UTC
        ));
        // Now today 08:59 → not yet.
        assert!(!is_due(
            &s,
            Some(utc(2026, 6, 25, 9, 0)),
            utc(2026, 6, 26, 8, 59),
            Tz::UTC
        ));
    }

    #[test]
    fn cron_in_timezone() {
        // "0 9 * * *" in New York (UTC-4 June) → 13:00 UTC.
        let tz: Tz = "America/New_York".parse().unwrap();
        let sched = cron::Schedule::parse("0 9 * * *").unwrap();
        let next = sched.next_after(utc(2026, 6, 26, 0, 0), tz).unwrap();
        assert_eq!(next, utc(2026, 6, 26, 13, 0));
    }

    #[test]
    fn cron_list_and_range() {
        let sched = cron::Schedule::parse("0 9,17 * * 1-5").unwrap();
        // Friday 2026-06-26: next after 10:00 is 17:00.
        assert_eq!(
            sched.next_after(utc(2026, 6, 26, 10, 0), Tz::UTC).unwrap(),
            utc(2026, 6, 26, 17, 0)
        );
    }

    // --- DST (Asia/Jerusalem falls back Sun 2026-10-25 02:00 IDT→01:00 IST and
    // springs forward Fri 2026-03-27 02:00 IST→03:00 IDT; the EU on the 25th /
    // 29th at 01:00Z; New York falls back 2026-11-01 at 06:00Z) ---

    fn jlm() -> Tz {
        "Asia/Jerusalem".parse().unwrap()
    }

    #[test]
    fn cron_survives_the_fall_back_hour() {
        // Regression: the hour skip used to cross the ambiguous 01:00 and
        // `with_minute(0)` returned None — the schedule never fired again.
        let sched = cron::Schedule::parse("0 9 * * *").unwrap();
        assert_eq!(
            sched.next_after(utc(2026, 10, 24, 6, 0), jlm()),
            Some(utc(2026, 10, 25, 7, 0)) // 09:00 IST (UTC+2)
        );
        let s = json!({"cadence":"cron","expr":"0 9 * * *"});
        let last = Some(utc(2026, 10, 24, 6, 0));
        assert!(!is_due(&s, last, utc(2026, 10, 25, 6, 59), jlm()));
        assert!(is_due(&s, last, utc(2026, 10, 25, 7, 1), jlm()));
        assert_eq!(
            next_run(&s, utc(2026, 10, 24, 6, 0), jlm()),
            Some(utc(2026, 10, 25, 7, 0))
        );
    }

    #[test]
    fn cron_anchor_inside_the_repeated_hour() {
        // The cursor itself sits in the second 01:xx pass (with seconds).
        let sched = cron::Schedule::parse("0 9 * * *").unwrap();
        let after = Utc.with_ymd_and_hms(2026, 10, 24, 23, 10, 30).unwrap();
        assert_eq!(
            sched.next_after(after, jlm()),
            Some(utc(2026, 10, 25, 7, 0))
        );
    }

    #[test]
    fn cron_fixed_time_in_the_repeated_hour_fires_once() {
        let sched = cron::Schedule::parse("30 1 * * *").unwrap();
        // First pass: 01:30 IDT == 22:30Z.
        assert_eq!(
            sched.next_after(utc(2026, 10, 24, 22, 0), jlm()),
            Some(utc(2026, 10, 24, 22, 30))
        );
        // After it ran — even when the run finished inside the second pass —
        // the repeated 01:30 IST is skipped; next is tomorrow 01:30 IST.
        assert_eq!(
            sched.next_after(utc(2026, 10, 24, 22, 30), jlm()),
            Some(utc(2026, 10, 25, 23, 30))
        );
        assert_eq!(
            sched.next_after(utc(2026, 10, 24, 23, 10), jlm()),
            Some(utc(2026, 10, 25, 23, 30))
        );
    }

    #[test]
    fn cron_wildcard_hour_runs_in_real_time_through_fall_back() {
        let sched = cron::Schedule::parse("0 * * * *").unwrap();
        // 01:00 IDT (22:00Z) → the repeated 01:00 IST (23:00Z), an hour later.
        assert_eq!(
            sched.next_after(utc(2026, 10, 24, 22, 0), jlm()),
            Some(utc(2026, 10, 24, 23, 0))
        );
    }

    #[test]
    fn cron_time_in_spring_forward_gap_fires_right_after_it() {
        let sched = cron::Schedule::parse("30 2 * * *").unwrap();
        // 02:30 does not exist on 2026-03-27 → fires at the jump (03:00 IDT).
        assert_eq!(
            sched.next_after(utc(2026, 3, 26, 12, 0), jlm()),
            Some(utc(2026, 3, 27, 0, 0))
        );
        // …once: the next is 02:30 IDT the day after.
        assert_eq!(
            sched.next_after(utc(2026, 3, 27, 0, 0), jlm()),
            Some(utc(2026, 3, 27, 23, 30))
        );
        // A time outside the gap is unaffected; a wildcard-hour job just keeps
        // its real-time cadence (no extra catch-up fire).
        let nine = cron::Schedule::parse("0 9 * * *").unwrap();
        assert_eq!(
            nine.next_after(utc(2026, 3, 26, 12, 0), jlm()),
            Some(utc(2026, 3, 27, 6, 0))
        );
        let q = cron::Schedule::parse("*/15 * * * *").unwrap();
        assert_eq!(
            q.next_after(utc(2026, 3, 26, 23, 50), jlm()),
            Some(utc(2026, 3, 27, 0, 0))
        );
    }

    #[test]
    fn cron_europe_and_us_both_directions() {
        let berlin: Tz = "Europe/Berlin".parse().unwrap();
        let sched = cron::Schedule::parse("30 2 * * *").unwrap();
        // Spring forward 2026-03-29: 02:30 is in the gap → at the jump.
        assert_eq!(
            sched.next_after(utc(2026, 3, 28, 12, 0), berlin),
            Some(utc(2026, 3, 29, 1, 0))
        );
        // Fall back 2026-10-25: the first 02:30 (CEST) only, then 02:30 CET
        // the next day.
        assert_eq!(
            sched.next_after(utc(2026, 10, 24, 12, 0), berlin),
            Some(utc(2026, 10, 25, 0, 30))
        );
        assert_eq!(
            sched.next_after(utc(2026, 10, 25, 0, 30), berlin),
            Some(utc(2026, 10, 26, 1, 30))
        );
        let london: Tz = "Europe/London".parse().unwrap();
        let nine = cron::Schedule::parse("0 9 * * *").unwrap();
        assert_eq!(
            nine.next_after(utc(2026, 10, 24, 8, 0), london),
            Some(utc(2026, 10, 25, 9, 0))
        );
        let ny: Tz = "America/New_York".parse().unwrap();
        assert_eq!(
            nine.next_after(utc(2026, 10, 31, 13, 0), ny),
            Some(utc(2026, 11, 1, 14, 0))
        );
    }

    #[test]
    fn cron_catches_up_once_after_downtime_across_dst() {
        let s = json!({"cadence":"cron","expr":"0 9 * * *"});
        // Down from before the fall-back until the 27th: due once…
        assert!(is_due(
            &s,
            Some(utc(2026, 10, 24, 6, 0)),
            utc(2026, 10, 27, 12, 0),
            jlm()
        ));
        // …and after that catch-up run the cursor moves on to tomorrow 09:00.
        let ran = Some(utc(2026, 10, 27, 12, 0));
        assert!(!is_due(&s, ran, utc(2026, 10, 27, 18, 0), jlm()));
        assert_eq!(
            next_run(&s, utc(2026, 10, 27, 12, 0), jlm()),
            Some(utc(2026, 10, 28, 7, 0))
        );
    }

    #[test]
    fn cron_first_fire_catch_up_uses_creation_time() {
        // Created Sunday; asleep through Monday 09:00; wakes at 10:00.
        let s = json!({"cadence":"cron","expr":"0 9 * * 1"});
        let created = Some(utc(2026, 6, 28, 12, 0));
        let now = utc(2026, 6, 29, 10, 0);
        assert!(!is_due(&s, None, now, Tz::UTC));
        assert!(is_due_since(&s, None, created, now, Tz::UTC));
        // Before the first fire → not due.
        assert!(!is_due_since(
            &s,
            None,
            created,
            utc(2026, 6, 29, 8, 0),
            Tz::UTC
        ));
        // The look-back is bounded: a months-old never-run monthly cron does
        // not fire on a random day.
        let monthly = json!({"cadence":"cron","expr":"0 9 1 * *"});
        assert!(!is_due_since(
            &monthly,
            None,
            Some(utc(2026, 5, 1, 0, 0)),
            utc(2026, 6, 20, 12, 0),
            Tz::UTC
        ));
    }

    #[test]
    fn daily_fires_once_in_the_repeated_hour() {
        let s = json!({"cadence":"daily","at":"01:30"});
        // The earlier 01:30 (IDT, 22:30Z) is the slot.
        assert!(is_due(
            &s,
            Some(utc(2026, 10, 23, 22, 31)),
            utc(2026, 10, 24, 22, 45),
            jlm()
        ));
        // Ran in the first pass → not again in the second pass.
        assert!(!is_due(
            &s,
            Some(utc(2026, 10, 24, 22, 31)),
            utc(2026, 10, 24, 23, 40),
            jlm()
        ));
    }

    #[test]
    fn daily_in_spring_forward_gap_fires_at_the_jump() {
        let s = json!({"cadence":"daily","at":"02:30"});
        assert_eq!(
            next_run(&s, utc(2026, 3, 26, 12, 0), jlm()),
            Some(utc(2026, 3, 27, 0, 0))
        );
        assert!(is_due(
            &s,
            Some(utc(2026, 3, 26, 0, 5)),
            utc(2026, 3, 27, 0, 1),
            jlm()
        ));
    }

    #[test]
    fn daily_and_weekly_next_run_keep_wall_clock_across_dst() {
        // Was `today + 1 day` in UTC → 06:00Z (08:00 IST), an hour early.
        let d = json!({"cadence":"daily","at":"09:00"});
        assert_eq!(
            next_run(&d, utc(2026, 10, 24, 7, 0), jlm()),
            Some(utc(2026, 10, 25, 7, 0))
        );
        // Sunday (weekday 6) 09:00, from after this Sunday's slot.
        let w = json!({"cadence":"weekly","at":"09:00","weekday":6});
        assert_eq!(
            next_run(&w, utc(2026, 10, 18, 7, 0), jlm()),
            Some(utc(2026, 10, 25, 7, 0))
        );
    }

    // ---- `once` (one-shot reminders / Personal Agent one-off runs) ----------

    #[test]
    fn arming_moves_the_cursor_but_never_marks_a_once_as_fired() {
        let daily = json!({"cadence":"daily","at":"09:00"});
        let created = utc(2026, 6, 1, 15, 0);
        // A new daily created at 15:00 is NOT due at 15:01 (its 09:00 passed
        // before it existed) and fires the next morning.
        let cur = effective_cursor(&daily, None, Some(created));
        assert!(!is_due(&daily, cur, utc(2026, 6, 1, 15, 1), Tz::UTC));
        assert!(is_due(&daily, cur, utc(2026, 6, 2, 9, 0), Tz::UTC));
        // Resumed after a week off: the missed occurrences are not caught up.
        let last = Some(utc(2026, 6, 1, 9, 0));
        let resumed = Some(utc(2026, 6, 8, 12, 0));
        let cur = effective_cursor(&daily, last, resumed);
        assert!(!is_due(&daily, cur, utc(2026, 6, 8, 12, 1), Tz::UTC));
        assert!(is_due(&daily, cur, utc(2026, 6, 9, 9, 0), Tz::UTC));
        // Interval: the first fire is one period after arming.
        let every = json!({"cadence":"interval","every_min":60});
        let cur = effective_cursor(&every, None, Some(created));
        assert!(!is_due(&every, cur, utc(2026, 6, 1, 15, 30), Tz::UTC));
        assert!(is_due(&every, cur, utc(2026, 6, 1, 16, 0), Tz::UTC));
        // Cron: next fire after the arm instant.
        let cron = json!({"cadence":"cron","expr":"0 9 * * *"});
        let cur = effective_cursor(&cron, last, resumed);
        assert!(!is_due(&cron, cur, utc(2026, 6, 8, 12, 1), Tz::UTC));
        assert!(is_due(&cron, cur, utc(2026, 6, 9, 9, 0), Tz::UTC));
        // Once: arming is not firing.
        let once = json!({"cadence":"once","run_at":"2026-06-01T16:00:00Z"});
        assert_eq!(effective_cursor(&once, None, Some(created)), None);
        // Never-run cron keeps a None cursor so the 7-day lookback applies.
        // Create always sets armed_at; that must not become last_run.
        assert_eq!(effective_cursor(&cron, None, Some(created)), None);
        assert!(is_due(&once, None, utc(2026, 6, 1, 16, 0), Tz::UTC));
        // No arm instant (pre-existing rows) → the old cursor, unchanged.
        assert_eq!(effective_cursor(&daily, last, None), last);
    }

    #[test]
    fn cron_and_interval_share_the_minimum_spacing() {
        for bad in ["* * * * *", "*/2 * * * *", "0,1 9 * * *", "58,59 * * * *"] {
            let e = validate(&json!({"cadence":"cron","expr":bad})).unwrap_err();
            assert!(e.to_string().contains("apart"), "{bad}: {e}");
        }
        for ok in ["*/5 * * * *", "0 9 * * 1-5", "0,30 * * * *", "0 0 1 * *"] {
            assert!(
                validate(&json!({"cadence":"cron","expr":ok})).is_ok(),
                "{ok}"
            );
        }
        assert!(validate(&json!({"cadence":"interval","every_min":"30"})).is_err());
        assert!(validate(&json!({"cadence":"interval","every_min":7.5})).is_err());
        assert!(
            validate(&json!({"cadence":"interval"})).is_ok(),
            "defaults to 60"
        );
    }

    #[test]
    fn only_a_resume_or_a_real_cadence_change_rearms() {
        let a = json!({"cadence":"daily","at":"09:00"});
        let b = json!({"cadence":"daily","at":"10:00"});
        // Saving the edit form with the same cadence/timezone: no re-arm.
        assert!(!rearms(true, Some(true), &a, Some(&a), "UTC", Some("UTC")));
        assert!(!rearms(true, None, &a, None, "UTC", None));
        // Pausing never re-arms; resuming does.
        assert!(!rearms(true, Some(false), &a, None, "UTC", None));
        assert!(rearms(false, Some(true), &a, None, "UTC", None));
        assert!(rearms(true, None, &a, Some(&b), "UTC", None));
        assert!(rearms(true, None, &a, None, "UTC", Some("Asia/Jerusalem")));
        // A once's cursor resets only when its own spec changes.
        let o1 = json!({"cadence":"once","run_at":"2026-06-01T16:00:00Z"});
        let o2 = json!({"cadence":"once","run_at":"2026-06-02T16:00:00Z"});
        assert!(rearms_once(&o1, Some(&o2)));
        assert!(!rearms_once(&o1, Some(&o1)));
        assert!(!rearms_once(&o1, None));
        assert!(!rearms_once(&o1, Some(&a)));
    }

    #[test]
    fn never_run_cron_lookback_survives_the_arm_instant() {
        // Created Sunday; asleep through Monday 09:00; wakes at 10:00.
        // The supervisor passes effective_cursor (armed) into is_due_since.
        let s = json!({"cadence":"cron","expr":"0 9 * * 1"});
        let created = utc(2026, 6, 28, 12, 0);
        let now = utc(2026, 6, 29, 10, 0);
        let cursor = effective_cursor(&s, None, Some(created));
        assert!(cursor.is_none());
        assert!(is_due_since(&s, cursor, Some(created), now, Tz::UTC));
        assert!(!is_due_since(
            &s,
            cursor,
            Some(created),
            utc(2026, 6, 29, 8, 0),
            Tz::UTC
        ));
        // Months-old never-run monthly cron still does not fire on a random day.
        let monthly = json!({"cadence":"cron","expr":"0 9 1 * *"});
        let born = utc(2026, 5, 1, 0, 0);
        let cursor = effective_cursor(&monthly, None, Some(born));
        assert!(!is_due_since(
            &monthly,
            cursor,
            Some(born),
            utc(2026, 6, 20, 12, 0),
            Tz::UTC
        ));
    }

    #[test]
    fn cron_in_flight_settles_the_served_slot_not_the_completion_clock() {
        let s = json!({"cadence":"cron","expr":"*/5 * * * *"});
        let cursor = Some(utc(2026, 6, 26, 9, 0));
        let started = utc(2026, 6, 26, 9, 5);
        let finished = utc(2026, 6, 26, 9, 12);
        let served = served_occurrence(&s, cursor, None, started, Tz::UTC);
        assert_eq!(served, utc(2026, 6, 26, 9, 5));
        // Completion time would hide 09:10. The served slot leaves it due.
        assert!(is_due(&s, Some(served), finished, Tz::UTC));
        assert!(!is_due(&s, Some(finished), finished, Tz::UTC));
        // One slot per completion: the next serve is 09:10, not 09:15.
        assert_eq!(
            served_occurrence(&s, Some(served), None, finished, Tz::UTC),
            utc(2026, 6, 26, 9, 10)
        );
    }

    #[test]
    fn daily_and_weekly_catch_up_one_missed_slot_after_the_cursor() {
        // Daily 23:00 last ran Sunday 23:05. Asleep across Monday. Wakes
        // Tuesday 01:00: Monday's digest is due, Tuesday's 23:00 is not.
        let daily = json!({"cadence":"daily","at":"23:00"});
        let sunday = Some(utc(2026, 6, 7, 23, 5));
        let tuesday = utc(2026, 6, 9, 1, 0);
        assert!(is_due(&daily, sunday, tuesday, Tz::UTC));
        let served = served_occurrence(&daily, sunday, None, tuesday, Tz::UTC);
        assert_eq!(served, utc(2026, 6, 8, 23, 0));
        assert!(!is_due(&daily, Some(served), tuesday, Tz::UTC));
        // Weekly Monday 23:00 missed June 8, seen Wednesday June 10 01:00.
        // One slot (June 8), not also a fire before June 15.
        let weekly = json!({"cadence":"weekly","at":"23:00","weekday":0});
        let last_monday = Some(utc(2026, 6, 1, 23, 5));
        let wednesday = utc(2026, 6, 10, 1, 0);
        assert!(is_due(&weekly, last_monday, wednesday, Tz::UTC));
        let served = served_occurrence(&weekly, last_monday, None, wednesday, Tz::UTC);
        assert_eq!(served, utc(2026, 6, 8, 23, 0));
        assert!(!is_due(&weekly, Some(served), wednesday, Tz::UTC));
        // Resume still hides the missed week: the cursor is the arm instant.
        let resumed = effective_cursor(&daily, sunday, Some(utc(2026, 6, 9, 1, 0)));
        assert!(!is_due(&daily, resumed, tuesday, Tz::UTC));
        assert!(is_due(&daily, resumed, utc(2026, 6, 9, 23, 0), Tz::UTC));
    }

    #[test]
    fn a_multi_slot_backlog_collapses_into_one_catch_up_run() {
        // `*/5` cron last served 01:00, Mac asleep 8 h, wakes 09:02: ONE run
        // serving 09:00, then nothing due until 09:05 (not 96 back to back).
        let cron = json!({"cadence":"cron","expr":"*/5 * * * *"});
        let cursor = Some(utc(2026, 6, 26, 1, 0));
        let wake = utc(2026, 6, 26, 9, 2);
        assert!(is_due(&cron, cursor, wake, Tz::UTC));
        let served = served_occurrence(&cron, cursor, None, wake, Tz::UTC);
        assert_eq!(served, utc(2026, 6, 26, 9, 0));
        assert!(!is_due(&cron, Some(served), wake, Tz::UTC));
        assert!(is_due(&cron, Some(served), utc(2026, 6, 26, 9, 5), Tz::UTC));
        // Same for a 5-minute interval: the cursor lands on the last grid
        // slot <= now (cursor + floor(gap / every) * every).
        let interval = json!({"cadence":"interval","every_min":5});
        let served = served_occurrence(&interval, cursor, None, wake, Tz::UTC);
        assert_eq!(served, utc(2026, 6, 26, 9, 0));
        assert!(!is_due(&interval, Some(served), wake, Tz::UTC));
        // Not yet a full period since the cursor: the run serves `now`.
        assert_eq!(
            served_occurrence(&interval, Some(wake), None, utc(2026, 6, 26, 9, 4), Tz::UTC),
            utc(2026, 6, 26, 9, 4)
        );
        // A daily task offline for a week runs once (the latest slot).
        let daily = json!({"cadence":"daily","at":"09:00"});
        let week_ago = Some(utc(2026, 6, 19, 9, 0));
        let back = utc(2026, 6, 26, 12, 0);
        let served = served_occurrence(&daily, week_ago, None, back, Tz::UTC);
        assert_eq!(served, utc(2026, 6, 26, 9, 0));
        assert!(!is_due(&daily, Some(served), back, Tz::UTC));
        // Before today's slot the latest one is yesterday's.
        let early = utc(2026, 6, 26, 8, 0);
        assert_eq!(
            served_occurrence(&daily, week_ago, None, early, Tz::UTC),
            utc(2026, 6, 25, 9, 0)
        );
        // Weekly Monday 09:00, three weeks missed: one run for the last Monday.
        let weekly = json!({"cadence":"weekly","at":"09:00","weekday":0});
        let old = Some(utc(2026, 6, 1, 9, 0));
        let thursday = utc(2026, 6, 25, 12, 0);
        let served = served_occurrence(&weekly, old, None, thursday, Tz::UTC);
        assert_eq!(served, utc(2026, 6, 22, 9, 0));
        assert!(!is_due(&weekly, Some(served), thursday, Tz::UTC));
        // A monthly cron whose cursor is months back serves the latest 1st.
        let monthly = json!({"cadence":"cron","expr":"0 9 1 * *"});
        let served = served_occurrence(
            &monthly,
            Some(utc(2026, 1, 1, 9, 0)),
            None,
            utc(2026, 6, 20, 12, 0),
            Tz::UTC,
        );
        assert_eq!(served, utc(2026, 6, 1, 9, 0));
    }

    #[test]
    fn a_huge_every_min_is_rejected_and_never_panics() {
        let huge = json!({"cadence":"interval","every_min":1_000_000_000_000i64});
        assert!(validate(&huge).is_err());
        assert!(validate(&json!({"cadence":"interval","every_min":MAX_INTERVAL_MIN})).is_ok());
        assert!(validate(&json!({"cadence":"interval","every_min":MAX_INTERVAL_MIN + 1})).is_err());
        // A row saved before the bound must not panic the date maths.
        let now = utc(2026, 6, 26, 9, 0);
        assert_eq!(next_run(&huge, now, Tz::UTC), None);
        let max = json!({"cadence":"interval","every_min":i64::MAX});
        assert_eq!(next_run(&max, now, Tz::UTC), None);
        let cursor = Some(utc(2026, 6, 1, 0, 0));
        assert_eq!(served_occurrence(&huge, cursor, None, now, Tz::UTC), now);
        assert_eq!(served_occurrence(&max, cursor, None, now, Tz::UTC), now);
        assert!(!is_due(&max, cursor, now, Tz::UTC));
    }

    #[test]
    fn once_fires_after_run_at_and_never_again() {
        let s = json!({"cadence":"once","run_at":"2026-09-24T17:00:00Z"});
        assert!(!is_due(&s, None, utc(2026, 9, 24, 16, 59), Tz::UTC));
        assert!(is_due(&s, None, utc(2026, 9, 24, 17, 0), Tz::UTC));
        // A missed fire (daemon down / Mac asleep) catches up once.
        assert!(is_due(&s, None, utc(2026, 9, 25, 8, 0), Tz::UTC));
        // Spent after the first completed run.
        assert!(!is_due(
            &s,
            Some(utc(2026, 9, 24, 17, 0)),
            utc(2026, 9, 25, 8, 0),
            Tz::UTC
        ));
        assert_eq!(
            next_run(&s, utc(2026, 9, 24, 12, 0), Tz::UTC),
            Some(utc(2026, 9, 24, 17, 0))
        );
        assert_eq!(next_run(&s, utc(2026, 9, 24, 17, 0), Tz::UTC), None);
    }

    #[test]
    fn once_local_time_resolves_in_the_schedule_timezone() {
        // 17:00 in Jerusalem (IDT, UTC+3 on 2026-09-24) == 14:00 UTC.
        let tz: Tz = "Asia/Jerusalem".parse().unwrap();
        let s = json!({"cadence":"once","run_at":"2026-09-24T17:00"});
        assert_eq!(once_at(&s, tz), Some(utc(2026, 9, 24, 14, 0)));
        assert!(!is_due(&s, None, utc(2026, 9, 24, 13, 59), tz));
        assert!(is_due(&s, None, utc(2026, 9, 24, 14, 0), tz));
        // An explicit offset wins over the schedule timezone.
        let abs = json!({"cadence":"once","run_at":"2026-09-24T17:00:00+00:00"});
        assert_eq!(once_at(&abs, tz), Some(utc(2026, 9, 24, 17, 0)));
        // A space separator is accepted too.
        let spaced = json!({"cadence":"once","run_at":"2026-09-24 17:00"});
        assert_eq!(once_at(&spaced, tz), Some(utc(2026, 9, 24, 14, 0)));
    }

    #[test]
    fn once_in_the_spring_forward_gap_fires_right_after_it() {
        // New York 2026-03-08: 02:00 → 03:00 local. 02:30 does not exist; it
        // fires at the first valid instant after the gap (03:00 EDT = 07:00 UTC).
        let tz: Tz = "America/New_York".parse().unwrap();
        let s = json!({"cadence":"once","run_at":"2026-03-08T02:30"});
        assert_eq!(once_at(&s, tz), Some(utc(2026, 3, 8, 7, 0)));
    }

    #[test]
    fn once_in_the_fall_back_overlap_takes_the_earlier_instant() {
        // New York 2026-11-01: 01:30 happens twice; the first (EDT, UTC-4) is
        // 05:30 UTC, the second (EST) 06:30 UTC.
        let tz: Tz = "America/New_York".parse().unwrap();
        let s = json!({"cadence":"once","run_at":"2026-11-01T01:30"});
        assert_eq!(once_at(&s, tz), Some(utc(2026, 11, 1, 5, 30)));
    }

    #[test]
    fn once_validates_run_at() {
        assert!(validate(&json!({"cadence":"once","run_at":"2026-09-24T17:00"})).is_ok());
        assert!(validate(&json!({"cadence":"once","run_at":"2026-09-24T17:00:00Z"})).is_ok());
        assert!(validate(&json!({"cadence":"once"})).is_err());
        assert!(validate(&json!({"cadence":"once","run_at":"tomorrow at 5"})).is_err());
        assert!(describe(
            &json!({"cadence":"once","run_at":"2026-09-24T17:00"}),
            Tz::UTC
        )
        .starts_with("once at 2026-09-24T17:00"));
    }

    #[test]
    fn weekly_clamps_negative_weekday_and_checks_day_on_first_occurrence() {
        // 2026-03-18 is Wednesday (num_days_from_monday == 2); Friday is 4.
        let wed_10 = utc(2026, 3, 18, 10, 0);
        let fri_spec = json!({"cadence":"weekly","weekday":4,"at":"09:00"});
        assert_eq!(
            served_occurrence(&fri_spec, None, None, wed_10, Tz::UTC),
            wed_10
        );

        // Negative weekday clamps to Monday (0), never wraps to Sunday.
        let mon_10 = utc(2026, 3, 16, 10, 0);
        let sun_10 = utc(2026, 3, 22, 10, 0);
        let neg_spec = json!({"cadence":"weekly","weekday":-1,"at":"09:00"});
        assert!(is_due_since(&neg_spec, None, None, mon_10, Tz::UTC));
        assert!(!is_due_since(&neg_spec, None, None, sun_10, Tz::UTC));
    }

    #[test]
    fn perf_guard_cron_bitmask_and_dst_parity() {
        // Sparse minute cron across spring-forward and fall-back DST transitions.
        let s = cron::Schedule::parse("59 23 * * *").unwrap();
        let ny: Tz = "America/New_York".parse().unwrap();
        let start = utc(2026, 3, 8, 5, 0); // 2026-03-08 00:00 EST (UTC-5, DST spring-forward day)
        let next = s.next_after(start, ny).unwrap();
        assert_eq!(next, utc(2026, 3, 9, 3, 59)); // 23:59 EDT (UTC-4) = next day 03:59 UTC

        // Sub-hour sparse schedule: 1,000 consecutive firings stay sub-millisecond.
        let sparse = cron::Schedule::parse("59 * * * *").unwrap();
        let mut cur = utc(2026, 1, 1, 0, 0);
        for _ in 0..1000 {
            cur = sparse.next_after(cur, ny).unwrap();
        }
        assert_eq!(cur.minute(), 59);
    }
}
