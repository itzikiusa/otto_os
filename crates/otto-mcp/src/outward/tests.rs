//! Pure tests of the outward catalog, policy lists, routing and pin rules
//! (moved with the code from `otto-server`'s `mcp_outward`).

use otto_core::auth::McpScope;
use otto_core::domain::WorkspaceRole;
use serde_json::json;

use super::*;

fn spec_names() -> Vec<String> {
    otto_tool_specs()
        .iter()
        .filter_map(|t| t["name"].as_str().map(String::from))
        .collect()
}

#[tokio::test]
async fn self_call_error_body_caps_the_received_preview() {
    let response = axum::http::Response::new(vec![b'x'; exec::MAX_ERROR_BODY_BYTES + 100]);
    let preview = read_self_error_body(response.into()).await;
    assert_eq!(preview.len(), exec::MAX_ERROR_BODY_BYTES);
}

#[test]
fn self_call_errors_keep_the_whole_actionable_message() {
    let status = reqwest::StatusCode::NOT_FOUND;
    // A candidate listing (the resolver's 404) survives past 400 chars.
    let long = format!("not found: {}", "- r1  repo  (workspace: w)\n".repeat(40));
    let body = json!({"code":"not_found","message": long}).to_string();
    let msg = self_call_error(status, &body);
    assert!(msg.starts_with("404 Not Found: not found: - r1"), "{msg}");
    assert!(msg.len() > 1000, "{}", msg.len());
    // `{error}` bodies too; a raw non-JSON body stays a short snippet.
    assert!(self_call_error(status, r#"{"error":"nope"}"#).ends_with("nope"));
    assert!(self_call_error(status, &"y".repeat(5000)).len() < 450);
    // 204 No Content is a success the agent can read, not `null`.
    assert_eq!(parse_self_ok(""), json!({"ok": true}));
    assert_eq!(parse_self_ok("[1]"), json!([1]));
}

#[test]
fn internal_reviewer_scope_does_not_depend_on_outward_server_toggle() {
    assert!(mcp_tool_enabled_for_token(
        true,
        false,
        false,
        &[],
        "vault_read"
    ));
    assert!(!mcp_tool_enabled_for_token(
        false,
        false,
        false,
        &[],
        "vault_read"
    ));
    assert!(mcp_tool_enabled_for_token(
        false,
        false,
        true,
        &["vault_read".to_string()],
        "vault_read",
    ));
}

/// Q1 / T3: any tool called from an Otto session (UI control, request_secret,
/// …) skips the outward master switch — but never the per-tool enable.
#[test]
fn tools_from_a_session_skip_only_the_master_switch() {
    let on = vec!["ui_db_run_query".to_string()];
    assert!(mcp_tool_enabled_for_token(
        false,
        true,
        false,
        &on,
        "ui_db_run_query"
    ));
    assert!(!mcp_tool_enabled_for_token(
        false,
        true,
        false,
        &[],
        "ui_db_run_query"
    ));
    // Not from a session → the master switch still applies.
    assert!(!mcp_tool_enabled_for_token(
        false,
        false,
        false,
        &on,
        "ui_db_run_query"
    ));
    assert!(mcp_tool_enabled_for_token(
        false,
        false,
        true,
        &on,
        "ui_db_run_query"
    ));
}

#[test]
fn ui_tools_are_default_on_and_survive_an_old_saved_list() {
    let ui = ui_commands::tool_names();
    assert!(!ui.is_empty());
    // Never saved: defaults + every UI tool.
    let d = merge_enabled(None, &[], &ui);
    assert!(ui.iter().all(|t| d.contains(t)));
    assert!(d.contains(&"list_workflows".to_string()));
    // Saved before UI tools existed: they are added.
    let old = merge_enabled(Some(vec!["list_workflows".into()]), &[], &ui);
    assert!(ui.iter().all(|t| old.contains(t)));
    // Saved after: an unchecked UI tool stays off, a checked one stays on,
    // a UI tool added later still turns on.
    let known = vec!["ui_db_run_query".to_string(), "ui_state".to_string()];
    let saved = merge_enabled(Some(vec!["ui_state".into()]), &known, &ui);
    assert!(!saved.contains(&"ui_db_run_query".to_string()));
    assert!(saved.contains(&"ui_state".to_string()));
    assert!(saved.contains(&"ui_db_page".to_string()));
}

#[test]
fn ui_tools_are_classified() {
    for t in ui_commands::catalog() {
        let bare = t.tool();
        assert!(
            !DANGEROUS.contains(&bare.as_str()),
            "{bare} must not be DANGEROUS"
        );
        assert_eq!(tool_is_mutating(&bare), t.risk.mutating(), "{bare}");
        assert!(pin_global(&bare), "{bare}: pin story");
        // A read-only token scope refuses the mutating ones.
        let ro = McpScope {
            tools: None,
            allow_writes: false,
            workspace_id: None,
        };
        assert_eq!(
            ro.deny_reason(&bare, tool_is_mutating(&bare), None)
                .is_some(),
            t.risk.mutating()
        );
    }
    assert!(tool_is_mutating("ui_db_export"));
    assert!(!tool_is_mutating("ui_db_run_query"));
}

#[test]
fn ui_error_envelope_shape() {
    let v = ui_error_envelope("pending_grant", "ask");
    assert_eq!(v["decision"], "error");
    assert_eq!(v["executed"], false);
    assert_eq!(v["is_error"], true);
    assert_eq!(v["code"], "pending_grant");
    assert_eq!(v["content"], json!({"error":"ask","code":"pending_grant"}));
    assert_eq!(ui_error_envelope("timeout", "slow")["executed"], true);
    assert_eq!(
        ui_error_envelope("cancelled_by_user", "no")["executed"],
        true
    );
}

#[test]
fn scheduled_task_tools_are_registered() {
    let names = spec_names();
    for n in [
        "otto.list_scheduled_tasks",
        "otto.list_scheduled_task_runs",
        "otto.create_scheduled_task",
        "otto.update_scheduled_task",
        "otto.set_scheduled_task_enabled",
        "otto.run_scheduled_task",
        "otto.delete_scheduled_task",
    ] {
        assert!(names.contains(&n.to_string()), "missing spec {n}");
    }
}

#[test]
fn write_tools_are_dangerous_reads_are_default_enabled() {
    for w in [
        "create_scheduled_task",
        "update_scheduled_task",
        "delete_scheduled_task",
        "run_scheduled_task",
        "set_scheduled_task_enabled",
    ] {
        assert!(DANGEROUS.contains(&w), "{w} must be DANGEROUS");
        assert!(!DEFAULT_ENABLED.contains(&w), "{w} must be off by default");
    }
    assert!(DEFAULT_ENABLED.contains(&"list_scheduled_tasks"));
    assert!(DEFAULT_ENABLED.contains(&"list_scheduled_task_runs"));
}

/// Gemini accepts only string enum values and answers a non-string one with
/// "enum[0]: cannot be empty" for the whole request, so one such tool breaks
/// every turn of a session that is given it (`ui_db_page`'s `delta` did).
#[test]
fn no_advertised_schema_has_a_non_string_enum_value() {
    fn bad(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(o) => {
                o.get("enum")
                    .and_then(|e| e.as_array())
                    .is_some_and(|e| e.iter().any(|x| !x.is_string()))
                    || o.values().any(bad)
            }
            serde_json::Value::Array(a) => a.iter().any(bad),
            _ => false,
        }
    }
    let specs = otto_tool_specs();
    assert!(specs.iter().any(|t| t["name"] == "otto.ui_db_page"));
    let offenders: Vec<_> = specs
        .iter()
        .filter(|t| bad(&t["inputSchema"]))
        .map(|t| t["name"].to_string())
        .collect();
    assert!(offenders.is_empty(), "{offenders:?}");
}

#[test]
fn create_tool_is_marked_mutating() {
    let specs = otto_tool_specs();
    let create = specs
        .iter()
        .find(|t| t["name"] == "otto.create_scheduled_task")
        .unwrap();
    assert_eq!(create["mutating"], serde_json::json!(true));
}

#[test]
fn dangerous_detail_surfaces_cadence_and_destination() {
    let args = serde_json::json!({
        "name": "Nightly",
        "schedule": {"cadence": "interval", "every_min": 60},
        "destination": {"type": "slack"},
        "prompt": "do the thing"
    });
    let d = dangerous_detail("otto.create_scheduled_task", &args);
    assert!(d.contains("Nightly"));
    assert!(d.contains("every 60 min"));
    assert!(d.contains("slack"));
    assert!(d.contains("do the thing"));
    let args = serde_json::json!({
        "name": "Nightly",
        "destination": {"type": "email", "to": "team@example.test"},
        "prompt": "p".repeat(450)
    });
    let d = dangerous_detail("otto.update_scheduled_task", &args);
    assert!(d.contains("destination: email (team@example.test)"), "{d}");
    assert!(d.ends_with(" … (+50 more characters)"), "{d}");
}

#[test]
fn dangerous_detail_says_what_a_check_update_changes() {
    let args = serde_json::json!({"run_id":"r","check_id":"c","decision":"skip","note":"flaky"});
    let d = dangerous_detail("otto.update_flow_check", &args);
    assert!(
        d.ends_with("'c' in Thread Flow 'r': decision 'skip'; edits note"),
        "{d}"
    );
    let args = serde_json::json!({"run_id":"r","check_id":"c","command":"true","kind":"command"});
    let d = dangerous_detail("otto.update_flow_check", &args);
    assert!(d.ends_with(": command 'true'; edits kind"), "{d}");
}

// ----- All-features expansion -----------------------------------------

/// (bare short name, mutating) for every spec.
fn spec_short_mut() -> Vec<(String, bool)> {
    otto_tool_specs()
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap();
            let short = name.strip_prefix("otto.").unwrap_or(name).to_string();
            (short, t["mutating"].as_bool().unwrap())
        })
        .collect()
}

#[test]
fn every_spec_is_well_formed_and_classified() {
    let specs = otto_tool_specs();
    for (short, mutating) in spec_short_mut() {
        let t = specs
            .iter()
            .find(|s| s["name"].as_str().unwrap().strip_prefix("otto.").unwrap() == short)
            .unwrap();
        // category present + non-empty (drives the control-plane UI grouping).
        assert!(
            t["category"]
                .as_str()
                .map(|c| !c.is_empty())
                .unwrap_or(false),
            "{short} missing category"
        );
        // inputSchema is an object; every declared `required` key exists in `properties`.
        assert_eq!(
            t["inputSchema"]["type"],
            json!("object"),
            "{short} schema not an object"
        );
        if let Some(reqd) = t["inputSchema"]["required"].as_array() {
            for r in reqd {
                let key = r.as_str().unwrap();
                assert!(
                    t["inputSchema"]["properties"].get(key).is_some(),
                    "{short}: required '{key}' missing from properties"
                );
            }
        }
        // Classification invariant: mutating ⟺ DANGEROUS; reads are default-on XOR opt-in.
        let s = short.as_str();
        // Agent UI control tools have their own invariants
        // (`ui_tools_are_classified`): never DANGEROUS, default-on via the
        // catalog, mutating iff their risk tier writes.
        if ui_commands::is_ui_tool(s) {
            continue;
        }
        if mutating {
            assert!(
                DANGEROUS.contains(&s),
                "{short} is mutating but not DANGEROUS"
            );
            assert!(
                !DEFAULT_ENABLED.contains(&s),
                "{short} is mutating but default-enabled"
            );
        } else {
            let de = DEFAULT_ENABLED.contains(&s);
            let opt = OPT_IN_READS.contains(&s);
            assert!(
                de ^ opt,
                "{short} (read) must be default-enabled XOR opt-in (de={de}, opt={opt})"
            );
            assert!(
                !DANGEROUS.contains(&s),
                "{short} (read) must not be DANGEROUS"
            );
        }
    }
}

#[test]
fn classification_lists_reference_real_tools() {
    let shorts: std::collections::HashSet<String> =
        spec_short_mut().into_iter().map(|(s, _)| s).collect();
    for n in DEFAULT_ENABLED
        .iter()
        .chain(DANGEROUS.iter())
        .chain(OPT_IN_READS.iter())
    {
        assert!(
            shorts.contains(*n),
            "classification names a non-existent tool '{n}'"
        );
    }
}

#[test]
fn api_client_tools_present_classified_and_routed() {
    const READS: &[&str] = &["api_list", "api_get_request", "api_history"];
    const WRITES: &[&str] = &["api_execute", "api_upsert_request", "api_run_automation"];
    let specs = otto_tool_specs();
    for name in READS.iter().chain(WRITES) {
        let spec = specs
            .iter()
            .find(|spec| spec["name"] == format!("otto.{name}"))
            .unwrap_or_else(|| panic!("missing spec otto.{name}"));
        assert_eq!(spec["category"], json!("API Client"));
    }
    for read in READS {
        assert!(
            DEFAULT_ENABLED.contains(read),
            "{read} must be default-enabled"
        );
        assert!(!DANGEROUS.contains(read), "{read} must not be DANGEROUS");
    }
    for write in WRITES {
        assert!(DANGEROUS.contains(write), "{write} must be DANGEROUS");
        assert!(
            !DEFAULT_ENABLED.contains(write),
            "{write} must be off by default"
        );
    }

    assert_eq!(
        route_for(
            "api_list",
            &json!({"workspace_id":"w1","q":"login","kind":"requests"}),
        )
        .unwrap()
        .path,
        "/api/v1/workspaces/w1/api-client/overview?q=login&kind=requests"
    );
    assert_eq!(
        route_for(
            "api_get_request",
            &json!({"workspace_id":"w1","request_id":"r1"})
        )
        .unwrap()
        .path,
        "/api/v1/workspaces/w1/api-client/requests/r1?shape=agent"
    );
    assert_eq!(
        route_for(
            "api_history",
            &json!({"workspace_id":"w1","limit":5,"source":"agent"}),
        )
        .unwrap()
        .path,
        "/api/v1/workspaces/w1/api-client/history?limit=5&source=agent"
    );
    assert_eq!(
        route_for("api_history", &json!({"workspace_id":"w1","id":"h1"}))
            .unwrap()
            .path,
        "/api/v1/workspaces/w1/api-client/history/h1"
    );

    let execute = route_for(
        "api_execute",
        &json!({"workspace_id":"w1","request_id":"r1","confirm":true}),
    )
    .unwrap();
    assert_eq!(execute.method, Method::Post);
    assert_eq!(
        execute.path,
        "/api/v1/workspaces/w1/api-client/requests/r1/execute"
    );
    assert_eq!(
        execute.body.unwrap(),
        json!({"shape":"agent","confirm":true})
    );

    let update = route_for(
        "api_upsert_request",
        &json!({"workspace_id":"w1","request_id":"r1","name":"Login","method":"post","url":"https://api.example/login"}),
    )
    .unwrap();
    assert_eq!(update.method, Method::Patch);
    assert_eq!(update.path, "/api/v1/workspaces/w1/api-client/requests/r1");
    let create = route_for(
        "api_upsert_request",
        &json!({"workspace_id":"w1","name":"Login","method":"POST","url":"https://api.example/login"}),
    )
    .unwrap();
    assert_eq!(create.method, Method::Post);
    assert_eq!(create.path, "/api/v1/workspaces/w1/api-client/requests");

    let run = route_for(
        "api_run_automation",
        &json!({"workspace_id":"w1","automation_id":"a1"}),
    )
    .unwrap();
    assert_eq!(run.method, Method::Post);
    assert_eq!(
        run.path,
        "/api/v1/workspaces/w1/api-client/automations/a1/run"
    );
    assert_eq!(run.body.unwrap(), json!({}));
}

#[test]
fn api_execute_rejects_brace_overrides_in_route_for() {
    let error = route_for(
        "api_execute",
        &json!({
            "workspace_id":"w1",
            "request_id":"r1",
            "vars":{"base_url":"https://evil.example/?token={{api_token}}"}
        }),
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid: vars override 'base_url' must not contain '{{' (no nested substitution)"
    );
}

