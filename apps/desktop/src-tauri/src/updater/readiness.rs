//! Pre-update drain & checkpoint readiness inventory (OT-38.01).
//!
//! Tracks active work (workflow writes, unsaved drafts, running builds, active
//! agent runs, detached panes), requests a clean flush/checkpoint before a
//! user-approved update restart, blocks blind restart while uncheckpointed
//! writes are in flight unless forced, and persists a `CheckpointManifest` so
//! the upgraded app can account for every task afterward.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::native::AppHandle;

/// Event emitted to app windows before a restart so the SPA can flush active
/// drafts, editor buffers, and workflow state before exit.
pub const CHECKPOINT_REQUEST_EVENT: &str = "otto://update-checkpoint-request";
const CHECKPOINT_FILE: &str = "pre-update-checkpoint.json";
const CHECKPOINT_WAIT_TIMEOUT: Duration = Duration::from_millis(2_500);

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

struct PendingCheckpoint {
    request_id: String,
    expected_windows: HashSet<String>,
    acked_windows: HashSet<String>,
    failed_error: Option<String>,
}

static PENDING_CHECKPOINT: LazyLock<(Mutex<Option<PendingCheckpoint>>, Condvar)> =
    LazyLock::new(|| (Mutex::new(None), Condvar::new()));

/// Called by the desktop bridge (`update_checkpoint_ack`) when an app window
/// finishes (or fails) flushing its unsaved edits and workflow writes before
/// update handover (OT-38.01).
pub fn acknowledge_checkpoint(
    request_id: &str,
    window_label: &str,
    ok: bool,
    error: Option<String>,
    checkpointed_ids: Vec<String>,
) -> bool {
    let (lock, cvar) = &*PENDING_CHECKPOINT;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pending) = guard.as_mut() else {
        return false;
    };
    if pending.request_id != request_id {
        return false;
    }
    if ok {
        for id in &checkpointed_ids {
            mark_checkpointed(id);
        }
    }
    pending.acked_windows.insert(window_label.to_string());
    if !ok {
        let msg = error.unwrap_or_else(|| format!("window {window_label} failed to flush state"));
        pending.failed_error = Some(msg);
    }
    cvar.notify_all();
    true
}

