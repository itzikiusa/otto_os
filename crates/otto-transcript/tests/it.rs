//! otto-transcript's integration tests, linked as ONE test binary.
//!
//! Cargo.toml sets `autotests = false` so each `tests/*.rs` suite is a module
//! of this single binary rather than linking 4 separate binaries. Adding a
//! suite: create `tests/<name>.rs` and add a `#[path]` line below —
//! `every_integration_test_file_is_linked` fails until you do.
#![allow(clippy::disallowed_methods)]

#[path = "corpus.rs"]
mod corpus;
#[path = "fixtures.rs"]
mod fixtures;
#[path = "usage_formats.rs"]
mod usage_formats;
#[path = "window.rs"]
mod window;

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