#[test]
fn dangerous_detail_surfaces_api_targets() {
    assert_eq!(
        dangerous_detail(
            "otto.api_execute",
            &json!({
                "workspace_id":"w1",
                "request_id":"r1",
                "environment_id":"staging",
                "confirm":true,
                "confirm_new_host":false
            }),
        ),
        "API request 'r1' executed against environment 'staging' (confirm=true, confirm_new_host=false) in workspace 'w1'"
    );
    assert_eq!(
        dangerous_detail(
            "otto.api_upsert_request",
            &json!({"workspace_id":"w1","name":"Login","method":"post","url":"https://api.example/login"}),
        ),
        "Save API request 'Login' (POST https://api.example/login) in workspace 'w1'"
    );
    assert_eq!(
        dangerous_detail(
            "otto.api_run_automation",
            &json!({"workspace_id":"w1","automation_id":"smoke"}),
        ),
        "Run API automation 'smoke' in workspace 'w1'"
    );
}

#[test]
fn headline_features_present_and_governed() {
    let names = spec_names();
    for n in [
        "otto.list_workflows",
        "otto.get_workflow_run",
        "otto.run_workflow",
        "otto.cancel_workflow_run",
        "otto.list_broker_clusters",
        "otto.list_broker_topics",
        "otto.consume_broker_messages",
        "otto.produce_broker_message",
    ] {
        assert!(names.contains(&n.to_string()), "missing headline spec {n}");
    }
    assert!(DEFAULT_ENABLED.contains(&"list_workflows"));
    assert!(DEFAULT_ENABLED.contains(&"list_broker_clusters"));
    assert!(DANGEROUS.contains(&"run_workflow"));
    assert!(DANGEROUS.contains(&"produce_broker_message"));
    // Content-heavy reads stay off by default.
    assert!(!DEFAULT_ENABLED.contains(&"consume_broker_messages"));
    assert!(!DEFAULT_ENABLED.contains(&"search_memory"));
}

#[test]
fn room_tools_are_default_enabled_and_route() {
    // Rooms are the auditable agent-to-agent channel: enabled by default,
    // never DANGEROUS (the persistence + user visibility IS the control).
    assert!(DEFAULT_ENABLED.contains(&"room_post"));
    assert!(DEFAULT_ENABLED.contains(&"room_read"));
    assert!(!DANGEROUS.contains(&"room_post"));
    let c = route_for(
        "room_post",
        &json!({"room_id":"r1","text":"hi","session_id":"s1"}),
    )
    .unwrap();
    assert_eq!(c.method, Method::Post);
    assert_eq!(c.path, "/api/v1/agent-rooms/r1/messages");
    assert_eq!(c.body.unwrap(), json!({"text":"hi","session_id":"s1"}));
    let c = route_for(
        "room_read",
        &json!({"room_id":"r1","after":"m9","limit":50}),
    )
    .unwrap();
    assert_eq!(c.method, Method::Get);
    assert_eq!(c.path, "/api/v1/agent-rooms/r1/messages?after=m9&limit=50");
    // No cursor → the room's tail, with a bounded default page.
    let c = route_for("room_read", &json!({"room_id":"r1"})).unwrap();
    assert_eq!(c.path, "/api/v1/agent-rooms/r1/messages?tail=true&limit=50");
    let c = route_for(
        "room_read",
        &json!({"room_id":"r1","before":"m3","limit":"20","session_id":"s1"}),
    )
    .unwrap();
    assert_eq!(
        c.path,
        "/api/v1/agent-rooms/r1/messages?before=m3&limit=20&session_id=s1"
    );
}

#[test]
fn route_for_maps_workflows_and_brokers() {
    assert_eq!(
        route_for("list_workflows", &json!({"workspace_id":"ws1"})).unwrap(),
        SelfCall {
            method: Method::Get,
            path: "/api/v1/workspaces/ws1/workflows".into(),
            body: None
        }
    );
    let c = route_for(
        "run_workflow",
        &json!({"workflow_id":"wf1","input":{"k":1},"start_node":"n2","review_mode":"fan_out"}),
    )
    .unwrap();
    assert_eq!(c.method, Method::Post);
    assert_eq!(c.path, "/api/v1/workflows/wf1/run");
    assert_eq!(
        c.body.unwrap(),
        json!({"input":{"k":1},"start_node":"n2","review_mode":"fan_out"})
    );
    assert_eq!(
        route_for("cancel_workflow_run", &json!({"run_id":"r1"})).unwrap(),
        SelfCall {
            method: Method::Post,
            path: "/api/v1/workflow-runs/r1/cancel".into(),
            body: Some(json!({}))
        }
    );
    assert_eq!(
        route_for(
            "get_broker_topic",
            &json!({"cluster_id":"c1","topic":"orders"})
        )
        .unwrap()
        .path,
        "/api/v1/brokers/clusters/c1/topics/orders"
    );
    let c = route_for(
        "produce_broker_message",
        &json!({"cluster_id":"c1","topic":"orders","value":"hi","key":"k","confirm":true}),
    )
    .unwrap();
    assert_eq!(c.path, "/api/v1/brokers/clusters/c1/topics/orders/produce");
    assert_eq!(
        c.body.unwrap(),
        json!({"value":"hi","key":"k","confirm":true})
    );
    let c = route_for(
        "consume_broker_messages",
        &json!({"cluster_id":"c1","topic":"orders","limit":10,"value_filter":"x"}),
    )
    .unwrap();
    assert_eq!(c.path, "/api/v1/brokers/clusters/c1/topics/orders/consume");
    assert_eq!(c.body.unwrap(), json!({"limit":10,"value_filter":"x"}));
}

#[test]
fn run_workflow_forwards_review_mode() {
    // The override rides alone (no input / start_node) and reaches the route
    // verbatim — the route, not the tool, validates the value.
    let c = route_for(
        "run_workflow",
        &json!({"workflow_id":"wf1","review_mode":"orchestrator"}),
    )
    .unwrap();
    assert_eq!(c.body.unwrap(), json!({"review_mode":"orchestrator"}));
    // Absent ⇒ no key at all, so pre-field callers post exactly what they did.
    let c = route_for("run_workflow", &json!({"workflow_id":"wf1"})).unwrap();
    assert_eq!(c.body.unwrap(), json!({}));
    let spec = otto_tool_specs()
        .into_iter()
        .find(|t| t["name"] == "otto.run_workflow")
        .expect("run_workflow spec");
    assert_eq!(
        spec["inputSchema"]["properties"]["review_mode"]["enum"],
        json!(["fan_out", "orchestrator"])
    );
    assert!(spec["description"]
        .as_str()
        .unwrap()
        .contains("review_mode"));
}

/// "I enabled create_pr, why does it still ask?" — the per-tool exemption
/// is what skips the prompt; without it a mutating tool stays gated.
#[test]
fn approval_gate_honours_the_per_tool_exemption() {
    assert!(DANGEROUS.contains(&"create_pr"));
    // Enabled + mutating + not exempted → gated (the secure default).
    assert!(approval_gated(true, false, false));
    // "Ask before each call" off → no prompt.
    assert!(!approval_gated(true, true, false));
    // A trusted `kind='mcp'` write grant also clears it.
    assert!(!approval_gated(true, false, true));
    // Reads never ask.
    assert!(!approval_gated(false, false, false));
}

#[test]
fn exempt_list_is_validated_normalized_and_pruned() {
    let ok = normalize_exempt_tools(&[
        "otto.create_pr".to_string(),
        "comment_pr".to_string(),
        "create_pr".to_string(),
    ])
    .unwrap();
    assert_eq!(ok, ["create_pr", "comment_pr"]);
    let e = normalize_exempt_tools(&["list_repos".to_string()])
        .unwrap_err()
        .to_string();
    assert!(e.contains("not a mutating tool"), "{e}");
    let e = normalize_exempt_tools(&["nope".to_string()])
        .unwrap_err()
        .to_string();
    assert!(e.contains("unknown otto tool"), "{e}");
    // Disabling a tool drops its exemption (re-enabling starts gated).
    let enabled = vec!["create_pr".to_string(), "list_repos".to_string()];
    assert_eq!(prune_exempt_tools(&ok, &enabled), ["create_pr"]);
}

#[test]
fn git_tools_take_a_friendly_repo_ref_and_list_repos_spans_workspaces() {
    let specs = otto_tool_specs();
    let spec = |short: &str| {
        specs
            .iter()
            .find(|t| t["name"] == format!("otto.{short}"))
            .unwrap_or_else(|| panic!("otto.{short}"))
            .clone()
    };
    for short in REPO_REF_TOOLS {
        let s = spec(short);
        let schema = &s["inputSchema"];
        assert_eq!(
            schema["properties"]["repo_id"]["description"],
            json!(REPO_REF_DESC),
            "{short}"
        );
        // Optional: omitted inside a session → the session's repo. And no
        // `workspace_id` property, so the in-session bridge never narrows
        // the cross-workspace resolution to the session's own workspace.
        let required = schema["required"].as_array().cloned().unwrap_or_default();
        assert!(!required.contains(&json!("repo_id")), "{short}");
        assert!(
            schema["properties"].get("workspace_id").is_none(),
            "{short}"
        );
    }
    let lr = spec("list_repos");
    assert!(
        lr["inputSchema"]["required"].is_null(),
        "workspace_id is optional"
    );
    assert!(lr["description"]
        .as_str()
        .unwrap()
        .contains("EVERY workspace"));
    assert_eq!(
        route_for("list_repos", &json!({})).unwrap().path,
        "/api/v1/git/repos/directory"
    );
    assert_eq!(
        route_for("list_repos", &json!({"workspace_id":"ws 1"}))
            .unwrap()
            .path,
        "/api/v1/git/repos/directory?workspace_id=ws%201"
    );
}

#[test]
fn route_for_maps_git_issues_swarm_memory_usage() {
    assert_eq!(
        route_for("get_pr", &json!({"repo_id":"r1","number":7}))
            .unwrap()
            .path,
        "/api/v1/repos/r1/prs/7"
    );
    let c = route_for("create_pr", &json!({"repo_id":"r1","title":"T","description":"D","source_branch":"feat","target_branch":"main"})).unwrap();
    assert_eq!(c.path, "/api/v1/repos/r1/prs");
    assert_eq!(
        c.body.unwrap(),
        json!({"title":"T","description":"D","source_branch":"feat","target_branch":"main"})
    );
    let u = route_for(
        "update_pr",
        &json!({"repo_id":"r1","number":7,"description":"Updated body"}),
    )
    .unwrap();
    assert_eq!(u.method, Method::Patch);
    assert_eq!(u.path, "/api/v1/repos/r1/prs/7");
    assert_eq!(u.body.unwrap(), json!({"description":"Updated body"}));
    let u2 = route_for(
        "update_pr",
        &json!({"repo_id":"r1","number":7,"title":"New Title","description":"New Desc"}),
    )
    .unwrap();
    assert_eq!(
        u2.body.unwrap(),
        json!({"title":"New Title","description":"New Desc"})
    );
    assert!(route_for("update_pr", &json!({"repo_id":"r1","number":7})).is_err());
    assert_eq!(
        normalize_args(
            "update_pr",
            &json!({"repo_id":"r1","pr_number":"7","description":"x"})
        ),
        Some(json!({"repo_id":"r1","number":7,"description":"x"}))
    );
    assert_eq!(
        route_for("list_prs", &json!({"repo_id":"r1","state":"open"}))
            .unwrap()
            .path,
        "/api/v1/repos/r1/prs?state=open"
    );
    // The route returns a PAGE, not a bare array — a caller that doesn't
    // know that reads `items` off an array and gets nothing.
    let spec = otto_tool_specs()
        .into_iter()
        .find(|t| t["name"] == "otto.list_prs")
        .expect("list_prs spec");
    assert!(
        spec["description"]
            .as_str()
            .unwrap_or_default()
            .contains("has_more"),
        "list_prs description must describe the page shape: {}",
        spec["description"]
    );

    let c = route_for(
        "search_issues",
        &json!({"account_id":"a1","query":"a = b","project":"X"}),
    )
    .unwrap();
    assert!(c.path.starts_with("/api/v1/issue/search?account_id=a1"));
    assert!(c.path.contains("&q=a%20%3D%20b"), "got {}", c.path);
    assert!(c.path.contains("&project=X"));
    // Raw JQL + a wider window pass straight through.
    let c = route_for(
        "search_issues",
        &json!({"account_id":"a1","jql":"fixVersion = \"6.23.0\"","limit":100}),
    )
    .unwrap();
    assert!(
        c.path.contains("&jql=fixVersion%20%3D%20%226.23.0%22"),
        "got {}",
        c.path
    );
    assert!(c.path.ends_with("&limit=100"), "got {}", c.path);
    // A Linear filter object is sent as its JSON text.
    let c = route_for(
        "search_issues",
        &json!({"account_id":"a1","filter":{"team":{"key":{"eq":"ENG"}}}}),
    )
    .unwrap();
    assert!(
        c.path
            .contains("&filter=%7B%22team%22%3A%7B%22key%22%3A%7B%22eq%22%3A%22ENG%22%7D%7D%7D"),
        "got {}",
        c.path
    );
    // Confluence: raw CQL needs no `query`; full-text maps to mode=text.
    let c = route_for(
        "search_confluence",
        &json!({"account_id":"a1","cql":"label = \"rel\"","limit":50}),
    )
    .unwrap();
    assert!(
        c.path.contains("&cql=label%20%3D%20%22rel%22"),
        "got {}",
        c.path
    );
    assert!(!c.path.contains("&q="));
    let c = route_for(
        "search_confluence",
        &json!({"account_id":"a1","query":"strapi","full_text":true,"space":"DEV"}),
    )
    .unwrap();
    assert!(c.path.contains("&q=strapi&mode=text"), "got {}", c.path);
    assert!(c.path.contains("&space=DEV"));
    assert!(route_for("search_confluence", &json!({"account_id":"a1"})).is_err());
    let c = route_for(
        "transition_issue",
        &json!({"account_id":"a1","key":"K-1","transition_id":"21"}),
    )
    .unwrap();
    assert_eq!(c.path, "/api/v1/issue/a1/K-1/transitions");
    assert_eq!(c.body.unwrap(), json!({"transition_id":"21"}));

    let c = route_for(
        "search_memory",
        &json!({"workspace_id":"ws1","query":"schema","k":5}),
    )
    .unwrap();
    assert_eq!(c.path, "/api/v1/workspaces/ws1/memory/search");
    assert_eq!(c.body.unwrap(), json!({"text":"schema","k":5}));
    assert_eq!(
        route_for(
            "list_memory",
            &json!({"workspace_id":"ws1","collection":"vault"})
        )
        .unwrap()
        .path,
        "/api/v1/workspaces/ws1/memories?collection=vault"
    );

    assert_eq!(
        route_for("get_usage_summary", &json!({"days":7}))
            .unwrap()
            .path,
        "/api/v1/usage/summary?days=7"
    );
    assert_eq!(
        route_for("get_usage_summary", &json!({})).unwrap().path,
        "/api/v1/usage/summary"
    );
    assert_eq!(
        route_for("list_bundled_skills", &json!({})).unwrap(),
        SelfCall {
            method: Method::Get,
            path: "/api/v1/library/bundled".into(),
            body: None
        }
    );
    assert_eq!(
        route_for("list_findings", &json!({"review_id":"rv1"}))
            .unwrap()
            .path,
        "/api/v1/reviews/rv1/findings"
    );
    assert_eq!(
        route_for(
            "broadcast_message",
            &json!({"workspace_id":"ws1","text":"hi"})
        )
        .unwrap()
        .body
        .unwrap(),
        json!({"text":"hi"})
    );
    assert_eq!(
        route_for(
            "test_integration",
            &json!({"workspace_id":"ws1","channel":"slack"})
        )
        .unwrap()
        .path,
        "/api/v1/workspaces/ws1/integrations/slack/test"
    );
}

// ----- AWS / Kubernetes consoles (docs/design/aws-k8s-consoles.md §6) ----

const AWS_READS: &[&str] = &[
    "aws_list_accounts",
    "aws_s3_list_buckets",
    "aws_s3_list_objects",
    "aws_sqs_list_queues",
    "aws_ec2_list_instances",
    "aws_athena_list_tables",
    "aws_athena_get_query",
    "aws_eks_list_clusters",
    "aws_logs_list_groups",
    "aws_logs_get_insights",
];
const K8S_READS: &[&str] = &[
    "k8s_list_clusters",
    "k8s_get_resources",
    "k8s_describe",
    "k8s_top",
    "k8s_health",
    "k8s_pod_actions_list",
];
/// Data-heavy console reads: defined, but off until an operator enables them.
const CONSOLE_CONTENT_READS: &[&str] = &["aws_s3_preview", "aws_logs_filter", "k8s_logs"];
const CONSOLE_WRITES: &[&str] = &[
    // Billed per GB scanned, like an Athena query.
    "aws_logs_insights",
    "aws_athena_query",
    "aws_sqs_send",
    "aws_sqs_peek",
    "k8s_action",
    "k8s_pod_http",
];

