//! Live tests against the Jenkins sandbox (`dev/jenkins-sandbox`, design §5).
//!
//! Each test SKIPS (passes with a note on stderr) when the sandbox is down:
//! bring it up with `dev/jenkins-sandbox/up.sh` (through the heavy lock) and
//! run `cargo test -p otto-jenkins --test sandbox -- --nocapture`. The env
//! file comes from `OTTO_JENKINS_SANDBOX_ENV`, else
//! `$TMPDIR/otto-jenkins-sandbox.env` (what up.sh writes).
//!
//! Build-running tests take one lock so they never race on "the last build".
#![allow(clippy::disallowed_methods)] // tests: plain sync fs is fine

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::secrets::SecretStore;
use otto_jenkins::builds::{self, StageSource};
use otto_jenkins::client::{JenkinsClient, Target};
use otto_jenkins::controllers::{self, CreateControllerReq, PatchControllerReq, Proof};
use otto_jenkins::{actions, jobs, nodes, pipeline, JenkinsCtx, JenkinsError};

const APP: &str = "team/app";

struct Sandbox {
    url: String,
    env: HashMap<String, String>,
}

impl Sandbox {
    fn token(&self, key: &str) -> String {
        self.env[&format!("OTTO_JS_{key}_TOKEN")].clone()
    }
    fn client(&self, user: &str, key: &str) -> JenkinsClient {
        JenkinsClient::new(&Target {
            url: self.url.clone(),
            username: user.into(),
            token: self.token(key),
            allow_private: true,
        })
        .unwrap()
    }
    fn builder(&self) -> JenkinsClient {
        self.client("otto-builder", "BUILDER")
    }
}

/// The sandbox, or `None` (test skipped) when its env file is missing or
/// the controller does not answer.
async fn sandbox() -> Option<Sandbox> {
    let path = std::env::var("OTTO_JENKINS_SANDBOX_ENV").unwrap_or_else(|_| {
        format!(
            "{}/otto-jenkins-sandbox.env",
            std::env::var("TMPDIR")
                .unwrap_or("/tmp".into())
                .trim_end_matches('/')
        )
    });
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("SKIP: no Jenkins sandbox env file at {path} (run dev/jenkins-sandbox/up.sh)");
        return None;
    };
    let env: HashMap<String, String> = text
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let url = env.get("JENKINS_SANDBOX_URL")?.clone();
    let sb = Sandbox { url, env };
    if !sb.env.contains_key("OTTO_JS_ADMIN_TOKEN") {
        eprintln!("SKIP: the sandbox env file has no tokens yet");
        return None;
    }
    match sb
        .client("otto-reader", "READER")
        .get("api/json?tree=_class")
        .await
    {
        Ok(_) => Some(sb),
        Err(e) => {
            eprintln!("SKIP: Jenkins sandbox is down ({e})");
            None
        }
    }
}

fn build_lock() -> &'static tokio::sync::Mutex<()> {
    static L: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Trigger `APP` and wait for the build it became; returns its number.
