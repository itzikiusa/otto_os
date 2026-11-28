//! Source-mapped breakpoints and frames for the built-in Node bridge (Node targets).
//!
//! V8 pauses before a script with a `sourceMappingURL` runs (the
//! `beforeScriptWithSourceMapExecution` instrumentation breakpoint). By then
//! `Debugger.scriptParsed` has delivered its map: the bridge sets the breakpoints of the
//! map's sources at their generated positions, drops the by-URL breakpoints of those
//! sources (they would bind generated lines), and resumes. That pause is on only while a
//! breakpoint may still be pending (`sync_instrumentation`): the round trip per script cost
//! about 0.4 s over 1,000 Vitest modules.

use std::io;
use std::path::Path;

use serde_json::{json, Value};
use tokio::io::AsyncWrite;

use super::cdp::InspectorWs;
use super::{file_url_to_path_in_cwd, sourcemap, NodeBridgeState};
use crate::dap::wire::DapWriter;

/// Where a paused CDP call frame is, in the original source when its script has a map:
/// `(path, 1-based line, 1-based column)`.
pub(super) fn frame_position(st: &NodeBridgeState, cf: &Value) -> (Option<String>, u64, u64) {
    let loc = cf.get("location");
    let sid = loc
        .and_then(|l| l.get("scriptId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let num = |k: &str| {
        loc.and_then(|l| l.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let (line, col) = (num("lineNumber"), num("columnNumber"));
    if let Some((src, l, c)) = st
        .source_maps
        .get(sid)
        .and_then(|m| m.original_for(line as u32, col as u32))
    {
        return (Some(src.to_string()), u64::from(l) + 1, u64::from(c) + 1);
    }
    let url = cf
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
        .map(String::from)
        .or_else(|| st.script_urls.get(sid).cloned())
        .unwrap_or_default();
    (
        file_url_to_path_in_cwd(&url, &st.workspace_cwd),
        line + 1,
        col + 1,
    )
}

/// The `(scriptId, generated line, generated column, original line)` (0-based) to bind
/// `path`'s 1-based `line` in each loaded script whose map names `path`.
pub(super) fn mapped_targets(
    st: &NodeBridgeState,
    path: &str,
    line: u32,
) -> Vec<(String, u32, u32)> {
    st.source_maps
        .iter()
        .filter_map(|(sid, m)| {
            m.generated_for(path, line.saturating_sub(1))
                .map(|(gl, gc, _)| (sid.clone(), gl, gc))
        })
        .collect()
}

/// The 1-based original line V8 bound a mapped breakpoint at (its `actualLocation`).
pub(super) fn bound_original_line(st: &NodeBridgeState, loc: Option<&Value>) -> Option<u32> {
    let loc = loc?;
    let sid = loc.get("scriptId").and_then(Value::as_str)?;
    let line = loc.get("lineNumber").and_then(Value::as_u64)? as u32;
    let col = loc.get("columnNumber").and_then(Value::as_u64).unwrap_or(0) as u32;
    let (_, l, _) = st.source_maps.get(sid)?.original_for(line, col)?;
    Some(l + 1)
}

/// `Debugger.scriptParsed` of a script with a source map: read the map, then bind the
/// breakpoints already set in its sources (the script has not run yet).
pub(super) async fn on_script_with_map<W: AsyncWrite + Unpin>(
    st: &mut NodeBridgeState,
    ws: &mut InspectorWs,
    dap_w: &mut DapWriter<W>,
    script_id: &str,
    url: &str,
    source_map_url: &str,
) -> io::Result<()> {
    // Dependencies' maps are never read: breakpoints go in the project's sources.
    if url.contains("/node_modules/") {
        return Ok(());
    }
    let Some(script_path) = file_url_to_path_in_cwd(url, &st.workspace_cwd) else {
        return Ok(());
    };
    let Some(map) = sourcemap::load(source_map_url, Path::new(&script_path))
        .and_then(|(json, base)| sourcemap::parse(&json, &base))
    else {
        return Ok(());
    };
    let with_bps: Vec<String> = map
        .sources
        .iter()
        .filter(|s| st.user_bps.get(*s).is_some_and(|b| !b.is_empty()))
        .cloned()
        .collect();
    st.mapped_sources.extend(map.sources.iter().cloned());
    st.source_maps.insert(script_id.to_string(), map);
    for path in with_bps {
        // A by-URL breakpoint of a mapped source binds the generated line: drop it.
        for bid in st.bp_ids_by_file.remove(&path).unwrap_or_default() {
            st.bp_meta_by_id.remove(&bid);
            let cid = st.alloc_cdp();
            ws.send_json(&json!({
                "id": cid,
                "method": "Debugger.removeBreakpoint",
                "params": { "breakpointId": bid }
            }))
            .await?;
        }
        let bps = st.user_bps.get(&path).cloned().unwrap_or_default();
        for bp in bps {
            let gen = st
                .source_maps
                .get(script_id)
                .and_then(|m| m.generated_for(&path, bp.line.saturating_sub(1)));
            let Some((gl, gc, _)) = gen else {
                send_bp_changed(dap_w, &path, bp.line, None).await?;
                continue;
            };
            let cid = st.alloc_cdp();
            st.pending_cdp
                .insert(cid, (0, "setBpLate".into(), format!("{}:{path}", bp.line)));
            ws.send_json(&json!({
                "id": cid,
                "method": "Debugger.setBreakpoint",
                "params": {
                    "location": { "scriptId": script_id, "lineNumber": gl, "columnNumber": gc },
                    "condition": bp.condition
                }
            }))
            .await?;
        }
    }
    Ok(())
}

/// Keep the pause before each source-mapped script only while a breakpoint may still be
/// pending, one in a file no loaded script's map has named yet: with no breakpoints, or all
/// of them bound, scripts load without it. Turned off once V8 has answered with its id.
pub(super) async fn sync_instrumentation(
    st: &mut NodeBridgeState,
    ws: &mut InspectorWs,
) -> io::Result<()> {
    let want = !st.is_browser_attach
        && st
            .user_bps
            .iter()
            .any(|(path, bps)| !bps.is_empty() && !st.mapped_sources.contains(path));
    if want && !st.instr_on {
        st.instr_on = true;
        let cid = st.alloc_cdp();
        st.pending_cdp
            .insert(cid, (0, "instrBp".into(), String::new()));
        ws.send_json(&json!({
            "id": cid,
            "method": "Debugger.setInstrumentationBreakpoint",
            "params": { "instrumentation": "beforeScriptWithSourceMapExecution" }
        }))
        .await?;
    } else if !want && st.instr_on {
        if let Some(bid) = st.instr_bp.take() {
            st.instr_on = false;
            let cid = st.alloc_cdp();
            ws.send_json(&json!({
                "id": cid,
                "method": "Debugger.removeBreakpoint",
                "params": { "breakpointId": bid }
            }))
            .await?;
        }
    }
    Ok(())
}

/// The reply to a `setBpLate`: record the breakpoint and tell the client where it bound.
pub(super) async fn on_late_bp_reply<W: AsyncWrite + Unpin>(
    st: &mut NodeBridgeState,
    dap_w: &mut DapWriter<W>,
    meta: &str,
    result: Option<&Value>,
) -> io::Result<()> {
    let Some((line, path)) = meta
        .split_once(':')
        .and_then(|(l, p)| Some((l.parse::<u32>().ok()?, p.to_string())))
    else {
        return Ok(());
    };
    let bid = result
        .and_then(|r| r.get("breakpointId"))
        .and_then(Value::as_str);
    let bound = bound_original_line(st, result.and_then(|r| r.get("actualLocation")));
    if let Some(b) = bid {
        st.mapped_bp_ids
            .entry(path.clone())
            .or_default()
            .push(b.to_string());
    }
    send_bp_changed(dap_w, &path, line, bid.and(bound)).await
}

/// A `breakpoint` `changed` event: bound at `bound` (a 1-based original line) or not.
pub(super) async fn send_bp_changed<W: AsyncWrite + Unpin>(
    dap_w: &mut DapWriter<W>,
    path: &str,
    line: u32,
    bound: Option<u32>,
) -> io::Result<()> {
    let bp = match bound {
        Some(b) => json!({
            "verified": true, "line": b, "originalLine": line, "source": { "path": path }
        }),
        None => json!({
            "verified": false, "line": line, "source": { "path": path },
            "message": "No code on this line in the loaded script"
        }),
    };
    dap_w
        .send_event(
            "breakpoint",
            Some(json!({ "reason": "changed", "breakpoint": bp })),
        )
        .await?;
    Ok(())
}
