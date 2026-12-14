//! Thread Flows tools reuse the REST role checks and the outward MCP governor.

use otto_core::Error;
use serde_json::{json, Value};

use super::exec::{arg_str, opt_query, seg, SelfCall};

pub fn specs() -> [Value; 12] {
    [
        json!({"name":"otto.security_review_status","mutating":false,"category":"Agents",
            "description":"Saved IDE Security report counts.",
            "inputSchema":{"type":"object","required":["project_id","scan_id"],"properties":{"project_id":{"type":"string"},"scan_id":{"type":"string"}}}}),
        json!({"name":"otto.list_thread_flow_presets","mutating":false,"category":"Agents",
            "description":"List the built-in Thread Flow presets and any visible custom presets and overrides.",
            "inputSchema":{"type":"object","properties":{"workspace_id":{"type":"string"}}}}),
        json!({"name":"otto.list_thread_flows","mutating":false,"category":"Agents",
            "description":"List Thread Flow runs in a workspace, optionally filtered by root thread and status.",
            "inputSchema":{"type":"object","required":["workspace_id"],"properties":{
                "workspace_id":{"type":"string"},"session_id":{"type":"string"},"status":{"type":"string","enum":["queued","running","waiting_input","paused","completed","failed","cancelled"]},"limit":{"type":"integer","minimum":0,"maximum":500}}}}),
        json!({"name":"otto.get_thread_flow","mutating":false,"category":"Agents",
            "description":"Read a Thread Flow run with its steps, tasks, questions, findings and agents.",
            "inputSchema":{"type":"object","required":["run_id"],"properties":{"run_id":{"type":"string"},"workspace_id":{"type":"string","description":"Workspace constraint. Required for workspace-pinned MCP tokens."}}}}),
        json!({"name":"otto.start_thread_flow","mutating":true,"category":"Agents",
            "description":"Start a Thread Flow using a preset or shortcut. Can create a thread, run agents, and change files depending on the preset. Approval-gated.",
            "inputSchema":{"type":"object","required":["workspace_id","preset_id","prompt","cwd"],"properties":{
                "workspace_id":{"type":"string"},"preset_id":{"type":"string"},"root_session_id":{"type":["string","null"]},
                "title":{"type":["string","null"]},"prompt":{"type":"string"},"cwd":{"type":"string"},
                "skills":{"type":"array","items":{"type":"string"}},"external_links":{"type":"array","items":{"type":"string"}},
                "instructions":{"type":"string"},"config_override":{"type":"object"}}}}),
        json!({"name":"otto.control_thread_flow","mutating":true,"category":"Agents",
            "description":"Pause, resume, cancel or skip a skippable step in a Thread Flow. Returns the flow snapshot. Approval-gated.",
            "inputSchema":{"type":"object","required":["run_id","action"],"properties":{"run_id":{"type":"string"},"workspace_id":{"type":"string","description":"Workspace constraint. Required for workspace-pinned MCP tokens."},
                "action":{"type":"string","enum":["pause","resume","cancel","skip_step"]},"step_key":{"type":"string"},"reason":{"type":"string"},
                "adopt_reply":{"type":"boolean","description":"Resume: adopt the root thread's JSON reply."}}}}),
        json!({"name":"otto.answer_flow_question","mutating":true,"category":"Agents",
            "description":"Answer or dismiss a Thread Flow clarification. The flow resumes when all blocking questions are resolved. Approval-gated.",
            "inputSchema":{"type":"object","required":["run_id","question_id"],"properties":{
                "run_id":{"type":"string"},"workspace_id":{"type":"string","description":"Workspace constraint. Required for workspace-pinned MCP tokens."},"question_id":{"type":"string"},"answer":{"type":"string","description":"Unless dismiss."},"dismiss":{"type":"boolean"}}}}),
        json!({"name":"otto.update_flow_task","mutating":true,"category":"Agents",
            "description":"Move an inactive Thread Flow task to pending, needs fixes or skipped, or update review notes and evidenced skill checks.",
            "inputSchema":{"type":"object","required":["run_id","task_id"],"properties":{"run_id":{"type":"string"},"workspace_id":{"type":"string","description":"Workspace constraint. Required for workspace-pinned MCP tokens."},"task_id":{"type":"string"},
                "status":{"type":"string","enum":["pending","needs_fixes","skipped"]},
                "review_notes":{"type":["string","null"]},"skill_checks":{"type":"array","items":{"type":"object","required":["skill","passed"],"properties":{
                    "skill":{"type":"string"},"kind":{"type":["string","null"]},"passed":{"type":["boolean","null"]},"detail":{"type":["string","null"]}}}}}}}),
        json!({"name":"otto.update_flow_check","mutating":true,"category":"Agents",
            "description":"Add a Thread Flow check (no check_id), or edit one, mark it not relevant, reopen it, or record a decision.",
            "inputSchema":{"type":"object","required":["run_id"],"properties":{"run_id":{"type":"string"},"workspace_id":{"type":"string","description":"Workspace constraint. Required for workspace-pinned MCP tokens."},"check_id":{"type":"string"},
                "title":{"type":"string"},"detail":{"type":"string"},"kind":{"type":"string","enum":["command","api","ui","metric","inspect","human"]},
                "priority":{"type":"string","enum":["high","medium","low"]},"command":{"type":["string","null"]},"how":{"type":"string"},"expect":{"type":"string"},
                "metric":{"type":["object","null"]},"method":{"type":"string"},"requests":{"type":"array"},"task_ids":{"type":"array","items":{"type":"string"}},"status":{"type":"string","enum":["not_relevant","pending"]},
                "decision":{"type":"string","enum":["fix","skip","not_relevant","passed","fails"]},"note":{"type":"string"}}}}),
        json!({"name":"otto.report_flow_finding","mutating":true,"category":"Agents",
            "description":"Report a review finding for fingerprint deduplication, or transition an existing finding and attach verifier evidence.",
            "inputSchema":{"type":"object","required":["run_id"],"oneOf":[{"required":["lens","severity","title","claim"],"not":{"anyOf":[{"required":["finding_id"]},{"required":["status"]}]}},{"required":["finding_id","status"]}],
                "properties":{"run_id":{"type":"string"},"workspace_id":{"type":"string","description":"Workspace constraint. Required for workspace-pinned MCP tokens."},"finding_id":{"type":"string"},"round":{"type":"integer","minimum":1},
                "lens":{"type":"string"},"severity":{"type":"string","enum":["blocker","major","minor","note"]},
                "title":{"type":"string"},"file_path":{"type":"string"},"line_start":{"type":["integer","null"]},"symbol":{"type":["string","null"]},
                "claim":{"type":"string"},"evidence":{"type":"string"},"reviewer_session_id":{"type":["string","null"]},
                "status":{"type":"string","enum":["verified","refuted","deduped","assigned","fixed","reverified"]},
                "verifier_note":{"type":["string","null"]},"assigned_task_id":{"type":["string","null"],"description":"Required when assigning a finding. Must be a task in this run."},"duplicate_of":{"type":["string","null"],"description":"Required for deduped status. Must be a primary finding in this run."}}}}),
        json!({"name":"otto.run_flow_api_check","mutating":false,"category":"Agents",
            "description":"Flow verifier: run an api check's requests via the API client against base_url (loopback).",
            "inputSchema":{"type":"object","required":["check_id","base_url"],"properties":{"check_id":{"type":"string"},
                "base_url":{"type":"string"}}}}),
        json!({"name":"otto.security_run_cases","mutating":false,"category":"Agents",
            "description":"Security Review thread: Otto sends your test cases (writes where a target allows them) and returns redacted results.",
            "inputSchema":{"type":"object","required":["run_id","cases"],"properties":{"run_id":{"type":"string"},
                "cases":{"type":"array","maxItems":50,"items":{"type":"object"}}}}}),
    ]
}

