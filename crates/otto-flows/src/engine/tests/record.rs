//! The Record step: the recording it keeps and the replay checks the daemon
//! adds from it.

use sha2::{Digest, Sha256};

use super::*;
use crate::engine::record::{replay_command, shell_word, speedup_check};
use crate::engine::review::command_matches_any_evidence_in;

type Turn = dyn Fn(&FlowTurn) -> (Value, Vec<ObservedCommand>) + Send + Sync;

/// A fake agent whose turns may also report the commands they ran.
struct Recorder {
    calls: Mutex<Vec<FlowTurn>>,
    script: Box<Turn>,
}

impl Recorder {
    fn new(
        script: impl Fn(&FlowTurn) -> (Value, Vec<ObservedCommand>) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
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
        })
    }

    async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some("root-thread".into()))
    }

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(turn.clone());
            calls.len()
        };
        let session = format!("worker-{n}");
        let _ = progress.send(AgentProgress::Started(session.clone()));
        let (reply, commands) = (self.script)(&turn);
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

const MANIFEST: &str = "{\"version\":1,\"cases\":[]}";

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
        "recorded 3 cases (1 unstable)\nOTTO_METRIC cases_recorded=3\n",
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
        assert!(
            !turn.prompt.contains("--runs 5"),
            "only a benched recording runs 5 times"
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
                json!({}),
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
    let executor = Recorder::new(|turn| {
        if turn.prompt.contains("RECORD BEHAVIOUR") {
            return (json!({"summary": "recorded"}), record(turn, 0));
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
    let started = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![record_step(), step("task_list", StepKind::TaskList)],
                json!({}),
            ),
        )
        .await
        .unwrap();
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
    // Every builder is told the replay command.
    let tasks: Vec<_> = done.tasks.iter().map(|t| t.id.clone()).collect();
    assert_eq!(check.task_ids, tasks);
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
    gone(&checkout).await;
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
    std::fs::create_dir_all(&checkout).unwrap();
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
