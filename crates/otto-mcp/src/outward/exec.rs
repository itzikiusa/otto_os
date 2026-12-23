//! The outward **executor** half that needs no server state: [`route_for`]
//! maps `(tool, args)` to the exact self-call against the daemon's own REST
//! API, and [`run_tool`] / [`upsert_request_preserving`] perform it with a
//! caller-supplied client + short-lived token (so each tool reuses its
//! endpoint's native RBAC). Pure argument helpers and the self-call error
//! shaping live here too.

use std::time::Duration;

use otto_core::Error;
use serde_json::{json, Value};

/// The governed envelope of a failed UI-control call. `code` is stable
/// (`pending_grant`, `no_ui_client`, `cancelled_by_user`, `invalid_args`,
/// `not_found`, `forbidden`, `timeout`, `failed`) and repeated inside
/// `content` so a client that only surfaces `content` still sees it.
/// `executed` is false when nothing reached a window.
pub fn ui_error_envelope(code: &str, message: &str) -> Value {
    let executed = !matches!(
        code,
        "pending_grant" | "no_ui_client" | "invalid_args" | "forbidden" | "not_found"
    );
    json!({"decision":"error","executed":executed,"is_error":true,"code":code,
           "reason":message,"content":{"error":message,"code":code}})
}

/// The longest a provider merge route polls before it answers: GitLab's
/// `wait_for_rebase` (60 polls × 1 s, between the rebase PUT and the merge
/// PUT) and Bitbucket's `MERGE_POLL_BUDGET` for a 202 merge (60 s). Mirrors
/// `otto-git/src/providers/{gitlab,bitbucket}.rs` (no dependency edge here).
pub const MERGE_PROVIDER_POLL: Duration = Duration::from_secs(60);

/// One Atlassian request's own timeout (`otto-issues/src/atlassian.rs`
/// `REQUEST_TIMEOUT`) and the longest rate-limit wait a GET may add before it
/// (`RATE_LIMIT_RETRY_MAX`).
pub const ATLASSIAN_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub const ATLASSIAN_RATE_LIMIT_WAIT: Duration = Duration::from_secs(10);

/// Mutating tools whose route makes several sequential upstream requests
/// (writes, then a verify read). When their budget fires the write may
/// already have landed, so the timeout error says so (see [`timeout_error`]).
pub const MULTI_REQUEST_WRITES: &[&str] = &[
    "merge_pr",
    "create_pr",
    "create_issue",
    "update_issue",
    "create_confluence_page",
    "update_confluence_page",
    "comment_confluence_page",
];

/// `otto.query_db`'s row cap — the read-only tool's (`MCP_MAX_ROWS`), applied
/// here because the Explorer's `/db/query` route honours the caller's cap.
pub const QUERY_DB_MAX_ROWS: u64 = 200;

/// The tools whose call is work, not one request: a statement on a person's
/// database (also through the generic REST tools), and the tools that send
/// several API requests, each with its own timeout. They take as long as they
/// need: cutting a write halfway is worse than waiting for it.
pub const UNLIMITED_TOOLS: &[&str] = &[
    "query_db",
    "query_db_readonly",
    "rest_post_connections_by_id_db_query",
    "rest_post_connections_by_id_db_mcp_query",
    "rest_post_db_widgets_by_id_run",
    "api_run_automation",
    "run_flow_api_check",
    "security_run_cases",
];

/// Wall-clock budget of one governed self-call. The flat 30 s cut off calls
/// whose route legitimately runs longer: a saved API request may itself wait
/// up to its `timeout_ms` (≤ 60 s), pod logs shell out to kubectl with a 60 s
/// budget. A multi-request write gets enough for
/// every upstream request it makes (integrations-6-01): a timeout there told
/// the agent "failed" after the issue/page/merge had landed, and its retry
/// made a duplicate. Every value stays at or below `GOVERNED_RUN_BUDGET`,
/// but for [`UNLIMITED_TOOLS`]: they have no budget and end when their caller
/// is gone. The AWS queries only start one
/// or ask how it is going. Pure — unit-tested.
pub fn call_timeout(tool: &str, args: &Value) -> Duration {
    if UNLIMITED_TOOLS.contains(&tool) {
        return otto_core::mcp_budgets::NO_CALL_LIMIT;
    }
    let secs = match tool {
        "api_execute" => {
            let ms = args
                .get("timeout_ms")
                .and_then(u64_lenient)
                .unwrap_or(30_000)
                .min(60_000);
            ms / 1000 + 15
        }
        "k8s_logs" | "k8s_action" | "aws_athena_query" | "aws_athena_get_query" => 75,
        // ≤30 s per pod request + a pod list + proxy start-up.
        "k8s_pod_http" => 90,
        "consume_broker_messages"
        | "run_workflow"
        | "start_pr_review"
        | "open_session"
        | "thread_open"
        | "personal_agent_delegate" => 60,
        // A peer's reply long-polls up to 25 s.
        "thread_read" => 35,
        // Several searches (activity) / a member walk + history or search.
        "slack_my_activity" => 60,
        "slack_upload_file" => 180,
        "slack_read_messages" | "slack_search" | "slack_list_conversations" => 45,
        // Merge PUT (+ GitLab rebase PUT) around a ≤ 60 s provider poll.
        "merge_pr" => 90,
        // createmeta types + fields (paged), parent lookup, POST, verify GET.
        "create_issue" => 120,
        // Description / editmeta / parent GETs, the PUT, then the assignee PUT.
        "update_issue" => 120,
        // Write (+ full-width property POSTs / version GET), then a verify GET.
        "create_confluence_page" | "update_confluence_page" | "comment_confluence_page" => 90,
        // Cold Android emulator boot can take up to ~120 s.
        "sim_action" if args.get("action").and_then(Value::as_str) == Some("boot") => 150,
        // Push check + create + reviewer follow-ups.
        "create_pr" => 60,
        // An HTTP voice engine answers within 90 s.
        "synthesize_voice" => 100,
        _ => 30,
    };
    Duration::from_secs(secs)
}

/// The agent-facing error when a self-call's budget fires. For a
/// [`MULTI_REQUEST_WRITES`] tool the write may already be done (only the
/// verify read ran over), so the message names what was being written and
/// tells the agent to look before retrying — a blind retry duplicates an
/// outward-facing artifact the human approved once. Pure — unit-tested.
pub fn timeout_error(tool: &str, args: &Value, budget: Duration) -> String {
    let base = format!("self-call: timed out after {}s", budget.as_secs());
    if !MULTI_REQUEST_WRITES.contains(&tool) {
        return base;
    }
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("?");
    let n = args.get("number").and_then(i64_lenient).unwrap_or_default();
    let target = match tool {
        "merge_pr" => format!("PR #{n} in repo {}", s("repo_id")),
        "create_pr" => format!(
            "a PR {} → {} in repo {}",
            s("source_branch"),
            s("target_branch"),
            s("repo_id")
        ),
        "create_issue" => format!("issue \"{}\" in project {}", s("summary"), s("project_key")),
        "update_issue" => format!("issue {}", s("key")),
        "create_confluence_page" => {
            format!("page \"{}\" in space {}", s("title"), s("space_key"))
        }
        _ => format!("page {}", s("page_id")),
    };
    format!(
        "{base}, but the {tool} for {target} may already have completed upstream. \
         Check it (get/search it) before retrying — a retry can create a duplicate."
    )
}

/// Fields of a saved API request that the PATCH route REPLACES wholesale when
/// omitted (only `auth` / `extras` are preserved server-side). An agent update
/// that sends just the field it means to change must not wipe the rest.
pub const UPSERT_PRESERVED: &[&str] = &[
    "collection_id",
    "headers",
    "query",
    "body_mode",
    "body",
    "ssh_connection_id",
];

/// Fill the fields an update omitted from the STORED request (read raw, as
/// the caller — never returned to the agent). Pure — unit-tested.
pub fn merge_stored_request(args: &Value, stored: &Value) -> Value {
    let mut out = args.clone();
    if let Some(o) = out.as_object_mut() {
        for k in UPSERT_PRESERVED {
            if !o.contains_key(*k) {
                if let Some(v) = stored.get(*k).filter(|v| !v.is_null()) {
                    o.insert((*k).to_string(), v.clone());
                }
            }
        }
    }
    out
}

/// `api_upsert_request`: on update, merge the stored request under the
/// agent's fields first (see [`UPSERT_PRESERVED`]); either way, return the
/// saved request in the masked agent shape — the route answers the raw row.
pub async fn upsert_request_preserving(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    args: &Value,
) -> Result<Value, Error> {
    let ws = arg_str(args, "workspace_id")?;
    let merged = match args
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(id) => {
            let stored = self_get(
                client,
                token,
                &format!(
                    "{base}/api/v1/workspaces/{}/api-client/requests/{}",
                    seg(&ws),
                    seg(id)
                ),
            )
            .await?;
            merge_stored_request(args, &stored)
        }
        None => args.clone(),
    };
    let saved = run_tool(client, base, token, "api_upsert_request", &merged).await?;
    match saved.get("id").and_then(Value::as_str) {
        Some(id) => {
            self_get(
                client,
                token,
                &format!(
                    "{base}/api/v1/workspaces/{}/api-client/requests/{}?shape=agent",
                    seg(&ws),
                    seg(id)
                ),
            )
            .await
        }
        None => Ok(saved),
    }
}

/// In Threads, "open a session" means a LINKED THREAD: an agent running in a
/// structured thread (`in_thread`) that calls `otto.open_session` gets
/// `otto.thread_open` instead — a thread beside its own, in its linked group,
/// never a terminal session. `provider`/`prompt`/`title`/`model`/`effort`
/// carry over; workspace and folder come from the calling thread. `None`
/// leaves the call alone.
pub fn thread_alias(tool: &str, args: &Value, in_thread: bool) -> Option<(String, Value)> {
    let short = tool
        .strip_prefix("otto.")
        .or_else(|| tool.strip_prefix("otto_"));
    if !in_thread || short.unwrap_or(tool) != "open_session" {
        return None;
    }
    let mut out = json!({});
    for k in ["provider", "prompt", "title", "model", "effort"] {
        if let Some(v) = args.get(k).filter(|v| v.is_string()) {
            out[k] = v.clone();
        }
    }
    Some(("otto.thread_open".into(), out))
}

pub fn arg_str(args: &Value, key: &str) -> Result<String, Error> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| Error::Invalid(format!("missing required string argument '{key}'")))
}

/// [`arg_str`] that accepts `""` — for a body like a note's `content`, where
/// empty is a legitimate value but ABSENT (or not a string) is a mistake.
/// Defaulting a missing `content` to `""` overwrote the note with nothing.
pub fn arg_str_allow_empty(args: &Value, key: &str) -> Result<String, Error> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Error::Invalid(format!("missing required string argument '{key}'")))
}

/// One URL path segment from an untrusted value: every byte outside the
/// unreserved set percent-encoded. A segment of only dots (`.` / `..`) would
/// still be normalized by the URL parser as a dot segment — and so would its
/// `%2E` form — moving the call to ANOTHER route (`send_message
/// {session_id:".."}` → `POST /api/v1/message`); those dots are encoded as
/// `%252E`, which the route decodes to a literal, unmatched `%2E` id.
/// Shared with the stdio bridge (`ottod mcp-tools`). Pure — unit-tested.
fn push_seg(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if !s.is_empty() && s.bytes().all(|b| b == b'.') {
        out.reserve(s.len() * 5);
        for _ in 0..s.len() {
            out.push_str("%252E");
        }
        return;
    }
    out.reserve(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
    }
}

pub fn seg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_seg(&mut out, s);
    out
}

/// Required-integer argument extractor (PR numbers etc.). Accepts a numeric
/// string too — some MCP clients stringify every argument, and `"52"` must not
/// read as "missing".
pub fn arg_i64(args: &Value, key: &str) -> Result<i64, Error> {
    args.get(key)
        .and_then(i64_lenient)
        .ok_or_else(|| Error::Invalid(format!("missing required integer argument '{key}'")))
}

