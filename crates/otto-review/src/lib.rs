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
//! - [`diff`]: unified-diff & `DiffResp` parsing, per-file line ranges,
//!   omission-marker extraction, and lockfile/generated classification.
//! - [`coverage`]: deterministic per-file, per-line, and per-reviewer
//!   [`coverage::ReviewCoverageMap`] with explicit omission explanations.
//! - [`lineage`]: finding-lineage & human-decision carryover across file
//!   renames, reopening only materially changed behavioral conditions.
//! - [`evidence_gate`]: reproducible-evidence blocker promotion gate &
//!   contradictory-review resolver.
//! - [`clustering`]: multi-lens duplicate clustering, first-finder attribution,
//!   summarizer omission recovery, and human report splitting.
//! - [`fix_evidence`]: competing fix comparison, unsafe-fix annotations,
//!   minimal regression tests, verification failure linking, before/after
//!   verification behavior, and rejected-alternative evidence bundles.
//! - [`governance`]: orphaned-branch tracking, accepted-risk expiry, repo-rule
//!   adoption preview, and contradictory-rule detection.
//! - [`scope_hygiene`]: generated-file review caps, binary-vs-text distinction,
//!   and out-of-revision source citation validation.
//! - [`analytics`]: reviewer precision, escaped-defect tracing, lens cost per
//!   confirmed finding, unresolved-only maintainer briefs, and recurring
//!   component defects across releases.
//!
//! otto-server mounts the routes and drives the ctx-bound orchestration.

pub mod analytics;
pub mod clustering;
pub mod contract;
pub mod counts;
pub mod coverage;
pub mod delta;
pub mod diff;
pub mod engine;
pub mod evidence_gate;
pub mod fallback;
pub mod fix_evidence;
pub mod fix_stamp;
pub mod governance;
pub mod handoff;
pub mod history;
pub mod lineage;
pub mod promote;
pub mod prompts;
pub mod resolution;
pub mod restart;
pub mod scope;
pub mod scope_hygiene;
pub mod session;
pub mod skill_bundle;
pub mod summarizer;
pub mod thread_resume;
pub mod thread_run;
pub mod triage;
pub mod verification;
pub mod worktree;

pub mod delivery;
pub mod finding_agent;
pub mod findings;
pub mod pipeline;
pub mod pr_draft;
