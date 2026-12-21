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

/// U16: a command's flags may sit between it and its verb, and a
/// downstream `build job:` may deploy too.
#[test]
fn deploy_markers_see_past_flags_and_name_downstream_builds() {
    let script = "pipeline { agent any\n stages { stage('D') { steps {\n\
        sh 'terraform -chdir=infra apply -auto-approve'\n\
        sh 'kubectl -n prod apply -f k8s/'\n\
        sh 'helm --namespace x upgrade api ./chart'\n\
        sh 'aws --region eu-west-1 ecs update-service --service api'\n\
        sh 'docker image push registry.local/app:1'\n\
        build job: 'deploy-prod', wait: false\n\
        sh 'kubectl get pods; echo apply'\n\
        } } } }";
    let got: Vec<(u32, &str)> = deploy_markers(script)
        .iter()
        .map(|m| (m.line, m.kind))
        .collect();
    assert_eq!(
        got,
        vec![
            (3, "deploy"),
            (4, "deploy"),
            (5, "deploy"),
            (6, "deploy"),
            (7, "publish"),
            (8, "deploy"),
        ]
    );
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
            number: Some(21),
            next_build_number: None,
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
            number: None,
            next_build_number: None,
        }
    );
}

/// A controller that takes the replay and then fails every read: the replay
/// still counts (`post_replay` is Ok, so the route audits it) and the search
/// for the new build ends with nothing found instead of an error.
#[tokio::test]
async fn a_failed_read_after_the_replay_is_not_an_error() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let posted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = posted.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let mut n = 0;
                loop {
                    let Ok(k) = s.read(&mut buf[n..]).await else {
                        return;
                    };
                    n += k;
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let Some(end) = head.find("\r\n\r\n") else {
                        if k == 0 {
                            return;
                        } else {
                            continue;
                        }
                    };
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if n >= end + 4 + len || k == 0 {
                        break;
                    }
                }
                let line = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let (status, body) = if line.starts_with("GET /job/team/job/app/4/replay/ ") {
                    (
                        "200 OK",
                        r#"<form action="run"><textarea name="_.mainScript">pipeline {}</textarea></form>"#,
                    )
                } else if line.starts_with("POST /job/team/job/app/4/replay/run ") {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    ("200 OK", "")
                } else {
                    ("500 Server Error", "boom")
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    let c = JenkinsClient::new(&crate::client::Target {
        url: format!("http://127.0.0.1:{port}/"),
        username: "u".into(),
        token: "t".into(),
        allow_private: true,
    })
    .unwrap();
    // nextBuildNumber failed too: the base's number + 1.
    let next = post_replay(&c, "team/app", 4, "pipeline { agent any }")
        .await
        .unwrap();
    assert_eq!(next, 5);
    assert_eq!(
        posted.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "replayed once"
    );
    let started = tokio::time::timeout(
        Duration::from_secs(5),
        follow_replayed(&c, "team/app", 4, next),
    )
    .await
    .expect("a failed read ends the search at once");
    assert_eq!(started, ReplayStarted::default());
}

#[test]
fn stage_deploy_warnings_keep_all_executing_deploy_stages_even_with_target_stage_hint() {
    let markers = deploy_markers(DEPLOYING);
    // Replay submits the entire pipeline script, so target_stage=Build must NOT
    // filter out Deploy or Image warnings.
    let with_build_hint = stage_deploy_warnings(&markers, true, Some("Build"));
    assert!(with_build_hint
        .iter()
        .any(|w| w.stage == "Deploy" && w.risk_level == "high" && w.requires_acknowledgement));
    assert!(with_build_hint
        .iter()
        .any(|w| w.stage == "Image" && w.requires_acknowledgement));
    assert!(with_build_hint
        .iter()
        .find(|w| w.stage == "Deploy")
        .unwrap()
        .summary
        .contains("full script"));

    // Omitted acknowledgement is rejected even when target_stage is None.
    let no_hint = stage_deploy_warnings(&markers, false, None);
    assert!(validate_replay_deploy_acknowledgements(&no_hint, &[]).is_err());
    // Acknowledging all required stages passes.
    let req_stages: Vec<String> = no_hint
        .iter()
        .filter(|w| w.requires_acknowledgement)
        .map(|w| w.stage.clone())
        .collect();
    assert!(validate_replay_deploy_acknowledgements(&no_hint, &req_stages).is_ok());
}

#[test]
fn shared_library_script_diffs_include_hunks_and_hidden_deploy_markers() {
    let base = vec![
        (
            "deployService".to_string(),
            "def call() {\n  sh 'echo dry-run'\n}\n".to_string(),
        ),
        (
            "notifySlack".to_string(),
            "def call() {\n  echo 'hi'\n}\n".to_string(),
        ),
    ];
    let edited = vec![(
        "deployService".to_string(),
        "def call() {\n  sh 'helm upgrade --install shop ./chart -n prod'\n}\n".to_string(),
    )];
    let diffs = diff_shared_library_scripts(&base, &edited);
    assert_eq!(diffs.len(), 2);
    let changed = diffs
        .iter()
        .find(|d| d.name == "deployService")
        .expect("deployService");
    assert!(changed.changed);
    assert_eq!(changed.added_lines, 1);
    assert_eq!(changed.removed_lines, 1);
    assert!(changed
        .preview_hunks
        .iter()
        .any(|h| h.contains("helm upgrade")));
    assert_eq!(changed.deploy_markers.len(), 1);
    assert_eq!(changed.deploy_markers[0].kind, "deploy");
    assert_eq!(
        changed.deploy_markers[0].stage.as_deref(),
        Some("library:deployService")
    );

    let unchanged = diffs
        .iter()
        .find(|d| d.name == "notifySlack")
        .expect("notifySlack");
    assert!(!unchanged.changed);
    assert_eq!(unchanged.added_lines, 0);
}
