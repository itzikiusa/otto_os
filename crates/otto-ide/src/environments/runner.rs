//! Background Test & Run execution state, SSE broadcast, and task runner (`execute_run_task`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use dashmap::DashMap;
use tokio::sync::{broadcast, watch};

use crate::target::TargetManager;
use crate::types::{
    IdeCoverageReport, IdeRunConfig, IdeRunState, IdeRunStatus, IdeRunnerKind, IdeSshSpec,
    IdeTargetKind, IdeTargetSpec, IdeTestCaseStatus,
};

use super::coverage;

use super::runner_cmd::runner_kotest;
pub(super) use super::runner_cmd::{
    apply_runtime_profile_and_module_venv, build_runner_command, compile_go_run_step,
    compile_java_main_step, has_manual_classpath, is_default_go_command, resolve_jvm_build_dir,
    resolve_run_cwd,
};
use super::runner_parsers::{collect_junit_xml_results, IncrementalTestTracker};
use super::runner_proc::{
    cleanup_remaining_process_group, run_remote_before_launch, spawn_run_child,
    stop_child_process_group, ChildProcessGroupGuard, STOP_GRACE,
};
use super::runner_steps::{
    run_local_before_launch, unless_stopped, StepOutcome, BEFORE_LAUNCH_TIMEOUT,
};
use crate::line_reader::{spawn_line_drain, MAX_OUTPUT_LINE_BYTES};

pub(super) const MAX_FINISHED_RUNS: usize = 8;
pub(super) const MAX_RUN_OUTPUT_LINES: usize = 2_000;
pub(super) const MAX_RUN_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_FINISHED_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_SINGLE_LINE_BYTES: usize = 16 * 1024;

pub(super) fn evict_finished_runs(runs: &DashMap<String, Arc<ActiveRunHandle>>) {
    let mut finished: Vec<(String, String, u64)> = runs
        .iter()
        .filter_map(|e| {
            let (started_at, seq) = e.value().finished_sort_key()?;
            Some((e.key().clone(), started_at, seq))
        })
        .collect();
    if finished.len() <= MAX_FINISHED_RUNS {
        return;
    }
    finished.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)));
    let evict_count = finished.len() - MAX_FINISHED_RUNS;
    for (id, _, _) in finished.into_iter().take(evict_count) {
        runs.remove(&id);
    }
}

pub(super) struct RunStateInner {
    id: String,
    title: String,
    runner: IdeRunnerKind,
    pub(super) status: IdeRunStatus,
    exit_code: Option<i32>,
    started_at: String,
    duration_ms: Option<u64>,
    output_seq: u64,
    output_bytes: usize,
    output: VecDeque<String>,
    parser: IncrementalTestTracker,
    pub(super) active_local_pid: Option<u32>,
    /// A coalesced output snapshot is scheduled for the run's watchers.
    flush_pending: bool,
    /// The "Run with Coverage" report, once a step wrote one.
    coverage: Option<Arc<IdeCoverageReport>>,
    /// Broadcast channel for sequence-based delta events (`?deltas=1`).
    delta_events_tx: broadcast::Sender<Arc<IdeRunState>>,
    last_delta_output_seq: u64,
    last_delta_tests_seq: u64,
    last_delta_tests_len: usize,
    /// The configuration the run started from and its project: the Services list.
    pub(super) config_id: Option<String>,
    pub(super) project_key: String,
    /// Stop sent SIGTERM; `kill_requested`: a second Stop (or a forced one) kills now.
    stopping: bool,
    pub(super) kill_requested: bool,
    /// Wakes `GET /ide/runs/events` when the run starts stopping or ends.
    pub(super) changes: Option<broadcast::Sender<()>>,
}

impl RunStateInner {
    pub(super) fn new(
        id: String,
        title: String,
        runner: IdeRunnerKind,
        started_at: String,
    ) -> Self {
        let (delta_events_tx, _) = broadcast::channel(128);
        Self {
            id,
            title,
            runner,
            status: IdeRunStatus::Running,
            exit_code: None,
            started_at,
            duration_ms: None,
            output_seq: 0,
            output_bytes: 0,
            output: VecDeque::new(),
            parser: IncrementalTestTracker::default(),
            active_local_pid: None,
            flush_pending: false,
            coverage: None,
            delta_events_tx,
            last_delta_output_seq: 0,
            last_delta_tests_seq: 0,
            last_delta_tests_len: 0,
            config_id: None,
            project_key: String::new(),
            stopping: false,
            kill_requested: false,
            changes: None,
        }
    }

