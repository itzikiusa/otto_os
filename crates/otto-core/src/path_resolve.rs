//! Pure batched filesystem path verification for `POST /api/v1/fs/resolve`.
//!
//! Kept in `otto-core` so `otto-server`'s route handler stays a thin wrapper
//! and every crate can reuse the exact same resolution rules (cwd, extra roots,
//! enclosing `.git` root fallback, git-diff `a/`/`b/` prefix stripping,
//! trailing-`/` directory hint, and non-root secret-path confinement).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{expand_home_strict, is_broad_non_project_root};
use crate::secret_paths::{in_protected_dir, is_denied_file};

/// Maximum candidates accepted per `POST /api/v1/fs/resolve` request.
pub const MAX_RESOLVE_CANDIDATES: usize = 128;

#[derive(Debug, Clone, Deserialize)]
pub struct FsResolveRequest {
    pub candidates: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub roots: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsResolveResult {
    pub candidate: String,
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsResolveResponse {
    pub results: Vec<FsResolveResult>,
}

/// Resolve a batch of printed path candidates on the blocking pool.
#[allow(clippy::disallowed_methods)] // sync helper: callers run this via spawn_blocking
pub fn resolve_candidates_blocking(req: FsResolveRequest, restricted: bool) -> FsResolveResponse {
    let mut search_roots: Vec<PathBuf> = Vec::new();
    let mut push_root = |p: PathBuf| {
        if !search_roots.contains(&p) {
            search_roots.push(p);
        }
    };

    let cwd_dir = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| expand_home_strict(s).ok());
    if let Some(c) = cwd_dir.clone() {
        push_root(c);
    }
    for r in &req.roots {
        if let Ok(p) = expand_home_strict(r.trim()) {
            if p.is_absolute() {
                push_root(p);
            }
        }
    }
    // Enclosing `.git` root walked up from `cwd` (cached once per batch) so
    // repo-root-relative paths still resolve when `cwd` is a nested subdir.
    if let Some(ref cwd) = cwd_dir {
        if let Some(git_root) = cwd
            .ancestors()
            .find(|a| !is_broad_non_project_root(a) && a.join(".git").exists())
        {
            push_root(git_root.to_path_buf());
        }
    }

    let probe = |p: &Path, dir_only: bool| -> Option<(String, bool)> {
        let canon = p.canonicalize().ok()?;
        if restricted && (in_protected_dir(&canon) || is_denied_file(&canon)) {
            return None;
        }
        let is_dir = std::fs::metadata(&canon).ok()?.is_dir();
        (!dir_only || is_dir).then(|| (canon.to_string_lossy().into_owned(), is_dir))
    };

    let results = req
        .candidates
        .into_iter()
        .map(|candidate| {
            let trimmed = candidate.trim();
            let hit = if trimmed.is_empty()
                || trimmed.len() > 4096
                || trimmed.contains(['\0', '\n', '\r'])
            {
                None
            } else {
                let dir_only = trimmed.len() > 1 && trimmed.ends_with('/');
                let clean = if dir_only {
                    let stripped = trimmed.trim_end_matches('/');
                    if stripped.is_empty() {
                        "/"
                    } else {
                        stripped
                    }
                } else {
                    trimmed
                };
                if clean.starts_with('/') || clean == "~" || clean.starts_with("~/") {
                    expand_home_strict(clean)
                        .ok()
                        .and_then(|p| probe(&p, dir_only))
                } else {
                    let alt = clean
                        .strip_prefix("a/")
                        .or_else(|| clean.strip_prefix("b/"));
                    std::iter::once(clean).chain(alt).find_map(|variant| {
                        let mut rel = variant;
                        while let Some(stripped) = rel.strip_prefix("./") {
                            rel = stripped;
                        }
                        search_roots
                            .iter()
                            .find_map(|root| probe(&root.join(rel), dir_only))
                    })
                }
            };
            match hit {
                Some((path, is_dir)) => FsResolveResult {
                    candidate,
                    exists: true,
                    path: Some(path),
                    is_dir,
                },
                None => FsResolveResult {
                    candidate,
                    exists: false,
                    path: None,
                    is_dir: false,
                },
            }
        })
        .collect();

    FsResolveResponse { results }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_leading_slashes_resolve_root_not_cwd() {
        let cwd = std::env::temp_dir();
        let req = FsResolveRequest {
            candidates: vec!["//".into(), "///".into()],
            cwd: Some(cwd.to_string_lossy().into_owned()),
            roots: vec![],
        };
        let resp = resolve_candidates_blocking(req, false);
        assert_eq!(resp.results.len(), 2);
        for res in &resp.results {
            assert!(res.exists);
            assert!(res.is_dir);
            assert_eq!(
                res.path.as_deref(),
                Some("/"),
                "candidate {:?} must resolve to root, not cwd",
                res.candidate
            );
        }
    }
}
