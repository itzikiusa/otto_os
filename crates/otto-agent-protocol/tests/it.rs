//! otto-agent-protocol's integration tests, linked as ONE test binary.
//!
//! Adding a suite: create `tests/<name>.rs` and add a `#[path]` line below —
//! `every_integration_test_file_is_linked` fails until you do (`Cargo.toml` has
//! `autotests = false`, so an unlisted file would otherwise never run).
#![allow(clippy::disallowed_methods)] // integration tests: plain sync fs is fine

#[path = "acp_live.rs"]
mod acp_live;
#[path = "driver_state.rs"]
mod driver_state;
#[path = "economy.rs"]
mod economy;
#[path = "fake_script.rs"]
mod fake_script;
#[path = "held_restart.rs"]
mod held_restart;
#[path = "held_step.rs"]
mod held_step;
#[path = "round5_driver_subagents.rs"]
mod round5_driver_subagents;
#[path = "round5_runtime_parity.rs"]
mod round5_runtime_parity;
#[path = "runtime.rs"]
mod runtime;
#[path = "runtime_holder_survival.rs"]
mod runtime_holder_survival;
#[path = "thread_outcome.rs"]
mod thread_outcome;
#[path = "unattended.rs"]
mod unattended;

/// Guard: every `tests/*.rs` file is linked above so no suite silently stops running.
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
