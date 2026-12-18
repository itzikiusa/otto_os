//! Crash-safe atomic file persistence helpers for `otto-ide`.
//!
//! Writes go to a uniquely named temporary file in the target's own directory,
//! flush through `BufWriter`, `sync_all()` to disk, optionally apply Unix file
//! permissions, and atomically `rename()` over the destination. Failed writes
//! always unlink the temp file so no partial state or orphaned temp files remain.

#![allow(clippy::disallowed_methods)] // atomic file I/O helpers; async callers use the `_async` wrappers

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_tmp_path(target: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    target.with_file_name(format!(".{base}.{}.{seq}.otto-tmp", std::process::id()))
}

fn ensure_parent_dir(target: &Path) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

/// Atomically write `bytes` to `target` via a same-directory temp file,
/// `sync_all`, and `rename`.
pub(crate) fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_bytes_mode(target, bytes, None)
}

/// Atomically write `bytes` to `target`, optionally setting Unix mode bits
/// (e.g. `Some(0o600)`) on the temp file before renaming it into place.
pub(crate) fn atomic_write_bytes_mode(
    target: &Path,
    bytes: &[u8],
    #[cfg_attr(not(unix), allow(unused_variables))] mode: Option<u32>,
) -> io::Result<()> {
    ensure_parent_dir(target)?;
    let tmp = unique_tmp_path(target);
    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp)?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(m))?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Stream-serialize `value` as JSON directly into a buffered temp file in
/// `target`'s directory, flush + `sync_all`, and atomically rename into place.
pub(crate) fn atomic_write_json<T: serde::Serialize>(
    target: &Path,
    value: &T,
    pretty: bool,
) -> io::Result<()> {
    ensure_parent_dir(target)?;
    let tmp = unique_tmp_path(target);
    let write_res = (|| -> io::Result<()> {
        let file = File::create(&tmp)?;
        let mut writer = BufWriter::new(file);
        let ser = if pretty {
            serde_json::to_writer_pretty(&mut writer, value)
        } else {
            serde_json::to_writer(&mut writer, value)
        };
        ser.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        writer.flush()?;
        writer
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Async wrapper around [`atomic_write_bytes`] offloaded to the blocking pool.
pub(crate) async fn atomic_write_bytes_async(target: PathBuf, bytes: Vec<u8>) -> io::Result<()> {
    tokio::task::spawn_blocking(move || atomic_write_bytes(&target, &bytes))
        .await
        .map_err(io::Error::other)?
}

/// Async wrapper around [`atomic_write_json`] offloaded to the blocking pool.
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
mod tests {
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
}
