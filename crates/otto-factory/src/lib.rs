//! Factory (slice 1): durable work items tracked through
//! spec → plan → build → verify → review → ship, each backed by one
//! otto-flows run (the engine). The item keeps what outlives the run: the
//! person's request, the gates and who resolved them, the log, accepted
//! findings (migration 0313). `machine` derives gates and state purely from
//! the run's snapshot; `service` keeps each item in step with its run (the
//! flows broadcast, coalesced) and sends `factory_item_updated`; `http` is
//! the `/factory` router behind [`FactoryCtx`] (otto-server's
//! `modules/ctx_impls.rs`). Slice 1 never merges or deploys, and never
//! opens a pull request without a person's confirmation.
//!
//! `place` says where an item may work, `config` and `plan` what it runs
//! with, `queue` when it starts (`hold` when nothing can), `settings` holds the workspace's defaults.

mod actions;
mod again;
mod attempts;
mod base;
pub mod config;
mod detail;
mod files;
mod hold;
pub mod honest;
mod http;
pub mod machine;
pub mod mapping;
mod notices;
mod place;
mod plan;
mod queue;
mod scan;
pub mod service;
mod settings;
pub mod store;
pub mod types;

pub use place::search_home_for_tests;

use std::sync::Arc;

use axum::Router;
use otto_core::event::Event;
use otto_state::DbPool;
use tokio::sync::broadcast;

pub use place::Asker;
pub use service::Factory;

/// What the host gives Factory: the Thread Flows host (its service, roles
/// and repositories), the database and the event bus.
pub trait FactoryCtx: Send + Sync + 'static {
    fn flows_ctx(&self) -> &dyn otto_flows::FlowsCtx;
    fn pool(&self) -> DbPool;
    fn events(&self) -> &broadcast::Sender<Event>;
    /// The process is on its way out: a start cut short now is the next
    /// boot's to finish or give back.
    fn exiting(&self) -> bool {
        false
    }
}

/// The `/factory` routes; also starts following the flows broadcast.
pub fn api_router(ctx: Arc<dyn FactoryCtx>) -> Router {
    http::router(Factory::new(ctx))
}
