//! Authorized completion snapshots, selected Mongo fields, and cache refresh.
use super::*;

/// Upper bound on how long a single `/db/completion` HTTP request waits for
/// metadata introspection. A detached background task keeps warming the schema
/// cache even if this deadline fires, while the caller immediately receives
/// partial (keyword-only) or empty suggestions instead of blocking typing for
/// tens of seconds on a slow remote database.
pub(crate) const COMPLETION_TIMEOUT: Duration = Duration::from_secs(3);

/// Wait for `handle` up to `budget`; on timeout return `fallback` without
/// cancelling the detached background task so its single-flight schema build
/// finishes warming the cache for the next keystroke.
async fn await_completion_bounded<T>(
    handle: tokio::task::JoinHandle<Result<T>>,
    budget: Duration,
    fallback: impl FnOnce() -> T,
) -> Result<T> {
    match tokio::time::timeout(budget, handle).await {
        Ok(joined) => {
            joined.map_err(|e| Error::Internal(format!("completion task failed: {e}")))?
        }
        Err(_) => Ok(fallback()),
    }
}

impl DbViewerService {
    pub async fn completion(
        &self,
        conn_id: &Id,
        user_id: &Id,
        ctx: &CompletionContext,
    ) -> Result<CompletionResponse> {
        self.completion_with_timeout(conn_id, user_id, ctx, COMPLETION_TIMEOUT)
            .await
    }

