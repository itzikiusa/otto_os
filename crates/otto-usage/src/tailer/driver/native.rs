//! Accounting for provider records whose usage can be updated in place.
//! The checkpoint commits with the owed events through the tailer's journal.

use crate::ingestion::{CheckpointEdits, IngestionJournal};
use crate::ParsedUsage;

#[path = "native/agy.rs"]
pub(super) mod agy;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Max committed `totals` / `aliases` entries retained in RAM across commits
/// so active Antigravity/Grok steps hit memory instead of re-querying SQLite
/// 64–128 times on every debounce tick.
const NATIVE_LRU_CAP: usize = 4_096;

/// Simple amortized-O(1) bounded LRU read cache (evicts the oldest 25% when
/// exceeding `cap + cap/4`). Uncommitted writes live separately in `NativeState`
/// so eviction can never drop dirty rows before a commit lands.
struct BoundedLru<V> {
    cap: usize,
    tick: u64,
    entries: HashMap<String, (V, u64)>,
}

impl<V> Default for BoundedLru<V> {
    fn default() -> Self {
        Self {
            cap: NATIVE_LRU_CAP,
            tick: 0,
            entries: HashMap::new(),
        }
    }
}

impl<V: Clone> BoundedLru<V> {
    fn get(&mut self, key: &str) -> Option<V> {
        let entry = self.entries.get_mut(key)?;
        self.tick = self.tick.wrapping_add(1);
        entry.1 = self.tick;
        Some(entry.0.clone())
    }

    fn insert(&mut self, key: String, value: V) {
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(key, (value, self.tick));
        if self.entries.len() > self.cap + self.cap / 4 {
            self.evict();
        }
    }

    fn retain_keys(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.entries.retain(|k, _| keep(k));
    }

    fn evict(&mut self) {
        let target = self.cap;
        if self.entries.len() <= target {
            return;
        }
        if target == 0 {
            self.entries.clear();
            return;
        }
        let drop_n = self.entries.len().saturating_sub(target);
        let mut by_age: Vec<(u64, String)> = self
            .entries
            .iter()
            .map(|(k, (_, t))| (*t, k.clone()))
            .collect();
        if drop_n < by_age.len() {
            by_age.select_nth_unstable_by_key(drop_n, |(t, _)| *t);
        }
        for (_, k) in by_age.into_iter().take(drop_n) {
            self.entries.remove(&k);
        }
    }
}

#[derive(Default, serde::Deserialize)]
pub(super) struct NativeState {
    // Uncommitted records written since the last journal commit.
    #[serde(skip)]
    totals: HashMap<String, NativeTotals>,
    #[serde(skip)]
    aliases: HashMap<String, String>,
    // Bounded in-memory LRU of committed baselines/aliases retained across
    // commits so active conversations avoid 64–128 SQLite lookups per tick.
    #[serde(skip)]
    totals_cache: BoundedLru<NativeTotals>,
    #[serde(skip)]
    aliases_cache: BoundedLru<String>,
    #[serde(skip)]
    removed_sources: Vec<String>,
    #[serde(default)]
    next_seq: u64,
    #[serde(skip)]
    pub(super) dirty: bool,
    #[serde(skip)]
    agy_files_changed: HashSet<String>,
    /// Per Antigravity DB, persist the fingerprint and incremental read mark
    /// so the first scan after restart can skip unchanged history.
    #[serde(default)]
    agy_files: HashMap<String, agy::FileState>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct NativeTotals {
    usage: ParsedUsage,
    cost_ticks: Option<u64>,
    // Older builds use this field as their FIFO order after rollback.
    #[serde(default)]
    seq: u64,
}

impl NativeState {
    pub(super) fn checkpoint_edits(&self) -> CheckpointEdits {
        let mut entries = vec![(
            vec!["native".into(), "next_seq".into()],
            Some(serde_json::json!(self.next_seq)),
        )];
        fn map_edits<'a>(
            name: &'static str,
            changes: impl Iterator<Item = (&'a String, Option<serde_json::Value>)>,
            entries: &mut Vec<(Vec<String>, Option<serde_json::Value>)>,
        ) {
            let mut changes = changes.peekable();
            if changes.peek().is_some() {
                // An empty map marker sorts after its children on old readers.
                entries.push((vec!["native".into(), name.into()], None));
            }
            entries.extend(
                changes
                    .map(|(key, value)| (vec!["native".into(), name.into(), key.clone()], value)),
            );
        }
        map_edits(
            "totals",
            self.totals
                .iter()
                .map(|(k, v)| (k, Some(serde_json::json!(v)))),
            &mut entries,
        );
        map_edits(
            "aliases",
            self.aliases
                .iter()
                .map(|(k, v)| (k, Some(serde_json::json!(v)))),
            &mut entries,
        );
        map_edits(
            "agy_files",
            self.agy_files_changed
                .iter()
                .map(|k| (k, self.agy_files.get(k).map(|v| serde_json::json!(v)))),
            &mut entries,
        );
        CheckpointEdits {
            entries,
            exact_deletes: Vec::new(),
            subtree_deletes: Vec::new(),
            native_sources_removed: self.removed_sources.clone(),
            ensure_native_totals: true,
        }
    }

