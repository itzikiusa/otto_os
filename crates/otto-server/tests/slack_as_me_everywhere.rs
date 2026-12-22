//! "As me, everywhere": a person lets agents post and react as them in Slack
//! without asking, through the REAL daemon router. Nothing reaches Slack: every
//! recipient is an id (a name would be a directory request), and an executed
//! call stops at its invalid Slack timestamp, before any transport.

use crate::slack_as_me::{boot, Daemon};
use otto_rbac::AuthRepo;
use otto_state::{NewPersonalAgent, PersonalAgentsRepo};
use serde_json::{json, Value};

const RULES: &str = "/mcp/auto-approve";
const POST: &str = "slack_post_message";
const REACT: &str = "slack_react";
const RECIPIENTS: [&str; 4] = ["C00000001", "G00000001", "D00000001", "U00000009"];

fn as_me(channel: &str) -> Value {
    json!({"workspace_id":"ws1","as":"user","team":"T1","channel":channel,
           "text":"hello","thread_ts":"invalid"})
}

fn reaction(channel: &str) -> Value {
    json!({"workspace_id":"ws1","as":"me","team":"T1","channel":channel,
           "ts":"invalid","name":"eyes"})
}

fn everywhere(tool: &str, team: Option<&str>) -> Value {
    json!({"scope":"global","target_kind":"tool","target":format!("otto.{tool}"),
           "slack_as_me":{"team":team}})
}

async fn daemon() -> Daemon {
    let d = boot().await;
    let tools = [POST, REACT, "slack_upload_file", "slack_mark_unread"];
    let body = Some(json!({"enabled":true,"tools":tools}));
    let (st, reply) = d.send("PATCH", &d.human, "/mcp/otto-server", body).await;
    assert_eq!(st, 200, "{reply}");
    d
}

async fn grant(d: &Daemon, tool: &str) -> Value {
    let body = Some(everywhere(tool, Some("T1")));
    let (st, rule) = d.send("POST", &d.human, RULES, body).await;
    assert_eq!(st, 201, "{rule}");
    rule
}

async fn rules(d: &Daemon) -> Value {
    d.send("GET", &d.human, RULES, None).await.1["rules"].clone()
}

fn asks(env: &Value, what: &str) {
    assert_eq!(env["decision"], "pending_approval", "{what}: {env}");
    assert_eq!(env["executed"], false, "{what}: {env}");
    assert!(env["auto_approved_by"].is_null(), "{what}: {env}");
}

/// The call ran under `rule`: it got as far as the route, which refused the
/// timestamp.
fn ran(env: &Value, rule: &Value, what: &str) {
    assert_eq!(env["auto_approved_by"]["id"], rule["id"], "{what}: {env}");
    let error = env["content"]["error"].as_str().unwrap_or_default();
    assert!(error.contains("not a Slack timestamp"), "{what}: {env}");
}

