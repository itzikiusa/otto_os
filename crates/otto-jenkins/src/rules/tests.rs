use super::*;
use crate::dsl::parse;

/// A Jenkinsfile that breaks all six rules once each (the live scenario's file).
pub(crate) const ALL_SIX: &str = include_str!("../../tests/fixtures/all-six.Jenkinsfile");

fn rules(text: &str) -> Vec<&'static str> {
    check(&parse(text)).iter().map(|f| f.rule).collect()
}

fn one(text: &str, rule: &str) -> Finding {
    let all = check(&parse(text));
    let mine: Vec<_> = all.iter().filter(|f| f.rule == rule).collect();
    assert_eq!(mine.len(), 1, "{rule} in {all:#?}");
    mine[0].clone()
}

pub(crate) fn apply(text: &str, edits: &[Edit]) -> String {
    let mut edits = edits.to_vec();
    edits.sort_by_key(|e| std::cmp::Reverse(e.span.start));
    let mut out = text.to_string();
    for e in edits {
        out.replace_range(e.span.start..e.span.end, &e.text);
    }
    out
}

/// The text after applying `f`'s fix (a pin uses a stand-in digest).
pub(crate) fn fixed(text: &str, f: &Finding) -> String {
    match f.fix.as_ref().expect("a fix") {
        Fix::Edits { edits, .. } => apply(text, edits),
        Fix::PinImage { image, span, .. } => {
            let name = image
                .rsplit_once(':')
                .filter(|(_, t)| !t.contains('/'))
                .map_or(image.as_str(), |(n, _)| n);
            let pinned = format!("{name}@sha256:{}", "a".repeat(64));
            apply(
                text,
                &[Edit {
                    span: *span,
                    text: pinned,
                }],
            )
        }
    }
}

/// Apply the first offered fix until none is left (at most 20 rounds).
pub(crate) fn fix_all(text: &str) -> String {
    let mut text = text.to_string();
    for _ in 0..20 {
        let Some(f) = check(&parse(&text)).into_iter().find(|f| f.fix.is_some()) else {
            return text;
        };
        text = fixed(&text, &f);
    }
    panic!("fixes never converge:\n{text}");
}

fn declarative(steps: &str) -> String {
    format!("pipeline {{\n    agent any\n    options {{\n        timeout(time: 5, unit: 'MINUTES')\n        buildDiscarder(logRotator(numToKeepStr: '5'))\n    }}\n    environment {{\n        TOKEN = credentials('demo-token')\n    }}\n    stages {{\n        stage('S') {{\n            steps {{\n{steps}\n            }}\n        }}\n    }}\n}}\n")
}

#[test]
fn the_six_rule_file_breaks_each_rule_once_and_its_fixes_leave_none() {
    // Source order: the pipeline word (JX003, JX009), the run of four sh steps (JX008)
    // holding the two GStrings (JX001, JX002), the image (JX005).
    assert_eq!(
        rules(ALL_SIX),
        ["JX003", "JX009", "JX008", "JX001", "JX002", "JX005"]
    );
    let after = fix_all(ALL_SIX);
    assert!(parse(&after).errors.is_empty(), "{after}");
    assert_eq!(rules(&after), Vec::<&str>::new(), "{after}");
    assert!(after.contains("timeout(time: 1, unit: 'HOURS')"), "{after}");
    assert!(
        after.contains("buildDiscarder(logRotator(numToKeepStr: '30'))"),
        "{after}"
    );
    assert!(after.contains("Bearer ${TOKEN}\" https"), "{after}");
    assert!(after.contains("echo deploying to ${TARGET}"), "{after}");
    assert!(after.contains("docker.image('node@sha256:"), "{after}");
    assert_eq!(after.matches("sh '''").count(), 1, "{after}");
}

