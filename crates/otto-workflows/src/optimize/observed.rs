//! Rank slow steps by actual excess work, separate from hypothetical savings.
//! Compare the same version, route and repo count, with at least three timed
//! successes per cohort. A one-off fast sample is not the baseline.
use super::{working_ms, NodeStatus, RunStatus, Workflow, WorkflowRun};
use std::collections::HashMap;

pub(super) fn excess_ms(wf: &Workflow, history: &[WorkflowRun]) -> HashMap<String, (u64, usize)> {
    let mut groups = HashMap::new();
    for r in history
        .iter()
        .filter(|r| {
            r.workflow_id == wf.id
                && r.workflow_version == Some(wf.version)
                && r.status == RunStatus::Success
        })
        .take(50)
    {
        let repos = r
            .input
            .get("repos")
            .and_then(|v| v.as_array())
            .map_or(1, Vec::len);
        let mut route: Vec<&str> = r
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Success)
            .map(|n| n.node_id.as_str())
            .collect();
        route.sort_unstable();
        let group = groups.entry((repos, route)).or_insert_with(HashMap::new);
        for n in &r.nodes {
            if let Some((ms, _)) = working_ms(n) {
                group
                    .entry(n.node_id.as_str())
                    .or_insert_with(Vec::new)
                    .push(ms);
            }
        }
    }
    let mut result = HashMap::new();
    for (id, mut times) in groups.into_values().flatten() {
        if times.len() < 3 {
            continue;
        }
        times.sort_unstable();
        let median = times[(times.len() - 1) / 2];
        let entry = result.entry(id.to_owned()).or_insert((0u64, 0usize));
        entry.1 += times.len();
        for time in times {
            entry.0 = entry.0.saturating_add(time.saturating_sub(median));
        }
    }
    result
}