async fn run_app(c: &JenkinsClient, params: &[(&str, &str)], wait_done: bool) -> u64 {
    let params: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let t = actions::trigger(c, APP, &params).await.expect("trigger");
    let qid = t.queue_id.expect("queue id from Location");
    let deadline = Instant::now() + Duration::from_secs(90);
    let number = loop {
        let q = nodes::queue_item(c, qid).await.expect("queue item");
        if let Some(n) = q.build_number {
            break n;
        }
        assert!(
            Instant::now() < deadline,
            "queue item {qid} never started: {q:?}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    if wait_done {
        wait_done_build(c, number).await;
    }
    number
}

async fn wait_done_build(c: &JenkinsClient, number: u64) -> builds::BuildDetail {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let d = builds::build_detail(c, APP, number)
            .await
            .expect("build detail");
        if !d.summary.building {
            return d;
        }
        assert!(Instant::now() < deadline, "build {number} never finished");
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

/// A finished build of `APP` exists (Jenkins learns its parameters from it).
async fn ensure_built(c: &JenkinsClient) {
    let list = builds::list_builds(c, APP, 1).await.unwrap();
    if list.is_empty() {
        run_app(c, &[], true).await;
    }
}

#[derive(Clone)]
struct Ctx {
    pool: otto_state::DbPool,
    secrets: Arc<dyn SecretStore>,
}

struct MemSecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemSecrets {
    fn put(&self, key: &str, value: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

impl JenkinsCtx for Ctx {
    fn pool(&self) -> otto_state::DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn data_dir(&self) -> &std::path::Path {
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    }
}

async fn ctx(dir: &std::path::Path) -> Ctx {
    Ctx {
        pool: otto_state::open(&dir.join("otto.db")).await.unwrap(),
        secrets: Arc::new(MemSecrets(Mutex::new(HashMap::new()))),
    }
}

#[tokio::test]
async fn controllers_store_the_token_in_the_keychain_and_test_as_each_user() {
    let Some(sb) = sandbox().await else { return };
    {
        let _g = build_lock().lock().await;
        ensure_built(&sb.builder()).await;
    }
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path()).await;
    let tester = otto_state::UsersRepo::new(ctx.pool.clone())
        .create("tester", "x", "Tester", true)
        .await
        .unwrap()
        .id;
    // (user, env key, build, replay, administer)
    let users = [
        ("admin", "ADMIN", Proof::Yes, Proof::Yes, Proof::Yes),
        ("otto-reader", "READER", Proof::No, Proof::No, Proof::No),
        ("otto-builder", "BUILDER", Proof::Yes, Proof::Yes, Proof::No),
        (
            "otto-builder-noreplay",
            "NOREPLAY",
            Proof::Yes,
            Proof::No,
            Proof::No,
        ),
    ];
    for (user, key, build, replay, admin) in users {
        let c = controllers::create(
            &ctx,
            &tester,
            CreateControllerReq {
                name: format!("sandbox {user}"),
                url: sb.url.clone(),
                username: user.into(),
                token: sb.token(key),
                allow_private: Some(true),
                environment: Some(otto_core::domain::Environment::Prod),
                color: Some("#c00".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            ctx.secrets.get(&format!("jenkins-{}", c.id)).unwrap(),
            Some(sb.token(key))
        );
        let t = controllers::test(&ctx, &c).await;
        eprintln!("{user}: {}", t.message);
        assert!(t.ok, "{user}: {t:?}");
        assert_eq!(t.version.as_deref(), Some("2.580.3"));
        assert_eq!(t.user.as_ref().unwrap().id, user);
        assert_eq!(t.permissions.read, Proof::Yes, "{user}");
        assert_eq!(t.permissions.build, build, "{user} build");
        assert_eq!(t.permissions.replay, replay, "{user} replay");
        assert_eq!(t.permissions.administer, admin, "{user} administer");
        if user != "otto-reader" {
            assert_eq!(t.plugins.graph_view, Proof::Yes);
            assert_eq!(t.plugins.stage_view, Proof::Yes);
        }
    }
    // Edit: a wrong token fails inline with the next step, and is stored.
    let all = controllers::list(&ctx.pool).await.unwrap();
    let c = &all[0];
    let c2 = controllers::update(
        &ctx,
        &c.id,
        PatchControllerReq {
            token: Some("wrong-token".into()),
            color: Some(String::new()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(c2.color, None);
    let t = controllers::test(&ctx, &c2).await;
    assert!(!t.ok);
    assert_eq!(t.problem.as_deref(), Some("auth"));
    assert!(t.message.contains("API Token"), "{}", t.message);
    // Remove: the Keychain item goes with the row.
    controllers::delete(&ctx, &c.id).await.unwrap();
    assert_eq!(ctx.secrets.get(&format!("jenkins-{}", c.id)).unwrap(), None);
    assert!(controllers::get(&ctx.pool, &c.id).await.is_err());
    assert_eq!(controllers::list(&ctx.pool).await.unwrap().len(), 3);
}

#[tokio::test]
async fn the_job_tree_shows_folders_pipelines_multibranch_and_branches() {
    let Some(sb) = sandbox().await else { return };
    let c = sb.client("otto-reader", "READER");
    let tree = jobs::job_tree(&c, None, 3).await.unwrap();
    let team = tree.iter().find(|j| j.name == "team").expect("folder team");
    assert_eq!(team.kind, jobs::JobKind::Folder);
    let kids = team.children.as_ref().unwrap();
    let app = kids.iter().find(|j| j.full_name == "team/app").unwrap();
    assert_eq!(app.kind, jobs::JobKind::Pipeline);
    let svc = kids.iter().find(|j| j.full_name == "team/svc").unwrap();
    assert_eq!(svc.kind, jobs::JobKind::Multibranch);
    let branches: Vec<&str> = svc
        .children
        .as_ref()
        .unwrap()
        .iter()
        .map(|b| b.name.as_str())
        .collect();
    assert!(
        branches.contains(&"main") && branches.contains(&"feature-x"),
        "{branches:?}"
    );
    // One level from a folder.
    let inner = jobs::job_tree(&c, Some("team/svc"), 1).await.unwrap();
    assert!(inner.iter().any(|b| b.full_name == "team/svc/main"));
}

#[tokio::test]
async fn a_parameterized_build_streams_its_log_stages_tests_and_artefacts() {
    let Some(sb) = sandbox().await else { return };
    let _g = build_lock().lock().await;
    let c = sb.builder();
    ensure_built(&c).await;
    let defs = jobs::parameters(&c, APP).await.unwrap();
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["GREETING", "FAIL_TESTS", "TARGET", "SLEEP_SECONDS"]);
    assert_eq!(defs[2].choices, ["dev", "staging"]);
    let marker = format!("otto-live-{}", std::process::id());
    let number = run_app(&c, &[("GREETING", &marker), ("TARGET", "staging")], false).await;
    // Progressive log from offset 0 while it runs, until X-More-Data ends.
    let mut text = String::new();
    let mut offset = 0;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let chunk = builds::progressive_log(&c, APP, number, offset)
            .await
            .unwrap();
        assert!(chunk.next_offset >= offset);
        text.push_str(&chunk.text);
        offset = chunk.next_offset;
        if !chunk.more {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let d = wait_done_build(&c, number).await;
    assert_eq!(d.summary.result.as_deref(), Some("SUCCESS"));
    // The streamed text equals consoleText byte for byte.
    let console = c
        .get(&format!("job/team/job/app/{number}/consoleText"))
        .await
        .unwrap()
        .text();
    assert_eq!(text, console);
    assert!(text.contains(&format!("{marker} from demo-lib")));
    assert!(d
        .parameters
        .iter()
        .any(|p| p.name == "GREETING" && p.value == Some(marker.clone().into())));
    assert!(d.causes.iter().any(|c| c == "Started by user otto-builder"));
    assert!(d.revision.is_some());
    // Stages: Graph View, parallel branches nested under Test.
    let st = builds::stages(&c, APP, number).await.unwrap();
    assert_eq!(st.source, StageSource::GraphView);
    let names: Vec<&str> = st.stages.iter().map(|s| s.name.as_str()).collect();
    assert!(names.ends_with(&["Build", "Test", "Archive"]), "{names:?}");
    let test = st.stages.iter().find(|s| s.name == "Test").unwrap();
    let branches: Vec<&str> = test.children.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(branches, ["Unit", "Lint"]);
    assert!(st.stages.iter().all(|s| s.status == "success"));
    let build_stage = st.stages.iter().find(|s| s.name == "Build").unwrap();
    let stage_log = builds::stage_log(&c, APP, number, &build_stage.id)
        .await
        .unwrap();
    assert!(stage_log.contains("building for staging"), "{stage_log}");
    // Tests and artefacts.
    let tests = builds::test_summary(&c, APP, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((tests.passed, tests.failed), (2, 0));
    assert_eq!(d.artifacts[0].relative_path, "out/app.txt");
    let bytes = builds::download_artifact(&c, APP, number, "out/app.txt")
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"artefact\n");
    assert!(builds::list_builds(&c, APP, 5)
        .await
        .unwrap()
        .iter()
        .any(|b| b.number == number));
}

#[tokio::test]
async fn a_failing_build_reports_the_failed_stage_and_test() {
    let Some(sb) = sandbox().await else { return };
    let _g = build_lock().lock().await;
    let c = sb.builder();
    ensure_built(&c).await;
    let number = run_app(&c, &[("FAIL_TESTS", "true")], true).await;
    let d = builds::build_detail(&c, APP, number).await.unwrap();
    assert_eq!(d.summary.result.as_deref(), Some("FAILURE"));
    let tests = builds::test_summary(&c, APP, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tests.failed, 1);
    assert_eq!(tests.failures[0].name, "divides");
    assert_eq!(
        tests.failures[0].error.as_deref(),
        Some("expected 2 but was 3")
    );
    let st = builds::stages(&c, APP, number).await.unwrap();
    let test = st.stages.iter().find(|s| s.name == "Test").unwrap();
    assert_eq!(test.status, "failure");
    let unit = test.children.iter().find(|s| s.name == "Unit").unwrap();
    let log = builds::stage_log(&c, APP, number, &unit.id).await.unwrap();
    assert!(log.contains("npm test failed"), "{log}");
}

#[tokio::test]
async fn abort_stops_a_sleeping_build_within_seconds() {
    let Some(sb) = sandbox().await else { return };
    let _g = build_lock().lock().await;
    let c = sb.builder();
    ensure_built(&c).await;
    let number = run_app(&c, &[("SLEEP_SECONDS", "300")], false).await;
    // Wait until it is really in the Build stage's sleep.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let log = builds::progressive_log(&c, APP, number, 0).await.unwrap();
        if log.text.contains("+ sleep 300") {
            break;
        }
        assert!(Instant::now() < deadline, "never reached the sleep");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // The queue shows nothing stuck and the agent is busy.
    let agents = nodes::agents(&c).await.unwrap();
    assert!(agents.busy_executors >= 1);
    let agent = agents
        .agents
        .iter()
        .find(|a| a.name == "agent-linux")
        .unwrap();
    assert!(!agent.offline && agent.labels.contains(&"linux".to_string()));
    assert!(nodes::queue(&c).await.is_ok());
    let t0 = Instant::now();
    actions::abort(&c, APP, number).await.unwrap();
    let d = wait_done_build(&c, number).await;
    assert_eq!(d.summary.result.as_deref(), Some("ABORTED"));
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
}

#[tokio::test]
async fn replay_runs_an_edited_script_only_with_the_permission() {
    let Some(sb) = sandbox().await else { return };
    let _g = build_lock().lock().await;
    let c = sb.builder();
    // Replay keeps the base build's parameters: start from a default build.
    let base = run_app(&c, &[], true).await;
    let form = actions::replay_form(&c, APP, base).await.unwrap();
    assert!(form.can_replay);
    assert!(form.main_script.contains("pipeline {"));
    let names: Vec<&str> = form
        .loaded_scripts
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    assert!(names.contains(&"sayHello"), "{names:?}");
    let marker = format!("replayed-by-otto-{}", std::process::id());
    let edited = form
        .main_script
        .replace("sh 'echo lint ok'", &format!("sh 'echo {marker}'"));
    assert_ne!(edited, form.main_script);
    actions::replay(&c, APP, base, &edited, &[]).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    let number = loop {
        let latest = builds::list_builds(&c, APP, 1).await.unwrap()[0].clone();
        if latest.number > base {
            break latest.number;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let d = wait_done_build(&c, number).await;
    assert!(
        d.causes.contains(&format!("Replayed #{base}")),
        "{:?}",
        d.causes
    );
    let log = builds::progressive_log(&c, APP, number, 0)
        .await
        .unwrap()
        .text;
    assert!(log.contains(&marker));
    // Build without Run/Replay: the form is Rebuild-only and replay refuses.
    let nr = sb.client("otto-builder-noreplay", "NOREPLAY");
    assert!(
        !actions::replay_form(&nr, APP, base)
            .await
            .unwrap()
            .can_replay
    );
    let e = actions::replay(&nr, APP, base, &edited, &[])
        .await
        .unwrap_err();
    assert!(matches!(e, JenkinsError::Permission(_)), "{e:?}");
    // Read only: no replay page at all.
    let rd = sb.client("otto-reader", "READER");
    assert!(matches!(
        actions::replay_form(&rd, APP, base).await,
        Err(JenkinsError::NotFound(_))
    ));
}

#[tokio::test]
async fn the_linter_and_the_step_catalogue_answer_a_reader() {
    let Some(sb) = sandbox().await else { return };
    let c = sb.client("otto-reader", "READER");
    let good = "pipeline {\n  agent any\n  stages {\n    stage('Build') {\n      steps { echo 'hi' }\n    }\n  }\n}\n";
    assert!(pipeline::lint(&c, good).await.unwrap().ok);
    let bad = good.replace("steps {", "step {");
    let r = pipeline::lint(&c, &bad).await.unwrap();
    assert!(!r.ok);
    assert_eq!(
        (r.errors[0].line, r.errors[0].column),
        (Some(4), Some(5)),
        "{r:?}"
    );
    let scripted = pipeline::lint(&c, "node { echo 'hi' }").await.unwrap();
    assert!(!scripted.ok && scripted.errors[0].message.contains("'pipeline' step"));
    let gdsl = pipeline::gdsl(&c).await.unwrap();
    assert!(
        gdsl.contains("method(name: 'withCredentials'"),
        "{}",
        &gdsl[..200.min(gdsl.len())]
    );
    assert!(gdsl.contains("method(name: 'sh'"));
}

#[tokio::test]
async fn errors_name_the_problem_and_the_next_step() {
    let Some(sb) = sandbox().await else { return };
    let bad = JenkinsClient::new(&Target {
        url: sb.url.clone(),
        username: "otto-reader".into(),
        token: "not-a-token".into(),
        allow_private: true,
    })
    .unwrap();
    let e = bad.get("api/json").await.unwrap_err();
    assert!(matches!(e, JenkinsError::Auth(_)), "{e:?}");
    let reader = sb.client("otto-reader", "READER");
    let e = actions::trigger(&reader, APP, &[]).await.unwrap_err();
    assert!(matches!(e, JenkinsError::Permission(_)), "{e:?}");
    let e = builds::build_detail(&reader, APP, 999_999)
        .await
        .unwrap_err();
    assert!(matches!(e, JenkinsError::NotFound(_)), "{e:?}");
    // Without the private-address opt-in the loopback controller is refused.
    let e = JenkinsClient::new(&Target {
        url: sb.url.clone(),
        username: "otto-reader".into(),
        token: sb.token("READER"),
        allow_private: false,
    })
    .err()
    .unwrap();
    assert!(matches!(e, JenkinsError::Refused(_)), "{e:?}");
}

/// The console's own calls: the tree carries each job's newest build, the
/// Build link decides who may build (a multibranch's Scan link too), and
/// Rebuild runs the same parameters again ("Rebuilt #N").
#[tokio::test]
async fn the_console_sees_last_builds_who_may_build_and_rebuilds() {
    let Some(sb) = sandbox().await else { return };
    let _g = build_lock().lock().await;
    let c = sb.builder();
    ensure_built(&c).await;
    let marker = format!("otto-rebuild-{}", std::process::id());
    let base = run_app(&c, &[("GREETING", &marker)], true).await;
    let tree = jobs::job_tree(&c, None, 3).await.unwrap();
    let team = tree.iter().find(|j| j.name == "team").unwrap();
    assert!(team.last_build.is_none(), "a folder has no build");
    let app = team
        .children
        .as_ref()
        .unwrap()
        .iter()
        .find(|j| j.full_name == APP)
        .unwrap();
    assert_eq!(app.last_build.as_ref().map(|b| b.number), Some(base));
    for (user, key, may) in [
        ("otto-builder", "BUILDER", true),
        ("otto-builder-noreplay", "NOREPLAY", true),
        ("otto-reader", "READER", false),
    ] {
        let cl = sb.client(user, key);
        assert_eq!(
            jobs::can_build(&cl, APP).await.unwrap(),
            may,
            "{user} on {APP}"
        );
        assert_eq!(
            jobs::can_build(&cl, "team/svc").await.unwrap(),
            may,
            "{user} scan team/svc"
        );
    }
    assert!(matches!(
        actions::rebuild(&sb.client("otto-reader", "READER"), APP, base).await,
        Err(JenkinsError::NotFound(_))
    ));
    // Rebuild as the user who may build but not replay.
    actions::rebuild(&sb.client("otto-builder-noreplay", "NOREPLAY"), APP, base)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let again = loop {
        let newest = builds::list_builds(&c, APP, 1).await.unwrap();
        if let Some(b) = newest.first().filter(|b| b.number > base) {
            break b.number;
        }
        assert!(Instant::now() < deadline, "the rebuild never started");
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let d = wait_done_build(&c, again).await;
    assert!(
        d.causes.iter().any(|x| x == &format!("Rebuilt #{base}")),
        "{:?}",
        d.causes
    );
    assert!(d
        .parameters
        .iter()
        .any(|p| p.name == "GREETING" && p.value == Some(marker.clone().into())));
}
