use super::*;
use crate::mapping;
use otto_flows::types::FlowPresetConfig;

pub(crate) fn snap(status: RunStatus) -> FlowRunSnapshot {
    let now = Utc::now();
    let mut config = otto_flows::presets::builtins()
        .into_iter()
        .find(|p| p.id == "feature-implementation")
        .unwrap()
        .config;
    config.verify_fix_rounds = 3;
    let steps = (config.steps.iter().enumerate())
        .map(|(i, s)| ThreadFlowStep {
            id: format!("s{i}"),
            run_id: "r".into(),
            step_key: s.key.clone(),
            title: s.title.clone(),
            step_order: i,
            status: StepStatus::Pending,
            delegated_to_ai: false,
            iteration: 0,
            budget_secs: 0,
            active_secs: 0,
            lock_wait_secs: 0,
            output_summary: None,
            started_at: None,
            finished_at: None,
        })
        .collect();
    FlowRunSnapshot {
        run: ThreadFlowRun {
            directions: Vec::new(),
            id: "r".into(),
            workspace_id: "w".into(),
            root_session_id: None,
            preset_id: "feature-implementation".into(),
            preset_name: "Feature".into(),
            title: "t".into(),
            prompt: "p".into(),
            cwd: "/tmp".into(),
            status,
            current_step_id: None,
            current_iteration: 0,
            config,
            external_links: Vec::new(),
            skills: Vec::new(),
            instructions: String::new(),
            context_digest: None,
            metrics: FlowRunMetrics::default(),
            summary_markdown: None,
            comparison: None,
            error_message: None,
            created_by: "u".into(),
            created_at: now,
            updated_at: now,
            finished_at: None,
            goal: None,
            pull_requests: Vec::new(),
            review_scores: Vec::new(),
            attachments: Vec::new(),
            outcome: None,
            branch: None,
            base_branch: None,
            base_sha: None,
            worktree_path: None,
            branches: Vec::new(),
            branch_notice: None,
            plan_changes: Vec::new(),
            permissions: Vec::new(),
            waits: Vec::new(),
        },
        steps,
        tasks: Vec::new(),
        questions: Vec::new(),
        findings: Vec::new(),
        agents: Vec::new(),
        checks: Vec::new(),
    }
}

/// Mark steps up to `key` completed and `key` running.
fn at_step(s: &mut FlowRunSnapshot, key: &str) {
    let idx = s.steps.iter().position(|x| x.step_key == key).unwrap();
    for (i, step) in s.steps.iter_mut().enumerate() {
        step.status = match i.cmp(&idx) {
            std::cmp::Ordering::Less => StepStatus::Completed,
            std::cmp::Ordering::Equal => StepStatus::Running,
            std::cmp::Ordering::Greater => StepStatus::Pending,
        };
    }
    s.run.current_step_id = Some(s.steps[idx].id.clone());
}

fn question(id: &str, text: &str, blocking: bool) -> ThreadFlowQuestion {
    ThreadFlowQuestion {
        id: id.into(),
        run_id: "r".into(),
        task_id: None,
        step_key: None,
        question: text.into(),
        context: "why".into(),
        options: vec!["A".into(), "B".into()],
        status: QuestionStatus::Open,
        answer: None,
        answered_by: None,
        blocking,
        created_at: Utc::now(),
        answered_at: None,
        auto_answer_at: None,
        recommended: None,
    }
}

pub(crate) fn finding(id: &str, status: FindingStatus) -> ThreadFlowFinding {
    serde_json::from_value(serde_json::json!({
        "id": id, "run_id": "r", "round": 1, "lens": "correctness", "severity": "major",
        "title": "Off by one", "file_path": "src/a.rs", "line_start": 3, "symbol": null,
        "claim": "the loop skips the last item", "evidence": "", "fingerprint": id,
        "duplicate_of": null, "status": status, "verifier_note": null,
        "assigned_task_id": null, "reviewer_session_id": null, "fixer_session_id": null,
        "created_at": Utc::now(), "updated_at": Utc::now()
    }))
    .unwrap()
}

fn check(id: &str, status: CheckStatus) -> ThreadFlowCheck {
    serde_json::from_value(serde_json::json!({
        "id": id, "run_id": "r", "seq": 0, "title": "cargo test", "detail": "", "kind": "command",
        "priority": "high", "command": "cargo test", "how": "", "expect": "", "metric": null,
        "source": "plan", "task_ids": [], "status": status, "attempts": 1, "rounds_allowed": 3,
        "preexisting": false, "evidence": [], "triage": null, "decision": null,
        "created_at": Utc::now(), "updated_at": Utc::now()
    }))
    .unwrap()
}

fn kinds(gates: &[WantedGate]) -> Vec<GateKind> {
    gates.iter().map(|g| g.kind).collect()
}

fn none() -> (ItemFacts, HashMap<String, Mark>, HashSet<String>) {
    Default::default()
}

fn stored(gates: &[WantedGate]) -> Vec<StoredGate> {
    (gates.iter().enumerate())
        .map(|(i, g)| StoredGate {
            id: i.to_string(),
            key: g.key.clone(),
            kind: g.kind,
            stage: g.stage,
            title: g.title.clone(),
            status: GateStatus::Open,
        })
        .collect()
}

