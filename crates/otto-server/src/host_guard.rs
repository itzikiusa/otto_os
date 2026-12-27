//! `Host`-header allowlist (DNS-rebinding guard) + shared CORS host predicates.
//!
//! Refuses unrecognized DNS names before routing. Accepted: IP literals,
//! `localhost`/`*.localhost`, `otto.local` + this Mac's Bonjour `LocalHostName`
//! (S8-11), `*.ts.net` (pinned if listed in `OTTO_ALLOWED_HOSTS`), the
//! `share_base_url` host, and `OTTO_ALLOWED_HOSTS`. Missing `Host` passes only
//! without `ConnectInfo` (tests / HTTP/1.0).

use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

pub(crate) use otto_sessions::host_util::{
    host_cow, host_of, is_ip_literal, is_loopback_name, parse_host_list, tailscale_name_allowed,
    ClientIpTrust,
};

/// Extra host names from `OTTO_ALLOWED_HOSTS` (lower-cased, trimmed). Read once.
fn configured_hosts() -> &'static [String] {
    static HOSTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    HOSTS.get_or_init(|| parse_host_list(&std::env::var("OTTO_ALLOWED_HOSTS").unwrap_or_default()))
}

static OWN_MDNS_NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// This Mac's own mDNS names (`otto.local` + Bonjour `LocalHostName`). Warmed
/// asynchronously off the boot/request path; never queried for loopback or IPs.
#[allow(clippy::disallowed_methods)] // one-shot ~ms probe, memoized; warmed via spawn_blocking at boot
pub(crate) fn own_mdns_names() -> &'static [String] {
    OWN_MDNS_NAMES.get_or_init(|| {
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut names = vec!["otto.local".to_string()];
        #[cfg(target_os = "macos")]
        if let Ok(out) = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "LocalHostName"])
            .stdin(std::process::Stdio::null())
            .output()
        {
            let name = String::from_utf8_lossy(&out.stdout)
                .trim()
                .to_ascii_lowercase();
            if out.status.success() && !name.is_empty() {
                names.push(format!("{name}.local"));
            }
        }
        names
    })
}

/// Resolve [`own_mdns_names`] on a blocking thread so neither router build nor
/// incoming requests wait on `scutil`.
pub fn warm_own_mdns_names() {
    if OWN_MDNS_NAMES.get().is_none() && tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::spawn_blocking(|| {
            let _ = own_mdns_names();
        });
    }
}

/// [`host_allowed_in`] with this Mac's own mDNS names; loopback, IP literals,
/// Tailscale, `OTTO_ALLOWED_HOSTS`, `otto.local`, and non-`.local` names return
/// without touching `scutil`.
pub(crate) fn host_allowed_with(host: &str, extra: &[String]) -> bool {
    if is_ip_literal(host)
        || is_loopback_name(host)
        || tailscale_name_allowed(host, extra)
        || extra.iter().any(|h| h == host)
    {
        return true;
    }
    if !host.ends_with(".local") {
        return false;
    }
    if host == "otto.local" {
        return true;
    }
    own_mdns_names().iter().any(|h| h == host)
}

pub(crate) fn host_allowed(host: &str) -> bool {
    host_allowed_with(host, configured_hosts())
}

pub(crate) fn tailscale_allowed(host: &str) -> bool {
    tailscale_name_allowed(host, configured_hosts())
}

fn misdirected() -> Response {
    (
        StatusCode::MISDIRECTED_REQUEST,
        axum::Json(otto_core::api::Problem {
            code: "bad_host".into(),
            message: "this daemon does not serve that Host name — set it as the Public link \
                      domain (share_base_url) or list it in OTTO_ALLOWED_HOSTS"
                .into(),
        }),
    )
        .into_response()
}

fn missing_host() -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(otto_core::api::Problem {
            code: "invalid".into(),
            message: "missing Host header or :authority".into(),
        }),
    )
        .into_response()
}

fn missing_required_host(req: &Request) -> bool {
    req.version() >= axum::http::Version::HTTP_11
        && req
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .is_some()
}

