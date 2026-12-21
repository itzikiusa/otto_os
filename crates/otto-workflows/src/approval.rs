use otto_core::keyed_lock::KeyedLocks;

/// The run row and its public monitor expose one pending gate at a time.
pub async fn enter(run_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static GATES: KeyedLocks<String> = KeyedLocks::new();
    GATES.lock(run_id).await
}

/// Serialize a gate opening against sibling node publications. Taking this
/// lock only for the row write keeps siblings free while a human decides.
pub static PUBLISH: KeyedLocks<String> = KeyedLocks::new();

/// Only this explicit comparison may receive a rejection. A default route or
/// another expression that happens to be truthy never opts a step into denial.
pub fn denial_condition(condition: Option<&str>) -> bool {
    condition
        .and_then(|text| text.split_once("=="))
        .is_some_and(|(left, right)| left.trim() == "output.approved" && right.trim() == "false")
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_dedicated_denial_edge_can_run_on_rejection() {
        for c in [
            None,
            Some("true"),
            Some("output.approved == true"),
            Some("output.approved == false || true"),
            Some("output.approved != true"),
        ] {
            assert!(!super::denial_condition(c));
        }
        assert!(super::denial_condition(Some("  output.approved== false ")));
        let graph: otto_core::workflows::WorkflowGraph = serde_json::from_value(serde_json::json!({
            "nodes":[{"id":"gate","kind":"human_approval","params":{"route_rejection":true}}],
            "edges":[
                {"id":"normal","source":"gate","target":"post"},
                {"id":"allow","source":"gate","target":"publish","condition":"output.approved == true"},
                {"id":"custom","source":"gate","target":"side_effect","condition":"true"},
                {"id":"deny","source":"gate","target":"record","condition":"output.approved == false"}
            ]
        })).unwrap();
        let null = serde_json::Value::Null;
        let (skipped, _) = crate::graph::eval_outgoing(
            &graph,
            &graph.nodes[0],
            &serde_json::json!({"approved":false}),
            &null,
            &null,
        );
        assert_eq!(skipped.len(), 3);
        assert!(!skipped.iter().any(|id| id == "deny"));
    }

    #[tokio::test]
    async fn a_second_gate_waits_for_the_first_to_consume_its_decision() {
        let first = super::enter("approval-test-run").await;
        let other = super::enter("other-run").await;
        let second = super::enter("approval-test-run");
        tokio::pin!(second);
        assert!(futures_util::poll!(&mut second).is_pending());
        drop(first);
        drop(second.await);
        drop(other);
    }
}
