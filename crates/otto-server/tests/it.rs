//! otto-server's integration tests, linked as ONE test binary.
//!
//! Every integration test links the whole workspace (~2/5 of it is this
//! crate), so each `tests/*.rs` file used to cost its own multi-hundred-MB
//! link and its own copy on disk. Here each file is a module of a single
//! binary instead: one link per change. Files stay where they are, so
//! `cargo nextest run -p otto-server -E 'test(/^runtime_lag::/)'` or
//! `cargo test -p otto-server --test it runtime_lag::` selects one suite.
//!
//! `snips.rs` stays a binary of its own (`[[test]]` in Cargo.toml): it sets
//! process environment variables, which would leak into the other suites
//! under `cargo test`'s threads-in-one-process runner.
//!
//! Adding a suite: create `tests/<name>.rs` and add a `#[path]` line below —
//! `every_integration_test_file_is_linked` fails until you do (Cargo.toml has
//! `autotests = false`, so an unlisted file would otherwise never run).
#![allow(clippy::disallowed_methods)] // integration tests: plain sync fs / secret store is fine

#[path = "activity_isolation.rs"]
mod activity_isolation;
#[path = "admin_sessions.rs"]
mod admin_sessions;
#[path = "agent_run_recovery.rs"]
mod agent_run_recovery;
#[path = "api_client_global.rs"]
mod api_client_global;
#[path = "api_messages.rs"]
mod api_messages;
#[path = "api_presets.rs"]
mod api_presets;
#[path = "api_repo_collections.rs"]
mod api_repo_collections;
#[path = "argocd_governed.rs"]
mod argocd_governed;
#[path = "auth_security.rs"]
mod auth_security;
#[path = "canvas_refs_api.rs"]
mod canvas_refs_api;
#[path = "database_changes_api.rs"]
mod database_changes_api;
#[path = "email_sender_storage.rs"]
mod email_sender_storage;
#[path = "factory.rs"]
mod factory;
#[path = "factory_queue.rs"]
mod factory_queue;
#[path = "flows_api_check.rs"]
mod flows_api_check;
#[path = "foundation_integrity.rs"]
mod foundation_integrity;
#[path = "gha_governed.rs"]
mod gha_governed;
#[path = "git_spawn_guard.rs"]
mod git_spawn_guard;
#[path = "grants_api.rs"]
mod grants_api;
#[path = "ide_db_watch.rs"]
mod ide_db_watch;
#[path = "ide_ssh_and_rbac.rs"]
mod ide_ssh_and_rbac;
#[path = "impersonation.rs"]
mod impersonation;
#[path = "jenkins_agent.rs"]
mod jenkins_agent;
#[path = "jenkins_agent_tools.rs"]
mod jenkins_agent_tools;
#[path = "k8s_backfill_budget.rs"]
mod k8s_backfill_budget;
#[path = "k8s_monitor_clickhouse.rs"]
mod k8s_monitor_clickhouse;
#[path = "kafka_export_import.rs"]
mod kafka_export_import;
#[path = "live_resources.rs"]
mod live_resources;
#[path = "live_work.rs"]
mod live_work;
#[path = "mcp_auto_approve.rs"]
mod mcp_auto_approve;
#[path = "mcp_db_execute.rs"]
mod mcp_db_execute;
#[path = "mcp_profiles_edges.rs"]
mod mcp_profiles_edges;
#[path = "mcp_server_scope.rs"]
mod mcp_server_scope;
#[path = "personal_agent_policy.rs"]
mod personal_agent_policy;
#[path = "personal_agents_owner.rs"]
mod personal_agents_owner;
#[path = "phone_pairing.rs"]
mod phone_pairing;
#[path = "policy_coverage.rs"]
mod policy_coverage;
#[path = "provider_resolve.rs"]
mod provider_resolve;
#[path = "public_entry_gates.rs"]
mod public_entry_gates;
#[path = "rbac_matrix.rs"]
mod rbac_matrix;
#[path = "remote_work.rs"]
mod remote_work;
#[path = "resume_missing_cwd.rs"]
mod resume_missing_cwd;
#[path = "review_agent_retry.rs"]
mod review_agent_retry;
#[path = "review_comment_states.rs"]
mod review_comment_states;
#[path = "review_forge_post.rs"]
mod review_forge_post;
#[path = "rooms_api.rs"]
mod rooms_api;
#[path = "route_inventory.rs"]
mod route_inventory;
#[path = "router_mount.rs"]
mod router_mount;
#[path = "runtime_lag.rs"]
mod runtime_lag;
#[path = "scratches_api.rs"]
mod scratches_api;
#[path = "security_review.rs"]
mod security_review;
#[path = "session_files.rs"]
mod session_files;
#[path = "session_screen.rs"]
mod session_screen;
#[path = "share_api.rs"]
mod share_api;
#[path = "share_otp.rs"]
mod share_otp;
#[path = "share_scope_guard.rs"]
mod share_scope_guard;
#[path = "signins.rs"]
mod signins;
#[path = "simulators_api.rs"]
mod simulators_api;
#[path = "slack_as_me.rs"]
mod slack_as_me;
#[path = "slack_as_me_everywhere.rs"]
mod slack_as_me_everywhere;
#[path = "transcript_long_session.rs"]
mod transcript_long_session;
#[path = "ui_control.rs"]
mod ui_control;
#[path = "wf_compat.rs"]
mod wf_compat;
#[path = "wf_goal.rs"]
mod wf_goal;
#[path = "wf_lifecycle.rs"]
mod wf_lifecycle;
#[path = "wf_reach.rs"]
mod wf_reach;
#[path = "wf_restart.rs"]
mod wf_restart;
#[path = "wf_retry.rs"]
mod wf_retry;
#[path = "wf_threads.rs"]
mod wf_threads;
#[path = "wf_timing.rs"]
mod wf_timing;
#[path = "workflow_run_files.rs"]
mod workflow_run_files;

/// Guard: every `tests/*.rs` file is either a module above or a standalone
/// `[[test]]` target (`snips.rs`), so no suite silently stops running.
#[test]
fn every_integration_test_file_is_linked() {
    const STANDALONE: &[&str] = &["it.rs", "snips.rs"];
    let this = include_str!("it.rs");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("read tests/") {
        let name = entry.expect("dir entry").file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".rs") || STANDALONE.contains(&name.as_ref()) {
            continue;
        }
        if !this.contains(&format!("#[path = \"{name}\"]")) {
            missing.push(name.into_owned());
        }
    }
    assert!(
        missing.is_empty(),
        "tests/{missing:?} not linked into tests/it.rs — add `#[path = \"<file>\"] mod <name>;`"
    );
}

#[path = "draft_headless.rs"]
mod draft_headless;

#[path = "ws_events.rs"]
mod ws_events;
