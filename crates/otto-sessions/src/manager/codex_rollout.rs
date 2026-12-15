//! Reading a codex rollout's first user prompt for provider-id capture
//! ([`super::pick_codex_rollout`]'s content arbitration). Split out of
//! `manager.rs` (LOC ratchet).

/// First user prompt recorded in a rollout, if any; `None` means "no prompt
/// reached this conversation yet". Two layouts:
///
/// - older codex: an `event_msg` whose payload is
///   `{"type": "user_message", "message": …}`;
/// - codex 0.167+ (seen on the field install, 2026-11): no `user_message`
///   event at all — the prompt is an `event_msg` `item_completed` whose
///   `item` is `{"type": "UserMessage", "content": [{"type": "text",
///   "text": …}]}` (it also appears as a `response_item` user message, after
///   the injected `<environment_context>` one, so that form is not used).
///   The rollout is also created eagerly at startup (meta line first), not
///   on the first prompt.
///
/// Reading only the old layout made every candidate "inconclusive", so two
/// or more same-cwd captures in flight (a review fan-out) stayed Ambiguous
/// until the window closed — "no matching session found; won't
/// auto-resume" — and a prompt that clearly differed no longer excluded
/// another session's rollout.
/// Reading a codex rollout's first user prompt and arbitrating candidate rollouts
/// for provider-id capture + activity checks. Split out of `manager.rs` (LOC ratchet).
use super::{
    codex_rollout_match, codex_rollout_path_under, normalize_pty_input, recent_codex_rollouts,
    RolloutPick, CAPTURE_PROBE_MIN_CHARS,
};

pub(super) type CodexCandidate = (std::time::SystemTime, String, std::path::PathBuf);

pub(super) fn discover_codex_candidates(
    sessions_root: &std::path::Path,
    cwd: &str,
    floor: std::time::SystemTime,
) -> Vec<CodexCandidate> {
    recent_codex_rollouts(sessions_root, floor)
        .into_iter()
        .filter_map(|path| {
            let (session_id, mtime) = codex_rollout_match(&path, cwd)?;
            Some((mtime, session_id, path))
        })
        .collect()
}

pub(super) fn arbitrate_codex_candidates(
    candidates: Vec<CodexCandidate>,
    claimed: &std::collections::HashSet<&str>,
    probe: Option<&str>,
) -> RolloutPick {
    let mut candidates: Vec<CodexCandidate> = candidates
        .into_iter()
        .filter(|(_, sid, _)| !claimed.contains(sid.as_str()))
        .collect();
    if candidates.is_empty() {
        return RolloutPick::Nothing;
    }
    let probe = probe.filter(|p| p.chars().count() >= CAPTURE_PROBE_MIN_CHARS);
    let Some(probe) = probe else {
        return match candidates.len() {
            1 => RolloutPick::Claim(candidates.remove(0).1),
            _ => RolloutPick::Ambiguous,
        };
    };
    let mut confirmed: Vec<(std::time::SystemTime, String)> = Vec::new();
    let mut inconclusive: Vec<String> = Vec::new();
    for (mtime, sid, path) in candidates {
        match codex_rollout_first_user_message(&path) {
            Some(msg) => {
                let msg = normalize_pty_input(msg.as_bytes());
                let a: Vec<char> = probe.chars().take(120).collect();
                let b: Vec<char> = msg.chars().take(120).collect();
                let n = a.len().min(b.len());
                if n >= CAPTURE_PROBE_MIN_CHARS && a[..n] == b[..n] {
                    confirmed.push((mtime, sid));
                }
            }
            None => inconclusive.push(sid),
        }
    }
    confirmed.sort_by_key(|(t, _)| *t);
    if let Some((_, sid)) = confirmed.into_iter().next() {
        return RolloutPick::Claim(sid);
    }
    match inconclusive.len() {
        0 => RolloutPick::Nothing,
        1 => RolloutPick::Claim(inconclusive.remove(0)),
        _ => RolloutPick::Ambiguous,
    }
}

