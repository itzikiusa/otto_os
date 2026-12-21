//! Pure graph helpers of the workflow engine: run order, the per-node
//! decision from incoming edges, input assembly and edge conditions.
//! Moved from otto-server's `workflow_engine.rs` (topo order, edge views,
//! `decide_node`, `assemble_input`, `eval_outgoing`) and `run/state.rs`
//! (`reconstruct_branches`); the parallel scheduler (`crate::schedule`) and
//! the engine share them.

use std::collections::{HashMap, HashSet};

use otto_core::workflows::{NodeRunState, NodeStatus, WorkflowEdge, WorkflowGraph, WorkflowNode};
use serde_json::{json, Value};

use crate::context::RepoEntry;
use crate::run_refs::RunPr;

/// Kahn topological sort with a FIFO queue, seeded with the in-degree-0
/// nodes in graph order, successors pushed in edge order. This order is the
/// run order: it decides step numbers, so it never changes. Errors on a cycle.
pub fn topo_order(graph: &WorkflowGraph) -> Result<Vec<String>, String> {
    let mut indeg: HashMap<&str, usize> = HashMap::new();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for n in &graph.nodes {
        if indeg.insert(n.id.as_str(), 0).is_some() {
            return Err(format!("workflow graph has duplicate node id: {}", n.id));
        }
        adj.entry(&n.id).or_default();
    }
    for e in &graph.edges {
        if !indeg.contains_key(e.target.as_str()) || !indeg.contains_key(e.source.as_str()) {
            continue; // dangling edge — ignore
        }
        *indeg.entry(&e.target).or_insert(0) += 1;
        adj.entry(&e.source).or_default().push(&e.target);
    }
    let mut queue: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|n| indeg.get(n.id.as_str()).copied().unwrap_or(0) == 0)
        .map(|n| n.id.as_str())
        .collect();
    let mut i = 0;
    while i < queue.len() {
        let id = queue[i];
        i += 1;
        if let Some(neighbors) = adj.get(id) {
            for &s in neighbors {
                if let Some(d) = indeg.get_mut(s) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        queue.push(s);
                    }
                }
            }
        }
    }
    if queue.len() != graph.nodes.len() {
        return Err("workflow graph has a cycle".into());
    }
    Ok(queue.into_iter().map(str::to_string).collect())
}

/// `start` plus every node reachable from it via edges.
pub fn descendants_inclusive(graph: &WorkflowGraph, start: &str) -> HashSet<String> {
    reachable(graph, start, |e| (&e.source, &e.target))
}

/// Every node `node` is reachable from (its transitive predecessors), not
/// `node` itself. The step files a step is told to read are its settled
/// ancestors' (engine.md §5.2).
pub fn ancestors(graph: &WorkflowGraph, node: &str) -> HashSet<String> {
    let mut set = reachable(graph, node, |e| (&e.target, &e.source));
    set.remove(node);
    set
}

/// Reverse adjacency for a scheduler walking the same graph repeatedly.
pub struct AncestorIndex {
    incoming: Vec<Vec<usize>>,
}

impl AncestorIndex {
    pub fn new(graph: &WorkflowGraph) -> Self {
        let by_id: HashMap<_, _> = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.as_str(), index))
            .collect();
        let mut incoming = vec![Vec::new(); graph.nodes.len()];
        for edge in &graph.edges {
            if let (Some(&source), Some(&target)) = (
                by_id.get(edge.source.as_str()),
                by_id.get(edge.target.as_str()),
            ) {
                incoming[target].push(source);
            }
        }
        Self { incoming }
    }

    pub fn of(&self, node: usize) -> HashSet<usize> {
        let mut stack = self.incoming[node].clone();
        let mut visited = HashSet::new();
        while let Some(index) = stack.pop() {
            if visited.insert(index) {
                stack.extend(&self.incoming[index]);
            }
        }
        visited
    }
}

fn reachable(
    graph: &WorkflowGraph,
    start: &str,
    dir: impl Fn(&WorkflowEdge) -> (&String, &String),
) -> HashSet<String> {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in &graph.edges {
        let (from, to) = dir(e);
        adj.entry(from).or_default().push(to);
    }
    let mut set = HashSet::new();
    let mut stack = vec![start];
    while let Some(n) = stack.pop() {
        if set.insert(n.to_string()) {
            stack.extend(adj.get(n).into_iter().flatten().copied());
        }
    }
    set
}

