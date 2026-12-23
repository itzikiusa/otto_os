//! The live line: what an agent row says it is doing right now.

use otto_core::agent_runtime::{LiveLine, LiveToolKind};

use super::*;

/// Reports two live lines in a burst, holds the turn, then finishes.
struct LiveExecutor {
    release: tokio::sync::Notify,
}

fn line(activity: &str, message: &str) -> LiveLine {
    LiveLine {
        activity: activity.into(),
        detail: None,
        last_message: Some(message.into()),
        last_activity_at: Some(chrono::Utc::now()),
        tool_kind: Some(LiveToolKind::Command),
    }
}

#[async_trait]
impl FlowAgentExecutor for LiveExecutor {
    async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(a.clone())
    }

    async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some("root-thread".into()))
    }

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        let _ = progress.send(AgentProgress::Started("worker-1".into()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = progress.send(AgentProgress::Live(line(
            "Running cargo test -p x",
            "Running the tests.",
        )));
        // Within the 1 s line interval: held, then written on the next tick.
        let _ = progress.send(AgentProgress::Live(line(
            "Ran cargo test -p x · exit 1",
            "One test fails; fixing it.",
        )));
        self.release.notified().await;
        Ok(turn_output(
            &turn,
            1,
            json!({"summary": "planned"}).to_string(),
        ))
    }
}

async fn agent_where(
    svc: &FlowsService,
    id: &Id,
    ok: impl Fn(&ThreadFlowAgent) -> bool,
) -> ThreadFlowAgent {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(a) = svc.snapshot(id).await.unwrap().agents.first()
                && ok(a)
            {
                return a.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the agent row")
}

#[tokio::test]
async fn the_agent_row_carries_the_live_line_and_the_newest_one_lands() {
    let executor = Arc::new(LiveExecutor {
        release: tokio::sync::Notify::new(),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    let first = agent_where(&svc, id, |a| a.activity == "Running cargo test -p x").await;
    assert_eq!(first.status, AgentStatus::Running);
    assert_eq!(first.last_message.as_deref(), Some("Running the tests."));
    assert!(first.last_activity_at.is_some());
    assert_eq!(first.quiet_secs, 0);
    // The burst's newest line is not lost to the throttle.
    let newest = agent_where(&svc, id, |a| a.activity.starts_with("Ran cargo test")).await;
    assert_eq!(
        newest.last_message.as_deref(),
        Some("One test fails; fixing it.")
    );
    executor.release.notify_one();
    let done = until(&svc, id, RunStatus::Completed).await;
    let agent = &done.agents[0];
    assert_eq!(agent.status, AgentStatus::Done);
    // The final message outlives the turn.
    assert_eq!(
        agent.last_message.as_deref(),
        Some("One test fails; fixing it.")
    );
}
