//! A person may adjust a transform's own literal data, never inject an
//! approval, a source of execution authority or a synthetic step outcome.
use otto_core::workflows::{NodeStatus, RetryRunNodeReq, WorkflowGraph, WorkflowRun};
use otto_core::{Error, Result};
use serde_json::Value;

pub fn validate(graph: &WorkflowGraph, run: &WorkflowRun, req: &RetryRunNodeReq) -> Result<()> {
    let Some(edit) = &req.correction else {
        return Ok(());
    };
    if run.rev != edit.expected_rev {
        return Err(Error::Conflict(
            "The run changed. Refresh before correcting it.".into(),
        ));
    }
    let id = req.node_id.trim();
    if !req.include_downstream
        || run.workflow_version.is_none()
        || !run
            .nodes
            .iter()
            .any(|n| n.node_id == id && n.status == NodeStatus::Success)
    {
        return Err(Error::Invalid(
            "Correct a successful transform together with its dependent steps.".into(),
        ));
    }
    let ancestors = crate::graph::ancestors(graph, id);
    if graph
        .nodes
        .iter()
        .any(|n| n.kind == "human_approval" && ancestors.contains(&n.id))
    {
        return Err(Error::Conflict(
            "This edit would change data after approval. Start a new run to get a fresh decision."
                .into(),
        ));
    }
    let original = graph
        .nodes
        .iter()
        .find(|n| n.id == id && n.kind == "transform")
        .and_then(|n| n.params.get("json"))
        .and_then(Value::as_object)
        .ok_or_else(|| Error::Invalid("Choose a transform with declared fields.".into()))?;
    if edit.fields.is_empty()
        || edit.fields.len() > 32
        || serde_json::to_vec(&edit.fields).map_or(true, |v| v.len() > 4096)
    {
        return Err(Error::Invalid("Provide 1–32 fields within 4 KiB.".into()));
    }
    for (key, v) in &edit.fields {
        let same_scalar = original.get(key).is_some_and(|old| {
            (old.is_boolean() && v.is_boolean())
                || (old.is_number() && v.is_number())
                || (old.is_string() && v.is_string())
        });
        let reserved = matches!(
            key.to_ascii_lowercase().as_str(),
            "run_id"
                | "workspace_id"
                | "repo_id"
                | "worktree"
                | "worktree_path"
                | "working_directory"
                | "approved"
                | "approved_by"
                | "constructor"
                | "prototype"
                | "channel"
                | "chat"
                | "thread"
                | "url"
                | "provider"
                | "request_id"
                | "connection_id"
                | "command"
                | "target_branch"
                | "source_branch"
        );
        if !same_scalar
            || reserved
            || key.starts_with('_')
            || key.chars().any(char::is_control)
            || !otto_core::redact::redact_named(key, v).hits.is_empty()
        {
            return Err(Error::Invalid("Only existing non-sensitive text, number or boolean fields of the same type can change.".into()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn correction_recomputes_only_the_diamond_and_has_no_gate_bypass() {
        let mut graph: WorkflowGraph = serde_json::from_value(json!({
            "nodes":[{"id":"source","kind":"transform","params":{"json":{"count":1,"password":"x","repo_id":"a"}}},
                {"id":"a","kind":"log"},{"id":"b","kind":"log"},{"id":"merge","kind":"log"},{"id":"independent","kind":"log"}],
            "edges":[{"id":"1","source":"source","target":"a"},{"id":"2","source":"source","target":"b"},
                {"id":"3","source":"a","target":"merge"},{"id":"4","source":"b","target":"merge"}]
        })).unwrap();
        let run: WorkflowRun = serde_json::from_value(json!({
            "id":"r","workflow_id":"wf","workspace_id":"ws","status":"success","started_at":"2026-12-01T10:00:00Z",
            "workflow_version":1,"rev":3,"nodes":[{"node_id":"source","status":"success","output":{"count":1}},
            {"node_id":"independent","status":"success","output":"kept"}]
        })).unwrap();
        let request = |rev, fields| {
            serde_json::from_value::<RetryRunNodeReq>(json!({
            "node_id":"source","include_downstream":true,"correction":{"fields":fields,"expected_rev":rev}
        })).unwrap()
        };
        let valid = request(3, json!({"count":2}));
        validate(&graph, &run, &valid).unwrap();
        let scope = crate::run_state::scope_set(&graph, Some("source"), false, false).unwrap();
        let mut state = crate::run_state::RunState::new(&graph);
        state.adopt_prior(Some(&run.nodes), Some(&scope), false);
        assert_eq!(scope.len(), 4);
        assert_eq!(state.outputs.len(), 1);
        assert_eq!(state.outputs["independent"], "kept");
        for fields in [
            json!({"count":"wrong"}),
            json!({"password":"new"}),
            json!({"repo_id":"other"}),
            json!({"injected":1}),
        ] {
            assert!(validate(&graph, &run, &request(3, fields)).is_err());
        }
        assert!(validate(&graph, &run, &request(2, json!({"count":2}))).is_err());
        graph.nodes[4].kind = "human_approval".into();
        graph.edges.push(
            serde_json::from_value(json!({"id":"5","source":"independent","target":"source"}))
                .unwrap(),
        );
        assert!(validate(&graph, &run, &valid).is_err());
    }
}
