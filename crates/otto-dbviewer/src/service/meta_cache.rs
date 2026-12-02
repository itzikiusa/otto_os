//! Bounded short-TTL caches for driver metadata (`schema_root_with_version`,
//! `object_detail`) and schema graphs (`GraphCache`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::keyed_lock::KeyedLocks;

use super::SCHEMA_GRAPH_TTL;
use crate::types::SchemaGraph;

/// Built schema graphs, keyed `{conn_id}\0{cache_key}\0{schema}\0{max}`,
/// with a per-key single-flight gate so concurrent diagram / assistant /
/// completion requests build one graph, not one each. Graphs are stored
/// BEFORE the per-caller edge filter (that runs on every request).
#[derive(Default)]
pub(super) struct GraphCache {
    pub(super) entries: std::sync::Mutex<HashMap<String, (Instant, Arc<SchemaGraph>)>>,
    gates: KeyedLocks<String>,
}

impl GraphCache {
    pub(super) fn get(&self, key: &str) -> Option<Arc<SchemaGraph>> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (at, _)| at.elapsed() < SCHEMA_GRAPH_TTL);
        entries.get(key).map(|(_, g)| Arc::clone(g))
    }
    pub(super) fn put(&self, key: String, graph: Arc<SchemaGraph>) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (Instant::now(), graph));
    }
    pub(super) fn gate(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.gates.handle(key)
    }
    pub(super) fn release_gate(&self, _key: &str) {
        // KeyedLocks stores Weak entries and auto-prunes once all Arc handles drop.
    }
    pub(super) fn invalidate_prefix(&self, prefix: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| !k.starts_with(prefix));
    }
    /// Drop expired graphs. `get` only purges when a diagram is requested, so
    /// a multi-MB graph used to linger until the next one (DB2-07); the
    /// 5-minute reaper calls this.
    pub(super) fn sweep(&self) -> usize {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let before = entries.len();
        entries.retain(|_, (at, _)| at.elapsed() < SCHEMA_GRAPH_TTL);
        before - entries.len()
    }
}

/// Bounded short-TTL cache for raw driver metadata (`schema_root_with_version`
/// and `object_detail`). Per-user authorization filtering always runs on every
/// request after the lookup; keys include `conn_id` + `ResolvedConfig::cache_key`
/// so credential/policy-revision changes miss automatically.
pub(super) struct TtlCache<V> {
    entries: std::sync::Mutex<HashMap<String, (Instant, V)>>,
    ttl: Duration,
    max_entries: usize,
}

impl<V: Clone> TtlCache<V> {
    pub(super) fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            entries: std::sync::Mutex::new(HashMap::new()),
            ttl,
            max_entries,
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<V> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match entries.get(key) {
            Some((at, v)) if at.elapsed() < self.ttl => Some(v.clone()),
            Some(_) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }

    pub(super) fn put(&self, key: String, value: V) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if entries.len() >= self.max_entries && !entries.contains_key(&key) {
            entries.retain(|_, (at, _)| now.saturating_duration_since(*at) < self.ttl);
            if entries.len() >= self.max_entries {
                if let Some(oldest) = entries
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(k, _)| k.clone())
                {
                    entries.remove(&oldest);
                }
            }
        }
        entries.insert(key, (now, value));
    }

    pub(super) fn invalidate_prefix(&self, prefix: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| !k.starts_with(prefix));
    }

    pub(super) fn sweep(&self) -> usize {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let before = entries.len();
        entries.retain(|_, (at, _)| at.elapsed() < self.ttl);
        before - entries.len()
    }
}
