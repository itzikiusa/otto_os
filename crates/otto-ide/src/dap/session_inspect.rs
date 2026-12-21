//! Breakpoint synchronization and `stopped` event stack/scope inspection for
//! [`super::session::DapManager`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::future::join_all;
use otto_core::{Error, Result};
use serde_json::{json, Value};

use super::adapters::{display_target_path, normalize_target_path};
use super::session::{ActiveConnection, DapWireClient, SessionEntry};
use super::session_inline::{
    fetch_scopes_with_variables, load_and_compute_inline_values, try_cached_ssh_inline_values,
};
use crate::types::{
    IdeBreakpoint, IdeDebugState, IdeInlineValue, IdeScope, IdeStackFrame, IdeStartDebugReq,
    IdeTargetSpec, IdeThreadInfo,
};

#[derive(Default)]
struct SyncedWireBreakpoints {
    by_path: HashMap<String, Vec<Value>>,
    break_on_exceptions: Option<bool>,
}

fn synced_bp_cache() -> &'static Mutex<HashMap<(String, usize), SyncedWireBreakpoints>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, usize), SyncedWireBreakpoints>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The family of source files a debug adapter for `language` sets breakpoints in
/// (one LLDB family for Rust, C/C++ and Zig); `None` when unknown.
pub(super) fn language_family(language: &str) -> Option<&'static str> {
    Some(match language {
        "go" => "go",
        "python" | "py" => "py",
        "rust" | "cpp" | "c" | "zig" => "native",
        "java" | "kotlin" | "scala" => "jvm",
        "javascript" | "typescript" | "node" | "browser" => "js",
        "csharp" | "unity" => "dotnet",
        "shell" | "bash" => "shell",
        _ => return None,
    })
}

/// `path` is a source file of a known family other than `family`.
pub(super) fn is_foreign_file(family: Option<&str>, path: &str) -> bool {
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    let file_family = match ext.to_ascii_lowercase().as_str() {
        "go" => "go",
        "py" | "pyi" => "py",
        "rs" | "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" | "m" | "mm" | "zig" => {
            "native"
        }
        "java" | "kt" | "kts" | "scala" | "groovy" => "jvm",
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "vue" | "svelte" => "js",
        "cs" => "dotnet",
        "sh" | "bash" | "zsh" => "shell",
        _ => return false,
    };
    family.is_some_and(|f| f != file_family)
}

/// `path` is `root` or inside it.
fn is_under(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The folder a session's breakpoints belong to: the deepest project folder of
/// the window holding its working directory (else its program's folder), else
/// that place itself.
pub(super) fn session_root(req: &IdeStartDebugReq) -> String {
    let t = &req.target;
    let place = match req.launch.cwd.as_deref().map(str::trim) {
        Some(cwd) if !cwd.is_empty() => cwd.to_string(),
        _ => std::path::Path::new(&req.launch.program)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| t.root.clone(), |p| p.to_string_lossy().into_owned()),
    };
    let place = normalize_target_path(t, &place);
    std::iter::once(t.root.clone())
        .chain(t.merged_extra_roots())
        .chain(req.project_folders.iter().cloned())
        .map(|r| normalize_target_path(t, &r))
        .filter(|r| !r.is_empty() && is_under(&place, r))
        .max_by_key(String::len)
        .unwrap_or(place)
}

/// Another live session's project folder holds `path` more closely than
/// `own` (nested folders: the deepest wins). A file in no session's folder is
/// routed by its language alone.
fn routed_elsewhere(peers: &[(Option<&str>, String)], own: &str, path: &str) -> bool {
    peers
        .iter()
        .filter(|(family, root)| !is_foreign_file(*family, path) && is_under(path, root))
        .map(|(_, root)| root)
        .max_by_key(|root| root.len())
        .is_some_and(|best| best != own)
}