/// A JSON number, or a string holding one (see [`arg_i64`]).
pub fn i64_lenient(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Unsigned counterpart of [`i64_lenient`] (limits, sizes, delays).
pub fn u64_lenient(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Render the optional query filters of the AWS/K8s console reads: for every
/// `(query_key, arg_name)` whose argument is a non-empty string, a number or a
/// bool, append `&key=value` (strings percent-encoded). Returns the string with
/// the leading `&` stripped so callers can place it right after `?`.
pub fn opt_query(args: &Value, pairs: &[(&str, &str)]) -> String {
    use std::fmt::Write as _;
    let mut q = String::new();
    for (key, arg) in pairs {
        match args.get(arg) {
            Some(Value::String(s)) if !s.is_empty() => {
                if !q.is_empty() {
                    q.push('&');
                }
                q.push_str(key);
                q.push('=');
                push_seg(&mut q, s);
            }
            Some(Value::Number(n)) => {
                if !q.is_empty() {
                    q.push('&');
                }
                let _ = write!(q, "{key}={n}");
            }
            Some(Value::Bool(b)) => {
                if !q.is_empty() {
                    q.push('&');
                }
                let _ = write!(q, "{key}={b}");
            }
            _ => {}
        }
    }
    q
}

/// `otto.design_resolve_comment`'s `resolved`: true unless `false` (or the
/// `"false"` a stringifying client sends) — omitted means resolve.
pub(super) fn wants_resolved(args: &Value) -> bool {
    args.get("resolved")
        .is_none_or(|v| *v != false && *v != "false")
}

/// The HTTP verb a tool's self-call uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

/// A resolved self-call: the verb, the `/api/v1/...` path (incl. query string),
/// and an optional JSON body. Built purely from `(tool, args)` by [`route_for`]
/// so the endpoint binding of every tool is unit-testable without a live server.
#[derive(Debug, Clone, PartialEq)]
pub struct SelfCall {
    pub method: Method,
    pub path: String,
    pub body: Option<Value>,
}

impl SelfCall {
    pub(super) fn get(path: String) -> Self {
        Self {
            method: Method::Get,
            path,
            body: None,
        }
    }
    pub(super) fn post(path: String, body: Value) -> Self {
        Self {
            method: Method::Post,
            path,
            body: Some(body),
        }
    }
    fn put(path: String, body: Value) -> Self {
        Self {
            method: Method::Put,
            path,
            body: Some(body),
        }
    }
    pub(super) fn patch(path: String, body: Value) -> Self {
        Self {
            method: Method::Patch,
            path,
            body: Some(body),
        }
    }
    fn delete(path: String) -> Self {
        Self {
            method: Method::Delete,
            path,
            body: None,
        }
    }
}

/// The Jira / Linear issue tools of [`route_for`] (split out to keep it under
/// the function-size ratchet).
fn issue_route(tool: &str, args: &Value) -> Result<SelfCall, Error> {
    Ok(match tool {
        "search_issues" => {
            use std::fmt::Write as _;
            let acc = arg_str(args, "account_id")?;
            let mut path = String::with_capacity(64 + acc.len());
            path.push_str("/api/v1/issue/search?account_id=");
            push_seg(&mut path, &acc);
            if let Some(q) = args.get("query").and_then(Value::as_str) {
                path.push_str("&q=");
                push_seg(&mut path, q);
            }
            if let Some(p) = args
                .get("project")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                path.push_str("&project=");
                push_seg(&mut path, p);
            }
            if let Some(j) = args
                .get("jql")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                path.push_str("&jql=");
                push_seg(&mut path, j);
            }
            // Linear IssueFilter: an object, or the same JSON already as text.
            let filter = match args.get("filter") {
                Some(Value::Object(_)) => args.get("filter").map(Value::to_string),
                Some(Value::String(f)) if !f.trim().is_empty() => Some(f.clone()),
                _ => None,
            };
            if let Some(f) = filter {
                path.push_str("&filter=");
                push_seg(&mut path, &f);
            }
            if let Some(n) = args.get("start_at").and_then(u64_lenient) {
                let _ = write!(path, "&start_at={n}");
            }
            if let Some(n) = args.get("limit").and_then(u64_lenient) {
                let _ = write!(path, "&limit={n}");
            }
            SelfCall::get(path)
        }
        "list_issue_transitions" => {
            let acc = arg_str(args, "account_id")?;
            let key = arg_str(args, "key")?;
            SelfCall::get(format!(
                "/api/v1/issue/{}/{}/transitions",
                seg(&acc),
                seg(&key)
            ))
        }
        "list_issue_projects" => {
            let acc = arg_str(args, "account_id")?;
            SelfCall::get(format!(
                "/api/v1/issue/projects?account_id={}&meta=1",
                seg(&acc)
            ))
        }
        "list_issue_types" => {
            let acc = arg_str(args, "account_id")?;
            let project = arg_str(args, "project_key")?;
            SelfCall::get(format!(
                "/api/v1/issue/{}/{}/issue-types",
                seg(&acc),
                seg(&project)
            ))
        }
        "get_issue" => {
            let acc = arg_str(args, "account_id")?;
            let key = arg_str(args, "key")?;
            SelfCall::get(format!("/api/v1/issue/{}/{}/full", seg(&acc), seg(&key)))
        }
        "comment_issue" => {
            let acc = arg_str(args, "account_id")?;
            let key = arg_str(args, "key")?;
            let body = json!({ "body": arg_str(args, "body")? });
            SelfCall::post(
                format!("/api/v1/issue/{}/{}/comment", seg(&acc), seg(&key)),
                body,
            )
        }
        "create_issue" => {
            let acc = arg_str(args, "account_id")?;
            let mut body = json!({
                "project_key": arg_str(args, "project_key")?,
                "issue_type": arg_str(args, "issue_type")?,
                "summary": arg_str(args, "summary")?,
            });
            for k in ["description", "priority", "parent", "epic"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    body[k] = json!(v);
                }
            }
            if let Some(labels) = args
                .get("labels")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                body["labels"] = json!(labels);
            }
            if let Some(fields) = args
                .get("fields")
                .and_then(Value::as_object)
                .filter(|o| !o.is_empty())
            {
                body["fields"] = json!(fields);
            }
            SelfCall::post(format!("/api/v1/issue/{}/issues", seg(&acc)), body)
        }
        "update_issue" => {
            let acc = arg_str(args, "account_id")?;
            let key = arg_str(args, "key")?;
            // Forwarded as given (an omitted field stays unchanged); the route
            // validates — including "nothing to update".
            let mut body = json!({});
            for k in [
                "summary",
                "description",
                "priority",
                "assignee",
                "parent",
                "epic",
            ] {
                if let Some(v) = args.get(k).and_then(Value::as_str) {
                    body[k] = json!(v);
                }
            }
            // An explicit `assignee: null` unassigns (as `"none"` does).
            if args.get("assignee").is_some_and(Value::is_null) {
                body["assignee"] = Value::Null;
            }
            // `labels: []` clears the set, so it is forwarded even when empty.
            if let Some(v) = args.get("labels").and_then(Value::as_array) {
                body["labels"] = json!(v);
            }
            for k in ["add_labels", "remove_labels"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                {
                    body[k] = json!(v);
                }
            }
            SelfCall::patch(
                format!("/api/v1/issue/{}/issues/{}", seg(&acc), seg(&key)),
                body,
            )
        }
        "transition_issue" => {
            let acc = arg_str(args, "account_id")?;
            let key = arg_str(args, "key")?;
            let body = json!({ "transition_id": arg_str(args, "transition_id")? });
            SelfCall::post(
                format!("/api/v1/issue/{}/{}/transitions", seg(&acc), seg(&key)),
                body,
            )
        }
        other => return Err(Error::Invalid(format!("unknown otto tool '{other}'"))),
    })
}

/// The Jira / Linear tools [`issue_route`] maps (Confluence has its own arms).
const ISSUE_TOOLS: &[&str] = &[
    "search_issues",
    "list_issue_transitions",
    "list_issue_projects",
    "list_issue_types",
    "get_issue",
    "comment_issue",
    "create_issue",
    "update_issue",
    "transition_issue",
];

/// `db_schema_summary`: the connection's schema as markdown.
fn db_schema_call(args: &Value) -> Result<SelfCall, Error> {
    let conn = arg_str(args, "connection_id")?;
    let query = opt_query(args, &[("node", "node")]);
    Ok(SelfCall::get(format!(
        "/api/v1/connections/{}/db/schema-context?{query}",
        seg(&conn)
    )))
}

/// The two DB query tools' self-calls: `write = false` for
/// `query_db_readonly`, `true` for the approval-gated `query_db`.
fn db_query_call(args: &Value, write: bool) -> Result<SelfCall, Error> {
    let conn = arg_str(args, "connection_id")?;
    let stmt = arg_str(args, "statement")?;
    if !write {
        // Routed through `/db/mcp-query` (not `/db/query`): that route's
        // engine-specific classifier (`otto_dbviewer::ensure_read_only`)
        // is the ONE read-only gate — it refuses writes/DDL/multi-statement
        // batches on every connection, whatever its write-guard flag, and
        // then executes inside the engine's read-only mode (read-only
        // transaction / ClickHouse `readonly`) with cell masking forced.
        // A second, cruder prefix check here used to refuse reads the
        // explorer accepts (a leading comment, a `;` inside a literal).
        let body = json!({
            "statement": stmt,
            "max_rows": args.get("max_rows").and_then(u64_lenient).unwrap_or(200),
            "node": args.get("node").and_then(Value::as_str),
        });
        return Ok(SelfCall::post(
            format!("/api/v1/connections/{}/db/mcp-query", seg(&conn)),
            body,
        ));
    }
    // The Database Explorer's own `/db/query` route, so a write meets
    // exactly the gates a person's run does: Editor role, the
    // resource-access policy (enforced read-only / reviewed production
    // changes) and the read-only / production write-guard. The body never
    // carries `confirm_write` — and an agent credential's would not count
    // anyway (S6-304) — so a guarded connection refuses the write. Rows come
    // back masked and capped like the read-only tool. `0` is no time limit;
    // one the caller asks for is kept.
    let max_rows = args
        .get("max_rows")
        .and_then(u64_lenient)
        .unwrap_or(QUERY_DB_MAX_ROWS)
        .clamp(1, QUERY_DB_MAX_ROWS);
    let body = json!({
        "statement": stmt,
        "max_rows": max_rows,
        "node": args.get("node").and_then(Value::as_str),
        "mask": true,
        "timeout_ms": args.get("timeout_ms").and_then(u64_lenient).unwrap_or(0),
    });
    Ok(SelfCall::post(
        format!("/api/v1/connections/{}/db/query", seg(&conn)),
        body,
    ))
}

fn update_pr_call(args: &Value) -> Result<SelfCall, Error> {
    let repo = arg_str(args, "repo_id")?;
    let n = arg_i64(args, "number")?;
    let title = args.get("title").and_then(Value::as_str);
    let description = args.get("description").and_then(Value::as_str);
    if title.is_none() && description.is_none() {
        return Err(Error::Invalid(
            "update_pr requires at least one of 'title' or 'description'".into(),
        ));
    }
    let mut body = json!({});
    if let Some(t) = title {
        body["title"] = json!(t);
    }
    if let Some(d) = description {
        body["description"] = json!(d);
    }
    Ok(SelfCall::patch(
        format!("/api/v1/repos/{}/prs/{}", seg(&repo), n),
        body,
    ))
}

/// The Slack slice of [`route_for`] — `/workspaces/{id}/integrations/slack/…`
/// (otto-channels `slack_tools`). `None` = not a Slack tool.
fn slack_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    let short = tool.strip_prefix("slack_")?;
    let call = || -> Result<SelfCall, Error> {
        let base = format!(
            "/api/v1/workspaces/{}/integrations/slack",
            seg(&arg_str(args, "workspace_id")?)
        );
        // The JSON body: every listed argument the caller sent.
        let body = |keys: &[&str]| {
            let mut b = json!({});
            for k in keys {
                if let Some(v) = args.get(*k).filter(|v| !v.is_null()) {
                    b[*k] = v.clone();
                }
            }
            b
        };
        let get = |path: &str, keys: &[(&str, &str)]| {
            let q = opt_query(args, keys);
            SelfCall::get(if q.is_empty() {
                format!("{base}/{path}")
            } else {
                format!("{base}/{path}?{q}")
            })
        };
        let who = [("as", "as"), ("team", "team")];
        Ok(match short {
            "my_workspaces" => get("teams", &[]),
            "list_conversations" => get(
                "conversations",
                &[
                    who[0],
                    who[1],
                    ("q", "q"),
                    ("types", "types"),
                    ("limit", "limit"),
                ],
            ),
            "find_user" => {
                arg_str(args, "q")?;
                get("users", &[("q", "q"), who[0], who[1]])
            }
            "read_messages" => {
                arg_str(args, "channel")?;
                get(
                    "messages",
                    &[
                        ("channel", "channel"),
                        who[0],
                        who[1],
                        ("thread_ts", "thread_ts"),
                        ("oldest", "oldest"),
                        ("latest", "latest"),
                        ("limit", "limit"),
                        ("cursor", "cursor"),
                    ],
                )
            }
            "search" => {
                arg_str(args, "query")?;
                get(
                    "search",
                    &[
                        ("query", "query"),
                        who[1],
                        ("count", "count"),
                        ("page", "page"),
                        ("sort", "sort"),
                    ],
                )
            }
            "my_activity" => get(
                "activity",
                &[who[1], ("since", "since"), ("limit", "limit")],
            ),
            "post_message" => {
                arg_str(args, "channel")?;
                arg_str(args, "text")?;
                SelfCall::post(
                    format!("{base}/messages"),
                    body(&[
                        "as",
                        "team",
                        "channel",
                        "text",
                        "thread_ts",
                        "slack_member_id",
                    ]),
                )
            }
            "upload_file" => {
                arg_str(args, "channel")?;
                arg_str(args, "path")?;
                SelfCall::post(
                    format!("{base}/files"),
                    body(&[
                        "team",
                        "channel",
                        "path",
                        "thread_ts",
                        "initial_comment",
                        "slack_member_id",
                        "sha256",
                    ]),
                )
            }
            "react" => {
                for k in ["channel", "ts", "name"] {
                    arg_str(args, k)?;
                }
                SelfCall::post(
                    format!("{base}/reactions"),
                    body(&["as", "team", "channel", "ts", "name", "slack_member_id"]),
                )
            }
            "mark_unread" => {
                arg_str(args, "channel")?;
                arg_str(args, "ts")?;
                SelfCall::post(
                    format!("{base}/mark"),
                    body(&["team", "channel", "ts", "unread"]),
                )
            }
            other => return Err(Error::Invalid(format!("unknown otto tool 'slack_{other}'"))),
        })
    };
    Some(call())
}

