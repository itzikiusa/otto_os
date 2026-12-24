//! The Record step: the recording it keeps and the replay checks the daemon
//! adds from it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use sha2::{Digest, Sha256};

use super::*;
use crate::engine::record::{replay_command, shell_word, speedup_check};
use crate::engine::review::command_matches_any_evidence_in;

type Turn = dyn Fn(&FlowTurn) -> (Value, Vec<ObservedCommand>) + Send + Sync;

/// A fake agent whose turns may also report the commands they ran.
struct Recorder {
    calls: Mutex<Vec<FlowTurn>>,
    script: Box<Turn>,
    notices: Mutex<Vec<String>>,
    beside: Beside,
}

/// A scan and a recording at the same time.
#[derive(Default)]
struct Beside {
    /// The scanner's turn goes on once a recording was made (or after a while).
    held: bool,
    /// The recorder's turn goes on until it is stopped.
    endless: bool,
    /// The scanner's turn fails, once the recorder works when `endless`.
    fails: bool,
    recording: AtomicBool,
    recorded: AtomicBool,
    stopped: AtomicBool,
    now: AtomicUsize,
    most: AtomicUsize,
}

async fn seen(flag: &AtomicBool) {
    for _ in 0..600 {
        if flag.load(SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

impl Recorder {
    fn new(
        script: impl Fn(&FlowTurn) -> (Value, Vec<ObservedCommand>) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::beside(Beside::default(), script)
    }

    fn beside(
        beside: Beside,
        script: impl Fn(&FlowTurn) -> (Value, Vec<ObservedCommand>) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
            notices: Mutex::default(),
            beside,
        })
    }

    fn record_turns(&self) -> usize {
        let calls = self.calls.lock().unwrap();
        calls
            .iter()
            .filter(|t| t.prompt.contains("RECORD BEHAVIOUR"))
            .count()
    }
}

#[async_trait]
impl FlowAgentExecutor for Recorder {
    async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(FlowRoleAssignment {
            provider: Some("fake".into()),
            model: Some("flagship".into()),
            effort: a.effort.clone(),
            account_id: a.account_id.clone(),
        })
    }

    async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some("root-thread".into()))
    }

    async fn notify_thread(&self, _: &Id, message: &str) {
        self.notices.lock().unwrap().push(message.into());
    }

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        let b = &self.beside;
        let records = turn.prompt.contains("RECORD BEHAVIOUR");
        b.most.fetch_max(b.now.fetch_add(1, SeqCst) + 1, SeqCst);
        if records {
            b.recording.store(true, SeqCst);
            if b.endless {
                cancel.cancelled().await;
                b.stopped.store(true, SeqCst);
            }
        } else if b.fails {
            seen(&b.recording).await;
            return Err(Error::Upstream("the scanner broke".into()));
        } else if b.held {
            seen(&b.recorded).await;
        }
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(turn.clone());
            calls.len()
        };
        let session = format!("worker-{n}");
        let _ = progress.send(AgentProgress::Started(session.clone()));
        let (reply, commands) = (self.script)(&turn);
        b.now.fetch_sub(1, SeqCst);
        b.recorded.fetch_or(records, SeqCst);
        Ok(AgentOutput {
            session_id: Some(session),
            reply: reply.to_string(),
            commands,
            ..AgentOutput::default()
        })
    }
}

fn observed(command: &str, exit: i32, output: &str) -> ObservedCommand {
    ObservedCommand {
        command: command.into(),
        exit_code: Some(exit),
        passed: exit == 0,
        output_tail: Some(output.into()),
    }
}

fn ottod() -> String {
    std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// A manifest in the shape `ottod cases record` writes: one stable case and
/// one it left out of replay.
const MANIFEST: &str = r#"{
  "version": 1,
  "subject": null,
  "harness": {"run.sh": "5d41402abc4b2a76b9719d911017c592"},
  "cases": [
    {"name": "a", "cmd": "cat a.txt", "stdin": null, "timeout_secs": 10.0, "compare_stderr": false,
     "exit_code": 0, "stdout": "outputs/000.stdout", "stdout_sha256": "aa", "stderr": "outputs/000.stderr",
     "stderr_sha256": "bb", "stable": true, "wall_ms": [1.2, 1.1, 1.3]},
    {"name": "clock", "cmd": "date", "stdin": null, "timeout_secs": 10.0, "compare_stderr": false,
     "exit_code": 0, "stdout": "outputs/001.stdout", "stdout_sha256": "cc", "stderr": "outputs/001.stderr",
     "stderr_sha256": "dd", "stable": false, "unstable_reason": "stdout differs between runs", "wall_ms": [1.0, 1.0, 1.0]}
  ]
}"#;

