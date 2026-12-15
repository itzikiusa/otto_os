//! `post_review_comments` against a wiremock GitLab MR — test-plan.md §5.13,
//! DR-004: the PR number from `prs.json`, inline / info / summary, dedupe,
//! `max_inline`, the local-review and failure cases.
use super::super::script::tests::NodeFixture;
use crate::workflow_engine::*;
use otto_core::domain::{CommentSeverity, CommentState};
use otto_core::workflows::NodeRunState;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MR: &str = "/api/v4/projects/team%2Fapp/merge_requests/7";

struct Post {
    f: NodeFixture,
    forge: MockServer,
    repo_id: Id,
    review_id: Id,
}

async fn post_fixture(posting: u16) -> Post {
    let f = NodeFixture::new().await;
    let main = f.dir.path().join("main");
    std::fs::create_dir_all(&main).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "ssh://git@gitlab.ssh.example/team/app.git",
        ][..],
    ] {
        #[allow(clippy::disallowed_methods)]
        let ok = otto_git::hardened_std_command()
            .args(args)
            .current_dir(&main)
            .status()
            .unwrap();
        assert!(ok.success());
    }
    let forge = MockServer::start().await;
    otto_core::secrets::put_async(&f.ctx.secrets, "gl-post", "glpat-test")
        .await
        .unwrap();
    let account = f
        .ctx
        .git_store
        .create_account(otto_state::NewGitAccount {
            user_id: f.user.id.clone(),
            provider: otto_core::domain::GitProviderKind::Gitlab,
            label: "gitlab".into(),
            username: "owner".into(),
            token_ref: "gl-post".into(),
            api_base_url: Some(forge.uri()),
            namespace: None,
            token_expires_at: None,
        })
        .await
        .unwrap();
    let repo = f
        .ctx
        .git_store
        .create_repo(otto_state::NewRepo {
            workspace_id: f.ws.id.clone(),
            name: "app".into(),
            path: main.to_string_lossy().into(),
            remote_url: Some("ssh://git@gitlab.ssh.example/team/app.git".into()),
            provider: Some(otto_core::domain::GitProviderKind::Gitlab),
            git_account_id: Some(account.id.clone()),
        })
        .await
        .unwrap();
    // A workflow review: stored as a local review (PR 0).
    let review = f
        .ctx
        .reviews_store
        .create_review(&repo.id, 0)
        .await
        .unwrap();
    let mr = json!({"iid": 7, "title": "t", "state": "opened", "source_branch": "f", "target_branch": "develop",
                    "updated_at": "2026-11-01T00:00:00Z", "web_url": "https://gitlab.example/team/app/-/merge_requests/7",
                    "diff_refs": {"base_sha": "a", "start_sha": "a", "head_sha": "b"}});
    let existing = json!([{"id": "d0", "notes": [{"id": 1, "body": "Already there\nold text", "author": {"name": "x"},
        "created_at": "2026-11-01T00:00:00Z", "position": {"new_path": "d.rs", "new_line": 9}}]}]);
    for (p, body) in [
        (MR.to_string(), mr),
        (format!("{MR}/discussions"), existing),
        (format!("{MR}/approvals"), json!({})),
        ("/api/v4/user".to_string(), json!({"id": 1})),
    ] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&forge)
            .await;
    }
    let note = json!({"id": 11, "body": "x", "author": {"name": "bot"}, "created_at": "2026-11-01T00:00:00Z"});
    for p in [format!("{MR}/discussions"), format!("{MR}/notes")] {
        Mock::given(method("POST"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(posting)
                    .set_body_json(json!({"id": "d1", "notes": [note.clone()], "body": "x"})),
            )
            .mount(&forge)
            .await;
    }
    Post {
        f,
        forge,
        repo_id: repo.id,
        review_id: review.id,
    }
}

impl Post {
    async fn draft(
        &self,
        sev: CommentSeverity,
        path: Option<&str>,
        line: Option<u32>,
        body: &str,
    ) -> Id {
        self.f
            .ctx
            .reviews_store
            .add_comment(&self.review_id, path, line, sev, body)
            .await
            .unwrap()
            .id
    }

