//! "Act as me in Slack" through the REAL daemon router (auth middleware +
//! feature guard + route classes + the governed invoke): who may manage a
//! person's Slack user tokens, which credentials may act in which of their
//! Slack teams, and the personal-agent opt-in. Nothing here reaches Slack —
//! every call stops at a gate, or answers from the Keychain index.
//!
//! Harness trimmed from `personal_agent_policy.rs`.

use chrono::Utc;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{DbPool, NewPersonalAgent, NewSession, PersonalAgentsRepo, SessionsRepo};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

async fn file_pool(dir: &std::path::Path) -> DbPool {
    let opts = SqliteConnectOptions::new()
        .filename(dir.join("otto.db"))
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(30));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .expect("connect sqlite");
    otto_state::migrator()
        .run(&pool)
        .await
        .expect("run migrations");
    pool.into()
}

struct Daemon {
    base: String,
    human: String,
    http: reqwest::Client,
    pool: DbPool,
    ctx: ServerCtx,
    tmp: tempfile::TempDir,
}

impl Daemon {
    async fn send(
        &self,
        method: &str,
        token: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut req = self
            .http
            .request(m, format!("{}/api/v1{path}", self.base))
            .bearer_auth(token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// An agent session of alice in ws1 with `meta`, and its managed token.
    async fn agent_session(&self, meta: Value) -> String {
        let s = SessionsRepo::new(self.pool.clone())
            .create(NewSession {
                workspace_id: "ws1".into(),
                kind: otto_core::domain::SessionKind::Agent,
                provider: "claude".into(),
                title: "Agent".into(),
                cwd: self.tmp.path().to_string_lossy().to_string(),
                provider_session_id: None,
                connection_id: None,
                created_by: "alice".into(),
                meta,
            })
            .await
            .unwrap();
        AuthRepo::new(self.pool.clone())
            .issue_session_api_token(&"alice".to_string(), &s.id)
            .await
            .unwrap()
            .0
    }

    async fn invoke(&self, token: &str, tool: &str, args: Value) -> Value {
        let (st, body) = self
            .send(
                "POST",
                token,
                "/mcp/otto-tools/invoke",
                Some(json!({"tool": format!("otto.{tool}"), "arguments": args})),
            )
            .await;
        assert_eq!(st, 200, "invoke {tool}: {body}");
        body
    }

    async fn teams(&self, token: &str) -> Value {
        let (st, body) = self
            .send(
                "GET",
                token,
                "/workspaces/ws1/integrations/slack/teams",
                None,
            )
            .await;
        assert_eq!(st, 200, "{body}");
        body
    }
}

/// The same loopback Slack surface for the governance read and the
/// executor. No post method is registered here.
struct SlackFixture(String);
#[async_trait::async_trait]
impl otto_channels::improve_notify::OutboundAdapterFactory for SlackFixture {
    fn slack_api_base(&self) -> String {
        self.0.clone()
    }

    async fn adapter(
        &self,
        _: &otto_core::domain::Integration,
    ) -> Option<std::sync::Arc<dyn otto_channels::adapter::Adapter>> {
        None
    }
}

async fn boot() -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let pool = file_pool(tmp.path()).await;
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES ('alice', 'alice', 'x', 'alice', 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('ws1', 'ws', '/tmp', '{}', 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'alice', 'admin')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (human, _) = AuthRepo::new(pool.clone())
        .issue_api_token(&"alice".to_string(), Some("ui"))
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let mock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    ctx.outbound = std::sync::Arc::new(SlackFixture(format!(
        "http://{}",
        mock.local_addr().unwrap()
    )));
    let listing = || async {
        axum::Json(
            json!({"ok":true,"channels":[{"id":"C00000001","name":"daily","is_channel":true}]}),
        )
    };
    let slack = axum::Router::new()
        .route("/users.conversations", axum::routing::post(listing))
        .route("/conversations.list", axum::routing::post(listing))
        .route(
            "/conversations.members",
            axum::routing::post(|| async {
                axum::Json(
                    json!({"ok":true,"members":["U1","U7"],"response_metadata":{"next_cursor":""}}),
                )
            }),
        );
    tokio::spawn(async move {
        axum::serve(mock, slack).await.unwrap();
    });
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx.clone(), api_extras, root_extras);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let d = Daemon {
        base,
        human,
        http: reqwest::Client::new(),
        pool,
        ctx,
        tmp,
    };
    // Two connected Slack teams for alice, as `POST /integrations/slack/me`
    // leaves them (that route needs a live `auth.test`).
    let index = json!([
        {"team_id": "T1", "team": "Acme", "url": "https://acme.slack.com/", "user_id": "U1", "user": "alice", "added_at": ""},
        {"team_id": "T2", "team": "Globex", "url": "https://globex.slack.com/", "user_id": "U7", "user": "alice", "added_at": ""}
    ]);
    d.ctx
        .secrets
        .put("slack-user-alice", &index.to_string())
        .unwrap();
    for t in ["T1", "T2"] {
        d.ctx
            .secrets
            .put(&format!("slack-user-alice-{t}"), &format!("xoxp-{t}"))
            .unwrap();
    }
    let (st, body) = d
        .send(
            "PATCH",
            &d.human.clone(),
            "/mcp/otto-server",
            Some(json!({"enabled": true, "tools": ["slack_my_workspaces", "slack_post_message", "slack_upload_file"]})),
        )
        .await;
    assert_eq!(st, 200, "enable tools: {body}");
    d
}

fn team_ids(v: &Value) -> Vec<String> {
    v["teams"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t["team_id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The person manages their tokens; no agent credential can, and nothing
/// returned carries a token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_person_manages_their_slack_tokens() {
    let d = boot().await;
    let (st, list) = d
        .send("GET", &d.human, "/integrations/slack/me", None)
        .await;
    assert_eq!(st, 200, "{list}");
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert!(!list.to_string().contains("xoxp"), "{list}");
    assert!(list[0]["missing_scopes"].is_array());

    let agent = d.agent_session(json!({})).await;
    for (m, path, body) in [
        (
            "POST",
            "/integrations/slack/me",
            Some(json!({"token": "xoxp-evil"})),
        ),
        (
            "PUT",
            "/integrations/slack/me/T1",
            Some(json!({"token": "xoxp-evil"})),
        ),
        ("DELETE", "/integrations/slack/me/T1", None),
        ("POST", "/integrations/slack/me/T1/test", None),
    ] {
        let (st, body) = d.send(m, &agent, path, body).await;
        assert_eq!(st, 403, "{m} {path} by an agent: {body}");
    }
    // A bot token is refused before Slack is asked.
    let (st, _) = d
        .send(
            "POST",
            &d.human,
            "/integrations/slack/me",
            Some(json!({"token": "xoxb-1"})),
        )
        .await;
    assert_eq!(st, 400);
    let (st, _) = d
        .send("DELETE", &d.human, "/integrations/slack/me/T2", None)
        .await;
    assert_eq!(st, 204);
    assert!(d.ctx.secrets.get("slack-user-alice-T2").unwrap().is_none());
}

/// A person and a session they run act in every team; a personal agent in
/// none until its owner allows specific teams — set only by the owner, from
/// a person's credential.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_personal_agent_acts_as_its_owner_only_where_allowed() {
    let d = boot().await;
    assert_eq!(team_ids(&d.teams(&d.human).await), ["T1", "T2"]);
    let terminal = d.agent_session(json!({})).await;
    assert_eq!(team_ids(&d.teams(&terminal).await), ["T1", "T2"]);

    let repo = PersonalAgentsRepo::new(d.pool.clone());
    let mut new = NewPersonalAgent::defaults("ws1".into(), "Digest".into());
    new.created_by = Some("alice".into());
    let agent = repo.create(new).await.unwrap().id;
    let agent_tok = d.agent_session(json!({"personal_agent": agent})).await;
    let t = d.teams(&agent_tok).await;
    assert_eq!(team_ids(&t), Vec::<String>::new());
    assert_eq!(t["as_me_restricted"], true);

    let grant = format!("/personal-agents/{agent}/slack-as-me");
    // The agent cannot grant itself.
    let (st, _) = d
        .send("PUT", &agent_tok, &grant, Some(json!({"teams": ["T1"]})))
        .await;
    assert_eq!(st, 403);
    // Only the owner's own connected teams.
    let (st, _) = d
        .send("PUT", &d.human, &grant, Some(json!({"teams": ["T9"]})))
        .await;
    assert_eq!(st, 400);
    let (st, body) = d
        .send(
            "PUT",
            &d.human,
            &grant,
            Some(json!({"teams": ["T2", "T2"]})),
        )
        .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["teams"], json!(["T2"]));
    assert_eq!(body["is_owner"], true);
    assert_eq!(body["available"].as_array().unwrap().len(), 2);
    assert_eq!(team_ids(&d.teams(&agent_tok).await), ["T2"]);

    // Through the governed tool, bound to the agent's own session.
    let env = d
        .invoke(
            &agent_tok,
            "slack_my_workspaces",
            json!({"workspace_id": "ws1"}),
        )
        .await;
    assert_eq!(env["executed"], true, "{env}");
    assert_eq!(team_ids(&env["content"]), ["T2"], "{env}");
}

/// A post as the person is approval-gated, and the card says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn posting_as_the_person_waits_for_an_approval() {
    let d = boot().await;
    let terminal = d.agent_session(json!({})).await;
    let env = d
        .invoke(
            &terminal,
            "slack_post_message",
            json!({"workspace_id": "ws1", "as": "user", "team": "Acme",
                   "channel": "#daily", "text": "Today: 3 PRs to review"}),
        )
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    assert_eq!(env["executed"], false, "{env}");
    let (_, pending) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    let card = pending.to_string();
    assert!(
        card.contains("AS YOU")
            && card.contains("Today: 3 PRs")
            && card.contains("Posts as your connected Slack account.")
            && card.contains("Channel membership at review: 2."),
        "{card}"
    );
}