/// The recorder's turn: write cases, a helper and a recording into the
/// checkout and report the record command it ran with `exit`.
fn record(turn: &FlowTurn, exit: i32) -> Vec<ObservedCommand> {
    let folder = turn.cwd.join(".otto-flow-recording");
    std::fs::create_dir_all(folder.join("recording")).unwrap();
    std::fs::create_dir_all(folder.join("harness")).unwrap();
    std::fs::write(
        folder.join("cases.jsonl"),
        "{\"name\":\"a\",\"cmd\":\"cat a.txt\"}\n",
    )
    .unwrap();
    std::fs::write(folder.join("harness/run.sh"), "cat \"$1\"\n").unwrap();
    std::fs::write(folder.join("recording/manifest.json"), MANIFEST).unwrap();
    let command = format!(
        "'{}' cases record --out .otto-flow-recording/recording .otto-flow-recording/cases.jsonl",
        ottod()
    );
    vec![observed(
        &command,
        exit,
        &format!(
            "recording .otto-flow-recording/recording\ndigest {}\nrecorded 3 cases (1 unstable)\nOTTO_METRIC cases_recorded=3\n",
            sha256(MANIFEST.as_bytes())
        ),
    )]
}

/// The rows a verifier turn was asked to verify.
fn verifier_rows(prompt: &str) -> Vec<Value> {
    let at = prompt.find("Checks: [").expect("a verifier prompt");
    serde_json::Deserializer::from_str(&prompt[at + 8..])
        .into_iter()
        .next()
        .and_then(|rows: serde_json::Result<Vec<Value>>| rows.ok())
        .unwrap_or_default()
}

/// A verifier that runs every check's command verbatim, and every replay matches.
fn verify(turn: &FlowTurn) -> (Value, Vec<ObservedCommand>) {
    let rows = verifier_rows(&turn.prompt);
    let replies: Vec<_> = (rows.iter())
        .map(|r| json!({"id": r["id"], "passed": true, "command": r["command"], "evidence": "matched"}))
        .collect();
    let ran = (rows.iter())
        .filter_map(|r| r["command"].as_str())
        .map(|c| {
            observed(
                c,
                0,
                "matched 3 of 3 cases\nOTTO_METRIC cases_matched=3\nOTTO_METRIC speedup=2.50\nOTTO_METRIC noise_pct=3\n",
            )
        })
        .collect();
    (json!({"summary": "verified", "checks": replies}), ran)
}

/// Wait for the run's end-of-run cleanup to remove `path`.
async fn gone(path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the run's cleanup removes its checkouts when it ends");
}

/// Wait for the run's completion notice: its service posts it only after
/// letting go of the run, so that service will not drive the run again.
async fn released(executor: &Recorder) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !(executor.notices.lock().unwrap().iter())
            .any(|n| n.starts_with("✓ Thread Flow completed"))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the service lets go of a completed run");
}