    /// The run so far: a finished review step (and a "Gotchas" step file).
    async fn seed_run(&self, outcome: &str, with_pr: bool) {
        let review = NodeRunState {
            node_id: "n5".into(),
            status: otto_core::workflows::NodeStatus::Success,
            output: Some(
                json!({"review_id": self.review_id, "repo_id": self.repo_id, "passed": true,
                                "score": 91, "score_text": "91", "threshold": 80, "outcome": outcome}),
            ),
            step_no: Some(5),
            ..Default::default()
        };
        let intro = NodeRunState {
            node_id: "n13".into(),
            status: otto_core::workflows::NodeStatus::Success,
            step_no: Some(6),
            step_file: Some("step6-draft-pr-summary".into()),
            ..Default::default()
        };
        self.f
            .files
            .write_named("step6-draft-pr-summary.md", "## Gotchas\nWatch the cache.");
        self.f
            .files
            .write_named("go-standards-evals.md", "| gate | ok |");
        sqlx::query("UPDATE workflow_runs SET nodes_json = ? WHERE id = ?")
            .bind(serde_json::to_string(&vec![review, intro]).unwrap())
            .bind(&self.f.run_id)
            .execute(&self.f.ctx.pool)
            .await
            .unwrap();
        if with_pr {
            self.f.files.write_named("prs.json", &json!([{"repo_id": self.repo_id, "repo_path": "/x", "number": 7,
                "head": "f", "base": "develop", "url": "https://gitlab.example/team/app/-/merge_requests/7"}]).to_string());
        }
    }

    async fn run(&self, params: Value) -> Result<(Value, Vec<String>)> {
        self.f
            .run(json!({"id": "n6", "kind": "post_review_comments", "name": "Post", "params": params}), json!({}))
            .await
    }

    async fn posts(&self, suffix: &str) -> Vec<String> {
        self.forge
            .received_requests()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.method.as_str() == "POST" && r.url.path().ends_with(suffix))
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
            .collect()
    }
}

#[tokio::test]
async fn posts_inline_info_and_summary_once_with_the_run_pr_number() {
    let p = post_fixture(201).await;
    let bug = p
        .draft(
            CommentSeverity::Bug,
            Some("a.rs"),
            Some(3),
            "Null deref\ndetails",
        )
        .await;
    p.draft(CommentSeverity::Warn, Some("b.rs"), Some(5), "Slow loop")
        .await;
    p.draft(CommentSeverity::Info, Some("c.rs"), Some(1), "Naming nit")
        .await;
    p.draft(
        CommentSeverity::Bug,
        Some("d.rs"),
        Some(9),
        "Already there\nnew wording",
    )
    .await;
    p.seed_run("passed", true).await;
    let params = json!({"review_from": "n5", "summary_intro_from": "n13", "summary_files": ["go-standards-evals.md"]});
    let (out, _) = p.run(params.clone()).await.unwrap();
    assert_eq!(
        (out["posted"].as_u64(), out["duplicates"].as_u64()),
        (Some(3), Some(1)),
        "{out}"
    );
    assert_eq!(
        out["pr"]["number"], 7,
        "the PR from prs.json, never the review's PR 0"
    );
    assert_eq!(out["passed"], true, "the review's output is forwarded");
    let inline = p.posts("/discussions").await;
    assert_eq!(inline.len(), 2, "bug + warn inline, the duplicate skipped");
    let notes = p.posts("/notes").await;
    assert_eq!(notes.len(), 2, "one combined info comment + one summary");
    assert!(notes[0].contains("Naming nit"), "{}", notes[0]);
    let summary = &notes[1];
    for part in [
        "Gotchas",
        "score 91/100",
        "pass",
        "merge_requests/7",
        "| gate | ok |",
        "1 info",
    ] {
        assert!(summary.contains(part), "summary misses {part}: {summary}");
    }
    let c = p.f.ctx.reviews_store.get_comment(&bug).await.unwrap();
    assert_eq!((c.state, c.posted), (CommentState::Approved, true));
    assert_eq!(out["deliverables"][0]["detail"], "3 posted");
    // Again (a resumed step): nothing is posted twice.
    let (out, _) = p.run(params).await.unwrap();
    assert_eq!(out["posted"], 0);
    assert_eq!(
        (
            p.posts("/discussions").await.len(),
            p.posts("/notes").await.len()
        ),
        (2, 2)
    );
}

