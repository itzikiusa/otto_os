//! The mapping points otto-flows does not carry yet. Each is ONE function
//! returning today's honest fallback, so switching to the real field when
//! otto-flows gains it is a one-line change here:
//!
//! * a check's `run_by` — always `"agent"` today: every command in a flow
//!   run is run by an agent; the daemon runs none itself;
//! * a check's `duration_secs` — `None`: the evidence records no duration;
//! * an agent's `last_message` — `None`: the agent row keeps no reply;
//! * an agent's `activity` — `ThreadFlowAgent.activity`;
//! * an item's `branch` — `None`: a run works in the person's checkout;
//! * a finding's `excerpt` — read from the repository (path-confined).

use std::path::{Component, Path};

use otto_flows::types::{CheckEvidence, ThreadFlowAgent, ThreadFlowCheck, ThreadFlowRun};

use crate::types::Excerpt;

/// Who ran a check's latest evidence: `"agent"`, or `"otto"` once the
/// daemon runs commands itself.
pub fn check_run_by(_check: &ThreadFlowCheck, last: Option<&CheckEvidence>) -> Option<String> {
    last.map(|_| "agent".to_string())
}

/// How long the check's latest command took; otto-flows does not record it.
pub fn check_duration_secs(_last: Option<&CheckEvidence>) -> Option<u64> {
    None
}

/// The last thing the agent said (≤ 400 chars); not kept by otto-flows yet.
pub fn agent_last_message(_agent: &ThreadFlowAgent) -> Option<String> {
    None
}

/// The agent's live line ("editing …", "running …").
pub fn agent_activity(agent: &ThreadFlowAgent) -> Option<String> {
    let line = agent.activity.trim();
    (!line.is_empty()).then(|| clip(line, 200))
}

/// The branch the item's changes live on; `None` = the person's checkout.
pub fn item_branch(_run: Option<&ThreadFlowRun>) -> Option<String> {
    None
}

/// Lines of context on each side of a finding's line.
const CONTEXT: u32 = 3;
/// Files larger than this are not read for an excerpt.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// The code at `file:line` (±3 lines) under `root`. `None` for an absolute
/// path, a `..` step, a path that leaves `root` through a symlink, a missing
/// or oversized file, or a line past its end.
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
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let bytes = tokio::fs::read(&path).await.ok()?;
    let text = String::from_utf8_lossy(&bytes);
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

#[cfg(test)]
mod tests {
    use super::*;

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
