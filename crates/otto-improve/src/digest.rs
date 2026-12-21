//! Provider-neutral, recent transcript evidence. Parsing delegates to the same
//! normalized adapters used by the conversation view.

use otto_transcript::{Block, FoldOpts, Provider, Role};
use serde_json::Value;

pub(crate) const PER_SESSION_TEXT_CAP: usize = 4000;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionDigest {
    pub session_id: String,
    pub title: String,
    pub turns: usize,
    pub skills_used: Vec<String>,
    pub tool_errors: usize,
    /// Recent user/assistant evidence, bounded in Unicode characters.
    pub text: String,
}

pub fn digest_from_jsonl(session_id: &str, title: &str, body: &str) -> SessionDigest {
    digest_for_provider(session_id, title, Provider::Claude, body)
}

pub fn digest_for_provider(
    session_id: &str,
    title: &str,
    provider: Provider,
    body: &str,
) -> SessionDigest {
    let records: Vec<Value> = body
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|mut v| {
            // Older Claude exports omit the redundant top-level type.
            if provider == Provider::Claude && v.get("type").is_none() {
                if let Some(role) = v
                    .pointer("/message/role")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    v["type"] = role.into();
                }
            }
            v
        })
        .collect();
    let folded = otto_transcript::fold(provider, &records, FoldOpts::default());
    let mut d = SessionDigest {
        session_id: session_id.into(),
        title: title.into(),
        turns: folded.turns.len(),
        skills_used: vec![],
        tool_errors: 0,
        text: String::new(),
    };
    let mut user_parts: Vec<String> = Vec::new();
    let mut assistant_parts: Vec<String> = Vec::new();
    for turn in folded.turns {
        let is_user = turn.turn.role == Role::User;
        let role = if is_user { "USER" } else { "ASSISTANT" };
        for block in turn.turn.blocks {
            match block {
                Block::Text { md } => {
                    if is_user {
                        collect_skill_mentions(&md, &mut d.skills_used);
                        user_parts.push(format!("\n{role}: {md}"));
                    } else {
                        assistant_parts.push(format!("\n{role}: {md}"));
                    }
                }
                Block::ToolCall {
                    name,
                    input,
                    result,
                    ..
                } => {
                    if name == "Skill" {
                        if let Some(skill) = input.get("skill").and_then(Value::as_str) {
                            add_skill(&mut d.skills_used, skill);
                        }
                    }
                    if name == "ToolSearch" {
                        if let Some(rest) = input
                            .get("query")
                            .and_then(Value::as_str)
                            .and_then(|q| q.strip_prefix("select:"))
                        {
                            for name in rest.split(',') {
                                add_skill(&mut d.skills_used, name.trim());
                            }
                        }
                    }
                    if result.is_some_and(|r| !r.ok) {
                        d.tool_errors += 1;
                    }
                }
                _ => {}
            }
        }
    }
    // Legacy exports may omit tool IDs, so their results cannot attach to a
    // folded call. Count Claude failures and Skill calls in a single pass.
    if provider == Provider::Claude {
        let mut errors = 0usize;
        for v in &records {
            let mut block_errors = 0usize;
            if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_result")
                        && b.get("is_error").and_then(Value::as_bool) == Some(true)
                    {
                        block_errors += 1;
                    }
                    if b.get("name").and_then(Value::as_str) == Some("Skill") {
                        if let Some(skill) = b.pointer("/input/skill").and_then(Value::as_str) {
                            add_skill(&mut d.skills_used, skill);
                        }
                    }
                }
            }
            errors += block_errors.max(usize::from(
                v.pointer("/toolUseResult/is_error")
                    .and_then(Value::as_bool)
                    == Some(true),
            ));
        }
        d.tool_errors = errors;
    }
    // A verbose assistant response must not evict the user's correction.
    // Keep independent recent role windows, giving direct user evidence most
    // of the budget when both are present — assembled in O(cap) from the tail.
    d.text = if user_parts.is_empty() {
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
    d
}

/// Borrow the last `cap` Unicode characters of `text` with zero allocations,
/// returning `(slice, char_count)`.
fn tail_slice_counted(text: &str, cap: usize) -> (&str, usize) {
    if cap == 0 {
        return ("", 0);
    }
    let mut count = 0usize;
    for (idx, _) in text.char_indices().rev() {
        count += 1;
        if count == cap {
            return (&text[idx..], count);
        }
    }
    (text, count)
}

/// Borrow the last `cap` Unicode characters of `text` with zero allocations.
fn tail_slice(text: &str, cap: usize) -> &str {
    tail_slice_counted(text, cap).0
}

/// Join the trailing `cap` Unicode characters across `parts` in O(cap) without
/// copying or draining earlier parts.
pub(crate) fn join_tail(parts: &[String], cap: usize) -> String {
    let mut remaining = cap;
    let mut slices: Vec<&str> = Vec::with_capacity(parts.len().min(16));
    let mut total_bytes = 0usize;
    for part in parts.iter().rev() {
        if remaining == 0 {
            break;
        }
        let (s, taken) = tail_slice_counted(part, remaining);
        total_bytes += s.len();
        slices.push(s);
        remaining = remaining.saturating_sub(taken);
    }
    let mut out = String::with_capacity(total_bytes);
    for s in slices.into_iter().rev() {
        out.push_str(s);
    }
    out
}