#[tokio::test]
async fn max_inline_moves_the_rest_into_one_comment_and_info_can_be_skipped() {
    let p = post_fixture(201).await;
    for (i, f) in ["a.rs", "b.rs", "c.rs"].iter().enumerate() {
        p.draft(
            CommentSeverity::Bug,
            Some(f),
            Some(i as u32 + 1),
            &format!("bug {i}"),
        )
        .await;
    }
    p.draft(CommentSeverity::Info, Some("x.rs"), Some(1), "info")
        .await;
    p.seed_run("passed", true).await;
    let (out, _) = p
        .run(json!({"max_inline": 1, "info": "skip", "summary": false}))
        .await
        .unwrap();
    assert_eq!(
        (out["posted"].as_u64(), out["overflow"].as_u64()),
        (Some(2), Some(2)),
        "{out}"
    );
    assert_eq!(p.posts("/discussions").await.len(), 1);
    let notes = p.posts("/notes").await;
    assert_eq!(
        notes.len(),
        1,
        "one More findings comment, no info, no summary"
    );
    assert!(
        notes[0].contains("More findings (2)") && !notes[0].contains("info"),
        "{}",
        notes[0]
    );
}

#[tokio::test]
async fn local_review_posts_nothing_and_incomplete_review_is_an_error() {
    let p = post_fixture(201).await;
    p.draft(CommentSeverity::Bug, Some("a.rs"), Some(3), "bug")
        .await;
    p.seed_run("passed", false).await;
    let (out, _) = p.run(json!({})).await.unwrap();
    assert_eq!(out["deliverables"][0]["detail"], "no PR (local review)");
    assert!(
        p.forge
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty(),
        "no forge call"
    );
    p.seed_run("incomplete", true).await;
    let err = p.run(json!({})).await.expect_err("incomplete");
    assert!(
        err.to_string().contains("nothing to post")
            && err.to_string().contains("no PR comment was posted"),
        "{err}"
    );
}

#[tokio::test]
async fn every_post_failing_is_an_error_and_releases_the_claims() {
    let p = post_fixture(500).await;
    let id = p
        .draft(CommentSeverity::Bug, Some("a.rs"), Some(3), "bug")
        .await;
    p.seed_run("passed", true).await;
    let err = p
        .run(json!({"summary": false}))
        .await
        .expect_err("all failed");
    assert!(err.to_string().contains("every post failed"), "{err}");
    let c = p.f.ctx.reviews_store.get_comment(&id).await.unwrap();
    assert!(
        !c.posted && c.state == CommentState::Draft,
        "a later run can post it"
    );
    let _ = body_string_contains("x");
}

#[tokio::test]
async fn a_posted_summary_keeps_the_step_ok_when_inline_posts_fail_and_a_clean_pr_shows_only_the_summary(
) {
    // Inline posts fail (5xx, never retried), the summary note posts.
    let p = post_fixture(201).await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/discussions")))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .mount(&p.forge)
        .await;
    p.draft(CommentSeverity::Bug, Some("a.rs"), Some(3), "bug")
        .await;
    p.seed_run("passed", true).await;
    let (out, logs) = p.run(json!({})).await.expect("the summary posted");
    assert_eq!(
        (out["posted"].as_u64(), out["failed"].as_u64()),
        (Some(0), Some(1)),
        "{out}"
    );
    let states: Vec<(&str, &str)> = out["deliverables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["label"].as_str().unwrap(), d["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        states,
        [("PR comments", "failed"), ("PR summary comment", "done")],
        "{out}"
    );
    assert!(logs.iter().any(|l| l.starts_with("⚠")), "{logs:?}");

    // No findings at all: the summary is the only deliverable.
    let p = post_fixture(201).await;
    p.seed_run("passed", true).await;
    let (out, _) = p.run(json!({})).await.unwrap();
    let labels: Vec<&str> = out["deliverables"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["label"].as_str())
        .collect();
    assert_eq!(labels, ["PR summary comment"], "{out}");
}

