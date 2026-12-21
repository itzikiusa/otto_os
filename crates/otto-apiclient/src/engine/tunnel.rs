//! SSH tunnel (SOCKS5) for IP-whitelisted upstreams.

use super::*;
use futures_util::{Stream, StreamExt};

// ===========================================================================
// SSH tunnel (SOCKS5) for IP-whitelisted upstreams
// ===========================================================================

/// How long an idle cached tunnel is kept before it is torn down. Mirrors the
/// DB Explorer's tunnel cache (`otto-dbviewer`).
pub(crate) const TUNNEL_IDLE_TTL: Duration = Duration::from_secs(600);

/// Minimal handle contract so the single-flight pool and lease lifetime rules
/// can be unit-tested deterministically without spawning `ssh`.
pub(crate) trait TunnelHandle: Send + Sync + 'static {
    fn is_alive(&self) -> bool;
}

impl TunnelHandle for SshTunnel {
    fn is_alive(&self) -> bool {
        SshTunnel::is_alive(self)
    }
}

pub(crate) struct CachedTunnel<T = SshTunnel> {
    tunnel: Arc<T>,
    last_used: Instant,
}

/// A leased SOCKS5 proxy URL paired with a strong reference to its backing
/// [`SshTunnel`]. Holding this across `build_and_send_with` guarantees that
/// cache eviction or replacement cannot kill the `ssh -D` child while an
/// outbound request is actively using its local port.
#[derive(Clone)]
pub struct LeasedSocksProxy {
    url: String,
    _tunnel: Arc<SshTunnel>,
}

impl LeasedSocksProxy {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn tunnel(&self) -> &Arc<SshTunnel> {
        &self._tunnel
    }
}

/// Attach the proxy lease to the body itself so returning from a handshake
/// or reaping an idle cache entry cannot terminate an active stream. Dropping
/// the body on cancellation releases the lease, even between events.
pub fn stream_with_tunnel_lease<S: Stream, L>(body: S, lease: L) -> impl Stream<Item = S::Item> {
    body.inspect(move |_| {
        // Capture by value for the lifetime of the stream, without cloning.
        let _ = &lease;
    })
}

/// Per-bastion single-flight tunnel cache. Concurrent callers for the same
/// bastion serialize via [`otto_core::keyed_lock::KeyedLocks`] so only one
/// `ssh -D` child is opened; every caller receives a cloned `Arc<T>` lease that
/// keeps the tunnel alive even if the cache later evicts it.
pub(crate) struct SingleFlightTunnelCache<T = SshTunnel> {
    entries: StdMutex<HashMap<String, CachedTunnel<T>>>,
    gates: otto_core::keyed_lock::KeyedLocks<String>,
    idle_ttl: Duration,
}

impl<T: TunnelHandle> SingleFlightTunnelCache<T> {
    pub(crate) fn new(idle_ttl: Duration) -> Self {
        Self {
            entries: StdMutex::new(HashMap::new()),
            gates: otto_core::keyed_lock::KeyedLocks::new(),
            idle_ttl,
        }
    }

    fn reap_locked(&self, entries: &mut HashMap<String, CachedTunnel<T>>) {
        let ttl = self.idle_ttl;
        entries.retain(|_, c| c.last_used.elapsed() < ttl && c.tunnel.is_alive());
    }

    pub(crate) fn reap_idle(&self) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        self.reap_locked(&mut entries);
    }

    pub(crate) async fn get_or_open<F, Fut>(&self, key: String, opener: F) -> Result<Arc<T>, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        // Fast path: live cached tunnel. Never hold the std mutex across `.await`.
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            self.reap_locked(&mut entries);
            if let Some(c) = entries.get_mut(&key) {
                c.last_used = Instant::now();
                return Ok(Arc::clone(&c.tunnel));
            }
        }

        // Single-flight per bastion key: concurrent misses share one open.
        let _guard = self.gates.lock(&key).await;

        // Re-check after acquiring the gate: an earlier waiter may have
        // populated the entry while we waited.
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            self.reap_locked(&mut entries);
            if let Some(c) = entries.get_mut(&key) {
                c.last_used = Instant::now();
                return Ok(Arc::clone(&c.tunnel));
            }
        }

        let tunnel = Arc::new(opener().await?);
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.insert(
                key,
                CachedTunnel {
                    tunnel: Arc::clone(&tunnel),
                    last_used: Instant::now(),
                },
            );
        }
        Ok(tunnel)
    }
}

