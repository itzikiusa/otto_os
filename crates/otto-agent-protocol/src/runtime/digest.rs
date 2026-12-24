//! The compact record of a thread the engine keeps after the thread is
//! deleted (`TranscriptDigest`, ≤ 8 KiB) and its newest timeline items.

use otto_core::agent_runtime::{clip, DigestItem, OutwardAction, OutwardOutcome, TranscriptDigest};

use super::*;

const FILES_MAX: usize = 50;
const ANSWER_MAX: usize = 4 * 1024;
const ERRORS_MAX: usize = 5;
const ACTIONS_MAX: usize = 20;
const ITEM_TEXT_MAX: usize = 300;
const MESSAGE_MAX: usize = 200;
/// The serialized digest's bound, in bytes.
const DIGEST_MAX: usize = 8 * 1024;
/// The answer excerpt shrinks to this before anything else goes.
const ANSWER_FLOOR: usize = 1024;

/// `s` without the secrets `otto_core::redact` recognises.
fn redact(s: &str) -> String {
    otto_core::redact::redact_text(s).value
}

/// Otto MCP tools that reach outside Otto (both catalog spellings).
const OUTWARD: &[&str] = &[
    "comment_pr",
    "create_pr",
    "merge_pr",
    "comment_issue",
    "create_issue",
    "create_confluence_page",
    "update_confluence_page",
    "comment_confluence_page",
    "slack_post_message",
    "slack_upload_file",
    "send_message",
];
const TARGET_KEYS: &[&str] = &["pr_number", "page_id", "issue_key", "url", "path", "id"];

/// `mcp__otto__otto_comment_pr` / `otto.comment_pr` / `otto_comment_pr` → `comment_pr`.
fn otto_tool(name: &str) -> Option<&str> {
    let at = name.rfind("otto_").map(|i| i + 5);
    let at = at.max(name.rfind("otto.").map(|i| i + 5))?;
    let tool = &name[at..];
    OUTWARD.contains(&tool).then_some(tool)
}

