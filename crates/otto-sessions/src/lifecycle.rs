//! Session RAM/resumability lifecycle helpers.
//!
//! Two background concerns, both driven from ottod:
//!
//! 1. **Suspend** an idle, unattached, resumable LIVE session — release its
//!    RAM-holding PTY without losing the conversation (it stays resumable via
//!    `--resume`). Lives on [`crate::manager::SessionManager`]; the sweep that
//!    picks which sessions to suspend is
//!    [`SessionManager::suspend_idle_unattached`](crate::manager::SessionManager::suspend_idle_unattached).
//! 2. **Prune** non-live sessions whose provider-side transcript no longer
//!    exists (un-resumable) — the existence checks here ([`Resumability`] /
//!    [`claude_transcript_exists`]) tell the manager when a row is safe to
//!    delete. We only ever prune what we can *positively confirm* is gone.
//!
//! Path encoding for claude (verified against a live `~/.claude/projects`):
//! the project directory is the session cwd with every `/`, `.` and `_`
//! replaced by `-`, and the transcript file is `<provider_session_id>.jsonl`
//! inside it. e.g. cwd `/Users/dev/project` →
//! `~/.claude/projects/-Users-dev-project/<sid>.jsonl`.

use std::path::{Path, PathBuf};

/// Outcome of a transcript existence check for a non-live session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resumability {
    /// Provider transcript is positively present → keep the session.
    Exists,
    /// Provider transcript is positively gone → safe to prune the row.
    Gone,
    /// Cannot determine (unknown provider, no session id, no HOME, …) →
    /// KEEP the session. We never prune what we can't verify.
    Unknown,
}

/// Encode a session cwd into the claude `~/.claude/projects` directory name —
/// the one encoder, [`otto_transcript::roots::encode_cwd`] (every
/// non-alphanumeric character becomes `-`). `/Users/dev/project` →
/// `-Users-dev-project`.
pub use otto_transcript::roots::encode_cwd as claude_project_dir_name;

/// Resolve the expected claude transcript path for a session under `home`,
/// using the exact cwd→dir encoding.
pub fn claude_transcript_path(home: &Path, cwd: &str, provider_session_id: &str) -> PathBuf {
    otto_transcript::roots::default_claude_root(home)
        .join(claude_project_dir_name(cwd))
        .join(format!("{provider_session_id}.jsonl"))
}

/// Only a completed metadata lookup can prove absence; access/IO errors
/// must never become permission to delete the owning session.
#[allow(clippy::disallowed_methods)] // synchronous helper; lifecycle callers offload it
fn file_resumability(path: &Path) -> Resumability {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Resumability::Exists,
        Ok(_) => Resumability::Gone,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Resumability::Gone,
        Err(_) => Resumability::Unknown,
    }
}

/// Per-sweep index of Claude transcripts under a `projects/` root so
/// checking N prunable sessions avoids N × M project-directory walks.
#[derive(Default)]
pub struct ClaudeProjectIndex {
    present_ids: std::collections::HashSet<String>,
    any_unreadable: bool,
}

impl ClaudeProjectIndex {
    #[allow(clippy::disallowed_methods)] // sync helper: blocking by contract — async callers offload it
    pub fn scan(projects: &Path) -> Self {
        let mut out = Self::default();
        let entries = match std::fs::read_dir(projects) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return out,
            Err(_) => {
                out.any_unreadable = true;
                return out;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    out.any_unreadable = true;
                    continue;
                }
            };
            match entry.file_type() {
                Ok(kind) if kind.is_dir() || kind.is_symlink() => {}
                Ok(_) => continue,
                Err(_) => {
                    out.any_unreadable = true;
                    continue;
                }
            }
            let sub = entry.path();
            let sub_entries = match std::fs::read_dir(&sub) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    out.any_unreadable = true;
                    continue;
                }
            };
            for f in sub_entries {
                let Ok(f) = f else {
                    out.any_unreadable = true;
                    continue;
                };
                if let Some(stem) = f
                    .file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".jsonl"))
                {
                    out.present_ids.insert(stem.to_string());
                }
            }
        }
        out
    }

    pub fn check(&self, provider_session_id: &str) -> Resumability {
        if self.present_ids.contains(provider_session_id) {
            Resumability::Exists
        } else if self.any_unreadable {
            Resumability::Unknown
        } else {
            Resumability::Gone
        }
    }
}

