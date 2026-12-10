//! Argo CD slice of the outward MCP surface (`otto.argocd_*`, CI redesign
//! §10): two reads (no approval) and one action tool, `argocd_action`,
//! approval-gated by default (DANGEROUS + IRREVERSIBLE, like `k8s_action`).
//! Its route refuses an agent credential, so the governed path replays an
//! approved (or rule-approved) call as the person ([`super::GOVERNED_AS_PERSON`]);
//! the self-call carries the application name as `confirm_name` — the
//! approval is the confirmation. Connections are global rows (`pin_global`).

use otto_core::Error;
use serde_json::{json, Value};

use super::exec::{arg_str, opt_query, seg, SelfCall};

const CAT: &str = "Argo CD";

/// `argocd_action`'s actions: the tool's name → what the route runs.
/// Resource actions use Argo CD's own names (`promote` is Argo CD's
/// `resume`, which clears a Rollout's pause like `kubectl argo rollouts
/// promote`).
pub const ACTIONS: &[&str] = &[
    "sync",
    "refresh",
    "hard_refresh",
    "rollback",
    "stop_sync",
    "restart",
    "promote",
    "promote_full",
    "abort",
    "retry",
    "pause",
    "resume",
];

/// Tool specs appended to `otto_tool_specs()`.
pub fn specs() -> Vec<Value> {
    // Kept terse: ottod's tools/list byte budget.
    let conn = json!({"type":"string","description":"Connection id or name"});
    let s = json!({"type":"string"});
    vec![
        json!({"name":"otto.argocd_list_apps","mutating":false,"category":CAT,
            "description":"Argo CD applications: sync, health, revision, images, project, destination. No connection_id: the connections. Read-only.",
            "inputSchema":{"type":"object","properties":{"connection_id":s,"project":s,"q":s}}}),
        json!({"name":"otto.argocd_get_app","mutating":false,"category":CAT,
            "description":"One application: part = summary (history, conditions, resources, last sync) | tree | events | diff | rollouts. Read-only.",
            "inputSchema":{"type":"object","required":["connection_id","app"],"properties":{
                "connection_id":conn,"app":s,"part":s,"app_namespace":s}}}),
        json!({"name":"otto.argocd_action","mutating":true,"category":CAT,
            "description":"Act on an application as the person: action = sync (revision, prune, dry_run) | refresh | hard_refresh | rollback (id) | stop_sync | restart | promote | promote_full | abort | retry | pause | resume (resource: kind, default Rollout; name; namespace). Approval-gated.",
            "inputSchema":{"type":"object","required":["connection_id","app","action"],"properties":{
                "connection_id":conn,"app":s,"action":s,"app_namespace":s,"revision":s,
                "prune":{"type":"boolean"},"dry_run":{"type":"boolean"},"id":{"type":"integer"},
                "kind":s,"name":s,"namespace":s,"group":s,"version":s}}}),
    ]
}

/// Copy the listed arguments that are present into `body`.
fn copy(args: &Value, body: &mut Value, keys: &[&str]) {
    for k in keys {
        if let Some(v) = args.get(*k).filter(|v| !v.is_null()) {
            body[*k] = v.clone();
        }
    }
}