/// Edges entering `node_id` (in graph order).
pub fn incoming_edges<'a>(graph: &'a WorkflowGraph, node_id: &str) -> Vec<&'a WorkflowEdge> {
    graph.edges.iter().filter(|e| e.target == node_id).collect()
}

/// Edges leaving `node_id` (in graph order).
pub fn outgoing_edges<'a>(graph: &'a WorkflowGraph, node_id: &str) -> Vec<&'a WorkflowEdge> {
    graph.edges.iter().filter(|e| e.source == node_id).collect()
}

/// Whether an incoming edge from `source` constrains control flow: its
/// source is in the run scope, or it already ran in the prior run. A
/// start-from-here run leaves ancestors out of scope; their edges neither
/// poison nor branch-skip the entry node, which falls back to the run input.
pub fn dependency_is_relevant(
    source: &str,
    run_set: Option<&HashSet<String>>,
    prior: Option<&[NodeRunState]>,
) -> bool {
    run_set.is_none_or(|set| set.contains(source))
        || prior.is_some_and(|nodes| {
            nodes
                .iter()
                .any(|node| node.node_id == source && node.status != NodeStatus::Pending)
        })
}

/// A reduced view of one in-scope incoming edge, for the branching decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeView {
    pub source: String,
    /// The source node errored (or was poisoned).
    pub errored: bool,
    /// The source produced an output (ran successfully, or a chat skip's marker).
    pub has_output: bool,
    /// This edge's condition is satisfied (true / absent).
    pub edge_active: bool,
}

/// The views of `node_id`'s relevant incoming edges, from what the run knows.
pub fn edge_views(
    graph: &WorkflowGraph,
    node_id: &str,
    relevant: impl Fn(&str) -> bool,
    errored: &HashSet<String>,
    has_output: impl Fn(&str) -> bool,
    inactive_edges: &HashSet<String>,
) -> Vec<EdgeView> {
    incoming_edges(graph, node_id)
        .into_iter()
        .filter(|e| relevant(&e.source))
        .map(|e| EdgeView {
            source: e.source.clone(),
            errored: errored.contains(&e.source),
            has_output: has_output(&e.source),
            edge_active: !inactive_edges.contains(&e.id),
        })
        .collect()
}

/// The control-flow decision for a node, derived purely from its incoming edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeDecision {
    /// Run, assembling input from these satisfied source ids.
    Run(Vec<String>),
    /// Skip + propagate failure: an active-path predecessor errored.
    ErrorSkip,
    /// Skip without failure: the node has in-scope predecessors but no satisfied
    /// edge (every branch into it was pruned, or upstream was branch-skipped).
    BranchSkip,
}

/// Decide whether a node runs.
///
/// - An errored in-scope predecessor poisons the node (ErrorSkip).
/// - Otherwise, "satisfied" sources are those that produced output via an active
///   edge; if there are in-scope incoming edges but none satisfied, the node is
///   BranchSkip; else Run with the satisfied sources (empty ⇒ an entry node that
///   falls back to the run input).
pub fn decide_node(views: &[EdgeView]) -> NodeDecision {
    if views.iter().any(|v| v.errored) {
        return NodeDecision::ErrorSkip;
    }
    let satisfied: Vec<String> = views
        .iter()
        .filter(|v| v.has_output && v.edge_active)
        .map(|v| v.source.clone())
        .collect();
    if !views.is_empty() && satisfied.is_empty() {
        return NodeDecision::BranchSkip;
    }
    NodeDecision::Run(satisfied)
}

/// Build a node's input from its predecessors' outputs: the lone predecessor's
/// output when there's exactly one, an object keyed by source id when several,
/// or the run input for source nodes.
///
/// Only predecessors that actually produced an output count. When a node is the
/// entry point of a start-from-here run, its predecessors were skipped (no
/// output), so it falls back to the run `input`.
pub fn assemble_input(
    upstream: &[String],
    outputs: &HashMap<String, Value>,
    run_input: &Value,
) -> Value {
    let present: Vec<&String> = upstream
        .iter()
        .filter(|p| outputs.contains_key(*p))
        .collect();
    match present.len() {
        0 => run_input.clone(),
        1 => outputs.get(present[0]).cloned().unwrap_or(Value::Null),
        _ => Value::Object(
            present
                .into_iter()
                .map(|p| (p.clone(), outputs.get(p).cloned().unwrap_or(Value::Null)))
                .collect(),
        ),
    }
}