    fn notify_changed(&self) {
        if let Some(tx) = &self.changes {
            let _ = tx.send(());
        }
    }

    fn push_line(&mut self, mut line: String) {
        if line.len() > MAX_SINGLE_LINE_BYTES {
            let mut cut = MAX_SINGLE_LINE_BYTES;
            while cut > 0 && !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
            line.push_str("... [truncated]");
        }
        self.output_seq = self.output_seq.saturating_add(1);
        self.parser.ingest_line(self.runner, &line);

        let line_bytes = line.len();
        while self.output.len() >= MAX_RUN_OUTPUT_LINES
            || (self.output_bytes + line_bytes > MAX_RUN_OUTPUT_BYTES && !self.output.is_empty())
        {
            if let Some(removed) = self.output.pop_front() {
                self.output_bytes = self.output_bytes.saturating_sub(removed.len());
            }
        }
        self.output_bytes += line_bytes;
        self.output.push_back(line);
    }

    fn compact_on_finish(&mut self) {
        while self.output_bytes > MAX_FINISHED_OUTPUT_BYTES && self.output.len() > 1 {
            if let Some(removed) = self.output.pop_front() {
                self.output_bytes = self.output_bytes.saturating_sub(removed.len());
            }
        }
        self.output.shrink_to_fit();
        self.parser.compact_on_finish();
    }

    #[cfg(test)]
    pub(super) fn output_bytes(&self) -> usize {
        self.output_bytes
    }

    fn to_snapshot(&self, tail_lines: Option<usize>) -> IdeRunState {
        let output: Vec<String> = match tail_lines {
            Some(0) => Vec::new(),
            Some(n) if n < self.output.len() => {
                let skip = self.output.len() - n;
                self.output.iter().skip(skip).cloned().collect()
            }
            _ => self.output.iter().cloned().collect(),
        };
        let output_from_seq = if output.is_empty() {
            None
        } else {
            Some(
                self.output_seq
                    .saturating_sub(output.len() as u64)
                    .saturating_add(1),
            )
        };
        IdeRunState {
            id: self.id.clone(),
            title: self.title.clone(),
            runner: self.runner,
            status: self.status,
            exit_code: self.exit_code,
            started_at: self.started_at.clone(),
            duration_ms: self.duration_ms,
            output_seq: self.output_seq,
            output_from_seq,
            output_delta: false,
            output,
            tests_seq: self.parser.results_seq,
            tests_delta: false,
            tests_omitted: false,
            tests: self.parser.results.clone(),
            // The console's percentage when no report file was read (SSH, c8, a Vitest
            // npm script without lcov).
            coverage_pct: self
                .coverage
                .as_ref()
                .map(|c| c.pct)
                .or(self.parser.coverage_pct),
            coverage_summary: match self.coverage.as_deref() {
                Some(c) => Some(coverage::summary(c)),
                None => self.parser.coverage_summary.clone(),
            },
            coverage_report: self.coverage.is_some(),
            config_id: self.config_id.clone(),
            stopping: self.stopping,
        }
    }