    pub(super) fn checkpoint_committed(&mut self) {
        // Promote committed entries into the bounded LRU read cache instead of
        // wiping all in-memory baselines after every commit.
        for (k, v) in self.totals.drain() {
            self.totals_cache.insert(k, v);
        }
        for (k, v) in self.aliases.drain() {
            self.aliases_cache.insert(k, v);
        }
        self.removed_sources.clear();
        self.agy_files_changed.clear();
        self.dirty = false;
    }

    fn forget_prefixes(&mut self, prefixes: impl IntoIterator<Item = String>) {
        for prefix in prefixes {
            self.totals.retain(|k, _| !k.starts_with(&prefix));
            self.aliases.retain(|k, _| !k.starts_with(&prefix));
            self.totals_cache.retain_keys(|k| !k.starts_with(&prefix));
            self.aliases_cache.retain_keys(|k| !k.starts_with(&prefix));
            self.removed_sources.push(prefix);
            self.dirty = true;
        }
    }

    pub(super) fn forget_grok_files<'a>(&mut self, files: impl IntoIterator<Item = &'a String>) {
        self.forget_prefixes(files.into_iter().map(|f| format!("grok:{f}:")));
    }

    fn source_removed(&self, key: &str) -> bool {
        self.removed_sources
            .iter()
            .any(|source| key.starts_with(source))
    }

    async fn read_total(
        &mut self,
        journal: &IngestionJournal,
        key: &str,
    ) -> Result<Option<NativeTotals>, sqlx::Error> {
        if let Some(totals) = self.totals.get(key) {
            return Ok(Some(totals.clone()));
        }
        if self.source_removed(key) {
            return Ok(None);
        }
        if let Some(cached) = self.totals_cache.get(key) {
            return Ok(Some(cached));
        }
        let found: Option<NativeTotals> = journal.native_record("totals", key).await?;
        if let Some(ref val) = found {
            self.totals_cache.insert(key.to_owned(), val.clone());
        }
        Ok(found)
    }

    async fn read_alias(
        &mut self,
        journal: &IngestionJournal,
        key: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if let Some(alias) = self.aliases.get(key) {
            return Ok(Some(alias.clone()));
        }
        if self.source_removed(key) {
            return Ok(None);
        }
        if let Some(cached) = self.aliases_cache.get(key) {
            return Ok(Some(cached));
        }
        let found: Option<String> = journal.native_record("aliases", key).await?;
        if let Some(ref val) = found {
            self.aliases_cache.insert(key.to_owned(), val.clone());
        }
        Ok(found)
    }

    /// Retain the original identity when the provider supplies response ids
    /// later. Read and validate the baseline before modifying any aliases.
    async fn delta_aliased(
        &mut self,
        journal: &IngestionJournal,
        key: &str,
        aliases: &[String],
        usage: &ParsedUsage,
        cost: Option<f64>,
    ) -> Result<Option<(ParsedUsage, Option<f64>)>, sqlx::Error> {
        let keys = || std::iter::once(key).chain(aliases.iter().map(String::as_str));
        let mut baseline = None;
        let mut canonical = key.to_owned();
        let mut resolved = Vec::new();
        for alias in keys() {
            let target = self.read_alias(journal, alias).await?;
            let lookup = target.as_deref().unwrap_or(alias);
            let total = self.read_total(journal, lookup).await?;
            let matched = target.is_some() || total.is_some();
            if matched {
                canonical = lookup.to_owned();
                baseline = total;
            }
            resolved.push((alias, target));
            if matched {
                break;
            }
        }
        let checked = resolved.len();
        for alias in keys().skip(checked) {
            resolved.push((alias, self.read_alias(journal, alias).await?));
        }
        for (alias, target) in resolved {
            if target.as_ref() != Some(&canonical) {
                self.aliases.insert(alias.to_owned(), canonical.clone());
                self.dirty = true;
            }
        }
        Ok(self.apply_delta(&canonical, baseline, usage, cost))
    }