/// Map `argocd_*` tools to their `/api/v1/argocd/*` self-calls.
pub fn route_for(tool: &str, args: &Value) -> Result<SelfCall, Error> {
    let conns = "/api/v1/argocd/connections";
    if tool == "argocd_list_apps" {
        return Ok(match args.get("connection_id").and_then(Value::as_str) {
            None | Some("") => SelfCall::get(conns.into()),
            Some(id) => SelfCall::get(format!(
                "{conns}/{}/apps?{}",
                seg(id),
                opt_query(args, &[("project", "project"), ("q", "q")])
            )),
        });
    }
    let app = arg_str(args, "app")?;
    let base = format!(
        "{conns}/{}/apps/{}",
        seg(&arg_str(args, "connection_id")?),
        seg(&app)
    );
    let ns = opt_query(args, &[("app_namespace", "app_namespace")]);
    let at = |suffix: &str| {
        if ns.is_empty() {
            format!("{base}{suffix}")
        } else {
            format!("{base}{suffix}?{ns}")
        }
    };
    match tool {
        "argocd_get_app" => {
            let part = args
                .get("part")
                .and_then(Value::as_str)
                .unwrap_or("summary");
            let suffix = match part {
                "summary" | "" => "",
                "tree" => "/tree",
                "events" => "/events",
                "diff" => "/diff",
                "rollouts" => "/rollouts",
                other => {
                    return Err(Error::Invalid(format!(
                        "part '{other}' is not one of summary, tree, events, diff, rollouts"
                    )))
                }
            };
            Ok(SelfCall::get(at(suffix)))
        }
        "argocd_action" => {
            let action = arg_str(args, "action")?;
            let mut body = json!({ "confirm_name": app });
            let suffix = match action.as_str() {
                "sync" => {
                    copy(args, &mut body, &["revision", "prune", "dry_run"]);
                    "/sync"
                }
                "refresh" | "hard_refresh" => {
                    body = json!({ "hard": action == "hard_refresh" });
                    "/refresh"
                }
                "rollback" => {
                    body["id"] = args.get("id").cloned().ok_or_else(|| {
                        Error::Invalid("rollback needs id (a history entry)".into())
                    })?;
                    copy(args, &mut body, &["prune", "dry_run"]);
                    "/rollback"
                }
                "stop_sync" => "/stop",
                "restart" | "promote" | "promote_full" | "abort" | "retry" | "pause" | "resume" => {
                    body["action"] = json!(match action.as_str() {
                        "promote" => "resume",
                        "promote_full" => "promote-full",
                        other => other,
                    });
                    body["kind"] = args.get("kind").cloned().unwrap_or(json!("Rollout"));
                    body["name"] = json!(arg_str(args, "name")?);
                    copy(args, &mut body, &["namespace", "group", "version"]);
                    "/resource-action"
                }
                other => {
                    return Err(Error::Invalid(format!(
                        "action '{other}' is not one of {}",
                        ACTIONS.join(", ")
                    )))
                }
            };
            Ok(SelfCall::post(at(suffix), body))
        }
        other => Err(Error::Invalid(format!("unknown otto tool '{other}'"))),
    }
}

