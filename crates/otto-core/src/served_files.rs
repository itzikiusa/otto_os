//! Which files the daemon hands out as they are: `/fs/raw` (previews) and the
//! local pages of the Browser. One policy, on top of [`crate::secret_paths`].
//! Every check takes an ALREADY-CANONICAL path.

use std::path::{Component, Path, PathBuf};

use crate::secret_paths as sp;
use crate::{Error, Result};

/// [`non_root_canonical_denied`] checks an ALREADY-canonicalized path so
/// `/fs/browse`, `/fs/stat`, and `/fs/read` validate the exact path they open
/// with zero double-`canonicalize` TOCTOU window.
pub fn non_root_canonical_denied(canonical: &Path) -> Result<()> {
    if sp::in_protected_dir(canonical) || sp::is_denied_file(canonical) {
        return Err(Error::Forbidden(format!(
            "{} holds credentials or Otto's own state; only the root user can open it",
            canonical.display()
        )));
    }
    Ok(())
}

/// Files that `/fs/raw` refuses unconditionally — even for the root user:
/// Otto's SQLite DB, secret sidecars, private keys/certs, and everything in
/// [`crate::secret_paths::is_denied_file`].
pub fn is_raw_denied_file(canonical: &Path) -> bool {
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    name.starts_with("otto.db")
        || name.starts_with("secrets")
        || name.ends_with(".key")
        || name.ends_with(".pem")
        || sp::is_denied_file(canonical)
}

/// Canonicalizes `p` when present and folds away macOS `/System/Volumes/Data`
/// firmlinks so prefix comparisons agree across spellings.
#[allow(clippy::disallowed_methods)] // sync helper: runs on the blocking pool
fn canon_folded(p: &Path) -> PathBuf {
    let resolved = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    sp::strip_firmlink(&resolved)
}

/// Media subtrees inside otherwise-protected directories (`data_dir`,
/// `~/.gemini`, `~/.config`) that `/fs/raw` explicitly permits for inline
/// conversation/artifact previews:
/// - `<data_dir>/snips/<file...>`
/// - `<data_dir>/sessions/<safe_sid>/inbox/<file...>` (never session logs/tokens)
/// - `<data_dir>/e2e-transcripts/<file...>`
/// - `~/.gemini/antigravity*/brain/<file...>`
/// - `~/.config/antigravity/brain/<file...>`
#[allow(clippy::disallowed_methods)] // sync helper: runs on the blocking pool
pub fn is_in_safe_media_subtree(canonical: &Path, data_dirs: &[PathBuf]) -> bool {
    let folded = sp::strip_firmlink(canonical);
    for base in data_dirs {
        let snips = base.join("snips");
        if folded.starts_with(&snips) && folded != snips {
            return true;
        }
        let e2e = base.join("e2e-transcripts");
        if folded.starts_with(&e2e) && folded != e2e {
            return true;
        }
        if let Ok(rel) = folded.strip_prefix(base.join("sessions")) {
            let mut comps = rel.components();
            if let (
                Some(Component::Normal(sid)),
                Some(Component::Normal(inbox)),
                Some(Component::Normal(_)),
            ) = (comps.next(), comps.next(), comps.next())
            {
                if inbox == "inbox"
                    && crate::paths::safe_component(&sid.to_string_lossy()).is_some()
                {
                    return true;
                }
            }
        }
    }
    if let Some(home) = sp::home_dir() {
        if let Ok(rel) = folded.strip_prefix(home.join(".gemini")) {
            let mut comps = rel.components();
            if let (
                Some(Component::Normal(app_dir)),
                Some(Component::Normal(brain)),
                Some(Component::Normal(_)),
            ) = (comps.next(), comps.next(), comps.next())
            {
                if app_dir.to_string_lossy().starts_with("antigravity") && brain == "brain" {
                    return true;
                }
            }
        }
        if let Ok(rel) = folded.strip_prefix(home.join(".config/antigravity/brain")) {
            if matches!(rel.components().next(), Some(Component::Normal(_))) {
                return true;
            }
        }
    }
    false
}

/// Otto's own state folders: this daemon's and the default ones.
pub fn state_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut data_dirs = vec![canon_folded(data_dir)];
    for d in sp::otto_data_dirs() {
        if !data_dirs.contains(&d) {
            data_dirs.push(d);
        }
    }
    data_dirs
}

/// Is `canonical` inside Otto's state, outside its media folders and the
/// agents' `work_areas` (`otto_sandbox::AGENT_DATA_SUBDIRS`)? Nobody is served
/// that, root included.
pub fn is_private_state(canonical: &Path, data_dirs: &[PathBuf], work_areas: &[&str]) -> bool {
    let folded = sp::strip_firmlink(canonical);
    data_dirs.iter().any(|d| folded.starts_with(d))
        && !is_in_safe_media_subtree(canonical, data_dirs)
        && !data_dirs
            .iter()
            .any(|d| work_areas.iter().any(|sub| folded.starts_with(d.join(sub))))
}

/// May a page (`otto_browser::pages`) be served this file? The rules of
/// `/fs/read` for a non-root person, and the refusals `/fs/raw` has for
/// everyone: a page runs scripts, so key files and Otto's state are never
/// handed to it.
pub fn page_file_refusal(
    canonical: &Path,
    restricted: bool,
    data_dir: &Path,
    work_areas: &[&str],
) -> Result<()> {
    if is_raw_denied_file(canonical)
        || is_private_state(canonical, &state_dirs(data_dir), work_areas)
    {
        return Err(Error::Forbidden(format!(
            "{} holds credentials or Otto's own state and cannot be served",
            canonical.display()
        )));
    }
    if restricted {
        non_root_canonical_denied(canonical)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_root_deny_covers_otto_data_dir_and_its_secrets() {
        // The default data dir is refused even when `$OTTO_DATA_DIR` points
        // elsewhere (the shared list in `crate::secret_paths`).
        let Some(home) = crate::secret_paths::home_dir() else {
            return;
        };
        let data = home.join("Library/Application Support/Otto");
        for rel in [
            "",
            "secrets.json",
            "otto.db",
            "tls/key.pem",
            "logs/ottod.log",
        ] {
            assert!(
                super::non_root_canonical_denied(&data.join(rel)).is_err(),
                "{rel} must be denied"
            );
        }
        let other = tempfile::tempdir().unwrap();
        assert!(super::non_root_canonical_denied(&other.path().canonicalize().unwrap()).is_ok());
    }

    /// S7-301: the `/System/Volumes/Data` firmlink spelling of the data dir,
    /// `~/.ssh` or `/private/etc` is refused like the short one.
    #[test]
    fn non_root_deny_covers_firmlink_spellings() {
        let Some(home) = crate::secret_paths::home_dir() else {
            return;
        };
        let fl = Path::new("/System/Volumes/Data").join(home.strip_prefix("/").unwrap());
        for p in [
            fl.join("Library/Application Support/Otto/otto.db"),
            fl.join(".ssh/config"),
            fl.join(".codex/auth.json"),
            PathBuf::from("/System/Volumes/Data/private/etc/hosts"),
        ] {
            assert!(
                super::non_root_canonical_denied(&p).is_err(),
                "{} must be denied",
                p.display()
            );
        }
    }
}