/// Check Claude transcript existence using a sweep-wide cached `ClaudeProjectIndex`
/// per `projects/` directory so pruning `N` sessions walks disk once per root.
pub async fn check_claude_resumability_cached(
    cache: &mut std::collections::HashMap<PathBuf, std::sync::Arc<ClaudeProjectIndex>>,
    home: &Path,
    psid: &str,
    claude_dir: Option<PathBuf>,
) -> Resumability {
    let mut unknown = false;
    for root in claude_dir
        .into_iter()
        .map(|p| p.join("projects"))
        .chain(std::iter::once(home.join(".claude").join("projects")))
    {
        let idx = if let Some(cached) = cache.get(&root) {
            std::sync::Arc::clone(cached)
        } else {
            let scan_root = root.clone();
            let Ok(scanned) =
                tokio::task::spawn_blocking(move || ClaudeProjectIndex::scan(&scan_root)).await
            else {
                unknown = true;
                continue;
            };
            let arc = std::sync::Arc::new(scanned);
            cache.insert(root, std::sync::Arc::clone(&arc));
            arc
        };
        match idx.check(psid) {
            Resumability::Exists => return Resumability::Exists,
            Resumability::Unknown => unknown = true,
            Resumability::Gone => {}
        }
    }
    if unknown {
        Resumability::Unknown
    } else {
        Resumability::Gone
    }
}

/// Does a claude transcript for `provider_session_id` exist under `projects`?
#[allow(clippy::disallowed_methods)] // sync helper: blocking by contract — async callers offload it
pub fn claude_transcript_exists_under(
    projects: &Path,
    cwd: &str,
    provider_session_id: &str,
) -> Resumability {
    let exact_path = projects
        .join(claude_project_dir_name(cwd))
        .join(format!("{provider_session_id}.jsonl"));
    let exact = file_resumability(&exact_path);
    if exact == Resumability::Exists {
        return exact;
    }
    let mut unknown = exact == Resumability::Unknown;
    let target = format!("{provider_session_id}.jsonl");
    match std::fs::read_dir(projects) {
        Ok(entries) => {
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => {
                        unknown = true;
                        continue;
                    }
                };
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() || kind.is_symlink() => {}
                    Ok(_) => continue,
                    Err(_) => {
                        unknown = true;
                        continue;
                    }
                }
                match file_resumability(&entry.path().join(&target)) {
                    Resumability::Exists => return Resumability::Exists,
                    Resumability::Unknown => unknown = true,
                    Resumability::Gone => {}
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => unknown = true,
    }
    if unknown {
        Resumability::Unknown
    } else {
        Resumability::Gone
    }
}

/// Does a claude transcript for `provider_session_id` exist under `home`?
///
/// Primary check: the exact cwd-encoded path. Fallback (covers cwd-encoding
/// edge cases, e.g. the session was created from a slightly different cwd
/// string): scan every immediate subdirectory of `~/.claude/projects` for a
/// `<provider_session_id>.jsonl`. Returns `Unknown` on incomplete or failed filesystem inspection.
pub fn claude_transcript_exists(home: &Path, cwd: &str, provider_session_id: &str) -> Resumability {
    claude_transcript_exists_under(
        &otto_transcript::roots::default_claude_root(home),
        cwd,
        provider_session_id,
    )
}

/// Resolve the on-disk transcript for an agent session (conversation view,
/// design §4.2). Claude → the cwd-encoded path (falling back to a scan of every
/// project dir, like [`claude_transcript_exists`]); Codex →
/// [`crate::manager::codex_rollout_path`]; agy → `ProviderUnsupported` (its
/// history is SQLite, not JSONL); anything else (a plain shell) →
/// `ProviderUnsupported` too. A resolved path that does not exist yet (the CLI
/// has not flushed) is `TranscriptMissing`.
pub fn transcript_path(
    home: &Path,
    provider: &str,
    cwd: &str,
    provider_session_id: Option<&str>,
) -> Result<PathBuf, otto_transcript::UnavailableReason> {
    // The local defaults under `home` (no account, no override; `$CODEX_HOME`
    // still moves the Codex root): the shared `TranscriptRoots` rule, not a
    // hand-built layout (architecture-6w1-01).
    use otto_transcript::roots::RootsEnv;
    let env = RootsEnv {
        codex_home: RootsEnv::from_process().codex_home,
        ..RootsEnv::default()
    };
    let roots = env.for_session(&serde_json::Value::Null, home, None, None);
    transcript_path_in(&roots, provider, cwd, provider_session_id)
}

