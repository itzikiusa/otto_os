//! A quit that always finishes: graceful first, then a hard deadline.
//!
//! `packaging/deploy.sh` quits the app (AppleScript, then SIGTERM) and gives
//! each attempt a few seconds; "app did not exit" meant a quit that started
//! but never finished — a wedged main thread never ran the exit request, or
//! the process hung during teardown after `applicationWillTerminate`.
//! A single deadline covers both cases.
//!
//! - every explicit quit (menu Quit, `app.exit`, the last app window closing,
//!   AppKit's `terminate:` from an AppleScript quit) [`arm`]s a one-shot
//!   deadline: if the process is still alive [`DEADLINE`] later it logs and
//!   `_exit`s;
//! - SIGTERM / SIGINT / SIGHUP request the same graceful `app.exit(0)` (so the
//!   window set is still snapshotted) under that deadline; a second signal,
//!   or one before the app is up, takes the signal's default action at once.
//!
//! Closing a window that is not the last one never arms anything.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

static EXTRA_BLOCKERS: LazyLock<Mutex<BTreeMap<String, QuitBlocker>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

/// Register an active background blocker (workflow write, export, etc.) that
/// should be surfaced during quit inspection even when the updater is idle
/// (OT-38.19).
pub fn register_blocker(blocker: QuitBlocker) {
    EXTRA_BLOCKERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(blocker.id.clone(), blocker);
}

/// Remove a completed/aborted quit blocker (OT-38.19).
pub fn clear_blocker(id: &str) -> bool {
    EXTRA_BLOCKERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id)
        .is_some()
}

/// One piece of background work preventing or delaying normal quit (OT-38.19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuitBlocker {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub cancellable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Summary of background work preventing normal quit (OT-38.19).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuitBlockerReport {
    pub can_quit_cleanly: bool,
    pub blockers: Vec<QuitBlocker>,
    pub summary: String,
}

/// Assemble a [`QuitBlockerReport`] from active readiness items plus optional
/// active updater/background descriptions (pure helper for deterministic tests).
pub fn build_quit_blocker_report(
    inventory: &crate::updater::ReadinessInventory,
    updater_busy: Option<&str>,
    extra_blockers: &[QuitBlocker],
) -> QuitBlockerReport {
    let mut blockers = Vec::new();
    for item in &inventory.items {
        if item.is_blocking() {
            blockers.push(QuitBlocker {
                id: item.id.clone(),
                kind: format!("{:?}", item.kind).to_ascii_lowercase(),
                label: item.label.clone(),
                cancellable: true,
                detail: item.detail.clone(),
            });
        }
    }
    if let Some(desc) = updater_busy {
        blockers.push(QuitBlocker {
            id: "updater-active".into(),
            kind: "updater".into(),
            label: desc.to_string(),
            cancellable: false,
            detail: Some("Wait for staging/handover to finish or force quit.".into()),
        });
    }
    blockers.extend(extra_blockers.iter().cloned());
    let can_quit_cleanly = blockers.is_empty();
    let summary = if can_quit_cleanly {
        "No background work is blocking normal quit.".into()
    } else {
        let labels: Vec<&str> = blockers.iter().map(|b| b.label.as_str()).collect();
        format!(
            "{} background {} delaying normal quit: {}",
            blockers.len(),
            if blockers.len() == 1 {
                "task is"
            } else {
                "tasks are"
            },
            labels.join(", ")
        )
    };
    QuitBlockerReport {
        can_quit_cleanly,
        blockers,
        summary,
    }
}

/// Live snapshot of background work currently preventing normal quit (OT-38.19).
pub fn inspect_quit_blockers() -> QuitBlockerReport {
    let inv = crate::updater::update_readiness();
    let upd = crate::updater::is_busy_for_quit();
    let extras: Vec<QuitBlocker> = EXTRA_BLOCKERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    build_quit_blocker_report(&inv, upd.as_deref(), &extras)
}

/// How long a requested quit may take before the process is ended. Short
/// enough to fit inside deploy.sh's waits (6 s after AppleScript, 5 s after
/// SIGTERM); a healthy quit (snapshot + teardown) takes well under a second.
pub const DEADLINE: Duration = Duration::from_secs(3);

