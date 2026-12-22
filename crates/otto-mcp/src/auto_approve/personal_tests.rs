use super::*;
use crate::auto_approve::{audit_reason, call_for, covers, is_active_catalog_toggle};
use crate::auto_approve::{resolve, resolve_explained, rules_covering_tool, TARGET_CATEGORY};

const POST: &str = "slack_post_message";

fn account() -> Account<'static> {
    Account {
        team_id: "T1",
        team: "Acme",
        member_id: "U1",
        user: "alice",
    }
}

fn request(v: Value) -> CreateAutoApproveReq {
    serde_json::from_value(v).unwrap()
}

fn stored(n: NewAutoApproveRule) -> McpAutoApproveRule {
    McpAutoApproveRule {
        id: "broad".into(),
        name: n.name,
        enabled: n.enabled,
        scope: n.scope,
        workspace_id: n.workspace_id,
        session_id: n.session_id,
        target_kind: n.target_kind,
        target: n.target,
        allow_irreversible: n.allow_irreversible,
        note: n.note,
        args_match: n.args_match,
        created_by: n.created_by,
        created_at: "now".into(),
        updated_at: "now".into(),
    }
}

fn everywhere(tool: &str) -> McpAutoApproveRule {
    let req = request(
        json!({"scope":"global","target_kind":"tool","target":tool,"slack_as_me":{"team":"Acme"}}),
    );
    stored(everywhere_rule(req, "alice", &account()).unwrap())
}

fn one_channel() -> McpAutoApproveRule {
    let mut r = everywhere(POST);
    r.id = "channel".into();
    r.scope = SCOPE_WORKSPACE.into();
    r.workspace_id = Some("ws1".into());
    let filter = r.args_match.as_mut().unwrap();
    filter.insert("channel".into(), "C00000001".into());
    r
}

fn bound(channel: &str) -> Value {
    json!({"as":"user","team":"T1","slack_member_id":"U1","channel":channel,"text":"hi"})
}

#[test]
fn everywhere_covers_every_channel_and_dm_in_every_workspace() {
    let rules = [everywhere(POST)];
    for ws in [Some("ws1"), Some("ws2"), None] {
        for to in [
            "C00000001",
            "G00000001",
            "D00000001",
            "U00000009",
            "W00000009",
        ] {
            let hit = rule_for(&rules, "alice", POST, ws, &bound(to));
            assert_eq!(hit.map(|r| r.id.as_str()), Some("broad"), "{ws:?} {to}");
        }
        // A recipient the daemon did not resolve is never covered.
        for to in ["#daily", "daily", "@sam", "*", ""] {
            let hit = rule_for(&rules, "alice", POST, ws, &bound(to));
            assert!(hit.is_none(), "{to}");
        }
    }
}

#[test]
fn everywhere_is_one_persons_one_account_and_one_tool() {
    let rule = everywhere(POST);
    let hit = |r: &McpAutoApproveRule, user: &str, tool: &str, args: &Value| {
        rule_for(std::slice::from_ref(r), user, tool, Some("ws1"), args).is_some()
    };
    let args = bound("D00000001");
    assert!(hit(&rule, "alice", POST, &args));
    assert!(!hit(&rule, "bob", POST, &args), "another Otto user");
    for tool in ["slack_react", "slack_upload_file", "slack_mark_unread"] {
        assert!(!hit(&rule, "alice", tool, &args), "{tool}");
    }
    for (key, value) in [("team", "T2"), ("slack_member_id", "U7")] {
        let mut other = args.clone();
        other[key] = json!(value);
        assert!(!hit(&rule, "alice", POST, &other), "{key}");
        other.as_object_mut().unwrap().remove(key);
        assert!(!hit(&rule, "alice", POST, &other), "no {key}");
    }
    let mut off = rule.clone();
    off.enabled = false;
    assert!(!hit(&off, "alice", POST, &args));
}

/// Only the exact shape counts. A row with the wildcard in any other scope,
/// a missing field or an extra one covers nothing.
#[test]
fn a_malformed_broad_rule_covers_nothing() {
    let args = bound("C00000001");
    let covered =
        |r: McpAutoApproveRule| rule_for(&[r], "alice", POST, Some("ws1"), &args).is_some();
    let mut scoped = everywhere(POST);
    scoped.scope = SCOPE_WORKSPACE.into();
    scoped.workspace_id = Some("ws1".into());
    assert!(!covered(scoped));
    let mut session = everywhere(POST);
    session.scope = "session".into();
    assert!(!covered(session));
    let mut extra = everywhere(POST);
    let filter = extra.args_match.as_mut().unwrap();
    filter.insert("thread_ts".into(), "1.2".into());
    assert!(!covered(extra));
    let mut missing = everywhere(POST);
    missing.args_match.as_mut().unwrap().remove("team");
    assert!(!covered(missing));
    let mut category = everywhere(POST);
    category.target_kind = TARGET_CATEGORY.into();
    assert!(!covered(category));
    // A one-channel rule never turns global.
    let mut global = one_channel();
    global.scope = SCOPE_GLOBAL.into();
    global.workspace_id = None;
    assert!(!covered(global));
}

#[test]
fn the_one_channel_rule_still_works_and_is_recorded_first() {
    let rules = [everywhere(POST), one_channel()];
    let id = |ws: &str, to: &str| {
        rule_for(&rules, "alice", POST, Some(ws), &bound(to)).map(|r| r.id.as_str())
    };
    assert_eq!(id("ws1", "C00000001"), Some("channel"));
    assert_eq!(id("ws1", "C00000002"), Some("broad"));
    assert_eq!(id("ws2", "C00000001"), Some("broad"));
    let only = &rules[1..];
    for (ws, to) in [
        ("ws2", "C00000001"),
        ("ws1", "C00000002"),
        ("ws1", "D00000001"),
    ] {
        assert!(rule_for(only, "alice", POST, Some(ws), &bound(to)).is_none());
    }
}