/// [`transcript_path_in_roots`] over every root of `provider` in `roots`
/// (architecture-6-01: [`otto_transcript::roots::TranscriptRoots`] is the one
/// answer to "where does this session's CLI write"), first hit wins. Blocking.
pub fn transcript_path_in(
    roots: &otto_transcript::roots::TranscriptRoots,
    provider: &str,
    cwd: &str,
    provider_session_id: Option<&str>,
) -> Result<PathBuf, otto_transcript::UnavailableReason> {
    use otto_transcript::UnavailableReason as R;
    let family = if matches!(provider, "claude" | "codex" | "agy") {
        provider.to_string()
    } else {
        crate::providers::infer_model_family(None, "", provider)
            .unwrap_or_else(|| provider.to_string())
    };
    if family == "agy" {
        let Some(psid) = provider_session_id.filter(|s| !s.is_empty()) else {
            return Err(R::NoProviderSessionId);
        };
        for dir in roots.agy_dirs() {
            if let Some(path) = otto_transcript::roots::agy_transcript_path_under(dir, psid) {
                return Ok(path);
            }
        }
        return Err(R::TranscriptMissing);
    }
    let dirs: Vec<&Path> = match family.as_str() {
        "claude" => roots.claude_dirs().collect(),
        "codex" => roots.codex_dirs().collect(),
        _ => return Err(R::ProviderUnsupported),
    };
    let mut last = Err(R::TranscriptMissing);
    for dir in dirs {
        // Only the provider's own root is read, so `dir` fills both slots.
        match transcript_path_in_roots(dir, dir, &family, cwd, provider_session_id) {
            Ok(path) => return Ok(path),
            Err(R::NoProviderSessionId) => return Err(R::NoProviderSessionId),
            Err(e) => last = Err(e),
        }
    }
    last
}

/// [`transcript_path`] against explicit provider roots (`<claude projects>`,
/// `<codex sessions>`) — the daemon derives them from `OTTO_TRANSCRIPT_ROOTS`
/// (or empty per-daemon dirs under `OTTO_E2E=1`) so a throwaway daemon never
/// reads the real `~/.claude` / `~/.codex`.
#[allow(clippy::disallowed_methods)] // sync helper: blocking by contract — async callers offload it
pub fn transcript_path_in_roots(
    claude_root: &Path,
    codex_root: &Path,
    provider: &str,
    cwd: &str,
    provider_session_id: Option<&str>,
) -> Result<PathBuf, otto_transcript::UnavailableReason> {
    use otto_transcript::UnavailableReason as R;
    match provider {
        "claude" | "codex" => {}
        _ => return Err(R::ProviderUnsupported),
    }
    let Some(psid) = provider_session_id.filter(|s| !s.is_empty()) else {
        return Err(R::NoProviderSessionId);
    };
    match provider {
        "claude" => {
            let exact = claude_root
                .join(claude_project_dir_name(cwd))
                .join(format!("{psid}.jsonl"));
            if exact.is_file() {
                return Ok(exact);
            }
            let target = format!("{psid}.jsonl");
            if let Ok(entries) = std::fs::read_dir(claude_root) {
                for entry in entries.flatten() {
                    let candidate = entry.path().join(&target);
                    if candidate.is_file() {
                        return Ok(candidate);
                    }
                }
            }
            Err(R::TranscriptMissing)
        }
        _ => crate::manager::codex_rollout_path_under(codex_root, psid)
            .ok_or(R::CodexRolloutUnresolved),
    }
}

/// Does an agy (Antigravity Gemini CLI) conversation for `provider_session_id`
/// exist under `home`? agy stores each conversation as
/// `~/.gemini/antigravity-cli/conversations/<id>.db` (or `.pb`). Returns
/// `Unknown` on filesystem errors; another present format still proves `Exists`.
pub fn agy_conversation_exists(home: &Path, provider_session_id: &str) -> Resumability {
    let dir = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("conversations");
    let mut unknown = false;
    for ext in ["db", "pb"] {
        match file_resumability(&dir.join(format!("{provider_session_id}.{ext}"))) {
            Resumability::Exists => return Resumability::Exists,
            Resumability::Unknown => unknown = true,
            Resumability::Gone => {}
        }
    }
    if unknown {
        Resumability::Unknown
    } else {
        Resumability::Gone
    }
}

/// Decide whether a non-live agent session's conversation can still be resumed
/// by its provider, by checking the on-disk transcript.
///
/// - `claude`: existence of `<sid>.jsonl` under `~/.claude/projects`.
/// - `agy`: existence of `<sid>.db|.pb` under `~/.gemini/antigravity-cli/conversations`.
/// - any other provider (incl. `codex`, whose rollout path isn't checked here):
///   `Unknown` — we can't verify, so keep.
///
/// `home` is the user's home dir (`$HOME`); `provider_session_id` is the
/// provider-side id used for resume.
pub fn check_resumability(
    home: &Path,
    provider: &str,
    cwd: &str,
    provider_session_id: &str,
) -> Resumability {
    check_resumability_with_claude_dir(home, provider, cwd, provider_session_id, None)
}