static APP: OnceLock<crate::native::AppHandle> = OnceLock::new();
static ARMED: AtomicBool = AtomicBool::new(false);

/// Make the running app reachable from the signal thread (call in `setup`).
pub fn register(app: &crate::native::AppHandle) {
    let _ = APP.set(app.clone());
}

/// What a termination signal does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnSignal {
    /// Ask the app to quit (window snapshot + teardown) under [`DEADLINE`].
    Graceful,
    /// The signal's default action now: no app to ask yet, or a quit is
    /// already under way and this is the sender insisting.
    Default,
}

/// Graceful only the first time, and only once the app exists.
pub fn on_signal(app_ready: bool, already_quitting: bool) -> OnSignal {
    if app_ready && !already_quitting {
        OnSignal::Graceful
    } else {
        OnSignal::Default
    }
}

/// Quit the whole app the way menu Quit does: arm the deadline, mark the
/// window set as quitting (so per-window close bookkeeping doesn't forget
/// open windows) and snapshot it BEFORE exiting.
pub fn quit_app(app: &crate::native::AppHandle, reason: &str) {
    let blockers = inspect_quit_blockers();
    if !blockers.can_quit_cleanly {
        crate::lifecycle::durable(&format!("exit blockers: {}", blockers.summary));
        let _ = app.emit("otto://quit-blockers", &blockers);
    }
    crate::lifecycle::durable(&format!("exit: {reason}"));
    arm(reason);
    crate::windows::mark_quitting();
    crate::windows::snapshot_all(app);
    app.exit(0);
}

/// Start the one-shot quit deadline (later calls are no-ops).
pub fn arm(reason: &str) {
    let reason = reason.to_string();
    arm_with(&ARMED, DEADLINE, move || {
        let blockers = inspect_quit_blockers();
        let suffix = if blockers.can_quit_cleanly {
            String::new()
        } else {
            format!(" ({})", blockers.summary)
        };
        crate::lifecycle::clean_exit(&format!(
            "exit forced: still running {}s after {reason}{suffix}",
            DEADLINE.as_secs()
        ));
        // `_exit`, not `exit`: the hang may be in the atexit work itself.
        signal_hook::low_level::exit(0);
    });
}

/// [`arm`] with an injectable flag, delay and end — returns whether this call
/// started the timer.
fn arm_with(flag: &AtomicBool, after: Duration, end: impl FnOnce() + Send + 'static) -> bool {
    if flag.swap(true, Ordering::SeqCst) {
        return false;
    }
    std::thread::Builder::new()
        .name("otto-quit-deadline".into())
        .spawn(move || {
            std::thread::sleep(after);
            end();
        })
        .is_ok()
}

