//! Cross-repository Focus PR aggregator (`GET /git/focus/prs`) with
//! Bitbucket workspace-level batching and 60 s stale-while-revalidate caching.
//!
//! Previously, Focus View issued `GET /repos/{id}/prs?state=open` per linked
//! repo (2 at a time) — 168 Bitbucket repos in one workspace caused 84 serial
//! RTT waves (25–50 s blank skeleton) and burned Bitbucket's 1,000 req/hr quota.
//! Grouping Bitbucket repos by `(git_account_id, workspace)` and calling
//! `GET /2.0/workspaces/{ws}/pullrequests/{selected_user}` collapses 168 calls
//! into 1–2 calls (~300–600 ms cold, `<0.1 ms` warm SWR hit).

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Extension, Json, Router};
use futures_util::stream::{self, StreamExt};
use otto_core::api::{PrState, PrSummary};
use otto_core::auth::AuthUser;
use otto_core::domain::{GitAccount, GitProviderKind, Repo};
use otto_core::{Id, Result};
use serde::{Deserialize, Serialize};

use crate::diff_cache::SingleFlight;
use crate::http::{account_token, fill_forge, retain_on_disk, ApiResult, GitCtx};
use crate::providers::bitbucket::Bitbucket;
use crate::providers::{detect, make_provider, GitProvider, RemoteRef};

const FRESH_TTL: Duration = Duration::from_secs(60);
const STALE_TTL: Duration = Duration::from_secs(300);
const MAX_CACHE_ENTRIES: usize = 32;
const FALLBACK_CONCURRENCY: usize = 6;

#[derive(Debug, Deserialize, Default)]
pub struct FocusPrsQuery {
    /// Bypass the 60 s SWR cache and refresh synchronously.
    #[serde(default)]
    pub fresh: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FocusPrRow {
    pub repo: Repo,
    pub pr: PrSummary,
}

#[derive(Debug, Clone, Serialize)]
pub struct FocusPrsResp {
    pub rows: Vec<FocusPrRow>,
    pub errors: usize,
    pub checked_repos: usize,
    pub stale: bool,
}

struct CacheEntry {
    at: Instant,
    resp: FocusPrsResp,
}

fn cache() -> &'static StdMutex<HashMap<String, CacheEntry>> {
    static C: OnceLock<StdMutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    C.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn flights() -> &'static SingleFlight<FocusPrsResp> {
    static F: OnceLock<SingleFlight<FocusPrsResp>> = OnceLock::new();
    F.get_or_init(SingleFlight::new)
}

fn bg_refreshing() -> &'static StdMutex<HashSet<String>> {
    static R: OnceLock<StdMutex<HashSet<String>>> = OnceLock::new();
    R.get_or_init(|| StdMutex::new(HashSet::new()))
}

/// Drop cached Focus PR snapshots (called after PR create/update/merge/decline).
pub(crate) fn invalidate_all() {
    cache().lock().unwrap_or_else(|p| p.into_inner()).clear();
}

pub(crate) fn router() -> Router<Arc<dyn GitCtx>> {
    Router::new().route("/git/focus/prs", get(focus_prs_handler))
}

async fn focus_prs_handler(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Query(q): Query<FocusPrsQuery>,
) -> ApiResult<Json<FocusPrsResp>> {
    let resp = aggregate_focus_prs(s, user, q.fresh, None).await?;
    Ok(Json(resp))
}

async fn visible_linked_repos(s: &dyn GitCtx, user: &AuthUser) -> Result<Vec<Repo>> {
    let mut all = s.store().list_all_repos().await?;
    if !user.0.is_root {
        let visible: HashSet<Id> = s
            .workspaces()
            .list_for_user(&user.0.id)
            .await?
            .into_iter()
            .map(|(ws, _)| ws.id)
            .collect();
        all.retain(|r| visible.contains(&r.workspace_id));
    }
    retain_on_disk(&mut all).await;
    all.iter_mut().for_each(fill_forge);
    all.retain(|r| r.git_account_id.is_some() && r.provider.is_some());
    Ok(all)
}

fn cache_key(user_id: &str, repos: &[Repo], base_override: Option<&str>) -> String {
    let mut items: Vec<(&str, &str, &str)> = repos
        .iter()
        .map(|r| {
            (
                r.id.as_str(),
                r.git_account_id.as_deref().unwrap_or(""),
                r.remote_url.as_deref().unwrap_or(""),
            )
        })
        .collect();
    items.sort_unstable();
    let mut h = DefaultHasher::new();
    user_id.hash(&mut h);
    base_override.hash(&mut h);
    items.hash(&mut h);
    format!("{user_id}:{:016x}", h.finish())
}

