//! otto-git — local git operations (shelling out to system `git`) and hosted
//! provider clients (GitHub / Bitbucket Cloud / GitLab) plus the axum router
//! implementing contract endpoints #31–#56.

#[cfg(test)]
mod argv_guard_tests;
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
#[cfg(test)]
mod git_relay;
pub mod gitops;
pub mod history;
mod hooks;
pub mod http;
pub mod local;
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

pub use gitops::{backup_repo_status, BackupRepoStatus};
pub use http::{pr_read_router, router, serve_pr_read, GitCtx, PR_READ_PATHS};
pub use local::{
    clone_repo, hardened_command, hardened_std_command, DiffOpts, DiffTarget, LocalGit,
    ResolvedBase,
};
pub use providers::{detect, make_provider, GitProvider, RemoteRef};
pub use types::CiStatus;
