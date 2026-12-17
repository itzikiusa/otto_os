//! Settings key/value repository (JSON values).

use crate::DbPool;
use otto_core::Result;
use sqlx::Row;

use crate::convert::{dberr, json};

/// Settings key for the first-party Otto MCP tool server (the `otto` server that
/// exposes Otto's read-only tools — including the DB connection tools — to an
/// agent session).
///
/// **Default ON for every workspace.** The `otto` MCP server is attached to every
/// agent session unless the user explicitly turns it off. The value is normally a
/// bare scalar (`true`/`false`) written by the settings toggle. A JSON object keyed
/// by workspace id (`{ "<ws>": false }`) is also honored for per-workspace
/// overrides; an unlisted workspace falls back to the default-ON. When on for a
/// workspace, agent spawns there inject the `otto` MCP server (into `.mcp.json` for
/// Claude, via `-c` overrides for Codex). Stored through the generic settings KV
/// (`PUT /api/v1/settings`); this constant is the single source of truth for the key.
pub const OTTO_MCP_ENABLED_KEY: &str = "otto_mcp_enabled";

/// Read the per-workspace `otto_mcp_enabled` flag from a settings value, applying
/// the precedence rules documented on [`OTTO_MCP_ENABLED_KEY`]: a scalar bool is
/// the global toggle; an object is consulted per workspace (explicit entry wins,
/// unlisted falls back to the default); **everything else — including an absent
/// value — is ON.** The server is opt-out, not opt-in. Pure (no I/O) so it is
/// trivially testable and reusable.
pub fn otto_mcp_enabled_for(value: Option<&serde_json::Value>, workspace_id: &str) -> bool {
    match value {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Object(map)) => {
            // Explicit per-workspace entry wins; unlisted ⇒ default ON.
            map.get(workspace_id)
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        }
        // Absent / malformed ⇒ default ON (attach to every session).
        _ => true,
    }
}

/// Settings key for the model that drafts PR titles/descriptions and commit
/// messages (`POST /repos/{id}/pr/draft`, `…/draft-commit-message`).
///
/// These turns are a narrow, mechanical job — read a diff, emit a title and a
/// bullet list — and they block a modal the user is sitting in front of, so the
/// default is the FASTEST model rather than the user's default agent model.
/// Drafting used to inherit the default (Opus) and take minutes. The value is a
/// bare string (`"haiku"`, `"sonnet"`, a full model id…); anything empty or
/// non-string falls back to [`PR_DRAFT_MODEL_DEFAULT`]. Stored through the
/// generic settings KV (`PUT /api/v1/settings`).
pub const PR_DRAFT_MODEL_KEY: &str = "pr_draft_model";

/// Default drafting model — fast, and more than capable of a title + bullets.
pub const PR_DRAFT_MODEL_DEFAULT: &str = "haiku";

/// Resolve the drafting model from a settings value, per
/// [`PR_DRAFT_MODEL_KEY`]. Pure (no I/O) so it is trivially testable.
pub fn pr_draft_model_from(value: Option<&serde_json::Value>) -> String {
    value
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(PR_DRAFT_MODEL_DEFAULT)
        .to_string()
}

/// Settings key for the GLOBAL default agent provider (a bare JSON string, e.g.
/// `"codex"`; empty/absent ⇒ unset). The per-workspace override lives in the
/// workspace's own `settings` JSON under
/// [`otto_core::provider::WORKSPACE_DEFAULT_PROVIDER_FIELD`]. Resolution order
/// (request → workspace → global → `"claude"`) is implemented once, in
/// `otto_server::provider_resolve` on top of [`otto_core::provider`].
pub const DEFAULT_PROVIDER_KEY: &str = "default_provider";

type PoolSettingsCache =
    std::collections::HashMap<String, (std::time::Instant, Option<serde_json::Value>)>;
type SettingsCache = std::collections::HashMap<u64, PoolSettingsCache>;

/// The process-wide cache behind [`SettingsRepo::get_cached`].
fn settings_cache() -> &'static std::sync::RwLock<SettingsCache> {
    static CACHE: std::sync::OnceLock<std::sync::RwLock<SettingsCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

#[derive(Clone)]
pub struct SettingsRepo {
    pool: DbPool,
}

