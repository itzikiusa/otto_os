//! Owner-side room lifecycle: open a room (on a live session, or without
//! one), list, end and invite. The handlers authenticate the owner (and check session ownership
//! and the workspace role) before calling in; `owner` is the effective user
//! and `actor` the real user recorded in the audit trail.
use crate::{auth::eligible, authority, ice, RoomsCtx};
use otto_core::{api::*, domain::Session, Error, Result};

/// Open a room on the owner's live local session: create the registry entry,
/// take the manager's room authority (pinned to this process), start the
/// maintenance worker.
pub async fn open(
    ctx: &dyn RoomsCtx,
    session: &Session,
    actor: &str,
    name: &str,
) -> Result<RoomCredential> {
    eligible(session)?;
    let sid = session.id.as_str();
    let owner = session.created_by.as_str();
    let handle = ctx
        .live_handle(sid)
        .filter(|h| !h.has_exited())
        .ok_or_else(|| Error::Conflict("Start the local session before opening a room".into()))?;
    let credentials = ctx
        .rooms()
        .create(sid, owner, name, &session.title, &session.provider)
        .await?;
    if let Err(error) = ctx
        .begin_authority(sid, &credentials.room_id, owner, &credentials.member_id)
        .await
    {
        ctx.rooms().forget(&credentials.room_id).await;
        return Err(error);
    }
    let room = match ctx.rooms().get(&credentials.room_id).await {
        Ok(room) => room,
        Err(error) => {
            ctx.end_authority(sid, &credentials.room_id).await;
            ctx.rooms().forget(&credentials.room_id).await;
            return Err(error);
        }
    };
    let sync_result = {
        let mut room = room.lock().await;
        room.spawn_seq = handle.spawn_seq();
        authority::sync_authority(ctx, &mut room).await
    };
    if let Err(error) = sync_result {
        ctx.end_authority(sid, &credentials.room_id).await;
        ctx.rooms().forget(&credentials.room_id).await;
        return Err(error);
    }
    authority::audit(
        ctx,
        &credentials.room_id,
        Some(actor.into()),
        Some(credentials.member_id.clone()),
        "create",
    )
    .await;
    authority::maintain_erased(ctx.clone_arc(), room);
    Ok(credentials)
}
/// Open a room of people and screens only: no session, so no terminal, no
/// manager authority and nothing of the owner's work is shared by itself. It
/// ends like any other room: by the host, when the host is gone, or after 8 h.
pub async fn open_without_session(
    ctx: &dyn RoomsCtx,
    owner: &str,
    actor: &str,
    name: &str,
) -> Result<RoomCredential> {
    let title = format!("{}’s room", name.trim());
    let credentials = ctx
        .rooms()
        .create_without_session(owner, name, &title)
        .await?;
    let room = ctx.rooms().get(&credentials.room_id).await?;
    authority::audit(
        ctx,
        &credentials.room_id,
        Some(actor.into()),
        Some(credentials.member_id.clone()),
        "create",
    )
    .await;
    authority::maintain_erased(ctx.clone_arc(), room);
    Ok(credentials)
}
/// The owner's live rooms, each as the host sees it.
pub async fn list(ctx: &dyn RoomsCtx, owner: &str) -> Result<Vec<RoomSnapshot>> {
    let mut result = vec![];
    for shared in ctx.rooms().for_owner(owner).await {
        let (session_id, room_id) = {
            let room = shared.lock().await;
            if room.owner != owner || room.live().is_err() {
                continue;
            }
            let Some(session) = room.session.clone() else {
                // No manager authority to ask. A host pruned a moment ago has
                // no view of the room any more, and the room is about to end.
                if let Ok(row) = room.summary_snapshot(&room.host) {
                    result.push(row);
                }
                continue;
            };
            (session, room.id.clone())
        };
        let auth = ctx.authority(&session_id).await;
        let mut room = shared.lock().await;
        if room.owner != owner || room.live().is_err() {
            continue;
        }
        let Some(auth) = auth else {
            return Err(Error::Unauthorized);
        };
        if auth.room_id != room_id {
            return Err(Error::Unauthorized);
        }
        if auth.epoch >= room.grant_epoch {
            room.driver = auth.driver.unwrap_or_else(|| room.host.clone());
            room.grant_epoch = auth.epoch;
        }
        result.push(room.summary_snapshot(&room.host)?);
    }
    Ok(result)
}
pub async fn end(ctx: &dyn RoomsCtx, id: &str, owner: &str) -> Result<()> {
    let shared = ctx.rooms().get(id).await?;
    let mut room = shared.lock().await;
    if room.owner != owner {
        return Err(Error::Forbidden(
            "Only the room owner can end sharing".into(),
        ));
    }
    authority::end_room(ctx, &mut room, "The host ended the room").await;
    let owner = room.owner.clone();
    drop(room);
    authority::audit(ctx, id, Some(owner), None, "end").await;
    Ok(())
}
pub async fn invite(
    ctx: &dyn RoomsCtx,
    id: &str,
    owner: &str,
    actor: &str,
    role: RoomRole,
) -> Result<RoomInvite> {
    let addresses = ice::invite_addresses(ctx).await?;
    let invite = ctx.rooms().invite(id, owner, role).await?;
    let choices: Vec<RoomInviteChoice> = addresses
        .into_iter()
        .map(|address| RoomInviteChoice {
            reach: address.reach,
            url: match (&address.origin, &address.pin) {
                (origin, Some(sha256)) => format!("{origin}/#/room/{id}/{invite}/{sha256}"),
                (origin, None) => format!("{origin}/#/room/{id}/{invite}"),
            },
        })
        .collect();
    let best = choices
        .first()
        .cloned()
        .ok_or_else(|| Error::Internal("no address for this invitation".into()))?;
    authority::audit(ctx, id, Some(actor.into()), None, "invite").await;
    Ok(RoomInvite {
        invite,
        url: best.url,
        reach: best.reach,
        choices,
        expires_at: (chrono::Utc::now() + chrono::Duration::minutes(10)).to_rfc3339(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Authority, BoxFut, RoomAudit, RoomRegistry};
    use otto_core::domain::{SessionKind, SessionStatus};
    use otto_core::secrets::SecretStore;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct NoopSecrets;
    impl SecretStore for NoopSecrets {
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Clone)]
    struct SyncFailCtx {
        rooms: Arc<RoomRegistry>,
        handle: Arc<otto_pty::PtyHandle>,
        ended: Arc<Mutex<Vec<(String, String)>>>,
        secrets: Arc<dyn SecretStore>,
    }

    impl RoomsCtx for SyncFailCtx {
        fn clone_arc(&self) -> Arc<dyn RoomsCtx> {
            Arc::new(self.clone())
        }
        fn rooms(&self) -> &RoomRegistry {
            &self.rooms
        }
        fn data_dir(&self) -> &Path {
            Path::new("/tmp")
        }
        fn base_url(&self) -> &str {
            "http://127.0.0.1:7700"
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
        fn setting<'a>(&'a self, _: &'a str) -> BoxFut<'a, Result<Option<serde_json::Value>>> {
            Box::pin(async { Ok(None) })
        }
        fn put_setting<'a>(
            &'a self,
            _: &'a str,
            _: &'a serde_json::Value,
        ) -> BoxFut<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn audit(&self, _: RoomAudit) -> BoxFut<'_, ()> {
            Box::pin(async {})
        }
        fn live_handle(&self, _: &str) -> Option<Arc<otto_pty::PtyHandle>> {
            Some(self.handle.clone())
        }
        fn begin_authority<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a str,
        ) -> BoxFut<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn authority<'a>(&'a self, _: &'a str) -> BoxFut<'a, Option<Authority>> {
            // Return None so `sync_authority` fails with Unauthorized.
            Box::pin(async { None })
        }
        fn set_driver<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: Option<&'a str>,
        ) -> BoxFut<'a, Result<u64>> {
            Box::pin(async { Ok(1) })
        }
        fn fence_connection<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
        ) -> BoxFut<'a, Result<u64>> {
            Box::pin(async { Ok(1) })
        }
        fn end_authority<'a>(&'a self, session: &'a str, room: &'a str) -> BoxFut<'a, ()> {
            Box::pin(async move {
                self.ended
                    .lock()
                    .unwrap()
                    .push((session.to_string(), room.to_string()));
            })
        }
    }

    #[tokio::test]
    async fn open_cleans_up_authority_and_room_when_sync_authority_fails() {
        let handle = Arc::new(
            otto_pty::PtyHandle::spawn(&otto_pty::CommandSpec {
                program: "/bin/sleep".into(),
                args: vec!["5".into()],
                cwd: None,
                env: vec![],
            })
            .unwrap(),
        );
        let ctx = SyncFailCtx {
            rooms: Arc::default(),
            handle: handle.clone(),
            ended: Arc::default(),
            secrets: Arc::new(NoopSecrets),
        };
        let now = chrono::Utc::now();
        let session = Session {
            id: "sess-1".into(),
            workspace_id: "ws-1".into(),
            kind: SessionKind::Agent,
            provider: "claude".into(),
            title: "Test".into(),
            cwd: "/tmp".into(),
            connection_id: None,
            provider_session_id: None,
            status: SessionStatus::Running,
            created_by: "alice".into(),
            archived: false,
            meta: serde_json::json!({}),
            created_at: now,
            last_active_at: now,
        };

        let err = open(&ctx, &session, "alice", "Alice").await.unwrap_err();
        assert!(matches!(err, Error::Unauthorized), "{err:?}");
        assert!(
            ctx.rooms.all().await.is_empty(),
            "failed open must forget the room from registry"
        );
        let ended = ctx.ended.lock().unwrap();
        assert_eq!(ended.len(), 1, "failed open must call end_authority");
        assert_eq!(ended[0].0, "sess-1");
        let _ = handle.kill();
    }

    #[derive(Clone)]
    struct RaceListCtx {
        rooms: Arc<RoomRegistry>,
        secrets: Arc<dyn SecretStore>,
        ending_session: String,
        ending_room_id: String,
        live_session: String,
        live_room_id: String,
        cues: Arc<Mutex<Vec<(String, &'static str)>>>,
        process: Option<Arc<otto_pty::PtyHandle>>,
    }

    impl RoomsCtx for RaceListCtx {
        fn clone_arc(&self) -> Arc<dyn RoomsCtx> {
            Arc::new(self.clone())
        }
        fn rooms(&self) -> &RoomRegistry {
            &self.rooms
        }
        fn data_dir(&self) -> &Path {
            Path::new("/tmp")
        }
        fn base_url(&self) -> &str {
            "http://127.0.0.1:7700"
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
        fn setting<'a>(&'a self, _: &'a str) -> BoxFut<'a, Result<Option<serde_json::Value>>> {
            Box::pin(async { Ok(None) })
        }
        fn put_setting<'a>(
            &'a self,
            _: &'a str,
            _: &'a serde_json::Value,
        ) -> BoxFut<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn audit(&self, _: RoomAudit) -> BoxFut<'_, ()> {
            Box::pin(async {})
        }
        fn owner_cue(&self) -> crate::OwnerCue {
            let cues = self.cues.clone();
            Arc::new(move |owner, kind| cues.lock().unwrap().push((owner.to_owned(), kind)))
        }
        fn live_handle(&self, _: &str) -> Option<Arc<otto_pty::PtyHandle>> {
            self.process.clone()
        }
        fn begin_authority<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a str,
        ) -> BoxFut<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn authority<'a>(&'a self, session: &'a str) -> BoxFut<'a, Option<Authority>> {
            let session = session.to_string();
            let this = self.clone();
            Box::pin(async move {
                if session == this.ending_session {
                    // Simulate the room ending right between the initial liveness
                    // check and authority lookup.
                    if let Ok(shared) = this.rooms.get(&this.ending_room_id).await {
                        let mut room = shared.lock().await;
                        room.end("Host ended during list");
                    }
                    return None;
                }
                if session == this.live_session {
                    return Some(Authority {
                        room_id: this.live_room_id.clone(),
                        driver: None,
                        epoch: 1,
                    });
                }
                None
            })
        }
        fn set_driver<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: Option<&'a str>,
        ) -> BoxFut<'a, Result<u64>> {
            Box::pin(async { Ok(1) })
        }
        fn fence_connection<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
        ) -> BoxFut<'a, Result<u64>> {
            Box::pin(async { Ok(1) })
        }
        fn end_authority<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFut<'a, ()> {
            Box::pin(async {})
        }
    }

    /// Wait (bounded) until the owner was told `n` times.
    async fn told(cues: &Mutex<Vec<(String, &'static str)>>, n: usize) {
        for _ in 0..60 {
            if cues.lock().unwrap().len() >= n {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("told {:?}, expected {n}", cues.lock().unwrap());
    }

    #[tokio::test]
    async fn the_owner_is_told_when_people_join_and_when_the_room_ends_by_itself() {
        let handle = Arc::new(
            otto_pty::PtyHandle::spawn(&otto_pty::CommandSpec {
                program: "/bin/sleep".into(),
                args: vec!["30".into()],
                cwd: None,
                env: vec![],
            })
            .unwrap(),
        );
        let rooms = Arc::new(RoomRegistry::default());
        let host = rooms
            .create("sess-live", "alice", "Alice", "Live", "claude")
            .await
            .unwrap();
        let id = host.room_id.clone();
        let shared = rooms.get(&id).await.unwrap();
        shared.lock().await.spawn_seq = handle.spawn_seq();
        let cues: Arc<Mutex<Vec<(String, &'static str)>>> = Arc::default();
        let ctx = RaceListCtx {
            rooms: rooms.clone(),
            secrets: Arc::new(NoopSecrets),
            ending_session: String::new(),
            ending_room_id: String::new(),
            live_session: "sess-live".into(),
            live_room_id: id.clone(),
            cues: cues.clone(),
            process: Some(handle.clone()),
        };
        authority::maintain(ctx, shared);
        tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
        assert!(cues.lock().unwrap().is_empty(), "nothing changed yet");

        let invite = rooms.invite(&id, "alice", RoomRole::Viewer).await.unwrap();
        let guest = rooms.join(&id, &invite, "Bob").await.unwrap();
        rooms
            .admit(&id, &host.member_id, &guest.member_id, RoomRole::Viewer)
            .await
            .unwrap();
        told(&cues, 1).await;
        // Chat and presence inside the room are not a change of the lobby.
        tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
        assert_eq!(*cues.lock().unwrap(), [("alice".to_string(), "room")]);

        // The shared process exits: no REST call ends the room.
        let _ = handle.kill();
        told(&cues, 2).await;
        assert!(rooms.get(&id).await.is_err(), "gone before it is announced");
        tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
        assert_eq!(cues.lock().unwrap().len(), 2, "announced once");
    }

    #[tokio::test]
    async fn list_skips_room_that_ends_before_authority_lookup() {
        let rooms = Arc::new(RoomRegistry::default());
        let ending = rooms
            .create("sess-ending", "alice", "Alice", "Ending", "claude")
            .await
            .unwrap();
        let live = rooms
            .create("sess-live", "alice", "Alice", "Live", "claude")
            .await
            .unwrap();
        let ctx = RaceListCtx {
            rooms,
            secrets: Arc::new(NoopSecrets),
            ending_session: "sess-ending".into(),
            ending_room_id: ending.room_id.clone(),
            live_session: "sess-live".into(),
            live_room_id: live.room_id.clone(),
            cues: Default::default(),
            process: None,
        };
        let listed = list(&ctx, "alice").await.expect("list must not fail");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].room_id, live.room_id);
    }
}