/// The signal thread's handler: graceful quit under the deadline, or the
/// default action (the pre-existing behaviour).
pub fn handle_signal(sig: i32, name: &str) {
    match on_signal(APP.get().is_some(), ARMED.load(Ordering::SeqCst)) {
        OnSignal::Graceful => {
            crate::lifecycle::durable(&format!(
                "{name} received — quitting (forced after {}s)",
                DEADLINE.as_secs()
            ));
            arm(name);
            if let Some(app) = APP.get() {
                app.exit(0);
            }
        }
        OnSignal::Default => {
            crate::lifecycle::durable(&format!("{name} received — terminating (default action)"));
            let _ = signal_hook::low_level::emulate_default_handler(sig);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_first_signal_quits_gracefully_and_a_repeat_or_early_one_does_not() {
        assert_eq!(on_signal(true, false), OnSignal::Graceful);
        assert_eq!(on_signal(true, true), OnSignal::Default, "sender insists");
        assert_eq!(on_signal(false, false), OnSignal::Default, "app not up yet");
        assert_eq!(on_signal(false, true), OnSignal::Default);
    }

    #[test]
    fn the_deadline_fires_once_however_often_it_is_armed() {
        let flag = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let tx2 = tx.clone();
        assert!(arm_with(&flag, Duration::from_millis(10), move || {
            let _ = tx.send("first");
        }));
        assert!(!arm_with(&flag, Duration::from_millis(10), move || {
            let _ = tx2.send("second");
        }));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok("first"));
        assert!(
            rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "a second arm never starts a second timer"
        );
    }

    #[test]
    fn the_deadline_waits_before_ending() {
        let flag = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let started = std::time::Instant::now();
        arm_with(&flag, Duration::from_millis(50), move || {
            let _ = tx.send(started.elapsed());
        });
        let waited = rx.recv_timeout(Duration::from_secs(5)).expect("fired");
        assert!(waited >= Duration::from_millis(50), "{waited:?}");
    }

    #[test]
    fn identifies_background_work_preventing_normal_quit() {
        use crate::updater::{ActiveWorkItem, ReadinessInventory, WorkDisposition, WorkKind};
        let inv = ReadinessInventory {
            items: vec![
                ActiveWorkItem {
                    id: "wf-write".into(),
                    kind: WorkKind::WorkflowWrite,
                    label: "workflow export".into(),
                    disposition: WorkDisposition::UncheckpointedWrite,
                    checkpointed: false,
                    detail: Some("writing checkpoint".into()),
                },
                ActiveWorkItem {
                    id: "build-bg".into(),
                    kind: WorkKind::ActiveBuild,
                    label: "cargo build".into(),
                    disposition: WorkDisposition::KeepRunning,
                    checkpointed: false,
                    detail: None,
                },
            ],
            detached_panes: Vec::new(),
            blocking_count: 1,
            safe_to_restart: false,
            captured_at: 100,
        };
        let report = build_quit_blocker_report(&inv, Some("Downloading Otto 0.8.7"), &[]);
        assert!(!report.can_quit_cleanly);
        assert_eq!(report.blockers.len(), 2);
        assert!(
            report.summary.contains("workflow export"),
            "{}",
            report.summary
        );
        assert!(
            report.summary.contains("Downloading Otto 0.8.7"),
            "{}",
            report.summary
        );

        let clean = build_quit_blocker_report(&ReadinessInventory::default(), None, &[]);
        assert!(clean.can_quit_cleanly);
        assert!(clean.blockers.is_empty());

        // Live extra blocker registration works even when the updater is completely idle.
        let id = format!("delayed-wf-write-{}", std::process::id());
        register_blocker(QuitBlocker {
            id: id.clone(),
            kind: "workflow_write".into(),
            label: "workflow write: nightly-etl".into(),
            cancellable: true,
            detail: Some("flushing node output".into()),
        });
        let live = inspect_quit_blockers();
        assert!(!live.can_quit_cleanly);
        assert!(live.blockers.iter().any(|b| b.id == id));
        assert!(clear_blocker(&id));
    }

    #[test]
    fn the_deadline_fits_inside_deploys_wait_after_sigterm() {
        // deploy.sh polls 10 × 0.5 s after `kill -TERM`.
        const { assert!(DEADLINE.as_secs() < 5) };
    }
}

#[cfg(test)]
mod quit_lifecycle {
    use super::{arm_with, on_signal, AtomicBool, Duration, OnSignal, Ordering};
    use std::sync::{mpsc, Barrier};

    #[test]
    fn a_signal_and_last_window_exit_share_one_deadline() {
        // A signal can observe a ready app just before the event loop handles
        // ExitRequested. Use a local latch and record callbacks only.
        let armed = AtomicBool::new(false);
        let signal_action = || on_signal(true, armed.load(Ordering::SeqCst));
        assert_eq!(signal_action(), OnSignal::Graceful);

        let start = Barrier::new(2);
        let (tx, rx) = mpsc::channel();
        let compete = |reason: &'static str| {
            let tx = tx.clone();
            start.wait();
            arm_with(&armed, Duration::ZERO, move || {
                let _ = tx.send(reason);
            })
        };
        let (signal, window) = std::thread::scope(|scope| {
            let signal = scope.spawn(|| compete("signal"));
            let window = compete("exit request");
            (signal.join().unwrap(), window)
        });
        drop(tx);
        assert_ne!(signal, window, "exactly one quit path must arm");
        let winner = if signal { "signal" } else { "exit request" };
        let limit = Duration::from_secs(5);
        assert_eq!(rx.recv_timeout(limit), Ok(winner));
        assert_eq!(
            rx.recv_timeout(limit),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );

        // Even after the injected callback returns, a repeated signal must
        // escalate and the final Exit event must not install another timer.
        assert_eq!(signal_action(), OnSignal::Default);
        assert!(!arm_with(&armed, Duration::ZERO, || {}));
    }
}