#[test]
fn a_running_run_is_running_in_its_stage_with_no_gates() {
    let (facts, marks, settled) = none();
    let mut s = snap(RunStatus::Running);
    at_step(&mut s, "implement");
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert!(gates.is_empty());
    let d = derive(&facts, &s, &[]);
    assert_eq!(
        (d.state, d.stage),
        (FactoryState::Running, FactoryStage::Build)
    );
    let track: Vec<_> = d.stages.iter().map(|c| c.status).collect();
    use StageStatus::*;
    assert_eq!(track, [Done, Done, Running, Pending, Pending, Pending]);
}

#[test]
fn a_blocking_question_raises_a_question_gate_and_needs_you() {
    let (facts, marks, settled) = none();
    let mut s = snap(RunStatus::WaitingInput);
    at_step(&mut s, "plan");
    s.questions.push(question("q1", "Which DB?", true));
    s.questions.push(question("q2", "FYI?", false));
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::Question]);
    let ids: Vec<_> = gates[0].actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["option:0", "option:1", "answer", "skip", "stop"]);
    assert!(
        gates[0]
            .actions
            .iter()
            .all(|a| a.effect.is_some() || a.id.starts_with("option"))
    );
    let d = derive(&facts, &s, &stored(&gates));
    assert_eq!(d.state, FactoryState::NeedsYou);
    assert_eq!(d.now, "Which DB?");
    // Once resolved it is never raised again.
    let settled: HashSet<String> = ["question:q1".to_string()].into();
    assert!(wanted_gates(&facts, &s, &marks, &settled).is_empty());
}

fn permission(id: &str, status: &str) -> FlowPermission {
    serde_json::from_value(serde_json::json!({
        "id": id, "request_id": id, "thread_id": "t", "agent_id": "a",
        "asked_by": "Build · task", "command": format!("rm -rf /w/dist\n/w/{}", "x".repeat(400)),
        "reason": "Dangerous rm operation", "status": status, "why": "It holds 1 file",
        "holds": [{"path": "/w/dist", "files": 1, "bytes": 5, "uncommitted": 1}],
        "asked_at": Utc::now() - chrono::Duration::seconds(9),
    }))
    .unwrap()
}

#[test]
fn a_waiting_permission_is_a_gate_with_the_whole_command_and_never_running() {
    let mut s = snap(RunStatus::Running);
    at_step(&mut s, "implement");
    s.run.permissions = vec![permission("p", "waiting"), permission("q", "deciding")];
    let wanted = wanted_gates(&ItemFacts::default(), &s, &HashMap::new(), &HashSet::new());
    assert_eq!(kinds(&wanted), [GateKind::Permission]);
    let gate = &wanted[0];
    assert!(gate.body.contains(&s.run.permissions[0].command));
    assert!(gate.body.contains("Dangerous rm operation"));
    assert!(
        gate.body
            .contains("/w/dist: 1 file, 5 bytes, 1 with uncommitted work")
    );
    let ids: Vec<_> = gate.actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["allow", "deny", "deny_note", "stop"]);
    let stored = [StoredGate {
        id: "g".into(),
        key: gate.key.clone(),
        kind: gate.kind,
        stage: gate.stage,
        title: gate.title.clone(),
        status: GateStatus::Open,
    }];
    let d = derive(&ItemFacts::default(), &s, &stored);
    assert_eq!(d.state, FactoryState::NeedsYou);
    assert!(d.waiting_on.unwrap().contains("permission"));
    // The status and the history are for every reader: no command.
    assert!(d.now.starts_with("Permission needed: "), "{}", d.now);
    assert!(!d.now.contains("rm -rf"), "{}", d.now);
    // One answered in Otto's approvals has no answer here.
    s.run.permissions[0].elsewhere = true;
    let wanted = wanted_gates(&ItemFacts::default(), &s, &HashMap::new(), &HashSet::new());
    assert_eq!(wanted[0].actions.len(), 1);
}

fn wait(kind: &str, needed: bool) -> FlowWait {
    serde_json::from_value(serde_json::json!({
        "id": "w", "owner": "a", "key": "k", "kind": kind, "what": "sleep 600",
        "started_at": Utc::now(), "asks_person": true, "needed": needed,
        "facts": "Running for 61 min, expected: unknown.",
    }))
    .unwrap()
}

#[test]
fn what_runs_long_is_a_gate_that_asks_again_after_keep_waiting() {
    let mut s = snap(RunStatus::Running);
    at_step(&mut s, "implement");
    s.run.waits = vec![wait("tool", false)];
    let gates = |s: &FlowRunSnapshot, settled: &HashSet<String>| {
        wanted_gates(&ItemFacts::default(), s, &HashMap::new(), settled)
    };
    let first = gates(&s, &HashSet::new());
    assert_eq!(kinds(&first), [GateKind::Wait]);
    let ids = |g: &WantedGate| g.actions.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        ids(&first[0]),
        ["wait", "look", "again", "again_how", "without", "stop"]
    );
    assert!(first[0].body.contains("sleep 600") && first[0].body.contains("61 min"));
    assert!(!first[0].title.contains("sleep"), "every reader sees it");
    let stored = [StoredGate {
        id: "g".into(),
        key: first[0].key.clone(),
        kind: first[0].kind,
        stage: first[0].stage,
        title: first[0].title.clone(),
        status: GateStatus::Open,
    }];
    let d = derive(&ItemFacts::default(), &s, &stored);
    assert_eq!(d.state, FactoryState::NeedsYou);
    assert!(d.waiting_on.unwrap().contains("runs long"));

    // Decided, it is not raised again until it is asked again.
    let settled: HashSet<String> = [first[0].key.clone()].into();
    s.run.waits[0].asks_person = false;
    s.run.waits[0].answers = vec![FlowWaitAnswer {
        word: WaitWord::Wait,
        reason: "It is big".into(),
        how: String::new(),
        look_again_minutes: None,
        by: "u".into(),
        at: Utc::now(),
        elapsed_secs: 3_660,
        last_line: String::new(),
    }];
    assert!(gates(&s, &settled).is_empty());
    s.run.waits[0].asks_person = true;
    assert_eq!(gates(&s, &settled).len(), 1);
    let names = HashMap::from([("u".to_string(), "Dana".to_string())]);
    let log = mapping::wait_log(&s, &names);
    assert_eq!(log[0].by_name.as_deref(), Some("Dana"));
    assert!(
        log[0]
            .text
            .starts_with("Kept waiting: sleep 600\nWhy: It is big")
    );

    // The build gate's own command cannot be left out.
    s.run.waits = vec![wait("command", true)];
    let ids = ids(&gates(&s, &HashSet::new())[0]);
    assert_eq!(ids, ["wait", "look", "again", "stop"]);
}

