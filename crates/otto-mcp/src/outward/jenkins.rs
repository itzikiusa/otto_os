//! Jenkins slice of the outward MCP surface (`otto.jenkins_*`, design
//! `jenkins-devops.md` §4 layer 7 and ci-redesign §10): reads through each
//! route's own RBAC, and two actions.
//! - `DEFAULT_ENABLED`: list_controllers, list_jobs, get_build, get_job,
//!   wait_build, lint, steps.
//! - `ci_environments` (default-enabled): version per environment of a job
//!   linked to its deploy repository (design §9; `envs.rs` in otto-jenkins).
//! - Opt-in reads: `build_log` and `build_outline` — console content, like
//!   `k8s_logs` / `sim_logs` (bounded and redacted by their routes).
//! - Actions, off until enabled, every call approval-gated (DANGEROUS +
//!   IRREVERSIBLE: only a per-tool rule with `allow_irreversible`, narrowed
//!   by controller / job if the operator likes, skips the card):
//!   `jenkins_build` (`dry_run` = a no-write plan, no approval) and
//!   `jenkins_build_action` (abort | rebuild | input_proceed | input_abort).
//!   The console's own write routes refuse an agent credential; the governed
//!   path replays an approved action as the person (`GOVERNED_AS_PERSON`), with
//!   `confirm_name` = the job the call named.
//!
//! Controllers are global rows (`pin_global`), except `jenkins_lint`, whose
//! `path` names a file in a workspace. Kept in its own module so
//! `catalog::otto_tool_specs` and `exec::route_for` stay under their ratchets.

use otto_core::Error;
use serde_json::{json, Value};

use super::exec::{arg_i64, arg_str, opt_query, seg, SelfCall};

const CAT: &str = "Jenkins";

/// `abort | rebuild | input_proceed | input_abort` → the console route.
const ACTIONS: &[(&str, &str)] = &[
    ("abort", "abort"),
    ("rebuild", "rebuild"),
    ("input_proceed", "input/proceed"),
    ("input_abort", "input/abort"),
];

/// A `jenkins_build` dry run: a read (no approval, nothing sent).
pub fn is_preview(tool: &str, args: &Value) -> bool {
    tool == "jenkins_build" && args.get("dry_run").and_then(Value::as_bool) == Some(true)
}

/// The approval card's line for an action (the controller is named by
/// `catalog::detail_with_target`).
pub fn dangerous_detail(tool: &str, args: &Value) -> Option<String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("?");
    let number = args.get("number").map(|n| n.to_string().replace('"', ""));
    let values = |k: &str| {
        let m = args.get(k).and_then(Value::as_object)?;
        let shown: Vec<String> = m
            .iter()
            .map(|(k, v)| {
                let v = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                format!("{k}={}", otto_core::redact::redact_text(&v).value)
            })
            .collect();
        (!shown.is_empty()).then(|| format!(" with {}", shown.join(", ")))
    };
    Some(match tool {
        "jenkins_build" => format!(
            "Start a build of {}{}{}",
            s("job"),
            args.get("branch")
                .and_then(Value::as_str)
                .map(|b| format!(" on branch {b}"))
                .unwrap_or_default(),
            values("parameters").unwrap_or_default()
        ),
        "jenkins_build_action" => {
            let what = match s("action") {
                "abort" => "Abort".to_string(),
                "rebuild" => "Rebuild".to_string(),
                "input_proceed" => format!(
                    "Proceed on the input step{}",
                    args.get("input_id")
                        .and_then(Value::as_str)
                        .map(|i| format!(" {i}"))
                        .unwrap_or_default()
                ),
                "input_abort" => "Abort at the input step of".to_string(),
                other => other.to_string(),
            };
            format!(
                "{what} {} #{}{}",
                s("job"),
                number.unwrap_or_else(|| "?".into()),
                values("values").unwrap_or_default()
            )
        }
        _ => return None,
    })
}

