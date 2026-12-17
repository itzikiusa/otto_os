//! Collaborators (create-PR reviewer typeahead): `GET /repos/{id}/collaborators`.
//! Split out of `http.rs` to stay under the per-file LOC ratchet.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use otto_core::api::Collaborator;
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::Id;
use serde::Deserialize;

use super::{
    authorized_repo_account, provider_ctx_with_account, refresh_remote, repo_ctx, ApiResult, GitCtx,
};

#[derive(Deserialize)]
pub(super) struct CollaboratorsQuery {
    pub(super) q: Option<String>,
}

/// Per-repo cache slot: fetch time + the unfiltered collaborator list.
type CollaboratorsCache = StdMutex<HashMap<String, (std::time::Instant, Vec<Collaborator>)>>;

/// Process-wide 30 s cache of the UNFILTERED collaborator list per repo id —
/// the typeahead fires per keystroke and the provider list is stable; `q`
/// filtering happens after the cache.
pub(super) fn collaborators_cache() -> &'static CollaboratorsCache {
    static CACHE: OnceLock<CollaboratorsCache> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

const COLLABORATORS_TTL: std::time::Duration = std::time::Duration::from_secs(30);

pub(super) fn collaborators_key(repo: &Id, account: &Id) -> String {
    format!("{repo}\u{1f}{account}")
}

/// `GET /repos/{id}/collaborators?q=` — provider-backed reviewer typeahead.
/// ws viewer + S4 (the call uses the bound account's token via provider_ctx).
/// Provider errors surface as-is; the UI degrades to a free-text input.
pub(super) async fn repo_collaborators(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<CollaboratorsQuery>,
) -> ApiResult<Json<Vec<Collaborator>>> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let repo = refresh_remote(&s, repo).await?;
    let query = q.q.unwrap_or_default();
    // S4 on EVERY call, cache hit or not, and the slot is keyed by the account
    // whose token fetched it: a hit used to hand a non-owner the list the
    // owner's credential had fetched, without any ownership check.
    let bound = authorized_repo_account(&s, &user, &repo).await?;
    let cached = bound.as_ref().and_then(|a| {
        collaborators_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&collaborators_key(&id, &a.id))
            .filter(|(at, _)| at.elapsed() < COLLABORATORS_TTL)
            .map(|(_, list)| list.clone())
    });
    let all = match cached {
        Some(list) => list,
        None => {
            let (provider, remote, account) = provider_ctx_with_account(&s, &user, &repo).await?;
            // Fetch unfiltered so one provider call serves every keystroke.
            let list = provider.list_collaborators(&remote, "").await?;
            collaborators_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    collaborators_key(&id, &account.id),
                    (std::time::Instant::now(), list.clone()),
                );
            list
        }
    };
    let needle = query.to_ascii_lowercase();
    let nb = needle.as_bytes();
    Ok(Json(
        all.into_iter()
            .filter(|c| {
                nb.is_empty()
                    || contains_ascii_ci_lower(&c.name, nb)
                    || contains_ascii_ci_lower(&c.display_name, nb)
            })
            .collect(),
    ))
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` is
/// already ASCII-lowercased bytes).
pub(crate) fn contains_ascii_ci_lower(haystack: &str, needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    if needle_lower.len() > hb.len() {
        return false;
    }
    let first = needle_lower[0];
    let first_upper = first.to_ascii_uppercase();
    let end = hb.len() - needle_lower.len();
    let mut i = 0usize;
    while i <= end {
        let b = hb[i];
        if (b == first || b == first_upper)
            && hb[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod perf_guard_tests {
    use super::*;

    #[test]
    fn perf_guard_collaborator_ascii_ci_zero_alloc_parity() {
        assert!(contains_ascii_ci_lower("Alice-Dev", b"alice"));
        assert!(contains_ascii_ci_lower("Alice-Dev", b"dev"));
        assert!(!contains_ascii_ci_lower("Alice-Dev", b"bob"));
        assert!(contains_ascii_ci_lower("Alice", b""));
    }

    #[test]
    fn collaborators_cache_recovers_from_poisoned_mutex() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = collaborators_cache().lock().unwrap();
            panic!("poison collaborators cache");
        }));
        let mut guard = collaborators_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(
            "repo-poison-test".into(),
            (std::time::Instant::now(), vec![]),
        );
        assert!(guard.contains_key("repo-poison-test"));
        guard.remove("repo-poison-test");
        drop(guard);
        collaborators_cache().clear_poison();
    }
}
