//! The rules' quick fixes against the sandbox controller's Declarative linter
//! (design `jenkins-devops.md` §4 "Layer 2", R2): every fix output of every
//! rule fixture lints clean, and after all fixes no rule fires. SKIPS when the
//! sandbox is down (see tests/sandbox.rs); run
//! `cargo test -p otto-jenkins --test sandbox_rules -- --nocapture`.
#![allow(clippy::disallowed_methods)] // tests: plain sync fs is fine

use otto_jenkins::client::{JenkinsClient, Target};
use otto_jenkins::dsl;
use otto_jenkins::pipeline;
use otto_jenkins::rules::{self, Edit, Fix};

const ALL_SIX: &str = include_str!("fixtures/all-six.Jenkinsfile");
/// Stage environments, a def, a withEnv and an environment override of a
/// parameter (only one JX002 is fixable), cd / export / exit between sh steps
/// (merged into subshells) and an image pinned on its withRegistry registry.
const SCOPED: &str = include_str!("fixtures/scoped.Jenkinsfile");

async fn reader() -> Option<JenkinsClient> {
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
    let get = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('=').map(str::to_string))
    };
    let c = JenkinsClient::new(&Target {
        url: get("JENKINS_SANDBOX_URL")?,
        username: "otto-reader".into(),
        token: get("OTTO_JS_READER_TOKEN")?,
        allow_private: true,
    })
    .ok()?;
    match c.get("api/json?tree=_class").await {
        Ok(_) => Some(c),
        Err(e) => {
            eprintln!("SKIP: Jenkins sandbox is down ({e})");
            None
        }
    }
}

fn apply(text: &str, edits: &[Edit]) -> String {
    let mut edits = edits.to_vec();
    edits.sort_by_key(|e| std::cmp::Reverse(e.span.start));
    let mut out = text.to_string();
    for e in edits {
        out.replace_range(e.span.start..e.span.end, &e.text);
    }
    out
}

/// Apply the first offered fix until none is left; every step's text in order.
fn fix_steps(text: &str) -> Vec<(String, String)> {
    let mut text = text.to_string();
    let mut steps = Vec::new();
    while let Some(f) = rules::check(&dsl::parse(&text))
        .into_iter()
        .find(|f| f.fix.is_some())
    {
        text = match f.fix.unwrap() {
            Fix::Edits { edits, .. } => apply(&text, &edits),
            // The digest itself is the registry's (registry::digest, live-tested apart).
            Fix::PinImage { image, span, .. } => {
                let name = image.split(':').next().unwrap_or(&image).to_string();
                apply(
                    &text,
                    &[Edit {
                        span,
                        text: format!("{name}@sha256:{}", "0".repeat(64)),
                    }],
                )
            }
        };
        steps.push((f.rule.to_string(), text.clone()));
        assert!(steps.len() < 20, "fixes never converge:\n{text}");
    }
    steps
}

#[tokio::test]
async fn every_quick_fix_output_lints_clean_on_the_controller() {
    let Some(c) = reader().await else { return };
    let fixtures = [
        SCOPED.to_string(),
        ALL_SIX.to_string(),
        // Each rule alone (the others satisfied), in other shapes than ALL_SIX.
        "pipeline {\n  agent any\n  stages {\n    stage('A') {\n      steps {\n        echo 'one'\n        echo 'two'\n      }\n    }\n  }\n}\n".into(),
        "pipeline {\n    agent { label 'linux' }\n    options { buildDiscarder(logRotator(numToKeepStr: '5')) }\n    stages {\n        stage('A') {\n            steps {\n                withCredentials([usernamePassword(credentialsId: 'demo-user', usernameVariable: 'U', passwordVariable: 'P')]) {\n                    sh \"\"\"\n                        echo \\$HOME\n                        login -u ${U} -p ${env.P} 'it\\'s'\n                    \"\"\"\n                }\n                sh script: \"echo ${params.TARGET}\", label: 'deploy'\n            }\n        }\n    }\n}\n".into(),
    ];
    for fixture in fixtures {
        // The findings Otto offers no fix for, by design.
        let unfixable = if fixture == SCOPED { 3 } else { 0 };
        let lint = pipeline::lint(&c, &fixture).await.expect("lint");
        assert!(
            lint.ok,
            "the fixture itself must be valid: {:?}\n{fixture}",
            lint.errors
        );
        let steps = fix_steps(&fixture);
        assert!(!steps.is_empty(), "no fix offered for\n{fixture}");
        for (rule, text) in &steps {
            let lint = pipeline::lint(&c, text).await.expect("lint");
            assert!(
                lint.ok,
                "after the {rule} fix the controller refuses: {:?}\n{text}",
                lint.errors
            );
        }
        let last = &steps.last().unwrap().1;
        let left: Vec<_> = rules::check(&dsl::parse(last))
            .iter()
            .map(|f| f.rule)
            .collect();
        assert_eq!(left.len(), unfixable, "{left:?} still fire on\n{last}");
        eprintln!(
            "linted clean after {:?}",
            steps.iter().map(|(r, _)| r.as_str()).collect::<Vec<_>>()
        );
    }
}
