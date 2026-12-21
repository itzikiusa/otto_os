use super::*;
use otto_core::api::*;
#[tokio::test]
async fn invitation_is_single_use_and_pending_projection_is_private() {
    let reg = RoomRegistry::new();
    let host = reg
        .create("s", "owner", "Host", "Secret session", "shell")
        .await
        .unwrap();
    let invite = reg
        .invite(&host.room_id, "owner", RoomRole::Editor)
        .await
        .unwrap();
    let guest = reg.join(&host.room_id, &invite, "Guest").await.unwrap();
    assert!(reg.join(&host.room_id, &invite, "Replay").await.is_err());
    assert_eq!(
        reg.authenticate(&host.room_id, &guest.token).await.unwrap(),
        guest.member_id
    );
    assert!(reg
        .authenticate("different-room", &guest.token)
        .await
        .is_err());
    let pending =
        serde_json::to_value(reg.snapshot(&host.room_id, &guest.member_id).await.unwrap()).unwrap();
    assert_eq!(pending.as_object().unwrap().len(), 3);
    assert_eq!(pending["admission"], "pending");
    assert!(pending.get("session_id").is_none());
}
#[tokio::test]
async fn concurrent_admissions_never_exceed_four_people() {
    let reg = std::sync::Arc::new(RoomRegistry::new());
    let host = reg
        .create("s", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    let mut tasks = vec![];
    let mut guests = vec![];
    for _ in 0..8 {
        let invite = reg
            .invite(&host.room_id, "owner", RoomRole::Viewer)
            .await
            .unwrap();
        let guest = reg.join(&host.room_id, &invite, "Guest").await.unwrap();
        guests.push(guest);
    }
    for guest in guests {
        let (r, h) = (reg.clone(), host.clone());
        tasks.push(tokio::spawn(async move {
            r.admit(&h.room_id, &h.member_id, &guest.member_id, RoomRole::Viewer)
                .await
        }));
    }
    let mut admitted = 0;
    for task in tasks {
        admitted += usize::from(task.await.unwrap().is_ok());
    }
    assert_eq!(admitted, 3);
    let snap = reg.snapshot(&host.room_id, &host.member_id).await.unwrap();
    assert_eq!(
        snap.members
            .unwrap()
            .iter()
            .filter(|m| m.admission == RoomAdmission::Admitted)
            .count(),
        4
    );
}
#[tokio::test]
async fn guest_cannot_admit_or_upgrade_invitation() {
    let reg = RoomRegistry::new();
    let host = reg
        .create("s", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    let invite = reg
        .invite(&host.room_id, "owner", RoomRole::Viewer)
        .await
        .unwrap();
    let guest = reg.join(&host.room_id, &invite, "Guest").await.unwrap();
    assert!(reg
        .admit(
            &host.room_id,
            &guest.member_id,
            &guest.member_id,
            RoomRole::Editor
        )
        .await
        .is_err());
    assert!(reg
        .admit(
            &host.room_id,
            &host.member_id,
            &guest.member_id,
            RoomRole::Editor
        )
        .await
        .is_err());
    assert!(reg
        .invite(&host.room_id, &guest.member_id, RoomRole::Viewer)
        .await
        .is_err());
}
#[test]
fn room_actions_reject_spoofed_identity_and_unknown_commands() {
    assert!(serde_json::from_value::<RoomAction>(
        serde_json::json!({"type":"chat","text":"hello","nonce":"1","member_id":"host"})
    )
    .is_err());
    assert!(serde_json::from_value::<RoomAction>(
        serde_json::json!({"type":"native_input","key":"enter"})
    )
    .is_err());
}

#[tokio::test]
async fn room_limits_and_session_uniqueness_are_enforced() {
    let reg = RoomRegistry::new();
    let host = reg
        .create("s", "owner", "Host", "Session", "shell")
        .await
        .unwrap();
    assert!(reg
        .create("s", "owner", "Other", "Session", "shell")
        .await
        .is_err());
    for _ in 0..8 {
        reg.invite(&host.room_id, "owner", RoomRole::Viewer)
            .await
            .unwrap();
    }
    assert!(reg
        .invite(&host.room_id, "owner", RoomRole::Viewer)
        .await
        .is_err());
    for n in 1..32 {
        reg.create(&format!("s{n}"), "owner", "Host", "Session", "shell")
            .await
            .unwrap();
    }
    assert!(reg
        .create("too-many", "owner", "Host", "Session", "shell")
        .await
        .is_err());
}

async fn admitted_room() -> (RoomRegistry, RoomCredential, RoomCredential) {
    let reg = RoomRegistry::new();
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
    {
        let room = reg.get(&host.room_id).await.unwrap();
        let mut room = room.lock().await;
        room.connect(&host.member_id).unwrap();
        room.connect(&guest.member_id).unwrap();
    }
    (reg, host, guest)
}
#[tokio::test]
async fn chat_is_attributed_bounded_and_retries_deduplicate() {
    let (reg, host, guest) = admitted_room().await;
    let room = reg.get(&host.room_id).await.unwrap();
    let mut room = room.lock().await;
    room.apply(
        &guest.member_id,
        RoomAction::Chat {
            text: "hello".into(),
            nonce: "retry".into(),
        },
    )
    .unwrap();
    room.apply(
        &guest.member_id,
        RoomAction::Chat {
            text: "hello".into(),
            nonce: "retry".into(),
        },
    )
    .unwrap();
    assert_eq!(room.messages.len(), 1);
    assert_eq!(room.messages[0].member_id, guest.member_id);
    assert_eq!(room.messages[0].name, "Guest");
    assert!(room
        .apply(
            &guest.member_id,
            RoomAction::Chat {
                text: "🔥".repeat(1025),
                nonce: "big".into()
            }
        )
        .is_err());
    for n in 0..9 {
        room.apply(
            &guest.member_id,
            RoomAction::Chat {
                text: "x".into(),
                nonce: n.to_string(),
            },
        )
        .unwrap();
    }
    assert!(room
        .apply(
            &guest.member_id,
            RoomAction::Chat {
                text: "x".into(),
                nonce: "too-fast".into()
            }
        )
        .is_err());
}
#[tokio::test]
async fn disconnect_fences_old_generation_and_withdraws_media() {
    let (reg, host, guest) = admitted_room().await;
    let room = reg.get(&host.room_id).await.unwrap();
    let mut room = room.lock().await;
    room.apply(
        &host.member_id,
        RoomAction::GrantControl {
            generation: Some(1),
            member_id: guest.member_id.clone(),
        },
    )
    .unwrap();
    assert!(room.disconnect(&guest.member_id, 1));
    assert_eq!(room.driver, host.member_id);
    let generation = room.connect(&guest.member_id).unwrap();
    assert_eq!(generation, 2);
    assert!(room.connected(&guest.member_id, 1).is_err());
    assert!(!room.disconnect(&guest.member_id, 1));
    assert!(room.members[&guest.member_id].view.connected);
    assert!(!room.members[&guest.member_id].view.presenter_allowed);
}
#[tokio::test]
async fn presenter_permission_and_annotation_revoke_epochs_are_independent() {
    let (reg, host, guest) = admitted_room().await;
    let room = reg.get(&host.room_id).await.unwrap();
    let mut room = room.lock().await;
    assert!(room
        .apply(
            &guest.member_id,
            RoomAction::StartPresent {
                title: "IDE".into(),
                width: 800,
                height: 600
            }
        )
        .is_err());
    room.apply(
        &host.member_id,
        RoomAction::GrantPresent {
            member_id: guest.member_id.clone(),
            allowed: true,
        },
    )
    .unwrap();
    room.apply(
        &guest.member_id,
        RoomAction::StartPresent {
            title: "IDE".into(),
            width: 800,
            height: 600,
        },
    )
    .unwrap();
    assert!(room
        .apply(
            &guest.member_id,
            RoomAction::StartPresent {
                title: "second".into(),
                width: 800,
                height: 600
            }
        )
        .is_err());
    let source = room.presentations[0].clone();
    room.apply(
        &host.member_id,
        RoomAction::RequestAnnotation {
            source_id: source.id.clone(),
        },
    )
    .unwrap();
    room.apply(
        &guest.member_id,
        RoomAction::GrantAnnotation {
            source_id: source.id.clone(),
            member_id: host.member_id.clone(),
            allowed: true,
        },
    )
    .unwrap();
    let old = room
        .grants
        .iter()
        .find(|g| g.member_id == host.member_id)
        .unwrap()
        .epoch;
    room.apply(
        &host.member_id,
        RoomAction::RevokeAnnotation {
            source_id: source.id.clone(),
            member_id: host.member_id.clone(),
            blocked: true,
        },
    )
    .unwrap();
    assert!(room
        .apply(
            &guest.member_id,
            RoomAction::GrantAnnotation {
                source_id: source.id.clone(),
                member_id: host.member_id.clone(),
                allowed: true
            }
        )
        .is_err());
    room.apply(
        &host.member_id,
        RoomAction::RevokeAnnotation {
            source_id: source.id.clone(),
            member_id: host.member_id.clone(),
            blocked: false,
        },
    )
    .unwrap();
    room.apply(
        &guest.member_id,
        RoomAction::GrantAnnotation {
            source_id: source.id.clone(),
            member_id: host.member_id.clone(),
            allowed: true,
        },
    )
    .unwrap();
    assert!(room
        .apply(
            &host.member_id,
            RoomAction::Annotation {
                source_id: source.id.clone(),
                source_generation: 1,
                clear_epoch: 0,
                grant_epoch: old,
                tool: RoomAnnotationTool::Pen,
                points: vec![RoomPoint { x: 0.5, y: 0.5 }]
            }
        )
        .is_err());
    assert_eq!(room.driver, host.member_id);
}

#[tokio::test]
async fn expiry_and_host_disconnect_cannot_restore_media() {
    let (reg, host, guest) = admitted_room().await;
    let shared = reg.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    room.apply(
        &host.member_id,
        RoomAction::GrantPresent {
            member_id: guest.member_id.clone(),
            allowed: true,
        },
    )
    .unwrap();
    room.apply(
        &guest.member_id,
        RoomAction::StartPresent {
            title: "Guest IDE".into(),
            width: 800,
            height: 600,
        },
    )
    .unwrap();
    room.disconnect(&host.member_id, 1);
    assert!(room.presentations.is_empty());
    assert!(room.grants.is_empty());
    assert!(!room.members[&guest.member_id].view.presenter_allowed);
    room.members.get_mut(&guest.member_id).unwrap().disconnected =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(31));
    drop(room);
    assert!(reg.authenticate(&host.room_id, &guest.token).await.is_err());
}
#[tokio::test]
async fn chat_retention_nonce_window_and_annotation_clear_are_bounded() {
    let (reg, host, guest) = admitted_room().await;
    let shared = reg.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    for n in 0..205 {
        let m = room.members.get_mut(&guest.member_id).unwrap();
        m.chat_rate.refill(10.0);
        m.action_rate.refill(80.0);
        room.apply(
            &guest.member_id,
            RoomAction::Chat {
                text: "message".into(),
                nonce: n.to_string(),
            },
        )
        .unwrap();
    }
    assert_eq!(room.messages.len(), 200);
    assert_eq!(room.messages.front().unwrap().seq, 6);
    room.apply(
        &host.member_id,
        RoomAction::StartPresent {
            title: "Host IDE".into(),
            width: 800,
            height: 600,
        },
    )
    .unwrap();
    let source = room.presentations[0].clone();
    let mark = RoomAction::Annotation {
        source_id: source.id.clone(),
        source_generation: 1,
        clear_epoch: 0,
        grant_epoch: 1,
        tool: RoomAnnotationTool::Pen,
        points: vec![RoomPoint { x: 0.5, y: 0.5 }],
    };
    room.apply(&host.member_id, mark.clone()).unwrap();
    room.apply(
        &host.member_id,
        RoomAction::ClearAnnotations {
            source_id: source.id.clone(),
        },
    )
    .unwrap();
    assert!(room.marks.is_empty());
    assert!(room.apply(&host.member_id, mark).is_err());
    let invalid = RoomAction::Annotation {
        source_id: source.id,
        source_generation: 1,
        clear_epoch: 1,
        grant_epoch: 1,
        tool: RoomAnnotationTool::Pen,
        points: vec![RoomPoint { x: 1.1, y: 0.5 }],
    };
    assert!(room.apply(&host.member_id, invalid).is_err());
}

#[tokio::test]
async fn geometry_updates_fence_annotations_without_lifting_host_blocks() {
    let (reg, host, guest) = admitted_room().await;
    let shared = reg.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    room.apply(
        &host.member_id,
        RoomAction::StartPresent {
            title: "Host IDE".into(),
            width: 800,
            height: 600,
        },
    )
    .unwrap();
    let source = room.presentations[0].id.clone();
    room.apply(
        &host.member_id,
        RoomAction::RevokeAnnotation {
            source_id: source.clone(),
            member_id: guest.member_id.clone(),
            blocked: true,
        },
    )
    .unwrap();
    assert!(room
        .apply(
            &guest.member_id,
            RoomAction::UpdatePresent {
                source_id: source.clone(),
                width: 900,
                height: 600
            }
        )
        .is_err());
    room.apply(
        &host.member_id,
        RoomAction::UpdatePresent {
            source_id: source.clone(),
            width: 900,
            height: 600,
        },
    )
    .unwrap();
    assert_eq!(room.presentations[0].generation, 2);
    assert_eq!(room.presentations[0].clear_epoch, 1);
    assert!(
        room.grants
            .iter()
            .find(|g| g.member_id == guest.member_id)
            .unwrap()
            .blocked
    );
    assert!(
        !room
            .grants
            .iter()
            .find(|g| g.member_id == guest.member_id)
            .unwrap()
            .allowed
    );
}

/// backend-correctness-6-05: a guest joining audio while the host's member
/// row is gone (pruned) is refused, not a panic that poisons the room.
#[tokio::test]
async fn audio_join_without_a_host_member_is_refused() {
    let (reg, host, guest) = admitted_room().await;
    let room = reg.get(&host.room_id).await.unwrap();
    let mut room = room.lock().await;
    room.members.remove(&host.member_id);
    let refused = room.apply(
        &guest.member_id,
        RoomAction::Audio {
            joined: true,
            muted: false,
        },
    );
    assert!(refused.is_err(), "{refused:?}");
    assert!(!room.members[&guest.member_id].view.audio_joined);
}
/// A member socket that falls behind the 128-notice channel resyncs from a
/// snapshot instead of being disconnected (a lagging host used to withdraw
/// every share and everyone's audio); only a closed channel ends it.
#[tokio::test]
async fn a_lagged_notice_receiver_resyncs_and_only_close_ends_it() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Notice>(2);
    for _ in 0..5 {
        tx.send(Notice::Event {
            to: None,
            event: RoomEvent::Heartbeat,
        })
        .ok();
    }
    let lagged = rx.recv().await;
    assert!(matches!(
        lagged,
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
    ));
    assert!(matches!(Notice::received(lagged), Some(Notice::State)));
    // The receiver keeps working after the resync.
    assert!(matches!(
        Notice::received(rx.recv().await),
        Some(Notice::Event { .. })
    ));
    drop(tx);
    while rx.try_recv().is_ok() {}
    assert!(Notice::received(rx.recv().await).is_none());
}
/// Room viewers read only the conversation of the room's own lifetime: turns
/// stamped before the room was created are dropped, an unstamped turn follows
/// the decision of the stamped turn before it.
#[test]
fn only_turns_from_the_rooms_lifetime_are_kept() {
    let since = chrono::DateTime::parse_from_rfc3339("2026-11-12T10:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let mut turns = vec![
        ("old", Some("2026-11-12T09:59:59Z")),
        ("old-unstamped", None),
        ("new", Some("2026-11-12T12:00:00+02:00")),
        ("new-unstamped", None),
        ("bad-stamp", Some("yesterday")),
    ];
    assert!(retain_since(&mut turns, since, |t| t.1));
    let kept: Vec<&str> = turns.iter().map(|t| t.0).collect();
    assert_eq!(kept, ["new", "new-unstamped"]);
    let mut fresh = vec![("a", Some("2026-11-12T10:00:00Z"))];
    assert!(!retain_since(&mut fresh, since, |t| t.1), "nothing dropped");
}
#[tokio::test]
async fn a_member_learns_when_the_room_began() {
    let reg = RoomRegistry::new();
    let before = chrono::Utc::now() - chrono::Duration::seconds(1);
    let host = reg
        .create("s", "owner", "Host", "Secret session", "shell")
        .await
        .unwrap();
    let (session, since) = reg
        .member_session_since(&host.room_id, &host.token)
        .await
        .unwrap();
    assert_eq!(session, "s");
    assert!(since >= before && since <= chrono::Utc::now());
}

