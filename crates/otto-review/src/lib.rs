//! otto-review — the multi-agent code-review engine.
//!
//! - [`session`]: runs one reviewer as a real, openable PTY session (prompt
//!   injection, findings-file capture, recovery, lens files).
//! - [`summarizer`]: the managed summarizer lifecycle.
//! - [`thread_run`]: the same agents as runtime threads, through the shared
//!   step runner (the default runner; the terminal path stays behind it).
//! - [`fallback`]: the deterministic summarizer floor.
//! - [`worktree`]: isolated PR-head checkouts for review runs.
//! - [`engine`]: the pure core — diff rendering, config defaults + budgets,
//!   fan-out / orchestrator expansion, reviewer prompts, draft-comment parsing,
//!   severity and run-completeness rules.
//!
//! - [`contract`]: the canonical example answer of every agent-output format
//!   and the allowed-value lists the prompts and the readers share.
//!
//! otto-server mounts the routes and drives the ctx-bound orchestration.

pub mod contract;
pub mod counts;
pub mod delta;
pub mod engine;
pub mod fallback;
pub mod fix_stamp;
pub mod handoff;
pub mod history;
pub mod promote;
pub mod prompts;
pub mod resolution;
pub mod restart;
pub mod scope;
pub mod session;
pub mod skill_bundle;
pub mod summarizer;
pub mod thread_resume;
pub mod thread_run;
pub mod triage;
pub mod verification;
pub mod worktree;
