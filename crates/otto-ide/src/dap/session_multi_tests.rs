//! Several debug sessions at once in one manager: each steps and stops on
//! its own, breakpoints reach only the sessions of their file's language, and
//! one person's live sessions are capped.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use super::*;
use crate::dap::{DapMessage, DapReader, DapWriter};
use crate::types::{IdeBreakpoint, IdeDebugLaunchSpec, IdeDebugState, IdeTargetSpec};

/// A minimal adapter: pauses at line 6 after `configurationDone`, each `next`
/// moves one line on; every `setBreakpoints` source path is logged.
fn spawn_mock(io: tokio::io::DuplexStream, src: String, bp_log: Arc<Mutex<Vec<String>>>) {
    tokio::spawn(async move {
        let (sr, sw) = tokio::io::split(io);
        let (mut r, mut w) = (DapReader::new(sr), DapWriter::new(sw));
        let mut line = 6;
        while let Ok(Some(DapMessage::Request(req))) = r.next_message().await {
            let args = req.arguments.clone().unwrap_or(Value::Null);
            let body = match req.command.as_str() {
                "initialize" => json!({ "supportsConfigurationDoneRequest": true }),
                "launch" => {
                    w.send_event("initialized", Some(json!({}))).await.unwrap();
                    json!({})
                }
                "setBreakpoints" => {
                    let path = args["source"]["path"].as_str().unwrap_or("").to_string();
                    bp_log.lock().unwrap().push(path);
                    let bps: Vec<Value> = args["breakpoints"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|b| json!({ "verified": true, "line": b["line"] }))
                        .collect();
                    json!({ "breakpoints": bps })
                }
                "threads" => json!({ "threads": [{ "id": 1, "name": "main" }] }),
                "stackTrace" => json!({ "stackFrames": [{
                    "id": 1000, "name": "main", "source": { "path": src }, "line": line, "column": 1
                }] }),
                "scopes" => json!({ "scopes": [] }),
                "next" => {
                    line += 1;
                    json!({})
                }
                _ => json!({}),
            };
            w.send_response(req.seq, &req.command, Ok(Some(body)))
                .await
                .unwrap();
            match req.command.as_str() {
                "configurationDone" | "next" => {
                    let reason = if req.command == "next" {
                        "step"
                    } else {
                        "breakpoint"
                    };
                    w.send_event("stopped", Some(json!({ "reason": reason, "threadId": 1 })))
                        .await
                        .unwrap();
                }
                "disconnect" => {
                    let _ = w.send_event("terminated", Some(json!({}))).await;
                    break;
                }
                _ => {}
            }
        }
    });
}

fn bp(path: &str, line: u32) -> IdeBreakpoint {
    IdeBreakpoint {
        path: path.into(),
        line,
        enabled: true,
        condition: None,
        hit_condition: None,
        log_message: None,
        verified: None,
        message: None,
    }
}

struct Started {
    id: String,
    bp_log: Arc<Mutex<Vec<String>>>,
}

async fn start(
    mgr: &DapManager,
    root: &str,
    language: &str,
    program: &str,
    breakpoints: Vec<IdeBreakpoint>,
) -> Result<Started> {
    let (client, server) = tokio::io::duplex(65536);
    let bp_log = Arc::new(Mutex::new(Vec::new()));
    spawn_mock(server, program.to_string(), bp_log.clone());
    let req = IdeStartDebugReq {
        target: IdeTargetSpec::local(root.to_string()),
        language: language.into(),
        launch: IdeDebugLaunchSpec {
            program: program.into(),
            cwd: Some(root.into()),
            ..IdeDebugLaunchSpec::default()
        },
        breakpoints,
        ..IdeStartDebugReq::default()
    };
    let snap = mgr
        .start_session_with_stream(req, "mock", client, true)
        .await?;
    Ok(Started {
        id: snap.id,
        bp_log,
    })
}

/// The session's snapshot once `done` accepts it.
async fn until(
    mgr: &DapManager,
    id: &str,
    done: impl Fn(&IdeDebugSessionSnapshot) -> bool,
) -> IdeDebugSessionSnapshot {
    let mut sub = mgr.subscribe_events(id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = mgr.get_session(id).unwrap();
            if done(&snap) {
                return snap;
            }
            let _ = tokio::time::timeout(Duration::from_millis(100), sub.recv()).await;
        }
    })
    .await
    .expect("timed out waiting for the session")
}

fn cmd(action: IdeDebugAction) -> IdeDebugCommandReq {
    IdeDebugCommandReq {
        action,
        thread_id: None,
        frame_id: None,
        path: None,
        line: None,
    }
}

