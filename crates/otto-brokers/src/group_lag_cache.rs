//! Total lag per group on the Groups LIST. Each group's lag is an OffsetFetch
//! through a group-scoped client plus a watermark pass, so a cluster with
//! hundreds of groups must not compute them inline: one background job per
//! cluster runs at most [`LAG_WORKERS`] groups at a time, results are cached
//! for [`LAG_TTL`], and the list waits at most a short budget for them. A
//! group that is not done yet comes back `lag_pending` (the UI re-fetches); a
//! group whose lag could not be computed is `None` ("—"), never 0.

use crate::types::{GroupLagDelta, GroupLagDeltasResp, GroupSummary};
use dashmap::DashMap;
use otto_core::{Id, Result};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a computed lag (or "unknown") is served before recomputing.
pub(crate) const LAG_TTL: Duration = Duration::from_secs(30);
/// Groups computed concurrently per cluster (each holds a librdkafka client).
pub(crate) const LAG_WORKERS: usize = 4;
/// How long a list request waits for the lag job before answering; bounded so
/// the first paint is snappy while progressive hydration waves fill the rest (G21).
pub(crate) const LAG_WAIT: Duration = Duration::from_millis(1200);
/// Publish lag results in bounded waves so one slow group never blocks all
/// faster groups from landing in the cache (G21).
const LAG_WAVE: usize = 16;

/// How long a discovered group catalog is reused during lag-completion
/// polling without re-hitting broker group discovery.
pub(crate) const CATALOG_TTL: Duration = Duration::from_secs(90);

type Key = (Id, String);

#[derive(Clone)]
struct CachedCatalog {
    generation: u64,
    fetched_at: Instant,
    groups: Vec<GroupSummary>,
}

#[derive(Default)]
pub(crate) struct GroupLagCache {
    /// `(cluster_id, group_id) -> (computed_at, total_lag, lag_seq)`.
    entries: DashMap<Key, (Instant, Option<i64>, u64)>,
    /// Clusters with a lag job in flight (single-flight per cluster).
    running: DashMap<Id, ()>,
    /// Per-cluster discovered group catalog so lag-completion polls don't
    /// re-run `fetch_group_list` or re-serialize unchanged metadata.
    catalogs: DashMap<Id, CachedCatalog>,
    seq: Mutex<u64>,
    catalog_gen: AtomicU64,
}

/// Only a consumer group (or a simple `assign()` group, whose protocol type is
/// empty) has committed offsets to measure; Connect / other protocols don't.
fn has_consumer_offsets(g: &GroupSummary) -> bool {
    matches!(g.protocol_type.as_str(), "consumer" | "")
}

impl GroupLagCache {
    /// Drop a cluster's cached lags (edit/delete: other credentials or brokers).
    pub(crate) fn forget_cluster(&self, id: &Id) {
        self.entries.retain(|(cid, _), _| cid != id);
        self.catalogs.remove(id);
    }

    /// Reap all entries older than [`LAG_TTL`] so deleted groups and idle
    /// clusters do not linger indefinitely.
    pub(crate) fn prune_expired(&self, now: Instant) {
        self.entries
            .retain(|_, (at, _, _)| now.saturating_duration_since(*at) < LAG_TTL);
    }

    fn record_entry(&self, id: &Id, group: String, now: Instant, lag: Option<i64>) {
        let mut seq = self.seq.lock().unwrap_or_else(|p| p.into_inner());
        *seq += 1;
        self.entries.insert((id.clone(), group), (now, lag, *seq));
    }

    /// Store a freshly discovered group catalog and return its new generation.
    pub(crate) fn store_catalog(&self, id: &Id, groups: &[GroupSummary]) -> u64 {
        let gen = self.catalog_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let base_groups: Vec<GroupSummary> = groups
            .iter()
            .map(|g| GroupSummary {
                group_id: g.group_id.clone(),
                state: g.state.clone(),
                protocol_type: g.protocol_type.clone(),
                members: g.members,
                total_lag: None,
                lag_pending: false,
            })
            .collect();
        self.catalogs.insert(
            id.clone(),
            CachedCatalog {
                generation: gen,
                fetched_at: Instant::now(),
                groups: base_groups,
            },
        );
        gen
    }

