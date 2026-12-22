//! Exercise report admission through the real session cwd guard and PTY launch.
use std::sync::Arc;

use otto_core::auth::BoxFuture;
use otto_core::domain::Workspace;
use otto_core::event::Event;
use otto_core::Id;
use otto_insights::{InsightsCtx, Kind, RunMode};
use otto_sessions::{ProviderRegistry, SessionManager};
use otto_state::WorkspacesRepo;
use tokio::sync::broadcast;

#[derive(Clone)]
struct Host {
    library: otto_context::Library,
    manager: Arc<SessionManager>,
    events: broadcast::Sender<Event>,
    workspaces: WorkspacesRepo,
    prompts: broadcast::Sender<String>,
    /// Does the session's TUI ever become ready?
    ready: bool,
}

impl InsightsCtx for Host {
    fn library(&self) -> &otto_context::Library {
        &self.library
    }
    fn manager(&self) -> &Arc<SessionManager> {
        &self.manager
    }
    fn events(&self) -> &broadcast::Sender<Event> {
        &self.events
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
    fn resolve_provider<'a>(
        &'a self,
        _: Option<&'a Workspace>,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, otto_core::Result<String>> {
        Box::pin(async { Ok("insights-test".into()) })
    }
    fn submit_prompt<'a>(&'a self, _: &'a Id, prompt: &'a str) -> BoxFuture<'a, bool> {
        let prompt = prompt.to_string();
        Box::pin(async move {
            self.prompts.send(prompt).unwrap();
            self.ready
        })
    }
}

async fn host(temp: &std::path::Path, ready: bool) -> (Host, broadcast::Receiver<String>) {
    let data = temp.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let pool = otto_state::open(&data.join("test.db")).await.unwrap();
    let users = otto_state::UsersRepo::new(pool.clone());
    let user = users
        .create("owner", "unused", "Owner", true)
        .await
        .unwrap();
    let workspaces = WorkspacesRepo::new(pool.clone());
    workspaces
        .create("Reports", temp.to_str().unwrap(), &user.id)
        .await
        .unwrap();
    let (events, _) = broadcast::channel(64);
    let (prompts, submitted) = broadcast::channel(4);
    // A harmless real PTY, with no paid agent or provider-home writes.
    let providers = ProviderRegistry::new(Some(&serde_json::json!({
        "insights-test": {"cmd": "/bin/cat", "args": []}
    })));
    let host = Host {
        library: otto_context::Library::new(data.join("library")),
        manager: Arc::new(
            SessionManager::new(
                otto_state::SessionsRepo::new(pool),
                events.clone(),
                providers,
            )
            .with_data_dir(&data),
        ),
        events,
        workspaces,
        prompts,
        ready,
    };
    host.library
        .put_skill("insights", "# Test report skill")
        .unwrap();
    (host, submitted)
}

/// The next `insight_report` cue: id-less, for every open Insights page.
async fn cue(told: &mut broadcast::Receiver<Event>) {
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(10), told.recv())
            .await
            .expect("an insight_report cue")
            .unwrap();
        match event {
            Event::ResourceChanged {
                kind,
                workspace_id,
                id,
                user_id,
                ..
            } if kind == "insight_report" => {
                assert_eq!((workspace_id, id, user_id), (None, None, None));
                return;
            }
            Event::InsightReady { .. } => panic!("no report was written"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn open_pages_hear_when_a_run_starts_and_when_it_is_over() {
    let temp = tempfile::tempdir().unwrap();
    let (host, _submitted) = host(temp.path(), false).await;
    let mut told = host.events.subscribe();
    let ctx: Arc<dyn InsightsCtx> = Arc::new(host.clone());
    let sid = otto_insights::run_insights(
        &ctx,
        Kind::Day,
        1,
        chrono::NaiveDate::from_ymd_opt(2026, 10, 12).unwrap(),
        RunMode::Scheduled,
    )
    .await
    .unwrap()
    .expect("installed skill starts a run");
    cue(&mut told).await;
    // Its TUI never drew: the run is over, and the page must not show it as
    // running until the next visit.
    cue(&mut told).await;
    assert!(host.manager.get(&sid).await.unwrap().archived);
    let more = tokio::time::timeout(std::time::Duration::from_secs(1), cue(&mut told)).await;
    assert!(more.is_err(), "told once each");
}

#[tokio::test]
async fn manual_and_scheduled_runs_launch_in_the_allowed_report_directory() {
    for mode in [RunMode::Manual, RunMode::Scheduled] {
        let temp = tempfile::tempdir().unwrap();
        let (host, mut submitted) = host(temp.path(), true).await;
        let mut told = host.events.subscribe();
        let reports = otto_insights::insights_dir(&host);
        assert!(
            !reports.exists(),
            "first run must create its work directory"
        );
        let host_dyn: Arc<dyn InsightsCtx> = Arc::new(host.clone());
        let result = otto_insights::run_insights(
            &host_dyn,
            Kind::Day,
            1,
            chrono::NaiveDate::from_ymd_opt(2026, 10, 11).unwrap(),
            mode,
        )
        .await;
        assert!(
            result.is_ok(),
            "report launch must pass the configured data-directory guard"
        );
        let sid = result.unwrap().expect("installed skill starts a run");
        let session = host.manager.get(&sid).await.unwrap();
        let prompt = tokio::time::timeout(std::time::Duration::from_secs(5), submitted.recv())
            .await
            .unwrap()
            .unwrap();
        host.manager.kill_session(&sid).await.unwrap();
        assert_eq!(std::path::Path::new(&session.cwd), reports);
        assert!(reports.is_dir());
        assert!(prompt.contains("--as-of 2026-10-11"));
        assert!(prompt.contains(reports.to_str().unwrap()));
        assert_eq!(session.meta["source"], "insights");
        assert!(reports
            .join("daily/completion-daily-20261010_20261010.json")
            .exists());
        cue(&mut told).await;
    }
}
