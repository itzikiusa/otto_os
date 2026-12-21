//! Targeted tests for Thread Flows Pass 4 improvements:
//! - OT-06.02: semantic conflict detection between workers editing disjoint files.
//! - OT-06.03: per-task integration boundary checkpoints, recovery & single-task rollback.
//! - OT-06.26: active flow account usage-limit reset recovery (+ OT-12.32 `daemon_with_runner`).
//! - OT-06.28: independent held-out behavioral checks reserved for the final integrated revision.
//! - OT-06.29: dual-constraint heavy-check scheduling (machine capacity + per-repo locks + anti-starvation).
//! - OT-06.30: coherent pull-request task subset selection, closure validation, isolation & recheck.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chrono::{DateTime, Utc};
use otto_agent_protocol::{AgentRuntime, RuntimeConfig, SessionManagerHost, scripted};
use otto_agent_run::step::{StepEvent, StepOutcome, StepRunner, StepTurn};

use super::*;
use crate::engine::integration;
use crate::executor::scoped_usage_resets;
use crate::heavy_lock::{AcquireHeavyLockReq, HeavyLockManager};
use crate::token_opt::{prepare_worktree, slice_brief, tree};

fn observed_cmd(command: &str, exit: i32, output: &str) -> ObservedCommand {
    ObservedCommand {
        command: command.into(),
        exit_code: Some(exit),
        passed: exit == 0,
        output_tail: Some(output.into()),
    }
}

type TurnScript = dyn Fn(&FlowTurn, usize) -> AgentOutput + Send + Sync;
type ResetLookup = dyn Fn(&str, &str, Option<&str>) -> Option<DateTime<Utc>> + Send + Sync;
type ResetQuery = (String, String, Option<String>);

struct P4ScriptExecutor {
    calls: Mutex<Vec<FlowTurn>>,
    script: Box<TurnScript>,
    resets: Option<Box<ResetLookup>>,
}

impl P4ScriptExecutor {
    fn new(script: impl Fn(&FlowTurn, usize) -> AgentOutput + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
            resets: None,
        })
    }

    fn with_resets(
        script: impl Fn(&FlowTurn, usize) -> AgentOutput + Send + Sync + 'static,
        resets: impl Fn(&str, &str, Option<&str>) -> Option<DateTime<Utc>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
            resets: Some(Box::new(resets)),
        })
    }
}