/// A second Otto user, connected to `member` in Acme.
async fn person(d: &Daemon, id: &str, root: bool, member: &str) -> String {
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, 'x', ?, ?, '2026-01-01T00:00:00Z')",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .bind(root)
    .execute(&d.pool)
    .await
    .unwrap();
    let index = json!([{"team_id":"T1","team":"Acme","url":"https://acme.slack.com/",
                        "user_id":member,"user":id,"added_at":""}]);
    let key = format!("slack-user-{id}");
    d.ctx.secrets.put(&key, &index.to_string()).unwrap();
    AuthRepo::new(d.pool.clone())
        .issue_api_token(&id.to_string(), Some("ui"))
        .await
        .unwrap()
        .0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_grant_covers_channels_and_dms_everywhere_until_it_is_turned_off() {
    let d = daemon().await;
    let agent = d.agent_session(json!({})).await;
    for to in RECIPIENTS {
        asks(&d.invoke(&agent, POST, as_me(to)).await, to);
    }
    let rule = grant(&d, POST).await;
    assert_eq!(rule["scope"], "global");
    assert_eq!(rule["created_by"], "alice");
    assert_eq!(
        rule["args_match"],
        json!({"team":"T1","slack_member_id":"U1","channel":"*"})
    );
    // A second Otto workspace: the grant is not tied to one.
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('ws2', 'other', '/tmp', '{}', 0, '2026-01-01T00:00:00Z')",
    )
    .execute(&d.pool)
    .await
    .unwrap();
    for ws in ["ws1", "ws2"] {
        for to in RECIPIENTS {
            let mut call = as_me(to);
            call["workspace_id"] = json!(ws);
            ran(&d.invoke(&agent, POST, call).await, &rule, to);
        }
    }
    // Every spelling of "as me" is the same person.
    for spelling in ["me", " user ", "me "] {
        let mut call = as_me("D00000001");
        call["as"] = json!(spelling);
        ran(&d.invoke(&agent, POST, call).await, &rule, spelling);
    }
    // One action at a time: reactions still ask until they have their own.
    asks(&d.invoke(&agent, REACT, reaction("C00000001")).await, REACT);
    let react = grant(&d, REACT).await;
    let env = d.invoke(&agent, REACT, reaction("D00000001")).await;
    ran(&env, &react, REACT);

    // Every such call is in the audit, naming the rule and the account.
    let id = rule["id"].as_str().unwrap();
    let path = format!("/mcp/audit?tool=otto.{POST}&rule_id={id}");
    let (_, audit) = d.send("GET", &d.human, &path, None).await;
    let rows = audit.as_array().unwrap();
    assert_eq!(rows.len(), 11, "{audit}");
    for row in rows {
        assert_eq!(row["decision"], "auto_approved", "{row}");
        let why = row["decision_reason"].as_str().unwrap();
        assert!(why.contains("as Slack member U1 in T1"), "{why}");
        assert!(why.contains(id), "{why}");
    }

    // The preview gives the same answer for a DM.
    let body = json!({"tool":format!("otto.{POST}"),"arguments":as_me("D00000001")});
    let (_, seen) = d
        .send(
            "POST",
            &d.human,
            "/mcp/auto-approve/slack-preview",
            Some(body),
        )
        .await;
    assert_eq!(seen["decision"], "matched", "{seen}");
    assert_eq!(seen["rule_id"], rule["id"], "{seen}");

    // Off (disabled, then deleted) asks again at once.
    let url = format!("{RULES}/{id}");
    for enabled in [false, true] {
        let body = Some(json!({"enabled":enabled}));
        let (st, reply) = d.send("PATCH", &d.human, &url, body).await;
        assert_eq!(st, 200, "{reply}");
        let env = d.invoke(&agent, POST, as_me("D00000002")).await;
        if enabled {
            ran(&env, &rule, "turned back on");
        } else {
            asks(&env, "disabled");
        }
    }
    assert_eq!(d.send("DELETE", &d.human, &url, None).await.0, 204);
    let env = d.invoke(&agent, POST, as_me("D00000003")).await;
    asks(&env, "deleted");
}

