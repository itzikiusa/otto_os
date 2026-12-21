//! otto-product — Product Story Analysis feature crate.
//!
//! Exposes:
//! - [`types`] — request DTOs and response types (not in otto-core).
//! - [`http`] — the [`ProductCtx`] trait and [`router`] function.
//! - [`service`] — [`ProductService`] (Phase 1 stub; Phase 2 fills methods).
//! - [`analysis`] — the analyze / rewrite / generate-tests / generate-plan /
//!   retry / stop / approve handlers that launch the runners.
//! - [`run`] — the analysis / rewrite / test-gen / plan-gen runners, driven
//!   through the host's [`ProductRunHost`] (see [`host`]).
//! - [`refine`] / [`chat`] / [`media`] — the story-studio handlers (the story
//!   Chat, the read-only earlier discovery chats, attachments + annotations),
//!   driven through [`ProductStudioHost`]; [`chat_actions`] applies the Chat's
//!   cards and [`chat_draft`] saves a proposed body as a suggestion.
//! - [`design_format`] / [`design_scene3d`] — the design artifact formats and
//!   the `scene3d` validator + Blender-script generator.
//! - [`watcher`] — the story watcher (Jira/Confluence comment reconcile).

mod agent_attempt;
pub mod analysis;
pub mod chat;
pub mod chat_actions;
pub mod chat_draft;
pub mod delivery_intel;
pub mod design_format;
pub mod design_scene3d;
pub mod discovery_intel;
pub mod extract;
pub mod host;
pub mod http;
pub mod media;
pub mod memory_facade;
pub mod plan_impact;
pub mod provenance;
pub mod publish_guard;
pub mod refine;
pub mod run;
pub mod service;
pub use otto_skills::product as skills;
pub mod story_lifecycle;
pub mod story_quality;
mod studio_turn;
pub mod types;
pub mod watcher;

pub use host::{BudgetGate, ProductRunHost, ProductStudioHost};
pub use http::{router, studio_router, ProductCtx};
pub use memory_facade::ProductMemory;
pub use otto_skills::product::{analysis_lenses, seed_skills, skill_body, SKILL_NAMES};
pub use service::{build_watch_cursor, validate_tree_kind, CommentInfo, ProductService};