/// Extract the request's host/authority from the `Host` header OR the HTTP/2
/// `:authority` pseudo-header (`uri.authority()`).
///
/// Over HTTP/2 (negotiated via ALPN on the TLS network listener and by h2c
/// proxies), clients send `:authority` instead of `Host`, so reading only
/// `header::HOST` bypassed host validation, broke LAN/Tailscale CORS, and
/// misclassified remote peers as `Local`. If BOTH `Host` and `:authority` are
/// present and disagree on their normalized host name, fail closed (`Err(())`).
pub(crate) fn request_host_raw<'a>(
    headers: &'a axum::http::HeaderMap,
    uri: &'a axum::http::Uri,
) -> Result<Option<&'a str>, ()> {
    let hdr = match headers.get(header::HOST) {
        Some(v) => Some(v.to_str().map_err(|_| ())?),
        None => None,
    };
    let auth = uri.authority().map(|a| a.as_str());
    match (hdr, auth) {
        (Some(h), Some(a)) if host_cow(h) != host_cow(a) => Err(()),
        (Some(h), _) => Ok(Some(h)),
        (None, Some(a)) => Ok(Some(a)),
        (None, None) => Ok(None),
    }
}

/// Static-only middleware (no settings lookup) — for routers without a DB.
pub async fn host_guard(req: Request, next: Next) -> Response {
    let raw = match request_host_raw(req.headers(), req.uri()) {
        Ok(v) => v,
        Err(()) => return misdirected(),
    };
    if let Some(v) = raw {
        if !host_allowed(&host_cow(v)) {
            return misdirected();
        }
    } else if missing_required_host(&req) {
        return missing_host();
    }
    next.run(req).await
}

/// When the guard settings were read: the `share_base_url` host and the
/// `trusted_client_ip_header` policy.
type CachedGuardSettings = (std::time::Instant, Option<String>, ClientIpTrust);

/// State for [`host_guard_with_settings`]: the settings DB + a short cache of
/// the `share_base_url` host and client-IP trust policy (only consulted for a
/// DNS-name host, so the loopback hot path never touches the DB).
#[derive(Clone)]
pub struct HostGuardState {
    pool: otto_state::DbPool,
    cache: std::sync::Arc<std::sync::Mutex<Option<CachedGuardSettings>>>,
    /// The public name of the phones' tunnel, while it is on.
    door: otto_phone::tunnel::Door,
}

impl HostGuardState {
    pub fn new(pool: otto_state::DbPool) -> Self {
        warm_own_mdns_names();
        Self {
            pool,
            cache: Default::default(),
            door: Default::default(),
        }
    }

    pub fn with_door(mut self, door: otto_phone::tunnel::Door) -> Self {
        self.door = door;
        self
    }

    /// What a request through the tunnel needs to get in. Read before any
    /// `await`: a borrowed `Request` is not `Send`.
    fn knock(&self, req: &Request) -> Knock {
        use otto_phone::tunnel::{file_ticket, may_enter, Entry};
        self.door.passed(req.uri().query());
        let path = req.uri().path();
        match may_enter(req.method(), path) {
            Entry::Open => Knock::Open,
            Entry::Paired => Knock::Paired(device_token(req.headers())),
            // The phone that was given this ticket is who knocks. A ticket of
            // any other login does not open this door.
            Entry::Ticket => Knock::Paired(
                file_ticket(path)
                    .and_then(otto_browser::pages::ticket_login)
                    .filter(|t| otto_rbac::devices::is_device_token(t)),
            ),
        }
    }

    /// The internet knocks: who is it? `Ok` = let it in.
    async fn through_the_tunnel(&self, knock: Knock) -> Result<(), Response> {
        let token = match knock {
            Knock::Open => return Ok(()),
            Knock::Paired(token) => token,
        };
        let paired = match token {
            Some(token) => otto_rbac::AuthRepo::new(self.pool.clone())
                .authenticate(&token)
                .await
                .is_ok_and(|auth| auth.device_id.is_some()),
            None => false,
        };
        if paired {
            Ok(())
        } else {
            Err((
                StatusCode::UNAUTHORIZED,
                axum::Json(otto_core::api::Problem {
                    code: "paired_phones_only".into(),
                    message: "Through this address only a paired phone can use Otto. Pair it \
                              from Settings > Phone access on your Mac."
                        .into(),
                }),
            )
                .into_response())
        }
    }

    async fn guard_settings(&self) -> (Option<String>, ClientIpTrust) {
        const TTL: std::time::Duration = std::time::Duration::from_secs(15);
        if let Some((at, host, trust)) =
            self.cache.lock().unwrap_or_else(|p| p.into_inner()).clone()
        {
            if at.elapsed() < TTL {
                return (host, trust);
            }
        }
        let repo = otto_state::SettingsRepo::new(self.pool.clone());
        let host = repo
            .get("share_base_url")
            .await
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_string))
            .and_then(|u| reqwest::Url::parse(u.trim()).ok())
            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()));
        let trust = match repo.get("trusted_client_ip_header").await {
            Ok(Some(v)) => ClientIpTrust::parse(Some(v.as_str().unwrap_or(""))),
            Ok(None) => ClientIpTrust::Default,
            // Unreadable settings: trust nothing.
            Err(_) => ClientIpTrust::Off,
        };
        *self.cache.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((std::time::Instant::now(), host.clone(), trust.clone()));
        (host, trust)
    }
}