impl SettingsRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn get(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let row = sqlx::query("SELECT value_json FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("setting"))?;
        row.map(|r| json(&r.get::<String, _>("value_json")))
            .transpose()
    }

    /// [`Self::get`] through a short per-process read cache (`ttl`), for hot
    /// paths that read the same few keys on EVERY call (the governed MCP
    /// pipeline reads 4–5 keys per tool call). Every write through this repo
    /// ([`Self::put`] / [`Self::delete`]) drops the key at once, so an
    /// in-process change is seen immediately; `ttl` only bounds staleness for a
    /// write from ANOTHER process (or a state-archive restore). Keyed by the
    /// pool's identity, so two databases in one process never mix.
    pub async fn get_cached(
        &self,
        key: &str,
        ttl: std::time::Duration,
    ) -> Result<Option<serde_json::Value>> {
        let pool_id = self.pool.id();
        if let Some((at, v)) = settings_cache()
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&pool_id)
            .and_then(|pool_map| pool_map.get(key))
        {
            if at.elapsed() < ttl {
                return Ok(v.clone());
            }
        }
        let v = self.get(key).await?;
        let mut cache = settings_cache().write().unwrap_or_else(|p| p.into_inner());
        // Bounded: a handful of hot keys per database; drop everything rather
        // than grow if something starts caching unbounded keys.
        let total: usize = cache.values().map(std::collections::HashMap::len).sum();
        if total > 256 {
            cache.clear();
        }
        cache
            .entry(pool_id)
            .or_default()
            .insert(key.to_string(), (std::time::Instant::now(), v.clone()));
        Ok(v)
    }

    fn invalidate(&self, key: &str) {
        if let Some(pool_map) = settings_cache()
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(&self.pool.id())
        {
            pool_map.remove(key);
        }
    }

    pub async fn put(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        self.invalidate(key);
        let r = sqlx::query(
            "INSERT INTO settings (key, value_json) VALUES (?, ?)
             ON CONFLICT (key) DO UPDATE SET value_json = excluded.value_json",
        )
        .bind(key)
        .bind(value.to_string())
        .execute(&self.pool)
        .await
        .map_err(dberr("put setting"));
        // Again AFTER the write: a concurrent `get_cached` that read the old
        // row between the first invalidation and the commit must not pin it.
        self.invalidate(key);
        r?;
        Ok(())
    }

    /// Write every key of `values` in ONE transaction — all or nothing — so a
    /// multi-key `PUT /settings` never leaves part of a request committed. The
    /// cache is dropped for every key before the write and again after it
    /// (committed or not), as in [`Self::put`].
    pub async fn put_many(
        &self,
        values: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        for key in values.keys() {
            self.invalidate(key);
        }
        let r = async {
            if values.is_empty() {
                return Ok(());
            }
            let pairs: Vec<(&str, String)> = values
                .iter()
                .map(|(k, v)| (k.as_str(), v.to_string()))
                .collect();
            let mut tx = self.pool.begin().await.map_err(dberr("put settings tx"))?;
            for chunk in pairs.chunks(400) {
                let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "INSERT INTO settings (key, value_json) ",
                );
                qb.push_values(chunk, |mut b, (key, val)| {
                    b.push_bind(*key).push_bind(val);
                });
                qb.push(" ON CONFLICT (key) DO UPDATE SET value_json = excluded.value_json");
                qb.build()
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("put setting"))?;
            }
            tx.commit().await.map_err(dberr("put settings commit"))
        }
        .await;
        for key in values.keys() {
            self.invalidate(key);
        }
        r
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        self.invalidate(key);
        let r = sqlx::query("DELETE FROM settings WHERE key = ?")
            .bind(key)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete setting"));
        self.invalidate(key);
        r?;
        Ok(())
    }

    pub async fn all(&self) -> Result<serde_json::Map<String, serde_json::Value>> {
        let rows = sqlx::query("SELECT key, value_json FROM settings")
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("settings"))?;
        let mut map = serde_json::Map::new();
        for r in rows {
            map.insert(
                r.get::<String, _>("key"),
                json(&r.get::<String, _>("value_json"))?,
            );
        }
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn put_many_writes_every_key_and_refreshes_the_cache() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        let repo = SettingsRepo::new(pool);
        let ttl = std::time::Duration::from_secs(60);
        repo.put("a", &json!(1)).await.unwrap();
        assert_eq!(repo.get_cached("a", ttl).await.unwrap(), Some(json!(1)));
        let mut batch = serde_json::Map::new();
        batch.insert("a".into(), json!(2));
        batch.insert("b".into(), json!({"x": true}));
        repo.put_many(&batch).await.unwrap();
        // The cached `a` is not pinned at its old value.
        assert_eq!(repo.get_cached("a", ttl).await.unwrap(), Some(json!(2)));
        assert_eq!(repo.get("b").await.unwrap(), Some(json!({"x": true})));
    }

    #[test]
    fn otto_mcp_enabled_precedence() {
        // Absent ⇒ ON (the server is attached to every session by default).
        assert!(otto_mcp_enabled_for(None, "ws1"));
        // Scalar toggles the global default.
        assert!(otto_mcp_enabled_for(Some(&json!(true)), "ws1"));
        assert!(!otto_mcp_enabled_for(Some(&json!(false)), "ws1"));
        // Per-workspace object: an explicit entry wins; an unlisted workspace
        // falls back to the default-ON.
        let map = json!({ "ws1": true, "ws2": false });
        assert!(otto_mcp_enabled_for(Some(&map), "ws1"));
        assert!(!otto_mcp_enabled_for(Some(&map), "ws2"));
        // Unlisted workspace ⇒ ON (default).
        assert!(otto_mcp_enabled_for(Some(&map), "ws3"));
        // Wrong shape ⇒ ON (best-effort attach; the toggle is the off switch).
        assert!(otto_mcp_enabled_for(Some(&json!("yes")), "ws1"));
    }

    #[test]
    fn pr_draft_model_falls_back_to_the_fast_default() {
        // Unset / blank / wrong shape must NEVER fall through to the user's
        // default agent model — inheriting a reasoning model is what made the
        // draft dialog sit for minutes.
        assert_eq!(pr_draft_model_from(None), PR_DRAFT_MODEL_DEFAULT);
        assert_eq!(
            pr_draft_model_from(Some(&json!(""))),
            PR_DRAFT_MODEL_DEFAULT
        );
        assert_eq!(
            pr_draft_model_from(Some(&json!("   "))),
            PR_DRAFT_MODEL_DEFAULT
        );
        assert_eq!(
            pr_draft_model_from(Some(&json!(true))),
            PR_DRAFT_MODEL_DEFAULT
        );
        // An explicit choice wins, whitespace-trimmed.
        assert_eq!(pr_draft_model_from(Some(&json!("sonnet"))), "sonnet");
        assert_eq!(pr_draft_model_from(Some(&json!("  opus  "))), "opus");
    }

    /// 0183 (sweep 2026-10-11 prefs S-1): custom providers that ran
    /// unconfined before S11-309 are recorded as exempt once; a provider the
    /// legacy allow-list confined stays confined, and a person's own exempt
    /// list is never rewritten.
    #[tokio::test]
    async fn sandbox_migration_keeps_existing_custom_providers_unconfined() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        let repo = SettingsRepo::new(pool.clone());
        let migration =
            include_str!("../migrations/0183_sandbox_exempt_existing_custom_providers.sql");
        let custom = json!({"opencode": {"cmd": "opencode", "args": []},
                            "mycli": {"cmd": "mycli", "args": []},
                            "claude": {"cmd": "claude", "args": []}});
        repo.put("providers", &custom).await.unwrap();
        let cases = [
            (
                json!({"enabled": true, "network": "full"}),
                json!({"enabled": true, "network": "full", "exempt_providers": ["mycli", "opencode"]}),
            ),
            (
                json!({"enabled": true, "providers": ["claude", "mycli"]}),
                json!({"enabled": true, "providers": ["claude", "mycli"], "exempt_providers": ["opencode"]}),
            ),
            (
                json!({"enabled": true, "exempt_providers": []}),
                json!({"enabled": true, "exempt_providers": []}),
            ),
            (
                json!({"enabled": true, "providers": ["opencode", "mycli"]}),
                json!({"enabled": true, "providers": ["opencode", "mycli"]}),
            ),
        ];
        for (before, after) in cases {
            repo.put("process_sandbox", &before).await.unwrap();
            sqlx::raw_sql(migration).execute(&pool).await.unwrap();
            let mut got = repo.get("process_sandbox").await.unwrap().unwrap();
            if let Some(list) = got
                .get_mut("exempt_providers")
                .and_then(|v| v.as_array_mut())
            {
                list.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            }
            assert_eq!(got, after, "from {before}");
        }
    }

    #[tokio::test]
    async fn get_cached_serves_repeats_and_sees_in_process_writes_at_once() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        let repo = SettingsRepo::new(pool.clone());
        let ttl = std::time::Duration::from_secs(60);
        repo.put("cache_probe", &json!(1)).await.unwrap();
        assert_eq!(
            repo.get_cached("cache_probe", ttl).await.unwrap(),
            Some(json!(1))
        );
        // A write that bypasses the repo is NOT seen inside the TTL — proof the
        // repeat read was served from the cache, not the database.
        sqlx::query("UPDATE settings SET value_json = '2' WHERE key = 'cache_probe'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            repo.get_cached("cache_probe", ttl).await.unwrap(),
            Some(json!(1))
        );
        // A write through the repo invalidates at once.
        repo.put("cache_probe", &json!(3)).await.unwrap();
        assert_eq!(
            repo.get_cached("cache_probe", ttl).await.unwrap(),
            Some(json!(3))
        );
        repo.delete("cache_probe").await.unwrap();
        assert_eq!(repo.get_cached("cache_probe", ttl).await.unwrap(), None);
        // A zero TTL always reads through.
        repo.put("cache_probe", &json!(4)).await.unwrap();
        sqlx::query("UPDATE settings SET value_json = '5' WHERE key = 'cache_probe'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            repo.get_cached("cache_probe", std::time::Duration::ZERO)
                .await
                .unwrap(),
            Some(json!(5))
        );
    }
}
