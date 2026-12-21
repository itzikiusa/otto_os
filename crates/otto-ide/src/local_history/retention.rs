//! Fair-share per-file and per-root Local History retention, byte-budget pruning,
//! and persisted expiration ledger for [`super::LocalHistoryStore`].
//!
//! Eviction runs in three deterministic phases:
//! 1. **Retention window (`RetentionWindow`)**: entries older than `retention_days`.
//! 2. **Fair-share count cap (`EntryBudget`)**: while total entries exceed
//!    `max_entries_per_root`, evict the oldest entry from the file(s) with the
//!    highest retained checkpoint count so quieter files keep restore points.
//! 3. **Fair-share unique-blob byte cap (`ByteBudget`)**: while deduplicated
//!    on-disk blob bytes exceed `max_bytes_per_root`, trim oldest surplus
//!    checkpoints above `min_protected_entries_per_file` from the busiest/largest
//!    file(s) first, then secondary checkpoints (still keeping every file's newest
//!    checkpoint), and only as a last resort single-checkpoint files (never the
//!    globally newest entry).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::types::{
    IdeHistoryExpiredFileSummary, IdeHistoryPruneReason, IdeHistoryRetentionInfo,
    IdeLocalHistoryEntry,
};

use super::storage::{RootIndex, StoredEntry};
use super::{
    DEFAULT_HISTORY_MAX_BYTES_PER_ROOT, DEFAULT_HISTORY_RETENTION_DAYS,
    MAX_HISTORY_ENTRIES_PER_ROOT, MIN_PROTECTED_ENTRIES_PER_FILE,
};

/// Upper bound on distinct expired-file rows persisted in `index.json`.
const MAX_EXPIRED_FILE_RECORDS: usize = 64;

/// Retention limits applied per project root by [`super::LocalHistoryStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalHistoryPolicy {
    pub max_entries_per_root: usize,
    pub max_bytes_per_root: u64,
    pub min_protected_entries_per_file: usize,
    pub default_retention_days: u32,
}

impl Default for LocalHistoryPolicy {
    fn default() -> Self {
        Self {
            max_entries_per_root: MAX_HISTORY_ENTRIES_PER_ROOT,
            max_bytes_per_root: DEFAULT_HISTORY_MAX_BYTES_PER_ROOT,
            min_protected_entries_per_file: MIN_PROTECTED_ENTRIES_PER_FILE,
            default_retention_days: DEFAULT_HISTORY_RETENTION_DAYS,
        }
    }
}

impl LocalHistoryPolicy {
    pub(super) fn normalized(self) -> Self {
        Self {
            max_entries_per_root: self.max_entries_per_root.max(1),
            max_bytes_per_root: self.max_bytes_per_root.max(1),
            min_protected_entries_per_file: self.min_protected_entries_per_file.max(1),
            default_retention_days: self.default_retention_days.clamp(1, 365),
        }
    }
}

fn default_prune_reason() -> IdeHistoryPruneReason {
    IdeHistoryPruneReason::EntryBudget
}

/// Persisted per-file record of expired checkpoints inside `RootIndex`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct StoredExpiredFile {
    pub(super) path: String,
    pub(super) rel_path: String,
    #[serde(default)]
    pub(super) pruned_count: u64,
    #[serde(default)]
    pub(super) pruned_bytes: u64,
    #[serde(default)]
    pub(super) pruned_by_retention_window: u64,
    #[serde(default)]
    pub(super) pruned_by_entry_budget: u64,
    #[serde(default)]
    pub(super) pruned_by_byte_budget: u64,
    #[serde(default = "default_prune_reason")]
    pub(super) last_pruned_reason: IdeHistoryPruneReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) oldest_expired_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) newest_expired_ms: Option<u64>,
    #[serde(default)]
    pub(super) last_pruned_at_ms: u64,
}

impl StoredExpiredFile {
    pub(super) fn dominant_reason(&self) -> IdeHistoryPruneReason {
        dominant_reason(
            self.pruned_by_retention_window,
            self.pruned_by_entry_budget,
            self.pruned_by_byte_budget,
            Some(self.last_pruned_reason),
        )
        .unwrap_or(self.last_pruned_reason)
    }

    pub(super) fn reasons(&self) -> Vec<IdeHistoryPruneReason> {
        let mut out = Vec::with_capacity(3);
        if self.pruned_by_byte_budget > 0 {
            out.push(IdeHistoryPruneReason::ByteBudget);
        }
        if self.pruned_by_entry_budget > 0 {
            out.push(IdeHistoryPruneReason::EntryBudget);
        }
        if self.pruned_by_retention_window > 0 {
            out.push(IdeHistoryPruneReason::RetentionWindow);
        }
        if out.is_empty() && self.pruned_count > 0 {
            out.push(self.last_pruned_reason);
        }
        out
    }