/// The two kinds of rule never stand in for each other.
#[test]
fn bot_rules_and_personal_rules_never_cross() {
    let mut bot = everywhere(POST);
    bot.id = "bot".into();
    bot.args_match = None;
    let mut channels = bot.clone();
    channels.target_kind = TARGET_CATEGORY.into();
    channels.target = "Channels".into();
    let args = bound("C00000001");
    let ordinary = [bot.clone(), channels];
    assert!(rule_for(&ordinary, "alice", POST, Some("ws1"), &args).is_none());

    let personal = [everywhere(POST), one_channel()];
    let mut call = call_for(POST);
    call.workspace_id = Some("ws1");
    let post = json!({"channel":"#daily","text":"hi"});
    call.args = Some(&post);
    let (rule, miss) = resolve_explained(&personal, &call);
    assert!(rule.is_none());
    assert_eq!(miss, None, "a bot call is never told about a personal rule");
    // Even arguments that match field by field stay with `rule_for`.
    let exact = json!({"channel":"*","team":"T1","slack_member_id":"U1"});
    call.args = Some(&exact);
    assert!(covers(&personal[0], &call));
    assert!(resolve(&personal, &call).is_none());
    assert!(!is_active_catalog_toggle(&personal[0]));
    assert!(is_active_catalog_toggle(&bot));
}

#[test]
fn only_a_rule_that_compares_ids_costs_a_directory_request() {
    let broad = [everywhere(POST)];
    let need = |rules: &[McpAutoApproveRule], user: &str, ws: &str, me: bool| {
        needs_channel_id(rules, user, POST, Some(ws), me)
    };
    assert!(need(&broad, "alice", "ws1", true));
    assert!(need(&broad, "alice", "ws2", true), "any workspace");
    assert!(!need(&broad, "alice", "ws1", false), "a bot post");
    assert!(!need(&broad, "bob", "ws1", true), "another person");
    let channel = [one_channel()];
    assert!(need(&channel, "alice", "ws1", true));
    assert!(!need(&channel, "alice", "ws2", true));
    let mut bot = one_channel();
    bot.args_match = Some([(SLACK_BOT_CHANNEL.to_owned(), "C00000001".to_owned())].into());
    assert!(need(std::slice::from_ref(&bot), "bob", "ws1", false));
    assert!(!need(&[bot], "alice", "ws1", true));
}

#[test]
fn a_broad_request_names_no_account_and_only_the_two_tools() {
    let base =
        json!({"scope":"global","target_kind":"tool","target":"otto.slack_react","slack_as_me":{}});
    let made = everywhere_rule(request(base.clone()), "alice", &account()).unwrap();
    assert_eq!(made.target, "slack_react");
    assert_eq!(made.created_by, "alice");
    assert_eq!(
        made.name,
        "Slack reactions as alice in Acme, every channel and direct message"
    );
    assert_eq!(
        json!(made.args_match),
        json!({"team":"T1","slack_member_id":"U1","channel":"*"})
    );
    for (key, value) in [
        ("scope", json!("workspace")),
        ("workspace_id", json!("ws1")),
        ("session_id", json!("s1")),
        ("target_kind", json!("category")),
        ("target", json!("slack_upload_file")),
        ("target", json!("slack_mark_unread")),
        ("target", json!("create_pr")),
        ("allow_irreversible", json!(true)),
        (
            "args_match",
            json!({"team":"T1","slack_member_id":"U1","channel":"*"}),
        ),
    ] {
        let mut bad = base.clone();
        bad[key] = value;
        let refused = everywhere_rule(request(bad.clone()), "alice", &account());
        assert!(refused.is_err(), "{bad}");
    }
    // The account can never be sent along with the request.
    let mut named = base;
    named["slack_as_me"] = json!({"team":"T1","slack_member_id":"U9"});
    assert!(serde_json::from_value::<CreateAutoApproveReq>(named).is_err());
}

/// The wildcard is not something `args_match` can carry on its own.
#[test]
fn args_match_cannot_spell_the_broad_rule() {
    for scope in ["global", "workspace"] {
        let req = request(json!({
            "scope":scope, "workspace_id": (scope == "workspace").then_some("ws1"),
            "target_kind":"tool", "target":POST,
            "args_match":{"team":"T1","slack_member_id":"U1","channel":"*"}
        }));
        assert!(req.validate("alice", |_| false).is_err(), "{scope}");
    }
}

#[test]
fn the_audit_and_the_catalog_say_whose_account_it_is() {
    let rule = everywhere(POST);
    let reason = audit_reason(&rule);
    assert!(
        reason.contains("as Slack member U1 in T1, every channel and direct message"),
        "{reason}"
    );
    assert!(reason.ends_with("[rule broad]"), "{reason}");
    assert_eq!(
        rules_covering_tool(std::slice::from_ref(&rule), POST).len(),
        1
    );
    let own = catalog_ref(&rule, "alice");
    assert_eq!(
        own["slack_as_me"],
        json!({"team":"T1","slack_member_id":"U1","everywhere":true,"mine":true})
    );
    assert_eq!(own["narrowed"], true);
    assert_eq!(catalog_ref(&rule, "bob")["slack_as_me"]["mine"], false);
    let channel = catalog_ref(&one_channel(), "alice");
    assert_eq!(channel["slack_as_me"]["everywhere"], false);
    let mut bot = rule;
    bot.args_match = None;
    assert!(catalog_ref(&bot, "alice")["slack_as_me"].is_null());
}
