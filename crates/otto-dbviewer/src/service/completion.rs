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

/// Convert a SQL [`ObjectDetail`] into index-ranked [`crate::complete::FieldSnap`]s
/// for lazy per-table enforced completion.
fn sql_completion_fields(detail: &ObjectDetail) -> Vec<crate::complete::FieldSnap> {
    use crate::complete::{rank_strength, FieldSnap, Rank};
    let mut ranks: HashMap<String, Rank> = HashMap::new();
    for idx in &detail.indexes {
        let r = if idx.name.eq_ignore_ascii_case("PRIMARY") {
            Rank::Pk
        } else if idx.unique {
            Rank::Unique
        } else {
            Rank::Index
        };
        for col in &idx.columns {
            let key = col.to_ascii_lowercase();
            let entry = ranks.entry(key).or_insert(r);
            if rank_strength(r) > rank_strength(*entry) {
                *entry = r;
            }
        }
    }
    let mut pk = Vec::new();
    let mut unique = Vec::new();
    let mut indexed = Vec::new();
    let mut plain = Vec::with_capacity(detail.columns.len());
    for col in &detail.columns {
        let key_rank = match col.key.as_deref() {
            Some(k) if k.eq_ignore_ascii_case("PRI") || k.eq_ignore_ascii_case("PK") => Rank::Pk,
            Some(k) if k.eq_ignore_ascii_case("UNI") => Rank::Unique,
            Some(k) if !k.is_empty() => Rank::Index,
            _ => Rank::Plain,
        };
        let idx_rank = if ranks.is_empty() {
            Rank::Plain
        } else {
            ranks
                .get(&col.name.to_ascii_lowercase())
                .copied()
                .unwrap_or(Rank::Plain)
        };
        let rank = if rank_strength(key_rank) >= rank_strength(idx_rank) {
            key_rank
        } else {
            idx_rank
        };
        let ty = (!col.data_type.is_empty()).then(|| col.data_type.clone());
        let snap = FieldSnap::new(col.name.clone(), ty, rank);
        match rank {
            Rank::Pk => pk.push(snap),
            Rank::Unique => unique.push(snap),
            Rank::Index => indexed.push(snap),
            Rank::Plain => plain.push(snap),
        }
    }
    pk.extend(unique);
    pk.extend(indexed);
    pk.extend(plain);
    pk
}

/// Which authorized SQL table(s) need column metadata for the current cursor
/// slot (empty when the cursor is not in a column slot or names no tables).
fn sql_referenced_tables(
    ctx: &CompletionContext,
    names_snap: &crate::complete::SchemaSnapshot,
) -> (bool, Vec<(String, crate::complete::ObjKind)>) {
    let sql_ctx = crate::complete::sql::analyze(&ctx.prefix, &ctx.suffix);
    if !matches!(
        sql_ctx.expect,
        crate::complete::sql::SqlExpect::Column { .. }
    ) {
        return (false, Vec::new());
    }
    let mut targets: Vec<(String, crate::complete::ObjKind)> = Vec::new();
    let mut push_target = |raw: &str| {
        if let Some(obj) = names_snap.object(raw) {
            if !targets
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(&obj.name))
            {
                targets.push((obj.name.clone(), obj.kind));
            }
        }
    };
    if let crate::complete::sql::SqlExpect::Column { qualifier: Some(q) } = &sql_ctx.expect {
        let resolved_q = sql_ctx
            .tables
            .iter()
            .find(|t| {
                t.alias
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(q))
                    || t.name.eq_ignore_ascii_case(q)
            })
            .map(|t| t.name.as_str())
            .unwrap_or(q.as_str());
        push_target(resolved_q);
    } else {
        for t in &sql_ctx.tables {
            push_target(&t.name);
        }
    }
    targets.truncate(8);
    (true, targets)
}

