//! Workflow preflight, in two classes (DR-028). **Save** problems make a
//! definition invalid (a broken structure, an unknown enum value, a file name
//! that leaves the run dir, a bad `continue_from`) — create, update and
//! import refuse them. **Run** problems are a draft's missing pieces (an empty
//! graph, a blank prompt or command) — the draft saves, Run and triggers
//! refuse it. **Warnings** never block.
use otto_core::workflows::{WorkflowGraph, WorkflowNode};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueClass {
    /// The definition is invalid: saving is refused.
    Save,
    /// The definition is a draft: it saves, running is refused.
    Run,
    /// Worth a look; never blocks.
    Warning,
}

#[derive(Debug, Serialize)]
pub struct Issue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<String>,
    pub field: String,
    pub message: String,
    pub class: IssueClass,
}

/// Every problem of `graph`, both classes and warnings.
pub fn validate(graph: &WorkflowGraph) -> Vec<Issue> {
    let mut issues = vec![];
    let mut push = |node_id: Option<&str>,
                    edge_id: Option<&str>,
                    field: &str,
                    message: String,
                    class: IssueClass| {
        issues.push(Issue {
            node_id: node_id.map(str::to_string),
            edge_id: edge_id.map(str::to_string),
            field: field.into(),
            message,
            class,
        })
    };
    if graph.nodes.len() > 512 || graph.edges.len() > 2048 {
        push(
            None,
            None,
            "graph",
            "A workflow can have at most 512 steps and 2,048 edges.".into(),
            IssueClass::Save,
        );
        return issues;
    }
    if graph.nodes.is_empty() {
        push(
            None,
            None,
            "nodes",
            "Add at least one step before running.".into(),
            IssueClass::Run,
        );
    }
    let mut ids = HashSet::new();
    for node in &graph.nodes {
        if node.id.trim().is_empty() || !ids.insert(node.id.clone()) {
            push(
                Some(&node.id),
                None,
                "id",
                "Step IDs must be nonempty and unique.".into(),
                IssueClass::Save,
            );
        }
        validate_node(node, &node.id, 0, &mut push);
    }
    let mut edge_ids = HashSet::new();
    let mut successors: Adjacency<'_> = HashMap::new();
    let mut indegree: HashMap<&str, usize> = ids.iter().map(|id| (id.as_str(), 0)).collect();
    for edge in &graph.edges {
        let problem = if edge.id.trim().is_empty() || !edge_ids.insert(&edge.id) {
            Some((
                "Edge IDs must be nonempty and unique.".to_string(),
                IssueClass::Save,
            ))
        } else if !ids.contains(&edge.source) || !ids.contains(&edge.target) {
            Some((
                "Reconnect or remove this edge: its source or target step is missing.".to_string(),
                IssueClass::Save,
            ))
        } else if let Some(condition) = &edge.condition {
            match otto_core::expr::referenced_paths(condition) {
                Err(e) => Some((format!("Invalid branch expression: {e}"), IssueClass::Run)),
                Ok(paths) => paths.iter().filter_map(|p| p.first()).find(|key| {
                    !matches!(key.as_str(), "output" | "input" | "node" | "run")
                }).map(|key| (
                    format!("Review this connection. Bare field “{key}” resolves to null. Use output.{key} for the source result or choose the intended input, node or run field."),
                    IssueClass::Warning,
                )),
            }
        } else {
            None
        };
        if let Some((message, class)) = problem {
            push(None, Some(&edge.id), "edge", message, class);
        }
        if ids.contains(&edge.source) {
            if let Some(degree) = indegree.get_mut(edge.target.as_str()) {
                *degree += 1;
                successors
                    .entry(&edge.source)
                    .or_default()
                    .push(&edge.target);
            }
        }
    }
    let mut queue: Vec<&str> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut visited = 0;
    while let Some(id) = queue.pop() {
        visited += 1;
        for &target in successors.get(id).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(target) {
                *degree = degree.saturating_sub(1);
                if *degree == 0 {
                    queue.push(target);
                }
            }
        }
    }
    let acyclic = visited >= ids.len();
    if !acyclic {
        for (id, degree) in indegree {
            if degree > 0 {
                push(
                    Some(id),
                    None,
                    "edges",
                    "This step belongs to or follows a cycle. Use a bounded Loop step instead."
                        .into(),
                    IssueClass::Save,
                );
            }
        }
    }
    if acyclic {
        graph_rules(graph, &successors, &mut push);
    }
    issues
}