/// An agent's own token never writes AS THE PERSON over REST — post, react
/// and mark are refused before Slack is asked, naming the governed tool. As
/// the bot it reaches the bot path as before (here: no bot token, 400).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_token_cannot_write_as_the_person_over_rest() {
    let d = boot().await;
    let terminal = d.agent_session(json!({})).await;
    let base = "/workspaces/ws1/integrations/slack";
    for (path, body, tool) in [
        (
            "messages",
            json!({"as": "user", "team": "T1", "channel": "C0123ABCD", "text": "hi"}),
            "otto.slack_post_message",
        ),
        (
            "messages",
            json!({"as": "me", "team": "T1", "channel": "C0123ABCD", "text": "hi"}),
            "otto.slack_post_message",
        ),
        (
            "reactions",
            json!({"as": "user", "team": "T1", "channel": "C0123ABCD",
                   "ts": "1730800000.000200", "name": "eyes"}),
            "otto.slack_react",
        ),
        (
            "mark",
            json!({"team": "T1", "channel": "C0123ABCD", "ts": "1730800000.000200"}),
            "otto.slack_mark_unread",
        ),
    ] {
        let (st, resp) = d
            .send(
                "POST",
                &terminal,
                &format!("{base}/{path}"),
                Some(body.clone()),
            )
            .await;
        assert_eq!(st, 403, "{path} {body}: {resp}");
        assert!(
            resp["message"].as_str().unwrap_or_default().contains(tool),
            "{resp}"
        );
    }
    let (st, resp) = d
        .send(
            "POST",
            &terminal,
            &format!("{base}/messages"),
            Some(json!({"channel": "C0123ABCD", "text": "hi"})),
        )
        .await;
    assert_eq!(st, 400, "as the bot: {resp}");
    assert!(
        resp["message"]
            .as_str()
            .unwrap_or_default()
            .contains("bot token"),
        "{resp}"
    );
}

