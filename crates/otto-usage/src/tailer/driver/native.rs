//! Accounting for provider records whose usage can be updated in place.
//! The checkpoint commits with the owed events through the tailer's journal.

use crate::ingestion::{CheckpointEdits, IngestionJournal};
use crate::ParsedUsage;

#[path = "native/agy.rs"]
mod agy;
use std::collections::{HashMap, HashSet};

#[derive(Default, serde::Deserialize)]
pub(super) struct NativeState {
    // Only uncommitted records live here. The journal holds older baselines,
    // including aliases for provider responses that may reappear on replay.
    #[serde(skip)]
    totals: HashMap<String, NativeTotals>,
    #[serde(skip)]
    aliases: HashMap<String, String>,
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
            native_sources_removed: self.removed_sources.clone(),
            ensure_native_totals: true,
        }
    }

    pub(super) fn checkpoint_committed(&mut self) {
        self.totals = HashMap::new();
        self.aliases = HashMap::new();
        self.removed_sources.clear();
        self.agy_files_changed.clear();
        self.dirty = false;
    }

    fn forget_prefixes(&mut self, prefixes: impl IntoIterator<Item = String>) {
        for prefix in prefixes {
            self.totals.retain(|k, _| !k.starts_with(&prefix));
            self.aliases.retain(|k, _| !k.starts_with(&prefix));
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
        &self,
        journal: &IngestionJournal,
        key: &str,
    ) -> Result<Option<NativeTotals>, sqlx::Error> {
        if let Some(totals) = self.totals.get(key) {
            return Ok(Some(totals.clone()));
        }
        if self.source_removed(key) {
            return Ok(None);
        }
        journal.native_record("totals", key).await
    }

    async fn read_alias(
        &self,
        journal: &IngestionJournal,
        key: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if let Some(alias) = self.aliases.get(key) {
            return Ok(Some(alias.clone()));
        }
        if self.source_removed(key) {
            return Ok(None);
        }
        journal.native_record("aliases", key).await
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
        let cost = cost
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| (v * TICKS_PER_USD).round() as u64);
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
        self.scan_native_parts(true, true, true).await
    }

    /// [`Self::scan_native`] limited to the providers whose trees changed
    /// (an event-driven pass); the reconcile pass scans both.
    pub(super) async fn scan_native_parts(
        &mut self,
        grok: bool,
        agy: bool,
        muse: bool,
    ) -> Result<(), String> {
        if grok {
            self.scan_grok().await?;
        }
        if agy {
            self.scan_agy().await?;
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
                        let cost = row.cost_usd().unwrap_or_else(|| {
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

    async fn scan_agy(&mut self) -> Result<(), String> {
        let journal = self
            .usage
            .ingestion()
            .await
            .map_err(|e| e.to_string())?
            .clone();
        let home = self.home.clone();
        let extra = self.agy_extra_dir.clone();
        let files =
            match tokio::task::spawn_blocking(move || agy::discover(&home, extra.as_deref())).await
            {
                Ok(files) => files,
                Err(error) => {
                    tracing::warn!("usage tailer: Antigravity discovery failed: {error}");
                    return Ok(());
                }
            };
        self.forget_vanished_agy(&files);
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
            let mut session = self.lookup_native("agy", &snapshot.conversation).await;
            for ancestor in [snapshot.parent.as_deref(), snapshot.root.as_deref()]
                .into_iter()
                .flatten()
            {
                if session.is_none() {
                    session = self.lookup_native("agy", ancestor).await;
                }
            }
            // The manager learns an Antigravity id from this DB after the CLI
            // wrote it: a young one nobody owns yet is left unbilled (no
            // baseline or mark moves) and re-read from its old mark next pass.
            if session.is_none() && self.wait_for_owner(&path).await {
                continue;
            }
            self.owner_wait.remove(&path);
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
}
