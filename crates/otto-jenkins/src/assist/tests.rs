use std::io::BufReader;

use serde_json::json;

use super::*;
use crate::dsl;

const CARET: char = '‸';

/// The parsed text without its caret, and the caret's offset.
fn at(src: &str) -> (Parsed, usize) {
    let offset = src.find(CARET).expect("a caret");
    (dsl::parse(&src.replace(CARET, "")), offset)
}

fn labels(a: &Assist, src: &str) -> Vec<String> {
    let (p, o) = at(src);
    a.complete(&p, o).into_iter().map(|i| i.label).collect()
}

fn find(a: &Assist, src: &str, label: &str) -> Item {
    let (p, o) = at(src);
    a.complete(&p, o)
        .into_iter()
        .find(|i| i.label == label)
        .unwrap_or_else(|| panic!("{label} offered"))
}

const PIPE: &str = "pipeline {\n  agent any\n  environment {\n    TOKEN = credentials('demo-token')\n    STAGE_NAME_X = 'x'\n  }\n  parameters {\n    string(name: 'GREETING', defaultValue: 'hi', description: 'Who to greet')\n    booleanParam(name: 'FAIL_TESTS')\n  }\n  stages {\n    stage('Build') {\n      steps {\n        ‸\n      }\n    }\n  }\n}\n";

fn with(src: &str, inner: &str) -> String {
    src.replace("‸", inner)
}

#[test]
fn steps_complete_from_the_catalogue_with_its_source() {
    let a = Assist::default();
    let got = labels(&a, PIPE);
    for s in [
        "junit",
        "archiveArtifacts",
        "withCredentials",
        "timestamps",
        "sh",
        "env",
        "params",
        "currentBuild",
    ] {
        assert!(got.iter().any(|l| l == s), "{s} in {got:?}");
    }
    assert!(
        !got.iter().any(|l| l == "stages" || l == "pipeline"),
        "no sections inside steps"
    );
    let junit = find(&a, PIPE, "junit");
    assert_eq!(
        junit.detail,
        "Archive JUnit-formatted test results · bundled baseline (Jenkins 2.580.3)"
    );
    assert!(find(&a, PIPE, "archive").late, "advanced steps sort last");
    // The typed word does not change the context.
    assert!(labels(&a, &with(PIPE, "ju‸")).contains(&"junit".to_string()));
    // Inside a block step's body too.
    assert!(labels(&a, &with(PIPE, "withCredentials([]) {\n  ‸\n}")).contains(&"sh".to_string()));
}

#[test]
fn sections_and_directives_complete_in_their_block() {
    let a = Assist::default();
    let pipeline_level = labels(&a, "pipeline {\n  agent any\n  ‸\n  stages { }\n}\n");
    assert!(pipeline_level.contains(&"options".into()) && pipeline_level.contains(&"post".into()));
    assert!(
        !pipeline_level.contains(&"agent".into()) && !pipeline_level.contains(&"stages".into()),
        "present ones are left out: {pipeline_level:?}"
    );
    assert!(!pipeline_level.contains(&"steps".into()));
    let stage = labels(
        &a,
        &PIPE.replace("      steps {\n        ‸\n      }", "      ‸"),
    );
    for s in ["steps", "when", "input", "parallel", "matrix", "options"] {
        assert!(stage.contains(&s.into()), "{s} in {stage:?}");
    }
    assert_eq!(
        labels(&a, "pipeline {\n  stages {\n    ‸\n  }\n}"),
        ["stage"]
    );
    let options = labels(&a, "pipeline {\n  options {\n    ‸\n  }\n}");
    assert!(
        options.contains(&"buildDiscarder".into())
            && options.contains(&"timeout".into())
            && options.contains(&"timestamps".into())
    );
    assert!(!options.contains(&"junit".into()));
    let stage_options = labels(&a, "pipeline {\n  stages {\n    stage('a') {\n      options {\n        ‸\n      }\n    }\n  }\n}");
    assert!(
        stage_options.contains(&"retry".into())
            && !stage_options.contains(&"buildDiscarder".into())
    );
    let timeout = find(&a, "pipeline {\n  options {\n    ‸\n  }\n}", "timeout");
    assert_eq!(
        timeout.detail,
        "Enforce time limit · bundled baseline (Jenkins 2.580.3)"
    );
    assert_eq!(
        labels(&a, "pipeline {\n  agent {\n    ‸\n  }\n}"),
        ["label", "node"]
    );
    assert_eq!(
        labels(
            &a,
            "pipeline {\n  agent {\n    node {\n      ‸\n    }\n  }\n}"
        ),
        ["label", "customWorkspace"]
    );
    assert_eq!(labels(&a, "pipeline {\n  agent ‸\n}"), ["any", "none"]);
    let post = labels(&a, "pipeline {\n  post {\n    ‸\n  }\n}");
    assert!(
        post.contains(&"always".into())
            && post.contains(&"failure".into())
            && post.contains(&"cleanup".into())
    );
    assert!(
        labels(
            &a,
            "pipeline {\n  post {\n    failure {\n      ‸\n    }\n  }\n}"
        )
        .contains(&"mail".into()),
        "a post condition holds steps"
    );
    let when = labels(
        &a,
        "pipeline {\n  stages {\n    stage('a') {\n      when {\n        ‸\n      }\n    }\n  }\n}",
    );
    assert!(
        when.contains(&"branch".into())
            && when.contains(&"expression".into())
            && when.contains(&"beforeAgent".into())
    );
    let params = labels(&a, "pipeline {\n  parameters {\n    ‸\n  }\n}");
    assert!(
        params.contains(&"string".into())
            && params.contains(&"booleanParam".into())
            && params.contains(&"choice".into())
    );
    assert_eq!(
        labels(&a, "pipeline {\n  triggers {\n    ‸\n  }\n}"),
        ["upstream", "cron", "pollSCM"]
    );
}

