//! Glue: [`ServerCtx`] as the [`AutomationCtx`] the scheduled-task
//! engine (crate `otto-automation`) run against.
//!
//! Handles are plain field borrows; services forward to the otto-server modules
//! that still own them. `otto_automation::agent` re-exports the shared
//! `otto_agent_run` result types, so runner outcomes pass through unconverted.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use otto_automation::agent as au;
use otto_automation::{AttemptFn, AutomationCtx, BoxFut, WatchStatusFn};
use otto_core::domain::{NoticeSeverity, Workspace};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::workflows::{NodeRunState, RunScope, Workflow};
use otto_core::{Id, Result};
use otto_sessions::SessionManager;
use otto_state::{DbPool, ScheduledTasksRepo, WorkspacesRepo};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::agent_run as ar;
use crate::state::ServerCtx;

impl AutomationCtx for ServerCtx {
    fn clone_arc(&self) -> Arc<dyn AutomationCtx> {
        Arc::new(self.clone())
    }
    fn pool(&self) -> &DbPool {
        &self.pool
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn events(&self) -> &broadcast::Sender<Event> {
        &self.events
    }
    fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    fn manager(&self) -> &Arc<SessionManager> {
        &self.manager
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
    fn orchestrator(&self) -> &Arc<otto_orchestrator::Orchestrator> {
        &self.orchestrator
    }
    fn scheduled_tasks(&self) -> &ScheduledTasksRepo {
        &self.scheduled_tasks
    }
    fn admit_unattended(&self) -> BoxFut<'_, Result<()>> {
        Box::pin(crate::budget::unattended::admit(self))
    }
    fn admit_scheduled<'a>(
        &'a self,
        workspace_id: &'a str,
        provider: &'a str,
    ) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            self.admit_unattended().await?;
            crate::budget::admit_spend(&self.pool, &self.usage, workspace_id, provider).await?;
            Ok(())
        })
    }
    fn security_scan_tick(&self) -> BoxFut<'_, Result<()>> {
        Box::pin(async move {
            let (scheduled, reminders) = tokio::join!(
                otto_ide::http::security::scheduled_tick(self),
                otto_ide::http::review_tasks::remind_due(self)
            );
            scheduled.and(reminders)
        })
    }
    fn resolve_provider<'a>(
        &'a self,
        ws: Option<&'a Workspace>,
        requested: Option<&'a str>,
    ) -> BoxFut<'a, Result<String>> {
        Box::pin(ServerCtx::resolve_provider(self, ws, requested))
    }

    fn resolve_provider_for_ws<'a>(
        &'a self,
        ws_id: &'a Id,
        requested: Option<&'a str>,
    ) -> BoxFut<'a, Result<String>> {
        Box::pin(ServerCtx::resolve_provider_for_ws(self, ws_id, requested))
    }

    fn run_with_recovery<'a>(
        &'a self,
        max_attempts: u32,
        backoff: &'a [Duration],
        cancel: Option<&'a Arc<AtomicBool>>,
        attempt: AttemptFn<'a>,
    ) -> BoxFut<'a, au::RunOutcome> {
        Box::pin(ar::run_with_recovery(
            &self.manager,
            max_attempts,
            backoff,
            cancel,
            attempt,
        ))
    }

    fn watch_for_result<'a>(
        &'a self,
        sid: &'a Id,
        provider: &'a str,
        provider_session_id: Option<&'a str>,
        cwd: &'a str,
        out_path: &'a Path,
        timeout: Duration,
        waiting_idle: Duration,
        stuck_idle: Duration,
        transcript_ok: Option<fn(&str) -> bool>,
        result_ok: Option<fn(&str) -> bool>,
        on_status: WatchStatusFn<'a>,
    ) -> BoxFut<'a, au::RunOutcome> {
        Box::pin(ar::watch_for_result_guarded(
            &self.manager,
            sid,
            provider,
            provider_session_id,
            cwd,
            out_path,
            timeout,
            waiting_idle,
            stuck_idle,
            transcript_ok,
            ar::WatchGuard {
                result_ok,
                ..Default::default()
            },
            on_status,
            |_| async {},
        ))
    }

    fn compose_skill_prompt(&self, skill: &str, wrapped: &str) -> String {
        let skill_text = crate::modules::resolve_skill_inline(&self.context_library, skill);
        crate::modules::compose_draft_prompt(&skill_text, wrapped)
    }

    fn spawn_workflow_run(
        &self,
        ws: Workspace,
        workflow: Workflow,
        run_id: Id,
        input: Value,
        scope: RunScope,
        prior_nodes: Option<Vec<NodeRunState>>,
    ) {
        crate::workflow_engine::spawn_run(
            self.clone(),
            ws,
            workflow,
            run_id,
            input,
            scope,
            prior_nodes,
        );
    }

    fn run_notice<'a>(
        &'a self,
        kind: &'a str,
        id: &'a str,
        failure: Option<(String, String)>,
        route: String,
        workspace_id: Option<String>,
        user_id: Option<String>,
    ) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let key = crate::run_notices::streak_key(kind, id);
            let Some((title, body)) = failure else {
                crate::run_notices::clear_streak(&key);
                return;
            };
            crate::run_notices::notify_failure(
                self,
                crate::run_notices::RunNotice {
                    key,
                    severity: NoticeSeverity::Error,
                    title,
                    body,
                    route,
                    workspace_id,
                    user_id,
                },
            )
            .await;
        })
    }
}