    pub(super) fn merge_from(&mut self, other: &Self) {
        self.pruned_count = self.pruned_count.saturating_add(other.pruned_count);
        self.pruned_bytes = self.pruned_bytes.saturating_add(other.pruned_bytes);
        self.pruned_by_retention_window = self
            .pruned_by_retention_window
            .saturating_add(other.pruned_by_retention_window);
        self.pruned_by_entry_budget = self
            .pruned_by_entry_budget
            .saturating_add(other.pruned_by_entry_budget);
        self.pruned_by_byte_budget = self
            .pruned_by_byte_budget
            .saturating_add(other.pruned_by_byte_budget);
        if other.last_pruned_at_ms >= self.last_pruned_at_ms {
            self.last_pruned_at_ms = other.last_pruned_at_ms;
            self.last_pruned_reason = other.last_pruned_reason;
        }
        self.oldest_expired_ms = match (self.oldest_expired_ms, other.oldest_expired_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.newest_expired_ms = match (self.newest_expired_ms, other.newest_expired_ms) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }

    pub(super) fn to_summary(&self, retained_count: usize) -> IdeHistoryExpiredFileSummary {
        IdeHistoryExpiredFileSummary {
            path: self.path.clone(),
            rel_path: self.rel_path.clone(),
            pruned_count: self.pruned_count,
            pruned_bytes: self.pruned_bytes,
            pruned_reason: self.dominant_reason(),
            reasons: self.reasons(),
            oldest_expired_ms: self.oldest_expired_ms,
            newest_expired_ms: self.newest_expired_ms,
            retained_count,
        }
    }
}

/// Persisted expiration ledger stored inside `RootIndex` (`index.json`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct PruneLedger {
    #[serde(default)]
    pub(super) total_pruned_count: u64,
    #[serde(default)]
    pub(super) pruned_by_retention_window: u64,
    #[serde(default)]
    pub(super) pruned_by_entry_budget: u64,
    #[serde(default)]
    pub(super) pruned_by_byte_budget: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_pruned_reason: Option<IdeHistoryPruneReason>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) expired_files: Vec<StoredExpiredFile>,
}

impl PruneLedger {
    pub(super) fn is_empty(&self) -> bool {
        self.total_pruned_count == 0 && self.expired_files.is_empty()
    }

    fn record_eviction(
        &mut self,
        entry: &IdeLocalHistoryEntry,
        reason: IdeHistoryPruneReason,
        now: u64,
    ) {
        self.total_pruned_count = self.total_pruned_count.saturating_add(1);
        match reason {
            IdeHistoryPruneReason::RetentionWindow => {
                self.pruned_by_retention_window = self.pruned_by_retention_window.saturating_add(1);
            }
            IdeHistoryPruneReason::EntryBudget => {
                self.pruned_by_entry_budget = self.pruned_by_entry_budget.saturating_add(1);
            }
            IdeHistoryPruneReason::ByteBudget => {
                self.pruned_by_byte_budget = self.pruned_by_byte_budget.saturating_add(1);
            }
        }
        self.last_pruned_reason = Some(reason);

        if let Some(rec) = self.expired_files.iter_mut().find(|f| f.path == entry.path) {
            rec.rel_path = entry.rel_path.clone();
            rec.pruned_count = rec.pruned_count.saturating_add(1);
            rec.pruned_bytes = rec.pruned_bytes.saturating_add(entry.size_bytes);
            match reason {
                IdeHistoryPruneReason::RetentionWindow => {
                    rec.pruned_by_retention_window =
                        rec.pruned_by_retention_window.saturating_add(1);
                }
                IdeHistoryPruneReason::EntryBudget => {
                    rec.pruned_by_entry_budget = rec.pruned_by_entry_budget.saturating_add(1);
                }
                IdeHistoryPruneReason::ByteBudget => {
                    rec.pruned_by_byte_budget = rec.pruned_by_byte_budget.saturating_add(1);
                }
            }
            rec.last_pruned_reason = reason;
            rec.oldest_expired_ms = Some(
                rec.oldest_expired_ms
                    .map_or(entry.timestamp_ms, |old| old.min(entry.timestamp_ms)),
            );
            rec.newest_expired_ms = Some(
                rec.newest_expired_ms
                    .map_or(entry.timestamp_ms, |old| old.max(entry.timestamp_ms)),
            );
            rec.last_pruned_at_ms = now;
        } else {
            self.expired_files.push(StoredExpiredFile {
                path: entry.path.clone(),
                rel_path: entry.rel_path.clone(),
                pruned_count: 1,
                pruned_bytes: entry.size_bytes,
                pruned_by_retention_window: u64::from(
                    reason == IdeHistoryPruneReason::RetentionWindow,
                ),
                pruned_by_entry_budget: u64::from(reason == IdeHistoryPruneReason::EntryBudget),
                pruned_by_byte_budget: u64::from(reason == IdeHistoryPruneReason::ByteBudget),
                last_pruned_reason: reason,
                oldest_expired_ms: Some(entry.timestamp_ms),
                newest_expired_ms: Some(entry.timestamp_ms),
                last_pruned_at_ms: now,
            });
        }
    }