#[tokio::test]
async fn presentation_actions_do_not_panic_for_missing_members() {
    let (reg, host, guest) = admitted_room().await;
    let shared = reg.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    // Unknown actor requesting presentation must return Forbidden, not panic.
    let err = room
        .presentation_action("non-existent-member", RoomAction::RequestPresent)
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Forbidden(_)), "got {err:?}");

    // Grant guest presenting permission, start a presentation, then remove the
    // guest from the member table before host stops the source.
    room.apply(
        &host.member_id,
        RoomAction::GrantPresent {
            member_id: guest.member_id.clone(),
            allowed: true,
        },
    )
    .unwrap();
    room.apply(
        &guest.member_id,
        RoomAction::StartPresent {
            title: "Guest Screen".into(),
            width: 1280,
            height: 720,
        },
    )
    .unwrap();
    let source_id = room.presentations[0].id.clone();
    room.members.remove(&guest.member_id);
    room.presentation_action(&host.member_id, RoomAction::StopPresent { source_id })
        .unwrap();
    assert!(room.presentations.is_empty());
}

#[tokio::test]
async fn queue_handoff_and_reconnect_keep_the_session_principal_separate() {
    let (reg, host, first) = admitted_room().await;
    let link = reg
        .invite(&host.room_id, "owner", RoomRole::Editor)
        .await
        .unwrap();
    let second = reg.join(&host.room_id, &link, "Second").await.unwrap();
    let shared = reg.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    room.admit(&host.member_id, &second.member_id, RoomRole::Editor)
        .unwrap();
    room.connect(&second.member_id).unwrap();
    for id in [&second.member_id, &first.member_id, &second.member_id] {
        room.apply(id, RoomAction::RequestControl).unwrap();
    }
    let snapshot = room.snapshot(&first.member_id).unwrap();
    assert!(snapshot.invitations.is_none());
    let members = snapshot.members.unwrap();
    assert_eq!(members[0].id, second.member_id);
    assert_eq!(members[1].id, first.member_id);
    let action = RoomAction::TransferHost {
        member_id: second.member_id.clone(),
        generation: 1,
    };
    assert!(room.apply(&first.member_id, action.clone()).is_err());
    room.apply(
        &host.member_id,
        RoomAction::GrantControl {
            member_id: first.member_id.clone(),
            generation: Some(1),
        },
    )
    .unwrap();
    assert_eq!(room.apply(&host.member_id, action).unwrap(), Effect::None);
    assert_eq!(room.driver, first.member_id);
    assert_eq!(
        room.apply(&host.member_id, RoomAction::Leave).unwrap(),
        Effect::None
    );
    assert!(room.disconnect(&first.member_id, 1));
    assert_eq!(room.driver, host.member_id);
    assert_eq!(room.connect(&first.member_id).unwrap(), 2);
    assert!(room
        .apply(
            &second.member_id,
            RoomAction::GrantControl {
                member_id: first.member_id.clone(),
                generation: Some(1)
            }
        )
        .is_err());
    assert_eq!(room.host, second.member_id);
    assert!(!room.ended);
}