/// The Linked Threads slice of [`route_for`] (split out to keep it under the
/// size ratchet). `None` = not a thread tool.
fn thread_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    let call = || -> Result<SelfCall, Error> {
        Ok(match tool {
            // Linked Threads — always AS the calling thread (`session_id`, filled
            // from the caller's own session by the MCP bridge).
            "thread_open" => {
                let id = arg_str(args, "session_id")?;
                let mut body = json!({ "provider": arg_str(args, "provider")? });
                for k in ["prompt", "title", "model", "effort"] {
                    if let Some(v) = args
                        .get(k)
                        .and_then(Value::as_str)
                        .filter(|v| !v.trim().is_empty())
                    {
                        body[k] = json!(v);
                    }
                }
                SelfCall::post(format!("/api/v1/runtime-sessions/{}/peers", seg(&id)), body)
            }
            "thread_list" => {
                let id = arg_str(args, "session_id")?;
                SelfCall::get(format!("/api/v1/runtime-sessions/{}/peers", seg(&id)))
            }
            "thread_answer" => {
                let id = arg_str(args, "session_id")?;
                let peer = arg_str(args, "peer_session_id")?;
                SelfCall::post(
                    format!(
                        "/api/v1/runtime-sessions/{}/peers/{}/answer",
                        seg(&id),
                        seg(&peer)
                    ),
                    json!({
                        "request_id": arg_str(args, "request_id")?,
                        "answers": args.get("answers").cloned().unwrap_or_else(|| json!([])),
                    }),
                )
            }
            "thread_capabilities" => {
                let id = arg_str(args, "session_id")?;
                SelfCall::get(format!(
                    "/api/v1/runtime-sessions/{}/subagent-targets",
                    seg(&id)
                ))
            }
            "thread_message" => {
                let id = arg_str(args, "session_id")?;
                let to = arg_str(args, "to_session_id")?;
                SelfCall::post(
                    format!(
                        "/api/v1/runtime-sessions/{}/peers/{}/message",
                        seg(&id),
                        seg(&to)
                    ),
                    json!({ "text": arg_str(args, "text")? }),
                )
            }
            "thread_read" => {
                let id = arg_str(args, "session_id")?;
                let peer = arg_str(args, "peer_session_id")?;
                let wait = args
                    .get("wait_secs")
                    .and_then(i64_lenient)
                    .unwrap_or(20)
                    .clamp(0, 25);
                SelfCall::get(format!(
                    "/api/v1/runtime-sessions/{}/peers/{}/reply?wait_secs={wait}",
                    seg(&id),
                    seg(&peer)
                ))
            }
            "thread_close" => {
                let id = arg_str(args, "session_id")?;
                let peer = arg_str(args, "peer_session_id")?;
                // `remove` only when true: a plain close posts `{}` as before.
                let remove = args.get("remove").and_then(Value::as_bool) == Some(true);
                SelfCall::post(
                    format!(
                        "/api/v1/runtime-sessions/{}/peers/{}/close",
                        seg(&id),
                        seg(&peer)
                    ),
                    if remove {
                        json!({ "remove": true })
                    } else {
                        json!({})
                    },
                )
            }
            _ => unreachable!("guarded by the prefix check"),
        })
    };
    tool.starts_with("thread_").then(call)
}

/// The main-agent team slice of [`route_for`]. `None` = not a team tool.
/// Always AS the calling agent session (`session_id`, filled by the bridge).
fn team_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    // A personal agent's own scope rides the same "as the calling agent" path.
    if let Some(call) = own_route(tool, args) {
        return Some(call);
    }
    let call = || -> Result<SelfCall, Error> {
        let id = arg_str(args, "session_id")?;
        Ok(match tool {
            "personal_agent_list" => SelfCall::get(format!(
                "/api/v1/personal-agents/team?session_id={}",
                seg(&id)
            )),
            "personal_agent_create" => {
                let mut body = json!({
                    "session_id": id,
                    "name": arg_str(args, "name")?,
                    "instructions": arg_str(args, "instructions")?,
                });
                for k in ["provider", "model"] {
                    if let Some(v) = args
                        .get(k)
                        .and_then(Value::as_str)
                        .filter(|v| !v.trim().is_empty())
                    {
                        body[k] = json!(v);
                    }
                }
                SelfCall::post("/api/v1/personal-agents/team".to_string(), body)
            }
            "personal_agent_delegate" => SelfCall::post(
                "/api/v1/personal-agents/team/delegate".to_string(),
                json!({
                    "session_id": id,
                    "agent": arg_str(args, "agent")?,
                    "task": arg_str(args, "task")?,
                }),
            ),
            _ => return Err(Error::Invalid(format!("unknown tool otto.{tool}"))),
        })
    };
    tool.starts_with("personal_agent_").then(call)
}

/// A personal agent's own-scope slice of [`route_for`] (routines,
/// personality, instruction proposals). `None` = not an own-scope tool.
/// Always AS the calling agent session (`session_id`, filled by the bridge).
fn own_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    if !super::refs::is_agent_own_tool(tool) {
        return None;
    }
    let call = || -> Result<SelfCall, Error> {
        let id = arg_str(args, "session_id")?;
        let agent_q = args
            .get("agent")
            .and_then(Value::as_str)
            .filter(|a| !a.trim().is_empty())
            .map(|a| format!("&agent={}", seg(a)))
            .unwrap_or_default();
        let routine = || {
            arg_str(args, "routine_id")
                .map(|r| format!("/api/v1/personal-agents/routines/{}", seg(&r)))
        };
        Ok(match tool {
            "routine_list" => SelfCall::get(format!(
                "/api/v1/personal-agents/routines?session_id={}{agent_q}",
                seg(&id)
            )),
            "routine_create" => SelfCall::post(
                "/api/v1/personal-agents/routines".to_string(),
                body_without(args, &[]),
            ),
            "routine_update" => SelfCall::patch(routine()?, body_without(args, &["routine_id"])),
            "routine_delete" => {
                SelfCall::delete(format!("{}?session_id={}{agent_q}", routine()?, seg(&id)))
            }
            "personality_set" => SelfCall::put(
                "/api/v1/personal-agents/self/personality".to_string(),
                body_without(args, &[]),
            ),
            "instructions_propose" => SelfCall::post(
                "/api/v1/personal-agents/self/instructions".to_string(),
                body_without(args, &[]),
            ),
            _ => return Err(Error::Invalid(format!("unknown tool otto.{tool}"))),
        })
    };
    Some(call())
}

/// `args` without the routing keys (the path carries them; `workspace_id` is
/// filled by the choke point for the pin / approval scope, never a field).
fn body_without(args: &Value, keys: &[&str]) -> Value {
    let mut body = args.clone();
    if let Some(o) = body.as_object_mut() {
        for k in keys.iter().chain(&["workspace_id"]) {
            o.remove(*k);
        }
    }
    body
}

/// The 3D, voice and Smart-mode slice of [`route_for`] (`/design/3d/*`,
/// `/product/tts/*`, `/design/productions*`). `None` = not one of them.
fn media_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    const TOOLS: &[&str] = &[
        "list_3d_providers",
        "start_3d_job",
        "get_3d_job",
        "list_3d_jobs",
        "cancel_3d_job",
        "export_3d_artifact",
        "list_tts_providers",
        "list_tts_voices",
        "synthesize_voice",
        "list_voice_clips",
        "delete_voice_clip",
        "create_production",
        "get_production",
        "list_productions",
        "start_production",
        "cancel_production",
        "steer_production",
        "redraw_production_item",
        "revert_production",
        "rebuild_production_scene",
        "start_sound",
        "start_music",
        "get_audio_job",
        "list_audio_jobs",
        "cancel_audio_job",
    ];
    let id = |k: &str| arg_str(args, k).map(|v| seg(&v));
    let in_ws = |path: &str, extra: &[(&str, &str)]| -> Result<String, Error> {
        let more = opt_query(args, extra);
        let ws = seg(&arg_str(args, "workspace_id")?);
        Ok(match more.is_empty() {
            true => format!("{path}?workspace_id={ws}"),
            false => format!("{path}?workspace_id={ws}&{more}"),
        })
    };
    let call = || -> Result<SelfCall, Error> {
        Ok(match tool {
            "list_3d_providers" => SelfCall::get("/api/v1/design/3d/providers".into()),
            "start_3d_job" => {
                let mut body = args.clone();
                if body.get("provider_id").is_none_or(Value::is_null) {
                    body["provider_id"] = json!("otto-forge");
                }
                SelfCall::post("/api/v1/design/3d/jobs".into(), body)
            }
            "get_3d_job" => SelfCall::get(format!("/api/v1/design/3d/jobs/{}", id("job_id")?)),
            "list_3d_jobs" => SelfCall::get(in_ws(
                "/api/v1/design/3d/jobs",
                &[("artifact_id", "artifact_id"), ("limit", "limit")],
            )?),
            "cancel_3d_job" => SelfCall::post(
                format!("/api/v1/design/3d/jobs/{}/cancel", id("job_id")?),
                json!({}),
            ),
            "export_3d_artifact" => SelfCall::post(
                format!(
                    "/api/v1/design/3d/artifacts/{}/export-workspace",
                    id("artifact_id")?
                ),
                body_without(args, &["artifact_id"]),
            ),
            "list_tts_providers" => SelfCall::get("/api/v1/product/tts/providers".into()),
            "list_tts_voices" => SelfCall::get(format!(
                "/api/v1/product/tts/providers/{}/voices",
                id("provider_id")?
            )),
            "synthesize_voice" => {
                SelfCall::post("/api/v1/product/tts/synthesize".into(), args.clone())
            }
            "list_voice_clips" => SelfCall::get(in_ws(
                "/api/v1/product/tts/clips",
                &[
                    ("story_id", "story_id"),
                    ("artifact_id", "artifact_id"),
                    ("limit", "limit"),
                ],
            )?),
            "delete_voice_clip" => {
                SelfCall::delete(format!("/api/v1/product/tts/clips/{}", id("clip_id")?))
            }
            "create_production" => {
                SelfCall::post("/api/v1/design/productions".into(), args.clone())
            }
            "get_production" => SelfCall::get(format!(
                "/api/v1/design/productions/{}",
                id("production_id")?
            )),
            "list_productions" => SelfCall::get(in_ws("/api/v1/design/productions", &[])?),
            "start_production" | "cancel_production" => SelfCall::post(
                format!(
                    "/api/v1/design/productions/{}/{}",
                    id("production_id")?,
                    tool.trim_end_matches("_production")
                ),
                json!({}),
            ),
            "steer_production" => SelfCall::post(
                format!("/api/v1/design/productions/{}/steer", id("production_id")?),
                json!({ "comment": arg_str(args, "comment")?, "pins": args.get("pins").cloned().unwrap_or(json!([])) }),
            ),
            "redraw_production_item" => SelfCall::post(
                format!(
                    "/api/v1/design/productions/{}/items/{}/redraw",
                    id("production_id")?,
                    id("item_id")?
                ),
                json!({}),
            ),
            "revert_production" => SelfCall::post(
                format!("/api/v1/design/productions/{}/revert", id("production_id")?),
                json!({ "revision_id": arg_str(args, "revision_id")? }),
            ),
            "rebuild_production_scene" => SelfCall::post(
                format!("/api/v1/design/productions/{}/scene", id("production_id")?),
                json!({}),
            ),
            "start_sound" | "start_music" => {
                let mut body = args.clone();
                body["kind"] = json!(tool.trim_start_matches("start_"));
                SelfCall::post("/api/v1/product/audio/jobs".into(), body)
            }
            "get_audio_job" => {
                SelfCall::get(format!("/api/v1/product/audio/jobs/{}", id("job_id")?))
            }
            "list_audio_jobs" => SelfCall::get(in_ws(
                "/api/v1/product/audio/jobs",
                &[("kind", "kind"), ("limit", "limit")],
            )?),
            "cancel_audio_job" => SelfCall::post(
                format!("/api/v1/product/audio/jobs/{}/cancel", id("job_id")?),
                json!({}),
            ),
            _ => return Err(Error::Invalid(format!("unknown tool otto.{tool}"))),
        })
    };
    TOOLS.contains(&tool).then(call)
}

