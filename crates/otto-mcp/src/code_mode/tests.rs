use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct TestHost(Mutex<Vec<String>>);

impl Host for TestHost {
    async fn catalog(&self) -> Result<Vec<Value>, String> {
        Ok(["list", "get", "ask", "deny", "fail"]
            .into_iter()
            .map(|name| json!({"name":name}))
            .collect())
    }
    async fn invoke(&self, name: &str, args: Value) -> Result<Value, Value> {
        self.0.lock().unwrap().push(name.to_string());
        match name {
            "list" => Ok(json!([{"id":"a","open":true},{"id":"b","open":false}])),
            "get" => Ok(args),
            "ask" => {
                unpack(json!({"decision":"pending_approval","approval_id":"a","executed":false}))
            }
            "deny" => unpack(json!({"decision":"denied","executed":false})),
            _ => unpack(json!({"decision":"error","executed":true,"is_error":true})),
        }
    }
}

async fn execute(host: &TestHost, code: &str) -> Value {
    run(host, EXECUTE, &json!({"code":code})).await
}

#[tokio::test]
async fn nested_control_flow_uses_json_data_and_returns_only_projection() {
    let host = TestHost::default();
    let result = execute(
        &host,
        r#"
      let out=[];
      for row in call("list",{}) {
        if row.open == true {
          let data=call("get",{name:row.id});
          push(out,data["name"]);
        } else { push(out,null); }
      }
      return {rows:out,count:len(out),first:out[0]};
    "#,
    )
    .await;
    assert_eq!(
        result["content"],
        json!({"rows":["a",null],"count":2,"first":"a"})
    );
    assert_eq!(result["completed"], json!(["list", "get"]));
}

#[tokio::test]
async fn stops_at_each_unsuccessful_decision() {
    for (name, decision) in [
        ("ask", "pending_approval"),
        ("deny", "denied"),
        ("fail", "error"),
    ] {
        let host = TestHost::default();
        let result = execute(
            &host,
            &format!(
                r#"let x=call("list",{{}});let y=call("{name}",{{}});return call("get",{{}});"#
            ),
        )
        .await;
        assert_eq!(result["decision"], decision);
        assert_eq!(result["completed"], json!(["list"]));
        assert_eq!(result["is_error"], true);
        assert_eq!(*host.0.lock().unwrap(), ["list", name]);
        if name == "ask" {
            assert_eq!(result["content"]["approval_id"], "a")
        }
    }
}

