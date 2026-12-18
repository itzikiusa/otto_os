//! Handover transcript digest helpers for Claude JSONL transcripts (ID-2).
//!
//! Seeks the tail (`512 KiB → 2 MiB → 8 MiB`) instead of reading multi-hundred-MB
//! transcripts from byte 0 only to discard everything before the last `cap` bytes.

use std::fmt::Write as _;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Keep the last `cap` bytes of `s`, prefixing a marker when truncated. Splits
/// on a char boundary so multi-byte text is never cut mid-codepoint.
pub fn tail_cap(s: &str, cap: usize) -> String {
    if s.len() <= cap {
        return s.to_string();
    }
    let mut start = s.len() - cap;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…(earlier context trimmed)\n{}", &s[start..])
}

/// The instruction given to the handover summarizer.
pub fn summary_prompt(context: &str, focus: &str) -> String {
    let mut prompt = String::from(
        "You are writing a concise handover brief so a DIFFERENT coding agent can take over an \
         in-progress task with full context. Below is a digest of the previous agent's work in \
         this workspace, plus the repo's git state.\n\n\
         Write a tight, skimmable brief using short markdown sections:\n\
         - **Goal**: what we are ultimately trying to achieve\n\
         - **Done**: what has already been completed or decided\n\
         - **Next**: what remains, with the immediate next step first\n\
         - **Key files & commands**: paths, functions, and commands that matter\n\
         - **Gotchas**: pitfalls, constraints, and approaches that did not work\n\n\
         Be specific (name real files/identifiers). Output ONLY the brief — no preamble, no \
         sign-off.\n",
    );
    if !focus.trim().is_empty() {
        let _ = write!(
            prompt,
            "\nThe user said the next agent should prioritize: {}\nWeight the brief toward that.\n",
            focus.trim()
        );
    }
    prompt.push_str("\n=== PREVIOUS AGENT WORK (digest) ===\n");
    prompt.push_str(context);
    prompt
}

/// Fallback when summarization is unavailable: raw recent context labeled as unsummarized.
pub fn fallback_brief(context: &str) -> String {
    format!(
        "(Automatic summary was unavailable — raw recent context from the previous agent \
         follows.)\n\n{}",
        tail_cap(context, 8_000)
    )
}

/// The first message typed into the receiving agent.
pub fn compose_handover_prompt(source_provider: &str, brief: &str, focus: &str) -> String {
    let mut p = format!(
        "You are taking over an in-progress task from another agent ({source_provider}) working \
         in this same workspace. Read the handover brief below, then continue the work.\n\n"
    );
    if !brief.trim().is_empty() {
        p.push_str("=== HANDOVER BRIEF ===\n");
        p.push_str(brief.trim());
        p.push_str("\n\n");
    }
    if !focus.trim().is_empty() {
        p.push_str("=== WHAT TO FOCUS ON (from the user — prioritize this) ===\n");
        p.push_str(focus.trim());
        p.push_str("\n\n");
    }
    p.push_str(
        "Begin by briefly confirming your understanding of the current state and your plan, then \
         proceed.",
    );
    p
}

/// Locate a claude session transcript: `~/.claude/projects/<enc(cwd)>/<sid>.jsonl`.
/// The exact encoding (every non-alphanumeric → `-`) is tried first; if that
/// misses we scan every project dir for `<sid>.jsonl`.
#[allow(clippy::disallowed_methods)] // sync helper: callers run inside spawn_blocking
pub fn find_claude_transcript(cwd: &str, sid: &str) -> Option<PathBuf> {
    let sid = otto_core::paths::safe_component(sid)?;
    let home = std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok())?;
    let projects = PathBuf::from(home).join(".claude").join("projects");

    let enc: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let exact = projects.join(&enc).join(format!("{sid}.jsonl"));
    if exact.is_file() {
        return Some(exact);
    }

    let target = format!("{sid}.jsonl");
    let entries = std::fs::read_dir(&projects).ok()?;
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            let candidate = entry.path().join(&target);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Tail-seek a Claude JSONL transcript (`512 KiB → 2 MiB → 8 MiB`) and extract
/// the last `cap` bytes of `USER:`/`ASSISTANT:` + `[tools: ...]` digest with
/// exact byte-for-byte parity against full-file parsing.
#[allow(clippy::disallowed_methods)] // sync helper: callers run inside spawn_blocking
pub fn transcript_digest_file(path: &Path, cap: usize) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut out = String::new();
    for window in [512 * 1024u64, 2 * 1024 * 1024, 8 * 1024 * 1024] {
        let offset = len.saturating_sub(window);
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut buf = Vec::with_capacity((len - offset) as usize);
        file.read_to_end(&mut buf).ok()?;
        let slice = if offset > 0 {
            buf.iter()
                .position(|&b| b == b'\n')
                .map_or(&[][..], |i| &buf[i + 1..])
        } else {
            &buf[..]
        };
        out = transcript_digest_raw(&String::from_utf8_lossy(slice));
        if offset == 0 || out.len() > cap {
            break;
        }
    }
    Some(tail_cap(&out, cap))
}

