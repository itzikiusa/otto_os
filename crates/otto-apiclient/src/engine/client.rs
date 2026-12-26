//! Per-(workspace, user) cookie jars and the pooled / per-settings outbound clients.

use super::*;

/// The cookie-jar scope of one user in one workspace ([`jar_scope`]): the
/// key every client / jar below is cached under.
pub fn jar_scope(wid: &Id, user_id: &Id) -> Id {
    format!("{wid}\u{1f}{user_id}")
}

/// Per-(WORKSPACE, USER) cookie jars (captures Set-Cookie and resends on
/// matching requests, so login/session flows just work). Keyed by
/// [`jar_scope`]: cookies captured in workspace A are never replayed for
/// workspace B, and on a shared workspace user A's login session is never
/// replayed on — or listed to — user B (S6-19). Automation runs use their
/// actor's jar. In-memory per daemon run, like the old global; a jar no
/// client holds and nobody used for [`JAR_IDLE_TTL`] is dropped (S6-310 —
/// per-user keys made the map grow with every user × workspace).
pub fn cookie_jar(scope: &Id) -> Arc<reqwest_cookie_store::CookieStoreMutex> {
    let mut map = jars().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    sweep_idle_jars(&mut map, now);
    let (jar, used) = map.entry(scope.clone()).or_insert_with(|| {
        (
            Arc::new(reqwest_cookie_store::CookieStoreMutex::new(
                reqwest_cookie_store::CookieStore::default(),
            )),
            now,
        )
    });
    *used = now;
    jar.clone()
}

/// The jar of `scope`'s sends through one Kubernetes cluster.
pub(crate) fn cluster_jar_scope(scope: &Id, cluster_id: &Id) -> Id {
    format!("{scope}\u{1f}k8s:{cluster_id}")
}

/// Every jar of `scope`: its own and one per cluster it sent through, for
/// listing and clearing.
pub fn cookie_jars(scope: &Id) -> Vec<Arc<CookieJar>> {
    let own = cookie_jar(scope);
    let clusters = cluster_jar_scope(scope, &Id::new());
    let map = jars().lock().unwrap_or_else(|e| e.into_inner());
    let through = map.iter().filter(|(key, _)| key.starts_with(&clusters));
    std::iter::once(own)
        .chain(through.map(|(_, (jar, _))| jar.clone()))
        .collect()
}

fn jars() -> &'static StdMutex<JarMap> {
    static JARS: OnceLock<StdMutex<JarMap>> = OnceLock::new();
    JARS.get_or_init(|| StdMutex::new(HashMap::new()))
}

pub(crate) type CookieJar = reqwest_cookie_store::CookieStoreMutex;
/// Scope → (jar, last use); swept by [`sweep_idle_jars`].
pub(crate) type JarMap = HashMap<Id, (Arc<CookieJar>, Instant)>;

/// How long a cookie jar nobody touches is kept once no cached client holds
/// it (clients themselves go after [`TUNNEL_IDLE_TTL`]).
pub(crate) const JAR_IDLE_TTL: Duration = Duration::from_secs(12 * 3600);

/// Drop jars idle past [`JAR_IDLE_TTL`] that only the map still references —
/// a jar a live client holds is kept, so a send and a listing never diverge
/// onto two jars for one scope.
pub(crate) fn sweep_idle_jars(map: &mut JarMap, now: Instant) {
    map.retain(|_, (jar, used)| {
        Arc::strong_count(jar) > 1 || now.saturating_duration_since(*used) < JAR_IDLE_TTL
    });
}

/// Most shared HTTP clients kept by [`http_client`].
pub(crate) const HTTP_CLIENTS_MAX: usize = 32;
/// Minimum interval between lazy TTL sweeps of the client caches.
const CLIENT_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

struct ClientCache {
    map: HashMap<String, (reqwest::Client, Instant)>,
    last_sweep: Instant,
}

impl ClientCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            last_sweep: Instant::now(),
        }
    }

    fn maybe_sweep(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_sweep) >= CLIENT_SWEEP_INTERVAL {
            self.map
                .retain(|_, (_, used)| now.saturating_duration_since(*used) < TUNNEL_IDLE_TTL);
            self.last_sweep = now;
        }
    }

    fn get(&mut self, key: &str) -> Option<reqwest::Client> {
        let now = Instant::now();
        self.maybe_sweep(now);
        let (client, used) = self.map.get_mut(key)?;
        if now.saturating_duration_since(*used) >= TUNNEL_IDLE_TTL {
            self.map.remove(key);
            return None;
        }
        *used = now;
        Some(client.clone())
    }

    fn insert(&mut self, key: String, client: reqwest::Client, max: usize) {
        let now = Instant::now();
        if self.map.len() >= max && !self.map.contains_key(&key) {
            self.map
                .retain(|_, (_, used)| now.saturating_duration_since(*used) < TUNNEL_IDLE_TTL);
            self.last_sweep = now;
            if self.map.len() >= max {
                if let Some(oldest) = self
                    .map
                    .iter()
                    .min_by_key(|(_, (_, used))| *used)
                    .map(|(k, _)| k.clone())
                {
                    self.map.remove(&oldest);
                }
            }
        }
        self.map.insert(key, (client, now));
    }
}

