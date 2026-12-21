//! Run the real scheduler against a local receipt table. No provider or
//! network operation participates in these approval decisions.
use super::*;

fn branches(route: bool) -> WorkflowGraph {
    let mut graph = gate_graph(None);
    graph.nodes[1].params = json!({"approval_owner_id":"root","route_rejection":route});
    for (id, condition) in [
        ("default", None),
        ("approved", Some("output.approved == true")),
        ("denied", Some("output.approved == false")),
    ] {
        graph.nodes.push(node(id, "log", json!({})));
        let mut connection = edge("gate", id);
        connection.condition = condition.map(str::to_owned);
        graph.edges.push(connection);
    }
    graph
}

async fn decide(fx: &Fx, approved: bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fx.repo.get_run(&fx.run_id).await.unwrap().waiting_approval {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let detail = otto_state::workflow_progress::detail(&fx.ctx.pool, &fx.run_id, "gate", false)
        .await
        .unwrap();
    assert_eq!(
        detail["body"]["output"]["approval_request"]["owner_id"],
        "root"
    );
    let rev = fx
        .repo
        .record_approval_decision(
            &fx.run_id,
            "gate",
            Some(&fx.user.id),
            approved,
            "checked",
            detail["detail_version"].as_str(),
        )
        .await
        .unwrap();
    let at = (&fx.ws.id, &fx.run_id, "running", rev);
    emit_run_updated_with(&fx.ctx, at, Some("gate"), None, &[], false, None);
}

#[tokio::test]
async fn rejection_stops_by_default_and_only_takes_the_denial_edge_after_opt_in() {
    let _lock = RUN_GATE_FIXTURE.lock().await;
    for route in [false, true] {
        let fx = fixture("approval-routes", branches(route), true).await;
        let driver = fx.drive();
        decide(&fx, false).await;
        tokio::time::timeout(Duration::from_secs(10), driver)
            .await
            .unwrap()
            .unwrap();
        let run = fx.repo.get_run(&fx.run_id).await.unwrap();
        assert_eq!(state(&run, "approved").status, NodeStatus::Skipped);
        assert_eq!(state(&run, "default").status, NodeStatus::Skipped);
        if route {
            assert_eq!(run.status, RunStatus::Success);
            assert_eq!(state(&run, "denied").status, NodeStatus::Success);
            assert_eq!(
                state(&run, "gate").output.as_ref().unwrap()["approved"],
                false
            );
        } else {
            assert_eq!(run.status, RunStatus::Error);
            assert_eq!(state(&run, "denied").status, NodeStatus::Skipped);
        }
    }
}

#[tokio::test]
async fn interrupted_expired_gate_keeps_the_upstream_receipt_across_resume_and_retry() {
    let _lock = RUN_GATE_FIXTURE.lock().await;
    let fx = fixture("approval-reentry", branches(true), true).await;
    // The previous daemon completed the upstream operation and left the
    // request waiting overnight. Count every new success transition.
    sqlx::query("CREATE TABLE gate_receipts(step TEXT)")
        .execute(&fx.ctx.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO gate_receipts VALUES('start')")
        .execute(&fx.ctx.pool)
        .await
        .unwrap();
    let mut prior = otto_workflows::run_state::RunState::new(&fx.wf.graph).states;
    prior[0].status = NodeStatus::Success;
    prior[0].output = Some(json!({"receipt":"one"}));
    prior[1].started_at = Some(chrono::Utc::now() - chrono::Duration::days(1));
    prior[1].output = Some(json!({"approval_request":{"id":"old","generation":0,"deadline_ms":1}}));
    fx.repo
        .update_run_progress(&fx.run_id, &prior)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER count_gate_operations AFTER UPDATE OF nodes_json ON workflow_runs
        BEGIN INSERT INTO gate_receipts
            SELECT json_extract(n.value,'$.node_id')
            FROM json_each(NEW.nodes_json) n
            WHERE json_extract(n.value,'$.status')='success'
            AND json_extract(n.value,'$.node_id') != 'gate'
            AND NOT EXISTS (SELECT 1 FROM json_each(OLD.nodes_json) o
                WHERE json_extract(o.value,'$.node_id')=json_extract(n.value,'$.node_id')
                AND json_extract(o.value,'$.status')='success');
        END",
    )
    .execute(&fx.ctx.pool)
    .await
    .unwrap();
    let scope = RunScope {
        continue_unfinished: true,
        ..Default::default()
    };
    tokio::time::timeout(
        Duration::from_secs(10),
        run_workflow(
            fx.ctx.clone(),
            fx.ws.clone(),
            fx.wf.clone(),
            fx.run_id.clone(),
            json!({}),
            scope,
            Some(prior),
        ),
    )
    .await
    .unwrap();
    let paused = fx.repo.get_run(&fx.run_id).await.unwrap();
    assert!(
        paused
            .hold
            .as_ref()
            .is_some_and(|h| h.is_effective(paused.status)),
        "{paused:?}"
    );
    hold::resume(&fx.ctx, &fx.run_id, None).await.unwrap();
    decide(&fx, false).await;
    let denied = fx.settled().await;
    assert_eq!(denied.status, RunStatus::Success);
    let scope = RunScope {
        start_node: Some("gate".into()),
        ..Default::default()
    };
    let downstream = descendants_inclusive(&fx.wf.graph, "gate")
        .into_iter()
        .collect::<Vec<_>>();
    fx.repo
        .prepare_retry(&fx.run_id, &downstream, true, &scope)
        .await
        .unwrap();
    spawn_run(
        fx.ctx.clone(),
        fx.ws.clone(),
        fx.wf.clone(),
        fx.run_id.clone(),
        json!({}),
        scope,
        Some(denied.nodes),
    );
    decide(&fx, true).await;
    let approved = fx.settled().await;
    assert_eq!(approved.status, RunStatus::Success);
    assert_eq!(state(&approved, "denied").status, NodeStatus::Skipped);
    let receipts: Vec<String> = sqlx::query_scalar("SELECT step FROM gate_receipts ORDER BY step")
        .fetch_all(&fx.ctx.pool)
        .await
        .unwrap();
    assert_eq!(receipts, ["approved", "default", "denied", "start"]);
}

/// Generate a real dry-run preview in the run's own database. A hand-written
/// account or version ID must fail the gate's account and snapshot recheck.
pub(super) async fn reviewed_preview(fx: &Fx) -> Value {
    let account = otto_state::IssuesRepo::new(fx.ctx.pool.clone())
        .create_account(otto_state::NewIssueAccount {
            user_id: fx.user.id.clone(),
            provider: otto_core::domain::IssueProviderKind::Jira,
            label: "Jira".into(),
            email: "preview@example.invalid".into(),
            token_ref: "unused-preview-only".into(),
            base_url: "https://jira.invalid".into(),
            token_expires_at: None,
        })
        .await
        .unwrap();
    let product = &fx.ctx.product;
    let story = product
        .create_draft(&fx.ws.id, &fx.user.id, Some("Reviewed title"))
        .await
        .unwrap()
        .story
        .id;
    product
        .update_draft_body(&story, "Reviewed title", "Reviewed body", &fx.user.id)
        .await
        .unwrap();
    let dry_run = node(
        "preview",
        "product_publish",
        json!({"dry_run":true, "story_id":story, "kind":"jira",
               "account_id":account.id, "project_key":"PRJ", "issue_type":"Story"}),
    );
    let (output, _) =
        product_publication::execute(&fx.ctx, &fx.ws, &fx.user, &dry_run, Value::Null, &fx.run_id)
            .await
            .unwrap();
    let preview = &output["publication_preview"];
    assert_eq!(preview["body_md"], "Reviewed body");
    assert_eq!(preview["account_url"], "https://jira.invalid");
    preview.clone()
}

#[tokio::test]
async fn stale_publication_preview_never_opens_or_takes_the_denial_branch() {
    let fx = setup("stale-approval-preview", branches(true)).await;
    let preview = reviewed_preview(&fx).await;
    let story = preview["story_id"].as_str().unwrap().to_owned();
    fx.ctx
        .product
        .update_draft_body(
            &story,
            "Reviewed title",
            "Changed since preview",
            &fx.user.id,
        )
        .await
        .unwrap();
    let driver = fx.drive_with_input(json!({"publication_preview":preview}));
    tokio::time::timeout(Duration::from_secs(10), driver)
        .await
        .unwrap()
        .unwrap();
    let run = fx.repo.get_run(&fx.run_id).await.unwrap();
    assert_eq!(run.status, RunStatus::Error);
    assert!(!run.waiting_approval && run.approved_at.is_none());
    let gate = state(&run, "gate");
    assert_eq!(gate.status, NodeStatus::Error);
    assert!(
        gate.error
            .as_deref()
            .is_some_and(|e| e.contains("changed before approval")),
        "{gate:?}"
    );
    for id in ["approved", "denied", "default"] {
        assert_eq!(state(&run, id).status, NodeStatus::Skipped);
    }
}