#[test]
fn every_permission_decision_is_in_the_history() {
    let mut s = snap(RunStatus::Running);
    for (id, status, by) in [
        ("1", "allowed", "ai"),
        ("2", "denied", "otto"),
        ("3", "denied", "u"),
        ("4", "waiting", ""),
    ] {
        let mut p = permission(id, status);
        if !by.is_empty() {
            p.decided_by = Some(by.into());
            p.decided_at = Some(Utc::now());
        }
        s.run.permissions.push(p);
    }
    let names = HashMap::from([("u".to_string(), "Dana".to_string())]);
    let log = mapping::permission_log(&s, &names);
    let by: Vec<_> = log
        .iter()
        .map(|l| (l.by.as_str(), l.by_name.as_deref()))
        .collect();
    assert_eq!(by, [("agent", None), ("otto", None), ("you", Some("Dana"))]);
    for entry in &log {
        assert!(entry.text.contains(&s.run.permissions[0].command));
        assert!(entry.text.contains("Dangerous rm operation"));
        assert!(entry.text.contains("What was there: /w/dist: 1 file"));
        assert!(entry.text.contains("Waited: 9 s"), "{}", entry.text);
    }
}

#[test]
fn the_plan_pause_is_an_approve_plan_gate_on_the_plan_stage() {
    let (facts, marks, settled) = none();
    let mut s = snap(RunStatus::WaitingInput);
    at_step(&mut s, "task_list");
    s.questions
        .push(question("p", "Review the checklist, then continue", true));
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::ApprovePlan]);
    assert_eq!(gates[0].stage, FactoryStage::Plan);
    assert!(
        gates[0].actions[0]
            .effect
            .as_deref()
            .unwrap()
            .starts_with("Starts Build")
    );
    assert!(gates[0].actions[1].needs_answer);
}

#[test]
fn a_verified_finding_without_a_fixer_raises_a_gate_once_review_stops() {
    let (facts, mut marks, settled) = none();
    let mut s = snap(RunStatus::Running);
    at_step(&mut s, "review");
    s.findings.push(finding("f1", FindingStatus::Verified));
    assert!(
        wanted_gates(&facts, &s, &marks, &settled).is_empty(),
        "review still on it"
    );
    at_step(&mut s, "final_summary");
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::Finding]);
    let ids: Vec<_> = gates[0].actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["fix", "accept", "dismiss"]);
    // Completed: no fixing any more; accepted: no gate.
    s.run.status = RunStatus::Completed;
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    let ids: Vec<_> = gates[0].actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["accept", "dismiss"]);
    marks.insert("f1".into(), Mark::Accepted);
    assert_eq!(
        kinds(&wanted_gates(&facts, &s, &marks, &settled)),
        [GateKind::OpenPr]
    );
}

#[test]
fn a_check_needing_a_decision_raises_a_check_gate_keyed_by_round() {
    let (facts, marks, settled) = none();
    let mut s = snap(RunStatus::WaitingInput);
    at_step(&mut s, "verify");
    s.checks.push(check("c1", CheckStatus::NeedsDecision));
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::CheckDecision]);
    assert_eq!(gates[0].key, "check:c1:3");
    assert!(
        gates[0].actions[0]
            .effect
            .as_deref()
            .unwrap()
            .contains("3 more rounds")
    );
}

#[test]
fn pauses_raise_resume_or_limit_and_set_paused_or_waiting() {
    let (facts, marks, settled) = none();
    let mut s = snap(RunStatus::Paused);
    at_step(&mut s, "implement");
    s.run.error_message = Some("Daemon restarted. Resume when ready.".into());
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::Resume]);
    assert!(gates[0].title.starts_with("Otto restarted"));
    assert_eq!(
        derive(&facts, &s, &stored(&gates)).state,
        FactoryState::Paused
    );
    s.run.error_message =
        Some("Provider usage limit (Build · t1): x. Resume when the limit resets.".into());
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::Limit]);
    let d = derive(&facts, &s, &stored(&gates));
    assert_eq!(d.state, FactoryState::Waiting);
    assert!(d.waiting_on.unwrap().contains("usage limit"));
}