/// A request from the internet: open to anyone, or only with this phone token.
enum Knock {
    Open,
    Paired(Option<String>),
}

/// A phone's token, from where a client puts it: the bearer header or the
/// WebSocket subprotocol.
fn device_token(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim().to_string())
        .or_else(|| crate::ws_events::token_from_subprotocol(headers))
        .filter(|t| otto_rbac::devices::is_device_token(t))
}

/// Production middleware: the static rules, plus the Public link domain host.
///
/// It also stamps the request with the tunnel-aware
/// [`otto_sessions::share_throttle::ClientIp`] every throttle and audit row keys
/// on (S8-02 / S8-07): behind a tunnel every client reaches us as
/// `127.0.0.1`, so a forwarded-client header is honoured for a loopback peer
/// that named a DNS host — but only the one [`ClientIpTrust`] (the
/// `trusted_client_ip_header` setting) names, decided by the SETTING, not by
/// which allow-list admitted the host (S8-309).
pub async fn host_guard_with_settings(
    axum::extract::State(st): axum::extract::State<HostGuardState>,
    mut req: Request,
    next: Next,
) -> Response {
    let mut trusted_header: Option<String> = None;
    let host = match request_host_raw(req.headers(), req.uri()) {
        Ok(v) => v.map(host_of),
        Err(()) => return misdirected(),
    };
    if let Some(peer) = stamp_cloudflare(&mut req, host.as_deref(), st.door.host().as_deref()) {
        let tunnel = peer.kind == otto_core::peer::PeerKind::Tunnel;
        let knock = tunnel.then(|| st.knock(&req));
        return otto_core::auth::with_request_peer(peer, async {
            if let Some(knock) = knock {
                if let Err(refused) = st.through_the_tunnel(knock).await {
                    return refused;
                }
            }
            next.run(req).await
        })
        .await;
    }
    if let Some(ref name) = host {
        let statically_ok = host_allowed(name);
        let tunnel_candidate = !is_loopback_name(name) && !is_ip_literal(name);
        let (share_host, trust) = if !statically_ok || tunnel_candidate {
            st.guard_settings().await
        } else {
            (None, ClientIpTrust::Off)
        };
        if !statically_ok && share_host.as_deref() != Some(name.as_str()) {
            return misdirected();
        }
        if tunnel_candidate {
            trusted_header = trust
                .header_for(name, share_host.as_deref())
                .map(str::to_string);
        }
    } else if missing_required_host(&req) {
        return missing_host();
    }
    match stamp_client_ip(&mut req, host.as_deref(), trusted_header.as_deref()) {
        Some(peer) => otto_core::auth::with_request_peer(peer, next.run(req)).await,
        None => next.run(req).await,
    }
}

/// The peer of a request `cloudflared` handed over for the phones' tunnel, or
/// under a loopback name (`otto_core::peer::through_cloudflare`): from the
/// internet, never this Mac.
fn stamp_cloudflare(
    req: &mut Request,
    host: Option<&str>,
    tunnel_host: Option<&str>,
) -> Option<otto_core::peer::RequestPeer> {
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip())?;
    let header = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok());
    let classified = otto_core::peer::through_cloudflare(
        peer,
        host,
        req.headers().contains_key("cf-ray"),
        header("cf-connecting-ip"),
        tunnel_host,
    )?;
    req.extensions_mut()
        .insert(otto_sessions::share_throttle::ClientIp {
            ip: classified.ip,
            local: false,
        });
    Some(classified)
}

