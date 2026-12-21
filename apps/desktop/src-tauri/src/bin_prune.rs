//! Sweep daemon leftovers out of `<data>/bin/` once the running daemon is
//! confirmed healthy.
//!
//! Two kinds of file are removed, nothing else:
//! - `ottod.bak.<unix-ts>` — timestamped backups written by the pre-October
//!   `packaging/deploy.sh`. Nothing writes them any more and nothing removed
//!   them, so they pile up (240 MB each). The one rollback copy is now
//!   `ottod.prev`, which this sweep never touches.
//! - `ottod.tmp.<pid>.<seq>` — the supervisor's own swap temp, left only when
//!   the app died between clone and rename.
//!
//! Both are age-gated ([`MIN_AGE`]), must be plain files (a symlink is never
//! followed or removed), and must sit directly in the given directory,
//! itself a real directory (a symlinked `bin/` is not followed). The
//! live `ottod`, `ottod.prev`, `ottod.stamp` and `ottod.origin` never match.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Only files untouched for this long are swept.
pub const MIN_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Whether `name` is one of the two leftover shapes this sweep owns.
fn is_leftover(name: &str) -> bool {
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(ts) = name.strip_prefix("ottod.bak.") {
        return all_digits(ts);
    }
    if let Some(rest) = name.strip_prefix("ottod.tmp.") {
        return rest
            .split_once('.')
            .is_some_and(|(pid, seq)| all_digits(pid) && all_digits(seq));
    }
    false
}

/// Remove leftover daemon binaries in `bin_dir` older than `min_age` (as of
/// `now`). Returns the removed paths with their sizes; each removal is logged.
pub fn prune(bin_dir: &Path, min_age: Duration, now: SystemTime) -> Vec<(PathBuf, u64)> {
    let mut removed = Vec::new();
    // The directory itself must be a real directory: a symlinked `bin/` is
    // not followed into wherever it points.
    if !std::fs::symlink_metadata(bin_dir).is_ok_and(|m| m.file_type().is_dir()) {
        return removed;
    }
    let Ok(entries) = std::fs::read_dir(bin_dir) else {
        return removed;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_leftover(&name) {
            continue;
        }
        // symlink_metadata: a symlink is reported as a symlink, never followed.
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let old_enough = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= min_age);
        if !old_enough {
            continue;
        }
        let path = entry.path();
        match std::fs::remove_file(&path) {
            Ok(()) => {
                eprintln!(
                    "otto: removed stale daemon leftover {} ({} bytes)",
                    path.display(),
                    meta.len()
                );
                removed.push((path, meta.len()));
            }
            Err(e) => eprintln!("otto: could not remove {}: {e}", path.display()),
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "otto-binprune-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const LATER: Duration = Duration::from_secs(30 * 24 * 3600);

    #[test]
    fn names_owned_by_the_sweep() {
        assert!(is_leftover("ottod.bak.1787153240"));
        assert!(is_leftover("ottod.tmp.123.4"));
        for keep in [
            "ottod",
            "ottod.prev",
            "ottod.stamp",
            "ottod.origin",
            "ottod.bak.",
            "ottod.bak.12x",
            "ottod.tmp.1",
            "ottod.tmp.a.b",
            "other.bak.123",
        ] {
            assert!(!is_leftover(keep), "{keep}");
        }
    }

    #[test]
    fn removes_old_backups_and_keeps_live_binary_and_rollback_copy() {
        let d = tmp("old");
        for f in [
            "ottod",
            "ottod.prev",
            "ottod.stamp",
            "ottod.bak.1",
            "ottod.bak.2",
            "ottod.tmp.9.1",
        ] {
            std::fs::write(d.join(f), f).unwrap();
        }
        let now = SystemTime::now() + LATER;
        let mut gone: Vec<String> = prune(&d, MIN_AGE, now)
            .into_iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        gone.sort();
        assert_eq!(gone, ["ottod.bak.1", "ottod.bak.2", "ottod.tmp.9.1"]);
        for kept in ["ottod", "ottod.prev", "ottod.stamp"] {
            assert!(d.join(kept).exists(), "{kept}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recent_files_are_kept() {
        let d = tmp("recent");
        std::fs::write(d.join("ottod.bak.1"), "x").unwrap();
        // A swap temp being written right now (the in-use case).
        std::fs::write(d.join("ottod.tmp.1.1"), "x").unwrap();
        assert!(prune(&d, MIN_AGE, SystemTime::now()).is_empty());
        assert!(d.join("ottod.bak.1").exists());
        assert!(d.join("ottod.tmp.1.1").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_symlink_is_never_followed_or_removed() {
        let d = tmp("link-in");
        let outside = tmp("link-out");
        let target = outside.join("precious");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, d.join("ottod.bak.5")).unwrap();
        std::os::unix::fs::symlink(&outside, d.join("ottod.bak.6")).unwrap();
        assert!(prune(&d, Duration::ZERO, SystemTime::now() + LATER).is_empty());
        assert!(target.exists());
        assert!(std::fs::symlink_metadata(d.join("ottod.bak.5")).is_ok());
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn a_symlinked_bin_dir_is_not_followed() {
        let real = tmp("dir-real");
        std::fs::write(real.join("ottod.bak.7"), "x").unwrap();
        let parent = tmp("dir-link");
        let link = parent.join("bin");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(prune(&link, Duration::ZERO, SystemTime::now() + LATER).is_empty());
        assert!(real.join("ottod.bak.7").exists());
        let _ = std::fs::remove_dir_all(&real);
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn a_missing_dir_is_a_no_op() {
        let d = std::env::temp_dir().join("otto-binprune-does-not-exist-xyz");
        assert!(prune(&d, MIN_AGE, SystemTime::now()).is_empty());
    }
}