/// The Design Hall review-comment slice of [`route_for`]
/// (`/design/artifacts/{id}/comments*`). `None` = not a comment tool.
fn comment_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    const TOOLS: &[&str] = &[
        "design_comments",
        "design_comment",
        "design_resolve_comment",
    ];
    let call = || -> Result<SelfCall, Error> {
        Ok(match tool {
            "design_comments" => {
                let id = arg_str(args, "artifact_id")?;
                let q = opt_query(args, &[("version", "version_id"), ("resolved", "resolved")]);
                let path = format!("/api/v1/design/artifacts/{}/comments", seg(&id));
                SelfCall::get(if q.is_empty() {
                    path
                } else {
                    format!("{path}?{q}")
                })
            }
            "design_comment" => {
                let id = arg_str(args, "artifact_id")?;
                let mut body = json!({ "body": arg_str(args, "body")? });
                for k in ["version_id", "parent_id", "pin_3d"] {
                    if let Some(v) = args.get(k).filter(|v| !v.is_null() && *v != "") {
                        body[k] = v.clone();
                    }
                }
                SelfCall::post(
                    format!("/api/v1/design/artifacts/{}/comments", seg(&id)),
                    body,
                )
            }
            "design_resolve_comment" => SelfCall::patch(
                format!(
                    "/api/v1/design/artifacts/{}/comments/{}",
                    seg(&arg_str(args, "artifact_id")?),
                    seg(&arg_str(args, "comment_id")?)
                ),
                json!({ "resolved": wants_resolved(args) }),
            ),
            _ => return Err(Error::Invalid(format!("unknown tool otto.{tool}"))),
        })
    };
    TOOLS.contains(&tool).then(call)
}

/// The "Agent admin" slice of [`route_for`] (a person's personal agents, set
/// up and run for them). `None` = not an agent-admin tool.
fn admin_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    // The media and design-comment slices ride here, off `route_for`'s size ratchet.
    if let Some(call) = media_route(tool, args).or_else(|| comment_route(tool, args)) {
        return Some(call);
    }
    let agent =
        || arg_str(args, "agent_id").map(|id| format!("/api/v1/personal-agents/{}", seg(&id)));
    let schedule = || {
        arg_str(args, "schedule_id")
            .map(|id| format!("/api/v1/personal-agents/schedules/{}", seg(&id)))
    };
    let run = |what: &str| {
        arg_str(args, "run_id").map(|id| format!("/api/v1/{what}/runs/{}/report", seg(&id)))
    };
    let call = || -> Result<SelfCall, Error> {
        Ok(match tool {
            "list_personal_agent_templates" => {
                SelfCall::get("/api/v1/personal-agents/templates".into())
            }
            "list_personal_agents" => SelfCall::get(format!(
                "/api/v1/workspaces/{}/personal-agents",
                seg(&arg_str(args, "workspace_id")?)
            )),
            "get_personal_agent" => SelfCall::get(format!("{}/overview", agent()?)),
            "list_personal_agent_runs" => SelfCall::get(format!("{}/runs", agent()?)),
            "get_personal_agent_report" => SelfCall::get(run("personal-agents")?),
            "get_scheduled_task_report" => SelfCall::get(run("scheduled-tasks")?),
            "create_personal_agent" => SelfCall::post(
                format!(
                    "/api/v1/workspaces/{}/personal-agents",
                    seg(&arg_str(args, "workspace_id")?)
                ),
                body_without(args, &[]),
            ),
            "update_personal_agent" => SelfCall::patch(agent()?, body_without(args, &["agent_id"])),
            "delete_personal_agent" => SelfCall::delete(agent()?),
            "add_personal_agent_schedule" => SelfCall::post(
                format!("{}/schedules", agent()?),
                body_without(args, &["agent_id"]),
            ),
            "update_personal_agent_schedule" => {
                SelfCall::patch(schedule()?, body_without(args, &["schedule_id"]))
            }
            "remove_personal_agent_schedule" => SelfCall::delete(schedule()?),
            "set_personal_agent_autonomy" => SelfCall::put(
                format!("{}/autonomy", agent()?),
                body_without(args, &["agent_id"]),
            ),
            "set_personal_agent_slack_as_me" => SelfCall::put(
                format!("{}/slack-as-me", agent()?),
                json!({"teams": args.get("teams").cloned().unwrap_or_else(|| json!([]))}),
            ),
            "run_personal_agent" => {
                let mut body = json!({});
                if let Some(s) = args.get("schedule_id").filter(|v| v.is_string()) {
                    body["schedule_id"] = s.clone();
                }
                SelfCall::post(format!("{}/run", agent()?), body)
            }
            _ => return Err(Error::Invalid(format!("unknown tool otto.{tool}"))),
        })
    };
    // `_personal_agent`: never the main agent's `personal_agent_*` team tools.
    let admin = tool.contains("_personal_agent") || tool == "get_scheduled_task_report";
    admin.then(call)
}

fn close_session_call(args: &Value) -> Result<SelfCall, Error> {
    let id = arg_str(args, "session_id")?;
    let path = format!("/api/v1/sessions/{}", seg(&id));
    let mode = args
        .get("mode")
        .map(Value::as_str)
        .unwrap_or(Some("archive"));
    match mode {
        Some("archive") => Ok(SelfCall::post(format!("{path}/archive"), json!({}))),
        Some("delete") => Ok(SelfCall::delete(path)),
        _ => Err(Error::Invalid("mode must be archive or delete".into())),
    }
}

/// Map an outward tool + its (validated) arguments to the exact self-call against
/// the daemon's own REST API. Pure: no I/O, no token — every tool reuses its
/// endpoint's native RBAC when the call is later executed as the user. `ask_human_approval`
/// is handled earlier (in `execute_otto_tool`) and never reaches here.
fn code_search_call(args: &Value) -> Result<SelfCall, Error> {
    let ws = arg_str(args, "workspace_id")?;
    let q = arg_str(args, "query")?;
    let mut path = format!(
        "/api/v1/workspaces/{}/mcp/code-search?q={}",
        seg(&ws),
        seg(&q)
    );
    if let Some(p) = args.get("path").and_then(Value::as_str) {
        path.push_str("&path=");
        push_seg(&mut path, p);
    }
    if let Some(m) = args.get("max_results").and_then(u64_lenient) {
        use std::fmt::Write as _;
        let _ = write!(path, "&max={m}");
    }
    Ok(SelfCall::get(path))
}