    pub(super) async fn delta(
        &mut self,
        journal: &IngestionJournal,
        key: &str,
        usage: &ParsedUsage,
        cost: Option<f64>,
    ) -> Result<Option<(ParsedUsage, Option<f64>)>, sqlx::Error> {
        let baseline = self.read_total(journal, key).await?;
        Ok(self.apply_delta(key, baseline, usage, cost))
    }

    fn apply_delta(
        &mut self,
        key: &str,
        baseline: Option<NativeTotals>,
        usage: &ParsedUsage,
        cost: Option<f64>,
    ) -> Option<(ParsedUsage, Option<f64>)> {
        let new = baseline.is_none();
        let mut old = baseline.unwrap_or_default();
        let changed_model = old.usage.model != usage.model;
        let delta = ParsedUsage {
            model: usage.model.clone(),
            input: usage.input.saturating_sub(old.usage.input),
            output: usage.output.saturating_sub(old.usage.output),
            cache_read: usage.cache_read.saturating_sub(old.usage.cache_read),
            cache_write: usage.cache_write.saturating_sub(old.usage.cache_write),
        };
        // Match Grok's 1e-10 USD precision. Integer checkpoints avoid phantom
        // positive corrections caused by JSON float round-off after restart.
        const TICKS_PER_USD: f64 = 10_000_000_000.0;
        let cost = cost.and_then(|v| {
            let scaled = v * TICKS_PER_USD;
            (v.is_finite() && v >= 0.0 && scaled.is_finite() && scaled < u64::MAX as f64)
                .then(|| scaled.round() as u64)
        });
        let cost_delta =
            cost.map(|v| v.saturating_sub(old.cost_ticks.unwrap_or(0)) as f64 / TICKS_PER_USD);
        old.usage.input = old.usage.input.max(usage.input);
        old.usage.output = old.usage.output.max(usage.output);
        old.usage.cache_read = old.usage.cache_read.max(usage.cache_read);
        old.usage.cache_write = old.usage.cache_write.max(usage.cache_write);
        old.usage.model.clone_from(&usage.model);
        if let Some(cost) = cost {
            old.cost_ticks = Some(old.cost_ticks.unwrap_or(0).max(cost));
        }
        let grew = delta.input != 0
            || delta.output != 0
            || delta.cache_read != 0
            || delta.cache_write != 0
            || cost_delta.unwrap_or(0.0) != 0.0;
        if grew {
            self.next_seq += 1;
            old.seq = self.next_seq;
        }
        if new || changed_model || grew {
            self.dirty = true;
            self.totals.insert(key.to_owned(), old);
        }
        grew.then_some((delta, cost_delta))
    }
}

impl super::UsageTailer {
    /// New provider history starts at byte zero; its baselines commit alongside
    /// the emitted events, so a restart cannot replay the historical backfill.
    pub(super) async fn scan_native(&mut self) -> Result<(), String> {
        self.scan_native_parts(true, None, true).await
    }

    /// [`Self::scan_native`] limited to the providers whose trees changed
    /// (an event-driven pass); the reconcile pass scans all (`agy_paths = None`).
    /// When `agy_paths = Some(paths)`, only those changed `.db`/`.db-wal` paths
    /// are stat-ed (empty vec skips Antigravity completely).
    pub(super) async fn scan_native_parts(
        &mut self,
        grok: bool,
        agy_paths: Option<Vec<PathBuf>>,
        muse: bool,
    ) -> Result<(), String> {
        if grok {
            self.scan_grok().await?;
        }
        match agy_paths {
            None => self.scan_agy(None).await?,
            Some(paths) if !paths.is_empty() => self.scan_agy(Some(paths)).await?,
            Some(_) => {}
        }
        if muse {
            self.scan_muse().await?;
        }
        Ok(())
    }

