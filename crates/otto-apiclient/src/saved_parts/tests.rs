//! Saved parts from their routes' logic to the bytes a server receives.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use otto_core::auth::AuthContext;
use otto_core::domain::Connection;
use otto_core::secrets::SecretStore;
use otto_state::api_runs::ApiRunsRepo;
use otto_state::{DbPool, NewApiAutomation, NewApiCollection, NewApiEnvironment};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::engine::{
    execute_service, for_export, prepare_stream_leased, resolve_exec_auth, run_saved, start_run,
    EngineResult, GONE_HEADERS, GONE_LOGIN, GONE_SCRIPT,
};
use crate::request_auth::{check_links, AuthSave};

#[derive(Default)]
struct Keys(Mutex<HashMap<String, String>>);

impl SecretStore for Keys {
    fn put(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

/// `boss` edits `w` and `w2`, everybody else only `w`.
#[derive(Clone)]
struct Desk {
    repo: ApiClientRepo,
    secrets: Arc<dyn SecretStore>,
    keys: Arc<Keys>,
}

fn reach(user: &str) -> Vec<Id> {
    match user {
        "boss" => vec!["w".into(), "w2".into()],
        _ => vec!["w".into()],
    }
}

#[async_trait::async_trait]
impl ApiClientCtx for Desk {
    fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
        Arc::new(self.clone())
    }
    fn repo(&self) -> ApiClientRepo {
        self.repo.clone()
    }
    async fn repo_for(&self, actor: &Id) -> Result<ApiClientRepo> {
        Ok(self.repo.clone().within(reach(actor)))
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    async fn workspace_settings(&self, _: &Id) -> Option<Value> {
        None
    }
    async fn require_editor(&self, user: &User, wid: &Id) -> Result<()> {
        match reach(&user.id).contains(wid) {
            true => Ok(()),
            false => Err(Error::Forbidden("no role in this workspace".into())),
        }
    }
    async fn tunnel_connection(&self, _: &Id, _: &Id) -> std::result::Result<Connection, String> {
        Err("no tunnels here".into())
    }
    fn broadcast(&self, _: Event) {}
    fn park_body(&self, _: &Id, _: &Id, _: Option<String>, _: Vec<u8>) -> Id {
        Id::new()
    }
}

struct Room {
    ctx: Ctx,
    desk: Desk,
    w: Id,
}

async fn room() -> Room {
    let pool = DbPool::connect("sqlite::memory:").await.unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    for ws in ["w", "w2"] {
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, settings_json, created_at) \
             VALUES (?, ?, '/tmp', '{\"api_client\":{\"allow_local\":true}}', '2026-01-01T00:00:00Z')",
        )
        .bind(ws)
        .bind(ws)
        .execute(&pool)
        .await
        .unwrap();
    }
    let keys = Arc::new(Keys::default());
    let desk = Desk {
        repo: ApiClientRepo::new(pool),
        secrets: keys.clone(),
        keys,
    };
    Room {
        ctx: Arc::new(desk.clone()),
        desk,
        w: "w".into(),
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

/// A service that keeps the head of every request; its answer repeats it.
async fn service() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = vec![0u8; 16384];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            kept.lock().unwrap().push(head.clone());
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{head}",
                head.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    (base, seen)
}

/// The values of header `name` in a request head, in order.
fn sent(head: &str, name: &str) -> Vec<String> {
    head.lines()
        .filter_map(|line| line.split_once(": "))
        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().to_string())
        .collect()
}

impl Room {
    async fn part(
        &self,
        who: Caller<'_>,
        kind: ApiSavedKind,
        name: &str,
        data: Value,
    ) -> ApiSavedPart {
        self.try_part(who, kind, name, data).await.unwrap()
    }

    async fn try_part(
        &self,
        who: Caller<'_>,
        kind: ApiSavedKind,
        name: &str,
        data: Value,
    ) -> Result<ApiSavedPart> {
        let req = UpsertApiSavedPartReq {
            kind: Some(kind),
            name: Some(name.into()),
            data: Some(data),
            ..Default::default()
        };
        create(&self.ctx, who, &self.w, req).await
    }

    /// Save a request as the route does.
    async fn request(&self, ws: &str, name: &str, url: &str, auth: Value, extras: Value) -> Id {
        self.request_by(false, ws, name, url, auth, extras).await
    }

    async fn request_by(
        &self,
        agent: bool,
        ws: &str,
        name: &str,
        url: &str,
        auth: Value,
        extras: Value,
    ) -> Id {
        let extras = match agent {
            true => crate::request_auth::stamp_agent(Some(extras), None),
            false => extras,
        };
        let id = otto_core::new_id();
        let ws: Id = ws.into();
        let repo = self.desk.repo.clone().within(reach("boss"));
        let links = check_links(&repo, &ws, Some(&extras), None).await.unwrap();
        let save = AuthSave {
            repo: &repo,
            secrets: self.ctx.secrets(),
            wid: &ws,
            id: &id,
            existing: None,
            url,
            links: &links,
            agent,
        };
        let auth = save.store(Some(auth)).await.unwrap().row;
        let row = NewApiRequest {
            id: Some(id.clone()),
            workspace_id: ws,
            collection_id: None,
            name: name.into(),
            method: "GET".into(),
            url: url.into(),
            headers: json!([]),
            query: json!([]),
            body_mode: "none".into(),
            body: String::new(),
            auth,
            ssh_connection_id: None,
            k8s_route: None,
            extras: Some(extras),
            position: 0,
        };
        self.desk.repo.create_request(row).await.unwrap();
        id
    }

    async fn send(&self, id: &Id, agent: bool, confirm_new_host: bool) -> EngineResult<Value> {
        let user = user("boss");
        let mut headers = axum::http::HeaderMap::new();
        if agent {
            headers.insert("x-otto-agent", "mcp".parse().unwrap());
        }
        let auth = AuthContext::automation(&user, "test");
        let req = serde_json::from_value(json!({ "confirm_new_host": confirm_new_host })).unwrap();
        run_saved(self.ctx.as_ref(), &self.w, id, &user, &auth, &headers, req)
            .await
            .map(|out| serde_json::to_value(out).unwrap())
    }

