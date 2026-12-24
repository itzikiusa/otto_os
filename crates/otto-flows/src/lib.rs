//! Persistent Thread Flows orchestration on the structured agent runtime.

mod api;
mod api_checks;
mod branch;
mod command_rules;
mod command_words;
mod engine;
pub mod executor;
pub mod factory_hooks;
mod factory_work;
pub mod heavy_lock;
pub mod plan;
mod playbooks;
pub mod presets;
mod pull_request;
pub mod security;
mod service;
mod spend;
mod store;
mod token_opt;
pub mod types;
mod watchdog;

pub use api::{FlowRepo, FlowsCtx, api_router, opens_threads};
pub use engine::CheckHost;
pub use engine::outcome::plain_reason;
pub use executor::{FlowAgentExecutor, RuntimeFlowExecutor};
pub use security::{SecurityHost, SecurityRunConfig};
pub use service::FlowsService;

/// Apply the feature grant before distributing flow row bodies, Factory item
/// updates and what agents read in databases on WS. `owner` tells whose a
/// session is: one without a workspace is only its own person's.
pub async fn can_view_event(
    event: &otto_core::event::Event,
    user: &otto_core::domain::User,
    grants: otto_state::GrantsRepo,
    owner: impl AsyncFnOnce(&otto_core::Id) -> Option<otto_core::Id>,
) -> bool {
    use otto_core::domain::{Capability, Feature, SCRATCH_WORKSPACE_ID};
    use otto_core::event::Event;
    // A Factory item is a view of its flow run: the same rule.
    let (workspace_id, feature) = match event {
        Event::ThreadFlowUpdated { workspace_id, .. }
        | Event::FactoryItemUpdated { workspace_id, .. } => (workspace_id, Feature::Agents),
        // Statements and rows: what the Database page itself asks for.
        Event::DbMcpActivity { workspace_id, .. } => (workspace_id, Feature::Database),
        _ => return true,
    };
    if user.is_root {
        return true;
    }
    if workspace_id == SCRATCH_WORKSPACE_ID {
        let Event::DbMcpActivity {
            session_id: Some(session),
            ..
        } = event
        else {
            return false;
        };
        if owner(session).await.as_ref() != Some(&user.id) {
            return false;
        }
    }
    grants
        .capability_of(user, feature)
        .await
        .is_ok_and(|cap| cap >= Capability::View)
}