pub(super) async fn sync_all_breakpoints(
    entry: &SessionEntry,
    conn: &ActiveConnection,
) -> Result<()> {
    let snap = entry.read_snapshot();
    let family = language_family(&snap.language);
    let mut bps = snap.breakpoints;
    let peers = entry.peer_roots();
    let target = entry
        .orig_req
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .target
        .clone();
    let temp_rtc = entry.temp_run_to_cursor.lock().ok().and_then(|g| g.clone());

    let mut by_file: BTreeMap<String, Vec<(Option<usize>, Value)>> = BTreeMap::new();
    if let Ok(prev_files) = conn.wire.bp_files.lock() {
        for f in prev_files.iter() {
            by_file.insert(f.clone(), Vec::new());
        }
    }

    for (idx, bp) in bps.iter_mut().enumerate() {
        bp.path = display_target_path(&target, &bp.path);
        let wire_path = normalize_target_path(&target, &bp.path);
        // Breakpoints are shared by every session: one in another language's
        // file, or in another session's project folder, is never sent here.
        if !bp.enabled
            || is_foreign_file(family, &bp.path)
            || routed_elsewhere(&peers, &entry.bp_root, &wire_path)
        {
            bp.verified = None;
            bp.message = None;
            continue;
        }
        let mut obj = json!({ "line": bp.line });
        if let Some(cond) = bp.condition.as_deref().filter(|s| !s.trim().is_empty()) {
            obj["condition"] = json!(cond);
        }
        if let Some(hit) = bp.hit_condition.as_deref().filter(|s| !s.trim().is_empty()) {
            obj["hitCondition"] = json!(hit);
        }
        if let Some(log) = bp.log_message.as_deref().filter(|s| !s.trim().is_empty()) {
            obj["logMessage"] = json!(log);
        }
        by_file.entry(wire_path).or_default().push((Some(idx), obj));
    }

    if let Some((rtc_path, rtc_line)) = temp_rtc {
        let list = by_file.entry(rtc_path).or_default();
        let already = list
            .iter()
            .any(|(_, v)| v.get("line").and_then(Value::as_u64) == Some(u64::from(rtc_line)));
        if !already {
            list.push((None, json!({ "line": rtc_line })));
        }
    }

    let snap_before = entry.read_snapshot();
    let is_starting = snap_before.state == IdeDebugState::Starting;
    let cache_key = (snap_before.id.clone(), Arc::as_ptr(&conn.wire) as usize);

    // Determine which files actually changed since the last sync on this wire so
    // toggling a breakpoint in one file doesn't resend `setBreakpoints` for every file.
    let mut dirty_by_file: BTreeMap<String, Vec<(Option<usize>, Value)>> = BTreeMap::new();
    let mut active_files = BTreeSet::new();
    let mut clean_display_paths: BTreeSet<String> = BTreeSet::new();
    let prev_exc_state: Option<bool> = {
        let mut guard = synced_bp_cache().lock().unwrap_or_else(|e| e.into_inner());
        if is_starting {
            guard.remove(&cache_key);
        }
        let prev = guard.get(&cache_key);
        for (path, indexed_bps) in by_file {
            if !indexed_bps.is_empty() {
                active_files.insert(path.clone());
            }
            let payload_bps: Vec<Value> = indexed_bps.iter().map(|(_, v)| v.clone()).collect();
            let unchanged = !is_starting
                && prev
                    .and_then(|s| s.by_path.get(&path))
                    .is_some_and(|old| *old == payload_bps);
            if unchanged {
                clean_display_paths.insert(display_target_path(&target, &path));
            } else {
                dirty_by_file.insert(path, indexed_bps);
            }
        }
        prev.and_then(|s| s.break_on_exceptions)
    };

    let mut adapter_bp_locs: HashMap<i64, (String, u32)> = conn
        .wire
        .bp_ids
        .lock()
        .map(|g| {
            g.iter()
                .filter(|(_, (p, _))| {
                    clean_display_paths.contains(&display_target_path(&target, p))
                })
                .map(|(&k, v)| (k, v.clone()))
                .collect()
        })
        .unwrap_or_default();

    let need_halt_resume = !dirty_by_file.is_empty()
        && snap_before.state == IdeDebugState::Running
        && snap_before.adapter == "dlv";
    if need_halt_resume {
        entry
            .suppress_transient_pause
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let halted_fut = entry.halted_notify.notified();
        if conn
            .wire
            .request("pause", Some(json!({ "threadId": 1 })))
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(750), halted_fut).await;
        }
    }

    // js-debug: every child target binds the breakpoint on its own, so one
    // connection's "not bound (yet)" never unverifies another's binding.
    let keep_verified = entry.targets.enabled();
    let can_parallel = !need_halt_resume && is_starting && dirty_by_file.len() > 1;
    let mut synced_updates: Vec<(String, Vec<Value>)> = Vec::with_capacity(dirty_by_file.len());

    if can_parallel {
        let mut tasks = Vec::with_capacity(dirty_by_file.len());
        for (path, indexed_bps) in dirty_by_file {
            let payload_bps: Vec<Value> = indexed_bps.iter().map(|(_, v)| v.clone()).collect();
            let req_payload = json!({
                "source": { "path": path },
                "breakpoints": payload_bps,
            });
            let wire = conn.wire.clone();
            tasks.push(async move {
                let res = wire.request("setBreakpoints", Some(req_payload)).await;
                (path, payload_bps, indexed_bps, res)
            });
        }
        for (path, payload_bps, indexed_bps, resp_res) in join_all(tasks).await {
            if resp_res.is_ok() {
                synced_updates.push((path, payload_bps));
            }
            apply_set_breakpoints_result(
                &mut bps,
                &mut adapter_bp_locs,
                &indexed_bps,
                resp_res,
                keep_verified,
            );
        }
    } else {
        for (path, indexed_bps) in dirty_by_file {
            let payload_bps: Vec<Value> = indexed_bps.iter().map(|(_, v)| v.clone()).collect();
            let req_payload = json!({
                "source": { "path": path },
                "breakpoints": payload_bps,
            });
            let mut resp_res = conn
                .wire
                .request("setBreakpoints", Some(req_payload.clone()))
                .await;
            if let Err(ref e) = resp_res {
                if !need_halt_resume
                    && snap_before.state == IdeDebugState::Running
                    && crate::scratches::contains_ascii_ci_lower(&e.to_string(), b"running")
                {
                    entry
                        .suppress_transient_pause
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    let halted_fut = entry.halted_notify.notified();
                    let _ = conn
                        .wire
                        .request("pause", Some(json!({ "threadId": 1 })))
                        .await;
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(750), halted_fut)
                        .await;
                    resp_res = conn.wire.request("setBreakpoints", Some(req_payload)).await;
                    entry
                        .suppress_transient_pause
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                    let _ = conn
                        .wire
                        .request("continue", Some(json!({ "threadId": 1 })))
                        .await;
                }
            }
            if resp_res.is_ok() {
                synced_updates.push((path, payload_bps));
            }
            apply_set_breakpoints_result(
                &mut bps,
                &mut adapter_bp_locs,
                &indexed_bps,
                resp_res,
                keep_verified,
            );
        }
    }

    if need_halt_resume {
        entry
            .suppress_transient_pause
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = conn
            .wire
            .request("continue", Some(json!({ "threadId": 1 })))
            .await;
    }
    if let Ok(mut prev_files) = conn.wire.bp_files.lock() {
        *prev_files = active_files;
    }
    if let Ok(mut locs) = conn.wire.bp_ids.lock() {
        *locs = adapter_bp_locs;
    }
    entry.mutate_and_broadcast(|snap| {
        snap.breakpoints = bps;
    });

    let break_exc = entry
        .break_on_exceptions
        .lock()
        .map(|g| *g)
        .unwrap_or(false);
    let exc_dirty = is_starting || prev_exc_state != Some(break_exc);
    if exc_dirty {
        let filters: Vec<String> = if break_exc {
            if conn.exception_filters.is_empty() {
                vec!["uncaught".into(), "all".into()]
            } else {
                conn.exception_filters.clone()
            }
        } else {
            Vec::new()
        };
        if break_exc || !conn.exception_filters.is_empty() {
            // `filterOptions` too (additive per DAP; ignored without
            // `supportsExceptionFilterOptions`): DotRush's monodbg reads only them.
            let filter_options: Vec<_> = filters.iter().map(|f| json!({ "filterId": f })).collect();
            let _ = conn
                .wire
                .request(
                    "setExceptionBreakpoints",
                    Some(json!({ "filters": filters, "filterOptions": filter_options })),
                )
                .await;
        }
        if snap_before.language == "zig" {
            let fn_bps = if break_exc {
                json!([
                    { "name": "debug.defaultPanic" },
                    { "name": "builtin.default_panic" },
                    { "name": "debug.panicImpl" }
                ])
            } else {
                json!([])
            };
            let _ = conn
                .wire
                .request(
                    "setFunctionBreakpoints",
                    Some(json!({ "breakpoints": fn_bps })),
                )
                .await;
        } else if matches!(snap_before.language.as_str(), "c" | "cpp")
            && !conn.exception_filters.iter().any(|f| f == "cpp_throw")
        {
            let fn_bps = if break_exc {
                json!([{ "name": "__cxa_throw" }])
            } else {
                json!([])
            };
            let _ = conn
                .wire
                .request(
                    "setFunctionBreakpoints",
                    Some(json!({ "breakpoints": fn_bps })),
                )
                .await;
        }
    }

    if !synced_updates.is_empty() || exc_dirty {
        if let Ok(mut guard) = synced_bp_cache().lock() {
            if guard.len() >= 64 && !guard.contains_key(&cache_key) {
                if let Some(k) = guard.keys().next().cloned() {
                    guard.remove(&k);
                }
            }
            let rec = guard.entry(cache_key).or_default();
            for (p, payload) in synced_updates {
                if payload.is_empty() {
                    rec.by_path.remove(&p);
                } else {
                    rec.by_path.insert(p, payload);
                }
            }
            rec.break_on_exceptions = Some(break_exc);
        }
    }
    Ok(())
}

