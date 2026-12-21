//! Recent quota observations. No provider polling of our own: both admission
//! and GET /usage/limits observe the same local windows. A process restart
//! needs new evidence. Never persist a projection as a provider reading.
use super::{AccountLimits, LimitStatus, STALE_AFTER_SECS};
use chrono::{DateTime, Duration, Utc};
use otto_core::api::QuotaPace;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Hash, Eq, PartialEq)]
struct LoginWindow {
    data_dir: PathBuf,
    codex_root: Option<PathBuf>,
    user: String,
    provider: String,
    key: String,
    account: Option<String>,
    plan: Option<String>,
    window: String,
}

#[derive(Default)]
struct History {
    reset: Option<DateTime<Utc>>,
    samples: Vec<(DateTime<Utc>, f64)>,
}

impl History {
    fn record(
        &mut self,
        now: DateTime<Utc>,
        at: DateTime<Utc>,
        reset: DateTime<Utc>,
        left: f64,
    ) -> Option<QuotaPace> {
        let oldest = now - Duration::seconds(STALE_AFTER_SECS);
        if at <= oldest || at > now || reset <= now || !(0.0..=100.0).contains(&left) {
            self.samples.clear();
            return None;
        }
        self.samples.retain(|(t, _)| *t > oldest);
        if let Some(&(last, previous)) = self.samples.last() {
            if at < last {
                // An earlier concurrent collection must not displace newer evidence.
                return None;
            }
            if self.reset != Some(reset) || left > previous || (at == last && left != previous) {
                self.samples.clear();
            }
        }
        self.reset = Some(reset);
        if self.samples.last().is_none_or(|(t, _)| *t != at) {
            if self.samples.len() == 32 {
                self.samples.remove(0);
            }
            self.samples.push((at, left));
        }
        let &(since, first) = self.samples.first()?;
        let seconds = (at - since).num_seconds();
        if seconds < 60 {
            return None;
        }
        let points_per_hour = (first - left) * 3600.0 / seconds as f64;
        // Compare the full recent period with its latest minute or longer.
        // Never annualize a sub-minute burst or count duplicate cached polls.
        let &(t, before) = self
            .samples
            .iter()
            .rev()
            .find(|(t, _)| (at - *t).num_seconds() >= 60)?;
        let recent = (before - left) * 3600.0 / (at - t).num_seconds() as f64;
        Some(QuotaPace {
            since,
            samples: self.samples.len() as u32,
            points_per_hour,
            slow: recent.min(points_per_hour),
            fast: recent.max(points_per_hour),
        })
    }
}

pub(super) fn observe(
    dir: &Path,
    codex_root: &Path,
    user: &str,
    rows: &mut [AccountLimits],
    now: DateTime<Utc>,
) {
    static HISTORIES: OnceLock<Mutex<HashMap<LoginWindow, History>>> = OnceLock::new();
    let mut histories = HISTORIES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let oldest = now - Duration::seconds(STALE_AFTER_SECS);
    histories.retain(|key, h| {
        h.samples.last().is_some_and(|(t, _)| *t > oldest)
            && (key.data_dir != dir
                || key.user != user
                || rows.iter().any(|a| {
                    (key.codex_root
                        .as_deref()
                        .is_none_or(|home| home == codex_root))
                        && a.key == key.key
                        && a.account_id == key.account
                        && a.plan == key.plan
                        && a.provider == key.provider
                        && a.windows.iter().any(|w| w.id == key.window)
                }))
    });
    for a in rows {
        for w in &mut a.windows {
            w.pace = None;
            let key = LoginWindow {
                data_dir: dir.into(),
                codex_root: (a.provider == "codex" && a.account_id.is_none())
                    .then(|| codex_root.to_owned()),
                user: user.into(),
                provider: a.provider.clone(),
                key: a.key.clone(),
                account: a.account_id.clone(),
                plan: a.plan.clone(),
                window: w.id.clone(),
            };
            let sample = w
                .observed_at
                .or(a.taken_at)
                .zip(w.resets_at)
                .zip(w.left_percent);
            if let Some(((at, reset), left)) = sample.filter(|_| {
                w.active
                    && !w.reset_since_snapshot
                    && a.status == LimitStatus::Ok
                    && a.check.as_ref().is_none_or(|c| c.error.is_none())
            }) {
                if histories.len() >= 1024 && !histories.contains_key(&key) {
                    continue;
                }
                w.pace = histories
                    .entry(key)
                    .or_default()
                    .record(now, at, reset, left);
            } else {
                histories.remove(&key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_duplicates_stale_reset_and_replenishment_clear_the_projection() {
        let mut h = History::default();
        let now = Utc::now();
        let t = |m| now + Duration::minutes(m);
        let mut at = |m, left, reset| h.record(t(m), t(m), t(reset), left);
        assert!(at(0, 70., 90).is_none());
        assert!(at(0, 70., 90).is_none());
        assert_eq!(at(5, 69., 90).unwrap().points_per_hour, 12.);
        let p = at(10, 66., 90).unwrap();
        assert_eq!((p.samples, p.slow, p.fast), (3, 24., 36.));
        assert!(at(15, 76., 90).is_none());
        assert!(at(16, 75., 91).is_none());
        assert!(at(50, 72., 91).is_none());
        assert!(at(91, 70., 91).is_none());
    }

    #[test]
    fn never_mix_logins_or_windows_and_forget_missing_rows() {
        let now = Utc::now();
        let dir = Path::new("fixture:pace-logins");
        let make = |name: &str, m, left: f64| {
            let mut a = super::super::unknown_row(
                format!("codex:account:{name}"),
                "codex",
                Some(name.into()),
                name.into(),
                "account",
                "",
            );
            a.status = LimitStatus::Ok;
            a.taken_at = Some(now + Duration::minutes(m));
            for (id, minutes) in [("primary", 300), ("secondary", 10080)] {
                a.windows.push(super::super::WindowLimit {
                    pace: None,
                    observed_at: None,
                    id: id.into(),
                    name: id.into(),
                    used_percent: Some(100. - left),
                    left_percent: Some(left),
                    resets_at: Some(now + Duration::minutes(minutes)),
                    window_minutes: Some(minutes as u64),
                    reset_since_snapshot: false,
                    active: true,
                    severity: None,
                });
            }
            a
        };
        observe(dir, dir, "u", &mut [make("a", 0, 70.)], now);
        let mut rows = [make("a", 5, 68.), make("b", 5, 90.)];
        rows[0].windows[1].left_percent = Some(60.);
        observe(dir, dir, "u", &mut rows, now + Duration::minutes(5));
        assert_eq!(
            rows[0].windows[0].pace.as_ref().unwrap().points_per_hour,
            24.
        );
        assert_eq!(
            rows[0].windows[1].pace.as_ref().unwrap().points_per_hour,
            120.
        );
        assert!(rows[1].windows[0].pace.is_none());
        rows[0].status = LimitStatus::Stale;
        observe(dir, dir, "u", &mut rows, now + Duration::minutes(6));
        assert!(rows[0].windows[0].pace.is_none());
        let mut fresh = [make("a", 7, 67.)];
        observe(dir, dir, "u", &mut fresh, now + Duration::minutes(7));
        assert!(fresh[0].windows[0].pace.is_none());
    }
}