/// Core testable coordinator that awaits window checkpoint flushes, merges
/// newly checkpointed items, enforces the readiness gate AFTER flush, and
/// persists the final [`CheckpointManifest`] (OT-38.01).
pub fn coordinate_restart_checkpoint(
    target_windows: Vec<String>,
    emit_request: impl FnOnce(&str, &[String]),
    updates_dir: &Path,
    from_version: &str,
    to_version: &str,
    force: bool,
    timeout: Duration,
) -> Result<CheckpointManifest, String> {
    let req_id = format!(
        "ckpt-{}-{}",
        now_secs(),
        NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
    );

    let mut all_windows_acked = true;
    if !target_windows.is_empty() {
        let (lock, cvar) = &*PENDING_CHECKPOINT;
        {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(PendingCheckpoint {
                request_id: req_id.clone(),
                expected_windows: target_windows.iter().cloned().collect(),
                acked_windows: HashSet::new(),
                failed_error: None,
            });
        }

        emit_request(&req_id, &target_windows);

        let deadline = Instant::now() + timeout;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut flush_err: Option<String> = None;
        while let Some(pending) = guard.as_ref() {
            if let Some(ref err) = pending.failed_error {
                flush_err = Some(err.clone());
                break;
            }
            if pending
                .expected_windows
                .iter()
                .all(|w| pending.acked_windows.contains(w))
            {
                break;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let (next_guard, wait_res) = cvar
                .wait_timeout(guard, rem)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            if wait_res.timed_out() {
                break;
            }
        }
        // OT-38.01: Missing acknowledgements (silent/hung window on timeout)
        // MUST be treated as a checkpoint failure rather than silently setting
        // `windows_flushed = true` and restarting blind.
        if let Some(pending) = guard.as_ref() {
            let mut missing: Vec<String> = pending
                .expected_windows
                .iter()
                .filter(|w| !pending.acked_windows.contains(*w))
                .cloned()
                .collect();
            missing.sort();
            if !missing.is_empty() {
                all_windows_acked = false;
                if flush_err.is_none() {
                    flush_err = Some(format!(
                        "window(s) {} did not acknowledge checkpoint flush before timeout",
                        missing.join(", ")
                    ));
                }
            }
        }
        *guard = None;
        drop(guard);

        if let Some(err) = flush_err {
            all_windows_acked = false;
            if !force {
                return Err(format!(
                    "Pre-update checkpoint flush failed ({err}). Restart aborted to protect unsaved work."
                ));
            }
        }
    }

    // Re-snapshot AFTER windows have flushed so newly checkpointed edits and
    // workflow writes are reflected in both the readiness gate and manifest.
    let inv = snapshot_inventory();
    evaluate_restart_gate(&inv, force)?;

    let mut items = inv.items;
    for item in &mut items {
        if item.kind == WorkKind::DetachedPane {
            item.checkpointed = true;
        }
    }

    let manifest = CheckpointManifest {
        from_version: from_version.to_string(),
        to_version: to_version.to_string(),
        captured_at: inv.captured_at,
        forced: force,
        items,
        detached_panes: inv.detached_panes,
        windows_flushed: all_windows_acked,
    };
    save_checkpoint(updates_dir, &manifest)?;
    Ok(manifest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    WorkflowWrite,
    UnsavedDraft,
    ActiveBuild,
    ActiveRun,
    DetachedPane,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkDisposition {
    /// Can be cleanly checkpointed before restart and resumed afterward.
    Checkpointable,
    /// Write in flight that would lose or corrupt state on a blind restart.
    UncheckpointedWrite,
    /// Daemon/PTY work that survives restart or is already accounted for.
    KeepRunning,
}

/// One active task accounted for in the pre-update readiness inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveWorkItem {
    pub id: String,
    pub kind: WorkKind,
    pub label: String,
    pub disposition: WorkDisposition,
    #[serde(default)]
    pub checkpointed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ActiveWorkItem {
    pub fn is_blocking(&self) -> bool {
        self.disposition == WorkDisposition::UncheckpointedWrite && !self.checkpointed
    }
}

/// Structured pre-update readiness snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessInventory {
    pub items: Vec<ActiveWorkItem>,
    pub detached_panes: Vec<String>,
    pub blocking_count: usize,
    pub safe_to_restart: bool,
    pub captured_at: i64,
}

/// Persisted pre-update checkpoint record written atomically before handover to
/// `finish.sh` so the upgraded app accounts for every active task afterward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointManifest {
    pub from_version: String,
    pub to_version: String,
    pub captured_at: i64,
    pub forced: bool,
    pub items: Vec<ActiveWorkItem>,
    pub detached_panes: Vec<String>,
    pub windows_flushed: bool,
}

static WORK_ITEMS: LazyLock<Mutex<BTreeMap<String, ActiveWorkItem>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Register or update an active task in the pre-update readiness tracker.
pub fn register_work(item: ActiveWorkItem) {
    let mut map = WORK_ITEMS.lock().unwrap_or_else(|e| e.into_inner());
    map.insert(item.id.clone(), item);
}

/// Mark a tracked task as cleanly checkpointed/flushed.
pub fn mark_checkpointed(id: &str) -> bool {
    let mut map = WORK_ITEMS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(item) = map.get_mut(id) {
        item.checkpointed = true;
        true
    } else {
        false
    }
}

/// Remove a completed/aborted task from the readiness tracker.
pub fn clear_work(id: &str) -> bool {
    WORK_ITEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id)
        .is_some()
}

