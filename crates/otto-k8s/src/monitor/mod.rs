//! Monitoring: user-defined pod probes → ClickHouse samples, restart
//! classification, dashboard queries and the `k8s_health` aggregate.
//! See `docs/superpowers/specs/2026-09-05-k8s-monitoring-dashboard-design.md`.
//!
//! | module | responsibility |
//! |---|---|
//! | [`schema`] | ClickHouse DDL (raw + rollup tiers + views), one-time backfill, per-cluster purge |
//! | [`probes`] | config model, validation, globs, exclusions, presets |
//! | [`parse`] | prometheus text / JSON-mapping / health parsers → `Sample`s |
//! | [`scrape`] | transport pick (API-server proxy vs port-forward) + HTTP fetch |
//! | [`gateway`] | the per-cluster long-lived `kubectl proxy` the proxy transport uses |
//! | [`classify`] | pod snapshots, diff, restart / churn classification |
//! | [`collector`] | one cycle + the per-cluster loop |
//! | [`wide`] | the one-row-per-pod-per-cycle wide row + reset-aware counter increments |
//! | [`queries`] | ClickHouse SQL builders + the rollup-tier planner ([`queries::Span`]) |
//! | [`cache`] | dashboard read cache + single-flight |
//! | [`latest`] | the newest typed pod snapshot per cluster (no per-request JSON parse) |
//! | [`health`] | the compact `k8s_health` digest |
//! | [`http`] | `/k8s/monitor/*` + `/k8s/clusters/{id}/monitor*` routes |
//! | [`fleet`] | `/k8s/monitor/fleet/*` — the ClickHouse-only cross-cluster dashboard |
pub mod cache;
pub mod classify;
pub mod collector;
pub mod fleet;
pub mod gateway;
pub mod health;
pub mod http;
pub mod latest;
mod maintenance;
pub mod parse;
pub mod probes;
pub mod queries;
pub mod schema;
pub mod scrape;
pub mod wide;
