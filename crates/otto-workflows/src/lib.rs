//! Workflow engine building blocks with no server dependency.
//!
//! Split out of the otto-server god-crate: everything here is pure (or talks
//! only to `otto-state`), so it compiles — and its tests run — without
//! rebuilding otto-server. The engine (`otto_server::workflow_engine`) and the
//! routes re-use these through `crate::workflow_*` aliases in otto-server.

pub mod approval;
pub mod attachments;
pub mod bindings;
pub mod catalog;
pub mod chat;
pub mod chat_rejected;
pub mod chat_resolve;
pub mod chat_status;
pub mod check_resume;
pub mod check_run;
pub mod checkout;
pub mod checkout_run;
pub mod checkpoint;
pub mod context;
pub mod correction;
pub mod criteria;
pub mod deliverables;
pub mod goal;
pub mod goal_progress;
pub mod hold;
pub mod http;
pub mod location;
pub mod optimize;
pub mod post_comments;
pub mod pr_operation;
pub mod prepare;
pub mod prompt_edit;
pub mod rereview;
pub mod retry;
pub mod review_context;
pub mod review_history;
pub mod review_parallel;
pub mod review_plan;
pub mod review_retry;
pub mod review_scoring;
pub mod review_targets;
pub mod run_queue;
pub mod run_refs;
pub mod run_state;
pub mod run_worktrees;
pub mod script_run;
pub mod steering;
pub mod templates;
pub mod trigger_outcome;
pub mod triggers;
pub mod validation;

// The pure engine core (engine.md §13.1): run order and node decisions, the
// restart policy, the scheduler's decision core and the run overview.
pub mod graph;
pub mod overview;
pub mod resume;
pub mod schedule;
pub mod step_util;

use otto_core::domain::Workspace;
use otto_core::event::Event;
use otto_core::workflows::{RunScope, Workflow};
use otto_core::Id;
use otto_state::{DbPool, IssuesRepo, WorkspacesRepo};
use serde_json::Value;
use tokio::sync::broadcast;

/// Boxed `Send` future returned by async [`WorkflowCtx`] methods.
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// What this crate needs from the daemon. Implemented by otto-server's
/// `ServerCtx`; derived from the `ctx.` uses of the moved code (the event
/// trigger listener, chat trigger, `prepare_context` helpers) — grow it only as more of the engine moves here.
pub trait WorkflowCtx: Send + Sync + 'static {
    /// Clone this context behind an `Arc<dyn WorkflowCtx>` for spawned tasks.
    fn clone_arc(&self) -> std::sync::Arc<dyn WorkflowCtx>;
    /// The daemon state DB (workflows, triggers, runs).
    fn pool(&self) -> &DbPool;
    /// The daemon data dir (runs' context dirs live under it).
    fn data_dir(&self) -> &std::path::Path;
    /// The daemon event bus (subscribed to by the event-trigger listener).
    fn events(&self) -> &broadcast::Sender<Event>;
    /// Workspace lookups (a run executes in its workflow's workspace).
    fn workspaces(&self) -> &WorkspacesRepo;
    /// Issue-tracker accounts (`prepare_context` resolves its Jira account).
    fn issues_store(&self) -> &IssuesRepo;
    /// The adapter a dequeued run's "Started" post goes out through
    /// ([`run_queue::announce_dequeued`]).
    fn outbound(
        &self,
    ) -> &std::sync::Arc<dyn otto_channels::improve_notify::OutboundAdapterFactory>;
    /// Drive an already-admitted run on a background task — the engine's
    /// `spawn_run` entry point (it still lives in otto-server).
    fn spawn_run(&self, ws: Workspace, wf: Workflow, run_id: Id, input: Value, scope: RunScope);
    /// Ask the engine to skip `node_id`, the step `run_id` is currently on
    /// (the chat `skip` command). Consume-once; the engine's per-node poll
    /// picks it up.
    fn request_skip_current(&self, run_id: &str, node_id: &str);
    /// S3-302: refuse a run whose caller-given location (`working_directory`,
    /// `repos`, `repo_id`) is not a repo registered in Otto (any workspace, or a
    /// linked worktree of one) or `ws`'s root, or a path inside them. `Err`
    /// carries the user-facing reason.
    fn check_run_location<'a>(
        &'a self,
        ws: &'a Workspace,
        input: &'a Value,
    ) -> BoxFut<'a, Result<(), String>>;
    /// The names of a chat run's origin (sender, conversation, the message's
    /// permalink), resolved by the daemon through the receiving integration
    /// and stored in the run's input when it is created. Default: none.
    fn origin_names<'a>(
        &'a self,
        _input: &'a Value,
    ) -> BoxFut<'a, otto_channels::slack_names::OriginNames> {
        Box::pin(async { Default::default() })
    }
}
