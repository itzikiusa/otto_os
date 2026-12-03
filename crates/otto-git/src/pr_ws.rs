//! Whitespace-ignoring PR diffs for forges without a server-side switch
//! (GitHub, GitLab): when the repo's own clone already holds both commits
//! the PR's diff is computed between, the diff is computed there with `-w`.
//! Nothing is fetched — when either commit is missing the caller serves the
//! forge's normal diff and says so (`whitespace_ignored: false`).

use axum::body::Bytes;

use crate::local::{DiffOpts, DiffTarget, LocalGit};
use crate::providers::{GitProvider, RemoteRef};

/// The `-w` diff of PR `number` from `git`, with `whitespace_ignored: true`,
/// plus whether the immutable-diff memo answered (`hit`/`miss`). `None` when
/// the forge does not say which commits the PR spans, a commit is not in
/// the clone, or git fails — every one of them falls back to the forge diff.
/// Memoised under the immutable-diff key, whose mode carries the `-w` flag.
pub(crate) async fn local_ws_diff(
    git: &LocalGit,
    provider: &dyn GitProvider,
    remote: &RemoteRef,
    number: u64,
    opts: &DiffOpts,
) -> Option<(Bytes, &'static str)> {
    let target = match provider.pr_diff_target(remote, number).await {
        Ok(Some(t)) => t,
        Ok(None) => return None,
        Err(e) => {
            tracing::debug!(pr = number, "pr diff range unavailable: {e}");
            return None;
        }
    };
    let (DiffTarget::Range(a, b) | DiffTarget::MergeBase(a, b)) = &target else {
        return None;
    };
    if !crate::local::diff_flags::is_sha(a) || !crate::local::diff_flags::is_sha(b) {
        return None;
    }
    let opts = DiffOpts {
        ignore_whitespace: true,
        ..opts.clone()
    };
    // G10: key by the authorized OID pair and check the immutable byte cache
    // BEFORE running commit-presence verification — warm hits spawn zero git.
    let (resolved, key) = crate::http::immutable_diff_key(git, &target, &opts).await?;
    if let Some(body) = crate::diff_cache::get_body(&key) {
        return Some((body, "hit"));
    }
    if !git.has_commits(&[a.as_str(), b.as_str()]).await {
        return None;
    }
    let mut resp = match git.diff_with(&resolved, &opts).await {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!(
                pr = number,
                "local -w diff failed, serving the forge diff: {e}"
            );
            return None;
        }
    };
    resp.whitespace_ignored = Some(true);
    let body = crate::http::diff_json(resp).await.ok()?;
    crate::diff_cache::put_body(key, body.clone());
    Some((body, "miss"))
}

use otto_core::api::DiffResp;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

type PrPathIdxMap = HashMap<usize, (Weak<DiffResp>, Arc<HashMap<String, Vec<usize>>>)>;
pub(crate) type PrProjCache = crate::diff_cache::ByteLru<(Weak<DiffResp>, Bytes)>;

fn pr_path_index_cache() -> &'static Mutex<PrPathIdxMap> {
    static C: OnceLock<Mutex<PrPathIdxMap>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn pr_proj_cache() -> &'static Mutex<PrProjCache> {
    static C: OnceLock<Mutex<PrProjCache>> = OnceLock::new();
    C.get_or_init(|| {
        Mutex::new(crate::diff_cache::ByteLru::new(
            16 << 20,
            4 << 20,
            256,
            Some(crate::diff_cache::PR_DIFF_PINNED_TTL),
        ))
    })
}

/// O(1) lookup of file indices in `diff.files` matching `path` or `old_path`,
/// backed by a per-`Arc<DiffResp>` path index built once on first single-file
/// projection (G11).
pub(crate) fn pr_diff_path_indices(
    diff: &Arc<DiffResp>,
    path: &str,
    old_path: Option<&str>,
) -> Vec<usize> {
    let ptr = Arc::as_ptr(diff) as usize;
    let weak = Arc::downgrade(diff);
    let idx_map = {
        let guard = pr_path_index_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        guard
            .get(&ptr)
            .and_then(|(w, m)| Weak::ptr_eq(w, &weak).then(|| Arc::clone(m)))
    };
    let index = idx_map.unwrap_or_else(|| {
        let mut by_path: HashMap<String, Vec<usize>> = HashMap::with_capacity(diff.files.len() * 2);
        for (i, f) in diff.files.iter().enumerate() {
            by_path.entry(f.path.clone()).or_default().push(i);
            if let Some(old) = f.old_path.as_deref() {
                if old != f.path {
                    by_path.entry(old.to_string()).or_default().push(i);
                }
            }
        }
        let arc = Arc::new(by_path);
        let mut guard = pr_path_index_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        guard.retain(|_, (w, _)| w.strong_count() > 0);
        if guard.len() >= 32 {
            guard.clear();
        }
        guard.insert(ptr, (weak, Arc::clone(&arc)));
        arc
    });
    let mut out: Vec<usize> = Vec::new();
    if let Some(v) = index.get(path) {
        out.extend_from_slice(v);
    }
    if let Some(old) = old_path {
        if old != path {
            if let Some(v) = index.get(old) {
                for &i in v {
                    if diff.files[i].old_path.as_deref() == Some(old) && !out.contains(&i) {
                        out.push(i);
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out
}