    fn trim_expired_files(&mut self) {
        if self.expired_files.len() <= MAX_EXPIRED_FILE_RECORDS {
            return;
        }
        self.expired_files.sort_by(|a, b| {
            b.last_pruned_at_ms
                .cmp(&a.last_pruned_at_ms)
                .then_with(|| b.pruned_count.cmp(&a.pruned_count))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });
        self.expired_files.truncate(MAX_EXPIRED_FILE_RECORDS);
    }
}

/// Apply age, fair-share entry-count, and fair-share unique-blob byte pruning
/// to `idx`, recording all expirations in `idx.prune_ledger`, and returning the
/// evicted entry SHA-256 digests for blob garbage collection.
pub(super) fn prune_entries(
    idx: &mut RootIndex,
    now: u64,
    retention_days: Option<u32>,
    policy: LocalHistoryPolicy,
) -> Vec<String> {
    let policy = policy.normalized();
    let days = retention_days
        .or(idx.retention_days)
        .unwrap_or(policy.default_retention_days)
        .clamp(1, 365) as u64;
    idx.retention_days = Some(days as u32);
    let cutoff_ms = now.saturating_sub(days.saturating_mul(86_400_000));

    let evictions = plan_evictions(&idx.entries, cutoff_ms, policy);
    if evictions.is_empty() {
        return Vec::new();
    }

    let mut reason_by_idx: Vec<Option<IdeHistoryPruneReason>> = vec![None; idx.entries.len()];
    for (i, reason) in evictions {
        reason_by_idx[i] = Some(reason);
    }

    let old_entries = std::mem::take(&mut idx.entries);
    let mut kept = Vec::with_capacity(old_entries.len());
    let mut removed_shas = Vec::new();
    for (i, stored) in old_entries.into_iter().enumerate() {
        if let Some(reason) = reason_by_idx[i] {
            idx.prune_ledger.record_eviction(&stored.entry, reason, now);
            removed_shas.push(stored.entry.sha256);
        } else {
            kept.push(stored);
        }
    }
    idx.entries = kept;
    idx.prune_ledger.trim_expired_files();
    removed_shas
}

struct EvictionState<'a> {
    entries: &'a [StoredEntry],
    removed: Vec<bool>,
    live_count: usize,
    count_by_path: HashMap<&'a str, usize>,
    sha_refs: HashMap<&'a str, (usize, u64)>,
    total_unique_bytes: u64,
    evictions: Vec<(usize, IdeHistoryPruneReason)>,
}

impl<'a> EvictionState<'a> {
    fn new(entries: &'a [StoredEntry]) -> Self {
        let n = entries.len();
        let mut count_by_path: HashMap<&'a str, usize> = HashMap::new();
        let mut sha_refs: HashMap<&'a str, (usize, u64)> = HashMap::new();
        let mut total_unique_bytes: u64 = 0;

        for stored in entries {
            *count_by_path.entry(stored.entry.path.as_str()).or_insert(0) += 1;
            let slot = sha_refs
                .entry(stored.entry.sha256.as_str())
                .or_insert((0, stored.entry.size_bytes));
            if slot.0 == 0 {
                total_unique_bytes = total_unique_bytes.saturating_add(slot.1);
            }
            slot.0 += 1;
        }

        Self {
            entries,
            removed: vec![false; n],
            live_count: n,
            count_by_path,
            sha_refs,
            total_unique_bytes,
            evictions: Vec::new(),
        }
    }

    fn evict(&mut self, i: usize, reason: IdeHistoryPruneReason) {
        if self.removed[i] {
            return;
        }
        self.removed[i] = true;
        self.live_count -= 1;
        let entry = &self.entries[i].entry;
        if let Some(c) = self.count_by_path.get_mut(entry.path.as_str()) {
            *c = c.saturating_sub(1);
        }
        if let Some((refs, sz)) = self.sha_refs.get_mut(entry.sha256.as_str()) {
            *refs = refs.saturating_sub(1);
            if *refs == 0 {
                self.total_unique_bytes = self.total_unique_bytes.saturating_sub(*sz);
            }
        }
        self.evictions.push((i, reason));
    }
}

