use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use super::cdp::InspectorWs;
use super::run_node_bridge_loop;
use crate::dap::wire::{DapMessage, DapReader, DapWriter};
use crate::dap::BridgeGuard;

/// One masked client frame's JSON payload, `None` once the bridge hangs up.
async fn read_client_json(sock: &mut TcpStream) -> Option<Value> {
    let mut hdr = [0u8; 2];
    sock.read_exact(&mut hdr).await.ok()?;
    let mut len = (hdr[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        sock.read_exact(&mut ext).await.ok()?;
        len = u16::from_be_bytes(ext) as usize;
    }
    let mut mask = [0u8; 4];
    sock.read_exact(&mut mask).await.ok()?;
    let mut payload = vec![0u8; len];
    sock.read_exact(&mut payload).await.ok()?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
    serde_json::from_slice(&payload).ok()
}

async fn write_server_json(sock: &mut TcpStream, val: Value) {
    let payload = serde_json::to_vec(&val).unwrap();
    let mut frame = vec![0x81];
    if payload.len() < 126 {
        frame.push(payload.len() as u8);
    } else {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&payload);
    sock.write_all(&frame).await.unwrap();
}

/// Node replies to a `Runtime.runIfWaitingForDebugger` that its main thread
/// dispatches before entering `waitForFrontend`, but drops it, then waits for the
/// frontend forever (seen live under load: node parked in `WaitForConnectByOptions`
/// after acking it). The fake inspector plays exactly that interleaving: the first
/// `runIfWaitingForDebugger` is a no-op, after which it starts waiting and emits
/// `NodeRuntime.waitingForDebugger` to sessions that sent `NodeRuntime.enable`.
#[tokio::test]
async fn run_if_waiting_dispatched_before_node_waits_still_releases_the_debuggee() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let inspector = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req = BufReader::new(&mut sock);
        let mut line = String::new();
        while req.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await
            .unwrap();
        let (mut node_runtime_enabled, mut waiting) = (false, false);
        while let Some(msg) = read_client_json(&mut sock).await {
            let id = msg["id"].clone();
            write_server_json(&mut sock, json!({ "id": id, "result": {} })).await;
            match msg["method"].as_str().unwrap_or("") {
                "NodeRuntime.enable" => node_runtime_enabled = true,
                "Runtime.runIfWaitingForDebugger" if waiting => {
                    let paused = json!({ "method": "Debugger.paused",
                        "params": { "reason": "other", "hitBreakpoints": ["bp"], "callFrames": [] } });
                    write_server_json(&mut sock, paused).await;
                }
                "Runtime.runIfWaitingForDebugger" => {
                    waiting = true;
                    if node_runtime_enabled {
                        let ev =
                            json!({ "method": "NodeRuntime.waitingForDebugger", "params": {} });
                        write_server_json(&mut sock, ev).await;
                    }
                }
                _ => {}
            }
        }
    });

    let ws = InspectorWs::connect(port, "/x").await.unwrap();
    let (client_io, server_io) = tokio::io::duplex(65536);
    let (_out_tx, mut out_rx) = mpsc::unbounded_channel();
    let bridge = tokio::spawn(async move {
        let _ = run_node_bridge_loop(
            server_io,
            ws,
            &mut out_rx,
            BridgeGuard::new(),
            String::new(),
            false,
        )
        .await;
    });
    let (r, w) = tokio::io::split(client_io);
    let mut dap_r = DapReader::new(r);
    let mut dap_w = DapWriter::new(w);
    for cmd in ["initialize", "launch", "configurationDone"] {
        dap_w.send_request(cmd, Some(json!({}))).await.unwrap();
    }
    let stopped = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match dap_r.next_message().await.unwrap() {
                Some(DapMessage::Event(ev)) if ev.event == "stopped" => return ev,
                Some(_) => {}
                None => panic!("bridge closed before the debuggee paused"),
            }
        }
    })
    .await
    .expect("debuggee stuck waiting for the debugger: never paused");
    assert_eq!(stopped.body.unwrap()["reason"], "breakpoint");
    bridge.abort();
    inspector.abort();
}