fn store_cache(key: String, resp: FocusPrsResp) {
    if resp.rows.is_empty() && resp.errors > 0 {
        return;
    }
    let mut m = cache().lock().unwrap_or_else(|p| p.into_inner());
    if m.len() >= MAX_CACHE_ENTRIES && !m.contains_key(&key) {
        m.retain(|_, e| e.at.elapsed() < STALE_TTL);
        if m.len() >= MAX_CACHE_ENTRIES {
            if let Some(oldest) = m.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) {
                m.remove(&oldest);
            }
        }
    }
    m.insert(
        key,
        CacheEntry {
            at: Instant::now(),
            resp,
        },
    );
}

fn make_bitbucket(account: &GitAccount, token: String, base_override: Option<&str>) -> Bitbucket {
    match base_override {
        Some(base) => Bitbucket::with_base(account.username.clone(), token, base.to_string()),
        None => Bitbucket::new(account.username.clone(), token),
    }
}

struct PreparedRepo {
    repo: Repo,
    account_id: Id,
    remote: RemoteRef,
}

async fn fetch_focus_prs_uncached(
    s: &dyn GitCtx,
    user: &AuthUser,
    repos: Vec<Repo>,
    bitbucket_base_override: Option<&str>,
) -> FocusPrsResp {
    let checked_repos = repos.len();
    if repos.is_empty() {
        return FocusPrsResp {
            rows: Vec::new(),
            errors: 0,
            checked_repos: 0,
            stale: false,
        };
    }

    // Load each distinct git account + token ONCE instead of once per repo.
    let mut accounts: HashMap<Id, (GitAccount, String)> = HashMap::new();
    let mut account_errors: HashSet<Id> = HashSet::new();
    let distinct_ids: HashSet<Id> = repos
        .iter()
        .filter_map(|r| r.git_account_id.clone())
        .collect();
    for acc_id in distinct_ids {
        match s.store().get_account(&acc_id).await {
            Ok(acc) if acc.user_id == user.0.id => match account_token(s, &acc).await {
                Ok(tok) => {
                    accounts.insert(acc_id, (acc, tok));
                }
                Err(_) => {
                    account_errors.insert(acc_id);
                }
            },
            _ => {
                account_errors.insert(acc_id);
            }
        }
    }

    let mut bb_groups: HashMap<(Id, String), Vec<PreparedRepo>> = HashMap::new();
    let mut per_repo: Vec<PreparedRepo> = Vec::new();
    let mut errors = 0usize;

    for repo in repos {
        let Some(acc_id) = repo.git_account_id.clone() else {
            continue;
        };
        if account_errors.contains(&acc_id) {
            errors += 1;
            continue;
        }
        let Some((acc, _)) = accounts.get(&acc_id) else {
            errors += 1;
            continue;
        };
        let Some(kind) = repo.provider else {
            continue;
        };
        if acc.provider != kind {
            errors += 1;
            continue;
        }
        let Some(remote_url) = repo.remote_url.as_deref() else {
            errors += 1;
            continue;
        };
        let Some((_, remote)) = detect(remote_url) else {
            errors += 1;
            continue;
        };
        if crate::providers::check_remote_reachable(kind, remote_url, acc.api_base_url.as_deref())
            .is_err()
        {
            errors += 1;
            continue;
        }
        let item = PreparedRepo {
            repo,
            account_id: acc_id.clone(),
            remote,
        };
        if kind == GitProviderKind::Bitbucket {
            let ws_key = item.remote.owner.to_ascii_lowercase();
            bb_groups.entry((acc_id, ws_key)).or_default().push(item);
        } else {
            per_repo.push(item);
        }
    }

    let mut rows: Vec<FocusPrRow> = Vec::new();

    // 1. Bitbucket workspace-level aggregation (1-2 calls per workspace instead of N calls).
    for ((acc_id, _ws_lower), group) in bb_groups {
        let Some((acc, tok)) = accounts.get(&acc_id) else {
            errors += group.len();
            continue;
        };
        let Some(first) = group.first() else {
            continue;
        };
        let ws_name = first.remote.owner.clone();
        let bb = make_bitbucket(acc, tok.clone(), bitbucket_base_override);
        match bb.list_workspace_open_prs(&ws_name).await {
            Ok(prs) => {
                // Index repos in this workspace by lowercase slug (multiple
                // clones of the same slug share the matched PRs).
                let mut by_slug: HashMap<String, Vec<&Repo>> = HashMap::new();
                for item in &group {
                    by_slug
                        .entry(item.remote.repo.to_ascii_lowercase())
                        .or_default()
                        .push(&item.repo);
                }
                for (slug, pr) in prs {
                    if let Some(matched) = by_slug.get(&slug) {
                        for repo in matched {
                            rows.push(FocusPrRow {
                                repo: (*repo).clone(),
                                pr: pr.clone(),
                            });
                        }
                    }
                }
            }
            Err(_) => {
                // Graceful fallback (e.g. PR-only token lacking Account: Read).
                per_repo.extend(group);
            }
        }
    }

    // 2. Bounded concurrent per-repo fallback for GitHub, GitLab, or fallback Bitbucket groups.
    if !per_repo.is_empty() {
        let mut providers: HashMap<Id, Arc<dyn GitProvider>> = HashMap::new();
        for (acc_id, (acc, tok)) in &accounts {
            let provider: Arc<dyn GitProvider> = if acc.provider == GitProviderKind::Bitbucket {
                Arc::new(make_bitbucket(acc, tok.clone(), bitbucket_base_override))
            } else {
                make_provider(acc, tok.clone())
            };
            providers.insert(acc_id.clone(), provider);
        }
        let results: Vec<std::result::Result<Vec<FocusPrRow>, ()>> = stream::iter(per_repo)
            .map(|item| {
                let provider = providers.get(&item.account_id).cloned();
                async move {
                    let provider = provider.ok_or(())?;
                    let page = provider
                        .list_prs(&item.remote, PrState::Open, 1, 50)
                        .await
                        .map_err(|_| ())?;
                    Ok(page
                        .items
                        .into_iter()
                        .map(|pr| FocusPrRow {
                            repo: item.repo.clone(),
                            pr,
                        })
                        .collect())
                }
            })
            .buffer_unordered(FALLBACK_CONCURRENCY)
            .collect()
            .await;
        for res in results {
            match res {
                Ok(r) => rows.extend(r),
                Err(()) => errors += 1,
            }
        }
    }

    rows.sort_by_key(|a| std::cmp::Reverse(a.pr.updated_at));
    FocusPrsResp {
        rows,
        errors,
        checked_repos,
        stale: false,
    }
}