/// The `--baseline` folders of the checks a verifier turn was asked to verify.
fn baselines(prompt: &str) -> Vec<PathBuf> {
    (verifier_rows(prompt).iter())
        .filter_map(|r| r["command"].as_str()?.split_once(" --baseline '"))
        .map(|(_, rest)| PathBuf::from(rest.trim_end_matches('\'')))
        .collect()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A service whose data folder has a space in its path, as
/// `~/Library/Application Support/Otto` does, and a repository in one too.
async fn spaced(
    executor: Arc<dyn FlowAgentExecutor>,
) -> (Arc<FlowsService>, PathBuf, tempfile::TempDir) {
    let fs = tempfile::tempdir().unwrap();
    let (events, _) = broadcast::channel(512);
    let svc = FlowsService::with_executor(
        flow_pool().await.into(),
        events,
        executor,
        fs.path()
            .join("Application Support")
            .join("otto-runs")
            .join("worktrees"),
    );
    svc.initialize().await.unwrap();
    let repo = fs.path().join("my repo");
    fixture_repo(&repo).await;
    (svc, repo, fs)
}

/// What builders and fixers are told about the kept recording.
const OTTOS: &str = "The recording belongs to Otto: never edit or re-record it; a case that is wrong or missing is reported, not changed.";

fn record_step() -> FlowStepSpec {
    step(RECORD_STEP, StepKind::Scan)
}

#[tokio::test]
async fn the_record_step_adds_a_replay_check_that_verify_accepts_verbatim() {
    let executor = Recorder::new(|turn| {
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            return verify(turn);
        }
        assert!(turn.prompt.contains("RECORD BEHAVIOUR"), "{}", turn.prompt);
        assert!(
            !turn.read_only && turn.detached,
            "a shell in an isolated checkout"
        );
        let exact = format!(
            "'{}' cases record --out .otto-flow-recording/recording .otto-flow-recording/cases.jsonl",
            ottod()
        );
        assert!(turn.prompt.contains(&exact), "{}", turn.prompt);
        assert!(turn.prompt.contains("Run it on its own"), "{}", turn.prompt);
        assert!(
            turn.prompt.contains("change no tracked source file")
                && turn
                    .prompt
                    .contains("in the working directory (the checkout root)"),
            "{}",
            turn.prompt
        );
        assert!(
            !turn.prompt.contains("--runs 5"),
            "only a benched recording runs 5 times"
        );
        // A replay subject that needs building failed where nothing was built.
        assert!(
            turn.prompt
                .contains("from a fresh checkout of the tree with nothing built")
                && turn.prompt.contains("`go run .`"),
            "{}",
            turn.prompt
        );
        // A verbose test listing broke the replay when a test was added.
        assert!(
            turn.prompt
                .contains("results that stay the same when tests are added"),
            "{}",
            turn.prompt
        );
        assert!(
            !turn.prompt.contains("dominate"),
            "only a benched recording"
        );
        (json!({"summary": "3 cases over the CLI."}), record(turn, 0))
    });
    let (svc, repo, _fs) = spaced(executor.clone()).await;
    assert_eq!(svc.ottod.to_string_lossy(), ottod());
    let started = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![record_step(), step("verify", StepKind::VerifyGate)],
                // Only a performance run is timed, whatever else it captures.
                json!({"capture_before_after": true}),
            ),
        )
        .await
        .unwrap();
    let id = &started.run.id;
    let done = until(&svc, id, RunStatus::Completed).await;
    let kept = svc.evidence.join(id).join("cases");
    let manifest = std::fs::read(kept.join("recording/manifest.json")).unwrap();
    assert_eq!(manifest, MANIFEST.as_bytes());
    assert!(kept.join("harness/run.sh").is_file(), "helpers go with it");
    assert!(kept.join("cases.jsonl").is_file());
    assert!(
        !svc.worktrees
            .join(id)
            .join(format!("scan-{RECORD_STEP}-0"))
            .exists(),
        "the scan checkout is removed"
    );
    let [check] = done.checks.as_slice() else {
        panic!("one replay check: {:?}", done.checks);
    };
    let from = kept.join("recording");
    assert!(from.to_string_lossy().contains("Application Support"));
    assert_eq!(
        check.command.as_deref(),
        Some(
            format!(
                "'{}' cases replay --from '{}' --digest {}",
                ottod(),
                from.display(),
                sha256(MANIFEST.as_bytes())
            )
            .as_str()
        )
    );
    assert_eq!(check.title, "Behaviour matches the recording (3 cases)");
    assert_eq!(check.source, "record");
    // A fixer once re-recorded the kept recording instead of reporting a case.
    assert!(check.how.contains(OTTOS), "{}", check.how);
    assert_eq!(
        (check.kind, check.priority, check.method),
        (
            CheckKind::Command,
            CheckPriority::High,
            CheckMethod::Runtime
        )
    );
    // The verifier ran it verbatim from its checkout and the judge took it.
    assert_eq!(check.status, CheckStatus::Passed, "{:?}", check.evidence);
    let summary = done.steps[0].output_summary.as_deref().unwrap();
    assert!(summary.contains("3 cases over the CLI."), "{summary}");
    assert!(summary.contains("Recorded 3 cases"), "{summary}");
    // The plan, the reviewers and a person see what was recorded.
    assert!(summary.contains("a (`cat a.txt`)"), "{summary}");
    assert!(
        !summary.contains("`date`"),
        "only replayed cases: {summary}"
    );
}

#[tokio::test]
async fn an_explicit_goal_overrides_the_recorders_guess_and_reuses_integrated_evidence() {
    let executor = Recorder::new(|turn| {
        if turn.role == AgentRole::Summarizer {
            assert!(turn.read_only && turn.prompt.contains("2× met at 2.5×"));
            return (
                json!({"summary":"Measured replay.", "comparison":[{"metric":"speedup","after":99}]}),
                vec![],
            );
        }
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            assert!(turn.prompt.contains("--min-speedup 2 --baseline"));
            return verify(turn);
        }
        assert!(turn.prompt.contains("--runs 5"));
        (
            json!({"summary":"recorded", "speedup_target":99}),
            record(turn, 0),
        )
    });
    let (svc, repo, _fs) = spaced(executor).await;
    let req = request(
        &repo,
        vec![
            record_step(),
            step("verify", StepKind::VerifyGate),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"speedup_target":2,"capture_before_after":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let rows = done.run.comparison.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].after, MetricValue::Number(2.5));
}