/// Live end-to-end verification against host `node` (skipped only if `node` is absent):
/// spawns `node --inspect-brk --enable-source-maps --experimental-strip-types`, hits a
/// breakpoint in a `.ts` file, verifies stackTrace + local variable inspection, and finishes.
#[tokio::test]
async fn live_node_typescript_debugger_hits_breakpoint_and_reads_locals() {
    use super::{spawn_node_inspector_bridge, NodeInspectorBridgeSpec};
    use crate::types::IdeTargetSpec;
    use std::collections::BTreeMap;

    let node_path = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .map(|d| std::path::Path::new(d).join("node"))
        .find(|p| p.is_file());
    let Some(node_bin) = node_path else {
        return;
    };

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let script = root.join("calc.ts");
    std::fs::write(
        &script,
        "function total(a: number, b: number): number {\n  const sum = a + b;\n  return sum;\n}\nconsole.log('LIVE_NODE_RES=' + total(19, 23));\n",
    )
    .unwrap();

    let target = IdeTargetSpec::local(root.to_string_lossy().into_owned());
    let spec = NodeInspectorBridgeSpec {
        node_bin: node_bin.to_string_lossy().into_owned(),
        node_flags: vec![
            "--enable-source-maps".into(),
            "--experimental-strip-types".into(),
        ],
        program: script.to_string_lossy().into_owned(),
        args: Vec::new(),
        cwd: root.to_string_lossy().into_owned(),
        env: BTreeMap::new(),
        attach_port: None,
        is_browser_attach: false,
    };
    let (client_io, guard) = spawn_node_inspector_bridge(&target, None, spec)
        .await
        .expect("spawn node inspector bridge");
    let (r, w) = tokio::io::split(client_io);
    let mut dap_r = DapReader::new(r);
    let mut dap_w = DapWriter::new(w);

    dap_w
        .send_request("initialize", Some(json!({})))
        .await
        .unwrap();
    dap_w.send_request("launch", Some(json!({}))).await.unwrap();
    dap_w
        .send_request(
            "setBreakpoints",
            Some(json!({
                "source": { "path": script.to_string_lossy() },
                "breakpoints": [{ "line": 3 }]
            })),
        )
        .await
        .unwrap();
    dap_w
        .send_request("configurationDone", Some(json!({})))
        .await
        .unwrap();

    // Wait for breakpoint hit at line 3 (`return sum;`).
    let stopped = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match dap_r.next_message().await.unwrap() {
                Some(DapMessage::Event(ev)) if ev.event == "stopped" => return ev,
                Some(_) => {}
                None => panic!("node bridge closed before hitting breakpoint"),
            }
        }
    })
    .await
    .expect("timed out waiting for Node breakpoint");
    assert_eq!(stopped.body.unwrap()["reason"], "breakpoint");

    let st_seq = dap_w
        .send_request("stackTrace", Some(json!({ "threadId": 1 })))
        .await
        .unwrap();
    let frames = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(DapMessage::Response(resp)) = dap_r.next_message().await.unwrap() {
                if resp.request_seq == st_seq {
                    return resp.body.unwrap()["stackFrames"].clone();
                }
            }
        }
    })
    .await
    .expect("timed out waiting for stackTrace");
    let top = &frames[0];
    assert_eq!(top["name"], "total");
    assert_eq!(top["line"], 3);

    // Evaluate `sum` in the paused frame.
    let eval_seq = dap_w
        .send_request(
            "evaluate",
            Some(json!({ "expression": "sum", "frameId": 1, "context": "watch" })),
        )
        .await
        .unwrap();
    let eval_res = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(DapMessage::Response(resp)) = dap_r.next_message().await.unwrap() {
                if resp.request_seq == eval_seq {
                    return resp.body.unwrap()["result"].as_str().unwrap().to_string();
                }
            }
        }
    })
    .await
    .expect("timed out waiting for evaluate");
    assert_eq!(eval_res, "42");

    dap_w
        .send_request("continue", Some(json!({ "threadId": 1 })))
        .await
        .unwrap();
    let mut saw_output = false;
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match dap_r.next_message().await.unwrap() {
                Some(DapMessage::Event(ev)) if ev.event == "output" => {
                    if ev
                        .body
                        .as_ref()
                        .and_then(|b| b.get("output"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.contains("LIVE_NODE_RES=42"))
                    {
                        saw_output = true;
                    }
                }
                Some(DapMessage::Event(ev)) if ev.event == "terminated" => break,
                Some(_) => {}
                None => break,
            }
        }
    })
    .await;
    assert!(saw_output, "expected LIVE_NODE_RES=42 on stdout");
    guard.kill_all();
}