    fn take_delta_snapshot(&mut self) -> IdeRunState {
        let new_lines = self.output_seq.saturating_sub(self.last_delta_output_seq) as usize;
        let (output, output_from_seq, output_delta) = if new_lines == 0 {
            (Vec::new(), None, true)
        } else if new_lines <= self.output.len() {
            let skip = self.output.len() - new_lines;
            let lines: Vec<String> = self.output.iter().skip(skip).cloned().collect();
            let from = self.last_delta_output_seq.saturating_add(1);
            (lines, Some(from), true)
        } else {
            let lines: Vec<String> = self.output.iter().cloned().collect();
            let from = self
                .output_seq
                .saturating_sub(lines.len() as u64)
                .saturating_add(1);
            (lines, Some(from), false)
        };
        self.last_delta_output_seq = self.output_seq;

        let dirty_from = self.parser.take_dirty_from();
        let (tests, tests_delta, tests_omitted) =
            if self.parser.results_seq == self.last_delta_tests_seq {
                (Vec::new(), false, true)
            } else if dirty_from.is_some_and(|idx| idx >= self.last_delta_tests_len)
                && self.last_delta_tests_len <= self.parser.results.len()
            {
                (
                    self.parser.results[self.last_delta_tests_len..].to_vec(),
                    true,
                    false,
                )
            } else {
                (self.parser.results.clone(), false, false)
            };
        self.last_delta_tests_seq = self.parser.results_seq;
        self.last_delta_tests_len = self.parser.results.len();

        IdeRunState {
            id: self.id.clone(),
            title: self.title.clone(),
            runner: self.runner,
            status: self.status,
            exit_code: self.exit_code,
            started_at: self.started_at.clone(),
            duration_ms: self.duration_ms,
            output_seq: self.output_seq,
            output_from_seq,
            output_delta,
            output,
            tests_seq: self.parser.results_seq,
            tests_delta,
            tests_omitted,
            tests,
            coverage_pct: self
                .coverage
                .as_ref()
                .map(|c| c.pct)
                .or(self.parser.coverage_pct),
            coverage_summary: match self.coverage.as_deref() {
                Some(c) => Some(coverage::summary(c)),
                None => self.parser.coverage_summary.clone(),
            },
            coverage_report: self.coverage.is_some(),
            config_id: self.config_id.clone(),
            stopping: self.stopping,
        }
    }
}

pub(super) struct ActiveRunHandle {
    pub(super) seq: u64,
    pub(super) owner_user_id: String,
    pub(super) security_audit: Option<(String, String, String)>,
    pub(super) state: Mutex<RunStateInner>,
    pub(super) stop_tx: watch::Sender<bool>,
    pub(super) events_tx: broadcast::Sender<IdeRunState>,
}

impl ActiveRunHandle {
    pub(super) fn snapshot(&self) -> IdeRunState {
        self.snapshot_with_tail(None)
    }

    pub(super) fn snapshot_with_tail(&self, tail_lines: Option<usize>) -> IdeRunState {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .to_snapshot(tail_lines)
    }

