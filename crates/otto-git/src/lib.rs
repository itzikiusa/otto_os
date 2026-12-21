//! otto-git — local git operations (shelling out to system `git`) and hosted
//! provider clients (GitHub / Bitbucket Cloud / GitLab) plus the axum router
//! implementing contract endpoints #31–#56.

#[cfg(test)]
mod argv_guard_tests;
pub mod branch_recovery;
pub mod branch_sync;
pub mod causal_diff;
mod clone;
pub mod collections;
#[cfg(test)]
mod config_hardening_tests;
mod diff_cache;
#[cfg(test)]
mod diff_tests;
pub mod draft_prompt;
mod fast_cache;
pub(crate) mod focus_prs;
pub mod git_insights;
pub mod git_recovery_insights;
#[cfg(test)]
mod git_relay;
pub mod gitops;
pub mod history;
mod hooks;
pub mod http;
pub mod local;
pub mod multi_repo_rehearsal;
pub mod ops;
mod output_noise;
pub mod parse;
pub mod patch;
#[cfg(test)]
mod perf_wave2_tests;
pub mod plumbing;
pub mod pr_branch_update;
pub mod pr_checks;
pub mod pr_reactions;
pub mod pr_reviewers;
mod pr_ws;
pub mod preflight;
pub mod providers;
pub mod push;
mod push_outlook;
pub mod recovery;
mod remote_url;
#[cfg(test)]
mod spawn_budget_tests;
mod stash_identity;
mod status_cache;
pub mod transport;
pub mod types;
mod untracked;
pub mod watch;
mod working_diff;
mod worktree_cache;
mod worktree_changes;
mod worktree_probe;
pub mod worktree_ready;

pub use branch_recovery::{
    capture_branch_operation_journal, clear_branch_operation_journal,
    inspect_interrupted_operation, inspect_interrupted_operation_with_stash,
    load_branch_operation_journal, plan_recovery_restoration, record_journal_stash,
    restore_interrupted_operation, BranchOperationJournal, ConflictStageEntry, GitOperationMarkers,
    InterruptedOperationInventory, InterruptedOperationKind, PreservedUnresolvedFile, RecoveryPlan,
    RecoveryRestoreOptions, RecoveryRestoreResult, StagedEntry, StashInventory, UnresolvedHandling,
    UnresolvedPath, DEFAULT_STAGED_DIFF_CAP,
};
pub use git_insights::{
    analyze_branch_filter_ancestry, check_dirty_submodules_before_checkout,
    compare_branches_excluding_cherry_picks, explain_squash_landed_branch,
    export_staged_only_patch, group_manifest_and_lockfile_changes, link_locked_worktree_owners,
    measure_worktree_build_disk_usage, preview_first_push_tracking,
    preview_submodule_pointer_changes, resolve_pinned_comparison_base, trace_file_renames,
    AgentWorktreeSession, BranchFilterAncestryImpact, BranchLandedMechanism, BuildArtifactDirUsage,
    CherryAwareBranchComparison, CherryCompareCommit, DirtySubmoduleCheckoutReport,
    DirtySubmoduleEntry, FileRenameStep, FileRenameTrace, FirstPushTrackingPreview,
    FlattenedMergeNote, LockedWorktreeOwnership, NestedCommitSummary, PinnedComparisonResult,
    SemanticChangeGroup, SemanticManifestGrouping, SquashLandedExplanation, StagedPatchExport,
    SubmodulePointerDirection, SubmodulePointerPreview, WorktreeBuildDiskUsage,
    DEFAULT_BUILD_OUTPUT_DIRS,
};
pub use git_recovery_insights::{
    analyze_conflict_region_whitespace, classify_whitespace_conflict_regions,
    compare_stash_against_base_and_current, estimate_bisect_rounds_after_skips,
    explain_conflict_common_ancestor, find_unreachable_reflog_work,
    inspect_effective_commit_identity, inspect_stash_removed_paths, load_last_unresolved_conflict,
    record_last_unresolved_conflict, resolve_reopen_conflict_target,
    track_bisect_environment_changes, BisectEnvChangeItem, BisectEnvironmentDiff,
    BisectSkipEstimate, ConflictAncestorExplanation, ConflictRegionWhitespaceAnalysis,
    EffectiveCommitIdentity, LastUnresolvedConflictState, ReadOnlyReflogScan, StashDualComparison,
    StashRemovedPathsEntry, UnreachableReflogEntry, WhitespaceDiffKind,
};
pub use gitops::{backup_repo_status, BackupRepoStatus};
pub use http::{pr_read_router, router, serve_pr_read, GitCtx, PR_READ_PATHS};
pub use local::{
    clone_repo, hardened_command, hardened_std_command, DiffOpts, DiffTarget, LocalGit,
    ResolvedBase,
};
pub use multi_repo_rehearsal::{
    apply_rehearsed_updates, rehearse_multi_repo_update, AppliedRepoOutcome, ApplyRehearsalOptions,
    MultiRepoApplyEntry, MultiRepoApplyReport, MultiRepoRehearsalReport, RepoRehearsalEntry,
    RepoRehearsalOutcome, RepoUpdateSpec, UpdateStrategy,
};
pub use providers::{detect, make_provider, GitProvider, RemoteRef};
pub use types::CiStatus;
pub use worktree_ready::{
    cleanup_delegated_worktree, delegated_branch_name, delegated_short_id,
    inspect_delegated_worktree, provision_delegated_worktree, try_provision_delegated_worktree,
    DelegatedWorktreeCleanup, DelegatedWorktreeDirtySummary, DelegatedWorktreeInspection,
    DelegatedWorktreeMeta, DelegatedWorktreeOutcome, DelegatedWorktreeSpec,
    ProvisionedDelegatedWorktree, WorktreeFallbackCode, DEFAULT_INSPECT_DIFF_CAP,
    DELEGATED_BRANCH_PREFIX, DELEGATED_WORKTREE_META_KEY,
};