    pub(crate) async fn completion_with_timeout(
        &self,
        conn_id: &Id,
        user_id: &Id,
        ctx: &CompletionContext,
        budget: Duration,
    ) -> Result<CompletionResponse> {
        let deadline = tokio::time::Instant::now() + budget;
        let child = crate::access::child(ctx.database.as_deref().or(ctx.node.as_deref()));
        // One request per word typed: reuse a recent Keychain read, bounded by
        // the same completion budget so a slow tunnel/resolve never hangs typing.
        let r = match tokio::time::timeout_at(
            deadline,
            self.resolve_with(
                conn_id,
                user_id,
                child.as_deref(),
                "db_browse",
                SecretRead::CompletionCached,
            ),
        )
        .await
        {
            Ok(res) => res?,
            Err(_) => return Ok(CompletionResponse::default()),
        };
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let mut resp = CompletionResponse {
                items: r
                    .driver
                    .assemble_completion(&crate::complete::SchemaSnapshot::default(), ctx),
                ..Default::default()
            };
            crate::complete::finalize(&mut resp, &ctx.prefix);
            return Ok(resp);
        }
        if r.enforced {
            let schema = child.ok_or_else(|| {
                Error::Forbidden(
                    "select an authorized database before requesting completion".into(),
                )
            })?;
            // The access-scoped schema graph (only what this user may browse),
            // cached per (connection, user, schema) with a short TTL — it used
            // to be rebuilt on EVERY request, one `object_detail` round-trip per
            // table per word typed. Built in a detached task (see below) and
            // single-flight, then ranked by the engine's own assembler so an
            // enforced connection completes like an unrestricted one: tables
            // after FROM, in-scope columns PK-first after WHERE, keywords.
            let svc = self.clone();
            let (cid, uid) = (conn_id.clone(), user_id.clone());
            let collection = (r.config.engine == Engine::Mongodb)
                .then(|| metadata::mongo_completion_collection(ctx))
                .flatten();
            let config_key = r.config.cache_key();
            let handle = tokio::spawn(async move {
                let scope = format!("{uid}\0{schema}");
                let snapshot = svc
                    .enforced_completions
                    .snapshot_or_build(cid.as_str(), &scope, || async {
                        svc.schema_graph(&cid, &uid, &schema, ENFORCED_COMPLETION_MAX_TABLES)
                            .await
                            .ok()
                            .map(|graph| crate::complete::snapshot_from_graph(&graph))
                    })
                    .await;
                // The bulk Mongo graph is intentionally top-level only. Keep
                // that shared snapshot; cache just the selected collection's
                // nested fields separately, under its resolved credential scope.
                let Some(collection) = collection else {
                    return Ok(snapshot);
                };
                let Some(object) = snapshot
                    .objects
                    .iter()
                    .find(|object| object.name == collection)
                else {
                    return Ok(snapshot);
                };
                let fields_scope = format!("{uid}\0{config_key}\0{schema}");
                let fields = svc
                    .enforced_completions
                    .fields_or_build(cid.as_str(), &fields_scope, &collection, || async {
                        let path = NodePath::parse(&format!("db:{schema}"))
                            .child("coll", &collection)
                            .to_id();
                        match svc.object_detail(&cid, &uid, &path, false).await {
                            Ok(detail) => metadata::mongo_completion_fields(&detail),
                            Err(_) => Vec::new(),
                        }
                    })
                    .await;
                // A field slot only needs this collection. Do not clone/cache
                // every other collection's columns for every word typed.
                Ok(Arc::new(crate::complete::SchemaSnapshot {
                    databases: snapshot.databases.clone(),
                    objects: vec![crate::complete::ObjectSnap {
                        name: object.name.clone(),
                        kind: object.kind,
                        fields: (*fields).clone(),
                    }],
                    routines: Vec::new(),
                }))
            });
            let snap = await_completion_bounded(handle, remaining, || {
                Arc::new(crate::complete::SchemaSnapshot::default())
            })
            .await?;
            let mut resp = CompletionResponse {
                items: r.driver.assemble_completion(&snap, ctx),
                ..Default::default()
            };
            crate::complete::finalize(&mut resp, &ctx.prefix);
            return Ok(resp);
        }
        // Detached from the request: the editor aborts a superseded completion
        // fetch on the next keystroke, which drops this handler future. The
        // first request for a connection also pays the schema-snapshot build
        // (seconds on a remote DB); run in the request's future it was
        // cancelled part-way on every keystroke and nothing was ever cached,
        // so completion stayed empty until the user paused for the whole build.
        // A spawned task finishes (and caches) the build even when nobody waits
        // for the answer; later requests wait on its single-flight gate.
        let prefix = ctx.prefix.clone();
        let fallback_driver = Arc::clone(&r.driver);
        let fallback_ctx = ctx.clone();
        let task_ctx = ctx.clone();
        let handle = tokio::spawn(async move {
            r.with_lifecycle(r.driver.completion(&r.config, &task_ctx))
                .await
        });
        let mut resp = await_completion_bounded(handle, remaining, || CompletionResponse {
            items: fallback_driver
                .assemble_completion(&crate::complete::SchemaSnapshot::default(), &fallback_ctx),
            ..Default::default()
        })
        .await?;
        // Bound what one keystroke ships: only items that can match the typed
        // word, at most MAX_COMPLETION_ITEMS of them (`truncated` past that).
        crate::complete::finalize(&mut resp, &prefix);
        Ok(resp)
    }

    /// Drop the cached completion snapshot for a connection so the next
    /// completion re-introspects the live schema. Backs the UI "Refresh schema"
    /// action — keeping smart completion in sync with a schema the user just
    /// changed — and is a no-op for engines without a snapshot cache (Redis).
    pub async fn refresh_completion_cache(&self, conn_id: &Id, user_id: &Id) -> Result<()> {
        let child = crate::access::child(None);
        let r = self
            .resolve(conn_id, user_id, child.as_deref(), "discover")
            .await?;
        self.drop_cached_metadata(&r, conn_id).await;
        Ok(())
    }

    /// Forget every cached schema view of a connection: completion snapshots,
    /// graphs, schema roots and object details.
    pub(super) async fn drop_cached_metadata(&self, r: &Resolved, conn_id: &Id) {
        r.driver.invalidate_completion_cache(&r.config).await;
        self.enforced_completions.invalidate(conn_id.as_str());
        let prefix = format!("{conn_id}\0");
        self.graphs.invalidate_prefix(&prefix);
        self.schema_roots.invalidate_prefix(&prefix);
        self.object_details.invalidate_prefix(&prefix);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn completion_timeout_returns_fallback_without_cancelling_cache_warmup() {
        let finished = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&finished);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            done.store(true, Ordering::SeqCst);
            Ok::<String, Error>("full-schema".into())
        });

        let started = Instant::now();
        let value = await_completion_bounded(handle, Duration::from_millis(20), || {
            "partial-fallback".to_string()
        })
        .await
        .expect("timeout returns fallback Ok");
        assert_eq!(value, "partial-fallback");
        assert!(started.elapsed() < Duration::from_millis(75));

        // Detached warmup task must still finish warming the cache.
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(finished.load(Ordering::SeqCst));
    }
}
