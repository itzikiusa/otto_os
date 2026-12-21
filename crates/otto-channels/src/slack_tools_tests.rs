//! Route tests: the real channels router (with the Slack routes) served on
//! loopback, against the mock Slack of `slack_api_tests`, with an in-memory
//! secret store and an allow-all role checker.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use otto_core::auth::{AuthContext, AuthUser, BoxFuture, RoleChecker};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::secrets::SecretStore;
use otto_state::{IntegrationsRepo, WorkspacesRepo};
use serde_json::{json, Value};

use crate::slack_api::tests::mock;
use crate::slack_user_tokens::AsMe;

#[derive(Default)]
struct MemSecrets(Mutex<HashMap<String, String>>);
impl SecretStore for MemSecrets {
    fn put(&self, k: &str, v: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().insert(k.into(), v.into());
        Ok(())
    }
    fn get(&self, k: &str) -> otto_core::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(k).cloned())
    }
    fn delete(&self, k: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().remove(k);
        Ok(())
    }
}

struct AllowAll;
impl RoleChecker for AllowAll {
    fn check<'a>(
        &'a self,
        _u: &'a User,
        _w: &'a otto_core::Id,
        _m: WorkspaceRole,
    ) -> BoxFuture<'a, otto_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone)]
struct Ctx {
    integrations: IntegrationsRepo,
    workspaces: WorkspacesRepo,
    secrets: Arc<dyn SecretStore>,
    roles: Arc<dyn RoleChecker>,
    base: String,
    as_me: AsMe,
}