/// Daemon-global cache of live SOCKS5 tunnels, keyed by the bastion identity
/// (`host|port|user|identity|proxy_jump`) so distinct requests through the same
/// bastion share one `ssh` process. Leases keep the `Arc<SshTunnel>` alive
/// across active requests even if evicted.
pub(crate) fn tunnel_cache() -> &'static SingleFlightTunnelCache<SshTunnel> {
    static C: OnceLock<SingleFlightTunnelCache<SshTunnel>> = OnceLock::new();
    C.get_or_init(|| SingleFlightTunnelCache::new(TUNNEL_IDLE_TTL))
}

/// Build an [`SshTunnelConfig`] from an `ssh`-kind connection's params. The
/// shape matches what the Connections page already stores (`host`/`port`/`user`/
/// `identity_file`); auth flows through the system `ssh` client (agent /
/// `~/.ssh/config` / identity file), so no secret is needed here.
pub(crate) fn ssh_config_from_conn(conn: &Connection) -> Result<SshTunnelConfig, String> {
    let p = &conn.params;
    let host = p
        .get("host")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("SSH connection '{}' has no host", conn.name))?;
    let user = p
        .get("user")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "SSH connection '{}' has no user — required to use it as an API tunnel",
                conn.name
            )
        })?;
    let port = match p.get("port") {
        None | Some(Value::Null) => 22,
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(|| format!("SSH connection '{}' has an invalid port", conn.name))?,
        Some(Value::String(s)) if s.is_empty() => 22,
        Some(Value::String(s)) => s
            .parse::<u16>()
            .map_err(|_| format!("SSH connection '{}' has an invalid port", conn.name))?,
        Some(_) => {
            return Err(format!(
                "SSH connection '{}' has an invalid port",
                conn.name
            ));
        }
    };
    let identity_file = p
        .get("identity_file")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let proxy_jump = p
        .get("jump")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(SshTunnelConfig {
        host: host.to_string(),
        port,
        user: user.to_string(),
        identity_file,
        proxy_jump,
    })
}

fn tunnel_cache_key(cfg: &SshTunnelConfig) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        cfg.host,
        cfg.port,
        cfg.user,
        cfg.identity_file.as_deref().unwrap_or(""),
        cfg.proxy_jump.as_deref().unwrap_or(""),
    )
}

/// Sweep idle or dead SOCKS5 tunnels out of the cache so `ssh -D` children
/// don't live forever after the last request.
fn reap_idle_tunnels() {
    tunnel_cache().reap_idle();
}

/// Ensure a single daemon-wide background reaper periodically sweeps idle
/// `ssh -D` tunnels even when no new API requests arrive.
fn ensure_tunnel_reaper() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async {
                loop {
                    tokio::time::sleep(TUNNEL_IDLE_TTL / 4).await;
                    reap_idle_tunnels();
                }
            });
        }
    });
}

/// Open (or reuse) a cached SOCKS5 tunnel for `cfg` with single-flight
/// initialization per bastion key and return a leased [`LeasedSocksProxy`] that
/// keeps the `Arc<SshTunnel>` alive while the caller uses its port.
pub(crate) async fn socks_proxy_lease(cfg: &SshTunnelConfig) -> Result<LeasedSocksProxy, String> {
    ensure_tunnel_reaper();
    let key = tunnel_cache_key(cfg);
    let cfg = cfg.clone();
    let tunnel = tunnel_cache()
        .get_or_open(key, move || async move {
            SshTunnel::open_socks(&cfg)
                .await
                .map_err(|e| format!("SSH tunnel failed: {e}"))
        })
        .await?;
    let url = format!("socks5h://127.0.0.1:{}", tunnel.local_port());
    Ok(LeasedSocksProxy {
        url,
        _tunnel: tunnel,
    })
}

