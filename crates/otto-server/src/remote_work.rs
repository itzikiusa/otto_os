//! Remote work (`/remote-work/*`, otto-remote-work) on the daemon: where it is
//! reached, how loaded this Mac is, and how the person hears of a request.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use otto_core::auth::BoxFuture;
use otto_core::domain::{NoticeAction, NoticeKind, NoticeSeverity};
use otto_core::event::Event;
use otto_remote_work::types::Load;
use otto_remote_work::{Listener, RemoteWork, RemoteWorkCtx};
use otto_sessions::SessionManager;
use otto_state::{AuditRepo, DbPool, NewAuditEntry, NewNotice, SettingsRepo};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::state::{NotificationService, ServerCtx};

/// The pieces the service uses. Not a `ServerCtx`, which owns the service.
pub struct Host {
    pub pool: DbPool,
    pub events: broadcast::Sender<Event>,
    pub manager: Arc<SessionManager>,
    pub ide: Arc<otto_ide::IdeEngine>,
    pub base_url: String,
}

/// The name people know this Mac by (System Settings > General > Sharing).
#[allow(clippy::disallowed_methods)] // one ~ms local read, memoized
fn computer_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Mac".into())
    })
}

fn port_of(base: &str) -> Option<u16> {
    reqwest::Url::parse(base).ok()?.port_or_known_default()
}

/// The setting the daemon reads at its start (ottod: `serve_network_listener`).
const LISTENER: &str = "network_listener";

/// `{enabled, port}` turned on. A port the person chose stays.
fn listener_on(was: Option<Value>) -> Value {
    let port = was
        .as_ref()
        .and_then(|v| v.get("port"))
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .unwrap_or(otto_remote_work::ident::DEFAULT_PORT);
    json!({"enabled": true, "port": port})
}

/// Of `tailscale status --json`: each address of a computer, and whether it is
/// reached without a relay. One that Tailscale does not talk to now has no way
/// yet, so it is not in the list.
fn tailnet_ways(status: &Value) -> HashMap<IpAddr, bool> {
    let peers = status.get("Peer").and_then(Value::as_object);
    let mut ways = HashMap::new();
    for peer in peers.into_iter().flat_map(|p| p.values()) {
        let text = |key: &str| peer.get(key).and_then(Value::as_str).unwrap_or_default();
        let direct = !text("CurAddr").is_empty();
        let active = peer.get("Active").and_then(Value::as_bool) == Some(true);
        if !direct && (!active || text("Relay").is_empty()) {
            continue;
        }
        let ips = peer.get("TailscaleIPs").and_then(Value::as_array);
        for ip in ips.into_iter().flatten().filter_map(Value::as_str) {
            if let Ok(ip) = ip.parse() {
                ways.insert(ip, direct);
            }
        }
    }
    ways
}

/// Of the same answer: the name and the address this Mac has in the tailnet.
/// The listener is IPv4 only.
fn tailnet_self(status: &Value) -> Vec<String> {
    if status.get("BackendState").and_then(Value::as_str) != Some("Running") {
        return Vec::new();
    }
    let me = |key: &str| status.get("Self").and_then(|s| s.get(key));
    let name = me("DNSName")
        .and_then(Value::as_str)
        .map(|n| n.trim_end_matches('.').to_ascii_lowercase());
    let ips = me("TailscaleIPs").and_then(Value::as_array);
    let ip = ips
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|ip| ip.parse::<Ipv4Addr>().is_ok());
    name.filter(|n| !n.is_empty())
        .into_iter()
        .chain(ip.map(str::to_string))
        .collect()
}

/// This Mac's addresses in its local networks now. The certificate's are those of
/// the daemon's start; one that is gone since cannot be bound any more.
fn local_ips() -> Vec<String> {
    let port = crate::transport::network_listener_port();
    let (_, _, at_start) = crate::transport::network_identity(port);
    let at_start = at_start.iter().filter_map(|a| {
        let url = reqwest::Url::parse(a).ok()?;
        url.host_str()?.parse::<IpAddr>().ok()
    });
    let now = crate::routes::share::primary_lan_ip();
    present(now.into_iter().chain(at_start))
}

/// Those of `ips` this Mac has.
fn present(ips: impl Iterator<Item = IpAddr>) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for ip in ips.filter(IpAddr::is_ipv4) {
        let text = ip.to_string();
        if !all.contains(&text) && std::net::UdpSocket::bind((ip, 0)).is_ok() {
            all.push(text);
        }
    }
    all
}

