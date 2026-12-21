//! Verified session process-tree ownership classification and selective stop
//! planning/execution (OT-05.03).
//!
//! Before stopping a session, Otto inspects candidate processes and classifies
//! each one using verifiable OS and session-spawn evidence rather than
//! workspace-path heuristics:
//!
//! - [`ProcessOwnership::OwnedAttached`] — the session root and processes still
//!   attached to its process group / session (selected by default to stop).
//! - [`ProcessOwnership::OwnedDetached`] — detached processes (`setsid`, new
//!   PGID, or reparented to PID 1) whose verified `OTTO_SESSION_ID` environment
//!   marker or verified ancestry proves this session spawned them (e.g. a
//!   detached build worker). Surfaced with ports/effects and selectable
//!   per-process.
//! - [`ProcessOwnership::Unrelated`] — processes sharing the host or workspace
//!   directory with NO verified link to this session (e.g. an unrelated dev
//!   server). Locked non-selectable and NEVER signaled, even if a caller
//!   passes their PID in a stop request.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// Allowed clock-skew grace (ms) when comparing process start time against the
/// target session start time.
const START_TIME_SKEW_MS: u64 = 5_000;

/// Snapshot of a single candidate OS process inspected before stopping a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub sid: u32,
    pub command: String,
    pub cwd: Option<String>,
    /// Verified `OTTO_SESSION_ID` environment marker read from the process, if present.
    pub env_session_marker: Option<String>,
    /// TCP/UDP listening ports bound by this process.
    pub listening_ports: Vec<u16>,
    /// Process start timestamp (epoch ms or monotonic ticks matching `session_start_time`).
    pub start_time: u64,
}

/// Target session identity used to verify process ownership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTreeTarget {
    pub session_id: String,
    pub root_pid: u32,
    pub root_pgid: u32,
    pub root_sid: Option<u32>,
    /// Optional session spawn timestamp; processes started strictly earlier
    /// cannot be claimed by coincidental PGID/SID reuse.
    pub session_start_time: Option<u64>,
    pub workspace_cwd: Option<String>,
}

/// Verified ownership category for each inspected process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessOwnership {
    OwnedAttached,
    OwnedDetached,
    Unrelated,
}

/// Exact verification evidence supporting a process's ownership classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipEvidence {
    SessionRoot,
    DirectDescendant,
    SameProcessGroup,
    SameSessionId,
    EnvSessionMarker,
    DescendantOfMarkedDetached,
    NoVerifiedLink,
}

/// One candidate process with its verified ownership, selection rules, and
/// human-readable effect summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedProcess {
    pub snapshot: ProcessSnapshot,
    pub ownership: ProcessOwnership,
    pub evidence: OwnershipEvidence,
    pub selectable: bool,
    pub default_selected: bool,
    pub effect_summary: String,
}

/// Reviewed stop plan showing exactly which verified-owned PIDs will stop,
/// which owned detached PIDs are left running, which unrelated PIDs are
/// protected, and the port effects of each group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStopPlan {
    pub session_id: String,
    pub root_pid: u32,
    pub processes: Vec<ClassifiedProcess>,
    pub selected_pids: Vec<u32>,
    pub skipped_owned_detached_pids: Vec<u32>,
    pub protected_unrelated_pids: Vec<u32>,
    pub affected_ports: Vec<u16>,
    pub preserved_ports: Vec<u16>,
}

/// Result of delivering a stop signal to a single PID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopSignalResult {
    Signaled,
    AlreadyExited,
}

/// Outcome recorded per process during selective stop execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopAction {
    Stopped,
    AlreadyExited,
    SkippedUnselected,
    ProtectedUnrelated,
    Failed,
}

/// Per-PID audit record emitted by [`execute_selective_stop`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStopOutcome {
    pub pid: u32,
    pub command: String,
    pub ownership: ProcessOwnership,
    pub action: StopAction,
    pub detail: String,
}

/// Summary report emitted by [`execute_selective_stop`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectiveStopReport {
    pub session_id: String,
    pub stopped_pids: Vec<u32>,
    pub skipped_pids: Vec<u32>,
    pub protected_pids: Vec<u32>,
    pub failed_pids: Vec<u32>,
    pub outcomes: Vec<ProcessStopOutcome>,
}

fn format_ports(ports: &[u16]) -> String {
    if ports.is_empty() {
        return String::new();
    }
    let unique: BTreeSet<u16> = ports.iter().copied().collect();
    let list: Vec<String> = unique.iter().map(|p| format!(":{p}")).collect();
    if list.len() == 1 {
        format!("listening on {}", list[0])
    } else {
        format!("listening on {}", list.join(", "))
    }
}

fn effect_summary_for(
    snapshot: &ProcessSnapshot,
    ownership: ProcessOwnership,
    evidence: OwnershipEvidence,
) -> String {
    let ports = format_ports(&snapshot.listening_ports);
    match ownership {
        ProcessOwnership::OwnedAttached => {
            let base = if evidence == OwnershipEvidence::SessionRoot {
                "Session root — stops with this session"
            } else {
                "Attached child — stops with this session"
            };
            if ports.is_empty() {
                base.to_string()
            } else {
                format!("{base} ({ports})")
            }
        }
        ProcessOwnership::OwnedDetached => {
            let base = "Detached process spawned by this session — select to stop";
            if ports.is_empty() {
                base.to_string()
            } else {
                format!("{base} ({ports})")
            }
        }
        ProcessOwnership::Unrelated => {
            let base = "Unrelated — will NOT be stopped";
            if ports.is_empty() {
                base.to_string()
            } else {
                format!("{base} ({ports})")
            }
        }
    }
}

