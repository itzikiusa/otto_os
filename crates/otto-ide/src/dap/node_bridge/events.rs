//! V8 Inspector CDP event and response translation into DAP messages.

use std::io;

use serde_json::{json, Value};
use tokio::io::AsyncWrite;

use super::cdp::InspectorWs;
use super::{finish_bp_batch, mapped, NodeBridgeState};
use crate::dap::wire::DapWriter;

pub(super) fn format_remote_object(
    st: &mut NodeBridgeState,
    obj: &Value,
) -> (String, Option<String>, i64) {
    let vtype = obj.get("type").and_then(Value::as_str).map(String::from);
    if obj.get("subtype").and_then(Value::as_str) == Some("null") {
        return ("null".into(), Some("null".into()), 0);
    }
    let display = if let Some(val) = obj.get("value") {
        match val {
            Value::String(s) => format!("{s:?}"),
            other => other.to_string(),
        }
    } else if let Some(desc) = obj.get("description").and_then(Value::as_str) {
        desc.to_string()
    } else {
        "undefined".into()
    };
    let child_ref = if vtype.as_deref() == Some("object") {
        obj.get("objectId")
            .and_then(Value::as_str)
            .map(|oid| st.alloc_obj_ref(oid.to_string()))
            .unwrap_or(0)
    } else {
        0
    };
    (display, vtype, child_ref)
}