    /// The run as the Services list shows it (no output, no tests) if it belongs to
    /// `project_key`.
    pub(super) fn summary_in(&self, project_key: &str) -> Option<IdeRunState> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (guard.project_key == project_key).then(|| IdeRunState {
            tests: Vec::new(),
            ..guard.to_snapshot(Some(0))
        })
    }

    pub(super) fn run_id(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .id
            .clone()
    }

    pub(super) fn coverage(&self) -> Option<Arc<IdeCoverageReport>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .coverage
            .clone()
    }

    /// Keep a step's coverage report (merged into an earlier step's).
    pub(super) fn set_coverage(&self, report: IdeCoverageReport) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let merged = match guard.coverage.as_deref() {
            Some(prev) => coverage::merge_reports(prev, report),
            None => report,
        };
        guard.coverage = Some(Arc::new(merged));
    }

    pub(super) fn finished_sort_key(&self) -> Option<(String, u64)> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.status == IdeRunStatus::Running {
            None
        } else {
            Some((guard.started_at.clone(), self.seq))
        }
    }

    pub(super) fn subscribe_deltas(
        &self,
        tail_lines: Option<usize>,
    ) -> (IdeRunState, broadcast::Receiver<Arc<IdeRunState>>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let first_subscriber = guard.delta_events_tx.receiver_count() == 0;
        let rx = guard.delta_events_tx.subscribe();
        let snap = guard.to_snapshot(tail_lines);
        if first_subscriber {
            guard.last_delta_output_seq = guard.output_seq;
            guard.last_delta_tests_seq = guard.parser.results_seq;
            guard.last_delta_tests_len = guard.parser.results.len();
            let _ = guard.parser.take_dirty_from();
        }
        (snap, rx)
    }

    /// Stop: the program gets SIGTERM and [`STOP_GRACE`] to exit. `force`, or Stop
    /// again while it is stopping, kills its process group at once.
    pub(super) fn stop(&self, force: bool) -> IdeRunState {
        let (snap, delta_opt) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.status == IdeRunStatus::Running && !guard.kill_requested {
                if force || guard.stopping {
                    guard.kill_requested = true;
                    guard.push_line("[Killed by user]".into());
                } else {
                    guard.push_line("[Stopping: Stop again to kill]".into());
                }
                guard.stopping = true;
                guard.notify_changed();
            }
            // Sent under the lock: the runner reads `kill_requested` when this wakes it.
            let _ = self.stop_tx.send(true);
            let snap = guard.to_snapshot(None);
            let delta = (guard.delta_events_tx.receiver_count() > 0).then(|| {
                (
                    guard.delta_events_tx.clone(),
                    Arc::new(guard.take_delta_snapshot()),
                )
            });
            (snap, delta)
        };
        if self.events_tx.receiver_count() > 0 {
            let _ = self.events_tx.send(snap.clone());
        }
        if let Some((tx, delta)) = delta_opt {
            let _ = tx.send(delta);
        }
        snap
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_run_task(
    runs: Arc<DashMap<String, Arc<ActiveRunHandle>>>,
    handle: Arc<ActiveRunHandle>,
    targets: TargetManager,
    target: IdeTargetSpec,
    ssh: Option<IdeSshSpec>,
    steps: Vec<(IdeRunConfig, BTreeMap<String, String>)>,
    netbridge: Option<Arc<crate::netbridge::NetBridgeLease>>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let started = Instant::now();
    let run_id = handle.run_id();
    let multi_step = steps.len() > 1;
    let mut last_exit = Some(0);
    let mut last_filter: Option<String> = None;
    let mut kotest_err: Option<String> = None;
    let mut ignore_run_fail = false;
    if let Some(ref nb) = netbridge {
        append_run_line(&handle, nb.summary_banner().await);
    }

    for (idx, (mut cfg, mut env_map)) in steps.into_iter().enumerate() {
        if *stop_rx.borrow() {
            finish_run(
                &handle,
                IdeRunStatus::Stopped,
                None,
                started.elapsed(),
                None,
            );
            evict_finished_runs(&runs);
            return;
        }
        if multi_step {
            append_run_line(
                &handle,
                format!(
                    "── [{}/{}] {} ──",
                    idx + 1,
                    multi_step_label(&cfg),
                    cfg.name
                ),
            );
        }

        let cwd = resolve_run_cwd(&target, cfg.cwd.as_deref());
        let cwd = resolve_jvm_build_dir(&mut cfg, &target, cwd);
        let cwd = if cfg.runner == IdeRunnerKind::Pytest {
            crate::environments::pytest_rootdir(&target, &cwd)
        } else {
            cwd
        };
        // A Go benchmark run (`-bench`) runs no tests on purpose.
        last_filter = cfg.test_filter.clone().filter(|f| {
            is_test_runner(cfg.runner)
                && !f.trim().is_empty()
                && !cfg.args.iter().any(|a| a == "-bench")
        });
        apply_runtime_profile_and_module_venv(&cfg, &target, &cwd, &mut env_map);
        // The SSH Maven / Gradle launchers look for the build wrapper up to the target root.
        if target.kind == IdeTargetKind::Ssh {
            env_map.insert("OTTO_TARGET_ROOT".into(), target.root.clone());
        }
        if let Some(ref nb) = netbridge {
            nb.apply_to_env(&mut env_map);
        }

        if let Some(pre) = cfg
            .before_launch
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            append_run_line(&handle, format!("$ {pre}"));
            let outcome = if target.kind == IdeTargetKind::Local {
                run_local_before_launch(
                    &handle,
                    pre,
                    &cwd,
                    &env_map,
                    &mut stop_rx,
                    BEFORE_LAUNCH_TIMEOUT,
                )
                .await
            } else {
                let remote = run_remote_before_launch(
                    &targets,
                    &target,
                    ssh.as_ref(),
                    &handle.owner_user_id,
                    pre,
                    &cwd,
                    &env_map,
                );
                match unless_stopped(&mut stop_rx, remote).await {
                    None => StepOutcome::Stopped,
                    Some(Ok(())) => StepOutcome::Done(()),
                    Some(Err(err)) => StepOutcome::Failed(err),
                }
            };
            match outcome {
                StepOutcome::Done(()) => {}
                StepOutcome::Failed(err) => {
                    end_run(
                        &runs,
                        &handle,
                        IdeRunStatus::Failed,
                        Some(1),
                        started,
                        Some(err),
                    );
                    return;
                }
                StepOutcome::Stopped => {
                    end_run(&runs, &handle, IdeRunStatus::Stopped, None, started, None);
                    return;
                }
            }
        }

        // Compile steps race Stop: dropping one kills its build's process group.
        let compiled = if target.kind == IdeTargetKind::Local
            && cfg.runner == IdeRunnerKind::JavaMain
            && !has_manual_classpath(&cfg)
        {
            let step = compile_java_main_step(&cfg, &target, &cwd, &env_map, &handle);
            Some(unless_stopped(&mut stop_rx, step).await)
        } else if target.kind == IdeTargetKind::Local
            && cfg.runner == IdeRunnerKind::GoRun
            && is_default_go_command(&cfg)
        {
            let step = compile_go_run_step(&cfg, &target, &cwd, &env_map);
            Some(unless_stopped(&mut stop_rx, step).await)
        } else {
            None
        };
        attach_zig_build_runner(&handle, &mut cfg, &target, ssh.as_ref(), &cwd, &mut env_map).await;

        // SSH C/C++: a source inside a remote CMake / Meson project fails like Debug
        // instead of compiling on its own (BUG-10).
        let cpp_src = cfg
            .target_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("main.cpp");
        if target.kind == IdeTargetKind::Ssh
            && cfg.runner == IdeRunnerKind::CppRun
            && cfg.command.as_deref().is_none_or(|c| c.trim().is_empty())
            && crate::environments::runner_cmd::is_cpp_source_path(cpp_src)
        {
            if let Some(err) = crate::dap::adapters_cpp::remote_cpp_project_error(
                &target,
                ssh.as_ref(),
                cpp_src,
                &cwd,
                &env_map,
            )
            .await
            {
                end_run(
                    &runs,
                    &handle,
                    IdeRunStatus::Failed,
                    Some(1),
                    started,
                    Some(err),
                );
                return;
            }
        }

        let (program, mut args) = match compiled {
            None => build_runner_command(&cfg, target.kind, &cwd, &env_map),
            Some(Some(Ok(built))) => built,
            Some(Some(Err(err))) => {
                end_run(
                    &runs,
                    &handle,
                    IdeRunStatus::Failed,
                    Some(1),
                    started,
                    Some(err),
                );
                return;
            }
            Some(None) => {
                end_run(&runs, &handle, IdeRunStatus::Stopped, None, started, None);
                return;
            }
        };

        if cfg.coverage && target.kind == IdeTargetKind::Local {
            coverage::request_reports(cfg.runner, &mut args, &coverage::report_dir(&run_id));
        }
        ignore_run_fail |= args.iter().any(|a| a == "--ignore-run-fail");
        append_run_line(
            &handle,
            format!("$ {} {}", program, shell_words::join(&args))
                .trim()
                .to_string(),
        );

        let is_local = target.kind == IdeTargetKind::Local;
        let step_started = SystemTime::now();
        let mut child = match spawn_run_child(
            &targets,
            &target,
            ssh.as_ref(),
            &handle.owner_user_id,
            &program,
            &args,
            &cwd,
            &env_map,
        )
        .await
        {
            Ok(c) => c,
            Err(err) => {
                finish_run(
                    &handle,
                    IdeRunStatus::Failed,
                    Some(127),
                    started.elapsed(),
                    Some(err),
                );
                evict_finished_runs(&runs);
                return;
            }
        };
        let pid = child.id();
        if is_local {
            if let Ok(mut guard) = handle.state.lock() {
                guard.active_local_pid = pid;
            }
        }
        let mut pg_guard = ChildProcessGroupGuard {
            pid,
            is_local,
            disarmed: false,
        };
        // Keep remote SSH stdin alive across `child.wait()` (`Child::wait` drops
        // `child.stdin` on first poll, which would trigger our remote EOF-kill watcher).
        let mut ssh_stdin = if is_local { None } else { child.stdin.take() };

        // Lossy, bounded readers drain both pipes to EOF: one invalid UTF-8 byte
        // or an endless line must never close the pipe under the program.
        let stdout_task = child.stdout.take().map(|out| {
            let h = Arc::clone(&handle);
            spawn_line_drain(out, MAX_OUTPUT_LINE_BYTES, move |l| append_run_line(&h, l))
        });
        let stderr_task = child.stderr.take().map(|err| {
            let h = Arc::clone(&handle);
            spawn_line_drain(err, MAX_OUTPUT_LINE_BYTES, move |l| append_run_line(&h, l))
        });

        let wait_res = tokio::select! {
            status = child.wait() => {
                drop(ssh_stdin.take());
                cleanup_remaining_process_group(pid, is_local).await;
                pg_guard.disarmed = true;
                Some(status)
            }
            _ = stop_rx.changed() => {
                drop(ssh_stdin.take());
                let h = Arc::clone(&handle);
                let kill_now = move || h.state.lock().map(|g| g.kill_requested).unwrap_or(true);
                stop_child_process_group(&mut child, pid, is_local, kill_now, &mut stop_rx, STOP_GRACE)
                    .await;
                pg_guard.disarmed = true;
                None
            }
        };
        if let Some(t) = stdout_task {
            let _ = tokio::time::timeout(Duration::from_millis(250), t).await;
        }
        if let Some(t) = stderr_task {
            let _ = tokio::time::timeout(Duration::from_millis(250), t).await;
        }
        if is_local && matches!(wait_res, Some(Ok(_))) {
            kotest_err = adopt_junit_xml_results(&handle, &cfg, &cwd, step_started).await;
            if cfg.coverage {
                coverage::adopt_coverage(
                    &handle,
                    cfg.runner,
                    &args,
                    &cwd,
                    &target.root,
                    step_started,
                )
                .await;
            }
        }

        match wait_res {
            None => {
                let _ = tokio::fs::remove_dir_all(coverage::report_dir(&run_id)).await;
                finish_run(
                    &handle,
                    IdeRunStatus::Stopped,
                    None,
                    started.elapsed(),
                    None,
                );
                evict_finished_runs(&runs);
                return;
            }
            Some(Ok(st)) => {
                let code = st.code().unwrap_or(if st.success() { 0 } else { 1 });
                last_exit = Some(code);
                if !st.success() {
                    finish_run(
                        &handle,
                        IdeRunStatus::Failed,
                        Some(code),
                        started.elapsed(),
                        kotest_err,
                    );
                    evict_finished_runs(&runs);
                    return;
                }
            }
            Some(Err(e)) => {
                finish_run(
                    &handle,
                    IdeRunStatus::Failed,
                    Some(1),
                    started.elapsed(),
                    Some(e.to_string()),
                );
                evict_finished_runs(&runs);
                return;
            }
        }
    }

    // A filtered test run that ran nothing exits 0 but didn't pass, nor did a
    // `cargo llvm-cov --ignore-run-fail` run whose tests failed (it exits 0 to write its report).
    let (ran_nothing, any_failed) = {
        let guard = handle.state.lock().unwrap_or_else(|e| e.into_inner());
        let results = &guard.parser.results;
        let failed = results
            .iter()
            .any(|t| t.status == IdeTestCaseStatus::Failed);
        // The runner already checked the process exit code. Only the last
        // Jest tests summary can disambiguate an empty per-case list.
        let no_cases = results.is_empty()
            && !(guard.runner == IdeRunnerKind::Jest
                && guard
                    .output
                    .iter()
                    .rev()
                    .find_map(|line| line.strip_prefix("Tests:"))
                    .is_some_and(super::runner_parsers::jest_summary_ran_tests));
        (no_cases, failed && ignore_run_fail)
    };
    let no_match = last_filter.filter(|_| ran_nothing);
    let (status, err) = match (kotest_err, no_match) {
        (Some(e), _) => (IdeRunStatus::Failed, Some(e)),
        (None, Some(f)) => (
            IdeRunStatus::Failed,
            Some(format!("No tests matched '{f}'")),
        ),
        (None, None) if any_failed => (IdeRunStatus::Failed, None),
        (None, None) => (IdeRunStatus::Passed, None),
    };
    end_run(&runs, &handle, status, last_exit, started, err);
}