#[tokio::test]
async fn revoke_only_unused_links_without_cutting_off_admitted_members() {
    let (reg, host, guest) = admitted_room().await;
    let (id, token) = reg
        .issue_invite(&host.room_id, "owner", RoomRole::Viewer)
        .await
        .unwrap();
    let shared = reg.get(&host.room_id).await.unwrap();
    {
        let mut room = shared.lock().await;
        let links = room.snapshot(&host.member_id).unwrap().invitations.unwrap();
        assert!(links
            .iter()
            .any(|i| i.opened_by.as_ref() == Some(&guest.member_id)));
        assert!(links.iter().any(|i| i.id == id && i.opened_by.is_none()));
        assert!(room
            .apply(
                &guest.member_id,
                RoomAction::RevokeInvite { id: id.clone() }
            )
            .is_err());
        room.apply(&host.member_id, RoomAction::RevokeInvite { id })
            .unwrap();
    }
    assert!(reg.join(&host.room_id, &token, "Late").await.is_err());
    assert!(reg.authenticate(&host.room_id, &guest.token).await.is_ok());
    shared.lock().await.end("Closed");
    assert!(reg.authenticate(&host.room_id, &guest.token).await.is_err());
}

#[tokio::test]
async fn microphone_error_only_applies_to_muted_members_still_in_audio() {
    let (reg, host, guest) = admitted_room().await;
    let room = reg.get(&host.room_id).await.unwrap();
    let mut room = room.lock().await;
    let mic = || RoomAction::MicrophoneError { failed: true };
    let audio = |joined, muted| RoomAction::Audio { joined, muted };
    let id = &guest.member_id;
    room.apply(id, mic()).unwrap();
    assert!(!room.members[id].view.microphone_error);
    room.apply(&host.member_id, audio(true, false)).unwrap();
    room.apply(id, audio(true, true)).unwrap();
    room.apply(id, mic()).unwrap();
    assert!(room.members[id].view.microphone_error);
    room.apply(id, audio(true, false)).unwrap();
    assert!(!room.members[id].view.microphone_error);
    room.apply(id, mic()).unwrap();
    assert!(!room.members[id].view.microphone_error);
    for leave in [id, &host.member_id] {
        room.apply(id, audio(true, true)).unwrap();
        room.apply(id, mic()).unwrap();
        assert!(room.members[id].view.microphone_error);
        room.apply(leave, audio(false, true)).unwrap();
        assert!(!room.members[id].view.microphone_error);
        assert!(!room.members[id].view.audio_joined);
    }
}

