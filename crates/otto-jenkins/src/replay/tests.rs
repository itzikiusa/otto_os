use serde_json::json;

use super::*;

#[test]
fn a_remote_is_compared_without_scheme_user_port_and_dot_git() {
    let want = "github.com/acme/app";
    for url in [
        "git@github.com:acme/app.git",
        "https://github.com/acme/app",
        "https://user@GitHub.com/acme/app.git/",
        "ssh://git@github.com:22/acme/app.git",
    ] {
        assert_eq!(normalize_remote(url), want, "{url}");
    }
    assert_eq!(
        normalize_remote("git://otto-jenkins-sandbox-git/app.git"),
        "otto-jenkins-sandbox-git/app"
    );
    assert_ne!(normalize_remote("git@github.com:acme/app2.git"), want);
    assert_eq!(percent_decode("feature%2Fx"), "feature/x");
    assert_eq!(percent_decode("100%"), "100%");
}

/// The tree the sandbox answered (trimmed): team/app (pipeline from app.git,
/// which also loads demo-lib), multibranch team/svc with main and feature-x
/// (svc.git), a probe job without a checkout and a job that never ran.
fn sandbox_tree() -> Value {
    let build = |n: u64, remotes: &[&str]| {
        json!({"number": n, "actions": [{"_class": "hudson.model.CauseAction"},
            {"_class": "hudson.plugins.git.util.BuildData", "remoteUrls": ["git://otto-jenkins-sandbox-git/demo-lib.git"]},
            {"_class": "hudson.plugins.git.util.BuildData", "remoteUrls": remotes}]})
    };
    json!({"jobs": [
        {"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": "otto-rules-probe", "lastBuild": {"number": 2, "actions": [{}]}},
        {"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": "never-ran", "lastBuild": null},
        {"_class": "com.cloudbees.hudson.plugins.folder.Folder", "name": "team", "jobs": [
            {"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": "app", "lastBuild": build(20, &["git://otto-jenkins-sandbox-git/app.git"])},
            {"_class": "org.jenkinsci.plugins.workflow.multibranch.WorkflowMultiBranchProject", "name": "svc", "jobs": [
                {"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": "feature%2Fx", "lastBuild": build(3, &["git://otto-jenkins-sandbox-git/svc.git"])},
                {"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": "main", "lastBuild": build(1, &["git://otto-jenkins-sandbox-git/svc.git"])}
            ]}
        ]}
    ]})
}

#[test]
fn the_default_is_the_one_job_that_builds_the_remote() {
    let t = pick_targets(
        &sandbox_tree(),
        Some("git://otto-jenkins-sandbox-git/app.git"),
        Some("main"),
    );
    assert_eq!(t.default.as_deref(), Some("team/app"));
    assert!(t.why.contains("#20"), "{}", t.why);
    assert_eq!(t.jobs[0].job, "team/app");
    assert!(t.jobs[0].matches);
    // Every Pipeline job with a build stays pickable; one that never ran does not.
    let names: Vec<&str> = t.jobs.iter().map(|j| j.job.as_str()).collect();
    assert_eq!(names.len(), 4, "{names:?}");
    assert!(!names.contains(&"never-ran"));

    let mb = pick_targets(
        &sandbox_tree(),
        Some("git@otto-jenkins-sandbox-git:svc.git"),
        Some("feature/x"),
    );
    assert_eq!(mb.default.as_deref(), Some("team/svc/feature%2Fx"));
    assert_eq!(mb.jobs[0].branch.as_deref(), Some("feature/x"));
    assert!(mb.why.contains("branch feature/x"), "{}", mb.why);
}