#[test]
fn parameters_complete_inside_a_call() {
    let a = Assist::default();
    let b = find(&a, &with(PIPE, "withCredentials(b‸)"), "bindings");
    assert_eq!(
        (b.insert.as_deref(), b.detail.as_str()),
        (
            Some("bindings: "),
            "withCredentials · List, required · bundled baseline (Jenkins 2.580.3)"
        )
    );
    // Command form, a parameter already given, required first.
    let rest = labels(&a, &with(PIPE, "junit testResults: 'out/*.xml', ‸"));
    assert!(!rest.contains(&"testResults".into()) && rest.contains(&"allowEmptyResults".into()));
    assert_eq!(labels(&a, &with(PIPE, "sh(‸)"))[0], "script");
    assert!(labels(&a, &with(PIPE, "sh ‸")).contains(&"returnStdout".into()));
    // A value is not a parameter name; a string is not completed.
    assert!(labels(&a, &with(PIPE, "sh(script: ‸)")).is_empty());
    assert!(labels(&a, &with(PIPE, "sh 'make ‸'")).is_empty());
    // Directive fields.
    let string = labels(&a, "pipeline {\n  parameters {\n    string(‸)\n  }\n}");
    assert_eq!(string, ["name", "defaultValue", "description", "trim"]);
    assert_eq!(
        labels(&a, "pipeline {\n  options {\n    buildDiscarder(‸)\n  }\n}"),
        ["logRotator"]
    );
    assert_eq!(
        labels(
            &a,
            "pipeline {\n  options {\n    buildDiscarder(logRotator(numToKeepStr: '5', ‸))\n  }\n}"
        ),
        [
            "daysToKeepStr",
            "artifactNumToKeepStr",
            "artifactDaysToKeepStr"
        ]
    );
    let timeout = labels(&a, "pipeline {\n  options {\n    timeout(‸)\n  }\n}");
    assert_eq!(timeout, ["time", "activity", "unit"]);
    assert_eq!(labels(&a, "pipeline {\n  stages {\n    stage('a') {\n      when {\n        branch(‸)\n      }\n    }\n  }\n}"), ["pattern", "comparator"]);
}

#[test]
fn env_and_params_names_come_from_the_file() {
    let a = Assist::default();
    let env = labels(&a, &with(PIPE, "echo env.‸"));
    assert_eq!(
        &env[..4],
        ["TOKEN", "TOKEN_USR", "TOKEN_PSW", "STAGE_NAME_X"]
    );
    assert!(env.contains(&"BUILD_NUMBER".into()) && env.contains(&"BRANCH_NAME".into()));
    assert_eq!(
        find(&a, &with(PIPE, "echo env.T‸"), "TOKEN_USR").detail,
        "credentials · line 4"
    );
    assert_eq!(
        labels(&a, &with(PIPE, "echo params.‸")),
        ["GREETING", "FAIL_TESTS"]
    );
    let (p, o) = at(&with(PIPE, "echo params.GREET‸ING"));
    assert_eq!(
        a.hover(&p, o).unwrap(),
        "`params.GREETING` — `string` parameter.\n\nWho to greet"
    );
    let (p, o) = at(&with(PIPE, "echo env.TOK‸EN_PSW"));
    assert_eq!(
        a.hover(&p, o).unwrap(),
        "`env.TOKEN_PSW` — credentials binding defined on line 4."
    );
}

