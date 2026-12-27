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
    tailnet: Arc<Mutex<Option<String>>>,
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
            tailnet: Arc::default(),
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
    fn tailnet_origin(&self) -> Option<String> {
        self.tailnet.lock().unwrap().clone()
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
async fn invites_use_the_best_address_say_who_it_reaches_and_are_audited() {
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
    assert_eq!(invite.reach, RoomReach::ThisMac);
    assert_eq!(invite.choices.len(), 1);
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
    assert_eq!(invite.reach, RoomReach::Network);
    // Tailscale is a second choice and never replaces the first: a guest on the
    // same network need not be in the tailnet.
    *ctx.tailnet.lock().unwrap() = Some("https://100.101.102.103:7701".into());
    let invite = lifecycle::invite(&ctx, &host.room_id, "owner", "real", RoomRole::Viewer)
        .await
        .unwrap();
    assert_eq!(invite.reach, RoomReach::Network);
    // One invitation, the same pinned certificate, two addresses.
    let link = |address: &str, reach| RoomInviteChoice {
        reach,
        url: format!(
            "https://{address}:7701/#/room/{}/{}/{}",
            host.room_id,
            invite.invite,
            "ab".repeat(32)
        ),
    };
    assert_eq!(
        invite.choices,
        [
            link("192.168.1.20", RoomReach::Network),
            link("100.101.102.103", RoomReach::Tailscale),
        ]
    );
    assert_eq!(invite.url, invite.choices[0].url);
    // Off the local network, or with an exit node that answers for it, the
    // tailnet address is the only one.
    for lan in [None, Some("https://100.101.102.103:7701".to_owned())] {
        *ctx.lan.lock().unwrap() = lan;
        let found = ice::invite_addresses(&ctx).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].reach, RoomReach::Tailscale);
    }
    *ctx.lan.lock().unwrap() = Some("https://192.168.1.20:7701".into());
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
    // A real certificate there: nothing to pin.
    assert!(!invite.url.contains(&"ab".repeat(32)));
    assert_eq!(invite.reach, RoomReach::Public);
    // An address somebody set is the only one offered.
    assert_eq!(invite.choices.len(), 1);
    // Only the room owner may invite; the refusal is not audited.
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
    assert_eq!(audits.len(), 4);
    assert_eq!(audits[0].action, "room.invite");
    assert_eq!(audits[0].user_id.as_deref(), Some("real"));
    assert_eq!(audits[0].target, host.room_id);
}

#[tokio::test]
async fn a_saved_loopback_address_hides_nothing_and_an_empty_one_means_automatic() {
    let ctx = Fake::new();
    *ctx.lan.lock().unwrap() = Some("https://192.168.1.20:7701".into());
    // Older settings pages saved the default loopback address back.
    ctx.put_setting(
        "room_public_origin",
        &serde_json::json!("http://127.0.0.1:7700"),
    )
    .await
    .unwrap();
    assert_eq!(ice::settings(&ctx).await.unwrap().public_origin, "");
    assert_eq!(
        ice::invite_addresses(&ctx).await.unwrap(),
        [ice::InviteAddress {
            origin: "https://192.168.1.20:7701".into(),
            pin: Some("ab".repeat(32)),
            reach: RoomReach::Network,
        }]
    );
    let mut req = RoomSettingsReq {
        public_origin: "https://rooms.example.test".into(),
        stun_urls: vec![],
        turn_urls: vec![],
        relay_only: false,
        turn_secret: None,
    };
    let saved = ice::put_settings(&ctx, req.clone()).await.unwrap();
    assert_eq!(saved.public_origin, "https://rooms.example.test");
    // Clearing the field goes back to the address Otto finds.
    req.public_origin = "  ".into();
    let saved = ice::put_settings(&ctx, req.clone()).await.unwrap();
    assert_eq!(saved.public_origin, "");
    let check = ice::check(&ctx).await.unwrap();
    assert_eq!(
        serde_json::to_value(&check.addresses).unwrap(),
        serde_json::json!([{"origin":"https://192.168.1.20:7701","reach":"network"}])
    );
    assert!(check.ice_servers.is_empty() && !check.relay_configured && !check.relay_only);
    // A path or a sign-in in the address is still refused, and nothing changes.
    req.public_origin = "https://host.test/path".into();
    assert!(ice::put_settings(&ctx, req).await.is_err());
    assert_eq!(ice::settings(&ctx).await.unwrap().public_origin, "");
}

/// The session manager of `Fake` refuses everything here (it knows no session),
/// so a room that asked it for anything would end at once.
#[tokio::test]
async fn a_room_without_a_session_opens_lists_and_ends_without_the_session_manager() {
    let ctx = Fake::new();
    let host = lifecycle::open_without_session(&ctx, "owner", "real", " Maya ")
        .await
        .unwrap();
    // One owner may have two: there is no session that could be shared twice.
    let second = lifecycle::open_without_session(&ctx, "owner", "real", "Maya")
        .await
        .unwrap();
    assert!(lifecycle::open_without_session(&ctx, "owner", "real", "  ")
        .await
        .is_err());
    let shared = ctx.rooms.get(&host.room_id).await.unwrap();
    let generation = {
        let mut room = shared.lock().await;
        authority::connect(&ctx, &mut room, &host.member_id)
            .await
            .expect("no manager to ask")
    };
    let listed = lifecycle::list(&ctx, "owner").await.unwrap();
    assert_eq!(listed.len(), 2);
    let row = listed
        .iter()
        .find(|r| r.room_id == host.room_id)
        .expect("listed");
    assert_eq!(row.session_title.as_deref(), Some("Maya’s room"));
    let row = serde_json::to_value(row).unwrap();
    for absent in ["session_id", "provider", "driver_member_id", "grant_epoch"] {
        assert!(row.get(absent).is_none(), "{absent}");
    }
    assert!(lifecycle::list(&ctx, "other").await.unwrap().is_empty());

    // Two maintenance passes: no live process, and still a live room.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(!shared.lock().await.ended);
    authority::disconnect(&ctx, &shared, &host.member_id, generation).await;
    {
        let room = shared.lock().await;
        assert!(!room.ended, "the host has 30 s to come back");
        assert_eq!(room.driver, room.host);
    }
    // Only its owner ends it; no authority is released, as none was taken.
    assert!(lifecycle::end(&ctx, &host.room_id, "other").await.is_err());
    lifecycle::end(&ctx, &host.room_id, "owner").await.unwrap();
    assert!(shared.lock().await.ended);
    // The other one ends by itself once its host is gone for good.
    let other = ctx.rooms.get(&second.room_id).await.unwrap();
    other
        .lock()
        .await
        .members
        .get_mut(&second.member_id)
        .unwrap()
        .disconnected = Some(Instant::now() - Duration::from_secs(31));
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(other.lock().await.ended);
    assert!(ctx.ended.lock().unwrap().is_empty());
    let audits = ctx.audits.lock().unwrap().clone();
    assert_eq!(audits[0].action, "room.create");
    assert_eq!(audits[0].user_id.as_deref(), Some("real"));
    assert!(audits.iter().any(|a| a.action == "room.end"));
}

/// The other half of the rule: a room WITH a session still ends when its
/// process is not there.
#[tokio::test]
async fn a_room_with_a_session_never_outlives_its_process() {
    let ctx = Fake::new();
    let host = ctx
        .rooms
        .create("s1", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    let shared = ctx.rooms.get(&host.room_id).await.unwrap();
    authority::maintain(ctx.clone(), shared.clone());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(shared.lock().await.ended);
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