/// Tool specs appended to `otto_tool_specs()`.
pub fn specs() -> Vec<Value> {
    // Kept terse: ottod's tools/list byte budget (the names say the rest).
    let ctl = json!({"type":"string"});
    let job = json!({"type":"string","description":"Full name, e.g. team/svc/main"});
    let int = json!({"type":"integer"});
    vec![
        json!({"name":"otto.jenkins_list_controllers","mutating":false,"category":CAT,
            "description":"Jenkins controllers in Otto (id = controller_id). Read-only.",
            "inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"otto.jenkins_list_jobs","mutating":false,"category":CAT,
            "description":"Jobs, flat: full_name, kind, color (red = last build failed), last_build. folder, q, depth 1-4, offset/limit. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id"],"properties":{
                "controller_id":ctl,"folder":{"type":"string"},"q":{"type":"string"},
                "depth":int,"offset":int,"limit":int}}}),
        json!({"name":"otto.jenkins_get_build","mutating":false,"category":CAT,
            "description":"A build: result, parameters, changes, stages (id = build_log node), failed tests. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id","job","number"],"properties":{
                "controller_id":ctl,"job":job,"number":int}}}),
        json!({"name":"otto.jenkins_build_log","mutating":false,"category":CAT,
            "description":"Bounded, redacted console: last tail lines (200, max 2000) within max_bytes; node = a stage; offset = next_offset to read on. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id","job","number"],"properties":{
                "controller_id":ctl,"job":job,"number":int,"node":{"type":"string"},
                "tail":int,"offset":int,"max_bytes":int}}}),
        json!({"name":"otto.jenkins_lint","mutating":false,"category":CAT,
            "description":"Lint a Declarative Jenkinsfile on the controller: text, or path (in your folder or workspace). Read-only.",
            "inputSchema":{"type":"object","required":["controller_id"],"properties":{
                "controller_id":ctl,"text":{"type":"string"},"path":{"type":"string"},
                "workspace_id":{"type":"string"}}}}),
        json!({"name":"otto.jenkins_steps","mutating":false,"category":CAT,
            "description":"The controller's pipeline steps and globals with signatures; q searches. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id"],"properties":{
                "controller_id":ctl,"q":{"type":"string"},"limit":int}}}),
        json!({"name":"otto.ci_environments","mutating":false,"category":CAT,
            "description":"Version per environment of a job linked to its deploy repo (from git): version, build, branch, path, head commit, Argo CD app. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id","job"],"properties":{
                "controller_id":ctl,"job":job}}}),
        json!({"name":"otto.jenkins_get_job","mutating":false,"category":CAT,
            "description":"Job parameters, recent builds, builds waiting on input. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id","job"],"properties":{
                "controller_id":ctl,"job":job}}}),
        json!({"name":"otto.jenkins_build_outline","mutating":false,"category":CAT,
            "description":"Compact log: stage paths, failing blocks; block = its text. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id","job","number"],"properties":{
                "controller_id":ctl,"job":job,"number":int,"block":{"type":"string"}}}}),
        json!({"name":"otto.jenkins_wait_build","mutating":false,"category":CAT,
            "description":"Wait ≤12 s for a build to end; else still_running. Read-only.",
            "inputSchema":{"type":"object","required":["controller_id","job","number"],"properties":{
                "controller_id":ctl,"job":job,"number":int,"timeout_s":int}}}),
        json!({"name":"otto.jenkins_build","mutating":true,"category":CAT,
            "description":"Start a build (approval). dry_run: check only.",
            "inputSchema":{"type":"object","required":["controller_id","job"],"properties":{
                "controller_id":ctl,"job":job,"branch":{"type":"string"},
                "parameters":{"type":"object"},"dry_run":{"type":"boolean"}}}}),
        json!({"name":"otto.jenkins_build_action","mutating":true,"category":CAT,
            "description":"Abort, rebuild or answer an input step (approval).",
            "inputSchema":{"type":"object","required":["controller_id","job","number","action"],"properties":{
                "controller_id":ctl,"job":job,"number":int,
                "action":{"enum":["abort","rebuild","input_proceed","input_abort"]},
                "input_id":{"type":"string"},"values":{"type":"object"}}}}),
    ]
}

