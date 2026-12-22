//! The mapping points from otto-flows' records to Factory's words. Each is
//! ONE small function so the source of every field is visible here:
//!
//! * a check's `run_by` — the latest evidence's runner (`"otto"` when the
//!   daemon ran the command itself, else `"agent"`);
//! * a check's `duration_secs` — the latest evidence's measured duration;
//! * an agent's `last_message` — the live line's last reply (≤ 400 chars);
//! * an agent's `quiet_secs` — since its last activity (else heartbeat);
//! * an agent's `activity` — `ThreadFlowAgent.activity`;
//! * an item's `branch` — the run's own branch; `None` = the person's
//!   checkout (a read-only run, or one from before own branches);
//! * a finding's `excerpt` — read from the tree the run ended on, or from the
//!   folder it works in (path-confined).

use std::path::{Component, Path};

use chrono::{DateTime, Utc};
use otto_flows::factory_hooks::MAX_EXCERPT_BYTES;
use otto_flows::types::{CheckEvidence, CheckRunBy, ThreadFlowAgent, ThreadFlowRun};

use crate::types::Excerpt;

/// Why the run stopped, in plain words (see [`otto_flows::plain_reason`]).
pub fn run_reason(run: &ThreadFlowRun) -> Option<String> {
    run.error_message.as_deref().map(otto_flows::plain_reason)
}

/// Who ran a check's latest evidence: `"otto"` (the daemon) or `"agent"`.
pub fn check_run_by(last: Option<&CheckEvidence>) -> Option<String> {
    last.map(|e| match e.run_by {
        CheckRunBy::Otto => "otto".to_string(),
        CheckRunBy::Agent => "agent".to_string(),
    })
}

/// The verdict is an agent's reading: no command, request or value behind it.
pub fn judged(last: &CheckEvidence) -> bool {
    last.run_by == CheckRunBy::Agent
        && last.command.is_none()
        && last.exit_code.is_none()
        && last.api.is_none()
}

/// How long the check's latest command took, in whole seconds (rounded up,
/// so a sub-second run reads 1 s, not 0); `None` when it was not measured.
pub fn check_duration_secs(last: Option<&CheckEvidence>) -> Option<u64> {
    last.and_then(|e| e.duration_secs)
        .filter(|d| d.is_finite() && *d >= 0.0)
        .map(|d| d.ceil() as u64)
}

/// The last thing the agent said (≤ 400 chars), from its live line.
pub fn agent_last_message(agent: &ThreadFlowAgent) -> Option<String> {
    last_message(agent.last_message.as_deref())
}

fn last_message(message: Option<&str>) -> Option<String> {
    let line = message?.trim();
    (!line.is_empty()).then(|| clip(line, 400))
}

/// Seconds since the agent last did something (its live line's activity),
/// falling back to its heartbeat when it has reported none yet.
pub fn agent_quiet_secs(agent: &ThreadFlowAgent, now: DateTime<Utc>) -> u64 {
    quiet_secs(agent.last_activity_at, agent.last_heartbeat_at, now)
}

fn quiet_secs(
    activity: Option<DateTime<Utc>>,
    heartbeat: DateTime<Utc>,
    now: DateTime<Utc>,
) -> u64 {
    (now - activity.unwrap_or(heartbeat)).num_seconds().max(0) as u64
}

/// The agent's live line ("editing …", "running …").
pub fn agent_activity(agent: &ThreadFlowAgent) -> Option<String> {
    let line = agent.activity.trim();
    (!line.is_empty()).then(|| clip(line, 200))
}

/// The branch the item's changes live on; `None` = the person's checkout.
pub fn item_branch(run: Option<&ThreadFlowRun>) -> Option<String> {
    run.and_then(|r| r.branch.clone())
}

/// Lines of context on each side of a finding's line.
const CONTEXT: u32 = 3;

/// The code at `file:line` (±3 lines) under `root`, for a run that works in
/// that folder. `None` for an absolute path, a `..` step, a path that leaves
/// `root` through a symlink, a missing or oversized file, or a line past its
/// end.
pub async fn excerpt(root: &Path, file: &str, line: u32) -> Option<Excerpt> {
    let relative = Path::new(file);
    if file.is_empty()
        || line == 0
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let root = tokio::fs::canonicalize(root).await.ok()?;
    // Resolving every symlink, the file must still be inside the root.
    let path = tokio::fs::canonicalize(root.join(relative)).await.ok()?;
    if !path.starts_with(&root) {
        return None;
    }
    let meta = tokio::fs::metadata(&path).await.ok()?;
    if !meta.is_file() || meta.len() > MAX_EXCERPT_BYTES {
        return None;
    }
    let bytes = tokio::fs::read(&path).await.ok()?;
    excerpt_of(&String::from_utf8_lossy(&bytes), line)
}

