//! Stop, then Stop again: a program that ignores SIGTERM keeps running through the
//! first Stop (its grace period) and is killed, with its whole process group, by the
//! second; a forced Stop (the second press of Restart) kills at once. Plus the
//! Services list (`GET /ide/runs`) and its change signal.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::domain::User;
use tokio::sync::{broadcast, watch};

use super::runner::{execute_run_task, finish_run, ActiveRunHandle, RunStateInner};
use super::runner_proc::stop_child_process_group;
use super::tests_runs::{local_run_handle, pid_alive, sh_run_config};
use super::EnvironmentManager;
use crate::target::TargetManager;
use crate::types::{IdeRunStatus, IdeRunnerKind, IdeTargetSpec};

/// Ignores SIGTERM (as its `sleep` child does: an ignored signal is inherited) and
/// writes the child's pid to `pid_file`.
fn term_ignoring_script(pid_file: &std::path::Path) -> String {
    format!(
        "trap '' TERM; sleep 60 & echo $! > '{}'; wait",
        pid_file.display()
    )
}

async fn read_pid(pid_file: &std::path::Path) -> u32 {
    for _ in 0..200 {
        if let Some(pid) = std::fs::read_to_string(pid_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the program never started");
}

async fn gone_within(pid: u32, bound: Duration) -> bool {
    let until = Instant::now() + bound;
    while Instant::now() < until {
        if !pid_alive(pid).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// Starts the TERM-ignoring program as a run; returns its task and its child's pid.
async fn start_term_ignoring_run(
    id: &str,
    dir: &std::path::Path,
) -> (Arc<ActiveRunHandle>, tokio::task::JoinHandle<()>, u32) {
    let pid_file = dir.join(format!("{id}.pid"));
    let (runs, handle, stop_rx) = local_run_handle(id);
    let cfg = sh_run_config(&term_ignoring_script(&pid_file), None);
    let target = IdeTargetSpec::local(dir.to_string_lossy().into_owned());
    let h = Arc::clone(&handle);
    let task = tokio::spawn(async move {
        execute_run_task(
            runs,
            h,
            TargetManager::new(),
            target,
            None,
            vec![(cfg, BTreeMap::new())],
            None,
            stop_rx,
        )
        .await;
    });
    let pid = read_pid(&pid_file).await;
    (handle, task, pid)
}

#[tokio::test]
#[cfg(unix)]
async fn first_stop_waits_for_a_term_ignoring_program_and_the_second_kills_its_group() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, task, child) = start_term_ignoring_run("run_grace", tmp.path()).await;

    let first = handle.stop(false);
    assert_eq!(first.status, IdeRunStatus::Running);
    assert!(first.stopping, "the first Stop reports stopping");
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        !task.is_finished(),
        "the first Stop killed without a grace period"
    );
    assert!(
        pid_alive(child).await,
        "SIGTERM-ignoring child died on the first Stop"
    );
    assert!(handle.snapshot().stopping);

    let pressed = Instant::now();
    handle.stop(false);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("the second Stop did not kill within 2 s")
        .unwrap();
    assert!(pressed.elapsed() < Duration::from_secs(2));
    assert!(
        gone_within(child, Duration::from_secs(1)).await,
        "child {child} of the process group survived the kill"
    );
    let snap = handle.snapshot();
    assert_eq!(snap.status, IdeRunStatus::Stopped);
    assert!(!snap.stopping);
    assert!(snap.output.iter().any(|l| l == "[Killed by user]"));
}

/// Restart pressed twice: the forced Stop kills the old program at once (no grace),
/// and the new run starts with the old one's group already gone.
#[tokio::test]
#[cfg(unix)]
async fn forced_stop_kills_at_once_so_a_restart_never_overlaps_the_old_program() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, task, old_child) = start_term_ignoring_run("run_restart_a", tmp.path()).await;

    handle.stop(false);
    let pressed = Instant::now();
    handle.stop(true);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("a forced Stop waited for the grace period")
        .unwrap();
    assert!(pressed.elapsed() < Duration::from_secs(2));
    assert!(gone_within(old_child, Duration::from_secs(1)).await);

    let (again, task, new_child) = start_term_ignoring_run("run_restart_b", tmp.path()).await;
    assert_ne!(new_child, old_child);
    assert!(
        !pid_alive(old_child).await,
        "the old program outlived the restart"
    );
    again.stop(true);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    assert!(gone_within(new_child, Duration::from_secs(1)).await);
}