/// Check the same five fields the API client's SOCKS cache uses before
/// warming it. Never open a new destination if the saved record changed
/// while a user was reviewing dependent routes.
fn same_route(saved: &Value, expected: &Value) -> bool {
    ["host", "port", "user", "identity_file", "jump"]
        .iter()
        .all(|key| saved.get(*key) == expected.get(*key))
}

/// Recover a saved SSH route without constructing, loading or sending any
/// HTTP request. As for a send, require shell access to the saved connection.
pub async fn warm_saved_tunnel(
    ctx: &dyn ApiClientCtx,
    id: &Id,
    actor: &Id,
    expected: &Value,
) -> Result<(), String> {
    let conn = ctx.tunnel_connection(id, actor).await?;
    if conn.kind != ConnectionKind::Ssh || !same_route(&conn.params, expected) {
        return Err("SSH route changed".into());
    }
    let cfg = ssh_config_from_conn(&conn)?;
    socks_proxy_lease(&cfg).await.map(|_| ())
}

/// Resolve a leased SOCKS5 proxy for a request that opts into an SSH tunnel via
/// `ssh_connection_id`. `Ok(None)` when no tunnel is requested. The caller
/// should hold the returned [`LeasedSocksProxy`] across the outbound send so
/// cache eviction can never kill the `ssh -D` process mid-request.
pub async fn resolve_socks_proxy_leased(
    ctx: &dyn ApiClientCtx,
    ssh_connection_id: Option<&Id>,
    actor: &Id,
) -> Result<Option<LeasedSocksProxy>, String> {
    let Some(conn_id) = ssh_connection_id else {
        return Ok(None);
    };
    let conn = ctx.tunnel_connection(conn_id, actor).await?;
    if conn.kind != ConnectionKind::Ssh {
        return Err(format!(
            "connection '{}' is not an SSH connection",
            conn.name
        ));
    }
    // Any workspace's profile: the API client is app-wide, and the actor's
    // "shell" grant on the connection (above) is what decides its use.
    let cfg = ssh_config_from_conn(&conn)?;
    Ok(Some(socks_proxy_lease(&cfg).await?))
}