    /// Muse logs are append-only, one line per model call, so the cursor alone
    /// counts each call once (no baseline). Tokens only: Muse prices nothing.
    async fn scan_muse(&mut self) -> Result<(), String> {
        use otto_transcript::muse_usage::{discover_session_files, parse_model_completed_line};
        let root = self.muse_root.clone();
        let files = tokio::task::spawn_blocking(move || discover_session_files(&root))
            .await
            .unwrap_or_default();
        for (path, owner) in files {
            let Ok(meta) = tokio::fs::metadata(&path).await else {
                continue;
            };
            let size = meta.len();
            if self.cursors.get(&path) == Some(size) {
                continue;
            }
            // A PTY session learns its Muse id from `.session.lock` just
            // after spawn; a young log nobody owns yet is retried next pass.
            let session = self.lookup_native("muse", &owner).await;
            if session.is_none() && self.wait_for_owner(&path).await {
                continue;
            }
            self.owner_wait.remove(&path);
            let (workspace_id, session_id, provider) = match session {
                Some(s) => (s.workspace_id, s.otto_session_id, s.provider),
                None => (crate::EXTERNAL_WORKSPACE.to_string(), owner, "muse".into()),
            };
            loop {
                let chunk = self
                    .read_new_lines(&path, size, parse_model_completed_line, None)
                    .await;
                let Some((calls, offset, more)) = (match chunk {
                    Ok(chunk) => chunk,
                    Err(error) => {
                        tracing::debug!("usage tailer: Muse {}: {error}", path.display());
                        break;
                    }
                }) else {
                    break;
                };
                for (_, call) in calls {
                    self.pending_events.push(crate::UsageEvent {
                        ts: Some(call.timestamp),
                        workspace_id: workspace_id.clone(),
                        session_id: session_id.clone(),
                        provider: provider.clone(),
                        model: call.usage.model,
                        price_basis: "unknown".into(),
                        kind: "completion".into(),
                        input_tokens: call.usage.input,
                        output_tokens: call.usage.output,
                        cache_read_tokens: call.usage.cache_read,
                        cache_write_tokens: call.usage.cache_write,
                        ..Default::default()
                    });
                }
                self.set_cursor(&path, offset);
                if !more {
                    break;
                }
                self.persist().await?;
            }
        }
        Ok(())
    }

    async fn scan_grok(&mut self) -> Result<(), String> {
        let journal = self
            .usage
            .ingestion()
            .await
            .map_err(|e| e.to_string())?
            .clone();
        use otto_transcript::grok_usage::{
            discover_update_files, fallback_for_updates, parse_turn_completed_line,
        };
        let root = self.grok_root.clone();
        let files = match tokio::task::spawn_blocking(move || discover_update_files(&root)).await {
            Ok(Ok(files)) => files,
            failure => {
                tracing::warn!("usage tailer: Grok discovery unavailable: {failure:?}");
                Vec::new()
            }
        };
        for path in files {
            let size = match tokio::fs::metadata(&path).await {
                Ok(meta) => meta.len(),
                Err(_) => continue,
            };
            if self.cursors.get(&path) == Some(size) {
                continue;
            }
            let summary = tokio::fs::read_to_string(path.with_file_name("summary.json"))
                .await
                .ok();
            let fallback = fallback_for_updates(&path, summary.as_deref());
            loop {
                let fallback = fallback.clone();
                let chunk = self
                    .read_new_lines(
                        &path,
                        size,
                        move |line| Some(parse_turn_completed_line(line, &fallback)),
                        None,
                    )
                    .await;
                let Some((rows, offset, more)) = (match chunk {
                    Ok(chunk) => chunk,
                    Err(error) => {
                        tracing::debug!("usage tailer: Grok {}: {error}", path.display());
                        break;
                    }
                }) else {
                    break;
                };
                for (_, rows) in rows {
                    for row in rows {
                        let Some(timestamp) = row.timestamp_rfc3339() else {
                            continue;
                        };
                        let usage = row.parsed_usage();
                        let reported = row.cost_usd();
                        let cost = reported.unwrap_or_else(|| {
                            crate::estimate_cost(
                                &usage.model,
                                usage.input,
                                usage.output,
                                usage.cache_read,
                                usage.cache_write,
                            )
                        });
                        let key = format!("grok:{}:{}", path.display(), row.dedupe_key);
                        let Some((delta, cost)) = self
                            .native
                            .delta(&journal, &key, &usage, Some(cost))
                            .await
                            .map_err(|e| e.to_string())?
                        else {
                            continue;
                        };
                        let session = self.lookup_native("grok", &row.session_id).await;
                        self.pending_events.push(crate::UsageEvent {
                            ts: Some(timestamp),
                            workspace_id: session
                                .as_ref()
                                .map(|s| s.workspace_id.clone())
                                .unwrap_or_else(|| crate::EXTERNAL_WORKSPACE.into()),
                            provider: session
                                .as_ref()
                                .map(|s| s.provider.clone())
                                .unwrap_or_else(|| "grok".into()),
                            session_id: session
                                .map(|s| s.otto_session_id)
                                .unwrap_or(row.session_id),
                            price_basis: if reported.is_some() {
                                "recorded".into()
                            } else {
                                String::new()
                            },
                            model: delta.model,
                            kind: "completion".into(),
                            input_tokens: delta.input,
                            output_tokens: delta.output,
                            cache_read_tokens: delta.cache_read,
                            cache_write_tokens: delta.cache_write,
                            cost_usd: cost.unwrap_or(0.0),
                            duration_ms: 0,
                            ..Default::default()
                        });
                    }
                }
                self.set_cursor(&path, offset);
                if !more {
                    break;
                }
                self.persist().await?;
            }
        }
        Ok(())
    }