/// The reported confusion: "Bot auto-approved" says nothing about posts as
/// the person, whatever kind of rule covers the bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_rule_and_a_personal_grant_never_stand_in_for_each_other() {
    let d = daemon().await;
    let agent = d.agent_session(json!({})).await;
    let mut bot = as_me("C00000001");
    bot["as"] = json!("bot");
    let mut omitted = bot.clone();
    omitted.as_object_mut().unwrap().remove("as");
    // With only the personal grant, the bot still asks.
    let mine = grant(&d, POST).await;
    asks(&d.invoke(&agent, POST, bot.clone()).await, "bot");
    let url = format!("{RULES}/{}", mine["id"].as_str().unwrap());
    assert_eq!(d.send("DELETE", &d.human, &url, None).await.0, 204);
    // With only bot rules, the person still asks.
    for (kind, target) in [("tool", POST), ("category", "Channels")] {
        let body = json!({"scope":"global","target_kind":kind,"target":target});
        let (st, saved) = d.send("POST", &d.human, RULES, Some(body)).await;
        assert_eq!(st, 201, "{saved}");
    }
    for call in [bot, omitted] {
        let env = d.invoke(&agent, POST, call).await;
        assert_eq!(env["auto_approved_by"]["target"], POST, "{env}");
    }
    for to in RECIPIENTS {
        asks(&d.invoke(&agent, POST, as_me(to)).await, to);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_signed_in_person_can_grant_their_own_account() {
    let d = daemon().await;
    let agent = d.agent_session(json!({})).await;
    let mint =
        json!({"label":"client","scope":{"tools":null,"allow_writes":true,"workspace_id":null}});
    let (st, minted) = d.send("POST", &d.human, "/mcp/tokens", Some(mint)).await;
    assert_eq!(st, 200, "{minted}");
    let mcp = minted["token"].as_str().unwrap();
    let carol = person(&d, "carol", false, "U3").await;
    for (who, token) in [("agent", agent.as_str()), ("mcp", mcp), ("carol", &carol)] {
        let body = Some(everywhere(POST, Some("T1")));
        let (st, reply) = d.send("POST", token, RULES, body).await;
        assert_eq!(st, 403, "{who}: {reply}");
    }
    // The account is Otto's to fill in, never the request's.
    let mut named = everywhere(POST, Some("T1"));
    named["slack_as_me"]["slack_member_id"] = json!("U1");
    let mut spelled = everywhere(POST, None);
    spelled["slack_as_me"] = Value::Null;
    spelled["args_match"] = json!({"team":"T1","slack_member_id":"U1","channel":"*"});
    for bad in [
        named,
        spelled,
        everywhere("slack_upload_file", Some("T1")),
        everywhere("slack_mark_unread", Some("T1")),
    ] {
        let (st, reply) = d.send("POST", &d.human, RULES, Some(bad.clone())).await;
        assert!(st == 400 || st == 422, "{bad} {st}: {reply}");
    }
    // Two connected teams: say which, by name.
    let (st, reply) = d
        .send("POST", &d.human, RULES, Some(everywhere(POST, None)))
        .await;
    assert_eq!(st, 400, "{reply}");
    let why = reply["message"].as_str().unwrap();
    assert!(why.contains("Acme (T1), Globex (T2)"), "{why}");
    assert_eq!(rules(&d).await, json!([]));
    // One left: no need to. None left: say where to connect one.
    d.send("DELETE", &d.human, "/integrations/slack/me/T2", None)
        .await;
    let (st, rule) = d
        .send("POST", &d.human, RULES, Some(everywhere(POST, None)))
        .await;
    assert_eq!(st, 201, "{rule}");
    assert_eq!(rule["args_match"]["team"], "T1");
    d.send("DELETE", &d.human, "/integrations/slack/me/T1", None)
        .await;
    let (st, reply) = d
        .send("POST", &d.human, RULES, Some(everywhere(REACT, None)))
        .await;
    assert_eq!(st, 403, "{reply}");
    let why = reply["message"].as_str().unwrap();
    assert!(why.contains("Settings → Channels"), "{why}");
}

/// Bob is connected to the very same Slack member. His grant is still his.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_persons_grant_never_counts() {
    let d = daemon().await;
    let agent = d.agent_session(json!({})).await;
    let bob = person(&d, "bob", true, "U1").await;
    let body = Some(everywhere(POST, None));
    let (st, theirs) = d.send("POST", &bob, RULES, body).await;
    assert_eq!(st, 201, "{theirs}");
    assert_eq!(theirs["created_by"], "bob");
    asks(&d.invoke(&agent, POST, as_me("D00000001")).await, "bob's");
    // The catalog tells each of them whose it is.
    for (token, mine) in [(&bob, true), (&d.human, false)] {
        let (_, status) = d.send("GET", token, "/mcp/otto-server", None).await;
        let tools = status["tools"].as_array().unwrap();
        let name = format!("otto.{POST}");
        let tool = tools.iter().find(|t| t["name"] == name.as_str()).unwrap();
        let seen = &tool["auto_approved_by"][0]["slack_as_me"];
        assert_eq!(seen["everywhere"], true, "{tool}");
        assert_eq!(seen["mine"], mine, "{tool}");
        assert_eq!(tool["approval_exempt"], false, "{tool}");
    }
    // Nor can alice switch his back on.
    let url = format!("{RULES}/{}", theirs["id"].as_str().unwrap());
    let set = |on: bool| Some(json!({"enabled":on}));
    assert_eq!(d.send("PATCH", &d.human, &url, set(false)).await.0, 200);
    assert_eq!(d.send("PATCH", &d.human, &url, set(true)).await.0, 403);
}

