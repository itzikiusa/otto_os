//! Lazy MongoDB collection counts and cross-database catalog search.

use super::*;

/// Shared semaphore limiting concurrent MongoDB `estimatedDocumentCount` RPCs
/// across all expanded databases.
pub(super) struct SharedCountLimiter(pub(super) std::sync::Arc<tokio::sync::Semaphore>);

impl Default for SharedCountLimiter {
    fn default() -> Self {
        Self(std::sync::Arc::new(tokio::sync::Semaphore::new(8)))
    }
}

/// Cached collection count estimates (`(cache_key, db, coll) -> (label, fetched_at)`).
pub(super) type CountCacheMap =
    std::collections::HashMap<(String, String, String), (String, Instant)>;
/// Cached recent object-search results (`(cache_key, schema) -> (query_lower, hits, truncated, at)`).
pub(super) type SearchCacheMap =
    std::collections::HashMap<(String, Option<String>), (String, Vec<ObjectHit>, bool, Instant)>;

pub(super) const COUNT_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);
const COUNT_INLINE_CAP: usize = 40;
const COUNT_INLINE_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);
const SEARCH_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30);
const SEARCH_MAX_DBS: usize = 64;

impl MongoDriver {
    pub(super) async fn fetch_collection_counts(
        &self,
        cache_key: &str,
        db: &mongodb::Database,
        db_name: &str,
        labels: Vec<String>,
        budget: Option<std::time::Duration>,
    ) -> Vec<(String, String)> {
        let sem = self.count_limiter.0.clone();
        let fut = futures_util::stream::iter(labels)
            .map(|label| {
                let db = db.clone();
                let sem = sem.clone();
                async move {
                    let Ok(_permit) = sem.acquire().await else {
                        return None;
                    };
                    let coll: Collection<Document> = db.collection(&label);
                    coll.estimated_document_count()
                        .await
                        .ok()
                        .map(|n| (label, compact_count(n as i64)))
                }
            })
            .buffer_unordered(8)
            .collect::<Vec<_>>();
        let raw = match budget {
            Some(dur) => tokio::time::timeout(dur, fut).await.unwrap_or_default(),
            None => fut.await,
        };
        let mut out = Vec::with_capacity(raw.len());
        let now = Instant::now();
        let mut cache = self.count_cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= 2048 {
            cache.retain(|_, (_, at)| at.elapsed() < COUNT_CACHE_TTL);
            if cache.len() >= 2048 {
                let mut by_age: Vec<_> =
                    cache.iter().map(|(k, (_, at))| (k.clone(), *at)).collect();
                let evict_n = 256.min(by_age.len());
                if by_age.len() > evict_n {
                    by_age.select_nth_unstable_by_key(evict_n, |(_, at)| *at);
                    by_age.truncate(evict_n);
                }
                for (k, _) in by_age {
                    cache.remove(&k);
                }
            }
        }
        for (label, detail) in raw.into_iter().flatten() {
            cache.insert(
                (cache_key.to_string(), db_name.to_string(), label.clone()),
                (detail.clone(), now),
            );
            out.push((label, detail));
        }
        out
    }

    pub(super) async fn schema_children_with_counts_impl(
        &self,
        cfg: &ResolvedConfig,
        parent: &NodePath,
        filter: Option<&str>,
        counts: bool,
    ) -> Result<Vec<SchemaNode>> {
        let mut nodes = self.schema_children(cfg, parent, filter).await?;
        if !counts || parent.get("coll").is_some() {
            return Ok(nodes);
        }
        let Some(db_name) = parent.get("db") else {
            return Ok(nodes);
        };
        let cache_key = cfg.cache_key();
        let mut to_fetch: Vec<(usize, String)> = Vec::new();
        {
            let mut cache = self.count_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.retain(|_, (_, at)| at.elapsed() < COUNT_CACHE_TTL);
            for (idx, node) in nodes.iter_mut().enumerate() {
                let k = (cache_key.clone(), db_name.to_string(), node.label.clone());
                if let Some((detail, _)) = cache.get(&k) {
                    node.detail = Some(detail.clone());
                } else if to_fetch.len() < COUNT_INLINE_CAP {
                    to_fetch.push((idx, node.label.clone()));
                }
            }
        }
        if !to_fetch.is_empty() {
            let client = self.connect(cfg).await?;
            let db = client.database(db_name);
            let fetched = self
                .fetch_collection_counts(
                    &cache_key,
                    &db,
                    db_name,
                    to_fetch.iter().map(|(_, l)| l.clone()).collect(),
                    Some(COUNT_INLINE_BUDGET),
                )
                .await;
            let fetched_map: std::collections::HashMap<String, String> =
                fetched.into_iter().collect();
            for (idx, label) in to_fetch {
                if let Some(detail) = fetched_map.get(&label) {
                    nodes[idx].detail = Some(detail.clone());
                }
            }
        }
        Ok(nodes)
    }

    pub(super) async fn schema_node_counts_impl(
        &self,
        cfg: &ResolvedConfig,
        parent: &NodePath,
        labels: &[String],
    ) -> Result<Vec<(String, String)>> {
        if labels.is_empty() || parent.get("coll").is_some() {
            return Ok(Vec::new());
        }
        let Some(db_name) = parent.get("db") else {
            return Ok(Vec::new());
        };
        let cache_key = cfg.cache_key();
        let mut out = Vec::new();
        let mut missing = Vec::new();
        {
            let mut cache = self.count_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.retain(|_, (_, at)| at.elapsed() < COUNT_CACHE_TTL);
            for label in labels.iter().take(64) {
                let k = (cache_key.clone(), db_name.to_string(), label.clone());
                if let Some((detail, _)) = cache.get(&k) {
                    out.push((label.clone(), detail.clone()));
                } else {
                    missing.push(label.clone());
                }
            }
        }
        if !missing.is_empty() {
            let client = self.connect(cfg).await?;
            let db = client.database(db_name);
            out.extend(
                self.fetch_collection_counts(&cache_key, &db, db_name, missing, None)
                    .await,
            );
        }
        Ok(out)
    }