impl DbViewerService {
    /// Lightweight, authorized table/view/collection name snapshot for enforced
    /// completion (1 RTT instead of a 300-table/300-collection `schema_graph`
    /// storm). Every candidate node is filtered through `authorize_nodes`.
    async fn build_enforced_names_snapshot(
        &self,
        conn_id: &Id,
        user_id: &Id,
        engine: Engine,
        schema: &str,
        snap: &AccessSnapshot,
    ) -> Option<crate::complete::SchemaSnapshot> {
        use crate::complete::{ObjKind, ObjectSnap, SchemaSnapshot};

        if engine == Engine::Redis {
            return Some(SchemaSnapshot::default());
        }

        let mut candidates: Vec<SchemaNode> = Vec::new();
        if matches!(engine, Engine::Mysql | Engine::Postgres) {
            let tables_path = format!("db:{schema}/folder:tables");
            let views_path = format!("db:{schema}/folder:views");
            let (tables_res, views_res) = tokio::join!(
                self.schema_children_with_counts(conn_id, user_id, &tables_path, None, false),
                self.schema_children_with_counts(conn_id, user_id, &views_path, None, false),
            );
            let mut got_folder = false;
            if let Ok(nodes) = tables_res {
                got_folder = true;
                candidates.extend(nodes);
            }
            if let Ok(nodes) = views_res {
                got_folder = true;
                candidates.extend(nodes);
            }
            if !got_folder {
                let db_path = format!("db:{schema}");
                let top = self
                    .schema_children_with_counts(conn_id, user_id, &db_path, None, false)
                    .await
                    .ok()?;
                candidates.extend(top);
            }
        } else {
            let db_path = format!("db:{schema}");
            let top = self
                .schema_children_with_counts(conn_id, user_id, &db_path, None, false)
                .await
                .ok()?;
            let mut folders = Vec::new();
            for node in top {
                if node.kind == NodeKind::Folder {
                    let lower = node.id.to_ascii_lowercase();
                    if lower.contains("table") || lower.contains("view") || lower.contains("coll") {
                        folders.push(node.id);
                    }
                } else {
                    candidates.push(node);
                }
            }
            if !folders.is_empty() {
                let results = futures_util::future::join_all(folders.iter().map(|path| {
                    self.schema_children_with_counts(conn_id, user_id, path, None, false)
                }))
                .await;
                for nodes in results.into_iter().flatten() {
                    candidates.extend(nodes);
                }
            }
        }

        candidates.retain(|n| {
            matches!(
                n.kind,
                NodeKind::Table | NodeKind::View | NodeKind::Collection
            )
        });
        let ids: Vec<&str> = candidates.iter().map(|n| n.id.as_str()).collect();
        let allowed = self
            .authorize_nodes(snap, user_id, &ids, "db_browse")
            .await
            .ok()?;

        let objects = candidates
            .into_iter()
            .zip(allowed)
            .filter_map(|(node, ok)| {
                ok.then(|| ObjectSnap {
                    name: node.label,
                    kind: match node.kind {
                        NodeKind::View => ObjKind::View,
                        NodeKind::Collection => ObjKind::Collection,
                        _ => ObjKind::Table,
                    },
                    fields: Vec::new(),
                })
            })
            .collect();

        Some(SchemaSnapshot {
            databases: vec![schema.to_string()],
            objects,
            routines: Vec::new(),
        })
    }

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
        // Pre-tunnel resolution: authorize and compute cache keys BEFORE
        // touching `tunnel_for` so warm enforced completion hits answer in RAM
        // with zero SSH tunnel probes or DB RTTs.
        let prep = match tokio::time::timeout_at(
            deadline,
            self.prepare_resolve(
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
                items: prep
                    .driver
                    .assemble_completion(&crate::complete::SchemaSnapshot::default(), ctx),
                ..Default::default()
            };
            crate::complete::finalize(&mut resp, &ctx.prefix);
            return Ok(resp);
        }
        if prep.snap.enforced() {
            let schema = child.ok_or_else(|| {
                Error::Forbidden(
                    "select an authorized database before requesting completion".into(),
                )
            })?;
            let scope = format!("{user_id}\0{schema}");
            let fields_scope = format!("{user_id}\0{}\0{schema}", prep.meta_cache_key);
            let engine = prep.engine;
            let collection = (engine == Engine::Mongodb)
                .then(|| metadata::mongo_completion_collection(ctx))
                .flatten();

            // Pure-RAM fast path: if the names snapshot and any required
            // per-table/collection fields are already cached, assemble without
            // spawning a task or touching the SSH tunnel.
            if let Some(snapshot) = self
                .enforced_completions
                .get_snapshot(conn_id.as_str(), &scope)
            {
                let fast_snap: Option<Arc<crate::complete::SchemaSnapshot>> =
                    if engine == Engine::Mongodb {
                        match collection.as_deref() {
                            None => Some(snapshot),
                            Some(coll) => match snapshot.objects.iter().find(|o| o.name == coll) {
                                None => Some(snapshot),
                                Some(obj) => self
                                    .enforced_completions
                                    .get_fields(conn_id.as_str(), &fields_scope, coll)
                                    .map(|fields| {
                                        Arc::new(crate::complete::SchemaSnapshot {
                                            databases: snapshot.databases.clone(),
                                            objects: vec![crate::complete::ObjectSnap {
                                                name: obj.name.clone(),
                                                kind: obj.kind,
                                                fields: (*fields).clone(),
                                            }],
                                            routines: Vec::new(),
                                        })
                                    }),
                            },
                        }
                    } else {
                        let (wants_cols, targets) = sql_referenced_tables(ctx, &snapshot);
                        if !wants_cols {
                            Some(snapshot)
                        } else if targets.is_empty() {
                            let cached = self.enforced_completions.cached_fields_for_db(
                                conn_id.as_str(),
                                &fields_scope,
                                16,
                            );
                            if cached.is_empty() {
                                Some(snapshot)
                            } else {
                                let mut objects = Vec::with_capacity(cached.len());
                                for (name, fields) in cached {
                                    let kind = snapshot
                                        .object(&name)
                                        .map(|o| o.kind)
                                        .unwrap_or(crate::complete::ObjKind::Table);
                                    objects.push(crate::complete::ObjectSnap {
                                        name,
                                        kind,
                                        fields: (*fields).clone(),
                                    });
                                }
                                Some(Arc::new(crate::complete::SchemaSnapshot {
                                    databases: snapshot.databases.clone(),
                                    objects,
                                    routines: Vec::new(),
                                }))
                            }
                        } else {
                            let mut objects = Vec::with_capacity(targets.len());
                            let mut all_hit = true;
                            for (name, kind) in &targets {
                                match self.enforced_completions.get_fields(
                                    conn_id.as_str(),
                                    &fields_scope,
                                    name,
                                ) {
                                    Some(fields) => objects.push(crate::complete::ObjectSnap {
                                        name: name.clone(),
                                        kind: *kind,
                                        fields: (*fields).clone(),
                                    }),
                                    None => {
                                        all_hit = false;
                                        break;
                                    }
                                }
                            }
                            all_hit.then(|| {
                                Arc::new(crate::complete::SchemaSnapshot {
                                    databases: snapshot.databases.clone(),
                                    objects,
                                    routines: Vec::new(),
                                })
                            })
                        }
                    };
                if let Some(snap) = fast_snap {
                    let mut resp = CompletionResponse {
                        items: prep.driver.assemble_completion(&snap, ctx),
                        ..Default::default()
                    };
                    crate::complete::finalize(&mut resp, &ctx.prefix);
                    return Ok(resp);
                }
            }

            // Cache miss: build the lightweight names snapshot (1 RTT, NOT a
            // 300-table/300-collection `schema_graph` storm) and lazily fetch
            // `object_detail` ONLY for the referenced table(s)/collection in a
            // detached task so fast typing never cancels warmup.
            let svc = self.clone();
            let (cid, uid) = (conn_id.clone(), user_id.clone());
            let driver = Arc::clone(&prep.driver);
            let access_snap = prep.snap.clone();
            let task_ctx = ctx.clone();
            let handle = tokio::spawn(async move {
                let snapshot = svc
                    .enforced_completions
                    .snapshot_or_build(cid.as_str(), &scope, || async {
                        svc.build_enforced_names_snapshot(&cid, &uid, engine, &schema, &access_snap)
                            .await
                    })
                    .await;

                if engine == Engine::Mongodb {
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
                    return Ok(Arc::new(crate::complete::SchemaSnapshot {
                        databases: snapshot.databases.clone(),
                        objects: vec![crate::complete::ObjectSnap {
                            name: object.name.clone(),
                            kind: object.kind,
                            fields: (*fields).clone(),
                        }],
                        routines: Vec::new(),
                    }));
                }

                // SQL engines: lazily fetch columns ONLY for referenced
                // authorized tables in the current statement.
                let (wants_cols, targets) = sql_referenced_tables(&task_ctx, &snapshot);
                if !wants_cols {
                    return Ok(snapshot);
                }
                if targets.is_empty() {
                    let cached = svc.enforced_completions.cached_fields_for_db(
                        cid.as_str(),
                        &fields_scope,
                        16,
                    );
                    if cached.is_empty() {
                        return Ok(snapshot);
                    }
                    let objects = cached
                        .into_iter()
                        .map(|(name, fields)| {
                            let kind = snapshot
                                .object(&name)
                                .map(|o| o.kind)
                                .unwrap_or(crate::complete::ObjKind::Table);
                            crate::complete::ObjectSnap {
                                name,
                                kind,
                                fields: (*fields).clone(),
                            }
                        })
                        .collect();
                    return Ok(Arc::new(crate::complete::SchemaSnapshot {
                        databases: snapshot.databases.clone(),
                        objects,
                        routines: Vec::new(),
                    }));
                }
                let loaded =
                    futures_util::future::join_all(targets.into_iter().map(|(name, kind)| {
                        let svc = svc.clone();
                        let cid = cid.clone();
                        let uid = uid.clone();
                        let schema = schema.clone();
                        let fields_scope = fields_scope.clone();
                        async move {
                            let seg = if kind == crate::complete::ObjKind::View {
                                "view"
                            } else {
                                "table"
                            };
                            let fields = svc
                                .enforced_completions
                                .fields_or_build(cid.as_str(), &fields_scope, &name, || async {
                                    let path = NodePath::parse(&format!("db:{schema}"))
                                        .child(seg, &name)
                                        .to_id();
                                    match svc.object_detail(&cid, &uid, &path, false).await {
                                        Ok(detail) => sql_completion_fields(&detail),
                                        Err(_) => Vec::new(),
                                    }
                                })
                                .await;
                            crate::complete::ObjectSnap {
                                name,
                                kind,
                                fields: (*fields).clone(),
                            }
                        }
                    }))
                    .await;
                Ok(Arc::new(crate::complete::SchemaSnapshot {
                    databases: snapshot.databases.clone(),
                    objects: loaded,
                    routines: Vec::new(),
                }))
            });
            let snap = await_completion_bounded(handle, remaining, || {
                Arc::new(crate::complete::SchemaSnapshot::default())
            })
            .await?;
            let mut resp = CompletionResponse {
                items: driver.assemble_completion(&snap, ctx),
                ..Default::default()
            };
            crate::complete::finalize(&mut resp, &ctx.prefix);
            return Ok(resp);
        }

