use chrono::{Duration, TimeZone, Utc};
use otto_core::agent_runtime::{
    ApprovalOption, LiveToolKind, RequestKind, TurnItem, TurnItemKind, TurnItemStatus,
};
use serde_json::json;

use super::{bounded, project};

const CWD: &str = "/w/repo";

fn item(ordinal: u32, status: TurnItemStatus, kind: TurnItemKind) -> TurnItem {
    let at =
        Utc.with_ymd_and_hms(2026, 12, 21, 10, 0, 0).unwrap() + Duration::seconds(ordinal.into());
    TurnItem {
        id: format!("i{ordinal}"),
        turn_id: Some("t1".into()),
        ordinal,
        status,
        title: None,
        started_at: Some(at),
        completed_at: None,
        updated_at: at,
        error: None,
        parent_item_id: None,
        detail_omitted: false,
        kind,
    }
}

fn cmd(input: &str, exit_code: Option<i32>) -> TurnItemKind {
    TurnItemKind::CommandExecution {
        input: input.into(),
        output: Some("SECRET OUTPUT ghp_abcdefghijklmnopqrstuvwxyz0123456789".into()),
        exit_code,
    }
}

fn edit(path: &str) -> TurnItemKind {
    TurnItemKind::FileChange {
        file_name: path.into(),
        diff_str: None,
        old_str: Some("a".into()),
        new_str: Some("b".into()),
    }
}

fn dynamic(name: &str, input: serde_json::Value) -> TurnItemKind {
    TurnItemKind::DynamicTool {
        tool_name: name.into(),
        input,
        output: Some("file contents".into()),
        images: Vec::new(),
        image_files: Vec::new(),
    }
}

fn said(text: &str, streaming: bool) -> TurnItemKind {
    TurnItemKind::AssistantMessage {
        message_id: "m".into(),
        text: text.into(),
        streaming,
    }
}

use TurnItemStatus::{Completed, Failed, Running};

#[test]
fn claude_open_file_change_wins_with_a_relative_path() {
    let items = [
        item(1, Completed, said("Let me fix it.", false)),
        item(2, Completed, cmd("cargo check", None)),
        item(3, Running, edit("/w/repo/crates/x/src/y.rs")),
    ];
    let line = project(&items, CWD, true).unwrap();
    assert_eq!(line.activity, "Editing crates/x/src/y.rs");
    assert_eq!(line.detail.as_deref(), Some("crates/x/src/y.rs"));
    assert_eq!(line.tool_kind, Some(LiveToolKind::Edit));
    assert_eq!(line.last_message.as_deref(), Some("Let me fix it."));
    assert_eq!(line.last_activity_at, Some(items[2].updated_at));
}

#[test]
fn claude_open_command_and_reads_and_searches() {
    let running = [item(1, Running, cmd("cargo test -p x", None))];
    let line = project(&running, CWD, true).unwrap();
    assert_eq!(line.activity, "Running cargo test -p x");
    assert_eq!(line.tool_kind, Some(LiveToolKind::Command));
    // Never the output.
    assert!(!format!("{line:?}").contains("SECRET OUTPUT"));

    let read = [item(
        1,
        Running,
        dynamic("Read", json!({"file_path": "/w/repo/docs/contracts/ws.md"})),
    )];
    assert_eq!(
        project(&read, CWD, true).unwrap().activity,
        "Reading docs/contracts/ws.md"
    );
    let grep = [item(
        1,
        Running,
        dynamic("Grep", json!({"pattern": "fn look", "path": "/w/repo"})),
    )];
    let line = project(&grep, CWD, true).unwrap();
    assert_eq!(line.activity, "Searching for fn look");
    assert_eq!(line.tool_kind, Some(LiveToolKind::Search));
    // An MCP tool shows its name only, never its arguments.
    let mcp = [item(
        1,
        Running,
        dynamic("mcp__otto__otto_create_pr", json!({"body": "hunter2"})),
    )];
    let line = project(&mcp, CWD, true).unwrap();
    assert_eq!(line.activity, "Using otto.otto_create_pr");
    assert!(!format!("{line:?}").contains("hunter2"));
}