/// The approval card's line for `argocd_action`: what runs, on which
/// application, with every option that changes what happens.
pub fn dangerous_detail(tool: &str, args: &Value) -> Option<String> {
    if tool != "argocd_action" {
        return None;
    }
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("?");
    let on = |k: &str| args.get(k).and_then(Value::as_bool) == Some(true);
    let mut extra = Vec::new();
    if let Some(r) = args.get("revision").and_then(Value::as_str) {
        extra.push(format!("revision {r}"));
    }
    if on("prune") {
        extra.push("PRUNE (deletes resources)".into());
    }
    if on("dry_run") {
        extra.push("dry run".into());
    }
    if let Some(id) = args.get("id").filter(|v| !v.is_null()) {
        extra.push(format!("to history entry {id}"));
    }
    if let Some(n) = args.get("name").and_then(Value::as_str) {
        extra.push(format!(
            "{} {n}{}",
            args.get("kind")
                .and_then(Value::as_str)
                .unwrap_or("Rollout"),
            args.get("namespace")
                .and_then(Value::as_str)
                .map(|ns| format!(" in namespace '{ns}'"))
                .unwrap_or_default()
        ));
    }
    Some(format!(
        "Argo CD {} on application '{}' (connection '{}'), as you{}",
        s("action"),
        s("app"),
        s("connection_id"),
        if extra.is_empty() {
            String::new()
        } else {
            format!(" — {}", extra.join(", "))
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outward::{
        otto_tool_specs, pin_global, route_for as exec_route, Method, DANGEROUS, DEFAULT_ENABLED,
        GOVERNED_AS_PERSON, IRREVERSIBLE, NATIVE_SESSION_WRITERS, OPT_IN_READS, REF_ARGS,
    };

    #[test]
    fn argocd_tools_are_classified() {
        let all = otto_tool_specs();
        for (name, mutating) in [
            ("argocd_list_apps", false),
            ("argocd_get_app", false),
            ("argocd_action", true),
        ] {
            let spec = all
                .iter()
                .find(|s| s["name"] == format!("otto.{name}"))
                .unwrap_or_else(|| panic!("missing spec otto.{name}"));
            assert_eq!(spec["category"], json!(CAT));
            assert_eq!(spec["mutating"], json!(mutating), "{name}");
            // Reads: default-on, no approval. The action: approval-gated,
            // in the irreversible tier, replayed as the person once approved.
            assert_eq!(DEFAULT_ENABLED.contains(&name), !mutating, "{name}");
            assert!(!OPT_IN_READS.contains(&name), "{name}");
            for list in [DANGEROUS, IRREVERSIBLE, GOVERNED_AS_PERSON] {
                assert_eq!(list.contains(&name), mutating, "{name}");
            }
            // Served only through the governed bridge (`otto_argocd_*`).
            assert!(!NATIVE_SESSION_WRITERS.contains(&name), "{name}");
            assert!(pin_global(name), "{name}: connections are global rows");
            // A connection by name or id.
            assert!(
                REF_ARGS.contains(&(name, "connection_id", "argocd_connection")),
                "{name}"
            );
        }
    }

    #[test]
    fn reads_route_to_their_parts() {
        let get = |tool: &str, args: Value| {
            let call = exec_route(tool, &args).unwrap();
            assert_eq!(call.method, Method::Get, "{tool}");
            call.path
        };
        assert_eq!(
            get("argocd_list_apps", json!({})),
            "/api/v1/argocd/connections"
        );
        assert_eq!(
            get(
                "argocd_list_apps",
                json!({"connection_id":"c1","project":"team","q":"shop"})
            ),
            "/api/v1/argocd/connections/c1/apps?project=team&q=shop"
        );
        assert_eq!(
            get("argocd_get_app", json!({"connection_id":"c1","app":"shop"})),
            "/api/v1/argocd/connections/c1/apps/shop"
        );
        for part in ["tree", "events", "diff", "rollouts"] {
            assert_eq!(
                get(
                    "argocd_get_app",
                    json!({"connection_id":"c1","app":"shop","part":part,"app_namespace":"team"})
                ),
                format!("/api/v1/argocd/connections/c1/apps/shop/{part}?app_namespace=team")
            );
        }
        assert!(exec_route(
            "argocd_get_app",
            &json!({"connection_id":"c1","app":"shop","part":"logs"})
        )
        .is_err());
        assert!(exec_route("argocd_get_app", &json!({"connection_id":"c1"})).is_err());
    }

    #[test]
    fn every_action_posts_the_routes_body_with_the_app_as_confirmation() {
        let post = |args: Value| {
            let call = exec_route("argocd_action", &args).unwrap();
            assert_eq!(call.method, Method::Post);
            (call.path, call.body.unwrap())
        };
        let base = |a: &str| json!({"connection_id":"c1","app":"shop","action":a});
        let with = |a: &str, extra: Value| {
            let mut v = base(a);
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            v
        };
        let app = "/api/v1/argocd/connections/c1/apps/shop";
        assert_eq!(
            post(with(
                "sync",
                json!({"revision":"v2","prune":true,"dry_run":false,"junk":1})
            )),
            (
                format!("{app}/sync"),
                json!({"confirm_name":"shop","revision":"v2","prune":true,"dry_run":false})
            )
        );
        assert_eq!(
            post(base("refresh")),
            (format!("{app}/refresh"), json!({"hard":false}))
        );
        assert_eq!(
            post(base("hard_refresh")),
            (format!("{app}/refresh"), json!({"hard":true}))
        );
        assert_eq!(
            post(with("rollback", json!({"id":3}))),
            (
                format!("{app}/rollback"),
                json!({"confirm_name":"shop","id":3})
            )
        );
        assert!(
            exec_route("argocd_action", &base("rollback")).is_err(),
            "rollback needs id"
        );
        assert_eq!(
            post(base("stop_sync")),
            (format!("{app}/stop"), json!({"confirm_name":"shop"}))
        );
        for (tool_action, argo_action) in [
            ("promote", "resume"),
            ("promote_full", "promote-full"),
            ("abort", "abort"),
            ("retry", "retry"),
            ("pause", "pause"),
            ("resume", "resume"),
            ("restart", "restart"),
        ] {
            assert_eq!(
                post(with(tool_action, json!({"name":"web","namespace":"shop"}))),
                (
                    format!("{app}/resource-action"),
                    json!({"confirm_name":"shop","action":argo_action,"kind":"Rollout","name":"web","namespace":"shop"})
                ),
                "{tool_action}"
            );
        }
        let (_, b) = post(with("restart", json!({"name":"web","kind":"Deployment"})));
        assert_eq!(b["kind"], "Deployment");
        assert!(
            exec_route("argocd_action", &base("restart")).is_err(),
            "a resource action needs name"
        );
        assert!(exec_route("argocd_action", &base("delete")).is_err());
        let (path, _) = post(with("sync", json!({"app_namespace":"team"})));
        assert_eq!(path, format!("{app}/sync?app_namespace=team"));
    }

    #[test]
    fn the_approval_card_names_what_changes() {
        let d = dangerous_detail(
            "argocd_action",
            &json!({"connection_id":"c1","app":"shop","action":"sync","revision":"v2","prune":true}),
        )
        .unwrap();
        assert!(
            d.contains("sync")
                && d.contains("'shop'")
                && d.contains("revision v2")
                && d.contains("PRUNE"),
            "{d}"
        );
        let d = dangerous_detail(
            "argocd_action",
            &json!({"app":"shop","action":"promote","name":"web"}),
        )
        .unwrap();
        assert!(d.contains("Rollout web"), "{d}");
        assert!(dangerous_detail("argocd_get_app", &json!({})).is_none());
    }
}
