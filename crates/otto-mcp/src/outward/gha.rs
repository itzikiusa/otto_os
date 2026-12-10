//! GitHub Actions slice of the outward MCP surface (`otto.gha_*`): three
//! reads (no approval; the log outline opt-in, like Jenkins') and one action
//! tool, `gha_action`, approval-gated (DANGEROUS + IRREVERSIBLE). Its route
//! refuses an agent credential, so the governed path replays an approved (or
//! rule-approved) call as the person ([`super::GOVERNED_AS_PERSON`]); the
//! self-call carries the workflow's name (`workflow`) as `confirm_name` —
//! the approval is the confirmation. Connections are the person's own rows.

use otto_core::Error;
use serde_json::{json, Value};

use super::exec::{arg_str, opt_query, seg, SelfCall};

const CAT: &str = "GitHub Actions";

/// `gha_action`'s actions (the route's names).
pub const ACTIONS: &[&str] = &[
    "dispatch",
    "rerun",
    "rerun_failed",
    "rerun_job",
    "cancel",
    "review",
];

/// Tool specs appended to `otto_tool_specs()`.
pub fn specs() -> Vec<Value> {
    // Kept terse: ottod's tools/list byte budget.
    let conn = json!({"type":"string","description":"Connection id or name"});
    let s = json!({"type":"string"});
    let int = json!({"type":"integer"});
    vec![
        json!({"name":"otto.gha_list_runs","mutating":false,"category":CAT,
            "description":"GitHub Actions runs. No connection_id: the connections; no repo: waiting/running/recent per repo. Read-only.",
            "inputSchema":{"type":"object","properties":{"connection_id":s,"repo":s,"workflow_id":int,"status":s,"branch":s}}}),
        json!({"name":"otto.gha_get_run","mutating":false,"category":CAT,
            "description":"One run: jobs, steps, jobs graph, pending deployments. Read-only.",
            "inputSchema":{"type":"object","required":["connection_id","repo","run_id"],"properties":{
                "connection_id":conn,"repo":s,"run_id":int,"attempt":int}}}),
        json!({"name":"otto.gha_run_outline","mutating":false,"category":CAT,
            "description":"Compact log of a finished job: steps, failing blocks; block = its text. Read-only.",
            "inputSchema":{"type":"object","required":["connection_id","repo","job_id"],"properties":{
                "connection_id":conn,"repo":s,"job_id":int,"block":int}}}),
        json!({"name":"otto.gha_action","mutating":true,"category":CAT,
            "description":"As the person (approval): action = dispatch (workflow_id, ref, inputs) | rerun | rerun_failed | cancel | review (state approved|rejected, comment) on run_id | rerun_job (job_id). workflow = its name. dry_run: check only.",
            "inputSchema":{"type":"object","required":["connection_id","repo","action","workflow"],"properties":{
                "connection_id":conn,"repo":s,"action":s,"workflow":s,"run_id":int,"job_id":int,
                "workflow_id":int,"ref":s,"inputs":{"type":"object"},"debug":{"type":"boolean"},
                "state":s,"comment":s,"dry_run":{"type":"boolean"}}}}),
    ]
}

