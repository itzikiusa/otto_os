//! The `RoomsCtx` seam, driven through a fake host: invite origins, the
//! authority sync, the audit trail, ICE credentials and the maintenance pass.
use crate::{authority, ice, lifecycle, Authority, BoxFut, RoomAudit, RoomRegistry, RoomsCtx};
use otto_core::{api::*, secrets::SecretStore, Error, Result};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
struct MemSecrets(Mutex<HashMap<String, String>>);
impl SecretStore for MemSecrets {
    fn put(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[derive(Clone)]
struct Fake {
    rooms: Arc<RoomRegistry>,
    dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
    settings: Arc<Mutex<HashMap<String, serde_json::Value>>>,
    audits: Arc<Mutex<Vec<RoomAudit>>>,
    authority: Arc<Mutex<HashMap<String, Authority>>>,
    ended: Arc<Mutex<Vec<(String, String)>>>,
    lan: Arc<Mutex<Option<String>>>,
}
impl Fake {
    fn new() -> Self {
        Self {
            rooms: Arc::default(),
            dir: std::env::temp_dir(),
            secrets: Arc::new(MemSecrets::default()),
            settings: Arc::default(),
            audits: Arc::default(),
            authority: Arc::default(),
            ended: Arc::default(),
            lan: Arc::default(),
        }
    }
    fn actions(&self) -> Vec<String> {
        self.audits
            .lock()
            .unwrap()
            .iter()
            .map(|a| a.action.clone())
            .collect()
    }
}
impl RoomsCtx for Fake {
    fn clone_arc(&self) -> Arc<dyn RoomsCtx> {
        Arc::new(self.clone())
    }
    fn rooms(&self) -> &RoomRegistry {
        &self.rooms
    }
    fn data_dir(&self) -> &Path {
        &self.dir
    }
    fn base_url(&self) -> &str {
        "http://127.0.0.1:7700"
    }
    fn lan_origin(&self) -> Option<String> {
        self.lan.lock().unwrap().clone()
    }
    fn lan_certificate_sha256(&self) -> Option<String> {
        Some("ab".repeat(32))
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn setting<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<serde_json::Value>>> {
        Box::pin(async move { Ok(self.settings.lock().unwrap().get(key).cloned()) })
    }
    fn put_setting<'a>(
        &'a self,
        key: &'a str,
        value: &'a serde_json::Value,
    ) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            self.settings
                .lock()
                .unwrap()
                .insert(key.into(), value.clone());
            Ok(())
        })
    }
    fn audit(&self, entry: RoomAudit) -> BoxFut<'_, ()> {
        Box::pin(async move {
            self.audits.lock().unwrap().push(entry);
        })
    }
    fn live_handle(&self, _session: &str) -> Option<Arc<otto_pty::PtyHandle>> {
        None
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
        Box::pin(async move { self.authority.lock().unwrap().get(session).cloned() })
    }
    fn set_driver<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        member: Option<&'a str>,
    ) -> BoxFut<'a, Result<u64>> {
        Box::pin(async move {
            let mut map = self.authority.lock().unwrap();
            let a = map.get_mut(session).ok_or(Error::Unauthorized)?;
            if a.room_id != room {
                return Err(Error::Unauthorized);
            }
            a.driver = member.map(str::to_owned);
            a.epoch += 1;
            Ok(a.epoch)
        })
    }
    fn fence_connection<'a>(
        &'a self,
        session: &'a str,
        room: &'a str,
        _: &'a str,
    ) -> BoxFut<'a, Result<u64>> {
        self.set_driver(session, room, None)
    }
    fn end_authority<'a>(&'a self, session: &'a str, room: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.ended
                .lock()
                .unwrap()
                .push((session.into(), room.into()));
        })
    }
}