pub fn route_for(tool: &str, args: &Value) -> Result<SelfCall, Error> {
    if let Some(call) = super::flows::route_for(tool, args) {
        return call;
    }
    if let Some(call) = thread_route(tool, args).or_else(|| slack_route(tool, args)) {
        return call;
    }
    if let Some(call) = team_route(tool, args).or_else(|| admin_route(tool, args)) {
        return call;
    }
    if let Some(call) = aws_route(tool, args).or_else(|| k8s_route(tool, args)) {
        return call;
    }
    Ok(match tool {
        // ---- Code & context ----
        "search_codebase" => code_search_call(args)?,
        "get_context_packet" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::post(
                format!("/api/v1/workspaces/{}/mcp/context-packet", seg(&ws)),
                args.clone(),
            )
        }
        // ---- Database ----
        "query_db_readonly" => db_query_call(args, false)?,
        "query_db" => db_query_call(args, true)?,
        "db_schema_summary" => db_schema_call(args)?,
        "list_connections" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/connections", seg(&ws)))
        }
        // ---- API Client ----
        "api_list" => {
            let ws = arg_str(args, "workspace_id")?;
            let query = opt_query(
                args,
                &[
                    ("q", "q"),
                    ("collection_id", "collection_id"),
                    ("kind", "kind"),
                ],
            );
            let mut path = format!("/api/v1/workspaces/{}/api-client/overview", seg(&ws));
            if !query.is_empty() {
                path.push('?');
                path.push_str(&query);
            }
            SelfCall::get(path)
        }
        "api_get_request" => {
            let ws = arg_str(args, "workspace_id")?;
            let request = arg_str(args, "request_id")?;
            SelfCall::get(format!(
                "/api/v1/workspaces/{}/api-client/requests/{}?shape=agent",
                seg(&ws),
                seg(&request)
            ))
        }
        "api_history" => {
            let ws = arg_str(args, "workspace_id")?;
            if let Some(id) = args
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                SelfCall::get(format!(
                    "/api/v1/workspaces/{}/api-client/history/{}",
                    seg(&ws),
                    seg(id)
                ))
            } else {
                let query = opt_query(
                    args,
                    &[
                        ("limit", "limit"),
                        ("q", "q"),
                        ("status", "status"),
                        ("request_id", "request_id"),
                        ("source", "source"),
                    ],
                );
                let mut path = format!("/api/v1/workspaces/{}/api-client/history", seg(&ws));
                if !query.is_empty() {
                    path.push('?');
                    path.push_str(&query);
                }
                SelfCall::get(path)
            }
        }
        "api_execute" => {
            let ws = arg_str(args, "workspace_id")?;
            let request = arg_str(args, "request_id")?;
            if let Some(vars) = args.get("vars").and_then(Value::as_object) {
                for (key, value) in vars {
                    if value.as_str().is_some_and(|s| s.contains("{{")) {
                        return Err(Error::Invalid(format!(
                            "vars override '{key}' must not contain '{{{{' (no nested substitution)"
                        )));
                    }
                }
            }
            let mut body = json!({"shape": "agent"});
            for key in [
                "environment_id",
                "vars",
                "timeout_ms",
                "confirm",
                "confirm_new_host",
                "decode_jwt",
            ] {
                if let Some(value) = args.get(key) {
                    body[key] = value.clone();
                }
            }
            SelfCall::post(
                format!(
                    "/api/v1/workspaces/{}/api-client/requests/{}/execute",
                    seg(&ws),
                    seg(&request)
                ),
                body,
            )
        }
        "api_upsert_request" => {
            let ws = arg_str(args, "workspace_id")?;
            let name = arg_str(args, "name")?;
            let method = arg_str(args, "method")?;
            let url = arg_str(args, "url")?;
            let mut body = json!({"name": name, "method": method, "url": url});
            for key in [
                "collection_id",
                "headers",
                "query",
                "body_mode",
                "body",
                "auth",
                "extras",
                "ssh_connection_id",
            ] {
                if let Some(value) = args.get(key) {
                    body[key] = value.clone();
                }
            }
            if let Some(request) = args
                .get("request_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                SelfCall::patch(
                    format!(
                        "/api/v1/workspaces/{}/api-client/requests/{}",
                        seg(&ws),
                        seg(request)
                    ),
                    body,
                )
            } else {
                SelfCall::post(
                    format!("/api/v1/workspaces/{}/api-client/requests", seg(&ws)),
                    body,
                )
            }
        }
        "api_run_automation" => {
            let ws = arg_str(args, "workspace_id")?;
            let automation = arg_str(args, "automation_id")?;
            SelfCall::post(
                format!(
                    "/api/v1/workspaces/{}/api-client/automations/{}/run",
                    seg(&ws),
                    seg(&automation)
                ),
                json!({}),
            )
        }
        // ---- Git ----
        "open_pr_draft" => {
            let repo = arg_str(args, "repo_id")?;
            let base_branch = arg_str(args, "base")?;
            SelfCall::post(
                format!("/api/v1/repos/{}/pr/draft", seg(&repo)),
                json!({"base": base_branch}),
            )
        }
        "list_repos" => {
            // Every workspace the caller can read (the workspace-annotated
            // directory), unless narrowed to one. A pinned token never gets
            // here without its pin filled in (`fill_repo_ref`).
            let mut path = "/api/v1/git/repos/directory".to_string();
            if let Some(ws) = args
                .get("workspace_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                path.push_str("?workspace_id=");
                push_seg(&mut path, ws);
            }
            SelfCall::get(path)
        }
        "git_status" => {
            let repo = arg_str(args, "repo_id")?;
            SelfCall::get(format!("/api/v1/repos/{}/status", seg(&repo)))
        }
        "list_prs" => {
            let repo = arg_str(args, "repo_id")?;
            let q = opt_query(
                args,
                &[
                    ("state", "state"),
                    ("page", "page"),
                    ("per_page", "per_page"),
                ],
            );
            SelfCall::get(if q.is_empty() {
                format!("/api/v1/repos/{}/prs", seg(&repo))
            } else {
                format!("/api/v1/repos/{}/prs?{q}", seg(&repo))
            })
        }
        "list_pr_reviews" => {
            let repo = arg_str(args, "repo_id")?;
            let n = arg_i64(args, "pr_number")?;
            SelfCall::get(format!("/api/v1/repos/{}/prs/{}/reviews", seg(&repo), n))
        }
        "get_pr_checks" => {
            let repo = arg_str(args, "repo_id")?;
            let n = arg_i64(args, "number")?;
            SelfCall::get(format!("/api/v1/repos/{}/prs/{}/checks", seg(&repo), n))
        }
        "get_pr_diff" => {
            let repo = arg_str(args, "repo_id")?;
            let n = arg_i64(args, "number")?;
            // The route caps a whole-PR diff; these page it per file.
            let q = opt_query(
                args,
                &[
                    ("summary", "summary"),
                    ("path", "path"),
                    ("old_path", "old_path"),
                    ("full", "full"),
                ],
            );
            let base = format!("/api/v1/repos/{}/prs/{}/diff", seg(&repo), n);
            SelfCall::get(if q.is_empty() {
                base
            } else {
                format!("{base}?{q}")
            })
        }
        "merge_pr" => {
            let repo = arg_str(args, "repo_id")?;
            let n = arg_i64(args, "number")?;
            let mut body = json!({});
            if let Some(st) = args
                .get("strategy")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                body["strategy"] = json!(st);
            }
            if let Some(d) = args.get("delete_source_branch").and_then(Value::as_bool) {
                body["delete_source_branch"] = json!(d);
            }
            if let Some(sha) = args.get("expected_head_sha").and_then(Value::as_str) {
                body["expected_head_sha"] = json!(sha);
            }
            SelfCall::post(
                format!("/api/v1/repos/{}/prs/{}/merge", seg(&repo), n),
                body,
            )
        }
        "get_pr" => {
            let repo = arg_str(args, "repo_id")?;
            let n = arg_i64(args, "number")?;
            SelfCall::get(format!("/api/v1/repos/{}/prs/{}", seg(&repo), n))
        }
        "create_pr" => {
            let repo = arg_str(args, "repo_id")?;
            let mut body = json!({
                "title": arg_str(args, "title")?,
                "description": arg_str(args, "description")?,
                "source_branch": arg_str(args, "source_branch")?,
                "target_branch": arg_str(args, "target_branch")?,
            });
            if let Some(d) = args.get("draft").and_then(Value::as_bool) {
                body["draft"] = json!(d);
            }
            if let Some(r) = args.get("reviewers").filter(|v| v.is_array()) {
                body["reviewers"] = r.clone();
            }
            SelfCall::post(format!("/api/v1/repos/{}/prs", seg(&repo)), body)
        }
        "update_pr" => update_pr_call(args)?,
        "comment_pr" => {
            let repo = arg_str(args, "repo_id")?;
            let n = arg_i64(args, "number")?;
            let body = json!({
                "body": arg_str(args, "body")?,
                "path": args.get("path").and_then(Value::as_str),
                "line": args.get("line").and_then(u64_lenient),
                "in_reply_to": args.get("in_reply_to").and_then(Value::as_str),
                "side": args.get("side").and_then(Value::as_str),
                "old_line": args.get("old_line").and_then(u64_lenient),
                "commit_id": args.get("commit_id").and_then(Value::as_str),
            });
            SelfCall::post(
                format!("/api/v1/repos/{}/prs/{}/comments", seg(&repo), n),
                body,
            )
        }
        "start_pr_review" => {
            let repo = arg_str(args, "repo_id")?;
            let n = arg_i64(args, "pr_number")?;
            let mut body = json!({});
            for k in ["context", "issue_key", "issue_account_id"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    body[k] = json!(v);
                }
            }
            SelfCall::post(
                format!("/api/v1/repos/{}/prs/{}/review", seg(&repo), n),
                body,
            )
        }
        // ---- Workflows ----
        "list_workflows" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/workflows", seg(&ws)))
        }
        "get_workflow" => {
            let id = arg_str(args, "workflow_id")?;
            SelfCall::get(format!("/api/v1/workflows/{}", seg(&id)))
        }
        "list_workflow_runs" => {
            let id = arg_str(args, "workflow_id")?;
            // Lightweight rows by default: the full rows (node states, inputs,
            // outputs × 50) blow the result cap for a busy workflow.
            let summary = args.get("summary").and_then(Value::as_bool).unwrap_or(true);
            SelfCall::get(format!(
                "/api/v1/workflows/{}/runs?summary={summary}",
                seg(&id)
            ))
        }
        "get_workflow_run" => {
            let id = arg_str(args, "run_id")?;
            SelfCall::get(format!("/api/v1/workflow-runs/{}", seg(&id)))
        }
        "run_workflow" => {
            let id = arg_str(args, "workflow_id")?;
            let mut body = json!({});
            if let Some(v) = args.get("input") {
                body["input"] = v.clone();
            }
            if let Some(v) = args.get("start_node").and_then(Value::as_str) {
                body["start_node"] = json!(v);
            }
            // Per-run review-mode override; the route 400s on anything but
            // "fan_out" / "orchestrator".
            if let Some(v) = args.get("review_mode").and_then(Value::as_str) {
                body["review_mode"] = json!(v);
            }
            SelfCall::post(format!("/api/v1/workflows/{}/run", seg(&id)), body)
        }
        "cancel_workflow_run" => {
            let id = arg_str(args, "run_id")?;
            SelfCall::post(
                format!("/api/v1/workflow-runs/{}/cancel", seg(&id)),
                json!({}),
            )
        }
        // ---- Message brokers ----
        "list_broker_clusters" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/brokers/clusters", seg(&ws)))
        }
        "list_broker_topics" => {
            let id = arg_str(args, "cluster_id")?;
            SelfCall::get(format!("/api/v1/brokers/clusters/{}/topics", seg(&id)))
        }
        "get_broker_topic" => {
            let id = arg_str(args, "cluster_id")?;
            let topic = arg_str(args, "topic")?;
            SelfCall::get(format!(
                "/api/v1/brokers/clusters/{}/topics/{}",
                seg(&id),
                seg(&topic)
            ))
        }
        "list_consumer_groups" => {
            let id = arg_str(args, "cluster_id")?;
            SelfCall::get(format!("/api/v1/brokers/clusters/{}/groups", seg(&id)))
        }
        "consume_broker_messages" => {
            let id = arg_str(args, "cluster_id")?;
            let topic = arg_str(args, "topic")?;
            let mut body = json!({});
            if let Some(p) = args.get("partition").and_then(i64_lenient) {
                body["partition"] = json!(p);
            }
            if let Some(l) = args.get("limit").and_then(u64_lenient) {
                body["limit"] = json!(l);
            }
            if let Some(f) = args.get("value_filter").and_then(Value::as_str) {
                body["value_filter"] = json!(f);
            }
            SelfCall::post(
                format!(
                    "/api/v1/brokers/clusters/{}/topics/{}/consume",
                    seg(&id),
                    seg(&topic)
                ),
                body,
            )
        }
        "produce_broker_message" => {
            let id = arg_str(args, "cluster_id")?;
            let topic = arg_str(args, "topic")?;
            let mut body = json!({ "value": arg_str(args, "value")? });
            if let Some(k) = args.get("key").and_then(Value::as_str) {
                body["key"] = json!(k);
            }
            if let Some(p) = args.get("partition").and_then(i64_lenient) {
                body["partition"] = json!(p);
            }
            if let Some(c) = args.get("confirm").and_then(Value::as_bool) {
                body["confirm"] = json!(c);
            }
            SelfCall::post(
                format!(
                    "/api/v1/brokers/clusters/{}/topics/{}/produce",
                    seg(&id),
                    seg(&topic)
                ),
                body,
            )
        }
        // ---- Issues (Jira / Confluence) ----
        t if ISSUE_TOOLS.contains(&t) => issue_route(tool, args)?,
        "search_confluence" => {
            let acc = arg_str(args, "account_id")?;
            let mut path = format!("/api/v1/issue/confluence/search?account_id={}", seg(&acc));
            let opt = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            };
            match (opt("cql"), opt("query")) {
                (Some(cql), _) => {
                    path.push_str("&cql=");
                    push_seg(&mut path, cql);
                }
                (None, Some(q)) => {
                    path.push_str("&q=");
                    push_seg(&mut path, q);
                }
                (None, None) => {
                    return Err(Error::Invalid(
                        "search_confluence needs `query` or `cql`".into(),
                    ))
                }
            }
            if args.get("full_text").and_then(Value::as_bool) == Some(true) {
                path.push_str("&mode=text");
            }
            for k in ["start", "limit"] {
                if let Some(n) = args.get(k).and_then(u64_lenient) {
                    use std::fmt::Write as _;
                    let _ = write!(path, "&{k}={n}");
                }
            }
            if let Some(s) = args
                .get("space")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                path.push_str("&space=");
                push_seg(&mut path, s);
            }
            SelfCall::get(path)
        }
        "get_confluence_page" => {
            let acc = arg_str(args, "account_id")?;
            let pid = arg_str(args, "page_id")?;
            SelfCall::get(format!(
                "/api/v1/issue/confluence/pages/{}?account_id={}",
                seg(&pid),
                seg(&acc)
            ))
        }
        "list_confluence_page_comments" => {
            let acc = arg_str(args, "account_id")?;
            let pid = arg_str(args, "page_id")?;
            SelfCall::get(format!(
                "/api/v1/issue/confluence/pages/{}/comments?account_id={}",
                seg(&pid),
                seg(&acc)
            ))
        }
        "create_confluence_page" => {
            let acc = arg_str(args, "account_id")?;
            let mut body = json!({
                "space_key": arg_str(args, "space_key")?,
                "title": arg_str(args, "title")?,
            });
            for k in ["body_md", "body_html"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    body[k] = json!(v);
                }
            }
            if let Some(p) = args
                .get("parent_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                body["parent_id"] = json!(p);
            }
            SelfCall::post(
                format!("/api/v1/issue/confluence/pages?account_id={}", seg(&acc)),
                body,
            )
        }
        "update_confluence_page" => {
            let acc = arg_str(args, "account_id")?;
            let pid = arg_str(args, "page_id")?;
            let mut body = json!({});
            for k in ["body_md", "body_html"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    body[k] = json!(v);
                }
            }
            if let Some(t) = args
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                body["title"] = json!(t);
            }
            if let Some(v) = args.get("base_version").and_then(i64_lenient) {
                body["base_version"] = json!(v);
            }
            SelfCall::put(
                format!(
                    "/api/v1/issue/confluence/pages/{}?account_id={}",
                    seg(&pid),
                    seg(&acc)
                ),
                body,
            )
        }
        "comment_confluence_page" => {
            let acc = arg_str(args, "account_id")?;
            let pid = arg_str(args, "page_id")?;
            let mut body = json!({});
            for k in ["body_md", "body_html"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    body[k] = json!(v);
                }
            }
            SelfCall::post(
                format!(
                    "/api/v1/issue/confluence/pages/{}/comments?account_id={}",
                    seg(&pid),
                    seg(&acc)
                ),
                body,
            )
        }
        // ---- Memory / vault ----
        "list_memory" => {
            let ws = arg_str(args, "workspace_id")?;
            let mut q: Vec<String> = Vec::new();
            if let Some(c) = args
                .get("collection")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                q.push(format!("collection={}", seg(c)));
            }
            if let Some(s) = args
                .get("story_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                q.push(format!("story_id={}", seg(s)));
            }
            let mut path = format!("/api/v1/workspaces/{}/memories", seg(&ws));
            if !q.is_empty() {
                path.push('?');
                path.push_str(&q.join("&"));
            }
            SelfCall::get(path)
        }
        "search_memory" => {
            let ws = arg_str(args, "workspace_id")?;
            // `k` defaults to 0 server-side (MemoryQuery), which would return nothing —
            // supply a useful default so a caller that omits it still gets hits.
            let k = args.get("k").and_then(u64_lenient).unwrap_or(20);
            let body = json!({ "text": arg_str(args, "query")?, "k": k });
            SelfCall::post(
                format!("/api/v1/workspaces/{}/memory/search", seg(&ws)),
                body,
            )
        }
        // ---- Vault v3 (docs home) ----
        "vault_list" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/vault/vaults", seg(&ws)))
        }
        "vault_dir" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            SelfCall::get(format!(
                "/api/v1/workspaces/{}/vault/vaults/{v}/dir?path={}",
                seg(&ws),
                seg(path)
            ))
        }
        "vault_read" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            SelfCall::get(format!(
                "/api/v1/workspaces/{}/vault/vaults/{v}/note?path={}",
                seg(&ws),
                seg(&arg_str(args, "path")?)
            ))
        }
        "vault_search" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            let limit = args.get("limit").and_then(u64_lenient).unwrap_or(20);
            let body = json!({ "query": arg_str(args, "query")?, "limit": limit });
            SelfCall::post(
                format!("/api/v1/workspaces/{}/vault/vaults/{v}/search", seg(&ws)),
                body,
            )
        }
        "vault_backlinks" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            SelfCall::get(format!(
                "/api/v1/workspaces/{}/vault/vaults/{v}/backlinks?path={}",
                seg(&ws),
                seg(&arg_str(args, "path")?)
            ))
        }
        "vault_tags" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            SelfCall::get(format!(
                "/api/v1/workspaces/{}/vault/vaults/{v}/tags",
                seg(&ws)
            ))
        }
        "vault_graph" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            let mut path = format!("/api/v1/workspaces/{}/vault/vaults/{v}/graph", seg(&ws));
            let focus = args
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let mode = args
                .get("mode")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(if focus.is_some() { "local" } else { "full" });
            path.push_str("?mode=");
            push_seg(&mut path, mode);
            if let Some(f) = focus {
                path.push_str("&path=");
                push_seg(&mut path, f);
            }
            if let Some(d) = args.get("depth").and_then(u64_lenient) {
                use std::fmt::Write as _;
                let _ = write!(path, "&depth={d}");
            }
            SelfCall::get(path)
        }
        "vault_okf_validate" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            SelfCall::post(
                format!(
                    "/api/v1/workspaces/{}/vault/vaults/{v}/okf/validate",
                    seg(&ws)
                ),
                json!({}),
            )
        }
        // ---- Design Hall (global library; `workspace_id` only narrows) ----
        "design_list" => {
            let q = opt_query(
                args,
                &[
                    ("workspace_id", "workspace_id"),
                    ("project_id", "project_id"),
                    ("studio", "studio"),
                    ("format", "format"),
                    ("status", "status"),
                    ("story_id", "story_id"),
                    ("limit", "limit"),
                    ("cursor", "cursor"),
                ],
            );
            SelfCall::get(if q.is_empty() {
                "/api/v1/design/artifacts".to_string()
            } else {
                format!("/api/v1/design/artifacts?{q}")
            })
        }
        "list_design_projects" => {
            let q = opt_query(
                args,
                &[
                    ("workspace_id", "workspace_id"),
                    ("include_archived", "include_archived"),
                ],
            );
            SelfCall::get(if q.is_empty() {
                "/api/v1/design/projects".to_string()
            } else {
                format!("/api/v1/design/projects?{q}")
            })
        }
        "design_get" => {
            let id = arg_str(args, "artifact_id")?;
            let content = args
                .get("include_content")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut path = format!("/api/v1/design/artifacts/{}?content={content}", seg(&id));
            if let Some(v) = args
                .get("version")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                path.push_str("&version=");
                push_seg(&mut path, v);
            }
            SelfCall::get(path)
        }
        "design_links" => {
            let id = arg_str(args, "artifact_id")?;
            let dir = args
                .get("dir")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("both");
            SelfCall::get(format!(
                "/api/v1/design/artifacts/{}/links?dir={}",
                seg(&id),
                seg(dir)
            ))
        }
        "design_search" => {
            let query = arg_str(args, "query")?;
            let mut path = format!("/api/v1/design/search?q={}", seg(&query));
            let q = opt_query(
                args,
                &[
                    ("workspace_id", "workspace_id"),
                    ("studio", "studio"),
                    ("format", "format"),
                    ("status", "status"),
                    ("story_id", "story_id"),
                    ("project_id", "project_id"),
                    ("limit", "limit"),
                ],
            );
            if !q.is_empty() {
                path.push('&');
                path.push_str(&q);
            }
            SelfCall::get(path)
        }
        "design_assist" => {
            let id = arg_str(args, "artifact_id")?;
            let mut body = json!({ "prompt": arg_str(args, "prompt")? });
            for k in ["mode", "references", "selection"] {
                if let Some(v) = args.get(k).filter(|v| !v.is_null()) {
                    body[k] = v.clone();
                }
            }
            SelfCall::post(
                format!("/api/v1/design/artifacts/{}/assist", seg(&id)),
                body,
            )
        }
        "design_link" => {
            let id = arg_str(args, "artifact_id")?;
            let mut body = json!({
                "rel": arg_str(args, "rel")?,
                "dst_kind": arg_str(args, "dst_kind")?,
                "dst_id": arg_str(args, "dst_id")?,
            });
            for k in ["dst_node", "src_node", "policy", "pinned_version_id"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    body[k] = json!(v);
                }
            }
            SelfCall::post(format!("/api/v1/design/artifacts/{}/links", seg(&id)), body)
        }
        "vault_write" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            let mut body = json!({
                "path": arg_str(args, "path")?,
                "content": arg_str_allow_empty(args, "content")?,
            });
            if let Some(h) = args.get("if_hash").and_then(Value::as_str) {
                body["if_hash"] = json!(h);
            }
            SelfCall::put(
                format!("/api/v1/workspaces/{}/vault/vaults/{v}/note", seg(&ws)),
                body,
            )
        }
        "vault_write_file" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            let mut body = json!({
                "path": arg_str(args, "path")?,
                "content": arg_str_allow_empty(args, "content")?,
            });
            if let Some(h) = args.get("if_hash").and_then(Value::as_str) {
                body["if_hash"] = json!(h);
            }
            SelfCall::put(
                format!("/api/v1/workspaces/{}/vault/vaults/{v}/file", seg(&ws)),
                body,
            )
        }
        "vault_rename" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            let body = json!({ "from": arg_str(args, "from")?, "to": arg_str(args, "to")? });
            SelfCall::post(
                format!("/api/v1/workspaces/{}/vault/vaults/{v}/rename", seg(&ws)),
                body,
            )
        }
        "vault_delete" => {
            let ws = arg_str(args, "workspace_id")?;
            let v = arg_i64(args, "vault_id")?;
            SelfCall::delete(format!(
                "/api/v1/workspaces/{}/vault/vaults/{v}/note?path={}",
                seg(&ws),
                seg(&arg_str(args, "path")?)
            ))
        }
        // ---- Sessions ----
        "list_sessions" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/sessions", seg(&ws)))
        }
        "get_session" => {
            let id = arg_str(args, "session_id")?;
            SelfCall::get(format!("/api/v1/sessions/{}", seg(&id)))
        }
        "broadcast_message" => {
            let ws = arg_str(args, "workspace_id")?;
            let body = json!({ "text": arg_str(args, "text")? });
            SelfCall::post(format!("/api/v1/workspaces/{}/broadcast", seg(&ws)), body)
        }
        "open_session" => {
            let ws = arg_str(args, "workspace_id")?;
            let mut body = json!({ "provider": arg_str(args, "provider")? });
            for k in ["title", "cwd", "model", "prompt"] {
                if let Some(v) = args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
                {
                    body[k] = json!(v);
                }
            }
            SelfCall::post(
                format!("/api/v1/workspaces/{}/sessions/open", seg(&ws)),
                body,
            )
        }
        "close_session" => close_session_call(args)?,
        "send_message" => {
            let id = arg_str(args, "session_id")?;
            let body = json!({ "text": arg_str(args, "text")? });
            SelfCall::post(format!("/api/v1/sessions/{}/message", seg(&id)), body)
        }
        "wait_session" => {
            let id = arg_str(args, "session_id")?;
            let mut path = format!("/api/v1/sessions/{}/wait?", seg(&id));
            let q = opt_query(
                args,
                &[("status", "status"), ("timeout_secs", "timeout_secs")],
            );
            path.push_str(&q);
            SelfCall::get(path)
        }
        // ---- Code review / findings ----
        "list_findings" => {
            let rid = arg_str(args, "review_id")?;
            SelfCall::get(format!("/api/v1/reviews/{}/findings", seg(&rid)))
        }
        "get_finding" => {
            let id = arg_str(args, "finding_id")?;
            SelfCall::get(format!("/api/v1/findings/{}", seg(&id)))
        }
        // ---- Product ----
        "list_product_stories" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/product/stories", seg(&ws)))
        }
        "get_product_story" => {
            let id = arg_str(args, "story_id")?;
            SelfCall::get(format!("/api/v1/product/stories/{}", seg(&id)))
        }
        // ---- Channels ----
        "list_integrations" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/integrations", seg(&ws)))
        }
        "test_integration" => {
            let ws = arg_str(args, "workspace_id")?;
            let ch = arg_str(args, "channel")?;
            SelfCall::post(
                format!(
                    "/api/v1/workspaces/{}/integrations/{}/test",
                    seg(&ws),
                    seg(&ch)
                ),
                json!({}),
            )
        }
        // ---- Usage ----
        "get_usage_summary" => {
            let mut q: Vec<String> = Vec::new();
            if let Some(d) = args.get("days").and_then(u64_lenient) {
                q.push(format!("days={d}"));
            }
            if let Some(o) = args.get("otto_only").and_then(Value::as_bool) {
                q.push(format!("otto_only={o}"));
            }
            let mut path = "/api/v1/usage/summary".to_string();
            if !q.is_empty() {
                path.push('?');
                path.push_str(&q.join("&"));
            }
            SelfCall::get(path)
        }
        // ---- Skills ----
        "list_bundled_skills" => SelfCall::get("/api/v1/library/bundled".to_string()),
        // ---- Self-improvement ----
        "get_self_improvement_config" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/self-improvement", seg(&ws)))
        }
        "list_improvement_runs" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/improvement/runs", seg(&ws)))
        }
        "get_improvement_run" => {
            let id = arg_str(args, "run_id")?;
            SelfCall::get(format!("/api/v1/improvement/runs/{}", seg(&id)))
        }
        "list_improvement_edits" => {
            let ws = arg_str(args, "workspace_id")?;
            let q = opt_query(args, &[("status", "status")]);
            SelfCall::get(if q.is_empty() {
                format!("/api/v1/workspaces/{}/improvement/edits", seg(&ws))
            } else {
                format!("/api/v1/workspaces/{}/improvement/edits?{q}", seg(&ws))
            })
        }
        "run_self_improvement" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::post(
                format!("/api/v1/workspaces/{}/self-improvement/run", seg(&ws)),
                json!({}),
            )
        }
        "approve_improvement_edit" => {
            let id = arg_str(args, "edit_id")?;
            SelfCall::post(
                format!("/api/v1/improvement/edits/{}/approve", seg(&id)),
                json!({}),
            )
        }
        "reject_improvement_edit" => {
            let id = arg_str(args, "edit_id")?;
            SelfCall::post(
                format!("/api/v1/improvement/edits/{}/reject", seg(&id)),
                json!({}),
            )
        }
        "rollback_improvement_edit" => {
            let id = arg_str(args, "edit_id")?;
            SelfCall::post(
                format!("/api/v1/improvement/edits/{}/rollback", seg(&id)),
                json!({}),
            )
        }
        // ---- Goal loop / swarm task / scheduled tasks ----
        "room_post" => {
            let room = arg_str(args, "room_id")?;
            let text = arg_str(args, "text")?;
            let mut body = json!({"text": text});
            if let Some(sid) = args
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                body["session_id"] = json!(sid);
            }
            SelfCall::post(format!("/api/v1/agent-rooms/{}/messages", seg(&room)), body)
        }
        "room_read" => {
            let room = arg_str(args, "room_id")?;
            // Same paging as the native `otto_room_read`: `after` forward,
            // `before` back, neither = the room's tail (it used to read from
            // the very first message).
            let cursor = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            let mut q = match (cursor("after"), cursor("before")) {
                (Some(after), _) => format!("&after={}", seg(after)),
                (None, Some(before)) => format!("&before={}", seg(before)),
                (None, None) => "&tail=true".to_string(),
            };
            let limit = args.get("limit").and_then(i64_lenient).unwrap_or(50);
            {
                use std::fmt::Write as _;
                let _ = write!(q, "&limit={limit}");
            }
            if let Some(sid) = args
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                q.push_str("&session_id=");
                push_seg(&mut q, sid);
            }
            SelfCall::get(format!(
                "/api/v1/agent-rooms/{}/messages?{}",
                seg(&room),
                q.trim_start_matches('&')
            ))
        }
        "list_scheduled_tasks" => {
            let ws = arg_str(args, "workspace_id")?;
            SelfCall::get(format!("/api/v1/workspaces/{}/scheduled-tasks", seg(&ws)))
        }
        "get_scheduled_task" => {
            let id = arg_str(args, "task_id")?;
            SelfCall::get(format!("/api/v1/scheduled-tasks/{}", seg(&id)))
        }
        "list_scheduled_task_runs" => {
            let id = arg_str(args, "task_id")?;
            SelfCall::get(format!("/api/v1/scheduled-tasks/{}/runs", seg(&id)))
        }
        "create_scheduled_task" => {
            let ws = arg_str(args, "workspace_id")?;
            let mut body = args.clone();
            if let Some(o) = body.as_object_mut() {
                o.remove("workspace_id");
            }
            SelfCall::post(
                format!("/api/v1/workspaces/{}/scheduled-tasks", seg(&ws)),
                body,
            )
        }
        "update_scheduled_task" => {
            let id = arg_str(args, "task_id")?;
            let mut body = args.clone();
            if let Some(o) = body.as_object_mut() {
                o.remove("task_id");
                // Filled by the choke point (the task's own workspace, for the
                // pin + approval scope) — not an updatable field.
                o.remove("workspace_id");
            }
            SelfCall::patch(format!("/api/v1/scheduled-tasks/{}", seg(&id)), body)
        }
        "set_scheduled_task_enabled" => {
            let id = arg_str(args, "task_id")?;
            let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            SelfCall::patch(
                format!("/api/v1/scheduled-tasks/{}", seg(&id)),
                json!({"enabled": enabled}),
            )
        }
        "run_scheduled_task" => {
            let id = arg_str(args, "task_id")?;
            SelfCall::post(
                format!("/api/v1/scheduled-tasks/{}/run", seg(&id)),
                json!({}),
            )
        }
        "delete_scheduled_task" => {
            let id = arg_str(args, "task_id")?;
            SelfCall::delete(format!("/api/v1/scheduled-tasks/{}", seg(&id)))
        }
        other => return super::goals::route_for(other, args),
    })
}