#[tokio::test]
async fn browser_cdp_attach_verifies_breakpoints_from_cdp_locations_only() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req = BufReader::new(&mut sock);
        let mut line = String::new();
        while req.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await
            .unwrap();
        let mut pending_ts_bp_id: Option<String> = None;
        loop {
            let Some(msg) = read_client_json(&mut sock).await else {
                break;
            };
            let id = msg["id"].as_i64().unwrap_or(0);
            let method = msg["method"].as_str().unwrap_or("");
            match method {
                "Debugger.setBreakpointByUrl" => {
                    let url_re = msg["params"]["urlRegex"].as_str().unwrap_or("");
                    // Unmapped TypeScript source returns empty `locations` from browser CDP;
                    // a loaded JS script returns a bound location.
                    let is_ts = url_re.contains("app\\.ts");
                    let locations = if is_ts {
                        pending_ts_bp_id = Some(format!("bp-{id}"));
                        json!([])
                    } else {
                        json!([{ "scriptId": "s2", "lineNumber": 4, "columnNumber": 0 }])
                    };
                    write_server_json(
                        &mut sock,
                        json!({
                            "id": id,
                            "result": {
                                "breakpointId": format!("bp-{id}"),
                                "locations": locations
                            }
                        }),
                    )
                    .await;
                    if !is_ts {
                        if let Some(ts_bid) = pending_ts_bp_id.take() {
                            // BUG3-10: Simulate CDP resolving the earlier unbound breakpoint
                            // to a nearby executable line (0-based 14 -> 1-based 15).
                            write_server_json(
                                &mut sock,
                                json!({
                                    "method": "Debugger.breakpointResolved",
                                    "params": {
                                        "breakpointId": ts_bid,
                                        "location": { "scriptId": "s1", "lineNumber": 14, "columnNumber": 0 }
                                    }
                                }),
                            )
                            .await;
                        }
                    }
                }
                _ => {
                    write_server_json(&mut sock, json!({ "id": id, "result": {} })).await;
                }
            }
        }
    });

    let ws = InspectorWs::connect(port, "/x").await.unwrap();
    let (client_io, server_io) = tokio::io::duplex(65536);
    let (_out_tx, mut out_rx) = mpsc::unbounded_channel();
    let bridge = tokio::spawn(async move {
        let _ = run_node_bridge_loop(
            server_io,
            ws,
            &mut out_rx,
            BridgeGuard::new(),
            "/ws".into(),
            true,
        )
        .await;
    });
    let (r, w) = tokio::io::split(client_io);
    let mut dap_r = DapReader::new(r);
    let mut dap_w = DapWriter::new(w);

    let init_seq = dap_w
        .send_request("initialize", Some(json!({})))
        .await
        .unwrap();
    loop {
        if let Some(DapMessage::Response(r)) = dap_r.next_message().await.unwrap() {
            if r.request_seq == init_seq {
                break;
            }
        }
    }

    // BUG-31: Unmapped .ts breakpoint in browser attach mode returns verified=false from CDP reply.
    let ts_seq = dap_w
        .send_request(
            "setBreakpoints",
            Some(json!({
                "source": { "path": "/ws/src/app.ts" },
                "breakpoints": [{ "line": 10 }]
            })),
        )
        .await
        .unwrap();
    let ts_resp = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(DapMessage::Response(resp)) = dap_r.next_message().await.unwrap() {
                if resp.request_seq == ts_seq {
                    return resp;
                }
            }
        }
    })
    .await
    .expect("setBreakpoints response for unmapped .ts");
    let ts_bps = ts_resp.body.unwrap()["breakpoints"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(ts_bps.len(), 1);
    assert_eq!(ts_bps[0]["verified"], json!(false));
    let ts_bp_id = ts_bps[0]["id"].as_i64().expect("DAP breakpoint id");

    // Bound JS breakpoint returns verified=true with CDP's 1-based line (4 + 1 = 5).
    let js_seq = dap_w
        .send_request(
            "setBreakpoints",
            Some(json!({
                "source": { "path": "/ws/dist/main.js" },
                "breakpoints": [{ "line": 5 }]
            })),
        )
        .await
        .unwrap();
    let js_resp = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(DapMessage::Response(resp)) = dap_r.next_message().await.unwrap() {
                if resp.request_seq == js_seq {
                    return resp;
                }
            }
        }
    })
    .await
    .expect("setBreakpoints response for bound .js");
    let js_bps = js_resp.body.unwrap()["breakpoints"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(js_bps.len(), 1);
    assert_eq!(js_bps[0]["verified"], json!(true));
    assert_eq!(js_bps[0]["line"], json!(5));

    // BUG3-10: When CDP later resolves the initially unbound breakpoint to a relocated
    // executable line (0-based 14 -> 1-based 15), the bridge emits a `breakpoint` changed
    // event carrying both the correlated `id` and `originalLine` (10) plus resolved `line` (15).
    let resolved_ev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(DapMessage::Event(ev)) = dap_r.next_message().await.unwrap() {
                if ev.event == "breakpoint" {
                    return ev;
                }
            }
        }
    })
    .await
    .expect("deferred breakpoint resolved event");
    let bp_body = &resolved_ev.body.unwrap()["breakpoint"];
    assert_eq!(bp_body["id"], json!(ts_bp_id));
    assert_eq!(bp_body["verified"], json!(true));
    assert_eq!(bp_body["line"], json!(15));
    assert_eq!(bp_body["originalLine"], json!(10));

    bridge.abort();
    server.abort();
}

