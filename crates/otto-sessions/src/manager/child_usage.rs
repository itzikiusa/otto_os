//! Terminal-reply filtering for `CaptureProbe` + live open-FD primary capture
//! and descendant child-agent usage attribution (`session_usage_links`).
//!
//! Covers two classes of sessions that previously missed Otto attribution:
//! 1. Primary `agy` / `codex` PTY sessions whose initial 180s capture window
//!    was triggered prematurely by xterm terminal replies (DA1/DSR/OSC/focus)
//!    before the user submitted their first prompt, or whose eager rollout
//!    predated `first_at`.
//! 2. Child agent CLI processes spawned INSIDE any Otto session — e.g. a
//!    Claude Code session running 20 parallel `codex exec` review workers, or
//!    an agent spawning a nested `agy`/`claude`/`codex` subprocess.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use otto_core::domain::SessionKind;
use otto_core::Id;

use super::{codex_sessions_root, persist_transcript_path, recent_codex_rollouts, SessionManager};
use crate::agy::{agy_cli_root, scan_agy_conversation};
use crate::nested::{
    claude_transcript_in_window, process_cwd, process_table_for_roots, ProcessIndex,
};
use crate::nested_open_fds::{
    agy_conversation_ids_from_paths, claude_session_ids_from_paths, codex_session_ids_from_paths,
    open_paths_for_pid,
};