    /// An active environment with the plain variable `base` and the Keychain
    /// variable `key`.
    async fn environment(&self, base: &str, key: &str, value: &str) {
        let env = NewApiEnvironment {
            workspace_id: self.w.clone(),
            name: "Local".into(),
            variables: json!({"base": base}),
            secret_keys: vec![key.into()],
            k8s_route: None,
        };
        let env = self.desk.repo.create_environment(env).await.unwrap();
        self.desk.repo.set_active(&self.w, &env.id).await.unwrap();
        let blob = Blob::from([(key.to_string(), value.to_string())]);
        let entry = api_secrets::env_ref(&env.id);
        api_secrets::store_blob_async(self.ctx.secrets(), &entry, &blob)
            .await
            .unwrap();
    }

    /// Send `req` as the page does, or as an agent.
    async fn execute(&self, req: Value, agent: bool) -> EngineResult<otto_core::api::ApiResponse> {
        let user = user("boss");
        let mut headers = axum::http::HeaderMap::new();
        if agent {
            headers.insert("x-otto-agent", "mcp".parse().unwrap());
        }
        let auth = AuthContext::automation(&user, "test");
        let req = serde_json::from_value(req).unwrap();
        execute_service(self.ctx.as_ref(), &self.w, &user, &auth, &headers, req).await
    }

    /// The one step of an automation over `id`, started by a person.
    async fn step(&self, id: &Id) -> EngineResult<otto_core::api::ApiRunStepResult> {
        self.step_by(false, id).await
    }

    async fn step_by(
        &self,
        agent: bool,
        id: &Id,
    ) -> EngineResult<otto_core::api::ApiRunStepResult> {
        let automation = NewApiAutomation {
            workspace_id: self.w.clone(),
            name: otto_core::new_id(),
            steps: json!([{"request_id": id, "assertions": [], "extract": []}]),
        };
        let automation = self.desk.repo.create_automation(automation).await.unwrap();
        let actor: Id = "boss".into();
        let options = Default::default();
        let (run, task) =
            start_run(self.ctx.clone(), automation, options, &actor, agent, None).await?;
        task.await;
        let runs = ApiRunsRepo(self.desk.repo.pool().clone());
        let mut run = runs.get(&self.w, &run.id).await.unwrap();
        Ok(run.report.steps.remove(0))
    }

    fn kept(&self) -> HashSet<String> {
        self.desk.keys.0.lock().unwrap().keys().cloned().collect()
    }
}

fn row(key: &str, value: &str) -> Value {
    json!({"key": key, "value": value, "enabled": true})
}

const ALL: &[&str] = &["boss"];

fn person(user: &User) -> Caller<'_> {
    Caller { user, agent: false }
}

fn agent(user: &User) -> Caller<'_> {
    Caller { user, agent: true }
}

#[tokio::test]
async fn headers_and_scripts_go_out_in_their_order_wherever_they_are_sent_from() {
    let (room, boss) = (room().await, user(ALL[0]));
    let (base, seen) = service().await;
    let me = person(&boss);
    let headers = ApiSavedKind::Headers;
    let off = json!({"key": "X-Own", "value": "off", "enabled": false});
    let one = json!({"headers": [row("X-Who", "one"), row("X-One", "1"), off]});
    let two = json!({"headers": [row("x-who", "two"), row("X-Own", "two")]});
    let one = room.part(me, headers, "One", one).await;
    let two = room.part(me, headers, "Two", two).await;
    let script = |n: &str| json!({"code": format!("const at = '{n}'; pm.variables.set('order', (pm.variables.get('order') || '') + at);")});
    let a = room.part(me, ApiSavedKind::Script, "A", script("a")).await;
    let b = room.part(me, ApiSavedKind::Script, "B", script("b")).await;
    let extras = json!({
        "v": 1,
        "saved": {"headers": [one.id, two.id], "pre": [a.id, b.id], "post": [a.id]},
        "scripts": {
            "pre": "const at = 'own'; pm.request.headers.upsert({key: 'X-Order', value: pm.variables.get('order') + at});",
            "post": "pm.test('after a', () => pm.expect(pm.variables.get('order')).to.equal('aba'));",
        },
    });
    let id = room
        .request("w", "R", &base, json!({"type": "none"}), extras)
        .await;
    let mut own = row_of(room.desk.repo.get_request(&id).await.unwrap());
    own.headers = json!([row("X-OWN", "mine")]);
    room.desk.repo.update_request(&id, own).await.unwrap();

    let out = room.send(&id, false, false).await.unwrap();
    assert_eq!(out["script_tests"][0]["passed"], true, "{out}");
    let step = room.step(&id).await.unwrap();
    assert!(step.ok, "{step:?}");
    let heads = seen.lock().unwrap().clone();
    assert_eq!(heads.len(), 2);
    for head in heads {
        assert_eq!(sent(&head, "x-who"), ["two"]);
        assert_eq!(sent(&head, "x-one"), ["1"]);
        assert_eq!(sent(&head, "x-own"), ["mine"]);
        assert_eq!(sent(&head, "x-order"), ["abown"]);
    }
}