#[test]
fn a_conflict_failure_needs_you_and_other_failures_fail() {
    let (facts, marks, settled) = none();
    let mut s = snap(RunStatus::Failed);
    at_step(&mut s, "implement");
    s.run.error_message = Some("merge conflict in src/a.rs".into());
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::Conflict]);
    assert_eq!(
        derive(&facts, &s, &stored(&gates)).state,
        FactoryState::NeedsYou
    );
    s.run.error_message = Some("agent crashed".into());
    assert!(wanted_gates(&facts, &s, &marks, &settled).is_empty());
    let d = derive(&facts, &s, &[]);
    assert_eq!(
        (d.state, d.now.as_str()),
        (FactoryState::Failed, "Agent crashed")
    );
}

#[test]
fn a_clean_completed_run_asks_for_the_pr_and_is_done_once_shipped() {
    let (mut facts, marks, settled) = none();
    let mut s = snap(RunStatus::Completed);
    for step in &mut s.steps {
        step.status = StepStatus::Completed;
    }
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(kinds(&gates), [GateKind::OpenPr]);
    let d = derive(&facts, &s, &stored(&gates));
    assert_eq!(
        (d.state, d.stage),
        (FactoryState::NeedsYou, FactoryStage::Ship)
    );
    assert_eq!(d.stages[5].status, StageStatus::NeedsYou);
    facts.done_without_pr = true;
    assert!(wanted_gates(&facts, &s, &marks, &settled).is_empty());
    let d = derive(&facts, &s, &[]);
    assert_eq!(
        (d.state, d.stages[5].status),
        (FactoryState::Done, StageStatus::Done)
    );
}

#[test]
fn stopped_queued_and_failing_states() {
    let (facts, _, _) = none();
    assert_eq!(
        derive(&facts, &snap(RunStatus::Cancelled), &[]).state,
        FactoryState::Stopped
    );
    assert_eq!(
        derive(&facts, &snap(RunStatus::Queued), &[]).state,
        FactoryState::Queued
    );
    let mut s = snap(RunStatus::Running);
    at_step(&mut s, "verify");
    s.checks.push(check("c", CheckStatus::Failed));
    let d = derive(&facts, &s, &[]);
    assert_eq!(
        (d.state, d.stages[3].status),
        (FactoryState::Failing, StageStatus::Failing)
    );
}

#[test]
fn reconcile_inserts_new_and_expires_stale_gates() {
    let wanted = vec![WantedGate {
        key: "resume".into(),
        stage: FactoryStage::Build,
        kind: GateKind::Resume,
        title: "Paused".into(),
        body: String::new(),
        reference: None,
        actions: Vec::new(),
    }];
    let old = StoredGate {
        id: "g1".into(),
        key: "limit".into(),
        kind: GateKind::Limit,
        stage: FactoryStage::Build,
        title: "Limit".into(),
        status: GateStatus::Open,
    };
    let (insert, expire) = reconcile(&[old], &wanted);
    assert_eq!(insert.len(), 1);
    assert_eq!(expire, vec!["g1".to_string()]);
    let (insert, expire) = reconcile(&stored(&wanted), &wanted);
    assert!(insert.is_empty() && expire.is_empty(), "already open");
}

#[test]
fn finding_status_map_and_cost() {
    let marks: HashMap<String, Mark> = [("m".to_string(), Mark::Accepted)].into();
    let run = snap(RunStatus::Running);
    let status = |f: &ThreadFlowFinding| mapping::finding_status(f, &run, &marks).0;
    let st = |s| {
        let mut f = finding("x", s);
        f.assigned_task_id = (s == FindingStatus::Assigned).then(|| "t".into());
        status(&f)
    };
    assert_eq!(st(FindingStatus::Verified), "open");
    assert_eq!(st(FindingStatus::Assigned), "fixing");
    assert_eq!(st(FindingStatus::Fixed), "fixed");
    assert_eq!(st(FindingStatus::Reverified), "fixed");
    assert_eq!(st(FindingStatus::Refuted), "dismissed");
    assert_eq!(status(&finding("m", FindingStatus::Verified)), "accepted");
    let s = snap(RunStatus::Running);
    let c = mapping::cost(&s);
    assert_eq!((c.usd, c.estimated, c.tokens_in), (Some(0.0), true, 0));
    let _ = FlowPresetConfig::default();
}

/// A note is optional: Review lists it, the last gate mentions it, and it
/// neither stops the item nor counts as an open problem.
#[test]
fn a_note_is_shown_and_stops_nothing() {
    let mut s = snap(RunStatus::Completed);
    s.findings.push(finding("n", FindingStatus::Verified));
    let look = |s: &FlowRunSnapshot| {
        let marks = HashMap::new();
        let derived = derive(&ItemFacts::default(), s, &[]);
        (
            wanted_gates(&ItemFacts::default(), s, &marks, &HashSet::new()),
            mapping::result(s, &derived, &marks).unwrap().findings_open,
        )
    };
    let (gates, open) = look(&s);
    assert!(
        kinds(&gates) != [GateKind::OpenPr] && open == 1,
        "a major one asks"
    );
    s.findings[0].severity = Severity::Note;
    let (gates, open) = look(&s);
    assert_eq!((kinds(&gates), open), (vec![GateKind::OpenPr], 0));
    assert!(
        gates[0].body.ends_with("Review has an optional note."),
        "{}",
        gates[0].body
    );
    assert_eq!(mapping::findings(&s, &HashMap::new())[0].status, "open");
}