/// The map Vitest 5.1.2 wrote for a test whose `interface` / `type` lines its transform
/// removed (see `sourcemap.rs`): TS line 16 is generated line 11.
const VITEST_MAP: &str = r#"{"version":3,"mappings":"AAAA;;AASA,MAAM,OAAW,MAAoB;CACnC,OAAO,EAAE,OAAO,EAAE;AACpB;AAEA,+BAAK,sBAAsB;CACzB,MAAM,OAAa;EAAE,MAAM;EAAI,OAAO;CAAG;CACzC,MAAM,MAAc,IAAI,IAAI;CAC5B,iCAAO,GAAG,CAAC,CAAC,KAAK,EAAE;CACnB,QAAQ,IAAI,eAAe,GAAG;AAChC,CAAC","names":[],"sources":["calc.test.ts"]}"#;

/// Node target, a Vitest-style transformed TypeScript test: the breakpoint is unverified
/// until its script loads, then binds at the generated position its source map names (the
/// by-URL one, which would bind the generated line 16, is removed), and the paused frame
/// shows the TypeScript file and line.
#[tokio::test]
async fn node_breakpoint_in_source_mapped_typescript_binds_through_the_map() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let ts = dir.join("calc.test.ts");
    std::fs::write(&ts, "// test\n").unwrap();
    let ts_path = ts.to_string_lossy().into_owned();
    let ts_url = format!("file://{ts_path}");
    let map_url = format!(
        "data:application/json;base64,{}",
        super::sourcemap::tests::b64_encode(VITEST_MAP)
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let seen_srv = std::sync::Arc::clone(&seen);
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req = BufReader::new(&mut sock);
        let mut line = String::new();
        while req.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await
            .unwrap();
        let (mut resumed, mut set_up) = (0, 0);
        while let Some(msg) = read_client_json(&mut sock).await {
            seen_srv.lock().unwrap().push(msg.clone());
            let id = msg["id"].as_i64().unwrap_or(0);
            match msg["method"].as_str().unwrap_or("") {
                m @ ("Debugger.setBreakpointByUrl" | "Debugger.setInstrumentationBreakpoint") => {
                    let result = if m == "Debugger.setBreakpointByUrl" {
                        json!({ "breakpointId": "url-1", "locations": [] })
                    } else {
                        json!({ "breakpointId": "instr-1" })
                    };
                    write_server_json(&mut sock, json!({ "id": id, "result": result })).await;
                    set_up += 1;
                    if set_up < 2 {
                        continue;
                    }
                    // The test file loads: parsed with its map, then the pause before it runs.
                    let parsed = json!({ "scriptId": "7", "url": ts_url, "sourceMapURL": map_url });
                    write_server_json(
                        &mut sock,
                        json!({ "method": "Debugger.scriptParsed", "params": parsed }),
                    )
                    .await;
                    let data = json!({ "scriptId": "7", "url": ts_url });
                    let paused =
                        json!({ "reason": "instrumentation", "data": data, "callFrames": [] });
                    write_server_json(
                        &mut sock,
                        json!({ "method": "Debugger.paused", "params": paused }),
                    )
                    .await;
                }
                "Debugger.setBreakpoint" => {
                    let loc = msg["params"]["location"].clone();
                    let result = json!({ "breakpointId": "mapped-1", "actualLocation": loc });
                    write_server_json(&mut sock, json!({ "id": id, "result": result })).await;
                }
                "Debugger.resume" => {
                    write_server_json(&mut sock, json!({ "id": id, "result": {} })).await;
                    resumed += 1;
                    if resumed == 1 {
                        let cf = json!({
                            "callFrameId": "cf-1",
                            "functionName": "",
                            "url": ts_url,
                            "location": { "scriptId": "7", "lineNumber": 10, "columnNumber": 1 },
                            "scopeChain": []
                        });
                        let paused = json!({ "reason": "other", "hitBreakpoints": ["mapped-1"], "callFrames": [cf] });
                        write_server_json(
                            &mut sock,
                            json!({ "method": "Debugger.paused", "params": paused }),
                        )
                        .await;
                    }
                }
                _ => write_server_json(&mut sock, json!({ "id": id, "result": {} })).await,
            }
        }
    });

    let ws = InspectorWs::connect(port, "/x").await.unwrap();
    let (client_io, server_io) = tokio::io::duplex(65536);
    let (_out_tx, mut out_rx) = mpsc::unbounded_channel();
    let cwd = dir.to_string_lossy().into_owned();
    let bridge = tokio::spawn(async move {
        let _ =
            run_node_bridge_loop(server_io, ws, &mut out_rx, BridgeGuard::new(), cwd, false).await;
    });
    let (r, w) = tokio::io::split(client_io);
    let mut dap_r = DapReader::new(r);
    let mut dap_w = DapWriter::new(w);
    dap_w.send_request("launch", Some(json!({}))).await.unwrap();
    let bp_seq = dap_w
        .send_request(
            "setBreakpoints",
            Some(json!({ "source": { "path": ts_path }, "breakpoints": [{ "line": 16 }] })),
        )
        .await
        .unwrap();
    let (mut bp_resp, mut bp_event) = (None, None);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match dap_r.next_message().await.unwrap() {
                Some(DapMessage::Response(r)) if r.request_seq == bp_seq => bp_resp = r.body,
                Some(DapMessage::Event(e)) if e.event == "breakpoint" => bp_event = e.body,
                Some(DapMessage::Event(e)) if e.event == "stopped" => return,
                _ => {}
            }
        }
    })
    .await
    .expect("the breakpoint binds and the debuggee stops");

    // Not loaded yet: honest, and says so.
    let first = &bp_resp.expect("setBreakpoints response")["breakpoints"][0];
    assert_eq!(first["verified"], json!(false), "{first}");
    assert!(first["message"]
        .as_str()
        .unwrap_or("")
        .contains("Not bound yet"));
    // Bound through the map at TS line 16, the generated line 11 (0-based 10, column 1).
    let bound = &bp_event.expect("breakpoint changed event")["breakpoint"];
    assert_eq!(bound["verified"], json!(true), "{bound}");
    assert_eq!(bound["line"], json!(16));
    let sent = seen.lock().unwrap().clone();
    let method_is = |m: &Value, name: &str| m["method"] == json!(name);
    assert!(sent
        .iter()
        .any(|m| method_is(m, "Debugger.setInstrumentationBreakpoint")
            && m["params"]["instrumentation"] == json!("beforeScriptWithSourceMapExecution")));
    assert!(sent
        .iter()
        .any(|m| method_is(m, "Debugger.removeBreakpoint")
            && m["params"]["breakpointId"] == json!("url-1")));
    // Its only breakpoint is bound: the next scripts load without the pause.
    assert!(sent
        .iter()
        .any(|m| method_is(m, "Debugger.removeBreakpoint")
            && m["params"]["breakpointId"] == json!("instr-1")));
    let set = sent
        .iter()
        .find(|m| method_is(m, "Debugger.setBreakpoint"))
        .expect("a breakpoint set at the mapped position");
    assert_eq!(
        set["params"]["location"],
        json!({ "scriptId": "7", "lineNumber": 10, "columnNumber": 1 })
    );

    // The paused frame reads in TypeScript.
    let st_seq = dap_w
        .send_request("stackTrace", Some(json!({ "threadId": 1 })))
        .await
        .unwrap();
    let frames = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(DapMessage::Response(r)) = dap_r.next_message().await.unwrap() {
                if r.request_seq == st_seq {
                    return r.body.unwrap();
                }
            }
        }
    })
    .await
    .unwrap();
    let top = &frames["stackFrames"][0];
    assert_eq!(top["source"]["path"], json!(ts_path));
    assert_eq!(top["line"], json!(16));

    bridge.abort();
    server.abort();
}