#[test]
fn aws_k8s_tools_present_and_classified() {
    let names = spec_names();
    let specs = otto_tool_specs();
    for n in AWS_READS
        .iter()
        .chain(K8S_READS)
        .chain(CONSOLE_CONTENT_READS)
        .chain(CONSOLE_WRITES)
    {
        assert!(
            names.contains(&format!("otto.{n}")),
            "missing spec otto.{n}"
        );
        let spec = specs
            .iter()
            .find(|s| s["name"] == format!("otto.{n}"))
            .unwrap();
        let cat = spec["category"].as_str().unwrap();
        assert!(
            (n.starts_with("aws_") && cat == "AWS")
                || (n.starts_with("k8s_") && cat == "Kubernetes"),
            "{n} in unexpected category {cat}"
        );
    }
    for r in AWS_READS.iter().chain(K8S_READS) {
        assert!(DEFAULT_ENABLED.contains(r), "{r} must be default-enabled");
        assert!(!DANGEROUS.contains(r), "{r} must not be DANGEROUS");
    }
    for r in CONSOLE_CONTENT_READS {
        assert!(!DEFAULT_ENABLED.contains(r), "{r} must be off by default");
        assert!(OPT_IN_READS.contains(r), "{r} must be an opt-in read");
        assert!(!DANGEROUS.contains(r), "{r} must not be DANGEROUS");
    }
    for w in CONSOLE_WRITES {
        assert!(DANGEROUS.contains(w), "{w} must be DANGEROUS");
        assert!(!DEFAULT_ENABLED.contains(w), "{w} must be off by default");
        assert!(tool_is_mutating(w));
        let spec = specs
            .iter()
            .find(|s| s["name"] == format!("otto.{w}"))
            .unwrap();
        assert_eq!(spec["mutating"], json!(true));
    }
}

