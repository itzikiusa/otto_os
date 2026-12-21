//! Each new start has to qualify at the current wall clock. No wakeups,
//! mutable "extension granted" flag or persisted permit to survive a restart.
use crate::limits::{AccountLimits, ActiveLimitProviders, LimitStatus};
use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};
use otto_core::api::{
    UnattendedBudget as Config, UnattendedStatus, UnattendedUpdate, UnattendedWindow as Reading,
};
use otto_core::{Error, Id, Result};
use otto_state::{DbPool, SettingsRepo, UsersRepo};
use serde::{Deserialize, Serialize};
use std::{future::Future, path::Path, sync::Arc};

/// Settings entry shared across restarts.
pub const KEY: &str = "usage_unattended_budget";
const MISSING: &str = "A fresh reading for the selected subscription window is required.";
const UNAVAILABLE: &str = "Unattended budget unavailable. Check Usage before starting more work.";

#[derive(Serialize, Deserialize)]
struct Saved {
    owner: Id,
    config: Config,
}

struct Schedule {
    stop: DateTime<Utc>,
    end: DateTime<Utc>,
    interval: Duration,
}

fn schedule(c: &Config) -> Result<Schedule> {
    if !matches!(c.interval_minutes, 15 | 30) {
        return Err(Error::Invalid("Choose a 15 or 30 minute interval.".into()));
    }
    if !(1..=99).contains(&c.reserve_percent) {
        return Err(Error::Invalid(
            "Reserve must be between 1 and 99 percent.".into(),
        ));
    }
    let zone = c
        .timezone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| Error::Invalid("Choose a valid IANA time zone.".into()))?;
    let parse = |s: &str| {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M")
            .ok()
            .and_then(|t| zone.from_local_datetime(&t).single())
            .map(|t| t.to_utc())
            .ok_or_else(|| {
                Error::Invalid(
                    "Choose a valid local time outside a skipped or repeated hour.".into(),
                )
            })
    };
    let stop = parse(&c.stop_at)?;
    let end = if let Some(s) = &c.renew_until {
        let hard = parse(s)?;
        if hard <= stop {
            return Err(Error::Invalid(
                "The final stop must follow the renewal time.".into(),
            ));
        }
        hard
    } else {
        stop
    };
    Ok(Schedule {
        stop,
        end,
        interval: Duration::minutes(i64::from(c.interval_minutes)),
    })
}

fn readings(accounts: Vec<AccountLimits>) -> Vec<Reading> {
    let mut rows = vec![];
    for a in accounts {
        if !matches!(a.provider.as_str(), "codex" | "claude") {
            continue;
        }
        for w in a.windows {
            // Model buckets can come from a different snapshot with no own timestamp.
            if !w.active
                || (a.provider == "codex" && !matches!(w.id.as_str(), "primary" | "secondary"))
            {
                continue;
            }
            rows.push(Reading {
                pace: w.pace,
                login: a.key.clone(),
                window: w.id,
                label: format!("{} · {} · {}", a.provider, a.label, w.name),
                left_percent: w.left_percent.filter(|v| (0.0..=100.0).contains(v)),
                observed_at: w.observed_at.or(a.taken_at),
                resets_at: w.resets_at,
                current: a.status == LimitStatus::Ok
                    && !w.reset_since_snapshot
                    && a.limit_reached.is_none()
                    && a.check.as_ref().is_none_or(|c| c.error.is_none()),
            });
        }
    }
    rows
}

fn selected<'a>(c: &Config, rows: &'a [Reading]) -> Option<&'a Reading> {
    let mut matches = rows
        .iter()
        .filter(|w| w.login == c.login && w.window == c.window);
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// The result expires at the next renewal, reading expiry, reset or hard stop,
/// whichever comes first. Each renewal needs evidence from its own interval.
fn allow_until(
    c: &Config,
    s: &Schedule,
    rows: &[Reading],
    now: DateTime<Utc>,
) -> std::result::Result<DateTime<Utc>, &'static str> {
    if now >= s.end {
        return Err("The stop time has passed.");
    }
    let row = selected(c, rows).ok_or(MISSING)?;
    let observed = row.observed_at.ok_or(MISSING)?;
    let left = row.left_percent.ok_or(MISSING)?;
    if !row.current
        || observed > now
        || now - observed >= s.interval
        || row.resets_at.is_some_and(|reset| reset <= now)
    {
        return Err(MISSING);
    }
    if left <= f64::from(c.reserve_percent) {
        return Err("The selected subscription window has reached its reserve.");
    }
    // A work interval is a proxy for the next step. Include spend since
    // observation and stop projecting at reset. One reading still supports
    // the original reserve rule, but never implies a zero consumption rate.
    if let (Some(pace), Some(reset)) = (&row.pace, row.resets_at) {
        let horizon = (now + s.interval).min(reset);
        let hours = (horizon - observed).num_milliseconds() as f64 / 3_600_000.;
        if left - pace.fast * hours <= f64::from(c.reserve_percent) {
            return Err("Recent use could reach the reserve during the next interval.");
        }
    }
    let boundary = if now < s.stop {
        s.stop
    } else {
        let elapsed = (now - s.stop).num_seconds();
        let seconds = s.interval.num_seconds();
        let start = s.stop + Duration::seconds(elapsed / seconds * seconds);
        if observed < start {
            return Err("Renewal needs a reading from the current interval.");
        }
        (start + s.interval).min(s.end)
    };
    Ok(boundary
        .min(observed + s.interval)
        .min(row.resets_at.unwrap_or(s.end)))
}

