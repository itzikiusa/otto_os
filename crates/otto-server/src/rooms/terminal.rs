//! Room-only terminal transport. It never calls ensure_live and never follows
//! a replacement process. All input/resize crosses SessionManager authority.
use super::socket::{send, send_frame};
use crate::{ApiResult, ServerCtx};
use axum::{
    extract::{
        ws::{Message, WebSocket},
        Path, State, WebSocketUpgrade,
    },
    http::HeaderMap,
    response::Response,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use otto_core::{api::RoomEvent, Error, Result};
use otto_rooms::{
    auth::socket_token,
    capability::TokenBucket,
    no_session,
    terminal::{
        decode_input, flow_deadline, room_snapshot_lines, search_result_frame, searchable_query,
        FlowGate, Frame, ResyncQueue, ACK_BURST, ACK_RATE, MAX_SEARCH_RESULTS,
    },
    SharedRoom, RATE_LIMITED,
};
use otto_sessions::ws::{coalesce_burst, CreditGate, CreditStep};
use std::sync::Arc;

pub async fn upgrade(
    State(ctx): State<ServerCtx>,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if uri.query().is_some() {
        return Err(Error::Unauthorized.into());
    }
    let token = socket_token(&headers)?;
    let member = ctx.rooms.authenticate(&id, &token).await?;
    let shared = ctx.rooms.get(&id).await?;
    let (generation, session, spawn) = {
        let room = shared.lock().await;
        let member = room.admitted(&member)?;
        if member.terminal_active {
            return Err(
                Error::Conflict("This member already has a terminal connection".into()).into(),
            );
        }
        if !member.view.connected {
            return Err(
                Error::Forbidden("Connect the room before viewing the terminal".into()).into(),
            );
        }
        // A room without a session has no terminal to attach to.
        let session = room.session.clone().ok_or_else(no_session)?;
        (member.view.generation, session, room.spawn_seq)
    };
    let handle = ctx
        .manager
        .live_handle(&session)
        .filter(|h| !h.has_exited() && h.spawn_seq() == spawn)
        .ok_or(Error::Unauthorized)?;
    Ok(ws
        .protocols(["otto-room"])
        .max_message_size(65536)
        .max_frame_size(65536)
        .on_upgrade(move |socket| run(ctx, shared, member, generation, handle, socket)))
}
/// Replace this viewer's stream with one snapshot. The emulator is locked only
/// to copy its state and open the new subscription (atomically); formatting
/// and base64 run on the blocking pool (r3-06-02). The snapshot supersedes
/// any output the credit window was holding.
async fn snapshot(
    socket: &mut WebSocket,
    handle: &Arc<otto_pty::PtyHandle>,
    lines: usize,
    is_guest: bool,
    output: &mut tokio::sync::broadcast::Receiver<axum::body::Bytes>,
    credit: &mut Option<CreditGate>,
) -> Result<()> {
    let h = Arc::clone(handle);
    let lines = room_snapshot_lines(lines, is_guest);
    let (text, fresh) = tokio::task::spawn_blocking(move || {
        // ID-6: shallow attach/resume/resync reads ottod's in-memory Mirror
        // with 0 `pty-holder` IPCs; deep history (`> SHALLOW_MIRROR_SCROLLBACK`)
        // still uses `snapshot_and_subscribe`.
        let (cols, rows, data, output) = if lines <= otto_pty::SHALLOW_MIRROR_SCROLLBACK {
            let (screen, output) = h.capture_mirror_and_subscribe();
            let (cols, rows) = screen.size();
            (cols, rows, screen.into_formatted_bytes(lines), output)
        } else {
            let replay = h.snapshot_and_subscribe(lines);
            (replay.cols, replay.rows, replay.data.into(), replay.output)
        };
        let value = serde_json::json!({"type":"scrollback","data":STANDARD.encode(&data),"cols":cols,"rows":rows,"epoch":h.spawn_seq()});
        (value.to_string(), output)
    })
    .await
    .map_err(|e| Error::Internal(format!("terminal snapshot: {e}")))?;
    *output = fresh;
    if let Some(c) = credit.as_mut() {
        c.superseded();
    }
    send_frame(socket, Message::Text(text.into())).await
}

/// Carry out a credit step on the room terminal socket.
async fn apply_credit(
    step: CreditStep,
    socket: &mut WebSocket,
    handle: &Arc<otto_pty::PtyHandle>,
    is_guest: bool,
    output: &mut tokio::sync::broadcast::Receiver<axum::body::Bytes>,
    credit: &mut Option<CreditGate>,
) -> Result<()> {
    match step {
        CreditStep::Idle => Ok(()),
        CreditStep::Send(bytes) => send_frame(socket, Message::Binary(bytes)).await,
        CreditStep::Resync => {
            snapshot(
                socket,
                handle,
                otto_pty::SHALLOW_MIRROR_SCROLLBACK,
                is_guest,
                output,
                credit,
            )
            .await
        }
    }
}
async fn valid(shared: &SharedRoom, member: &str, generation: u64) -> bool {
    let room = shared.lock().await;
    room.connected(member, generation).is_ok() && room.admitted(member).is_ok()
}
async fn run(
    ctx: ServerCtx,
    shared: SharedRoom,
    member: String,
    generation: u64,
    handle: std::sync::Arc<otto_pty::PtyHandle>,
    socket: WebSocket,
) {
    {
        let mut room = shared.lock().await;
        if room.connected(&member, generation).is_err() || room.admitted(&member).is_err() {
            return;
        }
        let Ok(m) = room.member_mut(&member) else {
            return;
        };
        if m.terminal_active {
            return;
        }
        m.terminal_active = true;
    }
    serve(
        ctx,
        shared.clone(),
        member.clone(),
        generation,
        handle,
        socket,
    )
    .await;
    let mut room = shared.lock().await;
    if let Some(m) = room.members.get_mut(&member) {
        if m.view.generation == generation {
            m.terminal_active = false;
        }
    }
}
async fn serve(
    ctx: ServerCtx,
    shared: SharedRoom,
    member: String,
    generation: u64,
    handle: Arc<otto_pty::PtyHandle>,
    mut socket: WebSocket,
) {
    if !valid(&shared, &member, generation).await {
        return;
    }
    // Keep the existing session alive while a room viewer watches it. This
    // guard does not start a process and does not claim ordinary input.
    let (session, is_guest) = {
        let room = shared.lock().await;
        let Some(session) = room.session.clone() else {
            return;
        };
        (session, member != room.host)
    };
    let _attach = ctx.manager.attach(&session);
    let mut output = handle.subscribe();
    // Guest-scoped search ring: captures only output emitted AFTER this guest
    // connected (plus the live viewport rows), so `Frame::Search` never scans
    // pre-room scrollback from `handle.search_snapshot()`.
    let mut guest_ring = if is_guest {
        let mut ring = otto_pty::ring::RingBuffer::default();
        for row in handle.screen_rows() {
            ring.push(row.as_bytes());
            ring.push(b"\n");
        }
        Some(ring)
    } else {
        None
    };
    // Credit flow control, once this viewer offers it (else pause/resume).
    let mut credit: Option<CreditGate> = None;
    let mut notices = shared.lock().await.signal.subscribe();
    let mut exit = handle.on_exit();
    if send_frame(
        &mut socket,
        Message::Text(
            serde_json::json!({"type":"status","status":"running","epoch":handle.spawn_seq()})
                .to_string()
                .into(),
        ),
    )
    .await
    .is_err()
        || !valid(&shared, &member, generation).await
        || handle.has_exited()
        || snapshot(
            &mut socket,
            &handle,
            otto_pty::SHALLOW_MIRROR_SCROLLBACK,
            is_guest,
            &mut output,
            &mut credit,
        )
        .await
        .is_err()
    {
        return;
    }
    let mut frame_rate = TokenBucket::new(120.0);
    let mut ack_rate = TokenBucket::new(ACK_BURST);
    let mut history_rate = TokenBucket::new(2.0);
    // Find-as-you-type (debounced client-side); its own budget so a search
    // never steals a snapshot's.
    let mut search_rate = TokenBucket::new(8.0);
    let mut flow = FlowGate::default();
    let mut recovery = ResyncQueue::default();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            _=flow_deadline(recovery.deadline()), if recovery.pending.is_some()=>{
                if !valid(&shared,&member,generation).await{break;}
                if let Some(lines)=recovery.take_ready(tokio::time::Instant::now()) {
                    if snapshot(&mut socket,&handle,lines,is_guest,&mut output,&mut credit).await.is_err(){break;}
                }
            }
            _=flow_deadline(flow.paused_until), if flow.paused_until.is_some() && recovery.pending.is_none()=>{
                if !valid(&shared,&member,generation).await{break;}
                if flow.resume(&mut output) && snapshot(&mut socket,&handle,otto_pty::SHALLOW_MIRROR_SCROLLBACK,is_guest,&mut output,&mut credit).await.is_err(){break;}
            }
            // Credit: no ack progress for 2 s while output waits (see
            // CreditGate::forgive — the window stays bounded, one snapshot is
            // owed once the viewer drains).
            _=flow_deadline(credit.as_ref().and_then(CreditGate::stall_deadline)), if credit.as_ref().is_some_and(|c|c.stall_deadline().is_some())=>{
                if let Some(c)=credit.as_mut(){c.forgive();}
            }
            // No room lock per output chunk: a revoke/end arrives as a notice
            // (checked below) and the 1 s tick re-checks membership anyway.
            chunk=output.recv(), if flow.paused_until.is_none() && recovery.pending.is_none()=>{
                match chunk {
                    Ok(first)=>match coalesce_burst(first,&mut output){
                        Ok(chunk)=>{
                            if let Some(ring)=guest_ring.as_mut(){ring.push_bytes(chunk.clone());}
                            let step=match credit.as_mut(){Some(c)=>c.push(chunk,tokio::time::Instant::now()),None=>CreditStep::Send(chunk)};
                            if apply_credit(step,&mut socket,&handle,is_guest,&mut output,&mut credit).await.is_err(){break;}
                        },
                        Err(_)=>{if snapshot(&mut socket,&handle,otto_pty::SHALLOW_MIRROR_SCROLLBACK,is_guest,&mut output,&mut credit).await.is_err(){break;}},
                    },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>{if snapshot(&mut socket,&handle,otto_pty::SHALLOW_MIRROR_SCROLLBACK,is_guest,&mut output,&mut credit).await.is_err(){break;}},
                    Err(_)=>break,
                }
            }
            incoming=socket.recv()=>{
                let parsed=match &incoming {Some(Ok(Message::Text(text)))=>Some(serde_json::from_str::<Frame>(text)),_=>None};
                // Acks: own budget, no room lock (see ACK_RATE).
                if let Some(Ok(Frame::Ack{bytes}))=parsed {
                    if ack_rate.take(ACK_RATE,ACK_BURST,RATE_LIMITED).is_err(){break;}
                    if let Some(c)=credit.as_mut(){
                        let step=c.ack(bytes,tokio::time::Instant::now());
                        if apply_credit(step,&mut socket,&handle,is_guest,&mut output,&mut credit).await.is_err(){break;}
                    }
                    continue;
                }
                // Over the limit: refuse THIS frame and keep the socket (closing
                // it dropped the whole terminal on one fast paste or key-repeat).
                if let Err(error)=frame_rate.take(60.0,120.0,RATE_LIMITED){
                    if send(&mut socket,&RoomEvent::Error{code:error.code().into(),message:error.to_string()}).await.is_err(){break;}
                    continue;
                }
                if !valid(&shared,&member,generation).await{break;}
                let action=match (parsed,incoming) {
                    (Some(Ok(frame)),_)=>frame,
                    (Some(Err(_)),_)=>{let _=send(&mut socket,&RoomEvent::Error{code:"invalid".into(),message:"Invalid room terminal frame".into()}).await;continue;},
                    (None,Some(Ok(Message::Ping(data))))=>{if send_frame(&mut socket,Message::Pong(data)).await.is_err(){break;}continue;},
                    (None,Some(Ok(Message::Pong(_))))=>continue,
                    _=>break,
                };
                let room_id={let room=shared.lock().await;if room.connected(&member,generation).is_err(){break;}room.id.clone()};
                // No room lock over a potentially backpressured PTY write.
                // Grant changes invalidate the manager's actual writer queue.
                let result=match action {
                    Frame::Input{data,grant_epoch}=>match decode_input(&data){Ok(data)=>{
                        // Typed while more than a window behind: the held backlog becomes one snapshot.
                        if let Some(c)=credit.as_mut(){c.skip_on_input(true,tokio::time::Instant::now());}
                        ctx.manager.room_input(&session,&room_id,&member,grant_epoch,&data).await
                    },Err(error)=>Err(error)},
                    Frame::Resize{cols,rows,grant_epoch}=>ctx.manager.room_resize(&session,&room_id,&member,grant_epoch,cols,rows).await,
                    Frame::Scrollback{lines}=>match history_rate.take(1.0,2.0,RATE_LIMITED){Ok(())=>snapshot(&mut socket,&handle,lines.unwrap_or(10_000),is_guest,&mut output,&mut credit).await,Err(e)=>Err(e)},
                    Frame::Snapshot=>match history_rate.take(1.0,2.0,RATE_LIMITED){Ok(())=>snapshot(&mut socket,&handle,0,is_guest,&mut output,&mut credit).await,Err(e)=>Err(e)},
                    Frame::Resync{lines}=>{
                        flow.paused_until=None;
                        let now=tokio::time::Instant::now();
                        recovery.request(lines.unwrap_or(otto_pty::SHALLOW_MIRROR_SCROLLBACK),now);
                        if let Some(lines)=recovery.take_ready(now){snapshot(&mut socket,&handle,lines,is_guest,&mut output,&mut credit).await}else{Ok(())}
                    },
                    Frame::Pause=>{flow.pause();Ok(())},
                    Frame::Resume=>{if flow.resume(&mut output) && recovery.pending.is_none(){snapshot(&mut socket,&handle,otto_pty::SHALLOW_MIRROR_SCROLLBACK,is_guest,&mut output,&mut credit).await}else{Ok(())}},
                    Frame::Credit{window}=>{
                        let gate=CreditGate::new(window);
                        let sent=send_frame(&mut socket,Message::Text(gate.grant_frame().into())).await;
                        credit=Some(gate);
                        sent
                    },
                    // Routed above (before the general limiter).
                    Frame::Ack{..}=>Ok(()),
                    Frame::Search{query,case_sensitive,regex}=>{
                        // Reply even for unsearchable or rate-limited requests so
                        // the find bar can retire the original query.
                        let matches=if searchable_query(&query) && search_rate.take(4.0,8.0,RATE_LIMITED).is_ok(){
                            let scrollback=match guest_ring.as_ref(){
                                Some(ring)=>ring.snapshot_chunks(),
                                None=>handle.search_snapshot(),
                            };
                            let opts=otto_pty::ring::SearchOptions{case_sensitive,regex};
                            let q=query.clone();
                            tokio::task::spawn_blocking(move||scrollback.search_opts(&q,MAX_SEARCH_RESULTS,opts)).await.unwrap_or_default()
                        }else{Vec::new()};
                        send_frame(&mut socket,Message::Text(search_result_frame(&query,matches).into())).await
                    },
                };
                if let Err(error)=result {if send(&mut socket,&RoomEvent::Error{code:error.code().into(),message:error.to_string()}).await.is_err(){break;}}
            }
            _=notices.recv()=>{if !valid(&shared,&member,generation).await{break;}},
            _=exit.changed()=>break,
            _=tick.tick()=>{if !valid(&shared,&member,generation).await || handle.has_exited() || ctx.manager.live_handle(&session).is_none_or(|h|h.spawn_seq()!=handle.spawn_seq()){break;}},
        }
    }
    let _ = send(
        &mut socket,
        &RoomEvent::Ended {
            reason: "Terminal sharing ended".into(),
        },
    )
    .await;
}