#[tokio::test]
async fn rejects_invalid_syntax_and_unknown_tools_before_writes() {
    let host = TestHost::default();
    for code in [
        "return call(\"not_listed\", {});",
        "return call(\"otto_execute\",{});",
        "return call(x,{});",
        "if true {} else {return 0;}",
        "return x.y; trailing",
        "return std::env::vars();",
        "loop {}",
        "return {x:1,x:2};",
        "return unknown;",
        "return call(\"get\",",
        "return [[[[",
    ] {
        let result = execute(&host, &format!(r#"let x=call("list",{{}}); {code}"#)).await;
        assert_eq!(result["is_error"], true, "{code}");
    }
    assert!(host.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn interpreter_budgets_are_enforced() {
    let host = TestHost::default();
    let list = "0,".repeat(99) + "0";
    let excessive = format!("for n in [{list}] {{let x=call(\"get\",{{}});}}return 0;");
    let result = execute(&host, &excessive).await;
    assert_eq!(result["is_error"], true);
    assert_eq!(host.0.lock().unwrap().len(), 16);
    for program in [
        format!("return {}0{};", "[".repeat(32), "]".repeat(32)),
        format!("let a=[]; for n in [{list}] {{push(a,a);}} return a;"),
        format!("let a=[{list}]; for n in a {{for m in a {{for i in a {{}}}}}}return 0;"),
        format!(
            "let a=[];for x in [{list}] {{push(a,\"{}\");}}return a;",
            "x".repeat(1000)
        ),
        "return 0;".repeat(2000),
    ] {
        let result = execute(&host, &program).await;
        assert_eq!(result["is_error"], true, "{result}");
    }
}

#[test]
fn search_handles_alternatives_aliases_typos_schema_and_pagination() {
    let catalog = crate::outward::otto_tool_specs();
    for (q, target) in [
        ("gti stats", "otto.git_status"),
        ("lstwrksps", "otto.list_workspaces"),
        ("kafka topics", "otto.list_broker_topics"),
        ("create isuse", "otto.create_issue"),
    ] {
        let result = search::run(catalog.clone(), &json!({"query":q})).unwrap();
        assert_eq!(result["tools"][0]["name"], target, "{q}");
    }
    let page = search::run(
        catalog.clone(),
        &json!({"queries":["git_status","otto.list_workspaces"],"match":"exact","limit":1}),
    )
    .unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["next_offset"], 1);
    let exact = search::run(
        catalog.clone(),
        &json!({"groups":["git"],"query":"repo_id","names":["otto.git_status"],"schemas":true}),
    )
    .unwrap();
    assert_eq!(exact["total"], 1);
    assert_eq!(exact["tools"][0]["inputSchema"]["type"], "object");
    for bad in [
        json!({"limit":0}),
        json!({"limit":51}),
        json!({"bogus":true}),
        json!({"query":"x".repeat(513)}),
    ] {
        assert!(search::run(catalog.clone(), &bad).is_err())
    }
}

fn results(args: Value) -> Vec<String> {
    let found = search::run(crate::outward::otto_tool_specs(), &args).unwrap();
    found["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn requests_keep_the_action_and_object_despite_unknown_values() {
    for (request, expected) in [
        ("ussing otto create pr", "otto.create_pr"),
        ("using otto, create a PR for my branch", "otto.create_pr"),
        (
            "please open a pull request from feat/foo into main",
            "otto.create_pr",
        ),
        ("raise an MR for repo bluebird", "otto.create_pr"),
        ("create a draft PR description", "otto.open_pr_draft"),
        ("merge PR 328", "otto.merge_pr"),
        ("show PR diff for #1582", "otto.get_pr_diff"),
        ("create Jira story, under BLUE42 board", "otto.create_issue"),
        (
            "file a bug in Jira for project Piccolo",
            "otto.create_issue",
        ),
        ("create a Jira ticket", "otto.create_issue"),
        ("query AWS STG database", "otto.query_db_readonly"),
        (
            "query the analytics database on azure",
            "otto.query_db_readonly",
        ),
        ("query AWS Athena", "otto.aws_athena_query"),
    ] {
        let hits = results(json!({"query":request,"schemas":true}));
        assert_eq!(
            hits.first().map(String::as_str),
            Some(expected),
            "{request}: {hits:?}"
        );
    }
}

#[test]
fn abbreviations_and_screen_actions_survive_competing_rest_routes() {
    let mut tools = crate::outward::otto_tool_specs();
    let rest = rest::RestCatalog::new(|_, _| true);
    tools.extend(rest.operations().filter_map(|(key, _, _)| rest.spec(key)));
    for (request, expected) in [
        ("PR this branch", "otto.create_pr"),
        ("view PR #26", "otto.get_pr"),
        ("start a ticket on our board", "otto.create_issue"),
        ("What's the status of APP-120?", "otto.get_issue"),
        ("which DBs are configured?", "otto.list_connections"),
        (
            "select 1 from table in PostgreSQL",
            "otto.query_db_readonly",
        ),
        ("fetch origin in the open repo tab", "otto.ui_git_fetch"),
        ("display my DB query as a chart", "otto.ui_db_set_view"),
        ("open the pull request screen", "otto.ui_git_tab"),
    ] {
        let page = search::run(tools.clone(), &json!({"query":request})).unwrap();
        assert_eq!(page["tools"][0]["name"], expected, "{request}");
    }
}

#[test]
fn natural_search_respects_narrowing_and_explicit_matching() {
    let query = "please create PR from unknownbranch";
    assert!(results(json!({"query":query,"match":"all"})).is_empty());
    assert!(results(json!({"query":query,"match":"exact"})).is_empty());
    assert!(results(json!({"query":query,"groups":["issues"]}))
        .iter()
        .all(|n| crate::profiles::group_of(n).is_some_and(|g| g.id == "issues")));
    assert!(results(json!({"query":query,"names":["otto.get_pr"]}))
        .iter()
        .all(|n| n == "otto.get_pr"));
    let restricted =
        search::run(vec![json!({"name":"otto.get_pr"})], &json!({"query":query})).unwrap();
    assert!(!restricted.to_string().contains("create_pr"));
    assert!(results(json!({"query":"xqzrtzz98 unwrtv 45302"})).is_empty());
}

#[test]
fn alternatives_surface_different_goals_before_filling_remaining_slots() {
    let queries = json!([
        "using Otto please create a PR for the current branch",
        "create a Jira story under project ORANGE",
        "query the staging database",
        "create pr"
    ]);
    let hits = results(json!({"queries":queries, "match":"auto", "limit":50}));
    assert_eq!(
        &hits[..3],
        [
            "otto.create_pr",
            "otto.create_issue",
            "otto.query_db_readonly"
        ]
    );
    let head = results(json!({"queries":queries, "schemas":true}));
    let tail = results(json!({"queries":queries, "offset":3,"limit":47}));
    assert_eq!([head, tail].concat(), hits);
    assert_eq!(
        hits.iter().collect::<std::collections::HashSet<_>>().len(),
        hits.len()
    );
}

#[test]
fn search_handles_new_operations_and_external_tools_without_a_synonym_list() {
    let tools = vec![
        json!({"name":"mcp__warehouse__inspect_shipments","description":"Show tracked parcels","inputSchema":{"properties":{"parcel_number":{"type":"string"}}}}),
        json!({"name":"mcp__warehouse__archive_shipments","description":"Mark parcels as archived"}),
        json!({"name":"otto.rest_delete_bins_by_id_items","description":"DELETE /bins/{id}/items · requires human approval"}),
        json!({"name":"otto.rest_get_bins_by_id_items","description":"GET /bins/{id}/items · requires human approval"}),
    ];
    for (query, name) in [
        (
            "please inspect my warehouse shimpents for January",
            "mcp__warehouse__inspect_shipments",
        ),
        ("parcel_number", "mcp__warehouse__inspect_shipments"),
        (
            "remove bins sample93 items",
            "otto.rest_delete_bins_by_id_items",
        ),
        ("show me bins red39 items", "otto.rest_get_bins_by_id_items"),
    ] {
        let page = search::run(tools.clone(), &json!({"query":query})).unwrap();
        assert_eq!(page["tools"][0]["name"], name, "{query}");
    }
}

#[test]
fn ui_intent_respects_the_callers_grant_and_background_reads() {
    let mut ungranted = crate::outward::otto_tool_specs();
    ungranted.retain(|t| {
        !t["name"]
            .as_str()
            .is_some_and(|n| n.starts_with("otto.ui_"))
    });
    ungranted.push(json!({"name":"otto_ui_request_control"}));
    for query in [
        "open the pull request screen",
        "drive the Otto app",
        "show this SQL in my database tab",
        "open Database Explorer",
        "show the chosen account in the AWS picker",
        "Switch the SQL results to a chart",
        "Put my text in the open vault page",
        "Which file have I selected in the Git panel?",
        "Press the run button in a workflow editor",
    ] {
        let hits = search::run(ungranted.clone(), &json!({"query":query})).unwrap();
        assert_eq!(
            hits["tools"][0]["name"], "otto_ui_request_control",
            "{query}"
        );
    }
    for query in [
        "show findings from this review",
        "Show recent requests in my API client",
        "Give me a high level view of the failing GitHub Actions steps",
        "Run SELECT * FROM customers in our AWS database",
        "select 1 from table in PostgreSQL",
        "using Otto create a PR from this branch",
        "query a staging database",
        "Use CSS to locate the login button in the DOM",
        "Tap a button in the iOS simulator",
        "What skills come with the app?",
        "Take me through the failed steps in the Actions logs",
        "Switch to a new Git branch in Otto",
        "Count all rows in the database",
        "Show the Android emulator console output",
    ] {
        let hits = search::run(ungranted.clone(), &json!({"query":query})).unwrap();
        assert_ne!(
            hits["tools"][0]["name"], "otto_ui_request_control",
            "{query}"
        );
    }
    let visible = results(json!({"query":"open the pull request screen"}));
    assert_eq!(visible[0], "otto.ui_git_tab");
    assert!(!visible.iter().any(|name| name.ends_with("request_control")));
    let restricted = search::run(
        ungranted,
        &json!({"query":"open my database tab","groups":["git"]}),
    )
    .unwrap();
    assert!(!restricted.to_string().contains("request_control"));
}

#[test]
fn everyday_actions_can_find_tools_without_naming_the_service() {
    for (query, expected) in [
        ("Anything I forgot to commit?", "otto.git_status"),
        ("What runs on a timer?", "otto.list_scheduled_tasks"),
        ("Where are my notes tagged?", "otto.vault_tags"),
        (
            "Could you pull up the AWS account picker?",
            "otto.ui_aws_list_accounts",
        ),
        ("Which projects can I open here?", "otto.list_workspaces"),
    ] {
        let top = results(json!({"query":query}));
        assert!(top.iter().any(|s| s == expected), "{query} => {top:?}");
    }
}

#[test]
fn short_product_requests_match_the_service_and_action() {
    let tools = vec![
        json!({"name":"otto.rest_get_containers_images","description":"GET /containers/images"}),
        json!({"name":"otto.rest_delete_containers_images_by_id","description":"DELETE /containers/images/{id}"}),
        json!({"name":"otto.rest_get_workspaces_by_id_api_client_environments","description":"GET /workspaces/{id}/api-client/environments"}),
        json!({"name":"otto.rest_get_repos_by_id_log","description":"GET /repos/{id}/log"}),
    ];
    for (query, expected) in [
        ("list Docker images", 0),
        ("delete a docker image", 1),
        ("list HTTP environments", 2),
        ("show the Git log", 3),
    ] {
        let page = search::run(tools.clone(), &json!({"query":query})).unwrap();
        assert_eq!(page["tools"][0]["name"], tools[expected]["name"], "{query}");
    }
}

#[test]
fn mixed_catalog_is_stable_across_input_order_and_page_boundaries() {
    let mut tools = crate::outward::otto_tool_specs();
    let rest = rest::RestCatalog::new(|_, path| path.contains("design"));
    tools.extend(rest.operations().filter_map(|(key, _, _)| rest.spec(key)));
    let search =
        |items: &[Value], offset: usize, limit: usize| {
            search::run(
            items.to_vec(),
            &json!({"queries":["find a design", "create a pr"], "offset":offset, "limit":limit}),
        ).unwrap()["tools"].as_array().unwrap().clone()
        };
    let expected = search(&tools, 0, 20);
    assert_eq!(expected.len(), 20);
    assert_eq!(expected[1]["name"], "otto.create_pr");
    assert!(expected[..10].iter().any(|t| t["group"] == "rest"));
    assert!(expected[..10]
        .iter()
        .any(|t| t["group"] != "rest" && t["group"] != "git"));
    tools.reverse();
    assert_eq!(
        [search(&tools, 0, 8), search(&tools, 8, 12)].concat(),
        expected
    );
}

#[test]
fn distinguish_viewing_data_from_operating_the_window() {
    let tools = vec![
        json!({"name":"otto_ui_request_control"}),
        json!({"name":"otto_get_pr_diff"}),
        json!({"name":"otto_k8s_action"}),
    ];
    for (ask, expected) in [
        (
            "Take me to Kubernetes in the app",
            "otto_ui_request_control",
        ),
        (
            "Which module is open in the Otto app?",
            "otto_ui_request_control",
        ),
        ("View the PR diff", "otto_get_pr_diff"),
    ] {
        let page = search::run(tools.clone(), &json!({"query":ask})).unwrap();
        assert_eq!(page["tools"][0]["name"], expected, "{ask}");
    }
}

#[tokio::test]
async fn settings_preview_has_scopes_and_no_execution_path() {
    let rest = rest::RestCatalog::new(|_, p| p == "/design/projects");
    let preview = |args: Value| serde_json::from_value::<FindTools>(args).unwrap();
    for (source, ask, expected) in [
        ("ui", "open the pull request screen", "otto.ui_git_tab"),
        (
            "native",
            "create a drawing on canvas",
            "canvas_create_scene",
        ),
        (
            "rest",
            "create a design project",
            "otto.rest_post_design_projects",
        ),
        ("builtins", "create a PR", "otto.create_pr"),
    ] {
        let page = preview(json!({"source":source,"queries":[ask]}))
            .search(&rest)
            .await
            .unwrap();
        assert_eq!(page["names"][0], expected, "{source}: {page}");
        assert!(page.get("tools").is_none());
    }
    let first = preview(json!({"queries":[]})).search(&rest).await.unwrap();
    assert_eq!(first["next_offset"], 10);
    assert!(serde_json::from_value::<FindTools>(json!({"queries":[],"code":"return 1;"})).is_err());
    assert!(preview(json!({"queries":["a".repeat(513)]}))
        .search(&rest)
        .await
        .is_err());
}

/// OT-24.03: Submit a nested loop over 100 fixtures. Preview the call bound,
/// enforce the runtime ceiling, and account for partial results.
#[tokio::test]
async fn nested_loop_over_100_fixtures_previews_bound_enforces_ceiling_and_accounts_partial_results(
) {
    let host = TestHost::default();
    let ten = "0,1,2,3,4,5,6,7,8,9";
    let program = format!(
        "let rows = [{ten}]; let cols = [{ten}]; let out = []; \
         for r in rows {{ for c in cols {{ let v = call(\"get\", {{\"r\": r, \"c\": c}}); push(out, v); }} }} \
         return out;"
    );

    // 1. Preview predicts the exact 100-call bound without executing any call.
    let preview = run(&host, EXECUTE, &json!({ "code": program, "preview": true })).await;
    assert_eq!(preview["decision"], "preview");
    assert_eq!(preview["executed"], false);
    assert!(
        host.0.lock().unwrap().is_empty(),
        "preview must execute 0 calls"
    );
    assert_eq!(preview["prediction"]["max_loop_depth"], 2);
    assert_eq!(preview["prediction"]["max_call_loop_depth"], 2);
    assert_eq!(preview["prediction"]["predicted_max_calls"], 100);
    assert_eq!(preview["prediction"]["max_fanout"], 100);
    assert_eq!(preview["prediction"]["exceeds_call_ceiling"], true);
    assert_eq!(preview["prediction"]["invoked_tools"], json!(["get"]));

    // 2. Execution enforces the runtime ceiling (16 calls) and accounts for all 16 partial results.
    let ran = run(&host, EXECUTE, &json!({ "code": program })).await;
    assert_eq!(ran["is_error"], true);
    assert_eq!(ran["executed"], true);
    assert_eq!(host.0.lock().unwrap().len(), 16);
    assert_eq!(ran["completed"].as_array().unwrap().len(), 16);
    assert_eq!(ran["accounting"]["completed_calls"], 16);
    assert_eq!(ran["accounting"]["ceiling_hit"], true);
    assert_eq!(
        ran["accounting"]["partial_results"]
            .as_array()
            .unwrap()
            .len(),
        16
    );
    assert!(
        ran["accounting"]["total_io_bytes"].as_u64().unwrap() > 0,
        "accounting must track cumulative I/O bytes"
    );
    assert!(
        ran["accounting"]["stop_reason"]
            .as_str()
            .unwrap_or("")
            .contains("16"),
        "stop_reason must name the ceiling: {:?}",
        ran["accounting"]
    );

    // 3. Tighter caller-specified ceiling (`max_calls: 5`) is honored.
    let host2 = TestHost::default();
    let bounded = run(&host2, EXECUTE, &json!({ "code": program, "max_calls": 5 })).await;
    assert_eq!(bounded["is_error"], true);
    assert_eq!(host2.0.lock().unwrap().len(), 5);
    assert_eq!(bounded["accounting"]["completed_calls"], 5);
    assert_eq!(
        bounded["accounting"]["partial_results"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

/// OT-24.03: Unbounded nested loops, extreme fan-out (100x100 = 10,000), and
/// writes inside nested loops are blocked BEFORE executing a single call.
#[tokio::test]
async fn blocks_unbounded_nested_loops_extreme_fanout_and_nested_writes_before_first_call() {
    #[derive(Default)]
    struct WriteAwareHost(Mutex<Vec<String>>);
    impl Host for WriteAwareHost {
        async fn catalog(&self) -> Result<Vec<Value>, String> {
            Ok(["list", "get", "otto.create_issue"]
                .into_iter()
                .map(|name| json!({ "name": name }))
                .collect())
        }
        async fn invoke(&self, name: &str, args: Value) -> Result<Value, Value> {
            self.0.lock().unwrap().push(name.to_string());
            Ok(args)
        }
    }

    let host = WriteAwareHost::default();
    let hundred = "0,".repeat(99) + "0";

    // A) 100x100 nested loop = 10,000 predicted calls > HARD_STATIC_FANOUT_LIMIT (256).
    let fanout_10k = format!(
        "let a = [{hundred}]; let b = [{hundred}]; \
         for x in a {{ for y in b {{ let r = call(\"get\", {{}}); }} }} return 0;"
    );
    let r1 = run(&host, EXECUTE, &json!({ "code": fanout_10k })).await;
    assert_eq!(r1["is_error"], true);
    assert_eq!(r1["executed"], false);
    assert_eq!(r1["prediction"]["predicted_max_calls"], 10_000);
    assert_eq!(r1["prediction"]["blocked_before_execution"], true);
    assert!(host.0.lock().unwrap().is_empty());

    // B) Dynamic nested loop invoking tools -> unbounded_calls = true -> blocked pre-execution.
    let dynamic_nested = r#"
        let outer = call("list", {});
        for a in outer {
            for b in outer {
                let x = call("get", {"a": a, "b": b});
            }
        }
        return 0;
    "#;
    let r2 = run(&host, EXECUTE, &json!({ "code": dynamic_nested })).await;
    assert_eq!(r2["is_error"], true);
    assert_eq!(r2["executed"], false);
    assert_eq!(r2["prediction"]["unbounded_calls"], true);
    assert_eq!(r2["prediction"]["blocked_before_execution"], true);
    assert!(host.0.lock().unwrap().is_empty());

    // C) Nested loop invoking a mutating write tool -> blocked pre-execution, names write tool.
    let nested_write = r#"
        let xs = [1, 2];
        let ys = [3, 4];
        for x in xs {
            for y in ys {
                let w = call("otto.create_issue", {"x": x, "y": y});
            }
        }
        return 0;
    "#;
    let r3 = run(&host, EXECUTE, &json!({ "code": nested_write })).await;
    assert_eq!(r3["is_error"], true);
    assert_eq!(r3["executed"], false);
    assert_eq!(r3["prediction"]["has_writes_in_loop"], true);
    assert_eq!(
        r3["prediction"]["write_tools"],
        json!(["otto.create_issue"])
    );
    assert_eq!(r3["prediction"]["blocked_before_execution"], true);
    assert!(host.0.lock().unwrap().is_empty());
}

/// OT-24.03: Cumulative I/O byte ceiling stops runaway payload accumulation
/// cleanly and accounts for partial results.
#[tokio::test]
async fn cumulative_io_byte_ceiling_stops_execution_with_partial_accounting() {
    let host = TestHost::default();
    let payload = "x".repeat(200);
    let program = format!(
        "let a = call(\"get\", {{\"p\": \"{payload}\"}}); \
         let b = call(\"get\", {{\"p\": \"{payload}\"}}); \
         let c = call(\"get\", {{\"p\": \"{payload}\"}}); \
         return c;"
    );
    // Each call sends ~210 bytes and receives ~210 bytes (~420 bytes/call).
    // With max_bytes = 600, call 1 completes (~420 bytes) and call 2 trips the byte ceiling.
    let res = run(
        &host,
        EXECUTE,
        &json!({ "code": program, "max_bytes": 600 }),
    )
    .await;
    assert_eq!(res["is_error"], true);
    assert_eq!(res["accounting"]["ceiling_hit"], true);
    assert!(
        res["accounting"]["completed_calls"].as_u64().unwrap() <= 2,
        "must stop before executing all 3 calls: {:?}",
        res["accounting"]
    );
    assert!(
        res["accounting"]["stop_reason"]
            .as_str()
            .unwrap_or("")
            .contains("byte ceiling"),
        "stop_reason must name byte ceiling: {:?}",
        res["accounting"]
    );
}

/// OT-24.09 & OT-24.10: Scrubbed intermediate values and expression failure
/// links back to the originating tool result (both allowed-then-bad-shape and
/// refused call with zero execution).
#[tokio::test]
async fn ot_24_09_and_10_scrubs_intermediates_and_links_failed_expressions() {
    #[derive(Default)]
    struct InspectHost(Mutex<Vec<String>>);
    impl Host for InspectHost {
        async fn catalog(&self) -> Result<Vec<Value>, String> {
            Ok(["fetch_config", "delete_secret"]
                .into_iter()
                .map(|name| json!({ "name": name }))
                .collect())
        }
        async fn invoke(&self, name: &str, _args: Value) -> Result<Value, Value> {
            if name == "delete_secret" {
                return Err(json!({
                    "decision": "denied",
                    "executed": false,
                    "reason": "policy denied delete_secret"
                }));
            }
            self.0.lock().unwrap().push(name.to_string());
            Ok(json!({
                "status": "ok",
                "api_key": "sk-secretvalue1234567890",
                "items": "not-an-array"
            }))
        }
    }

    let host = InspectHost::default();

    // Allowed call whose result contains a secret + later expression fails iterating a string.
    let res = run(
        &host,
        EXECUTE,
        &json!({
            "code": r#"
                let cfg = call("fetch_config", {});
                for item in cfg.items {
                    return item;
                }
                return cfg;
            "#
        }),
    )
    .await;
    assert_eq!(res["is_error"], true);
    let intermediates = res["accounting"]["intermediates"].as_array().unwrap();
    assert_eq!(intermediates.len(), 1);
    assert_eq!(intermediates[0]["tool"], "fetch_config");
    assert_eq!(intermediates[0]["executed"], true);
    assert!(
        !intermediates[0]["scrubbed_value"]
            .to_string()
            .contains("sk-secretvalue1234567890"),
        "intermediate value must be scrubbed"
    );
    let link = &res["accounting"]["failure_link"];
    assert_eq!(link["origin_tool"], "fetch_config");
    assert_eq!(link["origin_call_index"], 0);
    assert_eq!(link["expression"], "for item in value");
    assert!(link["error_message"].as_str().unwrap().contains("array"));

    // Refused call executes zero tool actions and links failure to exact refused tool.
    let before_calls = host.0.lock().unwrap().len();
    let refused = run(
        &host,
        EXECUTE,
        &json!({
            "code": r#"let r = call("delete_secret", {}); return r;"#
        }),
    )
    .await;
    assert_eq!(host.0.lock().unwrap().len(), before_calls);
    assert_eq!(refused["executed"], false);
    assert_eq!(
        refused["accounting"]["failure_link"]["origin_tool"],
        "delete_secret"
    );
    assert_eq!(
        refused["accounting"]["failure_link"]["origin_executed"],
        false
    );
}

/// OT-24.03: Nested loops whose inner body immediately returns must not claim
/// an impossible `predicted_min_calls` of 100 when the VM returns after 1 call.
#[tokio::test]
async fn ot_24_03_nested_early_return_lowers_predicted_min_calls() {
    #[derive(Default)]
    struct CountHost(Mutex<usize>);
    impl Host for CountHost {
        async fn catalog(&self) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "name": "get" })])
        }
        async fn invoke(&self, _name: &str, _args: Value) -> Result<Value, Value> {
            *self.0.lock().unwrap() += 1;
            Ok(json!({ "ok": true }))
        }
    }
    let host = CountHost::default();
    let code = r#"
        let xs = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let ys = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        for x in xs {
            for y in ys {
                return call("get", { "x": x, "y": y });
            }
        }
        return null;
    "#;
    let preview = run(&host, EXECUTE, &json!({ "code": code, "preview": true })).await;
    assert_eq!(*host.0.lock().unwrap(), 0, "preview must execute 0 calls");
    assert_eq!(preview["prediction"]["predicted_max_calls"], 100);
    assert_eq!(
        preview["prediction"]["predicted_min_calls"], 1,
        "early return short-circuits nested loops after 1 call: {preview}"
    );
    let actual = run(&host, EXECUTE, &json!({ "code": code })).await;
    assert_ne!(actual["is_error"], true);
    assert_eq!(actual["executed"], true);
    assert_eq!(actual["content"]["ok"], true);
    assert_eq!(*host.0.lock().unwrap(), 1);
    assert!(
        preview["prediction"]["predicted_min_calls"]
            .as_u64()
            .unwrap()
            <= *host.0.lock().unwrap() as u64
    );
}

/// OT-24.03 (post-R2): When a loop can return from the program, a trailing
/// `return call("get", {})` after the loop must contribute 0 to
/// `predicted_min_calls` instead of inflating the minimum above actual calls.
#[tokio::test]
async fn ot_24_03_nested_early_return_keeps_trailing_call_min_at_zero() {
    #[derive(Default)]
    struct CountHost(Mutex<usize>);
    impl Host for CountHost {
        async fn catalog(&self) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "name": "get" })])
        }
        async fn invoke(&self, _name: &str, _args: Value) -> Result<Value, Value> {
            *self.0.lock().unwrap() += 1;
            Ok(json!({ "ok": true }))
        }
    }
    let host = CountHost::default();
    let code = r#"
        let xs = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let ys = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        for x in xs {
            for y in ys {
                return call("get", { "x": x, "y": y });
            }
        }
        return call("get", {});
    "#;
    let preview = run(&host, EXECUTE, &json!({ "code": code, "preview": true })).await;
    assert_eq!(*host.0.lock().unwrap(), 0, "preview must execute 0 calls");
    assert_eq!(
        preview["prediction"]["predicted_min_calls"], 1,
        "trailing call after returning loop must contribute 0 to predicted_min_calls: {preview}"
    );
    let actual = run(&host, EXECUTE, &json!({ "code": code })).await;
    assert_ne!(actual["is_error"], true);
    assert_eq!(actual["executed"], true);
    assert_eq!(*host.0.lock().unwrap(), 1);
    assert!(
        preview["prediction"]["predicted_min_calls"]
            .as_u64()
            .unwrap()
            <= *host.0.lock().unwrap() as u64
    );
}

