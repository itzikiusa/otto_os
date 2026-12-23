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
///
/// A driver's tagged trailer decides when present (MySQL `ERRNO: 1045`,
/// Postgres `SQLSTATE: 28000`/`28P01`), so "Duplicate entry '1045'" or MySQL
/// 1227 "Access denied; you need SUPER" never re-runs a statement.
pub(super) fn is_auth_failure(message: &str) -> bool {
    use crate::errors::tag_value;
    if let Some(errno) = tag_value(message, "ERRNO") {
        return errno == "1045";
    }
    if let Some(state) = tag_value(message, "SQLSTATE") {
        return matches!(state, "28000" | "28P01");
    }
    let lower = message.to_ascii_lowercase();
    [
        "authentication failed",
        "access denied for user",
        "password authentication",
        "invalid password",
        "wrongpass",
        "noauth",
        "unauthorized",
    ]
    .iter()
    .any(|p| lower.contains(p))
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
        const MAX_GRAPHS: usize = 32;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (at, _)| at.elapsed() < SCHEMA_GRAPH_TTL);
        if entries.len() >= MAX_GRAPHS && !entries.contains_key(&key) {
            if let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
            {
                entries.remove(&oldest);
            }
        }
        entries.insert(key, (Instant::now(), graph));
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
/// and `object_detail`). Values are stored behind `Arc<V>` so hits only bump a
/// refcount under the cache mutex and never deep-clone or drop large metadata
/// payloads while holding the lock. Per-user authorization filtering always
/// runs on every request after the lookup; keys include `conn_id` +
/// `ResolvedConfig::cache_key` so credential/policy-revision changes miss
/// automatically.
pub(super) struct TtlCache<V> {
    entries: std::sync::Mutex<HashMap<String, (Instant, Arc<V>)>>,
    ttl: Duration,
    max_entries: usize,
}

impl<V> TtlCache<V> {
    pub(super) fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            entries: std::sync::Mutex::new(HashMap::new()),
            ttl,
            max_entries,
        }
    }

    pub(super) fn get_shared(&self, key: &str) -> Option<Arc<V>> {
        let mut expired = None;
        let hit = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            match entries.get(key) {
                Some((at, v)) if at.elapsed() < self.ttl => Some(Arc::clone(v)),
                Some(_) => {
                    expired = entries.remove(key);
                    None
                }
                None => None,
            }
        };
        drop(expired);
        hit
    }

    pub(super) fn put(&self, key: String, value: V) {
        let value = Arc::new(value);
        let mut evicted = Vec::new();
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if entries.len() >= self.max_entries && !entries.contains_key(&key) {
                let stale_keys: Vec<String> = entries
                    .iter()
                    .filter(|(_, (at, _))| now.saturating_duration_since(*at) >= self.ttl)
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in stale_keys {
                    if let Some((_, v)) = entries.remove(&k) {
                        evicted.push(v);
                    }
                }
                if entries.len() >= self.max_entries {
                    if let Some(oldest) = entries
                        .iter()
                        .min_by_key(|(_, (at, _))| *at)
                        .map(|(k, _)| k.clone())
                    {
                        if let Some((_, v)) = entries.remove(&oldest) {
                            evicted.push(v);
                        }
                    }
                }
            }
            if let Some((_, old)) = entries.insert(key, (now, value)) {
                evicted.push(old);
            }
        }
        drop(evicted);
    }

    pub(super) fn invalidate_prefix(&self, prefix: &str) {
        let mut evicted = Vec::new();
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let doomed: Vec<String> = entries
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect();
            for k in doomed {
                if let Some((_, v)) = entries.remove(&k) {
                    evicted.push(v);
                }
            }
        }
        drop(evicted);
    }

    pub(super) fn sweep(&self) -> usize {
        let mut evicted = Vec::new();
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let stale: Vec<String> = entries
                .iter()
                .filter(|(_, (at, _))| at.elapsed() >= self.ttl)
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale {
                if let Some((_, v)) = entries.remove(&k) {
                    evicted.push(v);
                }
            }
        }
        let count = evicted.len();
        drop(evicted);
        count
    }
}

