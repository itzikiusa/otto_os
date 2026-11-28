//! Live: the step catalogue from the Jenkins sandbox (`dev/jenkins-sandbox`,
//! design §5). SKIPS when the sandbox is down, like `tests/sandbox.rs`.
//!
//! `OTTO_JENKINS_WRITE_BASELINE=1 cargo test -p otto-jenkins --test catalog_live`
//! regenerates the bundled baseline (`assets/baseline-catalog.json`) from it.
#![allow(clippy::disallowed_methods)] // tests: plain sync fs is fine

use std::collections::HashMap;

use otto_jenkins::catalog::{self, Catalog};
use otto_jenkins::client::{JenkinsClient, Target};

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
    let env: HashMap<&str, &str> = text.lines().filter_map(|l| l.split_once('=')).collect();
    let c = JenkinsClient::new(&Target {
        url: env.get("JENKINS_SANDBOX_URL")?.to_string(),
        username: "otto-reader".into(),
        token: env.get("OTTO_JS_READER_TOKEN")?.to_string(),
        allow_private: true,
        proxy: None,
    })
    .ok()?;
    match c.get("api/json?tree=_class").await {
        Ok(_) => Some(c),
        Err(e) => {
            eprintln!("SKIP: the Jenkins sandbox does not answer ({e})");
            None
        }
    }
}

fn check(cat: &Catalog) {
    for name in [
        "junit",
        "archiveArtifacts",
        "withCredentials",
        "timestamps",
        "sh",
        "cleanWs",
    ] {
        assert!(cat.step(name).is_some(), "{name} is in the catalogue");
    }
    let wc = cat.step("withCredentials").unwrap();
    assert!(wc.block, "withCredentials takes a body");
    assert_eq!(wc.title, "Bind credentials to variables");
    assert_eq!(
        (
            wc.params[0].name.as_str(),
            wc.params[0].required,
            wc.params[0].ty.as_str()
        ),
        ("bindings", true, "List")
    );
    let junit = cat.step("junit").unwrap();
    assert!(junit
        .params
        .iter()
        .any(|p| p.name == "testResults" && p.required && p.ty == "String"));
    assert!(junit
        .params
        .iter()
        .any(|p| p.name == "allowEmptyResults" && !p.required && p.ty == "boolean"));
    let sh = cat.step("sh").unwrap();
    assert!(sh.node && !sh.block);
    assert!(
        sh.params[0].doc.contains("Bourne shell"),
        "{:?}",
        sh.params[0]
    );
    assert!(cat
        .step("archiveArtifacts")
        .unwrap()
        .params
        .iter()
        .any(|p| p.name == "artifacts" && p.required));
    assert!(cat.step("archive").unwrap().advanced);
    let d = &cat.directives;
    assert!(d.options.contains(&"buildDiscarder".into()) && d.options.contains(&"timeout".into()));
    assert!(
        d.stage_options.contains(&"retry".into())
            && !d.stage_options.contains(&"buildDiscarder".into())
    );
    assert_eq!(d.agents, ["any", "label", "none"]);
    assert!(d.when.contains(&"branch".into()) && d.post.contains(&"cleanup".into()));
    assert_eq!(d.triggers, ["upstream", "cron", "pollSCM"]);
    assert!(d.parameters.contains(&"booleanParam".into()) && d.tools.contains(&"maven".into()));
    assert!(
        !d.tools.iter().any(|t| t.contains('.')),
        "class names are left out"
    );
    assert!(cat.env_vars.iter().any(|e| e.name == "BUILD_NUMBER"));
    for g in ["env", "params", "currentBuild", "scm"] {
        assert!(cat.globals.iter().any(|v| v.name == g), "{g}");
    }
}

#[tokio::test]
async fn the_catalogue_comes_from_the_controller_and_is_cached() {
    let Some(c) = reader().await else { return };
    let now = 1_800_000_000;
    let cat = catalog::fetch(&c, "sandbox", now).await.unwrap();
    check(&cat);
    assert_eq!(
        (cat.origin.kind.as_str(), cat.origin.jenkins.as_str()),
        ("controller", "2.580.3")
    );
    eprintln!(
        "catalogue: {} steps, {} globals, {} env vars, {} KiB",
        cat.steps.len(),
        cat.globals.len(),
        cat.env_vars.len(),
        serde_json::to_vec(&cat).unwrap().len() / 1024
    );

    let url = cat.origin.url.as_str();
    assert!(url.ends_with(":18080/"), "{url}");
    let dir = tempfile::tempdir().unwrap();
    let first = catalog::ensure(Ok(c), "ctl-1", "sandbox", url, dir.path(), false, now).await;
    assert_eq!(
        (first.source.as_str(), first.changed, first.error.as_deref()),
        ("controller", true, None)
    );
    assert!(first.steps >= 60);
    assert_eq!(
        catalog::load(Some(dir.path()), Some("ctl-1")).origin.name,
        "sandbox"
    );
    // Within 6 h the cache answers without asking the controller…
    let cached = catalog::ensure(
        Err("offline".into()),
        "ctl-1",
        "sandbox",
        url,
        dir.path(),
        false,
        now + 3600,
    )
    .await;
    assert_eq!((cached.error, cached.checked_at), (None, Some(now * 1000)));
    // A controller moved to another URL is asked again at once.
    let moved = catalog::ensure(
        Err("offline".into()),
        "ctl-1",
        "sandbox",
        "http://127.0.0.1:18099/",
        dir.path(),
        false,
        now + 3600,
    )
    .await;
    assert_eq!(moved.error.as_deref(), Some("offline"));
    // …after it, a controller that cannot be asked leaves the cache in place.
    let stale = catalog::ensure(
        Err("offline".into()),
        "ctl-1",
        "sandbox",
        url,
        dir.path(),
        false,
        now + 7 * 3600,
    )
    .await;
    assert_eq!(
        (stale.source.as_str(), stale.error.as_deref()),
        ("controller", Some("offline"))
    );
    // The same content again: confirmed, not changed.
    let again = catalog::ensure(
        reader().await.ok_or("down".to_string()),
        "ctl-1",
        "sandbox",
        url,
        dir.path(),
        true,
        now + 8 * 3600,
    )
    .await;
    assert_eq!(
        (again.changed, again.fetched_at, again.checked_at),
        (false, Some(now * 1000), Some((now + 8 * 3600) * 1000))
    );
}

#[tokio::test]
async fn write_the_bundled_baseline() {
    if std::env::var("OTTO_JENKINS_WRITE_BASELINE").as_deref() != Ok("1") {
        return;
    }
    let Some(c) = reader().await else { return };
    let mut cat = catalog::fetch(&c, "Otto's Jenkins sandbox", chrono::Utc::now().timestamp())
        .await
        .unwrap();
    check(&cat);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    cat.origin.kind = "baseline".into();
    cat.origin.url.clear();
    cat.origin.plugins = std::fs::read_to_string(root.join("dev/jenkins-sandbox/plugins.txt"))
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();
    let out = root.join("crates/otto-jenkins/assets/baseline-catalog.json");
    std::fs::write(&out, serde_json::to_string_pretty(&cat).unwrap() + "\n").unwrap();
    eprintln!("wrote {} ({} steps)", out.display(), cat.steps.len());
}