pub(super) fn route_for(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    const TOOLS: &[&str] = &[
        "security_review_status",
        "list_thread_flow_presets",
        "list_thread_flows",
        "get_thread_flow",
        "start_thread_flow",
        "control_thread_flow",
        "answer_flow_question",
        "update_flow_task",
        "update_flow_check",
        "report_flow_finding",
        "run_flow_api_check",
        "security_run_cases",
    ];
    TOOLS.contains(&tool).then(|| build_route(tool, args))
}

fn build_route(tool: &str, args: &Value) -> Result<SelfCall, Error> {
    let field = |name| arg_str(args, name).map(|s| seg(&s));
    let body = |keys: &[&str]| {
        Value::Object(
            keys.iter()
                .filter_map(|&key| args.get(key).map(|v| (key.to_string(), v.clone())))
                .collect(),
        )
    };
    let query = |path: String, keys: &[(&str, &str)]| {
        let q = opt_query(args, keys);
        if q.is_empty() {
            path
        } else {
            format!("{path}?{q}")
        }
    };
    const ROOT: &str = "/api/v1/thread-flows";
    let in_workspace = |path| query(path, &[("workspace_id", "workspace_id")]);
    Ok(match tool {
        "security_review_status" => SelfCall::get(format!(
            "/api/v1/ide/projects/{}/security/scans/{}/review-status",
            field("project_id")?,
            field("scan_id")?
        )),
        "list_thread_flow_presets" => SelfCall::get(query(
            format!("{ROOT}/presets"),
            &[("workspace_id", "workspace_id")],
        )),
        "list_thread_flows" => SelfCall::get(query(
            format!("/api/v1/workspaces/{}/thread-flows", field("workspace_id")?),
            &[
                ("session_id", "session_id"),
                ("status", "status"),
                ("limit", "limit"),
            ],
        )),
        "get_thread_flow" => SelfCall::get(in_workspace(format!("{ROOT}/{}", field("run_id")?))),
        "start_thread_flow" => SelfCall::post(
            format!(
                "/api/v1/workspaces/{}/thread-flows/start",
                field("workspace_id")?
            ),
            body(&[
                "preset_id",
                "root_session_id",
                "title",
                "prompt",
                "cwd",
                "skills",
                "external_links",
                "instructions",
                "config_override",
            ]),
        ),
        "control_thread_flow" => SelfCall::post(
            in_workspace(format!("{ROOT}/{}/control", field("run_id")?)),
            body(&["action", "step_key", "reason", "adopt_reply"]),
        ),
        "answer_flow_question" => SelfCall::post(
            in_workspace(format!(
                "{ROOT}/{}/questions/{}/answer",
                field("run_id")?,
                field("question_id")?
            )),
            body(&["answer", "dismiss"]),
        ),
        "update_flow_task" => SelfCall::patch(
            in_workspace(format!(
                "{ROOT}/{}/tasks/{}",
                field("run_id")?,
                field("task_id")?
            )),
            body(&["status", "review_notes", "skill_checks"]),
        ),
        "update_flow_check" => {
            let fields = body(&[
                "title", "detail", "kind", "priority", "command", "how", "expect", "metric",
                "method", "requests", "task_ids", "status", "decision", "note",
            ]);
            let checks = format!("{ROOT}/{}/checks", field("run_id")?);
            match args.get("check_id") {
                Some(_) => SelfCall::patch(
                    in_workspace(format!("{checks}/{}", field("check_id")?)),
                    fields,
                ),
                None => SelfCall::post(in_workspace(checks), fields),
            }
        }
        "report_flow_finding" if args.get("finding_id").is_some() => {
            arg_str(args, "status")?;
            SelfCall::patch(
                in_workspace(format!(
                    "{ROOT}/{}/findings/{}",
                    field("run_id")?,
                    field("finding_id")?
                )),
                body(&[
                    "status",
                    "verifier_note",
                    "assigned_task_id",
                    "duplicate_of",
                ]),
            )
        }
        "report_flow_finding" if args.get("status").is_some() => {
            return Err(Error::Invalid(
                "finding_id is required when changing finding status".into(),
            ));
        }
        "report_flow_finding" => SelfCall::post(
            in_workspace(format!("{ROOT}/{}/findings", field("run_id")?)),
            body(&[
                "round",
                "lens",
                "severity",
                "title",
                "file_path",
                "line_start",
                "symbol",
                "claim",
                "evidence",
                "reviewer_session_id",
            ]),
        ),
        "security_run_cases" => SelfCall::post(
            format!("{ROOT}/runs/{}/security/cases", field("run_id")?),
            body(&["cases"]),
        ),
        "run_flow_api_check" => SelfCall::post(
            format!("{ROOT}/checks/{}/api-run", field("check_id")?),
            body(&["base_url"]),
        ),
        _ => return Err(Error::NotFound(tool.into())),
    })
}