/// Map `gha_*` tools to their `/api/v1/gha/*` self-calls.
pub fn route_for(tool: &str, args: &Value) -> Result<SelfCall, Error> {
    let conns = "/api/v1/gha/connections";
    let id = || arg_str(args, "connection_id").map(|c| format!("{conns}/{}", seg(&c)));
    let num = |k: &str| {
        args.get(k)
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Invalid(format!("{k} is required (a number)")))
    };
    match tool {
        "gha_list_runs" => Ok(match args.get("connection_id").and_then(Value::as_str) {
            None | Some("") => SelfCall::get(conns.into()),
            Some(_)
                if args
                    .get("repo")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty) =>
            {
                SelfCall::get(format!("{}/status", id()?))
            }
            Some(_) => SelfCall::get(format!(
                "{}/runs?per_page=20&{}",
                id()?,
                opt_query(
                    args,
                    &[
                        ("repo", "repo"),
                        ("workflow_id", "workflow_id"),
                        ("status", "status"),
                        ("branch", "branch")
                    ]
                )
            )),
        }),
        "gha_get_run" => Ok(SelfCall::get(format!(
            "{}/run?repo={}&run_id={}{}",
            id()?,
            seg(&arg_str(args, "repo")?),
            num("run_id")?,
            args.get("attempt")
                .and_then(Value::as_i64)
                .map(|a| format!("&attempt={a}"))
                .unwrap_or_default()
        ))),
        "gha_run_outline" => Ok(SelfCall::get(format!(
            "{}/log/agent-outline?job={}&number={}{}",
            id()?,
            seg(&arg_str(args, "repo")?),
            num("job_id")?,
            args.get("block")
                .and_then(Value::as_i64)
                .map(|b| format!("&block={b}"))
                .unwrap_or_default()
        ))),
        "gha_action" => {
            let action = arg_str(args, "action")?;
            if !ACTIONS.contains(&action.as_str()) {
                return Err(Error::Invalid(format!(
                    "action '{action}' is not one of {}",
                    ACTIONS.join(", ")
                )));
            }
            let mut body = json!({
                "action": action,
                "repo": arg_str(args, "repo")?,
                "confirm_name": arg_str(args, "workflow")?,
            });
            for k in [
                "run_id",
                "job_id",
                "workflow_id",
                "ref",
                "inputs",
                "debug",
                "state",
                "comment",
                "dry_run",
            ] {
                if let Some(v) = args.get(k).filter(|v| !v.is_null()) {
                    body[k] = v.clone();
                }
            }
            Ok(SelfCall::post(format!("{}/action", id()?), body))
        }
        other => Err(Error::Invalid(format!("unknown otto tool '{other}'"))),
    }
}

