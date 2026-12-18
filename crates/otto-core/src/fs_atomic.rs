//! Atomic file persistence (`temp + sync_all + rename`) shared across crates.
//!
//! Writes bytes into a unique sibling temporary file in the same parent
//! directory using `create_new(true)` (symlink-safe) with initial POSIX mode
//! bits (eliminating `0o666` race windows), lazily creating missing parent
//! directories only on `NotFound`, flushes to disk with `sync_all`, and
//! atomically renames into place. Any failure cleans up the temporary file so
//! readers never observe truncated or half-written state/config/draft files.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn sibling_tmp_path(target: &Path) -> io::Result<PathBuf> {
    let dir = target.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "atomic write: no parent dir")
    })?;
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "atomic write: no file name"))?
        .to_string_lossy();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    Ok(dir.join(format!(".{name}.otto-tmp-{}-{seq}", std::process::id())))
}

fn open_tmp_create_new(tmp: &Path, mode: Option<u32>) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        if let Some(m) = mode {
            opts.mode(m);
        }
        opts.open(tmp)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp)
    }
}

/// Core atomic writer: opens a unique sibling temp file with `create_new(true)`
/// (lazily creating missing parent directories only on `NotFound`), runs `f` to
/// populate it, syncs to disk, preserves or sets permissions, and renames into
/// `path`. Cleans up the temp file on any error.
pub fn write_atomic_with<F>(path: &Path, mode: Option<u32>, f: F) -> io::Result<()>
where
    F: FnOnce(&mut File) -> io::Result<()>,
{
    let tmp = sibling_tmp_path(path)?;
    let existing_perms = if mode.is_none() {
        std::fs::metadata(path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.permissions())
    } else {
        None
    };
    #[cfg(unix)]
    let initial_mode = mode.or_else(|| {
        use std::os::unix::fs::PermissionsExt;
        existing_perms.as_ref().map(|p| p.mode() & 0o777)
    });
    #[cfg(not(unix))]
    let initial_mode = mode;

    let mut file = match open_tmp_create_new(&tmp, initial_mode) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            open_tmp_create_new(&tmp, initial_mode)?
        }
        Err(e) => return Err(e),
    };

    let result = (|| {
        f(&mut file)?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(m))?;
        }
        if let Some(perms) = existing_perms {
            file.set_permissions(perms)?;
        }
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();

    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Atomically write `bytes` to `path` using a unique sibling temporary file,
/// `sync_all`, and `rename`. Cleans up the temporary file on any error.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_mode(path, bytes, None)
}

/// Atomically write `bytes` to `path` with optional POSIX `mode` bits (on Unix).
/// When `mode` is `None` and `path` already exists, its existing permissions
/// are preserved.
pub fn write_atomic_mode(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    write_atomic_with(path, mode, |file| file.write_all(bytes))
}

/// Stream-serialize `value` as compact JSON directly into a buffered atomic
/// temp file (zero intermediate `Vec<u8>`/`String` buffer), `sync_all`, and
/// rename into `path`.
pub fn write_atomic_json<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
    mode: Option<u32>,
) -> io::Result<()> {
    write_atomic_with(path, mode, |file| {
        let mut writer = BufWriter::new(&*file);
        serde_json::to_writer(&mut writer, value)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        writer.flush()
    })
}

/// Stream-serialize `value` as pretty JSON directly into a buffered atomic
/// temp file (zero intermediate `Vec<u8>`/`String` buffer), `sync_all`, and
/// rename into `path`.
pub fn write_atomic_json_pretty<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
    mode: Option<u32>,
) -> io::Result<()> {
    write_atomic_with(path, mode, |file| {
        let mut writer = BufWriter::new(&*file);
        serde_json::to_writer_pretty(&mut writer, value)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        writer.flush()
    })
}

/// Async atomic write executed in a single `spawn_blocking` hop (eliminating
/// 6 sequential `tokio::fs` pool round-trips per write).
pub async fn write_atomic_async(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_async_mode(path, bytes, None).await
}

/// Async atomic write with optional POSIX `mode` bits (on Unix), executed in a
/// single `spawn_blocking` hop.
pub async fn write_atomic_async_mode(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> io::Result<()> {
    let path = path.to_path_buf();
    let owned = bytes.to_vec();
    tokio::task::spawn_blocking(move || write_atomic_mode(&path, &owned, mode))
        .await
        .map_err(|e| io::Error::other(format!("atomic write task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "otto-fs-atomic-{name}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_atomic_creates_replaces_and_leaves_no_temp_files() {
        let dir = temp_dir("sync");
        let target = dir.join("nested").join("state.json");
        write_atomic(&target, b"{\"v\":1}").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"v\":1}");

        write_atomic(&target, b"{\"v\":2,\"ok\":true}").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"v\":2,\"ok\":true}");

        #[allow(clippy::disallowed_methods)]
        let entries: Vec<_> = std::fs::read_dir(dir.join("nested"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["state.json"]);
        #[allow(clippy::disallowed_methods)]
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_json_streams_valid_json_without_leftover_tmps() {
        let dir = temp_dir("json");
        let target = dir.join("nested").join("payload.json");
        let payload = serde_json::json!({"ok": true, "items": [1, 2, 3]});
        write_atomic_json(&target, &payload, None).unwrap();
        let back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(back, payload);

        write_atomic_json_pretty(&target, &payload, Some(0o600)).unwrap();
        let pretty = std::fs::read_to_string(&target).unwrap();
        assert!(pretty.contains('\n'));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        #[allow(clippy::disallowed_methods)]
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_cleans_up_temp_when_target_is_a_directory() {
        let dir = temp_dir("err-sync");
        let as_dir = dir.join("occupied");
        std::fs::create_dir_all(&as_dir).unwrap();
        assert!(write_atomic(&as_dir, b"data").is_err());

        #[allow(clippy::disallowed_methods)]
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["occupied"]);
        #[allow(clippy::disallowed_methods)]
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_atomic_async_replaces_and_cleans_up_on_error() {
        let dir = temp_dir("async");
        let target = dir.join("config.json");
        write_atomic_async(&target, b"first").await.unwrap();
        assert_eq!(tokio::fs::read(&target).await.unwrap(), b"first");

        write_atomic_async_mode(&target, b"second", Some(0o600))
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&target).await.unwrap(), b"second");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = tokio::fs::metadata(&target)
                .await
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let as_dir = dir.join("occupied");
        tokio::fs::create_dir_all(&as_dir).await.unwrap();
        assert!(write_atomic_async(&as_dir, b"x").await.is_err());
        let mut rd = tokio::fs::read_dir(&dir).await.unwrap();
        let mut names = Vec::new();
        while let Some(e) = rd.next_entry().await.unwrap() {
            names.push(e.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        assert_eq!(names, vec!["config.json", "occupied"]);
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_mode_none_preserves_0600_without_transient_0644_window() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("preserve-0600");
        let target = dir.join("secret.json");
        write_atomic_mode(&target, b"{\"secret\":1}", Some(0o600)).unwrap();
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // Overwrite with `mode: None`: the sibling temp file must ALREADY be
        // 0o600 inside `f` (before writing any secret bytes), and the final
        // target must preserve 0o600.
        write_atomic_with(&target, None, |file| {
            let tmp_mode = file.metadata()?.permissions().mode() & 0o777;
            assert_eq!(
                tmp_mode, 0o600,
                "temp file should be opened with existing 0o600 mode before write"
            );
            file.write_all(b"{\"secret\":2}")
        })
        .unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"{\"secret\":2}");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        #[allow(clippy::disallowed_methods)]
        let _ = std::fs::remove_dir_all(&dir);
    }
}