#[test]
fn jx001_credentials_in_a_gstring_passed_to_a_shell() {
    for step in ["sh", "bat", "powershell", "pwsh"] {
        let f = one(
            &declarative(&format!("                {step} \"echo ${{TOKEN}}\"")),
            "JX001",
        );
        assert!(f.message.contains("TOKEN"), "{}", f.message);
    }
    // env.TOKEN, the _USR / _PSW variables, a withCredentials variable, script:.
    one(
        &declarative("                sh \"echo ${env.TOKEN}\""),
        "JX001",
    );
    one(
        &declarative("                sh \"echo $TOKEN_PSW\""),
        "JX001",
    );
    one(
        &declarative("                sh(script: \"echo ${TOKEN}\", label: 'x')"),
        "JX001",
    );
    one(
        &declarative("                withCredentials([usernamePassword(credentialsId: 'u', usernameVariable: 'U', passwordVariable: 'P')]) {\n                    sh \"\"\"login -u $U -p ${P}\"\"\"\n                }"),
        "JX001",
    );
    // The fix: single quotes, the shell expands ${TOKEN}; escapes kept or undone.
    let text = declarative(r#"                sh "curl -H \"X: ${TOKEN}\" \$HOME 'q' \n""#);
    let after = fixed(&text, &one(&text, "JX001"));
    assert!(
        after.contains(r#"sh 'curl -H "X: ${TOKEN}" $HOME \'q\' \n'"#),
        "{after}"
    );
    assert!(!rules(&after).contains(&"JX001"), "{after}");
}

#[test]
fn jx001_is_quiet_on_safe_scripts() {
    for steps in [
        // Single quotes never interpolate: the shell reads $TOKEN.
        "                sh 'echo ${TOKEN} $TOKEN'",
        "                sh '''echo ${TOKEN}'''",
        // Not a credential.
        "                sh \"echo ${BUILD_NUMBER} ${env.BRANCH_NAME}\"",
        // echo is not a shell.
        "                echo \"token ${TOKEN}\"",
        // A method of something else.
        "                steps.sh \"echo ${TOKEN}\"",
    ] {
        assert!(!rules(&declarative(steps)).contains(&"JX001"), "{steps}");
    }
}

#[test]
fn jx001_without_a_safe_conversion_explains_with_env() {
    let text = declarative("                sh \"deploy ${TOKEN} ${currentBuild.number}\"");
    let f = one(&text, "JX001");
    assert!(f.fix.is_none());
    assert!(f.message.contains("withEnv"), "{}", f.message);
    // A derived value of the secret leaks too, and has no plain conversion.
    let f = one(
        &declarative("                sh \"echo ${TOKEN.length()}\""),
        "JX001",
    );
    assert!(f.fix.is_none());
}

#[test]
fn jx002_params_in_a_shell_string() {
    let text = declarative("                sh \"echo ${params.TARGET} ${env.GIT_COMMIT}\"");
    let f = one(&text, "JX002");
    assert!(
        f.message.contains("params.TARGET") && f.message.contains("$TARGET"),
        "{}",
        f.message
    );
    let after = fixed(&text, &f);
    assert!(
        after.contains("sh 'echo ${TARGET} ${GIT_COMMIT}'"),
        "{after}"
    );
    assert!(rules(&after).is_empty(), "{after}");
    for steps in [
        "                sh 'echo $TARGET ${params.TARGET}'",
        "                echo \"target ${params.TARGET}\"",
        "                sh \"echo ${env.TARGET}\"",
    ] {
        assert!(!rules(&declarative(steps)).contains(&"JX002"), "{steps}");
    }
}

#[test]
fn jx002_and_jx001_on_one_string_share_one_fix() {
    let text = declarative("                sh \"echo ${TOKEN} ${params.X}\"");
    let p = parse(&text);
    let at = |diagnostics: serde_json::Value| {
        let params = serde_json::json!({ "range": { "start": { "line": 12, "character": 0 }, "end": { "line": 12, "character": 0 } }, "context": { "diagnostics": diagnostics } });
        lsp::code_actions(&p, "file:///Jenkinsfile", &params)
    };
    let actions = at(serde_json::json!([]));
    let titles: Vec<&str> = actions
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Use a single-quoted script (the shell reads the variables)",
            "Suppress JX001 here (write the reason after the colon)",
            "Suppress JX002 here (write the reason after the colon)"
        ]
    );
    // Asked for one diagnostic (the lint tooltip): its actions only.
    let titles: Vec<String> = at(serde_json::json!([{ "code": "JX002" }]))
        .iter()
        .map(|a| a["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        titles,
        [
            "Use a single-quoted script (the shell reads the variables)",
            "Suppress JX002 here (write the reason after the colon)"
        ]
    );
}

#[test]
fn jx003_missing_timeout() {
    let text = "pipeline {\n    agent any\n    options {\n        buildDiscarder(logRotator(numToKeepStr: '5'))\n    }\n    stages {\n        stage('A') {\n            options { timeout(time: 1, unit: 'MINUTES') }\n            steps { sh 'a' }\n        }\n        stage('B') {\n            steps { sh 'b' }\n        }\n    }\n}\n";
    let f = one(text, "JX003");
    assert_eq!(parse(text).line_col(f.span.start), (1, 1));
    let after = fixed(text, &f);
    assert!(
        after.contains(
            "    options {\n        timeout(time: 1, unit: 'HOURS')\n        buildDiscarder"
        ),
        "{after}"
    );
    assert!(rules(&after).is_empty(), "{after}");
    // No options block: one is added after agent.
    let bare = "pipeline {\n  agent any\n  stages {\n    stage('A') {\n      steps { sh 'a' }\n    }\n  }\n}\n";
    let after = fixed(bare, &one(bare, "JX003"));
    assert!(after.starts_with("pipeline {\n  agent any\n  options {\n    timeout(time: 1, unit: 'HOURS')\n  }\n  stages"), "{after}");
    // A one-line options block gets the timeout on its own line.
    let inline = bare.replace(
        "  agent any\n",
        "  agent any\n  options { buildDiscarder(logRotator(numToKeepStr: '5')) }\n",
    );
    let after = fixed(&inline, &one(&inline, "JX003"));
    assert!(
        after.contains("  options {\n      timeout(time: 1, unit: 'HOURS')\n      buildDiscarder"),
        "{after}"
    );
    assert!(
        parse(&after).errors.is_empty() && rules(&after).is_empty(),
        "{after}"
    );
    let empty = bare.replace("  agent any\n", "  agent any\n  options { }\n");
    let after = fixed(&empty, &one(&empty, "JX003"));
    assert!(
        after.contains("  options {\n      timeout(time: 1, unit: 'HOURS')\n  }\n"),
        "{after}"
    );
}

#[test]
fn jx003_is_quiet_when_bounded() {
    let with = |options: &str, stages: &str| {
        format!("pipeline {{\n    agent any\n    options {{\n        buildDiscarder(logRotator(numToKeepStr: '5'))\n{options}    }}\n    stages {{\n{stages}    }}\n}}\n")
    };
    let stage = |name: &str, body: &str| format!("        stage('{name}') {{\n{body}        }}\n");
    let timed =
        "            options { timeout(time: 1, unit: 'MINUTES') }\n            steps { sh 'x' }\n";
    for text in [
        // The pipeline's own options.
        with("        timeout(time: 1, unit: 'HOURS')\n", &stage("A", "            steps { sh 'x' }\n")),
        // Every stage.
        with("", &(stage("A", timed) + &stage("B", timed))),
        // Nested stages, each bounded.
        with("", &stage("P", &format!("            parallel {{\n{}{}            }}\n", stage("U", timed), stage("L", timed)))),
        // The steps run inside a timeout step.
        with("", &stage("A", "            steps {\n                timeout(time: 5, unit: 'MINUTES') {\n                    sh 'x'\n                }\n            }\n")),
    ] {
        assert!(!rules(&text).contains(&"JX003"), "{text}");
    }
    // Scripted pipelines are not checked.
    assert!(rules("node {\n  stage('A') { sh 'make' }\n}\n").is_empty());
}

#[test]
fn jx005_unpinned_images() {
    let script = |s: &str| {
        declarative(&format!(
            "                script {{\n                    {s}\n                }}"
        ))
    };
    for (code, image) in [
        ("docker.image('node').inside { sh 'x' }", "node"),
        ("docker.image('node:latest').pull()", "node:latest"),
        (
            "docker.image('registry.local:5000/team/app').inside { sh 'x' }",
            "registry.local:5000/team/app",
        ),
    ] {
        let text = script(code);
        let f = one(&text, "JX005");
        assert_eq!(f.span.of(&text), image);
        assert!(matches!(&f.fix, Some(Fix::PinImage { image: i, .. }) if i == image));
        assert!(!rules(&fixed(&text, &f)).contains(&"JX005"));
    }
    // Declarative docker agents, long and short form, and agent pod YAML.
    let agent = |a: &str| {
        format!("pipeline {{\n    agent {a}\n    options {{\n        timeout(time: 5, unit: 'MINUTES')\n        buildDiscarder(logRotator(numToKeepStr: '5'))\n    }}\n    stages {{\n        stage('S') {{ steps {{ sh 'x' }} }}\n    }}\n}}\n")
    };
    let long = agent("{ docker { image 'maven:latest'\n args '-v /tmp:/tmp' } }");
    assert_eq!(one(&long, "JX005").span.of(&long), "maven:latest");
    let short = agent("{ docker 'maven' }");
    assert_eq!(one(&short, "JX005").span.of(&short), "maven");
    let pod = agent("{\n        kubernetes {\n            yaml '''\nspec:\n  containers:\n  - name: build\n    image: \"maven\"\n  - name: tools\n    image: alpine:3.20\n'''\n        }\n    }");
    let f = one(&pod, "JX005");
    assert_eq!(f.span.of(&pod), "maven");
    assert!(fixed(&pod, &f).contains("image: \"maven@sha256:"));
}

#[test]
fn jx005_is_quiet_on_pinned_or_computed_images() {
    for code in [
        "docker.image('node:20').inside { sh 'x' }",
        "docker.image('node@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef').inside { sh 'x' }",
        "docker.image('registry.local:5000/team/app:1.2').inside { sh 'x' }",
        "docker.image(\"node:${params.TARGET}\").inside { sh 'x' }",
        "docker.image(imageName).inside { sh 'x' }",
        "image('node')",
    ] {
        let text = declarative(&format!("                script {{\n                    {code}\n                }}"));
        assert!(!rules(&text).contains(&"JX005"), "{code}");
    }
}

#[test]
fn jx008_consecutive_shell_steps() {
    let text = declarative("                sh 'make'\n                sh 'make test'\n                sh '''\n                    ls\n                      out\n                '''");
    let f = one(&text, "JX008");
    assert!(
        f.message.starts_with("3 consecutive sh steps"),
        "{}",
        f.message
    );
    let after = fixed(&text, &f);
    assert!(after.contains("                sh '''\n                    (\n                        make\n                    )\n                    (\n                        make test\n                    )\n                    (\n                        ls\n                          out\n                    )\n                '''\n            }"), "{after}");
    assert!(rules(&after).is_empty(), "{after}");
    // GStrings merge into a GString.
    let g =
        declarative("                sh \"echo ${BUILD_NUMBER}\"\n                sh \"echo two\"");
    let after = fixed(&g, &one(&g, "JX008"));
    assert!(after.contains("sh \"\"\"\n                    (\n                        echo ${BUILD_NUMBER}\n                    )\n                    (\n                        echo two\n                    )\n                \"\"\""), "{after}");
    // echo merges into one message.
    let e = declarative("                echo 'one'\n                echo 'two'");
    let after = fixed(&e, &one(&e, "JX008"));
    assert!(after.contains("echo 'one\\ntwo'\n            }"), "{after}");
    // Same options merge, keeping them.
    let o = declarative(
        "                sh label: 'b', script: 'a'\n                sh label: 'b', script: 'b'",
    );
    assert!(fixed(&o, &one(&o, "JX008")).contains("sh label: 'b', script: '''"));
    // A GString next to a plain string: the finding without a fix.
    let mixed =
        declarative("                sh \"echo ${BUILD_NUMBER}\"\n                sh 'echo two'");
    assert!(one(&mixed, "JX008").fix.is_none());
}

#[test]
fn jx008_does_not_merge_separated_or_different_steps() {
    for steps in [
        "                sh 'a'\n                echo 'between'\n                sh 'b'",
        "                sh 'a'\n                // a comment between\n                sh 'b'",
        "                sh 'a'\n                sh label: 'x', script: 'b'",
        "                sh 'a'\n                sh script: 'b', returnStatus: true",
        "                sh 'a'\n                sh script: 'b', returnStdout: true",
        "                sh label: 'x', script: 'a'\n                sh label: 'y', script: 'b'",
        "                sh 'a'\n                dir('x') { sh 'b' }",
        "                sh 'a'",
    ] {
        assert!(!rules(&declarative(steps)).contains(&"JX008"), "{steps}");
    }
    // Scripted bodies and closures are checked too.
    assert!(rules("node {\n  sh 'a'\n  sh 'b'\n}\n").contains(&"JX008"));
}

#[test]
fn jx009_missing_build_discarder() {
    let text = "pipeline {\n    agent any\n    options {\n        timeout(time: 1, unit: 'HOURS')\n    }\n    stages {\n        stage('A') { steps { sh 'a' } }\n    }\n}\n";
    let f = one(text, "JX009");
    let after = fixed(text, &f);
    assert!(after.contains("    options {\n        buildDiscarder(logRotator(numToKeepStr: '30'))\n        timeout"), "{after}");
    assert!(rules(&after).is_empty(), "{after}");
    // Set from a script block, or a Scripted pipeline: quiet.
    let props = text.replace(
        "sh 'a'",
        "script { properties([buildDiscarder(logRotator(numToKeepStr: '9'))]) }",
    );
    assert!(!rules(&props).contains(&"JX009"));
    assert!(rules("node {\n  sh 'a'\n}\n").is_empty());
}

#[test]
fn a_reasoned_comment_suppresses_a_finding() {
    let base = "pipeline {\n    agent any\n    options {\n        timeout(time: 1, unit: 'HOURS')\n    }\n    stages {\n        stage('A') { steps { sh 'a' } }\n    }\n}\n";
    assert_eq!(rules(base), ["JX009"]);
    assert!(rules(&format!(
        "// otto-ignore JX009: the job config discards builds\n{base}"
    ))
    .is_empty());
    assert!(rules(&base.replace(
        "pipeline {",
        "pipeline { // otto-ignore JX003, JX009: kept forever by policy"
    ))
    .is_empty());
    // No reason, or another rule: still reported.
    assert_eq!(rules(&format!("// otto-ignore JX009:\n{base}")), ["JX009"]);
    assert_eq!(
        rules(&format!("// otto-ignore JX003: x\n{base}")),
        ["JX009"]
    );
    // The suppress action writes the comment for the reason to follow.
    let p = parse(base);
    let f = &check(&p)[0];
    let after = apply(base, &[suppress_edit(&p, f)]);
    assert!(
        after.starts_with("// otto-ignore JX009: \npipeline {"),
        "{after}"
    );
    assert!(rules(&after.replacen(": \n", ": discarded by the job config\n", 1)).is_empty());
}

/// U1: cmd.exe and PowerShell read other variable syntax (and cmd expands %X%
/// before it parses the line): the finding names their syntax, with no fix.
#[test]
fn jx001_jx002_on_windows_steps_advise_their_syntax_without_a_fix() {
    for (step, cred, param) in [
        (
            "bat",
            "%TOKEN%",
            "!TARGET! after setlocal EnableDelayedExpansion",
        ),
        ("powershell", "$env:TOKEN", "$env:TARGET"),
        ("pwsh", "$env:TOKEN", "$env:TARGET"),
    ] {
        let text = declarative(&format!(
            "                {step} \"curl -H ${{TOKEN}} ${{params.TARGET}} x\""
        ));
        for (rule, read) in [("JX001", cred), ("JX002", param)] {
            let f = one(&text, rule);
            assert!(f.fix.is_none(), "{step} {rule}: {:?}", f.fix);
            assert!(f.message.contains(read), "{step}: {}", f.message);
            assert!(!f.message.contains("$TOKEN"), "{step}: {}", f.message);
        }
    }
}

/// The shell expands nothing inside its single quotes or a quoted heredoc: a
/// GString value there gets no single-quote fix (it would send "${TOKEN}" literally).
#[test]
fn jx001_offers_no_fix_where_the_shell_would_not_expand_the_variable() {
    for steps in [
        r#"                sh "curl -H 'Authorization: Bearer ${TOKEN}' x""#,
        "                sh \"\"\"\n                    cat <<'EOF'\n                    ${TOKEN}\n                    EOF\n                \"\"\"",
    ] {
        let f = one(&declarative(steps), "JX001");
        assert!(f.fix.is_none(), "{steps}");
        assert!(f.message.contains("single quotes"), "{}", f.message);
    }
    // In the shell's double quotes it expands; a ' there opens nothing.
    let text = declarative(r#"                sh "curl -H \"it's ${TOKEN}\" x""#);
    let after = fixed(&text, &one(&text, "JX001"));
    assert!(
        after.contains(r#"sh 'curl -H "it\'s ${TOKEN}" x'"#),
        "{after}"
    );
}

/// U2: names resolve where the step stands — a stage's environment holds in that
/// stage, a def hides an environment variable, environment / withEnv / env.X
/// override a parameter of the same name.
#[test]
fn jx002_fixes_only_names_that_are_environment_variables_at_the_step() {
    const SCOPED: &str = r#"pipeline {
    agent any
    options {
        timeout(time: 5, unit: 'MINUTES')
        buildDiscarder(logRotator(numToKeepStr: '5'))
    }
    parameters {
        string(name: 'ENV', defaultValue: 'dev')
        string(name: 'TARGET', defaultValue: 'staging')
    }
    environment {
        TARGET = "eu-${params.TARGET}"
    }
    stages {
        stage('Build') {
            environment {
                VERSION = '1.0'
            }
            steps {
                sh "build --version ${VERSION} --env ${params.ENV}"
            }
        }
        stage('Deploy') {
            steps {
                script {
                    def VERSION = readFile('version.txt').trim()
                    sh "deploy --version ${VERSION} --env ${params.ENV}"
                }
                sh "ship --to ${params.TARGET}"
                withEnv(['ENV=prod']) {
                    sh "tag --env ${params.ENV}"
                }
            }
        }
        stage('Other') {
            steps {
                sh "check --version ${VERSION} --env ${params.ENV}"
            }
        }
    }
}
"#;
    let jx002 = |text: &str| -> Vec<Finding> {
        check(&parse(text))
            .into_iter()
            .filter(|f| f.rule == "JX002")
            .collect()
    };
    let found = jx002(SCOPED);
    assert_eq!(
        found.iter().map(|f| f.fix.is_some()).collect::<Vec<_>>(),
        [true, false, false, false, false],
        "{found:#?}"
    );
    let after = fixed(SCOPED, &found[0]);
    assert!(
        after.contains("sh 'build --version ${VERSION} --env ${ENV}'"),
        "{after}"
    );
    for f in &found[1..] {
        assert!(f.message.contains("withEnv"), "{}", f.message);
    }
    // A bare assignment is a script variable everywhere; env.ENV = … overrides the parameter.
    let bare = SCOPED.replace("def VERSION", "VERSION");
    assert!(jx002(&bare)[0].fix.is_none());
    let set = SCOPED.replace(
        "def VERSION = readFile('version.txt').trim()",
        "env.ENV = 'qa'",
    );
    assert!(jx002(&set)[0].fix.is_none());
}

/// U3: a cd, export, exit or variable of one script must not reach the next.
#[test]
fn jx008_keeps_each_script_in_its_own_subshell() {
    let text = declarative("                sh 'cd docs && make html'\n                sh 'exit 0'\n                sh 'make test'");
    let after = fixed(&text, &one(&text, "JX008"));
    assert!(after.contains("                sh '''\n                    (\n                        cd docs && make html\n                    )\n                    (\n                        exit 0\n                    )\n                    (\n                        make test\n                    )\n                '''\n            }"), "{after}");
    // No merge where re-indenting or wrapping would change a script.
    for (second, why) in [
        ("sh '''#!/bin/bash\n                    echo $BASH_VERSION\n                '''", "#!"),
        ("sh '''\n                    cat <<EOF\n                    x\n                    EOF\n                '''", "heredoc"),
        ("sh 'make \\\\'", "backslash"),
        ("sh '''\n                    echo \"a\n                    b\"\n                '''", "several lines"),
    ] {
        let f = one(&declarative(&format!("                sh 'make'\n                {second}")), "JX008");
        assert!(f.fix.is_none(), "{second}");
        assert!(f.message.contains("no automatic merge") && f.message.contains(why), "{}", f.message);
    }
}

/// U15: a pipeline-wide hour would abort a build waiting for approval, or cap a
/// stage that allows itself longer.
#[test]
fn jx003_offers_no_pipeline_wide_timeout_that_would_cut_a_wait_or_a_longer_stage() {
    let input = "pipeline {\n    agent none\n    options { buildDiscarder(logRotator(numToKeepStr: '5')) }\n    stages {\n        stage('A') {\n            options { timeout(time: 5, unit: 'MINUTES') }\n            steps { echo 'a' }\n        }\n        stage('Approve') {\n            steps { input message: 'Deploy?' }\n        }\n    }\n}\n";
    let directive = input.replace(
        "steps { input message: 'Deploy?' }",
        "input { message 'Deploy?' }\n            steps { echo 'go' }",
    );
    for text in [input.to_string(), directive] {
        let f = one(&text, "JX003");
        assert!(f.fix.is_none(), "{text}");
        assert!(f.message.contains("waits for input"), "{}", f.message);
    }
    let long = input
        .replace("time: 5, unit: 'MINUTES'", "time: 2, unit: 'HOURS'")
        .replace("steps { input message: 'Deploy?' }", "steps { echo 'b' }");
    let f = one(&long, "JX003");
    assert!(f.fix.is_none(), "{long}");
    assert!(f.message.contains("set their own timeout"), "{}", f.message);
}

/// U4: an image inside docker.withRegistry / with registryUrl is pulled from that
/// registry: the pin looks it up there, or is not offered without a login.
#[test]
fn jx005_pins_on_the_registry_the_image_is_pulled_from() {
    let script = |s: &str| {
        declarative(&format!(
            "                script {{\n                    {s}\n                }}"
        ))
    };
    let pin = |f: &Finding| match &f.fix {
        Some(Fix::PinImage { registry, .. }) => Some(registry.clone()),
        _ => None,
    };
    let text = script("docker.withRegistry('https://registry.corp') {\n                        docker.image('team/tool').inside { sh 'x' }\n                    }");
    let f = one(&text, "JX005");
    assert_eq!(pin(&f), Some(Some("registry.corp".to_string())));
    let p = parse(&text);
    let line = p.lsp_position(f.span.start).0;
    let params = serde_json::json!({ "range": { "start": { "line": line, "character": 0 }, "end": { "line": line, "character": 0 } }, "context": { "diagnostics": [] } });
    let actions = lsp::code_actions(&p, "file:///Jenkinsfile", &params);
    assert_eq!(
        actions[0]["command"]["arguments"][0]["registry"], "registry.corp",
        "{actions:#?}"
    );
    // Docker Hub's own address is Docker Hub.
    let hub = script(
        "docker.withRegistry('https://index.docker.io/v1/') { docker.image('team/tool').pull() }",
    );
    assert_eq!(pin(&one(&hub, "JX005")), Some(None));
    // With credentials, a computed or plain-http address: no digest without a login.
    for reg in [
        "docker.withRegistry('https://registry.corp', 'corp-creds')",
        "docker.withRegistry(env.REGISTRY)",
        "docker.withRegistry('http://registry.corp:5000')",
    ] {
        let f = one(
            &script(&format!("{reg} {{ docker.image('team/tool').pull() }}")),
            "JX005",
        );
        assert_eq!(pin(&f), None, "{reg}");
        assert!(f.message.contains("login"), "{}", f.message);
    }
    let agent = |a: &str| {
        format!("pipeline {{\n    agent {{ docker {{ image 'team/app'\n{a} }} }}\n    options {{\n        timeout(time: 5, unit: 'MINUTES')\n        buildDiscarder(logRotator(numToKeepStr: '5'))\n    }}\n    stages {{\n        stage('S') {{ steps {{ sh 'x' }} }}\n    }}\n}}\n")
    };
    assert_eq!(
        pin(&one(&agent("registryUrl 'https://registry.corp'"), "JX005")),
        Some(Some("registry.corp".to_string()))
    );
    assert_eq!(
        pin(&one(
            &agent("registryUrl 'https://registry.corp'\nregistryCredentialsId 'corp'"),
            "JX005"
        )),
        None
    );
}
