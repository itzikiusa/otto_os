//! Atomic file persistence (`temp + sync_all + rename`) shared across crates.
//!
//! Writes bytes into a unique sibling temporary file in the same parent
//! directory, flushes to disk with `sync_all`, applies optional POSIX mode
//! bits (or preserves an existing file's permissions), and atomically renames
//! into place. Any failure cleans up the temporary file so readers never
//! observe truncated or half-written state/config/draft files.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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

/// Atomically write `bytes` to `path` using a unique sibling temporary file,
/// `sync_all`, and `rename`. Cleans up the temporary file on any error.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_mode(path, bytes, None)
}

/// Atomically write `bytes` to `path` with optional POSIX `mode` bits (on Unix).
/// When `mode` is `None` and `path` already exists, its existing permissions
/// are preserved.
pub fn write_atomic_mode(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    use std::io::Write;
    let tmp = sibling_tmp_path(path)?;
    let existing_perms = if mode.is_none() {
        std::fs::metadata(path).ok().map(|m| m.permissions())
    } else {
        None
    };
    let result = (|| {
        #[cfg(unix)]
        let mut f = {
            use std::os::unix::fs::OpenOptionsExt;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            if let Some(m) = mode {
                opts.mode(m);
            }
            opts.open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;

        f.write_all(bytes)?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(m))?;
        }
        if let Some(perms) = existing_perms {
            let _ = f.set_permissions(perms);
        }
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Async atomic write (`tokio::fs`) using a unique sibling temporary file,
/// `sync_all`, and `rename`. Cleans up the temporary file on any error.
pub async fn write_atomic_async(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_async_mode(path, bytes, None).await
}

/// Async atomic write with optional POSIX `mode` bits (on Unix).
pub async fn write_atomic_async_mode(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let tmp = sibling_tmp_path(path)?;
    let existing_perms = if mode.is_none() {
        tokio::fs::metadata(path)
            .await
            .ok()
            .map(|m| m.permissions())
    } else {
        None
    };
    let res: io::Result<()> = async {
        #[cfg(unix)]
        let mut f = {
            let mut opts = tokio::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            if let Some(m) = mode {
                opts.mode(m);
            }
            opts.open(&tmp).await?
        };
        #[cfg(not(unix))]
        let mut f = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .await?;

        f.write_all(bytes).await?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(m))
                .await?;
        }
        if let Some(perms) = existing_perms {
            let _ = f.set_permissions(perms).await;
        }
        f.sync_all().await?;
        drop(f);
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if let Err(e) = res {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    Ok(())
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
        let target = dir.join("state.json");
        write_atomic(&target, b"{\"v\":1}").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"v\":1}");

        write_atomic(&target, b"{\"v\":2,\"ok\":true}").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"v\":2,\"ok\":true}");

        #[allow(clippy::disallowed_methods)]
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["state.json"]);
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
}