/// Shared outbound HTTP client per (workspace, allow_local). Follows
/// redirects, generous body timeout enforced per-request via `.timeout()`.
/// `allow_local` (the workspace's explicit opt-in) swaps the strict SSRF guard
/// for the allow-local one (`otto_netguard::allow_local_client_builder`) — the
/// caller's pre-flight check switches under the same flag.
/// Bounded by [`HTTP_CLIENTS_MAX`] and lazily swept past [`TUNNEL_IDLE_TTL`]
/// (S6-310), which also releases their hold on the scope's cookie jar.
pub(crate) fn http_client(wid: &Id, allow_local: bool) -> Result<reqwest::Client, String> {
    static CLIENTS: OnceLock<StdMutex<ClientCache>> = OnceLock::new();
    let clients = CLIENTS.get_or_init(|| StdMutex::new(ClientCache::new()));
    let key = format!("{wid}|{allow_local}");
    {
        let mut cache = clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = cache.get(&key) {
            return Ok(client);
        }
    }
    let builder = if allow_local {
        // Private targets allowed; metadata + the daemon's own
        // listener still refused, at connect time and per hop.
        otto_netguard::allow_local_client_builder()
    } else {
        // SSRF guard: the guarded resolver re-vets every address at
        // CONNECT time (a DNS-rebinding answer can't swap in 127.0.0.1
        // after the pre-flight check), and each redirect hop is capped
        // + re-validated.
        otto_netguard::guarded_client_builder()
    };
    let client = builder
        .user_agent("Otto-ApiClient/1.0")
        .cookie_provider(cookie_jar(wid))
        .tcp_keepalive(Duration::from_secs(30))
        .pool_max_idle_per_host(8)
        .build()
        .map_err(|e| format!("couldn't build guarded HTTP client ({e})"))?;
    let mut cache = clients.lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(key, client.clone(), HTTP_CLIENTS_MAX);
    Ok(client)
}

/// Workspace opt-in for local/private targets: projects only
/// `settings.api_client.allow_local` via SQLite `json_type` instead of
/// `SELECT *` + deserializing the full workspace `settings_json` blob on every
/// execute call. Off by default; flipping it is an ADMIN action.
pub async fn workspace_allows_local(ctx: &dyn ApiClientCtx, wid: &Id) -> bool {
    let repo = ctx.repo();
    otto_state::WorkspacesRepo::new(repo.pool().clone())
        .api_client_allow_local(wid)
        .await
        .unwrap_or(false)
}

/// Build a one-off client when per-request settings deviate from the defaults
/// (disable redirects, skip TLS verification) or the request is tunnelled
/// through a SOCKS5 proxy. `Ok(None)` → use the shared client. TLS verification
/// is only ever skipped when the request explicitly sets `verify_ssl=false`
/// (never the default).
///
/// Errors instead of degrading: a proxy URL reqwest rejects, or a builder that
/// fails, must fail the send. Falling back would silently route a tunnelled
/// request DIRECT through an unguarded builder (the guard is `Tunnelled`
/// whenever a proxy is set), or drop `follow_redirects=false` / `verify_ssl=false`.
#[cfg(test)]
pub(crate) fn build_settings_client(
    wid: &Id,
    req: &ExecuteApiReq,
    proxy: Option<&str>,
    allow_local: bool,
) -> Result<Option<reqwest::Client>, String> {
    build_settings_client_for(wid, req, Via::proxy(proxy), allow_local, false, None)
}

/// [`build_settings_client`] for a request that may carry a credential
/// (`credentialed`): its client never follows a redirect to another host
/// ([`credential_redirect_policy`]), so it is never the shared one. A client
/// for a cluster route lives as long as its request: the endpoint it connects
/// to does too.
pub(crate) fn build_settings_client_for(
    wid: &Id,
    req: &ExecuteApiReq,
    via: Via<'_>,
    allow_local: bool,
    credentialed: bool,
    pass: Option<Arc<Pass>>,
) -> Result<Option<reqwest::Client>, String> {
    let no_redirect = req.follow_redirects == Some(false);
    let no_verify = req.verify_ssl == Some(false);
    let proxy = via.proxy_url();
    // One send's cookies live as long as its client does.
    if via.cluster().is_some() || pass.is_some() {
        return build_settings_client_uncached(
            &via.jar(wid),
            no_redirect,
            no_verify,
            via,
            allow_local,
            credentialed,
            pass,
        )
        .map(Some);
    }
    if !no_redirect && !no_verify && proxy.is_none() && !credentialed {
        return Ok(None);
    }
    // Memoized per settings combination (perf F8): every SSH-tunnelled,
    // no-verify or no-redirect send — and every step of such an automation —
    // built a fresh client and paid a new SOCKS + TCP + TLS dial. Errors are
    // never cached; a key is only ever a working client.
    static CLIENTS: OnceLock<StdMutex<ClientCache>> = OnceLock::new();
    let key = format!(
        "{wid}|{allow_local}|{no_redirect}|{no_verify}|{credentialed}|{}",
        proxy.unwrap_or("")
    );
    let clients = CLIENTS.get_or_init(|| StdMutex::new(ClientCache::new()));
    {
        let mut cache = clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = cache.get(&key) {
            return Ok(Some(client));
        }
    }
    let client = build_settings_client_uncached(
        wid,
        no_redirect,
        no_verify,
        via,
        allow_local,
        credentialed,
        None,
    )?;
    let mut cache = clients.lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(key, client.clone(), SETTINGS_CLIENTS_MAX);
    Ok(Some(client))
}

