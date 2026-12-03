//! Bounded short-TTL caches for driver metadata (`schema_root_with_version`,
//! `object_detail`) and schema graphs (`GraphCache`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Id, Result};

use super::{
    force_read_only_execution, DbViewerService, Resolved, SecretRead, COMPLETION_SECRET_TTL,
    SCHEMA_GRAPH_TTL,
};
use crate::types::CancelToken;
use crate::types::{QueryRequest, QueryResult, SchemaGraph, TestResult};

/// Transport-level socket failures indicating the underlying TCP stream or SSH
/// tunnel forward broke (not an application-level SQL error).
pub(super) fn is_transport_socket_failure(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("unexpected eof")
}

/// Driver I/O failure on an open session (`sqlx::Error::Io` or a dropped/reset
/// transport socket): a proxy, load balancer, SSH tunnel, or restarted server
/// dropped a pooled session that was handed out without a ping.
pub(super) fn dead_session(message: &str) -> bool {
    message
        .to_ascii_lowercase()
        .contains("error communicating with database")
        || is_transport_socket_failure(message)
}

impl Resolved {
    /// Run driver work under the connection's lifecycle. A dead pooled session
    /// drops this profile's pool (and evicts the connection's cached SSH tunnel
    /// on a transport socket failure): the sessions idle beside it died with it,
    /// and each would otherwise fail one more request.
    pub(super) async fn with_lifecycle<T>(
        &self,
        work: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let result = match self.config.lifecycle.as_ref() {
            Some(token) => token.run(work).await,
            None => work.await,
        };
        if let Err(ref e) = result {
            let msg = e.to_string();
            if dead_session(&msg) {
                self.drop_sessions(is_transport_socket_failure(&msg));
            }
        }
        result
    }

    pub(super) fn drop_sessions(&self, evict_tunnel: bool) {
        drop(self.driver.detach(&self.config.cache_key()));
        if evict_tunnel {
            if let Some((tunnels, prefix)) = &self.tunnel_evict {
                tunnels.remove_where(|key| key.starts_with(prefix));
            }
        }
    }

    /// [`Self::with_lifecycle`] for an idempotent read (tree, object detail,
    /// search): a dead pooled session is retried once, on fresh sessions.
    pub(super) async fn read<T, F: std::future::Future<Output = Result<T>>>(
        &self,
        work: impl Fn() -> F,
    ) -> Result<T> {
        match self.with_lifecycle(work()).await {
            Err(e) if dead_session(&e.to_string()) => self.with_lifecycle(work()).await,
            other => other,
        }
    }
}

/// Cached plaintext secret whose backing bytes are zeroed on drop/eviction.
pub(super) struct ZeroizedSecret(Vec<u8>);

impl ZeroizedSecret {
    pub(super) fn new(s: String) -> Self {
        Self(s.into_bytes())
    }

    pub(super) fn to_string_copy(&self) -> String {
        String::from_utf8(self.0.clone()).unwrap_or_default()
    }
}

