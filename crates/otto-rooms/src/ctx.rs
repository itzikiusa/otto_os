//! What the rooms domain needs from its host. otto-server implements this for
//! the daemon context (`otto-server/src/rooms/ctx.rs`); tests use fakes.
use crate::RoomRegistry;
use otto_core::{secrets::SecretStore, Result};
use std::{future::Future, path::Path, pin::Pin, sync::Arc};

/// Boxed `Send` future for [`RoomsCtx`] async hooks.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The session manager's room authority for one session: which room owns it,
/// who drives the terminal (`None` = the host) and the grant epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authority {
    pub room_id: String,
    pub driver: Option<String>,
    pub epoch: u64,
}

/// Tells a person's own windows that one of their lists changed: the owner's
/// user id and the `resource_changed` kind (`room`, `room_recap`) — never a
/// name, a member or any content.
pub type OwnerCue = Arc<dyn Fn(&str, &'static str) + Send + Sync>;

/// One audit row. Membership/permission decisions only — never chat, SDP,
/// media or credentials.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomAudit {
    pub user_id: Option<String>,
    pub action: String,
    pub target: String,
    pub detail: Option<serde_json::Value>,
}

pub trait RoomsCtx: Send + Sync + 'static {
    /// Clone this context into a type-erased `'static` handle (for spawned tasks).
    fn clone_arc(&self) -> Arc<dyn RoomsCtx>;
    fn rooms(&self) -> &RoomRegistry;
    /// The daemon data directory; recap archives live under `room-recaps/`.
    fn data_dir(&self) -> &Path;
    /// This daemon's loopback base URL: the invite origin when nothing else
    /// reaches this Mac.
    fn base_url(&self) -> &str;
    /// `https://<lan-ip>:<port>` of the TLS network listener when it is
    /// actually serving — the first choice for an invite when no public origin
    /// is set, so a second computer on the same network can reach the room (a
    /// loopback invite only ever points the guest at their OWN daemon).
    fn lan_origin(&self) -> Option<String> {
        None
    }
    /// `https://<tailnet-ip>:<port>` of the same listener while Tailscale is
    /// connected on this Mac: the other choice, which also works when the other
    /// computer is on another network but only inside the same tailnet.
    fn tailnet_origin(&self) -> Option<String> {
        None
    }
    /// Lowercase-hex SHA-256 of the network listener's (self-signed) leaf
    /// certificate. Rides Tailscale and LAN invites so the joining Otto app
    /// can pin it.
    fn lan_certificate_sha256(&self) -> Option<String> {
        None
    }
    /// Keychain-backed secrets (the TURN shared secret).
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    /// A global setting (`room_ice`, `room_public_origin`, `room_recap_engine`).
    fn setting<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<serde_json::Value>>>;
    fn put_setting<'a>(
        &'a self,
        key: &'a str,
        value: &'a serde_json::Value,
    ) -> BoxFut<'a, Result<()>>;
    /// Best-effort audit insert (a failure is logged by the host, not raised).
    fn audit(&self, entry: RoomAudit) -> BoxFut<'_, ()>;
    /// Where the daemon's own changes to a person's rooms and recaps are
    /// announced (a room that ended by itself, a member who joined, a finished
    /// recap). The REST writes are announced by the host's own table.
    fn owner_cue(&self) -> OwnerCue {
        Arc::new(|_, _| {})
    }

    // -- the session manager's room authority ------------------------------
    /// The session's live process, if any.
    fn live_handle(&self, session: &str) -> Option<Arc<otto_pty::PtyHandle>>;
    /// Begin exclusive room authority, pinned to the current process.
    fn begin_authority<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        owner: &'a str,
        host_member: &'a str,
    ) -> BoxFut<'a, Result<()>>;
    fn authority<'a>(&'a self, session: &'a str) -> BoxFut<'a, Option<Authority>>;
    /// Grant (or with `None` reclaim) terminal control; returns the new epoch.
    fn set_driver<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        member: Option<&'a str>,
    ) -> BoxFut<'a, Result<u64>>;
    /// Fence a reconnecting member's old frames; returns the new epoch.
    fn fence_connection<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        member: &'a str,
    ) -> BoxFut<'a, Result<u64>>;
    fn end_authority<'a>(&'a self, session: &'a str, room: &'a str) -> BoxFut<'a, ()>;
}

impl RoomsCtx for Arc<dyn RoomsCtx> {
    fn clone_arc(&self) -> Arc<dyn RoomsCtx> {
        Arc::clone(self)
    }
    fn rooms(&self) -> &RoomRegistry {
        self.as_ref().rooms()
    }
    fn data_dir(&self) -> &Path {
        self.as_ref().data_dir()
    }
    fn base_url(&self) -> &str {
        self.as_ref().base_url()
    }
    fn lan_origin(&self) -> Option<String> {
        self.as_ref().lan_origin()
    }
    fn tailnet_origin(&self) -> Option<String> {
        self.as_ref().tailnet_origin()
    }
    fn lan_certificate_sha256(&self) -> Option<String> {
        self.as_ref().lan_certificate_sha256()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        self.as_ref().secrets()
    }
    fn setting<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<serde_json::Value>>> {
        self.as_ref().setting(key)
    }
    fn put_setting<'a>(
        &'a self,
        key: &'a str,
        value: &'a serde_json::Value,
    ) -> BoxFut<'a, Result<()>> {
        self.as_ref().put_setting(key, value)
    }
    fn audit(&self, entry: RoomAudit) -> BoxFut<'_, ()> {
        self.as_ref().audit(entry)
    }
    fn owner_cue(&self) -> OwnerCue {
        self.as_ref().owner_cue()
    }
    fn live_handle(&self, session: &str) -> Option<Arc<otto_pty::PtyHandle>> {
        self.as_ref().live_handle(session)
    }
    fn begin_authority<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        owner: &'a str,
        host_member: &'a str,
    ) -> BoxFut<'a, Result<()>> {
        self.as_ref()
            .begin_authority(session, room, owner, host_member)
    }
    fn authority<'a>(&'a self, session: &'a str) -> BoxFut<'a, Option<Authority>> {
        self.as_ref().authority(session)
    }
    fn set_driver<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        member: Option<&'a str>,
    ) -> BoxFut<'a, Result<u64>> {
        self.as_ref().set_driver(session, room, member)
    }
    fn fence_connection<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        member: &'a str,
    ) -> BoxFut<'a, Result<u64>> {
        self.as_ref().fence_connection(session, room, member)
    }
    fn end_authority<'a>(&'a self, session: &'a str, room: &'a str) -> BoxFut<'a, ()> {
        self.as_ref().end_authority(session, room)
    }
}