/// A single decision using local evidence. The host supplies the active
/// provider snapshot lazily, so disabled policies cause no discovery work.
pub struct Guard<'a, Providers> {
    pub pool: &'a DbPool,
    pub data_dir: &'a Path,
    pub providers: Providers,
}

impl<Providers: Future<Output = Arc<ActiveLimitProviders>>> Guard<'_, Providers> {
    async fn load(&self) -> Result<Option<Saved>> {
        SettingsRepo::new(self.pool.clone())
            .get(KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Internal(UNAVAILABLE.into()))
    }

    async fn local(self, owner: &Id) -> Result<Vec<Reading>> {
        let active = self.providers.await;
        let rows = crate::limits::local_limits(self.pool, owner, self.data_dir, &active).await?;
        Ok(readings(rows))
    }

    async fn reason(self) -> Result<Option<&'static str>> {
        let Some(saved) = self.load().await? else {
            return Ok(None);
        };
        let owner = UsersRepo::new(self.pool.clone()).get(&saved.owner).await?;
        if owner.disabled || !owner.is_root {
            return Ok(Some(UNAVAILABLE));
        }
        let s = schedule(&saved.config)?;
        let rows = self.local(&saved.owner).await?;
        Ok(allow_until(&saved.config, &s, &rows, Utc::now()).err())
    }

    /// Check a new unattended start. Invalid policies and missing readings pause admission.
    pub async fn admit(self) -> Result<()> {
        match self.reason().await {
            Ok(None) => Ok(()),
            Ok(Some(message)) => Err(Error::Invalid(format!(
                "Unattended budget paused new starts. {message}"
            ))),
            Err(_) => Err(Error::Internal(UNAVAILABLE.into())),
        }
    }

    /// Read or change the policy for an administrator authorized by the host.
    pub async fn status(
        self,
        user: &Id,
        update: Option<UnattendedUpdate>,
    ) -> Result<UnattendedStatus> {
        let repo = SettingsRepo::new(self.pool.clone());
        let saved = self.load().await?;
        let different_owner = saved.as_ref().is_some_and(|v| v.owner != *user);
        let disabling = matches!(update, Some(UnattendedUpdate::Disable));
        let configuring = matches!(update, Some(UnattendedUpdate::Enable { .. }));
        let rows = if disabling {
            vec![]
        } else {
            self.local(user).await?
        };
        let now = Utc::now();
        let config = match update {
            Some(UnattendedUpdate::Disable) => {
                repo.delete(KEY).await?;
                None
            }
            Some(UnattendedUpdate::Enable { config }) => {
                let s = schedule(&config)?;
                if s.end <= now {
                    return Err(Error::Invalid("Choose a final stop in the future.".into()));
                }
                if selected(&config, &rows).is_none() {
                    return Err(Error::Invalid(
                        "Choose an available subscription window.".into(),
                    ));
                }
                let value = serde_json::to_value(Saved {
                    owner: user.clone(),
                    config: config.clone(),
                })
                .map_err(|_| Error::Internal(UNAVAILABLE.into()))?;
                repo.put(KEY, &value).await?;
                Some(config)
            }
            None => saved.map(|v| v.config),
        };
        let mut status = UnattendedStatus {
            config,
            windows: rows,
            checked_at: now,
            paused_reason: None,
            valid_until: None,
        };
        if let Some(c) = &status.config {
            if different_owner && !configuring {
                return Err(Error::Forbidden(
                    "Only the administrator who saved this budget can inspect its readings.".into(),
                ));
            }
            match allow_until(c, &schedule(c)?, &status.windows, now) {
                Ok(until) => status.valid_until = Some(until),
                Err(why) => status.paused_reason = Some(why.into()),
            }
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests;