#[tokio::test]
async fn a_performance_run_also_gets_the_speedup_check() {
    let executor = Recorder::new(|turn| {
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            let baselines = baselines(&turn.prompt);
            assert_eq!(
                baselines.len(),
                1,
                "only the speedup check times the original"
            );
            assert!(baselines[0].join("a.txt").is_file(), "the kept original");
            return verify(turn);
        }
        assert!(
            turn.prompt.contains("--runs 5"),
            "a benched recording runs 5 times"
        );
        assert!(
            turn.prompt
                .contains("the hot-path cases must dominate the total time"),
            "{}",
            turn.prompt
        );
        (
            json!({"summary": "recorded", "replay_subject": "python3 fast.py", "speedup_target": "2"}),
            record(turn, 0),
        )
    });
    let (svc, repo, _fs) = spaced(executor).await;
    let mut req = request(
        &repo,
        vec![record_step(), step("verify", StepKind::VerifyGate)],
        json!({}),
    );
    req.preset_id = "/perf".into();
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    let checkout = (svc.worktrees.join(&started.run.id)).join(format!("scan-{RECORD_STEP}-0"));
    gone(&checkout).await;
    let replay = format!(
        "'{}' cases replay --from '{}' --digest {} --subject 'python3 fast.py'",
        ottod(),
        svc.evidence
            .join(&started.run.id)
            .join("cases/recording")
            .display(),
        sha256(MANIFEST.as_bytes())
    );
    let [matches, speedup] = done.checks.as_slice() else {
        panic!("two record checks: {:?}", done.checks);
    };
    assert_eq!(matches.command.as_deref(), Some(replay.as_str()));
    assert_eq!(
        speedup.command.as_deref(),
        Some(
            format!(
                "{replay} --bench --min-speedup 2 --baseline '{}'",
                checkout.display()
            )
            .as_str()
        )
    );
    assert_eq!(
        speedup.status,
        CheckStatus::Passed,
        "{:?}",
        speedup.evidence
    );
    assert_eq!(
        (speedup.kind, speedup.source.as_str()),
        (CheckKind::Metric, "record")
    );
    let metric = speedup.metric.as_ref().unwrap();
    assert_eq!(metric.name, "speedup");
    assert_eq!(metric.direction, MetricDirection::Higher);
    assert_eq!((metric.target, metric.baseline), (2.0, Some(1.0)));
}

#[tokio::test]
async fn nothing_recorded_or_a_failed_record_adds_no_check_and_says_why() {
    for (exit, ran, why) in [(0, false, "was not run"), (1, true, "failed (exit 1)")] {
        let executor = Recorder::new(move |turn| {
            let commands = if ran {
                record(turn, exit)
            } else {
                ran_nothing()
            };
            (
                json!({"summary": "Nothing can be recorded: it is a GUI."}),
                commands,
            )
        });
        let (svc, repo, _fs) = spaced(executor).await;
        let started = svc
            .start(
                "w".into(),
                "u".into(),
                request(&repo, vec![record_step()], json!({})),
            )
            .await
            .unwrap();
        let done = until(&svc, &started.run.id, RunStatus::Completed).await;
        assert!(done.checks.is_empty(), "{:?}", done.checks);
        let summary = done.steps[0].output_summary.as_deref().unwrap();
        assert!(
            summary.contains("No replay check") && summary.contains(why),
            "{summary}"
        );
        assert!(summary.contains("it is a GUI"), "{summary}");
    }
}

fn ran_nothing() -> Vec<ObservedCommand> {
    Vec::new()
}

#[tokio::test]
async fn record_checks_survive_the_blueprint_and_the_coverage_turn() {
    // A port's plan links the replay itself: a builder whose task cannot
    // answer the recorded cases yet is not told to run it.
    for (preset, every_task) in [("/feat", true), ("/port", false)] {
        blueprint_keeps_the_record_check(preset, every_task).await;
    }
}