fn files(dir: &std::path::Path, names: &[&str]) -> Vec<String> {
    names
        .iter()
        .map(|n| {
            let p = dir.join(n);
            std::fs::write(&p, "x\n").unwrap();
            std::fs::canonicalize(p)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[tokio::test]
async fn two_sessions_step_and_stop_independently() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy().into_owned();
    let f = files(tmp.path(), &["gateway.go", "orders.go"]);
    let mgr = DapManager::new(tmp.path().to_path_buf());
    let a = start(&mgr, &root, "go", &f[0], Vec::new()).await.unwrap();
    let b = start(&mgr, &root, "go", &f[1], Vec::new()).await.unwrap();
    let paused = |s: &IdeDebugSessionSnapshot| s.state == IdeDebugState::Paused;
    until(&mgr, &a.id, paused).await;
    until(&mgr, &b.id, paused).await;

    mgr.command(&a.id, cmd(IdeDebugAction::StepOver))
        .await
        .unwrap();
    let a2 = until(&mgr, &a.id, |s| paused(s) && s.stop_seq == 2).await;
    assert_eq!(a2.paused_line, Some(7));
    let b1 = mgr.get_session(&b.id).unwrap();
    assert_eq!(
        (b1.state, b1.stop_seq, b1.paused_line),
        (IdeDebugState::Paused, 1, Some(6))
    );
    assert_eq!(
        b1.paused_file.as_deref().map(|p| p.ends_with("orders.go")),
        Some(true)
    );

    let stopped = mgr.command(&a.id, cmd(IdeDebugAction::Stop)).await.unwrap();
    assert_eq!(stopped.state, IdeDebugState::Terminated);
    let b2 = mgr.get_session(&b.id).unwrap();
    assert_eq!(
        b2.state,
        IdeDebugState::Paused,
        "stopping one session leaves the other"
    );

    mgr.command(&b.id, cmd(IdeDebugAction::StepOver))
        .await
        .unwrap();
    let b3 = until(&mgr, &b.id, |s| paused(s) && s.stop_seq == 2).await;
    assert_eq!(b3.paused_line, Some(7));
    assert_eq!(
        mgr.list_sessions().len(),
        2,
        "the ended session stays listed"
    );
}

#[tokio::test]
async fn breakpoints_reach_only_sessions_of_their_language() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy().into_owned();
    let f = files(
        tmp.path(),
        &["main.go", "app.component.ts", "notes.tmpl", "util.go"],
    );
    let shared = vec![bp(&f[0], 3), bp(&f[1], 4), bp(&f[2], 1)];
    let mgr = DapManager::new(tmp.path().to_path_buf());
    let go = start(&mgr, &root, "go", &f[0], shared.clone())
        .await
        .unwrap();
    let js = start(&mgr, &root, "typescript", &f[1], shared.clone())
        .await
        .unwrap();
    let paused = |s: &IdeDebugSessionSnapshot| s.state == IdeDebugState::Paused;
    until(&mgr, &go.id, paused).await;
    until(&mgr, &js.id, paused).await;

    let sent = |s: &Started| s.bp_log.lock().unwrap().clone();
    // An unknown file type goes to every session; a known one only to its own.
    assert_eq!(sent(&go), vec![f[0].clone(), f[2].clone()]);
    assert_eq!(sent(&js), vec![f[1].clone(), f[2].clone()]);
    let go_snap = mgr.get_session(&go.id).unwrap();
    let verified: Vec<Option<bool>> = go_snap.breakpoints.iter().map(|b| b.verified).collect();
    assert_eq!(
        verified,
        vec![Some(true), None, Some(true)],
        "the .ts one is not this session's"
    );

    // A breakpoint added later is routed the same way.
    let mut more = shared.clone();
    more.push(bp(&f[3], 2));
    for id in [&go.id, &js.id] {
        let req = IdeSetBreakpointsReq {
            breakpoints: more.clone(),
            break_on_exceptions: false,
        };
        mgr.set_breakpoints(id, req).await.unwrap();
    }
    assert_eq!(sent(&go).last(), Some(&f[3]));
    assert!(
        !sent(&js).contains(&f[3]),
        "a .go file never reaches the TypeScript adapter"
    );
}

#[tokio::test]
async fn live_sessions_are_capped_per_person() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy().into_owned();
    let f = files(tmp.path(), &["main.go"]);
    let mgr = DapManager::new(tmp.path().to_path_buf());
    let mut ids = Vec::new();
    for _ in 0..MAX_LIVE_DEBUG_SESSIONS {
        ids.push(
            start(&mgr, &root, "go", &f[0], Vec::new())
                .await
                .unwrap()
                .id,
        );
    }
    let Err(err) = start(&mgr, &root, "go", &f[0], Vec::new()).await else {
        panic!("a ninth live session must be refused");
    };
    assert!(
        matches!(err, Error::Conflict(ref m) if m.contains("stop one")),
        "{err}"
    );
    assert_eq!(
        mgr.list_sessions().len(),
        MAX_LIVE_DEBUG_SESSIONS,
        "the refused one is not registered"
    );

    mgr.command(&ids[0], cmd(IdeDebugAction::Stop))
        .await
        .unwrap();
    start(&mgr, &root, "go", &f[0], Vec::new())
        .await
        .expect("an ended session frees its place");
}
