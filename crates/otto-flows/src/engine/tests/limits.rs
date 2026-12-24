//! A provider's usage limit stops a run without losing what its workers wrote.

use super::*;

const LIMIT: &str = "claude's usage limit stopped the step — resets at Mon 28 Dec, 10:00";

/// The builder writes half of its work, reaches the limit and, asked again,
/// goes on from what is in its folder. `gone`: the folder was removed.
async fn stopped_and_resumed(gone: bool) {
    let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let executor = OutputExecutor::new(move |turn, n| match turn.role {
        AgentRole::Planner => {
            let plan = json!({"tasks": [{"title": "A", "description": "update a.txt", "owned_files": ["a.txt", "new.txt"]}]});
            turn_output(turn, n, plan.to_string())
        }
        AgentRole::Implementer => {
            if builds.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                std::fs::write(turn.cwd.join("a.txt"), "half\n").unwrap();
                std::fs::write(turn.cwd.join("new.txt"), "untracked\n").unwrap();
                return AgentOutput {
                    error: Some(LIMIT.into()),
                    error_class: Some("usage_limit".into()),
                    ..turn_output(turn, n, "")
                };
            }
            assert!(
                turn.prompt
                    .contains("An earlier attempt at this was stopped")
            );
            let half = std::fs::read_to_string(turn.cwd.join("a.txt")).unwrap();
            assert_eq!(half, "half\n");
            std::fs::write(turn.cwd.join("a.txt"), "half\nwhole\n").unwrap();
            turn_output(turn, n, json!({"summary": "done"}).to_string())
        }
        _ => turn_output(turn, n, json!({"summary": "ok"}).to_string()),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
    ];
    let id = svc
        .start("w".into(), "u".into(), request(&repo, steps, json!({})))
        .await
        .unwrap()
        .run
        .id;
    let paused = until(&svc, &id, RunStatus::Paused).await;
    let reason = paused.run.error_message.unwrap_or_default();
    assert!(
        reason.contains("usage limit") && reason.contains("Mon 28 Dec, 10:00"),
        "{reason}"
    );
    let folder = PathBuf::from(paused.tasks[0].worktree_path.as_deref().unwrap());
    if gone {
        // The stop's own bookkeeping comes right after the pause.
        let saved = async {
            let step = paused.steps.iter().find(|s| s.step_key == "implement");
            let key = format!("{}:task-{}-0-saved", step.unwrap().id, paused.tasks[0].id);
            while svc.store.checkpoint(&id, &key).await.unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), saved)
            .await
            .expect("saved");
        tokio::fs::remove_dir_all(&folder).await.unwrap();
    }
    super::planner_repos::resume(&svc, &id).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    assert_eq!(landed(repo.join("a.txt")).unwrap(), "half\nwhole\n");
    assert_eq!(landed(repo.join("new.txt")).unwrap(), "untracked\n");
}

#[tokio::test]
async fn a_worker_stopped_by_a_limit_goes_on_with_what_it_wrote() {
    stopped_and_resumed(false).await;
}

#[tokio::test]
async fn its_edits_come_back_when_the_folder_is_gone() {
    stopped_and_resumed(true).await;
}