/// Returns `true` when `data` consists solely of terminal control / query
/// response escape sequences (DA1/DA2 `\x1b[?...c`, `\x1b[>...c`, CPR/DSR
/// `\x1b[...R`/`\x1b[...n`, OSC color replies `\x1b]...\x07`/`\x1b\\`, focus
/// in/out `\x1b[I`/`\x1b[O`, kitty keyboard / DECRQM responses) with no
/// human-typed characters or newlines.
///
/// Xterm.js sends these immediately on terminal attach; treating them as "first
/// user input" started the 180s capture clock minutes before the user actually
/// typed or submitted a prompt.
pub(super) fn is_terminal_control_reply(data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    let mut i = 0;
    let mut saw_seq = false;
    while i < data.len() {
        if data[i] != 0x1b {
            return false;
        }
        if i + 1 >= data.len() {
            return false;
        }
        match data[i + 1] {
            b'[' => {
                // CSI sequence: \x1b[ <params 0x30-0x3f>* <intermediates 0x20-0x2f>* <final 0x40-0x7e>
                let mut j = i + 2;
                while j < data.len() && (0x20..=0x3f).contains(&data[j]) {
                    j += 1;
                }
                if j >= data.len() || !(0x40..=0x7e).contains(&data[j]) {
                    return false;
                }
                let final_byte = data[j];
                // Only treat terminal query replies & focus notifications as
                // non-user control bytes (NOT arrow/editing keys like A/B/C/D/~).
                let is_reply = matches!(
                    final_byte,
                    b'c' | b'R' | b'n' | b'I' | b'O' | b'y' | b'u' | b't'
                );
                if !is_reply {
                    return false;
                }
                saw_seq = true;
                i = j + 1;
            }
            b']' => {
                // OSC sequence terminated by BEL (0x07) or ST (\x1b\\).
                let mut j = i + 2;
                let mut closed = false;
                while j < data.len() {
                    if data[j] == 0x07 {
                        j += 1;
                        closed = true;
                        break;
                    }
                    if data[j] == 0x1b && j + 1 < data.len() && data[j + 1] == b'\\' {
                        j += 2;
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                if !closed {
                    return false;
                }
                saw_seq = true;
                i = j;
            }
            b'P' | b'_' | b'^' => {
                // DCS / APC / PM reply terminated by ST (\x1b\\).
                let mut j = i + 2;
                let mut closed = false;
                while j + 1 < data.len() {
                    if data[j] == 0x1b && data[j + 1] == b'\\' {
                        j += 2;
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                if !closed {
                    return false;
                }
                saw_seq = true;
                i = j;
            }
            _ => return false,
        }
    }
    saw_seq
}

/// Read `session_meta` from a Codex rollout file (accepting BOTH `codex-tui`
/// interactive sessions AND `codex_exec` / `exec` non-interactive child runs,
/// while still excluding subagent threads whose parent_thread_id already links
/// them through `codex_parents`).
pub(super) fn codex_any_top_level_rollout_match(
    path: &Path,
    cwd: &str,
) -> Option<(String, SystemTime)> {
    use std::io::BufRead;
    let file = std::fs::File::open(path).ok()?;
    let mut first = String::new();
    std::io::BufReader::new(file).read_line(&mut first).ok()?;
    let v: serde_json::Value = serde_json::from_str(first.trim()).ok()?;
    if v.get("type").and_then(|t| t.as_str()) != Some("session_meta") {
        return None;
    }
    let p = v.get("payload")?;
    if p.get("cwd").and_then(|c| c.as_str()) != Some(cwd) {
        return None;
    }
    let originator = p.get("originator").and_then(|o| o.as_str());
    let thread_source = p.get("thread_source").and_then(|t| t.as_str());
    let source_str = p.get("source").and_then(|s| s.as_str());
    // Exclude subagent threads (which have `source: {"subagent": ...}`).
    if p.get("source").is_some_and(|s| s.is_object()) {
        return None;
    }
    let is_tui = originator == Some("codex-tui") && thread_source == Some("user");
    let is_exec = originator == Some("codex_exec") || source_str == Some("exec");
    if !is_tui && !is_exec {
        return None;
    }
    let session_id = p
        .get("session_id")
        .or_else(|| p.get("id"))
        .and_then(|s| s.as_str())?
        .to_string();
    let mtime = std::fs::metadata(path).ok()?.modified().ok()?;
    Some((session_id, mtime))
}

fn discover_codex_child_rollouts(root: &Path, cwd: &str, floor: SystemTime) -> Vec<String> {
    recent_codex_rollouts(root, floor)
        .into_iter()
        .filter_map(|p| codex_any_top_level_rollout_match(&p, cwd).map(|(sid, _)| sid))
        .collect()
}

struct ChildCodexGroup {
    otto_session_id: Id,
    workspace_id: Id,
    codex_root: PathBuf,
    earliest_started: SystemTime,
}

impl SessionManager {
    /// Combined 5s tick invoked by `otto-server`'s `nested-agent-capture` loop:
    /// runs fast child/live open-FD attribution every tick, and shell nested
    /// agent capture every 6th tick (~30s).
    pub async fn run_nested_and_child_capture_tick(&self, tick: u64) {
        let links = self.capture_child_usage_links().await;
        if links > 0 {
            tracing::info!("recorded {links} live/child provider usage attribution link(s)");
        }
        if tick.is_multiple_of(6) {
            let n = self.capture_nested_agents().await;
            if n > 0 {
                tracing::info!("captured {n} nested agent conversation(s) in shell session(s)");
            }
        }
    }

    /// Periodic fast sweep (every ~5s):
    /// 1. For any live `agy` or `codex` session still lacking a
    ///    `provider_session_id`, inspect the live PTY process's open FDs
    ///    (macOS zero-subprocess `PROC_PIDLISTFDS`) and claim its exact
    ///    conversation/session ID immediately.
    /// 2. For EVERY live Otto session (`claude`, `codex`, `agy`, `shell`, etc.),
    ///    walk its descendant processes for child `codex` (including `codex exec`),
    ///    `agy`, and `claude` invocations and persist durable attribution links
    ///    in `session_usage_links` so "Only Otto" captures all child agent usage.
    pub async fn capture_child_usage_links(&self) -> usize {
        let snapshot: Vec<(Id, u32)> = self
            .live
            .iter()
            .filter_map(|e| e.value().pid().map(|pid| (e.key().clone(), pid)))
            .collect();
        if snapshot.is_empty() {
            return 0;
        }
        let roots: Vec<u32> = snapshot.iter().map(|(_, pid)| *pid).collect();
        let table = tokio::task::spawn_blocking(move || process_table_for_roots(&roots))
            .await
            .unwrap_or_default();
        let proc_index = ProcessIndex::new(&table);

        // Precompute descendants ONCE per live session (avoiding duplicate walks)
        // and collect every PID whose open FDs / cwd we need in ONE single
        // `spawn_blocking` batch per tick instead of N+M spawns.
        struct LiveEntry {
            id: Id,
            root_pid: u32,
            descendants: Vec<(crate::nested::ProcInfo, &'static str)>,
        }
        let entries: Vec<LiveEntry> = snapshot
            .into_iter()
            .map(|(id, root_pid)| {
                let descendants = proc_index.find_all_nested_agents(root_pid);
                LiveEntry {
                    id,
                    root_pid,
                    descendants,
                }
            })
            .collect();

        // Batch-load all live sessions in one query (C2-03), keeping both Agent
        // and Shell sessions so CLIs invoked inside Otto shell terminals are
        // attributed too (B2-RC-13).
        let ids: Vec<Id> = entries.iter().map(|e| e.id.clone()).collect();
        let fetched = self.repo.get_many(&ids).await.unwrap_or_default();
        let mut sessions_by_id: HashMap<Id, otto_core::domain::Session> =
            HashMap::with_capacity(entries.len());
        let mut fd_pids: HashSet<u32> = HashSet::new();
        let mut cwd_pids: HashSet<u32> = HashSet::new();
        for e in &entries {
            let Some(session) = fetched.get(&e.id) else {
                continue;
            };
            if !is_usage_tracked_kind(session.kind) {
                continue;
            }
            let primary_family = if session.kind == SessionKind::Agent {
                self.cli_family(&session.provider)
            } else {
                String::new()
            };
            if session.kind == SessionKind::Agent
                && session.provider_session_id.is_none()
                && matches!(primary_family.as_str(), "agy" | "codex")
            {
                fd_pids.insert(e.root_pid);
            }
            for (proc, fam) in &e.descendants {
                fd_pids.insert(proc.pid);
                if *fam == "codex"
                    || (*fam == "agy" && primary_family != "agy")
                    || (*fam == "claude" && primary_family != "claude")
                {
                    cwd_pids.insert(proc.pid);
                }
            }
            sessions_by_id.insert(e.id.clone(), session.clone());
        }

        if fd_pids.is_empty() && cwd_pids.is_empty() {
            return 0;
        }

        // Single batched blocking call for ALL open-FD and process-cwd syscalls this tick.
        let (open_paths_by_pid, cwds_by_pid) = tokio::task::spawn_blocking(move || {
            let mut paths_map: HashMap<u32, Vec<PathBuf>> = HashMap::with_capacity(fd_pids.len());
            for pid in fd_pids {
                paths_map.insert(pid, open_paths_for_pid(pid));
            }
            let mut cwd_map: HashMap<u32, String> = HashMap::with_capacity(cwd_pids.len());
            for pid in cwd_pids {
                if let Some(c) = process_cwd(pid) {
                    let canon = std::fs::canonicalize(&c)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or(c);
                    cwd_map.insert(pid, canon);
                }
            }
            (paths_map, cwd_map)
        })
        .await
        .unwrap_or_default();

        let extract_ids = |pid: u32, fam: &str| -> Vec<String> {
            let Some(paths) = open_paths_by_pid.get(&pid) else {
                return Vec::new();
            };
            match fam {
                "agy" => agy_conversation_ids_from_paths(paths),
                "codex" => codex_session_ids_from_paths(paths),
                "claude" => claude_session_ids_from_paths(paths),
                _ => Vec::new(),
            }
        };

        let mut recorded = 0usize;
        let mut codex_by_cwd: HashMap<String, Option<ChildCodexGroup>> = HashMap::new();
        let mut claimed_base: Option<HashSet<String>> = None;
        let mut claimed_by_family: HashMap<&'static str, HashSet<String>> = HashMap::new();

        for e in entries {
            let Some(session) = sessions_by_id.get(&e.id) else {
                continue;
            };
            let primary_family = if session.kind == SessionKind::Agent {
                self.cli_family(&session.provider)
            } else {
                String::new()
            };
            let mut own_psid = session.provider_session_id.clone();

            // (1) Live primary open-FD capture for uncaptured `agy`/`codex` agent sessions.
            if session.kind == SessionKind::Agent
                && own_psid.is_none()
                && matches!(primary_family.as_str(), "agy" | "codex")
            {
                let fam_static: &'static str = if primary_family == "agy" {
                    "agy"
                } else {
                    "codex"
                };
                let mut found_ids = extract_ids(e.root_pid, fam_static);
                for (proc, fam) in &e.descendants {
                    if *fam == fam_static {
                        for cid in extract_ids(proc.pid, fam_static) {
                            if !found_ids.contains(&cid) {
                                found_ids.push(cid);
                            }
                        }
                    }
                }
                if let Some(psid) = self
                    .pick_unclaimed_primary_id(
                        &e.id,
                        fam_static,
                        &session.cwd,
                        &found_ids,
                        &mut claimed_base,
                        &mut claimed_by_family,
                    )
                    .await
                {
                    let _guard = self.codex_capture_lock.lock().await;
                    if let Ok(cur) = self.repo.get(&e.id).await {
                        if cur.provider_session_id.is_none()
                            && self.repo.set_provider_session(&e.id, &psid).await.is_ok()
                        {
                            persist_transcript_path(
                                &self.repo,
                                &e.id,
                                fam_static,
                                &session.cwd,
                                &psid,
                                self.transcript_roots_for(session),
                            )
                            .await;
                            self.capture_probes.remove(&e.id);
                            if let Some(base) = claimed_base.as_mut() {
                                base.insert(psid.clone());
                            }
                            if let Some(set) = claimed_by_family.get_mut(fam_static) {
                                set.insert(psid.clone());
                            }
                            own_psid = Some(psid.clone());
                            recorded += 1;
                            tracing::info!(
                                session = %e.id,
                                provider = %primary_family,
                                provider_session = %psid,
                                "captured primary provider session id via live open FDs"
                            );
                        }
                    }
                }
            }

            // (2) Descendant child agents spawned inside this Otto session.
            if e.descendants.is_empty() {
                continue;
            }
            let codex_root = self.codex_root_for(session);
            let transcript_roots = self.transcript_roots_for(session);

            for (proc, child_family) in e.descendants {
                for cid in extract_ids(proc.pid, child_family) {
                    if should_skip_child_id(own_psid.as_deref(), &cid) {
                        continue;
                    }
                    if self
                        .repo
                        .record_usage_link(
                            &session.id,
                            &session.workspace_id,
                            child_family,
                            child_family,
                            &cid,
                        )
                        .await
                        .unwrap_or(false)
                    {
                        recorded += 1;
                    }
                }

                // For child `codex` processes (especially `codex exec` which may
                // close its rollout FD between flushes), also collect by cwd.
                if child_family == "codex" {
                    let cwd = cwds_by_pid
                        .get(&proc.pid)
                        .cloned()
                        .unwrap_or_else(|| session.cwd.clone());
                    match codex_by_cwd.get_mut(&cwd) {
                        None => {
                            codex_by_cwd.insert(
                                cwd,
                                Some(ChildCodexGroup {
                                    otto_session_id: session.id.clone(),
                                    workspace_id: session.workspace_id.clone(),
                                    codex_root: codex_root.clone(),
                                    earliest_started: proc.started,
                                }),
                            );
                        }
                        Some(Some(group)) if group.otto_session_id == session.id => {
                            if proc.started < group.earliest_started {
                                group.earliest_started = proc.started;
                            }
                        }
                        Some(slot) => {
                            *slot = None;
                        }
                    }
                } else if child_family == "agy" && primary_family != "agy" {
                    let claimed = self
                        .ensure_claimed_for_family(&mut claimed_base, &mut claimed_by_family, "agy")
                        .await;
                    let cwd = cwds_by_pid
                        .get(&proc.pid)
                        .cloned()
                        .unwrap_or_else(|| session.cwd.clone());
                    let floor = proc
                        .started
                        .checked_sub(Duration::from_secs(10))
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    let claimed_snap = claimed.clone();
                    let found = tokio::task::spawn_blocking(move || {
                        let set: HashSet<&str> = claimed_snap.iter().map(String::as_str).collect();
                        scan_agy_conversation(&agy_cli_root(), &cwd, floor, &set)
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(cid) = found {
                        if self
                            .repo
                            .record_usage_link(
                                &session.id,
                                &session.workspace_id,
                                "agy",
                                "agy",
                                &cid,
                            )
                            .await
                            .unwrap_or(false)
                        {
                            if let Some(set) = claimed_by_family.get_mut("agy") {
                                set.insert(cid);
                            }
                            recorded += 1;
                        }
                    }
                } else if child_family == "claude" && primary_family != "claude" {
                    let claimed = self
                        .ensure_claimed_for_family(
                            &mut claimed_base,
                            &mut claimed_by_family,
                            "claude",
                        )
                        .await;
                    let cwd = cwds_by_pid
                        .get(&proc.pid)
                        .cloned()
                        .unwrap_or_else(|| session.cwd.clone());
                    let roots_clone = transcript_roots.clone();
                    let started = proc.started;
                    let claimed_snap = claimed.clone();
                    let found = tokio::task::spawn_blocking(move || {
                        let set: HashSet<&str> = claimed_snap.iter().map(String::as_str).collect();
                        claude_transcript_in_window(&roots_clone, &cwd, started, &set)
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(cid) = found {
                        if self
                            .repo
                            .record_usage_link(
                                &session.id,
                                &session.workspace_id,
                                "claude",
                                "claude",
                                &cid,
                            )
                            .await
                            .unwrap_or(false)
                        {
                            if let Some(set) = claimed_by_family.get_mut("claude") {
                                set.insert(cid);
                            }
                            recorded += 1;
                        }
                    }
                }
            }
        }

        // Resolve unambiguous single-owner child `codex` / `codex exec` groups.
        if codex_by_cwd.values().any(Option::is_some) {
            let mut claimed: HashSet<String> = self
                .ensure_claimed_for_family(&mut claimed_base, &mut claimed_by_family, "codex")
                .await
                .clone();
            let default_root = codex_sessions_root();
            for (cwd, group) in codex_by_cwd {
                let Some(group) = group else { continue };
                let floor = group
                    .earliest_started
                    .checked_sub(Duration::from_secs(10))
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let root1 = group.codex_root.clone();
                let root2 = default_root.clone();
                let cwd_b = cwd.clone();
                let mut candidates = tokio::task::spawn_blocking(move || {
                    let mut out = discover_codex_child_rollouts(&root1, &cwd_b, floor);
                    if root2 != root1 {
                        for id in discover_codex_child_rollouts(&root2, &cwd_b, floor) {
                            if !out.contains(&id) {
                                out.push(id);
                            }
                        }
                    }
                    out
                })
                .await
                .unwrap_or_default();
                candidates.retain(|sid| !claimed.contains(sid));
                for sid in candidates {
                    if self
                        .repo
                        .record_usage_link(
                            &group.otto_session_id,
                            &group.workspace_id,
                            "codex",
                            "codex",
                            &sid,
                        )
                        .await
                        .unwrap_or(false)
                    {
                        claimed.insert(sid);
                        recorded += 1;
                    }
                }
            }
        }

        recorded
    }

    async fn ensure_claimed_for_family<'a>(
        &self,
        base_cache: &mut Option<HashSet<String>>,
        by_family: &'a mut HashMap<&'static str, HashSet<String>>,
        family: &'static str,
    ) -> &'a HashSet<String> {
        if !by_family.contains_key(family) {
            let base = match base_cache {
                Some(c) => c,
                None => {
                    let set: HashSet<String> = self
                        .repo
                        .provider_session_ids()
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    base_cache.insert(set)
                }
            };
            let mut combined = base.clone();
            combined.extend(
                self.repo
                    .linked_provider_session_ids(family)
                    .await
                    .unwrap_or_default(),
            );
            by_family.insert(family, combined);
        }
        &by_family[family]
    }

    async fn pick_unclaimed_primary_id(
        &self,
        _session_id: &Id,
        family: &'static str,
        _cwd: &str,
        found_ids: &[String],
        claimed_base: &mut Option<HashSet<String>>,
        claimed_by_family: &mut HashMap<&'static str, HashSet<String>>,
    ) -> Option<String> {
        if found_ids.is_empty() {
            return None;
        }
        let claimed = self
            .ensure_claimed_for_family(claimed_base, claimed_by_family, family)
            .await;
        let unclaimed: Vec<&String> = found_ids
            .iter()
            .filter(|id| !claimed.contains(id.as_str()))
            .collect();
        if unclaimed.len() == 1 {
            Some(unclaimed[0].clone())
        } else {
            None
        }
    }
}

/// Session kinds eligible for nested-CLI usage attribution (agent sessions,
/// plain shell terminals which use `SessionKind::Agent`, and local connection
/// terminals where a person invokes `claude`/`codex`/`agy`).
fn is_usage_tracked_kind(kind: SessionKind) -> bool {
    matches!(kind, SessionKind::Agent | SessionKind::Connection)
}

/// Skip recording a descendant provider session id when it equals the parent's
/// own primary provider session id (including one captured earlier in the same
/// tick).
fn should_skip_child_id(own_psid: Option<&str>, cid: &str) -> bool {
    own_psid == Some(cid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_control_reply_filters_xterm_handshakes_but_keeps_user_input() {
        // Pure terminal replies & focus events must NOT trigger capture clock.
        assert!(is_terminal_control_reply(b""));
        assert!(is_terminal_control_reply(b"\x1b[?62;4c"));
        assert!(is_terminal_control_reply(b"\x1b[>0;276;0c"));
        assert!(is_terminal_control_reply(b"\x1b[1;1R"));
        assert!(is_terminal_control_reply(b"\x1b[I"));
        assert!(is_terminal_control_reply(b"\x1b[O"));
        assert!(is_terminal_control_reply(
            b"\x1b]10;rgb:ffff/ffff/ffff\x07\x1b]11;rgb:0000/0000/0000\x1b\\"
        ));
        assert!(is_terminal_control_reply(b"\x1b[?2026;2$y"));

        // Real user keystrokes, Enter, and arrow keys MUST count as input.
        assert!(!is_terminal_control_reply(b"h"));
        assert!(!is_terminal_control_reply(b"\r"));
        assert!(!is_terminal_control_reply(b"hello world\r"));
        assert!(!is_terminal_control_reply(b"\x1b[A"));
        assert!(!is_terminal_control_reply(b"\x1b[Ihello"));
    }

    #[test]
    fn codex_child_rollout_matcher_accepts_exec_and_tui_but_rejects_subagents() {
        let dir = tempfile::tempdir().unwrap();
        let exec_path = dir.path().join("rollout-exec.jsonl");
        let src_kind = "exec";
        std::fs::write(
            &exec_path,
            format!(
                r#"{{"type":"session_meta","payload":{{"id":"01a2804f-b69d-79e0-9a92-d1576a6a3f1e","session_id":"01a2804f-b69d-79e0-9a92-d1576a6a3f1e","cwd":"/tmp/review","originator":"codex_exec","source":"{src_kind}","thread_source":"user"}}}}"#
            ),
        )
        .unwrap();
        let got = codex_any_top_level_rollout_match(&exec_path, "/tmp/review");
        assert_eq!(
            got.map(|(id, _)| id).as_deref(),
            Some("01a2804f-b69d-79e0-9a92-d1576a6a3f1e")
        );

        let sub_path = dir.path().join("rollout-sub.jsonl");
        std::fs::write(
            &sub_path,
            r#"{"type":"session_meta","payload":{"id":"sub-1","cwd":"/tmp/review","originator":"codex_exec","source":{"subagent":{"thread_spawn":{"parent_thread_id":"p1"}}}}}"#,
        )
        .unwrap();
        assert!(codex_any_top_level_rollout_match(&sub_path, "/tmp/review").is_none());
    }

    #[test]
    fn shell_sessions_are_usage_tracked_and_fresh_primary_id_is_not_relinked_as_child() {
        assert!(is_usage_tracked_kind(SessionKind::Agent));
        assert!(is_usage_tracked_kind(SessionKind::Connection));

        // When step (1) captures `psid` in the same tick, `own_psid` updates to
        // `Some(psid)` so step (2) skips recording it as a child link.
        let mut own_psid: Option<String> = None;
        assert!(!should_skip_child_id(own_psid.as_deref(), "psid-1"));
        own_psid = Some("psid-1".into());
        assert!(should_skip_child_id(own_psid.as_deref(), "psid-1"));
        assert!(!should_skip_child_id(own_psid.as_deref(), "child-2"));
    }
}
