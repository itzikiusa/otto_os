//! Factory v2 over the real router and SQLite with a scripted flow agent:
//! an item's own flow and settings, repositories from anywhere, the workspace
//! settings and the start queue, with who may do what.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use otto_core::domain::{Capability, Feature, Repo, SessionKind, User, Workspace, WorkspaceRole};
use otto_core::{cancel_signal::CancelSignal, Error, Id, Result};
use otto_flows::{
    executor::{AgentOutput, AgentProgress, FlowTurn},
    types::{FlowRoleAssignment, ThreadFlowRun},
    FlowAgentExecutor, FlowsService,
};
use otto_state::DbPool;
use reqwest::Method;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Semaphore};

#[path = "factory_queue/permission.rs"]
mod permission;
#[path = "factory_queue/repositories.rs"]
mod repositories;
#[path = "factory_queue/safety.rs"]
mod safety;
#[path = "factory_queue/upgrade.rs"]
mod upgrade;
#[path = "factory_queue/waits.rs"]
mod waits;

/// A 1×1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// How the start of an item with this title is refused, if it is.
type Refusal = fn(&str) -> Option<Error>;

/// Every turn waits for a permit, then says it is done.
struct Agent {
    permits: Semaphore,
    turns: Mutex<Vec<(Id, PathBuf)>>,
    refuse: Mutex<Option<String>>,
    /// Why the start of a run with this title fails, if it does.
    fails: Mutex<Option<Refusal>>,
    /// Every turn fails at once.
    broken: std::sync::atomic::AtomicBool,
    /// Every turn asks the person something.
    asks: std::sync::atomic::AtomicBool,
    /// Every turn builds something real instead (see [`build`]).
    builds: Mutex<Option<Second>>,
    /// The repository every plan adds; each one then gets a new file.
    spans: Mutex<Option<PathBuf>>,
    /// How long a start takes before its run is stored.
    slow: Mutex<Duration>,
    /// The command every turn asks permission for before anything else.
    wants: Mutex<Option<&'static str>>,
    /// Who waits for the answer, and the answers given: by whom, and why not.
    asked: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    answers: Mutex<Vec<(String, Option<String>)>>,
}

#[async_trait]
impl FlowAgentExecutor for Agent {
    async fn answer_permission(
        &self,
        _: &Id,
        _: &str,
        by: &str,
        denied: Option<&str>,
    ) -> Result<()> {
        let gone = || Error::NotFound("pending request".into());
        let asked = self.asked.lock().unwrap().take().ok_or_else(gone)?;
        let answer = (by.to_string(), denied.map(str::to_string));
        self.answers.lock().unwrap().push(answer);
        asked.send(()).map_err(|()| gone())
    }
    async fn resolve(&self, _: &str, role: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        assert_ne!(role.model.as_deref(), Some("panics"));
        Ok(role.clone())
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        let slow = *self.slow.lock().unwrap();
        tokio::time::sleep(slow).await;
        let fails = *self.fails.lock().unwrap();
        if let Some(error) = fails.and_then(|fails| fails(&run.title)) {
            return Err(error);
        }
        match self.refuse.lock().unwrap().as_ref() {
            Some(title) if *title == run.title => Err(Error::Invalid("no such model".into())),
            _ if run.title == "breaks late" => Ok(Some("thread".into())),
            _ => Ok(None),
        }
    }
    /// Told once the run is stored.
    async fn notify_thread(&self, _: &Id, message: &str) {
        assert!(!message.contains("breaks late"));
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        self.turns
            .lock()
            .unwrap()
            .push((turn.run.id.clone(), turn.cwd.clone()));
        let wants = *self.wants.lock().unwrap();
        if let Some(command) = wants {
            self.ask(command, &progress, &cancel).await?;
        }
        let spans = self.spans.lock().unwrap().clone();
        if let Some(added) = spans {
            return Ok(AgentOutput {
                reply: repositories::span(&turn, &added).to_string(),
                ..AgentOutput::default()
            });
        }
        let builds = *self.builds.lock().unwrap();
        if let Some(second) = builds {
            let reply = build(&turn, second);
            if reply.is_null() && second == Second::Fails {
                return Err(Error::Upstream("the second task broke".into()));
            } else if reply.is_null() {
                cancel.cancelled().await;
                return Err(Error::Conflict("cancelled".into()));
            }
            return Ok(AgentOutput {
                reply: reply.to_string(),
                ..AgentOutput::default()
            });
        }
        if self.broken.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Error::Invalid("the agent broke".into()));
        }
        tokio::select! {
            permit = self.permits.acquire() => permit.unwrap().forget(),
            () = cancel.cancelled() => return Err(Error::Conflict("cancelled".into())),
        }
        let reply = if self.asks.load(std::sync::atomic::Ordering::Relaxed) {
            // Never the same one twice, which the engine would not ask again.
            let n = self.turns.lock().unwrap().len();
            json!({"questions": [{"question": format!("Which option of {n}?")}]})
        } else {
            json!({"summary": "done"})
        };
        Ok(AgentOutput {
            reply: reply.to_string(),
            ..AgentOutput::default()
        })
    }
}

/// How the second of a build's two tasks goes.
#[derive(Clone, Copy, PartialEq)]
enum Second {
    /// There is one task only: a small change (see [`small`]).
    None,
    Works,
    Fails,
    Hangs,
}

/// A planned change by role: the first task changes, adds, deletes and
/// renames a file; the second adds one, or (null) never answers.
fn build(turn: &FlowTurn, second: Second) -> Value {
    use otto_flows::types::AgentRole;
    let has = |text: &str| turn.prompt.contains(text);
    if second == Second::None {
        return small(turn);
    }
    // A run that may add repositories works beside its checkouts.
    let own = turn.cwd.join("app");
    let own = if own.is_dir() { own } else { turn.cwd.clone() };
    match turn.role {
        AgentRole::Planner if turn.label.contains("list") || has("owned_files") => json!({
        "checklist": [{"title": "It works"}],
        "tasks": [
            {"title": "First", "description": "do the first job",
             "owned_files": ["kept.txt", "new.txt", "gone.txt", "old.txt", "moved.txt"]},
            {"title": "Second", "description": "do the second job", "depends_on": [0],
             "owned_files": ["second.txt"]},
        ]}),
        AgentRole::Planner => json!({"summary": "Change the kept file and move the old one."}),
        AgentRole::Implementer if has("do the second job") && !has("do the first job") => {
            if second == Second::Hangs {
                std::fs::write(own.join("sketch.html"), "<h1>Draft</h1>\n").unwrap();
            }
            if second != Second::Works {
                return Value::Null;
            }
            std::fs::write(own.join("second.txt"), "2\n").unwrap();
            json!({"summary": "done"})
        }
        AgentRole::Implementer => {
            std::fs::write(own.join("kept.txt"), "one\nTWO\nthree\n").unwrap();
            std::fs::write(own.join("new.txt"), "a\nb\n").unwrap();
            std::fs::remove_file(own.join("gone.txt")).unwrap();
            std::fs::rename(own.join("old.txt"), own.join("moved.txt")).unwrap();
            json!({"summary": "done"})
        }
        AgentRole::Skeptic if has("Independently validate") => {
            let claims = turn.prompt.lines().filter(|l| l.starts_with("[{"));
            let mut claims = claims.filter_map(|l| serde_json::from_str::<Vec<Value>>(l).ok());
            let claims = claims.next_back().expect("the findings");
            let verified = |c: &Value| json!({"id": c["id"], "status": "verified", "note": "seen"});
            json!({"verifications": claims.iter().map(verified).collect::<Vec<_>>()})
        }
        AgentRole::LensReviewer => json!({"findings": [{
            "lens": "correctness", "severity": "minor", "title": "Loud", "file_path": "kept.txt",
            "line_start": 2, "claim": "It shouts", "evidence": "kept.txt line 2"}]}),
        _ => json!({"summary": "done"}),
    }
}

/// The home folder every search here sees instead of the real one: a
/// repository straight in it, and one in a folder macOS guards.
fn home() -> &'static Path {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let home = tempfile::tempdir().unwrap().keep().canonicalize().unwrap();
        git_repo(&home.join("solo"));
        git_repo(&home.join("Documents/guarded"));
        otto_factory::search_home_for_tests(home.clone());
        home
    })
}

/// A one-task change whose checks are commands, more of them than Quick lets
/// an agent judge; the suite runs under two titles.
fn small(turn: &FlowTurn) -> Value {
    use otto_flows::types::AgentRole;
    let check = |title: &str, priority: &str, command: &str| json!({"title": title, "kind": "command", "priority": priority, "command": command});
    match turn.role {
        AgentRole::Planner => json!({
            "summary": "Shout the second line of kept.txt.",
            "goal": "The second line is loud.",
            "checklist": [
                check("The second line of `kept.txt` is loud", "high", "grep -qx TWO kept.txt"),
                check("The other lines are unchanged", "high", "grep -qx one kept.txt"),
                check("The last line is kept", "medium", "grep -qx three kept.txt"),
                check("The full test suite passes", "low", "sh test.sh"),
                check("The old tests still pass", "low", "sh test.sh"),
            ],
            "tasks": [{"title": "Shout", "description": "change the second line",
                "owned_files": ["kept.txt"], "checks": [0, 1, 2, 3, 4]}],
        }),
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("app/kept.txt"), "one\nTWO\nthree\n").unwrap();
            json!({"summary": "done"})
        }
        AgentRole::Skeptic => panic!("nothing is left for a verifier agent"),
        AgentRole::Summarizer => json!({"summary":
            "## What changed\n\n- `kept.txt`: the second line is loud.\n\n## Tested\n\nAll of it."}),
        _ => json!({"summary": "done"}),
    }
}

/// Unconfined, as sessions are with the process sandbox off.
struct Checks;

#[async_trait]
impl otto_flows::CheckHost for Checks {
    async fn sandbox(&self, _: &str, _: &Path) -> Option<otto_sandbox::SandboxPolicy> {
        None
    }
    fn login_path(&self) -> Option<String> {
        std::env::var("PATH").ok()
    }
}

struct Host {
    base: String,
    http: reqwest::Client,
    pool: DbPool,
    agent: Arc<Agent>,
    owner: User,
    ws: Workspace,
    repo: Repo,
    /// The owner's own credential.
    me: String,
    server: tokio::task::JoinHandle<()>,
    /// Canonical; the workspace folder is `ws`, everything else is outside it.
    dir: PathBuf,
    _temp: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
}

/// The daemon up to its listeners: nothing starts until the caller lets the
/// boot recovery run (`spawn_recover_stale_runs`), as in `boot/recovery.rs`.
async fn serve(
    pool: &DbPool,
    dir: &Path,
    agent: &Arc<Agent>,
) -> (String, Arc<FlowsService>, tokio::task::JoinHandle<()>) {
    let mut ctx = otto_server::ServerCtx::for_tests(pool, dir).await;
    ctx.flows = FlowsService::with_executor(
        pool.clone(),
        ctx.events.clone(),
        agent.clone(),
        dir.join("otto-runs/thread-flow-worktrees"),
    );
    ctx.flows.set_check_host(Arc::new(Checks));
    let flows = ctx.flows.clone();
    let (api, root) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api, root);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, flows, server)
}

impl Host {
    async fn new() -> Self {
        Self::in_dir(tempfile::tempdir().unwrap()).await
    }

    async fn in_dir(temp: tempfile::TempDir) -> Self {
        home();
        let dir = temp.path().canonicalize().unwrap();
        let pool = otto_state::open(&dir.join("f.db")).await.unwrap();
        let owner = otto_state::UsersRepo::new(pool.clone())
            .create("owner", "x", "Owner", true)
            .await
            .unwrap();
        git_repo(&dir.join("ws/app"));
        let ws = otto_state::WorkspacesRepo::new(pool.clone())
            .create("Factory", dir.join("ws").to_str().unwrap(), &owner.id)
            .await
            .unwrap();
        let repo = register(&pool, &ws.id, &dir.join("ws/app")).await;
        let (host, flows) = Self::over(temp, pool, owner, ws, repo).await;
        flows.spawn_recover_stale_runs();
        host
    }

    /// The daemon over a database that has its owner, workspace and
    /// repository, not recovered yet.
    async fn over(
        temp: tempfile::TempDir,
        pool: DbPool,
        owner: User,
        ws: Workspace,
        repo: Repo,
    ) -> (Self, Arc<FlowsService>) {
        let dir = temp.path().canonicalize().unwrap();
        let agent = Arc::new(Agent {
            permits: Semaphore::new(0),
            turns: Mutex::default(),
            refuse: Mutex::default(),
            fails: Mutex::default(),
            broken: Default::default(),
            asks: Default::default(),
            builds: Mutex::default(),
            spans: Mutex::default(),
            slow: Mutex::default(),
            wants: Mutex::default(),
            asked: Mutex::default(),
            answers: Mutex::default(),
        });
        let (base, flows, server) = serve(&pool, &dir, &agent).await;
        let me = otto_rbac::AuthRepo::new(pool.clone())
            .issue(&owner.id)
            .await
            .unwrap();
        let host = Self {
            base,
            http: reqwest::Client::new(),
            pool,
            agent,
            owner,
            ws,
            repo,
            me,
            server,
            dir,
            _temp: temp,
        };
        (host, flows)
    }