#[test]
fn hover_shows_the_signature_docs_and_source() {
    let a = Assist::default();
    let (p, o) = at(&with(PIPE, "s‸h 'make'"));
    let md = a.hover(&p, o).unwrap();
    assert!(
        md.starts_with("```groovy\nsh(script: String, …)\n```\n\nShell Script — from the bundled baseline (Jenkins 2.580.3).\n"),
        "{md}"
    );
    assert!(
        md.contains("\n`script` (String, required) — Runs a Bourne shell script"),
        "{md}"
    );
    assert!(md.contains("\n`returnStdout` (boolean, optional) — If checked"));
    assert!(md.ends_with("Needs an agent (a node workspace).\n"), "{md}");
    let (p, o) = at(&with(PIPE, "withCre‸dentials([]) { }"));
    let md = a.hover(&p, o).unwrap();
    assert!(
        md.contains("withCredentials(bindings: List) { … }")
            && md.contains("Allows various kinds of credentials"),
        "{md}"
    );
    let (p, o) = at(&with(PIPE, "foo‸Bar()"));
    assert!(a.hover(&p, o).is_none());
}

/// A project with a library beside its Jenkinsfile (`lib/vars`, `lib/src`).
fn project() -> (tempfile::TempDir, Assist) {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("lib");
    std::fs::create_dir_all(lib.join("vars")).unwrap();
    std::fs::create_dir_all(lib.join("src/com/acme")).unwrap();
    std::fs::write(
        lib.join("vars/deployApp.groovy"),
        "// Deploys.\ndef call(Map args) {\n  sh 'deploy'\n}\n\ndef rollback() {\n  sh 'undo'\n}\n",
    )
    .unwrap();
    std::fs::write(
        lib.join("vars/deployApp.txt"),
        "Deploys the app to <code>TARGET</code>.\n",
    )
    .unwrap();
    std::fs::write(lib.join("src/com/acme/Utils.groovy"), "package com.acme\n\nclass Utils implements Serializable {\n  static String slug(String s) { s }\n}\n").unwrap();
    let root = library::path_to_uri(dir.path());
    let a = Assist::new(&json!({ "rootUri": root }));
    (dir, a)
}

fn jump(a: &Assist, src: &str) -> (String, u64, u64) {
    let (p, o) = at(src);
    let v = a.definition(&p, o, None).expect("a definition");
    let file = library::uri_to_path(v["uri"].as_str().unwrap()).unwrap();
    (
        file.to_string_lossy()
            .rsplit("/lib/")
            .next()
            .unwrap()
            .to_string(),
        v["range"]["start"]["line"].as_u64().unwrap(),
        v["range"]["start"]["character"].as_u64().unwrap(),
    )
}

#[test]
fn library_steps_and_classes_go_to_their_files() {
    let (_dir, a) = project();
    assert_eq!(
        jump(&a, &with(PIPE, "deploy‸App(target: 'prod')")),
        ("vars/deployApp.groovy".into(), 1, 4)
    );
    assert_eq!(
        jump(&a, &with(PIPE, "deployApp.roll‸back()")),
        ("vars/deployApp.groovy".into(), 5, 4)
    );
    assert_eq!(
        jump(&a, &with(PIPE, "script { def u = new com.acme.Ut‸ils() }")),
        ("src/com/acme/Utils.groovy".into(), 2, 6)
    );
    assert_eq!(
        jump(&a, &with(PIPE, "script { com.acme.Utils.sl‸ug('x') }")),
        ("src/com/acme/Utils.groovy".into(), 3, 16)
    );
    let imported = format!(
        "import com.acme.Utils\n{}",
        with(PIPE, "script { Ut‸ils.slug('x') }")
    );
    assert_eq!(
        jump(&a, &imported),
        ("src/com/acme/Utils.groovy".into(), 2, 6)
    );
    assert_eq!(
        jump(&a, &with(PIPE, "script { Ut‸ils.slug('x') }")),
        ("src/com/acme/Utils.groovy".into(), 2, 6),
        "found by name"
    );
    let (p, o) = at(&with(PIPE, "s‸h 'x'"));
    assert!(
        a.definition(&p, o, None).is_none(),
        "a Jenkins step has no file"
    );
    // The library's steps complete and hover with their help.
    let item = find(&a, PIPE, "deployApp");
    assert_eq!(
        item.detail,
        "vars/deployApp.groovy(Map args) · project library"
    );
    let (p, o) = at(&with(PIPE, "deploy‸App()"));
    assert_eq!(a.hover(&p, o).unwrap(), "```groovy\ndeployApp(Map args)\n```\n\nProject library step — `vars/deployApp.groovy`.\n\nDeploys the app to `TARGET`.\n");
}