/// OT-24.10: Arrays, objects, and `push()` preserve per-element and per-field
/// tool origins so failing expressions link to the exact originating tool.
#[tokio::test]
async fn ot_24_10_tracks_per_element_object_field_and_pushed_origins() {
    struct TwoToolsHost;
    impl Host for TwoToolsHost {
        async fn catalog(&self) -> Result<Vec<Value>, String> {
            Ok(vec![
                json!({ "name": "first" }),
                json!({ "name": "second" }),
            ])
        }
        async fn invoke(&self, name: &str, _args: Value) -> Result<Value, Value> {
            match name {
                "first" => Ok(json!(["ok"])),
                "second" => Ok(json!(42)),
                _ => Err(json!({ "error": "unknown" })),
            }
        }
    }

    let host = TwoToolsHost;

    // 1. Array literal indexing element 1 must blame `second`, not `first`.
    let arr_res = run(
        &host,
        EXECUTE,
        &json!({
            "code": r#"
                let a = [call("first", {}), call("second", {})];
                return len(a[1]);
            "#
        }),
    )
    .await;
    assert_eq!(arr_res["is_error"], true);
    assert_eq!(
        arr_res["accounting"]["failure_link"]["origin_tool"], "second",
        "array[1] failure must link to second tool: {arr_res}"
    );
    assert_eq!(
        arr_res["accounting"]["failure_link"]["origin_call_index"],
        1
    );
    assert_eq!(
        arr_res["accounting"]["failure_link"]["origin_result_scrubbed"],
        42
    );

    // 2. Object literal field access must blame `second`, not `first`.
    let obj_res = run(
        &host,
        EXECUTE,
        &json!({
            "code": r#"
                let o = { "a": call("first", {}), "b": call("second", {}) };
                return len(o.b);
            "#
        }),
    )
    .await;
    assert_eq!(obj_res["is_error"], true);
    assert_eq!(
        obj_res["accounting"]["failure_link"]["origin_tool"],
        "second"
    );
    assert_eq!(
        obj_res["accounting"]["failure_link"]["origin_call_index"],
        1
    );

    // 3. Pushed values into an array must retain individual origins.
    let push_res = run(
        &host,
        EXECUTE,
        &json!({
            "code": r#"
                let a = [];
                push(a, call("first", {}));
                push(a, call("second", {}));
                return len(a[1]);
            "#
        }),
    )
    .await;
    assert_eq!(push_res["is_error"], true);
    assert_eq!(
        push_res["accounting"]["failure_link"]["origin_tool"],
        "second"
    );
    assert_eq!(
        push_res["accounting"]["failure_link"]["origin_call_index"],
        1
    );
}