/// Aggregate open PRs across all visible linked repos for `user`, backed by a
/// 60 s fresh / 300 s stale-while-revalidate server cache.
pub(crate) async fn aggregate_focus_prs(
    s: Arc<dyn GitCtx>,
    user: AuthUser,
    fresh: bool,
    bitbucket_base_override: Option<&str>,
) -> Result<FocusPrsResp> {
    let repos = visible_linked_repos(&*s, &user).await?;
    let key = cache_key(&user.0.id, &repos, bitbucket_base_override);

    if !fresh {
        let hit = {
            let m = cache().lock().unwrap_or_else(|p| p.into_inner());
            m.get(&key).map(|e| (e.at.elapsed(), e.resp.clone()))
        };
        if let Some((age, mut resp)) = hit {
            if age < FRESH_TTL {
                resp.stale = false;
                return Ok(resp);
            }
            if age < STALE_TTL {
                resp.stale = true;
                let should_spawn = bg_refreshing()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(key.clone());
                if should_spawn {
                    let s_bg = Arc::clone(&s);
                    let user_bg = user.clone();
                    let key_bg = key.clone();
                    let base_bg = bitbucket_base_override.map(str::to_string);
                    tokio::spawn(async move {
                        let fresh_resp =
                            fetch_focus_prs_uncached(&*s_bg, &user_bg, repos, base_bg.as_deref())
                                .await;
                        store_cache(key_bg.clone(), fresh_resp);
                        bg_refreshing()
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .remove(&key_bg);
                    });
                }
                return Ok(resp);
            }
        }
    }

    let flight_key = if fresh {
        format!("fresh\0{key}")
    } else {
        key.clone()
    };
    let base_owned = bitbucket_base_override.map(str::to_string);
    let key_owned = key.clone();
    flights()
        .run(&flight_key, move || async move {
            let resp = fetch_focus_prs_uncached(&*s, &user, repos, base_owned.as_deref()).await;
            store_cache(key_owned, resp.clone());
            Ok(resp)
        })
        .await
}