/// The approved governed post replays AS THE PERSON (every team), so the
/// requesting personal agent's own grant is checked BEFORE the card is
/// filed: a team it was not allowed, or none named, is refused outright.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_governed_post_as_the_person_honours_the_agents_team_grant() {
    let d = boot().await;
    let repo = PersonalAgentsRepo::new(d.pool.clone());
    let mut new = NewPersonalAgent::defaults("ws1".into(), "Digest".into());
    new.created_by = Some("alice".into());
    let agent = repo.create(new).await.unwrap().id;
    let mut cfg = repo.autonomy(&agent).await.unwrap();
    cfg.slack_as_me_teams = vec!["T2".into()];
    repo.save_autonomy(&agent, &cfg).await.unwrap();
    let agent_tok = d.agent_session(json!({"personal_agent": agent})).await;
    let post = |team: Option<&str>| {
        let mut a = json!({"workspace_id": "ws1", "as": "user", "channel": "#daily",
                           "text": "Today: 3 PRs to review"});
        if let Some(t) = team {
            a["team"] = json!(t);
        }
        a
    };
    for team in [Some("Acme"), Some("T1"), None] {
        let upload =
            json!({"workspace_id":"ws1", "team":team, "channel":"D00000001", "path":"report.pdf"});
        let refused = d.invoke(&agent_tok, "slack_upload_file", upload).await;
        assert_eq!(refused["decision"], "denied", "{refused}");
        let env = d.invoke(&agent_tok, "slack_post_message", post(team)).await;
        assert_eq!(env["decision"], "denied", "{team:?}: {env}");
        assert_eq!(env["executed"], false, "{env}");
    }
    let (_, pending) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    assert_eq!(pending.as_array().map(Vec::len), Some(0), "{pending}");

    let env = d
        .invoke(&agent_tok, "slack_post_message", post(Some("Globex")))
        .await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (_, pending) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    let card = pending.to_string();
    assert!(
        card.contains("Globex") && card.contains("#daily") && card.contains("Today: 3 PRs"),
        "{card}"
    );
}