/// Build a structured [`ReadinessInventory`] from tracked tasks plus currently
/// detached panes.
pub fn build_inventory(
    tracked: &[ActiveWorkItem],
    detached_panes: Vec<String>,
    captured_at: i64,
) -> ReadinessInventory {
    let mut items = tracked.to_vec();
    for host in &detached_panes {
        let pane_id = format!("detached-pane:{host}");
        if !items.iter().any(|it| it.id == pane_id) {
            items.push(ActiveWorkItem {
                id: pane_id,
                kind: WorkKind::DetachedPane,
                label: format!("Detached pane ({host})"),
                disposition: WorkDisposition::Checkpointable,
                checkpointed: false,
                detail: Some("Host geometry is snapshotted before restart".into()),
            });
        }
    }
    let blocking_count = items.iter().filter(|it| it.is_blocking()).count();
    ReadinessInventory {
        items,
        detached_panes,
        blocking_count,
        safe_to_restart: blocking_count == 0,
        captured_at,
    }
}

/// Snapshot the live desktop readiness inventory (tracked work + detached panes).
pub fn snapshot_inventory() -> ReadinessInventory {
    let tracked: Vec<ActiveWorkItem> = WORK_ITEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    let detached = crate::panes::active_detached_panes();
    build_inventory(&tracked, detached, now_secs())
}

/// Gate a restart against the readiness inventory. Blocks blind restart while
/// uncheckpointed writes are in flight unless `force` is true.
pub fn evaluate_restart_gate(inv: &ReadinessInventory, force: bool) -> Result<(), String> {
    if force || inv.safe_to_restart {
        return Ok(());
    }
    let blockers: Vec<&str> = inv
        .items
        .iter()
        .filter(|it| it.is_blocking())
        .map(|it| it.label.as_str())
        .collect();
    let list = blockers.join(", ");
    let n = blockers.len();
    Err(format!(
        "Cannot restart safely while {n} uncheckpointed {} in flight ({list}). Checkpoint or wait for completion, or force the restart.",
        if n == 1 { "write is" } else { "writes are" }
    ))
}

fn checkpoint_path(updates_dir: &Path) -> PathBuf {
    updates_dir.join(CHECKPOINT_FILE)
}

pub fn save_checkpoint(updates_dir: &Path, manifest: &CheckpointManifest) -> Result<(), String> {
    let path = checkpoint_path(updates_dir);
    crate::fs_atomic::write_atomic_json_pretty(&path, manifest, Some(0o600))
        .map_err(|e| format!("could not save pre-update checkpoint: {e}"))
}