#[tokio::test]
async fn a_failing_saved_script_stops_the_send_and_is_named() {
    let (room, boss) = (room().await, user("boss"));
    let (base, seen) = service().await;
    let bad = json!({"code": "throw new Error('no ticket')"});
    let bad = room
        .part(person(&boss), ApiSavedKind::Script, "Ticket", bad)
        .await;
    let id = room
        .request(
            "w",
            "R",
            &base,
            json!({}),
            json!({"v": 1, "saved": {"pre": [bad.id]}}),
        )
        .await;
    let error = room.send(&id, false, false).await.unwrap_err().to_string();
    assert!(
        error.contains("Preset “Ticket” failed: ") && error.contains("no ticket"),
        "{error}"
    );
    let step = room.step(&id).await.unwrap();
    assert!(step.error.unwrap().contains("Preset “Ticket” failed: "));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_link_to_a_part_that_is_gone_stops_every_send() {
    let (room, _) = (room().await, ());
    let (base, seen) = service().await;
    for (saved, text) in [
        (json!({"auth": "gone"}), GONE_LOGIN),
        (json!({"headers": ["gone"]}), GONE_HEADERS),
        (json!({"post": ["gone"]}), GONE_SCRIPT),
    ] {
        let id = room
            .request("w", "R", &base, json!({}), json!({"v": 1}))
            .await;
        let mut lost = row_of(room.desk.repo.get_request(&id).await.unwrap());
        lost.extras = Some(json!({"v": 1, "saved": saved}));
        room.desk.repo.update_request(&id, lost).await.unwrap();
        let error = room.send(&id, false, true).await.unwrap_err().to_string();
        assert!(error.contains(text), "{error}");
        let error = room.step(&id).await.unwrap_err().to_string();
        assert!(error.contains(text), "{error}");
    }
    // Its extras were rewritten by something that did not know the link.
    let id = room
        .request("w", "R", &base, json!({}), json!({"v": 1}))
        .await;
    let mut lost = row_of(room.desk.repo.get_request(&id).await.unwrap());
    lost.auth = api_secrets::with_saved_guard(json!({"type": "none"}), Some("some"));
    room.desk.repo.update_request(&id, lost).await.unwrap();
    let error = room.send(&id, false, true).await.unwrap_err().to_string();
    assert!(error.contains(GONE_LOGIN), "{error}");
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_saved_login_goes_only_to_the_hosts_a_person_confirmed() {
    let (room, boss) = (room().await, user("boss"));
    let (base, seen) = service().await;
    let (me, bot) = (person(&boss), agent(&boss));
    let login = json!({"auth": {"type": "bearer", "token": "tk-secret-1"}});
    let login = room.part(me, ApiSavedKind::Auth, "Shop", login).await;
    assert!(!login.needs_key && login.hosts.is_empty());
    assert!(!json!(login).to_string().contains("tk-secret-1"));
    let extras = json!({"v": 1, "saved": {"auth": login.id}});
    let id = room
        .request("w", "R", &base, json!({}), extras.clone())
        .await;

    // Nobody confirmed a host yet: neither a person, an agent (which cannot
    // confirm) nor an automation gets it out.
    for (agent, confirm) in [(false, false), (true, false), (true, true)] {
        let error = room
            .send(&id, agent, confirm)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("host '127.0.0.1'"), "{error}");
    }
    let step = room.step(&id).await.unwrap();
    assert!(step
        .error
        .unwrap()
        .contains("the preset “Shop” may not go to host '127.0.0.1'"));
    assert!(seen.lock().unwrap().is_empty());

    // The person confirms: from then on all of them may send there …
    room.send(&id, false, true).await.unwrap();
    room.send(&id, true, false).await.unwrap();
    assert!(room.step(&id).await.unwrap().ok);
    let heads = seen.lock().unwrap().clone();
    assert_eq!(heads.len(), 3);
    assert!(heads
        .iter()
        .all(|head| sent(head, "authorization") == ["Bearer tk-secret-1"]));
    assert_eq!(
        get(&room.ctx, me, &room.w, &login.id).await.unwrap().hosts,
        ["127.0.0.1"]
    );

    // … and to no other host, which every request asks for by itself.
    let elsewhere = base.replace("127.0.0.1", "localhost");
    let other = room.request("w", "R2", &elsewhere, json!({}), extras).await;
    for (agent, confirm) in [(false, false), (true, true)] {
        let error = room
            .send(&other, agent, confirm)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("host 'localhost'"), "{error}");
    }
    assert!(!room.step(&other).await.unwrap().ok);
    // Ad hoc, by id: the same rule; by marker, not for an agent at all.
    let marker = json!({"type": "bearer", "token": {"$secret": api_secrets::saved_ref(&login.id)}});
    for (body, by_agent, text) in [
        (
            json!({"url": elsewhere, "saved_auth": login.id}),
            true,
            "host 'localhost'",
        ),
        (
            json!({"url": base, "auth": marker}),
            true,
            "name the preset in saved_auth",
        ),
        (
            json!({"url": elsewhere, "auth": marker}),
            false,
            "host 'localhost'",
        ),
    ] {
        let mut req = json!({"method": "GET", "confirm_new_host": by_agent});
        req.as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        let mut headers = axum::http::HeaderMap::new();
        if by_agent {
            headers.insert("x-otto-agent", "mcp".parse().unwrap());
        }
        let auth = AuthContext::automation(&boss, "test");
        let req = serde_json::from_value(req).unwrap();
        let sent = execute_service(room.ctx.as_ref(), &room.w, &boss, &auth, &headers, req).await;
        let error = sent.unwrap_err().to_string();
        assert!(error.contains(text), "{error}");
    }
    assert_eq!(seen.lock().unwrap().len(), 3);

    // A host is taken away by a person only, and never added here.
    let hosts = |hosts: &[&str]| UpsertApiSavedPartReq {
        hosts: Some(hosts.iter().map(|h| h.to_string()).collect()),
        ..Default::default()
    };
    let refused = update(&room.ctx, bot, &room.w, &login.id, hosts(&[])).await;
    assert!(matches!(refused, Err(Error::Forbidden(_))));
    let refused = update(&room.ctx, me, &room.w, &login.id, hosts(&["evil.test"])).await;
    assert!(matches!(refused, Err(Error::Invalid(_))));
    let none = update(&room.ctx, me, &room.w, &login.id, hosts(&[]))
        .await
        .unwrap();
    assert!(none.hosts.is_empty());
    assert!(room.send(&id, true, false).await.is_err());
}