/// "Accept as known issue" in the engine's own question is read everywhere:
/// the gate, Review, the result and the pull request.
#[test]
fn an_accepted_finding_counts_everywhere_from_one_record() {
    let mut s = snap(RunStatus::Completed);
    let mut f = finding("f", FindingStatus::Verified);
    f.assigned_task_id = Some("gone".into());
    f.title = "Lost update".into();
    s.findings.push(f);
    let look = |s: &FlowRunSnapshot| {
        let marks = mapping::decisions(s, HashMap::new());
        let gates = wanted_gates(&ItemFacts::default(), s, &marks, &HashSet::new());
        let derived = derive(&ItemFacts::default(), s, &[]);
        let result = mapping::result(s, &derived, &marks).unwrap();
        (
            mapping::findings(s, &marks)[0].status.clone(),
            gates[0].body.clone(),
            (result.findings_accepted, result.findings_open),
            mapping::pr_body("r", s, &marks).contains("## Known issues\n\n- Lost update"),
        )
    };
    let (status, body, counts, listed) = look(&s);
    assert_eq!(status, "open", "nobody fixes it once the run is over");
    assert!(body.contains("0 known issues"), "{body}");
    assert_eq!((counts, listed), ((0, 1), false));
    s.findings[0].accept(Some("u"));
    let (status, body, counts, listed) = look(&s);
    assert_eq!(status, "accepted");
    assert!(body.contains("1 known issue."), "{body}");
    assert_eq!((counts, listed), ((1, 0), true));
}

/// Every engine error of the conflict class starts with "conflict: ".
#[test]
fn only_a_merge_conflict_is_called_one() {
    let mut s = snap(RunStatus::Failed);
    let gates = |s: &FlowRunSnapshot| {
        kinds(&wanted_gates(
            &ItemFacts::default(),
            s,
            &HashMap::new(),
            &HashSet::new(),
        ))
    };
    s.run.error_message = Some("conflict: task 3 still needs fixes after 2 attempts".into());
    assert_eq!(gates(&s), []);
    s.run.error_message =
        Some("conflict: the checkout changed in the task's owned files since dispatch".into());
    assert_eq!(gates(&s), [GateKind::Conflict]);
}

fn turn(
    task: Option<&str>,
    role: &str,
    status: &str,
    label: &str,
    activity: &str,
) -> ThreadFlowAgent {
    let now = Utc::now();
    serde_json::from_value(serde_json::json!({
        "id": label, "run_id": "r", "role": role, "label": label, "provider": "claude",
        "model": null, "session_id": null, "task_id": task, "lens": null, "worktree_path": null,
        "status": status, "activity": activity, "budget_secs": 0, "active_secs": 5,
        "lock_wait_secs": 0, "tokens_in": 0, "tokens_out": 0, "tokens_cached": 0,
        "last_heartbeat_at": now, "started_at": now, "finished_at": now
    }))
    .unwrap()
}

/// A task built again says how often and why; so does its stage.
#[test]
fn a_retry_shows_its_number_and_its_reason() {
    let mut s = snap(RunStatus::Running);
    s.tasks = vec![
        serde_json::from_value(serde_json::json!({
            "id": "t", "run_id": "r", "seq": 1, "title": "Add the gate", "description": "",
            "owned_files": [], "status": "in_progress", "assigned_provider": null,
            "assigned_model": null, "assigned_session_id": null, "worktree_path": null,
            "required_skills": [], "skill_checks": [], "review_notes": null, "fix_attempts": 0,
            "tokens_used": 0, "created_at": Utc::now(), "updated_at": Utc::now(), "bet": null
        }))
        .unwrap(),
    ];
    let shown = |s: &FlowRunSnapshot| {
        let task = mapping::plan(s).tasks.remove(0);
        (task.attempt, task.retry_reason)
    };
    let most = |s: &FlowRunSnapshot| mapping::plan(s).tasks.remove(0).max_attempts;
    assert_eq!(shown(&s), (0, None));
    let run = s.run.clone();
    (s.steps).retain(|x| step_kind(&run, x) != Some(StepKind::TaskReview));
    assert_eq!(most(&s), Some(1), "nothing can send it back");
    let mut own = check("own", CheckStatus::Pending);
    own.task_ids = vec!["t".into()];
    s.checks.push(own);
    assert_eq!(most(&s), Some(3), "its own checks can, twice");
    let build = |status, label, activity| turn(Some("t"), "implementer", status, label, activity);
    s.agents.push(build(
        "failed",
        "Build · task-t-0",
        "upstream: the network went away",
    ));
    assert_eq!(shown(&s), (1, None));
    s.agents
        .push(build("done", "Build · task-t-0", "Turn settled"));
    assert_eq!(shown(&s), (2, Some("The network went away".into())));
    assert_eq!(most(&s), Some(4), "an agent that stopped is no fix round");
    s.agents
        .push(build("done", "Build · task-t-0-own-1-fix", "Turn settled"));
    assert_eq!(shown(&s), (3, Some("Its own checks failed".into())));
    assert_eq!(most(&s), Some(4));
    s.agents.push(turn(
        Some("t"),
        "task_reviewer",
        "done",
        "Build · review-t-0",
        "Turn settled",
    ));
    s.agents
        .push(turn(Some("t"), "fixer", "running", "Build · task-t-1", ""));
    assert_eq!(shown(&s), (4, Some("Its review asked for changes".into())));
    s.tasks[0].fix_attempts = 1;
    assert_eq!(most(&s), Some(5), "the review can ask once more");
    s.tasks[0].status = TaskStatus::Done;
    assert_eq!(most(&s), None);
    s.tasks[0].status = TaskStatus::InProgress;
    let (tries, why) = crate::attempts::of_stage(&s, FactoryStage::Build);
    assert_eq!(
        (tries, why.as_deref()),
        (4, Some("Add the gate: Its review asked for changes"))
    );
}