fn aws_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    if !tool.starts_with("aws_") {
        return None;
    }
    let call = || -> Result<SelfCall, Error> {
        Ok(match tool {
            // ---- AWS console (docs/design/aws-k8s-consoles.md §2) ----
            "aws_list_accounts" => SelfCall::get("/api/v1/aws/accounts".into()),
            "aws_s3_list_buckets" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/s3/buckets?{}",
                seg(&arg_str(args, "account_id")?),
                opt_query(args, &[("region", "region")])
            )),
            "aws_s3_list_objects" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/s3/buckets/{}/objects?{}",
                seg(&arg_str(args, "account_id")?),
                seg(&arg_str(args, "bucket")?),
                opt_query(
                    args,
                    &[
                        ("prefix", "prefix"),
                        ("token", "token"),
                        ("max", "max"),
                        ("region", "region")
                    ]
                )
            )),
            "aws_s3_preview" => {
                let extra = opt_query(args, &[("max_bytes", "max_bytes"), ("region", "region")]);
                let mut path = format!(
                    "/api/v1/aws/accounts/{}/s3/buckets/{}/preview?key={}",
                    seg(&arg_str(args, "account_id")?),
                    seg(&arg_str(args, "bucket")?),
                    seg(&arg_str(args, "key")?)
                );
                if !extra.is_empty() {
                    path.push('&');
                    path.push_str(&extra);
                }
                SelfCall::get(path)
            }
            "aws_sqs_list_queues" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/sqs/queues?{}",
                seg(&arg_str(args, "account_id")?),
                opt_query(args, &[("prefix", "prefix"), ("region", "region")])
            )),
            "aws_sqs_peek" => {
                // receive-message with visibility timeout pinned to 0 (nothing
                // hidden; the receive count still rises); `max` clamped to 1..10.
                let mut body = json!({"url": arg_str(args, "url")?, "visibility_timeout": 0});
                if let Some(max) = args.get("max").and_then(u64_lenient) {
                    body["max"] = json!(max.clamp(1, 10));
                }
                SelfCall::post(
                    format!(
                        "/api/v1/aws/accounts/{}/sqs/queues/peek?{}",
                        seg(&arg_str(args, "account_id")?),
                        opt_query(args, &[("region", "region")])
                    ),
                    body,
                )
            }
            "aws_sqs_send" => {
                let mut body =
                    json!({"url": arg_str(args, "url")?, "body": arg_str(args, "body")?});
                if let Some(d) = args.get("delay_seconds").and_then(u64_lenient) {
                    body["delay_seconds"] = json!(d);
                }
                for k in ["group_id", "dedup_id"] {
                    if let Some(v) = args
                        .get(k)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        body[k] = json!(v);
                    }
                }
                if let Some(attrs) = args.get("message_attributes").filter(|v| v.is_object()) {
                    body["message_attributes"] = attrs.clone();
                }
                SelfCall::post(
                    format!(
                        "/api/v1/aws/accounts/{}/sqs/queues/send?{}",
                        seg(&arg_str(args, "account_id")?),
                        opt_query(args, &[("region", "region")])
                    ),
                    body,
                )
            }
            "aws_ec2_list_instances" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/ec2/instances?{}",
                seg(&arg_str(args, "account_id")?),
                opt_query(
                    args,
                    &[("region", "region"), ("state", "state"), ("q", "q")]
                )
            )),
            "aws_athena_list_tables" => {
                let extra = opt_query(args, &[("catalog", "catalog"), ("region", "region")]);
                let mut path = format!(
                    "/api/v1/aws/accounts/{}/athena/tables?database={}",
                    seg(&arg_str(args, "account_id")?),
                    seg(&arg_str(args, "database")?)
                );
                if !extra.is_empty() {
                    path.push('&');
                    path.push_str(&extra);
                }
                SelfCall::get(path)
            }
            "aws_athena_query" => {
                let mut body = json!({"sql": arg_str(args, "sql")?});
                for k in ["database", "workgroup", "output_location"] {
                    if let Some(v) = args
                        .get(k)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        body[k] = json!(v);
                    }
                }
                SelfCall::post(
                    format!(
                        "/api/v1/aws/accounts/{}/athena/query?{}",
                        seg(&arg_str(args, "account_id")?),
                        opt_query(args, &[("region", "region")])
                    ),
                    body,
                )
            }
            "aws_athena_get_query" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/athena/query/{}?{}",
                seg(&arg_str(args, "account_id")?),
                seg(&arg_str(args, "query_execution_id")?),
                opt_query(
                    args,
                    &[("token", "token"), ("max", "max"), ("region", "region")]
                )
            )),
            "aws_eks_list_clusters" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/eks/clusters?{}",
                seg(&arg_str(args, "account_id")?),
                opt_query(args, &[("region", "region")])
            )),
            "aws_logs_list_groups" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/logs/groups?{}",
                seg(&arg_str(args, "account_id")?),
                opt_query(
                    args,
                    &[
                        ("prefix", "prefix"),
                        ("token", "token"),
                        ("max", "max"),
                        ("region", "region")
                    ]
                )
            )),
            "aws_logs_filter" => {
                let extra = opt_query(
                    args,
                    &[
                        ("pattern", "pattern"),
                        ("streams", "streams"),
                        ("start", "start"),
                        ("end", "end"),
                        ("token", "token"),
                        ("max", "max"),
                        ("region", "region"),
                    ],
                );
                let mut path = format!(
                    "/api/v1/aws/accounts/{}/logs/events?group={}",
                    seg(&arg_str(args, "account_id")?),
                    seg(&arg_str(args, "group")?)
                );
                if !extra.is_empty() {
                    path.push('&');
                    path.push_str(&extra);
                }
                SelfCall::get(path)
            }
            "aws_logs_insights" => {
                let mut body = json!({
                    "groups": args.get("groups").cloned().unwrap_or(json!([])),
                    "query": arg_str(args, "query")?,
                    "start": args.get("start").and_then(Value::as_i64).unwrap_or(0),
                    "end": args.get("end").and_then(Value::as_i64).unwrap_or(0),
                });
                if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
                    body["limit"] = json!(limit);
                }
                SelfCall::post(
                    format!(
                        "/api/v1/aws/accounts/{}/logs/insights?{}",
                        seg(&arg_str(args, "account_id")?),
                        opt_query(args, &[("region", "region")])
                    ),
                    body,
                )
            }
            "aws_logs_get_insights" => SelfCall::get(format!(
                "/api/v1/aws/accounts/{}/logs/insights/{}?{}",
                seg(&arg_str(args, "account_id")?),
                seg(&arg_str(args, "query_id")?),
                opt_query(args, &[("region", "region")])
            )),
            _ => return Err(Error::Invalid(format!("unknown tool otto.{tool}"))),
        })
    };
    Some(call())
}