/// The request's own login names an environment secret, hidden behind its
/// marker: it goes where that secret may go, whatever url the agent saved.
#[tokio::test]
async fn an_environment_secret_in_a_login_goes_only_to_the_hosts_of_that_environment() {
    let room = room().await;
    let (base, seen) = service().await;
    let elsewhere = base.replace("127.0.0.1", "localhost");
    room.environment(&base, "API_TOKEN", "env-secret-7").await;
    let bearer = |token: &str| json!({"type": "bearer", "token": token});
    let plain = json!({"v": 1});

    // A person's own request goes out as before: from the page, from an agent
    // and in an automation of either.
    let mine = room
        .request(
            "w",
            "Mine",
            "{{base}}/me",
            bearer("{{API_TOKEN}}"),
            plain.clone(),
        )
        .await;
    room.send(&mine, false, false).await.unwrap();
    room.send(&mine, true, false).await.unwrap();
    for by_agent in [false, true] {
        let step = room.step_by(by_agent, &mine).await.unwrap();
        assert!(step.ok, "{step:?}");
    }
    let heads = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(heads.len(), 4);
    assert!(heads
        .iter()
        .all(|head| sent(head, "authorization") == ["Bearer env-secret-7"]));

    let jwt = json!({"type": "jwt", "algorithm": "HS256", "signing_key": "{{API_TOKEN}}",
        "key_encoding": "text", "subject": "a", "claims": "", "expires_in_minutes": 5});
    let mut own = Vec::new();
    for auth in [
        bearer("{{API_TOKEN}}"),
        bearer("a.{{API_TOKEN}}.b"),
        json!({"type": "basic", "username": "u", "password": "{{API_TOKEN}}"}),
        json!({"type": "oauth2", "access_token": "{{API_TOKEN}}"}),
        json!({"type": "api_key", "in": "query", "key": "k", "value": "{{API_TOKEN}}"}),
        jwt,
    ] {
        let id = room
            .request_by(true, "w", "Theirs", &elsewhere, auth.clone(), plain.clone())
            .await;
        // Its own yes to a new host is none for a secret.
        let error = room.send(&id, true, true).await.unwrap_err().to_string();
        assert!(
            error.contains("host 'localhost'") && error.contains("a person must send it"),
            "{auth}: {error}"
        );
        let step = room.step_by(true, &id).await.unwrap();
        let error = step.error.unwrap();
        assert!(error.contains("host 'localhost'"), "{auth}: {error}");
        own.push(id);
    }
    // Ad hoc and as a stream, by the marker of its request.
    let row = room.desk.repo.get_request(&own[0]).await.unwrap();
    let req =
        json!({"method": "GET", "url": elsewhere, "auth": row.auth, "confirm_new_host": true});
    let error = room.execute(req.clone(), true).await.unwrap_err();
    assert!(error.to_string().contains("host 'localhost'"), "{error}");
    let stream = serde_json::from_value(req).unwrap();
    let actor: Id = "boss".into();
    let refused = prepare_stream_leased(room.ctx.as_ref(), &room.w, &stream, &actor, false).await;
    assert!(refused.err().unwrap().contains("host 'localhost'"));
    assert!(seen.lock().unwrap().is_empty());

    // A person is asked before the agent's request takes it there.
    let error = room.send(&own[0], false, false).await.unwrap_err();
    assert!(error.to_string().contains("needs_confirm=new_host"));
    room.send(&own[0], false, true).await.unwrap();
    let error = room.send(&own[0], true, true).await.unwrap_err();
    assert!(error.to_string().contains("host 'localhost'"), "{error}");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// The url of their own request changed and not saved: one question, and the
/// host a person said yes to stays confirmed for that login.
#[tokio::test]
async fn a_host_a_person_confirmed_for_their_login_is_not_asked_about_again() {
    let room = room().await;
    let (base, seen) = service().await;
    let elsewhere = base.replace("127.0.0.1", "localhost");
    room.environment(&base, "API_TOKEN", "env-secret-7").await;
    let auth = json!({"type": "bearer", "token": "{{API_TOKEN}}"});
    let id = room
        .request("w", "Mine", "{{base}}/me", auth, json!({"v": 1}))
        .await;
    let auth = room.desk.repo.get_request(&id).await.unwrap().auth;
    let to = |confirm: bool| json!({"method": "GET", "url": elsewhere, "auth": auth, "confirm_new_host": confirm});
    let error = room.execute(to(false), false).await.unwrap_err();
    assert!(error.to_string().contains("host 'localhost'"), "{error}");
    room.execute(to(true), false).await.unwrap();
    room.execute(to(false), false).await.unwrap();
    let error = room.execute(to(true), true).await.unwrap_err();
    assert!(error.to_string().contains("host 'localhost'"), "{error}");
    // In sight, in a header, the variable asks as it always did.
    let header = json!([row("X-Token", "{{API_TOKEN}}")]);
    let mut other = to(false);
    other["headers"] = header;
    assert!(room.execute(other, false).await.is_err());
    assert_eq!(seen.lock().unwrap().len(), 2);
}

/// A service on another host than the one it sends every request on to.
async fn moved_to(target: String) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let _ = socket.read(&mut [0u8; 16384]).await;
            let reply = format!(
                "HTTP/1.1 302 Found\r\nlocation: {target}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    base
}

#[tokio::test]
async fn a_login_with_an_environment_secret_does_not_follow_a_redirect_to_another_host() {
    let room = room().await;
    let (target, seen) = service().await;
    let base = moved_to(target.replace("127.0.0.1", "localhost")).await;
    room.environment(&base, "API_TOKEN", "env-secret-7").await;
    for (token, status, arrived) in [("{{API_TOKEN}}", 302, 0), ("typed-in", 200, 3)] {
        let auth = json!({"type": "bearer", "token": token});
        let id = room
            .request("w", "R", "{{base}}/a", auth, json!({"v": 1}))
            .await;
        let out = room.send(&id, false, false).await.unwrap();
        assert_eq!(out["response"]["status"], status, "{token}: {out}");
        assert_eq!(room.step(&id).await.unwrap().status, Some(status));
        let auth = room.desk.repo.get_request(&id).await.unwrap().auth;
        let req = json!({"method": "GET", "url": base, "auth": auth});
        assert_eq!(room.execute(req, false).await.unwrap().status, status);
        assert_eq!(seen.lock().unwrap().len(), arrived, "{token}");
    }
    let heads = seen.lock().unwrap().clone();
    assert!(heads.iter().all(|h| sent(h, "authorization").is_empty()));
}

/// Its row has a marker the build before this login refuses, though there is
/// no key a marker could stand for.
#[tokio::test]
async fn a_signed_token_login_without_a_key_is_sent_by_no_build() {
    let room = room().await;
    let (base, seen) = service().await;
    let jwt = |key: &str| {
        json!({"type": "jwt", "algorithm": "HS256", "signing_key": key,
        "key_encoding": "text", "subject": "a", "claims": "", "expires_in_minutes": 5})
    };
    let id = room
        .request("w", "R", &base, jwt(""), json!({"v": 1}))
        .await;
    let error = room.send(&id, false, false).await.unwrap_err();
    assert!(error.to_string().contains("has no key"), "{error}");
    let request = room.desk.repo.get_request(&id).await.unwrap();
    let before = crate::engine::request_to_execute(&request);
    let repo = &room.desk.repo;
    let refused = resolve_exec_auth(repo, room.ctx.secrets(), &room.w, &before).await;
    assert!(refused.unwrap_err().contains("unsupported secret ref"));
    let out = for_export(repo, &room.w, request).await;
    assert_eq!(out.auth, jwt(""));
    // With a key the marker of the key does that.
    let id = room
        .request("w", "R", &base, jwt("k-invented"), json!({"v": 1}))
        .await;
    assert!(repo
        .get_request(&id)
        .await
        .unwrap()
        .auth
        .get("saved")
        .is_none());
    room.send(&id, false, false).await.unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_agent_never_changes_a_login_that_keeps_its_key_nor_copies_one() {
    let (room, boss) = (room().await, user("boss"));
    let (me, bot) = (person(&boss), agent(&boss));
    let jwt = json!({"type": "jwt", "algorithm": "HS256", "signing_key": "invented",
        "key_encoding": "text", "subject": "a", "claims": "{}", "expires_in_minutes": 5,
        "header": "", "prefix": "Bearer"});
    let login = room
        .part(me, ApiSavedKind::Auth, "Jwt", json!({"auth": jwt}))
        .await;
    let change = |auth: Value| UpsertApiSavedPartReq {
        data: Some(json!({ "auth": auth })),
        merge: true,
        ..Default::default()
    };
    let refused = update(
        &room.ctx,
        bot,
        &room.w,
        &login.id,
        change(json!({"subject": "root"})),
    )
    .await;
    assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
    // With a key of its own it may.
    let own = change(json!({"subject": "root", "signing_key": "{{KEY}}"}));
    let own = update(&room.ctx, bot, &room.w, &login.id, own)
        .await
        .unwrap();
    assert!(own.by_agent && !own.needs_key);
    assert_eq!(own.data["auth"]["signing_key"], "{{KEY}}");
    assert_eq!(own.data["auth"]["algorithm"], "HS256");
    assert!(
        room.kept().is_empty(),
        "the old key is gone from the Keychain"
    );

    let owner = room
        .request(
            "w",
            "R",
            "https://api.test/x",
            json!({"type": "bearer", "token": "tk"}),
            json!({"v": 1}),
        )
        .await;
    let marker =
        json!({"auth": {"type": "bearer", "token": {"$secret": api_secrets::request_ref(&owner)}}});
    let refused = room
        .try_part(bot, ApiSavedKind::Auth, "Taken", marker.clone())
        .await;
    assert!(matches!(refused, Err(Error::Forbidden(_))));
    // A person saves it as a preset: value and host come along.
    let kept = room.part(me, ApiSavedKind::Auth, "Kept", marker).await;
    assert_eq!(kept.hosts, ["api.test"]);
}

#[tokio::test]
async fn a_second_workspace_is_there_for_those_who_may_edit_it_only() {
    let (room, boss, one) = (room().await, user("boss"), user("one"));
    let w2: Id = "w2".into();
    let theirs = UpsertApiSavedPartReq {
        kind: Some(ApiSavedKind::Auth),
        name: Some("Theirs".into()),
        data: Some(json!({"auth": {"type": "bearer", "token": "tk2"}})),
        ..Default::default()
    };
    let theirs = create(&room.ctx, person(&boss), &w2, theirs).await.unwrap();
    let ours = room
        .part(
            person(&boss),
            ApiSavedKind::Headers,
            "Ours",
            json!({"headers": []}),
        )
        .await;
    for name in ["In w", "In w2"] {
        let ws = &name[3..];
        let links = json!({"v": 1, "saved": {"headers": [ours.id]}});
        room.request(ws, name, "https://api.test", json!({}), links)
            .await;
    }
    let names = |list: Vec<ApiSavedPart>| list.into_iter().map(|p| p.name).collect::<Vec<_>>();
    assert_eq!(
        names(list(&room.ctx, person(&boss), &room.w).await.unwrap()),
        ["Theirs", "Ours"]
    );
    let seen = list(&room.ctx, person(&one), &room.w).await.unwrap();
    assert_eq!(seen[0].used_by, 1);
    assert_eq!(names(seen), ["Ours"]);
    let uses = uses(&room.ctx, person(&one), &room.w, &ours.id)
        .await
        .unwrap();
    assert_eq!((uses.requests.len(), uses.hidden), (1, 1));

    // By id, in a copy, on a request or in a send: refused for `one`.
    for who in [person(&one), agent(&one)] {
        assert!(get(&room.ctx, who, &room.w, &theirs.id).await.is_err());
        let all = UseApiSavedPartReq {
            request_ids: vec!["any".into()],
            ..Default::default()
        };
        assert!(use_part(&room.ctx, who, &room.w, &theirs.id, all)
            .await
            .is_err());
        let change = UpsertApiSavedPartReq::default();
        assert!(update(&room.ctx, who, &room.w, &theirs.id, change)
            .await
            .is_err());
    }
    let marker = json!({"auth": {"type": "bearer", "token": {"$secret": api_secrets::saved_ref(&theirs.id)}}});
    let refused = room
        .try_part(person(&one), ApiSavedKind::Auth, "Taken", marker)
        .await;
    assert!(matches!(refused, Err(Error::Forbidden(_))));
    let mine = room.desk.repo.clone().within(reach("one"));
    let link = json!({"saved": {"auth": theirs.id}});
    assert!(check_links(&mine, &room.w, Some(&link), None)
        .await
        .is_err());

    // A delete with copies would change a request they may not edit.
    let refused = delete(&room.ctx, person(&one), &room.w, &ours.id, true).await;
    assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
    let refused = delete(&room.ctx, person(&one), &room.w, &ours.id, false).await;
    let text = refused.unwrap_err().to_string();
    assert!(
        text.contains("“In w” and 1 you can't see") && !text.contains("In w2"),
        "{text}"
    );
}

#[tokio::test]
async fn a_delete_with_copies_leaves_every_request_sending_what_it_sent() {
    let (room, boss) = (room().await, user("boss"));
    let (base, seen) = service().await;
    let me = person(&boss);
    let login = json!({"auth": {"type": "bearer", "token": "tk-secret-2"}});
    let login = room.part(me, ApiSavedKind::Auth, "Login", login).await;
    let group = json!({"headers": [row("X-A", "group"), row("X-B", "group")]});
    let group = room.part(me, ApiSavedKind::Headers, "Group", group).await;
    let code = "const x = 1; pm.request.headers.upsert({key: 'X-Script', value: 'ran'}); return;";
    let script = room
        .part(me, ApiSavedKind::Script, "Mark", json!({"code": code}))
        .await;
    let extras = json!({"v": 1,
        "saved": {"auth": login.id, "headers": [group.id], "pre": [script.id]},
        "scripts": {"pre": "const x = 2; pm.request.headers.upsert({key: 'X-Own', value: String(x)});"}});
    let id = room.request("w", "R", &base, json!({}), extras).await;
    let mut own = row_of(room.desk.repo.get_request(&id).await.unwrap());
    own.headers = json!([row("x-b", "own")]);
    room.desk.repo.update_request(&id, own).await.unwrap();
    room.send(&id, false, true).await.unwrap();

    for part in [&login, &group, &script] {
        let refused = delete(&room.ctx, me, &room.w, &part.id, false).await;
        assert!(refused.unwrap_err().to_string().contains("is used by “R”"));
        let by_agent = delete(&room.ctx, agent(&boss), &room.w, &part.id, true).await;
        assert!(matches!(by_agent, Err(Error::Forbidden(_))));
        delete(&room.ctx, me, &room.w, &part.id, true)
            .await
            .unwrap();
    }
    let after = room.desk.repo.get_request(&id).await.unwrap();
    assert!(after.extras.as_ref().unwrap().get("saved").is_none());
    assert_eq!(after.auth["type"], "bearer");
    assert!(!after.auth.to_string().contains("tk-secret-2"));
    assert_eq!(room.kept(), HashSet::from([api_secrets::request_ref(&id)]));
    // The host came along: neither a person nor an agent is asked again.
    room.send(&id, false, false).await.unwrap();
    room.send(&id, true, false).await.unwrap();
    let heads = seen.lock().unwrap().clone();
    assert_eq!(heads.len(), 3);
    for head in heads {
        assert_eq!(sent(&head, "authorization"), ["Bearer tk-secret-2"]);
        assert_eq!(sent(&head, "x-a"), ["group"]);
        assert_eq!(sent(&head, "x-b"), ["own"]);
        assert_eq!(sent(&head, "x-script"), ["ran"]);
        assert_eq!(sent(&head, "x-own"), ["2"]);
    }
}

#[tokio::test]
async fn a_delete_with_copies_stops_when_the_key_is_gone() {
    let (room, boss) = (room().await, user("boss"));
    let me = person(&boss);
    let login = json!({"auth": {"type": "bearer", "token": "tk-secret-3"}});
    let login = room.part(me, ApiSavedKind::Auth, "Login", login).await;
    let extras = json!({"v": 1, "saved": {"auth": login.id}});
    let id = room
        .request("w", "R", "https://api.test", json!({}), extras)
        .await;
    let entry = api_secrets::saved_ref(&login.id);
    otto_core::secrets::delete_async(room.ctx.secrets(), &entry)
        .await
        .unwrap();
    let before = room.desk.repo.get_request(&id).await.unwrap();
    let refused = delete(&room.ctx, me, &room.w, &login.id, true).await;
    let error = refused.unwrap_err().to_string();
    assert!(
        error.contains("“Login”") && error.contains("“R”") && error.contains("nothing was deleted"),
        "{error}"
    );
    let after = room.desk.repo.get_request(&id).await.unwrap();
    assert_eq!((after.auth, after.extras), (before.auth, before.extras));
    assert!(room.desk.repo.get_saved_part(&login.id).await.is_ok());
    assert!(room.kept().is_empty());
}

#[tokio::test]
async fn an_export_holds_headers_and_scripts_and_no_secret() {
    let (room, boss) = (room().await, user("boss"));
    let me = person(&boss);
    let login = json!({"auth": {"type": "basic", "username": "me", "password": "pw-secret"}});
    let login = room.part(me, ApiSavedKind::Auth, "Login", login).await;
    let group = json!({"headers": [row("X-A", "group")]});
    let group = room.part(me, ApiSavedKind::Headers, "Group", group).await;
    let script = room
        .part(me, ApiSavedKind::Script, "Mark", json!({"code": "one()"}))
        .await;
    let extras =
        json!({"v": 1, "saved": {"auth": login.id, "headers": [group.id], "post": [script.id]}});
    let id = room
        .request("w", "R", "https://api.test", json!({}), extras)
        .await;
    let request = room.desk.repo.get_request(&id).await.unwrap();
    let out = for_export(&room.desk.repo, &room.w, request).await;
    assert_eq!(out.headers, json!([row("X-A", "group")]));
    assert_eq!(out.auth["type"], "basic");
    assert!(out.extras.as_ref().unwrap().get("saved").is_none());
    assert_eq!(out.extras.unwrap()["scripts"]["post"], "one()");
    assert!(!out.auth.to_string().contains("pw-secret"));
}

/// The case the feature is for: an agent makes a login whose key is a secret
/// of the environment, puts it on a whole collection, and the request leaves
/// with a token the service accepts.
#[tokio::test]
async fn an_agent_puts_a_signed_token_login_on_a_collection() {
    let (room, boss) = (room().await, user("boss"));
    let (base, seen) = service().await;
    let bot = agent(&boss);
    let repo = &room.desk.repo;
    room.environment(&base, "JWT_KEY", "an-invented-key-for-tests")
        .await;

    let folder = |name: &str, parent_id: Option<Id>| NewApiCollection {
        workspace_id: "w".into(),
        name: name.into(),
        parent_id,
        position: 0,
    };
    let top = repo
        .create_collection(folder("Orders", None))
        .await
        .unwrap();
    let sub = repo
        .create_collection(folder("Admin", Some(top.id.clone())))
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (name, home, auth) in [
        ("List", &top.id, json!({"type": "none"})),
        ("Drop", &sub.id, json!({"type": "none"})),
        (
            "Own",
            &sub.id,
            json!({"type": "basic", "username": "a", "password": ""}),
        ),
    ] {
        let id = room
            .request("w", name, "{{base}}/orders", auth, json!({"v": 1}))
            .await;
        let mut filed = row_of(repo.get_request(&id).await.unwrap());
        filed.collection_id = Some(home.clone());
        repo.update_request(&id, filed).await.unwrap();
        ids.push(id);
    }

    let jwt = |key: &str| {
        json!({"auth": {"type": "jwt", "algorithm": "HS256", "signing_key": key,
            "key_encoding": "base64", "subject": "internal", "claims": "", "expires_in_minutes": 5,
            "header": "jwt-auth", "prefix": ""}})
    };
    let login = room
        .part(bot, ApiSavedKind::Auth, "Internal JWT", jwt("{{JWT_KEY}}"))
        .await;
    assert!(login.by_agent && !login.needs_key);
    let on = |collection: &Id| UseApiSavedPartReq {
        collection_id: Some(collection.clone()),
        ..Default::default()
    };
    let done = use_part(&room.ctx, bot, &room.w, "internal jwt", on(&top.id))
        .await
        .unwrap();
    let mut names: Vec<_> = done.changed.iter().map(|r| r.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["Drop", "List"]);
    assert_eq!(done.skipped.len(), 1);
    assert!(done.skipped[0].reason.contains("another login"));

    room.send(&ids[0], true, false).await.unwrap();
    assert!(room.step(&ids[1]).await.unwrap().ok);
    let heads = seen.lock().unwrap().clone();
    assert_eq!(heads.len(), 2);
    for head in &heads {
        let token = sent(head, "jwt-auth").remove(0);
        let (input, signature) = token.rsplit_once('.').unwrap();
        // The key of the platform form: the base64 TEXT of the configured one.
        let key = ring::hmac::Key::new(
            ring::hmac::HMAC_SHA256,
            b"YW4taW52ZW50ZWQta2V5LWZvci10ZXN0cw==",
        );
        let signature = crate::jwt::decode_base64(signature).unwrap();
        ring::hmac::verify(&key, input.as_bytes(), &signature).unwrap();
        let claims = crate::jwt::decode_base64(input.split_once('.').unwrap().1).unwrap();
        let claims: Value = serde_json::from_slice(&claims).unwrap();
        assert_eq!(claims["sub"], "internal");
        let left = claims["exp"].as_i64().unwrap() - chrono::Utc::now().timestamp();
        assert!((290..=300).contains(&left), "{left}");
        assert_eq!(claims.as_object().unwrap().len(), 2);
        assert!(sent(head, "authorization").is_empty());
        // Neither token nor key stays anywhere, though the service echoed them.
        let kept: Vec<(String, String)> =
            sqlx::query_as("SELECT request_json, response_json FROM api_history")
                .fetch_all(repo.pool())
                .await
                .unwrap();
        let kept = format!("{kept:?}");
        assert!(kept.contains("***") && !kept.contains(&token) && !kept.contains("an-invented"));
    }

    // Without a key it stops, and says who can enter it and where.
    let empty = room.part(bot, ApiSavedKind::Auth, "No key", jwt("")).await;
    assert!(empty.needs_key);
    let mut over = on(&top.id);
    over.replace = true;
    let done = use_part(&room.ctx, bot, &room.w, &empty.id, over)
        .await
        .unwrap();
    assert_eq!((done.changed.len(), done.skipped.len()), (3, 0));
    let error = room
        .send(&ids[0], true, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("The preset “No key” needs a key.") && error.contains("ask a person"),
        "{error}"
    );
    let step = room.step(&ids[0]).await.unwrap();
    assert!(step.error.unwrap().contains("needs a key"));
    assert_eq!(seen.lock().unwrap().len(), 2);
    // Taken off, each request has its own login again.
    let mut off = on(&top.id);
    off.remove = true;
    use_part(&room.ctx, bot, &room.w, &empty.id, off)
        .await
        .unwrap();
    let own = repo.get_request(&ids[2]).await.unwrap().auth;
    assert_eq!(
        (own["type"].as_str(), own.get("saved")),
        (Some("basic"), None)
    );
}

#[tokio::test]
async fn an_agent_sees_what_a_part_is_and_masked_values() {
    let (room, boss) = (room().await, user("boss"));
    let (me, bot) = (person(&boss), agent(&boss));
    let group = json!({"headers": [row("X-Api-Key", "k-secret"), row("X-Plain", "p")]});
    let group = room.part(me, ApiSavedKind::Headers, "Keys", group).await;
    let mut shown = get(&room.ctx, bot, &room.w, "keys").await.unwrap();
    assert_eq!(shown.data["headers"][0]["value"], api_secrets::MASK);
    assert_eq!(
        brief(&shown)["header_names"],
        json!(["X-Api-Key", "X-Plain"])
    );
    // The mask sent back keeps the value.
    shown.data["headers"][1]["value"] = json!("new");
    let change = UpsertApiSavedPartReq {
        data: Some(shown.data),
        ..Default::default()
    };
    update(&room.ctx, bot, &room.w, &group.id, change)
        .await
        .unwrap();
    let now = get(&room.ctx, me, &room.w, &group.id).await.unwrap();
    assert_eq!(
        now.data["headers"],
        json!([row("X-Api-Key", "k-secret"), row("X-Plain", "new")])
    );
}

#[test]
fn a_mask_sent_back_stands_for_the_value_of_its_own_row() {
    let masked = |key: &str| row(key, api_secrets::MASK);
    let stored = json!([
        row("X-Token", "one"),
        row("X-A", "a"),
        row("x-token", "two")
    ]);
    let back = [masked("X-Token"), masked("x-token")];
    let rows = unmasked(&back, &stored).unwrap();
    assert_eq!(rows, [row("X-Token", "one"), row("x-token", "two")]);
    let rows = unmasked(&[row("X-Token", "new"), masked("x-token")], &stored).unwrap();
    assert_eq!(rows[1], row("x-token", "two"));
    // One of the two is left: which one?
    for back in [masked("X-Token"), masked("X-Other-Token")] {
        let error = unmasked(&[back], &stored).unwrap_err();
        assert!(error.contains("Give its value"), "{error}");
    }
    // No header that is ever masked, so this is its text.
    let plain = [masked("X-Plain")];
    assert_eq!(unmasked(&plain, &stored).unwrap(), plain);
}

/// Scripts in another language on the way of a send and of an automation: they
/// run once approved, in one order with those in JavaScript, and a secret of
/// the environment stays a placeholder for them.
#[tokio::test]
async fn a_script_in_another_language_runs_with_a_send_and_an_automation() {
    use crate::script_run::{rights, test_host};
    use otto_core::api::ScriptLang::Shell;

    let (room, boss) = (room().await, user("boss"));
    let (base, seen) = service().await;
    let pool = room.desk.repo.pool();
    for insert in [
        "INSERT INTO users (id, username, password_hash, created_at) \
         VALUES ('boss', 'boss', '', '2026-01-01T00:00:00Z')",
        "INSERT INTO user_feature_grants (user_id, feature, capability) \
         VALUES ('boss', 'agents', 'edit')",
    ] {
        sqlx::query(insert).execute(pool).await.unwrap();
    }
    let env = NewApiEnvironment {
        workspace_id: "w".into(),
        name: "Local".into(),
        variables: json!({"base": base}),
        secret_keys: vec!["TOKEN".into()],
        k8s_route: None,
    };
    let env = room.desk.repo.create_environment(env).await.unwrap();
    room.desk.repo.set_active(&room.w, &env.id).await.unwrap();
    let blob = Blob::from([("TOKEN".to_string(), "an-invented-value".to_string())]);
    api_secrets::store_blob_async(room.ctx.secrets(), &api_secrets::env_ref(&env.id), &blob)
        .await
        .unwrap();

    let saved = "pm_header_set X-Token \"$(pm_var_get TOKEN)\"\npm_var_set seen \"$(pm_var_get TOKEN | wc -c | tr -d ' ')\"";
    let own = "pm.request.headers.upsert({key: 'X-Seen', value: pm.variables.get('seen')});";
    let after = "pm_test 'a status' test \"$(pm_response_code)\" = 200";
    let part = json!({"code": saved, "lang": "shell"});
    let part = room
        .part(person(&boss), ApiSavedKind::Script, "Token", part)
        .await;
    let extras = json!({
        "v": 1,
        "saved": {"pre": [part.id]},
        "scripts": {"pre": own, "post": after, "post_lang": "shell"},
    });
    let url = "{{base}}/orders";
    let id = room
        .request("w", "R", url, json!({"type": "none"}), extras)
        .await;
    if !test_host(Shell).await {
        return;
    }
    let new = "Preset “Token” failed: this script in Shell is new or has changed, and boss has";
    let error = room.send(&id, true, true).await.unwrap_err().to_string();
    assert!(error.contains(new), "{error}");
    let step = room.step(&id).await.unwrap();
    assert!(step.error.unwrap().contains(new));
    assert!(seen.lock().unwrap().is_empty());

    for code in [saved, after] {
        rights::approve(room.ctx.as_ref(), &boss.id, Shell, code)
            .await
            .unwrap();
    }
    let out = room.send(&id, true, true).await.unwrap();
    assert_eq!(out["script_tests"][0]["passed"], true, "{out}");
    let step = room.step(&id).await.unwrap();
    assert!(step.ok, "{step:?}");
    let heads = seen.lock().unwrap().clone();
    assert_eq!(heads.len(), 2);
    for head in heads {
        assert_eq!(sent(&head, "x-token"), ["an-invented-value"]);
        // What the script had was the line {{TOKEN}}.
        assert_eq!(sent(&head, "x-seen"), ["10"]);
    }

    // One that signs or computes with the secret would send something wrong.
    for (code, says) in [
        (
            "pm_header_set X-Hash \"$(pm_hmac_sha256 text \"$(pm_var_get TOKEN)\" hex)\"",
            "has no key to sign with",
        ),
        (
            "pm_header_set X-Text \"$(pm_var_get TOKEN | base64)\"",
            "computes with secret 'TOKEN'",
        ),
    ] {
        let extras = json!({"v": 1, "scripts": {"pre": code, "pre_lang": "shell"}});
        let id = room
            .request("w", code, url, json!({"type": "none"}), extras)
            .await;
        rights::approve(room.ctx.as_ref(), &boss.id, Shell, code)
            .await
            .unwrap();
        let error = room.send(&id, false, true).await.unwrap_err().to_string();
        assert!(error.contains(says), "{error}");
        assert!(error.contains("Signed token (JWT)"), "{error}");
    }
    assert_eq!(seen.lock().unwrap().len(), 2);
}