    async fn send(&self, who: &str, method: Method, path: &str, body: Value) -> (u16, Value) {
        let mut req = (self.http)
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(who);
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    fn in_ws(&self, rest: &str) -> String {
        format!("/workspaces/{}/factory/{rest}", self.ws.id)
    }

    /// 2xx from the owner.
    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, got) = self.send(&self.me, method, path, body).await;
        assert!((200..300).contains(&status), "{path}: {status} {got}");
        got
    }

    async fn item(&self, id: &str) -> Value {
        let path = format!("/factory/items/{id}");
        self.ok(Method::GET, &path, Value::Null).await
    }

    /// Create in the workspace's repository, with `extra` over it.
    async fn create(&self, request: &str, extra: Value) -> Value {
        let mut body = json!({"request": request, "config": quick()});
        if extra.get("path").is_none() {
            body["repo_id"] = json!(self.repo.id);
        }
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        self.ok(Method::POST, &self.in_ws("items"), body).await
    }

    async fn control(&self, id: &str, action: &str) -> (u16, Value) {
        let path = format!("/factory/items/{id}/control");
        let body = json!({ "action": action });
        self.send(&self.me, Method::POST, &path, body).await
    }

    async fn settings(&self, change: Value) -> Value {
        let path = self.in_ws("settings");
        let mut settings = self.ok(Method::GET, &path, Value::Null).await["settings"].clone();
        for (key, value) in change.as_object().unwrap() {
            settings[key] = value.clone();
        }
        self.ok(Method::PUT, &path, settings).await
    }

    async fn until(&self, id: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            let item = self.item(id).await;
            if done(&item) {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{what}: {}", self.item(id).await);
    }

    async fn until_state(&self, id: &str, state: &str) -> Value {
        self.until(id, state, |i| i["state"] == state).await
    }

    /// The daemon stops and another one takes its place, not recovered yet.
    async fn restart(&mut self) -> Arc<FlowsService> {
        self.server.abort();
        let (base, flows, server) = serve(&self.pool, &self.dir, &self.agent).await;
        (self.base, self.server) = (base, server);
        flows
    }

    /// Every run's title, oldest first.
    async fn runs(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT title FROM thread_flow_runs ORDER BY title")
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn sql(&self, sql: &'static str, id: &str) {
        sqlx::query(sql).bind(id).execute(&self.pool).await.unwrap();
    }

    /// The credential of the owner's paired phone.
    async fn phone(&self) -> String {
        let repo = otto_rbac::devices::DevicesRepo::new(self.pool.clone());
        let user = &self.owner.id;
        let (id, code, _) = repo.create_pairing(user, None).await.unwrap();
        let claim = (repo.claim(&code, "iPhone", None, "100.64.0.1").await).unwrap();
        repo.decide(user, &id, true).await.unwrap();
        match repo.poll(&id, &claim.poll_secret).await.unwrap() {
            otto_rbac::devices::PollOutcome::Approved { token, .. } => token,
            other => panic!("{other:?}"),
        }
    }

    fn turns(&self) -> Vec<(Id, PathBuf)> {
        self.agent.turns.lock().unwrap().clone()
    }

    /// A user with `role` here and the grants given.
    async fn user(&self, name: &str, role: Option<WorkspaceRole>, agents: Capability) -> String {
        let user = otto_state::UsersRepo::new(self.pool.clone())
            .create(name, "x", name, false)
            .await
            .unwrap();
        otto_state::GrantsRepo::new(self.pool.clone())
            .set_grants(&user.id, &[(Feature::Agents, agents)])
            .await
            .unwrap();
        if let Some(role) = role {
            otto_state::WorkspacesRepo::new(self.pool.clone())
                .set_member(&self.ws.id, &user.id, role)
                .await
                .unwrap();
        }
        let auth = otto_rbac::AuthRepo::new(self.pool.clone());
        auth.issue(&user.id).await.unwrap()
    }

    /// The credential of an agent session of the owner's in this workspace.
    async fn agent_token(&self) -> String {
        let session = otto_state::SessionsRepo::new(self.pool.clone())
            .create(otto_state::NewSession {
                workspace_id: self.ws.id.clone(),
                kind: SessionKind::Agent,
                provider: "claude".into(),
                title: "agent".into(),
                cwd: self.repo.path.clone(),
                provider_session_id: None,
                connection_id: None,
                created_by: self.owner.id.clone(),
                meta: json!({}),
            })
            .await
            .unwrap();
        let auth = otto_rbac::AuthRepo::new(self.pool.clone());
        auth.issue_session_api_token(&self.owner.id, &session.id)
            .await
            .unwrap()
            .0
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn register(pool: &DbPool, ws: &Id, path: &Path) -> Repo {
    otto_state::GitStore::new(pool.clone())
        .create_repo(otto_state::NewRepo {
            workspace_id: ws.clone(),
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            path: path.canonicalize().unwrap().to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap()
}

/// One reading step, so a run is over after one turn.
fn quick() -> Value {
    json!({
        "read_only": true, "min_free_disk_gb": 0, "max_ram_percent": 100,
        "steps": [{"key": "plan", "title": "Plan", "kind": "plan", "enabled": true,
            "skippable": true, "delegate_to_ai": false, "multi_model": false,
            "budget_secs": 0, "description": ""}],
    })
}

/// [`quick`], allowed to write (so it cuts its own branch), in the picked
/// repository only.
fn writing() -> Value {
    let mut config = quick();
    config["read_only"] = json!(false);
    config["planner_picks_repos"] = json!(false);
    config
}

/// [`writing`], as an item is unless it says otherwise: its plan may add
/// repositories.
fn growing() -> Value {
    let mut config = writing();
    config
        .as_object_mut()
        .unwrap()
        .remove("planner_picks_repos");
    config
}

#[tokio::test]
async fn items_queue_behind_the_limit_and_start_oldest_first_to_the_end() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let attached = json!([{"mime": "image/png", "name": "shot.png", "data_base64": PNG}]);
    let first = h.create("first", json!({})).await;
    assert!(first["flow_run_id"].is_string(), "{first}");
    assert_eq!(first["position"], Value::Null);
    let second = h
        .create(
            "second",
            json!({"skills": ["a-skill"], "links": ["https://x.test/1"], "instructions": "mind the gap",
                   "source": {"kind": "link", "ref": null, "url": "https://x.test/source"},
                   "attachments": attached}),
        )
        .await;
    let third = h.create("third", json!({})).await;
    let never = h.create("never", json!({"start": false})).await;
    for (item, place) in [(&second, 1), (&third, 2)] {
        assert_eq!(item["state"], "queued");
        assert_eq!(item["flow_run_id"], Value::Null);
        assert_eq!(item["position"], place);
        assert_eq!(
            item["queue_reason"],
            "Waiting for a free slot: 1 of 1 running"
        );
    }
    assert_eq!(never["position"], Value::Null);
    let limits = &h.ok(Method::GET, &h.in_ws("settings"), Value::Null).await["limits"];
    assert_eq!(limits["running_items"], 1);
    assert_eq!(limits["queued_items"], 2);

    let id = |item: &Value| item["id"].as_str().unwrap().to_string();
    h.agent.permits.add_permits(1);
    h.until_state(&id(&first), "done").await;
    let running = h.until_state(&id(&second), "running").await;
    let third_now = h
        .until(&id(&third), "moves up", |i| i["position"] == 1)
        .await;
    assert_eq!(third_now["state"], "queued");

    // What the item was given reached the run as the start route hands it.
    let run = running["flow_run_id"].as_str().unwrap();
    let snap = h
        .ok(Method::GET, &format!("/thread-flows/{run}"), Value::Null)
        .await;
    let got = snap.get("run").unwrap_or(&snap);
    assert_eq!(got["skills"], json!(["a-skill"]));
    assert_eq!(got["instructions"], "mind the gap");
    assert_eq!(
        got["external_links"],
        json!(["https://x.test/source", "https://x.test/1"])
    );
    assert_eq!(got["attachments"][0]["name"], "shot.png");
    assert_eq!(got["prompt"], "second");
    // The item's copy stays while it may start over, and goes once it is done.
    let kept = h.dir.join("otto-runs/thread-flow-evidence/factory-items");
    assert!(kept.join(id(&second)).exists());

    h.agent.permits.add_permits(5);
    h.until_state(&id(&second), "done").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!kept.join(id(&second)).exists());
    h.until_state(&id(&third), "done").await;
    // `start: false` never starts by itself.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(h.item(&id(&never)).await["state"], "queued");
    let ran: Vec<Id> = h.turns().into_iter().map(|(run, _)| run).collect();
    assert_eq!(ran.len(), 3, "each item ran once: {ran:?}");
}

#[tokio::test]
async fn a_queued_item_starts_once_however_many_ask() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    h.create("busy", json!({})).await;
    let pressed = h.create("pressed", json!({})).await;
    let raced = h.create("raced", json!({})).await;
    let press = async |id: &str| {
        let starts = (0..10).map(|_| h.control(id, "resume"));
        let answers = futures_util::future::join_all(starts).await;
        let started = answers.iter().filter(|(status, _)| *status == 200);
        (started.count(), answers)
    };
    // Ten people press "Start now" (which ignores the limit): one starts it.
    let (started, answers) = press(pressed["id"].as_str().unwrap()).await;
    assert_eq!(started, 1, "{answers:?}");
    // Again, while both slots free and the queue wants the same item: one of
    // the ten or the queue starts it.
    let id = raced["id"].as_str().unwrap();
    h.agent.permits.add_permits(2);
    let (started, answers) = press(id).await;
    assert!(started <= 1, "{answers:?}");
    h.until(id, "a run", |i| i["flow_run_id"].is_string()).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(h.runs().await, ["busy", "pressed", "raced"]);
}

#[tokio::test]
async fn start_now_ignores_the_limit_and_queue_joins_the_line() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let busy = h.create("busy", json!({})).await;
    let a = h.create("a", json!({"start": false})).await;
    let b = h.create("b", json!({"start": false})).await;
    let (a, b) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    let (status, queued) = h.control(b, "queue").await;
    assert_eq!((status, &queued["position"]), (200, &json!(1)), "{queued}");
    let (status, now) = h.control(a, "resume").await;
    assert_eq!(status, 200, "{now}");
    assert!(now["flow_run_id"].is_string());
    let (status, _) = h.control(a, "queue").await;
    assert_eq!(status, 409);
    // Two run, so one that settles does not free a slot under a limit of 1.
    let busy = busy["id"].as_str().unwrap();
    assert_eq!(h.control(busy, "stop").await.0, 200);
    h.until_state(busy, "stopped").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(h.item(b).await["position"], 1);
    // Pausing the other one does.
    assert_eq!(h.control(a, "pause").await.0, 200);
    h.until(b, "a run", |i| i["flow_run_id"].is_string()).await;
}

#[tokio::test]
async fn a_start_that_fails_settles_its_item_and_the_next_one_goes() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    *h.agent.refuse.lock().unwrap() = Some("bad".into());
    let busy = h.create("busy", json!({})).await;
    let bad = h.create("bad", json!({})).await;
    let good = h.create("good", json!({})).await;
    h.agent.permits.add_permits(1);
    h.until_state(busy["id"].as_str().unwrap(), "done").await;
    let bad = h.until_state(bad["id"].as_str().unwrap(), "failed").await;
    assert_eq!(bad["error"], "No such model", "no error class");
    let good = good["id"].as_str().unwrap();
    h.until(good, "a run", |i| i["flow_run_id"].is_string())
        .await;
}