        let r = match tokio::time::timeout_at(deadline, self.finish_resolve(prep)).await {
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

    /// `statement` ran, or was stopped part-way, on this connection. If it may
    /// have changed the schema, forget what is cached and tell open pages: a
    /// run and an approved change both end here.
    pub(super) async fn note_schema_change(&self, r: &Resolved, conn_id: &Id, statement: &str) {
        if !crate::sql_class::changes_schema(r.config.engine, statement) {
            return;
        }
        self.drop_cached_metadata(r, conn_id).await;
        if let Ok(conn) = self.connections.get(conn_id).await {
            self.changes.fire(DbChange::Schema {
                connection_id: conn.id,
                workspace_id: conn.workspace_id,
            });
        }
    }

    /// Forget every cached schema view of a connection: completion snapshots,
    /// graphs, schema roots, schema children, and object details.
    pub(super) async fn drop_cached_metadata(&self, r: &Resolved, conn_id: &Id) {
        r.driver.invalidate_completion_cache(&r.config).await;
        self.enforced_completions.invalidate(conn_id.as_str());
        let prefix = format!("{conn_id}\0");
        self.graphs.invalidate_prefix(&prefix);
        self.schema_roots.invalidate_prefix(&prefix);
        self.schema_children.invalidate_prefix(&prefix);
        self.object_details.invalidate_prefix(&prefix);
        self.native_grants_cache.invalidate_prefix(&prefix);
        self.mysql_no_backslash_escapes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| !k.starts_with(&prefix));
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