#[test]
fn verify_is_failing_only_once_it_was_reached() {
    let mut s = snap(RunStatus::Running);
    let build = s
        .steps
        .iter()
        .position(|x| step_stage(&s, x) == FactoryStage::Build);
    s.steps[build.unwrap()].status = StepStatus::Running;
    let verify = |s: &FlowRunSnapshot| {
        let track = derive(&ItemFacts::default(), s, &[]).stages;
        (track
            .iter()
            .find(|c| c.stage == FactoryStage::Verify)
            .unwrap())
        .status
    };
    s.checks.push(check("c", CheckStatus::Failed));
    assert_eq!(verify(&s), StageStatus::Pending, "planned, not run");
    s.checks[0].evidence.push(evidence(CheckRunBy::Agent, None));
    assert_eq!(verify(&s), StageStatus::Pending, "Build still works on it");
    s.steps[build.unwrap()].status = StepStatus::Completed;
    let step = (s.steps.iter()).position(|x| step_stage(&s, x) == FactoryStage::Verify);
    s.run.current_step_id = Some(s.steps[step.unwrap()].id.clone());
    assert_eq!(verify(&s), StageStatus::Failing);
}

fn evidence(run_by: CheckRunBy, command: Option<&str>) -> CheckEvidence {
    serde_json::from_value(serde_json::json!({
        "round": 0, "kind": "command", "passed": false, "summary": "", "command": command,
        "exit_code": null, "output_tail": "", "value": null, "files": [], "session_id": null,
        "at": Utc::now(), "run_by": run_by
    }))
    .unwrap()
}

/// Nobody observed a run of a check an agent judged by reading.
#[test]
fn a_judged_check_is_not_called_run() {
    let mut s = snap(RunStatus::Completed);
    for (id, run_by, command) in [
        ("read", CheckRunBy::Agent, None),
        ("ran", CheckRunBy::Agent, Some("cargo test")),
        ("otto", CheckRunBy::Otto, Some("cargo test")),
    ] {
        let mut c = check(id, CheckStatus::Passed);
        c.title = id.into();
        c.evidence.push(evidence(run_by, command));
        s.checks.push(c);
    }
    s.checks[0].command = Some("cargo test".into());
    let body = mapping::pr_body("r", &s, &HashMap::new());
    assert!(body.contains("- read (read through)\n"), "{body}");
    assert!(
        !body.contains("ran (read") && !body.contains("otto (read"),
        "{body}"
    );
    assert!(mapping::checks(&s)[0].judged && !mapping::checks(&s)[1].judged);
}

#[test]
fn a_pause_says_who_or_what_paused_it() {
    let mut s = snap(RunStatus::Paused);
    for (reason, by) in [
        (None, PausedBy::Person),
        (
            Some(otto_flows::factory_hooks::INTERRUPTED),
            PausedBy::Restart,
        ),
        (
            Some("Budget reached: 3 h. Resume grants one more."),
            PausedBy::Limit,
        ),
        (
            Some("Provider usage limit (Build): resets at 16:00"),
            PausedBy::Limit,
        ),
        (Some("Parked: heavy lock timed out"), PausedBy::Problem),
    ] {
        s.run.error_message = reason.map(Into::into);
        let got = derive(&ItemFacts::default(), &s, &[]).paused_by;
        assert_eq!(got, Some(by), "{reason:?}");
    }
    s.run.status = RunStatus::Running;
    assert_eq!(derive(&ItemFacts::default(), &s, &[]).paused_by, None);
}

/// The reason has a line of its own; the summary does not repeat it.
#[test]
fn a_failed_result_gives_the_reason_once() {
    let mut s = snap(RunStatus::Failed);
    s.run.summary_markdown =
        Some("## Run failed\n\n**Why it stopped:** The disk is full\n\n**Next:** Continue".into());
    let derived = derive(&ItemFacts::default(), &s, &[]);
    let result = mapping::result(&s, &derived, &HashMap::new()).unwrap();
    assert!(
        !result.summary.contains("The disk is full"),
        "{}",
        result.summary
    );
    assert!(result.summary.contains("**Next:** Continue"));
}

/// A settled agent asked for `opus`, with the usage its provider reported.
fn agent(usage: serde_json::Value) -> ThreadFlowAgent {
    let now = Utc::now();
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    serde_json::from_value(serde_json::json!({
        "id": "a", "run_id": "r", "role": "implementer", "label": "Build",
        "provider": "claude", "model": "opus", "status": "done", "activity": "",
        "budget_secs": 0, "active_secs": 31, "lock_wait_secs": 0,
        "tokens_in": n("input_tokens"), "tokens_out": n("output_tokens"),
        "tokens_cached": n("cached_input_tokens"), "last_heartbeat_at": now,
        "started_at": now, "finished_at": now, "usage": usage,
    }))
    .unwrap()
}