impl Drop for ZeroizedSecret {
    fn drop(&mut self) {
        self.0.fill(0);
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

/// Returns true when a driver error indicates an authentication/password
/// failure (so a cached Keychain secret can be evicted and retried once with a
/// fresh secret read).
pub(super) fn is_auth_failure(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("authentication failed")
        || lower.contains("access denied")
        || lower.contains("password authentication")
        || lower.contains("invalid password")
        || lower.contains("wrongpass")
        || lower.contains("noauth")
        || lower.contains("28p01")
        || lower.contains("28000")
        || lower.contains("1045")
        || lower.contains("unauthorized")
}

impl DbViewerService {
    /// Read a secret with optional 30 s zeroized cache, returning `(value, from_cache)`.
    pub(super) async fn read_secret_tracked(
        &self,
        key: &str,
        mode: SecretRead,
    ) -> Result<(Option<String>, bool)> {
        if mode == SecretRead::CompletionCached {
            let mut cache = self
                .completion_secrets
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cache.retain(|_, (_, at)| at.elapsed() < COMPLETION_SECRET_TTL);
            if let Some((value, _)) = cache.get(key) {
                return Ok((value.as_ref().map(ZeroizedSecret::to_string_copy), true));
            }
        }
        // Cache hits answer inline; only a real backend read hops to the
        // blocking pool (DB2-07).
        let value = otto_core::secrets::get_async(&self.secrets, key).await?;
        let mut cache = self
            .completion_secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (_, at)| at.elapsed() < COMPLETION_SECRET_TTL);
        if mode == SecretRead::CompletionCached || cache.contains_key(key) {
            cache.insert(
                key.to_string(),
                (value.clone().map(ZeroizedSecret::new), Instant::now()),
            );
        }
        Ok((value, false))
    }

    pub(super) fn sweep_expired_secrets(&self) {
        self.completion_secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (_, at)| at.elapsed() < COMPLETION_SECRET_TTL);
    }

    /// Run an idempotent driver read with dead-session retry AND a single
    /// transparent fresh-secret retry if a cached Keychain secret failed auth.
    pub(super) async fn read_with_auth_retry<T, F, Fut>(
        &self,
        conn_id: &Id,
        user_id: &Id,
        child: Option<&str>,
        operation: &str,
        r: &mut Resolved,
        op: F,
    ) -> Result<T>
    where
        F: Fn(Resolved) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        match r.read(|| op(r.clone())).await {
            Err(e) if r.secret_from_cache && is_auth_failure(&e.to_string()) => {
                if let Some(ref key) = r.secret_ref {
                    self.forget_secret(key);
                }
                r.drop_sessions(false);
                *r = self
                    .resolve_with(conn_id, user_id, child, operation, SecretRead::Fresh)
                    .await?;
                r.read(|| op(r.clone())).await
            }
            other => other,
        }
    }

    /// Handle dead-session and cached-secret auth retry for `DbViewerService::test`.
    pub(super) async fn test_with_auth_retry(
        &self,
        conn_id: &Id,
        user_id: &Id,
        child: Option<&str>,
        mut r: Resolved,
        first: TestResult,
    ) -> Result<TestResult> {
        if first.ok {
            return Ok(first);
        }
        if r.secret_from_cache && is_auth_failure(&first.message) {
            if let Some(ref key) = r.secret_ref {
                self.forget_secret(key);
            }
            r.drop_sessions(false);
            r = self
                .resolve_with(conn_id, user_id, child, "configure", SecretRead::Fresh)
                .await?;
            return r.with_lifecycle(r.driver.test(&r.config)).await;
        }
        if !dead_session(&first.message) {
            return Ok(first);
        }
        r.drop_sessions(is_transport_socket_failure(&first.message));
        r.with_lifecycle(r.driver.test(&r.config)).await
    }

    /// Re-resolve with a fresh Keychain secret and retry a query once after an
    /// authentication failure on a cached secret.
    pub(super) async fn retry_query_on_auth_failure(
        &self,
        r: &mut Resolved,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
        is_read_only: bool,
        token: &CancelToken,
    ) -> Result<Result<QueryResult>> {
        if let Some(ref key) = r.secret_ref {
            self.forget_secret(key);
        }
        r.drop_sessions(false);
        let child = crate::access::child(req.node.as_deref());
        let mut fresh = self
            .resolve_with(
                conn_id,
                user_id,
                child.as_deref(),
                "db_query",
                SecretRead::Fresh,
            )
            .await?;
        if is_read_only {
            force_read_only_execution(&mut fresh.config.params);
        }
        self.prepare_local_infile(conn_id, user_id, &req.statement, &mut fresh.config)
            .await?;
        self.prepare_mongosh_access(user_id, &req.statement, &mut fresh.config)
            .await?;
        *r = fresh;
        self.run_with_eligibility(r, conn_id, user_id, req, token)
            .await
    }
}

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
