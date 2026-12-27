//! `RoomsCtx` for the daemon: settings and audit through the state DB,
//! secrets through the Keychain store, room authority through the session
//! manager.
use crate::ServerCtx;
use otto_core::{event::Event, secrets::SecretStore, Id, Result};
use otto_rooms::{Authority, BoxFut, OwnerCue, RoomAudit, RoomRegistry, RoomsCtx};
use std::{path::Path, sync::Arc};

/// This Mac's Tailscale address while Tailscale is connected. A UDP `connect`
/// to Tailscale's own service address only selects a route: no packet is sent.
/// With Tailscale off the route goes elsewhere, and the address it picks is
/// not one of Tailscale's.
fn tailnet_ip() -> Option<std::net::IpAddr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("100.100.100.100:9").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    otto_core::peer::is_tailnet_ip(ip).then_some(ip)
}

impl RoomsCtx for ServerCtx {
    fn clone_arc(&self) -> Arc<dyn RoomsCtx> {
        Arc::new(self.clone())
    }
    fn rooms(&self) -> &RoomRegistry {
        &self.rooms
    }
    fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn lan_origin(&self) -> Option<String> {
        crate::routes::share::lan_listener_origin(
            crate::transport::network_listener_port(),
            crate::routes::share::primary_lan_ip(),
        )
    }
    fn tailnet_origin(&self) -> Option<String> {
        crate::routes::share::lan_listener_origin(
            crate::transport::network_listener_port(),
            tailnet_ip(),
        )
    }
    fn lan_certificate_sha256(&self) -> Option<String> {
        let pem = std::fs::read_to_string(self.data_dir.join("tls").join("cert.pem")).ok()?;
        otto_rooms::ice::pem_sha256(&pem)
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn setting<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<serde_json::Value>>> {
        Box::pin(async move {
            otto_state::SettingsRepo::new(self.pool.clone())
                .get(key)
                .await
        })
    }
    fn put_setting<'a>(
        &'a self,
        key: &'a str,
        value: &'a serde_json::Value,
    ) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            otto_state::SettingsRepo::new(self.pool.clone())
                .put(key, value)
                .await
        })
    }
    fn audit(&self, entry: RoomAudit) -> BoxFut<'_, ()> {
        Box::pin(async move {
            ServerCtx::audit(
                self,
                otto_state::NewAuditEntry {
                    user_id: entry.user_id,
                    action: entry.action,
                    target: Some(entry.target),
                    detail: entry.detail,
                    ip: None,
                },
            )
            .await;
        })
    }
    fn owner_cue(&self) -> OwnerCue {
        let events = self.events.clone();
        Arc::new(move |owner, kind| {
            let _ = events.send(Event::resource_cue_for(kind, Id::from(owner)));
        })
    }
    fn live_handle(&self, session: &str) -> Option<Arc<otto_pty::PtyHandle>> {
        self.manager.live_handle(&Id::from(session))
    }
    fn begin_authority<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        owner: &'a str,
        host_member: &'a str,
    ) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            self.manager
                .begin_room_authority(&Id::from(session), room, &Id::from(owner), host_member)
                .await
        })
    }
    fn authority<'a>(&'a self, session: &'a str) -> BoxFut<'a, Option<Authority>> {
        Box::pin(async move {
            self.manager
                .room_authority_snapshot(&Id::from(session))
                .await
                .map(|a| Authority {
                    room_id: a.room_id,
                    driver: a.driver,
                    epoch: a.epoch,
                })
        })
    }
    fn set_driver<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        member: Option<&'a str>,
    ) -> BoxFut<'a, Result<u64>> {
        Box::pin(async move {
            self.manager
                .set_room_driver(&Id::from(session), room, member)
                .await
        })
    }
    fn fence_connection<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        member: &'a str,
    ) -> BoxFut<'a, Result<u64>> {
        Box::pin(async move {
            self.manager
                .fence_room_connection(&Id::from(session), room, member)
                .await
        })
    }
    fn end_authority<'a>(&'a self, session: &'a str, room: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.manager
                .end_room_authority(&Id::from(session), room)
                .await;
        })
    }
}