/// The grant answers one question only. Everything else that would stop or
/// ask still does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_grant_overrides_no_other_gate() {
    let d = daemon().await;
    let agent = d.agent_session(json!({})).await;
    let rule = grant(&d, POST).await;

    // Uploads and read markers always ask.
    let folder = d.ctx.data_dir.join("project");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("report.pdf"), b"payload").unwrap();
    sqlx::query("UPDATE workspaces SET root_path=? WHERE id='ws1'")
        .bind(folder.to_str().unwrap())
        .execute(&d.pool)
        .await
        .unwrap();
    let upload =
        json!({"workspace_id":"ws1","channel":"D00000001","path":"report.pdf","team":"T1"});
    asks(
        &d.invoke(&agent, "slack_upload_file", upload).await,
        "upload",
    );
    let mark =
        json!({"workspace_id":"ws1","channel":"C00000001","team":"T1","ts":"1730800000.000200"});
    asks(&d.invoke(&agent, "slack_mark_unread", mark).await, "mark");

    // Another connected team was not granted.
    let mut other = as_me("C00000001");
    other["team"] = json!("T2");
    asks(&d.invoke(&agent, POST, other).await, "T2");
    // A caller never supplies the account.
    let mut forged = as_me("C00000001");
    forged["slack_member_id"] = json!("U1");
    let env = d.invoke(&agent, POST, forged).await;
    assert!(env["auto_approved_by"].is_null(), "{env}");
    assert_eq!(env["executed"], false, "{env}");
    // A message that is itself a sharing link is a sensitive action, for
    // the bot and the person alike.
    let mut link = as_me("C00000001");
    link["text"] = json!("https://docs.example.com/share/report");
    asks(&d.invoke(&agent, POST, link).await, "sharing link");

    // A personal agent's own rules win, and so does its team list.
    let repo = PersonalAgentsRepo::new(d.pool.clone());
    let mut new = NewPersonalAgent::defaults("ws1".into(), "Digest".into());
    new.created_by = Some("alice".into());
    let id = repo.create(new).await.unwrap().id;
    let own = d.agent_session(json!({"personal_agent":id})).await;
    let env = d.invoke(&own, POST, as_me("C00000001")).await;
    assert_eq!(env["decision"], "denied", "no team allowed: {env}");
    let configure = |rule: Option<&str>| {
        let rules = rule.map(|text| otto_state::AgentRule {
            id: "r".into(),
            text: text.into(),
            enforce: otto_server::personal_agent_policy::derive_enforcement(text),
        });
        let repo = repo.clone();
        let id = id.clone();
        async move {
            let mut cfg = repo.autonomy(&id).await.unwrap();
            cfg.slack_as_me_teams = vec!["T1".into()];
            cfg.rules = rules.into_iter().collect();
            repo.save_autonomy(&id, &cfg).await.unwrap();
        }
    };
    configure(None).await;
    let env = d.invoke(&own, POST, as_me("C00000001")).await;
    ran(&env, &rule, "an allowed agent with no rule");
    configure(Some("Ask before posting in Slack")).await;
    asks(&d.invoke(&own, POST, as_me("C00000001")).await, "its rule");
    configure(Some("Never post in Slack")).await;
    let env = d.invoke(&own, POST, as_me("C00000001")).await;
    assert_eq!(env["decision"], "denied", "{env}");

    // A read-only session, a read-only token and a token for other tools.
    let read_only = d.agent_session(json!({"read_only":true})).await;
    let env = d.invoke(&read_only, POST, as_me("C00000001")).await;
    assert_eq!(env["decision"], "denied", "{env}");
    for scope in [
        json!({"tools":null,"allow_writes":false,"workspace_id":null}),
        json!({"tools":[REACT],"allow_writes":true,"workspace_id":null}),
        json!({"tools":null,"allow_writes":true,"workspace_id":"ws9"}),
    ] {
        let body = Some(json!({"label":"client","scope":scope}));
        let (st, minted) = d.send("POST", &d.human, "/mcp/tokens", body).await;
        assert_eq!(st, 200, "{minted}");
        let token = minted["token"].as_str().unwrap();
        let env = d.invoke(token, POST, as_me("C00000001")).await;
        // A token for another workspace cannot even name this one.
        let refused = env["decision"] == "denied" || env["decision"] == "error";
        assert!(refused, "{scope}: {env}");
        assert_eq!(env["executed"], false, "{scope}: {env}");
        assert!(env["auto_approved_by"].is_null(), "{scope}: {env}");
    }

    // Disabling the tool stops the calls and drops the grant.
    let tools = |list: &[&str]| Some(json!({"tools":list}));
    let path = "/mcp/otto-server";
    d.send("PATCH", &d.human, path, tools(&[REACT])).await;
    let env = d.invoke(&agent, POST, as_me("C00000001")).await;
    assert_eq!(env["decision"], "denied", "{env}");
    d.send("PATCH", &d.human, path, tools(&[POST, REACT])).await;
    let env = d.invoke(&agent, POST, as_me("C00000004")).await;
    asks(&env, "enabled again");
}