#[test]
fn a_cached_controller_catalogue_replaces_the_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let mut cat = catalog::baseline().clone();
    cat.origin = catalog::Origin {
        kind: "controller".into(),
        name: "sandbox".into(),
        url: String::new(),
        jenkins: "2.580.3".into(),
        plugins: vec![],
    };
    cat.checked_at = now() - 2 * 3600 - 60;
    cat.steps.push(CatStep {
        name: "httpRequest".into(),
        title: "Perform an HTTP Request".into(),
        doc: String::new(),
        params: vec![],
        block: false,
        node: false,
        advanced: false,
    });
    std::fs::create_dir_all(dir.path().join("ctl-1")).unwrap();
    std::fs::write(
        dir.path().join("ctl-1/catalog.json"),
        serde_json::to_vec(&cat).unwrap(),
    )
    .unwrap();
    let mut a = Assist::new(&json!({ "initializationOptions": { "catalogs": dir.path() } }));
    a.configure(&json!({ "settings": { "jenkins": { "controller": "ctl-1" } } }));
    assert_eq!(
        find(&a, PIPE, "httpRequest").detail,
        "Perform an HTTP Request · sandbox catalogue · 2 h old"
    );
    // Unbound (or a controller with nothing cached): the baseline, and it says so.
    a.configure(&json!({ "settings": { "jenkins": { "controller": null } } }));
    assert!(!labels(&a, PIPE).contains(&"httpRequest".into()));
    assert!(find(&a, PIPE, "sh")
        .detail
        .ends_with("bundled baseline (Jenkins 2.580.3)"));
    a.configure(&json!({ "settings": { "jenkins": { "controller": "ctl-2" } } }));
    assert!(a.catalog.is_baseline());
}

fn frame(v: serde_json::Value) -> String {
    let s = v.to_string();
    format!("Content-Length: {}\r\n\r\n{s}", s.len())
}

#[test]
fn the_server_answers_completion_hover_and_definition() {
    let (dir, _) = project();
    let jf = dir.path().join("Jenkinsfile");
    let uri = library::path_to_uri(&jf);
    let text = with(PIPE, "deployApp()");
    let line = text.lines().position(|l| l.contains("deployApp")).unwrap();
    let input = [
        frame(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "rootUri": library::path_to_uri(dir.path()), "capabilities": {} } })),
        frame(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "jenkinsfile", "version": 1, "text": text } } })),
        frame(json!({ "jsonrpc": "2.0", "id": 2, "method": "textDocument/completion", "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": 8 } } })),
        frame(json!({ "jsonrpc": "2.0", "id": 3, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": 10 } } })),
        frame(json!({ "jsonrpc": "2.0", "id": 4, "method": "textDocument/definition", "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": 10 } } })),
        frame(json!({ "jsonrpc": "2.0", "id": 5, "method": "shutdown" })),
        frame(json!({ "jsonrpc": "2.0", "method": "exit" })),
    ]
    .concat();
    let mut out = Vec::new();
    assert_eq!(
        crate::lsp::serve(&mut BufReader::new(input.as_bytes()), &mut out),
        0
    );
    let text = String::from_utf8(out).unwrap();
    let msgs: Vec<serde_json::Value> = text
        .split("Content-Length: ")
        .filter_map(|f| f.split_once("\r\n\r\n"))
        .map(|(_, body)| serde_json::from_str(body).unwrap())
        .collect();
    let reply = |id: u64| msgs.iter().find(|m| m["id"] == id).unwrap();
    let caps = &reply(1)["result"]["capabilities"];
    assert_eq!(
        (
            caps["hoverProvider"].clone(),
            caps["definitionProvider"].clone()
        ),
        (json!(true), json!(true))
    );
    let items = reply(2)["result"].as_array().unwrap();
    assert!(items
        .iter()
        .any(|i| i["label"] == "junit" && i["kind"] == 3));
    assert!(reply(3)["result"]["contents"]["value"]
        .as_str()
        .unwrap()
        .contains("Deploys the app"));
    assert!(reply(4)["result"]["uri"]
        .as_str()
        .unwrap()
        .ends_with("/lib/vars/deployApp.groovy"));
}