fn belongs_to_other_session(snapshot: &ProcessSnapshot, target: &SessionTreeTarget) -> bool {
    match snapshot.env_session_marker.as_deref() {
        Some(marker) if !marker.is_empty() => marker != target.session_id,
        _ => false,
    }
}

fn has_matching_session_marker(snapshot: &ProcessSnapshot, target: &SessionTreeTarget) -> bool {
    !target.session_id.is_empty()
        && snapshot.env_session_marker.as_deref() == Some(target.session_id.as_str())
}

fn predates_session(snapshot: &ProcessSnapshot, target: &SessionTreeTarget) -> bool {
    match target.session_start_time {
        Some(session_start) if snapshot.pid != target.root_pid && snapshot.start_time > 0 => {
            snapshot.start_time.saturating_add(START_TIME_SKEW_MS) < session_start
        }
        _ => false,
    }
}

fn is_detached_from_session(snapshot: &ProcessSnapshot, target: &SessionTreeTarget) -> bool {
    if snapshot.pid == target.root_pid {
        return false;
    }
    let same_pgid = target.root_pgid > 0 && snapshot.pgid == target.root_pgid;
    let same_sid = target
        .root_sid
        .is_some_and(|sid| sid > 0 && snapshot.sid == sid);
    if same_pgid || same_sid {
        return false;
    }
    // Detached when it created its own session/process group or was reparented
    // out of the session's PGID/SID.
    let new_sid = target
        .root_sid
        .is_some_and(|sid| sid > 0 && snapshot.sid > 0 && snapshot.sid != sid);
    let new_pgid = target.root_pgid > 0 && snapshot.pgid > 0 && snapshot.pgid != target.root_pgid;
    new_sid || (new_pgid && snapshot.pgid == snapshot.pid) || snapshot.ppid <= 1
}

/// Classify every candidate process snapshot against `target` using verified
/// PID/PGID/SID ancestry and `OTTO_SESSION_ID` environment markers.
pub fn classify_process_tree(
    target: &SessionTreeTarget,
    snapshots: &[ProcessSnapshot],
) -> Vec<ClassifiedProcess> {
    let by_pid: HashMap<u32, &ProcessSnapshot> = snapshots.iter().map(|p| (p.pid, p)).collect();
    let mut children_of: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in snapshots {
        if p.ppid > 0 && p.ppid != p.pid {
            children_of.entry(p.ppid).or_default().push(p.pid);
        }
    }

    // Effective session ID of the root (explicit override or from root snapshot).
    let effective_sid = target.root_sid.or_else(|| {
        by_pid
            .get(&target.root_pid)
            .map(|p| p.sid)
            .filter(|&s| s > 0)
    });
    let effective_target = SessionTreeTarget {
        session_id: target.session_id.clone(),
        root_pid: target.root_pid,
        root_pgid: target.root_pgid,
        root_sid: effective_sid,
        session_start_time: target.session_start_time,
        workspace_cwd: target.workspace_cwd.clone(),
    };

    let mut attached: HashMap<u32, OwnershipEvidence> = HashMap::new();
    let mut detached: HashMap<u32, OwnershipEvidence> = HashMap::new();

    // Pass 1: Root, same PGID, and same SID processes (unless explicitly marked
    // as belonging to another session or predating this session).
    for p in snapshots {
        if belongs_to_other_session(p, &effective_target) {
            continue;
        }
        if p.pid == effective_target.root_pid {
            attached.insert(p.pid, OwnershipEvidence::SessionRoot);
            continue;
        }
        if predates_session(p, &effective_target)
            && !has_matching_session_marker(p, &effective_target)
        {
            continue;
        }
        if effective_target.root_pgid > 0 && p.pgid == effective_target.root_pgid {
            attached.insert(p.pid, OwnershipEvidence::SameProcessGroup);
        } else if effective_target
            .root_sid
            .is_some_and(|sid| sid > 0 && p.sid == sid)
        {
            attached.insert(p.pid, OwnershipEvidence::SameSessionId);
        }
    }

    // Pass 2: Walk verified descendants of the session root. Descendants that
    // remain attached join `OwnedAttached`; descendants that called `setsid()`
    // or broke into a detached group join `OwnedDetached`.
    let mut stack: Vec<u32> = Vec::new();
    if by_pid.contains_key(&effective_target.root_pid)
        || children_of.contains_key(&effective_target.root_pid)
    {
        stack.push(effective_target.root_pid);
    }
    let mut visited_root_walk: HashSet<u32> = HashSet::new();
    while let Some(parent) = stack.pop() {
        if !visited_root_walk.insert(parent) {
            continue;
        }
        let parent_is_detached = detached.contains_key(&parent);
        if let Some(kids) = children_of.get(&parent) {
            for &child_pid in kids {
                let Some(child) = by_pid.get(&child_pid) else {
                    continue;
                };
                if belongs_to_other_session(child, &effective_target) {
                    continue;
                }
                if predates_session(child, &effective_target)
                    && !has_matching_session_marker(child, &effective_target)
                {
                    continue;
                }
                if parent_is_detached || is_detached_from_session(child, &effective_target) {
                    if !attached.contains_key(&child_pid) {
                        let evidence = if has_matching_session_marker(child, &effective_target) {
                            OwnershipEvidence::EnvSessionMarker
                        } else if parent_is_detached {
                            OwnershipEvidence::DescendantOfMarkedDetached
                        } else {
                            OwnershipEvidence::DirectDescendant
                        };
                        detached.entry(child_pid).or_insert(evidence);
                    }
                } else {
                    attached
                        .entry(child_pid)
                        .or_insert(OwnershipEvidence::DirectDescendant);
                }
                stack.push(child_pid);
            }
        }
    }

    // Pass 3: Find detached processes reparented to PID 1 (or outside the root
    // tree) that carry a verified `OTTO_SESSION_ID == target.session_id` marker,
    // and propagate `OwnedDetached` to their descendants.
    let mut detached_seeds: Vec<u32> = Vec::new();
    for p in snapshots {
        if attached.contains_key(&p.pid) || belongs_to_other_session(p, &effective_target) {
            continue;
        }
        if has_matching_session_marker(p, &effective_target) {
            detached.insert(p.pid, OwnershipEvidence::EnvSessionMarker);
            detached_seeds.push(p.pid);
        }
    }
    let mut detached_walk: HashSet<u32> = HashSet::new();
    while let Some(parent) = detached_seeds.pop() {
        if !detached_walk.insert(parent) {
            continue;
        }
        if let Some(kids) = children_of.get(&parent) {
            for &child_pid in kids {
                let Some(child) = by_pid.get(&child_pid) else {
                    continue;
                };
                if attached.contains_key(&child_pid)
                    || belongs_to_other_session(child, &effective_target)
                {
                    continue;
                }
                detached
                    .entry(child_pid)
                    .or_insert(OwnershipEvidence::DescendantOfMarkedDetached);
                detached_seeds.push(child_pid);
            }
        }
    }

    // Build deterministic classified list.
    let mut out: Vec<ClassifiedProcess> = snapshots
        .iter()
        .map(|p| {
            let (ownership, evidence) = if let Some(&ev) = attached.get(&p.pid) {
                (ProcessOwnership::OwnedAttached, ev)
            } else if let Some(&ev) = detached.get(&p.pid) {
                (ProcessOwnership::OwnedDetached, ev)
            } else {
                (
                    ProcessOwnership::Unrelated,
                    OwnershipEvidence::NoVerifiedLink,
                )
            };
            let selectable = ownership != ProcessOwnership::Unrelated;
            let default_selected = ownership == ProcessOwnership::OwnedAttached;
            let effect_summary = effect_summary_for(p, ownership, evidence);
            ClassifiedProcess {
                snapshot: p.clone(),
                ownership,
                evidence,
                selectable,
                default_selected,
                effect_summary,
            }
        })
        .collect();

    out.sort_by_key(|c| {
        let is_root = c.snapshot.pid == effective_target.root_pid;
        (c.ownership, !is_root, c.snapshot.pid)
    });
    out
}