/// BUG2-2 + BUG-35: When running a single named Zig test in a `build.zig` project,
/// attach our patched `--build-runner` + `OTTO_ZIG_TEST_FILTER` so `zig build test`
/// runs only the selected case inside the real module graph (instead of running
/// unrelated failing sibling tests).
async fn attach_zig_build_runner(
    handle: &Arc<ActiveRunHandle>,
    cfg: &mut IdeRunConfig,
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    cwd: &str,
    env_map: &mut BTreeMap<String, String>,
) {
    if cfg.runner == IdeRunnerKind::ZigTest
        && cfg.args.first().map(String::as_str) == Some("build")
        && !cfg.args.iter().any(|a| a == "--build-runner")
    {
        if let Some(filter) = cfg
            .test_filter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let zig_prog = cfg
                .command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("zig")
                .to_string();
            let runner_path = if target.kind == IdeTargetKind::Local {
                let cache_root = crate::go_build_cache::ide_build_cache_root();
                tokio::task::spawn_blocking(move || {
                    crate::dap::adapters_zig::prepare_local_zig_build_runner(&zig_prog, &cache_root)
                })
                .await
                .ok()
                .flatten()
                .map(|p| p.to_string_lossy().into_owned())
            } else {
                crate::dap::adapters_zig::prepare_ssh_zig_build_runner(
                    target, ssh, &zig_prog, cwd, env_map,
                )
                .await
            };
            if let Some(rp) = runner_path {
                env_map.insert("OTTO_ZIG_TEST_FILTER".into(), filter.to_string());
                if let Some(tp) = cfg
                    .target_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    env_map.insert("OTTO_ZIG_TEST_FILE".into(), tp.to_string());
                }
                cfg.args.insert(1, rp);
                cfg.args.insert(1, "--build-runner".into());
            } else if cfg
                .target_path
                .as_deref()
                .is_some_and(|p| p.ends_with(".zig"))
            {
                append_run_line(
                    handle,
                    "otto: selected-test runs inside build.zig need Zig 0.14.x's build runner, which this SDK lacks; falling back to a standalone zig test of the file".into(),
                );
            }
        }
    }
}