    async fn scan_agy(&mut self, changed_paths: Option<Vec<PathBuf>>) -> Result<(), String> {
        let journal = self
            .usage
            .ingestion()
            .await
            .map_err(|e| e.to_string())?
            .clone();
        let files = match changed_paths {
            Some(paths) => {
                match tokio::task::spawn_blocking(move || agy::stat_paths(paths)).await {
                    Ok(files) => files,
                    Err(error) => {
                        tracing::warn!("usage tailer: Antigravity stat_paths failed: {error}");
                        return Ok(());
                    }
                }
            }
            None => {
                let roots = self.agy_roots();
                let discovered =
                    match tokio::task::spawn_blocking(move || agy::discover(roots)).await {
                        Ok(files) => files,
                        Err(error) => {
                            tracing::warn!("usage tailer: Antigravity discovery failed: {error}");
                            return Ok(());
                        }
                    };
                self.forget_vanished_agy(&discovered);
                discovered
            }
        };
        for (path, fingerprint) in files {
            let key = path.to_string_lossy().into_owned();
            let mark = match self.native.agy_files.get(&key) {
                Some(seen) if seen.fp == fingerprint => continue,
                Some(seen) => seen.mark.clone(),
                None => agy::Mark::default(),
            };
            let snapshot = match agy::read(&path, &mark).await {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    tracing::debug!("usage tailer: Antigravity {}: {error}", path.display());
                    continue;
                }
            };
            self.remember_agy_lineage(
                &snapshot.conversation,
                snapshot.parent.as_deref(),
                snapshot.root.as_deref(),
            );
            let mut session = self.lookup_agy_owner(&snapshot.conversation).await;
            if session.is_none() {
                if let Some(claude_sid) = snapshot
                    .workspace_cwd
                    .as_deref()
                    .and_then(super::extract_claude_scratchpad_session_id)
                {
                    if let Some(mut claude_owner) = self.lookup_claude(&claude_sid).await {
                        claude_owner.provider = "agy".into();
                        session = Some(claude_owner);
                    }
                }
            }
            // The manager learns an Antigravity id from this DB after the CLI
            // wrote it: a young one nobody owns yet is left unbilled (no
            // baseline or mark moves) and re-read from its old mark next pass.
            if session.is_none() && self.wait_for_owner(&path).await {
                continue;
            }
            self.owner_wait.remove(&path);
            if let Some(ref s) = session {
                self.maybe_reattribute_external(&snapshot.conversation, s)
                    .await;
            }
            for row in snapshot.rows {
                let cost = crate::estimate_cost(
                    &row.usage.model,
                    row.usage.input,
                    row.usage.output,
                    row.usage.cache_read,
                    row.usage.cache_write,
                );
                let Some((delta, cost)) = self
                    .native
                    .delta_aliased(
                        &journal,
                        &row.dedup_key,
                        &row.aliases,
                        &row.usage,
                        Some(cost),
                    )
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    continue;
                };
                self.pending_events.push(crate::UsageEvent {
                    ts: Some(row.timestamp),
                    workspace_id: session
                        .as_ref()
                        .map(|s| s.workspace_id.clone())
                        .unwrap_or_else(|| crate::EXTERNAL_WORKSPACE.into()),
                    session_id: session
                        .as_ref()
                        .map(|s| s.otto_session_id.clone())
                        .unwrap_or_else(|| snapshot.conversation.clone()),
                    provider: session
                        .as_ref()
                        .map(|s| s.provider.clone())
                        .unwrap_or_else(|| "agy".into()),
                    model: delta.model,
                    kind: "completion".into(),
                    input_tokens: delta.input,
                    output_tokens: delta.output,
                    cache_read_tokens: delta.cache_read,
                    cache_write_tokens: delta.cache_write,
                    cost_usd: cost.unwrap_or(0.0),
                    duration_ms: 0,
                    ..Default::default()
                });
            }
            // A moved mark must commit (a restart resumes from it); a bare
            // fingerprint change rides along with the next commit — losing it
            // costs one re-read from the persisted mark, never a re-bill.
            if snapshot.mark != mark {
                self.native.dirty = true;
            }
            self.native.agy_files_changed.insert(key.clone());
            self.native.agy_files.insert(
                key,
                agy::FileState {
                    fp: fingerprint,
                    mark: snapshot.mark,
                },
            );
        }
        Ok(())
    }

    /// Drop the state of Antigravity DBs that no longer exist: their file
    /// entry, and — unless the same conversation is still discovered under
    /// another root — its baselines and aliases. A DB missing from this
    /// listing is only dropped after an explicit existence check, so a
    /// transient `read_dir` failure never resets a live conversation (which
    /// would re-bill its whole history).
    fn forget_vanished_agy(&mut self, files: &[(std::path::PathBuf, agy::Fingerprint)]) {
        let listed: HashSet<String> = files
            .iter()
            .map(|(p, _)| p.to_string_lossy().into_owned())
            .collect();
        let candidates: Vec<String> = self
            .native
            .agy_files
            .keys()
            .filter(|k| !listed.contains(*k))
            .cloned()
            .collect();
        if candidates.is_empty() {
            return;
        }
        let gone: Vec<String> = super::blocking_io(|| {
            candidates
                .into_iter()
                .filter(|k| !std::path::Path::new(k).exists())
                .collect()
        });
        let live_stems: HashSet<_> = files.iter().filter_map(|(p, _)| p.file_stem()).collect();
        let mut prefixes = Vec::new();
        for key in gone {
            self.native.agy_files.remove(&key);
            self.native.agy_files_changed.insert(key.clone());
            self.native.dirty = true;
            if let Some(stem) = std::path::Path::new(&key).file_stem() {
                if !live_stems.contains(stem) {
                    prefixes.push(format!("agy:{}:", stem.to_string_lossy()));
                }
            }
        }
        self.native.forget_prefixes(prefixes);
    }

    fn remember_agy_lineage(
        &mut self,
        conversation: &str,
        parent: Option<&str>,
        root: Option<&str>,
    ) {
        let mut ancestors = Vec::new();
        for anc in [parent, root].into_iter().flatten() {
            if !anc.is_empty() && anc != conversation && !ancestors.iter().any(|a| a == anc) {
                ancestors.push(anc.to_string());
            }
        }
        if !ancestors.is_empty() {
            if let Some(entry) = self.agy_parents.get_mut(conversation) {
                for anc in ancestors {
                    if !entry.contains(&anc) {
                        entry.push(anc);
                    }
                }
            } else {
                self.agy_parents.insert(conversation.to_string(), ancestors);
            }
        }
    }

    fn agy_owner(&self, conversation: &str) -> Option<super::SessionRef> {
        let attr = self.attr.as_ref()?;
        let mut stack: Vec<&str> = vec![conversation];
        let mut visited: HashSet<&str> = HashSet::new();
        for _ in 0..32 {
            let Some(id) = stack.pop() else { break };
            if !visited.insert(id) {
                continue;
            }
            if let Some(owner) = attr
                .by_provider_identity
                .get(&("agy".to_owned(), id.to_owned()))
            {
                return Some(owner.clone());
            }
            if let Some(parents) = self.agy_parents.get(id) {
                for p in parents {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    async fn lookup_agy_owner(&mut self, conversation: &str) -> Option<super::SessionRef> {
        self.attribution().await;
        let found = self.agy_owner(conversation);
        if found.is_some() || !self.refresh_after_miss().await {
            return found;
        }
        self.agy_owner(conversation)
    }

    async fn lookup_native(&mut self, provider: &str, id: &str) -> Option<super::SessionRef> {
        if let Some(session) = self
            .attribution()
            .await
            .by_provider_identity
            .get(&(provider.to_owned(), id.to_owned()))
        {
            return Some(session.clone());
        }
        if !self.refresh_after_miss().await {
            return None;
        }
        self.attr
            .as_ref()?
            .by_provider_identity
            .get(&(provider.to_owned(), id.to_owned()))
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(output: u64) -> ParsedUsage {
        ParsedUsage {
            model: "m".into(),
            input: 1,
            output,
            ..Default::default()
        }
    }

    async fn commit(journal: &IngestionJournal, state: &mut NativeState) {
        journal
            .commit_with_edits(serde_json::json!({}), state.checkpoint_edits(), &[])
            .await
            .unwrap();
        state.checkpoint_committed();
    }

    #[tokio::test]
    async fn a_deleted_grok_file_forgets_only_its_own_turns() {
        let dir = tempfile::tempdir().unwrap();
        let journal = IngestionJournal::open(&dir.path().join("journal.db"))
            .await
            .unwrap();
        let mut state = NativeState::default();
        let gone = "grok:/s/🦀/\"a/updates.jsonl:🦀";
        let sibling = "grok:/s/🦀/\"ab/updates.jsonl:t1";
        let agy_key = "agy:c:step:1:f9";
        for key in [gone, sibling, agy_key] {
            state.delta(&journal, key, &usage(1), None).await.unwrap();
        }
        commit(&journal, &mut state).await;
        state.forget_grok_files(&["/s/🦀/\"a/updates.jsonl".to_string()]);
        commit(&journal, &mut state).await;
        assert!(state.read_total(&journal, gone).await.unwrap().is_none());
        assert!(state.read_total(&journal, sibling).await.unwrap().is_some());
        assert!(state.read_total(&journal, agy_key).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn late_response_identity_does_not_rebill_a_source_step() {
        let dir = tempfile::tempdir().unwrap();
        let journal = IngestionJournal::open(&dir.path().join("journal.db"))
            .await
            .unwrap();
        let mut state = NativeState::default();
        let usage = ParsedUsage {
            model: "m".into(),
            input: 100,
            output: 10,
            ..Default::default()
        };
        let source = "agy:c:step:1:f9".to_string();
        state
            .delta_aliased(
                &journal,
                &source,
                std::slice::from_ref(&source),
                &usage,
                Some(0.1),
            )
            .await
            .unwrap()
            .unwrap();
        let response = "agy:c:resp:new";
        assert!(state
            .delta_aliased(
                &journal,
                response,
                std::slice::from_ref(&source),
                &usage,
                Some(0.1)
            )
            .await
            .unwrap()
            .is_none());
        commit(&journal, &mut state).await;
        let mut restored = state;
        assert!(restored
            .delta_aliased(&journal, response, &[], &usage, Some(0.1))
            .await
            .unwrap()
            .is_none());
        let updated = ParsedUsage {
            output: 20,
            ..usage
        };
        let (delta, _) = restored
            .delta_aliased(&journal, response, &[source], &updated, Some(0.2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((delta.input, delta.output), (0, 10));
    }

    #[tokio::test]
    async fn generation_first_step_later_retains_the_committed_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let journal = IngestionJournal::open(&dir.path().join("journal.db"))
            .await
            .unwrap();
        let mut state = NativeState::default();
        let usage = ParsedUsage {
            model: "m".into(),
            input: 100,
            output: 10,
            ..Default::default()
        };
        let generation = "agy:c:gen:0:f4".to_string();
        let response = "agy:c:resp:r1".to_string();
        state
            .delta_aliased(
                &journal,
                &generation,
                std::slice::from_ref(&response),
                &usage,
                Some(0.1),
            )
            .await
            .unwrap()
            .unwrap();
        commit(&journal, &mut state).await;
        let step = "agy:c:step:1:f9";
        assert!(state
            .delta_aliased(&journal, step, &[generation, response], &usage, Some(0.1))
            .await
            .unwrap()
            .is_none());
        assert!(
            state.dirty,
            "the new alias must commit even when no new usage is owed"
        );
        commit(&journal, &mut state).await;
        assert!(state
            .delta_aliased(&journal, step, &[], &usage, Some(0.1))
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn native_history_replay_and_late_growth_only_bill_the_difference() {
        let dir = tempfile::tempdir().unwrap();
        let journal = IngestionJournal::open(&dir.path().join("journal.db"))
            .await
            .unwrap();
        let mut state = NativeState::default();
        let first = ParsedUsage {
            model: "model".into(),
            input: 100,
            output: 10,
            cache_read: 50,
            cache_write: 0,
        };
        let (got, cost) = state
            .delta(&journal, "grok:turn:model", &first, Some(0.25))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.input, got.output, got.cache_read, cost),
            (100, 10, 50, Some(0.25))
        );
        assert!(state
            .delta(&journal, "grok:turn:model", &first, Some(0.25))
            .await
            .unwrap()
            .is_none());
        commit(&journal, &mut state).await;
        let mut restored = state;
        assert!(restored
            .delta(&journal, "grok:turn:model", &first, Some(0.25))
            .await
            .unwrap()
            .is_none());
        let final_usage = ParsedUsage {
            output: 25,
            ..first.clone()
        };
        let (got, cost) = restored
            .delta(&journal, "grok:turn:model", &final_usage, Some(0.5))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.input, got.output, got.cache_read, cost),
            (0, 15, 0, Some(0.25))
        );
        assert!(
            restored
                .delta(&journal, "grok:turn:model", &first, Some(0.25))
                .await
                .unwrap()
                .is_none(),
            "an older source copy must not reduce the durable baseline"
        );
        assert_eq!(
            restored
                .delta(&journal, "agy:conversation:1", &first, None)
                .await
                .unwrap()
                .unwrap()
                .0
                .input,
            100,
            "different source records remain independent"
        );
    }

    #[tokio::test]
    async fn native_lru_retains_committed_baselines_and_stat_paths_normalizes_wal() {
        let dir = tempfile::tempdir().unwrap();
        let journal = IngestionJournal::open(&dir.path().join("journal.db"))
            .await
            .unwrap();
        let mut state = NativeState::default();
        let u = usage(42);
        state
            .delta_aliased(
                &journal,
                "agy:c1:step:1",
                &["agy:c1:resp:r1".into()],
                &u,
                Some(0.5),
            )
            .await
            .unwrap()
            .unwrap();
        commit(&journal, &mut state).await;
        // Uncommitted maps drained, bounded LRU cache retained both entries!
        assert!(state.totals.is_empty());
        assert!(state.aliases.is_empty());
        assert!(state.totals_cache.get("agy:c1:step:1").is_some());
        assert_eq!(
            state.aliases_cache.get("agy:c1:resp:r1").as_deref(),
            Some("agy:c1:step:1")
        );
        // Forgetting prefix evicts from LRU cache too.
        state.forget_prefixes(["agy:c1:".to_string()]);
        assert!(state.totals_cache.get("agy:c1:step:1").is_none());
        assert!(state.aliases_cache.get("agy:c1:resp:r1").is_none());

        // `agy::stat_paths` normalizes `.db-wal` to parent `.db` and deduplicates.
        let db = dir.path().join("conv-1.db");
        let wal = dir.path().join("conv-1.db-wal");
        std::fs::write(&db, vec![0u8; 256]).unwrap();
        std::fs::write(&wal, vec![1u8; 64]).unwrap();
        let found = agy::stat_paths(vec![db.clone(), wal, dir.path().join("ignored.txt")]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, db);
    }

    #[test]
    fn bounded_lru_zero_cap_evicts_without_panic() {
        let mut cache: BoundedLru<i32> = BoundedLru {
            cap: 0,
            tick: 0,
            entries: HashMap::new(),
        };
        cache.insert("k1".into(), 1);
        cache.insert("k2".into(), 2);
        assert!(cache.get("k1").is_none());
        assert!(cache.get("k2").is_none());
    }
}