#[tokio::test]
async fn summary_files_outside_the_bare_names_are_never_posted() {
    let p = post_fixture(201).await;
    p.seed_run("passed", true).await;
    let dir = p.f.files.dir_str().unwrap();
    std::fs::create_dir_all(format!("{dir}/attachments")).unwrap();
    std::fs::write(format!("{dir}/attachments/internal.txt"), "INTERNAL").unwrap();
    p.run(json!({"summary_files": ["attachments/internal.txt", "go-standards-evals.md"]}))
        .await
        .unwrap();
    let notes = p.posts("/notes").await;
    let summary = notes.last().expect("a summary");
    assert!(summary.contains("| gate | ok |"), "{summary}");
    assert!(!summary.contains("INTERNAL"), "{summary}");
}

/// CR1-052 (4): a bare summary-file name that is a symlink out of the run
/// dir is never read into the PR summary.
#[cfg(unix)]
#[tokio::test]
async fn a_bare_summary_file_name_that_links_out_of_the_run_dir_is_never_posted() {
    let p = post_fixture(201).await;
    p.seed_run("passed", true).await;
    let dir = p.f.files.dir_str().unwrap();
    let secret = p.f.dir.path().join("secret.md");
    std::fs::write(&secret, "OUTSIDE").unwrap();
    std::os::unix::fs::symlink(&secret, format!("{dir}/leak.md")).unwrap();
    p.run(json!({"summary_files": ["leak.md", "go-standards-evals.md"]}))
        .await
        .unwrap();
    let notes = p.posts("/notes").await;
    let summary = notes.last().expect("a summary");
    assert!(summary.contains("| gate | ok |"), "{summary}");
    assert!(!summary.contains("OUTSIDE"), "{summary}");
}

