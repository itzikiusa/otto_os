//! A retried review adopts its successful Checkout ancestor. Recreate its
//! detached snapshot in the run's worktree, even after the original was reaped.
use crate::checkout::{CheckoutOutput, Row};
use crate::context::RepoEntry;
use crate::run_refs::RunPr;
use otto_core::workflows::{NodeRunState, NodeStatus, WorkflowGraph};
use std::collections::{HashMap, HashSet};

pub type Snapshots = HashMap<String, Row>;

pub fn snapshots(
    graph: &WorkflowGraph,
    selected: Option<&HashSet<String>>,
    prior: Option<&[NodeRunState]>,
    entries: &[RepoEntry],
    prs: &mut Vec<RunPr>,
) -> Result<Snapshots, String> {
    let mut rows = Snapshots::new();
    let (Some(scope), Some(prior)) = (selected, prior) else {
        return Ok(rows);
    };
    for review in graph
        .nodes
        .iter()
        .filter(|n| n.kind == "review_run" && scope.contains(&n.id))
    {
        let ancestors = crate::graph::ancestors(graph, &review.id);
        for checkout in graph.nodes.iter().filter(|n| {
            n.kind == "git_checkout" && ancestors.contains(&n.id) && !scope.contains(&n.id)
        }) {
            let Some(step) = prior
                .iter()
                .find(|s| s.node_id == checkout.id && s.status == NodeStatus::Success)
            else {
                continue;
            };
            let output: CheckoutOutput = step
                .output
                .as_ref()
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .ok_or("Cannot read the original checkout. Re-run from Checkout.")?;
            for row in &output.rows {
                let Some(number) = row.pr else { continue };
                let fail = || {
                    format!("Cannot restore {} PR #{number} at its original revision. Re-run from Checkout.", row.repo)
                };
                let mut matches = output.repos.iter().filter(|e| {
                    e.error.is_none() && e.repo_name.as_ref().unwrap_or(&e.repo) == &row.repo
                });
                let id = matches
                    .next()
                    .and_then(|e| e.repo_id.as_ref())
                    .ok_or_else(fail)?;
                if matches.next().is_some()
                    || ![&row.head, &row.merge_base].iter().all(|sha| {
                        matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                {
                    return Err(fail());
                }
                // Never operate on a path from a previous node's JSON.
                let repo = entries
                    .iter()
                    .find(|e| e.error.is_none() && e.repo_id.as_ref() == Some(id))
                    .ok_or_else(fail)?;
                if rows
                    .insert(id.clone(), row.clone())
                    .is_some_and(|old| old != *row)
                {
                    return Err(fail());
                }
                if let Some(pr) = prs.iter_mut().find(|p| p.repo_id == *id) {
                    if pr.number != number
                        || pr.base != row.dest
                        || (pr.head_sha.is_some() && !pr.confirm_head(&row.head))
                    {
                        return Err(fail());
                    }
                    pr.head_sha = Some(row.head.clone());
                } else {
                    // Checkout can discover a PR by branch or ticket even
                    // when no PR number was supplied to the run.
                    prs.push(RunPr {
                        repo_id: id.clone(),
                        repo_path: repo.worktree.clone().ok_or_else(fail)?,
                        number,
                        head: row.source.clone(),
                        base: row.dest.clone(),
                        head_sha: Some(row.head.clone()),
                        head_ref: None,
                        url: row.url.clone(),
                        state: None,
                        title: None,
                    });
                }
            }
        }
    }
    Ok(rows)
}

pub fn apply(entry: &mut RepoEntry, row: &Row) {
    entry.source = Some(row.source.clone());
    entry.base = Some(row.merge_base.clone());
    entry.base_branch = Some(row.dest.clone());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_adopted_checkout_restores_the_verified_pr() {
        let checkout_id = "checkout";
        let source_branch = "feature";
        let graph: WorkflowGraph = serde_json::from_value(json!({
            "nodes":[{"kind":"git_checkout","id":checkout_id},{"kind":"review_run","id":"review"}],
            "edges":[{"id":"edge","source":checkout_id,"target":"review"}]
        }))
        .unwrap();
        let step: NodeRunState = serde_json::from_value(json!({
            "node_id":checkout_id,"status":"success","output":{
                "resolved":1,"unresolved":[],
                "repos":[{"repo":"app","repo_id":"r","type":"branch","name":"main","worktree":"/stale"}],
                "rows":[{"repo":"app","pr":42,"via":"pr","source":source_branch,"dest":"main",
                         "head":"a".repeat(40),"merge_base":"b".repeat(40),"ahead":1,"files_changed":1}]
            }
        })).unwrap();
        let entries = [RepoEntry {
            repo_id: Some("r".into()),
            worktree: Some("/current".into()),
            ..Default::default()
        }];
        let prior = [step];
        let review = HashSet::from(["review".into()]);
        let replay = HashSet::from(["review".into(), checkout_id.into()]);
        let mut prs = Vec::new();
        assert!(
            snapshots(&graph, Some(&replay), Some(&prior), &entries, &mut prs)
                .unwrap()
                .is_empty()
        );
        let rows = snapshots(&graph, Some(&review), Some(&prior), &entries, &mut prs).unwrap();
        assert_eq!(rows["r"].head, "a".repeat(40));
        assert_eq!(prs[0].repo_path, "/current");
        prs[0].head_sha = Some("c".repeat(40));
        assert!(snapshots(&graph, Some(&review), Some(&prior), &entries, &mut prs).is_err());
    }
}