pub(crate) fn add_skill(skills: &mut Vec<String>, name: &str) {
    if !name.is_empty() && !skills.iter().any(|s| s == name) {
        skills.push(name.into());
    }
}

pub(crate) fn collect_skill_mentions(text: &str, skills: &mut Vec<String>) {
    if !text.contains('/') && !text.contains('$') {
        return;
    }
    let mut seen: std::collections::HashSet<String> = skills.iter().cloned().collect();
    for word in text.split_whitespace() {
        if let Some(name) = word.strip_prefix('/').or_else(|| word.strip_prefix('$')) {
            let name =
                name.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
            if name.len() > 2 && !name.contains('/') && seen.insert(name.to_string()) {
                skills.push(name.into());
            }
        }
    }
}

/// Keep the newest evidence, including the end of a long correction. Unicode
/// characters, labels and separators all count against the same strict budget.
pub(crate) fn append_recent(buf: &mut String, text: &str) {
    let tail = tail_slice(text, PER_SESSION_TEXT_CAP);
    if tail.len() < text.len() {
        // `text` alone fills the entire budget.
        buf.clear();
        buf.push_str(tail);
        return;
    }
    buf.push_str(text);
    let kept = tail_slice(buf, PER_SESSION_TEXT_CAP);
    let drop_bytes = buf.len() - kept.len();
    if drop_bytes > 0 {
        buf.drain(..drop_bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mirrors the real claude JSONL shape: `Skill` tool_use carries
    // `input.skill`, and a failed tool surfaces `is_error: true` on the
    // `tool_result` content block of a user message.
    const JSONL: &str = concat!(
        r#"{"message":{"role":"user","content":[{"type":"text","text":"refund please"}]}}"#,
        "\n",
        r#"{"message":{"role":"assistant","stop_reason":"tool_use","content":[{"type":"tool_use","name":"Skill","input":{"skill":"support-triage-router"}}]}}"#,
        "\n",
        r#"{"message":{"role":"user","content":[{"type":"tool_result","is_error":true,"content":"boom"}]}}"#,
        "\n",
        r#"{"message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"routed to billing"}]}}"#,
        "\n"
    );

    #[test]
    fn extracts_skills_turns_errors_text() {
        let d = digest_from_jsonl("sess_1", "Slack chat", JSONL);
        assert_eq!(d.skills_used, vec!["support-triage-router"]);
        assert_eq!(d.tool_errors, 1);
        assert!(d.turns >= 2);
        assert!(d.text.contains("refund please"));
        assert!(d.text.contains("routed to billing"));
    }

    #[test]
    fn latest_correction_survives_long_history() {
        let body = format!(
            "{}\n{}",
            serde_json::json!({"message":{"role":"user","content":[{"type":"text","text":"old ".repeat(3000)}]}}),
            serde_json::json!({"message":{"role":"user","content":[{"type":"text","text":"Correction: never drop review comments for brevity"}]}})
        );
        let d = digest_from_jsonl("s", "title", &body);
        assert!(d.text.contains("Correction: never drop review comments"));
        assert!(d.text.chars().count() <= PER_SESSION_TEXT_CAP);
    }

    #[test]
    fn codex_deduplicates_event_and_response_messages() {
        let body = concat!(
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Please use $correctness-review for this fix"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Please use $correctness-review for this fix"}]}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"I will verify the failure"}}"#,
            "\n"
        );
        let d = digest_for_provider("codex", "work", Provider::Codex, body);
        assert_eq!(d.text.matches("Please use").count(), 1);
        assert!(d.text.contains("I will verify"));
        assert_eq!(d.skills_used, vec!["correctness-review"]);
    }

    #[test]
    fn unicode_budget_includes_labels_and_keeps_latest_evidence() {
        let mut text = String::new();
        append_recent(&mut text, &"א".repeat(5000));
        append_recent(&mut text, "\nUSER: preserve the final correction ✅");
        assert_eq!(text.chars().count(), PER_SESSION_TEXT_CAP);
        assert!(text.ends_with("correction ✅"));
    }

    #[test]
    fn correction_survives_a_verbose_assistant_response() {
        let body = format!(
            "{}\n{}",
            serde_json::json!({"type":"user","message":{"role":"user","content":"Correction: preserve all findings"}}),
            serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"verbose ".repeat(3000)}]}})
        );
        let d = digest_from_jsonl("s", "t", &body);
        assert!(d.text.contains("Correction: preserve all findings"));
        assert!(d.text.contains("verbose"));
        assert!(d.text.chars().count() <= PER_SESSION_TEXT_CAP);
    }

    #[test]
    fn text_is_capped() {
        let big = "x".repeat(10_000);
        let line = format!(
            r#"{{"message":{{"role":"assistant","content":[{{"type":"text","text":"{big}"}}]}}}}"#
        );
        let d = digest_from_jsonl("s", "t", &line);
        assert!(d.text.len() <= PER_SESSION_TEXT_CAP + 32);
    }
}