type Push<'a> = dyn FnMut(Option<&str>, Option<&str>, &str, String, IssueClass) + 'a;

type Adjacency<'a> = HashMap<&'a str, Vec<&'a str>>;

fn reachable<'a>(start: &'a str, adjacency: &Adjacency<'a>) -> HashSet<&'a str> {
    let mut visited = HashSet::new();
    let mut work = vec![start];
    while let Some(id) = work.pop() {
        for &next in adjacency.get(id).into_iter().flatten() {
            if visited.insert(next) {
                work.push(next);
            }
        }
    }
    visited
}

/// Rules over the graph's shape: `continue_from`, the review a posting step
/// reads, and conditions on `run.repos` beside a repos writer.
fn graph_rules<'a>(graph: &'a WorkflowGraph, successors: &Adjacency<'a>, push: &mut Push<'_>) {
    let by_id: HashMap<&str, &WorkflowNode> =
        graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut predecessors: Adjacency<'_> = HashMap::new();
    for (&source, targets) in successors {
        for &target in targets {
            predecessors.entry(target).or_default().push(source);
        }
    }
    let mut continuers: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut upstream_cache: HashMap<&str, HashSet<&str>> = HashMap::new();
    for n in &graph.nodes {
        let continuing = str_param(&n.params, "continue_from");
        if continuing.is_none() && n.kind != "post_review_comments" {
            continue;
        }
        let up = reachable(&n.id, &predecessors);
        if let Some(from) = continuing {
            let message = match by_id.get(from).copied() {
                _ if n.kind != "agent_prompt" => Some("continue_from is only for Agent steps.".to_string()),
                Some(src) if !up.contains(from) || src.kind != "agent_prompt" => {
                    Some(format!("continue_from must name an earlier Agent step this one depends on; '{from}' is not."))
                }
                Some(src) if provider(src) != provider(n) => Some(format!(
                    "continue_from: '{from}' runs on another provider; a thread continues only on its own."
                )),
                None => Some(format!("continue_from names a step that does not exist: '{from}'.")),
                Some(_) => None,
            };
            match message {
                Some(m) => push(Some(&n.id), None, "continue_from", m, IssueClass::Save),
                None => continuers.entry(from).or_default().push(&n.id),
            }
        }
        if n.kind == "post_review_comments" {
            let review = match str_param(&n.params, "review_from") {
                Some(from) => {
                    up.contains(from) && by_id.get(from).is_some_and(|r| r.kind == "review_run")
                }
                None => up
                    .iter()
                    .any(|a| by_id.get(a).is_some_and(|r| r.kind == "review_run")),
            };
            if !review {
                push(
                    Some(&n.id),
                    None,
                    "review_from",
                    format!(
                        "{}: needs a Review Run step before it to post from.",
                        n.name
                    ),
                    IssueClass::Run,
                );
            }
            if let Some(from) =
                str_param(&n.params, "summary_intro_from").filter(|f| !up.contains(*f))
            {
                push(
                    Some(&n.id),
                    None,
                    "summary_intro_from",
                    format!("summary_intro_from must name an earlier step this one depends on; '{from}' is not."),
                    IssueClass::Run,
                );
            }
        }
        if continuing.is_some() {
            upstream_cache.insert(&n.id, up);
        }
    }
    for n in graph.nodes.iter().filter(|n| unattended_write(n)) {
        if !approval_on_every_path(&n.id, &predecessors, &by_id) {
            push(
                Some(&n.id),
                None,
                "allow_write",
                format!("{}: a Write SQL step needs a Human Approval before it on every path, or Allow writes on a dev/staging connection.", n.name),
                IssueClass::Run,
            );
        }
    }
    let mut downstream_cache: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (from, steps) in continuers {
        for (j, &b) in steps.iter().enumerate().skip(1) {
            let Some(up) = upstream_cache.get(b) else {
                continue;
            };
            let down = downstream_cache
                .entry(b)
                .or_insert_with(|| reachable(b, successors));
            if let Some(&a) = steps[..j]
                .iter()
                .find(|&&a| !up.contains(a) && !down.contains(a))
            {
                push(
                    Some(b),
                    None,
                    "continue_from",
                    format!("'{a}' and '{b}' both continue '{from}' and can run at the same time; a thread takes one turn at a time."),
                    IssueClass::Save,
                );
            }
        }
    }
    // A condition reads run.repos when its source settles: a step that
    // rewrites repos.json must not run beside it (engine.md §3.3, DR-013).
    let writers: Vec<&WorkflowNode> = graph.nodes.iter().filter(|n| writes_repos(n)).collect();
    if writers.is_empty() {
        return;
    }
    let mut readers: Vec<(&str, Option<&str>)> = graph
        .edges
        .iter()
        .filter(|e| e.condition.as_deref().is_some_and(reads_run_refs))
        .map(|e| (e.source.as_str(), Some(e.id.as_str())))
        .collect();
    readers.extend(
        graph
            .nodes
            .iter()
            .filter(|n| {
                n.kind == "condition" && str_param(&n.params, "expr").is_some_and(reads_run_refs)
            })
            .map(|n| (n.id.as_str(), None)),
    );
    readers.sort_unstable();
    let mut last_reader = None;
    let mut related = HashSet::new();
    for (reader, edge) in readers {
        if last_reader != Some(reader) {
            related = upstream_cache
                .remove(reader)
                .unwrap_or_else(|| reachable(reader, &predecessors));
            if let Some(down) = downstream_cache.remove(reader) {
                related.extend(down);
            } else {
                related.extend(reachable(reader, successors));
            }
            last_reader = Some(reader);
        }
        for w in &writers {
            if w.id != reader && !related.contains(w.id.as_str()) {
                push(
                    Some(reader),
                    edge,
                    "condition",
                    format!(
                        "This condition reads run.repos / run.prs while '{}' may rewrite repos.json beside it; make one depend on the other so the result does not depend on timing.",
                        w.name
                    ),
                    IssueClass::Warning,
                );
            }
        }
    }
}