/// Every name and address of this Mac, the farthest-reaching first. Each status
/// answer carries them, so they are looked up beside it, not while it waits.
async fn own_hosts() -> Vec<String> {
    type Known = Option<(Instant, Vec<String>)>;
    static KNOWN: Mutex<Known> = Mutex::new(None);
    const KEEP: Duration = Duration::from_secs(30);
    fn known() -> std::sync::MutexGuard<'static, Known> {
        KNOWN.lock().unwrap_or_else(|e| e.into_inner())
    }
    async fn look() -> Vec<String> {
        // Empty when Tailscale is off or does not answer; the other Mac then
        // keeps the way through it that it knew.
        let mut hosts = ask_tailscale().await.own;
        let here = tokio::task::spawn_blocking(|| {
            let names = crate::host_guard::own_mdns_names().iter();
            // Every Mac with Otto may be `otto.local`.
            let mut here: Vec<String> = names.filter(|n| *n != "otto.local").cloned().collect();
            here.extend(local_ips());
            here
        });
        hosts.extend(here.await.unwrap_or_default());
        *known() = Some((Instant::now(), hosts.clone()));
        hosts
    }
    let now = known().clone();
    match now {
        Some((at, hosts)) => {
            if at.elapsed() >= KEEP {
                // One looks, for all who ask meanwhile.
                *known() = Some((Instant::now(), hosts.clone()));
                tokio::spawn(look());
            }
            hosts
        }
        None => look().await,
    }
}

/// Of the same answer: the other Macs that are online, by name and IPv4 (their
/// listener has no other). Tailscale names a Mac once in the whole tailnet.
fn tailnet_macs(status: &Value) -> Vec<(String, IpAddr)> {
    if status.get("BackendState").and_then(Value::as_str) != Some("Running") {
        return Vec::new();
    }
    let peers = status.get("Peer").and_then(Value::as_object);
    let mut macs: Vec<(String, IpAddr)> = peers
        .into_iter()
        .flat_map(|p| p.values())
        .filter_map(|p| {
            let text = |key: &str| p.get(key).and_then(Value::as_str).unwrap_or_default();
            let online = p.get("Online").and_then(Value::as_bool) == Some(true);
            if !online || !["macos", "darwin"].contains(&text("OS").to_ascii_lowercase().as_str()) {
                return None;
            }
            let label = text("DNSName").split('.').next().unwrap_or_default();
            let name = if label.is_empty() {
                text("HostName")
            } else {
                label
            };
            let ips = p.get("TailscaleIPs").and_then(Value::as_array)?;
            let ip = ips
                .iter()
                .filter_map(Value::as_str)
                .find_map(|ip| ip.parse::<Ipv4Addr>().ok())?;
            Some((name.to_string(), IpAddr::V4(ip)))
        })
        .collect();
    macs.sort();
    macs
}

#[derive(Clone, Default)]
struct Tailnet {
    macs: Vec<(String, IpAddr)>,
    ways: HashMap<IpAddr, bool>,
    own: Vec<String>,
}

/// The list of computers is asked again every few seconds, and for each one of
/// them; Tailscale is asked once for all.
async fn ask_tailscale() -> Tailnet {
    type Known = Option<(Instant, Tailnet)>;
    static KNOWN: Mutex<Known> = Mutex::new(None);
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    const KEEP: Duration = Duration::from_secs(5);
    let _one = ONE.lock().await;
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((_, tailnet)) = known.filter(|(at, _)| at.elapsed() < KEEP) {
        return tailnet;
    }
    let args = vec!["status".to_string(), "--json".to_string()];
    let cli = otto_phone::tailscale::system();
    let said = tokio::time::timeout(Duration::from_secs(3), cli.run(args)).await;
    let tailnet = match said {
        Ok(Ok(out)) if out.success => serde_json::from_str(&out.stdout)
            .map(|v| Tailnet {
                ways: tailnet_ways(&v),
                own: tailnet_self(&v),
                macs: tailnet_macs(&v),
            })
            .unwrap_or_default(),
        _ => Tailnet::default(),
    };
    *KNOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), tailnet.clone()));
    tailnet
}

impl otto_remote_work::Host for Host {
    fn listener(&self) -> Option<Listener> {
        let port = crate::transport::network_listener_port()?;
        let (fingerprint, certificate_pem, addresses) =
            crate::transport::network_identity(Some(port));
        Some(Listener {
            port,
            certificate_pem: certificate_pem?,
            fingerprint: fingerprint?,
            addresses,
        })
    }