fn k8s_route(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    if !tool.starts_with("k8s_") {
        return None;
    }
    let call = || -> Result<SelfCall, Error> {
        Ok(match tool {
            // ---- Kubernetes console (§3) — `namespace` → `ns`; omitted ⇒ all (-A) ----
            "k8s_list_clusters" => SelfCall::get("/api/v1/k8s/clusters".into()),
            "k8s_get_resources" => {
                let extra = opt_query(args, &[("ns", "namespace"), ("label", "label"), ("q", "q")]);
                let mut path = format!(
                    "/api/v1/k8s/clusters/{}/resources?kind={}",
                    seg(&arg_str(args, "cluster_id")?),
                    seg(&arg_str(args, "kind")?)
                );
                if !extra.is_empty() {
                    path.push('&');
                    path.push_str(&extra);
                }
                SelfCall::get(path)
            }
            // `ns` is omitted for cluster-scoped kinds (nodes, namespaces); the
            // route requires it for namespaced ones and says so.
            "k8s_describe" => {
                let mut path = format!(
                    "/api/v1/k8s/clusters/{}/resource?kind={}&name={}",
                    seg(&arg_str(args, "cluster_id")?),
                    seg(&arg_str(args, "kind")?),
                    seg(&arg_str(args, "name")?)
                );
                if let Some(ns) = args
                    .get("namespace")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    path.push_str("&ns=");
                    push_seg(&mut path, ns);
                }
                SelfCall::get(path)
            }
            // text/plain route — `run_tool` wraps the body as `{text}`; `follow` is
            // deliberately never forwarded (a stream would hang the call).
            "k8s_logs" => SelfCall::get(format!(
                "/api/v1/k8s/clusters/{}/pods/{}/{}/logs?{}",
                seg(&arg_str(args, "cluster_id")?),
                seg(&arg_str(args, "namespace")?),
                seg(&arg_str(args, "pod")?),
                opt_query(
                    args,
                    &[
                        ("container", "container"),
                        ("tail", "tail"),
                        ("since", "since"),
                        ("previous", "previous"),
                        ("timestamps", "timestamps"),
                    ]
                )
            )),
            "k8s_top" => SelfCall::get(format!(
                "/api/v1/k8s/clusters/{}/metrics?{}",
                seg(&arg_str(args, "cluster_id")?),
                opt_query(args, &[("ns", "namespace")])
            )),
            "k8s_health" => SelfCall::get(format!(
                "/api/v1/k8s/clusters/{}/monitor/health?{}",
                seg(&arg_str(args, "cluster_id")?),
                opt_query(args, &[("window", "window")])
            )),
            "k8s_action" => SelfCall::post(
                format!(
                    "/api/v1/k8s/clusters/{}/actions",
                    seg(&arg_str(args, "cluster_id")?)
                ),
                json!({
                    "action": arg_str(args, "action")?,
                    "kind": arg_str(args, "kind")?,
                    "ns": arg_str(args, "namespace")?,
                    "name": arg_str(args, "name")?,
                    "params": args.get("params").cloned().unwrap_or(json!({})),
                }),
            ),
            "k8s_pod_actions_list" => SelfCall::get(format!(
                "/api/v1/k8s/clusters/{}/pod-actions?{}",
                seg(&arg_str(args, "cluster_id")?),
                opt_query(
                    args,
                    &[
                        ("namespace", "namespace"),
                        ("workload_kind", "workload_kind"),
                        ("workload", "workload")
                    ]
                )
            )),
            "k8s_pod_http" => {
                let mut body = json!({
                    "namespace": arg_str(args, "namespace")?,
                    "port": args
                        .get("port")
                        .and_then(u64_lenient)
                        .ok_or_else(|| Error::Invalid("missing argument 'port'".into()))?,
                    "method": arg_str(args, "method")?,
                    "path": arg_str(args, "path")?,
                });
                // Forwarded verbatim: the route owns validation and the prod
                // confirm_name guard.
                for k in [
                    "pod",
                    "workload",
                    "headers",
                    "body",
                    "timeout_ms",
                    "max_concurrency",
                    "confirm_name",
                ] {
                    if let Some(v) = args.get(k).filter(|v| !v.is_null()) {
                        body[k] = v.clone();
                    }
                }
                SelfCall::post(
                    format!(
                        "/api/v1/k8s/clusters/{}/pod-http",
                        seg(&arg_str(args, "cluster_id")?)
                    ),
                    body,
                )
            }
            _ => return Err(Error::Invalid(format!("unknown tool otto.{tool}"))),
        })
    };
    Some(call())
}