impl crate::http::ChannelsCtx for Ctx {
    fn integrations(&self) -> &IntegrationsRepo {
        &self.integrations
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
    fn slack_as_me<'a>(&'a self, _a: &'a AuthContext) -> BoxFuture<'a, otto_core::Result<AsMe>> {
        let v = self.as_me.clone();
        Box::pin(async move { Ok(v) })
    }
    fn slack_api_base(&self) -> String {
        self.base.clone()
    }
}

fn user(id: &str) -> User {
    User {
        id: id.into(),
        username: id.into(),
        display_name: id.into(),
        is_root: false,
        disabled: false,
        created_at: chrono::Utc::now(),
    }
}

/// The router served as Otto user `uid`; returns its `/api/v1` base and the
/// shared secret store.
async fn serve(slack_base: &str, uid: &str, as_me: AsMe, secrets: Arc<dyn SecretStore>) -> String {
    let dir = std::env::temp_dir().join(format!("otto-slack-tools-{}", otto_core::new_id()));
    // Removed when the test runtime drops the server task that owns it.
    let guard = TempDirGuard(dir.clone());
    let pool = otto_state::open(&dir.join("otto.db")).await.unwrap();
    let ctx = Ctx {
        integrations: IntegrationsRepo::new(pool.clone()),
        workspaces: WorkspacesRepo::new(pool),
        secrets,
        roles: Arc::new(AllowAll),
        base: slack_base.to_string(),
        as_me,
    };
    let u = user(uid);
    let app = crate::http::router(Arc::new(ctx))
        .layer(axum::Extension(AuthContext::automation(&u, "test")))
        .layer(axum::Extension(AuthUser(u)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _guard = guard;
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

/// Deletes the per-test data dir on drop so runs don't leak
/// `otto-slack-tools-*` folders into `$TMPDIR`.
struct TempDirGuard(std::path::PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn auth_test(team_id: &str, team: &str) -> Value {
    json!({"ok": true, "user_id": "U1", "user": "dana", "team": team,
        "team_id": team_id, "url": format!("https://{}.slack.com/", team.to_lowercase())})
}

async fn send(method: reqwest::Method, url: String, body: Option<Value>) -> (u16, Value) {
    let c = reqwest::Client::new();
    let mut r = c.request(method, url);
    if let Some(b) = body {
        r = r.json(&b);
    }
    let resp = r.send().await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_person_connects_teams_and_a_duplicate_team_is_refused() {
    let (slack, _) = mock::serve(vec![("auth.test", auth_test("T1", "Acme"))], "search:read").await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let api = serve(&slack, "u1", AsMe::All, secrets.clone()).await;
    let me = format!("{api}/integrations/slack/me");

    let (st, body) = send(
        reqwest::Method::POST,
        me.clone(),
        Some(json!({"token": "xoxb-bot"})),
    )
    .await;
    assert_eq!(st, 400, "{body}");
    let (st, body) = send(
        reqwest::Method::POST,
        me.clone(),
        Some(json!({"token": "xoxp-1"})),
    )
    .await;
    assert_eq!(st, 201, "{body}");
    assert_eq!(body["team_id"], "T1");
    assert!(body["missing_scopes"]
        .as_array()
        .unwrap()
        .contains(&json!("im:history")));
    assert!(body.get("token").is_none());
    // Stored per Otto user + team; the index holds no token.
    assert_eq!(
        secrets.get("slack-user-u1-T1").unwrap().as_deref(),
        Some("xoxp-1")
    );
    assert!(!secrets
        .get("slack-user-u1")
        .unwrap()
        .unwrap()
        .contains("xoxp"));

    let (st, _) = send(
        reqwest::Method::POST,
        me.clone(),
        Some(json!({"token": "xoxp-2"})),
    )
    .await;
    assert_eq!(st, 409);
    let (st, _) = send(
        reqwest::Method::PUT,
        format!("{me}/T1"),
        Some(json!({"token": "xoxp-2"})),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(
        secrets.get("slack-user-u1-T1").unwrap().as_deref(),
        Some("xoxp-2")
    );
    // A replace with another team's token is refused.
    let (st, _) = send(
        reqwest::Method::PUT,
        format!("{me}/T9"),
        Some(json!({"token": "xoxp-3"})),
    )
    .await;
    assert_eq!(st, 400);
    let (st, body) = send(reqwest::Method::POST, format!("{me}/T1/test"), None).await;
    assert_eq!((st, body["ok"].clone()), (200, json!(true)), "{body}");
    let (_, list) = send(reqwest::Method::GET, me.clone(), None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (st, _) = send(reqwest::Method::DELETE, format!("{me}/T1"), None).await;
    assert_eq!(st, 204);
    assert!(secrets.get("slack-user-u1-T1").unwrap().is_none());
}

#[tokio::test]
async fn as_me_posts_with_the_callers_own_team_token_and_marks_unread() {
    let (slack, calls) = mock::serve(
        vec![
            ("users.list", json!({"ok": true, "members": []})),
            (
                "chat.postMessage",
                json!({"ok": true, "channel": "C9", "ts": "1730800000.000200"}),
            ),
            (
                "chat.getPermalink",
                json!({"ok": true, "permalink": "https://p"}),
            ),
            ("conversations.mark", json!({"ok": true})),
        ],
        "",
    )
    .await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    for t in ["T1", "T2"] {
        secrets
            .put(&format!("slack-user-u1-{t}"), &format!("xoxp-{t}"))
            .unwrap();
    }
    let index = json!([
        {"team_id": "T1", "team": "Acme", "url": "https://acme.slack.com/", "user_id": "U1", "user": "dana", "added_at": ""},
        {"team_id": "T2", "team": "Globex", "url": "https://globex.slack.com/", "user_id": "U5", "user": "dana", "added_at": ""}
    ]);
    secrets.put("slack-user-u1", &index.to_string()).unwrap();
    let api = serve(&slack, "u1", AsMe::All, secrets.clone()).await;
    let url = format!("{api}/workspaces/ws1/integrations/slack/messages");

    // Two teams connected: `team` is required, and the error lists them.
    let (st, body) = send(
        reqwest::Method::POST,
        url.clone(),
        Some(json!({"as": "user", "channel": "C0123ABCD", "text": "hi"})),
    )
    .await;
    assert_eq!(st, 400);
    assert!(
        body["message"].as_str().unwrap().contains("Globex (T2)"),
        "{body}"
    );

    let (st, body) = send(
        reqwest::Method::POST,
        url,
        Some(json!({"as": "user", "team": "globex", "channel": "C0123ABCD", "text": "Daily summary"})),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        (body["as"].clone(), body["team_id"].clone()),
        (json!("user"), json!("T2"))
    );
    let bearer = calls
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.0 == "chat.postMessage")
        .map(|c| c.2.clone())
        .unwrap();
    assert_eq!(bearer, "xoxp-T2");

    let (st, body) = send(
        reqwest::Method::POST,
        format!("{api}/workspaces/ws1/integrations/slack/mark"),
        Some(json!({"team": "T2", "channel": "C0123ABCD", "ts": "1730800000.000200"})),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["cursor"], "1730800000.000199");
    assert_eq!(
        mock::params(&calls, "conversations.mark")["ts"],
        "1730800000.000199"
    );
}

#[tokio::test]
async fn a_personal_agent_without_the_opt_in_cannot_act_as_the_person() {
    let (slack, calls) = mock::serve(vec![], "").await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    secrets.put("slack-user-u1-T1", "xoxp-T1").unwrap();
    secrets
        .put(
            "slack-user-u1",
            &json!([{"team_id": "T1", "team": "Acme", "url": "", "user_id": "U1", "user": "d", "added_at": ""}])
                .to_string(),
        )
        .unwrap();
    let api = serve(&slack, "u1", AsMe::Teams(vec![]), secrets).await;
    let (st, body) = send(
        reqwest::Method::GET,
        format!("{api}/workspaces/ws1/integrations/slack/search?query=deploy"),
        None,
    )
    .await;
    assert_eq!(st, 403, "{body}");
    assert!(body["message"].as_str().unwrap().contains("Can act as me"));
    // Its team listing is empty too, and Slack was never called.
    let (_, teams) = send(
        reqwest::Method::GET,
        format!("{api}/workspaces/ws1/integrations/slack/teams"),
        None,
    )
    .await;
    assert_eq!(teams["teams"], json!([]));
    assert_eq!(teams["as_me_restricted"], json!(true));
    assert!(mock::methods(&calls).is_empty());
}

#[tokio::test]
async fn bot_reads_need_the_workspace_bot_token_and_validate_input() {
    let (slack, calls) = mock::serve(
        vec![
            ("users.list", json!({"ok": true, "members": []})),
            (
                "conversations.history",
                json!({"ok": true, "messages": [{"ts": "1.000000", "text": "x"}]}),
            ),
        ],
        "",
    )
    .await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let api = serve(&slack, "u1", AsMe::All, secrets.clone()).await;
    let read = format!("{api}/workspaces/ws1/integrations/slack/messages?channel=C0123ABCD");
    let (st, body) = send(reqwest::Method::GET, read.clone(), None).await;
    assert_eq!(st, 400);
    assert!(body["message"].as_str().unwrap().contains("bot token"));
    secrets.put("chan-bot-ws1-slack", "xoxb-ws1").unwrap();
    let boundary = || (chrono::Utc::now() - chrono::Duration::hours(2)).timestamp_micros();
    let before = boundary();
    let (st, body) = send(reqwest::Method::GET, format!("{read}&oldest=2h"), None).await;
    let after = boundary();
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["as"], "bot");
    assert_eq!(body["messages"][0]["ts"], "1.000000");
    let params = mock::params(&calls, "conversations.history");
    let (seconds, fraction) = params["oldest"].split_once('.').unwrap();
    assert_eq!(fraction.len(), 6);
    let oldest = seconds.parse::<i64>().unwrap() * 1_000_000 + fraction.parse::<i64>().unwrap();
    assert!((before..=after).contains(&oldest));
    let (st, _) = send(reqwest::Method::GET, format!("{read}&thread_ts=abc"), None).await;
    assert_eq!(st, 400);
    let (st, _) = send(reqwest::Method::GET, format!("{read}&as=admin"), None).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn activity_pages_mentions_and_reports_a_partial_scan() {
    let (slack, calls) = mock::serve(
        vec![
            ("auth.test", auth_test("T1", "Acme")),
            ("users.list", json!({"ok":true,"members":[]})),
            (
                "search.messages",
                json!({"ok":true,"messages":{"paging":{"pages":4},"matches":[]}}),
            ),
        ],
        "search:read",
    )
    .await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let api = serve(&slack, "u1", AsMe::All, secrets).await;
    let (st, _) = send(
        reqwest::Method::POST,
        format!("{api}/integrations/slack/me"),
        Some(json!({"token":"xoxp-activity"})),
    )
    .await;
    assert_eq!(st, 201);
    let (st, body) = send(
        reqwest::Method::GET,
        format!("{api}/workspaces/ws1/integrations/slack/activity?team=T1&limit=300"),
        None,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["complete"], false);
    let pages: Vec<_> = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, params, _)| {
            method == "search.messages" && params["query"].contains("<@U1>")
        })
        .map(|(_, params, _)| params["page"].clone())
        .collect();
    assert_eq!(pages, ["1", "2", "3"]);
}

#[test]
fn digest_orders_numeric_seconds_and_deduplicates_channel_timestamp_pairs() {
    use crate::slack_api::Hit;
    let hit = |id: &str, ts: &str| Hit {
        channel_id: id.into(),
        channel_name: id.into(),
        kind: "im",
        ts: ts.into(),
        time: String::new(),
        user: None,
        user_name: None,
        text: String::new(),
        permalink: None,
        from_me: false,
    };
    let (_, direct) = super::build_digest(
        "0",
        "U1",
        vec![],
        vec![
            hit("A", "99"),
            hit("A", "100"),
            hit("B", "100"),
            hit("A", "100"),
        ],
        10,
    );
    assert_eq!(direct.len(), 3);
    assert_eq!(direct.last().unwrap().ts, "99");
}

#[test]
fn the_digest_keeps_only_recent_hits_and_flags_my_own() {
    use crate::slack_api::Hit;
    let hit = |ts: &str, user: &str| Hit {
        channel_id: "D1".into(),
        channel_name: "Grok".into(),
        kind: "im",
        ts: ts.into(),
        time: String::new(),
        user: Some(user.into()),
        user_name: None,
        text: String::new(),
        permalink: None,
        from_me: false,
    };
    let (m, d) = super::build_digest(
        "100.000000",
        "U1",
        vec![hit("50.000000", "U2"), hit("150.000000", "U2")],
        vec![
            hit("120.000000", "U1"),
            hit("130.000000", "U2"),
            hit("130.000000", "U2"),
        ],
        10,
    );
    assert_eq!(m.len(), 1);
    assert_eq!(d.len(), 2, "deduped");
    assert_eq!(d[0].ts, "130.000000", "newest first");
    assert!(d[1].from_me && !d[0].from_me);
}

/// With several teams connected, a send that names no team uses the person's
/// default: this workspace's override, else their global default — never a
/// team the credential may not act in, and a disconnected team's default is
/// dropped.
#[tokio::test]
async fn as_me_without_a_team_uses_the_workspace_then_global_default() {
    let (slack, calls) = mock::serve(
        vec![
            (
                "auth.test",
                json!({"ok":true,"user_id":"U1","team_id":"T1"}),
            ),
            ("users.list", json!({"ok": true, "members": []})),
            (
                "chat.postMessage",
                json!({"ok": true, "channel": "C9", "ts": "1730800000.000200"}),
            ),
            (
                "chat.getPermalink",
                json!({"ok": true, "permalink": "https://p"}),
            ),
        ],
        "",
    )
    .await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    for t in ["T1", "T2"] {
        secrets
            .put(&format!("slack-user-u1-{t}"), &format!("xoxp-{t}"))
            .unwrap();
    }
    let index = json!([
        {"team_id": "T1", "team": "Acme", "url": "https://acme.slack.com/", "user_id": "U1", "user": "dana", "added_at": ""},
        {"team_id": "T2", "team": "Globex", "url": "https://globex.slack.com/", "user_id": "U5", "user": "dana", "added_at": ""}
    ]);
    secrets.put("slack-user-u1", &index.to_string()).unwrap();
    let api = serve(&slack, "u1", AsMe::All, secrets.clone()).await;
    let last_bearer = || {
        calls
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|c| c.0 == "chat.postMessage")
            .map(|c| c.2.clone())
            .unwrap()
    };
    let post = |ws: &'static str| {
        let url = format!("{api}/workspaces/{ws}/integrations/slack/messages");
        async move {
            send(
                reqwest::Method::POST,
                url,
                Some(json!({"as": "user", "channel": "C0123ABCD", "text": "hi"})),
            )
            .await
        }
    };

    // An unknown team is refused as a default.
    let (st, _) = send(
        reqwest::Method::PUT,
        format!("{api}/integrations/slack/as-me-default"),
        Some(json!({"team_id": "T9"})),
    )
    .await;
    assert_eq!(st, 400);

    // Global default → used in every workspace.
    let (st, body) = send(
        reqwest::Method::PUT,
        format!("{api}/integrations/slack/as-me-default"),
        Some(json!({"team_id": "T1"})),
    )
    .await;
    assert_eq!((st, body["global"].clone()), (200, json!("T1")), "{body}");
    let (st, body) = post("ws1").await;
    assert_eq!((st, body["team_id"].clone()), (200, json!("T1")), "{body}");
    assert_eq!(last_bearer(), "xoxp-T1");

    // ws1 overrides it; ws2 still follows the global default.
    let (st, body) = send(
        reqwest::Method::PUT,
        format!("{api}/workspaces/ws1/integrations/slack/as-me-default"),
        Some(json!({"team_id": "T2"})),
    )
    .await;
    assert_eq!(
        (st, body["workspace"].clone(), body["effective"].clone()),
        (200, json!("T2"), json!("T2")),
        "{body}"
    );
    assert_eq!(post("ws1").await.1["team_id"], "T2");
    assert_eq!(last_bearer(), "xoxp-T2");
    assert_eq!(post("ws2").await.1["team_id"], "T1");

    // An explicit team still wins over any default.
    let (_, body) = send(
        reqwest::Method::POST,
        format!("{api}/workspaces/ws1/integrations/slack/messages"),
        Some(json!({"as": "user", "team": "acme", "channel": "C0123ABCD", "text": "hi"})),
    )
    .await;
    assert_eq!(body["team_id"], "T1");

    // A governed send pins the actual token's member and team. A token
    // replacement between approval and execution must stop before posting.
    for (team, member, expected) in [("T1", "U1", 200), ("T1", "U5", 403), ("T2", "U5", 403)] {
        calls.lock().unwrap().clear();
        let (st, body) = send(
            reqwest::Method::POST,
            format!("{api}/workspaces/ws1/integrations/slack/messages"),
            Some(json!({"as":"user","team":team,"slack_member_id":member,
                "channel":"C0123ABCD","text":"hello"})),
        )
        .await;
        assert_eq!(st, expected, "{body}");
        assert_eq!(
            mock::methods(&calls).contains(&"chat.postMessage".to_string()),
            expected == 200
        );
    }

    // Disconnecting T2 drops the ws1 override: ws1 falls back to global.
    let (st, _) = send(
        reqwest::Method::DELETE,
        format!("{api}/integrations/slack/me/T2"),
        None,
    )
    .await;
    assert_eq!(st, 204);
    let (_, body) = send(
        reqwest::Method::GET,
        format!("{api}/workspaces/ws1/integrations/slack/as-me-default"),
        None,
    )
    .await;
    assert_eq!(
        (body["workspace"].clone(), body["effective"].clone()),
        (Value::Null, json!("T1")),
        "{body}"
    );
}

/// A personal agent allowed only T2 never acts in T1, even when T1 is the
/// person's default: the default is ignored and the agent's own team is used.
#[tokio::test]
async fn a_default_never_widens_a_personal_agents_teams() {
    let (slack, calls) = mock::serve(
        vec![
            ("users.list", json!({"ok": true, "members": []})),
            (
                "chat.postMessage",
                json!({"ok": true, "channel": "C9", "ts": "1730800000.000200"}),
            ),
            (
                "chat.getPermalink",
                json!({"ok": true, "permalink": "https://p"}),
            ),
        ],
        "",
    )
    .await;
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    for t in ["T1", "T2"] {
        secrets
            .put(&format!("slack-user-u1-{t}"), &format!("xoxp-{t}"))
            .unwrap();
    }
    let index = json!([
        {"team_id": "T1", "team": "Acme", "url": "https://acme.slack.com/", "user_id": "U1", "user": "dana", "added_at": ""},
        {"team_id": "T2", "team": "Globex", "url": "https://globex.slack.com/", "user_id": "U5", "user": "dana", "added_at": ""}
    ]);
    secrets.put("slack-user-u1", &index.to_string()).unwrap();
    // The person's global default is T1 (set through this server: each
    // `serve` has its own DB).
    let agent = serve(
        &slack,
        "u1",
        AsMe::Teams(vec!["T2".into()]),
        secrets.clone(),
    )
    .await;
    let (st, _) = send(
        reqwest::Method::PUT,
        format!("{agent}/integrations/slack/as-me-default"),
        Some(json!({"team_id": "T1"})),
    )
    .await;
    assert_eq!(st, 200);
    let (st, body) = send(
        reqwest::Method::POST,
        format!("{agent}/workspaces/ws1/integrations/slack/messages"),
        Some(json!({"as": "user", "channel": "C0123ABCD", "text": "hi"})),
    )
    .await;
    assert_eq!((st, body["team_id"].clone()), (200, json!("T2")), "{body}");
    let bearer = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.0 == "chat.postMessage")
        .map(|c| c.2.clone())
        .unwrap();
    assert_eq!(bearer, "xoxp-T2");
}

#[tokio::test]
async fn governed_targets_are_frozen_before_any_outward_action() {
    let (base,calls)=mock::serve(vec![
        ("users.list",json!({"ok":true,"members":[{"id":"U00000009","name":"sam","profile":{"display_name":"Sam"}}]})),
        ("conversations.list",json!({"ok":true,"channels":[{"id":"C00000001","name":"daily","is_channel":true}]}))
    ],"users:read,channels:read").await;
    let dir = std::env::temp_dir().join(format!("otto-slack-bind-{}", otto_core::new_id()));
    let pool = otto_state::open(&dir.join("otto.db")).await.unwrap();
    let ctx = Ctx {
        integrations: IntegrationsRepo::new(pool.clone()),
        workspaces: WorkspacesRepo::new(pool),
        secrets: Arc::new(MemSecrets::default()),
        roles: Arc::new(AllowAll),
        base,
        as_me: AsMe::All,
    };
    ctx.secrets.put("chan-bot-ws1-slack", "fixture").unwrap();
    let auth = AuthContext::automation(&user("alice"), "test");
    for (channel, id) in [
        ("@sam", "U00000009"),
        ("daily", "C00000001"),
        ("#daily", "C00000001"),
    ] {
        let args = json!({"workspace_id":"ws1","channel":channel,"text":"hello"});
        let bound = super::bind_write(&ctx, &auth, "slack_post_message", &args, true)
            .await
            .unwrap();
        assert_eq!(bound.arguments["channel"], id);
        if channel.starts_with('@') {
            assert!(bound.display.contains("@sam"));
            assert_eq!(bound.bot_channel_id, None);
        } else {
            assert_eq!(bound.bot_channel_id.as_deref(), Some(id));
        }
    }
    assert_eq!(
        mock::methods(&calls),
        ["users.list", "conversations.list", "conversations.list"]
    );
}

#[tokio::test]
async fn slack_upload_file_rechecks_bytes_then_shares_a_binary_in_a_dm_thread() {
    use axum::{body::Bytes, http::HeaderMap, routing::post};
    let received = Arc::new(Mutex::new(Vec::new()));
    let capture = received.clone();
    let receiver = axum::Router::new().route(
        "/upload",
        post(move |headers: HeaderMap, bytes: Bytes| async move {
            assert!(!headers.contains_key("authorization"));
            capture.lock().unwrap().push(bytes.to_vec());
            "OK"
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/upload", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });
    let (base, calls) = mock::serve(
        vec![
            ("auth.test", auth_test("T1", "Acme")),
            (
                "files.getUploadURLExternal",
                json!({"ok":true, "upload_url":url,"file_id":"F1"}),
            ),
            (
                "files.completeUploadExternal",
                json!({"ok":true,"files":[{"id":"F1"}]}),
            ),
        ],
        "files:write",
    )
    .await;
    let root = std::env::temp_dir().join(format!("upload-test-{}", otto_core::new_id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("chart.png");
    let bytes = [0, 255, 8, 12];
    std::fs::write(&path, bytes).unwrap();
    let pool = otto_state::db::test_pool().await;
    let u = otto_state::UsersRepo::new(pool.clone())
        .create("alice", "x", "Alice", false)
        .await
        .unwrap();
    let workspaces = WorkspacesRepo::new(pool.clone());
    let ws = workspaces
        .create("test", root.to_str().unwrap(), &u.id)
        .await
        .unwrap()
        .id;
    let ctx = Arc::new(Ctx {
        integrations: IntegrationsRepo::new(pool),
        workspaces,
        secrets: Arc::new(MemSecrets::default()),
        roles: Arc::new(AllowAll),
        base,
        as_me: AsMe::All,
    });
    let key = format!("slack-user-{}", u.id);
    ctx.secrets.put(&key,&json!([{"team_id":"T1","team":"Acme","user_id":"U1","user":"dana","url":"https://acme.slack.com/","added_at":""}]).to_string()).unwrap();
    ctx.secrets
        .put(&format!("{key}-T1"), "xoxp-fixture")
        .unwrap();
    let auth = AuthContext::automation(&u, "test");
    let args = json!({"workspace_id":ws, "team":"T1", "channel":"D00000001","path":"chart.png","thread_ts":"1730800000.000200","initial_comment":"Here is the chart"});
    let bound = super::bind_write(ctx.as_ref(), &auth, "slack_upload_file", &args, true)
        .await
        .unwrap();
    assert_eq!(
        bound.arguments["sha256"],
        otto_core::text::bytes_sha256(&bytes)
    );
    let app = crate::http::router(ctx)
        .layer(axum::Extension(auth))
        .layer(axum::Extension(AuthUser(u)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/workspaces/{ws}/integrations/slack/files",
        listener.local_addr().unwrap()
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    std::fs::write(&path, [1, 2, 3, 4]).unwrap();
    let (st, v) = send(
        reqwest::Method::POST,
        endpoint.clone(),
        Some(bound.arguments.clone()),
    )
    .await;
    assert_eq!(st, 409, "{v}");
    assert!(mock::methods(&calls).is_empty());
    std::fs::write(&path, bytes).unwrap();
    #[cfg(unix)]
    {
        let renamed = root.join("another-name.png");
        std::fs::rename(&path, &renamed).unwrap();
        std::os::unix::fs::symlink(&renamed, &path).unwrap();
        let (st, v) = send(
            reqwest::Method::POST,
            endpoint.clone(),
            Some(bound.arguments.clone()),
        )
        .await;
        assert_eq!(st, 409, "{v}");
        assert!(mock::methods(&calls).is_empty());
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&renamed, &path).unwrap();
    }
    let (st, v) = send(reqwest::Method::POST, endpoint, Some(bound.arguments)).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["file_id"], "F1");
    assert_eq!(v["channel"], "D00000001");
    assert_eq!(v["team_id"], "T1");
    assert_eq!(*received.lock().unwrap(), vec![bytes.to_vec()]);
    assert_eq!(
        mock::methods(&calls),
        [
            "auth.test",
            "files.getUploadURLExternal",
            "files.completeUploadExternal"
        ]
    );
    assert!(calls.lock().unwrap().iter().all(|c| c.2 == "xoxp-fixture"));
    let get = mock::params(&calls, "files.getUploadURLExternal");
    assert_eq!(get["filename"], "chart.png");
    assert_eq!(get["length"], "4");
    let done = mock::params(&calls, "files.completeUploadExternal");
    assert_eq!(done["channel_id"], "D00000001");
    assert_eq!(done["initial_comment"], "Here is the chart");
    assert_eq!(done["thread_ts"], "1730800000.000200");
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}