/// CR1-052 (4): one inline post failing and one landing is a partial
/// delivery, not done and not failed.
#[tokio::test]
async fn one_inline_post_failing_of_two_is_a_partial_delivery() {
    let p = post_fixture(201).await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/discussions")))
        .and(body_string_contains("bug A"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .mount(&p.forge)
        .await;
    p.draft(CommentSeverity::Bug, Some("a.rs"), Some(3), "bug A")
        .await;
    p.draft(CommentSeverity::Bug, Some("b.rs"), Some(4), "bug B")
        .await;
    p.seed_run("passed", true).await;
    let (out, _) = p.run(json!({"summary": false})).await.unwrap();
    assert_eq!(
        (out["posted"].as_u64(), out["failed"].as_u64()),
        (Some(1), Some(1)),
        "{out}"
    );
    let d = &out["deliverables"][0];
    assert_eq!(
        (d["label"].as_str(), d["state"].as_str()),
        (Some("PR comments"), Some("partial")),
        "{out}"
    );
}

/// A repeat review with two accepted prior claims and three new warnings.
/// The only network peer is the mock forge, including the discussion read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goals_only_repeat_review_scores_and_posts_only_verified_current_claims() {
    repeat_review(40, 40).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bitbucket_abbreviated_head_survives_review_and_posting() {
    repeat_review(12, 12).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bitbucket_checkout_and_discussion_can_use_different_sha_lengths() {
    repeat_review(12, 40).await;
    repeat_review(40, 12).await;
}

#[allow(clippy::disallowed_methods)]
async fn repeat_review(checkout_len: usize, forge_len: usize) {
    use otto_review::engine::raw_claim_id;
    let p = post_fixture(201).await;
    let mut f = p.f;
    let root = f.dir.path();
    let main = root.join("main");
    let fake = root.join("fakes");
    std::fs::create_dir(&fake).unwrap();
    crate::modules::review::thread_review_tests::install_fake_review_runtime(
        &mut f.ctx, root, &fake,
    );
    otto_state::SettingsRepo::new(f.ctx.pool.clone())
        .put("agent_admission_enabled", &json!(false))
        .await
        .unwrap();
    let git = |args: &[&str]| {
        let output = otto_git::hardened_std_command()
            .current_dir(&main)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    git(&["commit", "--allow-empty", "-qm", "base"]);
    git(&["branch", "-M", "develop"]);
    let base = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-qb", "f"]);
    let lines = (1..=343)
        .map(|n| format!("deposit({n})\n"))
        .collect::<String>();
    std::fs::write(main.join("pay.go"), lines).unwrap();
    git(&["add", "pay.go"]);
    git(&["commit", "-qm", "deposit"]);
    let head = git(&["rev-parse", "HEAD"]);
    // Simulate Bitbucket's abbreviated source.commit.hash on our mock forge.
    let forge_head = &head[..forge_len];
    let mr = json!({"iid":7,"title":"Deposit","state":"opened","source_branch":"f","target_branch":"develop","sha":forge_head,
        "updated_at":"2026-11-01T00:00:00Z","web_url":"https://gitlab.example/team/app/-/merge_requests/7",
        "diff_refs":{"base_sha":base,"start_sha":base,"head_sha":forge_head}});
    let current = Mock::given(method("GET"))
        .and(path(MR))
        .respond_with(ResponseTemplate::new(200).set_body_json(mr.clone()))
        .with_priority(2);
    current.mount(&p.forge).await;
    let prior = f
        .ctx
        .reviews_store
        .create_review(&p.repo_id, 7)
        .await
        .unwrap();
    let mut dispositions = vec![];
    for (line, body) in [(328, "Old FX date"), (342, "Old login rule")] {
        let (issue, _) = f
            .ctx
            .findings_store
            .upsert(&otto_state::NewFinding {
                review_id: &prior.id,
                workspace_id: &f.ws.id,
                repo_id: &p.repo_id,
                pr_number: Some(7),
                path: Some("pay.go"),
                line: Some(line),
                line_end: None,
                severity: "bug",
                category: Some("correctness"),
                title: body,
                body,
                evidence: "old contract",
                agent_reasoning_summary: "",
                suggested_fix: None,
                produced_by_agent: None,
                reviewer: "otto",
                fingerprint: body,
                run_id: &prior.id,
            })
            .await
            .unwrap();
        dispositions.push(json!({"finding_id":issue.id,"disposition":"not_relevant","evidence":"Approval day accepted"}));
    }
    f.ctx
        .reviews_store
        .set_status(&prior.id, otto_core::domain::ReviewStatus::Done, None)
        .await
        .unwrap();
    let plan = json!({"summary":"Deposit","related_modules":[],"risks":[],"prior_findings":dispositions,
        "lenses":[{"name":"Correctness","reason":"payments","instructions":"verify"}]});
    let cases = [
        (328, "wallet rounding"),
        (341, "rate lookup latency"),
        (342, "midnight rollover"),
    ];
    let mut drafts = vec![];
    let mut claims = vec![];
    for (i, (line, body)) in cases.iter().enumerate() {
        let mut c = json!({"path":"pay.go","line":line,"severity":"warn","body":body});
        claims.push(c.clone());
        c["source_ids"] = json!([raw_claim_id(0, i)]);
        c["category"] = json!("correctness");
        c["disposition"] = json!("verified");
        c["evidence"] = json!(format!("pay.go:{line} confirms {body}"));
        drafts.push(c);
    }
    for i in 0..2 {
        drafts.push(json!({"source_ids":[raw_claim_id(1,i)],"severity":"bug","body":"Accepted scope","disposition":"not_relevant","evidence":"Approval day accepted per request"}));
    }
    for (file, data) in [
        (
            "scope",
            json!([{"severity":"info","body":plan.to_string()}]),
        ),
        ("reviewer", json!(claims)),
        ("summarizer", json!(drafts)),
    ] {
        std::fs::write(fake.join(format!("{file}.json")), data.to_string()).unwrap();
    }
    let store = WorkflowsRepo::new(f.ctx.pool.clone());
    let wf = store.get_run(&f.run_id).await.unwrap().workflow_id;
    let earlier = store
        .create_run(
            &wf,
            &f.ws.id,
            &json!({"trigger":"chat","goals":["Exclude the primary-read test."]}),
            Some(&f.user.id),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE workflow_runs SET started_at='2020-01-01T00:00:00Z' WHERE id=?")
        .bind(&earlier.id)
        .execute(&f.ctx.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO workflow_checkpoints(run_id,node_id,checkpoint_json) VALUES(?, 'n5#review.0', ?)")
        .bind(&earlier.id).bind(json!({"output":{"review_id":prior.id}}).to_string()).execute(&f.ctx.pool).await.unwrap();
    let reviews = &f.ctx.reviews_store;
    assert!(reviews
        .prior_requests(&p.repo_id, 8, &f.run_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        reviews
            .first_candidate_for_repo(std::slice::from_ref(&prior.id), &p.repo_id)
            .await
            .unwrap(),
        Some(prior.id.clone())
    );
    let trigger = admit_goals_only(&f).await;
    let brief = otto_workflows::context::render_brief(
        "PR Reviewer",
        "",
        &f.run_id,
        &trigger,
        &[],
        &[],
        false,
        false,
    );
    assert!(
        brief.contains("Trace rounding, including thresholds."),
        "{brief}"
    );
    f.files.write_brief(&brief);
    f.files.write_named("step1-lookup.md", &"x".repeat(51000));
    f.files.write_named("prs.json",&json!([{"repo_id":p.repo_id,"repo_path":main,"number":7,"head":"f","base":"develop","head_sha":&head[..checkout_len]}]).to_string());
    let step = json!({"repos":[{"repo_id":p.repo_id,"worktree":main,"base":"develop"}]});
    let (out, logs) = f
        .run_after(
            json!({"id":"n5","kind":"review_run","params":{
        "providers":["claude"],"lenses":["Correctness"],"summarizer":{"provider":"claude"},
        "scoring":{"bug":25,"warn":3,"info":0},"threshold":80,"allow_summary_fallback":false}}),
            trigger,
            step,
        )
        .await
        .unwrap();
    assert_eq!(out["score"], 91, "{out} {logs:?}");
    assert_eq!(out["passed"], true);
    assert!(out["goals_score"].is_null());
    assert_eq!(out["severity"], json!({"bug":0,"warn":3,"info":0}));
    let review_id = out["review_id"].as_str().unwrap().to_string();
    let review = f.ctx.reviews_store.get_review(&review_id).await.unwrap();
    assert_eq!(review.pr_number, 7);
    let plan = review.scope_plan.unwrap();
    assert_eq!(plan.head_sha, head);
    assert_eq!(plan.prior_findings.len(), 2);
    assert!(plan
        .verification_notes
        .join(" ")
        .contains("Approval day accepted"));
    for i in [0, 1] {
        let prompt = f
            .ctx
            .reviews_store
            .get_agent_prompt(&review_id, i)
            .await
            .unwrap()
            .unwrap();
        for text in [
            "Exclude the primary-read test.",
            "Respect approval day.",
            "Trace rounding, including thresholds.",
            "Already there",
        ] {
            assert!(prompt.contains(text), "missing {text} in agent {i}");
        }
        if i == 1 {
            for item in drafts {
                assert!(prompt.contains(item["source_ids"][0].as_str().unwrap()));
            }
            break;
        }
    }
    assert_eq!(
        f.ctx
            .findings_store
            .list_for_review(&prior.id)
            .await
            .unwrap()
            .len(),
        2
    );
    let review = NodeRunState {
        node_id: "n5".into(),
        status: otto_core::workflows::NodeStatus::Success,
        output: Some(out),
        step_no: Some(5),
        ..Default::default()
    };
    sqlx::query("UPDATE workflow_runs SET nodes_json=? WHERE id=?")
        .bind(json!([review]).to_string())
        .bind(&f.run_id)
        .execute(&f.ctx.pool)
        .await
        .unwrap();
    let p = Post { f, review_id, ..p };
    if forge_len == 12 {
        let mut moved = mr;
        let different = format!(
            "{}{}",
            &head[..11],
            if &head[11..12] == "0" { "1" } else { "0" }
        );
        moved["sha"] = json!(different);
        moved["diff_refs"]["head_sha"] = json!(different);
        // Only the first posting attempt sees a changed head.
        Mock::given(method("GET"))
            .and(path(MR))
            .respond_with(ResponseTemplate::new(200).set_body_json(moved))
            .with_priority(1)
            .up_to_n_times(1)
            .expect(1)
            .mount(&p.forge)
            .await;
        let err = p.run(json!({"review_from":"n5"})).await.unwrap_err();
        assert!(
            err.to_string().contains("has changed since review"),
            "{err}"
        );
        assert!(p.posts("/discussions").await.is_empty());
        assert!(p.posts("/notes").await.is_empty());
    }
    for expected in [3, 0] {
        let (sent, logs) = p.run(json!({"review_from":"n5"})).await.unwrap();
        assert_eq!(sent["posted"], expected, "{sent} {logs:?}");
    }
    let inline = p.posts("/discussions").await;
    assert_eq!(inline.len(), 3);
    for (_, text) in cases {
        assert!(inline.iter().any(|body| body.contains(text)));
    }
    let notes = p.posts("/notes").await;
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("score 91/100"));
}

#[tokio::test]
async fn a_moved_issue_only_replies_to_the_original_thread_for_changed_evidence() {
    let mut p = post_fixture(201).await;
    let ctx = &p.f.ctx;
    let thread = format!("{MR}/discussions/d0/notes");
    Mock::given(method("POST")).and(path(thread.clone())).respond_with(ResponseTemplate::new(201)
        .set_body_json(json!({"id":2,"body":"reply","author":{"name":"bot"},"created_at":"2026-11-02T00:00:00Z"})))
        .mount(&p.forge).await;
    let mut prior = None;
    for (i, (line, body, evidence)) in [
        (9, "Already there\nold text", "unchecked case"),
        (20, "Same defect with a new title", "unchecked case"),
        (
            25,
            "The fix still misses zero",
            "d.rs:25 divides by zero on an empty order",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        p.review_id = ctx
            .reviews_store
            .create_review(&p.repo_id, 7)
            .await
            .unwrap()
            .id;
        let id = p
            .draft(CommentSeverity::Warn, Some("d.rs"), Some(line), body)
            .await;
        let draft=serde_json::from_value(json!({"severity":"warn","body":body,"line":line,"path":"d.rs","category":"correctness","disposition":"verified","evidence":evidence})).unwrap();
        otto_review::promote::promote_finding(
            (&ctx.findings_store, &ctx.finding_events_store),
            (&p.review_id, &p.f.ws.id, &p.repo_id, 7, ""),
            &draft,
            &id,
            &[],
            prior.as_ref(),
        )
        .await
        .unwrap();
        let current = ctx
            .findings_store
            .observations(&p.review_id)
            .await
            .unwrap()
            .pop()
            .unwrap();
        if let Some(earlier) = prior {
            assert_eq!(current.id, earlier.id);
        }
        prior = Some(current);
        if i == 0 {
            ctx.reviews_store
                .set_comment_state(&id, CommentState::Approved, true)
                .await
                .unwrap();
            continue;
        }
        p.seed_run("passed", true).await;
        let (out, _) = p.run(json!({"summary":false})).await.unwrap();
        assert_eq!(out["posted"], i - 1, "{out}");
        assert_eq!(out["duplicates"], 2 - i, "{out}");
        assert_eq!(p.posts("/discussions").await.len(), 0);
    }
    assert_eq!(p.posts(&thread).await.len(), 1);
    assert!(p.posts(&thread).await[0].contains("still misses zero"));
}

#[tokio::test]
async fn seven_target_timeout_skips_all_publication_even_without_require_pass() {
    let p = post_fixture(201).await;
    let scores = [
        Some(76),
        Some(66),
        Some(94),
        Some(97),
        None,
        Some(85),
        Some(97),
    ];
    let targets=scores.into_iter().enumerate().map(|(i,score)|{
        let passed=score.is_some_and(|v|v>=80);
        json!({"review_id":format!("review-{i}"),"repo_id":format!("repo-{i}"),"score":score,
            "reason":if score.is_none(){"final verifier timeout"}else{"threshold"},
            "outcome":if score.is_none(){"incomplete"}else if passed{"passed"}else{"failed"},"passed":passed,"complete":score.is_some()}).as_object().unwrap().clone()
    }).collect();
    let (out, passed) = otto_workflows::review_scoring::aggregate(targets, 7);
    assert!(!passed && out["complete"] == false && out["score"].is_null());
    assert_eq!(
        out["target_counts"],
        json!({"passed":4,"failed":2,"incomplete":1})
    );
    assert!(out["reason"]
        .as_str()
        .unwrap()
        .contains("repo-4 (review-4)"));
    let review = NodeRunState {
        node_id: "n5".into(),
        status: otto_core::workflows::NodeStatus::Error,
        output: Some(Value::Object(out)),
        step_no: Some(5),
        ..Default::default()
    };
    sqlx::query("UPDATE workflow_runs SET nodes_json=? WHERE id=?")
        .bind(json!([review]).to_string())
        .bind(&p.f.run_id)
        .execute(&p.f.ctx.pool)
        .await
        .unwrap();
    let err = p.run(json!({"review_from":"n5"})).await.unwrap_err();
    assert!(err.to_string().contains("incomplete"), "{err}");
    assert!(p.forge.received_requests().await.unwrap().is_empty());
}

/// Use the real chat admission path with only a local log step. Its saved
/// request feeds the controlled checkout, review and posting fixtures above.
async fn admit_goals_only(f: &NodeFixture) -> Value {
    use otto_channels::workflow_trigger::WorkflowChatTrigger;
    let repo = WorkflowsRepo::new(f.ctx.pool.clone());
    let graph: WorkflowGraph = serde_json::from_value(
        json!({"nodes":[{"id":"log","kind":"log","params":{"message":"test"}}],"edges":[]}),
    )
    .unwrap();
    let wf = repo
        .create(&f.ws.id, "PR Reviewer", "", "", &graph, &f.user.id)
        .await
        .unwrap();
    let request="Action: Workflow\nName: PR Reviewer\nGoals:\n\n1. Respect approval day.\n2) Trace rounding, including thresholds.";
    let chat = otto_workflows::chat::WorkflowChatTriggerImpl { ctx: f.ctx.clone() };
    let ack = chat
        .try_start(
            &f.ws.id,
            "slack",
            "fixture",
            Some("1.0"),
            "fixture",
            None,
            request,
            &[],
        )
        .await
        .unwrap();
    let id: String = sqlx::query_scalar("SELECT id FROM workflow_runs WHERE workflow_id=?")
        .bind(&wf.id)
        .fetch_one(&f.ctx.pool)
        .await
        .unwrap_or_else(|e| panic!("{} {e}", ack.reply));
    let run = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = repo.get_run(&id).await.unwrap();
            if !matches!(run.status.as_str(), "pending" | "running") {
                break run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(run.status.as_str(), "success", "{:?}", run.error);
    assert_eq!(run.input["raw"], request);
    assert_eq!(
        run.input["goals"],
        json!([
            "Respect approval day.",
            "Trace rounding, including thresholds."
        ])
    );
    run.input
}