/// Send the breakpoints to the session's connection and to each js-debug child
/// target. A child's failure (its process just exited) leaves the others alone.
pub(super) async fn sync_breakpoints_everywhere(entry: &SessionEntry) -> Result<()> {
    let root = entry.active_root();
    for child in entry.targets.connections() {
        let _ = sync_all_breakpoints(entry, &child).await;
    }
    match root {
        Ok(conn) => sync_all_breakpoints(entry, &conn).await,
        Err(_) => Ok(()),
    }
}

fn apply_set_breakpoints_result(
    bps: &mut [IdeBreakpoint],
    adapter_bp_locs: &mut std::collections::HashMap<i64, (String, u32)>,
    indexed_bps: &[(Option<usize>, Value)],
    resp_res: Result<super::wire::DapResponse>,
    keep_verified: bool,
) {
    match resp_res {
        Ok(resp) => {
            let ack_list = resp
                .body
                .as_ref()
                .and_then(|b| b.get("breakpoints"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (pos, (maybe_idx, _)) in indexed_bps.iter().enumerate() {
                let Some(bp_idx) = *maybe_idx else {
                    continue;
                };
                if let Some(ack) = ack_list.get(pos) {
                    let verified = ack.get("verified").and_then(Value::as_bool).unwrap_or(true);
                    if keep_verified && !verified && bps[bp_idx].verified == Some(true) {
                        if let Some(bp_id) = ack.get("id").and_then(Value::as_i64) {
                            adapter_bp_locs
                                .insert(bp_id, (bps[bp_idx].path.clone(), bps[bp_idx].line));
                        }
                        continue;
                    }
                    bps[bp_idx].verified = Some(verified);
                    bps[bp_idx].message = ack
                        .get("message")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        // js-debug's standalone server sends its untranslated key.
                        .map(|s| match s {
                            "breakpoint.provisionalBreakpoint" => "Unbound breakpoint".into(),
                            other => other.to_string(),
                        });
                    if verified {
                        if let Some(adj_ln) =
                            ack.get("line").and_then(Value::as_u64).filter(|&l| l > 0)
                        {
                            bps[bp_idx].line = adj_ln as u32;
                        }
                    }
                    if let Some(bp_id) = ack.get("id").and_then(Value::as_i64) {
                        adapter_bp_locs.insert(bp_id, (bps[bp_idx].path.clone(), bps[bp_idx].line));
                    }
                } else {
                    bps[bp_idx].verified = Some(true);
                }
            }
        }
        Err(err) => {
            let msg = err.to_string();
            for (maybe_idx, _) in indexed_bps {
                if let Some(bp_idx) = *maybe_idx {
                    if keep_verified && bps[bp_idx].verified == Some(true) {
                        continue;
                    }
                    bps[bp_idx].verified = Some(false);
                    bps[bp_idx].message = Some(msg.clone());
                }
            }
        }
    }
}

/// Apply asynchronous `"breakpoint"` DAP events (e.g. deferred verification in Go/JVM/JS).
pub(super) fn apply_breakpoint_event(
    entry: &SessionEntry,
    bp_ids: &std::sync::Mutex<std::collections::HashMap<i64, (String, u32)>>,
    body: &Value,
) {
    let Some(bp_obj) = body.get("breakpoint") else {
        return;
    };
    let Some(verified) = bp_obj.get("verified").and_then(Value::as_bool) else {
        return;
    };
    let bp_id = bp_obj.get("id").and_then(Value::as_i64);
    let line = bp_obj.get("line").and_then(Value::as_u64).map(|l| l as u32);
    let orig_line = bp_obj
        .get("originalLine")
        .and_then(Value::as_u64)
        .map(|l| l as u32);
    let message = bp_obj
        .get("message")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let raw_path = bp_obj
        .get("source")
        .and_then(|s| s.get("path"))
        .and_then(Value::as_str);
    let target = entry
        .orig_req
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .target
        .clone();
    let norm_path = raw_path.map(|p| normalize_target_path(&target, p));
    let disp_path = raw_path.map(|p| display_target_path(&target, p));
    let tracked_loc = bp_id.and_then(|id| bp_ids.lock().ok().and_then(|m| m.get(&id).cloned()));
    let keep_verified = entry.targets.enabled();

    let mut updated_loc: Option<(String, u32)> = None;
    entry.mutate_and_broadcast(|snap| {
        for bp in &mut snap.breakpoints {
            let matched_by_id = tracked_loc.as_ref().is_some_and(|(tp, tl)| {
                let bp_disp = display_target_path(&target, &bp.path);
                let tp_disp = display_target_path(&target, tp);
                (bp.path == *tp || bp_disp == tp_disp) && bp.line == *tl
            });
            let path_matches = match (disp_path.as_deref(), norm_path.as_deref()) {
                (Some(dp), Some(np)) => bp.path == dp || bp.path == np,
                (Some(dp), None) => bp.path == dp,
                (None, Some(np)) => bp.path == np,
                (None, None) => true,
            };
            let line_matches =
                line.is_some_and(|ln| bp.line == ln) || orig_line.is_some_and(|ol| bp.line == ol);
            if matched_by_id || (path_matches && line_matches) {
                if keep_verified && !verified && bp.verified == Some(true) {
                    continue;
                }
                bp.path = display_target_path(&target, &bp.path);
                bp.verified = Some(verified);
                if verified {
                    if let Some(ln) = line.filter(|&l| l > 0) {
                        bp.line = ln;
                    }
                    bp.message = message.clone();
                } else if message.is_some() {
                    bp.message = message.clone();
                }
                updated_loc = Some((bp.path.clone(), bp.line));
            }
        }
    });
    if let (Some(id), Some(loc)) = (bp_id, updated_loc) {
        if let Ok(mut locs) = bp_ids.lock() {
            locs.insert(id, loc);
        }
    }
}

pub(super) async fn handle_stopped_event(
    entry: &SessionEntry,
    conn: &ActiveConnection,
    reason: String,
    stopped_tid: Option<i64>,
) {
    let had_temp = entry
        .temp_run_to_cursor
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .is_some();
    if had_temp {
        let _ = sync_all_breakpoints(entry, conn).await;
    }

    let target = entry
        .orig_req
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .target
        .clone();
    // When the stopped event already identifies the thread, fetch threads and
    // top stack frames concurrently instead of two serial DAP round-trips.
    let (mut threads, active_tid, frames, top_ip) = if let Some(tid) = stopped_tid {
        let (threads_res, frames_res) = tokio::join!(
            fetch_threads(&conn.wire),
            fetch_stack_frames(&conn.wire, &target, tid)
        );
        let (frames, top_ip) = frames_res.unwrap_or_default();
        (threads_res.unwrap_or_default(), tid, frames, top_ip)
    } else {
        let threads = fetch_threads(&conn.wire).await.unwrap_or_default();
        let active_tid = threads.first().map(|t| t.id).unwrap_or(1);
        let (frames, top_ip) = fetch_stack_frames(&conn.wire, &target, active_tid)
            .await
            .unwrap_or_default();
        (threads, active_tid, frames, top_ip)
    };
    // The stopped thread leads the list: Delve lists parked runtime goroutines first.
    if let Some(i) = threads.iter().position(|t| t.id == active_tid) {
        threads[..=i].rotate_right(1);
    }
    let key = frames
        .first()
        .map(|f| (active_tid, frames.len(), f.path.clone(), f.line));
    let skip = match entry.last_bp_stop.lock() {
        Ok(mut last) => {
            let prev = last.take();
            match (key, top_ip) {
                (Some(key), Some(ip)) if reason == "breakpoint" => {
                    let skip = is_same_line_relocation(prev.as_ref(), &key, ip);
                    *last = Some((key, ip));
                    skip
                }
                _ => false,
            }
        }
        Err(_) => false,
    };
    if skip {
        let _ = conn
            .wire
            .request("continue", Some(json!({ "threadId": active_tid })))
            .await;
        return;
    }
    let selected_frame = top_source_frame(&frames);

    let (active_fid, paused_file, paused_line, scopes, inline_values, pending_inline) =
        if let Some(frame) = selected_frame {
            let scopes = fetch_scopes_with_variables(
                &conn.wire,
                frame.id,
                conn.wire.supports_variable_paging(),
            )
            .await
            .unwrap_or_default();
            let (inline, pending) =
                resolve_inline_for_publish(entry, frame.path.as_deref(), frame.line, &scopes).await;
            (
                Some(frame.id),
                frame.path.clone(),
                Some(frame.line),
                scopes,
                inline,
                pending,
            )
        } else {
            (None, None, None, Vec::new(), Vec::new(), None)
        };

    if entry.is_terminal() || conn.wire.is_retired() {
        return;
    }
    // OT-17.02: verify source bindings BEFORE publishing the Paused snapshot so
    // console hints, stale breakpoint annotations, and step preflight are ready
    // the moment the stop becomes visible (no race between pause and Step Over).
    let current_bps = entry.read_snapshot().breakpoints;
    let preflight_binding =
        compute_stop_source_binding(entry, &target, &frames, &current_bps).await;
    if entry.is_terminal() || conn.wire.is_retired() {
        return;
    }

    let async_scopes = pending_inline.as_ref().map(|_| scopes.clone());
    let stale_notice =
        "Source modified after build — rebuild or inspect matching revision before stepping";
    let root_path = std::path::Path::new(&target.root);
    let published = entry.mutate_and_broadcast(|snap| {
        if matches!(snap.state, IdeDebugState::Terminated | IdeDebugState::Error) {
            return;
        }
        snap.state = IdeDebugState::Paused;
        snap.stop_seq += 1;
        snap.stopped_reason = Some(reason);
        snap.active_thread_id = Some(active_tid);
        snap.active_frame_id = active_fid;
        snap.selected_frame_file = paused_file.clone();
        snap.selected_frame_line = paused_line;
        snap.paused_file = paused_file;
        snap.paused_line = paused_line;
        snap.threads = threads;
        snap.stack_frames = frames;
        snap.scopes = scopes;
        snap.inline_values = inline_values;
        if let Some((_, ref stale_set)) = preflight_binding {
            if !stale_set.is_empty() {
                for bp in &mut snap.breakpoints {
                    if bp.enabled
                        && bp.message.is_none()
                        && breakpoint_matches_stale(&bp.path, root_path, stale_set)
                    {
                        bp.message = Some(stale_notice.to_string());
                    }
                }
            }
        }
    });
    if published.state == IdeDebugState::Paused {
        if let Some((report, _)) = preflight_binding {
            record_stop_source_binding(entry, published.stop_seq, report);
        }
    }
    if let (Some((path, line)), Some(async_scopes)) = (pending_inline, async_scopes) {
        if published.state == IdeDebugState::Paused && published.active_frame_id == active_fid {
            spawn_async_inline_values(
                entry,
                Arc::clone(&conn.wire),
                published.stop_seq,
                active_fid,
                path,
                line,
                async_scopes,
            );
        }
    }
}

async fn compute_stop_source_binding(
    entry: &SessionEntry,
    target: &IdeTargetSpec,
    frames: &[IdeStackFrame],
    bps: &[crate::types::IdeBreakpoint],
) -> Option<(super::source_binding::SourceBindingReport, BTreeSet<String>)> {
    if target.kind != crate::types::IdeTargetKind::Local {
        return None;
    }
    let fp = entry
        .source_binding
        .read()
        .ok()
        .and_then(|g| g.fingerprint.clone());
    let fp = fp.filter(|f| f.has_verifiable_signal())?;

    let session_id = entry.read_snapshot().id;
    let root = target.root.clone();
    let frames_owned = frames.to_vec();
    let bps_owned = bps.to_vec();
    let report = tokio::task::spawn_blocking(move || {
        super::source_binding::verify_source_bindings(
            &session_id,
            Some(std::path::Path::new(&root)),
            &fp,
            &frames_owned,
            &bps_owned,
        )
    })
    .await
    .ok()?;
    let stale_set: BTreeSet<String> = report.stale_files.iter().cloned().collect();
    Some((report, stale_set))
}

fn record_stop_source_binding(
    entry: &SessionEntry,
    stop_seq: u32,
    report: super::source_binding::SourceBindingReport,
) {
    let mut warn_msg: Option<String> = None;
    if let Ok(mut binding) = entry.source_binding.write() {
        if report.overall_status == super::source_binding::SourceBindingStatus::Stale {
            if binding.last_warned_files != report.stale_files {
                binding.last_warned_files = report.stale_files.clone();
                if let Some(prompt) = &report.rebuild_prompt {
                    warn_msg = Some(format!("[source-binding] {}\n", prompt.message));
                }
            }
        } else {
            binding.last_warned_files.clear();
        }
        binding.verified_at_stop_seq = Some(stop_seq);
        binding.latest_report = Some(report);
    }

    if let Some(msg) = warn_msg {
        if let Some(arc) = entry.upgrade() {
            arc.append_output("console", msg);
        }
    }
}

fn breakpoint_matches_stale(
    bp_path: &str,
    workspace_root: &std::path::Path,
    stale_set: &BTreeSet<String>,
) -> bool {
    if stale_set.contains(bp_path) {
        return true;
    }
    let p = std::path::Path::new(bp_path);
    if let Ok(rel) = p.strip_prefix(workspace_root) {
        if stale_set.contains(&rel.to_string_lossy().replace('\\', "/")) {
            return true;
        }
    }
    false
}

pub(super) async fn select_frame_and_refresh(
    entry: &SessionEntry,
    conn: &ActiveConnection,
    thread_id: Option<i64>,
    frame_id: Option<i64>,
) -> Result<()> {
    if thread_id.is_none() && frame_id.is_none() {
        return Err(Error::Invalid(
            "either 'frame_id' or 'thread_id' is required for 'select_frame'".into(),
        ));
    }
    let target = entry
        .orig_req
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .target
        .clone();
    let snap = entry.read_snapshot();
    let effective_tid = thread_id.or(snap.active_thread_id).unwrap_or(1);
    let thread_changed = snap.active_thread_id != Some(effective_tid);

    let need_refetch_frames = (thread_id.is_some() && thread_id != snap.active_thread_id)
        || snap.stack_frames.is_empty()
        || frame_id.is_some_and(|fid| !snap.stack_frames.iter().any(|f| f.id == fid));

    let frames = if need_refetch_frames {
        fetch_stack_frames(&conn.wire, &target, effective_tid)
            .await?
            .0
    } else {
        snap.stack_frames
    };

    let frame = match frame_id {
        Some(fid) => frames
            .iter()
            .find(|f| f.id == fid)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("stack frame '{fid}' not found")))?,
        None => top_source_frame(&frames).ok_or_else(|| {
            Error::NotFound(format!(
                "no stack frames available on thread '{effective_tid}'"
            ))
        })?,
    };

    let scopes =
        fetch_scopes_with_variables(&conn.wire, frame.id, conn.wire.supports_variable_paging())
            .await?;
    let (inline_values, pending_inline) =
        resolve_inline_for_publish(entry, frame.path.as_deref(), frame.line, &scopes).await;
    // Execution stays where it stopped: only another thread has another stop
    // location (its own top frame). Selecting a caller frame moves the
    // selection, never `paused_file`/`paused_line`.
    let stop_frame = if thread_changed {
        top_source_frame(&frames)
    } else {
        None
    };

    let async_scopes = pending_inline.as_ref().map(|_| scopes.clone());
    let selected_fid = frame.id;
    let published = entry.mutate_and_broadcast(|s| {
        s.active_thread_id = Some(effective_tid);
        s.active_frame_id = Some(selected_fid);
        s.stack_frames = frames;
        if let Some(top) = stop_frame {
            s.paused_file = top.path;
            s.paused_line = Some(top.line);
        }
        s.selected_frame_file = frame.path;
        s.selected_frame_line = Some(frame.line);
        s.scopes = scopes;
        s.inline_values = inline_values;
    });
    if let (Some((path, line)), Some(async_scopes)) = (pending_inline, async_scopes) {
        if published.state == IdeDebugState::Paused
            && published.active_frame_id == Some(selected_fid)
        {
            spawn_async_inline_values(
                entry,
                Arc::clone(&conn.wire),
                published.stop_seq,
                Some(selected_fid),
                path,
                line,
                async_scopes,
            );
        }
    }
    Ok(())
}