/// A Threads session is not in the PTY sessions table. A rule scoped to it
/// covers only its own Slack bot requests. An invalid thread timestamp stops
/// the request before credential resolution even if every gate regresses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_rule_covers_its_bot_posts_but_never_personal_posts() {
    let d = boot().await;
    let sessions = otto_state::AgentRuntimeRepo::new(d.pool.clone());
    let thread = otto_core::new_id();
    sessions
        .create(otto_state::NewRuntimeSession {
            id: thread.clone(),
            workspace_id: "ws1".into(),
            provider: otto_core::agent_runtime::RuntimeProvider::Codex,
            title: "Daily updates".into(),
            cwd: d.tmp.path().to_string_lossy().into_owned(),
            model: None,
            access_mode: Default::default(),
            created_by: "alice".into(),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();
    let (token, _) = AuthRepo::new(d.pool.clone())
        .issue_session_api_token(&"alice".into(), &thread)
        .await
        .unwrap();
    let other = d.agent_session(json!({})).await;
    let (st, rule) = d
        .send(
            "POST",
            &d.human,
            "/mcp/auto-approve",
            Some(json!({
                "scope":"session", "session_id":thread,
                "target_kind":"tool", "target":"otto.slack_post_message"
            })),
        )
        .await;
    assert_eq!(st, 201, "{rule}");
    assert_eq!(rule["session_title"], "Daily updates");
    assert_eq!(rule["session_id"], thread);
    // A read-only policy check must account for the selected thread,
    // without borrowing the rule for another call or for a personal post.
    for (session, sender, decision) in [
        (Some(thread.as_str()), "bot", "matched"),
        (None, "bot", "ask"),
        (Some(thread.as_str()), "user", "mandatory"),
        (Some("missing"), "bot", "unavailable"),
    ] {
        let (st, answer) = d.send(
            "POST",
            &d.human,
            "/mcp/auto-approve/slack-preview",
            Some(json!({
                "tool":"otto.slack_post_message", "session_id":session,
                "arguments":{"workspace_id":"ws1","channel":"C00000001","as":sender,"team":"Acme"}
            })),
        ).await;
        assert_eq!(st, 200, "{answer}");
        assert_eq!(answer["decision"], decision, "{answer}");
    }
    let (_, catalog) = d.send("GET", &d.human, "/mcp/auto-approve", None).await;
    let tool = |name: &str| {
        catalog["categories"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|group| group["tools"].as_array().unwrap())
            .find(|t| t["name"] == name)
            .unwrap()
    };
    assert_eq!(tool("otto.slack_post_message")["person_only"], false);
    assert_eq!(tool("otto.slack_mark_unread")["person_only"], true);
    assert_eq!(tool("otto.vault_write")["workspace_eligible"], false);
    assert_eq!(tool("otto.create_pr")["workspace_eligible"], true);
    d.ctx.secrets.put("chan-bot-ws1-slack", "fixture").unwrap();
    for (credential, identity, expected) in [
        (&token, "bot", "error"),
        (&other, "bot", "pending_approval"),
        (&token, "user", "pending_approval"),
        (&token, "me", "pending_approval"),
    ] {
        let (st, response) = d
            .send(
                "POST",
                credential,
                "/mcp/otto-tools/invoke",
                Some(json!({
                    "tool":"otto.slack_post_message",
                    "arguments":{"workspace_id":"ws1", "channel":"#daily", "text":"fixture",
                                 "as":identity, "team":"Acme", "thread_ts":"invalid"}
                })),
            )
            .await;
        assert_eq!(st, 200, "{response}");
        assert_eq!(response["decision"], expected, "{identity} {response}");
        if expected == "error" {
            assert_eq!(response["auto_approved_by"]["id"], rule["id"]);
            assert!(
                response["content"]["error"]
                    .as_str()
                    .unwrap()
                    .contains("thread_ts"),
                "{response}"
            );
        } else {
            assert_eq!(response["executed"], false, "{response}");
        }
    }
    let (_, pending) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    let cards = pending.as_array().unwrap();
    assert_eq!(cards.len(), 3, "{pending}");
    for card in cards {
        if card["requested_by_session_id"] == thread {
            assert_eq!(card["risk_label"], "sensitive", "{card}");
            assert!(card["detail"].as_str().unwrap().contains("as you in Slack"));
        } else {
            assert_eq!(card["risk_label"], "dangerous", "{card}");
            assert!(card["detail"]
                .as_str()
                .unwrap()
                .contains("Posts as the workspace bot."));
        }
    }
    sessions.delete(&thread).await.unwrap();
    let (_, list) = d.send("GET", &d.human, "/mcp/auto-approve", None).await;
    assert_eq!(list["rules"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_cannot_follow_the_default_to_another_slack_workspace() {
    let d = boot().await;
    let agent = d.agent_session(json!({})).await;
    let defaults = otto_state::SlackAsMeDefaultsRepo::new(d.pool.clone());
    // A bad timestamp stops the self-call before transport even if the
    // approval fence regresses and a call unexpectedly reaches execution.
    let args = json!({"workspace_id":"ws1","as":"user","channel":"#daily","text":"hello","thread_ts":"invalid"});
    let mut cards = vec![];
    for team in ["T1", "T2", "T1"] {
        defaults
            .set("alice", Some("ws1"), Some(team))
            .await
            .unwrap();
        let call = d.invoke(&agent, "slack_post_message", args.clone()).await;
        assert_eq!(call["decision"], "pending_approval", "{call}");
        assert_eq!(call["executed"], false);
        cards.push(call["approval_id"].as_str().unwrap().to_owned());
    }
    assert_ne!(cards[0], cards[1]);
    assert_eq!(cards[0], cards[2]);
    let (_, pending) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    for (id, team) in cards.iter().zip(["T1", "T2"]) {
        let card = pending
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id.as_str())
            .unwrap();
        assert!(card["detail"].as_str().unwrap().contains(team));
        let bound: Value =
            serde_json::from_str(card["args_redacted_json"].as_str().unwrap()).unwrap();
        assert_eq!(bound["team"], team);
    }
    defaults
        .set("alice", Some("ws1"), Some("T2"))
        .await
        .unwrap();
    let (st, answer) = d
        .send(
            "POST",
            &d.human,
            &format!("/mcp/approvals/{}/decide", cards[0]),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(st, 200, "{answer}");
    let retry = d.invoke(&agent, "slack_post_message", args.clone()).await;
    assert_eq!(retry["decision"], "pending_approval", "{retry}");
    assert_eq!(retry["approval_id"], cards[1]);
    assert_eq!(retry["executed"], false);
    defaults
        .set("alice", Some("ws1"), Some("T1"))
        .await
        .unwrap();
    let original = d.invoke(&agent, "slack_post_message", args).await;
    assert_eq!(original["decision"], "error", "{original}");
    assert!(original["content"]["error"]
        .as_str()
        .unwrap()
        .contains("thread_ts"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slack_preview_uses_the_rule_gate_without_writing_approvals_or_messages() {
    let d = boot().await;
    let route = "/mcp/auto-approve/slack-preview";
    let agent = d.agent_session(json!({})).await;
    let post = |channel: &str| json!({"tool":"otto.slack_post_message","arguments":{"workspace_id":"ws1","channel":channel}});
    let new_rule = |args: Value| json!({"target":"slack_post_message","target_kind":"tool","scope":"workspace","workspace_id":"ws1","args_match":args});
    let (st, rule) = d
        .send(
            "POST",
            &d.human,
            "/mcp/auto-approve",
            Some(new_rule(json!({"channel":"#daily","as":"bot"}))),
        )
        .await;
    assert_eq!(st, 201, "{rule}");
    let (st, miss) = d
        .send("POST", &d.human, route, Some(post("C00000001")))
        .await;
    assert_eq!(st, 200, "{miss}");
    assert_eq!(miss["decision"], "ask", "{miss}");
    assert!(miss["reason"].as_str().unwrap().contains("omitted"));
    assert!(miss["reason"].as_str().unwrap().contains("channel"));
    assert_eq!(miss["bot_channel_id"], "C00000001");
    let (st, rule) = d
        .send(
            "POST",
            &d.human,
            "/mcp/auto-approve",
            Some(new_rule(json!({"slack_bot_channel_id":"C00000001"}))),
        )
        .await;
    assert_eq!(st, 201, "{rule}");
    let (st, _) = d.send("POST", &agent, route, Some(post("C00000001"))).await;
    assert_eq!(st, 403);
    for (channel, as_, decision) in [
        ("C00000001", "bot", "matched"),
        ("C00000002", "bot", "ask"),
        ("C00000001", "user", "mandatory"),
        ("C00000001", "me", "mandatory"),
    ] {
        let mut preview = post(channel);
        preview["arguments"]["as"] = json!(as_);
        let (st, reply) = d.send("POST", &d.human, route, Some(preview)).await;
        assert_eq!(st, 200, "{reply}");
        assert_eq!(reply["decision"], decision, "{reply}");
        if decision == "matched" {
            assert_eq!(reply["rule_id"], rule["id"]);
        }
    }
    let (_, pending) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    assert_eq!(pending, json!([]));
    let (_, audit) = d.send("GET", &d.human, "/mcp/audit", None).await;
    assert_eq!(audit, json!([]));
    // Invalid timestamp stops execution before posting.
    d.ctx.secrets.put("chan-bot-ws1-slack", "fixture").unwrap();
    let args =
        json!({"workspace_id":"ws1","channel":"C00000001","text":"fixture","thread_ts":"invalid"});
    let env = d.invoke(&agent, "slack_post_message", args).await;
    assert_eq!(env["auto_approved_by"]["id"], rule["id"], "{env}");
    let path = format!(
        "/mcp/audit?tool=otto.slack_post_message&rule_id={}",
        rule["id"].as_str().unwrap()
    );
    let (_, audit) = d.send("GET", &d.human, &path, None).await;
    assert_eq!(audit.as_array().unwrap().len(), 1, "{audit}");
    let (_, other) = d
        .send("GET", &d.human, "/mcp/audit?rule_id=unknown", None)
        .await;
    assert_eq!(other, json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn personal_channel_grant_is_exact_and_shared_by_preview_and_execution() {
    let d = boot().await;
    let agent = d.agent_session(json!({})).await;
    let path = "/mcp/auto-approve";
    let tool = "slack_post_message";
    let args = json!({"workspace_id":"ws1","team":"Acme","channel":"C00000001","as":"user","text":"example","thread_ts":"invalid"});
    let preview = |args: &Value| {
        d.send(
            "POST",
            &d.human,
            "/mcp/auto-approve/slack-preview",
            Some(json!({"tool":tool,"arguments":args})),
        )
    };
    // Reproduce a global Slack toggle and an enabled Channels category.
    // Neither is a grant to act under the connected user identity.
    for (kind, target) in [("tool", tool), ("category", "Channels")] {
        let (status, saved) = d
            .send(
                "POST",
                &d.human,
                path,
                Some(json!({"target_kind":kind,"target":target,"scope":"global"})),
            )
            .await;
        assert_eq!(status, 201, "{saved}");
    }
    let (_, before) = preview(&args).await;
    assert_eq!(before["decision"], "mandatory", "{before}");
    let filter = json!({"team":"T1","slack_member_id":"U1","channel":"C00000001"});
    assert_eq!(before["personal_target"], filter);
    let rule = json!({"target_kind":"tool","target":tool,"scope":"workspace","workspace_id":"ws1","args_match":filter});
    assert_eq!(
        d.send("POST", &agent, path, Some(rule.clone())).await.0,
        403
    );
    let mut wrong = rule.clone();
    wrong["args_match"]["slack_member_id"] = json!("U7");
    assert_eq!(d.send("POST", &d.human, path, Some(wrong)).await.0, 403);
    let (status, saved) = d.send("POST", &d.human, path, Some(rule)).await;
    assert_eq!(status, 201, "{saved}");
    for (key, value) in [
        ("as", "me"),
        ("as", "user"),
        ("channel", " C00000001 "),
        ("channel", "C00000002"),
        ("team", "T2"),
        ("channel", "D00000001"),
    ] {
        let mut input = args.clone();
        input[key] = json!(value);
        let (_, simulated) = preview(&input).await;
        let env = d.invoke(&agent, tool, input).await;
        if key == "as" || value.trim() == "C00000001" {
            assert_eq!(simulated["rule_id"], saved["id"], "{simulated}");
            assert_eq!(env["auto_approved_by"]["id"], saved["id"], "{env}");
            // Stop before transport in the real self-call.
            assert!(
                env["content"]["error"]
                    .as_str()
                    .unwrap()
                    .contains("thread_ts"),
                "{env}"
            );
        } else {
            assert_eq!(simulated["decision"], "mandatory", "{simulated}");
            assert_eq!(env["decision"], "pending_approval", "{env}");
        }
    }
    let mut forged = args.clone();
    forged["slack_member_id"] = json!("U1");
    assert_eq!(preview(&forged).await.0, 400);
    assert!(d.invoke(&agent, tool, forged).await["auto_approved_by"].is_null());
    let url = format!("{path}/{}", saved["id"].as_str().unwrap());
    assert_eq!(
        d.send("PATCH", &d.human, &url, Some(json!({"enabled":false})))
            .await
            .0,
        200
    );
    assert_eq!(
        d.invoke(&agent, tool, args).await["decision"],
        "pending_approval"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slack_upload_file_approval_is_bound_to_file_content_and_recipient() {
    let d = boot().await;
    let agent = d.agent_session(json!({})).await;
    let folder = d.tmp.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    sqlx::query("UPDATE workspaces SET root_path=? WHERE id='ws1'")
        .bind(folder.to_str().unwrap())
        .execute(&d.pool)
        .await
        .unwrap();
    let file = folder.join("report.pdf");
    std::fs::write(&file, b"original payload").unwrap();
    let tool = "slack_upload_file";
    let args = json!({"workspace_id":"ws1","channel":"D00000001","path":"report.pdf","team":"T1","initial_comment":"Review"});
    let (st, _) = d
        .send(
            "POST",
            &agent,
            "/workspaces/ws1/integrations/slack/files",
            Some(args.clone()),
        )
        .await;
    assert_eq!(st, 403);
    let first = d.invoke(&agent, tool, args.clone()).await;
    assert_eq!(first["decision"], "pending_approval", "{first}");
    assert_eq!(
        d.invoke(&agent, tool, args.clone()).await["approval_id"],
        first["approval_id"]
    );
    let (_, cards) = d
        .send("GET", &d.human, "/mcp/approvals?status=pending", None)
        .await;
    let card = &cards[0];
    assert_eq!(card["risk_label"], "sensitive", "{card}");
    let detail = card["detail"].as_str().unwrap();
    for s in ["report.pdf", "16 bytes", "D00000001", "T1", "Review"] {
        assert!(detail.contains(s), "{detail}");
    }
    assert!(!cards.to_string().contains("original payload"));
    let mut other = args.clone();
    other["channel"] = json!("D00000002");
    let changed = d.invoke(&agent, tool, other).await;
    assert_eq!(changed["decision"], "pending_approval", "{changed}");
    assert_ne!(changed["approval_id"], first["approval_id"]);
    let (st, _) = d
        .send(
            "POST",
            &d.human,
            &format!(
                "/mcp/approvals/{}/decide",
                first["approval_id"].as_str().unwrap()
            ),
            Some(json!({"approved":true})),
        )
        .await;
    assert_eq!(st, 200);
    std::fs::write(&file, b"replaced payload").unwrap();
    let retry = d.invoke(&agent, tool, args.clone()).await;
    assert_eq!(retry["decision"], "pending_approval", "{retry}");
    assert_ne!(retry["approval_id"], first["approval_id"]);
    std::fs::write(folder.join(".env"), "dummy").unwrap();
    for path in [".env", "../otto.db", "missing.pdf"] {
        let mut bad = args.clone();
        bad["path"] = json!(path);
        let denied = d.invoke(&agent, tool, bad).await;
        assert_eq!(denied["executed"], false, "{denied}");
        assert!(denied["approval_id"].is_null(), "{denied}");
    }
}
