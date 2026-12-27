//! Remote work (`/remote-work/*`, otto-remote-work) on the daemon: where it is
//! reached, how loaded this Mac is, and how the person hears of a request.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::auth::BoxFuture;
use otto_core::domain::{NoticeAction, NoticeKind, NoticeSeverity};
use otto_core::event::Event;
use otto_remote_work::types::Load;
use otto_remote_work::{Listener, RemoteWork, RemoteWorkCtx};
use otto_sessions::SessionManager;
use otto_state::{AuditRepo, DbPool, NewAuditEntry, NewNotice, SettingsRepo};
use serde_json::Value;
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

fn port_of(base: &str) -> Option<u16> {
    reqwest::Url::parse(base).ok()?.port_or_known_default()
}

/// The setting the daemon reads at its start (ottod: `serve_network_listener`).
const LISTENER: &str = "network_listener";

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
    otto_remote_work::ident::present(now.into_iter().chain(at_start))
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
        let mut hosts = otto_phone::tailnet::tailnet().await.own;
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
        otto_remote_work::bonjour::computer_name().to_string()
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
            let next = otto_remote_work::listener_on(settings.get(LISTENER).await?);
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
        Box::pin(async { otto_phone::tailnet::tailnet().await.macs })
    }

    fn tailnet_direct(&self, ip: IpAddr) -> BoxFuture<'_, Option<bool>> {
        Box::pin(async move { otto_phone::tailnet::tailnet().await.ways.get(&ip).copied() })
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
    fn only_addresses_of_the_network_are_told() {
        assert!(local_ips().iter().all(|ip| ip != "127.0.0.1"));
    }
}