async fn resolve_inline_for_publish(
    entry: &SessionEntry,
    path: Option<&str>,
    line: u32,
    scopes: &[IdeScope],
) -> (Vec<IdeInlineValue>, Option<(String, u32)>) {
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return (Vec::new(), None);
    };
    if !entry.is_ssh_target() {
        let inline = load_and_compute_inline_values(entry, Some(path), line, scopes).await;
        return (inline, None);
    }
    if let Some(cached) = try_cached_ssh_inline_values(entry, path, line, scopes) {
        return (cached, None);
    }
    (Vec::new(), Some((path.to_string(), line)))
}

fn spawn_async_inline_values(
    entry: &SessionEntry,
    wire: Arc<DapWireClient>,
    expected_stop_seq: u32,
    expected_frame_id: Option<i64>,
    path: String,
    line: u32,
    scopes: Vec<IdeScope>,
) {
    let Some(entry_arc) = entry.upgrade() else {
        return;
    };
    tokio::spawn(async move {
        if entry_arc.is_terminal() || wire.is_retired() {
            return;
        }
        let inline = load_and_compute_inline_values(&entry_arc, Some(&path), line, &scopes).await;
        if inline.is_empty() || entry_arc.is_terminal() || wire.is_retired() {
            return;
        }
        entry_arc.mutate_and_broadcast_if(|snap| {
            if matches!(snap.state, IdeDebugState::Terminated | IdeDebugState::Error)
                || snap.state != IdeDebugState::Paused
                || snap.stop_seq != expected_stop_seq
                || snap.active_frame_id != expected_frame_id
            {
                return false;
            }
            snap.inline_values = inline;
            true
        });
    });
}