#[test]
fn ambiguity_or_no_match_asks_the_person() {
    // svc.git on a branch Jenkins has no job for: two jobs build it, none fits.
    let other = pick_targets(
        &sandbox_tree(),
        Some("git://otto-jenkins-sandbox-git/svc.git"),
        Some("hotfix"),
    );
    assert_eq!(other.default, None);
    assert!(other.why.contains("2 jobs build"), "{}", other.why);
    let none = pick_targets(&sandbox_tree(), Some("https://example.com/nope.git"), None);
    assert_eq!(none.default, None);
    assert!(none.why.starts_with("No job's last build"), "{}", none.why);
    assert!(none.jobs.iter().all(|j| !j.matches));
    let no_remote = pick_targets(&sandbox_tree(), None, None);
    assert_eq!(no_remote.default, None);
    assert!(no_remote.why.contains("no git remote"));
}

const DEPLOYING: &str = r#"@Library('demo-lib') _
pipeline {
    agent { label 'linux' }
    environment {
        REG = credentials('demo-user')
    }
    stages {
        stage('Build') {
            steps {
                sh 'make build'
            }
        }
        stage('Ship') {
            parallel {
                stage('Image') {
                    steps {
                        withCredentials([string(credentialsId: 'demo-token', variable: 'T')]) {
                            sh 'docker push registry.local/app:1'
                        }
                    }
                }
                stage('Deploy') {
                    steps {
                        input message: 'Deploy to prod?'
                        sh '''
                            helm upgrade --install api ./chart -n prod
                            /usr/local/bin/kubectl apply -f k8s/
                        '''
                    }
                }
            }
        }
    }
}
"#;

#[test]
fn deploy_markers_name_each_outside_step_and_its_stage() {
    let m = deploy_markers(DEPLOYING);
    let got: Vec<(u32, Option<&str>, &str, &str)> = m
        .iter()
        .map(|m| (m.line, m.stage.as_deref(), m.kind, m.text.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (5, None, "credentials", "credentials(demo-user)"),
            (
                17,
                Some("Image"),
                "credentials",
                "withCredentials(demo-token)"
            ),
            (
                18,
                Some("Image"),
                "publish",
                "docker push registry.local/app:1"
            ),
            (24, Some("Deploy"), "input", "input: Deploy to prod?"),
            (
                26,
                Some("Deploy"),
                "deploy",
                "helm upgrade --install api ./chart -n prod"
            ),
            (
                27,
                Some("Deploy"),
                "deploy",
                "/usr/local/bin/kubectl apply -f k8s/"
            ),
        ]
    );
    // The plain build and the library line are not outside steps.
    assert!(deploy_markers(
        "pipeline { agent any\n stages { stage('B') { steps { sh 'make'; echo 'helm' } } } }"
    )
    .is_empty());
}

#[test]
fn the_replayed_build_is_found_by_its_cause_and_number() {
    let cause = |d: &str| json!({"causes": [{"shortDescription": "Started by user otto-builder"}, {"shortDescription": d}]});
    let builds = json!({"builds": [
        {"number": 21, "actions": [{}, cause("Replayed #20")]},
        {"number": 20, "actions": [cause("Rebuilt #18")]},
        {"number": 15, "actions": [cause("Replayed #20")]}
    ]});
    let empty_q = json!({"items": []});
    assert_eq!(
        replayed_in(&builds, &empty_q, "team/app", 20, 21),
        ReplayStarted {
            queue_id: None,
            number: Some(21)
        }
    );
    // An older build with the same cause (number < next) is not it.
    assert_eq!(
        replayed_in(&builds, &empty_q, "team/app", 20, 22),
        ReplayStarted::default()
    );
    let queue = json!({"items": [
        {"id": 7, "task": {"url": "http://127.0.0.1:18080/job/team/job/other/"}, "actions": [cause("Replayed #20")]},
        {"id": 9, "task": {"url": "http://127.0.0.1:18080/job/team/job/app/"}, "actions": [cause("Replayed #20")]}
    ]});
    assert_eq!(
        replayed_in(&json!({"builds": []}), &queue, "team/app", 20, 22),
        ReplayStarted {
            queue_id: Some(9),
            number: None
        }
    );
}
