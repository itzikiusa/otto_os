//! Security Review runs: the set-up's steps, who may start one against live
//! targets, lanes an agent declines, and the report without any agent.

use axum::{
    Extension,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use otto_core::auth::{AuthContext, AuthUser, BoxFuture, RoleChecker};
use otto_core::domain::{User, WorkspaceRole};
use tower::ServiceExt;

use super::*;
use crate::security::{JobFinding, ScanReport, SecurityHost, SecurityRunConfig, Verdict};

struct FakeHost;

/// The targets' repository: a folder of another of the person's workspaces.
const OTHER_WORKSPACE_REPO: &str = "/acme/billing-ws/api";

#[async_trait]
impl SecurityHost for FakeHost {
    async fn admit(&self, _: &Id, cfg: &SecurityRunConfig) -> Result<(String, Vec<String>)> {
        if cfg.targets.iter().any(|t| t.target_id == "unconfirmed") {
            return Err(Error::Forbidden("Target cbo-gw is not confirmed.".into()));
        }
        Ok((
            "AUTHORIZED REVIEW: player-gw = https://gw.test (staging), confirmed 2026-12-09."
                .into(),
            vec![OTHER_WORKSPACE_REPO.into()],
        ))
    }

    async fn scan(
        &self,
        _: &ThreadFlowRun,
        _: &SecurityRunConfig,
        _: &CancelSignal,
    ) -> Result<ScanReport> {
        let meta = json!({"severity": "high", "target": "player-gw", "engine": "otto:d6",
            "request_ids": ["req-a", "req-b"]});
        Ok(ScanReport {
            findings: vec![JobFinding {
                finding: ReportFlowFindingReq {
                    lens: "security:d6".into(),
                    severity: Severity::Blocker,
                    title: "Another account reads order 7".into(),
                    claim: "GET /api/orders/7 as playerB returns playerA's order".into(),
                    evidence: "same body for both accounts".into(),
                    ..ReportFlowFindingReq::default()
                },
                verdict: Some(Verdict::Confirmed),
                meta: meta.as_object().unwrap().clone(),
            }],
            notes: vec!["D6 cross-account matrix: 12 routes, 1 confirmed".into()],
            context: vec![(
                "security-routes-player-gw.json".into(),
                vec![json!({"title": "GET /api/orders/{id}"})],
            )],
        })
    }

    async fn run_cases(
        &self,
        _: &ThreadFlowRun,
        _: &SecurityRunConfig,
        caller: &Id,
        _: Value,
    ) -> Result<Value> {
        Ok(json!({"results": [], "caller": caller}))
    }

    async fn targets(&self, _: &ThreadFlowRun, _: &SecurityRunConfig) -> Result<Value> {
        Ok(
            json!([{"name": "player-gw", "title": "player-gw https://gw.test",
            "profiles": [{"name": "playerA", "role": "primary"}]}]),
        )
    }

    async fn request(&self, _: &Id, _: &str) -> Result<Value> {
        Ok(json!({}))
    }
}

fn security(targets: Value, lanes: Value) -> Value {
    json!({"security": {"checks": ["sast"], "lanes": lanes, "targets": targets, "fix": false}})
}

fn review(path: &Path, mut patch: Value) -> StartThreadFlowReq {
    // Match the other mock-executor fixtures. The host's free space must
    // not park a simulated run at the production disk threshold.
    patch
        .as_object_mut()
        .unwrap()
        .entry("min_free_disk_gb")
        .or_insert(json!(0));
    StartThreadFlowReq {
        preset_id: "/security".into(),
        root_session_id: None,
        title: None,
        prompt: "Review the gateways".into(),
        cwd: path.to_string_lossy().into_owned(),
        skills: Vec::new(),
        external_links: Vec::new(),
        instructions: String::new(),
        config_override: Some(patch),
        attachments: Vec::new(),
        branch: None,
        base: None,
    }
}

async fn hosted(executor: Arc<dyn FlowAgentExecutor>) -> (Arc<FlowsService>, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
    svc.set_security_host(Arc::new(FakeHost));
    (svc, fs)
}

#[tokio::test]
async fn a_set_up_puts_the_pentest_between_scan_and_triage_and_reads_only() {
    let (svc, fs) = hosted(MockFlowExecutor::with_held_first_turn()).await;
    let enabled = |snap: &FlowRunSnapshot| -> Vec<String> {
        (snap.run.config.steps.iter())
            .filter(|s| s.enabled)
            .map(|s| s.key.clone())
            .collect()
    };
    let target = json!([{"target_id": "t1", "primary": "p1"}]);
    let with = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), security(target, json!([]))),
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        enabled(&with)[..3],
        ["security_scan", "pentest", "verify_findings"],
        "{:?}",
        enabled(&with)
    );
    assert_eq!(
        enabled(&with)[3..],
        ["final_summary"],
        "report only: no fix tail"
    );
    assert!(with.run.config.read_only);
    // No set-up, or a source-only one: no Pentest step.
    for patch in [json!({}), security(json!([]), json!(["injection"]))] {
        let without = svc
            .start("w".into(), "u".into(), review(fs.path(), patch))
            .await
            .unwrap();
        assert_eq!(enabled(&without)[..2], ["security_scan", "verify_findings"]);
        assert!(!without.run.config.steps.iter().any(|s| s.key == "pentest"));
    }
}