fn is_test_runner(runner: IdeRunnerKind) -> bool {
    matches!(
        runner,
        IdeRunnerKind::GoTest
            | IdeRunnerKind::CargoTest
            | IdeRunnerKind::ZigTest
            | IdeRunnerKind::Ctest
            | IdeRunnerKind::DotnetTest
            | IdeRunnerKind::Pytest
            | IdeRunnerKind::Vitest
            | IdeRunnerKind::Jest
            | IdeRunnerKind::Playwright
            | IdeRunnerKind::Karma
            | IdeRunnerKind::Node
            | IdeRunnerKind::JavaJunit
            | IdeRunnerKind::Maven
            | IdeRunnerKind::Gradle
    )
}

/// Maven/Gradle print one row per class (or nothing for passing Gradle tests): use the JUnit
/// XML reports this step wrote, when there are any. A Kotest run then checks that its
/// selection held ([`runner_kotest::check_kotest_results`]); the error says when it did not.
async fn adopt_junit_xml_results(
    handle: &ActiveRunHandle,
    cfg: &IdeRunConfig,
    cwd: &str,
    since: SystemTime,
) -> Option<String> {
    if !matches!(
        cfg.runner,
        IdeRunnerKind::Maven
            | IdeRunnerKind::Gradle
            | IdeRunnerKind::JavaJunit
            | IdeRunnerKind::Kotest
    ) {
        return None;
    }
    let dir = std::path::PathBuf::from(cwd);
    let collected = tokio::task::spawn_blocking(move || collect_junit_xml_results(&dir, since));
    if let Ok(results) = collected.await {
        if !results.is_empty() {
            let mut guard = handle.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.parser.results = results;
            guard.parser.mark_all_dirty();
        }
    }
    if cfg.runner != IdeRunnerKind::Kotest {
        return None;
    }
    let src = match cfg.target_path.as_deref() {
        Some(p) => tokio::fs::read_to_string(p).await.ok(),
        None => None,
    };
    let mut guard = handle.state.lock().unwrap_or_else(|e| e.into_inner());
    let err =
        runner_kotest::check_kotest_results(cfg, cwd, src.as_deref(), &mut guard.parser.results);
    guard.parser.mark_all_dirty();
    err
}

