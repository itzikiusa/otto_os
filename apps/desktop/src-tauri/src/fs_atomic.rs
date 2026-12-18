//! Atomic file persistence (`create_new` sibling temp + initial mode + `sync_all` + `rename`)
//! shared across the Otto desktop shell (`otto-desktop`).
//!
//! Uses `OpenOptions::create_new(true)` (symlink-safe) with initial Unix mode bits
//! (eliminating any `0o666` permission race window), lazily creates missing parent
//! directories only on `NotFound`, flushes with `sync_all`, and atomically renames
//! into place. Any failure removes the sibling temp file.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn sibling_tmp_path(target: &Path) -> io::Result<PathBuf> {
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

pub(crate) fn write_atomic_with<F>(path: &Path, mode: Option<u32>, f: F) -> io::Result<()>
where
    F: FnOnce(&mut File) -> io::Result<()>,
{
    write_atomic_inner(path, mode, true, f)
}

fn write_atomic_inner<F>(
    path: &Path,
    mode: Option<u32>,
    create_parents: bool,
    f: F,
) -> io::Result<()>
where
    F: FnOnce(&mut File) -> io::Result<()>,
{
    let tmp = sibling_tmp_path(path)?;
    let existing_perms = if mode.is_none() {
        std::fs::metadata(path).ok().map(|m| m.permissions())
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
        Err(e) if create_parents && e.kind() == io::ErrorKind::NotFound => {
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

#[allow(dead_code)]
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_mode(path, bytes, None)
}

#[allow(dead_code)]
pub(crate) fn write_atomic_mode(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    write_atomic_with(path, mode, |file| file.write_all(bytes))
}

#[allow(dead_code)]
pub(crate) fn write_atomic_mode_existing_dir(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> io::Result<()> {
    write_atomic_inner(path, mode, false, |file| file.write_all(bytes))
}

#[allow(dead_code)]
pub(crate) fn write_atomic_json<T: Serialize + ?Sized>(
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

#[allow(dead_code)]
pub(crate) fn write_atomic_json_pretty<T: Serialize + ?Sized>(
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "otto-desktop-fs-atomic-{name}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_atomic_mode_sets_exact_permissions_and_cleans_up_on_error() {
        let dir = temp_dir("mode");
        let script = dir.join("nested").join("finish.sh");
        write_atomic_mode(&script, b"#!/bin/sh\nexit 0\n", Some(0o700)).unwrap();
        assert_eq!(std::fs::read(&script).unwrap(), b"#!/bin/sh\nexit 0\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }

        // Renaming over an existing directory must fail and leave no temp files behind.
        let occupied = dir.join("occupied");
        std::fs::create_dir_all(&occupied).unwrap();
        assert!(write_atomic(&occupied, b"data").is_err());
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!entries.iter().any(|n| n.contains(".otto-tmp-")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_json_pretty_streams_valid_json() {
        let dir = temp_dir("json");
        let target = dir.join("prefs.json");
        let value = serde_json::json!({"auto": true, "channel": "stable"});
        write_atomic_json_pretty(&target, &value, Some(0o600)).unwrap();
        let read_back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(read_back, value);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_mode_none_preserves_0600_from_creation() {
        let dir = temp_dir("preserve-0600");
        let target = dir.join("secret.json");
        write_atomic_mode(&target, b"v1", Some(0o600)).unwrap();

        let mut observed_tmp_mode: Option<u32> = None;
        write_atomic_with(&target, None, |file| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                observed_tmp_mode = Some(file.metadata()?.permissions().mode() & 0o777);
            }
            file.write_all(b"v2")
        })
        .unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"v2");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                observed_tmp_mode,
                Some(0o600),
                "temp file must be created with 0o600 immediately (no 0o644 window)"
            );
            let final_mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(final_mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
