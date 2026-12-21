//! Bounded input snapshots and successful-analysis cursors. No transcript body
//! is persisted here; checkpoint hashes contain no recoverable conversation.
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use otto_core::agent_runtime::{RuntimeSession, TurnItem, TurnItemKind, TurnItemStatus};
use otto_core::{domain::Session, Result};
use otto_state::{AgentRuntimeRepo, ImprovementsRepo, SessionsRepo};
use otto_transcript::Provider;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::digest::{
    add_skill, append_recent, collect_skill_mentions, digest_for_provider, join_tail,
    SessionDigest, PER_SESSION_TEXT_CAP,
};

const MAX_READ: u64 = 2 * 1024 * 1024;
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Checkpoint {
    #[serde(default)]
    path: String,
    #[serde(default)]
    identity: String,
    #[serde(default)]
    modified: String,
    #[serde(default)]
    file_len: u64,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    anchor: String,
    #[serde(default)]
    trail_id: Option<String>,
    #[serde(default)]
    skills: Vec<String>,
}

pub(crate) struct EvidenceBatch {
    pub digest: Option<SessionDigest>,
    pub checkpoint: serde_json::Value,
}

/// Cursor for incremental evidence collection from a structured Thread
/// (`agent_runtime_sessions`). No transcript body is stored in the checkpoint.
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ThreadCheckpoint {
    #[serde(default)]
    pub last_sequence: u64,
    #[serde(default)]
    pub skills: Vec<String>,
}

/// Explicit breakdown of which evidence sources contributed to a
/// self-improvement run (and which were excluded or deduplicated).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCoverage {
    pub pty_sessions: usize,
    pub structured_threads: usize,
    pub skipped_unopted: usize,
    pub deduplicated: usize,
    #[serde(default)]
    pub excluded_private_projects: usize,
    #[serde(default)]
    pub contributed_sources: Vec<String>,
}

impl SourceCoverage {
    /// Human-readable + machine-parseable summary tag embedded in the run
    /// summary so both the UI and `GET /improvement/runs/{run_id}` surface
    /// exact source coverage without requiring a DB migration.
    pub fn format_summary_line(&self) -> String {
        let sources = if self.contributed_sources.is_empty() {
            "none".to_string()
        } else {
            self.contributed_sources.join(", ")
        };
        if self.excluded_private_projects > 0 {
            format!(
                "Source coverage: pty_sessions={}, structured_threads={}, skipped_unopted={}, deduplicated={}, excluded_private_projects={} (sources: {})",
                self.pty_sessions,
                self.structured_threads,
                self.skipped_unopted,
                self.deduplicated,
                self.excluded_private_projects,
                sources
            )
        } else {
            format!(
                "Source coverage: pty_sessions={}, structured_threads={}, skipped_unopted={}, deduplicated={} (sources: {})",
                self.pty_sessions,
                self.structured_threads,
                self.skipped_unopted,
                self.deduplicated,
                sources
            )
        }
    }