/// Map `jenkins_*` tools to their `/api/v1/jenkins/*` self-calls.
pub fn route_for(tool: &str, args: &Value) -> Result<SelfCall, Error> {
    if tool == "jenkins_list_controllers" {
        return Ok(SelfCall::get("/api/v1/jenkins/controllers".into()));
    }
    let base = || -> Result<String, Error> {
        Ok(format!(
            "/api/v1/jenkins/controllers/{}",
            seg(&arg_str(args, "controller_id")?)
        ))
    };
    // `job` + `number` (required) and the optional pairs, as one query.
    let build_q = |extra: &[(&str, &str)]| -> Result<String, Error> {
        let mut q = format!(
            "job={}&number={}",
            seg(&arg_str(args, "job")?),
            arg_i64(args, "number")?
        );
        let more = opt_query(args, extra);
        if !more.is_empty() {
            q = format!("{q}&{more}");
        }
        Ok(q)
    };
    Ok(match tool {
        "jenkins_list_jobs" => SelfCall::get(format!(
            "{}/job-list?{}",
            base()?,
            opt_query(
                args,
                &[
                    ("folder", "folder"),
                    ("q", "q"),
                    ("depth", "depth"),
                    ("offset", "offset"),
                    ("limit", "limit"),
                ]
            )
        )),
        "jenkins_get_build" => SelfCall::get(format!("{}/build?{}", base()?, build_q(&[])?)),
        "ci_environments" => SelfCall::get(format!(
            "{}/environments?job={}",
            base()?,
            seg(&arg_str(args, "job")?)
        )),
        "jenkins_build_log" => SelfCall::get(format!(
            "{}/log-slice?{}",
            base()?,
            build_q(&[
                ("node", "node"),
                ("tail", "tail"),
                ("offset", "offset"),
                ("max_bytes", "max_bytes"),
            ])?
        )),
        "jenkins_lint" => {
            let mut body = json!({});
            for k in ["text", "path", "workspace_id"] {
                if let Some(v) = args.get(k).filter(|v| v.is_string()) {
                    body[k] = v.clone();
                }
            }
            SelfCall::post(format!("{}/lint", base()?), body)
        }
        "jenkins_steps" => SelfCall::get(format!(
            "{}/steps?{}",
            base()?,
            opt_query(args, &[("q", "q"), ("limit", "limit")])
        )),
        "jenkins_get_job" => SelfCall::get(format!(
            "{}/agent/job?job={}",
            base()?,
            seg(&arg_str(args, "job")?)
        )),
        "jenkins_build_outline" => SelfCall::get(format!(
            "{}/log/agent-outline?{}",
            base()?,
            build_q(&[("block", "block")])?
        )),
        "jenkins_wait_build" => SelfCall::get(format!(
            "{}/agent/wait?{}",
            base()?,
            build_q(&[("timeout_s", "timeout_s")])?
        )),
        "jenkins_build" => {
            let job = arg_str(args, "job")?;
            let mut body = json!({"job": job, "confirm_name": job});
            for k in ["branch", "parameters"] {
                if let Some(v) = args.get(k).filter(|v| !v.is_null()) {
                    body[k] = v.clone();
                }
            }
            let to = if is_preview(tool, args) {
                "build-plan"
            } else {
                "build"
            };
            SelfCall::post(format!("{}/agent/{to}", base()?), body)
        }
        "jenkins_build_action" => {
            let action = arg_str(args, "action")?;
            let Some((_, route)) = ACTIONS.iter().find(|(a, _)| *a == action) else {
                return Err(Error::Invalid(format!(
                    "action must be abort, rebuild, input_proceed or input_abort, not '{action}'"
                )));
            };
            let job = arg_str(args, "job")?;
            let mut body =
                json!({"job": job, "number": arg_i64(args, "number")?, "confirm_name": job});
            if action.starts_with("input_") {
                if let Some(id) = args.get("input_id").filter(|v| v.is_string()) {
                    body["input_id"] = id.clone();
                }
            }
            if action == "input_proceed" {
                if let Some(v) = args.get("values").filter(|v| v.is_object()) {
                    body["values"] = v.clone();
                }
            }
            SelfCall::post(format!("{}/{route}", base()?), body)
        }
        other => return Err(Error::Invalid(format!("unknown otto tool '{other}'"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outward::{
        otto_tool_specs, pin_global, route_for as exec_route, Method, DANGEROUS, DEFAULT_ENABLED,
        GOVERNED_AS_PERSON, IRREVERSIBLE, OPT_IN_READS, REF_ARGS,
    };

    const TOOLS: [&str; 11] = [
        "jenkins_list_controllers",
        "jenkins_list_jobs",
        "jenkins_get_build",
        "jenkins_build_log",
        "jenkins_lint",
        "jenkins_steps",
        "jenkins_get_job",
        "jenkins_build_outline",
        "jenkins_wait_build",
        "jenkins_build",
        "jenkins_build_action",
    ];

    #[test]
    fn jenkins_tools_are_read_only_classified_and_routed() {
        let all = otto_tool_specs();
        for name in TOOLS {
            let spec = all
                .iter()
                .find(|s| s["name"] == format!("otto.{name}"))
                .unwrap_or_else(|| panic!("missing spec otto.{name}"));
            assert_eq!(spec["category"], json!(CAT));
            let action = GOVERNED_AS_PERSON.contains(&name);
            assert_eq!(spec["mutating"], json!(action), "{name}");
            // Every action asks (or meets an operator's per-tool rule); reads never.
            assert_eq!(DANGEROUS.contains(&name), action, "{name}");
            assert_eq!(IRREVERSIBLE.contains(&name), action, "{name}");
            // Console content is opt-in, like k8s_logs; actions start off.
            let opt_in = matches!(name, "jenkins_build_log" | "jenkins_build_outline");
            assert_eq!(OPT_IN_READS.contains(&name), opt_in, "{name}");
            assert_eq!(
                DEFAULT_ENABLED.contains(&name),
                !opt_in && !action,
                "{name}"
            );
            // Controllers are global rows; lint's path names a workspace file.
            assert_eq!(pin_global(name), name != "jenkins_lint", "{name}");
            // A controller by name or id.
            assert_eq!(
                REF_ARGS.contains(&(name, "controller_id", "jenkins_controller")),
                name != "jenkins_list_controllers",
                "{name}"
            );
        }

        let id = "01KZTKNK3Z8N6VD9Q0MTDQSJ3V";
        let get = |tool: &str, args: Value| {
            let call = exec_route(tool, &args).unwrap();
            assert_eq!(call.method, Method::Get, "{tool}");
            // A tool reads what Jenkins says now: never a saved copy that
            // may be old (`kept=1`, docs/contracts/api.md "Saved copies";
            // otto-jenkins `perf::only_a_kept_read_gets_a_copy_that_may_be_old`).
            assert!(!call.path.contains("kept="), "{tool}: {}", call.path);
            call.path
        };
        assert_eq!(
            get("jenkins_list_controllers", json!({})),
            "/api/v1/jenkins/controllers"
        );
        assert_eq!(
            get(
                "jenkins_list_jobs",
                json!({"controller_id":id,"folder":"team","q":"app","depth":2})
            ),
            format!("/api/v1/jenkins/controllers/{id}/job-list?folder=team&q=app&depth=2")
        );
        assert_eq!(
            get(
                "jenkins_get_build",
                json!({"controller_id":id,"job":"team/svc/feature%2Fx","number":"7"})
            ),
            format!(
                "/api/v1/jenkins/controllers/{id}/build?job=team%2Fsvc%2Ffeature%252Fx&number=7"
            )
        );
        assert_eq!(
            get("jenkins_build_log", json!({"controller_id":id,"job":"team/app","number":3,"node":"26","tail":50})),
            format!("/api/v1/jenkins/controllers/{id}/log-slice?job=team%2Fapp&number=3&node=26&tail=50")
        );
        assert!(exec_route(
            "jenkins_build_log",
            &json!({"controller_id":id,"job":"team/app"})
        )
        .is_err());
        assert_eq!(
            get("jenkins_steps", json!({"controller_id":id,"q":"sh"})),
            format!("/api/v1/jenkins/controllers/{id}/steps?q=sh")
        );
        let lint = exec_route(
            "jenkins_lint",
            &json!({"controller_id":id,"path":"Jenkinsfile","workspace_id":"w1","junk":1}),
        )
        .unwrap();
        assert_eq!(lint.method, Method::Post);
        assert_eq!(lint.path, format!("/api/v1/jenkins/controllers/{id}/lint"));
        assert_eq!(
            lint.body.unwrap(),
            json!({"path":"Jenkinsfile","workspace_id":"w1"})
        );
    }

    #[test]
    fn ci_environments_is_a_default_read_routed_to_the_environments_route() {
        let spec = otto_tool_specs()
            .into_iter()
            .find(|s| s["name"] == "otto.ci_environments")
            .unwrap();
        assert_eq!(spec["mutating"], json!(false));
        assert!(DEFAULT_ENABLED.contains(&"ci_environments"));
        assert!(!DANGEROUS.contains(&"ci_environments"));
        assert!(!OPT_IN_READS.contains(&"ci_environments"));
        assert!(pin_global("ci_environments"));
        // A controller by name or id, like the jenkins_* tools.
        assert!(REF_ARGS.contains(&("ci_environments", "controller_id", "jenkins_controller")));
        let call = exec_route(
            "ci_environments",
            &json!({"controller_id":"c1","job":"shop/gateway"}),
        )
        .unwrap();
        assert_eq!(call.method, Method::Get);
        assert_eq!(
            call.path,
            "/api/v1/jenkins/controllers/c1/environments?job=shop%2Fgateway"
        );
        assert!(exec_route("ci_environments", &json!({"controller_id":"c1"})).is_err());
    }

    #[test]
    fn actions_route_with_the_job_as_confirm_and_a_dry_run_is_a_read() {
        let id = "c1";
        let post = |tool: &str, args: Value| {
            let call = exec_route(tool, &args).unwrap();
            assert_eq!(call.method, Method::Post, "{tool}");
            (call.path, call.body.unwrap())
        };
        let build =
            json!({"controller_id":id,"job":"team/app","branch":"main","parameters":{"A":"1"}});
        assert_eq!(
            post("jenkins_build", build.clone()),
            (
                format!("/api/v1/jenkins/controllers/{id}/agent/build"),
                json!({"job":"team/app","confirm_name":"team/app","branch":"main","parameters":{"A":"1"}})
            )
        );
        assert!(!is_preview("jenkins_build", &build));
        let mut dry = build.clone();
        dry["dry_run"] = json!(true);
        assert!(is_preview("jenkins_build", &dry));
        assert!(!is_preview("jenkins_build_action", &dry));
        assert_eq!(
            post("jenkins_build", dry).0,
            format!("/api/v1/jenkins/controllers/{id}/agent/build-plan")
        );
        for (action, route) in ACTIONS {
            let (path, body) = post(
                "jenkins_build_action",
                json!({"controller_id":id,"job":"team/app","number":5,"action":action,
                       "input_id":"Deploy","values":{"OK":true}}),
            );
            assert_eq!(path, format!("/api/v1/jenkins/controllers/{id}/{route}"));
            assert_eq!(body["confirm_name"], "team/app");
            assert_eq!(body["number"], 5);
            assert_eq!(body.get("input_id").is_some(), action.starts_with("input_"));
            assert_eq!(body.get("values").is_some(), *action == "input_proceed");
        }
        assert!(exec_route(
            "jenkins_build_action",
            &json!({"controller_id":id,"job":"team/app","number":5,"action":"replay"})
        )
        .is_err());
        let get = |tool: &str, args: Value| exec_route(tool, &args).unwrap().path;
        assert_eq!(
            get(
                "jenkins_get_job",
                json!({"controller_id":id,"job":"team/app"})
            ),
            format!("/api/v1/jenkins/controllers/{id}/agent/job?job=team%2Fapp")
        );
        assert_eq!(
            get("jenkins_build_outline", json!({"controller_id":id,"job":"team/app","number":5,"block":"b3"})),
            format!("/api/v1/jenkins/controllers/{id}/log/agent-outline?job=team%2Fapp&number=5&block=b3")
        );
        assert_eq!(
            get(
                "jenkins_wait_build",
                json!({"controller_id":id,"job":"team/app","number":5,"timeout_s":8})
            ),
            format!(
                "/api/v1/jenkins/controllers/{id}/agent/wait?job=team%2Fapp&number=5&timeout_s=8"
            )
        );
        // The approval card says what happens, values redacted.
        let d = dangerous_detail(
            "jenkins_build_action",
            &json!({"job":"team/app","number":5,"action":"input_proceed","input_id":"Deploy","values":{"REGION":"eu"}}),
        )
        .unwrap();
        assert_eq!(
            d,
            "Proceed on the input step Deploy team/app #5 with REGION=eu"
        );
        assert_eq!(
            dangerous_detail("jenkins_build", &build).unwrap(),
            "Start a build of team/app on branch main with A=1"
        );
    }

    /// The bundled `jenkins-pipeline` skill names exactly these tools, in
    /// the stdio spelling a session sees.
    #[test]
    fn the_jenkins_pipeline_skill_explains_every_tool() {
        let skill = include_str!(
            "../../../otto-skills/assets/skills/development/jenkins-pipeline/SKILL.md"
        );
        for name in TOOLS {
            assert!(
                skill.contains(&format!("otto_{name}")),
                "{name} not in the skill"
            );
        }
    }
}