/// Three turns of a real run: build, its checker, Verify. Cached tokens are
/// part of the input total and are charged once; the CLI's own figures are
/// $0.54, $0.33 and $0.33.
#[test]
fn a_runs_cost_charges_each_token_once_at_the_answering_models_price() {
    let turn = |input: u64, output: u64, read: u64, write: u64| {
        serde_json::json!({"input_tokens": input, "output_tokens": output,
            "cached_input_tokens": read, "cache_write_tokens": write,
            "cache_write_1h_tokens": write, "answered_by": "claude-opus-5-6"})
    };
    let turns = [
        (turn(213_327, 2_945, 157_459, 55_860), 0.54),
        (turn(97_099, 1_261, 60_993, 36_102), 0.33),
        (turn(96_927, 1_321, 60_906, 36_017), 0.33),
    ];
    let mut s = snap(RunStatus::Completed);
    for (usage, dollars) in &turns {
        s.agents = vec![agent(usage.clone())];
        assert_eq!(mapping::cost(&s).usd, Some(*dollars));
    }
    s.agents = turns.iter().map(|(u, _)| agent(u.clone())).collect();
    assert_eq!(mapping::cost(&s).usd, Some(1.19));
    // What the provider itself says a turn cost wins.
    let mut told = turns[0].0.clone();
    told["cost_usd"] = serde_json::json!(0.61);
    s.agents = vec![agent(told)];
    assert_eq!(mapping::cost(&s).usd, Some(0.61));
    // No price and no reported cost: no figure, rather than a wrong one.
    let mut unknown = turns[0].0.clone();
    unknown["answered_by"] = serde_json::json!("somebody-else-1");
    s.agents.push(agent(unknown));
    assert_eq!(mapping::cost(&s).usd, None);
}

#[test]
fn an_item_without_a_run_is_queued_stopped_or_failed() {
    assert_eq!(
        derive_without_run(&ItemFacts::default()).state,
        FactoryState::Queued
    );
    let stopped = ItemFacts {
        stopped: true,
        ..Default::default()
    };
    assert_eq!(derive_without_run(&stopped).state, FactoryState::Stopped);
    let failed = ItemFacts {
        error: Some("no repo".into()),
        ..Default::default()
    };
    assert_eq!(derive_without_run(&failed).state, FactoryState::Failed);
}

/// Review F-B1: an item's run works on its own branch, so the copy names the
/// branch; "your checkout" is said only for a run without one.
#[test]
fn the_copy_names_the_runs_branch_and_says_checkout_only_without_one() {
    let (mut facts, marks, settled) = none();
    let mut s = snap(RunStatus::Completed);
    for step in &mut s.steps {
        step.status = StepStatus::Completed;
    }
    let effect = |s: &FlowRunSnapshot, facts: &ItemFacts| {
        let gates = wanted_gates(facts, s, &marks, &settled);
        let finish = gates[0].actions.iter().find(|a| a.id == "finish").unwrap();
        finish.effect.clone().unwrap()
    };
    assert!(effect(&s, &facts).contains("uncommitted in your checkout"));
    s.run.branch = Some("factory/F-12".into());
    let finish = effect(&s, &facts);
    assert!(finish.contains("on branch factory/F-12"), "{finish}");
    assert!(finish.contains("your checkout is untouched"), "{finish}");
    facts.done_without_pr = true;
    assert_eq!(
        derive(&facts, &s, &[]).now,
        "Done: the changes are on branch factory/F-12"
    );

    let mut p = snap(RunStatus::Paused);
    at_step(&mut p, "implement");
    p.run.branch = Some("factory/F-12".into());
    p.run.error_message = Some("x".into());
    let gates = wanted_gates(&ItemFacts::default(), &p, &marks, &settled);
    let stop = gates[0].actions.iter().find(|a| a.id == "stop").unwrap();
    assert!(
        stop.effect
            .as_deref()
            .unwrap()
            .contains("on branch factory/F-12"),
        "{stop:?}"
    );
    p.run.status = RunStatus::Failed;
    p.run.error_message = Some("merge conflict in src/a.rs".into());
    let gates = wanted_gates(&ItemFacts::default(), &p, &marks, &settled);
    assert_eq!(gates[0].title, "A change conflicts with the run's branch");
}

/// Review F-S3: a budget pause says so, and Resume says it grants a budget.
#[test]
fn a_budget_pause_is_titled_and_its_resume_grants_one_more_budget() {
    let (facts, marks, settled) = none();
    let mut s = snap(RunStatus::Paused);
    at_step(&mut s, "implement");
    s.run.error_message = Some("Budget reached: 60 min. Resume grants one more budget.".into());
    let gates = wanted_gates(&facts, &s, &marks, &settled);
    assert_eq!(gates[0].title, "Budget reached");
    let resume = &gates[0].actions[0];
    assert!(
        resume
            .effect
            .as_deref()
            .unwrap()
            .starts_with("Grants one more budget"),
        "{resume:?}"
    );
}

#[test]
fn an_item_whose_run_is_gone_settles_where_it_stood() {
    let now = Utc::now();
    let mut last = Derived {
        state: FactoryState::NeedsYou,
        stage: FactoryStage::Ship,
        ..Derived::default()
    };
    let gone = derive_run_gone(&last, &ItemFacts::default(), now);
    assert_eq!(gone.state, FactoryState::Stopped);
    assert_eq!(gone.now, "Stopped: its run was cleaned up");
    assert_eq!(
        (gone.stage, gone.finished_at),
        (FactoryStage::Ship, Some(now))
    );
    // The person had already closed it without a pull request.
    let closed = ItemFacts {
        done_without_pr: true,
        ..ItemFacts::default()
    };
    assert_eq!(
        derive_run_gone(&last, &closed, now).state,
        FactoryState::Done
    );
    last.state = FactoryState::Failed;
    last.now = "It failed".into();
    let gone = derive_run_gone(&last, &closed, now);
    assert_eq!(
        (gone.state, gone.now.as_str()),
        (FactoryState::Failed, "It failed")
    );
}