#[tokio::test]
async fn only_host_can_freeze_current_generation_and_everyone_sees_the_change() {
    let (reg, host, guest) = admitted_room().await;
    let shared = reg.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    room.apply(
        &host.member_id,
        RoomAction::GrantPresent {
            member_id: guest.member_id.clone(),
            allowed: true,
        },
    )
    .unwrap();
    room.apply(
        &guest.member_id,
        RoomAction::StartPresent {
            title: "Region".into(),
            width: 800,
            height: 600,
        },
    )
    .unwrap();
    let source = room.presentations[0].clone();
    let freeze = |generation, frozen| RoomAction::FreezePresent {
        source_id: source.id.clone(),
        generation,
        frozen,
    };
    assert!(room
        .apply(&guest.member_id, freeze(source.generation, true))
        .is_err());
    assert!(room
        .apply(&host.member_id, freeze(source.generation + 1, true))
        .is_err());
    assert!(!room.presentations[0].frozen_by_host);
    for frozen in [true, false] {
        room.apply(&host.member_id, freeze(source.generation, frozen))
            .unwrap();
        for id in [&host.member_id, &guest.member_id] {
            assert_eq!(
                room.snapshot(id).unwrap().presentations.unwrap()[0].frozen_by_host,
                frozen
            );
        }
    }
}

#[tokio::test]
async fn demotion_and_disconnect_remove_queued_requests_before_reconnect() {
    let (reg, host, guest) = admitted_room().await;
    let shared = reg.get(&host.room_id).await.unwrap();
    let mut room = shared.lock().await;
    let role = |role| RoomAction::Role {
        member_id: guest.member_id.clone(),
        role,
    };
    room.apply(&guest.member_id, RoomAction::RequestControl)
        .unwrap();
    room.apply(&host.member_id, role(RoomRole::Viewer)).unwrap();
    assert!(!room.members[&guest.member_id].view.control_requested);
    assert!(room
        .apply(&guest.member_id, RoomAction::RequestControl)
        .is_err());
    room.apply(&host.member_id, role(RoomRole::Editor)).unwrap();
    room.apply(&guest.member_id, RoomAction::RequestControl)
        .unwrap();
    room.disconnect(&guest.member_id, 1);
    assert!(!room.members[&guest.member_id].view.control_requested);
    room.connect(&guest.member_id).unwrap();
    assert!(!room.members[&guest.member_id].view.control_requested);
}