    pub(super) async fn search_objects_impl(
        &self,
        cfg: &ResolvedConfig,
        req: &ObjectSearchReq,
    ) -> Result<ObjectSearchResult> {
        if !req.wants("collection") {
            return Ok(ObjectSearchResult {
                supported: true,
                ..Default::default()
            });
        }
        let limit = req.capped();
        let needle = req.q.to_lowercase();
        let cache_key = cfg.cache_key();
        let schema_key = (!req.all_schemas()).then(|| req.schema.clone()).flatten();

        if !needle.is_empty() {
            let mut cache = self.search_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.retain(|_, (_, _, _, at)| at.elapsed() < SEARCH_CACHE_TTL);
            if let Some((prev_q, prev_hits, prev_trunc, _)) =
                cache.get(&(cache_key.clone(), schema_key.clone()))
            {
                if !*prev_trunc && !prev_q.is_empty() && needle.starts_with(prev_q.as_str()) {
                    let mut hits: Vec<ObjectHit> = prev_hits
                        .iter()
                        .filter(|h| contains_ci_lower(&h.name, &needle))
                        .take(limit.saturating_add(1))
                        .cloned()
                        .collect();
                    let truncated = hits.len() > limit;
                    hits.truncate(limit);
                    return Ok(ObjectSearchResult {
                        hits,
                        truncated,
                        scanned: 0,
                        supported: true,
                    });
                }
            }
        }

        let client = self.connect(cfg).await?;
        let (dbs, databases_omitted) = if req.all_schemas() {
            let mut names = client
                .list_database_names()
                .await
                .map_err(types::upstream)?;
            names.sort_by(|a, b| {
                let rank = |n: &str| SYSTEM_DBS.iter().position(|s| *s == n).map_or(0, |i| i + 1);
                rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
            });
            let omitted = names.len() > SEARCH_MAX_DBS;
            names.truncate(SEARCH_MAX_DBS);
            (names, omitted)
        } else {
            (req.schema.clone().into_iter().collect(), false)
        };

        let regex_filter = (!needle.is_empty())
            .then(|| doc! { "name": { "$regex": regex_escape(&needle), "$options": "i" } });

        let mut stream = futures_util::stream::iter(dbs)
            .map(|db_name| {
                let db = client.database(&db_name);
                let filter = regex_filter.clone();
                async move {
                    let mut action = db.list_collection_names();
                    if let Some(f) = filter {
                        action = action.filter(f);
                    }
                    let res = action.await;
                    (db_name, res)
                }
            })
            .buffer_unordered(8);

        let mut hits = Vec::new();
        let mut truncated = false;
        let mut scanned = 0usize;
        while let Some((db_name, res)) = stream.next().await {
            scanned += 1;
            let names = match res {
                Ok(mut n) => {
                    n.sort();
                    n
                }
                Err(_) => continue,
            };
            for name in names {
                if !needle.is_empty() && !contains_ci_lower(&name, &needle) {
                    continue;
                }
                if hits.len() >= limit {
                    truncated = true;
                    break;
                }
                hits.push(ObjectHit {
                    schema: db_name.clone(),
                    name: name.clone(),
                    kind: NodeKind::Collection,
                    path: format!("db:{db_name}/coll:{name}"),
                });
            }
            if truncated {
                break;
            }
        }
        hits.sort_by(|a, b| a.schema.cmp(&b.schema).then_with(|| a.name.cmp(&b.name)));

        truncated |= databases_omitted;
        if !needle.is_empty() && !truncated {
            let mut cache = self.search_cache.lock().unwrap_or_else(|e| e.into_inner());
            let key = (cache_key, schema_key);
            if cache.len() >= 128 && !cache.contains_key(&key) {
                if let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, (_, _, _, at))| *at)
                    .map(|(k, _)| k.clone())
                {
                    cache.remove(&oldest);
                }
            }
            cache.insert(key, (needle, hits.clone(), truncated, Instant::now()));
        }

        Ok(ObjectSearchResult {
            hits,
            truncated,
            scanned,
            supported: true,
        })
    }
}

fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for ch in s.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Zero-allocation case-insensitive substring check (`needle_lower` is already
/// lowercased; ASCII fast-path falls back to `.to_lowercase()` only for non-ASCII).
pub(super) fn contains_ci_lower(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let first_upper = first.to_ascii_uppercase();
        let end = hb.len() - nb.len();
        let mut i = 0usize;
        while i <= end {
            let b = hb[i];
            if (b == first || b == first_upper) && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                return true;
            }
            i += 1;
        }
        return false;
    }
    haystack.to_lowercase().contains(needle_lower)
}

#[cfg(test)]
mod perf_guard_tests {
    use super::*;

    #[test]
    fn perf_guard_mongo_contains_ci_lower_zero_alloc_parity() {
        assert!(contains_ci_lower("UserSessions_2026", "sessions"));
        assert!(!contains_ci_lower("UserSessions_2026", "orders"));
        assert!(contains_ci_lower("CaféLogs", "café"));
        assert!(contains_ci_lower("anything", ""));
    }
}