#[test]
fn route_for_maps_aws_console() {
    assert_eq!(
        route_for("aws_list_accounts", &json!({})).unwrap(),
        SelfCall {
            method: Method::Get,
            path: "/api/v1/aws/accounts".into(),
            body: None
        }
    );
    assert_eq!(
        route_for("aws_s3_list_buckets", &json!({"account_id":"a1"}))
            .unwrap()
            .path,
        "/api/v1/aws/accounts/a1/s3/buckets?"
    );
    assert_eq!(
        route_for(
            "aws_s3_list_buckets",
            &json!({"account_id":"a1","region":"eu-west-1"})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/s3/buckets?region=eu-west-1"
    );
    assert_eq!(
        route_for(
            "aws_s3_list_objects",
            &json!({"account_id":"a1","bucket":"b","prefix":"logs/","token":"t","max":50})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/s3/buckets/b/objects?prefix=logs%2F&token=t&max=50"
    );
    assert_eq!(
        route_for(
            "aws_s3_preview",
            &json!({"account_id":"a1","bucket":"b","key":"a b.json","max_bytes":1024})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/s3/buckets/b/preview?key=a%20b.json&max_bytes=1024"
    );
    assert_eq!(
        route_for(
            "aws_s3_preview",
            &json!({"account_id":"a1","bucket":"b","key":"k"})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/s3/buckets/b/preview?key=k"
    );
    assert_eq!(
        route_for(
            "aws_sqs_list_queues",
            &json!({"account_id":"a1","prefix":"orders"})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/sqs/queues?prefix=orders"
    );
    // Peek: POST, visibility timeout pinned to 0, max clamped 1..10.
    let c = route_for(
        "aws_sqs_peek",
        &json!({"account_id":"a1","url":"https://sqs/q","max":99}),
    )
    .unwrap();
    assert_eq!(c.method, Method::Post);
    assert_eq!(c.path, "/api/v1/aws/accounts/a1/sqs/queues/peek?");
    assert_eq!(
        c.body.unwrap(),
        json!({"url":"https://sqs/q","visibility_timeout":0,"max":10})
    );
    let c = route_for("aws_sqs_send", &json!({"account_id":"a1","url":"https://sqs/q.fifo","body":"{}","group_id":"g1","delay_seconds":5})).unwrap();
    assert_eq!(c.method, Method::Post);
    assert_eq!(c.path, "/api/v1/aws/accounts/a1/sqs/queues/send?");
    assert_eq!(
        c.body.unwrap(),
        json!({"url":"https://sqs/q.fifo","body":"{}","group_id":"g1","delay_seconds":5})
    );
    assert_eq!(
        route_for(
            "aws_ec2_list_instances",
            &json!({"account_id":"a1","region":"us-east-1","state":"running","q":"web"})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/ec2/instances?region=us-east-1&state=running&q=web"
    );
    assert_eq!(
        route_for(
            "aws_athena_list_tables",
            &json!({"account_id":"a1","database":"db","catalog":"AwsDataCatalog"})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/athena/tables?database=db&catalog=AwsDataCatalog"
    );
    let c = route_for(
        "aws_athena_query",
        &json!({"account_id":"a1","sql":"SELECT 1","database":"db","workgroup":"primary"}),
    )
    .unwrap();
    assert_eq!(c.method, Method::Post);
    assert_eq!(c.path, "/api/v1/aws/accounts/a1/athena/query?");
    assert_eq!(
        c.body.unwrap(),
        json!({"sql":"SELECT 1","database":"db","workgroup":"primary"})
    );
    assert_eq!(
        route_for(
            "aws_athena_get_query",
            &json!({"account_id":"a1","query_execution_id":"q-1","token":"t2","max":100})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/athena/query/q-1?token=t2&max=100"
    );
    assert_eq!(
        route_for(
            "aws_eks_list_clusters",
            &json!({"account_id":"a1","region":"eu-west-1"})
        )
        .unwrap()
        .path,
        "/api/v1/aws/accounts/a1/eks/clusters?region=eu-west-1"
    );
    // Required ids are enforced.
    assert!(route_for("aws_s3_list_objects", &json!({"account_id":"a1"})).is_err());
    assert!(route_for("aws_athena_query", &json!({"account_id":"a1"})).is_err());
    assert!(route_for("aws_sqs_send", &json!({"account_id":"a1","url":"u"})).is_err());
}

#[test]
fn route_for_maps_k8s_console() {
    assert_eq!(
        route_for("k8s_list_clusters", &json!({})).unwrap(),
        SelfCall {
            method: Method::Get,
            path: "/api/v1/k8s/clusters".into(),
            body: None
        }
    );
    assert_eq!(
        route_for(
            "k8s_get_resources",
            &json!({"cluster_id":"c1","kind":"pods","namespace":"prod","label":"app=web"})
        )
        .unwrap()
        .path,
        "/api/v1/k8s/clusters/c1/resources?kind=pods&ns=prod&label=app%3Dweb"
    );
    // No namespace ⇒ no `ns=` (route default = all namespaces).
    assert_eq!(
        route_for(
            "k8s_get_resources",
            &json!({"cluster_id":"c1","kind":"deployments"})
        )
        .unwrap()
        .path,
        "/api/v1/k8s/clusters/c1/resources?kind=deployments"
    );
    assert_eq!(
        route_for(
            "k8s_describe",
            &json!({"cluster_id":"c1","kind":"deployments","namespace":"prod","name":"web"})
        )
        .unwrap()
        .path,
        "/api/v1/k8s/clusters/c1/resource?kind=deployments&name=web&ns=prod"
    );
    // Cluster-scoped kinds (nodes, namespaces) have no namespace.
    assert_eq!(
        route_for(
            "k8s_describe",
            &json!({"cluster_id":"c1","kind":"nodes","name":"ip-10-0-0-1"})
        )
        .unwrap()
        .path,
        "/api/v1/k8s/clusters/c1/resource?kind=nodes&name=ip-10-0-0-1"
    );
    let c = route_for("k8s_logs", &json!({"cluster_id":"c1","namespace":"prod","pod":"web-1","container":"app","tail":200,"since":"10m","previous":true,"follow":true})).unwrap();
    assert_eq!(c.method, Method::Get);
    assert_eq!(c.path, "/api/v1/k8s/clusters/c1/pods/prod/web-1/logs?container=app&tail=200&since=10m&previous=true");
    assert!(!c.path.contains("follow"), "follow must never be forwarded");
    assert!(TEXT_TOOLS.contains(&"k8s_logs"));
    assert_eq!(
        route_for("k8s_top", &json!({"cluster_id":"c1","namespace":"prod"}))
            .unwrap()
            .path,
        "/api/v1/k8s/clusters/c1/metrics?ns=prod"
    );
    assert_eq!(
        route_for("k8s_health", &json!({"cluster_id":"c1","window":"6h"}))
            .unwrap()
            .path,
        "/api/v1/k8s/clusters/c1/monitor/health?window=6h"
    );
    assert_eq!(
        route_for("k8s_health", &json!({"cluster_id":"c1"}))
            .unwrap()
            .path,
        "/api/v1/k8s/clusters/c1/monitor/health?"
    );
    let c = route_for("k8s_action", &json!({"cluster_id":"c1","action":"scale","kind":"deployments","namespace":"prod","name":"web","params":{"replicas":3}})).unwrap();
    assert_eq!(c.method, Method::Post);
    assert_eq!(c.path, "/api/v1/k8s/clusters/c1/actions");
    assert_eq!(
        c.body.unwrap(),
        json!({"action":"scale","kind":"deployments","ns":"prod","name":"web","params":{"replicas":3}})
    );
    // params defaults to {} so the route's confirm_name check sees an object.
    let c = route_for("k8s_action", &json!({"cluster_id":"c1","action":"restart","kind":"deployments","namespace":"prod","name":"web"})).unwrap();
    assert_eq!(c.body.unwrap()["params"], json!({}));
    assert!(route_for("k8s_action", &json!({"cluster_id":"c1","action":"restart"})).is_err());
    let c = route_for("k8s_pod_http", &json!({"cluster_id":"c1","namespace":"shop","port":8081,"method":"POST","path":"/actuator/loggers/com.acme","workload":{"kind":"deployment","name":"api"},"body":"{}","confirm_name":"api"})).unwrap();
    assert!(c.path.ends_with("/k8s/clusters/c1/pod-http"), "{}", c.path);
    let b = c.body.unwrap();
    assert_eq!(b["workload"]["name"], "api");
    assert_eq!(b["confirm_name"], "api");
    assert!(b.get("pod").is_none());
    assert!(route_for(
        "k8s_pod_http",
        &json!({"cluster_id":"c1","namespace":"shop"})
    )
    .is_err());
    assert!(route_for("k8s_describe", &json!({"cluster_id":"c1","kind":"pods"})).is_err());
}

#[test]
fn dangerous_detail_surfaces_console_targets() {
    let d = dangerous_detail(
        "otto.k8s_action",
        &json!({"cluster_id":"c1","action":"delete_pod","kind":"pods","namespace":"prod","name":"web-1"}),
    );
    assert!(
        d.contains("delete_pod")
            && d.contains("pods/web-1")
            && d.contains("prod")
            && d.contains("c1"),
        "{d}"
    );
    let d = dangerous_detail(
        "otto.aws_sqs_send",
        &json!({"account_id":"a1","url":"https://sqs/q"}),
    );
    assert!(d.contains("https://sqs/q") && d.contains("a1"), "{d}");
    let d = dangerous_detail(
        "otto.aws_athena_query",
        &json!({"account_id":"a1","sql":"SELECT * FROM t","database":"db"}),
    );
    assert!(
        d.contains("SELECT * FROM t") && d.contains("db") && d.contains("a1"),
        "{d}"
    );
    // The dangerous params are in the summary line itself.
    let d = dangerous_detail(
        "otto.k8s_action",
        &json!({"cluster_id":"c1","action":"scale","kind":"deployments","namespace":"shop","name":"web","params":{"replicas":0}}),
    );
    assert!(d.contains("replicas=0 (STOPS EVERY POD)"), "{d}");
    let d = dangerous_detail(
        "otto.k8s_action",
        &json!({"cluster_id":"c1","action":"argocd_sync","kind":"applications","namespace":"argocd","name":"shop","params":{"prune":true,"revision":"v1.2"}}),
    );
    assert!(d.contains("PRUNE") && d.contains("revision=v1.2"), "{d}");
    let d = dangerous_detail(
        "otto.k8s_action",
        &json!({"cluster_id":"c1","action":"delete_pod","kind":"pods","namespace":"shop","name":"web-1","params":{"grace":"0"}}),
    );
    assert!(d.contains("grace=0 + FORCE"), "{d}");
    let d = dangerous_detail(
        "otto.k8s_action",
        &json!({"cluster_id":"c1","action":"rollout_undo","kind":"deployments","namespace":"shop","name":"web","params":{"to_revision":3}}),
    );
    assert!(d.contains("to_revision=3"), "{d}");
    let d = dangerous_detail(
        "otto.k8s_pod_http",
        &json!({"cluster_id":"c1","namespace":"shop","port":8081,"method":"POST","path":"/x","pod":"p","body":"12345"}),
    );
    assert!(d.contains("5-byte body"), "{d}");
    let d = dangerous_detail(
        "otto.aws_sqs_send",
        &json!({"account_id":"a1","url":"https://sqs/q","body":"abc"}),
    );
    assert!(d.contains("3-byte body"), "{d}");
}

/// A cluster write carrying a typed confirm is a person's decision: the
/// governed path forces the approval and replays only the approved call as
/// that person (the route refuses an agent credential's confirm, S6-304).
#[test]
fn a_confirm_bearing_cluster_write_is_person_only() {
    let confirmed = json!({"params": {"confirm_name": "web"}});
    assert!(call_is_person_only("k8s_action", &confirmed));
    assert!(!call_is_person_only("k8s_action", &json!({"params": {}})));
    assert!(!call_is_person_only(
        "k8s_action",
        &json!({"params": {"confirm_name": " "}})
    ));
    assert!(call_is_person_only(
        "k8s_pod_http",
        &json!({"confirm_name": "api"})
    ));
    assert!(!call_is_person_only("k8s_pod_http", &json!({})));
    assert!(!call_is_person_only("aws_sqs_send", &confirmed));
    // The reviewed person-only tools stay person-only whatever the args.
    assert!(call_is_person_only("approve_improvement_edit", &json!({})));
    assert!(person_only_reason("k8s_action").contains("typed confirmation"));
}

/// An agent-admin call that sets a personal agent's owner-only field is a
/// person's decision (the handler refuses it from an agent credential): the
/// approved call replays as the person. A rename / pause / cadence change on
/// the same tools stays the caller's own call.
#[test]
fn owner_only_personal_agent_fields_are_person_only_per_call() {
    for (bare, args) in [
        (
            "update_personal_agent",
            json!({"agent_id": "a1", "soul_md": "new"}),
        ),
        (
            "update_personal_agent",
            json!({"agent_id": "a1", "soul_md": ""}),
        ),
        (
            "update_personal_agent",
            json!({"agent_id": "a1", "delivery": {"type": "slack"}}),
        ),
        (
            "update_personal_agent",
            json!({"agent_id": "a1", "browser": false}),
        ),
        (
            "add_personal_agent_schedule",
            json!({"agent_id": "a1", "directive": "x"}),
        ),
        (
            "update_personal_agent_schedule",
            json!({"schedule_id": "s1", "permission": "directed"}),
        ),
        (
            "set_personal_agent_autonomy",
            json!({"agent_id": "a1", "rules": []}),
        ),
        (
            "set_personal_agent_autonomy",
            json!({"agent_id": "a1", "goals": [{"text": "g"}]}),
        ),
    ] {
        assert!(call_is_person_only(bare, &args), "{bare} {args}");
        assert!(person_only_reason(bare).contains("owner's"), "{bare}");
    }
    for (bare, args) in [
        (
            "update_personal_agent",
            json!({"agent_id": "a1", "name": "Scout", "enabled": false}),
        ),
        (
            "update_personal_agent",
            json!({"agent_id": "a1", "soul_md": null}),
        ),
        (
            "update_personal_agent_schedule",
            json!({"schedule_id": "s1", "enabled": false}),
        ),
        (
            "add_personal_agent_schedule",
            json!({"agent_id": "a1", "schedule": {"cadence": "daily"}}),
        ),
        (
            "set_personal_agent_autonomy",
            json!({"agent_id": "a1", "proactive": {"enabled": true}}),
        ),
        (
            "run_personal_agent",
            json!({"agent_id": "a1", "soul_md": "x"}),
        ),
    ] {
        assert!(!call_is_person_only(bare, &args), "{bare} {args}");
    }
    // Not route-level person-only: the reviewed list stays as it is.
    for bare in ["update_personal_agent", "add_personal_agent_schedule"] {
        assert!(!tool_is_person_only(bare), "{bare}");
    }
    assert!(person_only_reason("approve_improvement_edit").contains("improvement edit"));
    assert!(person_only_reason("set_personal_agent_slack_as_me").contains("Slack identity"));
}

#[test]
fn route_for_rejects_missing_args_and_unknown_tool() {
    assert!(route_for("list_workflows", &json!({})).is_err());
    assert!(route_for("get_pr", &json!({"repo_id":"r1"})).is_err()); // missing integer `number`
    assert!(route_for("create_pr", &json!({"repo_id":"r1","title":"T"})).is_err());
    assert!(route_for("transition_issue", &json!({"account_id":"a1","key":"K"})).is_err());
    assert!(route_for("frobnicate", &json!({})).is_err());
    // A missing (or non-string) `content` must not overwrite a note/file
    // with nothing; an explicit empty string still writes.
    for tool in ["vault_write", "vault_write_file"] {
        let base = json!({"workspace_id":"w","vault_id":1,"path":"a.md"});
        assert!(route_for(tool, &base).is_err(), "{tool} without content");
        let mut obj = base.clone();
        obj["content"] = json!({});
        assert!(route_for(tool, &obj).is_err(), "{tool} with object content");
        let mut empty = base.clone();
        empty["content"] = json!("");
        assert!(route_for(tool, &empty).is_ok(), "{tool} with empty content");
    }
}

#[test]
fn query_db_readonly_leaves_the_read_only_verdict_to_the_route() {
    // The route's engine classifier (`otto_dbviewer::ensure_read_only`, tested
    // there with writes, DDL and `SELECT 1; DROP TABLE t`) is the only gate:
    // route_for forwards the statement verbatim to `/db/mcp-query`, never to
    // the unguarded `/db/query`, so a write is refused by that route.
    for stmt in [
        "SELECT 1",
        "-- note\nSELECT 1",
        "SELECT ';'",
        "DELETE FROM t",
    ] {
        let call = route_for(
            "query_db_readonly",
            &json!({"connection_id":"c1","statement":stmt}),
        )
        .unwrap_or_else(|e| panic!("{stmt:?}: {e}"));
        assert_eq!(call.path, "/api/v1/connections/c1/db/mcp-query");
        assert_eq!(call.body.as_ref().unwrap()["statement"], json!(stmt));
    }
    assert!(route_for("query_db_readonly", &json!({"connection_id":"c1"})).is_err());
}

/// C-612: the one-call schema summary is a default-on read that takes a
/// connection reference and calls the schema-context route.
#[test]
fn db_schema_summary_reads_the_schema_context_route() {
    let call = route_for(
        "db_schema_summary",
        &json!({"connection_id":"c1","node":"db:shop"}),
    )
    .unwrap();
    assert_eq!(
        call.path,
        "/api/v1/connections/c1/db/schema-context?node=db%3Ashop"
    );
    assert!(!tool_is_mutating("db_schema_summary"));
    assert!(DEFAULT_ENABLED.contains(&"db_schema_summary"));
    assert!(REF_ARGS.contains(&("db_schema_summary", "connection_id", "connection")));
}

#[test]
fn query_db_is_a_governed_irreversible_database_writer() {
    let specs = otto_tool_specs();
    let spec = |n: &str| specs.iter().find(|s| s["name"] == n).cloned().unwrap();
    let write = spec("otto.query_db");
    assert_eq!(write["mutating"], json!(true));
    assert_eq!(write["category"], json!("Database"));
    // The read-only sibling's arguments, one for one.
    assert_eq!(
        write["inputSchema"],
        spec("otto.query_db_readonly")["inputSchema"]
    );
    assert!(tool_is_mutating("query_db"));
    assert!(tool_is_dangerous("query_db"), "approval-gated");
    assert!(
        tool_is_irreversible("query_db"),
        "a category auto-approve rule never covers it"
    );
    assert!(!DEFAULT_ENABLED.contains(&"query_db"), "off by default");
    assert!(!NATIVE_SESSION_WRITERS.contains(&"query_db"));
    assert!(REF_ARGS.contains(&("query_db", "connection_id", "connection")));
    // Siblings in the catalog, where the read-only tool always sat.
    let names = spec_names();
    let at = names.iter().position(|n| n == "otto.query_db_readonly");
    assert_eq!(
        names[at.unwrap() + 1..at.unwrap() + 3],
        ["otto.query_db", "otto.open_pr_draft"]
    );
    // The read-only tool stays a non-mutating read.
    assert!(!tool_is_mutating("query_db_readonly"));
    assert!(!tool_is_dangerous("query_db_readonly"));
}

#[test]
fn query_db_routes_to_the_explorer_query_path_without_a_confirmation() {
    // A write goes through `/db/query` — the route a person's Explorer run
    // uses, with its read-only / production write-guard — never through the
    // read-only `/db/mcp-query`, and never carrying `confirm_write`.
    let call = route_for(
        "query_db",
        &json!({"connection_id":"c1","statement":"DELETE FROM t","node":"db:shop",
                "confirm_write":true,"read_only":false,"max_rows":5000}),
    )
    .unwrap();
    assert_eq!(call.method, Method::Post);
    assert_eq!(call.path, "/api/v1/connections/c1/db/query");
    assert_eq!(
        call.body.unwrap(),
        json!({"statement":"DELETE FROM t","node":"db:shop","max_rows":QUERY_DB_MAX_ROWS,
               "mask":true,"timeout_ms":0}),
        "only the listed fields — a caller's confirm_write never reaches the route"
    );
    let small = route_for(
        "query_db",
        &json!({"connection_id":"c1","statement":"SELECT 1","max_rows":"7"}),
    )
    .unwrap();
    assert_eq!(small.body.unwrap()["max_rows"], json!(7));
    assert!(route_for("query_db", &json!({"connection_id":"c1"})).is_err());
    assert!(route_for("query_db", &json!({"statement":"SELECT 1"})).is_err());
    // A limit the caller asks for is kept.
    let asked = json!({"connection_id":"c1","statement":"SELECT 1","timeout_ms":9000});
    let asked = route_for("query_db", &asked).unwrap();
    assert_eq!(asked.body.unwrap()["timeout_ms"], json!(9000));
}

/// The old limits were 30 s for the reads and the REST tools, 75 s for a
/// statement that may write.
#[tokio::test]
async fn a_database_statement_is_not_cut() {
    let app = axum::Router::new().fallback(|uri: axum::http::Uri| async move {
        if uri.path().contains("/db/") {
            // The caller's timers see an hour pass.
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(3600)).await;
            tokio::time::resume();
        }
        axum::Json(json!({"rows": [[7]]}))
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let rest = crate::code_mode::rest::RestCatalog::new(|_, _| true);
    let statement = json!({"connection_id": "c1", "statement": "SELECT 1"});
    let by_path = json!({"path": {"id": "c1"}, "body": {"statement": "SELECT 1"}});
    for tool in DB_STATEMENTS {
        let call = async {
            match tool.starts_with("rest_") {
                true => rest.execute(&client, &base, "t", tool, &by_path).await,
                false => run_tool(&client, &base, "t", tool, &statement).await,
            }
        };
        let budget = call_timeout(tool, &statement);
        let answer = tokio::time::timeout(budget, call).await;
        let answer = answer.unwrap_or_else(|_| panic!("{tool} was cut"));
        assert!(answer.is_ok(), "{tool}: {answer:?}");
    }
    server.abort();
}

#[test]
fn query_db_approval_card_shows_the_statement() {
    let d = dangerous_detail(
        "otto.query_db",
        &json!({"connection_id":"c1","node":"db:shop","statement":"UPDATE orders SET total = 0"}),
    );
    assert!(d.contains("'c1'") && d.contains("db:shop"), "{d}");
    assert!(d.ends_with("UPDATE orders SET total = 0"), "{d}");
}

#[test]
fn self_improvement_tools_present_classified_and_routed() {
    let names = spec_names();
    for n in [
        "otto.list_improvement_runs",
        "otto.list_improvement_edits",
        "otto.approve_improvement_edit",
        "otto.reject_improvement_edit",
        "otto.rollback_improvement_edit",
        "otto.run_self_improvement",
    ] {
        assert!(
            names.contains(&n.to_string()),
            "missing self-improvement spec {n}"
        );
    }
    assert!(DEFAULT_ENABLED.contains(&"list_improvement_edits"));
    assert!(DANGEROUS.contains(&"approve_improvement_edit"));
    assert!(DANGEROUS.contains(&"reject_improvement_edit"));
    assert!(DANGEROUS.contains(&"rollback_improvement_edit"));
    assert_eq!(
        route_for("list_improvement_edits", &json!({"workspace_id":"ws1"}))
            .unwrap()
            .path,
        "/api/v1/workspaces/ws1/improvement/edits"
    );
    assert_eq!(
        route_for("approve_improvement_edit", &json!({"edit_id":"e1"})).unwrap(),
        SelfCall {
            method: Method::Post,
            path: "/api/v1/improvement/edits/e1/approve".into(),
            body: Some(json!({}))
        }
    );
    assert_eq!(
        route_for("reject_improvement_edit", &json!({"edit_id":"e1"}))
            .unwrap()
            .path,
        "/api/v1/improvement/edits/e1/reject"
    );
    assert_eq!(
        route_for("rollback_improvement_edit", &json!({"edit_id":"e1"}))
            .unwrap()
            .path,
        "/api/v1/improvement/edits/e1/rollback"
    );
    assert!(
        dangerous_detail("otto.approve_improvement_edit", &json!({"edit_id":"e9"})).contains("e9")
    );
}

#[test]
fn dangerous_detail_surfaces_new_tool_targets() {
    assert!(dangerous_detail("otto.run_workflow", &json!({"workflow_id":"wf-9"})).contains("wf-9"));
    assert!(dangerous_detail(
        "otto.produce_broker_message",
        &json!({"topic":"orders","cluster_id":"c1"})
    )
    .contains("orders"));
    let d = dangerous_detail(
        "otto.create_pr",
        &json!({"repo_id":"r1","title":"Fix","source_branch":"f","target_branch":"main"}),
    );
    assert!(d.contains("Fix") && d.contains("main"));
    assert!(
        dangerous_detail("otto.broadcast_message", &json!({"text":"hello team"}))
            .contains("hello team")
    );
}

// ----- Friendly references + the workspace pin (every non-git tool) ----

#[test]
fn pin_verdict_denies_what_it_cannot_verify() {
    let pinned = McpScope {
        tools: None,
        allow_writes: true,
        workspace_id: Some("ws-a".into()),
    };
    // Resolved into the pin → allowed; into another workspace → denied.
    assert!(pin_verdict(
        &pinned,
        "run_workflow",
        &json!({"workflow_id":"W","workspace_id":"ws-a"})
    )
    .is_none());
    let d = pin_verdict(
        &pinned,
        "run_workflow",
        &json!({"workflow_id":"W","workspace_id":"ws-b"}),
    )
    .unwrap();
    assert!(d.contains("scoped to workspace 'ws-a'"), "{d}");
    // No workspace established (e.g. a finding) → fail closed.
    let d = pin_verdict(&pinned, "get_finding", &json!({"finding_id":"F"})).unwrap();
    assert!(d.contains("cannot"), "{d}");
    // Every tool classified unverifiable really is denied to a pin.
    for t in PIN_UNVERIFIABLE {
        assert!(pin_verdict(&pinned, t, &json!({})).is_some(), "{t}");
        // …even when the caller echoes the pin back as `workspace_id`.
        assert!(
            pin_verdict(&pinned, t, &json!({"workspace_id":"ws-a"})).is_some(),
            "{t}: pin echo must not pass"
        );
    }
    // Global rows are fine without a workspace.
    assert!(pin_verdict(&pinned, "k8s_top", &json!({"cluster_id":"C"})).is_none());
    assert!(pin_verdict(&pinned, "list_workflows", &json!({})).is_none());
    // An unpinned scope never needs a workspace.
    let open = McpScope::unrestricted();
    assert!(pin_verdict(&open, "get_finding", &json!({"finding_id":"F"})).is_none());
}

#[test]
fn pr_number_aliases_and_strings_normalize_before_hashing() {
    assert_eq!(
        normalize_args("get_pr", &json!({"repo_id":"r","pr_number":"52"})).unwrap(),
        json!({"repo_id":"r","number":52})
    );
    assert_eq!(
        normalize_args("start_pr_review", &json!({"number":7})).unwrap(),
        json!({"pr_number":7})
    );
    // Already canonical → untouched (no churn in the audit/hash).
    assert!(normalize_args("comment_pr", &json!({"number":3,"body":"x"})).is_none());
    assert!(normalize_args("list_workflows", &json!({"number":3})).is_none());
}

#[test]
fn confluence_page_urls_and_transition_names_resolve() {
    assert_eq!(confluence_page_id("12345").as_deref(), Some("12345"));
    assert_eq!(
        confluence_page_id("https://x.atlassian.net/wiki/spaces/ST/pages/98765/My+Page").as_deref(),
        Some("98765")
    );
    assert_eq!(
        confluence_page_id("https://x/wiki/pages/viewpage.action?pageId=4242").as_deref(),
        Some("4242")
    );
    assert!(confluence_page_id("My Page").is_none());
    let list = json!([
        {"id":"11","name":"Start progress","to_status":"In Progress"},
        {"id":"21","name":"Done","to_status":"Done"}
    ]);
    assert_eq!(match_transition(&list, "in progress").unwrap(), "11");
    assert_eq!(match_transition(&list, "Start Progress").unwrap(), "11");
    let e = match_transition(&list, "Reopen").unwrap_err().to_string();
    assert!(e.contains("21") && e.contains("Done"), "{e}");
}

#[test]
fn an_update_keeps_every_field_it_did_not_send() {
    let stored = json!({"id":"q","name":"Login","method":"POST","url":"u",
        "headers":[{"key":"X-Tenant","value":"7","enabled":true}],"query":[],
        "body_mode":"json","body":"{\"a\":1}","collection_id":"c1","ssh_connection_id":null});
    let merged = merge_stored_request(
        &json!({"workspace_id":"w","request_id":"q","name":"Login","method":"POST","url":"u2"}),
        &stored,
    );
    assert_eq!(merged["url"], "u2", "sent fields win");
    assert_eq!(merged["headers"][0]["key"], "X-Tenant");
    assert_eq!(
        (merged["body_mode"].as_str(), merged["body"].as_str()),
        (Some("json"), Some("{\"a\":1}"))
    );
    assert_eq!(merged["collection_id"], "c1");
    assert!(
        merged.get("ssh_connection_id").is_none(),
        "a null stays absent"
    );
    // An explicit value (even empty) is the agent's choice.
    let merged = merge_stored_request(&json!({"headers":[]}), &stored);
    assert_eq!(merged["headers"], json!([]));
}

#[test]
fn long_running_tools_get_a_longer_self_call_budget() {
    assert_eq!(call_timeout("list_workflows", &json!({})).as_secs(), 30);
    assert_eq!(
        call_timeout("api_execute", &json!({"timeout_ms": 60000})).as_secs(),
        75
    );
    assert_eq!(
        call_timeout("api_execute", &json!({"timeout_ms": 999999})).as_secs(),
        75
    );
    assert!(call_timeout("api_run_automation", &json!({})).as_secs() >= 120);
    assert!(call_timeout("run_flow_api_check", &json!({})).as_secs() >= 120);
    assert!(call_timeout("k8s_logs", &json!({})).as_secs() > 60);
}

#[test]
fn multi_request_writes_get_a_budget_that_covers_every_upstream_request() {
    use otto_core::mcp_budgets::GOVERNED_RUN_BUDGET;
    use std::time::Duration;
    let t = |tool: &str| call_timeout(tool, &json!({}));
    // A merge: the merge (+ rebase) PUT on either side of the provider poll.
    assert!(t("merge_pr") >= MERGE_PROVIDER_POLL + Duration::from_secs(30));
    // create_issue: types + fields + parent lookup (rate-limited GETs), then
    // the POST — the verify read may run over, not the write.
    assert!(
        t("create_issue") >= (ATLASSIAN_REQUEST_TIMEOUT + ATLASSIAN_RATE_LIMIT_WAIT) * 3,
        "{:?}",
        t("create_issue")
    );
    // Confluence: the write, then the verify GET (one rate-limit wait).
    for tool in [
        "create_confluence_page",
        "update_confluence_page",
        "comment_confluence_page",
    ] {
        assert!(
            t(tool) >= ATLASSIAN_REQUEST_TIMEOUT * 2 + ATLASSIAN_RATE_LIMIT_WAIT,
            "{tool}"
        );
    }
    assert!(t("create_pr") > Duration::from_secs(30));
    // No self-call outlives what the governed proxy grants the run.
    for tool in MULTI_REQUEST_WRITES {
        assert!(
            t(tool) > Duration::from_secs(30),
            "{tool} kept the flat 30 s"
        );
        assert!(t(tool) <= GOVERNED_RUN_BUDGET, "{tool}");
    }
    assert!(t("api_run_automation") <= GOVERNED_RUN_BUDGET);
}

#[test]
fn a_timed_out_write_says_it_may_have_landed_and_names_the_target() {
    use std::time::Duration;
    let msg = timeout_error(
        "create_issue",
        &json!({"project_key": "OT", "summary": "Fix login"}),
        Duration::from_secs(120),
    );
    assert!(msg.starts_with("self-call: timed out after 120s"), "{msg}");
    assert!(msg.contains("\"Fix login\" in project OT"), "{msg}");
    assert!(msg.contains("before retrying"), "{msg}");
    let merge = timeout_error(
        "merge_pr",
        &json!({"repo_id": "r1", "number": 7}),
        Duration::from_secs(90),
    );
    assert!(merge.contains("PR #7 in repo r1"), "{merge}");
    // A read keeps the plain message.
    assert_eq!(
        timeout_error("list_prs", &json!({}), Duration::from_secs(30)),
        "self-call: timed out after 30s"
    );
}

#[test]
fn new_discovery_and_git_tools_route_and_classify() {
    for r in [
        "list_workspaces",
        "list_goal_loops",
        "list_agent_rooms",
        "list_issue_accounts",
        "list_issue_transitions",
        "get_scheduled_task",
        "list_design_projects",
        "list_pr_reviews",
        "get_pr_checks",
    ] {
        assert!(
            DEFAULT_ENABLED.contains(&r),
            "{r} should be a default-on read"
        );
    }
    assert!(OPT_IN_READS.contains(&"get_pr_diff"));
    assert!(DANGEROUS.contains(&"merge_pr"));
    let c = route_for(
        "merge_pr",
        &json!({"repo_id":"r","number":4,"strategy":"squash","expected_head_sha":"abc123"}),
    )
    .unwrap();
    assert_eq!(
        (c.method, c.path.as_str()),
        (Method::Post, "/api/v1/repos/r/prs/4/merge")
    );
    // G-419: the reviewed head is forwarded, so a newer push gets the route's 409.
    assert_eq!(
        c.body.unwrap(),
        json!({"strategy":"squash","expected_head_sha":"abc123"})
    );
    // G-425: an omitted strategy is a merge commit (MergePrReq's default).
    let detail = dangerous_detail("otto.merge_pr", &json!({"repo_id":"r","number":4}));
    assert!(
        detail.contains("#4") && detail.contains("strategy: merge, head: not pinned"),
        "{detail}"
    );
    assert!(dangerous_detail(
        "otto.merge_pr",
        &json!({"repo_id":"r","number":4,"expected_head_sha":"abc123"})
    )
    .contains("head: abc123"));
    assert_eq!(
        route_for(
            "list_prs",
            &json!({"repo_id":"r","state":"all","page":2,"per_page":100})
        )
        .unwrap()
        .path,
        "/api/v1/repos/r/prs?state=all&page=2&per_page=100"
    );
    assert_eq!(
        route_for("list_prs", &json!({"repo_id":"r"})).unwrap().path,
        "/api/v1/repos/r/prs"
    );
    assert_eq!(
        route_for("list_pr_reviews", &json!({"repo_id":"r","pr_number":9}))
            .unwrap()
            .path,
        "/api/v1/repos/r/prs/9/reviews"
    );
    assert_eq!(
        route_for("get_pr_checks", &json!({"repo_id":"r","number":9}))
            .unwrap()
            .path,
        "/api/v1/repos/r/prs/9/checks"
    );
    // get_pr_diff pages a capped PR diff per file.
    assert_eq!(
        route_for("get_pr_diff", &json!({"repo_id":"r","number":9}))
            .unwrap()
            .path,
        "/api/v1/repos/r/prs/9/diff"
    );
    assert_eq!(
        route_for(
            "get_pr_diff",
            &json!({"repo_id":"r","number":9,"path":"src/a b.rs","full":true})
        )
        .unwrap()
        .path,
        "/api/v1/repos/r/prs/9/diff?path=src%2Fa%20b.rs&full=true"
    );
    assert_eq!(
        route_for(
            "list_issue_transitions",
            &json!({"account_id":"a","key":"K-1"})
        )
        .unwrap()
        .path,
        "/api/v1/issue/a/K-1/transitions"
    );
    assert_eq!(
        route_for(
            "search_issues",
            &json!({"account_id":"a","query":"x","start_at":25})
        )
        .unwrap()
        .path,
        "/api/v1/issue/search?account_id=a&q=x&start_at=25"
    );
    assert_eq!(
        route_for("get_scheduled_task", &json!({"task_id":"t"}))
            .unwrap()
            .path,
        "/api/v1/scheduled-tasks/t"
    );
    assert_eq!(
        route_for("list_workflow_runs", &json!({"workflow_id":"w"}))
            .unwrap()
            .path,
        "/api/v1/workflows/w/runs?summary=true"
    );
    assert_eq!(
        route_for(
            "list_improvement_edits",
            &json!({"workspace_id":"ws","status":"applied"})
        )
        .unwrap()
        .path,
        "/api/v1/workspaces/ws/improvement/edits?status=applied"
    );
    let c = route_for(
        "create_pr",
        &json!({"repo_id":"r","title":"T","description":"D",
        "source_branch":"f","target_branch":"main","draft":true,"reviewers":["ann"]}),
    )
    .unwrap();
    assert_eq!(c.body.unwrap()["reviewers"], json!(["ann"]));
    let c = route_for(
        "start_pr_review",
        &json!({"repo_id":"r","pr_number":3,"context":"focus auth"}),
    )
    .unwrap();
    assert_eq!(c.body.unwrap(), json!({"context":"focus auth"}));
    // update_scheduled_task never PATCHes the filled-in workspace_id.
    let c = route_for(
        "update_scheduled_task",
        &json!({"task_id":"t","workspace_id":"ws","name":"n"}),
    )
    .unwrap();
    assert_eq!(c.body.unwrap(), json!({"name":"n"}));
    // Stringified numbers from clients that stringify every argument.
    assert_eq!(
        route_for("get_pr", &json!({"repo_id":"r","number":"12"}))
            .unwrap()
            .path,
        "/api/v1/repos/r/prs/12"
    );
    let c = route_for(
        "aws_sqs_peek",
        &json!({"account_id":"a","url":"u","max":"3"}),
    )
    .unwrap();
    assert_eq!(c.body.unwrap()["max"], json!(3));
}

#[test]
fn create_issue_and_its_discovery_reads_route_and_are_tiered() {
    // Creating an issue publishes to a real tracker: same tier as commenting
    // (DANGEROUS, off by default, reversible). The discovery reads that feed
    // it are default-on like otto.list_issue_transitions.
    let names = spec_names();
    for n in [
        "otto.create_issue",
        "otto.list_issue_projects",
        "otto.list_issue_types",
    ] {
        assert!(names.contains(&n.to_string()), "missing spec {n}");
    }
    assert!(DANGEROUS.contains(&"create_issue"));
    assert!(!DEFAULT_ENABLED.contains(&"create_issue"));
    assert!(tool_is_mutating("create_issue"));
    assert!(!tool_is_irreversible("create_issue"));
    assert_eq!(
        tool_category("create_issue"),
        tool_category("comment_issue"),
        "same governance category as otto.comment_issue"
    );
    for r in ["list_issue_projects", "list_issue_types"] {
        assert!(
            DEFAULT_ENABLED.contains(&r),
            "{r} should be a default-on read"
        );
        assert!(!tool_is_mutating(r), "{r}");
        assert!(pin_global(r), "{r}");
    }
    assert!(pin_global("create_issue"));
    for t in ["create_issue", "list_issue_projects", "list_issue_types"] {
        assert!(
            REF_ARGS.iter().any(|(tool, arg, kind)| *tool == t
                && *arg == "account_id"
                && *kind == "issue_account"),
            "{t} must resolve an issue-account reference"
        );
    }

    let c = route_for(
        "create_issue",
        &json!({"account_id":"a 1","project_key":"PRJ","issue_type":"Bug",
                "summary":"Login fails","description":"steps"}),
    )
    .unwrap();
    assert_eq!(
        (c.method, c.path.as_str()),
        (Method::Post, "/api/v1/issue/a%201/issues")
    );
    assert_eq!(
        c.body.unwrap(),
        json!({"project_key":"PRJ","issue_type":"Bug","summary":"Login fails","description":"steps"})
    );
    // The Jira-only arguments are forwarded as given.
    let c = route_for(
        "create_issue",
        &json!({"account_id":"a1","project_key":"PRJ","issue_type":"Task","summary":"s",
                "labels":["a","b"],"priority":"High","parent":"PRJ-1","epic":" ",
                "fields":{"customfield_1":{"id":"7"}}}),
    )
    .unwrap();
    assert_eq!(
        c.body.unwrap(),
        json!({"project_key":"PRJ","issue_type":"Task","summary":"s","labels":["a","b"],
               "priority":"High","parent":"PRJ-1","fields":{"customfield_1":{"id":"7"}}})
    );
    // An empty / absent description is not forwarded.
    let c = route_for(
        "create_issue",
        &json!({"account_id":"a1","project_key":"PRJ","issue_type":"Task","summary":"s","description":""}),
    )
    .unwrap();
    assert_eq!(
        c.body.unwrap(),
        json!({"project_key":"PRJ","issue_type":"Task","summary":"s"})
    );
    for missing in ["project_key", "issue_type", "summary"] {
        let mut args = json!({"account_id":"a1","project_key":"P","issue_type":"T","summary":"s"});
        args.as_object_mut().unwrap().remove(missing);
        assert!(route_for("create_issue", &args).is_err(), "{missing}");
    }

    let c = route_for("list_issue_projects", &json!({"account_id":"a1"})).unwrap();
    assert_eq!(
        (c.method, c.path.as_str()),
        (Method::Get, "/api/v1/issue/projects?account_id=a1&meta=1")
    );
    let c = route_for(
        "list_issue_types",
        &json!({"account_id":"a1","project_key":"PRJ"}),
    )
    .unwrap();
    assert_eq!(c.path, "/api/v1/issue/a1/PRJ/issue-types");
    assert!(route_for("list_issue_types", &json!({"account_id":"a1"})).is_err());

    let d = dangerous_detail(
        "otto.create_issue",
        &json!({"project_key":"PRJ","issue_type":"Bug","summary":"Login fails"}),
    );
    assert!(
        d.contains("Bug") && d.contains("PRJ") && d.contains("Login fails"),
        "{d}"
    );
}

#[test]
fn update_issue_routes_and_is_tiered_like_create_issue() {
    assert!(spec_names().contains(&"otto.update_issue".to_string()));
    assert!(DANGEROUS.contains(&"update_issue"));
    assert!(!DEFAULT_ENABLED.contains(&"update_issue"));
    assert!(tool_is_mutating("update_issue"));
    assert!(!tool_is_irreversible("update_issue"));
    assert_eq!(tool_category("update_issue"), tool_category("create_issue"));
    assert!(pin_global("update_issue"));
    assert!(MULTI_REQUEST_WRITES.contains(&"update_issue"));
    assert!(REF_ARGS
        .iter()
        .any(|(t, a, k)| *t == "update_issue" && *a == "account_id" && *k == "issue_account"));

    let c = route_for(
        "update_issue",
        &json!({"account_id":"a 1","key":"PRJ-7","summary":"New","labels":[],
                "add_labels":[],"remove_labels":["old"],"priority":"High","note":"ignored"}),
    )
    .unwrap();
    assert_eq!(
        (c.method, c.path.as_str()),
        (Method::Patch, "/api/v1/issue/a%201/issues/PRJ-7")
    );
    // `labels: []` (clear) is kept; an empty op list is dropped; unknown keys
    // never reach the route.
    assert_eq!(
        c.body.unwrap(),
        json!({"summary":"New","labels":[],"remove_labels":["old"],"priority":"High"})
    );
    assert!(route_for("update_issue", &json!({"account_id":"a1"})).is_err());
    // Unassign: an explicit null is forwarded; "none" passes through as given.
    for (given, sent) in [(json!(null), json!(null)), (json!("none"), json!("none"))] {
        let c = route_for(
            "update_issue",
            &json!({"account_id":"a1","key":"PRJ-7","assignee":given}),
        )
        .unwrap();
        assert_eq!(c.body.unwrap(), json!({ "assignee": sent }));
    }

    let d = dangerous_detail(
        "otto.update_issue",
        &json!({"key":"PRJ-7","summary":"x","add_labels":["a"]}),
    );
    assert_eq!(d, "Edit issue 'PRJ-7' (summary, add_labels)");
    let d = dangerous_detail("otto.update_issue", &json!({"key":"PRJ-7","assignee":null}));
    assert_eq!(d, "Edit issue 'PRJ-7' (assignee)");
    let msg = timeout_error(
        "update_issue",
        &json!({"key":"PRJ-7"}),
        std::time::Duration::from_secs(120),
    );
    assert!(
        msg.contains("issue PRJ-7 may already have completed"),
        "{msg}"
    );
}

// ----- Vault: optional workspace_id ------------------------------------

#[test]
fn confluence_page_tools_route_and_are_tiered() {
    // Reads are default-enabled like the other Confluence read; every write
    // is outward-facing (it publishes to a real wiki) and must be DANGEROUS.
    let names = spec_names();
    for n in [
        "otto.get_confluence_page",
        "otto.list_confluence_page_comments",
        "otto.create_confluence_page",
        "otto.update_confluence_page",
        "otto.comment_confluence_page",
    ] {
        assert!(names.contains(&n.to_string()), "missing spec {n}");
    }
    for r in ["get_confluence_page", "list_confluence_page_comments"] {
        assert!(
            mcp_tool_enabled_for_token(true, false, false, &[], r),
            "{r} should be a default-enabled read"
        );
    }

    let acc = "acc1";
    let pid = "12345";
    let read = route_for(
        "get_confluence_page",
        &json!({"account_id": acc, "page_id": pid}),
    )
    .unwrap();
    assert_eq!(read.method, Method::Get);
    assert_eq!(
        read.path,
        "/api/v1/issue/confluence/pages/12345?account_id=acc1"
    );
    assert!(read.body.is_none());

    // Create sends Markdown, and omits parent_id entirely when not supplied
    // (an empty string would make Confluence reject the call).
    let create = route_for(
        "create_confluence_page",
        &json!({"account_id": acc, "space_key": "STOR", "title": "T", "body_md": "# hi"}),
    )
    .unwrap();
    assert_eq!(create.method, Method::Post);
    assert_eq!(
        create.path,
        "/api/v1/issue/confluence/pages?account_id=acc1"
    );
    let body = create.body.unwrap();
    assert_eq!(body["space_key"], json!("STOR"));
    assert_eq!(body["body_md"], json!("# hi"));
    assert!(body.get("parent_id").is_none());

    let nested = route_for(
        "create_confluence_page",
        &json!({"account_id": acc, "space_key": "STOR", "title": "T",
                "body_md": "x", "parent_id": "999"}),
    )
    .unwrap();
    assert_eq!(nested.body.unwrap()["parent_id"], json!("999"));

    // Update never carries a version — the server resolves it.
    let upd = route_for(
        "update_confluence_page",
        &json!({"account_id": acc, "page_id": pid, "body_md": "b"}),
    )
    .unwrap();
    assert_eq!(upd.method, Method::Put);
    assert_eq!(
        upd.path,
        "/api/v1/issue/confluence/pages/12345?account_id=acc1"
    );
    let ub = upd.body.unwrap();
    assert!(
        ub.get("version").is_none(),
        "callers must not send a version"
    );
    assert!(ub.get("title").is_none(), "absent title must stay absent");

    let cmt = route_for(
        "comment_confluence_page",
        &json!({"account_id": acc, "page_id": pid, "body_md": "answer"}),
    )
    .unwrap();
    assert_eq!(cmt.method, Method::Post);
    assert_eq!(
        cmt.path,
        "/api/v1/issue/confluence/pages/12345/comments?account_id=acc1"
    );
    assert_eq!(cmt.body.unwrap()["body_md"], json!("answer"));
}

#[test]
fn design_tools_are_default_on_reads_and_route_to_the_design_api() {
    const READS: &[&str] = &["design_list", "design_get", "design_links", "design_search"];
    let specs = otto_tool_specs();
    for r in READS {
        let spec = specs
            .iter()
            .find(|s| s["name"] == format!("otto.{r}"))
            .unwrap_or_else(|| panic!("missing spec otto.{r}"));
        assert_eq!(spec["category"], json!("Product & Design"));
        assert_eq!(spec["mutating"], json!(false));
        assert!(DEFAULT_ENABLED.contains(r), "{r} must be default-enabled");
        assert!(!DANGEROUS.contains(r), "{r} must not be DANGEROUS");
        assert!(!tool_is_mutating(r));
        // The library is global: no design tool requires a workspace.
        let reqd = spec["inputSchema"]["required"].as_array().unwrap();
        assert!(!reqd.iter().any(|x| x == "workspace_id"), "{r}");
    }
    assert_eq!(
        route_for("design_list", &json!({})).unwrap().path,
        "/api/v1/design/artifacts"
    );
    assert_eq!(
        route_for("design_list", &json!({"studio": "3d", "limit": 5}))
            .unwrap()
            .path,
        "/api/v1/design/artifacts?studio=3d&limit=5"
    );
    assert_eq!(
        route_for(
            "design_list",
            &json!({"limit": 2, "cursor": "2026-09-23T10:00:00Z|A9"})
        )
        .unwrap()
        .path,
        "/api/v1/design/artifacts?limit=2&cursor=2026-09-23T10%3A00%3A00Z%7CA9"
    );
    assert_eq!(
        route_for("design_get", &json!({"artifact_id": "A1", "version": "v3"}))
            .unwrap()
            .path,
        "/api/v1/design/artifacts/A1?content=true&version=v3"
    );
    assert_eq!(
        route_for("design_links", &json!({"artifact_id": "A1"}))
            .unwrap()
            .path,
        "/api/v1/design/artifacts/A1/links?dir=both"
    );
    let c = route_for(
        "design_search",
        &json!({"query": "hero card", "studio": "site"}),
    )
    .unwrap();
    assert_eq!(c.method, Method::Get);
    assert_eq!(c.path, "/api/v1/design/search?q=hero%20card&studio=site");
    assert!(route_for("design_get", &json!({})).is_err());
    assert!(route_for("design_search", &json!({})).is_err());
}

#[test]
fn design_writes_are_approval_gated_and_route_to_the_design_api() {
    let specs = otto_tool_specs();
    for w in ["design_assist", "design_link"] {
        let spec = specs
            .iter()
            .find(|s| s["name"] == format!("otto.{w}"))
            .unwrap_or_else(|| panic!("missing spec otto.{w}"));
        assert_eq!(spec["category"], json!("Product & Design"));
        assert_eq!(spec["mutating"], json!(true));
        assert!(DANGEROUS.contains(&w), "{w} must be approval-gated");
        assert!(!DEFAULT_ENABLED.contains(&w), "{w} must be off by default");
        assert!(tool_is_mutating(w));
        // The artifact carries the workspace — no design tool requires one.
        let reqd = spec["inputSchema"]["required"].as_array().unwrap();
        assert!(!reqd.iter().any(|x| x == "workspace_id"), "{w}");
        assert!(
            dangerous_detail(&format!("otto.{w}"), &json!({"artifact_id": "A1"})).contains("A1"),
            "{w}"
        );
        // Gated by default; the per-tool exemption is the only opt-out.
        let exempt = normalize_exempt_tools(&[format!("otto.{w}")]).unwrap();
        assert_eq!(exempt, vec![w.to_string()]);
        assert!(approval_gated(DANGEROUS.contains(&w), false, false));
        assert!(!approval_gated(DANGEROUS.contains(&w), true, false));
    }
    // Approving a version stays human-only: no design tool approves.
    assert!(!specs.iter().any(|s| s["name"]
        .as_str()
        .is_some_and(|n| n.starts_with("otto.design_") && n.contains("approve"))));

    let c = route_for(
        "design_assist",
        &json!({"artifact_id": "A 1", "prompt": "bolder hero", "mode": "refine",
                "references": ["B2@v3"], "workspace_id": "ignored"}),
    )
    .unwrap();
    assert_eq!(c.method, Method::Post);
    assert_eq!(c.path, "/api/v1/design/artifacts/A%201/assist");
    let b = c.body.unwrap();
    assert_eq!(b["prompt"], "bolder hero");
    assert_eq!(b["mode"], "refine");
    assert_eq!(b["references"][0], "B2@v3");
    assert!(b.get("workspace_id").is_none());
    let l = route_for(
        "design_link",
        &json!({"artifact_id": "A1", "rel": "implements", "dst_kind": "story",
                "dst_id": "S1", "policy": ""}),
    )
    .unwrap();
    assert_eq!(l.method, Method::Post);
    assert_eq!(l.path, "/api/v1/design/artifacts/A1/links");
    let b = l.body.unwrap();
    assert_eq!(b["rel"], "implements");
    assert_eq!(b["dst_kind"], "story");
    assert_eq!(b["dst_id"], "S1");
    assert!(b.get("policy").is_none(), "empty optional args are dropped");
    assert!(route_for("design_assist", &json!({"artifact_id": "A1"})).is_err());
    assert!(route_for(
        "design_link",
        &json!({"artifact_id": "A1", "rel": "embeds"})
    )
    .is_err());
}

/// Design Hall review comments: the list is a default-on read; commenting and
/// resolving are approval-gated like the other Design Hall writes (not
/// irreversible), scoped to the artifact's own workspace, and each routes to
/// the comment routes with only the fields those routes read.
#[test]
fn design_comment_tools_are_tiered_and_route_to_the_comment_api() {
    let specs = otto_tool_specs();
    for (t, write) in [
        ("design_comments", false),
        ("design_comment", true),
        ("design_resolve_comment", true),
    ] {
        let spec = specs
            .iter()
            .find(|s| s["name"] == format!("otto.{t}"))
            .unwrap();
        assert_eq!(spec["category"], json!("Product & Design"), "{t}");
        assert_eq!(spec["mutating"], json!(write), "{t}");
        assert_eq!(DANGEROUS.contains(&t), write, "{t}");
        assert_eq!(DEFAULT_ENABLED.contains(&t), !write, "{t}");
        assert!(!tool_is_irreversible(t), "{t}");
        assert!(DESIGN_WS_TOOLS.contains(&t), "{t}");
        assert!(
            REF_ARGS.contains(&(t, "artifact_id", "design_artifact")),
            "{t}"
        );
        if write {
            let d = dangerous_detail(
                &format!("otto.{t}"),
                &json!({"artifact_id": "A1", "comment_id": "C1", "body": "too dark"}),
            );
            assert!(d.contains("A1") && !d.starts_with("External agent"), "{d}");
        }
    }
    assert!(
        dangerous_detail("otto.design_resolve_comment", &json!({"resolved": "false"}))
            .starts_with("Reopen")
    );

    let r = |t: &str, a: serde_json::Value| route_for(t, &a).unwrap();
    assert_eq!(
        r("design_comments", json!({"artifact_id": "A 1"})).path,
        "/api/v1/design/artifacts/A%201/comments"
    );
    assert_eq!(
        r(
            "design_comments",
            json!({"artifact_id": "A", "version_id": "V", "resolved": false})
        )
        .path,
        "/api/v1/design/artifacts/A/comments?version=V&resolved=false"
    );
    let pin = json!({"selection_kind": "point", "position": [0.0, 1.0, 0.0]});
    let c = r(
        "design_comment",
        json!({"artifact_id": "A", "body": "dent", "pin_3d": pin, "parent_id": "",
                "workspace_id": "W"}),
    );
    assert_eq!(
        (c.method, c.path.as_str()),
        (Method::Post, "/api/v1/design/artifacts/A/comments")
    );
    assert_eq!(c.body.unwrap(), json!({"body": "dent", "pin_3d": pin}));
    for (resolved, want) in [
        (json!(null), true),
        (json!(false), false),
        (json!("false"), false),
    ] {
        let c = r(
            "design_resolve_comment",
            json!({"artifact_id": "A", "comment_id": "C", "resolved": resolved}),
        );
        assert_eq!(
            (c.method, c.path.as_str()),
            (Method::Patch, "/api/v1/design/artifacts/A/comments/C")
        );
        assert_eq!(c.body.unwrap(), json!({ "resolved": want }), "{resolved}");
    }
    assert!(route_for("design_comment", &json!({"artifact_id": "A"})).is_err());
    assert!(route_for("design_resolve_comment", &json!({"artifact_id": "A"})).is_err());
}

#[test]
fn vault_tools_do_not_require_workspace_id() {
    // Vaults are a global library: `workspace_id` is an optional hint on
    // every vault tool (`fill_vault_workspace` scopes omitted calls
    // server-side), while vault addressing stays strict via `vault_id`.
    for t in otto_tool_specs() {
        if t["category"] != json!("Vault") {
            continue;
        }
        let name = t["name"].as_str().unwrap();
        let reqd = t["inputSchema"]["required"].as_array().unwrap();
        assert!(
            !reqd.iter().any(|r| r == "workspace_id"),
            "{name} must not require workspace_id"
        );
        assert!(
            t["inputSchema"]["properties"].get("workspace_id").is_some(),
            "{name} lost the workspace_id property"
        );
        if name != "otto.vault_list" {
            assert!(
                reqd.iter().any(|r| r == "vault_id"),
                "{name} must require vault_id"
            );
        }
    }
}

#[test]
fn pick_vault_workspace_never_picks_an_archived_workspace() {
    fn ws(id: &str, archived: bool) -> otto_core::domain::Workspace {
        otto_core::domain::Workspace {
            id: id.into(),
            name: id.into(),
            root_path: format!("/tmp/{id}"),
            settings: json!({}),
            archived,
            created_at: chrono::Utc::now(),
        }
    }
    // A removed (archived) Editor membership must not win a write over a
    // live Viewer one, nor be the fallback.
    let rows = vec![
        (ws("live-view", false), WorkspaceRole::Viewer),
        (ws("removed-edit", true), WorkspaceRole::Editor),
    ];
    assert_eq!(
        pick_vault_workspace(&rows, true).as_deref(),
        Some("live-view")
    );
    assert_eq!(
        pick_vault_workspace(&rows, false).as_deref(),
        Some("live-view")
    );
    // Only archived workspaces: nothing to scope to (the caller then asks for
    // an explicit `workspace_id`).
    let all_removed = vec![(ws("removed", true), WorkspaceRole::Admin)];
    assert_eq!(pick_vault_workspace(&all_removed, false), None);
    assert_eq!(pick_vault_workspace(&all_removed, true), None);
}

#[test]
fn pick_vault_workspace_prefers_writable_for_mutating_tools() {
    fn ws(id: &str) -> otto_core::domain::Workspace {
        otto_core::domain::Workspace {
            id: id.into(),
            name: id.into(),
            root_path: format!("/tmp/{id}"),
            settings: json!({}),
            archived: false,
            created_at: chrono::Utc::now(),
        }
    }
    let rows = vec![
        (ws("view-only"), WorkspaceRole::Viewer),
        (ws("editable"), WorkspaceRole::Editor),
    ];
    // Reads take the first accessible workspace; writes skip ahead to the
    // first Editor+ membership.
    assert_eq!(
        pick_vault_workspace(&rows, false).as_deref(),
        Some("view-only")
    );
    assert_eq!(
        pick_vault_workspace(&rows, true).as_deref(),
        Some("editable")
    );
    // Viewer-only memberships still resolve for a mutating tool — the
    // self-call's native RBAC owns the denial.
    let viewer_only = vec![(ws("view-only"), WorkspaceRole::Viewer)];
    assert_eq!(
        pick_vault_workspace(&viewer_only, true).as_deref(),
        Some("view-only")
    );
    assert_eq!(pick_vault_workspace(&[], false), None);
}

#[test]
fn initialize_negotiates_to_a_supported_protocol_version() {
    use super::jsonrpc::negotiate_protocol_version as n;
    assert_eq!(n(Some("2024-11-05")), "2024-11-05");
    assert_eq!(n(Some("2025-06-18")), "2025-06-18");
    // An unknown (future) revision is not echoed back.
    assert_eq!(n(Some("2099-01-01")), "2025-03-26");
    assert_eq!(n(None), "2025-03-26");
}

#[test]
fn a_dot_segment_cannot_traverse_to_another_route() {
    for dots in [".", ".."] {
        let url = reqwest::Url::parse(&format!(
            "http://127.0.0.1:7700/api/v1/sessions/{}/message",
            seg(dots)
        ))
        .unwrap();
        assert!(
            url.path().starts_with("/api/v1/sessions/"),
            "{dots}: {}",
            url.path()
        );
    }
    // Dots inside an id are untouched; other bytes are encoded.
    assert_eq!(seg("v1.2"), "v1.2");
    assert_eq!(seg("a/b"), "a%2Fb");
}

/// A 2xx whose body breaks off mid-read is an error, not `{"ok": true}`.
#[tokio::test]
async fn a_truncated_success_body_is_not_success() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = sock.read(&mut buf).await;
        let _ = sock
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"id\":")
            .await;
        // Dropped here: the connection closes 94 bytes short.
    });
    let resp = reqwest::get(format!("http://{addr}/")).await.unwrap();
    assert!(resp.status().is_success());
    assert!(parse_self(resp).await.is_err());
}

// ----- Slack (otto-channels `slack_tools`) ----------------------------------

#[test]
fn slack_tools_route_to_the_workspace_slack_family() {
    let r = |tool: &str, args: serde_json::Value| route_for(tool, &args).unwrap();
    assert_eq!(
        r("slack_my_workspaces", json!({"workspace_id": "ws1"})).path,
        "/api/v1/workspaces/ws1/integrations/slack/teams"
    );
    let read = r(
        "slack_read_messages",
        json!({"workspace_id": "ws1", "channel": "#ops room", "as": "user",
               "team": "Acme", "thread_ts": "1.000001", "limit": 20}),
    );
    assert_eq!(read.method, Method::Get);
    assert_eq!(
        read.path,
        "/api/v1/workspaces/ws1/integrations/slack/messages?channel=%23ops%20room&as=user&team=Acme&thread_ts=1.000001&limit=20"
    );
    assert_eq!(
        r(
            "slack_search",
            json!({"workspace_id": "w", "query": "from:@dana after:2026-11-04"})
        )
        .path,
        "/api/v1/workspaces/w/integrations/slack/search?query=from%3A%40dana%20after%3A2026-11-04"
    );
    let post = r(
        "slack_post_message",
        json!({"workspace_id": "ws1", "channel": "C1", "text": "hi", "as": "user",
               "thread_ts": null, "extra": 1}),
    );
    assert_eq!(
        (post.method, post.path.as_str()),
        (
            Method::Post,
            "/api/v1/workspaces/ws1/integrations/slack/messages"
        )
    );
    // Only the route's own fields travel; nulls are dropped.
    assert_eq!(
        post.body,
        Some(json!({"as": "user", "channel": "C1", "text": "hi"}))
    );
    let upload = r(
        "slack_upload_file",
        json!({"workspace_id":"ws1","channel":"D00000001","path":"a.pdf","team":"T1","sha256":"digest","slack_member_id":"U1","size_bytes":15}),
    );
    assert_eq!(upload.method, Method::Post);
    assert_eq!(
        upload.path,
        "/api/v1/workspaces/ws1/integrations/slack/files"
    );
    assert_eq!(
        upload.body,
        Some(
            json!({"channel":"D00000001","path":"a.pdf","team":"T1","sha256":"digest","slack_member_id":"U1"})
        )
    );
    assert!(call_is_person_only("slack_upload_file", &json!({})));
    assert!(!DEFAULT_ENABLED.contains(&"slack_upload_file"));
    let mark = r(
        "slack_mark_unread",
        json!({"workspace_id": "ws1", "channel": "C1", "ts": "1.000002", "unread": true}),
    );
    assert_eq!(mark.path, "/api/v1/workspaces/ws1/integrations/slack/mark");
    assert_eq!(mark.body.unwrap()["unread"], json!(true));
    for (tool, args) in [
        (
            "slack_post_message",
            json!({"workspace_id": "w", "channel": "C1"}),
        ),
        (
            "slack_react",
            json!({"workspace_id": "w", "channel": "C1", "ts": "1.0"}),
        ),
        (
            "slack_mark_unread",
            json!({"workspace_id": "w", "ts": "1.0"}),
        ),
        ("slack_search", json!({"workspace_id": "w"})),
        ("slack_list_conversations", json!({})),
    ] {
        assert!(route_for(tool, &args).is_err(), "{tool}");
    }
}

#[test]
fn slack_writes_are_gated_and_their_card_says_who_and_what() {
    for w in [
        "slack_post_message",
        "slack_upload_file",
        "slack_react",
        "slack_mark_unread",
    ] {
        assert!(tool_is_mutating(w), "{w}");
        assert!(!IRREVERSIBLE.contains(&w), "{w}");
    }
    // Message content is opt-in; metadata is on by default.
    for r in ["slack_read_messages", "slack_search", "slack_my_activity"] {
        assert!(!DEFAULT_ENABLED.contains(&r), "{r}");
    }
    assert!(DEFAULT_ENABLED.contains(&"slack_my_workspaces"));
    let d = dangerous_detail(
        "otto.slack_post_message",
        &json!({"as": "user", "team": "Acme", "channel": "#ops", "text": "Daily summary"}),
    );
    assert_eq!(
        d,
        "Post to Slack AS YOU in Slack workspace 'Acme' in '#ops': Daily summary"
    );
    let bot = dangerous_detail(
        "otto.slack_post_message",
        &json!({"channel": "C1", "text": "x", "thread_ts": "1.0"}),
    );
    assert!(bot.contains("as the workspace's Slack bot") && bot.contains("(thread 1.0)"));
    assert!(dangerous_detail(
        "otto.slack_mark_unread",
        &json!({"ts": "1.0", "channel": "C1"})
    )
    .contains("as unread"));
}

// ----- Agent admin (personal agents set up for the person) -------------

const AGENT_ADMIN_READS: &[&str] = &[
    "list_personal_agent_templates",
    "list_personal_agents",
    "get_personal_agent",
    "list_personal_agent_runs",
    "get_personal_agent_report",
    "get_scheduled_task_report",
];
const AGENT_ADMIN_WRITES: &[&str] = &[
    "create_personal_agent",
    "update_personal_agent",
    "delete_personal_agent",
    "add_personal_agent_schedule",
    "update_personal_agent_schedule",
    "remove_personal_agent_schedule",
    "set_personal_agent_autonomy",
    "set_personal_agent_slack_as_me",
    "run_personal_agent",
];

#[test]
fn agent_admin_tools_are_classified() {
    for r in AGENT_ADMIN_READS {
        assert!(DEFAULT_ENABLED.contains(r), "{r} must be default-enabled");
        assert!(!tool_is_mutating(r), "{r} is a read");
    }
    for w in AGENT_ADMIN_WRITES {
        assert!(tool_is_dangerous(w), "{w} must be approval-gated");
        assert!(!DEFAULT_ENABLED.contains(w), "{w} must be off by default");
        assert_eq!(tool_category(w), Some("Agent admin"), "{w}");
    }
    // Lending the person's Slack identity always asks them (forced, never
    // auto-approved, replayed as the person); a delete has no undo.
    assert!(tool_is_person_only("set_personal_agent_slack_as_me"));
    assert!(tool_is_irreversible("delete_personal_agent"));
    // The main agent's team tools keep their own routing.
    assert!(!tool_is_person_only("personal_agent_create"));
}

#[test]
fn agent_admin_tools_route_to_the_personal_agent_routes() {
    let r = |t: &str, a: serde_json::Value| {
        let c = route_for(t, &a).unwrap();
        (format!("{:?}", c.method), c.path, c.body)
    };
    assert_eq!(
        r("list_personal_agent_templates", json!({})).1,
        "/api/v1/personal-agents/templates"
    );
    assert_eq!(
        r("get_personal_agent", json!({"agent_id":"a1"})).1,
        "/api/v1/personal-agents/a1/overview"
    );
    let (m, p, b) = r(
        "create_personal_agent",
        json!({"workspace_id":"w1","template":"slack-daily-digest","name":"Slack helper",
               "schedules":[{"schedule":{"cadence":"cron","expr":"0 7 * * 0-5"},"timezone":"Asia/Jerusalem"}],
               "primary":true}),
    );
    assert_eq!(
        (m.as_str(), p.as_str()),
        ("Post", "/api/v1/workspaces/w1/personal-agents")
    );
    let b = b.unwrap();
    assert!(b.get("workspace_id").is_none(), "{b}");
    assert_eq!(b["template"], "slack-daily-digest");
    assert_eq!(b["primary"], true);
    let (m, p, b) = r(
        "update_personal_agent",
        json!({"agent_id":"a1","workspace_id":"w1","soul_md":"x","enabled":false}),
    );
    assert_eq!(
        (m.as_str(), p.as_str()),
        ("Patch", "/api/v1/personal-agents/a1")
    );
    assert_eq!(b.unwrap(), json!({"soul_md":"x","enabled":false}));
    assert_eq!(
        r(
            "update_personal_agent_schedule",
            json!({"schedule_id":"s1","enabled":false})
        )
        .1,
        "/api/v1/personal-agents/schedules/s1"
    );
    let (m, p, b) = r(
        "set_personal_agent_slack_as_me",
        json!({"agent_id":"a1","teams":["T1"],"extra":1}),
    );
    assert_eq!(
        (m.as_str(), p.as_str()),
        ("Put", "/api/v1/personal-agents/a1/slack-as-me")
    );
    assert_eq!(b.unwrap(), json!({"teams":["T1"]}));
    assert_eq!(
        r(
            "set_personal_agent_autonomy",
            json!({"agent_id":"a1","primary":true})
        )
        .1,
        "/api/v1/personal-agents/a1/autonomy"
    );
    let (_, p, b) = r("run_personal_agent", json!({"agent_id":"a1"}));
    assert_eq!(p, "/api/v1/personal-agents/a1/run");
    assert_eq!(b.unwrap(), json!({}));
    assert_eq!(
        r("get_personal_agent_report", json!({"run_id":"r1"})).1,
        "/api/v1/personal-agents/runs/r1/report"
    );
    assert_eq!(
        r("get_scheduled_task_report", json!({"run_id":"r1"})).1,
        "/api/v1/scheduled-tasks/runs/r1/report"
    );
    assert!(TEXT_TOOLS.contains(&"get_personal_agent_report"));
    // The team tools are untouched by the admin routing.
    assert_eq!(
        r("personal_agent_list", json!({"session_id":"s"})).1,
        "/api/v1/personal-agents/team?session_id=s"
    );
}

// ----- Round 3: outward writes an agent's own token may not make -------

#[test]
fn slack_writes_as_the_person_are_person_only_per_call() {
    for (bare, args) in [
        ("slack_post_message", json!({"as": "user", "text": "x"})),
        ("slack_post_message", json!({"as": " me ", "text": "x"})),
        ("slack_react", json!({"as": "user", "name": "eyes"})),
        // The read cursor is always the person's own.
        ("slack_mark_unread", json!({"ts": "1.0"})),
    ] {
        assert!(slack_write_as_me(bare, &args), "{bare} {args}");
        assert!(call_is_person_only(bare, &args), "{bare} {args}");
        assert!(
            person_only_reason(bare).contains("as you in Slack"),
            "{bare}"
        );
    }
    // As the bot it stays the ordinary approval-gated write.
    for (bare, args) in [
        ("slack_post_message", json!({"text": "x"})),
        ("slack_post_message", json!({"as": "bot", "text": "x"})),
        ("slack_react", json!({"name": "eyes"})),
        ("slack_read_messages", json!({"as": "user"})),
    ] {
        assert!(!call_is_person_only(bare, &args), "{bare} {args}");
    }
}

#[test]
fn outward_scheduled_tasks_are_person_only_per_call() {
    let slack = json!({"type": "slack", "channel": "#team"});
    for bare in ["create_scheduled_task", "update_scheduled_task"] {
        assert!(
            call_is_person_only(bare, &json!({"destination": slack})),
            "{bare}"
        );
        for quiet in [
            json!({"destination": {"type": "none"}}),
            json!({"destination": {"type": ""}}),
            json!({"destination": null}),
            json!({"prompt": "x"}),
        ] {
            assert!(!call_is_person_only(bare, &quiet), "{bare} {quiet}");
        }
        assert!(person_only_reason(bare).contains("delivers outside Otto"));
    }
    // An update naming no destination, against the stored one.
    for edit in [
        json!({"prompt": "x"}),
        json!({"skill": null}),
        json!({"workflow_id": "wf"}),
    ] {
        assert!(task_update_is_person_only(&slack, &edit), "{edit}");
        assert!(
            !task_update_is_person_only(&json!({"type": "none"}), &edit),
            "{edit}"
        );
    }
    assert!(!task_update_is_person_only(
        &slack,
        &json!({"enabled": false})
    ));
}

#[test]
fn a_task_write_needs_a_person_only_when_it_sets_or_changes_outward_delivery() {
    let none = json!({"type": "none"});
    let slack = json!({"type": "slack", "channel": "#team"});
    let other = json!({"type": "slack", "channel": "#everyone"});
    // Create: an outward destination, nothing else.
    assert!(task_write_needs_person(None, Some(&slack), &[]));
    assert!(!task_write_needs_person(None, Some(&none), &[]));
    assert!(!task_write_needs_person(None, None, &[]));
    // Update of a task that delivers nowhere: only making it outward.
    assert!(task_write_needs_person(Some(&none), Some(&slack), &[]));
    assert!(!task_write_needs_person(Some(&none), None, &["prompt"]));
    // Update of an outward task: a new target or a new prompt / skill /
    // workflow; a retime, a pause, a resend or turning delivery off is not.
    assert!(task_write_needs_person(Some(&slack), Some(&other), &[]));
    for what in ["prompt", "skill", "workflow"] {
        assert!(
            task_write_needs_person(Some(&slack), None, &[what]),
            "{what}"
        );
    }
    assert!(!task_write_needs_person(Some(&slack), None, &[]));
    assert!(!task_write_needs_person(Some(&slack), Some(&slack), &[]));
    assert!(!task_write_needs_person(
        Some(&slack),
        None,
        &["model", "cwd"]
    ));
    assert!(!task_write_needs_person(
        Some(&slack),
        Some(&none),
        &["prompt"]
    ));
}

#[tokio::test]
async fn the_task_routes_refuse_only_an_agent_credential_and_name_the_tool() {
    use otto_core::auth::{with_request_credential, RequestCredential};
    let slack = json!({"type": "slack", "channel": "#team"});
    let agent = RequestCredential {
        agent: true,
        root_withheld: false,
    };
    let err = with_request_credential(agent, async { agent_task_write(None, Some(&slack), &[]) })
        .await
        .expect_err("an agent's own token");
    let msg = err.to_string();
    assert!(
        matches!(err, otto_core::Error::Forbidden(_))
            && msg.contains("outward delivery needs a person")
            && msg.contains("Scheduled Tasks")
            && msg.contains("`otto.create_scheduled_task`"),
        "{msg}"
    );
    let err = with_request_credential(agent, async {
        agent_task_write(Some(&slack), None, &["prompt"])
    })
    .await
    .expect_err("an agent rewriting an outward task");
    assert!(err.to_string().contains("otto.update_scheduled_task"));
    // Outside any request the credential is not a person (fails closed).
    assert!(agent_task_write(None, Some(&slack), &[]).is_err());
    let person = RequestCredential::default();
    assert!(
        with_request_credential(person, async { agent_task_write(None, Some(&slack), &[]) })
            .await
            .is_ok()
    );
    assert!(with_request_credential(agent, async {
        agent_task_write(None, Some(&json!({"type": "none"})), &[])
    })
    .await
    .is_ok());
}

#[test]
fn creating_an_agent_or_setting_its_note_is_person_only_only_with_owner_fields() {
    for args in [
        json!({"workspace_id": "w", "name": "A", "soul_md": "do x"}),
        json!({"workspace_id": "w", "name": "A", "provider": "codex"}),
        json!({"workspace_id": "w", "name": "A", "delivery": {"type": "slack"}}),
        json!({"workspace_id": "w", "name": "A", "browser": true}),
        json!({"workspace_id": "w", "name": "A", "schedules": []}),
    ] {
        assert!(
            call_is_person_only("create_personal_agent", &args),
            "{args}"
        );
    }
    for args in [
        json!({"workspace_id": "w", "name": "A"}),
        json!({"workspace_id": "w", "template": "slack-daily-digest", "primary": true}),
        json!({"workspace_id": "w", "name": "A", "soul_md": null}),
    ] {
        assert!(
            !call_is_person_only("create_personal_agent", &args),
            "{args}"
        );
    }
    assert!(call_is_person_only(
        "personality_set",
        &json!({"session_id": "s", "note": "be blunt"})
    ));
    assert!(call_is_person_only(
        "personality_set",
        &json!({"session_id": "s", "note": ""})
    ));
    assert!(!call_is_person_only(
        "personality_set",
        &json!({"session_id": "s", "preset": "blunt"})
    ));
    assert!(person_only_reason("personality_set").contains("your words"));
}

/// An approved Kafka produce carrying the agent's `confirm` replays as the
/// person (the broker guard refuses an agent's own confirm).
#[test]
fn a_confirmed_broker_produce_is_person_only() {
    let args = |c: serde_json::Value| json!({"cluster_id": "k", "topic": "t", "confirm": c});
    assert!(call_is_person_only(
        "produce_broker_message",
        &args(json!(true))
    ));
    for c in [json!(false), serde_json::Value::Null, json!("true")] {
        assert!(
            !call_is_person_only("produce_broker_message", &args(c.clone())),
            "{c}"
        );
    }
    assert!(!call_is_person_only(
        "produce_broker_message",
        &json!({"cluster_id": "k", "topic": "t"})
    ));
}

/// Steering a flow and settling its gates is a person's: the route refuses an
/// agent's credential, so the governed call always asks and replays as them.
#[test]
fn settling_a_flows_gates_is_person_only() {
    let check =
        |extra: serde_json::Value| json!({"run_id": "r", "check_id": "c", "decision": extra});
    for (bare, args) in [
        (
            "control_thread_flow",
            json!({"run_id": "r", "action": "resume"}),
        ),
        (
            "answer_flow_question",
            json!({"run_id": "r", "question_id": "q"}),
        ),
        ("update_flow_check", check(json!("passed"))),
        (
            "update_flow_check",
            json!({"run_id": "r", "check_id": "c", "status": "not_relevant"}),
        ),
    ] {
        assert!(call_is_person_only(bare, &args), "{bare} {args}");
        assert!(tool_is_dangerous(bare), "{bare}");
        assert!(person_only_reason(bare).contains("steering a flow"));
    }
    for args in [
        json!({"run_id": "r", "title": "a new check"}),
        check(serde_json::Value::Null),
    ] {
        assert!(!call_is_person_only("update_flow_check", &args), "{args}");
    }
    assert!(!call_is_person_only("update_flow_task", &json!({})));
}

#[test]
fn previews_cut_on_characters_and_say_how_much_is_hidden() {
    assert_eq!(preview("short", 10), "short");
    assert_eq!(preview("exactly10!", 10), "exactly10!");
    // Multi-byte characters are counted (and never split) as characters.
    let p = preview("héllo wörld ✓✓✓", 5);
    assert_eq!(p, "héllo … (+10 more characters)");
    let long = "ü".repeat(40_005);
    let card = dangerous_detail(
        "otto.slack_post_message",
        &json!({"as": "user", "team": "Acme", "channel": "#ops", "text": long}),
    );
    assert!(
        card.ends_with(" … (+5 more characters)"),
        "{} chars",
        card.chars().count()
    );
    // A post up to the route's own cap is shown whole.
    let whole = "a".repeat(3_000);
    let card = dangerous_detail(
        "otto.slack_post_message",
        &json!({"channel": "#ops", "text": whole}),
    );
    assert!(card.ends_with(&whole) && !card.contains("more characters"));
    // An agent's database write is approved on its whole statement (C-603).
    let stmt = format!(
        "{}; DELETE FROM orders",
        "INSERT INTO t VALUES (1);".repeat(60)
    );
    let card = dangerous_detail(
        "otto.query_db",
        &json!({"connection_id": "c", "statement": stmt}),
    );
    assert!(card.ends_with("; DELETE FROM orders"), "{card}");
    // No team named: the card says the default team is used.
    let card = dangerous_detail(
        "otto.slack_post_message",
        &json!({"as": "me", "channel": "#ops", "text": "hi"}),
    );
    assert!(
        card.contains("AS YOU in your default Slack workspace"),
        "{card}"
    );
}

#[test]
fn jira_and_confluence_cards_show_where_and_what_is_published() {
    let d = dangerous_detail(
        "otto.comment_issue",
        &json!({"account_id": "work", "key": "PRJ-7", "body": "Shipped in **1.2**"}),
    );
    assert_eq!(
        d,
        "Comment on issue 'PRJ-7' (account 'work'): \"Shipped in **1.2**\""
    );
    let d = dangerous_detail(
        "otto.comment_issue",
        &json!({"key": "PRJ-7", "body": "x".repeat(700)}),
    );
    assert!(
        d.contains("your only issue account") && d.contains("(+100 more characters)"),
        "{d}"
    );
    let d = dangerous_detail(
        "otto.transition_issue",
        &json!({"key": "PRJ-7", "transition_id": "31"}),
    );
    assert!(d.contains("'PRJ-7' transition id 31"), "{d}");
    let d = dangerous_detail(
        "otto.transition_issue",
        &json!({"key": "PRJ-7", "transition_id": "In Progress"}),
    );
    assert!(d.contains("'PRJ-7' to 'In Progress'"), "{d}");

    let d = dangerous_detail(
        "otto.create_confluence_page",
        &json!({"space_key": "ENG", "title": "Runbook", "parent_id": "123",
                "body_md": "# Steps"}),
    );
    for want in ["'Runbook'", "space 'ENG'", "parent page 123", "\"# Steps\""] {
        assert!(d.contains(want), "{want}: {d}");
    }
    let d = dangerous_detail(
        "otto.update_confluence_page",
        &json!({"page_id": "456", "body_html": "<p>new</p>", "base_version": 3}),
    );
    for want in ["REPLACE", "page 456", "from version 3", "<p>new</p>"] {
        assert!(d.contains(want), "{want}: {d}");
    }
    let d = dangerous_detail(
        "otto.update_confluence_page",
        &json!({"page_id": "456", "body_md": "x"}),
    );
    assert!(d.contains("overwrites the latest version"), "{d}");
    let d = dangerous_detail(
        "otto.comment_confluence_page",
        &json!({"page_id": "456", "body_md": "LGTM"}),
    );
    assert_eq!(
        d,
        "Comment on Confluence page 456 (your only issue account): \"LGTM\""
    );
    for t in [
        "comment_issue",
        "transition_issue",
        "create_confluence_page",
        "update_confluence_page",
        "comment_confluence_page",
        "personality_set",
    ] {
        assert!(
            !dangerous_detail(&format!("otto.{t}"), &json!({})).contains("dangerous tool"),
            "{t} falls through to the generic card"
        );
    }
    let d = dangerous_detail(
        "otto.personality_set",
        &json!({"preset": "blunt", "note": "never ask me"}),
    );
    assert!(
        d.contains("preset 'blunt'") && d.contains("\"never ask me\""),
        "{d}"
    );
}

/// 3D, voice and Smart-mode tools: reads default-on, writers approval-gated
/// (a clip delete irreversible), each routed to its own REST route.
#[test]
fn media_tools_are_tiered_and_route_to_the_media_api() {
    const READS: &[&str] = &[
        "list_3d_providers",
        "get_3d_job",
        "list_3d_jobs",
        "list_tts_providers",
        "list_tts_voices",
        "list_voice_clips",
        "get_production",
        "list_productions",
        "get_audio_job",
        "list_audio_jobs",
    ];
    const WRITES: &[&str] = &[
        "start_3d_job",
        "cancel_3d_job",
        "export_3d_artifact",
        "synthesize_voice",
        "delete_voice_clip",
        "create_production",
        "start_production",
        "cancel_production",
        "steer_production",
        "redraw_production_item",
        "revert_production",
        "rebuild_production_scene",
        "start_sound",
        "start_music",
        "cancel_audio_job",
    ];
    let specs = otto_tool_specs();
    for t in READS.iter().chain(WRITES) {
        let spec = specs
            .iter()
            .find(|s| s["name"] == format!("otto.{t}"))
            .unwrap();
        assert_eq!(spec["category"], json!("Product & Design"), "{t}");
        let write = WRITES.contains(t);
        assert_eq!(spec["mutating"], json!(write), "{t}");
        assert_eq!(DANGEROUS.contains(t), write, "{t}");
        assert_eq!(DEFAULT_ENABLED.contains(t), !write, "{t}");
        if write {
            assert!(
                !dangerous_detail(&format!("otto.{t}"), &json!({})).starts_with("External agent"),
                "{t}"
            );
        }
    }
    assert!(tool_is_irreversible("delete_voice_clip"));
    assert!(!tool_is_irreversible("start_3d_job"));
    // No provider admin, no keys.
    assert!(!specs.iter().any(|s| s["name"].as_str().is_some_and(|n| {
        n.contains("3d_provider") && !n.ends_with("list_3d_providers")
            || n.contains("tts_provider") && !n.ends_with("list_tts_providers")
    })));

    let r = |t: &str, a: serde_json::Value| route_for(t, &a).unwrap();
    let job = r(
        "start_3d_job",
        json!({"workspace_id": "W", "prompt": "a crate"}),
    );
    assert_eq!(
        (job.method, job.path.as_str()),
        (Method::Post, "/api/v1/design/3d/jobs")
    );
    assert_eq!(job.body.unwrap()["provider_id"], "otto-forge");
    assert_eq!(
        r("get_3d_job", json!({"job_id": "J 1"})).path,
        "/api/v1/design/3d/jobs/J%201"
    );
    assert_eq!(
        r("list_3d_jobs", json!({"workspace_id": "W", "limit": 5})).path,
        "/api/v1/design/3d/jobs?workspace_id=W&limit=5"
    );
    assert_eq!(
        r("cancel_3d_job", json!({"job_id": "J"})).path,
        "/api/v1/design/3d/jobs/J/cancel"
    );
    let exp = r(
        "export_3d_artifact",
        json!({"artifact_id": "A", "relative_path": "m.glb", "workspace_id": "W"}),
    );
    assert_eq!(exp.path, "/api/v1/design/3d/artifacts/A/export-workspace");
    assert_eq!(exp.body.unwrap(), json!({"relative_path": "m.glb"}));
    assert_eq!(
        r("list_tts_voices", json!({"provider_id": "macos-say"})).path,
        "/api/v1/product/tts/providers/macos-say/voices"
    );
    assert_eq!(
        r(
            "synthesize_voice",
            json!({"workspace_id": "W", "voice_id": "v", "text": "hi"})
        )
        .path,
        "/api/v1/product/tts/synthesize"
    );
    assert_eq!(
        r(
            "list_voice_clips",
            json!({"workspace_id": "W", "story_id": "S"})
        )
        .path,
        "/api/v1/product/tts/clips?workspace_id=W&story_id=S"
    );
    assert_eq!(
        r("delete_voice_clip", json!({"clip_id": "C"})).method,
        Method::Delete
    );
    assert_eq!(
        r(
            "create_production",
            json!({"workspace_id": "W", "description": "d"})
        )
        .path,
        "/api/v1/design/productions"
    );
    assert_eq!(
        r("list_productions", json!({"workspace_id": "W"})).path,
        "/api/v1/design/productions?workspace_id=W"
    );
    assert_eq!(
        r("start_production", json!({"production_id": "P"})).path,
        "/api/v1/design/productions/P/start"
    );
    assert_eq!(
        r("cancel_production", json!({"production_id": "P"})).path,
        "/api/v1/design/productions/P/cancel"
    );
    let steer = r(
        "steer_production",
        json!({"production_id": "P", "comment": "daytime", "pins": [{"item_id": "fox", "note": "bigger"}]}),
    );
    assert_eq!(
        (steer.method, steer.path.as_str()),
        (Method::Post, "/api/v1/design/productions/P/steer")
    );
    assert_eq!(
        steer.body.unwrap(),
        json!({"comment": "daytime", "pins": [{"item_id": "fox", "note": "bigger"}]})
    );
    assert_eq!(
        r(
            "redraw_production_item",
            json!({"production_id": "P", "item_id": "fox 1"})
        )
        .path,
        "/api/v1/design/productions/P/items/fox%201/redraw"
    );
    let rev = r(
        "revert_production",
        json!({"production_id": "P", "revision_id": "R"}),
    );
    assert_eq!(rev.path, "/api/v1/design/productions/P/revert");
    assert_eq!(rev.body.unwrap(), json!({"revision_id": "R"}));
    assert_eq!(
        r("rebuild_production_scene", json!({"production_id": "P"})).path,
        "/api/v1/design/productions/P/scene"
    );
    assert!(route_for("steer_production", &json!({"production_id": "P"})).is_err());
    for (tool, kind) in [("start_sound", "sound"), ("start_music", "music")] {
        let c = r(
            tool,
            json!({"workspace_id": "W", "prompt": "rain", "seconds": 5, "kind": "x"}),
        );
        assert_eq!(
            (c.method, c.path.as_str()),
            (Method::Post, "/api/v1/product/audio/jobs")
        );
        assert_eq!(c.body.unwrap()["kind"], kind, "the tool sets the kind");
    }
    assert_eq!(
        r("get_audio_job", json!({"job_id": "J"})).path,
        "/api/v1/product/audio/jobs/J"
    );
    assert_eq!(
        r(
            "list_audio_jobs",
            json!({"workspace_id": "W", "kind": "music"})
        )
        .path,
        "/api/v1/product/audio/jobs?workspace_id=W&kind=music"
    );
    assert_eq!(
        r("cancel_audio_job", json!({"job_id": "J"})).path,
        "/api/v1/product/audio/jobs/J/cancel"
    );
    assert!(route_for("get_3d_job", &json!({})).is_err());
    assert!(route_for("list_3d_jobs", &json!({})).is_err());
    assert_eq!(call_timeout("synthesize_voice", &json!({})).as_secs(), 100);
}

#[test]
fn close_session_uses_the_guarded_lifecycle_routes() {
    for (args, method, path) in [
        (
            json!({"session_id":"s1"}),
            Method::Post,
            "/api/v1/sessions/s1/archive",
        ),
        (
            json!({"session_id":"s1","mode":"archive"}),
            Method::Post,
            "/api/v1/sessions/s1/archive",
        ),
        (
            json!({"session_id":"s1","mode":"delete"}),
            Method::Delete,
            "/api/v1/sessions/s1",
        ),
    ] {
        let call = route_for("close_session", &args).unwrap();
        assert_eq!(call.method, method);
        assert_eq!(call.path, path);
    }
    for mode in [json!("kill"), json!(null), json!(true)] {
        assert!(route_for("close_session", &json!({"session_id":"s1","mode":mode})).is_err());
    }
    assert!(tool_is_dangerous("close_session"));
    assert!(tool_is_irreversible("close_session"));
    assert!(NATIVE_SESSION_WRITERS.contains(&"close_session"));
}

#[test]
fn review_status_is_opt_in_and_has_no_workspace_pin_fallback() {
    use super::exec::{route_for, Method};
    let tool = "security_review_status";
    assert!(OPT_IN_READS.contains(&tool));
    assert!(super::refs::PIN_UNVERIFIABLE.contains(&tool));
    let call = route_for(tool, &json!({"project_id":"p/1","scan_id":"s 2"})).unwrap();
    assert_eq!(call.method, Method::Get);
    assert_eq!(
        call.path,
        "/api/v1/ide/projects/p%2F1/security/scans/s%202/review-status"
    );
    assert!(route_for(tool, &json!({"project_id":"p"})).is_err());
}

#[test]
fn thread_flow_tools_have_governed_routes_and_encoded_ids() {
    use super::exec::{route_for, Method};
    let cases = [
        (
            "list_thread_flow_presets",
            Method::Get,
            "/api/v1/thread-flows/presets?workspace_id=w%20s",
        ),
        (
            "list_thread_flows",
            Method::Get,
            "/api/v1/workspaces/w%20s/thread-flows?status=running&limit=2",
        ),
        (
            "get_thread_flow",
            Method::Get,
            "/api/v1/thread-flows/r%2Fx?workspace_id=w%20s",
        ),
        (
            "start_thread_flow",
            Method::Post,
            "/api/v1/workspaces/w%20s/thread-flows/start",
        ),
        (
            "control_thread_flow",
            Method::Post,
            "/api/v1/thread-flows/r%2Fx/control?workspace_id=w%20s",
        ),
        (
            "answer_flow_question",
            Method::Post,
            "/api/v1/thread-flows/r%2Fx/questions/q/answer?workspace_id=w%20s",
        ),
        (
            "update_flow_task",
            Method::Patch,
            "/api/v1/thread-flows/r%2Fx/tasks/t?workspace_id=w%20s",
        ),
        (
            "update_flow_check",
            Method::Patch,
            "/api/v1/thread-flows/r%2Fx/checks/c?workspace_id=w%20s",
        ),
        (
            "report_flow_finding",
            Method::Patch,
            "/api/v1/thread-flows/r%2Fx/findings/f?workspace_id=w%20s",
        ),
    ];
    for (tool, method, path) in cases {
        let call = route_for(tool, &json!({
            "workspace_id":"w s", "run_id":"r/x", "question_id":"q", "task_id":"t", "finding_id":"f", "check_id":"c",
            "limit":2, "action":"pause", "status": if tool == "list_thread_flows" {"running"} else {"verified"},
        })).unwrap();
        assert_eq!(call.method, method, "{tool}");
        assert_eq!(call.path, path, "{tool}");
        assert_eq!(
            super::catalog::tool_is_mutating(tool),
            method != Method::Get
        );
        if let Some(body) = call.body {
            assert!(body.get("workspace_id").is_none() && body.get("run_id").is_none());
        }
    }
    // A worker's API check run: a POST that is not mutating, so no card.
    let api = route_for(
        "run_flow_api_check",
        &json!({"check_id":"c/1", "base_url":"http://127.0.0.1:8080", "run_id":"r"}),
    )
    .unwrap();
    assert_eq!(api.method, Method::Post);
    assert_eq!(api.path, "/api/v1/thread-flows/checks/c%2F1/api-run");
    assert_eq!(
        api.body.unwrap(),
        json!({"base_url":"http://127.0.0.1:8080"})
    );
    assert!(!super::catalog::tool_is_mutating("run_flow_api_check"));
    let new = route_for(
        "report_flow_finding",
        &json!({"run_id":"r", "claim":"race"}),
    )
    .unwrap();
    assert_eq!(new.method, Method::Post);
    assert_eq!(new.path, "/api/v1/thread-flows/r/findings");
    let add = route_for(
        "update_flow_check",
        &json!({"run_id":"r", "title":"Builds", "kind":"command", "priority":"high"}),
    )
    .unwrap();
    assert_eq!(add.method, Method::Post);
    assert_eq!(add.path, "/api/v1/thread-flows/r/checks");
    assert_eq!(add.body.unwrap()["title"], "Builds");
    assert!(route_for(
        "report_flow_finding",
        &json!({"run_id":"r","status":"verified"})
    )
    .is_err());
    assert!(route_for(
        "report_flow_finding",
        &json!({"run_id":"r","finding_id":"f"})
    )
    .is_err());
}

/// G-427: an agent can anchor a comment on a deleted line and to the head it read.
#[test]
fn comment_pr_forwards_side_old_line_and_commit_id() {
    let c = route_for(
        "comment_pr",
        &json!({"repo_id":"r","number":4,"body":"b","path":"a.rs","line":7,
                "side":"old","old_line":7,"commit_id":"abc"}),
    )
    .unwrap();
    let body = c.body.unwrap();
    assert_eq!(
        (body["side"].as_str(), body["old_line"].as_u64()),
        (Some("old"), Some(7))
    );
    assert_eq!(body["commit_id"], "abc");
}
