//! Repo-state stamping for agent-backed finding actions (split out of
//! otto-server's `finding_agent.rs`): the current HEAD, the tracked test files,
//! and whether a fix commit or a new regression test appeared. Pure sync cores
//! plus async wrappers that run them on the blocking pool.

use std::collections::HashSet;
use std::path::Path;

/// `git -C <dir> rev-parse HEAD` → the current commit sha, if `dir` is a repo.
#[allow(clippy::disallowed_methods)] // sync helper: async callers run it via spawn_blocking / offload::blocking
pub fn head_of(dir: &Path) -> Option<String> {
    let out = otto_git::hardened_std_command()
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() {
        None
    } else {
        Some(sha)
    }
}

/// The set of tracked test files in a worktree (paths whose name suggests a
/// test, across common languages).
#[allow(clippy::disallowed_methods)] // sync helper: async callers run it via spawn_blocking / offload::blocking
pub fn list_test_files(dir: &Path) -> HashSet<String> {
    let out = match otto_git::hardened_std_command()
        .arg("-C")
        .arg(dir)
        .args(["ls-files"])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return HashSet::new(),
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|p| is_test_path(p))
        .collect()
}

/// Heuristic: does this path look like a test file?
pub fn is_test_path(p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    let is_code = lower.ends_with(".rs")
        || lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".js")
        || lower.ends_with(".py")
        || lower.ends_with(".go")
        || lower.ends_with(".java");
    is_code && (lower.contains("test") || lower.contains("spec") || lower.contains("__tests__"))
}

/// Stamp a fix: returns the new HEAD sha iff it advanced past `before_head`.
pub fn stamp_fix(before_head: Option<&str>, worktree: &Path) -> Option<String> {
    let now = head_of(worktree)?;
    match before_head {
        Some(b) if b == now => None,
        _ => Some(now),
    }
}

/// Detect a regression test the agent added: the first test file present now
/// that wasn't present in `before`.
pub fn detect_new_test(before: &HashSet<String>, worktree: &Path) -> Option<String> {
    let now = list_test_files(worktree);
    now.difference(before).min().cloned()
}

// ── async wrappers (perf U4) ─────────────────────────────────────────────────
// The fix / regression watchers poll these every 5 s for up to 6 min, and
// `git ls-files` on a large repo is tens of ms of blocking I/O — run them on
// the blocking pool, never on a runtime worker. The sync functions above stay
// the pure, unit-tested core.

/// [`head_of`] off the runtime.
pub async fn head_of_async(dir: std::path::PathBuf) -> Option<String> {
    tokio::task::spawn_blocking(move || head_of(&dir))
        .await
        .ok()
        .flatten()
}

/// [`list_test_files`] off the runtime.
pub async fn list_test_files_async(dir: std::path::PathBuf) -> HashSet<String> {
    tokio::task::spawn_blocking(move || list_test_files(&dir))
        .await
        .unwrap_or_default()
}

/// [`stamp_fix`] off the runtime.
pub async fn stamp_fix_async(
    before_head: Option<String>,
    worktree: std::path::PathBuf,
) -> Option<String> {
    tokio::task::spawn_blocking(move || stamp_fix(before_head.as_deref(), &worktree))
        .await
        .ok()
        .flatten()
}

/// [`detect_new_test`] off the runtime (`before` is shared, not re-cloned per poll).
pub async fn detect_new_test_async(
    before: std::sync::Arc<HashSet<String>>,
    worktree: std::path::PathBuf,
) -> Option<String> {
    tokio::task::spawn_blocking(move || detect_new_test(&before, &worktree))
        .await
        .ok()
        .flatten()
}
