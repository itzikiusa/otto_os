//! Zero-subprocess open-file-descriptor inspection for live agent processes
//! (macOS `proc_pidinfo(PROC_PIDLISTFDS)` + `proc_pidfdinfo(PROC_PIDFDVNODEPATHINFO)`),
//! plus pure path-to-session-id extractors for Antigravity, Codex, and Claude.
//!
//! Why this exists:
//! - Antigravity (`agy`) holds its active `conversations/<uuid>.db` (and `-wal`)
//!   open for the entire lifetime of the process. Reading the PID's open FDs
//!   gives the exact conversation UUID with zero cwd ambiguity — even when
//!   multiple `agy` sessions share a workspace or `last_conversations.json` was
//!   overwritten.
//! - Codex (`codex` / `codex exec`) and Claude (`claude`) may also hold their
//!   transcript files open while writing.

use std::path::{Path, PathBuf};

/// Return file paths currently open as vnode file descriptors by `pid`.
/// Zero subprocesses on macOS; returns empty on non-macOS or if the process
/// has exited / is inaccessible.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn open_paths_for_pid(pid: u32) -> Vec<PathBuf> {
    use std::ffi::c_int;
    use std::mem::{size_of, MaybeUninit};

    const PROC_PIDLISTFDS: c_int = 1;
    const PROC_PIDFDVNODEPATHINFO: c_int = 2;
    const PROX_FDTYPE_VNODE: u32 = 1;

    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return Vec::new();
    };
    // First query required byte size.
    // SAFETY: null buffer queries required byte count for `PROC_PIDLISTFDS`.
    let needed = unsafe { libc::proc_pidinfo(pid, PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return Vec::new();
    }
    let fd_size = size_of::<libc::proc_fdinfo>();
    let count = ((needed as usize) / fd_size).saturating_add(16).min(4096);
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        };
        count
    ];
    let buf_bytes = (fds.len() * fd_size) as c_int;
    // SAFETY: `fds` has `buf_bytes` writable bytes.
    let actual =
        unsafe { libc::proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), buf_bytes) };
    if actual <= 0 {
        return Vec::new();
    }
    #[repr(C)]
    struct ProcFileInfo {
        fi_openflags: u32,
        fi_status: u32,
        fi_offset: libc::off_t,
        fi_type: i32,
        fi_guardflags: u32,
    }
    #[repr(C)]
    struct VnodeFdInfoWithPath {
        pfi: ProcFileInfo,
        pvip: libc::vnode_info_path,
    }
    const _: () = assert!(size_of::<ProcFileInfo>() == 24);

    let got = ((actual as usize) / fd_size).min(fds.len());
    let mut out = Vec::new();
    let vpi_size = size_of::<VnodeFdInfoWithPath>() as c_int;
    for fd in &fds[..got] {
        if fd.proc_fdtype != PROX_FDTYPE_VNODE {
            continue;
        }
        let mut info = MaybeUninit::<VnodeFdInfoWithPath>::zeroed();
        // SAFETY: `info` is aligned and sized for `PROC_PIDFDVNODEPATHINFO`.
        let n = unsafe {
            libc::proc_pidfdinfo(
                pid,
                fd.proc_fd,
                PROC_PIDFDVNODEPATHINFO,
                info.as_mut_ptr().cast(),
                vpi_size,
            )
        };
        if n != vpi_size {
            continue;
        }
        // SAFETY: `proc_pidfdinfo` initialized the full `VnodeFdInfoWithPath`.
        let vpi = unsafe { info.assume_init_ref() };
        let path_bytes: Vec<u8> = vpi
            .pvip
            .vip_path
            .as_flattened()
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        if !path_bytes.is_empty() {
            if let Ok(s) = std::str::from_utf8(&path_bytes) {
                out.push(PathBuf::from(s));
            }
        }
    }
    out
}

#[cfg(not(target_os = "macos"))]
pub fn open_paths_for_pid(_pid: u32) -> Vec<PathBuf> {
    Vec::new()
}