/// Finish the run and trim the finished-run list.
fn end_run(
    runs: &DashMap<String, Arc<ActiveRunHandle>>,
    handle: &ActiveRunHandle,
    status: IdeRunStatus,
    exit_code: Option<i32>,
    started: Instant,
    err_msg: Option<String>,
) {
    finish_run(handle, status, exit_code, started.elapsed(), err_msg);
    evict_finished_runs(runs);
}

fn multi_step_label(cfg: &IdeRunConfig) -> &'static str {
    match cfg.runner {
        IdeRunnerKind::GoBuild
        | IdeRunnerKind::Cmake
        | IdeRunnerKind::Make
        | IdeRunnerKind::Meson => "build",
        _ => "run",
    }
}

/// How long output lines gather before watchers get one snapshot of them: a
/// snapshot carries the 250-line tail and every test result, so one per line
/// would cost O(tail + tests) per line.
const RUN_OUTPUT_COALESCE: Duration = Duration::from_millis(100);

pub(super) fn append_run_line(handle: &Arc<ActiveRunHandle>, line: String) {
    let schedule = {
        let mut guard = handle.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_line(line);
        let due = (handle.events_tx.receiver_count() > 0
            || guard.delta_events_tx.receiver_count() > 0)
            && !guard.flush_pending;
        guard.flush_pending |= due;
        due
    };
    if schedule {
        let h = Arc::clone(handle);
        tokio::spawn(async move {
            tokio::time::sleep(RUN_OUTPUT_COALESCE).await;
            let (full_opt, delta_opt) = {
                let mut guard = h.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.flush_pending = false;
                // A finished or stopped run already sent its final snapshot.
                if guard.status != IdeRunStatus::Running {
                    (None, None)
                } else {
                    let full =
                        (h.events_tx.receiver_count() > 0).then(|| guard.to_snapshot(Some(250)));
                    let delta = (guard.delta_events_tx.receiver_count() > 0).then(|| {
                        (
                            guard.delta_events_tx.clone(),
                            Arc::new(guard.take_delta_snapshot()),
                        )
                    });
                    (full, delta)
                }
            };
            if let Some(snap) = full_opt {
                let _ = h.events_tx.send(snap);
            }
            if let Some((tx, delta)) = delta_opt {
                let _ = tx.send(delta);
            }
        });
    }
}