/// `file` as Git names it; `None` for an absolute path or a `..` step.
pub fn in_repo(file: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in Path::new(file).components() {
        match part {
            Component::Normal(name) => parts.push(name.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Line `line` of `text` with [`CONTEXT`] around it; `None` past its end.
pub fn excerpt_of(text: &str, line: u32) -> Option<Excerpt> {
    if line == 0 {
        return None;
    }
    let start = line.saturating_sub(CONTEXT).max(1);
    let lines: Vec<String> = text
        .lines()
        .skip(start as usize - 1)
        .take((line - start + CONTEXT + 1) as usize)
        .map(|l| clip(l, 400))
        .collect();
    (!lines.is_empty() && text.lines().count() >= line as usize).then_some(Excerpt {
        start_line: start,
        lines,
    })
}

/// At most `max` characters, with an ellipsis when cut.
pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// At most `max` bytes of `text`, cut after a whole line and saying so; as it
/// is when it fits.
pub fn clip_lines(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let kept = &text[..text.floor_char_boundary(max)];
    let kept = &kept[..kept.rfind('\n').unwrap_or(kept.len())];
    let left = text[kept.len()..].trim().lines().count();
    let s = if left == 1 { "" } else { "s" };
    format!("{}\n\n_Cut here; {left} more line{s}._", kept.trim_end())
}

/// `line` cut after its last whole word within `max` characters, with an
/// ellipsis; as it is when it fits. One word longer than that is cut inside.
pub fn clip_words(line: &str, max: usize) -> String {
    let cut = clip(line, max);
    if cut == line {
        return cut;
    }
    let kept = &cut[..cut.len() - '…'.len_utf8()];
    let mid_word = line[kept.len()..].starts_with(|c: char| !c.is_whitespace());
    let whole = match kept.rfind(char::is_whitespace) {
        Some(at) if mid_word => &kept[..at],
        _ => kept,
    };
    let whole = whole.trim_end_matches(|c: char| c.is_whitespace() || ",;:.-–—".contains(c));
    format!("{whole}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_line_is_cut_after_a_whole_word() {
        assert_eq!(clip_words("fits as it is", 13), "fits as it is");
        assert_eq!(clip_words("cut after a whole word", 16), "cut after a…");
        assert_eq!(clip_words("exactly here, and on", 14), "exactly here…");
        assert_eq!(clip_words("onewordthatneverends", 8), "oneword…");
        assert_eq!(clip_words("été à la mer", 7), "été à…");
    }

    fn evidence(run_by: &str, duration: Option<f64>) -> CheckEvidence {
        serde_json::from_value(serde_json::json!({
            "round": 1, "kind": "command", "passed": true, "summary": "ok",
            "command": "cargo test", "exit_code": 0, "output_tail": "",
            "value": null, "files": [], "session_id": null,
            "at": "2026-12-21T10:00:00Z", "run_by": run_by, "duration_secs": duration,
        }))
        .unwrap()
    }

    #[test]
    fn a_checks_runner_and_duration_come_from_its_latest_evidence() {
        let otto = evidence("otto", Some(2.2));
        assert_eq!(check_run_by(Some(&otto)).as_deref(), Some("otto"));
        assert_eq!(check_duration_secs(Some(&otto)), Some(3));
        let agent = evidence("agent", None);
        assert_eq!(check_run_by(Some(&agent)).as_deref(), Some("agent"));
        assert_eq!(check_duration_secs(Some(&agent)), None);
        assert_eq!(
            check_duration_secs(Some(&evidence("otto", Some(0.2)))),
            Some(1)
        );
        assert_eq!(check_run_by(None), None);
    }

    #[test]
    fn an_agents_last_message_and_quiet_time_come_from_its_live_line() {
        assert_eq!(
            last_message(Some("  done with A  ")).as_deref(),
            Some("done with A")
        );
        assert_eq!(last_message(Some("   ")), None);
        assert_eq!(last_message(None), None);
        assert_eq!(
            last_message(Some(&"x".repeat(500)))
                .unwrap()
                .chars()
                .count(),
            400
        );
        let at = |s: i64| DateTime::<Utc>::from_timestamp(s, 0).unwrap();
        assert_eq!(quiet_secs(Some(at(90)), at(100), at(130)), 40);
        assert_eq!(quiet_secs(None, at(100), at(130)), 30);
        assert_eq!(quiet_secs(Some(at(200)), at(100), at(130)), 0);
    }

    #[tokio::test]
    async fn an_excerpt_is_the_line_with_three_either_side() {
        let dir = tempfile::tempdir().unwrap();
        let body: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), body).unwrap();
        let e = excerpt(dir.path(), "src/a.rs", 10).await.unwrap();
        assert_eq!(e.start_line, 7);
        assert_eq!(e.lines.first().unwrap(), "line 7");
        assert_eq!(e.lines.last().unwrap(), "line 13");
        let top = excerpt(dir.path(), "src/a.rs", 1).await.unwrap();
        assert_eq!((top.start_line, top.lines.len()), (1, 4));
        assert!(excerpt(dir.path(), "src/a.rs", 99).await.is_none());
    }

    #[tokio::test]
    async fn an_excerpt_never_leaves_the_repository() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "token\n").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret");
        assert!(
            excerpt(dir.path(), secret.to_str().unwrap(), 1)
                .await
                .is_none()
        );
        assert!(excerpt(dir.path(), "../secret", 1).await.is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, dir.path().join("link")).unwrap();
            assert!(excerpt(dir.path(), "link", 1).await.is_none());
        }
    }
}