fn reads_run_refs(expr: &str) -> bool {
    expr.contains("run.repos") || expr.contains("run.prs")
}

/// Zero-alloc ASCII case-insensitive substring check (`needle` must be lowercase ASCII).
fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool {
    let hay = haystack.as_bytes();
    if needle.is_empty() {
        return true;
    }
    if hay.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let rest = &needle[1..];
    let limit = hay.len() - needle.len();
    for i in 0..=limit {
        if (hay[i] | 0x20) == first
            && hay[i + 1..i + needle.len()]
                .iter()
                .zip(rest)
                .all(|(&h, &n)| (h | 0x20) == n || (!n.is_ascii_lowercase() && h == n))
        {
            return true;
        }
    }
    false
}

/// A step that rewrites `repos.json`: `git_checkout`, or an agent whose
/// prompt says it rewrites or updates the file.
fn writes_repos(n: &WorkflowNode) -> bool {
    n.kind == "git_checkout"
        || n.kind == "agent_prompt"
            && str_param(&n.params, "prompt").is_some_and(|p| {
                contains_ascii_ci(p, b"repos.json")
                    && (contains_ascii_ci(p, b"write") || contains_ascii_ci(p, b"update"))
            })
}

fn provider(n: &WorkflowNode) -> &str {
    str_param(&n.params, "provider").unwrap_or("")
}

fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Allowed values of the new enum params (absent = the default).
const ENUMS: &[(&str, &str, &[&str])] = &[
    ("git_checkout", "mode", &["pr", "branch"]),
    ("script", "foreach", &["none", "repos"]),
    ("script", "cwd", &["worktree", "context"]),
    ("post_review_comments", "info", &["combined", "skip"]),
    ("manual_trigger", "chat_updates", &["live", "per_step"]),
    ("manual_trigger", "lane", &["normal", "long"]),
    ("review_run", "scope_assessment", &["configured"]),
];

/// Kinds that run an agent: `timeout_s` 60–36,000 s.
const AGENT_KINDS: &[&str] = &["agent_prompt", "prepare_context", "review_run", "canvas"];

/// The name is also a key in `steps` and `_steps` expression contexts.
pub fn loop_step_name(value: &Value, index: usize) -> String {
    value
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("step{index}"))
}

pub fn loop_steps(params: &Value) -> otto_core::Result<&[Value]> {
    let steps = params
        .get("steps")
        .and_then(Value::as_array)
        .filter(|steps| !steps.is_empty())
        .ok_or_else(|| {
            otto_core::Error::Invalid("Add at least one inner step to the loop.".into())
        })?;
    let mut names = std::collections::HashSet::new();
    for (index, step) in steps.iter().enumerate() {
        let name = loop_step_name(step, index);
        if !names.insert(name.clone()) {
            return Err(otto_core::Error::Invalid(format!(
                "Loop step names must be unique: {name}"
            )));
        }
        if step.get("kind").and_then(Value::as_str) == Some("loop") {
            return Err(otto_core::Error::Invalid(
                "Nested loops are not supported.".into(),
            ));
        }
    }
    Ok(steps)
}

pub fn duplicate_loop_slugs(steps: &[Value]) -> std::collections::HashSet<usize> {
    let mut first = std::collections::HashMap::new();
    let mut duplicates = std::collections::HashSet::new();
    for (index, step) in steps.iter().enumerate() {
        let slug = crate::context::slug(&loop_step_name(step, index));
        if let Some(other) = first.insert(slug, index) {
            duplicates.extend([other, index]);
        }
    }
    duplicates
}

