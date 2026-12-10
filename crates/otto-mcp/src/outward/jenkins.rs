//! Jenkins slice of the outward MCP surface (`otto.jenkins_*`, design
//! `jenkins-devops.md` §4 layer 7, first slice): six reads, `Jenkins: View`
//! through each route's own RBAC. Nothing here starts, aborts or replays a
//! build — those tools do not exist yet.
//! - `DEFAULT_ENABLED`: list_controllers, list_jobs, get_build, lint, steps.
//! - `ci_environments` (default-enabled): version per environment of a job
//!   linked to its deploy repository (design §9; `envs.rs` in otto-jenkins).
//! - Opt-in: `build_log` — console content, like `k8s_logs` / `sim_logs`
//!   (bounded and redacted by the route, `/jenkins/controllers/{id}/log-slice`).
//!
//! Controllers are global rows (`pin_global`), except `jenkins_lint`, whose
//! `path` names a file in a workspace. Kept in its own module so
//! `catalog::otto_tool_specs` and `exec::route_for` stay under their ratchets.

use otto_core::Error;
use serde_json::{json, Value};

use super::exec::{arg_i64, arg_str, opt_query, seg, SelfCall};

const CAT: &str = "Jenkins";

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
        other => return Err(Error::Invalid(format!("unknown otto tool '{other}'"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outward::{
        otto_tool_specs, pin_global, route_for as exec_route, Method, DANGEROUS, DEFAULT_ENABLED,
        OPT_IN_READS,
    };

    const TOOLS: [&str; 6] = [
        "jenkins_list_controllers",
        "jenkins_list_jobs",
        "jenkins_get_build",
        "jenkins_build_log",
        "jenkins_lint",
        "jenkins_steps",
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
            assert_eq!(spec["mutating"], json!(false), "{name}");
            assert!(!DANGEROUS.contains(&name), "{name} needs no approval");
            // The log is console content: opt-in, like k8s_logs.
            let opt_in = name == "jenkins_build_log";
            assert_eq!(OPT_IN_READS.contains(&name), opt_in, "{name}");
            assert_eq!(DEFAULT_ENABLED.contains(&name), !opt_in, "{name}");
            // Controllers are global rows; lint's path names a workspace file.
            assert_eq!(pin_global(name), name != "jenkins_lint", "{name}");
        }
        // Nothing that starts, aborts or replays a build exists yet.
        assert!(!all.iter().any(|s| {
            let n = s["name"].as_str().unwrap_or("");
            n.starts_with("otto.jenkins_") && s["mutating"] == json!(true)
        }));

        let id = "01KZTKNK3Z8N6VD9Q0MTDQSJ3V";
        let get = |tool: &str, args: Value| {
            let call = exec_route(tool, &args).unwrap();
            assert_eq!(call.method, Method::Get, "{tool}");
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
