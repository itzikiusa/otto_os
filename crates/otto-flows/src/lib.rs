//! Persistent Thread Flows orchestration on the structured agent runtime.

mod api;
mod api_checks;
mod engine;
pub mod executor;
pub mod heavy_lock;
pub mod insights;
mod playbooks;
pub mod presets;
mod pull_request;
pub mod security;
mod service;
mod service_insights;
mod store;
mod token_opt;
pub mod types;
mod watchdog;

pub use api::{FlowRepo, FlowsCtx, api_router};
pub use executor::{FlowAgentExecutor, RuntimeFlowExecutor, UsageResetsLookup};
pub use security::{SecurityHost, SecurityRunConfig};
pub use service::FlowsService;
pub use store::StoreContentionMetrics;

/// Apply the Agents feature grant before distributing flow row bodies on WS.
pub async fn can_view_event(
    event: &otto_core::event::Event,
    user: &otto_core::domain::User,
    grants: otto_state::GrantsRepo,
) -> bool {
    use otto_core::domain::{Capability, Feature, SCRATCH_WORKSPACE_ID};
    let otto_core::event::Event::ThreadFlowUpdated { workspace_id, .. } = event else {
        return true;
    };
    user.is_root
        || (workspace_id != SCRATCH_WORKSPACE_ID
            && grants
                .capability_of(user, Feature::Agents)
                .await
                .is_ok_and(|cap| cap >= Capability::View))
}