#[cfg(test)]
mod handoff_tests {
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    use otto_automation::AutomationCtx;
    use otto_core::workflows::{RunStatus, WorkflowGraph};
    use otto_state::{NewScheduledTask, WorkflowsRepo};
    use serde_json::json;

    /// S3-303: a daemon restart while a workflow-kind scheduled run waits on
    /// its workflow must not record a false "interrupted" failure — boot
    /// re-attaches the waiter (without blocking), and the run settles with the
    /// workflow's REAL outcome once boot recovery lets the workflow finish.
    #[tokio::test]
    async fn restart_reattaches_a_workflow_handoff_and_records_its_real_outcome() {
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = mem_pool().await;
        seed_workspace(&pool, "ho-ws").await;
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('u','u','x','U',0,?)")
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(&pool)
            .await
            .unwrap();
        let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
        let wfs = WorkflowsRepo::new(pool.clone());
        let wf = wfs
            .create(
                &"ho-ws".into(),
                "WF",
                "",
                "",
                &WorkflowGraph::default(),
                &"u".into(),
            )
            .await
            .unwrap();
        let wf_run = wfs
            .create_run(&wf.id, &"ho-ws".into(), &json!({}), None)
            .await
            .unwrap();
        let repo = ctx.scheduled_tasks();
        let task = repo
            .create(NewScheduledTask {
                kind: "workflow".into(),
                workflow_id: Some(wf.id.clone()),
                schedule: json!({"cadence": "interval", "every_min": 60}),
                destination: json!({"type": "none"}),
                ..NewScheduledTask::defaults("ho-ws".into(), "T".into())
            })
            .await
            .unwrap();
        // Production admission persists the definition needed for safe recovery.
        // Legacy rows without that snapshot are covered by the recovery tests.
        let run = repo.admit_run(&task, "manual").await.unwrap();
        repo.set_run_workflow_run(&run.id, &wf_run.id)
            .await
            .unwrap();

        // Boot: the reap leaves the hand-off alone and returns at once.
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            crate::scheduled_tasks_scheduler::reap_interrupted(&ctx),
        )
        .await
        .expect("boot reap never blocks on the workflow");
        assert_eq!(repo.get_run(&run.id).await.unwrap().status, "running");

        // The resumed workflow finishes; the re-attached waiter records it.
        wfs.update_run_if(
            &wf_run.id,
            &[RunStatus::Pending, RunStatus::Running],
            RunStatus::Success,
            &[],
            None,
            true,
        )
        .await
        .unwrap()
        .expect("workflow run settled");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let r = repo.get_run(&run.id).await.unwrap();
            if r.status != "running" {
                assert_eq!(r.status, "ok", "{:?}", r.error);
                assert_eq!(r.workflow_run_id.as_deref(), Some(wf_run.id.as_str()));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the re-attached waiter never settled the run"
            );
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
}
