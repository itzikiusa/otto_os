//! otto-agent-protocol — the structured agent runtime (design
//! `docs/features/threads-structured-runtime.md`).
//!
//! Agent CLIs run as child processes speaking a structured stdio protocol
//! (Claude Code stream-json, Codex app-server, ACP) instead of inside a PTY.
//! One sans-IO [`StructuredDriver`] per provider translates that protocol into
//! Otto's normalized event stream (`otto_core::agent_runtime`); the
//! [`AgentRuntime`] owns the processes, sequences events into a per-session
//! replay ring, persists finished turns, and enforces one turn at a time.
//! Spawns go through the PTY sessions' own safety pipeline
//! (`SessionManager::prepare_runtime_spawn`: cwd refusal, folder trust,
//! context, Seatbelt) via [`RuntimeHost`].
//!
//! Design ported from T3 Code (MIT, Copyright (c) 2026 T3 Tools Inc.); see
//! the design doc for the file-by-file mapping. Drivers: [`claude`] (the
//! Agent SDK's stream-json control protocol against `claude`), [`codex`]
//! (`codex app-server`) and [`acp`] (Gemini `gemini --acp`, Grok `grok …
//! agent stdio`, Antigravity `agy acp`, opencode `opencode acp`).

pub mod acp;
pub(crate) mod acp_sideband;
pub mod attention;
pub mod claude;
pub mod codex;
pub(crate) mod diff_compact;
pub mod driver;
#[cfg(any(test, feature = "test-util"))]
pub mod fake_io;
#[cfg(any(test, feature = "test-util"))]
pub mod fake_script;
/// The fake agents' programs (the `otto-fake-*` binaries are thin mains over them).
#[cfg(any(test, feature = "test-util"))]
pub mod fakes {
    pub mod agent;
    pub mod claude;
    pub mod codex;
}
pub mod holder;
pub mod host;
mod http;
mod native_work;
pub mod pi;
pub mod process;
mod questions;
pub mod ring;
pub mod runtime;
#[cfg(any(test, feature = "test-util"))]
pub mod scripted;
pub mod step_runner;
mod tool_images;
#[cfg(test)]
mod tool_images_tests;

use std::sync::Arc;

use axum::Router;
use otto_core::auth::{AuthContext, RoleChecker};