/// The `run` object conditions see: the run input, the current `repos.json`
/// registry and the run's PRs (`prs.json`). `len(run.repos) > 1` is "more
/// than one repo". Read when the condition is evaluated (its source settles),
/// so a repos writer must not run beside a node whose condition reads it
/// (validation warns, engine.md §3.3).
pub fn run_data(input: &Value, repos: &[RepoEntry], prs: &[RunPr]) -> Value {
    json!({ "input": input, "repos": repos, "prs": prs })
}

/// What a `condition` node's `expr` is evaluated against (DR-005): its
/// input at the root, as always (`passed == true` keeps working), plus a
/// `run` key with [`run_data`] — unless the input already has its own
/// `run` key, which then stays. A non-object input is used as it is.
pub fn condition_root(input: &Value, run: &Value) -> Value {
    let mut root = input.clone();
    if let Some(obj) = root.as_object_mut() {
        obj.entry("run").or_insert_with(|| run.clone());
    }
    root
}

/// Evaluate the conditions on a node's outgoing edges against its output.
/// Returns `(inactive_edge_ids, log_lines)`. The context is `{output, input,
/// node, run}` with `run` from [`run_data`]. An edge with no condition is
/// active except on an explicitly routed rejection. A failed evaluation is
/// *not taken* (and logged).
pub fn eval_outgoing(
    graph: &WorkflowGraph,
    node: &WorkflowNode,
    output: &Value,
    node_input: &Value,
    run: &Value,
) -> (Vec<String>, Vec<String>) {
    let cond_edges: Vec<&WorkflowEdge> = graph
        .edges
        .iter()
        .filter(|e| e.source == node.id && needs_decision(node, e))
        .collect();
    if cond_edges.is_empty() {
        return (Vec::new(), Vec::new());
    }
    eval_outgoing_edges(&cond_edges, node, output, node_input, run)
}

fn routes_rejection(node: &WorkflowNode) -> bool {
    node.kind == "human_approval" && node.params.get("route_rejection") == Some(&Value::Bool(true))
}

fn needs_decision(node: &WorkflowNode, edge: &WorkflowEdge) -> bool {
    edge.condition.is_some() || routes_rejection(node)
}

/// Keep arbitrary values out of the log. Show only booleans and bounded,
/// known status fields. Never resolve dynamic indices into key names.
/// These are *references*, including any skipped by short-circuit evaluation.
fn edge_fields(cond: &str, ctx: &Value, kind: &str) -> String {
    let Ok(paths) = otto_core::expr::referenced_paths(cond) else {
        return String::new();
    };
    let mut fields = Vec::new();
    for path in paths {
        if fields.len() == 4 {
            break;
        }
        let name = path.join(".");
        if name.len() > 100 || name.chars().any(char::is_control) {
            continue;
        }
        let mut current = Some(ctx);
        for key in &path {
            current = current.and_then(|v| match v {
                Value::Array(a) => a.get(key.parse::<usize>().ok()?),
                _ => v.get(key),
            });
        }
        let status;
        let description = match current {
            _ if path.iter().any(|part| part == "[*]") => "dynamic index",
            None => "missing",
            Some(Value::Null) => "null",
            Some(Value::Bool(true)) => "true",
            Some(Value::Bool(false)) => "false",
            Some(Value::String(s))
                if kind == "check"
                    && name == "output.verdict"
                    && matches!(s.as_str(), "achieved" | "continue" | "blocked") =>
            {
                s
            }
            Some(Value::String(s))
                if kind == "review_run"
                    && name == "output.outcome"
                    && matches!(s.as_str(), "passed" | "failed" | "pending" | "incomplete") =>
            {
                s
            }
            Some(Value::Number(n))
                if matches!(
                    (kind, name.as_str(), n.as_u64()),
                    ("api_run" | "http_request", "output.status", Some(100..=599))
                        | ("script", "output.exit_code", Some(0..=255))
                        | ("review_run", "output.score", Some(0..=100))
                ) =>
            {
                status = n.to_string();
                &status
            }
            Some(Value::String(s)) if s.is_empty() => "empty text",
            Some(Value::String(_)) => "text",
            Some(Value::Number(_)) => "number",
            Some(Value::Array(_)) => "array",
            Some(Value::Object(_)) => "object",
        };
        let entry = format!("{name} is {description}");
        if !fields.contains(&entry) {
            fields.push(entry);
        }
    }
    if fields.is_empty() {
        String::new()
    } else {
        format!(" · {}", fields.join(", "))
    }
}