async fn blueprint_keeps_the_record_check(preset: &str, every_task: bool) {
    let executor = Recorder::new(|turn| {
        if turn.prompt.contains("RECORD BEHAVIOUR") {
            return (
                json!({"summary": "recorded", "replay_subject": "./port"}),
                record(turn, 0),
            );
        }
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            let replace =
                json!({"title":"Replacement","kind":"command","command":"check2","replaces":0});
            return (
                json!({"summary": "covered", "checklist": [replace]}),
                Vec::new(),
            );
        }
        assert_eq!(turn.role, AgentRole::Planner);
        // The blueprint sees the record check as a standing one and tries to drop it.
        let at = turn.prompt.find("\"source\":\"record\"").expect("listed");
        let start = turn.prompt[..at].rfind("\"id\":\"").unwrap() + 6;
        let id = &turn.prompt[start..start + 26];
        let reply = json!({"summary":"blueprint","checklist":[{"title":"Tests pass","kind":"command","command":"check"}],
            "tasks":[{"title":"A","owned_files":["a.txt"]},{"title":"B","owned_files":["b.txt"]}],
            "preset_checks":[{"id": id, "relevant": false, "reason": "not needed"}]});
        (reply, Vec::new())
    });
    let (svc, repo, _fs) = spaced(executor).await;
    let mut req = request(
        &repo,
        vec![record_step(), step("task_list", StepKind::TaskList)],
        json!({"depth": "deep"}),
    );
    req.preset_id = preset.into();
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    let recorded: Vec<_> = done
        .checks
        .iter()
        .filter(|c| c.source == "record")
        .collect();
    let [check] = recorded.as_slice() else {
        panic!("{:?}", done.checks);
    };
    assert_eq!(
        check.status,
        CheckStatus::Pending,
        "a recording always applies"
    );
    assert!(check.decision.is_none());
    assert!(
        check
            .command
            .as_deref()
            .unwrap()
            .contains(" cases replay --from ")
    );
    assert_eq!(check.title, "Behaviour matches the recording (3 cases)");
    // Every builder is told the replay command, except on a port.
    let tasks: Vec<_> = done.tasks.iter().map(|t| t.id.clone()).collect();
    assert_eq!(tasks.len(), 2);
    assert_eq!(
        check.task_ids.len(),
        if every_task { 2 } else { 0 },
        "{preset}"
    );
    if every_task {
        assert_eq!(check.task_ids, tasks);
        // Builders and fixers get it with the command, in their brief.
        let brief = crate::token_opt::slice_brief(&done.run, &done.tasks[0], &done.checks);
        assert!(brief.contains(OTTOS), "{brief}");
    }
    let titles: Vec<_> = done.checks.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Behaviour matches the recording (3 cases)", "Replacement"]
    );
}

#[tokio::test]
async fn a_restart_mid_step_keeps_one_set_of_record_checks() {
    let marked: Arc<Mutex<Vec<bool>>> = Arc::default();
    let seen = marked.clone();
    let executor = Recorder::new(move |turn| {
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            let baseline = baselines(&turn.prompt).remove(0);
            seen.lock().unwrap().push(baseline.join("marker").is_file());
            return verify(turn);
        }
        (json!({"summary": "recorded"}), record(turn, 0))
    });
    let (svc, repo, fs) = spaced(executor.clone()).await;
    let mut req = request(
        &repo,
        vec![record_step(), step("verify", StepKind::VerifyGate)],
        json!({}),
    );
    req.preset_id = "/perf".into();
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let id = until(&svc, &started.run.id, RunStatus::Completed)
        .await
        .run
        .id;
    let checkout = svc
        .worktrees
        .join(&id)
        .join(format!("scan-{RECORD_STEP}-0"));
    // A service still finishing the run would see it Running below and drive
    // it beside the restarted one: the "restart" comes after it let go.
    released(&executor).await;
    assert!(!checkout.exists(), "the run's cleanup removed its checkout");
    // The daemon stopped after the step's checks were stored, before the
    // step was marked done.
    svc.store
        .change(&id, |snap, _| {
            snap.run.status = RunStatus::Running;
            snap.run.finished_at = None;
            snap.run.current_step_id = Some(snap.steps[0].id.clone());
            snap.steps[0].status = StepStatus::Running;
            snap.steps[0].finished_at = None;
            snap.steps[1].status = StepStatus::Pending;
            snap.steps[1].finished_at = None;
            for check in &mut snap.checks {
                check.status = CheckStatus::Pending;
            }
            Ok(())
        })
        .await
        .unwrap();
    // A paused run keeps its checkouts; the step must neither recreate nor wipe it.
    // The run's checkouts start from its branch's base, not the checkout.
    let base_sha = svc.snapshot(&id).await.unwrap().run.base_sha.unwrap();
    let base = crate::token_opt::git(&repo, &["rev-parse", &format!("{base_sha}^{{tree}}")])
        .await
        .unwrap();
    let base = String::from_utf8(base).unwrap().trim().to_string();
    crate::token_opt::prepare_worktree(&repo, &checkout, &base)
        .await
        .unwrap();
    std::fs::write(checkout.join("marker"), "kept\n").unwrap();
    // A recording left by a run that no longer exists goes at boot.
    let orphan = svc.evidence.join("gone-run").join("cases");
    std::fs::create_dir_all(&orphan).unwrap();
    let (events, _) = broadcast::channel(32);
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        executor.clone(),
        svc.worktrees.clone(),
    );
    restarted.initialize().await.unwrap();
    assert!(!orphan.exists() && svc.evidence.join(&id).join("cases").is_dir());
    restarted
        .control(
            &id,
            ControlFlowReq {
                action: ControlAction::Resume,
                step_key: None,
                reason: None,
                adopt_reply: false,
            },
        )
        .await
        .unwrap();
    let done = until(&restarted, &id, RunStatus::Completed).await;
    assert_eq!(done.checks.len(), 2, "{:?}", done.checks);
    assert_eq!(
        executor.record_turns(),
        1,
        "the recorder is not asked again"
    );
    let summary = done.steps[0].output_summary.as_deref().unwrap();
    assert!(
        summary.contains("Recorded 3 cases"),
        "the stored outcome: {summary}"
    );
    let marked = marked.lock().unwrap();
    assert!(
        marked.len() > 1 && !marked[0] && marked[1..].iter().all(|m| *m),
        "untouched across the restart: {marked:?}"
    );
    drop(fs);
}