#[tokio::test]
async fn only_a_person_starts_a_review_of_live_targets_and_only_confirmed_ones() {
    let (svc, fs) = hosted(MockFlowExecutor::with_held_first_turn()).await;
    let target = json!([{"target_id": "t1", "primary": "p1"}]);
    // An agent's, MCP or shared credential (the HTTP start passes `is_person`).
    let agent = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), security(target.clone(), json!([]))),
            false,
        )
        .await
        .unwrap_err();
    assert!(matches!(agent, Error::Forbidden(_)), "{agent}");
    // The composer's Enter path with a set-up the wizard never confirmed.
    let stale = json!([{"target_id": "unconfirmed", "primary": null}]);
    let stale = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), security(stale, json!([]))),
            true,
        )
        .await
        .unwrap_err();
    assert!(stale.to_string().contains("not confirmed"), "{stale}");
    let person = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), security(target, json!([]))),
            true,
        )
        .await
        .unwrap();
    let sec = person.run.config.security.unwrap();
    assert!(sec.authorization.starts_with("AUTHORIZED REVIEW"));

    let user = User {
        id: "u".into(),
        username: "u".into(),
        display_name: "U".into(),
        is_root: false,
        disabled: false,
        created_at: Utc::now(),
    };
    let mut auth = AuthContext::automation(&user, "test");
    assert!(auth.is_person());
    for agent in [
        AuthContext {
            managed_session_id: Some("s".into()),
            ..auth.clone()
        },
        AuthContext {
            mcp_session_id: Some("s".into()),
            ..auth.clone()
        },
        AuthContext {
            mcp_only: true,
            ..auth.clone()
        },
        // A share link, and a paired phone (design: phones get 403 here).
        AuthContext {
            scope: Some(otto_core::auth::SessionScope {
                session_id: "s".into(),
                role: WorkspaceRole::Viewer,
                otp_pending: false,
            }),
            ..auth.clone()
        },
        AuthContext {
            device_id: Some("phone".into()),
            ..auth.clone()
        },
    ] {
        assert!(!agent.is_person(), "{agent:?}");
    }
    auth.managed_session_id = None;
    assert!(auth.is_person());
}

#[tokio::test]
async fn a_set_up_reads_repositories_of_its_workspace_or_of_its_targets() {
    let (svc, fs) = hosted(MockFlowExecutor::with_held_first_turn()).await;
    sqlx::query(
        "CREATE TABLE workspaces (id TEXT PRIMARY KEY, name TEXT, root_path TEXT,
         settings_json TEXT, archived INTEGER, created_at TEXT)",
    )
    .execute(&svc.store.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO workspaces VALUES ('w', 'w', ?, '{}', 0, ?)")
        .bind(fs.path().to_string_lossy())
        .bind(Utc::now().to_rfc3339())
        .execute(&svc.store.pool)
        .await
        .unwrap();
    let repos =
        |repo: &Path| json!({"security": {"checks": ["secrets"], "repos": [repo], "fix": false}});
    let outside = tempfile::tempdir().unwrap();
    let refused = svc
        .start(
            "w".into(),
            "u".into(),
            review(fs.path(), repos(outside.path())),
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, Error::Forbidden(_)), "{refused}");
    let inside = fs.path().join("api");
    std::fs::create_dir(&inside).unwrap();
    let started = svc
        .start("w".into(), "u".into(), review(fs.path(), repos(&inside)))
        .await
        .unwrap();
    let canonical = std::fs::canonicalize(&inside).unwrap();
    assert_eq!(
        started.run.config.security.unwrap().repos,
        [canonical.to_string_lossy()]
    );
    // A target's repository may be in another of the person's workspaces;
    // any other folder outside this one is still refused.
    let targeted = |repo: Value| {
        json!({"security": {"checks": ["secrets"], "targets": [{"target_id": "t1"}],
            "repos": [repo], "fix": false}})
    };
    let started = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), targeted(json!(OTHER_WORKSPACE_REPO))),
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        started.run.config.security.unwrap().repos,
        [OTHER_WORKSPACE_REPO]
    );
    let refused = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), targeted(json!(outside.path()))),
            true,
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, Error::Forbidden(_)), "{refused}");
}

