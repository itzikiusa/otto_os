//! Vault search, switcher, tags and backlink navigation.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use otto_core::{Error, Result};

use super::{fts_expr, parse_search_query, MutexExt, RwLockExt, VaultEngine};
use crate::scan;
use crate::types::{
    Backlink, BacklinkPage, SearchHit, SearchOpts, SearchPage, SearchReq, SwitchHit, TagCount,
};

/// Backlinks per page when the caller names no limit, and the most one
/// request may ask for (each row may read its source note for context).
const BACKLINKS_DEFAULT_LIMIT: usize = 100;
const BACKLINKS_MAX_LIMIT: usize = 200;

impl VaultEngine {
    pub async fn search(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
    ) -> Result<Vec<SearchHit>> {
        self.search_with_opts(ws, id, req, SearchOpts::default())
            .await
    }

    /// Like [`Self::search`], with caller-controlled options (e.g.
    /// `include_snippets: false` to skip `.md` disk reads when the caller
    /// discards snippets). Also skips the `search_index_status` query since
    /// only hits are returned.
    pub async fn search_with_opts(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
        opts: SearchOpts,
    ) -> Result<Vec<SearchHit>> {
        let (hits, _) = self.search_hits_inner(ws, id, req, opts).await?;
        Ok(hits)
    }

    /// [`Self::search`] plus the index completeness the hits were drawn from.
    pub async fn search_page(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
    ) -> Result<SearchPage> {
        self.search_page_with_opts(ws, id, req, SearchOpts::default())
            .await
    }

    /// [`Self::search_page`] with caller-controlled [`SearchOpts`].
    pub async fn search_page_with_opts(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
        opts: SearchOpts,
    ) -> Result<SearchPage> {
        let (hits, has_text) = self.search_hits_inner(ws, id, req, opts).await?;
        let index = if !has_text {
            None
        } else {
            self.search_index_status(id).await
        };
        Ok(SearchPage { hits, index })
    }