/// Start a run of `steps` under `preset` and wait for it to complete.
async fn finished(
    executor: Arc<Recorder>,
    preset: &str,
    steps: Vec<FlowStepSpec>,
) -> (FlowRunSnapshot, Arc<FlowsService>, tempfile::TempDir) {
    let (svc, repo, fs) = spaced(executor).await;
    let mut req = request(&repo, steps, json!({}));
    req.preset_id = preset.into();
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    (done, svc, fs)
}

#[tokio::test]
async fn a_symlinked_recording_folder_is_refused_and_nothing_is_copied() {
    // Somewhere the sandbox hides from agents, with a recording-shaped inside.
    let secret = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(secret.path().join("recording")).unwrap();
    std::fs::write(secret.path().join("recording/manifest.json"), MANIFEST).unwrap();
    std::fs::write(secret.path().join("id_ed25519"), "PRIVATE KEY\n").unwrap();
    let hidden = secret.path().to_path_buf();
    let executor = Recorder::new(move |turn| {
        let commands = record(turn, 0);
        let folder = turn.cwd.join(".otto-flow-recording");
        std::fs::rename(&folder, turn.cwd.join("moved")).unwrap();
        std::os::unix::fs::symlink(&hidden, &folder).unwrap();
        (json!({"summary": "recorded"}), commands)
    });
    let (done, svc, _fs) = finished(executor, "/feat", vec![record_step()]).await;
    assert!(done.checks.is_empty(), "{:?}", done.checks);
    let summary = done.steps[0].output_summary.as_deref().unwrap();
    assert!(
        summary.contains("No replay check") && summary.contains("not a folder"),
        "{summary}"
    );
    let kept = svc.evidence.join(&done.run.id).join("cases");
    assert!(!kept.exists(), "nothing of the link's target is kept");
}