fn eval_outgoing_edges(
    cond_edges: &[&WorkflowEdge],
    node: &WorkflowNode,
    output: &Value,
    node_input: &Value,
    run: &Value,
) -> (Vec<String>, Vec<String>) {
    let mut inactive = Vec::new();
    let mut logs = Vec::new();
    let ctx = json!({
        "output": output,
        "input": node_input,
        "node": { "id": node.id, "kind": node.kind, "name": node.name },
        "run": run,
    });
    let partial = crate::http::contains_partial(&ctx);
    for e in cond_edges {
        if routes_rejection(node) && output.get("approved") != Some(&Value::Bool(true)) {
            let rejected = output.get("approved") == Some(&Value::Bool(false));
            if !rejected || !crate::approval::denial_condition(e.condition.as_deref()) {
                inactive.push(e.id.clone());
                let reason = if rejected {
                    "approval denied"
                } else {
                    "missing approval decision"
                };
                logs.push(format!("edge → {} not taken ({reason})", e.target));
            }
            continue;
        }
        let Some(cond) = &e.condition else { continue };
        if partial && crate::http::partial_body_read(cond, &ctx) {
            inactive.push(e.id.clone());
            logs.push(format!(
                "Inconclusive · response body incomplete. Held edge to {} ({cond})",
                e.target
            ));
            continue;
        }
        let result = otto_core::expr::eval(cond, &ctx);
        // Standard condition nodes already store an unambiguous boolean.
        let binary = matches!(
            cond.as_str(),
            "output.result == true" | "output.result == false"
        ) && output.get("result").is_some_and(Value::is_boolean);
        if result.as_ref().is_ok_and(otto_core::expr::truthy) {
            if !binary {
                logs.push(format!("edge → {} matched [{}]", e.target, e.id));
            }
            continue;
        }
        inactive.push(e.id.clone());
        let mut message = format!("edge → {} not taken ({cond})", e.target);
        // Keep the standard binary decision's legacy transcript stable. Its
        // boolean is already in the source output and shown in run details.
        if !binary {
            let reason = match result {
                Ok(_) => "condition evaluated false",
                Err(otto_core::expr::ExprError::Parse(_)) => "invalid expression",
                Err(otto_core::expr::ExprError::Eval(_)) => "evaluation failed",
            };
            message.push_str(&format!(
                " · {reason}{}",
                edge_fields(cond, &ctx, &node.kind)
            ));
        }
        logs.push(message);
    }
    (inactive, logs)
}

