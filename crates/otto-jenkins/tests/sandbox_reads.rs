//! Live tests of the agents' read routes' logic against the Jenkins sandbox
//! (`dev/jenkins-sandbox`): a log slice is bounded yet pages to the whole
//! console byte for byte, and the step catalogue is the controller's own.
//! SKIPS (passes with a note) when the sandbox is down, like `sandbox.rs`.
#![allow(clippy::disallowed_methods)] // tests: plain sync fs is fine

use std::collections::HashMap;

use otto_jenkins::client::{job_path, JenkinsClient, Target};
use otto_jenkins::{builds, catalog, pipeline, reads, steps};

const APP: &str = "team/app";

async fn reader() -> Option<JenkinsClient> {
    let path = std::env::var("OTTO_JENKINS_SANDBOX_ENV").unwrap_or_else(|_| {
        let tmp = std::env::var("TMPDIR").unwrap_or("/tmp".into());
        format!("{}/otto-jenkins-sandbox.env", tmp.trim_end_matches('/'))
    });
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("SKIP: no Jenkins sandbox env file at {path}");
        return None;
    };
    let env: HashMap<&str, &str> = text.lines().filter_map(|l| l.split_once('=')).collect();
    let c = JenkinsClient::new(&Target {
        url: env.get("JENKINS_SANDBOX_URL")?.to_string(),
        username: "otto-reader".into(),
        token: env.get("OTTO_JS_READER_TOKEN")?.to_string(),
        allow_private: true,
    })
    .ok()?;
    match builds::list_builds(&c, APP, 1).await {
        Ok(b) if !b.is_empty() => Some(c),
        other => {
            eprintln!("SKIP: sandbox down or {APP} never built ({other:?})");
            None
        }
    }
}

/// The newest finished build of `APP`.
async fn finished(c: &JenkinsClient) -> u64 {
    builds::list_builds(c, APP, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|b| !b.building)
        .expect("a finished build of team/app")
        .number
}

#[tokio::test]
async fn a_log_slice_is_bounded_and_pages_to_the_whole_console() {
    let Some(c) = reader().await else { return };
    let n = finished(&c).await;
    let console = c
        .get(&format!("{}{n}/consoleText", job_path(APP)))
        .await
        .unwrap()
        .text();
    let lines: Vec<&str> = console.split_inclusive('\n').collect();
    assert!(lines.len() > 20, "a real log: {} lines", lines.len());

    // The default read: the last lines, at a line start.
    let tail = reads::console_slice(&c, APP, n, None, 5, 128 * 1024)
        .await
        .unwrap();
    assert_eq!(tail.text, lines[lines.len() - 5..].concat());
    assert!(tail.truncated && !tail.more);

    // A small byte budget: a suffix of the console that starts at a line.
    let small = reads::console_slice(&c, APP, n, None, 2000, 1024)
        .await
        .unwrap();
    assert!(console.ends_with(&small.text) && small.truncated);
    assert!(small.text.len() <= 1024 && !small.text.is_empty());
    assert!(console[..console.len() - small.text.len()].ends_with('\n'));

    // Paging forward from 0 in 1 KiB reads gives the console byte for byte.
    let (mut offset, mut all, mut reads_n) = (0u64, String::new(), 0);
    loop {
        let s = reads::console_slice(&c, APP, n, Some(offset), 2000, 1024)
            .await
            .unwrap();
        assert_eq!(s.start, offset);
        all.push_str(&s.text);
        reads_n += 1;
        offset = s.next_offset.unwrap();
        if !s.more {
            break;
        }
        assert!(reads_n < 500, "paging never ended");
    }
    assert!(reads_n > 3, "1 KiB reads of a {}-byte log", console.len());
    assert_eq!(all, console);

    // A line cap on a forward read stops at whole lines and reads on from there.
    let first = reads::console_slice(&c, APP, n, Some(0), 3, 128 * 1024)
        .await
        .unwrap();
    assert_eq!(first.text, lines[..3].concat());
    assert!(first.more);
    let next = reads::console_slice(&c, APP, n, first.next_offset, 2, 128 * 1024)
        .await
        .unwrap();
    assert_eq!(next.text, lines[3..5].concat());
}

#[tokio::test]
async fn the_step_catalogue_is_the_controllers_own() {
    let Some(c) = reader().await else { return };
    let all = steps::of_catalog(&catalog::fetch(&c, "sandbox", 0).await.unwrap());
    // The editor's catalogue (what the agents now get) has the metasteps; the
    // controller's GDSL alone (what otto.jenkins_steps listed before) has not.
    let gdsl = steps::parse_gdsl(&pipeline::gdsl(&c).await.unwrap());
    for meta in ["archiveArtifacts", "cleanWs"] {
        assert!(all.iter().any(|s| s.name == meta), "{meta}");
        assert!(!gdsl.iter().any(|s| s.name == meta), "{meta} in the GDSL");
    }
    let sh = all.iter().find(|s| s.name == "sh").expect("sh");
    assert!(sh.requires_node && sh.doc == "Shell Script");
    assert!(
        sh.signatures
            .iter()
            .any(|s| s.contains("returnStdout: boolean")),
        "{sh:?}"
    );
    let echo = all.iter().find(|s| s.name == "echo").expect("echo");
    assert!(!echo.requires_node);
    let (hits, _) = steps::search(&all, "credentials", 5);
    assert!(hits.iter().any(|s| s.name == "withCredentials"), "{hits:?}");
    assert!(all.iter().any(|s| s.name == "env" && s.kind == "variable"));
}
