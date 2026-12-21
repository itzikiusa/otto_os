//! otto-context — Otto's library of skills/souls/context and the per-CLI
//! materialization that injects them into claude/codex at session spawn.
//!
//! Implemented per the spec
//! (docs/superpowers/specs/2026-06-13-otto-context-provisioning-design.md).

pub mod config;
pub mod conflicts;
pub mod decision_delta;
pub mod http;
pub mod inspect;
pub mod library;
pub mod materialize;
pub mod memory_brief;
pub mod merge;
pub mod provider_skills;
pub mod provisioner;
pub mod repomap;
pub mod user_skills;

use std::sync::atomic::{AtomicU64, Ordering};

pub use conflicts::{
    ConflictReport, ConflictResolution, ConflictSeverity, InstructionConflict, InstructionOrigin,
    InstructionScope, InstructionSource,
};
pub use decision_delta::{
    build_decision_delta, global_decision_tracker, AppliedDecisionVersion, AppliedTurnUpdate,
    DecisionDeltaPacket, DecisionSnapshot, RuleChangeKind, RuleDiffLine, SectionDelta,
    SessionDecisionTracker, TurnDecisionOutcome, UpdateConsentState,
};
pub use http::{router, ContextCtx};
pub use inspect::{
    apply_one_turn_omission, apply_request_budget_reservation, audit_vault_references,
    capture_agent_context_fingerprint, capture_launched_bundle, classify_reference_contributions,
    compare_with_disk_bundle, compare_with_launched_bundle, compute_section_token_breakdown,
    compute_section_token_breakdown_with_budget, content_fingerprint, detect_duplicate_skill_rules,
    detect_parent_child_drift, diagnose_skipped_provider_context,
    diagnose_skipped_provider_context_with_bytes, estimate_repeated_injection_cost,
    estimate_tokens, global_omission_registry, list_workspace_agent_fingerprints,
    load_agent_fingerprint, load_persisted_launched_bundle, persist_agent_fingerprint,
    persist_launched_bundle, preview_provider_instruction_order,
    preview_provider_instruction_order_with_budget, preview_providers_side_by_side,
    reference_reads_path, scan_ignored_context_files, workspace_section_token_breakdown,
    workspace_section_token_breakdown_with_budget, AgentContextFingerprint, BudgetedContextPlan,
    BudgetedSectionOutcome, BundleComparison, BundleSectionDiff, BundleSectionFingerprint,
    ContextDriftItem, ContextDriftReport, ContextTokenBreakdown, CostSeverity, DriftSeverity,
    DuplicateSkillRule, DuplicateSkillRuleReport, ExclusionReason, IgnoredContextFile,
    IgnoredFilesReport, InstructionOrderItem, LaunchedBundleRecord, OneTurnOmission,
    OneTurnOmissionRegistry, OrderDifference, ProviderInstructionOrder, ProviderSkipDiagnostic,
    ReferenceAuditStatus, ReferenceContribution, ReferenceContributionMode, ReferenceReadLedger,
    ReferenceReadRecord, ReferenceReadStatus, RepeatedInjectionCostEstimate,
    RepeatedInjectionCostInput, RequestBudgetReservation, SectionTokenUsage,
    SideBySideOrderPreview, SkillRuleOccurrence, SkippedContextItem, VaultReferenceAudit,
};
pub use library::Library;
pub use materialize::ContextSection;
pub use provisioner::{LaunchBlockedByConflicts, PreparedTurnContext, Provisioner};

/// Monotonic in-process revision bumped whenever the context library (skills,
/// souls, context snippets, default soul) or workspace context settings change.
/// Lets [`Provisioner`] skip redundant `dir_fingerprint` / `materialize` work
/// on dormant session resumes when nothing has changed.
static CONTEXT_REVISION: AtomicU64 = AtomicU64::new(1);

pub fn context_revision() -> u64 {
    CONTEXT_REVISION.load(Ordering::Acquire)
}

pub fn bump_context_revision() -> u64 {
    CONTEXT_REVISION.fetch_add(1, Ordering::AcqRel) + 1
}