/// Build an explicit stop plan for `target`.
///
/// When `selected_pids` is `None`, all `OwnedAttached` processes are selected
/// and `OwnedDetached` processes are left unselected until explicitly opted in.
/// When `selected_pids` is `Some(pids)`, ONLY verified-owned (`OwnedAttached`
/// or `OwnedDetached`) PIDs in `pids` are accepted; any `Unrelated` PID is
/// unconditionally rejected and recorded in `protected_unrelated_pids`.
pub fn plan_session_stop(
    target: &SessionTreeTarget,
    snapshots: &[ProcessSnapshot],
    selected_pids: Option<&[u32]>,
) -> SessionStopPlan {
    let processes = classify_process_tree(target, snapshots);
    let requested: Option<HashSet<u32>> = selected_pids.map(|pids| pids.iter().copied().collect());

    let mut selected = Vec::new();
    let mut skipped_owned_detached = Vec::new();
    let mut protected_unrelated = Vec::new();
    let mut affected_ports = BTreeSet::new();
    let mut preserved_ports = BTreeSet::new();

    for proc in &processes {
        let pid = proc.snapshot.pid;
        match proc.ownership {
            ProcessOwnership::Unrelated => {
                // Hard safety boundary: unrelated processes are NEVER selected.
                protected_unrelated.push(pid);
                preserved_ports.extend(proc.snapshot.listening_ports.iter().copied());
            }
            ProcessOwnership::OwnedAttached | ProcessOwnership::OwnedDetached => {
                let is_selected = match &requested {
                    Some(set) => set.contains(&pid),
                    None => proc.default_selected,
                };
                if is_selected {
                    selected.push(pid);
                    affected_ports.extend(proc.snapshot.listening_ports.iter().copied());
                } else {
                    if proc.ownership == ProcessOwnership::OwnedDetached {
                        skipped_owned_detached.push(pid);
                    }
                    preserved_ports.extend(proc.snapshot.listening_ports.iter().copied());
                }
            }
        }
    }

    SessionStopPlan {
        session_id: target.session_id.clone(),
        root_pid: target.root_pid,
        processes,
        selected_pids: selected,
        skipped_owned_detached_pids: skipped_owned_detached,
        protected_unrelated_pids: protected_unrelated,
        affected_ports: affected_ports.into_iter().collect(),
        preserved_ports: preserved_ports.into_iter().collect(),
    }
}