    fn own_ports(&self) -> Vec<u16> {
        let mut ports: Vec<u16> = [
            port_of(&self.base_url),
            crate::transport::alt_loopback_base()
                .as_deref()
                .and_then(port_of),
            crate::transport::network_listener_port(),
        ]
        .into_iter()
        .flatten()
        .collect();
        // The usage store has no password, a debugger runs what it is told:
        // where they listen, and where they may listen later.
        ports.extend(otto_netguard::daemon_ports());
        ports.extend(otto_netguard::service_ports());
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    fn computer_name(&self) -> String {
        computer_name().to_string()
    }

    fn own_addresses(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async {
            let Some(port) = crate::transport::network_listener_port() else {
                return Vec::new();
            };
            let hosts = own_hosts().await.into_iter();
            hosts
                .map(|h| format!("https://{h}:{port}"))
                .take(otto_remote_work::ident::MAX_ADDRESSES)
                .collect()
        })
    }

    fn home(&self) -> PathBuf {
        otto_core::secret_paths::home_dir().unwrap_or_default()
    }

    fn load(&self) -> BoxFuture<'_, Load> {
        Box::pin(async move {
            let s = self.manager.machine_status().await;
            Load {
                cores: s.cores as u32,
                load1: s.load1,
                memory_pressure: serde_json::to_value(s.memory_pressure)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string)),
                ram_bytes: s.ram_bytes,
                disk_free_bytes: s.disk_free_bytes,
            }
        })
    }

    fn tool_env(&self) -> BoxFuture<'_, BTreeMap<String, String>> {
        Box::pin(self.ide.toolchains.login_env())
    }

    fn changed(&self) {
        let _ = self
            .events
            .send(Event::resource_cue("remote_work", None, None));
    }

    fn network_on(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            let on = SettingsRepo::new(self.pool.clone()).get(LISTENER).await;
            on.ok()
                .flatten()
                .and_then(|v| v.get("enabled").and_then(Value::as_bool))
                .unwrap_or(false)
        })
    }

    fn turn_network_on(&self, user: &str) -> BoxFuture<'_, otto_core::Result<()>> {
        let user = user.to_string();
        Box::pin(async move {
            let settings = SettingsRepo::new(self.pool.clone());
            let next = listener_on(settings.get(LISTENER).await?);
            settings.put(LISTENER, &next).await?;
            // The same entry as when the person turns it on in Settings.
            otto_remote_work::Host::audit(
                self,
                NewAuditEntry {
                    user_id: Some(user),
                    action: "network_listener.toggle".into(),
                    target: Some("on".into()),
                    detail: Some(next),
                    ip: None,
                },
            )
            .await;
            Ok(())
        })
    }

    fn tailnet_macs(&self) -> BoxFuture<'_, Vec<(String, IpAddr)>> {
        Box::pin(async { ask_tailscale().await.macs })
    }

    fn tailnet_direct(&self, ip: IpAddr) -> BoxFuture<'_, Option<bool>> {
        Box::pin(async move { ask_tailscale().await.ways.get(&ip).copied() })
    }

    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(e) = AuditRepo::new(self.pool.clone()).insert(entry).await {
                tracing::warn!("remote work audit: {e}");
            }
        })
    }

    fn asked<'a>(&'a self, client: &str, control: bool) -> BoxFuture<'a, ()> {
        // What it may do is for the person to choose in the answer.
        let title = format!("{client} asks to use this Mac");
        let route = if control {
            "rooms"
        } else {
            "settings/remote-computers"
        };
        Box::pin(async move {
            let root: Option<String> =
                sqlx::query_scalar("SELECT id FROM users WHERE is_root = 1 LIMIT 1")
                    .fetch_optional(&self.pool)
                    .await
                    .ok()
                    .flatten();
            let Some(root) = root else { return };
            let sent = NotificationService::new(self.pool.clone(), self.events.clone())
                .create(NewNotice {
                    kind: NoticeKind::System,
                    severity: NoticeSeverity::Warn,
                    title,
                    body: "Compare the code on both screens, then allow or refuse it. If you \
                           did not start this, refuse."
                        .into(),
                    source_key: Some("remote-work:asked".into()),
                    action: Some(NoticeAction::OpenRoute {
                        route: route.into(),
                        workspace_id: None,
                    }),
                    user_id: Some(root),
                })
                .await;
            if let Err(e) = sent {
                tracing::warn!("remote work notice: {e}");
            }
        })
    }
}