    pub(crate) fn current_seq(&self) -> u64 {
        *self.seq.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Incremental lag updates landed since `since_seq` for `id`, reusing the
    /// cached group catalog (no broker discovery). Sets `resync: true` if the
    /// catalog expired or `expected_gen` no longer matches.
    pub(crate) fn deltas_since(
        &self,
        id: &Id,
        expected_gen: Option<u64>,
        since_seq: u64,
    ) -> GroupLagDeltasResp {
        let Some(cat) = self.catalogs.get(id) else {
            return GroupLagDeltasResp {
                generation: 0,
                seq: self.current_seq(),
                lag_pending: false,
                resync: true,
                deltas: Vec::new(),
            };
        };
        if cat.fetched_at.elapsed() >= CATALOG_TTL
            || expected_gen.is_some_and(|g| g != cat.generation)
        {
            return GroupLagDeltasResp {
                generation: cat.generation,
                seq: self.current_seq(),
                lag_pending: false,
                resync: true,
                deltas: Vec::new(),
            };
        }
        // Take the high-water mark before reading entries. Concurrent writes
        // beyond it will be returned on the next page, even if we see some now.
        let through = self.current_seq();
        let now = Instant::now();
        let running = self.running.contains_key(id);
        let mut deltas = Vec::new();
        let mut any_pending = false;
        for g in cat.groups.iter().filter(|g| has_consumer_offsets(g)) {
            let key = (id.clone(), g.group_id.clone());
            if let Some(e) = self.entries.get(&key) {
                let (at, val, eseq) = (e.0, e.1, e.2);
                if now.saturating_duration_since(at) < LAG_TTL {
                    if eseq > through {
                        any_pending = true;
                    } else if eseq > since_seq {
                        deltas.push(GroupLagDelta {
                            group_id: g.group_id.clone(),
                            total_lag: val,
                            lag_pending: false,
                        });
                    }
                    continue;
                }
            }
            if running {
                any_pending = true;
            }
        }
        GroupLagDeltasResp {
            generation: cat.generation,
            seq: since_seq.max(through),
            lag_pending: any_pending,
            resync: false,
            deltas,
        }
    }

    fn fresh(&self, id: &Id, group: &str, now: Instant) -> Option<Option<i64>> {
        let key = (id.clone(), group.to_string());
        let entry = self.entries.get(&key)?;
        if now.saturating_duration_since(entry.0) < LAG_TTL {
            return Some(entry.1);
        }
        drop(entry);
        self.entries.remove_if(&key, |_, (at, _, _)| {
            now.saturating_duration_since(*at) >= LAG_TTL
        });
        None
    }

    /// Fill `total_lag` / `lag_pending` on `groups`. Stale groups start one
    /// background job (unless one is already running for the cluster) that
    /// keeps going after `wait`, so the next list load finds its results.
    /// `partitions` runs once per job; `lag` once per group, on blocking threads.
    #[cfg(test)]
    pub(crate) async fn fill<P, L>(
        self: &Arc<Self>,
        id: &Id,
        groups: &mut [GroupSummary],
        partitions: P,
        lag: L,
        wait: Duration,
    ) where
        P: FnOnce() -> Result<Vec<(String, i32)>> + Send + 'static,
        L: Fn(&str, &[(String, i32)]) -> Result<Option<i64>> + Send + Sync + 'static,
    {
        let now = Instant::now();
        self.prune_expired(now);
        let stale: Vec<String> = groups
            .iter()
            .filter(|g| has_consumer_offsets(g) && self.fresh(id, &g.group_id, now).is_none())
            .map(|g| g.group_id.clone())
            .collect();
        if !stale.is_empty() && self.running.insert(id.clone(), ()).is_none() {
            let job = tokio::spawn(self.clone().compute(id.clone(), stale, partitions, lag));
            // On timeout the job is detached, not cancelled.
            let _ = tokio::time::timeout(wait, job).await;
        }
        let running = self.running.contains_key(id);
        let now = Instant::now();
        for g in groups.iter_mut().filter(|g| has_consumer_offsets(g)) {
            match self.fresh(id, &g.group_id, now) {
                Some(v) => g.total_lag = v,
                None => g.lag_pending = running,
            }
        }
    }

    /// Fill `total_lag` / `lag_pending` on `groups` by hoisting watermarks per
    /// bounded wave: fetches committed offsets per group in parallel, publishes
    /// empty/failed groups immediately, queries missing partition watermarks
    /// once per wave (reusing already-fetched watermarks across waves), and
    /// publishes each wave's lag results immediately so a single slow group
    /// never delays the rest of the cluster (G21).
    pub(crate) async fn fill_batched<P, C, W>(
        self: &Arc<Self>,
        id: &Id,
        groups: &mut [GroupSummary],
        partitions: P,
        committed: C,
        watermarks: W,
        wait: Duration,
    ) where
        P: FnOnce() -> Result<Vec<(String, i32)>> + Send + 'static,
        C: Fn(&str, &[(String, i32)]) -> Result<Vec<(String, i32, i64)>> + Send + Sync + 'static,
        W: Fn(&[(&str, i32)]) -> HashMap<(String, i32), (i64, i64)> + Send + Sync + 'static,
    {
        let now = Instant::now();
        self.prune_expired(now);
        let stale: Vec<String> = groups
            .iter()
            .filter(|g| has_consumer_offsets(g) && self.fresh(id, &g.group_id, now).is_none())
            .map(|g| g.group_id.clone())
            .collect();
        if !stale.is_empty() && self.running.insert(id.clone(), ()).is_none() {
            let job = tokio::spawn(self.clone().compute_batched(
                id.clone(),
                stale,
                partitions,
                committed,
                watermarks,
            ));
            let _ = tokio::time::timeout(wait, job).await;
        }
        let running = self.running.contains_key(id);
        let now = Instant::now();
        for g in groups.iter_mut().filter(|g| has_consumer_offsets(g)) {
            match self.fresh(id, &g.group_id, now) {
                Some(v) => g.total_lag = v,
                None => g.lag_pending = running,
            }
        }
    }

    async fn compute_batched<P, C, W>(
        self: Arc<Self>,
        id: Id,
        groups: Vec<String>,
        partitions: P,
        committed: C,
        watermarks: W,
    ) where
        P: FnOnce() -> Result<Vec<(String, i32)>> + Send + 'static,
        C: Fn(&str, &[(String, i32)]) -> Result<Vec<(String, i32, i64)>> + Send + Sync + 'static,
        W: Fn(&[(&str, i32)]) -> HashMap<(String, i32), (i64, i64)> + Send + Sync + 'static,
    {
        let parts = match tokio::task::spawn_blocking(partitions).await {
            Ok(Ok(p)) => Arc::new(p),
            _ => {
                let now = Instant::now();
                for g in groups {
                    self.record_entry(&id, g, now, None);
                }
                self.running.remove(&id);
                return;
            }
        };
        let committed = Arc::new(committed);
        let watermarks = Arc::new(watermarks);
        // Feed groups through a bounded in-flight JoinSet (at most LAG_WORKERS
        // tasks alive at once) instead of spawning one task per group up front.
        let mut pending = groups.into_iter();
        let mut set = tokio::task::JoinSet::new();
        let spawn_group = |set: &mut tokio::task::JoinSet<_>,
                           g: String,
                           committed: &Arc<C>,
                           parts: &Arc<Vec<(String, i32)>>| {
            let (committed, parts) = (committed.clone(), parts.clone());
            set.spawn(async move {
                let name = g.clone();
                let res = tokio::task::spawn_blocking(move || {
                    (*committed)(name.as_str(), parts.as_slice())
                })
                .await
                .ok()
                .and_then(|r| r.ok());
                (g, res)
            });
        };
        for _ in 0..LAG_WORKERS {
            let Some(g) = pending.next() else { break };
            spawn_group(&mut set, g, &committed, &parts);
        }
        type GroupOffsets = (String, Vec<(String, i32, i64)>);
        let mut wm_cache: HashMap<(String, i32), (i64, i64)> = HashMap::new();
        let mut wave: Vec<GroupOffsets> = Vec::with_capacity(LAG_WAVE);
        let flush_wave = |me: &Arc<Self>,
                          id: &Id,
                          wave: &mut Vec<GroupOffsets>,
                          wm_cache: &mut HashMap<(String, i32), (i64, i64)>,
                          watermarks: &Arc<W>| {
            let batch = std::mem::take(wave);
            let missing: Vec<(String, i32)> = batch
                .iter()
                .flat_map(|(_, c)| c.iter().map(|(t, p, _)| (t.clone(), *p)))
                .filter(|k| !wm_cache.contains_key(k))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let wm_fn = watermarks.clone();
            let me = me.clone();
            let id = id.clone();
            async move {
                let fetched = if missing.is_empty() {
                    HashMap::new()
                } else {
                    tokio::task::spawn_blocking(move || {
                        let refs: Vec<(&str, i32)> =
                            missing.iter().map(|(t, p)| (t.as_str(), *p)).collect();
                        (*wm_fn)(&refs)
                    })
                    .await
                    .unwrap_or_default()
                };
                (me, id, batch, fetched)
            }
        };
        while let Some(res) = set.join_next().await {
            if let Some(next_g) = pending.next() {
                spawn_group(&mut set, next_g, &committed, &parts);
            }
            let Ok((g, commits_opt)) = res else {
                continue;
            };
            match commits_opt {
                None => {
                    self.record_entry(&id, g, Instant::now(), None);
                }
                Some(c) if c.is_empty() => {
                    self.record_entry(&id, g, Instant::now(), None);
                }
                Some(c) => {
                    wave.push((g, c));
                    if wave.len() >= LAG_WAVE {
                        let (me, cid, batch, fetched) =
                            flush_wave(&self, &id, &mut wave, &mut wm_cache, &watermarks).await;
                        wm_cache.extend(fetched);
                        let now = Instant::now();
                        for (grp, commits) in batch {
                            let v = crate::kafka::sum_group_lag(&commits, &wm_cache)
                                .ok()
                                .flatten();
                            me.record_entry(&cid, grp, now, v);
                        }
                    }
                }
            }
        }
        if !wave.is_empty() {
            let (me, cid, batch, fetched) =
                flush_wave(&self, &id, &mut wave, &mut wm_cache, &watermarks).await;
            wm_cache.extend(fetched);
            let now = Instant::now();
            for (grp, commits) in batch {
                let v = crate::kafka::sum_group_lag(&commits, &wm_cache)
                    .ok()
                    .flatten();
                me.record_entry(&cid, grp, now, v);
            }
        }
        self.running.remove(&id);
    }

    #[cfg(test)]
    async fn compute<P, L>(self: Arc<Self>, id: Id, groups: Vec<String>, partitions: P, lag: L)
    where
        P: FnOnce() -> Result<Vec<(String, i32)>> + Send + 'static,
        L: Fn(&str, &[(String, i32)]) -> Result<Option<i64>> + Send + Sync + 'static,
    {
        let parts = match tokio::task::spawn_blocking(partitions).await {
            Ok(Ok(p)) => Arc::new(p),
            // No partition list: every group is unknown for this TTL.
            _ => {
                let now = Instant::now();
                for g in groups {
                    self.record_entry(&id, g, now, None);
                }
                self.running.remove(&id);
                return;
            }
        };
        let lag = Arc::new(lag);
        let mut pending = groups.into_iter();
        let mut set = tokio::task::JoinSet::new();
        let spawn_group = |set: &mut tokio::task::JoinSet<_>,
                           me: &Arc<Self>,
                           id: &Id,
                           g: String,
                           lag: &Arc<L>,
                           parts: &Arc<Vec<(String, i32)>>| {
            let (me, id, lag, parts) = (me.clone(), id.clone(), lag.clone(), parts.clone());
            set.spawn(async move {
                let name = g.clone();
                let v =
                    tokio::task::spawn_blocking(move || (*lag)(name.as_str(), parts.as_slice()))
                        .await
                        .ok()
                        .and_then(|r| r.ok())
                        .flatten();
                me.record_entry(&id, g, Instant::now(), v);
            });
        };
        for _ in 0..LAG_WORKERS {
            let Some(g) = pending.next() else { break };
            spawn_group(&mut set, &self, &id, g, &lag, &parts);
        }
        while set.join_next().await.is_some() {
            if let Some(next_g) = pending.next() {
                spawn_group(&mut set, &self, &id, next_g, &lag, &parts);
            }
        }
        self.running.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::Error;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn group(id: &str, protocol_type: &str) -> GroupSummary {
        GroupSummary {
            group_id: id.into(),
            state: "Stable".into(),
            protocol_type: protocol_type.into(),
            members: 1,
            total_lag: None,
            lag_pending: false,
        }
    }

    fn parts() -> Result<Vec<(String, i32)>> {
        Ok(vec![("t".into(), 0)])
    }

    #[tokio::test]
    async fn list_lag_is_filled_and_failures_read_unknown_not_zero() {
        let cache = Arc::new(GroupLagCache::default());
        let id = Id::from("c1");
        let mut groups = vec![
            group("ok", "consumer"),
            group("simple", ""),
            group("broken", "consumer"),
            group("connect-cluster", "connect"),
        ];
        let lag = |g: &str, _: &[(String, i32)]| match g {
            "ok" => Ok(Some(42)),
            "simple" => Ok(Some(0)),
            _ => Err(Error::Upstream("offsets unavailable".into())),
        };
        cache
            .fill(&id, &mut groups, parts, lag, Duration::from_secs(10))
            .await;
        let got: Vec<_> = groups
            .iter()
            .map(|g| (g.group_id.as_str(), g.total_lag, g.lag_pending))
            .collect();
        assert_eq!(
            got,
            vec![
                ("ok", Some(42), false),
                ("simple", Some(0), false),
                ("broken", None, false),
                ("connect-cluster", None, false),
            ]
        );
    }

    #[tokio::test]
    async fn cached_lag_is_reused_within_the_ttl() {
        let cache = Arc::new(GroupLagCache::default());
        let id = Id::from("c1");
        let calls = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let mut groups = vec![group("g", "consumer")];
            let c = calls.clone();
            let lag = move |_: &str, _: &[(String, i32)]| {
                c.fetch_add(1, Ordering::SeqCst);
                Ok(Some(7))
            };
            cache
                .fill(&id, &mut groups, parts, lag, Duration::from_secs(10))
                .await;
            assert_eq!(groups[0].total_lag, Some(7));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        cache.forget_cluster(&id);
        assert!(cache.fresh(&id, "g", Instant::now()).is_none());
    }

    #[tokio::test]
    async fn many_groups_run_with_bounded_concurrency() {
        let cache = Arc::new(GroupLagCache::default());
        let id = Id::from("c1");
        let mut groups: Vec<_> = (0..16)
            .map(|i| group(&format!("g{i}"), "consumer"))
            .collect();
        let (now_in, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (n, p) = (now_in.clone(), peak.clone());
        let lag = move |_: &str, _: &[(String, i32)]| {
            let cur = n.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(cur, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            n.fetch_sub(1, Ordering::SeqCst);
            Ok(Some(1))
        };
        cache
            .fill(&id, &mut groups, parts, lag, Duration::from_secs(10))
            .await;
        assert!(groups.iter().all(|g| g.total_lag == Some(1)));
        let peak = peak.load(Ordering::SeqCst);
        assert!((1..=LAG_WORKERS).contains(&peak), "peak concurrency {peak}");
    }

    #[tokio::test]
    async fn slow_lag_answers_pending_then_lands_for_the_next_load() {
        let cache = Arc::new(GroupLagCache::default());
        let id = Id::from("c1");
        let mut groups = vec![group("slow", "consumer")];
        let lag = |_: &str, _: &[(String, i32)]| {
            std::thread::sleep(Duration::from_millis(200));
            Ok(Some(5))
        };
        cache
            .fill(&id, &mut groups, parts, lag, Duration::from_millis(10))
            .await;
        assert_eq!((groups[0].total_lag, groups[0].lag_pending), (None, true));

        // The detached job keeps going; a later load serves its result.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut again = vec![group("slow", "consumer")];
        let unused = |_: &str, _: &[(String, i32)]| -> Result<Option<i64>> {
            panic!("cached lag must not be recomputed")
        };
        cache
            .fill(&id, &mut again, parts, unused, Duration::from_millis(10))
            .await;
        assert_eq!((again[0].total_lag, again[0].lag_pending), (Some(5), false));
    }

    #[tokio::test]
    async fn unreadable_partition_list_marks_groups_unknown() {
        let cache = Arc::new(GroupLagCache::default());
        let id = Id::from("c1");
        let mut groups = vec![group("g", "consumer")];
        let no_parts = || -> Result<Vec<(String, i32)>> { Err(Error::Upstream("metadata".into())) };
        let lag = |_: &str, _: &[(String, i32)]| Ok(Some(1));
        cache
            .fill(&id, &mut groups, no_parts, lag, Duration::from_secs(10))
            .await;
        assert_eq!((groups[0].total_lag, groups[0].lag_pending), (None, false));
    }

    #[tokio::test]
    async fn expired_entries_are_pruned_and_batched_stays_bounded() {
        let cache = Arc::new(GroupLagCache::default());
        let old_cluster = Id::from("old-cluster");
        let expired_at = Instant::now() - LAG_TTL - Duration::from_secs(1);
        cache.entries.insert(
            (old_cluster.clone(), "deleted-group".into()),
            (expired_at, Some(99), 1),
        );
        assert_eq!(cache.entries.len(), 1);

        let id = Id::from("c2");
        let mut groups: Vec<_> = (0..12)
            .map(|i| group(&format!("g{i}"), "consumer"))
            .collect();
        let (now_in, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (n, p) = (now_in.clone(), peak.clone());
        let committed = move |_: &str, _: &[(String, i32)]| {
            let cur = n.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(cur, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(15));
            n.fetch_sub(1, Ordering::SeqCst);
            Ok(vec![("t".to_string(), 0, 10)])
        };
        let watermarks = |_: &[(&str, i32)]| {
            let mut m = HashMap::new();
            m.insert(("t".to_string(), 0), (0, 15));
            m
        };
        cache
            .fill_batched(
                &id,
                &mut groups,
                parts,
                committed,
                watermarks,
                Duration::from_secs(10),
            )
            .await;
        assert!(
            !cache
                .entries
                .contains_key(&(old_cluster, "deleted-group".into())),
            "expired entries from deleted groups / idle clusters must be pruned"
        );
        assert!(groups.iter().all(|g| g.total_lag == Some(5)));
        let peak = peak.load(Ordering::SeqCst);
        assert!((1..=LAG_WORKERS).contains(&peak), "peak concurrency {peak}");
    }

    #[tokio::test]
    async fn deltas_since_returns_only_newly_landed_lags_without_rediscovery() {
        let cache = Arc::new(GroupLagCache::default());
        let id = Id::from("c-delta");
        let mut groups = vec![group("g1", "consumer"), group("g2", "consumer")];
        let gen = cache.store_catalog(&id, &groups);
        let seq0 = cache.current_seq();

        // Populate g1 at seq1, g2 slower.
        let committed = move |g: &str, _: &[(String, i32)]| {
            if g == "g2" {
                std::thread::sleep(Duration::from_millis(120));
            }
            Ok(vec![("t".to_string(), 0, 10)])
        };
        let watermarks = |_: &[(&str, i32)]| {
            let mut m = HashMap::new();
            m.insert(("t".to_string(), 0), (0, 25));
            m
        };
        cache
            .fill_batched(
                &id,
                &mut groups,
                parts,
                committed,
                watermarks,
                Duration::from_millis(30),
            )
            .await;

        let d1 = cache.deltas_since(&id, Some(gen), seq0);
        assert!(!d1.resync);
        // Wait for the background job to finish g2.
        tokio::time::sleep(Duration::from_millis(250)).await;
        let d2 = cache.deltas_since(&id, Some(gen), d1.seq);
        assert!(!d2.resync);
        assert!(!d2.lag_pending);
        let total_deltas = d1.deltas.len() + d2.deltas.len();
        assert_eq!(total_deltas, 2);
        // Stale generation triggers resync.
        let stale = cache.deltas_since(&id, Some(gen + 99), seq0);
        assert!(stale.resync);
    }
}
