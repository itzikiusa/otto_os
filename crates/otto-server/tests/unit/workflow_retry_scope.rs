use super::retry_has_blocked_descendants;

#[test]
fn retry_plan_requires_an_explicit_downstream_choice() {
    let graph = serde_json::from_value(serde_json::json!({
        "nodes": [
            {"id": "implement", "kind": "agent"},
            {"id": "review", "kind": "review_run"},
            {"id": "pr", "kind": "git_pr"}
        ],
        "edges": [
            {"id": "e1", "source": "implement", "target": "review"},
            {"id": "e2", "source": "review", "target": "pr"}
        ]
    }))
    .unwrap();
    let nodes = |states: [(&str, &str); 3]| -> Vec<otto_core::workflows::NodeRunState> {
        states
            .iter()
            .map(|(id, st)| {
                let logs = if *st == "skipped" {
                    vec![crate::workflow_engine::SKIPPED_UPSTREAM]
                } else {
                    vec![]
                };
                serde_json::from_value(
                    serde_json::json!({"node_id": id, "status": st, "logs": logs}),
                )
                .unwrap()
            })
            .collect()
    };
    let failed_first = nodes([
        ("implement", "error"),
        ("review", "skipped"),
        ("pr", "skipped"),
    ]);
    assert!(retry_has_blocked_descendants(
        &graph,
        &failed_first,
        "implement"
    ));
    // The last step (nothing downstream) stays a single-step retry.
    let failed_last = nodes([
        ("implement", "success"),
        ("review", "success"),
        ("pr", "error"),
    ]);
    assert!(!retry_has_blocked_descendants(&graph, &failed_last, "pr"));
    let (nodes_in, scope, replay) = super::retry_plan(&graph, "implement", false);
    assert_eq!(nodes_in, ["implement"]);
    assert!(scope.only_node);
    assert!(!replay, "a loop keeps its successful iterations");
    let (nodes_in, scope, replay) = super::retry_plan(&graph, "implement", true);
    assert_eq!(nodes_in.len(), 3);
    assert!(!scope.only_node);
    assert!(replay);
    // Steps skipped as OUTSIDE the run's scope (a run-only-this-node run)
    // keep the retry single-step.
    let mut scoped = failed_first.clone();
    for n in scoped.iter_mut().skip(1) {
        n.logs = vec!["outside run scope".into()];
    }
    assert!(!retry_has_blocked_descendants(&graph, &scoped, "implement"));
}