impl<V: Clone> TtlCache<V> {
    pub(super) fn get(&self, key: &str) -> Option<V> {
        let shared = self.get_shared(key)?;
        Some((*shared).clone())
    }
}

/// Async off-critical-path query history writer. Enqueues history rows on a
/// background task so `POST /db/query` returns with 0 synchronous SQLite writer
/// operations, prunes (`OFFSET 5000`) every 64 inserts instead of every query,
/// and provides a fast [`HistoryWriter::flush`] hook for `list_history*` so
/// immediate read-after-write callers and tests stay 100% consistent.
/// Bounded capacity for background query-history writes so a runaway query
/// burst cannot grow RAM without limit.
const HISTORY_QUEUE_CAP: usize = 2048;

pub(super) struct HistoryWriter {
    repo: otto_state::DbExplorerRepo,
    pool: otto_state::DbPool,
    pending: Arc<std::sync::atomic::AtomicUsize>,
    tx: std::sync::Mutex<Option<tokio::sync::mpsc::Sender<HistoryMsg>>>,
    changes: super::live::ChangeHook,
}

pub(super) struct HistoryRecord {
    pub(super) conn_id: Id,
    pub(super) user_id: Id,
    pub(super) statement: String,
    pub(super) ok: bool,
    pub(super) duration_ms: i64,
    pub(super) row_count: i64,
    pub(super) error: Option<String>,
    pub(super) origin: Option<&'static str>,
}

enum HistoryMsg {
    Write(HistoryRecord),
    Flush(tokio::sync::oneshot::Sender<()>),
}

fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

/// Conservative prefilter for statements that `DbExplorerRepo::add_history`
/// may redact (`IDENTIFIED`, `PASSWORD`, `AUTH`, `requirepass`, `masterauth`).
fn may_need_credential_redaction(statement: &str) -> bool {
    contains_ascii_ci(statement, b"identified")
        || contains_ascii_ci(statement, b"password")
        || contains_ascii_ci(statement, b"auth")
        || contains_ascii_ci(statement, b"requirepass")
        || contains_ascii_ci(statement, b"masterauth")
}

impl HistoryWriter {
    pub(super) fn new(
        repo: otto_state::DbExplorerRepo,
        pool: otto_state::DbPool,
        changes: super::live::ChangeHook,
    ) -> Self {
        Self {
            repo,
            pool,
            changes,
            pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            tx: std::sync::Mutex::new(None),
        }
    }