    /// Extract a [`SourceCoverage`] previously emitted by
    /// [`Self::format_summary_line`] from a run summary string.
    pub fn parse_from_summary(summary: &str) -> Option<Self> {
        let line = summary
            .lines()
            .rev()
            .find_map(|l| l.trim().strip_prefix("Source coverage:"))?;
        let (counts_part, sources_part) = match line.split_once("(sources:") {
            Some((c, s)) => (c.trim(), s.trim().trim_end_matches(')').trim()),
            None => (line.trim(), ""),
        };
        let mut cov = Self::default();
        let mut saw_any = false;
        for kv in counts_part.split(',') {
            let Some((k, v)) = kv.trim().split_once('=') else {
                continue;
            };
            let Ok(n) = v.trim().parse::<usize>() else {
                continue;
            };
            match k.trim() {
                "pty_sessions" => {
                    cov.pty_sessions = n;
                    saw_any = true;
                }
                "structured_threads" => {
                    cov.structured_threads = n;
                    saw_any = true;
                }
                "skipped_unopted" => {
                    cov.skipped_unopted = n;
                    saw_any = true;
                }
                "deduplicated" => {
                    cov.deduplicated = n;
                    saw_any = true;
                }
                "excluded_private_projects" => {
                    cov.excluded_private_projects = n;
                    saw_any = true;
                }
                _ => {}
            }
        }
        if !saw_any {
            return None;
        }
        if !sources_part.is_empty() && sources_part != "none" {
            cov.contributed_sources = sources_part
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        Some(cov)
    }
}

/// Whether a structured Thread (`agent_runtime_sessions`) is a foreground user
/// thread eligible for self-improvement consideration (never engine-owned
/// workflow, review, channel, scheduled-task, or personal-agent threads).
pub(crate) fn is_runtime_thread_eligible(session: &RuntimeSession) -> bool {
    if session.meta_flag("personal_agent") {
        return false;
    }
    if let Some(src) = session
        .meta
        .as_ref()
        .and_then(|m| m.get("source"))
        .and_then(|v| v.as_str())
    {
        if matches!(
            src,
            "workflow"
                | "review"
                | "review_summarizer"
                | "channel"
                | "scheduled_task"
                | "personal_agent"
                | "skilleval"
                | "skill_review"
        ) {
            return false;
        }
    }
    true
}

/// Whether an eligible structured Thread is explicitly opted into
/// self-improvement. Private threads (`meta.private == true`) and threads with
/// explicit opt-out (`evolve: false` / `self_improve: false`) or no opt-in are
/// excluded and accounted for in `SourceCoverage::skipped_unopted`.
pub(crate) fn is_runtime_thread_opted_in(session: &RuntimeSession) -> bool {
    if !is_runtime_thread_eligible(session) {
        return false;
    }
    let Some(meta) = session.meta.as_ref() else {
        return false;
    };
    if meta.get("private").and_then(|v| v.as_bool()) == Some(true) {
        return false;
    }
    if meta.get("evolve").and_then(|v| v.as_bool()) == Some(false)
        || meta.get("self_improve").and_then(|v| v.as_bool()) == Some(false)
        || meta
            .get("self_improvement_opt_in")
            .and_then(|v| v.as_bool())
            == Some(false)
    {
        return false;
    }
    meta.get("evolve").and_then(|v| v.as_bool()) == Some(true)
        || meta.get("self_improve").and_then(|v| v.as_bool()) == Some(true)
        || meta
            .get("self_improvement_opt_in")
            .and_then(|v| v.as_bool())
            == Some(true)
}

/// Canonical SHA-256 fingerprint of a digest's conversational evidence used to
/// deduplicate mirrored activity across PTY sessions and structured Threads.
pub(crate) fn content_fingerprint(text: &str) -> Option<String> {
    let mut normalized = String::with_capacity(text.len().min(4096));
    for line in text.lines() {
        let mut s = line.trim();
        // Normalize trail vs transcript user prefixes so a mirrored prompt is
        // recognized identically across PTY trail and structured Thread items.
        for prefix in ["USER prompt:", "USER note:", "USER:", "ASSISTANT:"] {
            if let Some(rest) = s.strip_prefix(prefix) {
                s = rest.trim();
                break;
            }
        }
        if s.is_empty() {
            continue;
        }
        for word in s.split_whitespace() {
            if !normalized.is_empty() {
                normalized.push(' ');
            }
            for ch in word.chars() {
                for lc in ch.to_lowercase() {
                    normalized.push(lc);
                }
            }
        }
    }
    if normalized.is_empty() {
        return None;
    }
    Some(hex::encode(Sha256::digest(normalized.as_bytes())))
}

/// Collect bounded evidence from one structured Thread (`agent_runtime_sessions`)
/// using its persisted `agent_runtime_entities` projection.
pub(crate) async fn collect_runtime_thread(
    thread: &RuntimeSession,
    runtime_repo: &AgentRuntimeRepo,
    previous: &serde_json::Value,
    since_ts: Option<DateTime<Utc>>,
) -> Result<EvidenceBatch> {
    let mut checkpoint: ThreadCheckpoint =
        serde_json::from_value(previous.clone()).unwrap_or_default();
    let rows = runtime_repo.raw_entities(&thread.id).await?;
    let mut items: Vec<(u64, TurnItem)> = Vec::new();
    let mut max_seq = checkpoint.last_sequence;
    for row in rows {
        if row.sequence <= checkpoint.last_sequence {
            continue;
        }
        if row.kind != "turn_item" {
            continue;
        }
        let Ok(item) = serde_json::from_str::<TurnItem>(&row.payload_json) else {
            continue;
        };
        if item.is_streaming() {
            continue;
        }
        if let Some(cutoff) = since_ts {
            let item_ts = item.completed_at.unwrap_or(item.updated_at);
            if item_ts < cutoff {
                continue;
            }
        }
        max_seq = max_seq.max(row.sequence);
        items.push((row.sequence, item));
    }
    items.sort_by_key(|(seq, item)| (item.ordinal, *seq));

    let mut digest = SessionDigest {
        session_id: format!("thread:{}", thread.id),
        title: format!("{} [thread:{}]", thread.title, thread.provider.as_str()),
        turns: 0,
        skills_used: vec![],
        tool_errors: 0,
        text: String::new(),
    };
    let mut user_parts: Vec<String> = Vec::new();
    let mut assistant_parts: Vec<String> = Vec::new();

    for (_, item) in items {
        let failed_status = item.status == TurnItemStatus::Failed || item.error.is_some();
        match item.kind {
            TurnItemKind::UserMessage { text, .. } => {
                if !text.trim().is_empty() {
                    collect_skill_mentions(&text, &mut digest.skills_used);
                    user_parts.push(format!("\nUSER: {text}"));
                    digest.turns += 1;
                }
            }
            TurnItemKind::AssistantMessage {
                text,
                streaming: false,
                ..
            } => {
                if !text.trim().is_empty() {
                    assistant_parts.push(format!("\nASSISTANT: {text}"));
                    digest.turns += 1;
                }
            }
            TurnItemKind::DynamicTool {
                tool_name, input, ..
            } => {
                if tool_name == "Skill" {
                    if let Some(skill) = input.get("skill").and_then(serde_json::Value::as_str) {
                        add_skill(&mut digest.skills_used, skill);
                    }
                } else if tool_name == "ToolSearch" {
                    if let Some(rest) = input
                        .get("query")
                        .and_then(serde_json::Value::as_str)
                        .and_then(|q| q.strip_prefix("select:"))
                    {
                        for name in rest.split(',') {
                            add_skill(&mut digest.skills_used, name.trim());
                        }
                    }
                }
                if failed_status {
                    digest.tool_errors += 1;
                }
            }
            TurnItemKind::CommandExecution { exit_code, .. } => {
                if failed_status || exit_code.is_some_and(|c| c != 0) {
                    digest.tool_errors += 1;
                }
            }
            TurnItemKind::Error { .. } => {
                digest.tool_errors += 1;
            }
            _ => {}
        }
    }

    digest.text = if user_parts.is_empty() {
        join_tail(&assistant_parts, PER_SESSION_TEXT_CAP)
    } else if assistant_parts.is_empty() {
        join_tail(&user_parts, PER_SESSION_TEXT_CAP)
    } else {
        let u = join_tail(&user_parts, 2500);
        let a = join_tail(&assistant_parts, 1500);
        let mut out = String::with_capacity(u.len() + a.len());
        out.push_str(&u);
        out.push_str(&a);
        out
    };

    for skill in &checkpoint.skills {
        add_skill(&mut digest.skills_used, skill);
    }
    digest.skills_used.retain(|name| {
        !name.is_empty()
            && name.len() <= 200
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    digest.skills_used.truncate(64);
    checkpoint.last_sequence = max_seq;
    checkpoint.skills = digest.skills_used.clone();

    Ok(EvidenceBatch {
        digest: (!digest.text.trim().is_empty() || digest.tool_errors > 0).then_some(digest),
        checkpoint: serde_json::to_value(checkpoint).unwrap_or_default(),
    })
}

fn anchor(file: &mut std::fs::File, offset: u64) -> std::io::Result<String> {
    let start = offset.saturating_sub(256);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (offset - start) as usize];
    file.read_exact(&mut bytes)?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

/// Read at most 2 MiB and only complete lines. A truncated/replaced source
/// resets the cursor, verified by the preceding-byte anchor rather than size.
fn read_delta(path: &Path, previous: &Checkpoint) -> std::io::Result<(String, Checkpoint)> {
    let mut file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    let len = metadata.len();
    let identity = format!("{}:{}", metadata.dev(), metadata.ino());
    let modified = format!("{}:{}", metadata.mtime(), metadata.mtime_nsec());
    let path_text = path.to_string_lossy().to_string();
    let same = previous.path == path_text
        && previous.identity == identity
        && (previous.file_len != len || previous.modified == modified)
        && previous.offset <= len
        && anchor(&mut file, previous.offset)? == previous.anchor;
    let offset = if same { previous.offset } else { 0 };
    let start = offset.max(len.saturating_sub(MAX_READ));
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    (&mut file).take(MAX_READ).read_to_end(&mut bytes)?;
    let skip = if start > offset {
        bytes
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| i + 1)
            .unwrap_or(bytes.len())
    } else {
        0
    };
    let complete = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let next_offset = if complete > 0 {
        start + complete as u64
    } else {
        offset
    };
    // Compute the 256-byte trailing anchor directly from the in-memory buffer
    // whenever `next_offset` falls inside it; only seek the already-open file
    // when the anchor spans bytes before `start`.
    let anchor_start = next_offset.saturating_sub(256);
    let next_anchor = if same && next_offset == previous.offset {
        previous.anchor.clone()
    } else if complete > 0 && anchor_start >= start {
        let lo = (anchor_start - start) as usize;
        hex::encode(Sha256::digest(&bytes[lo..complete]))
    } else {
        anchor(&mut file, next_offset)?
    };
    let next = Checkpoint {
        path: path_text,
        identity,
        modified,
        file_len: len,
        offset: next_offset,
        anchor: next_anchor,
        trail_id: previous.trail_id.clone(),
        skills: previous.skills.clone(),
    };
    let body = if complete > skip {
        String::from_utf8_lossy(&bytes[skip..complete]).into_owned()
    } else {
        String::new()
    };
    Ok((body, next))
}

fn resolve_path(session: &Session, persisted: Option<String>, data_dir: &Path) -> Option<PathBuf> {
    if let Some(path) = persisted.map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(path);
    }
    let provider = session
        .meta
        .get("nested_provider")
        .and_then(|v| v.as_str())
        .unwrap_or(&session.provider);
    let cwd = session
        .meta
        .get("nested_cwd")
        .and_then(|v| v.as_str())
        .unwrap_or(&session.cwd);
    // The same roots the conversation view resolves through (architecture-6-01):
    // the account home, else the explicit pair / isolated fixture / defaults —
    // a throwaway daemon never discovers a real user's transcript tree.
    let roots = otto_transcript::roots::TranscriptRoots::for_session(&session.meta, data_dir);
    otto_sessions::transcript_path_in(
        &roots,
        provider,
        cwd,
        session.provider_session_id.as_deref(),
    )
    .ok()
}

pub(crate) async fn collect(
    session: &Session,
    sessions: &SessionsRepo,
    improvements: &ImprovementsRepo,
    data_dir: &Path,
    previous: &serde_json::Value,
    lookback_hours: u32,
) -> Result<EvidenceBatch> {
    let mut checkpoint: Checkpoint = serde_json::from_value(previous.clone()).unwrap_or_default();
    let provider_name = session
        .meta
        .get("nested_provider")
        .and_then(|v| v.as_str())
        .unwrap_or(&session.provider)
        .to_owned();
    let mut digest = SessionDigest {
        session_id: session.id.clone(),
        title: format!("{} [{}]", session.title, provider_name),
        turns: 0,
        skills_used: vec![],
        tool_errors: 0,
        text: String::new(),
    };
    if let Some(provider) = Provider::parse(&provider_name).filter(|p| *p != Provider::Agy) {
        let persisted = sessions.transcript_path(&session.id).await?;
        let s = session.clone();
        let dir = data_dir.to_owned();
        let prev = checkpoint.clone();
        let sid = session.id.clone();
        let title = digest.title.clone();
        let computed = tokio::task::spawn_blocking(move || {
            let (body, next) =
                resolve_path(&s, persisted, &dir).and_then(|p| read_delta(&p, &prev).ok())?;
            let digest = digest_for_provider(&sid, &title, provider, &body);
            Some((digest, next))
        })
        .await
        .map_err(|e| otto_core::Error::Internal(format!("read learning evidence: {e}")))?;
        if let Some((next_digest, next_cp)) = computed {
            checkpoint = next_cp;
            digest = next_digest;
        }
    }
    let since = otto_state::convert::fmt(crate::config::lookback_since(lookback_hours, Utc::now()));
    let trail = improvements
        .learning_trail(&session.id, checkpoint.trail_id.as_deref(), &since)
        .await?;
    for entry in trail {
        checkpoint.trail_id = Some(entry.id);
        if entry.kind == "skill" {
            add_skill(&mut digest.skills_used, &entry.summary);
        } else if !digest.text.contains(&entry.summary) {
            collect_skill_mentions(&entry.summary, &mut digest.skills_used);
            append_recent(
                &mut digest.text,
                &format!("\nUSER {}: {}", entry.kind, entry.summary),
            );
            digest.turns += 1;
        }
    }
    // Corrections in a later interaction still refer to the skill used earlier
    // in this session. Retain only safe names, never skill bodies or prompts.
    for skill in &checkpoint.skills {
        add_skill(&mut digest.skills_used, skill);
    }
    digest.skills_used.retain(|name| {
        !name.is_empty()
            && name.len() <= 200
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    digest.skills_used.truncate(64);
    checkpoint.skills = digest.skills_used.clone();
    Ok(EvidenceBatch {
        digest: (!digest.text.trim().is_empty() || digest.tool_errors > 0).then_some(digest),
        checkpoint: serde_json::to_value(checkpoint).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursors_skip_consumed_lines_and_retry_incomplete_lines_and_replacements() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.jsonl");
        std::fs::write(&path, "first\npartial").unwrap();
        let (first, cursor) = read_delta(&path, &Checkpoint::default()).unwrap();
        assert_eq!(first, "first\n");
        assert_eq!(read_delta(&path, &cursor).unwrap().0, "");
        std::fs::write(&path, "first\npartial done\n").unwrap();
        let (delta, next) = read_delta(&path, &cursor).unwrap();
        assert_eq!(delta, "partial done\n");
        std::fs::write(&path, "other\nreplaced all\n").unwrap();
        assert_eq!(read_delta(&path, &next).unwrap().0, "other\nreplaced all\n");
    }
    #[test]
    fn replaced_file_with_identical_eof_anchor_is_reread() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.jsonl");
        let footer = "footer\n".repeat(100);
        std::fs::write(&path, format!("old correction\n{footer}")).unwrap();
        let (_, cursor) = read_delta(&path, &Checkpoint::default()).unwrap();
        let replacement = tmp.path().join("replacement");
        std::fs::write(&replacement, format!("new correction\n{footer}")).unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        let (text, _) = read_delta(&path, &cursor).unwrap();
        assert!(text.starts_with("new correction"));
    }

    #[test]
    fn large_sources_read_recent_complete_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.jsonl");
        std::fs::write(
            &path,
            format!("{}\nlatest correction\n", "old\n".repeat(MAX_READ as usize)),
        )
        .unwrap();
        let (text, checkpoint) = read_delta(&path, &Checkpoint::default()).unwrap();
        assert!(text.ends_with("latest correction\n"));
        assert!(text.len() <= MAX_READ as usize);
        assert!(read_delta(&path, &checkpoint).unwrap().0.is_empty());
    }

    #[test]
    fn source_coverage_formats_and_parses_round_trip() {
        let cov = SourceCoverage {
            pty_sessions: 1,
            structured_threads: 2,
            skipped_unopted: 3,
            deduplicated: 1,
            excluded_private_projects: 0,
            contributed_sources: vec!["session:s1".into(), "thread:t1".into(), "thread:t2".into()],
        };
        let line = cov.format_summary_line();
        assert!(line.contains("pty_sessions=1"));
        assert!(line.contains("structured_threads=2"));
        assert!(line.contains("skipped_unopted=3"));
        assert!(line.contains("deduplicated=1"));
        let summary = format!("[claude] improved skill\n\n{line}");
        assert_eq!(SourceCoverage::parse_from_summary(&summary), Some(cov));
    }

    #[test]
    fn content_fingerprint_matches_mirrored_pty_and_thread_evidence() {
        let pty = "\nUSER prompt: Fix the flaky   retry loop\nASSISTANT: Done.";
        let thread = "\nUSER: Fix the flaky retry loop\nASSISTANT: Done.";
        assert_eq!(content_fingerprint(pty), content_fingerprint(thread));
    }

    #[test]
    fn runtime_thread_opt_in_excludes_private_unopted_and_background_threads() {
        use otto_core::agent_runtime::{
            RuntimeAccessMode, RuntimeCapabilities, RuntimeProvider, RuntimeSessionStatus,
        };
        let mk = |meta: Option<serde_json::Value>| RuntimeSession {
            id: "t1".into(),
            workspace_id: "w1".into(),
            provider: RuntimeProvider::Claude,
            title: "t".into(),
            cwd: "/tmp".into(),
            model: None,
            effort: None,
            native_thread_id: None,
            status: RuntimeSessionStatus::Idle,
            access_mode: RuntimeAccessMode::default(),
            created_by: "u1".into(),
            created_at: Utc::now(),
            last_active_at: Utc::now(),
            last_sequence: 0,
            parent_id: None,
            ui_control: None,
            background_tasks: vec![],
            capabilities: RuntimeCapabilities::default(),
            title_auto: false,
            meta,
            last_turn_status: None,
            last_error_class: None,
        };
        assert!(!is_runtime_thread_opted_in(&mk(None)));
        assert!(!is_runtime_thread_opted_in(&mk(Some(
            serde_json::json!({})
        ))));
        assert!(!is_runtime_thread_opted_in(&mk(Some(
            serde_json::json!({"private": true, "evolve": true})
        ))));
        assert!(!is_runtime_thread_opted_in(&mk(Some(
            serde_json::json!({"evolve": false})
        ))));
        assert!(!is_runtime_thread_opted_in(&mk(Some(
            serde_json::json!({"source": "workflow", "evolve": true})
        ))));
        assert!(is_runtime_thread_opted_in(&mk(Some(
            serde_json::json!({"evolve": true})
        ))));
        assert!(is_runtime_thread_opted_in(&mk(Some(
            serde_json::json!({"self_improve": true})
        ))));
    }
}
