//! Consolidated integration test binary for `otto-k8s`.
//!
//! `sweep_alloc.rs` stays a standalone `[[test]]` target in `Cargo.toml`
//! because it installs a counting `#[global_allocator]` that must not observe
//! other tests' allocations under `cargo test`'s single-process runner.

mod fake_kubectl;
mod monitor_minikube;
