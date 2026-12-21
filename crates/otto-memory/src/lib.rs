//! otto-memory — a workspace-scoped agent knowledge store with keyword (FTS5)
//! recall. First consumer: the Product section; the core is domain-agnostic
//! (collections), so other areas can adopt it later. The file-backed docs home
//! (Obsidian-style markdown vaults, OKF) lives in the `otto-vault` crate.

pub mod curate;
pub mod freshness;
pub mod governance;
pub mod http;
pub mod ingest;
pub mod remote;
pub mod retrieve;
pub mod service;
pub mod test_support;
pub mod types;
pub mod vault;

pub use curate::{
    build_merged_decision_history, build_merged_decision_history_for_visibility,
    evaluate_temporary_decisions, explain_recall_match, extract_canonical_nomination,
    extract_decision_history, extract_memory_language, extract_memory_repository,
    extract_source_task, extract_source_tasks, extract_temporary_policy,
    extract_transcript_correction, filter_recalled_examples, is_canonical_decision,
    is_excluded_from_injection, is_expired_temporary_decision,
    is_unapproved_or_rejected_correction, matches_language_and_repository, rehearse_recall_local,
    release_has_landed, tokenize_search_terms, CanonicalNomination, CanonicalStatus,
    CorrectionStatus, DecisionHistoryEntry, ExpiredTemporaryDecision, MarkTemporaryReq,
    MatchedTermDetail, NominateCanonicalReq, PrivateScratchReq, ProposeTaskMemoryReq,
    RecallExplanation, RecallRehearsalReq, RecallRehearsalResult, RehearsedMemoryHit,
    ReleaseExpiryReport, SourceTaskProvenance, TemporaryDecisionPolicy, TemporaryDecisionStatus,
    TranscriptCorrectionProposal, TranscriptCorrectionReq, TranscriptExcerptRef,
};
pub use freshness::{
    capture_code_snapshot, provenance_with_code_refs, verify_memory_freshness, CodeRefSnapshot,
    FreshnessVerdict, InvalidationKind, InvalidationReason, QuarantineReport, QuarantinedMemory,
};
pub use governance::{
    ForgetResp, ImportReq, ImportResp, MergeReq, MergeResp, SetStateReq, SplitPart, SplitReq,
    SplitResp, UndoForgetReq, STATE_ACCEPTED, STATE_CONTRADICTED, STATE_QUARANTINED, STATE_STALE,
    STATE_SUGGESTED,
};
pub use http::{router, GraphData, GraphNode, MemoryCtx};
pub use service::MemoryService;
pub use types::*;
