//! Live tests of "Try on controller (Replay)" and "Diagnose with an agent"
//! against the Jenkins sandbox (`dev/jenkins-sandbox`): the default job of a
//! remote, an edited script replayed and its new build found, the Rebuild-only
//! user, and a failed build's diagnosis context (bounded, redacted). SKIPS
//! (passes with a note) when the sandbox is down, like `sandbox.rs`.
#![allow(clippy::disallowed_methods)] // tests: plain sync fs is fine

use std::collections::HashMap;
use std::time::Duration;

use otto_jenkins::client::{JenkinsClient, Target};
use otto_jenkins::{actions, builds, diagnose, nodes, replay};

const APP: &str = "team/app";
/// A fake GitHub token: the redaction must catch it in the agent's context.
const FAKE_SECRET: &str = "ghp_0123456789abcdefghijABCDEFGHIJ012345";

fn sandbox_env() -> Option<HashMap<String, String>> {
    let path = std::env::var("OTTO_JENKINS_SANDBOX_ENV").unwrap_or_else(|_| {
        let tmp = std::env::var("TMPDIR").unwrap_or("/tmp".into());
        format!("{}/otto-jenkins-sandbox.env", tmp.trim_end_matches('/'))
    });
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("SKIP: no Jenkins sandbox env file at {path}");
        return None;
    };
    Some(
        text.lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

fn client(env: &HashMap<String, String>, user: &str, token_key: &str) -> JenkinsClient {
    JenkinsClient::new(&Target {
        url: env["JENKINS_SANDBOX_URL"].clone(),
        username: user.into(),
        token: env[token_key].clone(),
        allow_private: true,
        proxy: None,
    })
    .unwrap()
}

async fn builder() -> Option<(HashMap<String, String>, JenkinsClient)> {
    let env = sandbox_env()?;
    let c = client(&env, "otto-builder", "OTTO_JS_BUILDER_TOKEN");
    match builds::list_builds(&c, APP, 1).await {
        Ok(b) if !b.is_empty() => Some((env, c)),
        other => {
            eprintln!("SKIP: sandbox down or {APP} never built ({other:?})");
            None
        }
    }
}

async fn wait_done(c: &JenkinsClient, n: u64) {
    for _ in 0..240 {
        if !builds::build_detail(c, APP, n)
            .await
            .unwrap()
            .summary
            .building
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("{APP} #{n} did not finish");
}

async fn run_app(c: &JenkinsClient, params: &[(&str, &str)]) -> u64 {
    let params: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let qid = actions::trigger(c, APP, &params)
        .await
        .unwrap()
        .queue_id
        .unwrap();
    for _ in 0..240 {
        if let Some(n) = nodes::queue_item(c, qid).await.unwrap().build_number {
            wait_done(c, n).await;
            return n;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("queue item {qid} never started");
}

#[tokio::test]
async fn an_edited_jenkinsfile_replays_against_the_jobs_build() {
    let Some((env, c)) = builder().await else {
        return;
    };
    // The project's remote picks team/app (ssh spelling of the same remote).
    let t = replay::replay_targets(
        &c,
        Some("git@otto-jenkins-sandbox-git:app.git"),
        Some("main"),
    )
    .await
    .unwrap();
    assert_eq!(t.default.as_deref(), Some(APP), "{t:?}");
    let base = run_app(&c, &[]).await;

    let form = actions::replay_form(&c, APP, base).await.unwrap();
    assert!(form.can_replay);
    let mark = format!("otto-replay-{}", std::process::id());
    let edited = form.main_script.replace(
        "sayHello(params.GREETING)",
        &format!("sayHello(params.GREETING)\n                echo '{mark}'"),
    );
    assert_ne!(
        edited, form.main_script,
        "the fixture's Build stage changed"
    );
    let next = replay::post_replay(&c, APP, base, &edited).await.unwrap();
    let started = replay::follow_replayed(&c, APP, base, next).await;
    let n = match (started.number, started.queue_id) {
        (Some(n), _) => n,
        (None, Some(q)) => loop {
            if let Some(n) = nodes::queue_item(&c, q).await.unwrap().build_number {
                break n;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        },
        (None, None) => panic!("the replayed build was not found"),
    };
    wait_done(&c, n).await;
    let d = builds::build_detail(&c, APP, n).await.unwrap();
    assert!(
        d.causes.iter().any(|c| c == &format!("Replayed #{base}")),
        "{:?}",
        d.causes
    );
    let log = c
        .get(&format!("job/team/job/app/{n}/consoleText"))
        .await
        .unwrap()
        .text();
    assert!(log.contains(&mark), "the edit ran");

    // The Rebuild-only user: the replay page offers Rebuild, and replay is refused.
    let noreplay = client(&env, "otto-builder-noreplay", "OTTO_JS_NOREPLAY_TOKEN");
    assert!(
        !actions::replay_form(&noreplay, APP, base)
            .await
            .unwrap()
            .can_replay
    );
    let refused = replay::post_replay(&noreplay, APP, base, &edited)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("not replay it"), "{refused}");
}

#[tokio::test]
async fn a_failed_builds_diagnosis_is_bounded_and_redacted() {
    let Some((_, c)) = builder().await else {
        return;
    };
    let n = run_app(&c, &[("FAIL_TESTS", "true"), ("GREETING", FAKE_SECRET)]).await;
    let ctx = diagnose::diagnose_context(&c, APP, n).await.unwrap();
    assert_eq!(ctx.result.as_deref(), Some("FAILURE"));
    assert_eq!(ctx.failing_stage.as_deref(), Some("Unit"));
    assert_eq!(ctx.log_source, "stage");
    assert!(ctx.log.contains("npm test failed"), "{}", ctx.log);
    assert!(
        ctx.stages
            .iter()
            .any(|s| s.trim_start().starts_with("Unit: fail")),
        "{:?}",
        ctx.stages
    );
    assert!(
        ctx.tests.iter().any(|t| t.contains("divides")),
        "{:?}",
        ctx.tests
    );
    assert!(
        ctx.remotes.iter().any(|r| r.ends_with("/app.git")),
        "{:?}",
        ctx.remotes
    );
    let greeting = ctx
        .parameters
        .iter()
        .find(|p| p.name == "GREETING")
        .unwrap();
    assert_eq!(greeting.value, "[redacted]");
    assert!(ctx.redacted >= 1);
    let all = serde_json::to_string(&ctx).unwrap();
    assert!(!all.contains(FAKE_SECRET), "the secret reached the context");
}