/// Most per-settings clients kept by [`build_settings_client`].
pub(crate) const SETTINGS_CLIENTS_MAX: usize = 32;

pub(crate) fn build_settings_client_uncached(
    wid: &Id,
    no_redirect: bool,
    no_verify: bool,
    via: Via<'_>,
    allow_local: bool,
    credentialed: bool,
    pass: Option<Arc<Pass>>,
) -> Result<reqwest::Client, String> {
    let proxy = via.proxy_url();
    let through = if via.cluster().is_some() {
        "Kubernetes port-forward"
    } else {
        "SSH tunnel"
    };
    // Tunnelled: the target resolves and is dialled at the FAR end — the local
    // guard would only false-block bastion-only hosts (and would refuse the
    // local SOCKS endpoint itself); cloud metadata stays refused per hop
    // (`tunnelled_redirect_policy`). allow_local: the workspace explicitly opted
    // in to private targets — metadata and the daemon's own listener stay
    // refused. Everything else keeps the full connect-time guard.
    let guarded = otto_netguard::Guard::for_fetch(proxy.is_some(), allow_local);
    let base = match guarded {
        otto_netguard::Guard::Strict => otto_netguard::guarded_client_builder(),
        otto_netguard::Guard::AllowLocal => otto_netguard::allow_local_client_builder(),
        otto_netguard::Guard::Tunnelled => reqwest::Client::builder(),
    };
    let base = match pass {
        Some(pass) => base.cookie_provider(pass),
        None => base.cookie_provider(cookie_jar(wid)),
    };
    let mut builder = base
        .user_agent("Otto-ApiClient/1.0")
        .tcp_keepalive(Duration::from_secs(30))
        .pool_max_idle_per_host(8);
    builder = if no_redirect {
        builder.redirect(reqwest::redirect::Policy::none())
    } else if let Some(route) = via.cluster() {
        builder.redirect(cluster_redirect_policy(route.allowed))
    } else if credentialed {
        builder.redirect(credential_redirect_policy(guarded))
    } else {
        // Redirects follow the guard's own policy (bounded, re-checked hops).
        builder.redirect(match guarded {
            otto_netguard::Guard::Strict => otto_netguard::guarded_redirect_policy(),
            otto_netguard::Guard::AllowLocal => otto_netguard::allow_local_redirect_policy(),
            otto_netguard::Guard::Tunnelled => otto_netguard::tunnelled_redirect_policy(),
        })
    };
    if no_verify {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if let Some(url) = proxy {
        // `socks5h://` so the bastion does the DNS — the target host is resolved
        // and dialled from the SSH server's network, not ours.
        let px = reqwest::Proxy::all(url)
            .map_err(|e| format!("Couldn't route through the {through} ({e})"))?;
        builder = builder.proxy(px);
    }
    builder.build().map_err(|e| {
        if proxy.is_some() {
            format!("Couldn't route through the {through} ({e})")
        } else {
            format!("couldn't build the HTTP client for this request's settings ({e})")
        }
    })
}

/// The redirect policy of a credential-carrying request: hops stay on the
/// original host ([`same_site_hop`]); a hop anywhere else STOPS, so the 3xx
/// comes back as the response (the trace says why) instead of carrying an
/// API-key header or a 307/308 body that reqwest would forward as-is.
/// `guarded` keeps that guard's per-hop literal check alongside the hop cap.
pub(crate) fn credential_redirect_policy(
    guarded: otto_netguard::Guard,
) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > otto_netguard::MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let same_site = attempt
            .previous()
            .first()
            .is_some_and(|first| same_site_hop(first, attempt.url()));
        if !same_site || !guarded.hop_allowed(attempt.url()) {
            attempt.stop()
        } else {
            attempt.follow()
        }
    })
}

/// Whether a redirect from `from` to `to` stays on the same site: same host
/// and port, or the same host upgraded from `http` to `https`.
pub(crate) fn same_site_hop(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    let same_host = from
        .host_str()
        .zip(to.host_str())
        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    if !same_host {
        return false;
    }
    let same_origin =
        from.scheme() == to.scheme() && from.port_or_known_default() == to.port_or_known_default();
    let upgrade = from.scheme() == "http"
        && to.scheme() == "https"
        && from.port_or_known_default() == Some(80)
        && to.port_or_known_default() == Some(443);
    same_origin || upgrade
}
