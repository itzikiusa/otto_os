//! Safe skill-file discovery, archive extraction, and workspace confinement
//! shared by the Skills Evaluator (`otto-server::skill_eval`).

use std::path::{Path, PathBuf};

use otto_core::{Error, Result};

/// Hard byte cap on a skill file read from disk or archive (1 MiB).
pub const MAX_SKILL_FILE_BYTES: u64 = 1024 * 1024;

/// Locate a `SKILL.md` (or the first `*.md`) under `dir` without following
/// symlinks.
#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking
pub fn find_skill_file(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    let mut md_fallback: Option<PathBuf> = None;
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                if p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
                    return Some(p);
                } else if p.extension().and_then(|x| x.to_str()) == Some("md")
                    && md_fallback.is_none()
                {
                    md_fallback = Some(p);
                }
            }
        }
    }
    md_fallback
}

/// Extract a `.zip` or `.tar.gz`/`.tgz`/`.gz` archive into `dest`.
#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking
pub fn extract_archive(archive: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)
        .map_err(|e| Error::Internal(format!("create extract dir: {e}")))?;
    let name = archive.to_string_lossy();
    let ends_ci = |suffix: &str| {
        name.len()
            .checked_sub(suffix.len())
            .is_some_and(|start| name.as_bytes()[start..].eq_ignore_ascii_case(suffix.as_bytes()))
    };
    let status = if ends_ci(".zip") {
        std::process::Command::new("unzip")
            .args(["-o", "-P", "", "--"])
            .arg(archive)
            .arg("-d")
            .arg(dest)
            .stdin(std::process::Stdio::null())
            .status()
    } else if ends_ci(".tar.gz") || ends_ci(".tgz") || ends_ci(".gz") {
        std::process::Command::new("tar")
            .args(["--no-same-owner", "--no-same-permissions", "-xzf"])
            .arg(archive)
            .arg("-C")
            .arg(dest)
            .stdin(std::process::Stdio::null())
            .status()
    } else {
        return Err(Error::Invalid(format!(
            "unsupported archive type: {}",
            archive.display()
        )));
    };
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(Error::Upstream(format!("extract failed (exit {s})"))),
        Err(e) => Err(Error::Internal(format!("spawn extractor: {e}"))),
    }
}

/// Extract an archive into `dest`, locate its `SKILL.md`, and verify that every
/// referenced script exists inside the extracted skill package (OT-33.14).
#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking
pub fn extract_archive_and_verify_scripts(
    archive: &Path,
    dest: &Path,
    skill_name: &str,
    revision_id: &str,
) -> Result<(PathBuf, crate::governance::ScriptVerificationReport)> {
    extract_archive(archive, dest)?;
    let skill_file = find_skill_file(dest)
        .ok_or_else(|| Error::NotFound("no SKILL.md / .md inside archive".into()))?;
    let confined = otto_core::paths::resolves_under(dest, &skill_file).ok_or_else(|| {
        Error::Forbidden("archive skill file escapes extraction directory".into())
    })?;
    let skill_root = confined.parent().unwrap_or(dest);
    let body = read_skill_file_capped(&confined)?;
    let report = crate::governance::verify_referenced_scripts(
        skill_root,
        skill_name,
        revision_id,
        &archive.display().to_string(),
        &body,
    );
    Ok((confined, report))
}

/// Read a skill file up to [`MAX_SKILL_FILE_BYTES`] with a single bounded read
/// (no TOCTOU gap and refuses symlinks).
pub fn read_skill_file_capped(path: &Path) -> Result<String> {
    use std::io::Read as _;
    let sym = std::fs::symlink_metadata(path)
        .map_err(|e| Error::Internal(format!("stat skill file: {e}")))?;
    if sym.file_type().is_symlink() {
        return Err(Error::Forbidden("skill file must not be a symlink".into()));
    }
    if sym.len() > MAX_SKILL_FILE_BYTES {
        return Err(Error::PayloadTooLarge(
            "skill file exceeds 1 MiB limit".into(),
        ));
    }
    let file =
        std::fs::File::open(path).map_err(|e| Error::Internal(format!("read skill file: {e}")))?;
    let opened = file
        .metadata()
        .map_err(|e| Error::Internal(format!("stat opened skill file: {e}")))?;
    if !opened.is_file() {
        return Err(Error::Forbidden("skill file must be a regular file".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (sym.dev(), sym.ino()) != (opened.dev(), opened.ino()) {
            return Err(Error::Forbidden(
                "skill file changed during open (possible symlink swap)".into(),
            ));
        }
    }
    let mut bytes = Vec::with_capacity((opened.len() as usize).min(MAX_SKILL_FILE_BYTES as usize));
    file.take(MAX_SKILL_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::Internal(format!("read skill file: {e}")))?;
    if bytes.len() as u64 > MAX_SKILL_FILE_BYTES {
        return Err(Error::PayloadTooLarge(
            "skill file exceeds 1 MiB limit".into(),
        ));
    }
    String::from_utf8(bytes)
        .map_err(|e| Error::Invalid(format!("skill file is not valid UTF-8: {e}")))
}

/// Confine a non-root caller's skill path to `ws_root` and reject secret paths.
pub fn confine_non_root_path(ws_root: &Path, candidate: &Path) -> Result<PathBuf> {
    let confined = otto_core::paths::resolves_under(ws_root, candidate)
        .ok_or_else(|| Error::Forbidden("skill path must reside inside the workspace".into()))?;
    if otto_core::secret_paths::is_denied_file(&confined)
        || otto_core::secret_paths::in_protected_dir(&confined)
    {
        return Err(Error::Forbidden(
            "skill path points to a protected secret file".into(),
        ));
    }
    Ok(confined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_skill_file_capped_rejects_symlinks_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let ok_file = dir.path().join("SKILL.md");
        std::fs::write(&ok_file, "# Skill\nbody\n").unwrap();
        assert_eq!(read_skill_file_capped(&ok_file).unwrap(), "# Skill\nbody\n");

        let big_file = dir.path().join("BIG.md");
        std::fs::write(&big_file, vec![b'a'; (MAX_SKILL_FILE_BYTES as usize) + 1]).unwrap();
        assert!(matches!(
            read_skill_file_capped(&big_file),
            Err(Error::PayloadTooLarge(_))
        ));

        #[cfg(unix)]
        {
            let link = dir.path().join("link.md");
            std::os::unix::fs::symlink(&ok_file, &link).unwrap();
            assert!(matches!(
                read_skill_file_capped(&link),
                Err(Error::Forbidden(_))
            ));
        }
    }
}