#[tokio::test]
async fn cases_from_a_thread_of_another_run_are_refused() {
    struct Roles;
    impl RoleChecker for Roles {
        fn check<'a>(
            &'a self,
            _: &'a User,
            _: &'a Id,
            _: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }
    struct TestCtx(Arc<FlowsService>, Arc<dyn RoleChecker>);
    impl crate::FlowsCtx for TestCtx {
        fn flows(&self) -> &Arc<FlowsService> {
            &self.0
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.1
        }
    }
    let (svc, fs) = hosted(MockFlowExecutor::with_held_first_turn()).await;
    let target = json!([{"target_id": "t1", "primary": "p1"}]);
    let held = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), security(target, json!([]))),
            true,
        )
        .await
        .unwrap();
    // Its scanner (the executor's first turn, worker-1) holds the run open.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !svc
            .snapshot(&held.run.id)
            .await
            .unwrap()
            .agents
            .iter()
            .any(|a| a.session_id.as_deref() == Some("worker-1"))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let other = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let other = until(&svc, &other.run.id, RunStatus::Completed).await;
    let other_thread = other.agents[0].session_id.clone().unwrap();
    let user = User {
        id: "u".into(),
        username: "u".into(),
        display_name: "U".into(),
        is_root: false,
        disabled: false,
        created_at: Utc::now(),
    };
    let router = crate::api_router(Arc::new(TestCtx(svc.clone(), Arc::new(Roles))))
        .layer(Extension(AuthUser(user.clone())));
    let call = |session: Option<&str>| {
        let auth = AuthContext {
            managed_session_id: session.map(Into::into),
            ..AuthContext::automation(&user, "test")
        };
        router.clone().layer(Extension(auth)).oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/thread-flows/runs/{}/security/cases", held.run.id))
                .header("content-type", "application/json")
                .body(Body::from(json!({"cases": []}).to_string()))
                .unwrap(),
        )
    };
    for session in [Some(other_thread.as_str()), Some("stranger"), None] {
        let res = call(session).await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{session:?}");
    }
    // An internal MCP credential of a stranger may not read the run's log.
    let mcp = AuthContext {
        mcp_session_id: Some("stranger".into()),
        ..AuthContext::automation(&user, "test")
    };
    let read = router
        .clone()
        .layer(Extension(mcp))
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/thread-flows/runs/{}/security/requests/r1",
                    held.run.id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read.status(), StatusCode::FORBIDDEN);
    let ours = call(Some("worker-1")).await.unwrap();
    assert_eq!(ours.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(ours.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(body["caller"], "worker-1");
}

#[tokio::test]
async fn every_agent_declining_still_completes_with_otto_s_findings_and_coverage() {
    let executor =
        MockFlowExecutor::new(|_, _| json!({"declined": {"reason": "not permitted by my policy"}}));
    let (svc, fs) = hosted(executor.clone()).await;
    let target = json!([{"target_id": "t1", "primary": "p1", "secondary": "p2"}]);
    let lanes = json!(["access_control", "injection"]);
    let started = svc
        .start_by(
            "w".into(),
            "u".into(),
            review(fs.path(), security(target, lanes)),
            true,
        )
        .await
        .unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;

    let pentest = done.steps.iter().find(|s| s.step_key == "pentest").unwrap();
    let summary = pentest.output_summary.as_deref().unwrap();
    for lane in ["L1 Access control", "L3 Injection"] {
        assert!(
            summary.contains(&format!(
                "{lane}: declined by fake/flagship: not permitted by my policy"
            )),
            "{summary}"
        );
    }
    // Otto's confirmed IDOR stands, with its requests, though nobody triaged it.
    let idor = done
        .findings
        .iter()
        .find(|f| f.lens == "security:d6")
        .unwrap();
    assert_eq!(idor.verdict, Some(Verdict::Confirmed));
    assert_eq!(idor.meta["request_ids"], json!(["req-a", "req-b"]));
    let report = done.run.summary_markdown.as_deref().unwrap();
    for part in [
        "No agent wrote this summary",
        "1 confirmed",
        "Requests: req-a, req-b.",
        "## Coverage",
        "D6 cross-account matrix",
        "L1 Access control: declined by fake/flagship",
        "Triage: declined by fake/flagship",
    ] {
        assert!(report.contains(part), "{part} missing from:\n{report}");
    }

    let calls = executor.calls.lock().unwrap();
    let lane = calls
        .iter()
        .find(|t| t.prompt.contains("PENTEST LANE L1"))
        .unwrap();
    for part in [
        "AUTHORIZED REVIEW: player-gw",
        crate::security::RULES,
        "references/pentest-checklist.md",
        "references/closure-and-severity.md",
        "otto.security_run_cases",
        "security-targets.json",
    ] {
        assert!(
            lane.prompt.contains(part),
            "{part} missing from the lane prompt"
        );
    }
    assert!(
        calls
            .iter()
            .all(|t| !t.prompt.contains("Do not probe targets"))
    );
    assert!(calls.iter().all(|t| !t.prompt.contains("password")));
}

#[test]
fn the_export_is_sarif_2_1_0_with_verdicts_and_suppressed_dismissals() {
    let now = Utc::now();
    let finding = |id: &str, verdict, file: &str| ThreadFlowFinding {
        id: id.into(),
        run_id: "r".into(),
        round: 1,
        lens: "security:l1".into(),
        severity: Severity::Major,
        title: format!("finding {id}"),
        file_path: file.into(),
        line_start: Some(88),
        symbol: None,
        claim: "loads by id without an owner check".into(),
        evidence: "case L1-1, req-a".into(),
        fingerprint: format!("fp-{id}"),
        duplicate_of: None,
        status: FindingStatus::Verified,
        verifier_note: Some("orders/handler.go:88 has no owner check".into()),
        assigned_task_id: None,
        reviewer_session_id: None,
        fixer_session_id: None,
        created_at: now,
        updated_at: now,
        verdict,
        meta: json!({"severity": "critical", "request_ids": ["req-a"]})
            .as_object()
            .unwrap()
            .clone(),
    };
    let mut snap: FlowRunSnapshot = serde_json::from_value(json!({
        "run": serde_json::to_value(ThreadFlowRun {
            id: "r".into(), workspace_id: "w".into(), root_session_id: None, preset_id: "security-audit".into(),
            preset_name: "Security Review".into(), title: "t".into(), prompt: "p".into(), cwd: "/".into(),
            status: RunStatus::Completed, current_step_id: None, current_iteration: 1,
            config: FlowPresetConfig::default(), external_links: vec![], skills: vec![], instructions: String::new(),
            context_digest: None, metrics: FlowRunMetrics::default(), summary_markdown: None, comparison: None,
            error_message: None, created_by: "u".into(), created_at: now, updated_at: now, finished_at: None,
            goal: None, pull_requests: vec![], review_scores: vec![], attachments: vec![], directions: vec![], outcome: None, branch: None, base_branch: None, base_sha: None, worktree_path: None, branches: vec![], branch_notice: None, plan_changes: vec![],
 permissions: Vec::new(),
 waits: Vec::new(),
        }).unwrap(),
        "steps": [], "tasks": [], "questions": [], "findings": [], "agents": [],
    }))
    .unwrap();
    snap.findings = vec![
        finding("a", Some(Verdict::Confirmed), "./orders/handler.go"),
        finding("b", Some(Verdict::Dismissed), ""),
    ];
    let sarif = crate::security::sarif(&snap);
    assert_eq!(sarif["version"], "2.1.0");
    assert!(sarif["$schema"].as_str().unwrap().contains("sarif-2.1.0"));
    let run = &sarif["runs"][0];
    assert!(run["tool"]["driver"]["name"].is_string());
    let results = run["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    for r in results {
        // The properties every 2.1.0 result needs, with allowed values.
        assert!(r["message"]["text"].is_string());
        assert!(["none", "note", "warning", "error"].contains(&r["level"].as_str().unwrap()));
        assert!(r["ruleId"].is_string());
    }
    assert_eq!(results[0]["level"], "error", "meta severity critical wins");
    assert_eq!(results[0]["properties"]["verdict"], "confirmed");
    let loc = &results[0]["locations"][0]["physicalLocation"];
    assert_eq!(loc["artifactLocation"]["uri"], "orders/handler.go");
    assert_eq!(loc["region"]["startLine"], 88);
    assert!(results[1].get("locations").is_none());
    assert_eq!(results[1]["suppressions"][0]["kind"], "external");
}