/// Node target with no breakpoints: nothing can be pending, so V8 is never asked to pause
/// before each source-mapped script (one round trip per module otherwise).
#[tokio::test]
async fn node_launch_without_breakpoints_never_pauses_before_mapped_scripts() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let seen_srv = std::sync::Arc::clone(&seen);
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req = BufReader::new(&mut sock);
        let mut line = String::new();
        while req.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await
            .unwrap();
        while let Some(msg) = read_client_json(&mut sock).await {
            seen_srv.lock().unwrap().push(msg.clone());
            write_server_json(&mut sock, json!({ "id": msg["id"], "result": {} })).await;
        }
    });
    let ws = InspectorWs::connect(port, "/x").await.unwrap();
    let (client_io, server_io) = tokio::io::duplex(65536);
    let (_out_tx, mut out_rx) = mpsc::unbounded_channel();
    let bridge = tokio::spawn(async move {
        let _ = run_node_bridge_loop(
            server_io,
            ws,
            &mut out_rx,
            BridgeGuard::new(),
            "/".into(),
            false,
        )
        .await;
    });
    let (r, w) = tokio::io::split(client_io);
    let mut dap_r = DapReader::new(r);
    let mut dap_w = DapWriter::new(w);
    dap_w.send_request("launch", Some(json!({}))).await.unwrap();
    let done = dap_w
        .send_request("configurationDone", Some(json!({})))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(DapMessage::Response(r)) = dap_r.next_message().await.unwrap() {
                if r.request_seq == done {
                    return;
                }
            }
        }
    })
    .await
    .expect("configurationDone answered");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let sent = seen.lock().unwrap().clone();
    assert!(
        sent.iter().any(|m| m["method"] == json!("Debugger.enable")),
        "{sent:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|m| m["method"] == json!("Debugger.setInstrumentationBreakpoint")),
        "{sent:?}"
    );
    bridge.abort();
    server.abort();
}
