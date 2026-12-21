//! Run the real event listener with the same temp DB and recording driver as
//! the chat-trigger tests. No daemon, provider or network involved.
use super::*;
use otto_core::domain::ReviewStatus;
use otto_core::workflows::RunStatus;

#[tokio::test]
async fn two_completed_reviews_reach_the_correct_runs_and_expired_wait_releases_its_place() {
    let (_dir, host, workspace) = crate::chat::files_tests::fixture(None).await;
    let ctx = host.ctx;
    let repo = WorkflowsRepo::new(ctx.pool().clone());
    let wf = repo.list(&workspace).await.unwrap().remove(0);
    TriggersRepo::new(ctx.pool().clone()).create(otto_state::NewWorkflowTrigger {
        workflow_id: wf.id.clone(), enabled: true, kind: "event".into(),
        spec: json!({"event_kind":"review_changed","filter_json":{"status":"done"},"queue_if_busy":true}),
    }).await.unwrap();
    let git = otto_state::GitStore::new(ctx.pool().clone())
        .create_repo(otto_state::NewRepo {
            workspace_id: workspace.clone(),
            name: "demo".into(),
            path: "/test/demo".into(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let reviews = otto_state::ReviewsRepo::new(ctx.pool().clone());
    let first = reviews.create_review(&git.id, 7).await.unwrap();
    let second = reviews.create_review(&git.id, 8).await.unwrap();
    let cancel = otto_core::cancel_signal::CancelSignal::new();
    spawn_event_trigger_listener_with_signal(ctx.clone(), cancel.clone());
    for (index, review) in [first, second].into_iter().enumerate() {
        for status in [ReviewStatus::Running, ReviewStatus::Done] {
            reviews.set_status(&review.id, status, None).await.unwrap();
            ctx.events()
                .send(Event::ReviewChanged {
                    workspace_id: workspace.clone(),
                    review_id: review.id.clone(),
                    session_id: Some("private".into()),
                    status: status.as_str().into(),
                })
                .unwrap();
        }
        let (id, input) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(entry) = ctx.spawned.lock().unwrap().get(index).cloned() {
                    return entry;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a matching completed review starts a run");
        assert_eq!(input["event"]["review_id"], review.id);
        assert_eq!(input["event"]["workspace_id"], workspace);
        assert_eq!(input["event"]["pr"], review.pr_number);
        assert!(!input.to_string().contains("private"));
        assert_eq!(repo.get_run(&id).await.unwrap().input, input);
        check_review_access(ctx.pool(), &wf, &id, &input)
            .await
            .unwrap();
        if index == 1 {
            otto_state::UsersRepo::new(ctx.pool().clone())
                .update(&wf.created_by, None, None, Some(true))
                .await
                .unwrap();
            assert!(check_review_access(ctx.pool(), &wf, &id, &input)
                .await
                .is_err());
        }
        let gate = tokio::sync::Semaphore::new(0);
        let wait = crate::run_queue::wait::wait_for_slot(&gate, ctx.pool(), &id, Some(0)).await;
        assert!(wait.is_err());
        gate.add_permits(1);
        assert!(gate.try_acquire().is_ok());
        repo.update_run(&id, RunStatus::Success, &[], None, true)
            .await
            .unwrap();
    }
    cancel.cancel();
    assert_eq!(repo.list_runs(&wf.id).await.unwrap().len(), 2);
}