fn validate_node(node: &WorkflowNode, root_id: &str, depth: usize, push: &mut Push<'_>) {
    let mut issue = |field: &str, message: String, class: IssueClass| {
        push(Some(root_id), None, field, message, class)
    };
    if !crate::catalog::is_known_kind(&node.kind) {
        issue(
            "kind",
            format!("Unsupported step kind '{}'.", node.kind),
            IssueClass::Save,
        );
    }
    let p = &node.params;
    if let Err(message) = crate::step_util::thread_access(p) {
        issue("access_mode", message.to_string(), IssueClass::Save);
    }
    let required: &[&str] = match node.kind.as_str() {
        "api_run" if str_param(p, "request_id").is_some() => &[],
        "http_request" | "api_run" => &["url"],
        "db_query" | "db_execute" => &["connection_id", "statement"],
        "broker_peek" => &["cluster_id", "topic"],
        "script" => &["command"],
        _ => &[],
    };
    if node.kind == "api_run" {
        if let Some(mode) = p.get("body_mode") {
            if !matches!(
                mode.as_str(),
                Some("none" | "json" | "raw" | "form" | "multipart" | "graphql")
            ) {
                issue(
                    "body_mode",
                    "Choose a supported HTTP body mode.".into(),
                    IssueClass::Run,
                );
            }
        }
        if let Some(bindings) = p.get("path_bindings") {
            if !bindings.as_object().is_some_and(|map| {
                map.values()
                    .all(|v| v.as_str().is_some_and(crate::bindings::is_reference))
            }) {
                issue(
                    "path_bindings",
                    "Map each path parameter to a run input or an earlier step.".into(),
                    IssueClass::Run,
                );
            }
        }
    }
    for key in required {
        if str_param(p, key).is_none() {
            issue(
                key,
                format!("{}: set {key} before running.", node.name),
                IssueClass::Run,
            );
        }
    }
    for (kind, key, allowed) in ENUMS {
        if node.kind != *kind {
            continue;
        }
        if let Some(v) = p.get(*key).filter(|v| !v.is_null()) {
            if !v.as_str().is_some_and(|s| allowed.contains(&s)) {
                issue(
                    key,
                    format!(
                        "{}: {key} must be one of {}.",
                        node.name,
                        allowed.join(", ")
                    ),
                    IssueClass::Save,
                );
            }
        }
    }
    let range = if node.kind == "script" {
        Some(10..=7_200)
    } else {
        AGENT_KINDS
            .contains(&node.kind.as_str())
            .then_some(60..=36_000)
    };
    if let Some(range) = range {
        match p.get("timeout_s").filter(|v| !v.is_null()) {
            Some(v) if !v.as_u64().is_some_and(|s| range.contains(&s)) => issue(
                "timeout_s",
                format!(
                    "{}: timeout_s must be {} to {} seconds.",
                    node.name,
                    range.start(),
                    range.end()
                ),
                IssueClass::Save,
            ),
            None if node.kind == "script" => issue(
                "timeout_s",
                format!("{}: set timeout_s before running.", node.name),
                IssueClass::Run,
            ),
            _ => {}
        }
    }
    // Context-file names from a definition stay inside the run dir (DR-002).
    let mut names: Vec<(&str, &Value)> = vec![];
    if node.kind == "script" {
        // Optional: cleared (null or "") is no output file, as `script_run` reads it.
        let set = |v: &&Value| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty());
        names.extend(p.get("output_file").filter(set).map(|v| ("output_file", v)));
    }
    if node.kind == "post_review_comments" {
        if let Some(files) = p.get("summary_files").and_then(Value::as_array) {
            names.extend(files.iter().map(|v| ("summary_files", v)));
        }
    }
    for (key, v) in names {
        if !v.as_str().is_some_and(crate::context::is_bare_name) {
            issue(
                key,
                format!(
                    "{}: {key} must be a file name in the run's context folder (no path, no '..').",
                    node.name
                ),
                IssueClass::Save,
            );
        }
    }
    if node.kind == "check" {
        validate_criteria(node, &mut issue);
    }
    if matches!(node.kind.as_str(), "db_query" | "db_execute") {
        validate_db_step(node, &mut issue);
    }
    let expression_key = match node.kind.as_str() {
        "condition" => Some("expr"),
        "loop" => Some("until"),
        _ => None,
    };
    if let Some(key) = expression_key {
        if let Some(source) = str_param(p, key) {
            if let Err(error) = otto_core::expr::validate(source) {
                issue(
                    key,
                    format!("Invalid {key} expression: {error}"),
                    IssueClass::Run,
                );
            }
        }
    }
    if node.kind == "loop" {
        if depth >= 1 {
            issue(
                "steps",
                "Nested loops are not supported; place this loop beside its parent.".into(),
                IssueClass::Save,
            );
            return;
        }
        let Some(steps) = p
            .get("steps")
            .and_then(Value::as_array)
            .filter(|s| !s.is_empty())
        else {
            issue(
                "steps",
                "Add at least one inner step to the loop.".into(),
                IssueClass::Run,
            );
            return;
        };
        for (index, value) in steps.iter().enumerate() {
            let mut value = value.clone();
            if let Some(object) = value.as_object_mut() {
                object.insert("id".into(), Value::String(format!("{}#{index}", node.id)));
            }
            match serde_json::from_value::<WorkflowNode>(value) {
                Ok(inner) => validate_node(&inner, root_id, depth + 1, push),
                Err(error) => push(
                    Some(root_id),
                    None,
                    "steps",
                    format!("Inner step {} is invalid: {error}", index + 1),
                    IssueClass::Save,
                ),
            }
        }
    }
}