pub(super) fn dangerous_detail(tool: &str, args: &Value) -> Option<String> {
    let text = |name| args.get(name).and_then(Value::as_str).unwrap_or("?");
    Some(match tool {
        "start_thread_flow" => format!(
            "Start Thread Flow '{}' in {}",
            text("preset_id"),
            text("cwd")
        ),
        "control_thread_flow" => format!(
            "Apply '{}' to Thread Flow '{}'",
            text("action"),
            text("run_id")
        ),
        "answer_flow_question" => format!(
            "Resolve question '{}' in Thread Flow '{}'",
            text("question_id"),
            text("run_id")
        ),
        "update_flow_task" => format!(
            "Update task '{}' in Thread Flow '{}'",
            text("task_id"),
            text("run_id")
        ),
        "update_flow_check" => match args.get("check_id") {
            Some(_) => {
                // What changes: a decision or a rewritten command is visible.
                let shown = |k: &str| {
                    let v = args.get(k)?.as_str()?;
                    Some(format!("{k} '{}'", v.chars().take(200).collect::<String>()))
                };
                let mut what: Vec<String> = ["decision", "status", "command"]
                    .into_iter()
                    .filter_map(shown)
                    .collect();
                let edited: Vec<&str> = [
                    "title", "detail", "kind", "priority", "command", "how", "expect", "metric",
                    "method", "requests", "task_ids", "note",
                ]
                .into_iter()
                .filter(|k| args.get(*k).is_some() && !(*k == "command" && shown(k).is_some()))
                .collect();
                if !edited.is_empty() {
                    what.push(format!("edits {}", edited.join(", ")));
                }
                format!(
                    "Update check '{}' in Thread Flow '{}': {}",
                    text("check_id"),
                    text("run_id"),
                    what.join("; ")
                )
            }
            None => format!(
                "Add check '{}' to Thread Flow '{}'",
                text("title"),
                text("run_id")
            ),
        },
        "report_flow_finding" => format!(
            "Record review evidence for Thread Flow '{}'",
            text("run_id")
        ),
        _ => return None,
    })
}
