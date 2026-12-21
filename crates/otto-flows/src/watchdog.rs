use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use otto_core::{Error, Result};
use sysinfo::System;

use crate::types::{FlowPresetConfig, ResourceSnapshot};

pub(crate) const LIVE_TICK: Duration = Duration::from_secs(5);
pub(crate) const RESOURCE_TICK: Duration = Duration::from_secs(15);

pub(crate) async fn sample(
    cwd: &str,
    scratch: &Path,
    config: &FlowPresetConfig,
) -> Result<ResourceSnapshot> {
    let cwd = cwd.to_string();
    let scratch = scratch.to_path_buf();
    let disk_floor = config.min_free_disk_gb;
    let ram_ceiling = config.max_ram_percent;
    tokio::task::spawn_blocking(move || {
        static SYSTEM: OnceLock<Mutex<std::result::Result<System, sysinfo::Error>>> =
            OnceLock::new();
        let mut shared = SYSTEM
            .get_or_init(|| Mutex::new(System::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let system = shared
            .as_mut()
            .map_err(|e| Error::Internal(format!("resource sampling: {e}")))?;
        system.refresh_memory();
        let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let cpu_load_pct = System::load_average()
            .map(|load| (100.0 * load.one / cpus as f64).clamp(0.0, 100.0) as f32)
            .unwrap_or_default();
        let ram_used_pct =
            100.0 * system.used_memory() as f64 / system.total_memory().max(1) as f64;
        drop(shared);

        let scratch_disk = scratch
            .ancestors()
            .find(|path| path.is_dir())
            .ok_or_else(|| Error::Internal("cannot locate the flow scratch disk".into()))?;
        let free_disk_gb = free_space(Path::new(&cwd))?.min(free_space(scratch_disk)?);
        let warning = if free_disk_gb < disk_floor {
            Some(format!(
                "Only {free_disk_gb:.1} GB free (minimum {disk_floor:.1} GB)"
            ))
        } else if ram_used_pct > ram_ceiling {
            Some(format!(
                "RAM use is {ram_used_pct:.1}% (maximum {ram_ceiling:.1}%)"
            ))
        } else {
            None
        };
        Ok(ResourceSnapshot {
            free_disk_gb,
            cpu_load_pct,
            ram_used_pct,
            warning,
            sampled_at: Utc::now(),
        })
    })
    .await
    .map_err(|e| Error::Internal(format!("resource sampler: {e}")))?
}

pub(crate) fn active_secs(elapsed: Duration, lock_wait_secs: u64) -> u64 {
    elapsed.as_secs().saturating_sub(lock_wait_secs)
}

// Honest quiet: an agent is quiet only when nothing changed in its timeline,
// it printed no output AND no command / tool is open on a live process (a
// long `cargo test` is working, not quiet). The policy never kills anything:
// quiet is shown, a longer silence gets one nudge, the longest is raised as
// Stalled for a person (the active-time budget is the only automatic stop).

/// Quiet this long: shown as "Quiet for Nm" (visible only).
pub(crate) const QUIET_AFTER: Duration = Duration::from_secs(4 * 60);
/// Quiet this long with no open command: one automatic nudge.
pub(crate) const NUDGE_AFTER: Duration = Duration::from_secs(10 * 60);
/// Quiet this long: the agent is marked Stalled and needs attention.
pub(crate) const STALL_AFTER: Duration = Duration::from_secs(20 * 60);
/// At most one live-line write (SQLite row + `thread_flow_updated`) per agent
/// per this interval; a line that changed meanwhile goes out on the next tick.
pub(crate) const LINE_EVERY: Duration = Duration::from_secs(1);

/// What the watchdog does on a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuietAction {
    None,
    Nudge,
    Stall,
}

/// One agent's silence clock. `now` is passed in, so tests drive it with a
/// fake clock.
#[derive(Debug)]
pub(crate) struct QuietWatch {
    since: Instant,
    nudged: bool,
    stalled: bool,
}

impl QuietWatch {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            since: now,
            nudged: false,
            stalled: false,
        }
    }

    /// Progress (a timeline change, output, a person's answer) restarts the
    /// clock; a later silence may nudge and stall again.
    pub(crate) fn progress(&mut self, now: Instant) {
        *self = Self::new(now);
    }

    pub(crate) fn quiet(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.since)
    }

    /// `command_open`: a command or tool is open on a live agent process,
    /// which is work, not silence.
    pub(crate) fn tick(&mut self, now: Instant, command_open: bool) -> QuietAction {
        if command_open {
            self.progress(now);
            return QuietAction::None;
        }
        let quiet = self.quiet(now);
        if quiet >= STALL_AFTER && !self.stalled {
            (self.stalled, self.nudged) = (true, true);
            QuietAction::Stall
        } else if quiet >= NUDGE_AFTER && !self.nudged {
            self.nudged = true;
            QuietAction::Nudge
        } else {
            QuietAction::None
        }
    }
}

/// Coalesces live-line writes: a changed line goes out at once unless one
/// went out within [`LINE_EVERY`]; then it waits for [`Self::flush`].
#[derive(Debug, Default)]
pub(crate) struct LineThrottle {
    written: Option<String>,
    at: Option<Instant>,
    pending: bool,
}