    fn ensure_sender(&self) -> Option<tokio::sync::mpsc::Sender<HistoryMsg>> {
        let mut guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            if !tx.is_closed() {
                return Some(tx.clone());
            }
        }
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<HistoryMsg>(HISTORY_QUEUE_CAP);
        let repo = self.repo.clone();
        let pool = self.pool.clone();
        let pending = Arc::clone(&self.pending);
        let changes = self.changes.clone();
        handle.spawn(async move {
            let mut inserts: u64 = 0;
            while let Some(msg) = rx.recv().await {
                match msg {
                    HistoryMsg::Write(rec) => {
                        inserts = inserts.wrapping_add(1);
                        let run_full = inserts.is_multiple_of(64)
                            || may_need_credential_redaction(&rec.statement);
                        if run_full {
                            if let Err(e) = repo
                                .add_history(
                                    &rec.conn_id,
                                    &rec.user_id,
                                    &rec.statement,
                                    rec.ok,
                                    rec.duration_ms,
                                    rec.row_count,
                                    rec.error.as_deref(),
                                    rec.origin,
                                )
                                .await
                            {
                                tracing::warn!(
                                    conn_id = %rec.conn_id,
                                    error = %e,
                                    "failed to record db query history"
                                );
                            } else {
                                changes.fire(super::live::DbChange::History);
                            }
                        } else {
                            let id = otto_core::new_id();
                            let now = chrono::Utc::now().to_rfc3339();
                            if let Err(e) = sqlx::query(
                                "INSERT INTO db_query_history (id, connection_id, user_id, statement, ok, duration_ms,
                                                               row_count, error, origin, created_at)
                                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                            )
                            .bind(&id)
                            .bind(&rec.conn_id)
                            .bind(&rec.user_id)
                            .bind(&rec.statement)
                            .bind(i64::from(rec.ok))
                            .bind(rec.duration_ms)
                            .bind(rec.row_count)
                            .bind(rec.error.as_deref())
                            .bind(rec.origin)
                            .bind(&now)
                            .execute(&pool)
                            .await
                            {
                                tracing::warn!(
                                    conn_id = %rec.conn_id,
                                    error = %e,
                                    "failed to insert db query history"
                                );
                            } else {
                                changes.fire(super::live::DbChange::History);
                            }
                        }
                        pending.fetch_sub(1, std::sync::atomic::Ordering::Release);
                    }
                    HistoryMsg::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        *guard = Some(tx.clone());
        Some(tx)
    }

    pub(super) fn enqueue(&self, rec: HistoryRecord) {
        if let Some(tx) = self.ensure_sender() {
            self.pending
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            if let Err(e) = tx.try_send(HistoryMsg::Write(rec)) {
                self.pending
                    .fetch_sub(1, std::sync::atomic::Ordering::Release);
                tracing::warn!(error = %e, "db query history queue full or closed; dropping entry");
            }
        }
    }

    /// Wait for any in-flight background history writes to finish. Returns
    /// immediately (no channel hop) when nothing is pending.
    pub(super) async fn flush(&self) {
        if self.pending.load(std::sync::atomic::Ordering::Acquire) == 0 {
            return;
        }
        let tx = {
            self.tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .cloned()
        };
        if let Some(tx) = tx {
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            if tx.send(HistoryMsg::Flush(done_tx)).await.is_ok() {
                let _ = done_rx.await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_failure_reads_tags_not_digits_in_the_text() {
        for (msg, want) in [
            ("Duplicate entry '1045' for key 'PRIMARY'\nERRNO: 1062\nSQLSTATE: 23000", false),
            ("Duplicate entry '1045' for key 'PRIMARY'", false),
            ("Access denied; you need (at least one of) the SUPER privilege(s) for this operation\nERRNO: 1227\nSQLSTATE: 42000", false),
            ("Access denied; you need (at least one of) the SUPER privilege(s)", false),
            ("value 28000 out of range\nSQLSTATE: 22003", false),
            ("Access denied for user 'u'@'h' (using password: YES)\nERRNO: 1045\nSQLSTATE: 28000", true),
            ("ERRNO: 1045", true),
            ("password authentication failed for user \"u\"\nSQLSTATE: 28P01", true),
            ("Code: 516. DB::Exception: u: Authentication failed", true),
            ("WRONGPASS invalid username-password pair", true),
        ] {
            assert_eq!(is_auth_failure(msg), want, "{msg}");
        }
    }

    #[test]
    fn ttl_cache_stores_arc_and_clones_outside_mutex() {
        let cache = TtlCache::new(Duration::from_secs(60), 2);
        cache.put("k1".into(), vec![1u32, 2, 3]);
        let a = cache.get_shared("k1").expect("shared hit");
        let b = cache.get_shared("k1").expect("second shared hit");
        assert!(Arc::ptr_eq(&a, &b), "hits must share the same Arc");
        assert_eq!(cache.get("k1"), Some(vec![1, 2, 3]));

        cache.put("k2".into(), vec![4]);
        cache.put("k3".into(), vec![5]);
        // max_entries == 2: oldest entry evicted cleanly
        assert_eq!(cache.get_shared("k3").as_deref(), Some(&vec![5]));
        assert_eq!(
            [cache.get_shared("k1"), cache.get_shared("k2")]
                .into_iter()
                .flatten()
                .count(),
            1
        );
    }
}