/// A DB step's own params (C-506, C-509): statement text is never templated,
/// `binds` are literals or `{"expr": …}`, `allow_write` names who allowed it.
fn validate_db_step(node: &WorkflowNode, issue: &mut impl FnMut(&str, String, IssueClass)) {
    let p = &node.params;
    if str_param(p, "statement").is_some_and(|s| s.contains("{{")) {
        issue(
            "statement",
            format!("{}: statement text is not templated; put the value in binds and write :name in the statement.", node.name),
            IssueClass::Run,
        );
    }
    if let Some(binds) = p.get("binds").filter(|b| !b.is_null()) {
        let bad = binds.as_object().map_or(
            Some("binds must be an object of name → value".to_string()),
            |m| {
                m.iter().find_map(|(name, v)| match v {
                    Value::Array(_) => Some(format!("bind '{name}' must be a single value")),
                    Value::Object(o) => match o.get("expr").and_then(Value::as_str) {
                        Some(e) => otto_core::expr::validate(e)
                            .err()
                            .map(|e| format!("bind '{name}': invalid expression: {e}")),
                        None => Some(format!("bind '{name}' must be a value or {{\"expr\": …}}")),
                    },
                    _ => None,
                })
            },
        );
        if let Some(m) = bad {
            issue("binds", format!("{}: {m}", node.name), IssueClass::Save);
        }
    }
    if p.get("allow_write")
        .is_some_and(|v| !v.is_null() && !allows_write(p))
    {
        issue(
            "allow_write",
            format!(
                "{}: allow_write must name who allowed it (by) and when (at).",
                node.name
            ),
            IssueClass::Save,
        );
    }
}

/// `allow_write` set through the confirm sheet (or by the db_query migration).
fn allows_write(params: &Value) -> bool {
    let a = params.get("allow_write").unwrap_or(&Value::Null);
    str_param(a, "by").is_some() && str_param(a, "at").is_some()
}

/// A Write SQL step (top level or inside a loop) that runs unattended: no
/// `allow_write`, so a Human Approval must precede it on every path.
fn unattended_write(n: &WorkflowNode) -> bool {
    let bare = |kind: Option<&str>, p: &Value| kind == Some("db_execute") && !allows_write(p);
    bare(Some(&n.kind), &n.params)
        || n.kind == "loop"
            && n.params
                .get("steps")
                .and_then(Value::as_array)
                .is_some_and(|steps| {
                    steps
                        .iter()
                        .any(|s| bare(s.get("kind").and_then(Value::as_str), &s["params"]))
                })
}

/// True when every path from a start step to `id` passes a Human Approval.
fn approval_on_every_path(
    id: &str,
    predecessors: &Adjacency<'_>,
    by_id: &HashMap<&str, &WorkflowNode>,
) -> bool {
    let mut work = vec![id];
    let mut seen = HashSet::new();
    while let Some(cur) = work.pop() {
        let preds = predecessors.get(cur).map(Vec::as_slice).unwrap_or_default();
        if preds.is_empty() {
            return false;
        }
        for &p in preds {
            if by_id.get(p).is_some_and(|n| n.kind != "human_approval") && seen.insert(p) {
                work.push(p);
            }
        }
    }
    true
}