/// Tools whose route answers `text/plain` rather than JSON; [`run_tool`] wraps
/// the body as `{"text": …}` for them (today only the pod-logs route).
pub const TEXT_TOOLS: &[&str] = &[
    "k8s_logs",
    "get_personal_agent_report",
    "get_scheduled_task_report",
];
/// Cap on the text handed back for a [`TEXT_TOOLS`] call (keeps the tail —
/// the newest log lines). The route's own non-follow cap is 5 MiB.
pub const MAX_TEXT_CHARS: usize = 256 * 1024;

/// Resolve `(tool, args)` to a self-call and execute it as the user. Thin wrapper
/// over the pure [`route_for`] so the routing of every tool is unit-tested.
pub async fn run_tool(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    tool: &str,
    args: &Value,
) -> Result<Value, Error> {
    let call = route_for(tool, args)?;
    let url = format!("{base}{}", call.path);
    let empty = json!({});
    let body = call.body.as_ref().unwrap_or(&empty);
    if TEXT_TOOLS.contains(&tool) && call.method == Method::Get {
        return self_get_text(client, token, &url).await;
    }
    match call.method {
        Method::Get => self_get(client, token, &url).await,
        Method::Post => self_post(client, token, &url, body).await,
        Method::Put => self_put(client, token, &url, body).await,
        Method::Patch => self_patch(client, token, &url, body).await,
        Method::Delete => self_delete(client, token, &url).await,
    }
}

pub async fn self_get(client: &reqwest::Client, token: &str, url: &str) -> Result<Value, Error> {
    let resp = client
        .get(url)
        .bearer_auth(token)
        .header("X-Otto-Agent", "mcp-outward")
        .send()
        .await
        .map_err(|e| Error::Upstream(format!("self-call: {e}")))?;
    parse_self(resp).await
}
pub async fn self_post(
    client: &reqwest::Client,
    token: &str,
    url: &str,
    body: &Value,
) -> Result<Value, Error> {
    let resp = client
        .post(url)
        .bearer_auth(token)
        .header("X-Otto-Agent", "mcp-outward")
        .json(body)
        .send()
        .await
        .map_err(|e| Error::Upstream(format!("self-call: {e}")))?;
    parse_self(resp).await
}
pub async fn self_put(
    client: &reqwest::Client,
    token: &str,
    url: &str,
    body: &Value,
) -> Result<Value, Error> {
    let resp = client
        .put(url)
        .bearer_auth(token)
        .header("X-Otto-Agent", "mcp-outward")
        .json(body)
        .send()
        .await
        .map_err(|e| Error::Upstream(format!("self-call: {e}")))?;
    parse_self(resp).await
}
pub async fn self_patch(
    client: &reqwest::Client,
    token: &str,
    url: &str,
    body: &Value,
) -> Result<Value, Error> {
    let resp = client
        .patch(url)
        .bearer_auth(token)
        .header("X-Otto-Agent", "mcp-outward")
        .json(body)
        .send()
        .await
        .map_err(|e| Error::Upstream(format!("self-call: {e}")))?;
    parse_self(resp).await
}
pub async fn self_delete(client: &reqwest::Client, token: &str, url: &str) -> Result<Value, Error> {
    let resp = client
        .delete(url)
        .bearer_auth(token)
        .header("X-Otto-Agent", "mcp-outward")
        .send()
        .await
        .map_err(|e| Error::Upstream(format!("self-call: {e}")))?;
    parse_self(resp).await
}
/// Hard cap on a 2xx self-call response body (32 MiB) so a runaway endpoint
/// response can never exhaust daemon memory.
pub const MAX_SELF_OK_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Stream a 2xx self-call response body with a hard [`MAX_SELF_OK_BODY_BYTES`]
/// cap. Transport errors or oversized bodies return `Error::Upstream` (never an
/// empty string that would falsely parse as `{"ok": true}`).
pub async fn read_self_ok_body(
    mut response: reqwest::Response,
    status: reqwest::StatusCode,
) -> Result<String, Error> {
    if let Some(cl) = response.content_length() {
        if cl > MAX_SELF_OK_BODY_BYTES as u64 {
            return Err(Error::Upstream(format!(
                "{status}: self-call response exceeds {} MiB limit",
                MAX_SELF_OK_BODY_BYTES / (1024 * 1024)
            )));
        }
    }
    let initial = response
        .content_length()
        .map(|n| (n as usize).min(1024 * 1024))
        .unwrap_or(0);
    let mut bytes = Vec::with_capacity(initial);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| Error::Upstream(format!("{status}: reading the response failed: {e}")))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_SELF_OK_BODY_BYTES {
            return Err(Error::Upstream(format!(
                "{status}: self-call response exceeds {} MiB limit",
                MAX_SELF_OK_BODY_BYTES / (1024 * 1024)
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes)
        .map_err(|e| Error::Upstream(format!("{status}: non-UTF-8 response body: {e}")))
}

pub async fn parse_self(resp: reqwest::Response) -> Result<Value, Error> {
    let status = resp.status();
    if !status.is_success() {
        let text = read_self_error_body(resp).await;
        return Err(Error::Upstream(self_call_error(status, &text)));
    }
    // A body that broke off mid-read is NOT success: an empty 2xx reads as
    // `{"ok": true}`, so a reset during a mutating call told the agent it
    // had worked.
    let text = read_self_ok_body(resp, status).await?;
    Ok(parse_self_ok(&text))
}

/// Cap on a self-call error MESSAGE handed back to the agent. The message is
/// often the actionable part (a reference that did not resolve lists the
/// candidates, a validation error names the bad field), so it is kept whole up
/// to this bound — the old 400-char raw snippet cut candidate lists mid-row.
pub const MAX_ERROR_MESSAGE_CHARS: usize = 4000;
pub(super) const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

/// Read only the error preview even when the server streams a larger response.
pub async fn read_self_error_body(mut response: reqwest::Response) -> String {
    let mut bytes = Vec::new();
    while bytes.len() < MAX_ERROR_BODY_BYTES {
        let Ok(Some(chunk)) = response.chunk().await else {
            break;
        };
        let n = chunk.len().min(MAX_ERROR_BODY_BYTES - bytes.len());
        bytes.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The agent-facing text of a non-2xx self-call: `"<status>: <message>"`, the
/// `message` (or a module's `error`) of a JSON problem body when there is one
/// (≤ [`MAX_ERROR_MESSAGE_CHARS`]), else a short raw snippet so an HTML/huge
/// body never floods the transcript. Pure, so it is unit-tested.
pub fn self_call_error(status: reqwest::StatusCode, body: &str) -> String {
    if body.len() > MAX_ERROR_BODY_BYTES {
        return format!("{status}: {}", body.chars().take(400).collect::<String>());
    }
    let message = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        v.get("message")
            .or_else(|| v.get("error"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    match message {
        Some(m) => format!(
            "{status}: {}",
            m.chars().take(MAX_ERROR_MESSAGE_CHARS).collect::<String>()
        ),
        None => format!("{status}: {}", body.chars().take(400).collect::<String>()),
    }
}

/// A 2xx self-call body as JSON. An empty body (`204 No Content` — a Jira
/// transition, a delete) is `{"ok": true}`, not `null`, so the agent reads a
/// success as one.
pub fn parse_self_ok(body: &str) -> Value {
    if body.trim().is_empty() {
        return json!({ "ok": true });
    }
    serde_json::from_str(body).unwrap_or(Value::Null)
}
/// GET a `text/plain` route (pod logs) and wrap it as `{text, truncated}`,
/// keeping the newest [`MAX_TEXT_CHARS`] — `parse_self` would turn a non-JSON
/// body into `null`.
pub async fn self_get_text(
    client: &reqwest::Client,
    token: &str,
    url: &str,
) -> Result<Value, Error> {
    let resp = client
        .get(url)
        .bearer_auth(token)
        .header("X-Otto-Agent", "mcp-outward")
        .send()
        .await
        .map_err(|e| Error::Upstream(format!("self-call: {e}")))?;
    let status = resp.status();
    if !status.is_success() {
        let text = read_self_error_body(resp).await;
        return Err(Error::Upstream(self_call_error(status, &text)));
    }
    // As in `parse_self`: a 2xx whose body broke off mid-read is NOT "the pod
    // printed nothing" — an agent investigating an incident would trust it.
    // Bounded via `read_self_ok_body` so a runaway text response cannot OOM.
    let text = read_self_ok_body(resp, status).await?;
    let n = text.chars().count();
    let (text, truncated) = if n > MAX_TEXT_CHARS {
        let start = text
            .char_indices()
            .nth(n - MAX_TEXT_CHARS)
            .map(|(i, _)| i)
            .unwrap_or(text.len());
        (text[start..].to_string(), true)
    } else {
        (text, false)
    };
    Ok(json!({"text": text, "truncated": truncated}))
}

#[cfg(test)]
mod thread_alias_tests {
    use super::*;

    #[test]
    fn open_session_from_a_thread_becomes_a_linked_thread() {
        let args = json!({"workspace_id": "w", "provider": "codex", "prompt": "do x",
                          "cwd": "/elsewhere", "model": "gpt-5"});
        let (tool, a) = thread_alias("otto.open_session", &args, true).unwrap();
        assert_eq!(tool, "otto.thread_open");
        assert_eq!(
            a,
            json!({"provider": "codex", "prompt": "do x", "model": "gpt-5"})
        );
        // A terminal session still opens a terminal session.
        assert!(thread_alias("otto.open_session", &args, false).is_none());
        assert!(thread_alias("otto.list_sessions", &args, true).is_none());
        // The stdio spelling too.
        assert!(thread_alias("otto_open_session", &args, true).is_some());
    }

    #[test]
    fn seg_and_opt_query_parity_and_microbench() {
        fn legacy_seg(s: &str) -> String {
            if !s.is_empty() && s.bytes().all(|b| b == b'.') {
                return "%252E".repeat(s.len());
            }
            let mut out = String::with_capacity(s.len());
            for b in s.bytes() {
                match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        out.push(b as char)
                    }
                    _ => out.push_str(&format!("%{b:02X}")),
                }
            }
            out
        }
        fn legacy_opt_query(args: &Value, pairs: &[(&str, &str)]) -> String {
            let mut q = String::new();
            for (key, arg) in pairs {
                match args.get(arg) {
                    Some(Value::String(s)) if !s.is_empty() => {
                        q.push_str(&format!("&{key}={}", legacy_seg(s)))
                    }
                    Some(Value::Number(n)) => q.push_str(&format!("&{key}={n}")),
                    Some(Value::Bool(b)) => q.push_str(&format!("&{key}={b}")),
                    _ => {}
                }
            }
            q.trim_start_matches('&').to_string()
        }

        let args = json!({
            "query": "project = GS AND status in (\"In Progress\", \"Code Review\") AND summary ~ \"foo/bar?baz=1&x=2\"",
            "jql": "updated >= -7d ORDER BY priority DESC, created ASC",
            "project": "GS/Platform & Core",
            "limit": 100,
            "include_archived": true
        });
        let pairs = [
            ("q", "query"),
            ("jql", "jql"),
            ("project", "project"),
            ("limit", "limit"),
            ("archived", "include_archived"),
        ];
        assert_eq!(seg(".."), legacy_seg(".."));
        assert_eq!(seg("a/b c?d=1&e=2#f"), legacy_seg("a/b c?d=1&e=2#f"));
        assert_eq!(opt_query(&args, &pairs), legacy_opt_query(&args, &pairs));

        let iters = 20_000;
        let t0 = std::time::Instant::now();
        for _ in 0..iters {
            std::hint::black_box(legacy_opt_query(
                std::hint::black_box(&args),
                std::hint::black_box(&pairs),
            ));
        }
        let legacy_dur = t0.elapsed();

        let t1 = std::time::Instant::now();
        for _ in 0..iters {
            std::hint::black_box(opt_query(
                std::hint::black_box(&args),
                std::hint::black_box(&pairs),
            ));
        }
        let fast_dur = t1.elapsed();
        let speedup = legacy_dur.as_secs_f64() / fast_dur.as_secs_f64().max(1e-9);
        eprintln!(
            "BENCH opt_query+seg ({iters} iters): legacy={legacy_dur:?} fast={fast_dur:?} speedup={speedup:.2}x"
        );
    }
}