/// Insert the resolved [`otto_sessions::share_throttle::ClientIp`] and return
/// the classified [`otto_core::peer::RequestPeer`] (tailnet / this Mac / other)
/// the device-token and pairing rules read (`None` when the listener did not
/// wire `ConnectInfo`, e.g. in-process tests).
fn stamp_client_ip(
    req: &mut Request,
    host: Option<&str>,
    trusted_header: Option<&str>,
) -> Option<otto_core::peer::RequestPeer> {
    use otto_sessions::share_throttle::{resolve_client_ip, ClientIp};
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip())?;
    let header = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok());
    let classified = otto_core::peer::classify_peer(
        peer,
        host,
        header("x-forwarded-for"),
        header("tailscale-funnel-request").is_some(),
    );
    let forwarded = trusted_header
        .and_then(|h| req.headers().get(h))
        .and_then(|v| v.to_str().ok());
    let ip = resolve_client_ip(peer, trusted_header.is_some(), forwarded);
    let local = peer.is_loopback() && host.is_some_and(is_loopback_name);
    req.extensions_mut().insert(ClientIp { ip, local });
    Some(classified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_sessions::host_util::host_allowed_in;

    #[test]
    fn host_parsing_strips_port_and_case() {
        assert_eq!(host_of("LocalHost:7700"), "localhost");
        assert_eq!(host_of("[::1]:7700"), "[::1]");
        assert_eq!(host_of("mac.tail1234.ts.net."), "mac.tail1234.ts.net");
        assert_eq!(host_of("192.168.1.5"), "192.168.1.5");
    }

    #[test]
    fn only_our_own_mdns_names_are_trusted() {
        let none: Vec<String> = vec![];
        let own = vec!["otto.local".to_string(), "my-mac.local".to_string()];
        assert!(host_allowed_in("otto.local", &none, &own));
        assert!(host_allowed_in("my-mac.local", &none, &own));
        for bad in ["evil.local", "other-mac.local", "local"] {
            assert!(!host_allowed_in(bad, &none, &own), "{bad}");
        }
        // `otto.local` is always ours, whatever the Bonjour name is.
        assert!(host_allowed_with("otto.local", &none));
        assert!(!host_allowed_with("evil-rebind.local", &none));
    }

    #[test]
    fn rebinding_names_are_refused_ip_literals_and_ours_allowed() {
        let none: Vec<String> = vec![];
        let own = vec!["otto.local".to_string(), "my-mac.local".to_string()];
        for ok in [
            "127.0.0.1",
            "localhost",
            "tauri.localhost",
            "[::1]",
            "192.168.1.20",
            "100.101.102.103",
            "[fd7a:115c:a1e0::1]",
            "otto.local",
            "my-mac.local",
            "my-mac.tail1234.ts.net",
        ] {
            assert!(host_allowed_in(ok, &none, &own), "{ok}");
        }
        for bad in [
            "evil.example",
            "127.0.0.1.nip.io",
            "localhost.evil.example",
            "ts.net.evil",
        ] {
            assert!(!host_allowed_with(bad, &none), "{bad}");
        }
    }

    #[test]
    fn configured_hosts_add_names_and_pin_tailscale() {
        let extra = parse_host_list(" Otto.Example.com , my-mac.tail1234.ts.net ");
        assert!(host_allowed_with("otto.example.com", &extra));
        assert!(host_allowed_with("my-mac.tail1234.ts.net", &extra));
        // Pinned: another tailnet name is no longer trusted.
        assert!(!host_allowed_with("other.tail9999.ts.net", &extra));
    }

    #[test]
    fn client_ip_trust_comes_from_the_setting_not_the_allow_list() {
        let share = Some("otto.example.com");
        // Unset: CF-Connecting-IP only for the share host...
        let d = ClientIpTrust::parse(None);
        assert_eq!(
            d.header_for("otto.example.com", share),
            Some("cf-connecting-ip")
        );
        // ...never for another allowed name (OTTO_ALLOWED_HOSTS / Funnel)...
        assert_eq!(d.header_for("my-mac.tail1.ts.net", share), None);
        // ...and never when the share host itself is a Funnel name.
        assert_eq!(
            d.header_for("my-mac.tail1.ts.net", Some("my-mac.tail1.ts.net")),
            None
        );
        // Explicit off.
        for off in ["", "none", "OFF", "bad header\n"] {
            assert_eq!(
                ClientIpTrust::parse(Some(off)).header_for("otto.example.com", share),
                None,
                "{off:?}"
            );
        }
        // Explicit header: applies to every tunnelled DNS host (S8-309).
        let h = ClientIpTrust::parse(Some("CF-Connecting-IP"));
        assert_eq!(
            h.header_for("other.example.org", share),
            Some("cf-connecting-ip")
        );
    }

    #[tokio::test]
    async fn middleware_rejects_foreign_host_and_passes_ours() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let app = axum::Router::new()
            .fallback(|| async { "ok" })
            .layer(axum::middleware::from_fn(host_guard));
        let req = |host: Option<&str>| {
            let mut b = Request::builder().uri("/meta");
            if let Some(h) = host {
                b = b.header(header::HOST, h);
            }
            b.body(Body::empty()).unwrap()
        };
        let bad = app
            .clone()
            .oneshot(req(Some("evil.example:7700")))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::MISDIRECTED_REQUEST);
        for ok in [Some("127.0.0.1:7700"), Some("localhost:5173"), None] {
            let r = app.clone().oneshot(req(ok)).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK, "{ok:?}");
        }
    }

    #[tokio::test]
    async fn middleware_enforces_http2_authority_and_rejects_host_mismatch() {
        use axum::body::Body;
        use axum::http::{Request, Version};
        use tower::ServiceExt;
        let app = axum::Router::new()
            .fallback(|| async { "ok" })
            .layer(axum::middleware::from_fn(host_guard));

        // HTTP/2 `:authority` with no `Host` header: foreign host MUST be rejected.
        let h2_bad = Request::builder()
            .version(Version::HTTP_2)
            .uri("https://evil.example:7443/api/v1/health")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(h2_bad).await.unwrap().status(),
            StatusCode::MISDIRECTED_REQUEST
        );

        // HTTP/2 `:authority` with an allowed host passes.
        let h2_ok = Request::builder()
            .version(Version::HTTP_2)
            .uri("https://192.168.1.20:7443/api/v1/health")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(h2_ok).await.unwrap().status(),
            StatusCode::OK
        );

        // Disagreement between `Host` and `:authority` MUST fail closed.
        let mismatch = Request::builder()
            .version(Version::HTTP_2)
            .uri("https://evil.example:7443/api/v1/health")
            .header(header::HOST, "localhost:7443")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(mismatch).await.unwrap().status(),
            StatusCode::MISDIRECTED_REQUEST
        );

        // Matching `Host` and `:authority` (case-insensitive) passes.
        let matching = Request::builder()
            .version(Version::HTTP_2)
            .uri("https://LocalHost:7443/api/v1/health")
            .header(header::HOST, "localhost:7443")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(matching).await.unwrap().status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn http2_authority_classifies_loopback_proxy_peer_as_non_local() {
        use axum::body::Body;
        use axum::extract::ConnectInfo;
        use axum::http::{Request, Version};
        use otto_core::peer::PeerKind;
        use otto_sessions::share_throttle::ClientIp;
        use std::net::SocketAddr;
        use tower::ServiceExt;

        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let state = HostGuardState::new(pool.into());

        let app = axum::Router::new()
            .fallback(|req: axum::extract::Request| async move {
                let cip = req.extensions().get::<ClientIp>().cloned().unwrap();
                let peer = otto_core::auth::request_peer().unwrap();
                format!("{}:{:?}", cip.local, peer.kind)
            })
            .layer(axum::middleware::from_fn_with_state(
                state,
                host_guard_with_settings,
            ));

        // Loopback socket + HTTP/2 `:authority` naming a Funnel/ts.net host (no Host header):
        // must NOT be classified as Local.
        let mut req = Request::builder()
            .version(Version::HTTP_2)
            .uri("https://my-mac.tail1234.ts.net/api/v1/auth/login")
            .header("x-forwarded-for", "198.51.100.7")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:44444".parse::<SocketAddr>().unwrap(),
        ));
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 256).await.unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            format!("false:{:?}", PeerKind::Other)
        );

        // HTTP/2 request on a real socket with NEITHER `Host` NOR `:authority`
        // MUST fail closed with 400 Bad Request (never treated as Local).
        let mut h2_missing = Request::builder()
            .version(Version::HTTP_2)
            .uri("/api/v1/auth/login")
            .body(Body::empty())
            .unwrap();
        h2_missing.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:44445".parse::<SocketAddr>().unwrap(),
        ));
        let missing_resp = app.clone().oneshot(h2_missing).await.unwrap();
        assert_eq!(missing_resp.status(), StatusCode::BAD_REQUEST);

        // HTTP/1.0 without Host on loopback still fails closed on Local/PeerKind.
        let mut h10_missing = Request::builder()
            .version(Version::HTTP_10)
            .uri("/api/v1/auth/login")
            .body(Body::empty())
            .unwrap();
        h10_missing.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:44446".parse::<SocketAddr>().unwrap(),
        ));
        let h10_resp = app.oneshot(h10_missing).await.unwrap();
        assert_eq!(h10_resp.status(), StatusCode::OK);
        let h10_body = axum::body::to_bytes(h10_resp.into_body(), 256)
            .await
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&h10_body).unwrap(),
            format!("false:{:?}", PeerKind::Other)
        );
    }
}
