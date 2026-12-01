//! otto-state's integration tests, linked as ONE test binary.
//!
//! Cargo.toml sets `autotests = false` so each `tests/*.rs` suite is a module
//! of this single binary rather than linking 13 separate binaries. Adding a
//! suite: create `tests/<name>.rs` and add a `#[path]` line below —
//! `every_integration_test_file_is_linked` fails until you do.
#![allow(clippy::disallowed_methods)]

#[allow(dead_code)]
#[path = "fixtures/workflow_types_0_6.rs"]
mod workflow_types_0_6;

#[path = "atomic_updates.rs"]
mod atomic_updates;
#[path = "background_scan_indexes.rs"]
mod background_scan_indexes;
#[path = "email_senders.rs"]
mod email_senders;
#[path = "learning_checkpoints.rs"]
mod learning_checkpoints;
#[path = "migration_compat.rs"]
mod migration_compat;
#[path = "migration_rebuilds.rs"]
mod migration_rebuilds;
#[path = "network_profiles.rs"]
mod network_profiles;
#[path = "projects.rs"]
mod projects;
#[path = "share_tokens.rs"]
mod share_tokens;
#[path = "workflow_rows_compat.rs"]
mod workflow_rows_compat;
#[path = "workflow_rows_rollback.rs"]
mod workflow_rows_rollback;
#[path = "workspace_context.rs"]
mod workspace_context;
#[path = "workspace_settings_patch.rs"]
mod workspace_settings_patch;

/// Guard: every `tests/*.rs` file is linked above, so no suite silently stops running.
#[test]
fn every_integration_test_file_is_linked() {
    let this = include_str!("it.rs");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("read tests/") {
        let name = entry.expect("dir entry").file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".rs") || name == "it.rs" {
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
