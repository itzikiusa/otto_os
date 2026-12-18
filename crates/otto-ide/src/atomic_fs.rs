//! Crash-safe atomic file persistence helpers for `otto-ide`.
//!
//! Thin wrapper delegating all writes to the unified [`otto_core::fs_atomic`]
//! implementation (`create_new(true)` symlink-safe sibling temp file, initial
//! POSIX mode bits eliminating `0o666` race windows, lazy parent directory
//! creation on `NotFound`, streaming buffered JSON serialization, `sync_all`,
//! and atomic `rename` with error cleanup).

use std::io;
use std::path::{Path, PathBuf};

/// Atomically write `bytes` to `target` via a same-directory `create_new` temp
/// file, `sync_all`, and `rename`.
pub(crate) fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> io::Result<()> {
    otto_core::fs_atomic::write_atomic(target, bytes)
}

/// Atomically write `bytes` to `target`, setting initial Unix mode bits (e.g.
/// `Some(0o600)`) on temp-file creation before renaming it into place.
pub(crate) fn atomic_write_bytes_mode(
    target: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> io::Result<()> {
    otto_core::fs_atomic::write_atomic_mode(target, bytes, mode)
}

/// Stream-serialize `value` as JSON directly into a buffered temp file in
/// `target`'s directory, flush + `sync_all`, and atomically rename into place.
pub(crate) fn atomic_write_json<T: serde::Serialize>(
    target: &Path,
    value: &T,
    pretty: bool,
) -> io::Result<()> {
    if pretty {
        otto_core::fs_atomic::write_atomic_json_pretty(target, value, None)
    } else {
        otto_core::fs_atomic::write_atomic_json(target, value, None)
    }
}

/// Async wrapper around [`atomic_write_bytes`] executed in a single
/// `spawn_blocking` hop (moving the owned buffer with zero extra copy).
pub(crate) async fn atomic_write_bytes_async(target: PathBuf, bytes: Vec<u8>) -> io::Result<()> {
    tokio::task::spawn_blocking(move || otto_core::fs_atomic::write_atomic(&target, &bytes))
        .await
        .map_err(io::Error::other)?
}

/// Async wrapper around [`atomic_write_json`] executed in a single
/// `spawn_blocking` hop.
pub(crate) async fn atomic_write_json_async<T: serde::Serialize + Send + 'static>(
    target: PathBuf,
    value: T,
    pretty: bool,
) -> io::Result<()> {
    tokio::task::spawn_blocking(move || atomic_write_json(&target, &value, pretty))
        .await
        .map_err(io::Error::other)?
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use std::fs::{self, File};

    use super::*;

    #[test]
    fn atomic_write_replaces_content_without_leftover_tmps() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("state.json");

        atomic_write_json(&target, &serde_json::json!({"v": 1}), true).unwrap();
        let first: serde_json::Value =
            serde_json::from_reader(io::BufReader::new(File::open(&target).unwrap())).unwrap();
        assert_eq!(first["v"], 1);

        atomic_write_json(&target, &serde_json::json!({"v": 2}), false).unwrap();
        let second: serde_json::Value =
            serde_json::from_reader(io::BufReader::new(File::open(&target).unwrap())).unwrap();
        assert_eq!(second["v"], 2);

        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".otto-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
    }

    #[test]
    fn atomic_write_concurrent_writers_never_corrupt_json() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("concurrent.json");
        let handles: Vec<_> = (0..8)
            .map(|tid| {
                let p = target.clone();
                std::thread::spawn(move || {
                    for iter in 0..20 {
                        atomic_write_json(
                            &p,
                            &serde_json::json!({"tid": tid, "iter": iter}),
                            false,
                        )
                        .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        // Final file must be valid JSON and directory must contain zero leftover tmp files.
        let v: serde_json::Value =
            serde_json::from_reader(io::BufReader::new(File::open(&target).unwrap())).unwrap();
        assert!(v.get("tid").is_some());
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".otto-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_mode_applies_0600_and_does_not_follow_target_symlink() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, b"untouched").unwrap();
        let link = dir.path().join("secret.json");
        symlink(&victim, &link).unwrap();

        atomic_write_bytes_mode(&link, b"secret-payload", Some(0o600)).unwrap();

        // Atomic rename replaces the symlink itself rather than overwriting `victim`.
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");
        assert_eq!(fs::read(&link).unwrap(), b"secret-payload");
        let meta = fs::symlink_metadata(&link).unwrap();
        assert!(!meta.file_type().is_symlink());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
}