/// True when `s` looks like a standard 36-char hyphenated UUID (8-4-4-4-12 hex).
pub fn is_uuid_like(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if c != b'-' {
                    return false;
                }
            }
            _ => {
                if !c.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

/// Extract Antigravity conversation UUID(s) from a process's open file paths
/// (e.g. `.../.gemini/antigravity-cli/conversations/<uuid>.db` or `.db-wal`).
/// Ignores `conversation_summaries.db` and non-conversation files.
pub fn agy_conversation_ids_from_paths(paths: &[PathBuf]) -> Vec<String> {
    let mut ids = Vec::new();
    for p in paths {
        if let Some(id) = agy_conversation_id_from_path(p) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

pub fn agy_conversation_id_from_path(path: &Path) -> Option<String> {
    let parent = path.parent()?.file_name()?.to_str()?;
    if parent != "conversations" {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    let stem = name
        .strip_suffix(".db-wal")
        .or_else(|| name.strip_suffix(".db-shm"))
        .or_else(|| name.strip_suffix(".db"))
        .or_else(|| name.strip_suffix(".pb"))?;
    if is_uuid_like(stem) {
        Some(stem.to_string())
    } else {
        None
    }
}

/// Extract Codex session UUID(s) from open rollout paths
/// (`.../sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`).
pub fn codex_session_ids_from_paths(paths: &[PathBuf]) -> Vec<String> {
    let mut ids = Vec::new();
    for p in paths {
        if let Some(id) = codex_session_id_from_path(p) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

pub fn codex_session_id_from_path(path: &Path) -> Option<String> {
    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    if !stem.starts_with("rollout-") || stem.len() < 36 {
        return None;
    }
    // Verify it sits under a `sessions` directory ancestor.
    let under_sessions = path
        .ancestors()
        .skip(1)
        .take(5)
        .any(|a| a.file_name().and_then(|n| n.to_str()) == Some("sessions"));
    if !under_sessions {
        return None;
    }
    let tail = stem.get(stem.len() - 36..)?;
    if is_uuid_like(tail) {
        Some(tail.to_string())
    } else {
        None
    }
}

/// Extract Claude Code top-level session UUID(s) from open transcript paths
/// (`.../projects/<encoded-cwd>/<uuid>.jsonl`, excluding `.../subagents/...`).
pub fn claude_session_ids_from_paths(paths: &[PathBuf]) -> Vec<String> {
    let mut ids = Vec::new();
    for p in paths {
        if let Some(id) = claude_session_id_from_path(p) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

pub fn claude_session_id_from_path(path: &Path) -> Option<String> {
    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return None;
    }
    let parent = path.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) == Some("subagents") {
        return None;
    }
    let grand = parent.parent()?.file_name()?.to_str()?;
    if grand != "projects" {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    if is_uuid_like(stem) {
        Some(stem.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_agy_codex_and_claude_ids_from_open_paths() {
        let agy_paths = vec![
            PathBuf::from("/Users/u/.gemini/antigravity-cli/conversation_summaries.db"),
            PathBuf::from(
                "/Users/u/.gemini/antigravity-cli/conversations/b0e17414-271a-493f-b444-be52894b083d.db-wal",
            ),
            PathBuf::from(
                "/Users/u/.gemini/antigravity-cli/conversations/b0e17414-271a-493f-b444-be52894b083d.db",
            ),
        ];
        assert_eq!(
            agy_conversation_ids_from_paths(&agy_paths),
            vec!["b0e17414-271a-493f-b444-be52894b083d"]
        );

        let codex_paths = vec![
            PathBuf::from(
                "/Users/u/.codex/sessions/2026/12/16/rollout-2026-12-16T21-23-57-01a2804f-b69d-79e0-9a92-d1576a6a3f1e.jsonl",
            ),
            PathBuf::from("/tmp/not-a-rollout.jsonl"),
        ];
        assert_eq!(
            codex_session_ids_from_paths(&codex_paths),
            vec!["01a2804f-b69d-79e0-9a92-d1576a6a3f1e"]
        );

        let claude_paths = vec![
            PathBuf::from(
                "/Users/u/.claude/projects/-Users-u-repo/44e22b01-a60a-4750-94be-4167b89e9af0.jsonl",
            ),
            PathBuf::from(
                "/Users/u/.claude/projects/-Users-u-repo/44e22b01-a60a-4750-94be-4167b89e9af0/subagents/agent-1.jsonl",
            ),
        ];
        assert_eq!(
            claude_session_ids_from_paths(&claude_paths),
            vec!["44e22b01-a60a-4750-94be-4167b89e9af0"]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_open_paths_for_pid_detects_live_open_agy_db() {
        let dir = tempfile::tempdir().unwrap();
        let conv = dir.path().join("conversations");
        std::fs::create_dir_all(&conv).unwrap();
        let uuid = "11223344-5566-7788-99aa-bbccddeeff00";
        let db_path = conv.join(format!("{uuid}.db"));
        let _keep_open = std::fs::File::create(&db_path).unwrap();

        let paths = open_paths_for_pid(std::process::id());
        let ids = agy_conversation_ids_from_paths(&paths);
        assert!(
            ids.iter().any(|id| id == uuid),
            "expected live open FD {uuid} in {ids:?}"
        );
    }

    #[test]
    fn codex_path_with_multibyte_utf8_at_tail_boundary_never_panics() {
        // Multi-byte UTF-8 character straddling `stem.len() - 36`.
        let p = PathBuf::from(format!("/tmp/sessions/rollout-🚀{}.jsonl", "a".repeat(34)));
        assert_eq!(codex_session_id_from_path(&p), None);
    }
}