/// The approval card's line for `gha_action`: what runs, where, with every
/// option that changes what happens.
pub fn dangerous_detail(tool: &str, args: &Value) -> Option<String> {
    if tool != "gha_action" {
        return None;
    }
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("?");
    let n = |k: &str| args.get(k).and_then(Value::as_i64);
    let what = match s("action") {
        "dispatch" => format!(
            "run workflow '{}' on {}",
            s("workflow"),
            args.get("ref")
                .and_then(Value::as_str)
                .unwrap_or("the default branch")
        ),
        "review" => format!(
            "{} the pending deployment of '{}' run {}{}",
            if s("state") == "approved" {
                "APPROVE"
            } else {
                "REJECT"
            },
            s("workflow"),
            n("run_id").map_or("?".into(), |r| r.to_string()),
            args.get("comment")
                .and_then(Value::as_str)
                .map(|c| format!(" with the comment \"{c}\""))
                .unwrap_or_default()
        ),
        "rerun_job" => format!(
            "re-run job {} of '{}'",
            n("job_id").map_or("?".into(), |r| r.to_string()),
            s("workflow")
        ),
        a => format!(
            "{} '{}' run {}",
            a.replace('_', " "),
            s("workflow"),
            n("run_id").map_or("?".into(), |r| r.to_string())
        ),
    };
    let mut extra = Vec::new();
    if let Some(i) = args
        .get("inputs")
        .and_then(Value::as_object)
        .filter(|i| !i.is_empty())
    {
        extra.push(format!(
            "inputs {}",
            i.iter()
                .map(|(k, v)| format!("{k}={}", v.as_str().map_or(v.to_string(), str::to_owned)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if args.get("debug").and_then(Value::as_bool) == Some(true) {
        extra.push("debug logging".into());
    }
    if args.get("dry_run").and_then(Value::as_bool) == Some(true) {
        extra.push("dry run: nothing is sent".into());
    }
    Some(format!(
        "GitHub Actions: {what} in {} (connection '{}'), as you{}",
        s("repo"),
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
    fn gha_tools_are_classified() {
        let all = otto_tool_specs();
        for name in [
            "gha_list_runs",
            "gha_get_run",
            "gha_run_outline",
            "gha_action",
        ] {
            let spec = all
                .iter()
                .find(|s| s["name"] == format!("otto.{name}"))
                .unwrap_or_else(|| panic!("missing spec otto.{name}"));
            let action = name == "gha_action";
            assert_eq!(spec["category"], json!(CAT));
            assert_eq!(spec["mutating"], json!(action), "{name}");
            for list in [DANGEROUS, IRREVERSIBLE, GOVERNED_AS_PERSON] {
                assert_eq!(list.contains(&name), action, "{name}");
            }
            // Log content is opt-in, like Jenkins'; the action starts off.
            let opt_in = name == "gha_run_outline";
            assert_eq!(OPT_IN_READS.contains(&name), opt_in, "{name}");
            assert_eq!(
                DEFAULT_ENABLED.contains(&name),
                !opt_in && !action,
                "{name}"
            );
            assert!(!NATIVE_SESSION_WRITERS.contains(&name), "{name}");
            assert!(pin_global(name), "{name}");
            assert!(
                REF_ARGS.contains(&(name, "connection_id", "gha_connection")),
                "{name}"
            );
        }
    }

    #[test]
    fn reads_route_to_their_routes() {
        let get = |args: Value, tool: &str| {
            let call = exec_route(tool, &args).unwrap();
            assert_eq!(call.method, Method::Get, "{tool}");
            call.path
        };
        let c = "/api/v1/gha/connections";
        assert_eq!(get(json!({}), "gha_list_runs"), c);
        assert_eq!(
            get(json!({"connection_id":"c1"}), "gha_list_runs"),
            format!("{c}/c1/status")
        );
        assert_eq!(
            get(
                json!({"connection_id":"c1","repo":"acme/shop","status":"failure","workflow_id":7}),
                "gha_list_runs"
            ),
            format!("{c}/c1/runs?per_page=20&repo=acme%2Fshop&workflow_id=7&status=failure")
        );
        assert_eq!(
            get(
                json!({"connection_id":"c1","repo":"acme/shop","run_id":42,"attempt":2}),
                "gha_get_run"
            ),
            format!("{c}/c1/run?repo=acme%2Fshop&run_id=42&attempt=2")
        );
        assert_eq!(
            get(
                json!({"connection_id":"c1","repo":"acme/shop","job_id":9,"block":3}),
                "gha_run_outline"
            ),
            format!("{c}/c1/log/agent-outline?job=acme%2Fshop&number=9&block=3")
        );
        assert!(exec_route(
            "gha_get_run",
            &json!({"connection_id":"c1","repo":"acme/shop"})
        )
        .is_err());
    }

    #[test]
    fn the_action_posts_the_route_body_with_the_workflow_as_confirmation() {
        let call = exec_route(
            "gha_action",
            &json!({"connection_id":"c1","repo":"acme/shop","action":"dispatch","workflow":"Deploy",
                "workflow_id":7,"ref":"main","inputs":{"env":"staging"},"junk":1}),
        )
        .unwrap();
        assert_eq!(call.method, Method::Post);
        assert_eq!(call.path, "/api/v1/gha/connections/c1/action");
        assert_eq!(
            call.body.unwrap(),
            json!({"action":"dispatch","repo":"acme/shop","confirm_name":"Deploy","workflow_id":7,"ref":"main","inputs":{"env":"staging"}})
        );
        let review = exec_route(
            "gha_action",
            &json!({"connection_id":"c1","repo":"acme/shop","action":"review","workflow":"Deploy","run_id":5,"state":"approved","comment":"ok"}),
        )
        .unwrap();
        assert_eq!(review.body.unwrap()["state"], "approved");
        assert!(exec_route(
            "gha_action",
            &json!({"connection_id":"c1","repo":"acme/shop","action":"delete","workflow":"Deploy"})
        )
        .is_err());
        assert!(
            exec_route(
                "gha_action",
                &json!({"connection_id":"c1","repo":"acme/shop","action":"cancel"})
            )
            .is_err(),
            "the workflow's name is required"
        );
    }

    #[test]
    fn the_approval_card_names_what_changes() {
        let d = dangerous_detail(
            "gha_action",
            &json!({"connection_id":"c1","repo":"acme/shop","action":"review","workflow":"Deploy","run_id":5,"state":"approved"}),
        )
        .unwrap();
        assert!(
            d.contains("APPROVE") && d.contains("'Deploy'") && d.contains("acme/shop"),
            "{d}"
        );
        let d = dangerous_detail(
            "gha_action",
            &json!({"repo":"acme/shop","action":"dispatch","workflow":"Deploy","ref":"main","inputs":{"env":"prod"},"debug":true}),
        )
        .unwrap();
        assert!(
            d.contains("run workflow 'Deploy' on main")
                && d.contains("env=prod")
                && d.contains("debug"),
            "{d}"
        );
        assert!(dangerous_detail("gha_get_run", &json!({})).is_none());
    }
}