/// Lending your account takes MCP Admin; taking it back never does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_takes_their_account_back_without_being_an_mcp_admin() {
    let d = daemon().await;
    let carol = person(&d, "carol", false, "U3").await;
    let may = async |capability: &str| {
        let body = json!({"grants":[{"feature":"mcp","capability":capability}]});
        let (st, reply) = d
            .send("PUT", &d.human, "/users/carol/grants", Some(body))
            .await;
        assert!((200..300).contains(&st), "{reply}");
    };
    let theirs = grant(&d, REACT).await;
    let bot = json!({"scope":"global","target_kind":"tool","target":POST});
    for cap in ["view", "none"] {
        may("admin").await;
        sqlx::query("DELETE FROM mcp_auto_approve_rules WHERE created_by = 'carol'")
            .execute(&d.pool)
            .await
            .unwrap();
        let mut own = Vec::new();
        for body in [everywhere(POST, None), everywhere(REACT, None), bot.clone()] {
            let (st, rule) = d.send("POST", &carol, RULES, Some(body)).await;
            assert_eq!(st, 201, "{rule}");
            own.push(format!("{RULES}/{}", rule["id"].as_str().unwrap()));
        }
        may(cap).await;
        let theirs = format!("{RULES}/{}", theirs["id"].as_str().unwrap());
        let off = json!({"enabled":false});
        for (method, url, body, want) in [
            ("PATCH", &own[0], Some(off.clone()), 200),
            ("PATCH", &own[0], Some(json!({"enabled":true})), 403),
            (
                "PATCH",
                &own[0],
                Some(json!({"name":"x","enabled":false})),
                403,
            ),
            ("DELETE", &own[1], None, 204),
            // Not a rule about their account, or not theirs.
            ("PATCH", &own[2], Some(off.clone()), 403),
            ("DELETE", &own[2], None, 403),
            ("PATCH", &theirs, Some(off.clone()), 403),
            ("DELETE", &theirs, None, 403),
        ] {
            let (st, reply) = d.send(method, &carol, url, body.clone()).await;
            assert_eq!(st, want, "{cap} {method} {body:?}: {reply}");
        }
        let (st, reply) = d
            .send("POST", &carol, RULES, Some(everywhere(REACT, None)))
            .await;
        assert_eq!(st, 403, "{reply}");
    }
}
