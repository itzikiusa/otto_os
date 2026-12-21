//! Test-only: a temp dir that must outlive the fixture that made it.
//!
//! The manager fixtures hand back a pool over an on-disk SQLite and nothing
//! that could own the `TempDir`, so they used to `mem::forget` it. Under
//! nextest every test is its own process, so each one left its migrated
//! database (~8 MiB) in the system temp folder for good — gigabytes after a
//! few runs. The dir is kept for the rest of the process and removed when it
//! exits.

use std::path::PathBuf;
use std::sync::{Mutex, Once};

static KEPT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static HOOK: Once = Once::new();

#[allow(clippy::disallowed_methods)] // runs at process exit, off any async runtime
extern "C" fn sweep() {
    // `try_lock`: never block (or panic on a poisoned lock) inside `exit`.
    if let Ok(dirs) = KEPT.try_lock() {
        for dir in dirs.iter() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Keep `dir` alive until the process exits, then delete it.
pub fn keep_until_exit(dir: tempfile::TempDir) {
    let path = dir.keep();
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).push(path);
    HOOK.call_once(|| {
        // SAFETY: `sweep` is a plain `extern "C" fn()` that only removes
        // directories this module registered; `atexit` is async-signal-unsafe
        // but is called here from ordinary test code.
        unsafe {
            libc::atexit(sweep);
        }
    });
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_kept_dir_stays_for_the_process_and_is_registered_for_removal() {
        // Run the actual exit hook in its own process. Calling sweep here
        // removes live SQLite databases registered by other test threads.
        const CHILD: &str = "OTTO_TEST_EXIT_SWEEP_MARKER";
        if let Some(marker) = std::env::var_os(CHILD) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().to_path_buf();
            super::keep_until_exit(dir);
            assert!(path.is_dir(), "still there while the process runs");
            assert!(super::KEPT.lock().unwrap().contains(&path));
            std::fs::write(marker, path.to_str().unwrap()).unwrap();
            return;
        }

        let parent = tempfile::tempdir().unwrap();
        let marker = parent.path().join("kept-path");
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "test_tmp::tests::a_kept_dir_stays_for_the_process_and_is_registered_for_removal",
            ])
            .env(CHILD, &marker)
            .status()
            .await
            .unwrap();
        assert!(status.success());
        let path = std::fs::read_to_string(marker).unwrap();
        assert!(
            !std::path::Path::new(&path).exists(),
            "removed by the exit sweep"
        );
    }
}