pub use acp_sideband::confinement::validate_confined_tail_path;
pub use driver::{
    ActiveTailChunk, ActiveTailKind, ActiveTailSource, ChildSignal, ClientOp, DriverError,
    DriverEvent, DriverFactory, DriverStep, LaunchContext, LaunchSpec, McpDelivery, McpServerDef,
    SidebandPayload, SidebandPoll, SidebandResumeSeed, SidebandSource, StructuredDriver,
};
pub use host::{RuntimeHost, SessionManagerHost};
pub use http::drafts::validate_attachment_bytes;
pub use runtime::{
    answer_secret_request, apply_in_place_ack, apply_reasoning_acknowledgement,
    attribute_native_login_failure, build_handoff_with_options, builtin_fixtures_for,
    compare_account_quotas, compare_subagent_tool_availability,
    compare_time_to_first_useful_response, competing_writers_notice, confirm_effort_mapping,
    delegated_worktree_notice, delegated_worktree_task_context, destination_allowance,
    detect_competing_writers, detect_removed_scheduled_model, diff_native_profile_overrides,
    estimate_tokens, estimate_tokens_for_destination, estimate_tokens_with_bpe_or_fallback,
    estimate_tokens_with_tokenizer, evaluate_account_health_probes, evaluate_fallback_billing,
    evaluate_provider_switch_controls, evaluate_workspace_account_pin, export_conversation_history,
    extract_control_requirements, identify_affected_jobs, is_writable_session,
    known_adapter_profiles, mark_reasoning_unacknowledged, migrate_jobs_and_retire_account,
    model_context_window, model_supports_vision, pending_secret_requests,
    pinned_decisions_from_meta, preview_account_handoff, propose_effort_mapping,
    record_quota_probe, record_reasoning_request, rename_account_display_name,
    report_adapter_executable, report_all_adapter_executables,
    report_configured_adapter_executable, request_in_place_change, resolve_account_by_alias,
    resolve_destination_tokenizer, resolve_worktree_identity, settle_archived_entity_json,
    suggest_equivalent_models, trace_account_lineage, validate_question_payload, AccountBoundJob,
    AccountGovernanceState, AccountGovernanceStore, AccountHandoffPreview,
    AccountHandoffPreviewRequest, AccountHealthComposite, AccountHistorySegment, AccountHop,
    AccountHopKind, AccountIdentity, AccountLifecycleStatus, AccountLineageTrace,
    AccountPinVerdict, AccountProbeReport, AccountProfileEntry, AccountQuotaComparisonRow,
    AccountQuotaSnapshot, AccountRetirementError, AccountRetirementReceipt, ActiveAdapterRecord,
    AdapterActivationGate, AdapterCandidate, AdapterExecutableReport, Adopted, AffectedJobEntry,
    AgentRuntime, AliasRenameResult, BillingArrangement, BillingBoundarySeverity,
    BlockedImageReattach, BpeVocabulary, CapabilityId, CatalogModelDescriptor, CatalogProbeResult,
    CatalogProbeStatus, CompetingWriter, CompetingWriterPolicy, CompetingWritersReport,
    ConfiguredAdapterEntry, ConfiguredProviderSlot, ContractMismatch, ControlKind,
    ControlRequirement, ControlSupport, DelegatedPeerOutcome, DelegatedWorktreeProvisionResult,
    DelegatedWorktreeProvisioner, DelegatedWorktreeRecord, DelegatedWorktreeRequest,
    DestinationAllowance, DestinationTarget, DestinationTokenizer, DisqualifiedModelCandidate,
    DriverBuilder, EffortMappingDirection, EffortMappingOutcome, EffortMappingProposal, Ended,
    EquivalentModelReport, EquivalentModelSuggestion, EventExpectation, ExecutableResolutionSource,
    ExportedAccountLabel, ExportedConversationHistory, ExportedTurnRecord, FallbackBillingFlag,
    FallbackBillingProfile, FirstUsefulResponseSample, FixtureLaunch, FixtureResult, FixtureStep,
    HandoffBudgetReport, HandoffOptions, HandoffPlan, InPlaceAdapterAck, InPlaceChangeOutcome,
    InPlaceChangeRequest, InPlaceSessionState, JobImpactSeverity, JobKind, JobMigrationRecord,
    JsonFieldExpectation, LoginFailureCategory, McpDeliverySupport, MismatchKind, ModelModality,
    ModelTier, NativeLoginFailureRecord, OmittedPinnedDecision, OmittedTurnPreview,
    PendingInPlaceChange, PinnedDecision, PinnedOverflowPolicy, PreservedConversationState,
    ProfileChangeAction, ProfileChangeImpactReport, ProfileNonSecretSettings,
    ProfileOverrideReport, ProfileSettingOverride, ProviderAccountAliasRecord,
    ProviderCapabilities, ProviderInteractionFixture, ProviderLatencySummary, ProviderSwitchCheck,
    ProviderSwitchConflict, ProviderSwitchOutcome, ProviderToolSurface, QuestionWireContract,
    QuestionWireFormat, QuotaFreshness, ReasoningAckRecord, ReasoningAckStatus, ReattachedImageRef,
    RehearsalOutcome, RehearsalReceipt, RehearsalReport, ResponseSampleOutcome, RuntimeConfig,
    ScheduledModelBinding, ScheduledModelLaunchCheck, ScheduledModelStatus, SettledTurn,
    SignInProbeResult, SignInProbeStatus, StagedTurnContext, SubagentToolCandidateReport,
    SubagentToolComparisonReport, SubagentToolRequirements, SwitchPreviewReq, SwitchPreviewResp,
    SwitchTransferOptions, TokenizerEstimate, TurnContextHook, TurnImageRef, TurnOpts,
    UnmetControl, UpgradeRehearsalRunner, WorkspaceAccountDecision, WorkspaceAccountPinPolicy,
    WorktreeIdentity, WorktreeProvisionFallbackCode, AUTO_TURN_GRACE, BACKGROUND_LIMIT,
    COMPETING_WRITERS_META_KEY, COMPETING_WRITER_POLICY_META_KEY, DEFAULT_CONTEXT_WINDOW_TOKENS,
    DEFAULT_HANDOFF_BUDGET_TOKENS, DELEGATED_BRANCH_PREFIX, DELEGATED_WORKTREE_META_KEY,
    HANDOFF_WINDOW_DIVISOR, MAX_HANDOFF_TOKENS, MAX_OUTPUT_HEADROOM_TOKENS, MIN_HANDOFF_TOKENS,
    PROVIDER_SWITCH_CONFLICT_CODE, REQUIRED_CONTROLS_META_KEY, WORKTREE_ISOLATION_META_KEY,
};

