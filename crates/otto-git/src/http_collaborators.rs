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
            .expect("collaborators cache poisoned")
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
                .expect("collaborators cache poisoned")
                .insert(
                    collaborators_key(&id, &account.id),
                    (std::time::Instant::now(), list.clone()),
                );
            list
        }
    };
    let needle = query.to_ascii_lowercase();
    Ok(Json(
        all.into_iter()
            .filter(|c| {
                needle.is_empty()
                    || c.name.to_ascii_lowercase().contains(&needle)
                    || c.display_name.to_ascii_lowercase().contains(&needle)
            })
            .collect(),
    ))
}