pub(super) async fn handle_node_cdp_msg<W: AsyncWrite + Unpin>(
    msg: Value,
    st: &mut NodeBridgeState,
    ws: &mut InspectorWs,
    dap_w: &mut DapWriter<W>,
) -> io::Result<bool> {
    if let Some(id) = msg.get("id").and_then(Value::as_i64) {
        if let Some((req_seq, kind, meta)) = st.pending_cdp.remove(&id) {
            handle_node_cdp_reply(req_seq, &kind, meta, msg.get("result"), st, dap_w).await?;
        }
        return Ok(false);
    }

    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params");
    match method {
        "Debugger.scriptParsed" => {
            if let (Some(sid), Some(url)) = (
                params
                    .and_then(|p| p.get("scriptId"))
                    .and_then(Value::as_str),
                params
                    .and_then(|p| p.get("url"))
                    .and_then(Value::as_str)
                    .filter(|u| !u.is_empty()),
            ) {
                st.script_urls.insert(sid.to_string(), url.to_string());
                let map_url = params
                    .and_then(|p| p.get("sourceMapURL"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !st.is_browser_attach && !map_url.is_empty() {
                    mapped::on_script_with_map(st, ws, dap_w, sid, url, map_url).await?;
                    mapped::sync_instrumentation(st, ws).await?;
                }
            }
        }
        "Debugger.breakpointResolved" => {
            // A by-URL breakpoint resolving in a source-mapped script binds a generated
            // line: it is being replaced by the mapped one (`mapped::on_script_with_map`).
            let in_mapped_script = params
                .and_then(|p| p.get("location"))
                .and_then(|l| l.get("scriptId"))
                .and_then(Value::as_str)
                .is_some_and(|sid| st.source_maps.contains_key(sid));
            if let Some(bid) = params
                .and_then(|p| p.get("breakpointId"))
                .and_then(Value::as_str)
                .filter(|_| !in_mapped_script)
            {
                if let Some((dap_bp_id, path, orig_line)) = st.bp_meta_by_id.get(bid).cloned() {
                    let bound_line = params
                        .and_then(|p| p.get("location"))
                        .and_then(|l| l.get("lineNumber"))
                        .and_then(Value::as_u64)
                        .map(|n| n as u32 + 1)
                        .unwrap_or(orig_line);
                    st.bp_meta_by_id
                        .insert(bid.to_string(), (dap_bp_id, path.clone(), bound_line));
                    dap_w
                        .send_event(
                            "breakpoint",
                            Some(json!({
                                "reason": "changed",
                                "breakpoint": {
                                    "id": dap_bp_id,
                                    "verified": true,
                                    "line": bound_line,
                                    "originalLine": orig_line,
                                    "source": { "path": path }
                                }
                            })),
                        )
                        .await?;
                }
            }
        }
        "Debugger.paused" => {
            let reason_raw = params
                .and_then(|p| p.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("other");
            let hit_bps = params
                .and_then(|p| p.get("hitBreakpoints"))
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            let call_frames = params
                .and_then(|p| p.get("callFrames"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            // The pause before a source-mapped script runs: its breakpoints are set by now.
            if reason_raw == "instrumentation" {
                let cid = st.alloc_cdp();
                ws.send_json(&json!({ "id": cid, "method": "Debugger.resume" }))
                    .await?;
                return Ok(false);
            }
            if !st.initial_brk_skipped && hit_bps == 0 {
                st.initial_brk_skipped = true;
                let (top_path, top_line, _) = call_frames
                    .first()
                    .map(|cf| mapped::frame_position(st, cf))
                    .unwrap_or((None, 1, 1));
                let has_bp_at_entry = match top_path {
                    Some(top_path) => {
                        let top_canon = tokio::fs::canonicalize(&top_path).await.ok();
                        st.user_bps.iter().any(|(bp_file, bps)| {
                            let same_file = bp_file == &top_path
                                || top_canon.as_ref().is_some_and(|tc| {
                                    st.user_bp_canon.get(bp_file).and_then(|opt| opt.as_ref())
                                        == Some(tc)
                                });
                            same_file && bps.iter().any(|b| u64::from(b.line) == top_line)
                        })
                    }
                    None => false,
                };
                if !has_bp_at_entry {
                    let cid = st.alloc_cdp();
                    ws.send_json(&json!({ "id": cid, "method": "Debugger.resume" }))
                        .await?;
                    return Ok(false);
                }
            }
            st.initial_brk_skipped = true;
            st.frames = call_frames;
            let dap_reason = if hit_bps > 0 {
                "breakpoint"
            } else if reason_raw.contains("exception") || reason_raw == "promiseRejection" {
                "exception"
            } else {
                "step"
            };
            dap_w
                .send_event(
                    "stopped",
                    Some(json!({
                        "reason": dap_reason,
                        "threadId": 1,
                        "allThreadsStopped": true
                    })),
                )
                .await?;
        }
        // Node drops a `runIfWaitingForDebugger` dispatched before its main thread
        // enters `waitForFrontend` (the connect races Node's startup; under load the
        // window is wide), then waits forever. This event marks that wait: release it.
        "NodeRuntime.waitingForDebugger" if st.config_done => {
            let cid = st.alloc_cdp();
            ws.send_json(&json!({ "id": cid, "method": "Runtime.runIfWaitingForDebugger" }))
                .await?;
        }
        "Inspector.detached"
        | "Runtime.executionContextDestroyed"
        | "Runtime.executionContextsCleared" => {
            let ctx_id = params
                .and_then(|p| p.get("executionContextId"))
                .and_then(Value::as_i64);
            if matches!(ctx_id, None | Some(1)) {
                return Ok(true);
            }
        }
        _ => {}
    }
    Ok(false)
}

async fn handle_node_cdp_reply<W: AsyncWrite + Unpin>(
    req_seq: i64,
    kind: &str,
    meta: String,
    result: Option<&Value>,
    st: &mut NodeBridgeState,
    dap_w: &mut DapWriter<W>,
) -> io::Result<()> {
    match kind {
        "setBpUrl" | "setBpMapped" => {
            let (idx, path) = meta
                .split_once(':')
                .and_then(|(i, p)| i.parse::<usize>().ok().map(|idx| (idx, p.to_string())))
                .unwrap_or((0, meta));
            let is_mapped = kind == "setBpMapped";
            let bid = result
                .and_then(|r| r.get("breakpointId"))
                .and_then(Value::as_str)
                .map(String::from);
            let bound_line = if is_mapped {
                mapped::bound_original_line(st, result.and_then(|r| r.get("actualLocation")))
                    .filter(|_| bid.is_some())
            } else {
                result
                    .and_then(|r| r.get("locations"))
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|l| l.get("lineNumber"))
                    .and_then(Value::as_u64)
                    .map(|n| u32::try_from(n).unwrap_or(u32::MAX).saturating_add(1))
            };
            if let Some(ref b) = bid {
                let ids = if is_mapped {
                    &mut st.mapped_bp_ids
                } else {
                    &mut st.bp_ids_by_file
                };
                if let Some(list) = ids.get_mut(&path) {
                    list.push(b.clone());
                } else {
                    ids.insert(path.clone(), vec![b.clone()]);
                }
            }
            let unbound_msg = if st.is_browser_attach {
                "Unbound: browser has not bound a script location for this source path (source maps are not resolved in the built-in browser CDP bridge)"
            } else if is_mapped {
                "No code on this line in the loaded script"
            } else {
                "Not bound yet: no loaded script has this line (it binds when the script loads)"
            };
            let finished = if let Some(batch) = st.pending_bp_batches.get_mut(&req_seq) {
                let req_line = batch.requested_lines.get(idx).copied().unwrap_or(1);
                let slot = batch.results.get_mut(idx);
                // A mapped breakpoint can bind in several scripts: one bound reply wins.
                let already_bound = slot
                    .as_ref()
                    .and_then(|s| s.as_ref())
                    .is_some_and(|v| v["verified"] == json!(true));
                if let (Some(slot), false) = (slot, already_bound) {
                    let dap_bp_id = st.next_dap_bp_id;
                    st.next_dap_bp_id += 1;
                    if let (Some(b), false) = (&bid, is_mapped) {
                        let meta_line = bound_line.unwrap_or(req_line);
                        st.bp_meta_by_id
                            .insert(b.clone(), (dap_bp_id, path.clone(), meta_line));
                    }
                    *slot = Some(match bound_line {
                        Some(line) => json!({
                            "id": dap_bp_id,
                            "verified": true,
                            "line": line,
                            "source": { "path": path }
                        }),
                        None => json!({
                            "id": dap_bp_id,
                            "verified": false,
                            "line": req_line,
                            "source": { "path": path },
                            "message": unbound_msg
                        }),
                    });
                }
                batch.remaining = batch.remaining.saturating_sub(1);
                batch.remaining == 0
            } else {
                false
            };
            if finished {
                if let Some(batch) = st.pending_bp_batches.remove(&req_seq) {
                    finish_bp_batch(dap_w, batch).await?;
                }
            }
        }
        "setBpLate" => mapped::on_late_bp_reply(st, dap_w, &meta, result).await?,
        "instrBp" => {
            st.instr_bp = result
                .and_then(|r| r.get("breakpointId"))
                .and_then(Value::as_str)
                .map(String::from);
        }
        "variables" => {
            let mut vars = Vec::new();
            if let Some(props) = result
                .and_then(|r| r.get("result"))
                .and_then(Value::as_array)
            {
                for p in props {
                    let Some(name) = p.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if name == "__proto__" {
                        continue;
                    }
                    if let Some(vobj) = p.get("value") {
                        let (val, vt, cref) = format_remote_object(st, vobj);
                        vars.push(json!({
                            "name": name,
                            "value": val,
                            "type": vt,
                            "variablesReference": cref
                        }));
                    }
                }
            }
            dap_w
                .send_response(req_seq, "variables", Ok(Some(json!({ "variables": vars }))))
                .await?;
        }
        "evaluate" => {
            if let Some(r_obj) = result.and_then(|r| r.get("result")) {
                let (val, vt, cref) = format_remote_object(st, r_obj);
                dap_w
                    .send_response(
                        req_seq,
                        "evaluate",
                        Ok(Some(json!({
                            "result": val,
                            "type": vt,
                            "variablesReference": cref
                        }))),
                    )
                    .await?;
            } else {
                dap_w
                    .send_response(req_seq, "evaluate", Err("evaluation failed".into()))
                    .await?;
            }
        }
        _ => {}
    }
    Ok(())
}