/// Condense a Claude JSONL transcript string into `USER:`/`ASSISTANT:` lines
/// with a brief note of which tools each assistant turn used. Keeps the last `cap` bytes.
pub fn transcript_digest(jsonl: &str, cap: usize) -> String {
    tail_cap(&transcript_digest_raw(jsonl), cap)
}

fn transcript_digest_raw(jsonl: &str) -> String {
    let mut out = String::new();
    for line in jsonl.lines() {
        let line = line.trim();
        if line.is_empty() || !line.contains("\"message\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue; // metadata / partially-written lines
        };
        let Some(msg) = v.get("message") else {
            continue;
        };
        let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let mut text = String::new();
        let mut tools: Vec<&str> = Vec::new();
        match msg.get("content") {
            Some(serde_json::Value::String(s)) => text.push_str(s),
            Some(serde_json::Value::Array(blocks)) => {
                for block in blocks {
                    match block.get("type").and_then(|t| t.as_str()) {
                        Some("text") => {
                            if let Some(t) = block
                                .get("text")
                                .and_then(|t| t.as_str())
                                .filter(|t| !t.is_empty())
                            {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(t);
                            }
                        }
                        Some("tool_use") => {
                            if let Some(n) = block.get("name").and_then(|t| t.as_str()) {
                                tools.push(n);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        let text = text.trim();
        if !text.is_empty() {
            out.push_str(if role == "user" {
                "USER: "
            } else {
                "ASSISTANT: "
            });
            out.push_str(text);
            out.push('\n');
        }
        if !tools.is_empty() {
            out.push_str("  [tools: ");
            out.push_str(&tools.join(", "));
            out.push_str("]\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_seek_matches_full_parse_across_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.jsonl");
        let mut full = String::new();
        for i in 0..1200 {
            full.push_str(&format!(
                r#"{{"message":{{"role":"user","content":"turn {i} — αβγδ {} "}}}}"#,
                "x".repeat(900)
            ));
            full.push('\n');
        }
        for i in 0..40 {
            full.push_str(&format!(
                r#"{{"type":"progress","payload":"{}"}}"#,
                "p".repeat(500)
            ));
            full.push('\n');
            full.push_str(&format!(
                r#"{{"message":{{"role":"assistant","content":[{{"type":"text","text":"reply {i} with details"}},{{"type":"tool_use","name":"Read"}}]}}}}"#
            ));
            full.push('\n');
        }
        std::fs::write(&path, &full).unwrap();
        assert_eq!(
            transcript_digest_file(&path, 24_000).unwrap(),
            transcript_digest(&full, 24_000)
        );

        let path2 = dir.path().join("sparse.jsonl");
        let mut sparse = String::new();
        for i in 0..60 {
            sparse.push_str(&format!(
                r#"{{"message":{{"role":"user","content":"earlier turn {i} {}"}}}}"#,
                "y".repeat(600)
            ));
            sparse.push('\n');
        }
        for _ in 0..600 {
            sparse.push_str(&format!(
                r#"{{"type":"progress","blob":"{}"}}"#,
                "z".repeat(1000)
            ));
            sparse.push('\n');
        }
        sparse.push_str(r#"{"message":{"role":"assistant","content":"final answer"}}"#);
        sparse.push('\n');
        std::fs::write(&path2, &sparse).unwrap();
        assert_eq!(
            transcript_digest_file(&path2, 24_000).unwrap(),
            transcript_digest(&sparse, 24_000)
        );
    }

    #[test]
    fn find_claude_transcript_rejects_traversal_session_ids() {
        assert_eq!(find_claude_transcript("/tmp/work", "../etc/passwd"), None);
        assert_eq!(find_claude_transcript("/tmp/work", "foo/bar"), None);
        assert_eq!(find_claude_transcript("/tmp/work", ".."), None);
        assert_eq!(find_claude_transcript("/tmp/work", ""), None);
    }
}
