//! Fixtures: slices of the Jenkins 2.580.3 sandbox's own `pipeline-syntax/html`
//! (`node` with core's unclosed `<dd>`, `sh`, `timestamps`, the advanced `archive`)
//! and `pipeline-syntax/globals` (`env` and its variables).

use super::*;

const STEPS: &str = include_str!("fixtures/steps.html");
const GLOBALS: &str = include_str!("fixtures/globals.html");
const GDSL: &str =
    "method(name: 'timestamps', type: 'Object', params: [body:'Closure'], doc: 'Timestamps')
//Steps that require a node context
method(name: 'sh', type: 'Object', params: [script:'java.lang.String'], doc: 'Shell Script')
method(name: 'newStep', type: 'Object', params: [body:Closure], doc: 'Only in the GDSL')
property(name: 'currentBuild', type: 'org.jenkinsci.plugins.workflow.cps.RunWrapperBinder')
";

#[test]
fn reference_page_steps_parse_with_required_and_optional_parameters() {
    let steps = html::steps(STEPS);
    let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["node", "sh", "timestamps", "archive"],
        "an unclosed <dd> in node's help does not swallow the rest"
    );
    let node = &steps[0];
    assert_eq!(
        (
            node.title.as_str(),
            node.params[0].name.as_str(),
            node.params[0].required
        ),
        ("Allocate node", "label", true)
    );
    assert!(
        node.doc.starts_with("Allocates an executor"),
        "{}",
        node.doc
    );
    let sh = &steps[1];
    let p: Vec<(&str, &str, bool)> = sh
        .params
        .iter()
        .map(|p| (p.name.as_str(), p.ty.as_str(), p.required))
        .collect();
    assert_eq!(
        p,
        [
            ("script", "String", true),
            ("encoding", "String", false),
            ("label", "String", false),
            ("returnStatus", "boolean", false),
            ("returnStdout", "boolean", false)
        ]
    );
    assert!(sh.params[0].doc.starts_with("Runs a Bourne shell script"));
    assert!(
        sh.params[4].doc.contains("`.trim()`"),
        "code spans become Markdown: {}",
        sh.params[4].doc
    );
    assert!(!sh.advanced && steps[3].advanced);
}

#[test]
fn globals_page_gives_variables_and_environment_names() {
    let (vars, env) = html::globals(GLOBALS);
    assert_eq!(
        vars.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
        ["env", "params"]
    );
    assert!(vars[0].doc.contains("`env.VARNAME`"));
    assert!(
        !vars[0].doc.contains("BRANCH_NAME"),
        "the variable list is not in env's doc"
    );
    let names: Vec<&str> = env.iter().map(|e| e.name.as_str()).collect();
    assert!(
        names.contains(&"BRANCH_NAME") && names.contains(&"BUILD_NUMBER"),
        "{names:?}"
    );
    assert!(env
        .iter()
        .find(|e| e.name == "BRANCH_NAME")
        .unwrap()
        .doc
        .starts_with("For a multibranch project"));
}

#[test]
fn build_merges_body_and_node_scope_from_the_gdsl() {
    let (steps, globals, _) = build(GDSL, STEPS, GLOBALS);
    let get = |n: &str| steps.iter().find(|s| s.name == n).unwrap();
    assert!(get("timestamps").block && !get("timestamps").node);
    assert!(get("sh").node && !get("sh").block);
    assert!(get("newStep").block, "a GDSL-only step is kept");
    assert!(globals.iter().any(|g| g.name == "currentBuild"));
}

#[test]
fn linter_messages_list_the_valid_values() {
    let opts = "Invalid option type \"ottoProbeUnknown\". Valid option types: [buildDiscarder, timeout, timestamps] @ line 2, column 12.";
    assert_eq!(listed(opts), ["buildDiscarder", "timeout", "timestamps"]);
    assert_eq!(listed("Invalid agent type \"x\" specified. Must be one of [any, label, none] @ line 1, column 20."), ["any", "label", "none"]);
    assert_eq!(
        listed("Unknown conditional x. Valid conditionals are: allOf, anyOf, branch @ line 2, column 31."),
        ["allOf", "anyOf", "branch"]
    );
    assert_eq!(
        listed("Invalid tool type \"x\". Valid tool types: [git, hudson.plugins.git.GitTool, maven, hudson.tasks.Maven$MavenInstallation] @ line 2, column 10."),
        ["git", "maven"]
    );
    assert!(listed("Undefined section \"x\" @ line 2, column 2.").is_empty());
}

#[tokio::test]
async fn without_a_cache_or_a_controller_the_baseline_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let m = ensure(
        Err("Jenkins is unreachable.".into()),
        "ctl-1",
        "ci",
        "http://ci/",
        dir.path(),
        false,
        1_000,
    )
    .await;
    assert_eq!(
        (m.source.as_str(), m.error.as_deref(), m.fetched_at),
        ("baseline", Some("Jenkins is unreachable."), None)
    );
    assert!(m.steps >= 60);
    assert!(cache_path(dir.path(), "../etc").is_none());
    assert!(load(Some(dir.path()), Some("ctl-1")).is_baseline());
    assert!(load(None, None).is_baseline());
}

#[test]
fn the_bundled_baseline_comes_from_the_sandbox() {
    let b = baseline();
    assert!(b.is_baseline());
    assert_eq!(b.label(0), "bundled baseline (Jenkins 2.580.3)");
    for s in [
        "junit",
        "archiveArtifacts",
        "withCredentials",
        "timestamps",
        "sh",
    ] {
        assert!(b.step(s).is_some(), "{s}");
    }
    assert!(b
        .origin
        .plugins
        .iter()
        .any(|p| p.starts_with("workflow-aggregator:")));
    assert!(b.directives.options.contains(&"buildDiscarder".into()));
    let mut c = b.clone();
    c.origin.kind = "controller".into();
    c.origin.name = "ci".into();
    c.checked_at = 0;
    assert_eq!(c.label(2 * 3600 + 5), "ci catalogue · 2 h old");
    assert_eq!(age(30), "just now");
    assert_eq!(age(3 * 86_400), "3 days old");
}