#[test]
fn completion_stays_fast_on_a_thousand_line_jenkinsfile() {
    let a = Assist::default();
    let stage = "    stage('S') {\n      steps {\n        sh 'make'\n        echo env.BUILD_NUMBER\n        junit 'out/*.xml'\n      }\n    }\n";
    let body = stage.repeat(143); // 1,001 lines of stages
    let src = format!("pipeline {{\n  agent any\n  stages {{\n{body}    stage('Last') {{\n      steps {{\n        ‸\n      }}\n    }}\n  }}\n}}\n");
    assert!(src.lines().count() > 1_000);
    let t = std::time::Instant::now();
    let (p, o) = at(&src);
    let parsed = t.elapsed();
    let items = a.complete(&p, o);
    let total = t.elapsed();
    eprintln!("1,000-line Jenkinsfile: parse {parsed:?}, parse + completion {total:?}");
    assert!(items.iter().any(|i| i.label == "junit"));
    assert!(total < std::time::Duration::from_millis(250), "{total:?}");
}

/// U19: `env.` / `params.` complete inside `"${…}"`, where they are typed most.
#[test]
fn env_and_params_complete_inside_a_gstring_interpolation() {
    let a = Assist::default();
    let env = labels(&a, &with(PIPE, "sh \"echo ${env.T‸}\""));
    assert!(
        env.contains(&"TOKEN".into()) && env.contains(&"BUILD_NUMBER".into()),
        "{env:?}"
    );
    assert_eq!(
        labels(&a, &with(PIPE, "echo \"hi ${params.‸}\"")),
        ["GREETING", "FAIL_TESTS"]
    );
    // The typed word starts after the dot.
    let (p, o) = at(&with(PIPE, "echo \"${ x + params.GRE‸}\""));
    assert_eq!(
        spot(&p, o),
        (
            Spot::Member {
                receiver: "params".into()
            },
            o - 3
        )
    );
    // Elsewhere in a string: nothing.
    assert!(labels(&a, &with(PIPE, "echo \"plain env.‸\"")).is_empty());
    assert!(labels(&a, &with(PIPE, "echo \"${other.‸}\"")).is_empty());
    // A mid-character byte offset inside a multi-byte UTF-8 interpolation must never panic.
    let multi = with(PIPE, "echo \"${/* é */ env.T}\"");
    let p_multi = crate::dsl::parse(&multi);
    let e_pos = multi.find('é').unwrap();
    assert_eq!(spot(&p_multi, e_pos + 1), (Spot::Nothing, e_pos + 1));
}

/// U20: the Jenkinsfile's own `def` is what Groovy calls, not the library step.
#[test]
fn the_files_own_method_wins_over_a_library_step_of_that_name() {
    let (_dir, a) = project();
    let src = format!(
        "def deployApp(String to) {{\n  echo to\n}}\n{}",
        with(PIPE, "deploy‸App('prod')")
    );
    let (p, o) = at(&src);
    let v = a.definition(&p, o, Some("file:///p/Jenkinsfile")).unwrap();
    assert_eq!(
        (
            v["uri"].as_str(),
            v["range"]["start"]["line"].as_u64(),
            v["range"]["start"]["character"].as_u64()
        ),
        (Some("file:///p/Jenkinsfile"), Some(0), Some(4))
    );
    assert_eq!(
        a.hover(&p, o).unwrap(),
        "```groovy\ndef deployApp(String to)\n```\n\nDefined in this file, line 1."
    );
}

#[test]
fn completion_items_carry_supplying_controller_provenance() {
    let mut a = Assist::default();
    a.catalog.origin = catalog::Origin {
        kind: "controller".into(),
        name: "prod-jenkins".into(),
        url: "https://jenkins.prod.internal/".into(),
        jenkins: "2.580.3".into(),
        plugins: vec![],
    };
    let (p, o) = at(PIPE);
    let raw = items_json_for_origin(a.complete(&p, o), &a.catalog.origin);
    let arr = raw.as_array().expect("completion array");
    let junit = arr
        .iter()
        .find(|item| item["label"] == "junit")
        .expect("junit item");
    assert_eq!(
        junit["labelDetails"]["description"].as_str(),
        Some("controller: prod-jenkins")
    );
    assert_eq!(
        junit["data"]["sourceController"]["kind"].as_str(),
        Some("controller")
    );
    assert_eq!(
        junit["data"]["sourceController"]["name"].as_str(),
        Some("prod-jenkins")
    );
    assert_eq!(
        junit["data"]["sourceController"]["url"].as_str(),
        Some("https://jenkins.prod.internal/")
    );

    // Switching to another controller updates provenance immediately.
    a.catalog.origin.name = "staging-jenkins".into();
    let raw2 = items_json_for_origin(a.complete(&p, o), &a.catalog.origin);
    let junit2 = raw2
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "junit")
        .unwrap();
    assert_eq!(
        junit2["labelDetails"]["description"].as_str(),
        Some("controller: staging-jenkins")
    );
}