#[tokio::test]
#[cfg(unix)]
async fn a_forced_first_stop_never_sends_the_grace_period() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, task, child) = start_term_ignoring_run("run_force", tmp.path()).await;
    let snap = handle.stop(true);
    assert!(snap.stopping);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("a forced Stop waited")
        .unwrap();
    assert!(gone_within(child, Duration::from_secs(1)).await);
    // A Stop after the end changes nothing.
    assert_eq!(handle.stop(false).status, IdeRunStatus::Stopped);
}

/// Nobody presses Stop again: the grace period ends and the group is killed.
#[tokio::test]
#[cfg(unix)]
async fn the_group_is_killed_when_the_grace_period_ends() {
    let mut child = tokio::process::Command::new("/bin/sh")
        .args(["-c", "trap '' TERM; sleep 60 & wait"])
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = child.id();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_tx, mut rx) = watch::channel(true);
    let started = Instant::now();
    tokio::time::timeout(
        Duration::from_secs(3),
        stop_child_process_group(
            &mut child,
            pid,
            true,
            || false,
            &mut rx,
            Duration::from_millis(400),
        ),
    )
    .await
    .expect("the grace period never ended");
    assert!(
        started.elapsed() >= Duration::from_millis(400),
        "killed before the grace ended"
    );
    assert!(gone_within(pid.unwrap(), Duration::from_secs(1)).await);
}

fn user(id: &str) -> User {
    User {
        id: id.into(),
        username: id.into(),
        display_name: id.into(),
        is_root: false,
        disabled: false,
        created_at: chrono::Utc::now(),
    }
}

fn listed_run(
    mgr: &EnvironmentManager,
    seq: u64,
    owner: &str,
    project: &str,
    config: Option<&str>,
) -> Arc<ActiveRunHandle> {
    let id = format!("run_{seq}");
    let mut state = RunStateInner::new(
        id.clone(),
        id.clone(),
        IdeRunnerKind::GoRun,
        "2026-01-01T00:00:00Z".into(),
    );
    state.project_key = project.into();
    state.config_id = config.map(Into::into);
    state.changes = Some(mgr.run_changes.clone());
    let handle = Arc::new(ActiveRunHandle {
        security_audit: None,
        seq,
        owner_user_id: owner.into(),
        state: Mutex::new(state),
        stop_tx: watch::channel(false).0,
        events_tx: broadcast::channel(4).0,
    });
    mgr.runs.insert(id, Arc::clone(&handle));
    handle
}

#[tokio::test]
async fn services_list_is_the_callers_runs_of_the_project_newest_first_and_signals_changes() {
    let mgr = EnvironmentManager::new(std::env::temp_dir().join("otto-ide-services-test"));
    let a1 = listed_run(&mgr, 1, "alice", "local:/shop", Some("rc_api"));
    let _a2 = listed_run(&mgr, 2, "alice", "local:/shop", None);
    let _other_project = listed_run(&mgr, 3, "alice", "local:/blog", Some("rc_web"));
    let _other_user = listed_run(&mgr, 4, "bob", "local:/shop", Some("rc_api"));

    let list = mgr.list_runs_for_user(&user("alice"), "local:/shop");
    let ids: Vec<&str> = list.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["run_2", "run_1"]);
    assert_eq!(list[1].config_id.as_deref(), Some("rc_api"));
    assert!(list
        .iter()
        .all(|r| r.output.is_empty() && r.tests.is_empty()));
    assert!(mgr
        .list_runs_for_user(&user("carol"), "local:/shop")
        .is_empty());

    let mut rx = mgr.subscribe_run_changes();
    a1.stop(false);
    rx.try_recv().expect("Stop signals the change");
    assert!(mgr.list_runs_for_user(&user("alice"), "local:/shop")[1].stopping);
    finish_run(&a1, IdeRunStatus::Stopped, None, Duration::ZERO, None);
    rx.try_recv().expect("the end signals the change");
    let ended = &mgr.list_runs_for_user(&user("alice"), "local:/shop")[1];
    assert_eq!(
        (ended.status, ended.stopping),
        (IdeRunStatus::Stopped, false)
    );
}