/// Reconstruct adopted branch decisions without rerunning their nodes: for
/// each adopted node with an output, re-evaluate its out-edges (against
/// today's `run` data, so a retry sees the same registry, DR-013) and add
/// the untaken ones to `inactive_edges`; an adopted Skipped node below an
/// errored source is poison and joins `errored`.
pub fn reconstruct_branches(
    order: &[String],
    graph: &WorkflowGraph,
    run: &Value,
    states: &[NodeRunState],
    outputs: &HashMap<String, Value>,
    inactive_edges: &mut HashSet<String>,
    errored: &mut HashSet<String>,
) {
    let node_by_id: HashMap<&str, &WorkflowNode> =
        graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut incoming_by_target: HashMap<&str, Vec<&WorkflowEdge>> =
        HashMap::with_capacity(graph.nodes.len());
    let mut cond_outgoing_by_source: HashMap<&str, Vec<&WorkflowEdge>> = HashMap::new();
    for e in &graph.edges {
        incoming_by_target
            .entry(e.target.as_str())
            .or_default()
            .push(e);
        if node_by_id
            .get(e.source.as_str())
            .is_some_and(|n| needs_decision(n, e))
        {
            cond_outgoing_by_source
                .entry(e.source.as_str())
                .or_default()
                .push(e);
        }
    }
    let skipped_ids: HashSet<&str> = states
        .iter()
        .filter(|s| s.status == NodeStatus::Skipped)
        .map(|s| s.node_id.as_str())
        .collect();
    let run_input = run.get("input").cloned().unwrap_or(Value::Null);
    for id in order {
        let Some(&node) = node_by_id.get(id.as_str()) else {
            continue;
        };
        let inc = incoming_by_target
            .get(id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if let Some(output) = outputs.get(id) {
            if let Some(cond_edges) = cond_outgoing_by_source.get(id.as_str()) {
                let sources: Vec<String> = inc
                    .iter()
                    .filter(|e| outputs.contains_key(&e.source) && !inactive_edges.contains(&e.id))
                    .map(|e| e.source.clone())
                    .collect();
                let adopted_input = assemble_input(&sources, outputs, &run_input);
                let (pruned, _) =
                    eval_outgoing_edges(cond_edges, node, output, &adopted_input, run);
                inactive_edges.extend(pruned);
            }
        } else if skipped_ids.contains(id.as_str())
            && inc.iter().any(|e| errored.contains(&e.source))
        {
            // Skipped below an errored source is poison; otherwise the
            // branch simply wasn't taken.
            errored.insert(id.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn node(id: &str, kind: &str) -> WorkflowNode {
        WorkflowNode {
            id: id.into(),
            kind: kind.into(),
            name: id.into(),
            x: 0.0,
            y: 0.0,
            params: Value::Null,
            retry: None,
        }
    }

    pub(crate) fn edge(source: &str, target: &str) -> WorkflowEdge {
        WorkflowEdge {
            id: format!("{source}-{target}"),
            source: source.into(),
            target: target.into(),
            condition: None,
        }
    }

    fn st(id: &str, status: NodeStatus) -> NodeRunState {
        NodeRunState {
            node_id: id.into(),
            status,
            ..Default::default()
        }
    }

    #[test]
    fn topo_orders_a_chain() {
        let g = WorkflowGraph {
            nodes: vec![
                node("c", "log"),
                node("a", "manual_trigger"),
                node("b", "log"),
            ],
            edges: vec![edge("a", "b"), edge("b", "c")],
        };
        assert_eq!(topo_order(&g).unwrap(), vec!["a", "b", "c"]);
    }

    #[test]
    fn topo_is_breadth_first_in_graph_then_edge_order() {
        // A1→A2→A3 beside B1→B2 (engine.md §3.2's example): FIFO Kahn.
        let g = WorkflowGraph {
            nodes: ["s", "a1", "b1", "a2", "b2", "a3"]
                .map(|i| node(i, "log"))
                .to_vec(),
            edges: vec![
                edge("s", "a1"),
                edge("s", "b1"),
                edge("a1", "a2"),
                edge("b1", "b2"),
                edge("a2", "a3"),
            ],
        };
        assert_eq!(topo_order(&g).unwrap(), ["s", "a1", "b1", "a2", "b2", "a3"]);
    }

    #[test]
    fn topo_detects_cycle_and_ignores_dangling_edges() {
        let g = WorkflowGraph {
            nodes: vec![node("a", "log"), node("b", "log")],
            edges: vec![edge("a", "b"), edge("b", "a")],
        };
        assert!(topo_order(&g).is_err());
        let g = WorkflowGraph {
            nodes: vec![node("a", "log")],
            edges: vec![edge("a", "gone")],
        };
        assert_eq!(topo_order(&g).unwrap(), ["a"]);
    }

    #[test]
    fn descendants_scope_is_self_plus_downstream_and_ancestors_the_reverse() {
        let g = WorkflowGraph {
            nodes: ["a", "b", "c", "d"].map(|i| node(i, "log")).to_vec(),
            edges: vec![edge("a", "b"), edge("b", "c"), edge("a", "d")],
        };
        let set = descendants_inclusive(&g, "b");
        assert!(set.contains("b") && set.contains("c"), "self + downstream");
        assert!(
            !set.contains("a") && !set.contains("d"),
            "not upstream/siblings"
        );
        let up = ancestors(&g, "c");
        assert_eq!(up, HashSet::from(["a".to_string(), "b".to_string()]));
        assert!(ancestors(&g, "a").is_empty());
    }

    #[test]
    fn retry_consumer_receives_adopted_output_but_fresh_partial_run_uses_input() {
        let scope = HashSet::from(["consumer".to_string()]);
        let prior = vec![st("fetch", NodeStatus::Success)];
        let outputs = HashMap::from([("fetch".to_string(), json!({"fetched":42}))]);
        assert!(dependency_is_relevant("fetch", Some(&scope), Some(&prior)));
        assert!(!dependency_is_relevant("fetch", Some(&scope), None));
        assert!(dependency_is_relevant("fetch", None, None));
        assert_eq!(
            assemble_input(&["fetch".into()], &outputs, &json!({"seed":1})),
            json!({"fetched":42})
        );
        assert_eq!(
            assemble_input(&[], &outputs, &json!({"seed":1})),
            json!({"seed":1})
        );
        let outputs = HashMap::from([("a".to_string(), json!(1)), ("b".to_string(), json!(2))]);
        assert_eq!(
            assemble_input(
                &["a".into(), "b".into(), "gone".into()],
                &outputs,
                &Value::Null
            ),
            json!({"a":1, "b":2}),
            "several sources key by id; one without output drops out"
        );
    }

    fn view(source: &str, errored: bool, has_output: bool, edge_active: bool) -> EdgeView {
        EdgeView {
            source: source.into(),
            errored,
            has_output,
            edge_active,
        }
    }

    #[test]
    fn decide_entry_node_runs_with_no_sources() {
        assert_eq!(decide_node(&[]), NodeDecision::Run(vec![]));
    }

    #[test]
    fn decide_errored_predecessor_poisons() {
        let v = vec![view("a", true, false, true)];
        assert_eq!(decide_node(&v), NodeDecision::ErrorSkip);
        // error wins even if a sibling succeeded
        let v = vec![view("a", true, false, true), view("b", false, true, true)];
        assert_eq!(decide_node(&v), NodeDecision::ErrorSkip);
    }

    #[test]
    fn decide_active_branch_runs() {
        let v = vec![view("a", false, true, true)];
        assert_eq!(decide_node(&v), NodeDecision::Run(vec!["a".into()]));
    }

    #[test]
    fn decide_inactive_only_branch_skips() {
        // condition pruned the only incoming edge
        let v = vec![view("a", false, true, false)];
        assert_eq!(decide_node(&v), NodeDecision::BranchSkip);
        // upstream was branch-skipped (no output, not errored)
        let v = vec![view("a", false, false, true)];
        assert_eq!(decide_node(&v), NodeDecision::BranchSkip);
    }

    #[test]
    fn decide_join_runs_from_active_side_only() {
        let v = vec![view("a", false, true, true), view("b", false, true, false)];
        assert_eq!(decide_node(&v), NodeDecision::Run(vec!["a".into()]));
        let v = vec![view("a", false, true, false), view("b", false, true, true)];
        assert_eq!(decide_node(&v), NodeDecision::Run(vec!["b".into()]));
    }

    #[test]
    fn edge_views_keep_only_relevant_sources() {
        let g = WorkflowGraph {
            nodes: ["a", "b", "c"].map(|i| node(i, "log")).to_vec(),
            edges: vec![edge("a", "c"), edge("b", "c")],
        };
        let errored = HashSet::from(["b".to_string()]);
        let inactive = HashSet::from(["a-c".to_string()]);
        let v = edge_views(&g, "c", |s| s == "a", &errored, |_| true, &inactive);
        assert_eq!(v, vec![view("a", false, true, false)]);
    }

    fn branch_graph() -> WorkflowGraph {
        let cond = |id: &str, target: &str, c: &str| WorkflowEdge {
            id: id.into(),
            source: "c".into(),
            target: target.into(),
            condition: Some(c.into()),
        };
        WorkflowGraph {
            nodes: vec![node("c", "condition"), node("t", "log"), node("f", "log")],
            edges: vec![
                cond("c-t", "t", "output.result == true"),
                cond("c-f", "f", "output.result == false"),
            ],
        }
    }

    #[test]
    fn eval_outgoing_prunes_false_edges() {
        let mut g = branch_graph();
        let cnode = g.nodes[0].clone();
        let run = run_data(&Value::Null, &[], &[]);
        let (inactive, logs) =
            eval_outgoing(&g, &cnode, &json!({ "result": true }), &Value::Null, &run);
        assert_eq!(inactive, vec!["c-f".to_string()], "false branch pruned");
        assert_eq!(logs, ["edge → f not taken (output.result == false)"]);
        let (inactive, _) =
            eval_outgoing(&g, &cnode, &json!({ "result": false }), &Value::Null, &run);
        assert_eq!(inactive, vec!["c-t".to_string()]);
        g.edges.clear();
        let (inactive, _) = eval_outgoing(&g, &cnode, &json!({}), &Value::Null, &run);
        assert!(inactive.is_empty(), "no edges → nothing pruned");
    }

    #[test]
    fn saved_presets_route_only_matching_outputs() {
        for (kind, yes, no, cases) in [
            (
                "condition",
                "output.result == true",
                "output.result == false",
                vec![
                    (json!({"result": true}), vec!["c-f"]),
                    (json!({"result": false}), vec!["c-t"]),
                    (json!({"result": "false"}), vec!["c-t", "c-f"]),
                ],
            ),
            (
                "check",
                r#"output.verdict == "achieved""#,
                r#"output.verdict == "continue" || output.verdict == "blocked""#,
                vec![
                    (json!({"verdict": "achieved"}), vec!["c-f"]),
                    (json!({"verdict": "continue"}), vec!["c-t"]),
                    (json!({"verdict": "blocked"}), vec!["c-t"]),
                    (json!({"verdict": "unknown"}), vec!["c-t", "c-f"]),
                ],
            ),
        ] {
            let mut g = branch_graph();
            g.nodes[0].kind = kind.into();
            g.edges[0].condition = Some(yes.into());
            g.edges[1].condition = Some(no.into());
            let saved = serde_json::to_string(&g).unwrap();
            let g: WorkflowGraph = serde_json::from_str(&saved).unwrap();
            for (output, expected) in cases.into_iter().chain([(json!({}), vec!["c-t", "c-f"])]) {
                let (inactive, logs) =
                    eval_outgoing(&g, &g.nodes[0], &output, &Value::Null, &Value::Null);
                assert_eq!(inactive, expected);
                if output == json!({}) {
                    assert!(logs.iter().all(|line| line.contains("missing")));
                }
                for id in ["t", "f"] {
                    let views = edge_views(
                        &g,
                        id,
                        |_| true,
                        &HashSet::new(),
                        |_| true,
                        &inactive.iter().cloned().collect(),
                    );
                    assert_eq!(
                        decide_node(&views) == NodeDecision::BranchSkip,
                        inactive.contains(&format!("c-{id}"))
                    );
                }
            }
        }
    }

    #[test]
    fn incomplete_response_holds_the_body_test_and_keeps_status_routing() {
        let mut g = branch_graph();
        g.edges[0].condition = Some("output.status == 200".into());
        g.edges[1].condition = Some("output.body.missing == null".into());
        let (inactive, logs) = eval_outgoing(
            &g,
            &g.nodes[0],
            &json!({"status":200,"truncated":true,"body":{}}),
            &Value::Null,
            &Value::Null,
        );
        assert_eq!(inactive, vec!["c-f"]);
        assert!(logs[0].contains("matched"));
        assert!(logs[1].contains("Inconclusive"));
        g.nodes[0].kind = "api_run".into();
        let (_, logs) = eval_outgoing(
            &g,
            &g.nodes[0],
            &json!({"status":403}),
            &Value::Null,
            &Value::Null,
        );
        assert!(logs[0].contains("output.status is 403"));
    }

    #[test]
    fn failure_explains_missing_null_and_error_without_logging_values() {
        let mut g = branch_graph();
        g.edges[0].condition =
            Some("output.records[input.key] == true || output.state == true".into());
        g.edges[1].condition = Some("len(output.records[0]) > 0".into());
        let (_, logs) = eval_outgoing(
            &g,
            &g.nodes[0],
            &json!({"records":[null],"state":"sensitive value"}),
            &json!({"key":"secret index"}),
            &Value::Null,
        );
        assert!(
            logs[0].contains("condition evaluated false")
                && logs[0].contains("output.state is text")
        );
        assert!(logs[1].contains("evaluation failed") && logs[1].contains("is null"));
        assert!(logs
            .iter()
            .all(|l| !l.contains("sensitive value") && !l.contains("secret index")));
    }

    #[test]
    fn rejection_prunes_defaults_on_resume_and_never_treats_missing_as_denial() {
        let mut g = branch_graph();
        g.nodes[0].kind = "human_approval".into();
        g.nodes[0].params = json!({"route_rejection":true});
        g.edges[0].condition = None;
        g.edges[1].condition = Some("output.approved == false".into());
        let outputs = HashMap::from([("c".to_string(), json!({"approved":false}))]);
        let mut inactive = HashSet::new();
        reconstruct_branches(
            &topo_order(&g).unwrap(),
            &g,
            &Value::Null,
            &[],
            &outputs,
            &mut inactive,
            &mut HashSet::new(),
        );
        assert_eq!(inactive, HashSet::from(["c-t".to_string()]));
        assert_eq!(
            eval_outgoing(&g, &g.nodes[0], &json!({}), &Value::Null, &Value::Null).0,
            vec!["c-t", "c-f"]
        );
    }

    fn repo(name: &str) -> RepoEntry {
        RepoEntry {
            repo: name.into(),
            kind: "worktree".into(),
            name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn edge_conditions_see_run_repos_prs_and_input() {
        let mut g = branch_graph();
        g.edges[0].condition = Some("len(run.repos) > 1".into());
        g.edges[1].condition = Some("run.input.mode == \"x\" && len(run.prs) == 0".into());
        let cnode = g.nodes[0].clone();
        let one = run_data(&json!({"mode": "x"}), &[repo("a")], &[]);
        let (inactive, _) = eval_outgoing(&g, &cnode, &json!({}), &Value::Null, &one);
        assert_eq!(
            inactive,
            ["c-t"],
            "one repo: the cross-repo edge is not taken"
        );
        let two = run_data(&json!({"mode": "y"}), &[repo("a"), repo("b")], &[]);
        let (inactive, _) = eval_outgoing(&g, &cnode, &json!({}), &Value::Null, &two);
        assert_eq!(inactive, ["c-f"]);
    }

    #[test]
    fn condition_expr_keeps_its_root_and_gains_run_unless_input_has_one() {
        let run = run_data(&json!({"k": 1}), &[repo("a"), repo("b")], &[]);
        let root = condition_root(&json!({"passed": true}), &run);
        assert!(
            otto_core::expr::eval_bool("passed == true", &root),
            "DR-005"
        );
        assert!(otto_core::expr::eval_bool("len(run.repos) == 2", &root));
        assert!(otto_core::expr::eval_bool("run.input.k == 1", &root));
        let own = condition_root(&json!({"run": {"repos": []}}), &run);
        assert!(
            otto_core::expr::eval_bool("len(run.repos) == 0", &own),
            "an input's own run key wins"
        );
        assert_eq!(condition_root(&json!(5), &run), json!(5));
    }

    #[test]
    fn reconstruct_branches_restores_pruned_edges_and_poison() {
        let mut g = branch_graph();
        g.nodes.push(node("x", "log"));
        g.nodes.push(node("y", "log"));
        g.edges.push(edge("x", "y"));
        let order = topo_order(&g).unwrap();
        let states = vec![
            st("c", NodeStatus::Success),
            st("t", NodeStatus::Pending),
            st("f", NodeStatus::Skipped),
            st("x", NodeStatus::Error),
            st("y", NodeStatus::Skipped),
        ];
        let outputs = HashMap::from([("c".to_string(), json!({"result": true}))]);
        let mut inactive = HashSet::new();
        let mut errored = HashSet::from(["x".to_string()]);
        let run = run_data(&Value::Null, &[], &[]);
        reconstruct_branches(
            &order,
            &g,
            &run,
            &states,
            &outputs,
            &mut inactive,
            &mut errored,
        );
        assert_eq!(inactive, HashSet::from(["c-f".to_string()]));
        assert!(errored.contains("y"), "skipped below an error is poison");
        assert!(!errored.contains("f"), "an untaken branch is not");
    }

    #[test]
    fn topo_order_rejects_duplicate_node_ids_without_underflow_panic() {
        let g = WorkflowGraph {
            nodes: vec![node("a", "log"), node("a", "log"), node("b", "log")],
            edges: vec![edge("a", "b")],
        };
        let err = topo_order(&g).unwrap_err();
        assert!(
            err.contains("duplicate node id"),
            "expected duplicate-id error, got: {err}"
        );
    }
}