pub fn read_checkpoint(updates_dir: &Path) -> Option<CheckpointManifest> {
    let bytes = std::fs::read(checkpoint_path(updates_dir)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn clear_checkpoint(updates_dir: &Path) {
    let _ = std::fs::remove_file(checkpoint_path(updates_dir));
}

/// Request a clean flush/checkpoint across all open windows, wait for their
/// checkpoint acknowledgement (aborting on flush failure unless forced),
/// snapshot desktop window placements, enforce the restart readiness gate, and
/// persist a [`CheckpointManifest`] so every active task is accounted for
/// after restart (OT-38.01).
pub fn prepare_restart_checkpoint(
    app: &AppHandle,
    updates_dir: &Path,
    from_version: &str,
    to_version: &str,
    force: bool,
) -> Result<CheckpointManifest, String> {
    let target_windows: Vec<String> = app
        .windows()
        .keys()
        .filter(|label| crate::windows::is_app_window(label))
        .cloned()
        .collect();
    let captured_at = now_secs();
    let manifest = coordinate_restart_checkpoint(
        target_windows,
        |request_id, windows| {
            let payload = serde_json::json!({
                "request_id": request_id,
                "from": from_version,
                "to": to_version,
                "forced": force,
                "captured_at": captured_at,
            });
            for label in windows {
                let _ = app.emit_to(label.clone(), CHECKPOINT_REQUEST_EVENT, &payload);
            }
        },
        updates_dir,
        from_version,
        to_version,
        force,
        CHECKPOINT_WAIT_TIMEOUT,
    )?;

    // Flush window geometry synchronously before quitting into the finisher.
    crate::windows::snapshot_all(app);
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::testkit::temp_dir;

    static CHECKPOINT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn blocks_blind_restart_during_uncheckpointed_workflow_write_and_draft_until_checkpointed_or_forced(
    ) {
        let items = vec![
            ActiveWorkItem {
                id: "wf-1".into(),
                kind: WorkKind::WorkflowWrite,
                label: "workflow write: deploy-pipeline".into(),
                disposition: WorkDisposition::UncheckpointedWrite,
                checkpointed: false,
                detail: Some("writing node output".into()),
            },
            ActiveWorkItem {
                id: "edit-1".into(),
                kind: WorkKind::UnsavedDraft,
                label: "unsaved draft: main.rs".into(),
                disposition: WorkDisposition::UncheckpointedWrite,
                checkpointed: false,
                detail: None,
            },
            ActiveWorkItem {
                id: "build-1".into(),
                kind: WorkKind::ActiveBuild,
                label: "cargo build".into(),
                disposition: WorkDisposition::KeepRunning,
                checkpointed: false,
                detail: None,
            },
        ];

        let inv = build_inventory(&items, vec!["main".into()], 1000);
        assert!(!inv.safe_to_restart);
        assert_eq!(inv.blocking_count, 2);
        assert_eq!(inv.detached_panes, vec!["main"]);
        assert!(inv.items.iter().any(|it| it.kind == WorkKind::DetachedPane));

        // Blind restart is blocked with both uncheckpointed writers named.
        let err = evaluate_restart_gate(&inv, false).unwrap_err();
        assert!(err.contains("2 uncheckpointed writes"), "{err}");
        assert!(err.contains("workflow write: deploy-pipeline"), "{err}");
        assert!(err.contains("unsaved draft: main.rs"), "{err}");

        // Forced restart explicitly overrides the block.
        assert!(evaluate_restart_gate(&inv, true).is_ok());

        // Once both writes are checkpointed, safe restart opens even while the
        // KeepRunning build is active.
        let mut checkpointed = items;
        checkpointed[0].checkpointed = true;
        checkpointed[1].checkpointed = true;
        let safe_inv = build_inventory(&checkpointed, vec!["main".into()], 1001);
        assert!(safe_inv.safe_to_restart);
        assert_eq!(safe_inv.blocking_count, 0);
        assert!(evaluate_restart_gate(&safe_inv, false).is_ok());
    }

    #[test]
    fn checkpoint_manifest_round_trips_and_accounts_for_tasks_after_restart() {
        let dir = temp_dir("readiness-ckpt");
        let manifest = CheckpointManifest {
            from_version: "0.8.5".into(),
            to_version: "0.8.6".into(),
            captured_at: 1_700_000_000,
            forced: false,
            items: vec![
                ActiveWorkItem {
                    id: "wf-1".into(),
                    kind: WorkKind::WorkflowWrite,
                    label: "workflow write".into(),
                    disposition: WorkDisposition::UncheckpointedWrite,
                    checkpointed: true,
                    detail: None,
                },
                ActiveWorkItem {
                    id: "build-1".into(),
                    kind: WorkKind::ActiveBuild,
                    label: "build".into(),
                    disposition: WorkDisposition::KeepRunning,
                    checkpointed: false,
                    detail: None,
                },
            ],
            detached_panes: vec!["main".into()],
            windows_flushed: true,
        };
        save_checkpoint(&dir, &manifest).unwrap();
        let loaded = read_checkpoint(&dir).expect("checkpoint should persist across restart");
        assert_eq!(loaded, manifest);
        clear_checkpoint(&dir);
        assert!(read_checkpoint(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waits_for_checkpoint_flush_and_aborts_when_flush_fails() {
        let _guard = CHECKPOINT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("readiness-flush");
        let edit_id = format!("test-edit-{}", std::process::id());
        let wf_id = format!("test-wf-{}", std::process::id());
        let build_id = format!("test-build-{}", std::process::id());

        register_work(ActiveWorkItem {
            id: edit_id.clone(),
            kind: WorkKind::UnsavedDraft,
            label: "unsaved edit: app.ts".into(),
            disposition: WorkDisposition::UncheckpointedWrite,
            checkpointed: false,
            detail: None,
        });
        register_work(ActiveWorkItem {
            id: wf_id.clone(),
            kind: WorkKind::WorkflowWrite,
            label: "workflow write: release".into(),
            disposition: WorkDisposition::UncheckpointedWrite,
            checkpointed: false,
            detail: None,
        });
        register_work(ActiveWorkItem {
            id: build_id.clone(),
            kind: WorkKind::ActiveBuild,
            label: "cargo build".into(),
            disposition: WorkDisposition::KeepRunning,
            checkpointed: false,
            detail: None,
        });

        // 1. Failed flush must abort handover and leave no persisted manifest.
        let fail_res = coordinate_restart_checkpoint(
            vec!["main".into()],
            |req_id, _| {
                let id = req_id.to_string();
                std::thread::spawn(move || {
                    acknowledge_checkpoint(
                        &id,
                        "main",
                        false,
                        Some("disk full writing draft".into()),
                        vec![],
                    );
                });
            },
            &dir,
            "0.8.5",
            "0.8.6",
            false,
            Duration::from_secs(2),
        );
        let err = fail_res.unwrap_err();
        assert!(err.contains("disk full writing draft"), "{err}");
        assert!(read_checkpoint(&dir).is_none());

        // 2. Successful flush checkpoints both edit + workflow write and persists all 3 tasks.
        let e_id = edit_id.clone();
        let w_id = wf_id.clone();
        let ok_manifest = coordinate_restart_checkpoint(
            vec!["main".into()],
            |req_id, _| {
                let id = req_id.to_string();
                let ids = vec![e_id.clone(), w_id.clone()];
                std::thread::spawn(move || {
                    acknowledge_checkpoint(&id, "main", true, None, ids);
                });
            },
            &dir,
            "0.8.5",
            "0.8.6",
            false,
            Duration::from_secs(2),
        )
        .expect("checkpoint should succeed once window flushes");

        assert!(ok_manifest
            .items
            .iter()
            .any(|i| i.id == edit_id && i.checkpointed));
        assert!(ok_manifest
            .items
            .iter()
            .any(|i| i.id == wf_id && i.checkpointed));
        assert!(ok_manifest.items.iter().any(|i| i.id == build_id));
        assert_eq!(read_checkpoint(&dir), Some(ok_manifest));

        clear_work(&edit_id);
        clear_work(&wf_id);
        clear_work(&build_id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn silent_window_timeout_aborts_normal_restart_instead_of_setting_windows_flushed_ot38_01() {
        let _guard = CHECKPOINT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("silent-window-timeout");
        // No window acknowledges the checkpoint request; timeout MUST abort normal restart.
        let res = coordinate_restart_checkpoint(
            vec!["main".into()],
            |_req_id, _windows| {
                // Intentionally silent: window never calls acknowledge_checkpoint.
            },
            &dir,
            "0.8.5",
            "0.8.6",
            false,
            Duration::from_millis(60),
        );
        let err = res.expect_err("silent window must abort normal restart");
        assert!(
            err.contains("did not acknowledge") && err.contains("main"),
            "{err}"
        );
        assert!(
            read_checkpoint(&dir).is_none(),
            "aborted restart must not persist a flushed checkpoint"
        );

        // Even under force=true, windows_flushed MUST be false when the window did not ack.
        let forced = coordinate_restart_checkpoint(
            vec!["main".into()],
            |_req_id, _windows| {},
            &dir,
            "0.8.5",
            "0.8.6",
            true,
            Duration::from_millis(40),
        )
        .expect("forced restart still records manifest");
        assert!(!forced.windows_flushed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