#[async_trait]
impl FlowAgentExecutor for P4ScriptExecutor {
    async fn resolve(
        &self,
        _: &str,
        assignment: &FlowRoleAssignment,
    ) -> Result<FlowRoleAssignment> {
        Ok(FlowRoleAssignment {
            provider: Some(assignment.provider.clone().unwrap_or_else(|| "fake".into())),
            model: Some(
                assignment
                    .model
                    .clone()
                    .unwrap_or_else(|| "flagship".into()),
            ),
            effort: assignment.effort.clone(),
            account_id: assignment.account_id.clone(),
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
        let session = turn.thread.clone().unwrap_or_else(|| format!("worker-{n}"));
        let _ = progress.send(AgentProgress::Started(session.clone()));
        let mut out = (self.script)(&turn, n);
        if out.session_id.is_none() {
            out.session_id = Some(session);
        }
        Ok(out)
    }

    async fn usage_resets_at(
        &self,
        provider: &str,
        user_id: &str,
        account_id: Option<&str>,
    ) -> Option<DateTime<Utc>> {
        self.resets
            .as_ref()
            .and_then(|f| f(provider, user_id, account_id))
    }
}

fn reply_ok(val: Value, commands: Vec<ObservedCommand>) -> AgentOutput {
    AgentOutput {
        reply: val.to_string(),
        commands,
        ..AgentOutput::default()
    }
}

async fn init_contract_repo(path: &Path) {
    tokio::fs::create_dir_all(path).await.unwrap();
    git_out(path, &["init", "-q"]).await;
    tokio::fs::write(
        path.join("types.rs"),
        "pub struct ApiResponse {\n    pub user_name: String,\n}\n",
    )
    .await
    .unwrap();
    tokio::fs::write(
        path.join("consumer.rs"),
        "pub fn render(resp: &ApiResponse) -> String {\n    resp.user_name.clone()\n}\n",
    )
    .await
    .unwrap();
    git_out(path, &["add", "."]).await;
    git_out(
        path,
        &[
            "-c",
            "user.name=Flow Test",
            "-c",
            "user.email=flow@example.invalid",
            "commit",
            "-qm",
            "Initial contract",
        ],
    )
    .await;
}

// ---- OT-06.02: semantic conflict detection between disjoint-file workers ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_02_semantic_conflict_holds_integration_until_joint_contract_passes() {
    let saw_joint_failure = Arc::new(AtomicBool::new(false));
    let saw_live_held = Arc::new(AtomicBool::new(false));
    let repo_holder: Arc<Mutex<Option<PathBuf>>> = Arc::default();

    let saw_fail_c = Arc::clone(&saw_joint_failure);
    let saw_held_c = Arc::clone(&saw_live_held);
    let repo_c = Arc::clone(&repo_holder);

    let executor = P4ScriptExecutor::new(move |turn, _| {
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return reply_ok(json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return reply_ok(
                json!({
                    "summary": "update response type and consumer",
                    "goal": "rename response field safely",
                    "tasks": [
                        {
                            "title": "Update response type",
                            "description": "rename user_name to full_name in types.rs",
                            "owned_files": ["types.rs"]
                        },
                        {
                            "title": "Update consumer",
                            "description": "update render in consumer.rs",
                            "owned_files": ["consumer.rs"]
                        }
                    ],
                    "checklist": [
                        {"title": "Contract holds", "kind": "command", "priority": "high", "command": "check-contract"}
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            if turn.prompt.contains("Semantic conflict held integration") {
                // Rebased worktree must now show Task 1's updated types.rs!
                let types_body = std::fs::read_to_string(turn.cwd.join("types.rs")).unwrap();
                assert!(
                    types_body.contains("full_name"),
                    "rebased worker must see landed response type: {types_body}"
                );
                std::fs::write(
                    turn.cwd.join("consumer.rs"),
                    "pub fn render(resp: &ApiResponse) -> String {\n    format!(\"hi {}\", resp.full_name)\n}\n",
                )
                .unwrap();
                return reply_ok(
                    json!({"summary": "fixed consumer to use full_name"}),
                    Vec::new(),
                );
            }
            if turn.prompt.contains("Update response type") {
                std::fs::write(
                    turn.cwd.join("types.rs"),
                    "pub struct ApiResponse {\n    pub full_name: String,\n}\n",
                )
                .unwrap();
                return reply_ok(
                    json!({"summary": "renamed user_name -> full_name"}),
                    Vec::new(),
                );
            }
            // Initial consumer edit still uses old `user_name` field!
            std::fs::write(
                turn.cwd.join("consumer.rs"),
                "pub fn render(resp: &ApiResponse) -> String {\n    format!(\"hi {}\", resp.user_name)\n}\n",
            )
            .unwrap();
            return reply_ok(
                json!({"summary": "formatted consumer with user_name"}),
                Vec::new(),
            );
        }
        if turn.prompt.contains("JOINT SEMANTIC CONTRACT VERIFICATION") {
            // Evaluate the staged joint checkout: types.rs uses `full_name`
            // while initial consumer.rs still references `user_name`.
            let types_body = std::fs::read_to_string(turn.cwd.join("types.rs")).unwrap();
            let consumer_body = std::fs::read_to_string(turn.cwd.join("consumer.rs")).unwrap();
            let consistent =
                types_body.contains("full_name") && consumer_body.contains("full_name");
            if !consistent {
                saw_fail_c.store(true, Ordering::SeqCst);
                // Live checkout MUST still hold the original consumer.rs (integration held!).
                if let Some(live_repo) = repo_c.lock().unwrap().as_ref() {
                    let live_consumer =
                        std::fs::read_to_string(live_repo.join("consumer.rs")).unwrap();
                    if !live_consumer.contains("format!(\"hi") {
                        saw_held_c.store(true, Ordering::SeqCst);
                    }
                }
                return reply_ok(
                    json!({
                        "summary": "consumer.rs references removed field user_name on ApiResponse",
                        "approved": false,
                        "checks": [{"id": "", "passed": false, "command": "check-contract", "evidence": "field user_name not found"}]
                    }),
                    vec![observed_cmd("check-contract", 1, "no field user_name")],
                );
            }
            let check_ids = verifier_ids(&turn.prompt);
            let rows: Vec<_> = check_ids
                .into_iter()
                .map(|id| json!({"id": id, "passed": true, "command": "check-contract", "evidence": "ok"}))
                .collect();
            return reply_ok(
                json!({"summary": "joint contract matches", "approved": true, "checks": rows}),
                vec![observed_cmd("check-contract", 0, "ok")],
            );
        }
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            let ids = verifier_ids(&turn.prompt);
            let checks: Vec<_> = ids
                .into_iter()
                .map(|id| json!({"id": id, "passed": true, "command": "check-contract", "evidence": "ok"}))
                .collect();
            return reply_ok(
                json!({"summary": "verified", "checks": checks}),
                vec![observed_cmd("check-contract", 0, "ok")],
            );
        }
        reply_ok(json!({"summary": "done"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("contract-repo");
    init_contract_repo(&repo).await;
    *repo_holder.lock().unwrap() = Some(repo.clone());

    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        // Serialize workers (max_parallel_agents=1) so Task 1 lands first, then
        // Task 2 collides semantically across disjoint files.
        json!({"max_worktrees": 2, "max_parallel_agents": 1, "verify_fix_rounds": 2}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;

    assert!(saw_joint_failure.load(Ordering::SeqCst));
    assert!(
        saw_live_held.load(Ordering::SeqCst),
        "live checkout must remain untouched while joint contract check is failing"
    );
    let conflicts = svc.semantic_conflicts(&done.run.id).await.unwrap();
    assert_eq!(conflicts.len(), 2);
    assert!(!conflicts[0].passed);
    assert!(
        conflicts[0].overlaps[0]
            .symbols
            .iter()
            .any(|s| s == "ApiResponse" || s == "user_name")
    );
    assert!(conflicts[1].passed);

    let live_types = tokio::fs::read_to_string(repo.join("types.rs"))
        .await
        .unwrap();
    let live_consumer = tokio::fs::read_to_string(repo.join("consumer.rs"))
        .await
        .unwrap();
    assert!(live_types.contains("pub full_name: String"));
    assert!(live_consumer.contains("resp.full_name"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_02_semantic_conflict_stays_held_when_joint_contract_fails_without_fix() {
    let executor = P4ScriptExecutor::new(|turn, _| {
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return reply_ok(json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return reply_ok(
                json!({
                    "summary": "plan",
                    "tasks": [
                        {"title": "Change schema", "description": "rename field", "owned_files": ["types.rs"]},
                        {"title": "Change consumer", "description": "read old field", "owned_files": ["consumer.rs"]}
                    ],
                    "checklist": [
                        {"title": "Contract", "kind": "command", "priority": "high", "command": "check-contract"}
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            if turn.prompt.contains("Change schema") {
                std::fs::write(
                    turn.cwd.join("types.rs"),
                    "pub struct ApiResponse {\n    pub full_name: String,\n}\n",
                )
                .unwrap();
            } else {
                std::fs::write(
                    turn.cwd.join("consumer.rs"),
                    "pub fn render(resp: &ApiResponse) -> String {\n    format!(\"broken {}\", resp.user_name)\n}\n",
                )
                .unwrap();
            }
            return reply_ok(json!({"summary": "edited"}), Vec::new());
        }
        if turn.prompt.contains("JOINT SEMANTIC CONTRACT VERIFICATION") {
            return reply_ok(
                json!({"summary": "mismatched ApiResponse.user_name", "approved": false, "checks": []}),
                vec![observed_cmd(
                    "check-contract",
                    1,
                    "error: no field user_name",
                )],
            );
        }
        reply_ok(json!({"summary": "done"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("held-repo");
    init_contract_repo(&repo).await;

    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_worktrees": 2, "max_parallel_agents": 1, "verify_fix_rounds": 0}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let failed = until(&svc, &started.run.id, RunStatus::Failed).await;
    let err = failed.run.error_message.as_deref().unwrap_or_default();
    assert!(
        err.contains("Semantic conflict held integration")
            && err.contains("Change schema")
            && err.contains("Change consumer"),
        "expected attribution to both colliding tasks, got: {err}"
    );
    // Live checkout: Task 1 landed, Task 2 was HELD!
    let live_consumer = tokio::fs::read_to_string(repo.join("consumer.rs"))
        .await
        .unwrap();
    assert!(
        !live_consumer.contains("broken"),
        "held task must NOT be applied to live checkout: {live_consumer}"
    );
    let journal = svc.integration_journal(&failed.run.id).await.unwrap();
    assert_eq!(journal.len(), 2);
    assert_eq!(journal[0].state, TaskIntegrationState::Landed);
    assert_eq!(journal[1].state, TaskIntegrationState::Held);
}

// ---- OT-06.03: interrupted integration recoverable one task at a time ----

#[tokio::test]
async fn ot_06_03_interrupt_third_of_five_merges_reconstructs_preserves_local_edits_and_resumes_once()
 {
    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("five-merges");
    tokio::fs::create_dir_all(&repo).await.unwrap();
    git_out(&repo, &["init", "-q"]).await;
    for i in 1..=5 {
        tokio::fs::write(repo.join(format!("f{i}.txt")), format!("base-{i}\n"))
            .await
            .unwrap();
    }
    tokio::fs::write(repo.join("f4_extra.txt"), "base-4-extra\n")
        .await
        .unwrap();
    tokio::fs::write(repo.join("local.txt"), "initial-local\n")
        .await
        .unwrap();
    git_out(&repo, &["add", "."]).await;
    git_out(
        &repo,
        &[
            "-c",
            "user.name=Flow Test",
            "-c",
            "user.email=flow@example.invalid",
            "commit",
            "-qm",
            "Base",
        ],
    )
    .await;
    // Uncommitted local user edit (staged + unstaged) that MUST survive all
    // recoveries and rollbacks.
    tokio::fs::write(repo.join("local.txt"), "user-staged\n")
        .await
        .unwrap();
    git_out(&repo, &["add", "local.txt"]).await;
    tokio::fs::write(repo.join("local.txt"), "user-unstaged-edit\n")
        .await
        .unwrap();

    let (svc, _, _svc_fs) = setup(MockFlowExecutor::new(|_, _| json!({"summary": "ok"}))).await;
    let base_tree = tree(&repo).await.unwrap();
    let head_tree = crate::token_opt::head_tree(&repo).await.unwrap();
    let head_ref = crate::token_opt::head_ref(&repo).await.unwrap();

    // Seed a run with 5 tasks and a RepoCheckpoint.
    let now = Utc::now();
    let run_id: Id = "run-five".into();
    let step_id: Id = "step-impl".into();
    let tasks: Vec<ThreadFlowTask> = (1..=5)
        .map(|i| {
            let owned = if i == 4 {
                vec!["f4.txt".into(), "f4_extra.txt".into()]
            } else {
                vec![format!("f{i}.txt")]
            };
            ThreadFlowTask {
                id: format!("task-{i}"),
                run_id: run_id.clone(),
                seq: i,
                title: format!("Task {i}"),
                description: format!("Update f{i}"),
                owned_files: owned,
                status: TaskStatus::InProgress,
                assigned_provider: None,
                assigned_model: None,
                assigned_session_id: None,
                worktree_path: None,
                required_skills: Vec::new(),
                skill_checks: Vec::new(),
                review_notes: None,
                fix_attempts: 0,
                tokens_used: 0,
                created_at: now,
                updated_at: now,
                context: String::new(),
                bet: None,
                group: String::new(),
                depends_on: Vec::new(),
            }
        })
        .collect();
    let snap = FlowRunSnapshot {
        run: ThreadFlowRun {
            id: run_id.clone(),
            workspace_id: "w".into(),
            root_session_id: None,
            preset_id: "/feat".into(),
            preset_name: "Feature".into(),
            title: "Five merges".into(),
            prompt: "merge 5".into(),
            cwd: repo.to_string_lossy().into_owned(),
            status: RunStatus::Paused,
            current_step_id: Some(step_id.clone()),
            current_iteration: 0,
            config: FlowPresetConfig {
                steps: vec![step("implement", StepKind::Implement)],
                ..FlowPresetConfig::default()
            },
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
            directions: Vec::new(),
        },
        steps: vec![ThreadFlowStep {
            id: step_id.clone(),
            run_id: run_id.clone(),
            step_key: "implement".into(),
            title: "implement".into(),
            step_order: 0,
            status: StepStatus::Pending,
            delegated_to_ai: false,
            iteration: 0,
            budget_secs: 0,
            active_secs: 0,
            lock_wait_secs: 0,
            output_summary: None,
            started_at: Some(now),
            finished_at: None,
        }],
        tasks,
        questions: Vec::new(),
        findings: Vec::new(),
        agents: Vec::new(),
        checks: Vec::new(),
    };
    svc.store.insert(&snap).await.unwrap();
    let mut repo_cp = RepoCheckpoint::default();
    repo_cp.repos.insert(
        String::new(),
        Repo {
            root: repo.to_string_lossy().into_owned(),
            baseline: base_tree.clone(),
            clean_head: Some(head_tree),
            head_ref: Some(head_ref),
        },
    );
    svc.store
        .change(&run_id, |_, out| {
            crate::service::checkpoint(out, "repo", &repo_cp);
            Ok(())
        })
        .await
        .unwrap();

    // Prepare 5 worker worktrees from `base_tree`, each modifying its own file(s).
    let mut workers = Vec::new();
    for i in 1..=5 {
        let wt = fs.path().join(format!("wt-{i}"));
        prepare_worktree(&repo, &wt, &base_tree).await.unwrap();
        tokio::fs::write(wt.join(format!("f{i}.txt")), format!("landed-{i}\n"))
            .await
            .unwrap();
        if i == 4 {
            tokio::fs::write(wt.join("f4_extra.txt"), "landed-4-extra\n")
                .await
                .unwrap();
        }
        workers.push(wt);
    }

    // Land tasks 1 and 2 normally through the two-phase journal.
    let mut journal = Vec::new();
    for i in 1..=2 {
        let wt = &workers[i - 1];
        let (end, paths) =
            integration::inspect_worker_slice(wt, &base_tree, &[format!("f{i}.txt")])
                .await
                .unwrap();
        let mut rec = integration::plan_integration_record(
            &repo,
            wt,
            i,
            format!("task-{i}"),
            format!("Task {i}"),
            "implement".into(),
            format!("task-task-{i}-0"),
            String::new(),
            base_tree.clone(),
            end,
            paths,
        )
        .await
        .unwrap();
        let post = integration::apply_journaled_slice(&repo, wt, &rec)
            .await
            .unwrap();
        rec.post_tree = Some(post);
        rec.state = TaskIntegrationState::Landed;
        journal.push(rec);
    }

    // Interrupt merge #3 AFTER patch applied on disk, BEFORE journal moved to Landed!
    let (end3, paths3) =
        integration::inspect_worker_slice(&workers[2], &base_tree, &["f3.txt".into()])
            .await
            .unwrap();
    let rec3 = integration::plan_integration_record(
        &repo,
        &workers[2],
        3,
        "task-3".into(),
        "Task 3".into(),
        "implement".into(),
        "task-task-3-0".into(),
        String::new(),
        base_tree.clone(),
        end3,
        paths3,
    )
    .await
    .unwrap();
    // Apply #3 to disk, leaving journal entry still `InFlight` (simulating crash).
    let _ = integration::apply_journaled_slice(&repo, &workers[2], &rec3)
        .await
        .unwrap();
    journal.push(rec3.clone());

    // Also simulate a partial interrupted write on multi-file task #4 (only 1 of 2 files written).
    let (end4, paths4) = integration::inspect_worker_slice(
        &workers[3],
        &base_tree,
        &["f4.txt".into(), "f4_extra.txt".into()],
    )
    .await
    .unwrap();
    let rec4 = integration::plan_integration_record(
        &repo,
        &workers[3],
        4,
        "task-4".into(),
        "Task 4".into(),
        "implement".into(),
        "task-task-4-0".into(),
        String::new(),
        base_tree.clone(),
        end4,
        paths4,
    )
    .await
    .unwrap();
    tokio::fs::write(repo.join("f4.txt"), "landed-4\n")
        .await
        .unwrap();
    // f4_extra.txt still at base-4-extra -> partial write!
    journal.push(rec4.clone());

    svc.store
        .change(&run_id, |_, out| {
            crate::service::checkpoint(out, INTEGRATION_JOURNAL, &journal);
            Ok(())
        })
        .await
        .unwrap();

    // Reconstruct interrupted integrations!
    let recovery = svc.reconstruct_integrations(&run_id).await.unwrap();
    assert_eq!(recovery.landed_task_ids, vec!["task-1", "task-2", "task-3"]);
    assert_eq!(recovery.recovered_already_applied, vec!["task-3"]);
    assert_eq!(recovery.rolled_back_partial, vec!["task-4"]);
    assert_eq!(recovery.pending_task_ids, vec!["task-4"]);
    assert!(recovery.local_edits_preserved);

    // Local edits (both unstaged content and staged index!) MUST be intact.
    assert_eq!(
        tokio::fs::read_to_string(repo.join("local.txt"))
            .await
            .unwrap(),
        "user-unstaged-edit\n"
    );
    assert_eq!(git_out(&repo, &["show", ":local.txt"]).await, "user-staged");
    // Partial task #4 was cleanly reverted to base; tasks 1..3 remain landed.
    assert_eq!(
        tokio::fs::read_to_string(repo.join("f4.txt"))
            .await
            .unwrap(),
        "base-4\n"
    );
    assert_eq!(
        tokio::fs::read_to_string(repo.join("f3.txt"))
            .await
            .unwrap(),
        "landed-3\n"
    );

    // Re-invoking apply_journaled_slice on task #3 MUST be a no-op (never applied twice).
    let before_reapply = tree(&repo).await.unwrap();
    let after_reapply = integration::apply_journaled_slice(&repo, &workers[2], &rec3)
        .await
        .unwrap();
    assert_eq!(before_reapply, after_reapply);

    // Now resume task #4 and task #5 cleanly one at a time.
    let mut updated_journal = svc.integration_journal(&run_id).await.unwrap();
    for (idx, wt) in [(4usize, &workers[3]), (5usize, &workers[4])] {
        let owned = if idx == 4 {
            vec!["f4.txt".into(), "f4_extra.txt".into()]
        } else {
            vec![format!("f{idx}.txt")]
        };
        let (end, paths) = integration::inspect_worker_slice(wt, &base_tree, &owned)
            .await
            .unwrap();
        let seq = updated_journal.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
        let mut rec = integration::plan_integration_record(
            &repo,
            wt,
            seq,
            format!("task-{idx}"),
            format!("Task {idx}"),
            "implement".into(),
            format!("task-task-{idx}-0"),
            String::new(),
            base_tree.clone(),
            end,
            paths,
        )
        .await
        .unwrap();
        let post = integration::apply_journaled_slice(&repo, wt, &rec)
            .await
            .unwrap();
        rec.post_tree = Some(post);
        rec.state = TaskIntegrationState::Landed;
        updated_journal.push(rec);
    }
    for i in 1..=5 {
        assert_eq!(
            tokio::fs::read_to_string(repo.join(format!("f{i}.txt")))
                .await
                .unwrap(),
            format!("landed-{i}\n")
        );
    }
    assert_eq!(
        tokio::fs::read_to_string(repo.join("f4_extra.txt"))
            .await
            .unwrap(),
        "landed-4-extra\n"
    );
    assert_eq!(
        tokio::fs::read_to_string(repo.join("local.txt"))
            .await
            .unwrap(),
        "user-unstaged-edit\n"
    );
    for wt in workers {
        let _ = crate::token_opt::remove_worktree(&repo, &wt).await;
    }
}

#[tokio::test]
async fn ot_06_03_rollback_single_task_preserves_other_landed_tasks_and_local_edits() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({
            "checklist": [{"title": "ok"}],
            "tasks": [
                {"title": "One", "description": "edit a", "owned_files": ["a.txt"]},
                {"title": "Two", "description": "edit b", "owned_files": ["b.txt"]}
            ]
        }),
        AgentRole::Implementer => {
            let file = if turn.prompt.contains("a.txt") {
                "a.txt"
            } else {
                "b.txt"
            };
            std::fs::write(turn.cwd.join(file), format!("updated-{file}\n")).unwrap();
            json!({"summary": "updated"})
        }
        _ => json!({"summary": "done"}),
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("rollback-repo");
    fixture_repo(&repo).await;

    let started = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("tasks", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                ],
                json!({"max_worktrees": 2, "max_parallel_agents": 1}),
            ),
        )
        .await
        .unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    let task_b = done.tasks.iter().find(|t| t.title == "Two").unwrap();

    let rolled = svc
        .rollback_task_integration(&done.run.id, &task_b.id)
        .await
        .unwrap();
    assert_eq!(rolled.state, TaskIntegrationState::RolledBack);
    assert_eq!(
        tokio::fs::read_to_string(repo.join("a.txt")).await.unwrap(),
        "updated-a.txt\n"
    );
    assert_eq!(
        tokio::fs::read_to_string(repo.join("b.txt")).await.unwrap(),
        "base\n"
    );
    assert_eq!(
        tokio::fs::read_to_string(repo.join("user.txt"))
            .await
            .unwrap(),
        "caller also has unstaged changes\n"
    );
    let after = svc.snapshot(&done.run.id).await.unwrap();
    assert_eq!(
        after
            .tasks
            .iter()
            .find(|t| t.id == task_b.id)
            .unwrap()
            .status,
        TaskStatus::Pending
    );
}

// ---- OT-06.26: active flow account usage-limit reset recovery + OT-12.32 ----

#[tokio::test]
async fn ot_06_26_recovers_reset_time_from_active_account_only_resumes_once_and_holds_when_unknown()
{
    // 1. Known reset within budget: consults ONLY the selected flow account,
    //    resumes ONCE, and completes.
    let queried: Arc<Mutex<Vec<ResetQuery>>> = Arc::default();
    let queried_c = Arc::clone(&queried);
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_c = Arc::clone(&attempts);
    let executor = P4ScriptExecutor::with_resets(
        move |_, _| {
            let n = attempts_c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                AgentOutput {
                    error: Some("plan usage limit reached (no reset in message)".into()),
                    error_class: Some("usage_limit".into()),
                    ..AgentOutput::default()
                }
            } else {
                reply_ok(json!({"summary": "resumed after reset"}), Vec::new())
            }
        },
        move |provider, user, account| {
            queried_c.lock().unwrap().push((
                provider.to_string(),
                user.to_string(),
                account.map(str::to_string),
            ));
            // Return reset ONLY for the selected active account ("acct-work").
            if provider == "codex" && account == Some("acct-work") {
                Some(Utc::now() + chrono::Duration::milliseconds(30))
            } else {
                None
            }
        },
    );
    let (svc, _, fs) = setup(executor).await;
    let req = request(
        fs.path(),
        vec![step("plan", StepKind::Plan)],
        json!({
            "roles": {
                "planner": {"provider": "codex", "model": "flagship", "account_id": "acct-work"}
            }
        }),
    );
    let started = svc.start("w".into(), "user-1".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    assert_eq!(
        done.steps[0].output_summary.as_deref(),
        Some("resumed after reset")
    );
    assert_eq!(
        *queried.lock().unwrap(),
        vec![("codex".into(), "user-1".into(), Some("acct-work".into()))]
    );

    // 2. Limit repeats after resuming once -> holds (Paused), never loops forever.
    let attempts2 = Arc::new(AtomicUsize::new(0));
    let attempts2_c = Arc::clone(&attempts2);
    let executor2 = P4ScriptExecutor::with_resets(
        move |_, _| {
            attempts2_c.fetch_add(1, Ordering::SeqCst);
            AgentOutput {
                error: Some("usage limit still active".into()),
                error_class: Some("usage_limit".into()),
                ..AgentOutput::default()
            }
        },
        |_, _, _| Some(Utc::now() + chrono::Duration::milliseconds(15)),
    );
    let (svc2, _, fs2) = setup(executor2).await;
    let started2 = svc2
        .start(
            "w".into(),
            "user-1".into(),
            request(
                fs2.path(),
                vec![step("plan", StepKind::Plan)],
                json!({"roles": {"planner": {"provider": "codex", "account_id": "acct-work"}}}),
            ),
        )
        .await
        .unwrap();
    let paused2 = until(&svc2, &started2.run.id, RunStatus::Paused).await;
    assert_eq!(
        attempts2.load(Ordering::SeqCst),
        2,
        "must resume exactly once"
    );
    assert!(
        paused2
            .run
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("Usage limit persisted after reset recovery")
    );

    // 3. Unknown reset time -> holds immediately (Paused) with 1 attempt.
    let executor3 = P4ScriptExecutor::with_resets(
        |_, _| AgentOutput {
            error: Some("usage limit".into()),
            error_class: Some("usage_limit".into()),
            ..AgentOutput::default()
        },
        |_, _, _| None,
    );
    let (svc3, _, fs3) = setup(executor3).await;
    let started3 = svc3
        .start(
            "w".into(),
            "user-1".into(),
            request(
                fs3.path(),
                vec![step("plan", StepKind::Plan)],
                json!({"roles": {"planner": {"provider": "codex", "account_id": "acct-unknown"}}}),
            ),
        )
        .await
        .unwrap();
    let paused3 = until(&svc3, &started3.run.id, RunStatus::Paused).await;
    assert!(
        paused3
            .run
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("acct-unknown")
    );

    // 4. Reset time exceeds step budget -> holds (Paused) instead of waiting past budget.
    let mut short_step = step("plan", StepKind::Plan);
    short_step.budget_secs = 2;
    let executor4 = P4ScriptExecutor::with_resets(
        |_, _| AgentOutput {
            error: Some("usage limit".into()),
            error_class: Some("usage_limit".into()),
            ..AgentOutput::default()
        },
        |_, _, _| Some(Utc::now() + chrono::Duration::seconds(3600)),
    );
    let (svc4, _, fs4) = setup(executor4).await;
    let started4 = svc4
        .start(
            "w".into(),
            "user-1".into(),
            request(fs4.path(), vec![short_step], json!({})),
        )
        .await
        .unwrap();
    let paused4 = until(&svc4, &started4.run.id, RunStatus::Paused).await;
    assert!(
        paused4
            .run
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("exceeds the step budget")
    );

    // 5. Cancellation during reset wait is honored immediately.
    let wait_started = Arc::new(tokio::sync::Notify::new());
    let wait_started_c = Arc::clone(&wait_started);
    let executor5 = P4ScriptExecutor::with_resets(
        |_, _| AgentOutput {
            error: Some("usage limit".into()),
            error_class: Some("usage_limit".into()),
            ..AgentOutput::default()
        },
        move |_, _, _| {
            wait_started_c.notify_one();
            Some(Utc::now() + chrono::Duration::seconds(20))
        },
    );
    let (svc5, _, fs5) = setup(executor5).await;
    let started5 = svc5
        .start(
            "w".into(),
            "user-1".into(),
            request(fs5.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    wait_started.notified().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    svc5.control(
        &started5.run.id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let cancelled = tokio::time::timeout(
        Duration::from_secs(2),
        until(&svc5, &started5.run.id, RunStatus::Cancelled),
    )
    .await
    .expect("cancellation must interrupt usage-limit wait promptly");
    assert_eq!(cancelled.run.status, RunStatus::Cancelled);
}

#[tokio::test]
async fn ot_06_26_runtime_executor_scoped_usage_resets_and_daemon_with_runner_decoration() {
    // 1. Verify scoped_usage_resets forwards ONLY user_id + account_id,
    //    enforces budget, and allows at most one recovery per flow_turn_id.
    let seen_meta: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen_c = Arc::clone(&seen_meta);
    let raw: crate::UsageResetsLookup = Arc::new(move |_provider, meta| {
        seen_c.lock().unwrap().push(meta.clone());
        Box::pin(async move { Some(Utc::now() + chrono::Duration::seconds(30)) })
    });
    let wrapped = scoped_usage_resets(raw);
    let meta = json!({
        "user_id": "u-1",
        "account_id": "acct-selected",
        "flow_turn_id": "turn-1",
        "reset_budget_secs": 120,
        "other_secret": "must-not-forward"
    });
    assert!(wrapped("claude".into(), meta.clone()).await.is_some());
    // Second call for the same turn_id must return None (resume at most once).
    assert!(wrapped("claude".into(), meta.clone()).await.is_none());
    // Over-budget reset must return None.
    let over_budget = json!({
        "user_id": "u-1",
        "account_id": "acct-selected",
        "flow_turn_id": "turn-2",
        "reset_budget_secs": 5
    });
    assert!(wrapped("claude".into(), over_budget).await.is_none());
    {
        let recorded = seen_meta.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(
            recorded[0],
            json!({"user_id": "u-1", "account_id": "acct-selected"})
        );
    }

    // 2. Verify FlowsService::daemon_with_runner & daemon_with_resets_and_runner
    //    invoke the StepRunner decorator (for OT-12.32 budget wrapping).
    struct CountingDecorator {
        inner: Arc<dyn StepRunner>,
    }
    #[async_trait]
    impl StepRunner for CountingDecorator {
        async fn run(
            &self,
            turn: StepTurn,
            events: mpsc::UnboundedSender<StepEvent>,
            cancel: CancelSignal,
        ) -> Result<StepOutcome> {
            self.inner.run(turn, events, cancel).await
        }
        async fn resume(
            &self,
            thread_id: &Id,
            start_ordinal: u32,
            turn: &StepTurn,
            events: mpsc::UnboundedSender<StepEvent>,
            cancel: CancelSignal,
        ) -> Result<StepOutcome> {
            self.inner
                .resume(thread_id, start_ordinal, turn, events, cancel)
                .await
        }
        async fn close(&self, thread_id: &Id, retain_until: DateTime<Utc>) {
            self.inner.close(thread_id, retain_until).await
        }
        async fn set_retain_until(&self, thread_ids: &[Id], retain_until: DateTime<Utc>) {
            self.inner.set_retain_until(thread_ids, retain_until).await
        }
        async fn release_process(&self, thread_id: &Id) {
            self.inner.release_process(thread_id).await
        }
        async fn delete(&self, thread_id: &Id) {
            self.inner.delete(thread_id).await
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("flows.db"))
        .await
        .unwrap();
    let (events, _) = broadcast::channel(64);
    let manager = Arc::new(otto_sessions::SessionManager::new(
        otto_state::SessionsRepo::new(pool.clone()),
        events.clone(),
        otto_sessions::ProviderRegistry::new(None),
    ));
    let host = SessionManagerHost {
        manager: manager.clone(),
        workspaces: otto_state::WorkspacesRepo::new(pool.clone()),
        publish: Box::new(|_| {}),
        notices: otto_agent_protocol::attention::AttentionNotices::new(
            otto_state::NotificationsRepo::new(pool.clone()),
            Arc::new(|_| {}),
        ),
    };
    let runtime = AgentRuntime::new(
        otto_state::AgentRuntimeRepo::new(pool.clone()),
        Arc::new(host),
        scripted::drivers(),
        RuntimeConfig::default(),
    );

    let decorated = Arc::new(AtomicBool::new(false));
    let decorated_c = Arc::clone(&decorated);
    let _svc = FlowsService::daemon_with_runner(
        pool.clone(),
        events.clone(),
        runtime.clone(),
        manager.clone(),
        temp.path(),
        move |inner| {
            decorated_c.store(true, Ordering::SeqCst);
            Arc::new(CountingDecorator { inner })
        },
    );
    assert!(
        decorated.load(Ordering::SeqCst),
        "daemon_with_runner must pass the StepRunner through decorate"
    );

    let reset_called = Arc::new(AtomicBool::new(false));
    let reset_called_c = Arc::clone(&reset_called);
    let lookup: crate::UsageResetsLookup = Arc::new(move |provider, meta| {
        assert_eq!(provider, "claude");
        assert_eq!(meta["user_id"], "u-9");
        assert_eq!(meta["account_id"], "acct-9");
        reset_called_c.store(true, Ordering::SeqCst);
        Box::pin(async { Some(Utc::now() + chrono::Duration::seconds(60)) })
    });
    let exec = crate::RuntimeFlowExecutor::new_with_resets(
        runtime,
        manager,
        pool,
        events,
        Some(lookup),
        |inner| Arc::new(CountingDecorator { inner }),
    );
    assert!(
        exec.usage_resets_at("claude", "u-9", Some("acct-9"))
            .await
            .is_some()
    );
    assert!(reset_called.load(Ordering::SeqCst));
}

// ---- OT-06.28: reserve independent behavioral checks for final integrated revision ----

#[tokio::test]
async fn ot_06_28_held_out_check_withheld_from_builder_catches_hardcoded_patch_and_preserves_baseline()
 {
    let builder_prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let verify_rounds_seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();

    let bp_c = Arc::clone(&builder_prompts);
    let vr_c = Arc::clone(&verify_rounds_seen);

    let executor = P4ScriptExecutor::new(move |turn, _| {
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return reply_ok(json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return reply_ok(
                json!({
                    "summary": "planned",
                    "tasks": [{
                        "title": "Implement parser",
                        "description": "implement parser in a.txt",
                        "owned_files": ["a.txt"],
                        "checks": ["0"]
                    }],
                    "checklist": [
                        {
                            "title": "Public example passes",
                            "kind": "command",
                            "priority": "high",
                            "command": "run-public-example"
                        }
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            bp_c.lock().unwrap().push(turn.prompt.clone());
            // Hardcoded patch for public example only!
            std::fs::write(turn.cwd.join("a.txt"), "HARDCODED_PUBLIC_ONLY\n").unwrap();
            return reply_ok(
                json!({"summary": "hardcoded for public example"}),
                Vec::new(),
            );
        }
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            let at = turn.prompt.find("Checks: [").unwrap();
            let rows: Vec<Value> = serde_json::Deserializer::from_str(&turn.prompt[at + 8..])
                .into_iter()
                .next()
                .and_then(|r: serde_json::Result<Vec<Value>>| r.ok())
                .unwrap_or_default();
            let titles: Vec<String> = rows
                .iter()
                .filter_map(|r| r["title"].as_str().map(str::to_string))
                .collect();
            vr_c.lock().unwrap().push(titles);

            let content = std::fs::read_to_string(turn.cwd.join("a.txt")).unwrap_or_default();
            let mut replies = Vec::new();
            let mut cmds = Vec::new();
            for row in &rows {
                let cmd = row["command"].as_str().unwrap_or_default();
                // Public example accepts HARDCODED_PUBLIC_ONLY; withheld fixture rejects it!
                let pass = if cmd.contains("withheld-secret-fixture") {
                    content.contains("GENERAL_SOLUTION")
                } else {
                    content.contains("HARDCODED_PUBLIC_ONLY")
                        || content.contains("GENERAL_SOLUTION")
                };
                cmds.push(observed_cmd(
                    cmd,
                    if pass { 0 } else { 1 },
                    if pass {
                        "ok"
                    } else {
                        "mismatch on withheld case"
                    },
                ));
                replies.push(json!({
                    "id": row["id"],
                    "passed": pass,
                    "command": cmd,
                    "evidence": if pass { "ok" } else { "withheld case failed" }
                }));
            }
            return reply_ok(json!({"summary": "verified", "checks": replies}), cmds);
        }
        reply_ok(json!({"summary": "triaged", "triage": []}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("held-out-repo");
    fixture_repo(&repo).await;
    let original_head_tree = crate::token_opt::head_tree(&repo).await.unwrap();
    let original_user_content = tokio::fs::read_to_string(repo.join("user.txt"))
        .await
        .unwrap();

    // Seed a standing held-out behavioral check in the preset config.
    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        json!({
            "verify_fix_rounds": 0,
            "checks": [{
                "title": "Independent withheld behavioral fixture",
                "detail": "Withheld edge-case fixture outside worker context",
                "kind": "command",
                "priority": "high",
                "command": "run-withheld-secret-fixture",
                "held_out": true
            }]
        }),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let waiting = until(&svc, &started.run.id, RunStatus::WaitingInput).await;

    // 1. Builder NEVER saw the held-out check title, fixture, or command!
    {
        let prompts = builder_prompts.lock().unwrap();
        assert!(!prompts.is_empty());
        for p in prompts.iter() {
            assert!(
                !p.contains("withheld-secret-fixture")
                    && !p.contains("Independent withheld behavioral fixture"),
                "held-out check leaked into builder prompt: {p}"
            );
        }
    }

    // Also directly verify slice_brief filters held_out checks even if linked.
    let mut leaked_check = waiting.checks.iter().find(|c| c.held_out).unwrap().clone();
    leaked_check.task_ids.push(waiting.tasks[0].id.clone());
    let brief = slice_brief(&waiting.run, &waiting.tasks[0], &[leaked_check]);
    assert!(!brief.contains("withheld-secret-fixture"));

    // 2. Held-out check ran ONLY on the final integrated revision (after public checks),
    //    never during pre-integration task_checks (round 0).
    {
        let rounds = verify_rounds_seen.lock().unwrap();
        assert!(
            rounds.len() >= 2,
            "expected public then held-out verification rounds: {rounds:?}"
        );
        // Round 0 (task_checks) + public VerifyGate round must not include held-out.
        assert!(
            !rounds[0].iter().any(|t| t.contains("Independent withheld")),
            "pre-integration round must never execute held-out checks: {:?}",
            rounds[0]
        );
        assert!(
            rounds
                .last()
                .unwrap()
                .iter()
                .any(|t| t.contains("Independent withheld")),
            "final integrated round must execute held-out check: {rounds:?}"
        );
    }

    // 3. Public check passed, withheld check FAILED -> WaitingInput (NeedsDecision).
    let public_check = waiting.checks.iter().find(|c| !c.held_out).unwrap();
    let held_out_check = waiting.checks.iter().find(|c| c.held_out).unwrap();
    assert_eq!(public_check.status, CheckStatus::Passed);
    assert_eq!(held_out_check.status, CheckStatus::NeedsDecision);
    assert!(!held_out_check.evidence.last().unwrap().passed);

    // 4. Original baseline (HEAD tree and user.txt) remained untouched.
    assert_eq!(
        crate::token_opt::head_tree(&repo).await.unwrap(),
        original_head_tree
    );
    assert_eq!(
        tokio::fs::read_to_string(repo.join("user.txt"))
            .await
            .unwrap(),
        original_user_content
    );
}

// ---- OT-06.29: heavy-check scheduling (machine capacity + repo locks + anti-starvation) ----

#[tokio::test]
async fn ot_06_29_heavy_lock_runs_independent_repos_concurrently_serializes_same_repo_and_prevents_starvation()
 {
    let lock = Arc::new(HeavyLockManager::new(2));
    let enqueue = |run: &str, agent: &str, repo: &str, slots: Option<usize>| {
        lock.enqueue(AcquireHeavyLockReq {
            run_id: run.into(),
            agent_id: agent.into(),
            command_label: format!("build-{agent}"),
            timeout_secs: None,
            repo_key: Some(repo.into()),
            slots,
        })
        .unwrap()
    };

    // 1. Independent repositories run concurrently up to machine capacity (2).
    let mut repo_a1 = enqueue("run-a", "a1", "/repos/alpha", Some(1));
    let mut repo_b1 = enqueue("run-b", "b1", "/repos/beta", Some(1));
    let lease_a1 = tokio::time::timeout(Duration::from_secs(1), repo_a1.acquire(None))
        .await
        .unwrap()
        .unwrap();
    repo_a1.deliver();
    let lease_b1 = tokio::time::timeout(Duration::from_secs(1), repo_b1.acquire(None))
        .await
        .unwrap()
        .unwrap();
    repo_b1.deliver();
    let st = lock.status();
    assert_eq!(st.max_slots, 2);
    assert_eq!(st.used_slots, 2);
    assert_eq!(st.holders.len(), 2);

    // 2. Competing writes to the same repository (/repos/alpha) MUST serialize
    //    even after /repos/beta frees a machine capacity slot!
    let mut repo_a2 = enqueue("run-a", "a2", "/repos/alpha", Some(1));
    assert!(lock.release(&lease_b1.lease_id));
    assert_eq!(lock.status().used_slots, 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(80), repo_a2.acquire(None))
            .await
            .is_err(),
        "second build on same repository must wait until first releases"
    );
    assert!(lock.release(&lease_a1.lease_id));
    let lease_a2 = tokio::time::timeout(Duration::from_secs(1), repo_a2.acquire(None))
        .await
        .unwrap()
        .unwrap();
    repo_a2.deliver();

    // 3. Anti-starvation: /repos/alpha holds 1 of 2 slots. An older 2-slot
    //    large job on /repos/gamma queues ahead of a newer 1-slot small job on
    //    /repos/delta. The small job MUST NOT jump ahead and starve the older
    //    large job!
    let mut large_gamma = enqueue("run-g", "large-g", "/repos/gamma", Some(2));
    let mut small_delta = enqueue("run-d", "small-d", "/repos/delta", Some(1));

    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let order_g = Arc::clone(&order);
    let order_d = Arc::clone(&order);
    let lock_g = Arc::clone(&lock);
    let h_large = tokio::spawn(async move {
        let lease = large_gamma.acquire(None).await.unwrap();
        large_gamma.deliver();
        order_g.lock().unwrap().push("large-g");
        tokio::time::sleep(Duration::from_millis(25)).await;
        lock_g.release(&lease.lease_id);
    });
    let h_small = tokio::spawn(async move {
        let lease = small_delta.acquire(None).await.unwrap();
        small_delta.deliver();
        order_d.lock().unwrap().push("small-d");
        lease.lease_id
    });

    // While alpha holds 1 slot, small-d must NOT bypass large-g.
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        order.lock().unwrap().is_empty(),
        "newer small job must not starve older large job: {:?}",
        *order.lock().unwrap()
    );

    // Releasing alpha lets large-g acquire both slots FIRST, then small-d!
    assert!(lock.release(&lease_a2.lease_id));
    h_large.await.unwrap();
    let small_lease = tokio::time::timeout(Duration::from_secs(2), h_small)
        .await
        .unwrap()
        .unwrap();
    lock.release(&small_lease);
    assert_eq!(*order.lock().unwrap(), vec!["large-g", "small-d"]);
}

// ---- OT-06.30: coherent subset pull request selection, closure, isolation & recheck ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_30_subset_pr_explains_missing_dependency_builds_isolated_rechecked_subset_and_preserves_excluded_work()
 {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({
            "summary": "planned 3 tasks",
            "goal": "ship schema+consumer cleanly while keeping unrelated work separate",
            "tasks": [
                {
                    "key": "schema",
                    "title": "Add schema",
                    "description": "write schema.txt",
                    "owned_files": ["schema.txt"],
                    "depends_on": []
                },
                {
                    "key": "consumer",
                    "title": "Add consumer",
                    "description": "write consumer.txt using schema",
                    "owned_files": ["consumer.txt"],
                    "depends_on": ["schema"]
                },
                {
                    "key": "unrelated",
                    "title": "Unrelated cleanup",
                    "description": "write unrelated.txt",
                    "owned_files": ["unrelated.txt"],
                    "depends_on": []
                }
            ],
            "checklist": [{"title": "All written", "kind": "inspect", "priority": "high"}]
        }),
        AgentRole::Implementer => {
            if turn.prompt.contains("schema.txt") {
                std::fs::write(turn.cwd.join("schema.txt"), "schema-v2\n").unwrap();
            } else if turn.prompt.contains("consumer.txt") {
                std::fs::write(turn.cwd.join("consumer.txt"), "consumer-uses-schema-v2\n").unwrap();
            } else {
                std::fs::write(turn.cwd.join("unrelated.txt"), "unrelated-done\n").unwrap();
            }
            json!({"summary": "written"})
        }
        _ => json!({"summary": "All three tasks completed."}),
    });

    let (svc, _, fs) = setup(executor).await;
    let remote = fs.path().join("remote.git");
    let repo = fs.path().join("repo");
    tokio::fs::create_dir_all(&remote).await.unwrap();
    git_out(&remote, &["init", "--bare", "-q"]).await;
    tokio::fs::create_dir_all(&repo).await.unwrap();
    git_out(&repo, &["init", "-q", "-b", "main"]).await;
    for (file, body) in [
        ("schema.txt", "schema-v1\n"),
        ("consumer.txt", "consumer-v1\n"),
        ("unrelated.txt", "unrelated-v1\n"),
    ] {
        tokio::fs::write(repo.join(file), body).await.unwrap();
    }
    git_out(&repo, &["add", "."]).await;
    git_out(
        &repo,
        &[
            "-c",
            "user.name=Flow Test",
            "-c",
            "user.email=flow@example.invalid",
            "commit",
            "-qm",
            "Base",
        ],
    )
    .await;
    git_out(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    )
    .await;
    git_out(&repo, &["push", "-q", "origin", "main"]).await;

    let started = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("tasks", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                    step("summary", StepKind::FinalSummary),
                ],
                json!({"max_worktrees": 3, "max_parallel_agents": 2}),
            ),
        )
        .await
        .unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    let id = done.run.id.clone();

    let schema_id = done
        .tasks
        .iter()
        .find(|t| t.title == "Add schema")
        .unwrap()
        .id
        .clone();
    let consumer_id = done
        .tasks
        .iter()
        .find(|t| t.title == "Add consumer")
        .unwrap()
        .id
        .clone();
    let unrelated_id = done
        .tasks
        .iter()
        .find(|t| t.title == "Unrelated cleanup")
        .unwrap()
        .id
        .clone();

    let ctx = Arc::new(PrCtx(
        svc.clone(),
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ));

    // 1. Select consumer while omitting its `schema` dependency -> preview
    //    explains missing dependency, and create refuses with 409 Conflict!
    let (status, bad_preview) = post_pr(
        ctx.clone(),
        &id,
        json!({"dry_run": true, "task_ids": [consumer_id]}),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{bad_preview}");
    let missing = bad_preview["missing_dependencies"].as_array().unwrap();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0]["missing_dep_id"], schema_id);
    assert!(
        bad_preview["subset_error"]
            .as_str()
            .unwrap()
            .contains("Add schema")
    );

    let (status, refused) = post_pr(
        ctx.clone(),
        &id,
        json!({"task_ids": [consumer_id], "title": "Broken subset"}),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{refused}");
    assert!(refused["message"].as_str().unwrap().contains("Add schema"));
    assert!(ctx.2.lock().unwrap().is_empty());

    // 2. Corrected subset [schema, consumer] with failing recheck -> refused!
    let (status, bad_recheck) = post_pr(
        ctx.clone(),
        &id,
        json!({
            "task_ids": [schema_id, consumer_id],
            "title": "Schema + consumer",
            "recheck_command": "echo 'recheck boom' && exit 1"
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{bad_recheck}");
    assert!(
        bad_recheck["message"]
            .as_str()
            .unwrap()
            .contains("recheck failed")
    );
    assert!(ctx.2.lock().unwrap().is_empty());

    // 3. Corrected subset [schema, consumer] built in isolation and rechecked:
    //    the recheck asserts schema.txt & consumer.txt have v2 while
    //    unrelated.txt is STILL v1 inside the isolated subset checkout!
    let (status, created) = post_pr(
        ctx.clone(),
        &id,
        json!({
            "task_ids": [schema_id, consumer_id],
            "title": "Schema + consumer",
            "recheck_command": "grep -q schema-v2 schema.txt && grep -q consumer-uses-schema-v2 consumer.txt && grep -q unrelated-v1 unrelated.txt"
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{created}");
    let branch1 = created["branch"].as_str().unwrap().to_string();
    let tip1 = format!("refs/heads/{branch1}");
    let diff_files = git_out(
        &remote,
        &["diff", "--name-only", &format!("{tip1}^"), &tip1],
    )
    .await;
    let mut files1: Vec<&str> = diff_files.lines().collect();
    files1.sort_unstable();
    assert_eq!(files1, vec!["consumer.txt", "schema.txt"]);
    assert_eq!(
        git_out(&remote, &["show", &format!("{tip1}:unrelated.txt")]).await,
        "unrelated-v1"
    );

    // Excluded work MUST remain preserved in the person's live checkout!
    assert_eq!(
        tokio::fs::read_to_string(repo.join("unrelated.txt"))
            .await
            .unwrap(),
        "unrelated-done\n"
    );

    // 4. Excluded task can still be opened cleanly as its own follow-up subset PR.
    let (status, created2) = post_pr(
        ctx.clone(),
        &id,
        json!({
            "task_ids": [unrelated_id],
            "title": "Unrelated cleanup",
            "recheck_command": "grep -q unrelated-done unrelated.txt && grep -q schema-v1 schema.txt"
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{created2}");
    let branch2 = created2["branch"].as_str().unwrap().to_string();
    assert_ne!(branch1, branch2);
    let tip2 = format!("refs/heads/{branch2}");
    assert_eq!(
        git_out(
            &remote,
            &["diff", "--name-only", &format!("{tip2}^"), &tip2]
        )
        .await,
        "unrelated.txt"
    );
}

// ============================================================================
// Round 2 regression tests for OT-06.02, OT-06.03, OT-06.26, OT-06.28, OT-06.30
// ============================================================================

/// OT-06.02 R2: With semantic overlap and no named joint check configured, an
/// `approved: true` verifier reply with zero observed commands MUST hold
/// integration (never release without observed command evidence).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_02_r2_overlap_without_observed_commands_holds_integration() {
    let executor = P4ScriptExecutor::new(move |turn, _| {
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return reply_ok(json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return reply_ok(
                json!({
                    "summary": "plan",
                    "goal": "edit contract and consumer",
                    "tasks": [
                        {"title": "Contract task", "description": "define UserPayload", "owned_files": ["contract.rs"]},
                        {"title": "Consumer task", "description": "use UserPayload", "owned_files": ["consumer.rs"]}
                    ],
                    "checklist": [
                        {"title": "Inspect only", "kind": "inspect", "priority": "high"}
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            if turn.prompt.contains("Contract task") {
                std::fs::write(
                    turn.cwd.join("contract.rs"),
                    "pub struct UserPayload { pub email: String }\n",
                )
                .unwrap();
                return reply_ok(json!({"summary": "contract done"}), Vec::new());
            }
            if turn.prompt.contains("Consumer task") {
                std::fs::write(
                    turn.cwd.join("consumer.rs"),
                    "pub fn read(p: UserPayload) -> String { p.name }\n",
                )
                .unwrap();
                return reply_ok(json!({"summary": "consumer done"}), Vec::new());
            }
        }
        if turn.prompt.contains("JOINT SEMANTIC CONTRACT VERIFICATION") {
            // Unbacked approval with NO observed commands: must be REJECTED!
            return reply_ok(
                json!({"summary": "looks fine to me", "approved": true, "checks": []}),
                Vec::new(),
            );
        }
        reply_ok(json!({"summary": "ok"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("semantic-no-cmd-repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_parallel_agents": 2, "max_worktrees": 2, "verify_fix_rounds": 0}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let failed = until(&svc, &started.run.id, RunStatus::Failed).await;
    let msg = failed.run.error_message.as_deref().unwrap_or_default();
    assert!(
        msg.contains("no observed passing build or contract command")
            || msg.contains("Semantic conflict held integration"),
        "expected integration hold on missing command evidence, got: {msg}"
    );
}

/// OT-06.03 R2: An external user edit to a file touched by an interrupted
/// `InFlight` integration MUST be preserved untouched, flagging
/// `needs_reconciliation = true` and `diverged_paths` instead of reverse-patching
/// over the user's edit. Also verifies simultaneous multi-repo journal appends
/// never overwrite each other.
#[tokio::test]
async fn ot_06_03_r2_diverged_touched_file_preserved_and_multirepo_journal_serializes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("reconcile-repo");
    fixture_repo(&repo).await;
    std::fs::write(repo.join("a.txt"), "before\n").unwrap();
    let pre_tree = crate::token_opt::tree(&repo).await.unwrap();

    // Simulate a worker worktree with post-apply content "after\n".
    let worker = dir.path().join("worker");
    crate::token_opt::prepare_worktree(&repo, &worker, &pre_tree)
        .await
        .unwrap();
    std::fs::write(worker.join("a.txt"), "after\n").unwrap();
    let worker_end = crate::token_opt::tree(&worker).await.unwrap();

    let rec = crate::engine::integration::plan_integration_record(
        &repo,
        &worker,
        1,
        "task-3".into(),
        "Task 3".into(),
        "implement".into(),
        "task-3-0".into(),
        String::new(),
        pre_tree.clone(),
        worker_end,
        vec!["a.txt".into()],
    )
    .await
    .unwrap();

    // After patch landed (or during crash), user edits a.txt to unknown content!
    std::fs::write(repo.join("a.txt"), "user-custom-edit\n").unwrap();

    let mut journal = vec![rec];
    let report = crate::engine::integration::reconstruct_repo_integrations(&repo, "", &mut journal)
        .await
        .unwrap();
    assert!(report.needs_reconciliation);
    assert_eq!(report.diverged_paths, vec!["a.txt".to_string()]);
    assert_eq!(journal[0].state, TaskIntegrationState::Held);
    // The user's edit MUST remain untouched on disk!
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "user-custom-edit\n"
    );

    // Simultaneous multi-repo journal writes on one run via per-run journal_locks
    // must allocate distinct sequences and keep both records intact.
    let (svc, _, fs) = setup(P4ScriptExecutor::new(|_, _| {
        reply_ok(json!({"summary": "ok"}), Vec::new())
    }))
    .await;
    let req = request(
        fs.path(),
        vec![step("implement", StepKind::Implement)],
        json!({}),
    );
    let run_id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let _ = svc
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("test".into()),
                adopt_reply: false,
            },
        )
        .await;

    let make_rec = |repo_rel: &str, tid: &str| TaskIntegrationRecord {
        seq: 0,
        task_id: tid.into(),
        task_title: format!("Task {tid}"),
        step_key: "implement".into(),
        attempt_key: format!("{tid}-0"),
        repo_rel: repo_rel.into(),
        worker_base_tree: "b".into(),
        worker_end_tree: "e".into(),
        pre_tree: "b".into(),
        post_tree: Some("e".into()),
        paths: vec!["x.txt".into()],
        before_blobs: std::collections::BTreeMap::new(),
        after_blobs: std::collections::BTreeMap::new(),
        state: TaskIntegrationState::Landed,
        updated_at: Utc::now(),
    };
    let svc1 = svc.clone();
    let svc2 = svc.clone();
    let rid1 = run_id.clone();
    let rid2 = run_id.clone();
    let (r1, r2) = tokio::join!(
        async move {
            let _g = svc1.journal_locks.lock(&rid1).await;
            let mut j = svc1.integration_journal(&rid1).await.unwrap();
            let mut rec = make_rec("repo-a", "t-a");
            rec.seq = j.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
            j.push(rec);
            svc1.store
                .change(&rid1, |_, out| {
                    crate::service::checkpoint(out, crate::engine::INTEGRATION_JOURNAL, &j);
                    Ok(())
                })
                .await
                .unwrap();
        },
        async move {
            let _g = svc2.journal_locks.lock(&rid2).await;
            let mut j = svc2.integration_journal(&rid2).await.unwrap();
            let mut rec = make_rec("repo-b", "t-b");
            rec.seq = j.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
            j.push(rec);
            svc2.store
                .change(&rid2, |_, out| {
                    crate::service::checkpoint(out, crate::engine::INTEGRATION_JOURNAL, &j);
                    Ok(())
                })
                .await
                .unwrap();
        }
    );
    let _ = (r1, r2);
    let final_j = svc.integration_journal(&run_id).await.unwrap();
    assert_eq!(
        final_j.len(),
        2,
        "both multi-repo records must be preserved"
    );
    assert_ne!(final_j[0].seq, final_j[1].seq);
}

/// OT-06.26 R2: `scoped_usage_resets` and `FlowTurn.remaining_budget_secs` must
/// honor step overrides and remaining active time in BOTH directions:
/// - Small default (5s) + large step override (120s) + reset 30s away -> ALLOWED
/// - Large default (120s) + small step override (10s) or 0s remaining + reset 30s away -> REJECTED
#[tokio::test]
async fn ot_06_26_r2_effective_step_budget_honored_in_both_directions() {
    let reset_30s = Utc::now() + chrono::Duration::seconds(30);
    let wrapped = crate::executor::scoped_usage_resets(Arc::new(move |_, _| {
        Box::pin(async move { Some(reset_30s) })
    }));

    // Direction 1: default=5s, step override=120s (remaining 120s) -> reset 30s away MUST be allowed!
    let allowed = wrapped(
        "claude".into(),
        json!({
            "user_id": "u",
            "account_id": "acct-a",
            "flow_turn_id": "turn-dir-1",
            "reset_budget_secs": 120
        }),
    )
    .await;
    assert_eq!(allowed, Some(reset_30s));

    // Direction 2: default=120s, step override=10s (remaining 10s) -> reset 30s away MUST be rejected!
    let rejected_small = wrapped(
        "claude".into(),
        json!({
            "user_id": "u",
            "account_id": "acct-a",
            "flow_turn_id": "turn-dir-2",
            "reset_budget_secs": 10
        }),
    )
    .await;
    assert_eq!(rejected_small, None);

    // Exhausted finite budget (remaining = 0s) MUST also reject (never treated as unlimited)!
    let rejected_zero = wrapped(
        "claude".into(),
        json!({
            "user_id": "u",
            "account_id": "acct-a",
            "flow_turn_id": "turn-dir-3",
            "reset_budget_secs": 0
        }),
    )
    .await;
    assert_eq!(rejected_zero, None);

    // Also verify the engine passes effective `remaining_budget_secs` on `FlowTurn`
    // using the step override (120s) instead of `default_step_budget_secs` (5s).
    let seen_remaining: Arc<Mutex<Vec<Option<u64>>>> = Arc::default();
    let seen_c = Arc::clone(&seen_remaining);
    let executor = P4ScriptExecutor::new(move |turn, _| {
        seen_c.lock().unwrap().push(turn.remaining_budget_secs);
        reply_ok(json!({"summary": "done"}), Vec::new())
    });
    let (svc, _, fs) = setup(executor).await;
    let mut s = step("plan", StepKind::Plan);
    s.budget_secs = 120;
    let req = request(fs.path(), vec![s], json!({"default_step_budget_secs": 5}));
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let _ = until(&svc, &started.run.id, RunStatus::Completed).await;
    let captured = seen_remaining.lock().unwrap();
    assert!(
        captured.iter().any(|b| b.is_some_and(|v| v >= 115)),
        "expected step override remaining budget (~120s) on FlowTurn, got {captured:?}"
    );
}

/// OT-06.28 R2: Persisted `held_out = true` checks survive SQLite reload
/// atomically before planning and before final verification.
#[tokio::test]
async fn ot_06_28_r2_held_out_flag_persists_atomically_across_reload() {
    let (svc, _, fs) = setup(P4ScriptExecutor::new(|_, _| {
        reply_ok(json!({"summary": "ok"}), Vec::new())
    }))
    .await;
    let req = request(
        fs.path(),
        vec![step("plan", StepKind::Plan)],
        json!({
            "checks": [{
                "title": "Persisted withheld check",
                "detail": "Must stay held_out after DB reload",
                "kind": "command",
                "priority": "high",
                "command": "exit 1",
                "held_out": true
            }]
        }),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let reloaded = svc.store.snapshot(&started.run.id).await.unwrap();
    let check = reloaded
        .checks
        .iter()
        .find(|c| c.title == "Persisted withheld check")
        .expect("check must be persisted");
    assert!(check.held_out, "held_out must survive SQLite reload");

    // Adding a user check with held_out = true also survives reload.
    let added = svc
        .add_check(
            &started.run.id,
            AddFlowCheckReq {
                title: "User withheld check".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("true".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: Vec::new(),
                held_out: true,
                question_id: None,
            },
        )
        .await
        .unwrap();
    let reloaded2 = svc.store.snapshot(&started.run.id).await.unwrap();
    assert!(
        reloaded2
            .checks
            .iter()
            .find(|c| c.id == added.id)
            .unwrap()
            .held_out
    );
}

/// OT-06.30 R2: Calling PR create for a changed subset without `recheck_command`
/// derives runnable checks if present and refuses publication if none can be
/// derived or if the derived check fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_30_r2_subset_pr_requires_explicit_or_derived_recheck() {
    let executor = P4ScriptExecutor::new(move |turn, _| {
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return reply_ok(json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return reply_ok(
                json!({
                    "summary": "two independent tasks",
                    "goal": "edit a and b",
                    "tasks": [
                        {"key": "t1", "title": "Edit A", "description": "edit a.txt", "owned_files": ["a.txt"], "depends_on": []},
                        {"key": "t2", "title": "Edit B", "description": "edit b.txt", "owned_files": ["b.txt"], "depends_on": []}
                    ],
                    "checklist": [
                        {"title": "Inspect only", "kind": "inspect", "priority": "high"}
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            if turn.prompt.contains("Edit A") {
                std::fs::write(turn.cwd.join("a.txt"), "a-done\n").unwrap();
                return reply_ok(json!({"summary": "a done"}), Vec::new());
            }
            if turn.prompt.contains("Edit B") {
                std::fs::write(turn.cwd.join("b.txt"), "b-done\n").unwrap();
                return reply_ok(json!({"summary": "b done"}), Vec::new());
            }
        }
        reply_ok(json!({"summary": "ok"}), Vec::new())
    });
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("subset-recheck-repo");
    fixture_repo(&repo).await;
    let remote = fs.path().join("remote.git");
    git_out(fs.path(), &["init", "--bare", remote.to_str().unwrap()]).await;
    git_out(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    )
    .await;
    git_out(&repo, &["push", "-u", "origin", "HEAD:main"]).await;

    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_parallel_agents": 2, "max_worktrees": 2}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    let t1_id = done
        .tasks
        .iter()
        .find(|t| t.title == "Edit A")
        .unwrap()
        .id
        .clone();

    let ctx = Arc::new(PrCtx(
        svc.clone(),
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ));
    // With only an `inspect` check and NO `recheck_command`, changed subset create MUST refuse!
    let (status, body) = post_pr(
        ctx.clone(),
        &started.run.id,
        json!({
            "task_ids": [t1_id],
            "title": "Only A without recheck"
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("recheck"),
        "expected recheck refusal, got {body}"
    );
}

/// OT-06.02 (post-R2): When no named joint check is configured, a passing
/// unrelated/inspection command (`pwd`, `ls`, `git status`) MUST keep
/// integration held; only an observed passing contract or build command
/// (`cargo test`) on the combined tree releases integration.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_02_post_r2_unrelated_pwd_command_keeps_integration_held_and_real_build_releases() {
    let make_executor = |joint_cmd: &'static str| {
        P4ScriptExecutor::new(move |turn, _| {
            if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
                return reply_ok(json!({"summary": "ok", "checklist": []}), Vec::new());
            }
            if turn.prompt.contains("Write the blueprint") {
                return reply_ok(
                    json!({
                        "summary": "plan",
                        "goal": "edit contract and consumer",
                        "tasks": [
                            {"title": "Contract task", "description": "define UserPayload", "owned_files": ["contract.rs"]},
                            {"title": "Consumer task", "description": "use UserPayload", "owned_files": ["consumer.rs"]}
                        ],
                        "checklist": [
                            {"title": "Inspect only", "kind": "inspect", "priority": "high"}
                        ]
                    }),
                    Vec::new(),
                );
            }
            if turn.role == AgentRole::Implementer {
                if turn.prompt.contains("Contract task") {
                    std::fs::write(
                        turn.cwd.join("contract.rs"),
                        "pub struct UserPayload { pub email: String }\n",
                    )
                    .unwrap();
                    return reply_ok(json!({"summary": "contract done"}), Vec::new());
                }
                if turn.prompt.contains("Consumer task") {
                    std::fs::write(
                        turn.cwd.join("consumer.rs"),
                        "pub fn read(p: UserPayload) -> String { p.email }\n",
                    )
                    .unwrap();
                    return reply_ok(json!({"summary": "consumer done"}), Vec::new());
                }
            }
            if turn.prompt.contains("JOINT SEMANTIC CONTRACT VERIFICATION") {
                return reply_ok(
                    json!({"summary": "checked", "approved": true, "checks": []}),
                    vec![ObservedCommand {
                        command: joint_cmd.to_string(),
                        exit_code: Some(0),
                        passed: true,
                        output_tail: Some("ok".to_string()),
                    }],
                );
            }
            reply_ok(json!({"summary": "ok"}), Vec::new())
        })
    };

    // Part A: successful `pwd` alone must KEEP integration held!
    let (svc_pwd, _, fs_pwd) = setup(make_executor("pwd")).await;
    let repo_pwd = fs_pwd.path().join("semantic-pwd-repo");
    fixture_repo(&repo_pwd).await;
    let req_pwd = request(
        &repo_pwd,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_parallel_agents": 2, "max_worktrees": 2, "verify_fix_rounds": 0}),
    );
    let started_pwd = svc_pwd
        .start("w".into(), "u".into(), req_pwd)
        .await
        .unwrap();
    let failed_pwd = until(&svc_pwd, &started_pwd.run.id, RunStatus::Failed).await;
    let msg = failed_pwd.run.error_message.as_deref().unwrap_or_default();
    assert!(
        msg.contains("no observed passing build or contract command")
            || msg.contains("Semantic conflict held integration"),
        "passing `pwd` must NOT release integration, got: {msg}"
    );

    // Part B: successful real contract/build command (`cargo test --lib`) releases integration!
    let (svc_ok, _, fs_ok) = setup(make_executor("cargo test --lib")).await;
    let repo_ok = fs_ok.path().join("semantic-build-repo");
    fixture_repo(&repo_ok).await;
    let req_ok = request(
        &repo_ok,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_parallel_agents": 2, "max_worktrees": 2, "verify_fix_rounds": 0}),
    );
    let started_ok = svc_ok.start("w".into(), "u".into(), req_ok).await.unwrap();
    let done_ok = until(&svc_ok, &started_ok.run.id, RunStatus::Completed).await;
    assert_eq!(done_ok.run.status, RunStatus::Completed);
}
