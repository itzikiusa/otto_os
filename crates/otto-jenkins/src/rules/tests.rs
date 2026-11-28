use super::*;
use crate::dsl::parse;

/// A Jenkinsfile that breaks all six rules once each (the live scenario's file).
pub(crate) const ALL_SIX: &str = r#"pipeline {
    agent { label 'linux' }
    environment {
        TOKEN = credentials('demo-token')
    }
    parameters {
        string(name: 'TARGET', defaultValue: 'staging', description: 'where to deploy')
    }
    stages {
        stage('Build') {
            steps {
                sh "curl -s -H 'Authorization: Bearer ${TOKEN}' https://example.invalid/ping || true"
                sh "echo deploying to ${params.TARGET}"
                sh 'echo make'
                sh 'echo make test'
                script {
                    docker.image('node').inside {
                        sh 'node --version'
                    }
                }
            }
        }
    }
}
"#;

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
    assert!(after.contains("Bearer ${TOKEN}\\' https"), "{after}");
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
    let text = declarative(r#"                sh "curl -H 'X: ${TOKEN}' \$HOME \"q\" \n""#);
    let after = fixed(&text, &one(&text, "JX001"));
    assert!(
        after.contains(r#"sh 'curl -H \'X: ${TOKEN}\' $HOME "q" \n'"#),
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
    let actions = lsp::code_actions(
        &p,
        "file:///Jenkinsfile",
        Some(
            &serde_json::json!({ "start": { "line": 12, "character": 0 }, "end": { "line": 12, "character": 0 } }),
        ),
    );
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
    assert!(after.contains("                sh '''\n                    make\n                    make test\n                    ls\n                      out\n                '''\n            }"), "{after}");
    assert!(rules(&after).is_empty(), "{after}");
    // GStrings merge into a GString.
    let g =
        declarative("                sh \"echo ${BUILD_NUMBER}\"\n                sh \"echo two\"");
    let after = fixed(&g, &one(&g, "JX008"));
    assert!(after.contains("sh \"\"\"\n                    echo ${BUILD_NUMBER}\n                    echo two\n                \"\"\""), "{after}");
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