/// What a small run left: two checks sharing the suite's command, a script, a
/// reading, one that does not apply, and a summary for the person.
fn small_run() -> FlowRunSnapshot {
    let mut s = snap(RunStatus::Completed);
    let mut row = |seq: usize, title: &str, kind: CheckKind, command: Option<&str>, status| {
        let mut c = check(&format!("c{seq}"), status);
        c.seq = seq;
        c.title = title.into();
        c.kind = kind;
        c.command = command.map(Into::into);
        s.checks.push(c);
    };
    let passed = CheckStatus::Passed;
    let script = format!("node -e '{}'", "x".repeat(200));
    row(
        1,
        "The full test suite passes",
        CheckKind::Command,
        Some("npm test"),
        passed,
    );
    row(
        2,
        "The text output is unchanged",
        CheckKind::Command,
        Some("npm test"),
        passed,
    );
    row(
        3,
        "--json prints one line",
        CheckKind::Command,
        Some(&script),
        passed,
    );
    row(4, "The names are clear", CheckKind::Inspect, None, passed);
    row(
        5,
        "A capture shows it",
        CheckKind::Ui,
        None,
        CheckStatus::NotRelevant,
    );
    s.run.summary_markdown = Some(
        "# Summary\n\n## What changed\n\n- `src/cli.js`: takes `--json`.\n\n## Checklist\n\n\
         14 checks over the cap of 2 were set aside.\n"
            .into(),
    );
    s
}

#[test]
fn the_pull_request_body_says_why_what_and_what_really_ran() {
    let body = crate::mapping::pr_body("Add a --json flag.", &small_run(), &HashMap::new());
    assert_eq!(
        body,
        "## Why\n\nAdd a --json flag.\n\n\
         ## What changed\n\n- `src/cli.js`: takes `--json`.\n\n\
         ## How it was tested\n\n\
         - `npm test`: The full test suite passes; The text output is unchanged\n\
         - --json prints one line\n\
         - The names are clear (read through)"
    );
    // What is open is said, and nothing that did not run is called tested.
    let mut s = small_run();
    s.checks[0].status = CheckStatus::Failed;
    s.checks[1].status = CheckStatus::Pending;
    s.run.summary_markdown = None;
    s.run.goal = Some("Counts as JSON.".into());
    let body = crate::mapping::pr_body(&"long ".repeat(200), &s, &HashMap::new());
    assert!(body.starts_with("## Why\n\nCounts as JSON.\n"), "{body}");
    assert!(!body.contains("npm test"), "{body}");
    assert!(
        body.ends_with(
            "## Known issues\n\n- Does not pass yet: The full test suite passes\n\
             - Not tested: The text output is unchanged"
        ),
        "{body}"
    );
}

#[test]
fn a_check_that_does_not_apply_is_in_no_count() {
    let (facts, marks, dismissed) = none();
    let ship = wanted_gates(&facts, &small_run(), &marks, &dismissed);
    let gate = ship.iter().find(|g| g.kind == GateKind::OpenPr).unwrap();
    assert!(
        gate.body.starts_with("4 of 4 checks passed"),
        "{}",
        gate.body
    );
    let mut s = small_run();
    s.run.status = RunStatus::WaitingInput;
    s.questions = vec![question("q", "Review the checklist, then continue", true)];
    let plan = wanted_gates(&facts, &s, &marks, &dismissed);
    let gate = plan
        .iter()
        .find(|g| g.kind == GateKind::ApprovePlan)
        .unwrap();
    assert!(
        gate.body.contains("and 4 checks are ready"),
        "{}",
        gate.body
    );
}

/// The summary is still being written: nothing to ship yet.
#[test]
fn the_pull_request_is_offered_only_when_the_run_is_over() {
    let (facts, marks, dismissed) = none();
    let mut s = small_run();
    s.run.status = RunStatus::Running;
    at_step(&mut s, "final_summary");
    assert!(wanted_gates(&facts, &s, &marks, &dismissed).is_empty());
}

#[test]
fn a_plan_is_shown_whole_and_a_huge_one_ends_on_a_line() {
    let mut s = snap(RunStatus::WaitingInput);
    let row = "| `src/cli.js` | parse the flag |\n";
    let table = row.repeat(300);
    let plan = s.steps.iter().position(|x| x.step_key == "plan");
    let plan = plan.unwrap();
    s.steps[plan].output_summary = Some(table.clone());
    assert_eq!(crate::mapping::plan(&s).approach, Some(table));
    s.steps[plan].output_summary = Some(row.repeat(3_000));
    let cut = crate::mapping::plan(&s).approach.unwrap();
    assert!(cut.len() < 66_000);
    let (kept, note) = cut.rsplit_once("\n\n").unwrap();
    assert!(kept.ends_with(row.trim_end()), "cut inside a row");
    let left = 3_000 - kept.lines().count();
    assert_eq!(note, format!("_Cut here; {left} more lines._"));
}
