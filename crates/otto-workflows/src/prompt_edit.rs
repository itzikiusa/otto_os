//! Apply only the edits shown on the approval card, keyed by stable node IDs.
use otto_core::{workflows::WorkflowGraph, Error};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    node_id: String,
    field: String,
    value: String,
}

pub fn apply(
    mut graph: WorkflowGraph,
    edits: &Value,
) -> otto_core::Result<(WorkflowGraph, Vec<Value>)> {
    let invalid = |msg: &str| Error::Invalid(msg.into());
    let edits: Vec<Edit> =
        serde_json::from_value(edits.clone()).map_err(|e| invalid(&e.to_string()))?;
    if edits.is_empty() || edits.len() > 100 {
        return Err(invalid("Supply 1 to 100 node edits"));
    }
    let mut changes = vec![];
    let mut seen = std::collections::HashSet::new();
    for edit in edits {
        if !seen.insert((edit.node_id.clone(), edit.field.clone())) {
            return Err(invalid("Duplicate node field"));
        }
        let node = graph
            .nodes
            .iter_mut()
            .find(|n| n.id == edit.node_id)
            .ok_or_else(|| invalid("Unknown node id"))?;
        let params = node
            .params
            .as_object_mut()
            .ok_or_else(|| invalid("Node has no parameters"))?;
        let (map, key) = match (node.kind.as_str(), edit.field.as_str()) {
            ("agent_prompt", "prompt") => (params, "prompt"),
            ("review_run", "summarizer.instructions") => (
                params
                    .entry("summarizer")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| invalid("Invalid summarizer"))?,
                "instructions",
            ),
            _ => {
                return Err(invalid(
                    "Use prompt on agent_prompt or summarizer.instructions on review_run",
                ))
            }
        };
        let new = Value::String(edit.value);
        let old = map.insert(key.into(), new.clone());
        if old.as_ref() == Some(&new) {
            return Err(invalid("Edit has no effect"));
        }
        changes.push(
            json!({"node_id":node.id,"node_name":node.name,"field":edit.field,"old":old,"new":new}),
        );
    }
    Ok((graph, changes))
}
