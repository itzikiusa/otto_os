//! Remote work (`/remote-work/*`, otto-remote-work) on the daemon: where it is
//! reached, how loaded this Mac is, and how the person hears of a request.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use otto_core::auth::BoxFuture;
use otto_core::domain::{NoticeAction, NoticeKind, NoticeSeverity};
use otto_core::event::Event;
use otto_remote_work::types::Load;
use otto_remote_work::{Listener, RemoteWork, RemoteWorkCtx};
use otto_sessions::SessionManager;
use otto_state::{DbPool, NewAuditEntry, NewNotice};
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

    fn asked<'a>(&'a self, client: &str) -> BoxFuture<'a, ()> {
        let title = format!("{client} asks to run work on this Mac");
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
                        route: "settings/remote-computers".into(),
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