/// Resolve the SOCKS5 proxy URL for a request that opts into an SSH tunnel via
/// `ssh_connection_id`. `Ok(None)` when no tunnel is requested.
pub async fn resolve_socks_proxy(
    ctx: &dyn ApiClientCtx,
    ssh_connection_id: Option<&Id>,
    actor: &Id,
) -> Result<Option<String>, String> {
    Ok(resolve_socks_proxy_leased(ctx, ssh_connection_id, actor)
        .await?
        .map(|lease| lease.url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::domain::Environment;

    fn ssh_conn(params: Value) -> Connection {
        Connection {
            id: "c1".into(),
            workspace_id: None,
            name: "bastion".into(),
            kind: ConnectionKind::Ssh,
            params,
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Environment::Dev,
            read_only: false,
            pinned: false,
            created_by: "u1".into(),
            created_at: chrono::Utc::now(),
            last_opened_at: None,
        }
    }

    #[test]
    fn ssh_config_preserves_jump_and_distinguishes_cache_key() {
        let with_jump = ssh_conn(serde_json::json!({
            "host": "internal.example",
            "user": "ops",
            "port": 2222,
            "jump": "edge@jump.example:22"
        }));
        let without_jump = ssh_conn(serde_json::json!({
            "host": "internal.example",
            "user": "ops",
            "port": 2222,
            "jump": ""
        }));
        let cfg1 = ssh_config_from_conn(&with_jump).unwrap();
        let cfg2 = ssh_config_from_conn(&without_jump).unwrap();
        assert_eq!(cfg1.proxy_jump.as_deref(), Some("edge@jump.example:22"));
        assert_eq!(cfg2.proxy_jump, None);
        assert_ne!(tunnel_cache_key(&cfg1), tunnel_cache_key(&cfg2));
    }

    struct FakeTunnel {
        port: u16,
        alive: std::sync::atomic::AtomicBool,
        dropped: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl TunnelHandle for FakeTunnel {
        fn is_alive(&self) -> bool {
            self.alive.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl Drop for FakeTunnel {
        fn drop(&mut self) {
            self.dropped
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn concurrent_opens_share_one_single_flight_tunnel() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let cache = Arc::new(SingleFlightTunnelCache::<FakeTunnel>::new(
            Duration::from_secs(60),
        ));
        let opens = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));

        let mut tasks = Vec::new();
        for _ in 0..8 {
            let cache = Arc::clone(&cache);
            let opens = Arc::clone(&opens);
            let dropped = Arc::clone(&dropped);
            tasks.push(tokio::spawn(async move {
                cache
                    .get_or_open("bastion|22|ops||".into(), || async move {
                        let n = opens.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        Ok(FakeTunnel {
                            port: 40_000 + n as u16,
                            alive: AtomicBool::new(true),
                            dropped,
                        })
                    })
                    .await
                    .unwrap()
            }));
        }

        let mut ports = Vec::new();
        for t in tasks {
            ports.push(t.await.unwrap().port);
        }
        assert_eq!(
            opens.load(Ordering::SeqCst),
            1,
            "concurrent misses for the same bastion must invoke opener once"
        );
        assert!(ports.iter().all(|&p| p == 40_000));
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn event_stream_survives_tunnel_rotation_until_cancelled() {
        use futures_util::stream;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        // Expire each cache entry on the next lookup, without a wall-clock sleep.
        let cache = SingleFlightTunnelCache::<FakeTunnel>::new(Duration::ZERO);
        let dropped = Arc::new(AtomicUsize::new(0));
        let open = || async {
            Ok(FakeTunnel {
                port: 41_235,
                alive: AtomicBool::new(true),
                dropped: Arc::clone(&dropped),
            })
        };
        let lease = cache.get_or_open("stream".into(), open).await.unwrap();
        let weak = Arc::downgrade(&lease);
        let fixture = stream::iter(1..=4)
            .map(|n| {
                assert!(
                    weak.upgrade().is_some(),
                    "SSE tunnel released before event {n}"
                );
                format!("id: {n}\ndata: ready\n\n")
            })
            .chain(stream::pending());
        let mut body = stream_with_tunnel_lease(fixture, Some(lease));
        for n in 1..=4 {
            cache.get_or_open(format!("other-{n}"), open).await.unwrap();
            assert_eq!(
                body.next().await.unwrap(),
                format!("id: {n}\ndata: ready\n\n")
            );
        }
        cache.reap_idle();
        assert_eq!(dropped.load(Ordering::SeqCst), 4);
        drop(body);
        assert!(weak.upgrade().is_none());
        assert_eq!(dropped.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn recovery_cannot_silently_retarget_any_part_of_the_reviewed_route() {
        let saved = serde_json::json!({"host":"office","port":22,"user":"ops","identity_file":"stage","jump":"gateway"});
        assert!(same_route(&saved, &saved));
        for field in ["host", "port", "user", "identity_file", "jump"] {
            let mut changed = saved.clone();
            changed[field] = serde_json::json!("other");
            assert!(!same_route(&saved, &changed));
        }
    }

    #[tokio::test]
    async fn eviction_does_not_drop_actively_leased_tunnel() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let cache = SingleFlightTunnelCache::<FakeTunnel>::new(Duration::from_millis(15));
        let dropped = Arc::new(AtomicUsize::new(0));
        let lease = cache
            .get_or_open("bastion|22|ops||".into(), || async {
                Ok(FakeTunnel {
                    port: 41_234,
                    alive: AtomicBool::new(true),
                    dropped: Arc::clone(&dropped),
                })
            })
            .await
            .unwrap();

        tokio::time::sleep(Duration::from_millis(30)).await;
        cache.reap_idle();
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            0,
            "evicting from cache while a request holds its lease must NOT drop the tunnel"
        );
        drop(lease);
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "tunnel drops once the last active lease finishes"
        );
    }
}