pub fn check_resumability_with_claude_dir(
    home: &Path,
    provider: &str,
    cwd: &str,
    provider_session_id: &str,
    claude_config_dir: Option<&Path>,
) -> Resumability {
    let family = if matches!(provider, "claude" | "codex" | "agy") {
        provider.to_string()
    } else {
        crate::providers::infer_model_family(None, "", provider)
            .unwrap_or_else(|| provider.to_string())
    };
    match family.as_str() {
        "claude" => {
            let mut unknown = false;
            if let Some(custom) = claude_config_dir {
                match claude_transcript_exists_under(
                    &custom.join("projects"),
                    cwd,
                    provider_session_id,
                ) {
                    Resumability::Exists => return Resumability::Exists,
                    Resumability::Unknown => unknown = true,
                    Resumability::Gone => {}
                }
            }
            match claude_transcript_exists(home, cwd, provider_session_id) {
                Resumability::Exists => Resumability::Exists,
                Resumability::Unknown => Resumability::Unknown,
                Resumability::Gone if unknown => Resumability::Unknown,
                Resumability::Gone => Resumability::Gone,
            }
        }
        "agy" => agy_conversation_exists(home, provider_session_id),
        _ => Resumability::Unknown,
    }
}

/// [`check_resumability`] on the blocking pool. A claude miss on the exact
/// path falls back to a `read_dir` of `~/.claude/projects` plus a stat per
/// project dir — the dead-session pruner paid that once per candidate session,
/// inline on a runtime worker. A failed task reads as `Unknown` (keep).
pub async fn check_resumability_async(
    home: &Path,
    provider: &str,
    cwd: &str,
    provider_session_id: &str,
) -> Resumability {
    check_resumability_with_claude_dir_async(home, provider, cwd, provider_session_id, None).await
}