pub(super) fn finish_run(
    handle: &ActiveRunHandle,
    status: IdeRunStatus,
    exit_code: Option<i32>,
    elapsed: Duration,
    err_msg: Option<String>,
) {
    let (snap_opt, delta_opt) = {
        let mut guard = handle.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(msg) = err_msg {
            tracing::warn!(run_id = %guard.id, error = %msg, "IDE run failed");
            guard.push_line(format!("ERROR: {msg}"));
        }
        if guard.status != IdeRunStatus::Stopped {
            guard.status = status;
        }
        guard.exit_code = exit_code;
        guard.duration_ms = Some(elapsed.as_millis() as u64);
        guard.active_local_pid = None;
        guard.stopping = false;
        guard.notify_changed();
        guard.compact_on_finish();
        let full = (handle.events_tx.receiver_count() > 0).then(|| guard.to_snapshot(Some(500)));
        let delta = (guard.delta_events_tx.receiver_count() > 0).then(|| {
            (
                guard.delta_events_tx.clone(),
                Arc::new(guard.take_delta_snapshot()),
            )
        });
        (full, delta)
    };
    if let Some(snap) = snap_opt {
        let _ = handle.events_tx.send(snap);
    }
    if let Some((tx, delta)) = delta_opt {
        let _ = tx.send(delta);
    }
}