impl RemoteWorkCtx for ServerCtx {
    fn remote_work(&self) -> &Arc<RemoteWork> {
        &self.remote_work
    }
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
        Box::pin(ServerCtx::audit(self, entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_the_network_on_keeps_the_port() {
        assert_eq!(listener_on(None), json!({"enabled": true, "port": 7701}));
        assert_eq!(
            listener_on(Some(json!({"enabled": false, "port": 9000}))),
            json!({"enabled": true, "port": 9000})
        );
        assert_eq!(
            listener_on(Some(json!({"enabled": false, "port": 0}))),
            json!({"enabled": true, "port": 7701})
        );
    }

    #[test]
    fn tailscale_says_how_a_computer_is_reached() {
        let ways = tailnet_ways(&json!({"Peer": {
            "a": {"TailscaleIPs": ["100.64.0.2", "fd7a:115c:a1e0::2"],
                  "CurAddr": "192.168.1.4:41641", "Relay": "fra", "Active": true},
            "b": {"TailscaleIPs": ["100.64.0.3"], "CurAddr": "", "Relay": "fra", "Active": true},
            "c": {"TailscaleIPs": ["100.64.0.4"], "CurAddr": "", "Relay": "fra", "Active": false},
            "d": {"CurAddr": "x"},
        }}));
        let way = |ip: &str| ways.get(&ip.parse::<IpAddr>().unwrap()).copied();
        assert_eq!(way("100.64.0.2"), Some(true));
        assert_eq!(way("fd7a:115c:a1e0::2"), Some(true));
        assert_eq!(way("100.64.0.3"), Some(false));
        assert_eq!(way("100.64.0.4"), None, "nobody talks to it now");
        assert!(tailnet_ways(&json!({})).is_empty());
    }

    #[test]
    fn tailscale_says_where_this_mac_is() {
        let mut status = json!({"BackendState": "Running", "Self": {
            "DNSName": "Studio.tail1.ts.net.",
            "TailscaleIPs": ["fd7a:115c:a1e0::2", "100.64.0.2"],
        }});
        assert_eq!(tailnet_self(&status), ["studio.tail1.ts.net", "100.64.0.2"]);
        status["Self"]["DNSName"] = json!("");
        assert_eq!(tailnet_self(&status), ["100.64.0.2"]);
        status["BackendState"] = json!("Stopped");
        assert!(
            tailnet_self(&status).is_empty(),
            "nobody reaches it there now"
        );
        assert!(tailnet_self(&json!({})).is_empty());
    }

    #[test]
    fn the_other_macs_in_the_tailnet_are_found() {
        let mut status = json!({"BackendState": "Running", "Peer": {
            "a": {"DNSName": "studio.tail1.ts.net.", "HostName": "Studio", "OS": "macOS",
                  "Online": true, "TailscaleIPs": ["fd7a:115c:a1e0::2", "100.64.0.2"]},
            "b": {"HostName": "Attic", "OS": "macOS", "Online": true,
                  "TailscaleIPs": ["100.64.0.3"]},
            "off": {"HostName": "x", "OS": "macOS", "Online": false, "TailscaleIPs": ["100.64.0.4"]},
            "phone": {"HostName": "x", "OS": "iOS", "Online": true, "TailscaleIPs": ["100.64.0.5"]},
            "no address": {"HostName": "x", "OS": "macOS", "Online": true},
        }});
        let found = tailnet_macs(&status);
        let found: Vec<_> = found
            .iter()
            .map(|(n, ip)| (n.as_str(), ip.to_string()))
            .collect();
        let want = [("Attic", "100.64.0.3"), ("studio", "100.64.0.2")];
        assert_eq!(found, want.map(|(n, ip)| (n, ip.to_string())));
        status["BackendState"] = json!("Stopped");
        assert!(tailnet_macs(&status).is_empty());
    }

    #[test]
    fn only_addresses_this_mac_has_now_are_told() {
        // 192.0.2.0/24 is for documentation: no Mac has one.
        let ips = ["192.0.2.7", "127.0.0.1", "::1", "127.0.0.1"];
        let ips = ips.iter().map(|ip| ip.parse().unwrap());
        assert_eq!(present(ips), ["127.0.0.1"]);
        assert!(local_ips().iter().all(|ip| ip != "127.0.0.1"));
    }
}