pub async fn check_resumability_with_claude_dir_async(
    home: &Path,
    provider: &str,
    cwd: &str,
    provider_session_id: &str,
    claude_config_dir: Option<PathBuf>,
) -> Resumability {
    let (home, provider) = (home.to_path_buf(), provider.to_string());
    let (cwd, sid) = (cwd.to_string(), provider_session_id.to_string());
    tokio::task::spawn_blocking(move || {
        check_resumability_with_claude_dir(
            &home,
            &provider,
            &cwd,
            &sid,
            claude_config_dir.as_deref(),
        )
    })
    .await
    .unwrap_or(Resumability::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn unreadable_transcript_is_unknown_not_gone() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let path = claude_transcript_path(home.path(), "/x", "id");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // ELOOP is deterministic even when the test runner has root privileges.
        symlink(&path, &path).unwrap();
        assert_eq!(
            claude_transcript_exists(home.path(), "/x", "id"),
            Resumability::Unknown
        );
        let dir = home.path().join(".gemini/antigravity-cli/conversations");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("id.db");
        symlink(&path, &path).unwrap();
        assert_eq!(
            agy_conversation_exists(home.path(), "id"),
            Resumability::Unknown
        );
        std::fs::write(dir.join("id.pb"), b"present").unwrap();
        assert_eq!(
            agy_conversation_exists(home.path(), "id"),
            Resumability::Exists
        );
    }

    #[test]
    fn project_dir_encoding_matches_claude() {
        // Verified against a real ~/.claude/projects entry.
        assert_eq!(
            claude_project_dir_name("/Users/dev/project"),
            "-Users-dev-project"
        );
        // Dots become dashes; consecutive separators stay (each maps 1:1).
        assert_eq!(
            claude_project_dir_name("/Users/x/.config/my.app"),
            "-Users-x--config-my-app"
        );
        // ALL non-alphanumerics map to '-' (claude's convention) — spaces, @, +.
        assert_eq!(
            claude_project_dir_name("/Users/x/my app@v2+beta"),
            "-Users-x-my-app-v2-beta"
        );
    }

    #[test]
    fn transcript_path_is_under_projects() {
        let home = Path::new("/home/u");
        let p = claude_transcript_path(home, "/Users/dev/project", "abc-123");
        assert_eq!(
            p,
            Path::new("/home/u/.claude/projects/-Users-dev-project/abc-123.jsonl")
        );
    }

    #[test]
    fn exists_via_exact_path() {
        let home = tempfile::tempdir().unwrap();
        let cwd = "/Users/dev/project";
        let sid = "11111111-2222-3333-4444-555555555555";
        let dir = home
            .path()
            .join(".claude")
            .join("projects")
            .join(claude_project_dir_name(cwd));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{sid}.jsonl")), b"{}").unwrap();

        assert_eq!(
            claude_transcript_exists(home.path(), cwd, sid),
            Resumability::Exists
        );
        assert_eq!(
            check_resumability(home.path(), "claude", cwd, sid),
            Resumability::Exists
        );
    }

    #[test]
    fn exists_via_fallback_scan_when_cwd_encoding_differs() {
        let home = tempfile::tempdir().unwrap();
        let sid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        // File lives in a project dir that does NOT match the cwd we pass in.
        let dir = home
            .path()
            .join(".claude")
            .join("projects")
            .join("-some-other-encoded-dir");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{sid}.jsonl")), b"{}").unwrap();

        assert_eq!(
            claude_transcript_exists(home.path(), "/a/mismatched/cwd", sid),
            Resumability::Exists
        );
    }

    #[test]
    fn gone_when_no_transcript() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".claude").join("projects")).unwrap();
        assert_eq!(
            claude_transcript_exists(home.path(), "/Users/x/proj", "no-such-id"),
            Resumability::Gone
        );
        assert_eq!(
            check_resumability(home.path(), "claude", "/Users/x/proj", "no-such-id"),
            Resumability::Gone
        );
    }

    #[test]
    fn gone_when_projects_dir_missing() {
        let home = tempfile::tempdir().unwrap();
        // No ~/.claude/projects at all.
        assert_eq!(
            claude_transcript_exists(home.path(), "/Users/x/proj", "id"),
            Resumability::Gone
        );
    }

    #[test]
    fn transcript_path_resolves_claude_and_classifies_failures() {
        use otto_transcript::UnavailableReason as R;
        let home = tempfile::tempdir().unwrap();
        let sid = "11111111-2222-3333-4444-555555555555";
        // No id → NoProviderSessionId; shell → ProviderUnsupported.
        assert_eq!(
            transcript_path(home.path(), "claude", "/x", None),
            Err(R::NoProviderSessionId)
        );
        assert_eq!(
            transcript_path(home.path(), "shell", "/x", Some(sid)),
            Err(R::ProviderUnsupported)
        );
        assert_eq!(
            transcript_path(home.path(), "agy", "/x", Some(sid)),
            Err(R::TranscriptMissing)
        );
        let agy_logs = home
            .path()
            .join(".gemini/antigravity-cli/brain")
            .join(sid)
            .join(".system_generated/logs");
        std::fs::create_dir_all(&agy_logs).unwrap();
        let agy_full = agy_logs.join("transcript_full.jsonl");
        std::fs::write(&agy_full, b"{}\n").unwrap();
        assert_eq!(
            transcript_path(home.path(), "agy", "/x", Some(sid)),
            Ok(agy_full)
        );
        // Missing file → TranscriptMissing; present (even under a differently
        // encoded project dir) → the path.
        assert_eq!(
            transcript_path(home.path(), "claude", "/x", Some(sid)),
            Err(R::TranscriptMissing)
        );
        let dir = home.path().join(".claude").join("projects").join("-other");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{sid}.jsonl"));
        std::fs::write(&file, b"{}").unwrap();
        assert_eq!(
            transcript_path(home.path(), "claude", "/x", Some(sid)),
            Ok(file)
        );
    }

    #[test]
    fn unknown_provider_is_unverifiable() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            check_resumability(home.path(), "codex", "/Users/x/proj", "id"),
            Resumability::Unknown
        );
        assert_eq!(
            check_resumability(home.path(), "shell", "/Users/x/proj", "id"),
            Resumability::Unknown
        );
    }

    #[test]
    fn claude_project_index_scans_once_and_checks_presence() {
        let root = tempfile::tempdir().unwrap();
        let proj = root.path().join("projects");
        let p1 = proj.join("-Users-a");
        let p2 = proj.join("-Users-b");
        std::fs::create_dir_all(&p1).unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        std::fs::write(p1.join("sid-1.jsonl"), b"{}").unwrap();
        std::fs::write(p2.join("sid-2.jsonl"), b"{}").unwrap();
        let idx = ClaudeProjectIndex::scan(&proj);
        assert_eq!(idx.check("sid-1"), Resumability::Exists);
        assert_eq!(idx.check("sid-2"), Resumability::Exists);
        assert_eq!(idx.check("missing"), Resumability::Gone);
    }
}