#[tokio::test]
async fn invites_use_the_public_origin_else_the_lan_listener_else_the_daemon_and_are_audited() {
    let ctx = Fake::new();
    let host = ctx
        .rooms
        .create("s1", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    let invite = lifecycle::invite(&ctx, &host.room_id, "owner", "real", RoomRole::Viewer)
        .await
        .unwrap();
    assert!(invite
        .url
        .starts_with(&format!("http://127.0.0.1:7700/#/room/{}/", host.room_id)));
    // A serving LAN listener beats loopback: another computer can reach it.
    *ctx.lan.lock().unwrap() = Some("https://192.168.1.20:7701".into());
    let invite = lifecycle::invite(&ctx, &host.room_id, "owner", "real", RoomRole::Viewer)
        .await
        .unwrap();
    // …and pins its self-signed certificate for the joining app.
    assert!(invite.url.ends_with(&format!("/{}", "ab".repeat(32))));
    assert!(invite.url.starts_with(&format!(
        "https://192.168.1.20:7701/#/room/{}/",
        host.room_id
    )));
    ctx.put_setting(
        "room_public_origin",
        &serde_json::json!("https://rooms.example.test/"),
    )
    .await
    .unwrap();
    let invite = lifecycle::invite(&ctx, &host.room_id, "owner", "real", RoomRole::Editor)
        .await
        .unwrap();
    assert!(invite.url.starts_with("https://rooms.example.test/#/room/"));
    // Only the session owner may invite; the refusal is not audited.
    assert!(lifecycle::invite(
        &ctx,
        &host.room_id,
        "intruder",
        "intruder",
        RoomRole::Viewer
    )
    .await
    .is_err());
    let audits = ctx.audits.lock().unwrap().clone();
    assert_eq!(audits.len(), 3);
    assert_eq!(audits[0].action, "room.invite");
    assert_eq!(audits[0].user_id.as_deref(), Some("real"));
    assert_eq!(audits[0].target, host.room_id);
}

#[tokio::test]
async fn authority_sync_follows_the_manager_and_refuses_another_room() {
    let ctx = Fake::new();
    let host = ctx
        .rooms
        .create("s1", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    let shared = ctx.rooms.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    // No authority, or authority held by another room: refused.
    assert!(authority::sync_authority(&ctx, &mut room).await.is_err());
    ctx.authority.lock().unwrap().insert(
        "s1".into(),
        Authority {
            room_id: "other".into(),
            driver: None,
            epoch: 1,
        },
    );
    assert!(authority::sync_authority(&ctx, &mut room).await.is_err());
    ctx.authority.lock().unwrap().insert(
        "s1".into(),
        Authority {
            room_id: host.room_id.clone(),
            driver: Some("guest".into()),
            epoch: 7,
        },
    );
    authority::sync_authority(&ctx, &mut room).await.unwrap();
    assert_eq!((room.driver.as_str(), room.grant_epoch), ("guest", 7));
    // A driver effect goes through the manager, then resyncs (None = host).
    authority::effect(&ctx, &mut room, crate::Effect::Driver(None))
        .await
        .unwrap();
    assert_eq!(
        (room.driver.clone(), room.grant_epoch),
        (host.member_id.clone(), 8)
    );
    // End releases the manager's authority, ends the room and audits it.
    authority::effect(&ctx, &mut room, crate::Effect::End)
        .await
        .unwrap();
    assert!(room.ended);
    assert_eq!(
        *ctx.ended.lock().unwrap(),
        vec![("s1".to_string(), host.room_id.clone())]
    );
    assert_eq!(ctx.actions(), vec!["room.closed"]);
}

#[tokio::test]
async fn ice_configuration_signs_turn_only_with_a_secret() {
    let ctx = Fake::new();
    let req = RoomSettingsReq {
        public_origin: "https://rooms.example.test".into(),
        stun_urls: vec!["stun:relay.example.test:3478".into()],
        turn_urls: vec!["turn:relay.example.test:3478".into()],
        relay_only: true,
        turn_secret: None,
    };
    let saved = ice::put_settings(&ctx, req.clone()).await.unwrap();
    assert!(!saved.turn_secret_configured);
    let RoomEvent::Ice {
        ice_servers,
        relay_configured,
        relay_only,
        ..
    } = ice::configuration(&ctx, "member-1").await.unwrap()
    else {
        panic!("expected an ICE answer")
    };
    assert_eq!(ice_servers.len(), 1, "no TURN without a secret");
    assert!(!relay_configured && relay_only);
    let saved = ice::put_settings(
        &ctx,
        RoomSettingsReq {
            turn_secret: Some("fixture-turn-secret".into()),
            ..req
        },
    )
    .await
    .unwrap();
    assert!(saved.turn_secret_configured);
    // The secret itself stays in the secret store, never in settings.
    let stored = ctx.settings.lock().unwrap()["room_ice"].to_string();
    assert!(!stored.contains("fixture-turn-secret"));
    let RoomEvent::Ice {
        ice_servers,
        relay_configured,
        ..
    } = ice::configuration(&ctx, "member-1").await.unwrap()
    else {
        panic!("expected an ICE answer")
    };
    assert!(relay_configured);
    let turn = &ice_servers[1];
    assert!(turn
        .username
        .as_deref()
        .is_some_and(|u| u.ends_with(":member-1")));
    assert!(turn
        .credential
        .as_deref()
        .is_some_and(|c| !c.is_empty() && c != "fixture-turn-secret"));
}

#[tokio::test]
async fn maintenance_sweep_times_out_members_and_settles_unconfirmed_audio() {
    let ctx = Fake::new();
    let host = ctx
        .rooms
        .create("s1", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    let shared = ctx.rooms.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    room.connect(&host.member_id).unwrap();
    assert_eq!(
        room.sweep(Instant::now()),
        (false, false),
        "fresh heartbeat"
    );
    // A silent socket is disconnected and the host reclaims the driver.
    room.members.get_mut(&host.member_id).unwrap().heartbeat =
        Instant::now() - Duration::from_secs(11);
    assert_eq!(room.sweep(Instant::now()), (true, true));
    assert!(!room.members[&host.member_id].view.connected);
    // Unconfirmed audio with someone joined: everyone is muted, epoch bumps.
    room.members
        .get_mut(&host.member_id)
        .unwrap()
        .view
        .audio_joined = true;
    room.audio_pending_since = Some(Instant::now() - Duration::from_secs(4));
    let epoch = room.audio_epoch;
    assert!(room.settle_audio());
    assert_eq!(room.audio_epoch, epoch + 1);
    assert!(!room.members[&host.member_id].view.audio_joined);
    // Nobody joined: the pending epoch is simply enforced.
    room.audio_pending_since = Some(Instant::now() - Duration::from_secs(4));
    assert!(!room.settle_audio());
    assert_eq!(room.audio_enforced_epoch, room.audio_epoch);
    // Not yet due: nothing happens.
    room.audio_pending_since = Some(Instant::now());
    assert!(!room.settle_audio());
}

#[tokio::test]
async fn partition_and_regrant_reject_every_prior_http_driver_epoch() {
    let ctx = Fake::new();
    let reg = &ctx.rooms;
    let host = reg
        .create("s", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    let invite = reg
        .invite(&host.room_id, "owner", RoomRole::Editor)
        .await
        .unwrap();
    let guest = reg.join(&host.room_id, &invite, "Guest").await.unwrap();
    reg.admit(
        &host.room_id,
        &host.member_id,
        &guest.member_id,
        RoomRole::Editor,
    )
    .await
    .unwrap();
    let shared = reg.get(&host.room_id).await.unwrap();
    ctx.authority.lock().unwrap().insert(
        "s".into(),
        Authority {
            room_id: host.room_id.clone(),
            driver: None,
            epoch: 1,
        },
    );
    let grant = |generation| RoomAction::GrantControl {
        member_id: guest.member_id.clone(),
        generation: Some(generation),
    };
    let old = {
        let mut room = shared.lock().await;
        authority::connect(&ctx, &mut room, &host.member_id)
            .await
            .unwrap();
        authority::connect(&ctx, &mut room, &guest.member_id)
            .await
            .unwrap();
        let effect = room.apply(&host.member_id, grant(1)).unwrap();
        authority::effect(&ctx, &mut room, effect).await.unwrap();
        room.grant_epoch
    };
    assert!(reg
        .driver_session(&host.room_id, &guest.token, old)
        .await
        .is_ok());
    authority::disconnect(&ctx, &shared, &guest.member_id, 1).await;
    assert!(reg
        .driver_session(&host.room_id, &guest.token, old)
        .await
        .is_err());
    let new = {
        let mut room = shared.lock().await;
        assert_eq!(room.driver, host.member_id);
        authority::connect(&ctx, &mut room, &guest.member_id)
            .await
            .unwrap();
        let effect = room.apply(&host.member_id, grant(2)).unwrap();
        authority::effect(&ctx, &mut room, effect).await.unwrap();
        room.grant_epoch
    };
    assert!(new > old);
    for epoch in 0..new {
        assert!(reg
            .driver_session(&host.room_id, &guest.token, epoch)
            .await
            .is_err());
    }
    assert!(reg
        .driver_session(&host.room_id, &guest.token, new)
        .await
        .is_ok());
}

#[tokio::test]
async fn transcript_only_keeps_the_cursor_across_a_page_of_excluded_events() {
    use crate::recap::{archive, service, store};
    let dir = tempfile::tempdir().unwrap();
    let ctx = Fake {
        dir: dir.path().to_path_buf(),
        ..Fake::new()
    };
    let id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let archive = store(&ctx)
        .await
        .unwrap()
        .create(RecapMetadata {
            id: id.clone(),
            owner_id: "owner".into(),
            room_id: "fixture-a".into(),
            session_id: "session".into(),
            session_title: "Shared terminal".into(),
            created_at: now.clone(),
            updated_at: now.clone(),
            status: RecapState::Capturing,
            capture_epoch: 1,
            bytes_used: 0,
            quota_bytes: archive::QUOTA,
            last_seq: 0,
            speech_available: true,
            speech_error: None,
            summary_status: RecapSummaryStatus::Idle,
            summary_error: None,
            summary_through_seq: None,
        })
        .unwrap();
    for payload in [
        RecapEventData::Terminal {
            data_base64: "e".repeat(16384),
        },
        RecapEventData::Screen {
            source_id: "screen".into(),
            source_generation: 1,
            title: "Excluded".into(),
            image_id: "image".into(),
            offset_ms: 0,
            text: "Excluded".into(),
        },
        RecapEventData::Chat {
            message: RoomMessage {
                seq: 1,
                member_id: "editor".into(),
                name: "Jae".into(),
                text: "Ready".into(),
                nonce: "n".into(),
                created_at: now,
            },
        },
        RecapEventData::Speech {
            member_id: "owner".into(),
            member_name: "Lee".into(),
            sequence: 1,
            offset_ms: 100,
            segments: vec![RecapSpeechSegment {
                start_ms: 0,
                end_ms: 100,
                text: "Continue".into(),
            }],
        },
        RecapEventData::Gap {
            kind: "audio".into(),
            member_id: None,
            source_id: None,
            reason: "Reconnecting".into(),
        },
    ] {
        archive.append(1, payload).unwrap();
    }
    archive
        .transition(&RecapCapture {
            id: id.clone(),
            state: RecapState::Stopped,
            epoch: 2,
            speech_only: false,
            pending_jobs: 0,
            consented_member_ids: vec![],
            reason: None,
            started_at: None,
        })
        .unwrap();
    archive
        .draft(
            &RecapDraft {
                overview: "Excluded draft".into(),
                decisions: vec![],
                actions: vec![],
                open_questions: vec![],
                coverage: vec![],
                source_event_ids: vec![3, 4],
            },
            &mut archive.state.lock().unwrap(),
        )
        .unwrap();
    let page = |after| service::Page {
        after,
        limit: 2,
        transcript_only: true,
    };
    assert!(service::detail(&ctx, "editor", &id, page(0)).await.is_err());
    let first = service::detail(&ctx, "owner", &id, page(0)).await.unwrap();
    assert_eq!(first.metadata.status, RecapState::Stopped);
    assert!(first.events.is_empty() && first.draft.is_none());
    assert_eq!(first.next_cursor, Some(2));
    let second = service::detail(&ctx, "owner", &id, page(first.next_cursor.unwrap()))
        .await
        .unwrap();
    assert_eq!(second.events.len(), 2);
    assert!(matches!(
        second.events[0].payload,
        RecapEventData::Chat { .. }
    ));
    assert!(matches!(
        second.events[1].payload,
        RecapEventData::Speech { .. }
    ));
    let last = service::detail(&ctx, "owner", &id, page(second.next_cursor.unwrap()))
        .await
        .unwrap();
    assert!(matches!(last.events[0].payload, RecapEventData::Gap { .. }));
    assert!(matches!(
        last.events[1].payload,
        RecapEventData::Capture { .. }
    ));
    assert_eq!(last.next_cursor, None);
    let original = service::detail(
        &ctx,
        "owner",
        &id,
        service::Page {
            transcript_only: false,
            ..page(0)
        },
    )
    .await
    .unwrap();
    assert_eq!(original.events.len(), 2);
    assert!(original.draft.is_some());
    assert!(
        serde_json::to_vec(&first).unwrap().len()
            < serde_json::to_vec(&original).unwrap().len() / 4
    );
}
