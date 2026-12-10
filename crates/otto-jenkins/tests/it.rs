//! otto-jenkins integration tests consolidated into a single test binary.
#![allow(clippy::disallowed_methods)]

#[path = "catalog_live.rs"]
mod catalog_live;
#[path = "envs.rs"]
mod envs;
#[path = "facts.rs"]
mod facts;
#[path = "inputs.rs"]
mod inputs;
#[path = "perf.rs"]
mod perf;
#[path = "routes.rs"]
mod routes;
#[path = "sandbox.rs"]
mod sandbox;
#[path = "sandbox_reads.rs"]
mod sandbox_reads;
#[path = "sandbox_replay.rs"]
mod sandbox_replay;
#[path = "sandbox_rules.rs"]
mod sandbox_rules;