pub(super) fn pick_codex_rollout(
    sessions_root: &std::path::Path,
    cwd: &str,
    floor: std::time::SystemTime,
    claimed: &std::collections::HashSet<&str>,
    probe: Option<&str>,
) -> RolloutPick {
    let candidates = discover_codex_candidates(sessions_root, cwd, floor);
    arbitrate_codex_candidates(candidates, claimed, probe)
}

/// Grace window after a daemon-confirmed child exit during which the kernel's
/// final buffered flush to the rollout file can still land.
const CONFIRMED_EXIT_FLUSH_GRACE: std::time::Duration = std::time::Duration::from_millis(250);

/// Maximum mtime age of a rollout file that could plausibly still be actively
/// written by another live process. On cold daemon boot / resume after suspend,
/// `now - mtime > 1 s` is always true, so checking this first skips the 750 ms
/// settle sleep in <0.05 ms.
const ACTIVE_WRITER_MTIME_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);

/// True when the rollout file for `psid` is being actively written by some
/// process right now (size/mtime advances across a short settle window).
#[cfg(test)]
pub(super) async fn rollout_actively_written(
    sessions_root: &std::path::Path,
    psid: &str,
    known_path: Option<&std::path::Path>,
    settle: std::time::Duration,
) -> bool {
    rollout_actively_written_with_exit(sessions_root, psid, known_path, settle, None).await
}

/// [`rollout_actively_written`] that skips the blind `settle` sleep when:
/// 1. the daemon confirmed its own previous PTY child exited at
///    `confirmed_exit_at` and the rollout file was not modified after exit (+
///    flush grace), or
/// 2. the rollout file's mtime is already older than [`ACTIVE_WRITER_MTIME_WINDOW`]
///    (always true after cold daemon boot or suspend).
pub(super) async fn rollout_actively_written_with_exit(
    sessions_root: &std::path::Path,
    psid: &str,
    known_path: Option<&std::path::Path>,
    settle: std::time::Duration,
    confirmed_exit_at: Option<std::time::SystemTime>,
) -> bool {
    let stat = |p: std::path::PathBuf| async move {
        tokio::fs::metadata(p)
            .await
            .ok()
            .filter(|m| m.is_file())
            .map(|m| (m.len(), m.modified().ok()))
    };
    // Fast path: when we already know the rollout path, stat it directly
    // without spawning a blocking directory walk.
    let (path, (len_before, mod_before)) = if let Some(known) = known_path {
        let p = known.to_path_buf();
        if let Some(meta) = stat(p.clone()).await {
            (p, meta)
        } else {
            let (root, id) = (sessions_root.to_path_buf(), psid.to_string());
            let Some(found) =
                tokio::task::spawn_blocking(move || codex_rollout_path_under(&root, &id))
                    .await
                    .ok()
                    .flatten()
            else {
                return false;
            };
            let Some(meta) = stat(found.clone()).await else {
                return false;
            };
            (found, meta)
        }
    } else {
        let (root, id) = (sessions_root.to_path_buf(), psid.to_string());
        let Some(found) = tokio::task::spawn_blocking(move || codex_rollout_path_under(&root, &id))
            .await
            .ok()
            .flatten()
        else {
            return false;
        };
        let Some(meta) = stat(found.clone()).await else {
            return false;
        };
        (found, meta)
    };
    if let (Some(exit_at), Some(mtime)) = (confirmed_exit_at, mod_before) {
        let cutoff = exit_at + CONFIRMED_EXIT_FLUSH_GRACE;
        if mtime <= cutoff {
            return false;
        }
    }
    if mod_before
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > ACTIVE_WRITER_MTIME_WINDOW)
    {
        return false;
    }
    let before = Some((len_before, mod_before));
    tokio::time::sleep(settle).await;
    let after = stat(path).await;
    before != after
}

