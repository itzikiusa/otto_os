//! Names for a chat-started workflow run's origin: the Slack person, the
//! conversation ("#payments", a DM as the other person's name, a group DM as
//! its members) and the triggering message's permalink — resolved by the
//! daemon through the integration's bot token ([`SlackApi`], its client and
//! guards), never from the browser.
//!
//! `users.info` (scope `users:read`), `conversations.info` (`channels:read`;
//! `groups:read` / `im:read` / `mpim:read` for private channels and DMs) and
//! `chat.getPermalink` (no scope). One request per id per [`TTL`], shared by
//! concurrent callers; a failure leaves the id (cached for [`MISS_TTL`]) and
//! is logged once per method and reason, never surfaced as an error.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::OnceCell;

use crate::slack_api::{SlackApi, SlackError};

/// A known name is kept an hour (a rename shows within that).
const TTL: Duration = Duration::from_secs(3600);
/// A failed lookup (missing scope, not in the channel, Slack down) is retried
/// after 10 minutes, not on every page load.
const MISS_TTL: Duration = Duration::from_secs(600);

/// What a lookup found; `None` keeps the id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OriginNames {
    pub user_name: Option<String>,
    pub channel_name: Option<String>,
    pub permalink: Option<String>,
}

/// Hard cap on cached origin-name entries; LRU eviction keeps memory bounded
/// even under sustained bursts of unique messages/channels within TTL.
const MAX_CACHE_ENTRIES: usize = 4_096;

type Cell = Arc<OnceCell<(Instant, Option<String>)>>;

struct CacheEntry {
    last_used: Instant,
    cell: Cell,
}

fn cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static C: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn expired(c: &Cell) -> bool {
    c.get()
        .is_some_and(|(at, v)| at.elapsed() > if v.is_some() { TTL } else { MISS_TTL })
}

/// `fetch` once per `key` while its answer is fresh; concurrent callers of
/// the same key share the one request.
async fn cached<F: std::future::Future<Output = Option<String>>>(
    key: String,
    fetch: F,
) -> Option<String> {
    let now = Instant::now();
    let cell = {
        let mut m = cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = m.get_mut(&key) {
            if !expired(&entry.cell) {
                entry.last_used = now;
                entry.cell.clone()
            } else {
                let c = Cell::default();
                entry.last_used = now;
                entry.cell = c.clone();
                c
            }
        } else {
            if m.len() >= MAX_CACHE_ENTRIES {
                m.retain(|_, e| !expired(&e.cell));
            }
            if m.len() >= MAX_CACHE_ENTRIES {
                // Evict least-recently-used entries down to 90% of cap so
                // bursts don't pay an O(n) eviction scan on every insert.
                let target = (MAX_CACHE_ENTRIES * 9) / 10;
                let to_drop = m.len().saturating_sub(target).max(1);
                let mut by_age: Vec<(Instant, String)> =
                    m.iter().map(|(k, e)| (e.last_used, k.clone())).collect();
                by_age.sort_unstable_by_key(|(t, _)| *t);
                for (_, old_key) in by_age.into_iter().take(to_drop) {
                    m.remove(&old_key);
                }
            }
            let c = Cell::default();
            m.insert(
                key,
                CacheEntry {
                    last_used: now,
                    cell: c.clone(),
                },
            );
            c
        }
    };
    cell.get_or_init(|| async { (Instant::now(), fetch.await) })
        .await
        .1
        .clone()
}

/// Log a failed lookup once per method and reason (a missing scope would
/// otherwise repeat on every page).
fn report_once(e: &SlackError, scope_hint: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let key = format!("{}:{}", e.method, e.code);
    let first = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key);
    if !first {
        return;
    }
    if e.code == "missing_scope" {
        let scope = e.needed.as_deref().unwrap_or(scope_hint);
        tracing::warn!(
            "slack names: {} needs the `{scope}` scope — workflow runs show Slack ids instead of names \
             (OAuth & Permissions → Bot Token Scopes, then reinstall the app)",
            e.method
        );
    } else {
        tracing::warn!("slack names: {e} — workflow runs show Slack ids instead of names");
    }
}

async fn lookup(
    api: &SlackApi,
    method: &str,
    params: &[(&str, String)],
    scope: &str,
) -> Option<Value> {
    match api.call(method, params).await {
        Ok(v) => Some(v),
        Err(e) => {
            report_once(&e, scope);
            None
        }
    }
}

/// A member's display name, else real name, else handle.
async fn user_name(api: &SlackApi, scope: &str, user: &str) -> Option<String> {
    cached(format!("{scope}\0u\0{user}"), async {
        let v = lookup(
            api,
            "users.info",
            &[("user", user.to_string())],
            "users:read",
        )
        .await?;
        crate::slack_directory::parse_users(&json!({ "members": [v["user"]] }))
            .into_iter()
            .next()
            .map(|u| u.name)
    })
    .await
}

/// "#name" for a channel, the other person for a DM, the members for a group
/// DM (from its `mpdm-a--b--c-1` name, no extra call).
async fn channel_name(api: &SlackApi, scope: &str, chat: &str) -> Option<String> {
    cached(format!("{scope}\0c\0{chat}"), async {
        let v = lookup(
            api,
            "conversations.info",
            &[("channel", chat.to_string())],
            "channels:read",
        )
        .await?;
        let c = &v["channel"];
        let name = c["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
        if c["is_im"].as_bool() == Some(true) {
            return Box::pin(user_name(api, scope, c["user"].as_str()?)).await;
        }
        if c["is_mpim"].as_bool() == Some(true) {
            let members = name?.strip_prefix("mpdm-")?;
            let members = members.rsplit_once('-').map_or(members, |(m, _)| m);
            return Some(members.split("--").collect::<Vec<_>>().join(", "));
        }
        name.map(|n| format!("#{n}"))
    })
    .await
}

/// Slack's own link to the message (`ts`) in `chat`.
async fn permalink(api: &SlackApi, scope: &str, chat: &str, ts: &str) -> Option<String> {
    cached(format!("{scope}\0p\0{chat}\0{ts}"), async {
        let params = [
            ("channel", chat.to_string()),
            ("message_ts", ts.to_string()),
        ];
        let v = lookup(api, "chat.getPermalink", &params, "").await?;
        v["permalink"]
            .as_str()
            .filter(|u| u.starts_with("https://"))
            .map(str::to_string)
    })
    .await
}

/// The names for one origin; each part only when asked for (`Some` id).
/// `scope` keys the cache (the Otto workspace whose bot asks).
pub async fn resolve(
    api: &SlackApi,
    scope: &str,
    user: Option<&str>,
    chat: Option<&str>,
    ts: Option<&str>,
) -> OriginNames {
    let (user_name, channel_name, permalink) = tokio::join!(
        async {
            match user {
                Some(u) => user_name(api, scope, u).await,
                None => None,
            }
        },
        async {
            match chat {
                Some(c) => channel_name(api, scope, c).await,
                None => None,
            }
        },
        async {
            match (chat, ts) {
                (Some(c), Some(t)) => permalink(api, scope, c, t).await,
                _ => None,
            }
        },
    );
    OriginNames {
        user_name,
        channel_name,
        permalink,
    }
}

#[cfg(test)]
#[path = "slack_names_tests.rs"]
mod tests;