fn plan_evictions(
    entries: &[StoredEntry],
    cutoff_ms: u64,
    policy: LocalHistoryPolicy,
) -> Vec<(usize, IdeHistoryPruneReason)> {
    if entries.is_empty() {
        return Vec::new();
    }

    let mut state = EvictionState::new(entries);

    // Phase 1: Retention window expiry.
    for (i, stored) in entries.iter().enumerate() {
        if stored.entry.timestamp_ms < cutoff_ms {
            state.evict(i, IdeHistoryPruneReason::RetentionWindow);
        }
    }

    // Phase 2: Fair-share entry count budget.
    // Always trim the oldest checkpoint from the file(s) holding the most entries.
    while state.live_count > policy.max_entries_per_root {
        let max_count = state.count_by_path.values().copied().max().unwrap_or(0);
        if max_count == 0 {
            break;
        }
        let victim = entries
            .iter()
            .enumerate()
            .filter(|(i, stored)| {
                !state.removed[*i]
                    && state
                        .count_by_path
                        .get(stored.entry.path.as_str())
                        .copied()
                        .unwrap_or(0)
                        == max_count
            })
            .min_by_key(|(_, stored)| (stored.entry.timestamp_ms, stored.seq))
            .map(|(i, _)| i);
        let Some(v) = victim else {
            break;
        };
        state.evict(v, IdeHistoryPruneReason::EntryBudget);
    }

    // Phase 3: Fair-share unique-blob byte budget.
    while state.total_unique_bytes > policy.max_bytes_per_root && state.live_count > 1 {
        let Some(v) = pick_byte_budget_victim(
            entries,
            &state.removed,
            &state.sha_refs,
            policy.min_protected_entries_per_file,
        ) else {
            break;
        };
        state.evict(v, IdeHistoryPruneReason::ByteBudget);
    }

    state.evictions
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ReclaimScore {
    reclaimable_bytes: u64,
    file_count: usize,
    oldest: Reverse<(u64, u64)>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SurplusScore {
    file_count: usize,
    oldest: Reverse<(u64, u64)>,
}

fn age_key(stored: &StoredEntry) -> (u64, u64) {
    (stored.entry.timestamp_ms, stored.seq)
}

fn pick_byte_budget_victim(
    entries: &[StoredEntry],
    removed: &[bool],
    sha_refs: &HashMap<&str, (usize, u64)>,
    protected_per_file: usize,
) -> Option<usize> {
    let protected = protected_per_file.max(1);
    let mut by_path: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut globally_newest: Option<usize> = None;

    for (i, stored) in entries.iter().enumerate() {
        if removed[i] {
            continue;
        }
        by_path
            .entry(stored.entry.path.as_str())
            .or_default()
            .push(i);
        if globally_newest.is_none_or(|best| age_key(stored) > age_key(&entries[best])) {
            globally_newest = Some(i);
        }
    }

    let mut pinned_by_protected: HashSet<&str> = HashSet::new();
    let mut pinned_by_latest: HashSet<&str> = HashSet::new();

    for idxs in by_path.values_mut() {
        // Order newest-first so `rank == 0` is the primary restore point.
        idxs.sort_by(|&a, &b| age_key(&entries[b]).cmp(&age_key(&entries[a])));
        for (rank, &idx) in idxs.iter().enumerate() {
            let sha = entries[idx].entry.sha256.as_str();
            if rank == 0 {
                pinned_by_latest.insert(sha);
            }
            if rank < protected {
                pinned_by_protected.insert(sha);
            }
        }
    }

    let is_unique = |idx: usize| -> bool {
        sha_refs
            .get(entries[idx].entry.sha256.as_str())
            .is_some_and(|&(refs, _)| refs == 1)
    };

    // Tier 1a: Surplus entries (`rank >= protected`) whose blob has refcount == 1
    // (evicting immediately frees bytes). Target the file with the most reclaimable
    // surplus bytes, then highest entry count, then oldest reclaimable surplus entry.
    let mut best_1a: Option<(ReclaimScore, usize)> = None;
    for idxs in by_path.values() {
        if idxs.len() <= protected {
            continue;
        }
        let mut reclaimable_bytes = 0u64;
        let mut oldest: Option<usize> = None;
        for &idx in &idxs[protected..] {
            if is_unique(idx) {
                reclaimable_bytes = reclaimable_bytes.saturating_add(entries[idx].entry.size_bytes);
                oldest = Some(idx); // `idxs` is newest-first, so the last match is oldest.
            }
        }
        if let Some(victim) = oldest {
            let score = ReclaimScore {
                reclaimable_bytes,
                file_count: idxs.len(),
                oldest: Reverse(age_key(&entries[victim])),
            };
            if best_1a.is_none_or(|(best_score, _)| score > best_score) {
                best_1a = Some((score, victim));
            }
        }
    }
    if let Some((_, victim)) = best_1a {
        return Some(victim);
    }

    // Tier 1b: Surplus entries (`rank >= protected`) whose shared blob is NOT pinned
    // by any protected (`rank < protected`) entry, so draining its surplus copies
    // will reclaim the blob without touching protected checkpoints.
    let mut best_1b: Option<(SurplusScore, usize)> = None;
    for idxs in by_path.values() {
        if idxs.len() <= protected {
            continue;
        }
        let oldest = idxs[protected..]
            .iter()
            .copied()
            .rev()
            .find(|&idx| !pinned_by_protected.contains(entries[idx].entry.sha256.as_str()));
        if let Some(victim) = oldest {
            let score = SurplusScore {
                file_count: idxs.len(),
                oldest: Reverse(age_key(&entries[victim])),
            };
            if best_1b.is_none_or(|(best_score, _)| score > best_score) {
                best_1b = Some((score, victim));
            }
        }
    }
    if let Some((_, victim)) = best_1b {
        return Some(victim);
    }

    // Tier 2a: Secondary protected entries (`1 <= rank < protected`) with refcount == 1.
    // Every file still retains its newest (`rank == 0`) checkpoint.
    let mut best_2a: Option<(ReclaimScore, usize)> = None;
    for idxs in by_path.values() {
        if idxs.len() <= 1 {
            continue;
        }
        let upper = idxs.len().min(protected);
        let mut reclaimable_bytes = 0u64;
        let mut oldest: Option<usize> = None;
        for &idx in &idxs[1..upper] {
            if is_unique(idx) {
                reclaimable_bytes = reclaimable_bytes.saturating_add(entries[idx].entry.size_bytes);
                oldest = Some(idx);
            }
        }
        if let Some(victim) = oldest {
            let score = ReclaimScore {
                reclaimable_bytes,
                file_count: idxs.len(),
                oldest: Reverse(age_key(&entries[victim])),
            };
            if best_2a.is_none_or(|(best_score, _)| score > best_score) {
                best_2a = Some((score, victim));
            }
        }
    }
    if let Some((_, victim)) = best_2a {
        return Some(victim);
    }

    // Tier 2b: Non-latest entries (`rank >= 1`) whose shared blob is NOT pinned
    // by any file's newest (`rank == 0`) checkpoint.
    let mut best_2b: Option<(SurplusScore, usize)> = None;
    for idxs in by_path.values() {
        if idxs.len() <= 1 {
            continue;
        }
        let oldest = idxs[1..]
            .iter()
            .copied()
            .rev()
            .find(|&idx| !pinned_by_latest.contains(entries[idx].entry.sha256.as_str()));
        if let Some(victim) = oldest {
            let score = SurplusScore {
                file_count: idxs.len(),
                oldest: Reverse(age_key(&entries[victim])),
            };
            if best_2b.is_none_or(|(best_score, _)| score > best_score) {
                best_2b = Some((score, victim));
            }
        }
    }
    if let Some((_, victim)) = best_2b {
        return Some(victim);
    }

    // Tier 3: Last resort — every file is down to essential checkpoints. Never evict
    // the globally newest entry; only evict an entry whose blob is not pinned by it.
    let newest_idx = globally_newest?;
    let newest_sha = entries[newest_idx].entry.sha256.as_str();

    let oldest_unique = entries
        .iter()
        .enumerate()
        .filter(|&(i, _)| !removed[i] && i != newest_idx && is_unique(i))
        .min_by_key(|(_, stored)| age_key(stored))
        .map(|(i, _)| i);
    if oldest_unique.is_some() {
        return oldest_unique;
    }

    entries
        .iter()
        .enumerate()
        .filter(|&(i, stored)| !removed[i] && i != newest_idx && stored.entry.sha256 != newest_sha)
        .min_by_key(|(_, stored)| age_key(stored))
        .map(|(i, _)| i)
}

pub(super) fn dominant_reason(
    by_window: u64,
    by_entry: u64,
    by_byte: u64,
    last: Option<IdeHistoryPruneReason>,
) -> Option<IdeHistoryPruneReason> {
    let total = by_window.saturating_add(by_entry).saturating_add(by_byte);
    if total == 0 {
        return None;
    }
    let max = by_window.max(by_entry).max(by_byte);
    if let Some(l) = last {
        let last_count = match l {
            IdeHistoryPruneReason::RetentionWindow => by_window,
            IdeHistoryPruneReason::EntryBudget => by_entry,
            IdeHistoryPruneReason::ByteBudget => by_byte,
        };
        if last_count == max {
            return Some(l);
        }
    }
    if by_byte == max {
        Some(IdeHistoryPruneReason::ByteBudget)
    } else if by_entry == max {
        Some(IdeHistoryPruneReason::EntryBudget)
    } else {
        Some(IdeHistoryPruneReason::RetentionWindow)
    }
}

pub(super) struct RetentionAccumulator {
    active_retention_days: Option<u32>,
    retained_entries: usize,
    retained_by_path: HashMap<String, usize>,
    unique_blobs: HashSet<(String, String)>,
    used_bytes: u64,
    scope_retained_count: usize,
    scoped_expired: HashMap<String, StoredExpiredFile>,
    any_disallowed_expired: bool,
    allowed_root_pruned_count: u64,
    allowed_root_by_window: u64,
    allowed_root_by_entry: u64,
    allowed_root_by_byte: u64,
    allowed_root_last_reason: Option<IdeHistoryPruneReason>,
    allowed_root_last_pruned_at_ms: u64,
    raw_root_pruned_count: u64,
    raw_root_by_window: u64,
    raw_root_by_entry: u64,
    raw_root_by_byte: u64,
    raw_root_last_reason: Option<IdeHistoryPruneReason>,
}

impl RetentionAccumulator {
    pub(super) fn new() -> Self {
        Self {
            active_retention_days: None,
            retained_entries: 0,
            retained_by_path: HashMap::new(),
            unique_blobs: HashSet::new(),
            used_bytes: 0,
            scope_retained_count: 0,
            scoped_expired: HashMap::new(),
            any_disallowed_expired: false,
            allowed_root_pruned_count: 0,
            allowed_root_by_window: 0,
            allowed_root_by_entry: 0,
            allowed_root_by_byte: 0,
            allowed_root_last_reason: None,
            allowed_root_last_pruned_at_ms: 0,
            raw_root_pruned_count: 0,
            raw_root_by_window: 0,
            raw_root_by_entry: 0,
            raw_root_by_byte: 0,
            raw_root_last_reason: None,
        }
    }

    pub(super) fn record_bucket_ledger(
        &mut self,
        retention_days: Option<u32>,
        ledger: &PruneLedger,
    ) {
        if let Some(d) = retention_days {
            self.active_retention_days =
                Some(self.active_retention_days.map_or(d, |cur| cur.max(d)));
        }
        self.raw_root_pruned_count = self
            .raw_root_pruned_count
            .saturating_add(ledger.total_pruned_count);
        self.raw_root_by_window = self
            .raw_root_by_window
            .saturating_add(ledger.pruned_by_retention_window);
        self.raw_root_by_entry = self
            .raw_root_by_entry
            .saturating_add(ledger.pruned_by_entry_budget);
        self.raw_root_by_byte = self
            .raw_root_by_byte
            .saturating_add(ledger.pruned_by_byte_budget);
        if ledger.last_pruned_reason.is_some() {
            self.raw_root_last_reason = ledger.last_pruned_reason;
        }
    }

    pub(super) fn record_live_entry(
        &mut self,
        bucket: &str,
        entry: &IdeLocalHistoryEntry,
        matches_scope: bool,
    ) {
        self.retained_entries += 1;
        *self.retained_by_path.entry(entry.path.clone()).or_insert(0) += 1;
        if self
            .unique_blobs
            .insert((bucket.to_string(), entry.sha256.clone()))
        {
            self.used_bytes = self.used_bytes.saturating_add(entry.size_bytes);
        }
        if matches_scope {
            self.scope_retained_count += 1;
        }
    }

    pub(super) fn record_expired_file(
        &mut self,
        file: &StoredExpiredFile,
        allowed: bool,
        matches_scope: bool,
    ) {
        if !allowed {
            self.any_disallowed_expired = true;
            return;
        }
        self.allowed_root_pruned_count = self
            .allowed_root_pruned_count
            .saturating_add(file.pruned_count);
        self.allowed_root_by_window = self
            .allowed_root_by_window
            .saturating_add(file.pruned_by_retention_window);
        self.allowed_root_by_entry = self
            .allowed_root_by_entry
            .saturating_add(file.pruned_by_entry_budget);
        self.allowed_root_by_byte = self
            .allowed_root_by_byte
            .saturating_add(file.pruned_by_byte_budget);
        if file.last_pruned_at_ms >= self.allowed_root_last_pruned_at_ms {
            self.allowed_root_last_pruned_at_ms = file.last_pruned_at_ms;
            self.allowed_root_last_reason = Some(file.last_pruned_reason);
        }
        if matches_scope {
            if let Some(existing) = self.scoped_expired.get_mut(&file.path) {
                existing.merge_from(file);
            } else {
                self.scoped_expired.insert(file.path.clone(), file.clone());
            }
        }
    }

    pub(super) fn finish(
        self,
        policy: LocalHistoryPolicy,
        is_root_scope: bool,
        scope_label: Option<&str>,
    ) -> IdeHistoryRetentionInfo {
        let policy = policy.normalized();
        let retention_days = self
            .active_retention_days
            .unwrap_or(policy.default_retention_days)
            .clamp(1, 365);

        let (root_pruned_count, root_by_window, root_by_entry, root_by_byte, root_last_reason) =
            if self.any_disallowed_expired {
                (
                    self.allowed_root_pruned_count,
                    self.allowed_root_by_window,
                    self.allowed_root_by_entry,
                    self.allowed_root_by_byte,
                    self.allowed_root_last_reason,
                )
            } else {
                (
                    self.raw_root_pruned_count,
                    self.raw_root_by_window,
                    self.raw_root_by_entry,
                    self.raw_root_by_byte,
                    self.raw_root_last_reason,
                )
            };

        let (pruned_count, by_window, by_entry, by_byte, last_reason) = if is_root_scope {
            (
                root_pruned_count,
                root_by_window,
                root_by_entry,
                root_by_byte,
                root_last_reason,
            )
        } else {
            let mut total = 0u64;
            let mut win = 0u64;
            let mut ent = 0u64;
            let mut byt = 0u64;
            let mut latest_at = 0u64;
            let mut latest_reason = None;
            for f in self.scoped_expired.values() {
                total = total.saturating_add(f.pruned_count);
                win = win.saturating_add(f.pruned_by_retention_window);
                ent = ent.saturating_add(f.pruned_by_entry_budget);
                byt = byt.saturating_add(f.pruned_by_byte_budget);
                if f.last_pruned_at_ms >= latest_at {
                    latest_at = f.last_pruned_at_ms;
                    latest_reason = Some(f.last_pruned_reason);
                }
            }
            (total, win, ent, byt, latest_reason)
        };

        let retained_by_path = self.retained_by_path;
        let retained_files = retained_by_path.len();
        let mut expired_files: Vec<IdeHistoryExpiredFileSummary> = self
            .scoped_expired
            .into_values()
            .map(|f| {
                let kept = retained_by_path.get(&f.path).copied().unwrap_or(0);
                f.to_summary(kept)
            })
            .collect();
        expired_files.sort_by(|a, b| {
            b.pruned_count
                .cmp(&a.pruned_count)
                .then_with(|| b.newest_expired_ms.cmp(&a.newest_expired_ms))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });

        let root_pruned_reason = if root_pruned_count == 0 {
            None
        } else {
            dominant_reason(
                root_by_window,
                root_by_entry,
                root_by_byte,
                root_last_reason,
            )
            .or(root_last_reason)
        };

        build_retention_info(RetentionBuildInput {
            policy,
            retention_days,
            retained_entries: self.retained_entries,
            retained_files,
            used_bytes: self.used_bytes,
            pruned_count,
            pruned_by_retention_window: by_window,
            pruned_by_entry_budget: by_entry,
            pruned_by_byte_budget: by_byte,
            last_pruned_reason: last_reason,
            expired_files,
            scope_label: if is_root_scope { None } else { scope_label },
            scope_retained_count: if is_root_scope {
                None
            } else {
                Some(self.scope_retained_count)
            },
            root_pruned_count,
            root_pruned_reason,
        })
    }
}

pub(super) struct RetentionBuildInput<'a> {
    pub(super) policy: LocalHistoryPolicy,
    pub(super) retention_days: u32,
    pub(super) retained_entries: usize,
    pub(super) retained_files: usize,
    pub(super) used_bytes: u64,
    pub(super) pruned_count: u64,
    pub(super) pruned_by_retention_window: u64,
    pub(super) pruned_by_entry_budget: u64,
    pub(super) pruned_by_byte_budget: u64,
    pub(super) last_pruned_reason: Option<IdeHistoryPruneReason>,
    pub(super) expired_files: Vec<IdeHistoryExpiredFileSummary>,
    pub(super) scope_label: Option<&'a str>,
    pub(super) scope_retained_count: Option<usize>,
    pub(super) root_pruned_count: u64,
    pub(super) root_pruned_reason: Option<IdeHistoryPruneReason>,
}

pub(super) fn build_retention_info(input: RetentionBuildInput<'_>) -> IdeHistoryRetentionInfo {
    let policy = input.policy.normalized();
    let pruned_reason = if input.pruned_count == 0 {
        None
    } else {
        dominant_reason(
            input.pruned_by_retention_window,
            input.pruned_by_entry_budget,
            input.pruned_by_byte_budget,
            input.last_pruned_reason,
        )
        .or(input.last_pruned_reason)
    };

    let explanation = format_retention_explanation(&input, policy, pruned_reason);

    IdeHistoryRetentionInfo {
        retention_days: input.retention_days,
        max_entries_per_root: policy.max_entries_per_root,
        max_bytes_per_root: policy.max_bytes_per_root,
        min_protected_entries_per_file: policy.min_protected_entries_per_file,
        retained_entries: input.retained_entries,
        retained_files: input.retained_files,
        used_bytes: input.used_bytes,
        pruned_count: input.pruned_count,
        pruned_reason,
        pruned_by_retention_window: input.pruned_by_retention_window,
        pruned_by_entry_budget: input.pruned_by_entry_budget,
        pruned_by_byte_budget: input.pruned_by_byte_budget,
        expired_files: input.expired_files,
        explanation,
    }
}

fn format_retention_explanation(
    input: &RetentionBuildInput<'_>,
    policy: LocalHistoryPolicy,
    pruned_reason: Option<IdeHistoryPruneReason>,
) -> String {
    let used_str = format_bytes(input.used_bytes);
    let budget_str = format_bytes(policy.max_bytes_per_root);
    let protected = policy.min_protected_entries_per_file;

    if input.pruned_count == 0 {
        if let Some(scope) = input.scope_label {
            let kept = input.scope_retained_count.unwrap_or(0);
            if input.root_pruned_count > 0 {
                let root_why = match input.root_pruned_reason {
                    Some(IdeHistoryPruneReason::ByteBudget) => {
                        format!("the {budget_str} byte budget")
                    }
                    Some(IdeHistoryPruneReason::EntryBudget) => {
                        format!("the {}-checkpoint limit", policy.max_entries_per_root)
                    }
                    Some(IdeHistoryPruneReason::RetentionWindow) => {
                        format!("the {}-day retention window", input.retention_days)
                    }
                    None => "retention limits".to_string(),
                };
                return format!(
                    "No checkpoints for {scope} have expired ({kept} retained). Across the project, {} older {} from busier files expired to stay within {root_why} while protecting up to {protected} recent checkpoints per file ({}/{} checkpoints, {used_str} of {budget_str} budget).",
                    input.root_pruned_count,
                    plural(input.root_pruned_count, "checkpoint", "checkpoints"),
                    input.retained_entries,
                    policy.max_entries_per_root,
                );
            }
            return format!(
                "No checkpoints for {scope} have expired ({kept} retained; project retaining {} {} across {} {}, {used_str} of {budget_str} budget, {}-day window, up to {protected} recent checkpoints per file protected).",
                input.retained_entries,
                plural(input.retained_entries as u64, "checkpoint", "checkpoints"),
                input.retained_files,
                plural(input.retained_files as u64, "file", "files"),
                input.retention_days,
            );
        }
        return format!(
            "Retaining {} {} across {} {} ({used_str} of {budget_str} budget; {}-day window). No checkpoints have expired; up to {protected} recent checkpoints per file are protected before busier files are trimmed.",
            input.retained_entries,
            plural(input.retained_entries as u64, "checkpoint", "checkpoints"),
            input.retained_files,
            plural(input.retained_files as u64, "file", "files"),
            input.retention_days,
        );
    }

    let file_clause = format_expired_files_clause(&input.expired_files);
    let usage_tail = format!(
        "({}/{} checkpoints, {used_str} of {budget_str} budget)",
        input.retained_entries, policy.max_entries_per_root
    );

    let mut reason_parts: Vec<String> = Vec::with_capacity(3);
    if input.pruned_by_retention_window > 0 {
        reason_parts.push(format!(
            "{} past {}-day window",
            input.pruned_by_retention_window, input.retention_days
        ));
    }
    if input.pruned_by_entry_budget > 0 {
        reason_parts.push(format!(
            "{} for {}-checkpoint limit",
            input.pruned_by_entry_budget, policy.max_entries_per_root
        ));
    }
    if input.pruned_by_byte_budget > 0 {
        reason_parts.push(format!(
            "{} for {budget_str} byte budget",
            input.pruned_by_byte_budget
        ));
    }

    let cp_word = plural(input.pruned_count, "checkpoint", "checkpoints");
    if reason_parts.len() <= 1 {
        let why_clause = match pruned_reason {
            Some(IdeHistoryPruneReason::ByteBudget) => format!(
                "to stay within the {budget_str} byte budget while preserving restore points for quieter files"
            ),
            Some(IdeHistoryPruneReason::EntryBudget) => format!(
                "to stay within the {}-checkpoint limit while preserving restore points for quieter files",
                policy.max_entries_per_root
            ),
            Some(IdeHistoryPruneReason::RetentionWindow) => {
                format!("past the {}-day retention window", input.retention_days)
            }
            None => "under retention limits".to_string(),
        };
        if file_clause.is_empty() {
            format!(
                "Expired {} older {cp_word} {why_clause} {usage_tail}.",
                input.pruned_count
            )
        } else {
            format!(
                "Expired {} older {cp_word} from {file_clause} {why_clause} {usage_tail}.",
                input.pruned_count
            )
        }
    } else if file_clause.is_empty() {
        format!(
            "Expired {} older {cp_word} ({}) while preserving restore points for quieter files {usage_tail}.",
            input.pruned_count,
            reason_parts.join(", ")
        )
    } else {
        format!(
            "Expired {} older {cp_word} ({}) across {file_clause} while preserving restore points for quieter files {usage_tail}.",
            input.pruned_count,
            reason_parts.join(", ")
        )
    }
}

fn format_expired_files_clause(files: &[IdeHistoryExpiredFileSummary]) -> String {
    if files.is_empty() {
        return String::new();
    }
    if files.len() == 1 {
        let f = &files[0];
        return format!("{} ({} retained)", f.rel_path, f.retained_count);
    }
    let shown: Vec<String> = files
        .iter()
        .take(3)
        .map(|f| {
            format!(
                "{} ({} expired, {} retained)",
                f.rel_path, f.pruned_count, f.retained_count
            )
        })
        .collect();
    if files.len() > 3 {
        let rest = files.len() - 3;
        format!(
            "{} and {rest} more {}",
            shown.join(", "),
            plural(rest as u64, "file", "files")
        )
    } else {
        shown.join(", ")
    }
}

fn plural<'a>(n: u64, singular: &'a str, plural: &'a str) -> &'a str {
    if n == 1 {
        singular
    } else {
        plural
    }
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        if bytes.is_multiple_of(KB) {
            format!("{} KB", bytes / KB)
        } else {
            format!("{:.1} KB", bytes as f64 / KB as f64)
        }
    } else if bytes.is_multiple_of(MB) {
        format!("{} MB", bytes / MB)
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}