/// The first frame that has a source file (else the first frame): where a
/// thread is stopped as far as the editor can show it.
fn top_source_frame(frames: &[IdeStackFrame]) -> Option<IdeStackFrame> {
    frames
        .iter()
        .find(|f| f.path.as_deref().is_some_and(|p| !p.is_empty()))
        .or_else(|| frames.first())
        .cloned()
}

async fn fetch_threads(wire: &DapWireClient) -> Result<Vec<IdeThreadInfo>> {
    let resp = wire.request("threads", Some(json!({}))).await?;
    let arr = resp
        .body
        .as_ref()
        .and_then(|b| b.get("threads"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .filter_map(|t| {
            let id = t.get("id").and_then(Value::as_i64)?;
            let name = t
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Thread")
                .to_string();
            Some(IdeThreadInfo { id, name })
        })
        .collect())
}

/// Where a breakpoint stop happened: thread, stack depth, top frame file and line.
pub(super) type BpStopKey = (i64, usize, Option<String>, u32);

/// A line holding a macro (`println!`, `assert_eq!`) compiles to several breakpoint
/// locations in one function, and lldb stops at each: Continue looked stuck on that
/// line. A stop is such a relocation when it follows a breakpoint stop at the same
/// place and depth at a HIGHER address; a loop coming back to the line restarts at
/// its first (lowest) address, so it still stops.
pub(super) fn is_same_line_relocation(
    prev: Option<&(BpStopKey, u64)>,
    key: &BpStopKey,
    ip: u64,
) -> bool {
    prev.is_some_and(|(k, prev_ip)| k == key && ip > *prev_ip)
}

/// The thread's frames and the top frame's instruction pointer, when the adapter
/// reports one.
async fn fetch_stack_frames(
    wire: &DapWireClient,
    target: &IdeTargetSpec,
    thread_id: i64,
) -> Result<(Vec<IdeStackFrame>, Option<u64>)> {
    let resp = wire
        .request(
            "stackTrace",
            Some(json!({ "threadId": thread_id, "startFrame": 0, "levels": 32 })),
        )
        .await?;
    let arr = resp
        .body
        .as_ref()
        .and_then(|b| b.get("stackFrames"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let top_ip = arr
        .first()
        .and_then(|f| f.get("instructionPointerReference"))
        .and_then(Value::as_str)
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
    let frames = arr
        .into_iter()
        .filter_map(|f| {
            let id = f.get("id").and_then(Value::as_i64)?;
            let name = f
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("(frame)")
                .to_string();
            let path = f
                .get("source")
                .and_then(|s| s.get("path"))
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())
                .map(|p| display_target_path(target, p));
            let line = f.get("line").and_then(Value::as_u64).unwrap_or(1) as u32;
            let column = f.get("column").and_then(Value::as_u64).unwrap_or(1) as u32;
            let instruction_pointer_reference = f
                .get("instructionPointerReference")
                .and_then(Value::as_str)
                .map(String::from);
            Some(IdeStackFrame {
                id,
                name,
                path,
                line,
                column,
                instruction_pointer_reference,
            })
        })
        .collect();
    Ok((frames, top_ip))
}

#[cfg(test)]
mod breakpoint_relocation_tests {
    use super::*;
    use crate::dap::session::DapStartContext;
    use crate::dap::wire::DapResponse;
    use crate::types::{IdeStartDebugReq, IdeTargetSpec};

    #[test]
    fn apply_breakpoint_event_relocates_deferred_unbound_breakpoint_by_id_and_original_line() {
        let bp_path = "/ws/src/app.js".to_string();
        let req = IdeStartDebugReq {
            target: IdeTargetSpec::local("/ws"),
            language: "browser".into(),
            breakpoints: vec![IdeBreakpoint {
                path: bp_path.clone(),
                line: 10,
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let entry = SessionEntry::new(
            1,
            (
                "s1".into(),
                "Browser".into(),
                "browser".into(),
                "node-inspector-dap".into(),
            ),
            Vec::new(),
            req,
            DapStartContext::default(),
        );
        let mut bps = entry.read_snapshot().breakpoints;
        let mut locs = std::collections::HashMap::new();
        let indexed = vec![(Some(0usize), json!({ "line": 10 }))];
        let unbound_resp = DapResponse {
            seq: 1,
            request_seq: 1,
            success: true,
            command: "setBreakpoints".into(),
            message: None,
            body: Some(json!({
                "breakpoints": [{
                    "id": 42,
                    "verified": false,
                    "line": 10,
                    "source": { "path": bp_path },
                    "message": "Unbound: waiting for script"
                }]
            })),
        };
        apply_set_breakpoints_result(&mut bps, &mut locs, &indexed, Ok(unbound_resp), false);
        assert_eq!(bps[0].verified, Some(false));
        assert_eq!(locs.get(&42), Some(&(bp_path.clone(), 10)));
        entry.mutate_and_broadcast(|snap| snap.breakpoints = bps);
        let locs = std::sync::Mutex::new(locs);

        // BUG3-10: Deferred CDP relocation to line 15 arrives with id=42 (no match on line 10!).
        apply_breakpoint_event(
            &entry,
            &locs,
            &json!({
                "reason": "changed",
                "breakpoint": {
                    "id": 42,
                    "verified": true,
                    "line": 15,
                    "source": { "path": bp_path }
                }
            }),
        );
        let snap = entry.read_snapshot();
        assert_eq!(
            snap.breakpoints[0].verified,
            Some(true),
            "BUG3-10: relocated breakpoint must become verified"
        );
        assert_eq!(
            snap.breakpoints[0].line, 15,
            "BUG3-10: relocated breakpoint must update to resolved executable line 15"
        );
        assert_eq!(
            snap.breakpoints[0].message, None,
            "BUG3-10: stale Unbound message must be cleared once verified"
        );
    }

    #[tokio::test]
    async fn ssh_stop_publishes_immediately_when_cold_and_uses_cache_when_warm() {
        use crate::dap::session::DapWireClient;
        use crate::dap::wire::{DapMessage, DapReader, DapWriter};
        use crate::dap::BridgeGuard;
        use crate::types::IdeTargetKind;

        let mut target = IdeTargetSpec::local("/remote");
        target.kind = IdeTargetKind::Ssh;
        let req = IdeStartDebugReq {
            target,
            language: "python".into(),
            ..Default::default()
        };
        let entry = SessionEntry::new(
            1,
            (
                "s_ssh".into(),
                "SSH".into(),
                "python".into(),
                "debugpy".into(),
            ),
            Vec::new(),
            req,
            DapStartContext::default(),
        );

        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (ev_tx, _ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = ActiveConnection {
            wire: DapWireClient::spawn(Box::new(cr), Box::new(cw), ev_tx),
            guard: BridgeGuard::new(),
            supports_terminate: false,
            supports_set_variable: false,
            exception_filters: Vec::new(),
            attached: false,
        };

        let srv = tokio::spawn(async move {
            let (sr, sw) = tokio::io::split(server_io);
            let mut r = DapReader::new(sr);
            let mut w = DapWriter::new(sw);
            while let Ok(Some(DapMessage::Request(req))) = r.next_message().await {
                let body = match req.command.as_str() {
                    "threads" => json!({ "threads": [{ "id": 1, "name": "main" }] }),
                    "stackTrace" => json!({
                        "stackFrames": [{
                            "id": 10,
                            "name": "work",
                            "source": { "path": "/remote/app.py" },
                            "line": 2,
                            "column": 1
                        }]
                    }),
                    "scopes" => json!({
                        "scopes": [{ "name": "Locals", "variablesReference": 100, "expensive": false }]
                    }),
                    "variables" => json!({
                        "variables": [{ "name": "x", "value": "42", "variablesReference": 0 }]
                    }),
                    _ => json!({}),
                };
                if w.send_response(req.seq, &req.command, Ok(Some(body)))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        handle_stopped_event(&entry, &conn, "breakpoint".into(), Some(1)).await;
        let cold_snap = entry.read_snapshot();
        assert_eq!(cold_snap.state, IdeDebugState::Paused);
        assert_eq!(cold_snap.stop_seq, 1);
        assert_eq!(cold_snap.paused_line, Some(2));
        assert!(cold_snap.inline_values.is_empty());

        entry.insert_cached_source(
            "/remote/app.py".into(),
            1,
            None,
            Arc::new("def work():\n    x = 42\n    return x\n".into()),
        );
        handle_stopped_event(&entry, &conn, "step".into(), Some(1)).await;
        let warm_snap = entry.read_snapshot();
        assert_eq!(warm_snap.stop_seq, 2);
        assert!(warm_snap
            .inline_values
            .iter()
            .any(|iv| iv.line == 2 && iv.name == "x" && iv.value == "42"));

        conn.shutdown_immediately();
        srv.abort();
    }
}