/// Execute `plan` by signaling ONLY explicitly selected, verified-owned PIDs.
///
/// Signals children and detached workers before the session root, and NEVER
/// invokes `signal_pid` for unrelated or unselected processes.
pub fn execute_selective_stop<F>(plan: &SessionStopPlan, mut signal_pid: F) -> SelectiveStopReport
where
    F: FnMut(u32) -> Result<StopSignalResult, String>,
{
    let selected_set: HashSet<u32> = plan.selected_pids.iter().copied().collect();

    // Order execution: non-root selected processes first (descending PID so
    // deeper children stop before parents), then the session root last.
    let mut ordered: Vec<&ClassifiedProcess> = plan.processes.iter().collect();
    ordered.sort_by_key(|p| {
        let is_root = p.snapshot.pid == plan.root_pid;
        (is_root, std::cmp::Reverse(p.snapshot.pid))
    });

    let mut stopped_pids = Vec::new();
    let mut skipped_pids = Vec::new();
    let mut protected_pids = Vec::new();
    let mut failed_pids = Vec::new();
    let mut outcomes = Vec::with_capacity(ordered.len());

    for proc in ordered {
        let pid = proc.snapshot.pid;
        if proc.ownership == ProcessOwnership::Unrelated {
            protected_pids.push(pid);
            outcomes.push(ProcessStopOutcome {
                pid,
                command: proc.snapshot.command.clone(),
                ownership: proc.ownership,
                action: StopAction::ProtectedUnrelated,
                detail: "Protected unrelated process — not signaled".to_string(),
            });
            continue;
        }
        if !selected_set.contains(&pid) {
            skipped_pids.push(pid);
            outcomes.push(ProcessStopOutcome {
                pid,
                command: proc.snapshot.command.clone(),
                ownership: proc.ownership,
                action: StopAction::SkippedUnselected,
                detail: "Left running (not selected)".to_string(),
            });
            continue;
        }

        match signal_pid(pid) {
            Ok(StopSignalResult::Signaled) => {
                stopped_pids.push(pid);
                outcomes.push(ProcessStopOutcome {
                    pid,
                    command: proc.snapshot.command.clone(),
                    ownership: proc.ownership,
                    action: StopAction::Stopped,
                    detail: "Stopped via SIGTERM".to_string(),
                });
            }
            Ok(StopSignalResult::AlreadyExited) => {
                stopped_pids.push(pid);
                outcomes.push(ProcessStopOutcome {
                    pid,
                    command: proc.snapshot.command.clone(),
                    ownership: proc.ownership,
                    action: StopAction::AlreadyExited,
                    detail: "Process had already exited".to_string(),
                });
            }
            Err(err) => {
                failed_pids.push(pid);
                outcomes.push(ProcessStopOutcome {
                    pid,
                    command: proc.snapshot.command.clone(),
                    ownership: proc.ownership,
                    action: StopAction::Failed,
                    detail: err,
                });
            }
        }
    }

    SelectiveStopReport {
        session_id: plan.session_id.clone(),
        stopped_pids,
        skipped_pids,
        protected_pids,
        failed_pids,
        outcomes,
    }
}

/// Extract `OTTO_SESSION_ID=<value>` from NUL-delimited `envp[]` bytes
/// (e.g. Linux `/proc/<pid>/environ` or the environment tail of macOS
/// `KERN_PROCARGS2`). Stops at the first empty entry so trailing kernel
/// `apple[]` metadata on macOS is never scanned.
pub fn parse_nul_environ_session_marker(buf: &[u8]) -> Option<String> {
    const PREFIX: &[u8] = b"OTTO_SESSION_ID=";
    for entry in buf.split(|&b| b == 0) {
        if entry.is_empty() {
            break;
        }
        if let Some(val) = entry.strip_prefix(PREFIX) {
            let trimmed = String::from_utf8_lossy(val).trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Extract `OTTO_SESSION_ID=<value>` strictly from the `envp[]` section of a
/// macOS `KERN_PROCARGS2` buffer, skipping `argc`, `exec_path`, and every
/// `argv[0..argc]` string so command-line arguments can NEVER spoof session
/// ownership (OT-05.03).
pub fn parse_procargs2_env_session_marker(buf: &[u8]) -> Option<String> {
    if buf.len() < 4 {
        return None;
    }
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if argc < 0 {
        return None;
    }
    let mut pos = 4;
    // Skip NUL-terminated `exec_path`.
    while pos < buf.len() && buf[pos] != 0 {
        pos += 1;
    }
    // Skip alignment NUL padding between `exec_path` and `argv[0]`.
    while pos < buf.len() && buf[pos] == 0 {
        pos += 1;
    }
    // Skip exactly `argc` NUL-terminated `argv[]` entries without collapsing
    // empty arguments.
    for _ in 0..argc {
        if pos >= buf.len() {
            return None;
        }
        while pos < buf.len() && buf[pos] != 0 {
            pos += 1;
        }
        if pos < buf.len() {
            pos += 1;
        }
    }
    if pos >= buf.len() {
        return None;
    }
    parse_nul_environ_session_marker(&buf[pos..])
}

/// Read verified `OTTO_SESSION_ID` strictly from the kernel process environment
/// of `pid` (never from `argv` / `ps eww`).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn read_process_env_session_marker(pid: u32) -> Option<String> {
    let raw_pid = libc::pid_t::try_from(pid).ok()?;
    if raw_pid <= 1 {
        return None;
    }
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, raw_pid];
    let mut size: libc::size_t = 0;
    // SAFETY: Standard read-only macOS `sysctl(KERN_PROCARGS2)` size probe.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || size < 4
    {
        return None;
    }
    // Allow slight headroom in case args/env grew slightly between calls.
    let mut buf = vec![0u8; size.saturating_add(256)];
    let mut actual_size = buf.len();
    // SAFETY: Standard read-only macOS `sysctl(KERN_PROCARGS2)` into owned `buf`.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut actual_size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let len = actual_size.min(buf.len());
    parse_procargs2_env_session_marker(&buf[..len])
}

/// Read verified `OTTO_SESSION_ID` strictly from `/proc/<pid>/environ` on Linux.
#[cfg(target_os = "linux")]
pub fn read_process_env_session_marker(pid: u32) -> Option<String> {
    if pid <= 1 {
        return None;
    }
    let bytes = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    parse_nul_environ_session_marker(&bytes)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn read_process_env_session_marker(_pid: u32) -> Option<String> {
    None
}

/// Parse `lsof -nP -iTCP -sTCP:LISTEN -Fpn` output into `pid -> sorted listening ports`.
pub fn parse_lsof_listening_ports(raw: &str) -> HashMap<u32, Vec<u16>> {
    let mut ports: HashMap<u32, BTreeSet<u16>> = HashMap::new();
    let mut current_pid: Option<u32> = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            current_pid = rest.trim().parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix('n') {
            if let Some(pid) = current_pid {
                if let Some((_, port_str)) = rest.rsplit_once(':') {
                    let clean = port_str.split_whitespace().next().unwrap_or(port_str);
                    if let Ok(port) = clean.parse::<u16>() {
                        if port > 0 {
                            ports.entry(pid).or_default().insert(port);
                        }
                    }
                }
            }
        }
    }
    ports
        .into_iter()
        .map(|(pid, set)| (pid, set.into_iter().collect()))
        .collect()
}

/// Parse `lsof -a -d cwd -Fpn` output into `pid -> cwd`.
fn parse_lsof_cwds(raw: &str) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    let mut current_pid: Option<u32> = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            current_pid = rest.trim().parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix('n') {
            if let Some(pid) = current_pid {
                let path = rest.trim();
                if !path.is_empty() {
                    out.insert(pid, path.to_string());
                }
            }
        }
    }
    out
}

