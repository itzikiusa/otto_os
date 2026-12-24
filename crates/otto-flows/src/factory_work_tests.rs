//! A run over three repositories: one task finished, one at work, one
//! repository nobody touched.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use otto_core::{Id, cancel_signal::CancelSignal};
use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::engine::{FINAL_TREE, join_stamp};
use crate::executor::{AgentOutput, AgentProgress, FlowAgentExecutor, FlowTurn};
use crate::factory_hooks::{RunRepo, changes, file_patch};
use crate::service::checkpoint;

struct Nobody;

#[async_trait]
impl FlowAgentExecutor for Nobody {
    async fn resolve(&self, _: &str, role: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(role.clone())
    }
    async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(None)
    }
    async fn execute(
        &self,
        _: FlowTurn,
        _: mpsc::UnboundedSender<AgentProgress>,
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        Err(Error::Conflict("no agent works here".into()))
    }
}

#[allow(clippy::disallowed_methods)] // a test's own fixture
fn sh(dir: &Path, args: &[&str]) -> String {
    let out = otto_git_cmd::test_git()
        .current_dir(dir)
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {said}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn put(root: &Path, path: &str, text: impl AsRef<[u8]>) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

struct Rig {
    svc: Arc<FlowsService>,
    /// The own worktree of the task at work, at its repository.
    web: PathBuf,
    /// Outside every repository.
    secret: PathBuf,
    _dir: tempfile::TempDir,
}

const RUN: &str = "run1";

fn task(id: &str, seq: usize, file: &str, status: TaskStatus, folder: Option<&Path>) -> Value {
    let now = Utc::now();
    json!({
        "id": id, "run_id": RUN, "seq": seq, "title": format!("Task {id}"), "description": "",
        "owned_files": [file], "status": status, "assigned_provider": null, "assigned_model": null,
        "assigned_session_id": null, "worktree_path": folder, "required_skills": [],
        "skill_checks": [], "review_notes": null, "fix_attempts": 0, "tokens_used": 0,
        "created_at": now, "updated_at": now, "bet": null,
    })
}

fn snapshot(workspace: &str, user: &str, cwd: &Path) -> FlowRunSnapshot {
    let now = Utc::now();
    let step = ThreadFlowStep {
        id: "build".into(),
        run_id: RUN.into(),
        step_key: "build".into(),
        title: "Build".into(),
        step_order: 0,
        status: StepStatus::Running,
        delegated_to_ai: false,
        iteration: 0,
        budget_secs: 0,
        active_secs: 0,
        lock_wait_secs: 0,
        output_summary: None,
        started_at: Some(now),
        finished_at: None,
    };
    FlowRunSnapshot {
        run: ThreadFlowRun {
            directions: Vec::new(),
            id: RUN.into(),
            workspace_id: workspace.into(),
            root_session_id: None,
            preset_id: "feature-implementation".into(),
            preset_name: "Feature".into(),
            title: "t".into(),
            prompt: "p".into(),
            cwd: cwd.to_string_lossy().into_owned(),
            status: RunStatus::Running,
            current_step_id: Some("build".into()),
            current_iteration: 0,
            config: FlowPresetConfig::default(),
            external_links: Vec::new(),
            skills: Vec::new(),
            instructions: String::new(),
            context_digest: None,
            metrics: FlowRunMetrics::default(),
            summary_markdown: None,
            comparison: None,
            error_message: None,
            created_by: user.into(),
            created_at: now,
            updated_at: now,
            finished_at: None,
            goal: None,
            pull_requests: Vec::new(),
            review_scores: Vec::new(),
            attachments: Vec::new(),
            outcome: None,
            branch: None,
            base_branch: None,
            base_sha: None,
            worktree_path: None,
            branches: Vec::new(),
            branch_notice: None,
            plan_changes: Vec::new(),
            permissions: Vec::new(),
            waits: Vec::new(),
        },
        steps: vec![step],
        tasks: Vec::new(),
        questions: Vec::new(),
        findings: Vec::new(),
        agents: Vec::new(),
        checks: Vec::new(),
    }
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let secret = base.join("secret.html");
        std::fs::write(&secret, "<p>secret</p>").unwrap();
        let trees = base.join("trees");
        let mut repos = json!({});
        for name in ["api", "docs", "web"] {
            let repo = base.join("code").join(name);
            put(&repo, "a.txt", "one\ntwo\n");
            sh(&repo, &["init", "-q", "-b", "main"]);
            sh(&repo, &["add", "."]);
            sh(&repo, &["commit", "-q", "-m", "base"]);
            sh(&repo, &["branch", "factory/F-1"]);
            repos[name] = json!({
                "root": trees.join(RUN).join("integration").join(name),
                "baseline": sh(&repo, &["rev-parse", "HEAD^{tree}"]),
                "checkout": repo, "branch": "factory/F-1",
            });
        }
        // The finished task's work is on the branch, a link out of it too.
        let api = trees.join(RUN).join("integration/api");
        let made = api.to_str().unwrap();
        let checkout = base.join("code/api");
        sh(&checkout, &["worktree", "add", "-q", made, "factory/F-1"]);
        put(&api, "mockups/home.html", "<h1>Home</h1>\n");
        std::os::unix::fs::symlink(&secret, api.join("leak.html")).unwrap();
        sh(&api, &["add", "."]);
        sh(&api, &["commit", "-q", "-m", "first"]);
        // The other one is still being written.
        let own = trees.join(RUN).join("task-t2-0");
        let web = own.join("web");
        let made = web.to_str().unwrap();
        let checkout = base.join("code/web");
        sh(
            &checkout,
            &["worktree", "add", "-q", "--detach", made, "main"],
        );
        put(&web, "a.txt", "one\nTWO\n");
        put(&web, "art/new.svg", "<svg>\n</svg>\n");
        put(&web, "art/shot.png", b"\x89PNG\0\0");
        put(&web, ".env", "TOKEN=x\n");

        let pool = otto_state::open(&base.join("f.db")).await.unwrap();
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("owner", "unused", "Owner", true)
            .await
            .unwrap();
        let ws = otto_state::WorkspacesRepo::new(pool.clone())
            .create("Work", base.to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let svc = FlowsService::with_executor(pool, events, Arc::new(Nobody), trees);
        let snap = snapshot(&ws.id, &user.id, &base.join("code/api"));
        svc.store.insert(&snap, Vec::new()).await.unwrap();
        let tasks = [
            task("t1", 1, "api/mockups", TaskStatus::Done, None),
            task("t2", 2, "web/a.txt", TaskStatus::InProgress, Some(&own)),
            task("t3", 3, "docs/a.txt", TaskStatus::Pending, None),
        ];
        let start = repos["web"]["baseline"].clone();
        svc.store
            .change(RUN, |snap, out| {
                for task in tasks {
                    snap.tasks.push(serde_json::from_value(task)?);
                }
                checkpoint(out, "repo", json!({"repos": repos, "picked": "api"}));
                checkpoint(out, "build:task-t2-0-base", start);
                Ok(())
            })
            .await
            .unwrap();
        Self {
            svc,
            web,
            secret,
            _dir: dir,
        }
    }

    async fn working(&self) -> Vec<TaskChanges> {
        let snap = self.svc.store.snapshot(RUN).await.unwrap();
        working(&self.svc, &snap, None).await
    }

    async fn mark(&self, key: &str, value: Value) {
        let mark = |_: &mut FlowRunSnapshot, out: &mut Vec<_>| {
            checkpoint(out, key, value);
            Ok(())
        };
        self.svc.store.change(RUN, mark).await.unwrap();
    }
}

fn rows(files: &[ChangedFile]) -> Vec<(&str, char, u64, u64)> {
    (files.iter())
        .map(|f| (f.path.as_str(), f.status, f.additions, f.deletions))
        .collect()
}

#[tokio::test]
async fn every_repository_is_listed_and_unfinished_work_stands_apart() {
    let rig = Rig::new().await;
    let done = changes(&rig.svc, RUN).await.unwrap().unwrap();
    assert_eq!(
        rows(&done.files),
        [
            ("api/leak.html", 'A', 1, 0),
            ("api/mockups/home.html", 'A', 1, 0)
        ]
    );
    let repo = |rel: &str, files, additions| RunRepo {
        rel: rel.into(),
        files,
        additions,
        deletions: 0,
    };
    assert_eq!(
        done.repos,
        [repo("api", 2, 2), repo("docs", 0, 0), repo("web", 0, 0)]
    );

    // Only the task at work, its untracked files too, without its .env.
    let work = rig.working().await;
    assert_eq!(work.len(), 1);
    assert_eq!((work[0].task_id.as_str(), work[0].repo()), ("t2", "web"));
    assert_eq!(
        rows(&work[0].files),
        [
            ("web/a.txt", 'M', 1, 1),
            ("web/art/new.svg", 'A', 2, 0),
            ("web/art/shot.png", 'A', 0, 0),
        ]
    );
    assert_eq!(work[0].more, 0);
    let snap = rig.svc.store.snapshot(RUN).await.unwrap();
    assert!(working(&rig.svc, &snap, Some("t3")).await.is_empty());

    // One file's change, tracked or new; nothing for a file of the branch.
    let patch = async |path: &str| working_patch(&work[0], path).await.unwrap();
    assert!(patch("web/a.txt").await.unwrap().contains("-two\n+TWO"));
    let new = patch("web/art/new.svg").await.unwrap();
    assert!(new.contains("@@ -0,0 +1,2 @@\n+<svg>\n+</svg>\n"), "{new}");
    let picture = patch("web/art/shot.png").await.unwrap();
    assert!(picture.contains("Binary files /dev/null"), "{picture}");
    assert_eq!(patch("web/.env").await, None);
    assert_eq!(patch("api/mockups/home.html").await, None);
    let branch = file_patch(&done, "web/a.txt").await.unwrap();
    assert_eq!(branch, None);
}

#[tokio::test]
async fn finished_or_vanished_work_is_left_out() {
    let rig = Rig::new().await;
    let ended = async |status: RunStatus| {
        let mut snap = rig.svc.store.snapshot(RUN).await.unwrap();
        snap.run.status = status;
        working(&rig.svc, &snap, None).await.len()
    };
    assert_eq!(ended(RunStatus::Paused).await, 1);
    assert_eq!(ended(RunStatus::Completed).await, 0);

    // Integrated: the branch has it now.
    let key = "build:task-t2-0-integrated";
    rig.mark(key, json!("tree")).await;
    assert!(rig.working().await.is_empty());
    rig.mark(key, Value::Null).await;
    assert_eq!(rig.working().await.len(), 1);

    // A folder that is not the task's own is never read.
    let mut snap = rig.svc.store.snapshot(RUN).await.unwrap();
    let other = rig.web.parent().unwrap().with_file_name("integration");
    snap.tasks[1].worktree_path = Some(other.to_string_lossy().into_owned());
    assert!(working(&rig.svc, &snap, None).await.is_empty());

    // The worktree went away between the listing and the read.
    let work = rig.working().await;
    std::fs::rename(&rig.web, rig.web.with_file_name("gone")).unwrap();
    let read = working_bytes(&work[0], "web/art/new.svg").await;
    assert!(matches!(read, Err(Error::NotFound(_))), "{read:?}");
    assert!(rig.working().await.is_empty());
}

#[tokio::test]
async fn only_a_listed_regular_file_of_bounded_size_is_served() {
    let rig = Rig::new().await;
    let gone = |read: Result<Vec<u8>>| matches!(read, Err(Error::NotFound(_)));
    let done = changes(&rig.svc, RUN).await.unwrap().unwrap();
    let home = file_bytes(&done, "api/mockups/home.html").await.unwrap();
    assert_eq!(home, b"<h1>Home</h1>\n");
    // Listed, but a link; there, but not changed; and out of the repository.
    for path in ["api/leak.html", "api/a.txt", "api/../../secret.html"] {
        assert!(gone(file_bytes(&done, path).await), "{path}");
    }

    let work = rig.working().await.remove(0);
    let svg = working_bytes(&work, "web/art/new.svg").await.unwrap();
    assert_eq!(svg, b"<svg>\n</svg>\n");
    for path in ["web/.env", "web/../../secret.html", "api/mockups/home.html"] {
        assert!(gone(working_bytes(&work, path).await), "{path}");
    }

    // Swapped after the listing: the file, then the folder that holds it.
    let shot = rig.web.join("art/shot.png");
    std::fs::remove_file(&shot).unwrap();
    std::os::unix::fs::symlink(&rig.secret, &shot).unwrap();
    assert!(gone(working_bytes(&work, "web/art/shot.png").await));
    let outside = rig.secret.with_file_name("outside");
    put(&outside, "new.svg", "<svg>secret</svg>");
    std::fs::rename(rig.web.join("art"), rig.web.join("was")).unwrap();
    std::os::unix::fs::symlink(&outside, rig.web.join("art")).unwrap();
    assert!(gone(working_bytes(&work, "web/art/new.svg").await));

    std::fs::remove_file(rig.web.join("art")).unwrap();
    put(
        &rig.web,
        "art/new.svg",
        vec![b' '; MAX_ASSET_BYTES as usize + 1],
    );
    let read = working_bytes(&work, "web/art/new.svg").await;
    assert!(matches!(read, Err(Error::PayloadTooLarge(_))));
}

#[tokio::test]
async fn a_mockup_is_still_there_when_the_run_and_its_worktrees_are_gone() {
    let rig = Rig::new().await;
    let code = rig.secret.with_file_name("code");
    let trees = ["api", "docs", "web"].map(|name| {
        (
            name,
            sh(&code.join(name), &["rev-parse", "factory/F-1^{tree}"]),
        )
    });
    let end = join_stamp(trees.iter().map(|(name, tree)| (*name, tree.as_str())));
    rig.mark(FINAL_TREE, json!(end)).await;
    tokio::fs::remove_dir_all(rig.web.parent().unwrap().parent().unwrap())
        .await
        .unwrap();
    // Not even the branch is needed: the recorded tree is.
    sh(&code.join("api"), &["worktree", "prune"]);
    sh(&code.join("api"), &["branch", "-D", "factory/F-1"]);

    let done = changes(&rig.svc, RUN).await.unwrap().unwrap();
    let home = file_bytes(&done, "api/mockups/home.html").await.unwrap();
    assert_eq!(home, b"<h1>Home</h1>\n");
    let link = file_bytes(&done, "api/leak.html").await;
    assert!(matches!(link, Err(Error::NotFound(_))), "{link:?}");
}

#[test]
fn what_can_be_looked_at_and_as_what() {
    // Never as HTML, SVG or script: opened directly it could run.
    for path in ["a/Home.HTML", "a.htm", "b.svg", "a/look.css", "a/app.js"] {
        assert_eq!(asset_type(path), Some("text/plain; charset=utf-8"));
    }
    assert_eq!(asset_type("shots/one.jpeg"), Some("image/jpeg"));
    assert_eq!(asset_type("spec.pdf"), Some("application/pdf"));
    for path in ["src/a.rs", ".env", "html", "png/readme"] {
        assert_eq!(asset_type(path), None, "{path}");
    }
}

#[test]
fn a_new_file_reads_as_added_lines() {
    let patch = new_file_patch("a.txt", Some(b"one\n\ntwo"));
    assert!(patch.ends_with("@@ -0,0 +1,3 @@\n+one\n+\n+two\n\\ No newline at end of file\n"));
    assert!(!new_file_patch("a.txt", Some(b"")).contains("@@"));
    assert!(new_file_patch("a.txt", None).contains("Binary files"));
}