#[test]
fn codex_finished_command_shows_its_exit_code_unwrapped_from_the_shell() {
    let items = [
        item(1, Completed, edit("/w/repo/a.rs (+2 more)")),
        item(2, Failed, cmd("/bin/zsh -lc 'cargo test -p x'", Some(1))),
        item(3, Completed, said("Tests fail; looking.", false)),
    ];
    let line = project(&items, CWD, true).unwrap();
    assert_eq!(line.activity, "Ran cargo test -p x · exit 1");
    assert_eq!(line.detail.as_deref(), Some("cargo test -p x"));
    assert_eq!(line.last_message.as_deref(), Some("Tests fail; looking."));
    let edited = [item(1, Completed, edit("/w/repo/a.rs (+2 more)"))];
    assert_eq!(
        project(&edited, CWD, false).unwrap().activity,
        "Edited a.rs (+2 more)"
    );
}

#[test]
fn newest_open_item_beats_a_newer_finished_one_and_approval_and_thinking_show() {
    let items = [
        item(1, Running, cmd("cargo build", None)),
        item(
            2,
            Completed,
            dynamic("Read", json!({"file_path": "/elsewhere/z.md"})),
        ),
    ];
    assert_eq!(
        project(&items, CWD, true).unwrap().activity,
        "Running cargo build"
    );
    let approval = [item(
        1,
        TurnItemStatus::Waiting,
        TurnItemKind::ApprovalRequest {
            request_id: "r".into(),
            request_kind: RequestKind::Command,
            prompt: Some("rm -rf target".into()),
            reason: None,
            options: Vec::<ApprovalOption>::new(),
            tool_item_id: None,
            cancel_reason: None,
        },
    )];
    let line = project(&approval, CWD, true).unwrap();
    assert_eq!(line.activity, "Waiting for approval");
    assert_eq!(line.tool_kind, Some(LiveToolKind::Approval));
    let thinking = [item(
        1,
        Running,
        TurnItemKind::Reasoning {
            text: "hmm".into(),
            streaming: true,
        },
    )];
    assert_eq!(project(&thinking, CWD, true).unwrap().activity, "Thinking");
}

#[test]
fn only_assistant_text_and_empty() {
    let items = [item(
        1,
        Completed,
        said("  Done:\n\n  all   green. ", false),
    )];
    let line = project(&items, CWD, false).unwrap();
    assert_eq!(line.activity, "Replied");
    assert_eq!(line.last_message.as_deref(), Some("Done: all green."));
    let running = project(&items, CWD, true).unwrap();
    assert_eq!(running.activity, "Thinking");
    let streaming = [item(1, Running, said("Writing", true))];
    assert_eq!(
        project(&streaming, CWD, true).unwrap().activity,
        "Writing a reply"
    );
    assert_eq!(project(&[], CWD, true), None);
    // A sub-agent's own message is not the agent's.
    let mut child = item(1, Completed, said("child talk", false));
    child.parent_item_id = Some("sub".into());
    assert_eq!(project(&[child], CWD, true).unwrap().last_message, None);
}

#[test]
fn multibyte_text_is_cut_on_a_char_boundary() {
    let long = "é🙂".repeat(500);
    let items = [
        item(1, Completed, said(&long, false)),
        item(2, Running, cmd(&format!("echo {}", "ü".repeat(300)), None)),
    ];
    let line = project(&items, CWD, true).unwrap();
    let msg = line.last_message.unwrap();
    assert_eq!(msg.chars().count(), 400);
    assert!(msg.ends_with('…'));
    assert_eq!(line.detail.unwrap().chars().count(), 120);
    assert_eq!(bounded("ab", 1), "…");
    assert_eq!(bounded("abc", 3), "abc");
}

#[test]
fn secrets_in_commands_and_messages_are_redacted() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let items = [
        item(
            1,
            Completed,
            said(&format!("I used {token} to push"), false),
        ),
        item(
            2,
            Running,
            cmd(
                &format!("curl -H \"Authorization: token {token}\" https://api.github.com"),
                None,
            ),
        ),
    ];
    let line = project(&items, CWD, true).unwrap();
    let all = format!("{line:?}");
    assert!(!all.contains(token), "{all}");
    assert!(
        line.activity.starts_with("Running curl -H"),
        "{}",
        line.activity
    );
}