/// Inspect live OS processes for `target` (blocking — run off async workers).
///
/// Captures the session root, its attached descendants, any detached processes
/// carrying `OTTO_SESSION_ID=<target.session_id>`, and unrelated listening
/// processes sharing `target.workspace_cwd` so operators can see verified
/// ownership and port effects before stopping anything (OT-05.03).
#[allow(clippy::disallowed_methods)]
pub fn inspect_live_process_snapshots(target: &SessionTreeTarget) -> Vec<ProcessSnapshot> {
    let ps_cmd = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,command="])
        .stdin(std::process::Stdio::null())
        .output();
    let Ok(ps_out) = ps_cmd else {
        return Vec::new();
    };
    if !ps_out.status.success() {
        return Vec::new();
    }

    // Best-effort listening TCP ports via lsof.
    let listening_ports = std::process::Command::new("lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpn"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_lsof_listening_ports(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();

    let mut all_procs: Vec<ProcessSnapshot> = Vec::new();
    for line in String::from_utf8_lossy(&ps_out.stdout).lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(pgid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let command = parts.collect::<Vec<_>>().join(" ");
        if command.is_empty() {
            continue;
        }
        #[cfg(unix)]
        let sid = {
            let raw = unsafe { libc::getsid(pid as libc::pid_t) };
            if raw > 0 {
                raw as u32
            } else {
                pgid
            }
        };
        #[cfg(not(unix))]
        let sid = pgid;

        let env_session_marker = read_process_env_session_marker(pid);

        all_procs.push(ProcessSnapshot {
            pid,
            ppid,
            pgid,
            sid,
            command,
            cwd: None,
            env_session_marker,
            listening_ports: listening_ports.get(&pid).cloned().unwrap_or_default(),
            start_time: 0,
        });
    }

    // Classify over the full table first so ancestry & env markers propagate accurately.
    let classified = classify_process_tree(target, &all_procs);
    let owned_pids: HashSet<u32> = classified
        .iter()
        .filter(|c| c.ownership != ProcessOwnership::Unrelated)
        .map(|c| c.snapshot.pid)
        .collect();

    // Optionally surface unrelated processes listening on ports inside the same
    // workspace cwd so operators can verify they are protected (never signaled).
    let mut candidate_cwds: HashMap<u32, String> = HashMap::new();
    if target.workspace_cwd.is_some() && !listening_ports.is_empty() {
        let listen_pid_list: Vec<String> = listening_ports
            .keys()
            .filter(|pid| !owned_pids.contains(pid))
            .take(64)
            .map(|p| p.to_string())
            .collect();
        if !listen_pid_list.is_empty() {
            if let Ok(cwd_out) = std::process::Command::new("lsof")
                .args(["-a", "-d", "cwd", "-Fpn", "-p", &listen_pid_list.join(",")])
                .stdin(std::process::Stdio::null())
                .output()
            {
                if cwd_out.status.success() {
                    candidate_cwds = parse_lsof_cwds(&String::from_utf8_lossy(&cwd_out.stdout));
                }
            }
        }
    }

    let ws_root = target
        .workspace_cwd
        .as_deref()
        .map(|s| s.trim_end_matches('/'));

    let mut relevant: Vec<ProcessSnapshot> = Vec::new();
    for mut snap in all_procs {
        if owned_pids.contains(&snap.pid) {
            relevant.push(snap);
            continue;
        }
        if let (Some(root), Some(cwd)) = (ws_root, candidate_cwds.get(&snap.pid)) {
            let norm = cwd.trim_end_matches('/');
            if norm == root || norm.starts_with(&format!("{root}/")) {
                snap.cwd = Some(cwd.clone());
                relevant.push(snap);
            }
        }
    }
    relevant
}

/// Deliver `SIGTERM` to a single verified-owned PID (OT-05.03).
/// Never signals PID 0 or PID 1.
#[cfg(unix)]
pub fn signal_pid_sigterm(pid: u32) -> Result<StopSignalResult, String> {
    if pid <= 1 {
        return Err(format!("refusing to signal protected system pid {pid}"));
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    if rc == 0 {
        return Ok(StopSignalResult::Signaled);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ESRCH) {
        return Ok(StopSignalResult::AlreadyExited);
    }
    Err(format!("failed to signal pid {pid}: {err}"))
}

#[cfg(not(unix))]
pub fn signal_pid_sigterm(pid: u32) -> Result<StopSignalResult, String> {
    Err(format!(
        "signaling pid {pid} is unsupported on this platform"
    ))
}

/// Real Unix signal helper sending `SIGTERM` to a single verified PID.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn signal_pid_term(pid: u32) -> Result<StopSignalResult, String> {
    let raw_pid = libc::pid_t::try_from(pid).map_err(|_| format!("invalid pid {pid}"))?;
    if raw_pid <= 1 {
        return Err(format!("refusing to signal protected pid {pid}"));
    }
    // SAFETY: `libc::kill` with a validated positive PID > 1 and `SIGTERM` is memory-safe.
    let rc = unsafe { libc::kill(raw_pid, libc::SIGTERM) };
    if rc == 0 {
        return Ok(StopSignalResult::Signaled);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ESRCH) {
        return Ok(StopSignalResult::AlreadyExited);
    }
    Err(format!("failed to signal pid {pid}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_target_and_processes() -> (SessionTreeTarget, Vec<ProcessSnapshot>) {
        let target = SessionTreeTarget {
            session_id: "sess-alpha".to_string(),
            root_pid: 1000,
            root_pgid: 1000,
            root_sid: Some(1000),
            session_start_time: Some(1_700_000_000_000),
            workspace_cwd: Some("/work/otto".to_string()),
        };

        let snapshots = vec![
            // Session root shell
            ProcessSnapshot {
                pid: 1000,
                ppid: 500,
                pgid: 1000,
                sid: 1000,
                command: "zsh -l".to_string(),
                cwd: Some("/work/otto".to_string()),
                env_session_marker: Some("sess-alpha".to_string()),
                listening_ports: vec![],
                start_time: 1_700_000_000_000,
            },
            // Attached agent child
            ProcessSnapshot {
                pid: 1001,
                ppid: 1000,
                pgid: 1001,
                sid: 1000,
                command: "claude --session sess-alpha".to_string(),
                cwd: Some("/work/otto".to_string()),
                env_session_marker: Some("sess-alpha".to_string()),
                listening_ports: vec![],
                start_time: 1_700_000_001_000,
            },
            // Detached build started by this session (setsid + reparented to PID 1,
            // carries verified OTTO_SESSION_ID marker)
            ProcessSnapshot {
                pid: 2000,
                ppid: 1,
                pgid: 2000,
                sid: 2000,
                command: "cargo build --release --workspace".to_string(),
                cwd: Some("/work/otto".to_string()),
                env_session_marker: Some("sess-alpha".to_string()),
                listening_ports: vec![8088],
                start_time: 1_700_000_010_000,
            },
            // Child worker spawned by the detached build (inherits ownership via ancestry)
            ProcessSnapshot {
                pid: 2001,
                ppid: 2000,
                pgid: 2000,
                sid: 2000,
                command: "rustc --crate-name otto_server".to_string(),
                cwd: Some("/work/otto".to_string()),
                env_session_marker: None,
                listening_ports: vec![],
                start_time: 1_700_000_011_000,
            },
            // Unrelated dev server in the EXACT SAME workspace directory (NO session link!)
            ProcessSnapshot {
                pid: 3000,
                ppid: 1,
                pgid: 3000,
                sid: 3000,
                command: "node vite --port 5173".to_string(),
                cwd: Some("/work/otto".to_string()),
                env_session_marker: None,
                listening_ports: vec![5173],
                start_time: 1_700_000_005_000,
            },
            // Another Otto session's process in the same workspace (strict isolation)
            ProcessSnapshot {
                pid: 4000,
                ppid: 500,
                pgid: 4000,
                sid: 4000,
                command: "codex --session sess-beta".to_string(),
                cwd: Some("/work/otto".to_string()),
                env_session_marker: Some("sess-beta".to_string()),
                listening_ports: vec![4040],
                start_time: 1_700_000_006_000,
            },
        ];

        (target, snapshots)
    }

    #[test]
    fn classifies_attached_detached_build_and_unrelated_server_accurately() {
        let (target, snapshots) = fixture_target_and_processes();
        let classified = classify_process_tree(&target, &snapshots);

        let by_pid: HashMap<u32, &ClassifiedProcess> =
            classified.iter().map(|c| (c.snapshot.pid, c)).collect();

        assert_eq!(by_pid[&1000].ownership, ProcessOwnership::OwnedAttached);
        assert_eq!(by_pid[&1000].evidence, OwnershipEvidence::SessionRoot);
        assert!(by_pid[&1000].default_selected);
        assert!(by_pid[&1000].selectable);

        assert_eq!(by_pid[&1001].ownership, ProcessOwnership::OwnedAttached);
        assert!(by_pid[&1001].default_selected);

        assert_eq!(by_pid[&2000].ownership, ProcessOwnership::OwnedDetached);
        assert_eq!(by_pid[&2000].evidence, OwnershipEvidence::EnvSessionMarker);
        assert!(by_pid[&2000].selectable);
        assert!(!by_pid[&2000].default_selected);
        assert!(by_pid[&2000].effect_summary.contains(":8088"));

        assert_eq!(by_pid[&2001].ownership, ProcessOwnership::OwnedDetached);
        assert_eq!(
            by_pid[&2001].evidence,
            OwnershipEvidence::DescendantOfMarkedDetached
        );
        assert!(by_pid[&2001].selectable);
        assert!(!by_pid[&2001].default_selected);

        assert_eq!(by_pid[&3000].ownership, ProcessOwnership::Unrelated);
        assert_eq!(by_pid[&3000].evidence, OwnershipEvidence::NoVerifiedLink);
        assert!(!by_pid[&3000].selectable);
        assert!(!by_pid[&3000].default_selected);
        assert!(by_pid[&3000]
            .effect_summary
            .contains("Unrelated — will NOT be stopped"));
        assert!(by_pid[&3000].effect_summary.contains(":5173"));

        assert_eq!(by_pid[&4000].ownership, ProcessOwnership::Unrelated);
        assert!(!by_pid[&4000].selectable);
    }

    #[test]
    fn default_plan_stops_only_attached_and_preserves_detached_build_and_unrelated_server() {
        let (target, snapshots) = fixture_target_and_processes();
        let plan = plan_session_stop(&target, &snapshots, None);

        assert_eq!(plan.selected_pids, vec![1000, 1001]);
        assert_eq!(plan.skipped_owned_detached_pids, vec![2000, 2001]);
        assert_eq!(plan.protected_unrelated_pids, vec![3000, 4000]);
        assert_eq!(plan.preserved_ports, vec![4040, 5173, 8088]);

        let mut signaled = Vec::new();
        let report = execute_selective_stop(&plan, |pid| {
            signaled.push(pid);
            Ok(StopSignalResult::Signaled)
        });

        // Child stops before root; detached build and unrelated server are never signaled.
        assert_eq!(signaled, vec![1001, 1000]);
        assert_eq!(report.stopped_pids, vec![1001, 1000]);
        assert_eq!(report.skipped_pids, vec![2001, 2000]);
        assert_eq!(report.protected_pids, vec![4000, 3000]);
        assert!(report.failed_pids.is_empty());
    }

    #[test]
    fn explicit_selection_can_include_detached_build_but_never_unrelated_server() {
        let (target, snapshots) = fixture_target_and_processes();
        // Caller selects attached + detached build (2000, 2001) AND tries to
        // smuggle unrelated dev server PID 3000 into the selection list.
        let plan = plan_session_stop(&target, &snapshots, Some(&[1000, 1001, 2000, 2001, 3000]));

        assert_eq!(plan.selected_pids, vec![1000, 1001, 2000, 2001]);
        assert!(plan.skipped_owned_detached_pids.is_empty());
        assert_eq!(plan.protected_unrelated_pids, vec![3000, 4000]);
        assert_eq!(plan.affected_ports, vec![8088]);
        assert_eq!(plan.preserved_ports, vec![4040, 5173]);

        let mut signaled = Vec::new();
        let report = execute_selective_stop(&plan, |pid| {
            signaled.push(pid);
            Ok(StopSignalResult::Signaled)
        });

        assert_eq!(signaled, vec![2001, 2000, 1001, 1000]);
        assert!(!signaled.contains(&3000));
        assert!(!signaled.contains(&4000));
        assert_eq!(report.protected_pids, vec![4000, 3000]);
    }

    #[test]
    fn parse_procargs2_ignores_argv_session_marker_and_reads_envp_only() {
        fn build_procargs2(exec_path: &[u8], argv: &[&[u8]], envp: &[&[u8]]) -> Vec<u8> {
            let mut buf = Vec::new();
            buf.extend_from_slice(&(argv.len() as i32).to_ne_bytes());
            buf.extend_from_slice(exec_path);
            buf.extend_from_slice(&[0, 0, 0]); // exec_path NUL + alignment padding
            for a in argv {
                buf.extend_from_slice(a);
                buf.push(0);
            }
            for e in envp {
                buf.extend_from_slice(e);
                buf.push(0);
            }
            buf.push(0); // end of envp before apple[]
            buf.extend_from_slice(b"executable_path=/usr/bin/node\0");
            buf
        }

        // Unrelated listener with OTTO_SESSION_ID=sess-alpha ONLY in argv, NOT envp!
        let argv_only = build_procargs2(
            b"/usr/bin/node",
            &[
                b"node",
                b"server.js",
                b"--label",
                b"OTTO_SESSION_ID=sess-alpha",
            ],
            &[b"PATH=/usr/bin", b"HOME=/tmp"],
        );
        assert_eq!(
            parse_procargs2_env_session_marker(&argv_only),
            None,
            "argv token OTTO_SESSION_ID must NEVER be mistaken for an environment marker"
        );

        // Verified detached build carrying OTTO_SESSION_ID=sess-alpha in envp!
        let real_env = build_procargs2(
            b"/usr/bin/cargo",
            &[b"cargo", b"build", b"OTTO_SESSION_ID=wrong-argv"],
            &[b"PATH=/usr/bin", b"OTTO_SESSION_ID=sess-alpha"],
        );
        assert_eq!(
            parse_procargs2_env_session_marker(&real_env).as_deref(),
            Some("sess-alpha"),
            "envp marker must be extracted distinctly from argv"
        );
    }

    #[test]
    fn detached_build_fixture_protects_argv_only_unrelated_listener() {
        let (target, mut snapshots) = fixture_target_and_processes();
        // Add an unrelated listener whose command line mentions
        // `OTTO_SESSION_ID=sess-alpha` as an argument while carrying NO
        // verified environment variable.
        snapshots.push(ProcessSnapshot {
            pid: 3005,
            ppid: 1,
            pgid: 3005,
            sid: 3005,
            command: "node dev-proxy.js OTTO_SESSION_ID=sess-alpha --port 5174".to_string(),
            cwd: Some("/work/otto".to_string()),
            env_session_marker: None,
            listening_ports: vec![5174],
            start_time: 1_700_000_008_000,
        });

        // Even if a caller attempts to select PID 3005 alongside the detached build,
        // it must stay Unrelated and protected.
        let plan = plan_session_stop(&target, &snapshots, Some(&[2000, 2001, 3005]));
        assert_eq!(plan.selected_pids, vec![2000, 2001]);
        assert!(plan.protected_unrelated_pids.contains(&3005));
        assert!(plan.preserved_ports.contains(&5174));

        let mut signaled = Vec::new();
        let report = execute_selective_stop(&plan, |pid| {
            signaled.push(pid);
            Ok(StopSignalResult::Signaled)
        });
        assert_eq!(signaled, vec![2001, 2000]);
        assert!(!signaled.contains(&3005));
        assert!(report.protected_pids.contains(&3005));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn live_inspection_protects_argv_only_unrelated_listener_and_detects_real_env_detached_child() {
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        // Use a non-SIP user-space interpreter (`python3`) so macOS exposes the
        // process's full `KERN_PROCARGS2` argv + envp (Apple SIP binaries like
        // `/bin/sh` hide envp from all unprivileged readers).
        let py = ["python3", "/usr/bin/python3", "/opt/homebrew/bin/python3"]
            .into_iter()
            .find(|bin| {
                std::process::Command::new(bin)
                    .arg("--version")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            })
            .expect("python3 available for live process-env inspection test");

        let sid = format!("sess-ot0503-live-{}", std::process::id());
        let marker_arg = format!("OTTO_SESSION_ID={sid}");
        let tmp = tempfile::tempdir().unwrap();

        // 1. Real unrelated TCP listener carrying `OTTO_SESSION_ID=<sid>` ONLY
        //    in argv, with `OTTO_SESSION_ID` explicitly absent from its env.
        let listener_script =
            "import socket, time; s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen(1); time.sleep(30)";
        let argv_only_child = ChildGuard(
            std::process::Command::new(py)
                .args(["-c", listener_script, &marker_arg])
                .current_dir(tmp.path())
                .env_remove("OTTO_SESSION_ID")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn argv-only unrelated listener"),
        );
        let argv_pid = argv_only_child.0.id();

        // 2. Owned detached build carrying verified `OTTO_SESSION_ID=<sid>` in env.
        let env_marked_child = ChildGuard(
            std::process::Command::new(py)
                .args(["-c", "import time; time.sleep(30)", "detached-build"])
                .current_dir(tmp.path())
                .env("OTTO_SESSION_ID", &sid)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn env-marked detached build"),
        );
        let env_pid = env_marked_child.0.id();

        // Give both children a moment to finish exec + bind listener socket.
        std::thread::sleep(std::time::Duration::from_millis(120));

        // Direct kernel env reader check: argv-only is None, env-marked matches `sid`.
        assert_eq!(
            read_process_env_session_marker(argv_pid),
            None,
            "kernel env inspection must return None when OTTO_SESSION_ID is only in argv"
        );
        assert_eq!(
            read_process_env_session_marker(env_pid).as_deref(),
            Some(sid.as_str()),
            "kernel env inspection must read real OTTO_SESSION_ID from process env"
        );

        // Full live inspection + stop plan using an unrelated synthetic root PID
        // so ownership depends purely on verified environment markers (reinspection path).
        let target = SessionTreeTarget {
            session_id: sid.clone(),
            root_pid: u32::MAX - 10,
            root_pgid: u32::MAX - 10,
            root_sid: Some(u32::MAX - 10),
            session_start_time: None,
            workspace_cwd: Some(tmp.path().to_string_lossy().to_string()),
        };
        let snaps = inspect_live_process_snapshots(&target);
        let env_snap = snaps
            .iter()
            .find(|s| s.pid == env_pid)
            .expect("env-marked detached process must be discovered by live inspection");
        assert_eq!(env_snap.env_session_marker.as_deref(), Some(sid.as_str()));

        // Verify the argv-only listener is NOT marked with env_session_marker and
        // stays Unrelated + protected even if requested for signaling!
        if let Some(argv_snap) = snaps.iter().find(|s| s.pid == argv_pid) {
            assert_eq!(
                argv_snap.env_session_marker, None,
                "live snapshot for argv-only listener must have env_session_marker = None"
            );
        }
        let mut combined = snaps.clone();
        if !combined.iter().any(|s| s.pid == argv_pid) {
            combined.push(ProcessSnapshot {
                pid: argv_pid,
                ppid: 1,
                pgid: argv_pid,
                sid: argv_pid,
                command: format!("{py} -c ... {marker_arg}"),
                cwd: Some(tmp.path().to_string_lossy().to_string()),
                env_session_marker: read_process_env_session_marker(argv_pid),
                listening_ports: vec![19001],
                start_time: 0,
            });
        }

        let plan = plan_session_stop(&target, &combined, Some(&[env_pid, argv_pid]));
        assert_eq!(plan.selected_pids, vec![env_pid]);
        assert!(plan.protected_unrelated_pids.contains(&argv_pid));

        let mut signaled = Vec::new();
        let report = execute_selective_stop(&plan, |pid| {
            signaled.push(pid);
            Ok(StopSignalResult::Signaled)
        });
        assert_eq!(signaled, vec![env_pid]);
        assert!(!signaled.contains(&argv_pid));
        assert!(report.protected_pids.contains(&argv_pid));
    }
}