pub(super) fn codex_rollout_first_user_message(path: &std::path::Path) -> Option<String> {
    use std::io::BufRead;
    let file = std::fs::File::open(path).ok()?;
    for line in std::io::BufReader::new(file).lines().take(200) {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        let Some(p) = v.get("payload") else {
            continue;
        };
        match p.get("type").and_then(|t| t.as_str()) {
            Some("user_message") => {
                return p.get("message").and_then(|m| m.as_str()).map(str::to_owned);
            }
            Some("item_completed") => {
                let Some(item) = p
                    .get("item")
                    .filter(|i| i.get("type").and_then(|t| t.as_str()) == Some("UserMessage"))
                else {
                    continue;
                };
                let text: String = item
                    .get("content")
                    .and_then(|c| c.as_array())
                    .into_iter()
                    .flatten()
                    .filter(|part| part.get("type").and_then(|t| t.as_str()) == Some("text"))
                    .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                    .collect();
                return Some(text);
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn rollout(lines: &[serde_json::Value]) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        f
    }

    fn meta() -> serde_json::Value {
        serde_json::json!({"type": "session_meta", "payload": {"session_id": "S",
            "cwd": "/w", "originator": "codex-tui", "thread_source": "user"}})
    }

    /// The codex 0.167 layout: the environment wrapper and the prompt as
    /// `response_item` user messages, then the `UserMessage` item. The item's
    /// text is the prompt (the wrapper is never mistaken for it).
    #[test]
    fn reads_the_user_message_item_of_current_codex() {
        let user = |text: &str| {
            serde_json::json!({"type": "response_item", "payload": {"type": "message",
                "role": "user", "content": [{"type": "input_text", "text": text}]}})
        };
        let f = rollout(&[
            meta(),
            serde_json::json!({"type": "event_msg", "payload": {"type": "task_started"}}),
            user("<environment_context>\n  <cwd>/w</cwd>\n</environment_context>"),
            user("Review the diff for correctness"),
            serde_json::json!({"type": "event_msg", "payload": {"type": "item_completed",
                "item": {"type": "UserMessage", "id": "i", "client_id": null,
                    "content": [{"type": "text", "text": "Review the diff for correctness",
                        "text_elements": []}]}}}),
        ]);
        assert_eq!(
            codex_rollout_first_user_message(f.path()).as_deref(),
            Some("Review the diff for correctness")
        );
    }

    /// Eagerly created (meta + startup events, no prompt yet) → `None`; the
    /// older `user_message` event still reads.
    #[test]
    fn no_prompt_yet_is_none_and_the_old_event_still_reads() {
        let started = serde_json::json!({"type": "event_msg", "payload": {"type": "task_started"}});
        let other_item = serde_json::json!({"type": "event_msg", "payload": {"type": "item_completed",
            "item": {"type": "AgentMessage", "content": [{"type": "text", "text": "hi"}]}}});
        let f = rollout(&[meta(), started, other_item]);
        assert_eq!(codex_rollout_first_user_message(f.path()), None);
        let f = rollout(&[
            meta(),
            serde_json::json!({"type": "event_msg", "payload": {"type": "user_message",
                "message": "Scan the repository"}}),
        ]);
        assert_eq!(
            codex_rollout_first_user_message(f.path()).as_deref(),
            Some("Scan the repository")
        );
    }

    #[tokio::test]
    async fn confirmed_exit_skips_blind_settle_sleep() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-2026-12-15T10-00-00-PSID9.jsonl");
        std::fs::write(&path, format!("{}\n", meta())).unwrap();
        let exit_at = std::time::SystemTime::now();
        let t0 = std::time::Instant::now();
        let active = rollout_actively_written_with_exit(
            dir.path(),
            "PSID9",
            Some(&path),
            std::time::Duration::from_millis(750),
            Some(exit_at),
        )
        .await;
        let elapsed = t0.elapsed();
        assert!(!active);
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "expected instant skip of 750 ms sleep, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn cold_boot_stale_mtime_skips_750ms_settle_sleep() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-2026-12-15T10-00-00-PSID10.jsonl");
        let file = std::fs::File::create(&path).unwrap();
        writeln!(&file, "{}", meta()).unwrap();
        let two_secs_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2);
        file.set_modified(two_secs_ago).unwrap();
        drop(file);

        let t0 = std::time::Instant::now();
        let active = rollout_actively_written_with_exit(
            dir.path(),
            "PSID10",
            Some(&path),
            std::time::Duration::from_millis(750),
            None,
        )
        .await;
        let elapsed = t0.elapsed();
        assert!(!active);
        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "cold-boot stale rollout (>1 s old) must skip 750 ms sleep, took {elapsed:?}"
        );
    }
}