fn action(item: &TurnItem) -> Option<OutwardAction> {
    let TurnItemKind::DynamicTool {
        tool_name,
        input,
        output,
        ..
    } = &item.kind
    else {
        return None;
    };
    let tool = otto_tool(tool_name)?;
    let target = TARGET_KEYS.iter().find_map(|k| {
        input.get(*k).and_then(|v| match v {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    });
    let out = output.as_deref().unwrap_or_default();
    // The gateway's verdict (`{"decision": …, "executed": false}`), also as
    // the escaped text of an MCP content block. Strip whitespace and `\` while
    // lowercasing in one pass (avoids 3 full-output String allocations).
    let mut flat = String::with_capacity(out.len());
    for c in out.chars() {
        if !c.is_whitespace() && c != '\\' {
            if c.is_ascii() {
                flat.push(c.to_ascii_lowercase());
            } else {
                flat.extend(c.to_lowercase());
            }
        }
    }
    let has_pending_approval = out
        .as_bytes()
        .windows("pending approval".len())
        .any(|w| w.eq_ignore_ascii_case(b"pending approval"));
    let outcome = if flat.contains(r#""decision":"pending_approval""#) || has_pending_approval {
        OutwardOutcome::PendingApproval
    } else if item.status != TurnItemStatus::Completed
        || item.error.is_some()
        || flat.contains(r#""decision":"denied""#)
        || flat.contains(r#""executed":false"#)
    {
        OutwardOutcome::Failed
    } else {
        OutwardOutcome::Ok
    };
    let message = (outcome != OutwardOutcome::Ok)
        .then(|| {
            clip(
                &redact(item.error.as_deref().unwrap_or(out).trim()),
                MESSAGE_MAX,
            )
        })
        .filter(|m| !m.is_empty());
    Some(OutwardAction {
        tool: tool.to_string(),
        target,
        outcome,
        message,
    })
}

impl AgentRuntime {
    /// The thread's digest: turns, tool calls, files changed, the last answer,
    /// errors and the outward actions its agent took.
    pub async fn digest(&self, id: &Id) -> Result<TranscriptDigest> {
        let live = self.live(id).await?;
        let st = live.lock();
        let mut items: Vec<&TurnItem> = st.proj.items.values().collect();
        items.sort_by_key(|i| (i.started_at, i.ordinal));
        let mut d = TranscriptDigest {
            turns: st.proj.turns.len() as u32,
            started_at: st.proj.turns.values().filter_map(|t| t.started_at).min(),
            ended_at: st.proj.turns.values().filter_map(|t| t.completed_at).max(),
            ..TranscriptDigest::default()
        };
        let asked: Vec<&Id> = items
            .iter()
            .filter_map(|i| unattended::background_question(i))
            .collect();
        for i in &items {
            match &i.kind {
                TurnItemKind::CommandExecution { .. }
                | TurnItemKind::DynamicTool { .. }
                | TurnItemKind::WebSearch { .. }
                | TurnItemKind::Subagent { .. } => d.tool_calls += 1,
                TurnItemKind::FileChange { file_name, .. } => {
                    d.tool_calls += 1;
                    if d.files_changed.len() < FILES_MAX && !d.files_changed.contains(file_name) {
                        d.files_changed.push(file_name.clone());
                    }
                }
                TurnItemKind::Error { failure } => d.errors.push(clip(&failure.message, 300)),
                TurnItemKind::AssistantMessage { text, .. }
                    if i.parent_item_id.is_none()
                        && !text.trim().is_empty()
                        && !i.turn_id.as_ref().is_some_and(|t| asked.contains(&t)) =>
                {
                    d.last_answer_excerpt = clip(text.trim(), ANSWER_MAX);
                }
                _ => {}
            }
            if let Some(a) = action(i) {
                d.actions.push(a);
            }
        }
        let cut = d.errors.len().saturating_sub(ERRORS_MAX);
        d.errors.drain(..cut);
        let cut = d.actions.len().saturating_sub(ACTIONS_MAX);
        d.actions.drain(..cut);
        d.last_answer_excerpt = redact(&d.last_answer_excerpt);
        for e in &mut d.errors {
            *e = redact(e);
        }
        fit(&mut d);
        Ok(d)
    }

    /// The newest `n` timeline items, oldest first: what was said and done.
    pub async fn digest_items(&self, id: &Id, n: usize) -> Result<Vec<DigestItem>> {
        let live = self.live(id).await?;
        let st = live.lock();
        let mut items: Vec<&TurnItem> = st.proj.items.values().collect();
        items.sort_by_key(|i| (i.started_at, i.ordinal));
        let mut out: Vec<DigestItem> = items
            .iter()
            .filter_map(|i| {
                let (role, text, tool) = match &i.kind {
                    TurnItemKind::UserMessage { text, .. } => ("user", text.clone(), None),
                    TurnItemKind::AssistantMessage { text, .. } => {
                        ("assistant", text.clone(), None)
                    }
                    TurnItemKind::CommandExecution { input, .. } => {
                        ("tool", input.clone(), Some("command".to_string()))
                    }
                    TurnItemKind::DynamicTool {
                        tool_name, output, ..
                    } => (
                        "tool",
                        output.clone().unwrap_or_default(),
                        Some(tool_name.clone()),
                    ),
                    TurnItemKind::FileChange { file_name, .. } => {
                        ("tool", file_name.clone(), Some("file_change".to_string()))
                    }
                    TurnItemKind::Error { failure } => ("error", failure.message.clone(), None),
                    _ => return None,
                };
                // Clipped before the redaction (an item can be a whole
                // log), with room for a secret that straddles the clip.
                let text = redact(&clip(text.trim(), 4 * ITEM_TEXT_MAX));
                Some(DigestItem {
                    role: role.to_string(),
                    text: clip(&text, ITEM_TEXT_MAX),
                    tool,
                })
            })
            .collect();
        let cut = out.len().saturating_sub(n);
        out.drain(..cut);
        Ok(out)
    }
}

/// Zero-allocation byte counter for measuring serialized JSON size without
/// allocating a `Vec<u8>` on every shrink iteration.
struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_byte_len<T: serde::Serialize>(v: &T) -> usize {
    let mut counter = ByteCounter(0);
    if serde_json::to_writer(&mut counter, v).is_ok() {
        counter.0
    } else {
        0
    }
}

/// Hold the digest to [`DIGEST_MAX`] serialized bytes: the answer shrinks to
/// [`ANSWER_FLOOR`] first, then files, the oldest errors and actions go.
fn fit(d: &mut TranscriptDigest) {
    let mut err_drop = 0usize;
    let mut act_drop = 0usize;
    let current_size = |d: &TranscriptDigest, ed: usize, ad: usize| -> usize {
        if ed == 0 && ad == 0 {
            return json_byte_len(d);
        }
        // Compute exact byte size with dropped leading elements accounted for:
        // serialize with slices by temporarily computing dropped delta, or just
        // serialize a borrowed view. For simplicity & exactness, subtract the
        // dropped elements' JSON lengths (+ comma) from full length.
        let mut dropped = 0usize;
        for (idx, e) in d.errors.iter().take(ed).enumerate() {
            dropped += json_byte_len(e) + usize::from(idx + 1 < d.errors.len());
        }
        for (idx, a) in d.actions.iter().take(ad).enumerate() {
            dropped += json_byte_len(a) + usize::from(idx + 1 < d.actions.len());
        }
        json_byte_len(d).saturating_sub(dropped)
    };
    while current_size(d, err_drop, act_drop) > DIGEST_MAX {
        let n = d.last_answer_excerpt.chars().count();
        if n > ANSWER_FLOOR {
            d.last_answer_excerpt = clip(&d.last_answer_excerpt, (n / 2).max(ANSWER_FLOOR));
            continue;
        }
        if d.files_changed.pop().is_some() {
            continue;
        }
        if err_drop < d.errors.len() {
            err_drop += 1;
        } else if act_drop < d.actions.len() {
            act_drop += 1;
        } else if n > 0 {
            d.last_answer_excerpt = clip(&d.last_answer_excerpt, n / 2);
        } else {
            break;
        }
    }
    if err_drop > 0 {
        d.errors.drain(..err_drop);
    }
    if act_drop > 0 {
        d.actions.drain(..act_drop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, output: &str) -> TurnItem {
        TurnItem {
            id: "i1".into(),
            turn_id: Some("t1".into()),
            ordinal: 1,
            status: TurnItemStatus::Completed,
            title: None,
            started_at: None,
            completed_at: None,
            updated_at: chrono::Utc::now(),
            error: None,
            parent_item_id: None,
            detail_omitted: false,
            kind: TurnItemKind::DynamicTool {
                image_files: Vec::new(),
                tool_name: name.into(),
                input: serde_json::json!({"pr_number": 12}),
                output: Some(output.into()),
                images: Vec::new(),
            },
        }
    }

    /// The governed gateway answers a call it held or refused with a JSON
    /// verdict, as is or as the text of an MCP content block: never `ok`.
    #[test]
    fn a_held_or_refused_outward_call_is_not_ok() {
        let outcome = |out: &str| {
            action(&tool("mcp__otto__otto_merge_pr", out))
                .unwrap()
                .outcome
        };
        let pending = r#"{"decision":"pending_approval","executed":false,"approval_id":"a1"}"#;
        assert_eq!(outcome(pending), OutwardOutcome::PendingApproval);
        let wrapped = serde_json::json!([{"type": "text", "text": pending}]).to_string();
        assert_eq!(outcome(&wrapped), OutwardOutcome::PendingApproval);
        let denied = r#"{"decision": "denied", "executed": false, "reason": "human denied"}"#;
        assert_eq!(outcome(denied), OutwardOutcome::Failed);
        assert_eq!(
            outcome(r#"{"decision":"dry_run","executed":false}"#),
            OutwardOutcome::Failed
        );
        assert_eq!(
            outcome(r#"{"ok":true,"url":"https://x/pr/12"}"#),
            OutwardOutcome::Ok
        );
    }

    /// A call cut off (a cancel, a timeout, a restart) or still open says
    /// nothing went out: only a completed call is `ok`.
    #[test]
    fn an_outward_call_that_did_not_complete_is_not_ok() {
        use TurnItemStatus::{Cancelled, Interrupted, Running, Waiting};
        for status in [Interrupted, Cancelled, Running, Waiting] {
            let mut item = tool("otto.merge_pr", "");
            item.status = status;
            if let TurnItemKind::DynamicTool { output, .. } = &mut item.kind {
                *output = None;
            }
            assert_eq!(
                action(&item).unwrap().outcome,
                OutwardOutcome::Failed,
                "{status:?}"
            );
        }
    }

    /// Fifty long paths, five long errors, twenty actions and a long answer
    /// still serialize within 8 KiB, and a token in the answer is gone.
    #[test]
    fn the_digest_stays_within_its_bound_and_holds_no_secret() {
        let long = "é".repeat(4000);
        let mut d = TranscriptDigest {
            files_changed: (0..FILES_MAX)
                .map(|i| format!("{i}/{}", "p".repeat(200)))
                .collect(),
            last_answer_excerpt: clip(&long, ANSWER_MAX),
            errors: vec!["e".repeat(300); ERRORS_MAX],
            actions: (0..ACTIONS_MAX)
                .map(|_| action(&tool("otto.comment_pr", &"x".repeat(400))).unwrap())
                .collect(),
            ..TranscriptDigest::default()
        };
        fit(&mut d);
        assert!(serde_json::to_vec(&d).unwrap().len() <= DIGEST_MAX);
        assert!(!d.last_answer_excerpt.is_empty() && !d.actions.is_empty());
        let token = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
        assert!(!redact(&format!("pushed with {token}")).contains(token));
    }

    #[test]
    fn otto_outward_tools_are_read_in_every_spelling() {
        assert_eq!(otto_tool("mcp__otto__otto_comment_pr"), Some("comment_pr"));
        assert_eq!(
            otto_tool("otto.create_confluence_page"),
            Some("create_confluence_page")
        );
        assert_eq!(
            otto_tool("otto_slack_post_message"),
            Some("slack_post_message")
        );
        assert_eq!(
            otto_tool("mcp__otto__otto_get_pr"),
            None,
            "a read is no action"
        );
        assert_eq!(otto_tool("Bash"), None);
    }

    #[test]
    fn perf_guard_digest_fit_zero_alloc_counter_exact_bound() {
        let mut d = TranscriptDigest {
            files_changed: (0..100)
                .map(|i| format!("src/module_{i}/file.rs"))
                .collect(),
            last_answer_excerpt: "a".repeat(3000),
            errors: (0..40)
                .map(|i| format!("err-{i}: {}", "e".repeat(250)))
                .collect(),
            actions: (0..40)
                .map(|i| {
                    action(&tool(
                        "otto.comment_pr",
                        &format!("body-{i}-{}", "x".repeat(250)),
                    ))
                    .unwrap()
                })
                .collect(),
            ..TranscriptDigest::default()
        };
        let start = std::time::Instant::now();
        fit(&mut d);
        let elapsed = start.elapsed();
        assert!(serde_json::to_vec(&d).unwrap().len() <= DIGEST_MAX);
        assert!(
            elapsed < std::time::Duration::from_millis(200),
            "digest fit took {elapsed:?}"
        );
    }
}