    async fn search_hits_inner(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SearchReq,
        opts: SearchOpts,
    ) -> Result<(Vec<SearchHit>, bool)> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let limit = if req.limit == 0 || req.limit > 200 {
            50
        } else {
            req.limit
        } as i64;
        // Operator syntax inside the query string:
        // tag:x path:y type:z status:s stale:true|false orphan:true|false links-to:note
        let parsed = parse_search_query(
            &req.query,
            req.tag.clone(),
            req.path_prefix.clone(),
            req.okf_type.clone(),
        );
        let text = parsed.text;
        // Filters run in SQL before the LIMIT (a tagged match ranked below
        // the first page is still found) — no whole-table reads per search.
        let tag = parsed.tag.map(|t| t.trim_start_matches('#').to_string());
        let path_prefix = parsed
            .path_prefix
            .map(|p| p.trim_start_matches('/').to_string());
        let okf_type = parsed.okf_type;
        let okf_status = parsed.okf_status;
        let links_to = parsed.links_to;
        let verification = parsed.verification;
        let scope = parsed.scope;
        let has_extra_filters =
            verification.is_some() || scope.is_some_and(|s| s != crate::types::SearchScope::All);
        let filters = crate::store::SearchFilters {
            tag: tag.as_deref().filter(|t| !t.is_empty()),
            path_prefix: path_prefix.as_deref().filter(|p| !p.is_empty()),
            okf_type: okf_type.as_deref().filter(|t| !t.is_empty()),
            okf_status: okf_status.as_deref().filter(|s| !s.is_empty()),
            stale: parsed.stale,
            orphan: parsed.orphan,
            links_to: links_to.as_deref().filter(|l| !l.is_empty()),
        };
        use crate::store::SearchMode;
        let has_text = !text.trim().is_empty();
        let mut fts_page = None;
        let mut hits: Vec<SearchHit> = if !has_extra_filters {
            let raw_hits = if has_text && self.fts_ready().await {
                let expr = fts_expr(&text);
                let got = if expr.is_empty() {
                    Vec::new()
                } else {
                    self.store
                        .search_filtered(id, SearchMode::Fts(&expr), &filters, limit)
                        .await
                        .unwrap_or_default()
                };
                if !got.is_empty() {
                    fts_page = Some(expr);
                }
                if got.is_empty() {
                    self.store
                        .search_filtered(id, SearchMode::Like(&text), &filters, limit)
                        .await?
                } else {
                    got
                }
            } else if has_text {
                self.store
                    .search_filtered(id, SearchMode::Like(&text), &filters, limit)
                    .await?
            } else {
                self.store
                    .search_filtered(id, SearchMode::FilterOnly, &filters, limit)
                    .await?
            };
            raw_hits
                .into_iter()
                .map(|(path, title, snippet, score, reserved)| SearchHit {
                    path,
                    title,
                    snippet,
                    score,
                    reserved,
                })
                .collect()
        } else {
            // OT-31.07 & OT-31.08: When verification or Markdown segment scope
            // filters are active, page through ranked candidates until `limit`
            // matching hits are collected or candidates are exhausted so
            // higher-ranked out-of-scope / unverified hits never hide matches.
            let all_fm: Arc<HashMap<String, String>> = Arc::new(if verification.is_some() {
                self.store
                    .all_note_frontmatters(id)
                    .await?
                    .into_iter()
                    .map(|(p, _, fm, _)| (p, fm))
                    .collect()
            } else {
                HashMap::new()
            });
            let fts_ready = has_text && self.fts_ready().await;
            let expr = if fts_ready {
                fts_expr(&text)
            } else {
                String::new()
            };
            let mut use_fts = fts_ready && !expr.is_empty();
            let page_size: i64 = (limit.saturating_mul(4)).clamp(64, 500);
            let max_hits = limit as usize;
            let mut collected: Vec<SearchHit> = Vec::with_capacity(max_hits);
            let mut offset: i64 = 0;

            loop {
                let page_rows = if use_fts {
                    let got = self
                        .store
                        .search_filtered_paged(
                            id,
                            SearchMode::Fts(&expr),
                            &filters,
                            page_size,
                            offset,
                        )
                        .await
                        .unwrap_or_default();
                    if offset == 0 && got.is_empty() {
                        use_fts = false;
                        self.store
                            .search_filtered_paged(
                                id,
                                SearchMode::Like(&text),
                                &filters,
                                page_size,
                                0,
                            )
                            .await?
                    } else {
                        if !got.is_empty() {
                            fts_page = Some(expr.clone());
                        }
                        got
                    }
                } else if has_text {
                    self.store
                        .search_filtered_paged(
                            id,
                            SearchMode::Like(&text),
                            &filters,
                            page_size,
                            offset,
                        )
                        .await?
                } else {
                    self.store
                        .search_filtered_paged(
                            id,
                            SearchMode::FilterOnly,
                            &filters,
                            page_size,
                            offset,
                        )
                        .await?
                };
                let fetched_len = page_rows.len() as i64;
                if fetched_len == 0 {
                    break;
                }
                offset += fetched_len;

                let page_hits: Vec<SearchHit> = page_rows
                    .into_iter()
                    .map(|(path, title, snippet, score, reserved)| SearchHit {
                        path,
                        title,
                        snippet,
                        score,
                        reserved,
                    })
                    .collect();
                let fm_ref = all_fm.clone();
                let root = v.root_path.clone();
                let q_text = text.clone();
                let want_ver = verification.clone();
                let want_scope = scope.unwrap_or(crate::types::SearchScope::All);
                let remaining = max_hits.saturating_sub(collected.len());
                let matched_page = tokio::task::spawn_blocking(move || {
                    let now = chrono::Utc::now();
                    let mut filtered = Vec::new();
                    for mut h in page_hits {
                        if let Some(ref vf) = want_ver {
                            let fm: serde_json::Value = fm_ref
                                .get(&h.path)
                                .and_then(|s| serde_json::from_str(s).ok())
                                .unwrap_or(serde_json::Value::Null);
                            let st = crate::search_ops::classify_verification(&fm, now);
                            if !crate::search_ops::matches_verification_filter(st, vf) {
                                continue;
                            }
                        }
                        if want_scope != crate::types::SearchScope::All {
                            let Ok(raw) =
                                std::fs::read_to_string(std::path::Path::new(&root).join(&h.path))
                            else {
                                continue;
                            };
                            let seg_hits = crate::search_ops::search_note_segments(
                                &h.path,
                                &h.title,
                                &raw,
                                &q_text,
                                want_scope,
                                crate::types::VerificationStatus::Unverified,
                            );
                            let Some(first) = seg_hits.first() else {
                                continue;
                            };
                            h.snippet = first.snippet.clone();
                        }
                        filtered.push(h);
                        if filtered.len() >= remaining {
                            break;
                        }
                    }
                    filtered
                })
                .await
                .map_err(|e| Error::Internal(format!("search filter task: {e}")))?;

                collected.extend(matched_page);
                if collected.len() >= max_hits || fetched_len < page_size {
                    break;
                }
            }
            collected
        };
        if opts.include_snippets && scope.is_none_or(|s| s == crate::types::SearchScope::All) {
            if let Some(expr) = fts_page {
                self.fill_snippets(&v.root_path, &expr, &mut hits).await;
            }
        }
        Ok((hits, has_text))
    }

    pub async fn switcher(self: &Arc<Self>, ws: &str, id: i64, q: &str) -> Result<Vec<SwitchHit>> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let state = self.index_state(id);
        state.ensure(&self.store, id).await?;
        let gen = self.generation(id).load(Ordering::Relaxed);
        let graph_gen = self.graph_generation(id).load(Ordering::Relaxed);
        // Acquire the index read lock ONLY long enough to grab/build the
        // generation-keyed Arc snapshot, then score off-lock on a blocking worker.
        let cands = {
            let cached = state.cache.read_ok();
            let ix = cached
                .as_ref()
                .ok_or_else(|| Error::Conflict("Vault index is refreshing; retry".into()))?;
            self.search_index.switcher_snapshot(id, gen, graph_gen, ix)
        };
        let q_owned = q.to_string();
        tokio::task::spawn_blocking(move || {
            crate::search_index::SearchIndexes::score_switcher(&cands, &q_owned)
        })
        .await
        .map_err(|e| Error::Internal(format!("Vault switcher: {e}")))
    }

    pub async fn tags(self: &Arc<Self>, ws: &str, id: i64) -> Result<Vec<TagCount>> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        self.store.tag_counts(id).await
    }

    pub async fn backlinks(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
    ) -> Result<Vec<Backlink>> {
        Ok(self
            .backlinks_page(ws, id, path, 0, BACKLINKS_DEFAULT_LIMIT)
            .await?
            .backlinks)
    }

    /// One page of backlinks with their context snippets, plus the total.
    /// `limit` 0 means the default; anything above [`BACKLINKS_MAX_LIMIT`] is
    /// clamped, so neither a hub note's fan-in nor a caller (the UI, an MCP
    /// agent) can make one request read and ship thousands of rows.
    pub async fn backlinks_page(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> Result<BacklinkPage> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let rel = Self::check_rel(path)?;
        let limit = match limit {
            0 => BACKLINKS_DEFAULT_LIMIT,
            n => n.min(BACKLINKS_MAX_LIMIT),
        };
        let stem = rel.rsplit('/').next().unwrap_or(&rel);
        let stem_noext = stem.strip_suffix(".md").unwrap_or(stem).to_lowercase();
        let rel_lower = rel.to_lowercase();
        let (rows, total) = self
            .store
            .backlinks_hashed_page(id, &rel, offset, limit)
            .await?;
        let mut contexts: Vec<Option<String>> = vec![None; rows.len()];
        let mut misses: Vec<(usize, String, String)> = Vec::new();
        {
            let now = std::time::Instant::now();
            let mut cache = self.backlink_ctx.lock_ok();
            for (idx, (src, _, _, hash)) in rows.iter().enumerate() {
                let key = (id, src.clone(), rel.clone());
                if let Some((_, c, touched)) = cache
                    .get_mut(&key)
                    .filter(|(h, _, _)| !hash.is_empty() && h == hash)
                {
                    *touched = now;
                    contexts[idx] = Some(c.clone());
                } else {
                    misses.push((idx, src.clone(), hash.clone()));
                }
            }
        }
        if !misses.is_empty() {
            let root_path = v.root_path.clone();
            let stem_owned = stem_noext;
            let rel_owned = rel_lower;
            let computed = tokio::task::spawn_blocking(move || {
                let rootc = Path::new(&root_path).canonicalize().ok();
                let mut line_buf = String::new();
                misses
                    .into_iter()
                    .map(|(idx, src, hash)| {
                        let ctx = rootc
                            .as_deref()
                            .and_then(|rc| Self::abs_confined_root(rc, &src).ok())
                            .and_then(|abs| {
                                scan::backlink_context_from_file(
                                    &abs,
                                    &stem_owned,
                                    &rel_owned,
                                    &mut line_buf,
                                )
                            })
                            .unwrap_or_default();
                        (idx, src, hash, ctx)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|e| Error::Internal(format!("backlink context join: {e}")))?;
            let now = std::time::Instant::now();
            let mut cache = self.backlink_ctx.lock_ok();
            if cache.len() + computed.len() >= 20_000 {
                let mut oldest: Vec<_> = cache
                    .iter()
                    .map(|(key, (_, _, touched))| (key.clone(), *touched))
                    .collect();
                if oldest.len() > 1_000 {
                    oldest.select_nth_unstable_by_key(1_000, |(_, touched)| *touched);
                    oldest.truncate(1_000);
                }
                for (key, _) in oldest {
                    cache.remove(&key);
                }
            }
            for (idx, src, hash, c) in computed {
                cache.insert((id, src, rel.clone()), (hash, c.clone(), now));
                contexts[idx] = Some(c);
            }
        }
        let out = rows
            .into_iter()
            .zip(contexts)
            .map(|((src, title, kind, _), ctx)| Backlink {
                path: src,
                title,
                context: ctx.unwrap_or_default(),
                kind,
            })
            .collect();
        Ok(BacklinkPage {
            backlinks: out,
            total,
            offset,
            limit,
        })
    }
}
