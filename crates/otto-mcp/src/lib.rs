//! `otto-mcp` — the MCP Control Plane engine.
//!
//! Otto here is an **outbound MCP client** (it connects out to registered MCP
//! servers — stdio or remote HTTP), and the home of the **governance
//! pipeline** (`McpService::invoke`) every registered-server tool call funnels
//! through:
//!
//!   allowlist → per-tool permission → policy-as-code → risk/approval gate →
//!   dry-run → execute → (guaranteed) audit → stats.
//!
//! The tail of it (policy-as-code → approval → dry-run → fail-closed audit) is
//! [`governance::run`], which `otto-server`'s `otto.*` entry point
//! (`mcp_outward::governed_invoke`) runs too, with its own stage set.
//!
//! See `docs/features/mcp-control-plane-design.md` (incl. §14 review resolutions)
//! for the threat model and the requirement traceability. The HTTP surface
//! (`api_router`) is wired into `otto-server` via the `McpCtx` trait.

pub mod approval_wait;
pub mod auto_approve;
pub mod capability_review;
pub mod catalog_ops;
pub mod client;
pub mod client_verify;
pub mod code_mode;
pub mod diagnostics;
pub mod governance;
pub mod http;
pub mod oauth;
pub mod outward;
pub mod policy;
pub mod profiles;
pub mod risk;
pub mod service;
pub mod session_control;
mod sse_transport;
pub mod types;
pub mod ui_control_guard;

pub use capability_review::{
    CapabilityChange, CapabilityChangeSeverity, CapabilityDiff, ToolCapabilitySnapshot,
};
pub use catalog_ops::{
    AliasConflictReport, CatalogMigrationComparison, CatalogRefreshQueue,
    CatalogRefreshQueueSnapshot, SavedArgsValidationReport, ServerHandshakeProvenance,
    ServerSchemaProvenanceState, ToolSchemaProvenance, WorkspaceVisibilityExplanation,
};
pub use client::{ServerIsolationConfig, ServerIsolationSnapshot};
pub use client_verify::{
    ClientIdentity, ClientProbeOutcome, ClientRepair, ClientTransport, ClientUpgradeSummary,
    ClientVerificationRecord, ClientVerificationStatus, ClientVerificationTracker,
};
pub use diagnostics::{
    AuthzFailureSummary, CallLatencyBreakdown, DiscoveryVsInvocationCostSummary,
    DryRunBoundaryReport, ScrubbedSupportExport, ToolTailLatencyRow,
};
pub use http::{api_router, outcome_to_resp, McpCtx};
pub use policy::PolicyTraceStep;
pub use service::run_mode::RunMode;
pub use service::{
    canonical_hash, CallerAccess, InvokeCtx, InvokeOutcome, McpService, PendingAuditRow,
};
pub use session_control::{
    CertRotationImpactPreview, ConfigRevisionTracker, ConnectivityDiagnosis,
    ControlPlaneSettingSpec, ExternalClientEntry, ExternalClientInventory, SettingReloadScope,
    StaleSessionReport, TransportHealthBucket,
};
pub use ui_control_guard::{
    AgentUiActionRecord, AgentUiActivityGroup, DrivenPaneEntry, HumanSelectionState,
    PaneFocusIntent, ReclaimAllResult, UiControlGuard,
};

mod outward_clients;
