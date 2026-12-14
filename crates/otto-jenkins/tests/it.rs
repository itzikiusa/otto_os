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

/// Restart simulations clear process-wide memory. With libtest's parallel
/// runner that also evicts unrelated controllers in other tests. Keep the
/// real restart semantics, but give just those simulations a private process.
fn cache_reset_child(test: &str) -> bool {
    const CHILD: &str = "OTTO_JENKINS_RESET_TEST";
    if std::env::var(CHILD).as_deref() == Ok(test) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--test-threads=1", "--nocapture"])
        .env(CHILD, test)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // --exact with an obsolete name exits successfully with zero tests.
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "isolated Jenkins fixture {test}\n{stdout}\n{stderr}"
    );
    eprint!("{stderr}");
    false
}