impl LineThrottle {
    /// Whether to write the line `key` now.
    pub(crate) fn offer(&mut self, key: &str, now: Instant) -> bool {
        if self.written.as_deref() == Some(key) {
            self.pending = false;
            return false;
        }
        if self
            .at
            .is_some_and(|at| now.saturating_duration_since(at) < LINE_EVERY)
        {
            self.pending = true;
            return false;
        }
        self.mark(key, now);
        true
    }

    /// Whether a held line (`key`, the newest) is due on this tick.
    pub(crate) fn flush(&mut self, key: &str, now: Instant) -> bool {
        if !self.pending {
            return false;
        }
        self.mark(key, now);
        true
    }

    fn mark(&mut self, key: &str, now: Instant) {
        self.written = Some(key.to_string());
        self.at = Some(now);
        self.pending = false;
    }
}

#[cfg(unix)]
fn free_space(cwd: &Path) -> Result<f64> {
    let disk = nix::sys::statvfs::statvfs(cwd)
        .map_err(|e| Error::Internal(format!("disk sampling: {e}")))?;
    Ok(disk.blocks_available() as f64 * disk.fragment_size() as f64 / 1_000_000_000.0)
}

#[cfg(not(unix))]
fn free_space(cwd: &Path) -> Result<f64> {
    let disk = sysinfo::Disks::new_with_refreshed_list()
        .map_err(|e| Error::Internal(format!("disk sampling: {e}")))?;
    disk.iter()
        .filter(|d| cwd.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().components().count())
        .map(|d| d.available_space() as f64 / 1_000_000_000.0)
        .ok_or_else(|| Error::Internal("cannot locate the flow workspace's disk".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn quiet_nudges_once_then_stalls_once_and_progress_resets() {
        let t0 = Instant::now();
        let mut w = QuietWatch::new(t0);
        assert_eq!(w.tick(t0 + 3 * MIN, false), QuietAction::None);
        assert!(w.quiet(t0 + 4 * MIN) >= QUIET_AFTER);
        assert_eq!(w.tick(t0 + 9 * MIN, false), QuietAction::None);
        assert_eq!(w.tick(t0 + 10 * MIN, false), QuietAction::Nudge);
        assert_eq!(w.tick(t0 + 15 * MIN, false), QuietAction::None);
        assert_eq!(w.tick(t0 + 20 * MIN, false), QuietAction::Stall);
        assert_eq!(w.tick(t0 + 40 * MIN, false), QuietAction::None);
        // New progress: a later silence starts over.
        w.progress(t0 + 41 * MIN);
        assert_eq!(w.quiet(t0 + 41 * MIN), Duration::ZERO);
        assert_eq!(w.tick(t0 + 51 * MIN, false), QuietAction::Nudge);
    }

    #[test]
    fn an_open_command_on_a_live_process_is_never_quiet() {
        let t0 = Instant::now();
        let mut w = QuietWatch::new(t0);
        // A 30-minute `cargo test`: never nudged or stalled.
        for m in (5..=30).step_by(5) {
            assert_eq!(w.tick(t0 + m * MIN, true), QuietAction::None);
            assert_eq!(w.quiet(t0 + m * MIN), Duration::ZERO);
        }
        // It ended and the agent went silent: counted from then.
        assert_eq!(w.tick(t0 + 39 * MIN, false), QuietAction::None);
        assert_eq!(w.tick(t0 + 40 * MIN, false), QuietAction::Nudge);
    }

    #[test]
    fn a_missed_tick_past_the_stall_threshold_stalls_without_a_late_nudge() {
        let t0 = Instant::now();
        let mut w = QuietWatch::new(t0);
        assert_eq!(w.tick(t0 + 25 * MIN, false), QuietAction::Stall);
        assert_eq!(w.tick(t0 + 26 * MIN, false), QuietAction::None);
    }

    #[test]
    fn live_lines_write_at_most_once_per_interval_and_hold_the_newest() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut t = LineThrottle::default();
        assert!(t.offer("Running cargo test", t0));
        // Unchanged: never rewritten.
        assert!(!t.offer("Running cargo test", t0 + ms(2000)));
        assert!(t.offer("Editing a.rs", t0 + ms(2100)));
        // A burst within the interval is held …
        assert!(!t.offer("Editing b.rs", t0 + ms(2300)));
        assert!(!t.offer("Editing c.rs", t0 + ms(2600)));
        // … and the newest goes out on the next tick, once.
        assert!(t.flush("Editing c.rs", t0 + ms(5000)));
        assert!(!t.flush("Editing c.rs", t0 + ms(10_000)));
        assert!(!t.offer("Editing c.rs", t0 + ms(11_000)));
        // Changing back to an already-written line within the interval is
        // not pending.
        assert!(t.offer("Editing d.rs", t0 + ms(12_000)));
        assert!(!t.offer("Editing d.rs", t0 + ms(12_100)));
        assert!(!t.flush("Editing d.rs", t0 + ms(15_000)));
    }
}
