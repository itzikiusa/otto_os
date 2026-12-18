//! Save to Downloads — the desktop app's download. Its webview has no
//! save-file picker and cannot stream a download to disk, so instead of
//! holding a 100 MB log or artefact in the page the daemon writes the same
//! stream the download route serves straight into the person's Downloads
//! folder, one chunk at a time, and answers with the path (the app shows it
//! in Finder). It writes on the daemon host, so it is a person's action only:
//! an agent session's credential is refused. The file name is a safe leaf
//! (no separators, never a dotfile), nothing is overwritten (`app-7 (1).log`,
//! …), and a file the stream fails or is cancelled in the middle of is removed.

use std::fmt::Display;
use std::path::{Path, PathBuf};

use futures_util::{Stream, StreamExt};
use otto_core::{Error, Result};
use serde::Serialize;
use tokio::io::AsyncWriteExt;

pub const AGENT_REFUSED: &str = "an agent session's credential cannot save files to the \
     Downloads folder — a person signed in to Otto must do this";

/// Where a save went.
#[derive(Debug, Serialize)]
pub struct Saved {
    pub path: String,
    pub bytes: u64,
}

/// Refuse an agent session's credential (before anything is read).
pub fn person_only() -> Result<()> {
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(AGENT_REFUSED.into()));
    }
    Ok(())
}

/// The person's Downloads folder on the daemon host.
pub fn downloads_dir() -> Option<PathBuf> {
    otto_core::paths::expand_home_strict("~/Downloads").ok()
}

/// `name` as a file name in a folder: its last segment, without control
/// characters, and never a dotfile (leading dots become `_`).
fn leaf(name: &str) -> String {
    let base: String = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control() && *c != ':')
        .collect();
    let base = base.trim();
    if base.chars().all(|c| c == '.') {
        return "download".into();
    }
    let dots = base.len() - base.trim_start_matches('.').len();
    format!("{}{}", "_".repeat(dots), &base[dots..])
}

/// Removes the file unless the save finished (an error, or the request
/// dropped when the person cancelled).
struct Unfinished(Option<PathBuf>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Write `body` into `dir` as `name` (or `name (n)`), chunk by chunk.
pub async fn to_dir<E: Display>(
    dir: &Path,
    name: &str,
    body: impl Stream<Item = std::result::Result<bytes::Bytes, E>>,
) -> Result<Saved> {
    let name = leaf(name);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name.as_str(), ""),
    };
    let mut opened = None;
    for n in 0..1000 {
        let path = if n == 0 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem} ({n}){ext}"))
        };
        // create_new: never overwrites, never follows what is already there.
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(f) => {
                opened = Some((f, path));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(Error::Invalid(format!(
                    "Couldn't create {} in {}: {e}",
                    name,
                    dir.display()
                )))
            }
        }
    }
    let (mut file, path) = opened.ok_or_else(|| {
        Error::Conflict(format!("Too many copies of {name} in {}.", dir.display()))
    })?;
    let mut guard = Unfinished(Some(path.clone()));
    let mut bytes = 0u64;
    let mut body = std::pin::pin!(body);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| Error::Upstream(format!("The download stopped: {e}")))?;
        let map_write_err = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::PermissionDenied => {
                Error::Forbidden(format!("Permission denied writing {}: {e}", path.display()))
            }
            _ => Error::Internal(format!("Couldn't write {}: {e}", path.display())),
        };
        file.write_all(&chunk).await.map_err(map_write_err)?;
        bytes += chunk.len() as u64;
    }
    file.flush().await.map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => {
            Error::Forbidden(format!("Permission denied writing {}: {e}", path.display()))
        }
        _ => Error::Internal(format!("Couldn't write {}: {e}", path.display())),
    })?;
    guard.0 = None;
    Ok(Saved {
        path: path.to_string_lossy().into_owned(),
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_safe_leaf() {
        assert_eq!(leaf("app-7.log"), "app-7.log");
        assert_eq!(leaf("dist/app.tar.gz"), "app.tar.gz");
        assert_eq!(leaf("../../.ssh/authorized_keys"), "authorized_keys");
        assert_eq!(leaf(".zshenv"), "_zshenv");
        assert_eq!(leaf("a\\..\\.env"), "_env");
        assert_eq!(leaf(".."), "download");
        assert_eq!(leaf(""), "download");
        assert_eq!(leaf("x/"), "download");
        assert_eq!(leaf("we\u{7}ird:name"), "weirdname");
    }

    /// Streaming, not buffering: each chunk is on disk before the next one is
    /// pulled (tokio's file keeps at most one write in flight), so memory is
    /// one chunk however big the file. Then the name is taken: a copy.
    #[tokio::test]
    async fn a_multi_megabyte_body_is_written_as_it_arrives_and_never_overwrites() {
        const CHUNK: usize = 64 * 1024;
        const N: usize = 96; // 6 MiB
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_path_buf();
        let body = futures_util::stream::iter(0..N).map(move |k| {
            if k >= 2 {
                let on_disk = std::fs::metadata(dir.join("app-7.log")).unwrap().len() as usize;
                assert!(
                    on_disk >= (k - 2) * CHUNK,
                    "chunk {k}: {on_disk} bytes on disk"
                );
            }
            Ok::<_, std::io::Error>(bytes::Bytes::from(vec![b'a' + (k % 26) as u8; CHUNK]))
        });
        let s = to_dir(d.path(), "app-7.log", body).await.unwrap();
        assert_eq!(s.bytes, (N * CHUNK) as u64);
        assert_eq!(PathBuf::from(&s.path), d.path().join("app-7.log"));
        let got = std::fs::read(&s.path).unwrap();
        assert_eq!(got.len(), N * CHUNK);
        assert!(got[CHUNK * 5..CHUNK * 6].iter().all(|&b| b == b'f'));

        let again = futures_util::stream::iter([Ok::<_, std::io::Error>(
            bytes::Bytes::from_static(b"new"),
        )]);
        let s2 = to_dir(d.path(), "app-7.log", again).await.unwrap();
        assert_eq!(PathBuf::from(&s2.path), d.path().join("app-7 (1).log"));
        assert_eq!(
            std::fs::metadata(d.path().join("app-7.log")).unwrap().len() as usize,
            N * CHUNK
        );
    }

    #[tokio::test]
    async fn a_stream_that_fails_leaves_no_file() {
        let d = tempfile::tempdir().unwrap();
        let body = futures_util::stream::iter([
            Ok(bytes::Bytes::from_static(b"half")),
            Err(std::io::Error::other("connection reset")),
        ]);
        let e = to_dir(d.path(), "app-7.log", body).await.unwrap_err();
        assert!(e.to_string().contains("connection reset"), "{e}");
        let mut left = tokio::fs::read_dir(d.path()).await.unwrap();
        assert!(left.next_entry().await.unwrap().is_none());
    }
}