#[tokio::test]
async fn a_port_without_the_command_that_runs_it_gets_no_replay_check() {
    for subject in [None, Some("./target/release/port")] {
        let executor = Recorder::new(move |turn| {
            let reply = json!({"summary": "recorded", "replay_subject": subject});
            (reply, record(turn, 0))
        });
        let (done, _svc, _fs) = finished(executor, "/port", vec![record_step()]).await;
        let summary = done.steps[0].output_summary.as_deref().unwrap();
        match subject {
            None => {
                assert!(done.checks.is_empty(), "{:?}", done.checks);
                assert!(
                    summary.contains(
                        "No replay check: a port needs the command that will run it (replay_subject)"
                    ),
                    "{summary}"
                );
            }
            Some(subject) => {
                let [check] = done.checks.as_slice() else {
                    panic!("{:?}", done.checks);
                };
                let command = check.command.as_deref().unwrap();
                assert!(
                    command.ends_with(&format!(" --subject {}", shell_word(subject))),
                    "{command}"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_recording_changed_after_the_record_command_is_not_kept() {
    // Edited after the command ran, or the command printed no digest.
    for (edit, why) in [
        (true, "changed after the record command ran"),
        (false, "printed no digest"),
    ] {
        let executor = Recorder::new(move |turn| {
            let mut commands = record(turn, 0);
            let folder = turn.cwd.join(".otto-flow-recording");
            if edit {
                std::fs::write(folder.join("recording/manifest.json"), "{}").unwrap();
            } else {
                let tail = commands[0].output_tail.take().unwrap();
                let kept: Vec<_> = tail.lines().filter(|l| !l.starts_with("digest ")).collect();
                commands[0].output_tail = Some(kept.join("\n"));
            }
            (json!({"summary": "recorded"}), commands)
        });
        let (done, svc, _fs) = finished(executor, "/feat", vec![record_step()]).await;
        assert!(done.checks.is_empty(), "{:?}", done.checks);
        let summary = done.steps[0].output_summary.as_deref().unwrap();
        assert!(
            summary.contains("No replay check") && summary.contains(why),
            "{summary}"
        );
        assert!(!svc.evidence.join(&done.run.id).join("cases").exists());
    }
}

#[tokio::test]
async fn a_speedup_against_a_modified_original_does_not_pass() {
    let executor = Recorder::new(|turn| {
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            // Slow the original down where the bench times it.
            for baseline in baselines(&turn.prompt) {
                std::fs::write(baseline.join("a.txt"), "sleep 1\n").unwrap();
            }
            return verify(turn);
        }
        (json!({"summary": "recorded"}), record(turn, 0))
    });
    let (svc, repo, _fs) = spaced(executor).await;
    let mut req = request(
        &repo,
        vec![record_step(), step("verify", StepKind::VerifyGate)],
        json!({"verify_fix_rounds": 0}),
    );
    req.preset_id = "/perf".into();
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let id = started.run.id.clone();
    let done = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            let settled = snap.checks.len() == 2
                && snap.checks.iter().all(|c| c.status != CheckStatus::Pending);
            if settled {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("verified");
    let [matches, speedup] = done.checks.as_slice() else {
        panic!("{:?}", done.checks);
    };
    assert_eq!(
        matches.status,
        CheckStatus::Passed,
        "{:?}",
        matches.evidence
    );
    assert_ne!(speedup.status, CheckStatus::Passed);
    let evidence = speedup.evidence.last().unwrap();
    assert!(
        !evidence.passed
            && evidence
                .summary
                .contains("checkout of the original was modified"),
        "{:?}",
        evidence
    );
}

#[test]
fn the_replay_command_matches_itself_as_agents_run_it() {
    let ottod = "/Users/a b/Library/Application Support/Otto/bin/ottod";
    let from = Path::new(
        "/Users/a b/Library/Application Support/Otto/otto-runs/thread-flow-evidence/r/cases/recording",
    );
    let command = replay_command(ottod, from, "abc123", Some("python3 'port it'.py"));
    assert_eq!(
        command,
        "'/Users/a b/Library/Application Support/Otto/bin/ottod' cases replay --from '/Users/a b/Library/Application Support/Otto/otto-runs/thread-flow-evidence/r/cases/recording' --digest abc123 --subject 'python3 '\\''port it'\\''.py'"
    );
    let double = format!(
        "\"{ottod}\" cases replay --from \"{}\" --digest abc123 --subject \"python3 'port it'.py\"",
        from.display()
    );
    let wrapped = format!("/bin/zsh -lc {}", shell_word(&command));
    for ran in [&command, &double, &wrapped] {
        assert!(
            command_matches_any_evidence_in(&command, std::slice::from_ref(ran), None, None),
            "{ran}"
        );
    }
    // The speedup check's longer command, with the original's checkout.
    let checkout = Path::new(
        "/Users/a b/Library/Application Support/Otto/otto-runs/thread-flow-worktrees/r/scan-record_cases-0",
    );
    let timed = speedup_check(&command, checkout, Some(2.0))
        .command
        .unwrap();
    assert_eq!(
        timed,
        format!(
            "{command} --bench --min-speedup 2 --baseline '{}'",
            checkout.display()
        )
    );
    let wrapped = format!("/bin/zsh -lc {}", shell_word(&timed));
    for ran in [&timed, &wrapped] {
        assert!(
            command_matches_any_evidence_in(&timed, std::slice::from_ref(ran), None, None),
            "{ran}"
        );
    }
    for other in [timed.replace("/r/scan", "/s/scan"), command.clone()] {
        assert!(
            !command_matches_any_evidence_in(&timed, std::slice::from_ref(&other), None, None),
            "{other}"
        );
    }
    // Another recording, or the same one without its digest, is not it.
    for other in [
        command.replace("/r/cases", "/s/cases"),
        command.replace(" --digest abc123", ""),
        format!("{command} || true"),
    ] {
        assert!(
            !command_matches_any_evidence_in(&command, std::slice::from_ref(&other), None, None),
            "{other}"
        );
    }
}

/// What a scan, a recorder, a planner and a verifier answer.
fn answers(turn: &FlowTurn) -> (Value, Vec<ObservedCommand>) {
    if turn.prompt.contains("VERIFY THESE CHECKS") {
        return verify(turn);
    }
    if turn.prompt.contains("RECORD BEHAVIOUR") {
        return (json!({"summary": "recorded"}), record(turn, 0));
    }
    (json!({"summary": "the slow path is a.txt"}), Vec::new())
}

fn scan_and_record(key: &str) -> Vec<FlowStepSpec> {
    vec![
        step(key, StepKind::Scan),
        record_step(),
        step("verify", StepKind::VerifyGate),
    ]
}

#[tokio::test]
async fn the_recorder_works_beside_the_scan_before_it() {
    let held = Beside {
        held: true,
        ..Beside::default()
    };
    let executor = Recorder::beside(held, answers);
    let (done, svc, _fs) = finished(
        executor.clone(),
        "refactor-migration",
        scan_and_record("scan"),
    )
    .await;
    assert_eq!(executor.beside.most.load(SeqCst), 2, "side by side");
    assert_eq!(executor.record_turns(), 1);
    assert_eq!(done.checks.len(), 1, "{:?}", done.checks);
    let [scan, recorded, _] = done.steps.as_slice() else {
        panic!("three steps");
    };
    assert!(
        (recorded.output_summary.as_deref()).is_some_and(|s| s.contains("Recorded 3 cases")),
        "{recorded:?}"
    );
    assert!(recorded.started_at < scan.finished_at);
    let checkout = (svc.worktrees.join(&done.run.id)).join(format!("scan-{RECORD_STEP}-0"));
    gone(&checkout).await;
}

#[tokio::test]
async fn a_recording_never_runs_during_the_timed_scan_or_past_the_agent_limit() {
    for (preset, key, limit) in [("/perf", "perf_scan", 3), ("refactor-migration", "scan", 1)] {
        let executor = Recorder::new(answers);
        let (svc, repo, _fs) = spaced(executor.clone()).await;
        let patch = json!({"max_parallel_agents": limit});
        let mut req = request(&repo, scan_and_record(key), patch);
        req.preset_id = preset.into();
        let started = svc.start("w".into(), "u".into(), req).await.unwrap();
        until(&svc, &started.run.id, RunStatus::Completed).await;
        assert_eq!(executor.beside.most.load(SeqCst), 1, "{preset}");
        assert_eq!(executor.record_turns(), 1, "{preset}");
    }
}

#[tokio::test]
async fn a_recorder_waits_for_the_plan_it_records_for_and_reads_it() {
    let executor = Recorder::new(|turn| {
        let (reply, ran) = answers(turn);
        if turn.role == AgentRole::Planner {
            return (json!({"summary": "Only a.txt changes."}), ran);
        }
        (reply, ran)
    });
    let mut steps = scan_and_record("scan");
    steps.insert(0, step("plan", StepKind::Plan));
    let (_, _svc, _fs) = finished(executor.clone(), "refactor-migration", steps).await;
    assert_eq!(executor.beside.most.load(SeqCst), 1);
    let calls = executor.calls.lock().unwrap();
    let asked = (calls.iter()).find(|t| t.prompt.contains("RECORD BEHAVIOUR"));
    let asked = &asked.unwrap().prompt;
    assert!(
        asked.contains("Only a.txt changes.") && asked.contains("the slow path is a.txt"),
        "{asked}"
    );
}

#[tokio::test]
async fn a_failed_scan_stops_the_recorder_and_only_the_scan_failed() {
    let endless = Beside {
        endless: true,
        fails: true,
        ..Beside::default()
    };
    let executor = Recorder::beside(endless, answers);
    let (svc, repo, _fs) = spaced(executor.clone()).await;
    let req = request(&repo, scan_and_record("scan"), json!({}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &id, RunStatus::Failed).await;
    assert!(executor.beside.stopped.load(SeqCst));
    assert_eq!(end.steps[0].status, StepStatus::Failed);
    assert_eq!(end.steps[1].status, StepStatus::Pending);
    assert!(end.agents.iter().all(|a| a.finished_at.is_some()));
}