#[tokio::test]
async fn the_queue_survives_a_restart_and_old_items_stay_put() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 2, "auto_start": false}))
        .await;
    let mut items = Vec::new();
    for name in ["cut short", "waits", "old"] {
        let item = h
            .create(
                name,
                json!({"start": name != "old", "attachments":
                [{"mime": "image/png", "data_base64": PNG}]}),
            )
            .await;
        items.push(item["id"].as_str().unwrap().to_string());
    }
    assert_eq!(
        h.item(&items[1]).await["queue_reason"],
        "Automatic start is off for this workspace"
    );
    // The daemon stopped after claiming the first one, before its run was
    // stored; and the last is from a build without the queue.
    sqlx::query("UPDATE factory_items SET starting_run_id = 'never-made' WHERE id = ?")
        .bind(&items[0])
        .execute(&h.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factory_items SET extras_json = NULL WHERE id = ?")
        .bind(&items[2])
        .execute(&h.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factory_settings SET settings_json = json_set(settings_json, '$.auto_start', json('true'))")
        .execute(&h.pool)
        .await
        .unwrap();
    h.server.abort();
    let (base, flows, server) = serve(&h.pool, &h.dir, &h.agent).await;
    // Nothing starts before the boot recovery is over.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = "SELECT COUNT(*) FROM factory_items WHERE flow_run_id IS NOT NULL";
    let count = || async {
        let n: i64 = sqlx::query_scalar(started)
            .fetch_one(&h.pool)
            .await
            .unwrap();
        n
    };
    assert_eq!(count().await, 0);
    flows.spawn_recover_stale_runs();
    for _ in 0..100 {
        if count().await == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let states: Vec<(String, bool)> =
        sqlx::query_as("SELECT title, flow_run_id IS NOT NULL FROM factory_items ORDER BY seq")
            .fetch_all(&h.pool)
            .await
            .unwrap();
    assert_eq!(
        states,
        [
            ("cut short".to_string(), true),
            ("waits".to_string(), true),
            ("old".to_string(), false)
        ]
    );
    // The attachment came back from disk.
    let attachments: Vec<String> =
        sqlx::query_scalar("SELECT attachments_json FROM thread_flow_runs")
            .fetch_all(&h.pool)
            .await
            .unwrap();
    assert!(attachments.iter().all(|a| a.contains("image/png")));
    drop(base);
    server.abort();
}

#[tokio::test]
async fn an_items_own_settings_win_and_the_preview_is_what_starts() {
    let h = Host::new().await;
    // A flow of the workspace's own, and the workspace's defaults over it.
    let flows = h
        .ok(
            Method::GET,
            &format!("/thread-flows/presets?workspace_id={}", h.ws.id),
            Value::Null,
        )
        .await;
    let builtin = flows["presets"].as_array().unwrap();
    let audit = (builtin.iter())
        .find(|f| f["id"] == "refactoring")
        .or_else(|| builtin.iter().find(|f| f["id"] != "feature-implementation"))
        .unwrap();
    h.settings(json!({
        "depth": "quick", "max_parallel_agents": 2, "run_budget_secs": 777,
        "roles": {"planner": {"provider": "ws", "model": null, "effort": null},
                  "skeptic": {"provider": "ws", "model": null, "effort": null}, "fixer": null},
        "flow_by_kind": {"feature": null, "bug": audit["id"], "performance": null, "chore": null},
    }))
    .await;
    let mut config = growing();
    config["review_fix_iterations"] = json!(6);
    config["max_parallel_agents"] = json!(5);
    let body = json!({"request": "x", "repo_id": h.repo.id, "kind": "bug", "provider": "lead",
        "autonomy": "ask_every_gate", "config": config});
    let preview = h.ok(Method::POST, &h.in_ws("preview"), body.clone()).await;
    assert_eq!(preview["flow"]["id"], audit["id"]);
    let got = &preview["config"];
    // Quick says 0 fix rounds and one agent; the item's own numbers stand.
    assert_eq!(got["review_fix_iterations"], 6);
    assert_eq!(got["max_parallel_agents"], 5);
    assert_eq!(got["verify_fix_rounds"], 2, "quick");
    assert_eq!(got["pause_after_planning"], true, "autonomy");
    assert_eq!(got["roles"]["planner"]["provider"], "lead");
    assert_eq!(got["roles"]["skeptic"]["provider"], "ws");
    assert_eq!(got["run_budget_secs"], 777);
    let lead = &preview["team"][0];
    assert_eq!(
        (&lead["role"], &lead["source"]),
        (&json!("planner"), &json!("item"))
    );
    assert_eq!(preview["steps"][0]["roles"], json!(["planner"]));
    assert_eq!(preview["starts"], "now");
    let warned = preview["warnings"][0].as_str().unwrap();
    assert!(
        warned.contains("over the workspace's limit of 2"),
        "{warned}"
    );
    let none: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factory_items")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(none, 0, "a preview creates nothing");

    let item = h.ok(Method::POST, &h.in_ws("items"), body).await;
    assert!(item["flow_run_id"].is_string());
    assert_eq!(item["config"], preview["config"], "one resolution");
    assert_eq!(item["flow"], preview["flow"]);
    assert_eq!(item["flow_name"], audit["name"]);
    let mut changes: Vec<&str> = (item["config_changes"].as_array().unwrap().iter())
        .map(|c| c.as_str().unwrap())
        .collect();
    changes.sort_unstable();
    assert_eq!(
        changes,
        [
            "max_parallel_agents",
            "max_ram_percent",
            "min_free_disk_gb",
            "read_only",
            "review_fix_iterations",
            "steps"
        ]
    );
}

#[tokio::test]
async fn a_bad_set_up_is_refused_when_it_is_asked_for() {
    let h = Host::new().await;
    let base = json!({"request": "x", "repo_id": h.repo.id, "start": false});
    let mut huge = String::new();
    huge.extend(std::iter::repeat_n('x', 41 * 1024));
    for (bad, status) in [
        (json!({"config": {"max_paralel_agents": 2}}), 400),
        (
            json!({"config": {"roles": {"boss": {"provider": "x"}}}}),
            400,
        ),
        (json!({"config": {"max_parallel_agents": 99}}), 400),
        (json!({"config": [1]}), 400),
        (json!({"flow_id": "no-such-flow"}), 400),
        (json!({"instructions": huge}), 413),
        (
            json!({"attachments": [{"mime": "text/html", "data_base64": PNG}]}),
            415,
        ),
        (json!({"repo_id": null}), 400),
        (json!({"path": "/tmp"}), 400),
        (json!({"repo_id": "nope"}), 404),
        // Live targets and a security set-up belong to the security flow.
        (json!({"config": {"security": {"fix": true}}}), 400),
    ] {
        let mut body = base.clone();
        for (key, value) in bad.as_object().unwrap() {
            body[key] = value.clone();
        }
        let (got, said) = h.send(&h.me, Method::POST, &h.in_ws("items"), body).await;
        // An unsupported attachment is a 400 or a 415, as at the start route.
        let same = got == status || (status == 415 && got == 400);
        let shown = bad.to_string();
        assert!(same, "{}: {got} {said}", &shown[..shown.len().min(80)]);
    }
    let none: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factory_items")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(none, 0);
    let kept = h.dir.join("otto-runs/thread-flow-evidence/factory-items");
    let left = std::fs::read_dir(kept).map_or(0, Iterator::count);
    assert_eq!(left, 0, "a refused create leaves no files");
}

#[tokio::test]
async fn how_an_item_runs_changes_only_while_it_waits() {
    let h = Host::new().await;
    let item = h
        .create(
            "x",
            json!({"start": false, "skills": ["one"], "attachments":
                [{"mime": "image/png", "name": "a.png", "data_base64": PNG}]}),
        )
        .await;
    let id = item["id"].as_str().unwrap();
    let path = format!("/factory/items/{id}");
    let mut config = quick();
    config["discovery_passes"] = json!(3);
    let patched = h
        .ok(
            Method::PATCH,
            &path,
            json!({"depth": "deep", "config": config, "skills": null, "links": ["https://x.test"],
                   "instructions": "slowly", "kind": "chore"}),
        )
        .await;
    assert_eq!(patched["depth"], "deep");
    assert_eq!(patched["config"]["discovery_passes"], 3, "over deep's 2");
    assert_eq!(patched["config"]["verify_fix_rounds"], 4, "deep");
    assert_eq!(patched["skills"], json!([]));
    assert_eq!(patched["instructions"], "slowly");
    assert_eq!(patched["attachments"][0]["name"], "a.png", "kept");
    let (status, _) = h
        .send(&h.me, Method::PATCH, &path, json!({"config": {"nope": 1}}))
        .await;
    assert_eq!(status, 400);
    let cleared = h
        .ok(Method::PATCH, &path, json!({"attachments": null}))
        .await;
    assert_eq!(cleared["attachments"], json!([]));

    assert_eq!(h.control(id, "resume").await.0, 200);
    let (status, _) = h
        .send(&h.me, Method::PATCH, &path, json!({"depth": "quick"}))
        .await;
    assert_eq!(status, 409);
    let titled = h.ok(Method::PATCH, &path, json!({"title": "New"})).await;
    assert_eq!(titled["title"], "New");
}

#[tokio::test]
async fn a_person_picks_a_repository_anywhere_and_an_agent_cannot() {
    let h = Host::new().await;
    let outside = h.dir.join("elsewhere/tool");
    git_repo(&outside);
    std::fs::create_dir_all(outside.join("src")).unwrap();
    let agent = h.agent_token().await;
    let (status, _) = h
        .send(
            &agent,
            Method::POST,
            &h.in_ws("items"),
            json!({"request": "x", "path": outside, "config": quick()}),
        )
        .await;
    assert_eq!(status, 403, "an agent does not pick folders");

    // From a folder inside it: the repository itself is registered, once.
    let item = h
        .create(
            "x",
            json!({"path": outside.join("src"), "config": writing()}),
        )
        .await;
    assert_eq!(item["repo_name"], "tool");
    assert_eq!(item["folder"], Value::Null);
    let again = h.create("y", json!({"path": outside})).await;
    assert_eq!(item["repo_id"], again["repo_id"]);
    let repos = otto_state::GitStore::new(h.pool.clone())
        .list_repos(&h.ws.id)
        .await
        .unwrap();
    assert_eq!(repos.len(), 2, "{repos:?}");
    // The run works on its own branch of it, and resumes there.
    let id = item["id"].as_str().unwrap();
    let run = item["flow_run_id"].as_str().unwrap().to_string();
    h.until(id, "a turn", |_| h.turns().iter().any(|(r, _)| *r == run))
        .await;
    assert_eq!(h.item(id).await["branch"], "factory/F-1");
    assert_eq!(h.control(id, "pause").await.0, 200);
    h.until_state(id, "paused").await;
    let (status, resumed) = h.control(id, "resume").await;
    assert_eq!(status, 200, "{resumed}");

    // Registered or not, an agent's credential stays in the workspace folder.
    let body = json!({"request": "x", "repo_id": item["repo_id"], "config": quick()});
    let (status, _) = h.send(&agent, Method::POST, &h.in_ws("items"), body).await;
    assert_eq!(status, 403);
    let start = |cwd: &Path| {
        json!({"preset_id": "feature-implementation", "prompt": "x", "cwd": cwd,
               "config_override": quick()})
    };
    let path = format!("/workspaces/{}/thread-flows/start", h.ws.id);
    let (status, _) = h.send(&agent, Method::POST, &path, start(&outside)).await;
    assert_eq!(status, 403);
    let (status, said) = h.send(&h.me, Method::POST, &path, start(&outside)).await;
    assert_eq!(status, 201, "{said}");
    let stranger = h.dir.join("elsewhere/other");
    git_repo(&stranger);
    let (status, _) = h.send(&h.me, Method::POST, &path, start(&stranger)).await;
    assert_eq!(status, 403, "not registered here");
    let (status, _) = h
        .send(&h.me, Method::POST, &path, start(&outside.join(".git")))
        .await;
    assert_eq!(status, 403, "never a .git");
}

#[tokio::test]
async fn a_plan_adds_what_the_person_could_pick_and_an_agents_only_its_workspace() {
    let h = Host::new().await;
    for name in ["ws/web", "other/lib", "ws/unknown"] {
        git_repo(&h.dir.join(name));
    }
    register(&h.pool, &h.ws.id, &h.dir.join("ws/web")).await;
    let outside = h.dir.join("elsewhere/tool");
    git_repo(&outside);
    register(&h.pool, &h.ws.id, &outside).await;
    let other = otto_state::WorkspacesRepo::new(h.pool.clone())
        .create("Other", h.dir.join("other").to_str().unwrap(), &h.owner.id)
        .await
        .unwrap();
    register(&h.pool, &other.id, &h.dir.join("other/lib")).await;
    h.settings(json!({"max_running_items": 20})).await;
    let candidates = async |item: &Value| -> Option<Vec<PathBuf>> {
        let run = item["flow_run_id"].as_str().expect("a run").to_string();
        let kept: Option<String> = sqlx::query_scalar(
            "SELECT payload_json -> '$.value' FROM thread_flow_events WHERE run_id = ? AND kind = 'checkpoint' AND payload_json ->> '$.key' = 'repo-candidates'",
        )
        .bind(run)
        .fetch_optional(&h.pool)
        .await
        .unwrap();
        let kept: Vec<Value> = serde_json::from_str(&kept?).unwrap();
        let mut paths: Vec<PathBuf> = (kept.iter())
            .map(|c| c["path"].as_str().unwrap().into())
            .collect();
        paths.sort();
        Some(paths)
    };
    let here = |names: &[&str]| names.iter().map(|n| h.dir.join(n)).collect::<Vec<_>>();
    let mut every = here(&[
        "elsewhere/tool",
        "other/lib",
        "ws/app",
        "ws/unknown",
        "ws/web",
    ]);
    every.push(home().join("solo"));
    every.sort();

    let mine = h.create("mine", json!({"config": growing()})).await;
    assert_eq!(candidates(&mine).await, Some(every));
    // Whoever cannot open the other workspace, nor add repositories, gets
    // what is registered here.
    let editor = h
        .user("editor", Some(WorkspaceRole::Editor), Capability::Edit)
        .await;
    let agent = h.agent_token().await;
    for (who, theirs) in [
        (&editor, here(&["elsewhere/tool", "ws/app", "ws/web"])),
        // An agent works in the workspace's folder only, registered or not.
        (&agent, here(&["ws/app", "ws/web"])),
    ] {
        let body = json!({"request": "x", "repo_id": h.repo.id, "config": growing()});
        let (status, item) = h.send(who, Method::POST, &h.in_ws("items"), body).await;
        assert_eq!(status, 201, "{item}");
        assert_eq!(candidates(&item).await, Some(theirs));
    }
    // Said no, or nothing to change: nobody is asked.
    for config in [writing(), quick()] {
        let item = h.create("no", json!({ "config": config })).await;
        assert_eq!(candidates(&item).await, None);
    }
}

#[tokio::test]
async fn a_repository_of_another_workspace_is_not_enough() {
    let h = Host::new().await;
    let theirs = h.dir.join("other/lib");
    git_repo(&theirs);
    let other = otto_state::WorkspacesRepo::new(h.pool.clone())
        .create("Other", h.dir.join("other").to_str().unwrap(), &h.owner.id)
        .await
        .unwrap();
    let repo = register(&h.pool, &other.id, &theirs).await;
    let body = json!({"request": "x", "repo_id": repo.id});
    let (status, _) = h.send(&h.me, Method::POST, &h.in_ws("items"), body).await;
    assert_eq!(status, 404);
    let path = format!("/workspaces/{}/thread-flows/start", h.ws.id);
    let start = json!({"preset_id": "feature-implementation", "prompt": "x", "cwd": theirs});
    let (status, _) = h.send(&h.me, Method::POST, &path, start).await;
    assert_eq!(status, 403);
    // Picked by its folder, this item may work there: the repository keeps
    // its one home, so nothing else in this workspace may.
    let item = h.create("x", json!({"path": theirs})).await;
    assert!(item["flow_run_id"].is_string(), "{item}");
    assert_eq!(item["repo_id"], json!(repo.id));
    assert_eq!(item["folder"], Value::Null, "it is in Git");
    let id = item["id"].as_str().unwrap();
    assert_eq!(h.control(id, "pause").await.0, 200);
    h.until_state(id, "paused").await;
    let (status, said) = h.control(id, "resume").await;
    assert_eq!(status, 200, "{said}");
    let start = json!({"preset_id": "feature-implementation", "prompt": "x", "cwd": theirs});
    let (status, _) = h.send(&h.me, Method::POST, &path, start).await;
    assert_eq!(status, 403);
    // Someone who cannot open that workspace learns nothing of it.
    let editor = h
        .user("editor", Some(WorkspaceRole::Editor), Capability::Edit)
        .await;
    let body = json!({"request": "x", "path": theirs, "start": false, "config": quick()});
    let (status, seen) = h.send(&editor, Method::POST, &h.in_ws("items"), body).await;
    assert_eq!(status, 201, "{seen}");
    assert_eq!(seen["repo_id"], Value::Null);
}

#[tokio::test]
async fn a_folder_outside_git_runs_in_place_and_says_so() {
    let h = Host::new().await;
    let folder = h.dir.join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.md"), "hello").unwrap();
    let body = json!({"request": "x", "path": folder, "config": writing()});
    let preview = h.ok(Method::POST, &h.in_ws("preview"), body.clone()).await;
    let warned = preview["warnings"].to_string();
    assert!(warned.contains("not in Git"), "{warned}");
    assert_eq!(preview["limits"]["effective_parallel_agents"], 1);
    assert_eq!(preview["limits"]["worktrees"], 0);
    let item = h.ok(Method::POST, &h.in_ws("items"), body).await;
    let id = item["id"].as_str().unwrap();
    assert_eq!(item["repo_id"], Value::Null);
    assert_eq!(item["repo_name"], "notes");
    assert_eq!(item["folder"], json!(folder));
    assert_eq!(item["base_branch"], Value::Null);
    // It pauses and resumes in the picked folder, which nothing else opens.
    h.until(id, "a turn", |_| !h.turns().is_empty()).await;
    assert_eq!(h.turns()[0].1, folder);
    assert_eq!(h.control(id, "pause").await.0, 200);
    h.until_state(id, "paused").await;
    assert_eq!(h.control(id, "resume").await.0, 200);
    let path = format!("/workspaces/{}/thread-flows/start", h.ws.id);
    let start = json!({"preset_id": "feature-implementation", "prompt": "x", "cwd": folder});
    let (status, _) = h.send(&h.me, Method::POST, &path, start).await;
    assert_eq!(status, 403, "picked for that item only");
    h.agent.permits.add_permits(5);
    let ready = h.until_state(id, "needs_you").await;
    let gate = &ready["gates"][0];
    assert!(gate["body"].as_str().unwrap().contains("no repository"));
    assert_eq!(gate["actions"].as_array().unwrap().len(), 1);
    assert_eq!(gate["actions"][0]["id"], "finish");
    let hint = gate["actions"][0]["effect"].as_str().unwrap();
    assert!(hint.ends_with("the changes are in your folder"), "{hint}");
    let preview = h
        .ok(
            Method::GET,
            &format!("/factory/items/{id}/pull-request/preview"),
            Value::Null,
        )
        .await;
    assert_eq!(preview["can_open"], false);
}

#[tokio::test]
async fn folders_nobody_may_pick_are_refused() {
    let h = Host::new().await;
    let secret = h.dir.join("state");
    git_repo(&secret.join("inner"));
    std::fs::create_dir_all(h.dir.join("holds/state2")).unwrap();
    otto_core::secret_paths::protect_dir_for_tests(&secret);
    otto_core::secret_paths::protect_dir_for_tests(&h.dir.join("holds/state2"));
    std::os::unix::fs::symlink(&secret, h.dir.join("link")).unwrap();
    for (path, status) in [
        ("/".to_string(), 403),
        ("/usr".into(), 403),
        ("~".into(), 403),
        ("relative/dir".into(), 400),
        ("~someone/x".into(), 400),
        ("/no/such/folder".into(), 400),
        (secret.join("inner").to_string_lossy().into_owned(), 403),
        (h.dir.join("holds").to_string_lossy().into_owned(), 403),
        (h.dir.join("link/inner").to_string_lossy().into_owned(), 403),
        (
            h.dir.join("ws/app/.git").to_string_lossy().into_owned(),
            403,
        ),
    ] {
        for route in ["items", "preview"] {
            let body = json!({"request": "x", "path": path, "start": false});
            let (got, said) = h.send(&h.me, Method::POST, &h.in_ws(route), body).await;
            assert_eq!(got, status, "{route} {path}: {said}");
        }
    }
}

#[tokio::test]
async fn the_picker_lists_this_workspace_the_others_and_the_disk() {
    let h = Host::new().await;
    git_repo(&h.dir.join("ws/app2"));
    git_repo(&h.dir.join("other/lib"));
    git_repo(&h.dir.join("extra/deep/tool"));
    let workspaces = otto_state::WorkspacesRepo::new(h.pool.clone());
    let other = workspaces
        .create("Other", h.dir.join("other").to_str().unwrap(), &h.owner.id)
        .await
        .unwrap();
    register(&h.pool, &other.id, &h.dir.join("other/lib")).await;
    // Registered in both: this workspace's entry wins.
    register(&h.pool, &other.id, &h.dir.join("ws/app")).await;
    h.settings(json!({"scan_roots": [h.dir.join("extra")]}))
        .await;
    h.create("x", json!({})).await;
    let listed = |v: &Value| -> Vec<(String, String, bool)> {
        (v["repos"].as_array().unwrap().iter())
            .map(|r| {
                let word = |k: &str| r[k].as_str().unwrap().to_string();
                (word("name"), word("source"), r["id"].is_string())
            })
            .collect()
    };
    let entry = |name: &str, source: &str, id| (name.to_string(), source.to_string(), id);
    let all = h.ok(Method::GET, &h.in_ws("repos"), Value::Null).await;
    assert_eq!(
        listed(&all),
        [
            entry("app", "workspace", true),
            entry("lib", "other_workspace", false),
            entry("app2", "disk", false),
            entry("solo", "disk", false),
            entry("tool", "disk", false),
        ]
    );
    let folder = |path: &Path| json!(path);
    let roots = all["roots"].as_array().unwrap();
    for root in [
        &h.dir.join("ws"),
        &h.dir.join("extra"),
        &h.dir.join("other"),
    ] {
        assert!(roots.contains(&folder(root)), "{roots:?}");
    }
    assert!(roots.contains(&folder(home())), "{roots:?}");
    assert_eq!(
        all["not_searched"],
        json!([folder(&home().join("Documents"))])
    );
    // A phone gets the folders around what is registered, not the home one.
    let (_, phone) = h
        .send(
            &h.phone().await,
            Method::GET,
            &h.in_ws("repos"),
            Value::Null,
        )
        .await;
    assert!(!listed(&phone).contains(&entry("solo", "disk", false)));
    assert!(listed(&phone).contains(&entry("app2", "disk", false)));
    // Words in any order, the name before the path.
    git_repo(&h.dir.join("extra/gate"));
    git_repo(&h.dir.join("extra/checkout-gate"));
    let words = async |q: &str| {
        let path = h.in_ws(&format!("repos?q={q}"));
        listed(&h.ok(Method::GET, &path, Value::Null).await)
    };
    assert_eq!(words("tool%20deep").await, [entry("tool", "disk", false)]);
    assert_eq!(words("tool%20nowhere").await, []);
    assert!(all["repos"][0]["last_used_at"].is_string());
    assert_eq!(all["repos"][1]["workspace_name"], "Other");
    assert_eq!(all["scanning"], false);
    let one = h
        .ok(Method::GET, &h.in_ws("repos?q=DEEP&limit=1"), Value::Null)
        .await;
    assert_eq!(listed(&one), [entry("tool", "disk", false)]);

    // Someone who may look but not browse, and an agent, see only what is
    // registered here; whoever is not a member sees nothing.
    let viewer = h
        .user("viewer", Some(WorkspaceRole::Viewer), Capability::View)
        .await;
    for who in [viewer, h.agent_token().await] {
        let (status, got) = h
            .send(&who, Method::GET, &h.in_ws("repos"), Value::Null)
            .await;
        assert_eq!(status, 200);
        assert_eq!(listed(&got), [entry("app", "workspace", true)]);
        assert_eq!(got["roots"], json!([]));
    }
}

#[tokio::test]
async fn branches_of_a_picked_folder_are_listed_without_registering_it() {
    let h = Host::new().await;
    let lib = h.dir.join("elsewhere/lib");
    git_repo(&lib);
    git(&lib, &["branch", "feature/x"]);
    std::fs::create_dir_all(lib.join("src")).unwrap();
    // Nothing its own configuration names is run.
    let ran = h.dir.join("ran");
    let run = format!("touch {}", ran.display());
    git(&lib, &["config", "alias.branch", &format!("!{run}")]);
    for key in [
        "core.fsmonitor",
        "core.pager",
        "pager.branch",
        "core.sshCommand",
    ] {
        git(&lib, &["config", key, &run]);
    }
    let ask = async |who: &str, path: &Path| {
        let path = h.in_ws(&format!("branches?path={}", path.display()));
        h.send(who, Method::GET, &path, Value::Null).await
    };
    let _ = std::fs::remove_file(&ran);
    for folder in [lib.clone(), lib.join("src")] {
        let (status, got) = ask(&h.me, &folder).await;
        assert_eq!(status, 200, "{got}");
        assert_eq!(
            got,
            json!([
                {"name": "feature/x", "is_current": false, "upstream": null},
                {"name": "main", "is_current": true, "upstream": null},
            ])
        );
    }
    assert!(
        !ran.exists(),
        "the repository's configuration ran a program"
    );
    let repos: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM repos")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(repos, 1, "only the harness's own");
    // The rules of a create.
    let secret = h.dir.join("elsewhere/.ssh");
    git_repo(&secret);
    otto_core::secret_paths::protect_dir_for_tests(&secret);
    std::fs::create_dir_all(h.dir.join("elsewhere/plain")).unwrap();
    for (folder, status, says) in [
        (secret, 403, "holds credentials"),
        (h.dir.join("elsewhere/gone"), 400, "no folder at"),
        (h.dir.join("elsewhere/plain"), 400, "is not in Git"),
        (PathBuf::from("/"), 403, "is not one project"),
    ] {
        let (got, said) = ask(&h.me, &folder).await;
        assert_eq!(got, status, "{said}");
        assert!(said["message"].as_str().unwrap().contains(says), "{said}");
    }
    let viewer = h
        .user("viewer", Some(WorkspaceRole::Viewer), Capability::Edit)
        .await;
    let looker = h
        .user("looker", Some(WorkspaceRole::Editor), Capability::View)
        .await;
    for who in [viewer, looker, h.agent_token().await] {
        assert_eq!(ask(&who, &lib).await.0, 403);
    }
    assert_eq!(ask(&h.phone().await, &lib).await.0, 200, "as in a create");
}

#[tokio::test]
async fn each_route_checks_who_asks() {
    let h = Host::new().await;
    let viewer = h
        .user("viewer", Some(WorkspaceRole::Viewer), Capability::Edit)
        .await;
    let editor = h
        .user("editor", Some(WorkspaceRole::Editor), Capability::Edit)
        .await;
    let outsider = h.user("outsider", None, Capability::Edit).await;
    let blind = h
        .user("blind", Some(WorkspaceRole::Editor), Capability::None)
        .await;
    let agent = h.agent_token().await;
    let item = json!({"request": "x", "repo_id": h.repo.id, "start": false, "config": quick()});
    let settings = json!({"max_running_items": 4});
    let rows: [(Method, &str, Value, [u16; 5]); 7] = [
        // viewer, editor, outsider, blind, agent
        (Method::GET, "items", Value::Null, [200, 200, 403, 403, 200]),
        (Method::GET, "repos", Value::Null, [200, 200, 403, 403, 200]),
        (Method::GET, "runs", Value::Null, [200, 200, 403, 403, 200]),
        (
            Method::GET,
            "settings",
            Value::Null,
            [200, 200, 403, 403, 200],
        ),
        (Method::PUT, "settings", settings, [403, 200, 403, 403, 403]),
        (
            Method::POST,
            "preview",
            item.clone(),
            [403, 200, 403, 403, 200],
        ),
        (Method::POST, "items", item, [403, 201, 403, 403, 201]),
    ];
    for (method, route, body, want) in rows {
        let who = [&viewer, &editor, &outsider, &blind, &agent];
        for (n, (token, want)) in who.into_iter().zip(want).enumerate() {
            let (got, said) = h
                .send(token, method.clone(), &h.in_ws(route), body.clone())
                .await;
            assert_eq!(got, want, "{method} {route} as #{n}: {said}");
        }
    }
    // An editor without the Git grant uses what is registered, no more.
    let outside = h.dir.join("elsewhere/tool");
    git_repo(&outside);
    let body = json!({"request": "x", "path": outside, "start": false});
    let (status, _) = h.send(&editor, Method::POST, &h.in_ws("items"), body).await;
    assert_eq!(status, 403);
    // An agent may not rewrite what runs in a person's name, nor start it.
    let mine = h.create("mine", json!({"start": false})).await;
    let path = format!("/factory/items/{}", mine["id"].as_str().unwrap());
    let change = json!({"instructions": "do something else"});
    let (status, _) = h.send(&agent, Method::PATCH, &path, change).await;
    assert_eq!(status, 403);
    let queue = json!({"action": "queue"});
    let (status, _) = h
        .send(&agent, Method::POST, &format!("{path}/control"), queue)
        .await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn the_settings_are_checked_and_saved_whole() {
    let h = Host::new().await;
    let path = h.in_ws("settings");
    let fresh = h.ok(Method::GET, &path, Value::Null).await;
    assert_eq!(fresh["settings"], fresh["defaults"]);
    assert_eq!(fresh["defaults"]["max_running_items"], 3);
    assert_eq!(fresh["defaults"]["auto_start"], true);
    assert_eq!(fresh["limits"]["running_items"], 0);
    assert_eq!(fresh["limits"]["heavy_slots"], 1);
    assert!(fresh["limits"]["free_disk_gb"].is_number());
    // What "the flow's own" model is, per role, whatever the workspace names.
    let builder = |view: &Value| -> Value {
        let roles = view["flow_roles"].as_array().unwrap();
        (roles.iter().find(|r| r["role"] == "implementer"))
            .unwrap()
            .clone()
    };
    let own = builder(&fresh);
    assert_eq!(own["varies"], false, "{own}");
    let kinds: usize = (own["flows"].as_array().unwrap().iter())
        .map(|f| f["kinds"].as_array().unwrap().len())
        .sum();
    assert_eq!(kinds, 4);
    let mine = json!({"workspace_id": h.ws.id, "name": "Mine", "description": "",
        "category": "custom", "config": {"steps": [{"key": "b", "title": "Build",
            "kind": "implement", "enabled": true, "skippable": true, "delegate_to_ai": false,
            "multi_model": false, "budget_secs": 0, "description": ""}],
            "roles": {"implementer": {"provider": "claude", "model": "opus"}}}});
    let mine = h.ok(Method::POST, "/thread-flows/presets", mine).await;
    let named = h
        .settings(json!({"flow_by_kind": {"bug": mine["id"]},
            "roles": {"implementer": {"provider": "codex", "model": "other"}}}))
        .await;
    let varies = builder(&named);
    assert_eq!(varies["varies"], true, "{varies}");
    let bug = (varies["flows"].as_array().unwrap().iter())
        .find(|f| f["kinds"] == json!(["bug"]))
        .unwrap();
    assert_eq!(
        (&bug["model"], &bug["flow_name"]),
        (&json!("opus"), &json!("Mine"))
    );
    h.settings(fresh["defaults"].clone()).await;
    for bad in [
        json!({"max_running_items": 0}),
        json!({"max_running_items": 21}),
        json!({"max_parallel_agents": 33}),
        json!({"roles": {"boss": {"provider": "x"}}}),
        json!({"roles": {"boss": null}}),
        json!({"flow_by_kind": {"bug": "no-such-flow"}}),
        json!({"scan_roots": ["/no/such/folder"]}),
        json!({"depth": "slow"}),
    ] {
        let (status, said) = h.send(&h.me, Method::PUT, &path, bad.clone()).await;
        assert!(matches!(status, 400 | 422), "{bad}: {status} {said}");
    }
    assert_eq!(
        h.ok(Method::GET, &path, Value::Null).await["settings"],
        fresh["defaults"],
        "a refused save changes nothing"
    );
    let saved = h
        .settings(json!({"base_branch": " develop ", "autonomy": "hands_off"}))
        .await;
    assert_eq!(saved["settings"]["base_branch"], "develop");
    git(Path::new(&h.repo.path), &["branch", "develop"]);
    let item = h.create("x", json!({"start": false})).await;
    assert_eq!(item["base_branch"], "develop");
    assert_eq!(item["autonomy"], "hands_off");
}

#[tokio::test]
async fn a_raised_limit_starts_what_waits() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    h.create("one", json!({})).await;
    let two = h.create("two", json!({})).await;
    assert_eq!(two["position"], 1);
    h.settings(json!({"max_running_items": 2})).await;
    let two = two["id"].as_str().unwrap();
    h.until(two, "a run", |i| i["flow_run_id"].is_string())
        .await;
}

#[tokio::test]
async fn runs_started_elsewhere_are_listed_and_an_items_are_not() {
    let h = Host::new().await;
    h.create("an item", json!({})).await;
    let path = format!("/workspaces/{}/thread-flows/start", h.ws.id);
    let start = json!({"preset_id": "feature-implementation", "prompt": "by hand", "title": "by hand",
        "cwd": h.repo.path, "config_override": quick()});
    h.ok(Method::POST, &path, start).await;
    let runs = h.ok(Method::GET, &h.in_ws("runs"), Value::Null).await;
    let runs = runs["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["title"], "by hand");
    assert!(runs[0]["run_id"].is_string() && runs[0]["flow_name"].is_string());
}

/// The confinement follows the run: under the real Seatbelt profile of its
/// session, an agent of an item in a repository OUTSIDE the workspace folder
/// writes and commits in the run's own worktree, and still not beside it.
#[tokio::test]
async fn a_restart_starts_each_waiting_item_exactly_once() {
    let mut h = Host::new().await;
    h.settings(json!({"max_running_items": 9, "auto_start": false}))
        .await;
    for name in ["a", "b", "c"] {
        h.create(name, json!({})).await;
    }
    let by_hand = h.create("by hand", json!({"start": false})).await;
    let by_hand = by_hand["id"].as_str().unwrap().to_string();
    // As a stop leaves them: waiting, with a free slot for each.
    sqlx::query("UPDATE factory_settings SET settings_json = json_set(settings_json, '$.auto_start', json('true'))")
        .execute(&h.pool)
        .await
        .unwrap();
    *h.agent.slow.lock().unwrap() = Duration::from_millis(700);
    let flows = h.restart().await;
    // The listeners are open and the recovery is not over: lists are polled,
    // one item is started by hand, another one is created.
    let press = h.control(&by_hand, "resume");
    let polls = async {
        for n in 0..20 {
            let list = h.ok(Method::GET, &h.in_ws("items"), Value::Null).await;
            assert_eq!(list["items"].as_array().unwrap().len(), 4 + n.min(1));
            if n == 0 {
                h.create("new", json!({})).await;
            }
            assert_eq!(h.runs().await, Vec::<String>::new(), "before the recovery");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let item = h.item(&by_hand).await;
        assert_eq!(item["flow_run_id"], Value::Null, "{item}");
        flows.spawn_recover_stale_runs();
        for _ in 0..60 {
            h.ok(Method::GET, &h.in_ws("items"), Value::Null).await;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    };
    let ((status, said), ()) = tokio::join!(press, polls);
    assert_eq!(status, 200, "{said}");
    assert_eq!(h.runs().await, ["a", "b", "by hand", "c", "new"]);
}

#[tokio::test]
async fn an_item_whose_run_was_cleaned_up_settles_and_frees_its_slot() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let asks = |on| (h.agent.asks).store(on, std::sync::atomic::Ordering::Relaxed);
    for read in ["the item", "the list", "nothing"] {
        asks(true);
        let item = h.create(&format!("asks, {read}"), json!({})).await;
        let id = item["id"].as_str().unwrap().to_string();
        let next = h.create("next", json!({})).await;
        let next = next["id"].as_str().unwrap();
        h.agent.permits.add_permits(1);
        // The pump of the item that just ended may be the one to start it.
        let item = h.until_state(&id, "needs_you").await;
        asks(false);
        assert_eq!(h.item(next).await["position"], 1, "it keeps its slot");
        // What Settings → Storage does; it tells nobody.
        let run = item["flow_run_id"].as_str().unwrap();
        h.sql("DELETE FROM thread_flow_runs WHERE id = ?", run)
            .await;
        match read {
            "the item" => drop(h.item(&id).await),
            "the list" => drop(h.ok(Method::GET, &h.in_ws("items"), Value::Null).await),
            // The next settle or edit finds the slot free by itself.
            _ => drop(h.settings(json!({"max_running_items": 1})).await),
        }
        h.until(next, "a run", |i| i["flow_run_id"].is_string())
            .await;
        let gone = h.item(&id).await;
        assert_eq!(gone["state"], "stopped", "{gone}");
        assert_eq!(gone["now"], "Stopped: its run was cleaned up");
        assert_eq!(gone["open_gates"], 0);
        assert_eq!(h.control(&id, "stop").await.0, 200);
        let (status, said) = h.control(&id, "resume").await;
        assert_eq!(status, 409);
        assert!(said["message"].as_str().unwrap().contains("cleaned up"));
        let path = format!("/factory/items/{id}");
        h.ok(Method::DELETE, &path, Value::Null).await;
        h.agent.permits.add_permits(1);
        h.until_state(next, "done").await;
    }
}

#[tokio::test]
async fn who_changes_what_runs_is_who_it_runs_for() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let editor = h
        .user("editor", Some(WorkspaceRole::Editor), Capability::Edit)
        .await;
    let editor_id: String = sqlx::query_scalar("SELECT id FROM users WHERE username = 'editor'")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    h.create("busy", json!({})).await;
    let theirs = json!({"instructions": "the editor's words"});
    let mut ids = Vec::new();
    for name in ["titled", "edited", "lost access"] {
        let item = h.create(name, json!({})).await;
        let path = format!("/factory/items/{}", item["id"].as_str().unwrap());
        let change = match name {
            "titled" => json!({"title": "titled"}),
            _ => theirs.clone(),
        };
        let (status, said) = h.send(&editor, Method::PATCH, &path, change).await;
        assert_eq!(status, 200, "{said}");
        let logged = said["log"].to_string();
        let says = logged.contains("it now starts for editor, with their access");
        assert_eq!(says, name != "titled", "{logged}");
        ids.push(item["id"].as_str().unwrap().to_string());
    }
    let by = async |title: &'static str| -> String {
        sqlx::query_scalar("SELECT created_by FROM thread_flow_runs WHERE title = ?")
            .bind(title)
            .fetch_one(&h.pool)
            .await
            .unwrap()
    };
    h.agent.permits.add_permits(2);
    h.until(&ids[1], "a run", |i| i["flow_run_id"].is_string())
        .await;
    assert_eq!(by("titled").await, h.owner.id);
    assert_eq!(by("edited").await, editor_id);
    // Checked again at the start: an editor put out since runs nothing.
    h.sql(
        "DELETE FROM workspace_members WHERE user_id = ?",
        &editor_id,
    )
    .await;
    h.agent.permits.add_permits(1);
    let lost = h.until_state(&ids[2], "failed").await;
    assert_eq!(lost["flow_run_id"], Value::Null, "{lost}");
}

#[tokio::test]
async fn a_phone_edits_an_item_as_a_phone() {
    let h = Host::new().await;
    let phone = h.phone().await;
    let live = json!({"config": {"security": {"targets": [{"target_id": "none"}]}}});
    let made = json!({"flow_id": "security-audit", "start": false, "config": {}});
    let item = h.create("at the Mac", made).await;
    let path = format!("/factory/items/{}", item["id"].as_str().unwrap());
    let (status, said) = h.send(&phone, Method::PATCH, &path, live.clone()).await;
    assert_eq!(status, 403, "{said}");
    let words = json!({"instructions": "from the phone"});
    let (status, said) = h.send(&phone, Method::PATCH, &path, words).await;
    assert_eq!(status, 200, "{said}");
    // At the Mac it gets past that check (this host has no security service).
    let (status, said) = h.send(&h.me, Method::PATCH, &path, live).await;
    assert_ne!(status, 403, "{said}");
}

#[tokio::test]
async fn only_a_person_writes_flows() {
    let h = Host::new().await;
    let agent = h.agent_token().await;
    let presets = h
        .ok(Method::GET, "/thread-flows/presets", Value::Null)
        .await;
    let config = (presets["presets"].as_array().unwrap().iter())
        .find(|p| p["id"] == "feature-implementation")
        .unwrap()["config"]
        .clone();
    let body = json!({"workspace_id": h.ws.id, "name": "Mine", "description": "x",
        "category": "custom", "config": config});
    let flow = h
        .ok(Method::POST, "/thread-flows/presets", body.clone())
        .await;
    let path = format!("/thread-flows/presets/{}", flow["id"].as_str().unwrap());
    let remove = format!("{path}?workspace_id={}", h.ws.id);
    let change = json!({"workspace_id": h.ws.id, "description": "changed"});
    for (method, path, body) in [
        (Method::POST, "/thread-flows/presets", body),
        (Method::PUT, path.as_str(), change.clone()),
        (Method::DELETE, remove.as_str(), Value::Null),
    ] {
        let (status, said) = h.send(&agent, method.clone(), path, body).await;
        assert_eq!(status, 403, "{method}: {said}");
        let said = said["message"].as_str().unwrap();
        assert!(said.contains("only a signed-in person"), "{said}");
    }
    h.ok(Method::PUT, &path, change).await;
    h.ok(Method::DELETE, &remove, Value::Null).await;
}

#[tokio::test]
async fn a_registered_folder_with_secrets_is_no_place_to_work() {
    let h = Host::new().await;
    let secret = h.dir.join("elsewhere/vault");
    git_repo(&secret.join("inner"));
    git_repo(&h.dir.join("elsewhere/fine"));
    otto_core::secret_paths::protect_dir_for_tests(&secret);
    let agent = h.agent_token().await;
    for (folder, status, whos) in [("vault/inner", 403, 2), ("fine", 201, 1)] {
        let folder = h.dir.join("elsewhere").join(folder);
        let repo = register(&h.pool, &h.ws.id, &folder).await;
        // (An agent keeps to the workspace folder anyway.)
        for who in [&h.me, &agent].into_iter().take(whos) {
            let body = json!({"request": "x", "repo_id": repo.id, "start": false,
                "config": quick()});
            let (got, said) = h.send(who, Method::POST, &h.in_ws("items"), body).await;
            assert_eq!(got, status, "{said}");
            let path = format!("/workspaces/{}/thread-flows/start", h.ws.id);
            let start = json!({"preset_id": "feature-implementation", "prompt": "x",
                "cwd": folder, "config": quick()});
            let (got, said) = h.send(who, Method::POST, &path, start).await;
            assert_eq!(got == 403, status == 403, "{got} {said}");
            if got == 403 {
                let said = said["message"].as_str().unwrap();
                assert!(who == &agent || said.contains("credentials"), "{said}");
            }
        }
    }
}

#[tokio::test]
async fn a_failed_start_can_be_changed_and_tried_again() {
    let h = Host::new().await;
    *h.agent.refuse.lock().unwrap() = Some("bad".into());
    let attached = json!([{"mime": "image/png", "name": "a.png", "data_base64": PNG}]);
    for action in ["retry", "resume", "queue"] {
        let item = h
            .create("bad", json!({"attachments": attached, "start": false}))
            .await;
        let id = item["id"].as_str().unwrap();
        h.control(id, "queue").await;
        let failed = h.until_state(id, "failed").await;
        assert_eq!(failed["flow_run_id"], Value::Null);
        let path = format!("/factory/items/{id}");
        let change = json!({"title": "good", "instructions": "another model"});
        let changed = h.ok(Method::PATCH, &path, change).await;
        assert_eq!(changed["state"], "failed", "until somebody starts it");
        let (status, said) = h.control(id, action).await;
        assert_eq!(status, 200, "{action}: {said}");
        let item = h.until(id, "a run", |i| i["flow_run_id"].is_string()).await;
        assert_eq!(item["error"], Value::Null, "{item}");
        assert_eq!(item["finished_at"], Value::Null);
    }
    // Its files were kept for it.
    let files: Vec<String> = sqlx::query_scalar("SELECT attachments_json FROM thread_flow_runs")
        .fetch_all(&h.pool)
        .await
        .unwrap();
    assert_eq!(files.len(), 3);
    assert!(files.iter().all(|a| a.contains("image/png")), "{files:?}");
}

#[tokio::test]
async fn a_named_base_branch_is_what_the_run_is_built_from() {
    let h = Host::new().await;
    let repo = PathBuf::from(&h.repo.path);
    h.settings(json!({"max_running_items": 20})).await;
    let head = |dir: &Path| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let main = head(&repo);
    git(&repo, &["checkout", "-q", "-b", "feature-x"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let feature = head(&repo);
    // Where the item's agent works, once it does.
    let built_from = async |item: &Value| {
        let run = item["flow_run_id"].as_str().expect("a run").to_string();
        for _ in 0..200 {
            if let Some((_, cwd)) = h.turns().into_iter().find(|(id, _)| *id == run) {
                return head(&cwd);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no turn of {run}");
    };
    // Nobody names one: what is checked out, as ever.
    let item = h.create("unset", json!({"config": writing()})).await;
    assert_eq!(item["base_branch"], "feature-x");
    assert_eq!(built_from(&item).await, feature);
    // The item does.
    let named = json!({"config": writing(), "base_branch": "main"});
    let item = h.create("item", named.clone()).await;
    assert_eq!(built_from(&item).await, main);
    // One that is not there is refused, before anything is made.
    let body = json!({"request": "x", "repo_id": h.repo.id, "base_branch": "nope",
        "config": writing()});
    for route in ["items", "preview"] {
        let (status, said) = (h.send(&h.me, Method::POST, &h.in_ws(route), body.clone())).await;
        assert_eq!(status, 400, "{said}");
        let said = said["message"].as_str().unwrap();
        assert!(said.contains("there is no branch 'nope' in app"), "{said}");
    }
    // The workspace does.
    h.settings(json!({"base_branch": "main"})).await;
    let item = h.create("workspace", json!({"config": writing()})).await;
    assert_eq!(built_from(&item).await, main);
    // Not in this repository: its default branch, and it says so.
    h.settings(json!({"base_branch": "develop"})).await;
    let falls_back = "The workspace's base branch 'develop' is not in app; \
                      its default branch main is used";
    let body = json!({"request": "x", "repo_id": h.repo.id, "config": writing()});
    let preview = h.ok(Method::POST, &h.in_ws("preview"), body).await;
    let warned = preview["warnings"].as_array().unwrap();
    assert!(warned.contains(&json!(falls_back)), "{preview}");
    let item = h.create("fallback", json!({"config": writing()})).await;
    assert_eq!(item["base_branch"], "main", "where its PR goes too");
    assert!(item["log"].to_string().contains(falls_back), "{item}");
    assert_eq!(built_from(&item).await, main);
    // Gone while it waited: it fails and names it, instead of starting.
    git(&repo, &["branch", "gone"]);
    let waits = json!({"config": writing(), "base_branch": "gone", "start": false});
    let item = h.create("late", waits).await;
    git(&repo, &["branch", "-q", "-D", "gone"]);
    let id = item["id"].as_str().unwrap();
    h.control(id, "queue").await;
    let failed = h.until_state(id, "failed").await;
    let error = failed["error"].as_str().unwrap();
    assert!(
        error.starts_with("There is no branch 'gone' in app"),
        "{error}"
    );
}

#[tokio::test]
async fn an_item_a_restart_paused_keeps_its_slot() {
    let mut h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let cut = h.create("cut short", json!({})).await;
    let next = h.create("next", json!({})).await;
    let (cut, next) = (cut["id"].as_str().unwrap(), next["id"].as_str().unwrap());
    // Nothing was asked and all of it is there: Otto carries it on, once.
    let ran = h.item(cut).await["flow_run_id"].clone();
    h.restart().await.spawn_recover_stale_runs();
    let said = |item: &Value| -> usize {
        let log = item["log"].as_array().unwrap();
        (log.iter())
            .filter(|l| l["text"] == "Otto restarted and carried it on")
            .count()
    };
    let on = h
        .until(cut, "carried on", |i| {
            said(i) == 1 && i["state"] == "running"
        })
        .await;
    assert_eq!(
        (&on["state"], &on["flow_run_id"]),
        (&json!("running"), &ran)
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(said(&h.item(cut).await), 1);
    let waits = h.item(next).await;
    assert_eq!(waits["position"], 1, "{waits}");
    let told = async |h: &Host| -> Vec<(String, String)> {
        sqlx::query_as("SELECT title, body FROM notifications")
            .fetch_all(&h.pool)
            .await
            .unwrap()
    };
    assert_eq!(told(&h).await, []);
    // Cut short again at once: maybe it is what stops the daemon.
    h.restart().await.spawn_recover_stale_runs();
    let item = h.until_state(cut, "paused").await;
    assert_eq!(
        (&item["paused_by"], &item["can_continue"]),
        (&json!("restart"), &json!(true))
    );
    h.until(cut, "why not", |i| {
        i["log"]
            .to_string()
            .contains("It was cut short twice in a few minutes")
    })
    .await;
    let list = h.ok(Method::GET, &h.in_ws("items"), Value::Null).await;
    let slots = ["running", "working", "waiting_for_you"].map(|k| list[k].as_u64().unwrap());
    assert_eq!(slots, [1, 0, 1]);
    let needs = "F-1 “cut short” needs you";
    let why = "Otto restarted while it ran. Resume it to go on.";
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(told(&h).await, [(needs.to_string(), why.to_string())]);
    // It waits for its person: a later restart does not take that over.
    h.sql(CARRIED_ON_LONG_AGO, cut).await;
    h.restart().await.spawn_recover_stale_runs();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let item = h.item(cut).await;
    assert_eq!(
        (&item["state"], said(&item)),
        (&json!("paused"), 1),
        "{item}"
    );
    // A person carries it on and pauses it: that frees the slot.
    assert_eq!(h.control(cut, "resume").await.0, 200);
    h.until_state(cut, "running").await;
    assert_eq!(h.item(next).await["position"], 1);
    let list = h.ok(Method::GET, &h.in_ws("items"), Value::Null).await;
    assert_eq!(
        (&list["working"], &list["waiting_for_you"]),
        (&json!(1), &json!(0))
    );
    assert_eq!(h.control(cut, "pause").await.0, 200);
    assert_eq!(h.item(cut).await["paused_by"], "person");
    h.until(next, "a run", |i| i["flow_run_id"].is_string())
        .await;
    // Stopping one a restart paused frees it as well.
    let last = h.create("last", json!({})).await;
    let last = last["id"].as_str().unwrap();
    h.sql(CARRIED_ON, next).await;
    h.restart().await.spawn_recover_stale_runs();
    h.until_state(next, "paused").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(h.item(last).await["position"], 1);
    assert_eq!(h.control(next, "stop").await.0, 200);
    h.until(last, "a run", |i| i["flow_run_id"].is_string())
        .await;
}

/// A restart carried this item's run on a moment ago.
const CARRIED_ON: &str = "UPDATE factory_items SET extras_json = json_set(extras_json,
     '$.carried_on_at', strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) WHERE id = ?";

/// The same, longer ago than two cuts in a row are apart.
const CARRIED_ON_LONG_AGO: &str = "UPDATE factory_items SET extras_json =
     json_set(extras_json, '$.carried_on_at', '2026-01-01T00:00:00Z') WHERE id = ?";

/// What Otto does not carry on by itself after a restart, and why.
#[tokio::test]
async fn a_restart_leaves_to_the_person_what_is_not_safe_to_carry_on() {
    let mut h = Host::new().await;
    h.settings(json!({"max_running_items": 9})).await;
    let mut items = std::collections::HashMap::new();
    for name in ["gone copy", "own folder", "no rights", "fine", "over"] {
        let config = if name == "gone copy" {
            writing()
        } else {
            quick()
        };
        let item = h.create(name, json!({ "config": config })).await;
        let id = item["id"].as_str().unwrap().to_string();
        h.until_state(&id, "running").await;
        items.insert(name, id);
    }
    // Until its folder is made, the run holds only the branch it asked for.
    let made = "SELECT r.worktree_path FROM factory_items i
        JOIN thread_flow_runs r ON r.id = i.flow_run_id WHERE i.id = ?";
    let copy = async {
        loop {
            let path: Option<String> = sqlx::query_scalar(made)
                .bind(&items["gone copy"])
                .fetch_one(&h.pool)
                .await
                .unwrap();
            if path.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), copy)
        .await
        .expect("its own copy");
    h.server.abort();
    // Four slots for five: the newest one waits for its person.
    h.sql(
        "UPDATE factory_settings SET settings_json =
           json_set(settings_json, '$.max_running_items', 4) WHERE workspace_id = ?",
        &h.ws.id,
    )
    .await;
    for (name, sql) in [
        (
            "gone copy",
            "UPDATE thread_flow_runs SET worktree_path = '/nowhere/at/all' WHERE id =
               (SELECT flow_run_id FROM factory_items WHERE id = ?)",
        ),
        (
            "own folder",
            "UPDATE thread_flow_runs SET config_json = json_set(config_json, '$.read_only',
               json('false')) WHERE id = (SELECT flow_run_id FROM factory_items WHERE id = ?)",
        ),
        (
            "no rights",
            "UPDATE factory_items SET extras_json = json_set(extras_json, '$.start_as',
               json('{\"user\": \"nobody\", \"person\": true, \"human\": true}')) WHERE id = ?",
        ),
    ] {
        h.sql(sql, &items[name]).await;
    }
    h.restart().await.spawn_recover_stale_runs();
    let fine = &items["fine"];
    h.until(fine, "carried on", |i| {
        i["log"].to_string().contains("carried it on")
    })
    .await;
    for (name, why) in [
        ("gone copy", "Its own copy of the repository is gone"),
        ("own folder", "It works in your own folder"),
        ("no rights", "no longer here"),
    ] {
        let item = h
            .until(&items[name], why, |i| i["log"].to_string().contains(why))
            .await;
        assert_eq!(
            (&item["state"], &item["paused_by"]),
            (&json!("paused"), &json!("restart"))
        );
    }
    let list = h.ok(Method::GET, &h.in_ws("items"), Value::Null).await;
    assert_eq!(list["waiting_for_you"], 3, "{list}");
}

/// Stopped for good is not the end of the request.
#[tokio::test]
async fn a_stopped_item_starts_over_from_its_request() {
    let h = Host::new().await;
    let shot = json!([{"mime": "image/png", "data_base64": PNG, "name": "shot.png"}]);
    let item = h
        .create(
            "again please",
            json!({"attachments": shot, "config": writing()}),
        )
        .await;
    let id = item["id"].as_str().unwrap();
    let first = h.until_state(id, "running").await["flow_run_id"].clone();
    assert_eq!(h.item(id).await["can_start_over"], false);
    assert_eq!(h.control(id, "start_over").await.0, 409);
    h.until(id, "its branch", |i| i["branch"].is_string()).await;
    assert_eq!(h.control(id, "stop").await.0, 200);
    let stopped = h.until_state(id, "stopped").await;
    assert_eq!(
        (&stopped["can_start_over"], &stopped["can_continue"]),
        (&json!(true), &json!(false))
    );
    let said = stopped["result"]["summary"].as_str().unwrap();
    assert!(
        !said.contains("thread-flow-worktrees"),
        "a folder that is gone: {said}"
    );
    assert!(!said.contains("Start a new run"), "{said}");
    let agent = h.agent_token().await;
    let path = format!("/factory/items/{id}/control");
    let body = json!({"action": "start_over"});
    assert_eq!(h.send(&agent, Method::POST, &path, body).await.0, 403);
    let (status, again) = h.control(id, "start_over").await;
    assert_eq!(status, 200, "{again}");
    let again = h.until(id, "a run", |i| i["flow_run_id"].is_string()).await;
    assert_ne!(again["flow_run_id"], first);
    assert_eq!(again["request"], "again please");
    assert_eq!(again["finished_at"], Value::Null);
    h.agent.permits.add_permits(9);
    h.until_state(id, "needs_you").await;
    let files: Vec<String> = sqlx::query_scalar("SELECT attachments_json FROM thread_flow_runs")
        .fetch_all(&h.pool)
        .await
        .unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|a| a.contains("image/png")), "{files:?}");
    let runs = h.ok(Method::GET, &h.in_ws("runs"), Value::Null).await;
    assert_eq!(
        runs["runs"][0]["run_id"], first,
        "kept among the earlier ones"
    );
}

/// The button is not offered to fail.
#[tokio::test]
async fn a_pull_request_that_cannot_be_opened_says_why_before_the_button() {
    let h = Host::new().await;
    let item = h.create("ship it", json!({"config": writing()})).await;
    let id = item["id"].as_str().unwrap();
    let item = h.until(id, "a run", |i| i["flow_run_id"].is_string()).await;
    assert_eq!(item["pull_request"]["reason"], "The run has not finished");
    h.agent.permits.add_permits(9);
    let done = h.until_state(id, "needs_you").await;
    let offers = |item: &Value| -> Vec<String> {
        let gates = item["gates"].as_array().unwrap();
        let open = gates.iter().find(|g| g["status"] == "open").unwrap();
        let actions = open["actions"].as_array().unwrap();
        (actions.iter())
            .map(|a| a["id"].as_str().unwrap().to_string())
            .collect()
    };
    let why = "The repository has no remote named origin to send a pull request to";
    assert_eq!(
        done["pull_request"],
        json!({"can_open": false, "reason": why})
    );
    assert_eq!(offers(&done), ["finish"], "{done}");
    let path = format!("/factory/items/{id}/pull-request/preview");
    let preview = h.ok(Method::GET, &path, Value::Null).await;
    assert_eq!(
        (&preview["can_open"], &preview["reason"]),
        (&json!(false), &json!(why))
    );
    // A remote, but nobody to send it as.
    let url = "https://github.com/acme/app.git";
    git(Path::new(&h.repo.path), &["remote", "add", "origin", url]);
    h.sql(
        "UPDATE repos SET provider = 'github' WHERE id = ?",
        &h.repo.id,
    )
    .await;
    let item = h.item(id).await;
    let reason = item["pull_request"]["reason"].as_str().unwrap();
    assert!(reason.contains("No Git account"), "{reason}");
    // With an account the gate offers it.
    h.sql(
        "INSERT INTO git_accounts (id, user_id, provider, label, username, token_ref, created_at)
         VALUES ('a', ?, 'github', 'me', 'me', 'none', '2026-01-01T00:00:00Z')",
        &h.owner.id,
    )
    .await;
    assert_eq!(h.item(id).await["pull_request"]["can_open"], true);
    assert_eq!(offers(&h.item(id).await), ["open_pr", "finish"]);
}

#[tokio::test]
async fn a_person_reorders_and_holds_what_waits() {
    let mut h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let busy = h.create("busy", json!({})).await;
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(
            h.create(name, json!({})).await["id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    let places = async |h: &Host| {
        let mut places = Vec::new();
        for id in &ids {
            let item = h.item(id).await;
            places.push((item["position"].as_u64(), item["held"].as_bool().unwrap()));
        }
        places
    };
    let (a, b, c) = (Some(1), Some(2), Some(3));
    assert_eq!(places(&h).await, [(a, false), (b, false), (c, false)]);
    let (status, said) = h.control(&ids[2], "run_next").await;
    assert_eq!((status, &said["position"]), (200, &json!(1)), "{said}");
    assert_eq!(h.control(&ids[1], "run_next").await.0, 200);
    assert_eq!(places(&h).await, [(c, false), (a, false), (b, false)]);
    let (status, held) = h.control(&ids[1], "hold").await;
    assert_eq!((status, &held["held"]), (200, &json!(true)), "{held}");
    assert_eq!(held["queue_reason"], Value::Null);
    assert_eq!(h.control(&ids[1], "hold").await.0, 200, "held already");
    assert_eq!(places(&h).await, [(b, false), (None, true), (a, false)]);
    let list = h.ok(Method::GET, &h.in_ws("items"), Value::Null).await;
    assert_eq!(
        (&list["running"], &list["max_running"]),
        (&json!(1), &json!(1))
    );
    // The order and the hold outlive the daemon.
    h.restart().await.spawn_recover_stale_runs();
    h.until_state(busy["id"].as_str().unwrap(), "running").await;
    assert_eq!(places(&h).await, [(b, false), (None, true), (a, false)]);
    let agent = h.agent_token().await;
    for action in ["hold", "run_next"] {
        let path = format!("/factory/items/{}/control", ids[0]);
        let body = json!({ "action": action });
        assert_eq!(h.send(&agent, Method::POST, &path, body).await.0, 403);
        let (status, _) = h.control(busy["id"].as_str().unwrap(), action).await;
        assert_eq!(status, 409, "{action} on a started item");
    }
    // `queue` puts a held one last, `run_next` first.
    assert_eq!(h.control(&ids[1], "queue").await.0, 200);
    assert_eq!(places(&h).await, [(b, false), (c, false), (a, false)]);
    h.control(&ids[1], "hold").await;
    assert_eq!(h.control(&ids[1], "run_next").await.0, 200);
    assert_eq!(places(&h).await, [(c, false), (a, false), (b, false)]);
    // They start in that order, and a held one does not.
    h.control(&ids[2], "hold").await;
    // (The daemon before the restart still has its turn of "busy".)
    let busy = busy["id"].as_str().unwrap();
    assert_eq!(h.control(busy, "stop").await.0, 200);
    h.until_state(busy, "stopped").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.agent.permits.add_permits(2);
    h.until(&ids[0], "a run", |i| i["flow_run_id"].is_string())
        .await;
    assert_eq!(h.runs().await, ["a", "b", "busy"]);
    assert_eq!(places(&h).await[2], (None, true));
    // Over the limit by hand, and the counts say so.
    assert_eq!(h.control(&ids[2], "resume").await.0, 200);
    let body = json!({"request": "x", "repo_id": h.repo.id, "config": quick()});
    let preview = h.ok(Method::POST, &h.in_ws("preview"), body).await;
    assert_eq!(
        (
            &preview["running"],
            &preview["max_running"],
            &preview["starts"]
        ),
        (&json!(2), &json!(1), &json!("queued"))
    );
}

#[tokio::test]
async fn a_failed_run_is_retried_by_the_action_the_screen_sends() {
    let h = Host::new().await;
    let broken = |on| (h.agent.broken).store(on, std::sync::atomic::Ordering::Relaxed);
    broken(true);
    let item = h.create("x", json!({})).await;
    let id = item["id"].as_str().unwrap();
    let failed = h.until_state(id, "failed").await;
    assert!(failed["flow_run_id"].is_string(), "{failed}");
    assert!(failed["active_secs"].is_u64(), "{failed}");
    broken(false);
    let (status, said) = h.control(id, "retry").await;
    assert_eq!(status, 200, "{said}");
    h.agent.permits.add_permits(1);
    let done = h.until_state(id, "done").await;
    assert_eq!(done["flow_run_id"], failed["flow_run_id"], "the same run");
}

#[tokio::test]
async fn an_item_that_needs_its_person_or_fails_tells_them_once() {
    let h = Host::new().await;
    let set = |flag: &std::sync::atomic::AtomicBool, on| {
        flag.store(on, std::sync::atomic::Ordering::Relaxed);
    };
    let editor = h
        .user("editor", Some(WorkspaceRole::Editor), Capability::Edit)
        .await;
    let other = h
        .user("other", Some(WorkspaceRole::Editor), Capability::Edit)
        .await;
    let notices = async |who: &str| -> Vec<Value> {
        let (status, got) = h
            .send(who, Method::GET, "/notifications", Value::Null)
            .await;
        assert_eq!(status, 200, "{got}");
        let list = got.as_array().or(got["notices"].as_array());
        list.expect("a list").clone()
    };
    let make = async |title: &str| {
        let body = json!({"request": title, "repo_id": h.repo.id, "config": quick()});
        let (status, item) = h.send(&editor, Method::POST, &h.in_ws("items"), body).await;
        assert_eq!(status, 201, "{item}");
        item["id"].as_str().unwrap().to_string()
    };
    let settle = || tokio::time::sleep(Duration::from_millis(900));
    // A question: one notice, for the item's owner, with no word of it.
    set(&h.agent.asks, true);
    let id = make("pick a colour").await;
    h.agent.permits.add_permits(1);
    let item = h.until_state(&id, "needs_you").await;
    settle().await;
    let got = notices(&editor).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["title"], "F-1 “pick a colour” needs you");
    assert_eq!(got[0]["body"], "It has a question for you.");
    assert_eq!(got[0]["action"]["route"], json!(format!("factory/{id}")));
    assert_eq!(got[0]["action"]["workspace_id"], json!(h.ws.id));
    assert_eq!(got[0]["read"], false);
    assert_eq!(notices(&other).await, Vec::<Value>::new());
    // Read, and other changes of the item meanwhile: it stays read.
    let read = format!("/notifications/{}/read", got[0]["id"].as_str().unwrap());
    h.send(&editor, Method::POST, &read, Value::Null).await;
    let path = format!("/factory/items/{id}");
    h.ok(Method::PATCH, &path, json!({"title": "colour"})).await;
    settle().await;
    let got = notices(&editor).await;
    assert_eq!((got.len(), &got[0]["read"]), (1, &json!(true)));
    // Answered, then it asks again: the same row, new again. Then it is done.
    let answer = async |item: &Value| {
        let gate = item["gates"][0]["id"].as_str().unwrap();
        let body = json!({"action": "answer", "answer": "blue"});
        let path = format!("/factory/items/{id}/gates/{gate}");
        h.ok(Method::POST, &path, body).await;
    };
    answer(&item).await;
    h.until(&id, "going on", |i| i["state"] == "running").await;
    settle().await;
    assert_eq!(notices(&editor).await[0]["read"], true);
    // (Going on may take the step more than one turn.)
    h.agent.permits.add_permits(9);
    let item = h.until_state(&id, "needs_you").await;
    settle().await;
    let got = notices(&editor).await;
    assert_eq!((got.len(), &got[0]["read"]), (1, &json!(false)));
    set(&h.agent.asks, false);
    answer(&item).await;
    h.agent.permits.add_permits(9);
    h.until_state(&id, "done").await;
    h.agent.permits.forget_permits(99);
    settle().await;
    let got = notices(&editor).await;
    assert_eq!((got.len(), &got[0]["read"]), (1, &json!(true)), "moved on");
    // Deleted: its notice would open nothing.
    h.ok(Method::DELETE, &path, Value::Null).await;
    assert_eq!(notices(&editor).await, Vec::<Value>::new());

    // A person's pause and stop are no news.
    let id = make("stopped").await;
    assert_eq!(h.control(&id, "pause").await.0, 200);
    h.until_state(&id, "paused").await;
    assert_eq!(h.control(&id, "stop").await.0, 200);
    h.until_state(&id, "stopped").await;
    settle().await;
    assert_eq!(notices(&editor).await, Vec::<Value>::new());

    // A run that fails, and a start that does.
    set(&h.agent.broken, true);
    let id = make("breaks").await;
    let failed = h.until_state(&id, "failed").await;
    assert!(failed["flow_run_id"].is_string());
    *h.agent.refuse.lock().unwrap() = Some("never starts".into());
    let id = make("never starts").await;
    h.until_state(&id, "failed").await;
    settle().await;
    let got = notices(&editor).await;
    let mut titles: Vec<_> = got.iter().map(|n| n["title"].as_str().unwrap()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["F-3 “breaks” failed", "F-4 “never starts” failed"]);
    assert!(got.iter().all(|n| n["severity"] == "error"), "{got:?}");
    assert!(!json!(got).to_string().contains("broke\""), "no error text");
    *h.agent.refuse.lock().unwrap() = None;
    set(&h.agent.broken, false);
    assert_eq!(h.control(&id, "retry").await.0, 200);
    settle().await;
    let got = notices(&editor).await;
    let unread = got.iter().filter(|n| n["read"] == false).count();
    assert_eq!((got.len(), unread), (2, 1), "the retried one is settled");
}

#[tokio::test]
async fn a_flow_run_without_an_item_tells_who_started_it() {
    let h = Host::new().await;
    let set = |flag: &std::sync::atomic::AtomicBool, on| {
        flag.store(on, std::sync::atomic::Ordering::Relaxed);
    };
    let editor = h
        .user("editor", Some(WorkspaceRole::Editor), Capability::Edit)
        .await;
    let notices = async || -> Vec<(String, String, bool)> {
        sqlx::query_as(
            "SELECT title, json_extract(action_json, '$.route'), read FROM notifications
             WHERE user_id = (SELECT id FROM users WHERE username = 'editor') ORDER BY title",
        )
        .fetch_all(&h.pool)
        .await
        .unwrap()
    };
    let start = async |title: &str| {
        let path = format!("/workspaces/{}/thread-flows/start", h.ws.id);
        let body = json!({"preset_id": "feature-implementation", "title": title, "prompt": "x",
            "cwd": h.repo.path, "config_override": quick()});
        let (status, run) = h.send(&editor, Method::POST, &path, body).await;
        assert!((200..300).contains(&status), "{status} {run}");
        let run = run["run"]["id"].as_str().or(run["id"].as_str());
        run.expect("a run id").to_string()
    };
    // Waits for the notices themselves: a busy machine takes its time.
    let expect = async |want: &[(String, String, bool)]| {
        let mut got = notices().await;
        for _ in 0..300 {
            if got == want {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            got = notices().await;
        }
        assert_eq!(got, want);
    };
    set(&h.agent.asks, true);
    let asks = start("asks").await;
    h.agent.permits.add_permits(1);
    let route = format!("factory/run/{asks}");
    let told = |read| ("Flow run “asks” needs you".to_string(), route.clone(), read);
    expect(&[told(false)]).await;
    set(&h.agent.broken, true);
    let breaks = start("breaks").await;
    let broke = (
        "Flow run “breaks” failed".to_string(),
        format!("factory/run/{breaks}"),
        false,
    );
    expect(&[told(false), broke.clone()]).await;
    // Cancelled by a person: it needs nobody any more.
    let path = format!("/thread-flows/{asks}/control");
    let (status, said) = h
        .send(&editor, Method::POST, &path, json!({"action": "cancel"}))
        .await;
    assert_eq!(status, 200, "{said}");
    expect(&[told(true), broke]).await;
}

/// The second task is being written: its files are listed apart from the
/// branch's, and only they can be read.
async fn looks_at_unfinished_work(h: &Host, id: &str) {
    let listed = |i: &Value| i["changes"]["working"][0]["files"][0]["path"].is_string();
    let item = h.until(id, "the unfinished file", listed).await;
    let work = &item["changes"]["working"][0];
    let (path, task) = (&work["files"][0]["path"], &work["task_id"]);
    let (path, task) = (path.as_str().unwrap(), task.as_str().unwrap());
    assert!(path.ends_with("sketch.html"), "{item}");
    assert_eq!(work["title"], "Second");
    let repos = item["changes"]["repos"].as_array().unwrap();
    assert_eq!((repos.len(), &repos[0]["files"]), (1, &json!(5)), "{item}");
    let folder = Path::new(item["work_folder"].as_str().unwrap());
    let own = h.dir.join("otto-runs/thread-flow-worktrees");
    assert!(folder.starts_with(own), "{folder:?}");

    let read = async |rest: String| {
        let path = format!("/factory/items/{id}/{rest}");
        h.send(&h.me, Method::GET, &path, Value::Null).await
    };
    let (status, got) = read(format!("diff?path={path}&task={task}")).await;
    assert_eq!(status, 200, "{got}");
    let patch = got["patch"].as_str().unwrap();
    assert!(patch.contains("+<h1>Draft</h1>"), "{patch}");
    let (status, got) = read(format!("file?path={path}&task={task}")).await;
    assert_eq!((status, got), (200, json!("<h1>Draft</h1>\n")));
    for (rest, want) in [
        (format!("file?path={path}"), 404),
        (format!("file?path=other.html&task={task}"), 404),
        (format!("file?path={path}&task=nobody"), 404),
        (format!("diff?path=kept.txt&task={task}"), 404),
        ("file?path=kept.txt".into(), 415),
    ] {
        let (status, got) = read(rest.clone()).await;
        assert_eq!(status, want, "{rest}: {got}");
    }
}

#[tokio::test]
async fn a_settled_run_still_shows_what_it_changed() {
    let mut h = Host::new().await;
    let repo = PathBuf::from(&h.repo.path);
    for (file, text) in [
        ("kept.txt", "one\ntwo\nthree\n"),
        ("gone.txt", "gone\n"),
        ("old.txt", "moved\naround\n"),
    ] {
        std::fs::write(repo.join(file), text).unwrap();
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "files"]);
    let mut config = writing();
    config["steps"] = json!([
        ("plan", "plan"),
        ("list", "task_list"),
        ("build", "implement"),
        ("review", "full_review"),
        ("summary", "final_summary"),
    ]
    .map(
        |(key, kind)| json!({"key": key, "title": key, "kind": kind, "enabled": true,
        "skippable": true, "delegate_to_ai": false, "multi_model": false, "budget_secs": 0,
        "description": ""})
    ));
    for (key, value) in [
        ("max_worktrees", json!(1)),
        ("max_parallel_agents", json!(1)),
        ("review_fix_iterations", json!(0)),
        ("review_lenses", json!(["correctness"])),
        ("require_build_gate_before_review", json!(false)),
    ] {
        config[key] = value;
    }
    let first = json!([
        ["gone.txt", "deleted", 0, 1],
        ["kept.txt", "modified", 1, 1],
        ["moved.txt", "added", 2, 0],
        ["new.txt", "added", 2, 0],
        ["old.txt", "deleted", 0, 2],
    ]);
    let listed = |item: &Value| -> Value {
        let files = item["changes"]["files"].as_array().unwrap();
        let row = |f: &Value| json!([f["path"], f["status"], f["additions"], f["deletions"]]);
        files.iter().map(row).collect()
    };
    let settled = async |h: &Host, id: &str| {
        let own = h.dir.join("otto-runs/thread-flow-worktrees");
        let item = h.item(id).await;
        let run = item["flow_run_id"].as_str().unwrap();
        for _ in 0..200 {
            if !own.join(run).exists() {
                return h.item(id).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let left = h.item(id).await;
        panic!(
            "its worktree is still there: {} {}",
            left["now"], left["gates"]
        );
    };

    *h.agent.builds.lock().unwrap() = Some(Second::Works);
    let item = h.create("works", json!({"config": config})).await;
    let id = item["id"].as_str().unwrap().to_string();
    let gate = |item: &Value, kind: &str| {
        let gates = item["gates"].as_array().unwrap();
        let open = |g: &&Value| g["kind"] == kind && g["status"] == "open";
        gates
            .iter()
            .find(open)
            .map(|g| g["id"].as_str().unwrap().to_string())
    };
    let asks = h
        .until(&id, "its check", |i| gate(i, "check_decision").is_some())
        .await;
    let path = format!(
        "/factory/items/{id}/gates/{}",
        gate(&asks, "check_decision").unwrap()
    );
    h.ok(Method::POST, &path, json!({"action": "skip"})).await;
    // What the person has meanwhile in their own checkout is not the run's.
    std::fs::write(repo.join("kept.txt"), "mine\nmine\nmine\n").unwrap();
    std::fs::write(repo.join("new.txt"), "mine\n").unwrap();
    let mut all = first.clone();
    all.as_array_mut()
        .unwrap()
        .push(json!(["second.txt", "added", 1, 0]));
    for restarted in [false, true] {
        if restarted {
            let flows = h.restart().await;
            flows.spawn_recover_stale_runs();
        }
        let item = settled(&h, &id).await;
        assert_eq!(listed(&item), all, "{item}");
        assert_eq!(item["changes"]["additions"], 6);
        assert_eq!(item["changes"]["missing"], Value::Null);
        let finding = &item["findings"][0];
        assert_eq!(finding["file"], "kept.txt", "{item}");
        assert_eq!(
            finding["excerpt"]["lines"],
            json!(["one", "TWO", "three"]),
            "the code the review read"
        );
        let approach = item["plan"]["approach"].as_str().unwrap();
        assert!(approach.starts_with("Change the kept file"), "{approach}");
        for (file, line) in [
            ("kept.txt", "+TWO"),
            ("gone.txt", "-gone"),
            ("new.txt", "+b"),
        ] {
            let path = format!("/factory/items/{id}/diff?path={file}");
            let got = h.ok(Method::GET, &path, Value::Null).await;
            assert_eq!(listed(&json!({ "changes": got })), all);
            let patch = got["patch"].as_str().unwrap();
            assert!(patch.contains(line) && !patch.contains("mine"), "{patch}");
        }
    }

    // A run that failed, and one a person stops: what it finished.
    for (second, state) in [(Second::Fails, "failed"), (Second::Hangs, "stopped")] {
        *h.agent.builds.lock().unwrap() = Some(second);
        let item = h.create(state, json!({"config": config})).await;
        let id = item["id"].as_str().unwrap().to_string();
        h.until(&id, "the first task", |i| listed(i) == first).await;
        if second == Second::Hangs {
            looks_at_unfinished_work(&h, &id).await;
            assert_eq!(h.control(&id, "stop").await.0, 200);
        }
        let item = h.until_state(&id, state).await;
        assert_eq!(listed(&item), first, "{state}: {item}");
        // A failed run keeps its worktree, to continue in.
        if second == Second::Fails {
            continue;
        }
        let item = settled(&h, &id).await;
        assert_eq!(listed(&item), first, "{state}: {item}");
        assert_eq!(item["changes"]["working"], json!([]));
        assert_eq!(item["work_folder"], json!(repo));
        // Without the branch there is nothing to read, and it says so.
        let branch = item["branch"].as_str().unwrap();
        git(&repo, &["branch", "-q", "-D", branch]);
        let item = h.item(&id).await;
        assert_eq!(listed(&item), json!([]));
        let why = format!("The run's branch {branch} no longer exists");
        assert_eq!(item["changes"]["missing"], json!(why));
        let path = format!("/factory/items/{id}/diff?path=kept.txt");
        let (status, said) = h.send(&h.me, Method::GET, &path, Value::Null).await;
        assert_eq!(status, 409, "{said}");
        assert!(said["message"].as_str().unwrap().contains(&why), "{said}");
    }
}

/// The first real run, at Quick: 14 of the 16 checks the person approved were
/// waived after the approval, and the pull request said so at length.
#[tokio::test]
async fn a_quick_item_runs_every_check_the_person_approved() {
    let h = Host::new().await;
    let repo = PathBuf::from(&h.repo.path);
    let log = h.dir.join("suite-runs");
    std::fs::write(repo.join("kept.txt"), "one\ntwo\nthree\n").unwrap();
    let suite = format!("echo ran >> '{}'\n", log.display());
    std::fs::write(repo.join("test.sh"), suite).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "files"]);
    *h.agent.builds.lock().unwrap() = Some(Second::None);
    let item = h
        .create(
            "Shout the second line.",
            json!({"depth": "quick", "autonomy": "ask_every_gate",
                "config": {"min_free_disk_gb": 0, "max_ram_percent": 100}}),
        )
        .await;
    let id = item["id"].as_str().unwrap().to_string();
    let open = |item: &Value, kind: &str| {
        let gates = item["gates"].as_array().unwrap();
        let mut open = gates.iter().filter(|g| g["status"] == "open");
        open.find(|g| g["kind"] == kind).cloned()
    };
    let asks = h
        .until(&id, "the plan", |i| open(i, "approve_plan").is_some())
        .await;
    let gate = open(&asks, "approve_plan").unwrap();
    let body = gate["body"].as_str().unwrap();
    assert!(body.starts_with("1 task and 5 checks are ready."), "{body}");
    let approach = asks["plan"]["approach"].as_str().unwrap();
    assert!(
        approach.starts_with("Spec and Plan are done together"),
        "{approach}"
    );
    assert!(
        approach.ends_with("Shout the second line of kept.txt."),
        "{approach}"
    );
    let titles = |item: &Value| -> Vec<Value> {
        let checks = item["checks"].as_array().unwrap();
        checks.iter().map(|c| c["title"].clone()).collect()
    };
    let approved = titles(&asks);
    assert_eq!(approved[0], "The second line of kept.txt is loud");

    let path = format!("/factory/items/{id}/gates/{}", gate["id"].as_str().unwrap());
    h.ok(Method::POST, &path, json!({"action": "approve"}))
        .await;
    let done = h
        .until(&id, "the pull request", |i| open(i, "open_pr").is_some())
        .await;
    assert_eq!(titles(&done), approved);
    for check in done["checks"].as_array().unwrap() {
        assert_eq!(
            (&check["status"], &check["run_by"]),
            (&json!("passed"), &json!("otto")),
            "{check}"
        );
    }
    let said = open(&done, "open_pr").unwrap();
    assert!(
        said["body"]
            .as_str()
            .unwrap()
            .starts_with("5 of 5 checks passed"),
        "{said}"
    );
    let ran = std::fs::read_to_string(&log).unwrap();
    assert_eq!(ran.lines().count(), 1, "the suite ran once");

    let path = format!("/factory/items/{id}/pull-request/preview");
    let preview = h.ok(Method::GET, &path, Value::Null).await;
    assert_eq!(
        preview["body"],
        "## Why\n\nShout the second line.\n\n\
         ## What changed\n\n- `kept.txt`: the second line is loud.\n\n\
         ## How it was tested\n\n\
         - `grep -qx TWO kept.txt`: The second line of kept.txt is loud\n\
         - `grep -qx one kept.txt`: The other lines are unchanged\n\
         - `grep -qx three kept.txt`: The last line is kept\n\
         - `sh test.sh`: The full test suite passes; The old tests still pass"
    );
}

/// Under `target/`, since every session may write in the temp folders.
#[tokio::test]
async fn an_agent_can_work_in_a_registered_repository_outside_the_workspace() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(base).unwrap();
    let h = Host::in_dir(tempfile::tempdir_in(base).unwrap()).await;
    let settings = otto_state::SettingsRepo::new(h.pool.clone());
    settings
        .put("process_sandbox", &json!({"enabled": true}))
        .await
        .unwrap();
    let manager = otto_sessions::SessionManager::new(
        otto_state::SessionsRepo::new(h.pool.clone()),
        tokio::sync::broadcast::channel(16).0,
        otto_sessions::ProviderRegistry::new(None),
    )
    .with_settings_repo(settings)
    .with_data_dir(h.dir.clone());
    // Beside the daemon's data folder (`h.dir`), which is closed to agents.
    let apart = tempfile::tempdir_in(base).unwrap();
    let elsewhere = apart.path().canonicalize().unwrap();
    let (outside, notes, stranger) = (
        elsewhere.join("tool"),
        elsewhere.join("notes"),
        elsewhere.join("stranger"),
    );
    git_repo(&outside);
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::create_dir_all(&stranger).unwrap();
    h.create("repo", json!({"path": outside, "config": writing()}))
        .await;
    h.create("folder", json!({"path": notes, "config": writing()}))
        .await;
    for _ in 0..200 {
        if h.turns().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let folders: Vec<PathBuf> = h.turns().into_iter().map(|(_, cwd)| cwd).collect();
    let worktree = folders.iter().find(|f| **f != notes).unwrap();
    assert!(
        worktree.starts_with(h.dir.join("otto-runs/thread-flow-worktrees")),
        "{worktree:?}"
    );
    for (cwd, commit) in [(worktree, true), (&notes, false)] {
        let policy = (manager.process_sandbox_policy("claude", cwd).await).expect("confined");
        let commit = if commit {
            "&& git add made && git -c user.email=t@t -c user.name=t commit -qm made && echo committed"
        } else {
            ""
        };
        let script = format!(
            "echo x > made && echo wrote {commit}; (echo x > '{}') 2>/dev/null && echo escaped",
            stranger.join("made").display()
        );
        let (program, args) = policy.wrap("/bin/sh", &["-c".to_string(), script]);
        let out = std::process::Command::new(program)
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        let want = if commit.is_empty() {
            "wrote\n"
        } else {
            "wrote\ncommitted\n"
        };
        let errors = String::from_utf8_lossy(&out.stderr);
        assert_eq!(said, want, "in {cwd:?}: {errors}");
    }
    // Repositories in folders of the working folder: a commit works in the
    // one Otto says it put there, never in one a `.git` found there names.
    let layout = elsewhere.join("layout");
    std::fs::create_dir_all(&layout).unwrap();
    let at = layout.join("tool");
    git(
        &outside,
        &["worktree", "add", "-q", "-b", "side", at.to_str().unwrap()],
    );
    for told in [false, true] {
        if told {
            manager.set_git_dirs(&layout, vec![outside.join(".git")]);
        }
        let policy = (manager.process_sandbox_policy("claude", &layout).await).expect("confined");
        let script = "cd tool && echo x > made && git add made && git -c user.email=t@t -c user.name=t commit -qm made && echo committed";
        let (program, args) = policy.wrap("/bin/sh", &["-c".to_string(), script.to_string()]);
        let out = std::process::Command::new(program)
            .args(args)
            .current_dir(&layout)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(
            said == "committed\n",
            told,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
