//! Real HTTP, membership WebSocket and PTY boundary integration, isolated data.
use axum::Router;
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use otto_server::ServerCtx;
use otto_state::DbPool;
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::path::PathBuf;
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message},
    MaybeTlsStream, WebSocketStream,
};
type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
async fn mem_pool() -> DbPool {
    let opts = SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("connect in-memory sqlite");
    otto_state::migrator()
        .run(&pool)
        .await
        .expect("run migrations");
    pool.into()
}

async fn test_ctx(pool: &DbPool, data_dir: PathBuf) -> ServerCtx {
    ServerCtx::for_tests(pool, data_dir).await
}

async fn connect(
    origin: &str,
    path: &str,
    token: &str,
) -> std::result::Result<Socket, Box<tokio_tungstenite::tungstenite::Error>> {
    let mut request = format!("{}{path}", origin.replacen("http:", "ws:", 1))
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "sec-websocket-protocol",
        format!("otto-room, {token}").parse().unwrap(),
    );
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(socket, _)| socket)
        .map_err(Box::new)
}
async fn send(socket: &mut Socket, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}
async fn event(socket: &mut Socket) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(data) => socket.send(Message::Pong(data)).await.unwrap(),
                _ => {}
            }
        }
    })
    .await
    .expect("room event deadline")
}
async fn until(socket: &mut Socket, predicate: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..40 {
        let value = event(socket).await;
        if predicate(&value) {
            return value;
        }
    }
    panic!("expected event not received")
}
#[tokio::test]
async fn room_http_auth_admission_driver_and_terminal_process_are_isolated() {
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let users = otto_state::UsersRepo::new(pool.clone());
    let owner = users.create("owner", "unused", "Host", true).await.unwrap();
    let other = users
        .create("other", "unused", "Other", true)
        .await
        .unwrap();
    let auth = otto_rbac::AuthRepo::new(pool.clone());
    let owner_token = auth.issue(&owner.id).await.unwrap();
    let other_token = auth.issue(&other.id).await.unwrap();
    let mcp_token = auth.issue_mcp_token(&owner.id, None).await.unwrap();
    let workspace = ctx
        .workspaces
        .create("Room test", tmp.path().to_str().unwrap(), &owner.id)
        .await
        .unwrap();
    let session = ctx
        .manager
        .create(
            &workspace,
            &owner.id,
            otto_core::api::CreateSessionReq {
                kind: otto_core::domain::SessionKind::Agent,
                provider: Some("shell".into()),
                title: Some("Isolated room test".into()),
                cwd: None,
                connection_id: None,
                meta: None,
                model: None,
            },
            Some(otto_pty::CommandSpec {
                program: "/bin/cat".into(),
                args: vec![],
                cwd: Some(tmp.path().to_string_lossy().into()),
                env: vec![],
            }),
        )
        .await
        .unwrap();
    let app: Router = otto_server::build_router(ctx.clone(), vec![], vec![]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let settings:Value=client.put(format!("{origin}/api/v1/room-settings")).bearer_auth(&owner_token).json(&json!({"public_origin":"https://rooms.example.test","stun_urls":["stun:relay.example.test:3478"],"turn_urls":["turn:relay.example.test:3478"],"relay_only":true,"turn_secret":"fixture-shared-secret"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(settings["turn_secret_configured"], true);
    assert!(settings.get("turn_secret").is_none());
    let persisted = otto_state::SettingsRepo::new(pool.clone())
        .get("room_ice")
        .await
        .unwrap()
        .unwrap()
        .to_string();
    assert!(!persisted.contains("fixture-shared-secret"));
    let create = format!("{origin}/api/v1/sessions/{}/room", session.id);
    assert_eq!(
        client
            .post(&create)
            .json(&json!({"name":"Host"}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let share_token = auth
        .issue_share_token(
            &owner.id,
            &session.id,
            otto_core::domain::WorkspaceRole::Editor,
            600,
            None,
        )
        .await
        .unwrap()
        .0;
    let managed_token = auth
        .issue_session_api_token(&owner.id, &session.id)
        .await
        .unwrap()
        .0;
    let impersonation = auth
        .issue_impersonation_token(&other.id, &owner.id, chrono::Duration::minutes(5))
        .await
        .unwrap();
    for token in [
        &other_token,
        &mcp_token,
        &share_token,
        &managed_token,
        &impersonation,
    ] {
        assert_eq!(
            client
                .post(&create)
                .bearer_auth(token)
                .json(&json!({"name":"Host"}))
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    let response = client
        .post(&create)
        .bearer_auth(&owner_token)
        .json(&json!({"name":"Host"}))
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
    // Create above response was consumed only on failure by the assertion.
    let host: otto_core::api::RoomCredential = response.json().await.unwrap();
    let room_path = format!("/ws/rooms/{}", host.room_id);
    let term_path = format!("{room_path}/terminal");
    assert_eq!(
        client
            .get(format!("{origin}/api/v1/workspaces"))
            .bearer_auth(&host.token)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert!(connect(&origin, &room_path, &owner_token).await.is_err());
    assert!(
        connect(&origin, &format!("{room_path}?token=x"), &host.token)
            .await
            .is_err()
    );
    let invite: Value = client
        .post(format!("{origin}/api/v1/rooms/{}/invites", host.room_id))
        .bearer_auth(&owner_token)
        .json(&json!({"role":"viewer"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(invite["url"].as_str().unwrap().ends_with(&format!(
        "/#/room/{}/{}",
        host.room_id,
        invite["invite"].as_str().unwrap()
    )));
    let join = json!({"room_id":host.room_id,"invite":invite["invite"],"name":"Guest"});
    let guest: otto_core::api::RoomCredential = client
        .post(format!("{origin}/api/v1/room-join"))
        .json(&join)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        client
            .post(format!("{origin}/api/v1/room-join"))
            .json(&join)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let mut guest_ws = connect(&origin, &room_path, &guest.token).await.unwrap();
    let pending = until(&mut guest_ws, |v| v["type"] == "snapshot").await;
    assert_eq!(pending["room"].as_object().unwrap().len(), 3);
    assert!(connect(&origin, &term_path, &guest.token).await.is_err());
    let mut host_ws = connect(&origin, &room_path, &host.token).await.unwrap();
    until(&mut host_ws, |v| v["type"] == "snapshot").await;
    send(
        &mut host_ws,
        json!({"type":"admit","member_id":guest.member_id,"role":"viewer"}),
    )
    .await;
    let admitted = until(&mut guest_ws, |v| {
        v["type"] == "snapshot" && v["room"]["admission"] == "admitted"
    })
    .await;
    send(&mut guest_ws, json!({"type":"request_ice"})).await;
    let ice = until(&mut guest_ws, |v| v["type"] == "ice").await;
    assert_eq!(ice["relay_configured"], true);
    assert_eq!(ice["relay_only"], true);
    assert_ne!(ice["ice_servers"][1]["credential"], "fixture-shared-secret");
    assert!(ice["ice_servers"][1]["username"]
        .as_str()
        .unwrap()
        .ends_with(&guest.member_id));
    let mut terminal = connect(&origin, &term_path, &guest.token).await.unwrap();
    until(&mut terminal, |v| v["type"] == "scrollback").await;
    // A viewer may pause its own output without acquiring terminal control.
    let authority = ctx
        .manager
        .room_authority_snapshot(&session.id)
        .await
        .unwrap();
    send(&mut terminal, json!({"type":"pause"})).await;
    // The ordered snapshot response proves the pause was handled first.
    send(&mut terminal, json!({"type":"snapshot"})).await;
    let ack = until(&mut terminal, |v| {
        v["type"] == "scrollback" || v["type"] == "error"
    })
    .await;
    assert_eq!(
        ack["type"], "scrollback",
        "viewer flow frames must be accepted"
    );
    ctx.manager
        .human_input(&session.id, &owner.id, false, true, b"PAUSED-ROOM-OUTPUT\n")
        .await
        .unwrap();
    let handle = ctx.manager.live_handle(&session.id).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !String::from_utf8_lossy(&handle.snapshot_with_history(100))
            .contains("PAUSED-ROOM-OUTPUT")
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), terminal.next())
            .await
            .is_err(),
        "paused viewers must not receive live output"
    );
    // The renderer discarded its backlog: resync must answer even though a
    // trailing resume clears the old pause in the same WebSocket batch.
    send(&mut terminal, json!({"type":"resync","lines":1000})).await;
    send(&mut terminal, json!({"type":"resume"})).await;
    let resync = until(&mut terminal, |v| v["type"] == "scrollback").await;
    assert!(
        String::from_utf8_lossy(&STANDARD.decode(resync["data"].as_str().unwrap()).unwrap())
            .contains("PAUSED-ROOM-OUTPUT")
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), terminal.next())
            .await
            .is_err(),
        "trailing resume must not duplicate the recovery snapshot"
    );
    // Nothing new was produced. Recovery still answers, with a burst retained
    // as one pending snapshot instead of rejected by the history rate limiter.
    for _ in 0..3 {
        send(&mut terminal, json!({"type":"resync","lines":1000})).await;
    }
    let idle = until(&mut terminal, |v| {
        v["type"] == "scrollback" || v["type"] == "error"
    })
    .await;
    assert_eq!(
        idle["type"], "scrollback",
        "idle recovery must not be rate-rejected"
    );
    assert!(
        String::from_utf8_lossy(&STANDARD.decode(idle["data"].as_str().unwrap()).unwrap())
            .contains("PAUSED-ROOM-OUTPUT")
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), terminal.next())
            .await
            .is_err(),
        "coalesced recovery must answer once"
    );
    ctx.manager
        .human_input(&session.id, &owner.id, false, true, b"AFTER-ROOM-RESYNC\n")
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let mut bytes = vec![];
        loop {
            match terminal.next().await.unwrap().unwrap() {
                Message::Binary(chunk) => {
                    bytes.extend_from_slice(&chunk);
                    if String::from_utf8_lossy(&bytes).contains("AFTER-ROOM-RESYNC") {
                        break;
                    }
                }
                other => panic!("expected ordered live output after recovery, got {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        ctx.manager
            .room_authority_snapshot(&session.id)
            .await
            .unwrap(),
        authority
    );
    // Credit flow control (r3-10-06): a viewer opts in without a driver grant,
    // gets the clamped window back, and live output keeps flowing under it;
    // acks are accepted (they have their own rate budget).
    send(&mut terminal, json!({"type":"credit","window":65536})).await;
    let grant = until(&mut terminal, |v| {
        v["type"] == "credit" || v["type"] == "error"
    })
    .await;
    assert_eq!(
        grant["type"], "credit",
        "viewer credit frames must be accepted"
    );
    assert_eq!(grant["window"], 65536);
    ctx.manager
        .human_input(
            &session.id,
            &owner.id,
            false,
            true,
            b"CREDITED-ROOM-OUTPUT\n",
        )
        .await
        .unwrap();
    let credited = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let mut bytes = vec![];
        loop {
            match terminal.next().await.unwrap().unwrap() {
                Message::Binary(chunk) => {
                    bytes.extend_from_slice(&chunk);
                    if String::from_utf8_lossy(&bytes).contains("CREDITED-ROOM-OUTPUT") {
                        break bytes.len();
                    }
                }
                other => panic!("expected credited live output, got {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    for _ in 0..200 {
        send(&mut terminal, json!({"type":"ack","bytes":credited})).await;
    }
    // Beyond the general 60/s frame limit, yet the socket stays up and
    // answers no ack with an error (trailing live output may still arrive).
    while let Ok(next) =
        tokio::time::timeout(std::time::Duration::from_millis(150), terminal.next()).await
    {
        match next.unwrap().unwrap() {
            Message::Binary(_) => {}
            other => panic!("an ack burst must be neither rejected nor answered, got {other:?}"),
        }
    }
    assert_eq!(
        ctx.manager
            .room_authority_snapshot(&session.id)
            .await
            .unwrap(),
        authority
    );
    send(&mut terminal,json!({"type":"input","data":STANDARD.encode(b"VIEWER-MUST-NOT-WRITE\n"),"grant_epoch":admitted["room"]["grant_epoch"]})).await;
    until(&mut terminal, |v| v["type"] == "error").await;
    send(
        &mut host_ws,
        json!({"type":"role","member_id":guest.member_id,"role":"editor"}),
    )
    .await;
    send(
        &mut host_ws,
        json!({"type":"grant_control","member_id":guest.member_id}),
    )
    .await;
    let driver = until(&mut guest_ws, |v| {
        v["type"] == "snapshot" && v["room"]["driver_member_id"] == guest.member_id
    })
    .await;
    let epoch = driver["room"]["grant_epoch"].as_u64().unwrap();
    send(
        &mut terminal,
        json!({"type":"input","data":STANDARD.encode(b"ROOM-PTY-ROUNDTRIP\n"),"grant_epoch":epoch}),
    )
    .await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut bytes = vec![];
        loop {
            if let Message::Binary(chunk) = terminal.next().await.unwrap().unwrap() {
                bytes.extend_from_slice(&chunk);
                if String::from_utf8_lossy(&bytes).contains("ROOM-PTY-ROUNDTRIP") {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    send(&mut host_ws, json!({"type":"release_control"})).await;
    until(&mut guest_ws, |v| {
        v["type"] == "snapshot" && v["room"]["grant_epoch"].as_u64().is_some_and(|v| v > epoch)
    })
    .await;
    send(&mut terminal,json!({"type":"input","data":STANDARD.encode(b"STALE-MUST-NOT-WRITE\n"),"grant_epoch":epoch})).await;
    until(&mut terminal, |v| v["type"] == "error").await;
    let recap_url = format!("{origin}/api/v1/rooms/{}/recaps", host.room_id);
    assert_eq!(
        client
            .post(&recap_url)
            .bearer_auth(&other_token)
            .json(&json!({"allow_unavailable_speech":true}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(&recap_url)
            .bearer_auth(&guest.token)
            .json(&json!({"allow_unavailable_speech":true}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for denied in [&mcp_token, &share_token, &managed_token] {
        assert!(!client
            .post(&recap_url)
            .bearer_auth(denied)
            .json(&json!({"allow_unavailable_speech":true}))
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
    }
    let response = client
        .post(&recap_url)
        .bearer_auth(&owner_token)
        .json(&json!({"allow_unavailable_speech":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let recap: Value = response.json().await.unwrap();
    let recap_id = recap["id"].as_str().unwrap();
    send(&mut host_ws, json!({"type":"recap_start","epoch":1})).await;
    until(&mut host_ws, |v| v["type"] == "error").await;
    send(
        &mut host_ws,
        json!({"type":"recap_consent","epoch":1,"allow":true}),
    )
    .await;
    send(
        &mut guest_ws,
        json!({"type":"recap_consent","epoch":1,"allow":true}),
    )
    .await;
    until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["recap"]["state"] == "ready"
    })
    .await;
    send(&mut host_ws, json!({"type":"recap_start","epoch":1})).await;
    until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["recap"]["state"] == "capturing"
    })
    .await;
    send(
        &mut guest_ws,
        json!({"type":"chat","text":"accepted recap chat","nonce":"recap-chat"}),
    )
    .await;
    until(&mut host_ws, |v| {
        v["type"] == "snapshot"
            && v["room"]["messages"]
                .as_array()
                .is_some_and(|ms| ms.iter().any(|m| m["nonce"] == "recap-chat"))
    })
    .await;
    let detail_url = format!("{origin}/api/v1/room-recaps/{recap_id}");
    assert_eq!(
        client
            .get(&detail_url)
            .bearer_auth(&other_token)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let mut host_terminal = connect(&origin, &term_path, &host.token).await.unwrap();
    until(&mut host_terminal, |v| v["type"] == "status").await;
    let current_epoch = ctx
        .rooms
        .snapshot(&host.room_id, &host.member_id)
        .await
        .unwrap()
        .grant_epoch
        .unwrap();
    send(&mut host_terminal,json!({"type":"input","data":STANDARD.encode(b"RECAP-ACTIVE-PTY\n"),"grant_epoch":current_epoch})).await;
    let archived = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let v: Value = client
                .get(&detail_url)
                .bearer_auth(&owner_token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if v["events"].as_array().is_some_and(|es| {
                es.iter().any(|e| e["payload"]["type"] == "chat")
                    && es.iter().any(|e| {
                        e["payload"]["type"] == "terminal"
                            && e["payload"]["data_base64"].as_str().is_some_and(|b| {
                                STANDARD.decode(b).is_ok_and(|b| {
                                    String::from_utf8_lossy(&b).contains("RECAP-ACTIVE-PTY")
                                })
                            })
                    })
            }) {
                break v;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!archived["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["payload"]["type"] == "terminal"
            && e["payload"]["data_base64"]
                .as_str()
                .is_some_and(|b| STANDARD
                    .decode(b)
                    .is_ok_and(|b| String::from_utf8_lossy(&b).contains("ROOM-PTY-ROUNDTRIP")))));
    send(
        &mut guest_ws,
        json!({"type":"recap_consent","epoch":1,"allow":false}),
    )
    .await;
    until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["recap"]["state"] == "paused"
    })
    .await;
    assert_eq!(client.post(format!("{detail_url}/gap")).bearer_auth(&owner_token).json(&json!({"capture_epoch":1,"kind":"speech","member_id":null,"source_id":null,"reason":"stale upload"})).send().await.unwrap().status(),403);
    let recognizer = tmp.path().join("fake-whisper");
    std::fs::write(&recognizer,r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
 if [ "$1" = "--output-file" ]; then shift; out="$1"; fi
 shift
done
/bin/sleep 1
/usr/bin/printf '%s' '{"transcription":[{"text":"Final accepted words","offsets":{"from":0,"to":100}}]}' > "$out.json"
"#).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&recognizer, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let model = tmp.path().join("fake-model.bin");
    std::fs::write(&model, b"fixture").unwrap();
    assert_eq!(client.put(format!("{origin}/api/v1/room-recap-settings")).bearer_auth(&owner_token).json(&json!({"whisper_executable":recognizer,"whisper_model":model,"language":"en","threads":1})).send().await.unwrap().status(),200);
    for socket in [&mut host_ws, &mut guest_ws] {
        send(
            socket,
            json!({"type":"recap_consent","epoch":2,"allow":true}),
        )
        .await;
    }
    until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["recap"]["state"] == "ready"
    })
    .await;
    send(&mut host_ws, json!({"type":"recap_start","epoch":2})).await;
    until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["recap"]["state"] == "capturing"
    })
    .await;
    send(
        &mut host_ws,
        json!({"type":"audio","joined":true,"muted":false}),
    )
    .await;
    let audio_state = until(&mut host_ws, |v| {
        v["type"] == "snapshot"
            && v["room"]["members"].as_array().is_some_and(|ms| {
                ms.iter().any(|m| {
                    m["id"] == host.member_id && m["audio_joined"] == true && m["muted"] == false
                })
            })
    })
    .await;
    send(
        &mut host_ws,
        json!({"type":"audio_applied","epoch":audio_state["room"]["audio_epoch"]}),
    )
    .await;
    let generation = audio_state["room"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == host.member_id)
        .unwrap()["generation"]
        .clone();
    let mut wav = vec![];
    wav.extend(b"RIFF");
    wav.extend(3236u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(16000u32.to_le_bytes());
    wav.extend(32000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(3200u32.to_le_bytes());
    wav.resize(3244, 0);
    let wav_b64 = STANDARD.encode(wav);
    let post_audio = |epoch: u64, generation: Value, sequence: u64| {
        client
            .post(format!("{detail_url}/audio"))
            .bearer_auth(&owner_token)
            .json(&json!({"capture_epoch":epoch,"member_id":host.member_id,"member_generation":generation,"sequence":sequence,"offset_ms":0,"duration_ms":100,"wav_base64":wav_b64}))
            .send()
    };
    let response = post_audio(2, generation.clone(), 1).await.unwrap();
    assert_eq!(response.status(), 200);
    // The refusals (test-quality-4-09): a replayed chunk is 409, a stale tab's
    // member generation and an expired capture epoch are 403. None of them
    // advances the replay guard or queues work.
    let replay = post_audio(2, generation.clone(), 1).await.unwrap();
    assert_eq!(replay.status(), 409);
    assert!(
        replay.text().await.unwrap().contains("Duplicate"),
        "the 409 must come from the replay guard, not a busy queue"
    );
    let stale_generation = json!(generation.as_u64().unwrap() + 1);
    assert_eq!(
        post_audio(2, stale_generation, 2).await.unwrap().status(),
        403
    );
    assert_eq!(
        post_audio(1, generation.clone(), 2).await.unwrap().status(),
        403
    );
    send(&mut host_ws, json!({"type":"recap_stop"})).await;
    let finalizing = until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["recap"]["state"] == "finalizing"
    })
    .await;
    assert!(
        finalizing["room"]["recap"]["pending_jobs"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(client.post(format!("{detail_url}/gap")).bearer_auth(&owner_token).json(&json!({"capture_epoch":2,"kind":"speech","member_id":null,"source_id":null,"reason":"new capture during finalization"})).send().await.unwrap().status(),403);
    until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["recap"]["state"] == "stopped"
    })
    .await;
    let finished: Value = client
        .get(&detail_url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        finished["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["payload"]["type"] == "speech"
                && e["payload"]["segments"][0]["text"] == "Final accepted words"),
        "accepted final audio must survive explicit Stop: {finished}"
    );
    assert_eq!(
        client
            .delete(format!("{origin}/api/v1/rooms/{}", host.room_id))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        client
            .get(&detail_url)
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{detail_url}/export"))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert!(
        ctx.manager.is_live(&session.id),
        "Room end must leave PTY alive"
    );
    assert!(connect(&origin, &term_path, &guest.token).await.is_err());
    let output = ctx
        .manager
        .live_handle(&session.id)
        .unwrap()
        .snapshot_with_history(100);
    assert!(!String::from_utf8_lossy(&output).contains("VIEWER-MUST-NOT-WRITE"));
    assert!(!String::from_utf8_lossy(&output).contains("STALE-MUST-NOT-WRITE"));
    ctx.manager.kill_session(&session.id).await.unwrap();
    server.abort();
}

/// Exercise the actual router, auth/feature gate and archive handler without a
/// listening server. The known detail control proves credentials/archive setup
/// before the new revision route is expected to succeed.
#[tokio::test]
async fn recap_revision_http_is_owner_scoped_and_observes_external_draft_changes() {
    use tower::ServiceExt;
    async fn get(app: &Router, path: &str, token: &str) -> axum::response::Response {
        app.clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(path)
                    .header("authorization", format!("Bearer {token}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }
    async fn json_body(response: axum::response::Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let users = otto_state::UsersRepo::new(pool.clone());
    let owner = users
        .create("recap-owner", "unused", "Owner", true)
        .await
        .unwrap();
    let other = users
        .create("recap-other", "unused", "Other", true)
        .await
        .unwrap();
    let auth = otto_rbac::AuthRepo::new(pool);
    let token = auth.issue(&owner.id).await.unwrap();
    let other_token = auth.issue(&other.id).await.unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let path = tmp.path().join("room-recaps").join(&id);
    tokio::fs::create_dir_all(path.join("images"))
        .await
        .unwrap();
    let metadata = json!({
        "id":id, "owner_id":owner.id, "room_id":"synthetic-room", "session_id":"synthetic-session",
        "session_title":"Revision fixture", "created_at":"2026-10-05T00:00:00Z", "updated_at":"2026-10-05T00:00:00Z",
        "status":"stopped", "capture_epoch":2, "bytes_used":0, "quota_bytes":536870912, "last_seq":0,
        "speech_available":false, "speech_error":null, "summary_status":"ready", "summary_error":null,
        "summary_through_seq":0
    });
    tokio::fs::write(
        path.join("metadata.json"),
        serde_json::to_vec(&metadata).unwrap(),
    )
    .await
    .unwrap();
    tokio::fs::write(path.join("events.jsonl"), b"")
        .await
        .unwrap();
    let draft = |overview: &str| json!({"overview":overview, "decisions":[], "actions":[], "open_questions":[], "coverage":[], "source_event_ids":[]});
    let draft_path = path.join("draft.json");
    tokio::fs::write(&draft_path, serde_json::to_vec(&draft("original")).unwrap())
        .await
        .unwrap();
    let app = otto_server::build_router(ctx, vec![], vec![]);
    let detail_url = format!("/api/v1/room-recaps/{id}");
    let control = get(&app, &detail_url, &token).await;
    assert_eq!(
        control.status(),
        200,
        "known detail route authenticates the seeded archive"
    );
    assert_eq!(json_body(control).await["draft"]["overview"], "original");
    let url = format!("{detail_url}/revision");
    let response = get(&app, &url, &token).await;
    assert_eq!(
        response.status(),
        200,
        "revision route must exist and pass feature/auth policy"
    );
    let initial = json_body(response).await;
    assert_eq!(initial["metadata"]["id"], id);
    assert!(initial["events_revision"].is_string());
    assert!(initial["draft_revision"].is_string());
    assert!(initial.get("events").is_none() && initial.get("draft").is_none());
    assert!(serde_json::to_vec(&initial).unwrap().len() < 4096);
    for _ in 0..15 {
        assert_eq!(json_body(get(&app, &url, &token).await).await, initial);
    }
    assert_eq!(get(&app, &url, &other_token).await.status(), 403);
    assert_eq!(get(&app, &url, "invalid-token").await.status(), 401);

    // Same-length atomic replacement with the original mtime still changes
    // identity. A timestamp/length-only stamp misses this external edit.
    let old_time = tokio::fs::metadata(&draft_path)
        .await
        .unwrap()
        .modified()
        .unwrap();
    let replacement = path.join("replacement.json");
    tokio::fs::write(
        &replacement,
        serde_json::to_vec(&draft("replaced")).unwrap(),
    )
    .await
    .unwrap();
    tokio::fs::File::open(&replacement)
        .await
        .unwrap()
        .into_std()
        .await
        .set_times(std::fs::FileTimes::new().set_modified(old_time))
        .unwrap();
    tokio::fs::rename(&replacement, &draft_path).await.unwrap();
    let replaced = json_body(get(&app, &url, &token).await).await;
    assert_ne!(replaced["draft_revision"], initial["draft_revision"]);
    assert_eq!(
        json_body(get(&app, &detail_url, &token).await).await["draft"]["overview"],
        "replaced"
    );

    tokio::fs::write(&draft_path, serde_json::to_vec(&draft("rewritte")).unwrap())
        .await
        .unwrap();
    tokio::fs::File::open(&draft_path)
        .await
        .unwrap()
        .into_std()
        .await
        .set_times(
            std::fs::FileTimes::new().set_modified(old_time + std::time::Duration::from_secs(1)),
        )
        .unwrap();
    let rewritten = json_body(get(&app, &url, &token).await).await;
    assert_ne!(rewritten["draft_revision"], replaced["draft_revision"]);
    tokio::fs::remove_file(&draft_path).await.unwrap();
    let removed = json_body(get(&app, &url, &token).await).await;
    assert!(removed["draft_revision"].is_null());
    assert_eq!(removed["events_revision"], initial["events_revision"]);
    assert!(json_body(get(&app, &detail_url, &token).await).await["draft"].is_null());
}

/// `POST /rooms`: people, chat and screens without any session. The same
/// credentials are refused as for a session's room, and nothing that belongs
/// to a terminal answers, for the host either.
#[tokio::test]
async fn a_room_without_a_session_has_people_and_chat_but_no_terminal() {
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let users = otto_state::UsersRepo::new(pool.clone());
    let owner = users.create("owner", "unused", "Host", true).await.unwrap();
    let other = users
        .create("other", "unused", "Other", true)
        .await
        .unwrap();
    let auth = otto_rbac::AuthRepo::new(pool.clone());
    let owner_token = auth.issue(&owner.id).await.unwrap();
    let other_token = auth.issue(&other.id).await.unwrap();
    let mcp_token = auth.issue_mcp_token(&owner.id, None).await.unwrap();
    let impersonation = auth
        .issue_impersonation_token(&other.id, &owner.id, chrono::Duration::minutes(5))
        .await
        .unwrap();
    let app: Router = otto_server::build_router(ctx.clone(), vec![], vec![]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let rooms = format!("{origin}/api/v1/rooms");
    let start = |token: Option<&str>| {
        let mut request = client.post(&rooms).json(&json!({"name":"Maya"}));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send()
    };
    assert_eq!(start(None).await.unwrap().status(), 401);
    for token in [&mcp_token, &impersonation] {
        assert_eq!(start(Some(token)).await.unwrap().status(), 403);
    }
    let response = start(Some(&owner_token)).await.unwrap();
    assert_eq!(response.status(), 200);
    let host: otto_core::api::RoomCredential = response.json().await.unwrap();

    let listed = |token: String| {
        let request = client.get(&rooms).bearer_auth(token).send();
        async move { request.await.unwrap().json::<Value>().await.unwrap() }
    };
    let mine = listed(owner_token.clone()).await;
    assert_eq!(mine[0]["room_id"], host.room_id);
    assert_eq!(mine[0]["session_title"], "Maya’s room");
    assert!(mine[0].get("session_id").is_none());
    assert_eq!(listed(other_token.clone()).await, json!([]));

    let invites = format!("{rooms}/{}/invites", host.room_id);
    let invite = |token: String| {
        client
            .post(&invites)
            .bearer_auth(token)
            .json(&json!({"role":"editor"}))
            .send()
    };
    assert_eq!(invite(other_token.clone()).await.unwrap().status(), 403);
    let invite: Value = invite(owner_token.clone())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // No network listener in this test: the link is honest about that.
    assert_eq!(invite["reach"], "this_mac");
    let guest: otto_core::api::RoomCredential = client
        .post(format!("{origin}/api/v1/room-join"))
        .json(&json!({"room_id":host.room_id,"invite":invite["invite"],"name":"Alex"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let room_path = format!("/ws/rooms/{}", host.room_id);
    let mut host_ws = connect(&origin, &room_path, &host.token).await.unwrap();
    until(&mut host_ws, |v| v["type"] == "snapshot").await;
    let mut guest_ws = connect(&origin, &room_path, &guest.token).await.unwrap();
    let pending = until(&mut guest_ws, |v| v["type"] == "snapshot").await;
    assert_eq!(pending["room"].as_object().unwrap().len(), 3);
    send(
        &mut host_ws,
        json!({"type":"admit","member_id":guest.member_id,"role":"editor"}),
    )
    .await;
    let admitted = until(&mut guest_ws, |v| {
        v["type"] == "snapshot" && v["room"]["admission"] == "admitted"
    })
    .await;
    assert!(admitted["room"].get("driver_member_id").is_none());
    send(
        &mut guest_ws,
        json!({"type":"chat","text":"Hello","nonce":"n1"}),
    )
    .await;
    let chat = until(&mut host_ws, |v| {
        v["type"] == "snapshot" && v["room"]["messages"][0]["text"] == "Hello"
    })
    .await;
    assert_eq!(chat["room"]["messages"][0]["name"], "Alex");

    send(&mut guest_ws, json!({"type":"request_control"})).await;
    let refused = until(&mut guest_ws, |v| v["type"] == "error").await;
    assert_eq!(refused["code"], "conflict");
    for token in [&host.token, &guest.token] {
        assert!(connect(&origin, &format!("{room_path}/terminal"), token)
            .await
            .is_err());
        let capability = |request: reqwest::RequestBuilder| {
            request
                .header("x-otto-room-token", token)
                .header("x-otto-grant-epoch", "0")
                .send()
        };
        let api = format!("{origin}/api/v1");
        for request in [
            client.get(format!("{api}/room-transcript/{}", host.room_id)),
            client
                .post(format!("{api}/room-prompt/{}", host.room_id))
                .json(&json!({"text":"ls","submit":true})),
            client
                .post(format!("{api}/room-paste/{}", host.room_id))
                .body(vec![1u8]),
        ] {
            assert_eq!(capability(request).await.unwrap().status(), 409);
        }
    }

    let end = |token: String| {
        client
            .delete(format!("{rooms}/{}", host.room_id))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(end(other_token).await.unwrap().status(), 403);
    assert_eq!(end(owner_token.clone()).await.unwrap().status(), 204);
    until(&mut guest_ws, |v| v["type"] == "ended").await;
    assert_eq!(listed(owner_token).await, json!([]));
    server.abort();
}

/// The check answers from the saved settings alone, to the same callers as the
/// settings: nothing a caller adds can name another server or address.
#[tokio::test]
async fn the_connection_check_is_root_only_and_uses_the_saved_settings_alone() {
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let users = otto_state::UsersRepo::new(pool.clone());
    let root = users.create("root", "unused", "Root", true).await.unwrap();
    let plain = users
        .create("plain", "unused", "Plain", false)
        .await
        .unwrap();
    let auth = otto_rbac::AuthRepo::new(pool.clone());
    let root_token = auth.issue(&root.id).await.unwrap();
    let plain_token = auth.issue(&plain.id).await.unwrap();
    let mcp_token = auth.issue_mcp_token(&root.id, None).await.unwrap();
    let impersonation = auth
        .issue_impersonation_token(&plain.id, &root.id, chrono::Duration::minutes(5))
        .await
        .unwrap();
    let app: Router = otto_server::build_router(ctx.clone(), vec![], vec![]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let settings = format!("{origin}/api/v1/room-settings");
    let check = format!("{settings}/check");
    for url in [&settings, &check] {
        assert_eq!(client.get(url).send().await.unwrap().status(), 401, "{url}");
        for token in [&plain_token, &mcp_token, &impersonation] {
            let response = client.get(url).bearer_auth(token).send().await.unwrap();
            assert_eq!(response.status(), 403, "{url}");
        }
    }
    let saved = client
        .put(&settings)
        .bearer_auth(&root_token)
        .json(&json!({"public_origin":"https://rooms.example.test","stun_urls":["stun:relay.example.test:3478"],"turn_urls":["turn:relay.example.test:3478"],"relay_only":true,"turn_secret":"fixture-shared-secret"}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 200);

    let other = "public_origin=https://other.example.test&origin=https://other.example.test&stun_urls=stun:other.example.test:3478&turn_urls=turn:other.example.test:3478";
    for url in [check.clone(), format!("{check}?{other}")] {
        let response = client
            .get(&url)
            .bearer_auth(&root_token)
            .json(&json!({"public_origin":"https://other.example.test","stun_urls":["stun:other.example.test:3478"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{url}");
        let answer: Value = response.json().await.unwrap();
        assert_eq!(
            answer["addresses"],
            json!([{"origin":"https://rooms.example.test","reach":"public"}])
        );
        assert_eq!(answer["relay_configured"], true);
        assert_eq!(answer["relay_only"], true);
        let servers = answer["ice_servers"].as_array().unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0]["urls"], json!(["stun:relay.example.test:3478"]));
        assert_eq!(servers[1]["urls"], json!(["turn:relay.example.test:3478"]));
        assert!(servers[1]["credential"].is_string());
        // A short-lived password, never the secret it is made from.
        assert!(!answer.to_string().contains("fixture-shared-secret"));
        assert!(!answer.to_string().contains("other.example.test"));
    }
    // There is nothing to write here.
    let post = client.post(&check).bearer_auth(&root_token);
    assert!(!post.send().await.unwrap().status().is_success());
    server.abort();
}