/// The daemon surface the `/runtime-sessions` router runs against
/// (otto-server's impl: `modules/ctx_impls.rs`).
pub trait RuntimeCtx: Send + Sync + 'static {
    fn agent_runtime(&self) -> &AgentRuntime;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    /// A person's own credential (not an agent session's, MCP or share token).
    fn is_human(&self, auth: &AuthContext) -> bool;
}

impl RuntimeCtx for Arc<dyn RuntimeCtx> {
    fn agent_runtime(&self) -> &AgentRuntime {
        (**self).agent_runtime()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn is_human(&self, auth: &AuthContext) -> bool {
        (**self).is_human(auth)
    }
}

/// All `/runtime-sessions` routes (handler-relative; nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn RuntimeCtx>) -> Router {
    http::api_router(ctx)
}

/// The production driver set — the providers T3 Code drives over a
/// structured protocol: Claude (Agent SDK transport), Codex (app-server),
/// Gemini, Grok, Antigravity (`agy acp`), opencode and Muse (ACP), pi (its
/// RPC mode). A missing CLI fails the spawn, not the create.
pub fn default_drivers() -> Arc<dyn DriverFactory> {
    use otto_core::agent_runtime::RuntimeProvider;
    Arc::new(
        |provider: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> {
            Some(match provider {
                RuntimeProvider::Claude => Box::new(claude::ClaudeDriver::new()),
                RuntimeProvider::Codex => Box::new(codex::CodexDriver::with_program("codex")),
                RuntimeProvider::Gemini => Box::new(acp::AcpDriver::gemini("gemini")),
                RuntimeProvider::Grok => Box::new(acp::AcpDriver::grok()),
                RuntimeProvider::Agy => Box::new(acp::AcpDriver::agy("agy")),
                RuntimeProvider::Opencode => Box::new(acp::AcpDriver::opencode()),
                RuntimeProvider::Pi => Box::new(pi::PiDriver::with_program("pi")),
                RuntimeProvider::Muse => Box::new(acp::AcpDriver::muse("muse")),
            })
        },
    )
}

/// The daemon's runtime: SessionManager safety, `publish` for WS delivery
/// (otto-server passes its `publish_stream`: streaming events to the sockets,
/// anything else — the attention notices — onto the bus).
/// Attachments live under `<data_dir>/runtime-attachments`.
pub fn daemon_runtime(
    pool: otto_state::DbPool,
    manager: Arc<otto_sessions::SessionManager>,
    data_dir: &std::path::Path,
    publish: impl Fn(otto_core::event::Event) + Send + Sync + 'static,
) -> AgentRuntime {
    let publish: attention::Publish = Arc::new(publish);
    let inner = SessionManagerHost {
        manager,
        workspaces: otto_state::WorkspacesRepo::new(pool.clone()),
        publish: Box::new({
            let publish = Arc::clone(&publish);
            move |e| publish(e)
        }),
        notices: attention::AttentionNotices::new(
            otto_state::NotificationsRepo::new(pool.clone()),
            publish,
        ),
    };
    let host = host::DaemonHost {
        inner,
        pool: pool.clone(),
        data_dir: data_dir.to_path_buf(),
    };
    let gate = Arc::new(AdapterActivationGate::with_defaults());
    AgentRuntime::with_activation_gate(
        otto_state::AgentRuntimeRepo::new(pool),
        Arc::new(host),
        gate,
        RuntimeConfig {
            attachments_dir: data_dir.join("runtime-attachments"),
            holders_dir: Some(data_dir.join("runtime-holders")),
            ..RuntimeConfig::default()
        },
    )
}
