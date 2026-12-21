//! otto-context — Otto's library of skills/souls/context and the per-CLI
//! materialization that injects them into claude/codex at session spawn.
//!
//! Implemented per the spec
//! (docs/superpowers/specs/2026-06-13-otto-context-provisioning-design.md).

pub mod config;
pub mod http;
pub mod library;
pub mod materialize;
pub mod memory_brief;
pub mod merge;
pub mod provider_skills;
pub mod provisioner;
pub mod repomap;
pub mod user_skills;

use std::sync::atomic::{AtomicU64, Ordering};

pub use http::{router, ContextCtx};
pub use library::Library;
pub use provisioner::Provisioner;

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