/// A `check` node's criteria (goal.md §2.1): duplicate ids, unknown verify
/// kinds and unparsable rules are invalid; no criteria, blank text or a blank
/// command are a draft's missing pieces.
fn validate_criteria(node: &WorkflowNode, issue: &mut impl FnMut(&str, String, IssueClass)) {
    let criteria = node
        .params
        .get("criteria")
        .and_then(Value::as_array)
        .filter(|c| !c.is_empty());
    let Some(criteria) = criteria else {
        issue(
            "criteria",
            format!("{}: add at least one criterion before running.", node.name),
            IssueClass::Run,
        );
        return;
    };
    let mut seen = HashSet::new();
    for c in criteria {
        let id = str_param(c, "id").unwrap_or("");
        // The id names the criterion's log file (`stepN-….<id>.log`).
        if !crate::context::is_bare_name(id) {
            issue(
                "criteria",
                format!(
                    "{}: criterion ids must be a plain name ('{id}').",
                    node.name
                ),
                IssueClass::Save,
            );
        }
        if !seen.insert(id) {
            issue(
                "criteria",
                format!("{}: criterion ids must be unique ('{id}').", node.name),
                IssueClass::Save,
            );
        }
        let verify = str_param(c, "verify").unwrap_or("");
        if !["command", "agent", "human", "expr"].contains(&verify) {
            issue(
                "criteria",
                format!(
                    "{}: criterion '{id}' has an unknown check '{verify}'.",
                    node.name
                ),
                IssueClass::Save,
            );
        }
        if str_param(c, "text").is_none() {
            issue(
                "criteria",
                format!("{}: criterion '{id}' needs its text.", node.name),
                IssueClass::Run,
            );
        }
        if verify == "command" && str_param(c, "command").is_none() {
            issue(
                "criteria",
                format!("{}: criterion '{id}' needs its command.", node.name),
                IssueClass::Run,
            );
        }
        if verify == "expr" && str_param(c, "expr").is_none() {
            issue(
                "criteria",
                format!("{}: criterion '{id}' needs its rule.", node.name),
                IssueClass::Run,
            );
        }
        if let Some(expr) = str_param(c, "expr").filter(|_| verify == "expr") {
            if let Err(e) = otto_core::expr::validate(expr) {
                issue(
                    "criteria",
                    format!("{}: criterion '{id}': invalid rule: {e}", node.name),
                    IssueClass::Save,
                );
            }
        }
    }
}

/// The run gate: refuse a graph with any Save or Run problem.
pub fn ensure_valid(graph: &WorkflowGraph) -> otto_core::Result<()> {
    refuse(graph, |c| c != IssueClass::Warning)
}

/// The engine's settings (engine.md §10.1): a value outside its range is
/// refused by `PUT /settings` instead of being read as the default.
pub fn engine_setting(key: &str, v: &serde_json::Value) -> Result<(), String> {
    let int_in = |lo: u64, hi: u64| v.as_u64().is_some_and(|n| (lo..=hi).contains(&n));
    let ok = match key {
        "wf_step_runner" => matches!(v.as_str(), Some("threads" | "pty")),
        "wf_max_parallel_steps" => int_in(
            *crate::schedule::MAX_PARALLEL_STEPS_RANGE.start() as u64,
            *crate::schedule::MAX_PARALLEL_STEPS_RANGE.end() as u64,
        ),
        otto_core::agent_runtime::THREAD_MAX_LINKED_OPEN_SETTING => int_in(
            *otto_core::agent_runtime::MAX_LINKED_OPEN_RANGE.start() as u64,
            *otto_core::agent_runtime::MAX_LINKED_OPEN_RANGE.end() as u64,
        ),
        otto_core::agent_runtime::THREAD_MAX_AGENT_HOPS_SETTING => int_in(
            *otto_core::agent_runtime::MAX_AGENT_HOPS_RANGE.start() as u64,
            *otto_core::agent_runtime::MAX_AGENT_HOPS_RANGE.end() as u64,
        ),
        "workflow_thread_retention_success_hours" | "workflow_thread_retention_failed_hours" => {
            int_in(0, 24 * 365)
        }
        _ => true,
    };
    match ok || v.is_null() {
        true => Ok(()),
        false => Err(format!("{key}: invalid value {v}")),
    }
}

/// The save gate (create, update, import): refuse only Save problems, so a
/// blank new workflow or a half-configured step saves (DR-028).
pub fn ensure_savable(graph: &WorkflowGraph) -> otto_core::Result<()> {
    refuse(graph, |c| c == IssueClass::Save)
}

fn refuse(graph: &WorkflowGraph, blocks: impl Fn(IssueClass) -> bool) -> otto_core::Result<()> {
    let issues: Vec<Issue> = validate(graph)
        .into_iter()
        .filter(|i| blocks(i.class))
        .collect();
    if issues.is_empty() {
        return Ok(());
    }
    Err(otto_core::Error::Invalid(
        issues
            .iter()
            .map(|i| {
                format!(
                    "{}: {}",
                    i.node_id
                        .as_deref()
                        .or(i.edge_id.as_deref())
                        .unwrap_or("graph"),
                    i.message
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    ))
}

#[cfg(test)]
mod tests;
