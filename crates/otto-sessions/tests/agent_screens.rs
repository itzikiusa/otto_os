//! `awaits_approval` against real agent CLI screens, captured by
//! `scripts/capture-agent-screens.sh` into `fixtures/screens/<family>/<state>.txt`
//! (one terminal row per line). A new file there also goes into `CAPTURED`.

use otto_sessions::screen::{awaits_approval, closing_question};
use std::path::Path;

/// Every captured screen, so that a deleted file does not pass unnoticed.
const CAPTURED: &[(&str, &[&str])] = &[
    (
        "agy",
        &[
            "approval", "composer", "plain", "question", "trust", "working",
        ],
    ),
    ("claude", &["approval", "composer", "plain", "question"]),
    (
        "codex",
        &["approval", "composer", "plain", "question", "working"],
    ),
    (
        "grok",
        &[
            "approval", "composer", "plain", "question", "trust", "working",
        ],
    ),
    (
        "opencode",
        &["approval", "composer", "plain", "question", "working"],
    ),
];

/// `(family, state, rows)` of every captured screen.
#[allow(clippy::disallowed_methods)] // sync test: a plain directory walk is fine
fn fixtures() -> Vec<(String, String, Vec<String>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/screens");
    let mut out = Vec::new();
    for family in std::fs::read_dir(&root).unwrap() {
        let family = family.unwrap();
        for state in std::fs::read_dir(family.path()).unwrap() {
            let path = state.unwrap().path();
            let rows = std::fs::read_to_string(&path).unwrap();
            out.push((
                family.file_name().into_string().unwrap(),
                path.file_stem().unwrap().to_str().unwrap().to_string(),
                rows.lines().map(str::to_string).collect(),
            ));
        }
    }
    out.sort();
    let found: Vec<_> = out
        .iter()
        .map(|(f, s, _)| (f.as_str(), s.as_str()))
        .collect();
    let expected: Vec<_> = CAPTURED
        .iter()
        .flat_map(|(family, states)| states.iter().map(move |state| (*family, *state)))
        .collect();
    assert_eq!(found, expected, "files under {}", root.display());
    out
}

#[test]
fn every_captured_dialog_is_recognized_and_nothing_else_is() {
    for (family, state, rows) in fixtures() {
        let waits = awaits_approval(&rows);
        match (family.as_str(), state.as_str()) {
            // Codex ends the turn and shows its composer: not a dialog.
            ("codex", "question") => assert!(!waits, "{family}/{state}"),
            (_, "trust" | "approval" | "question") => assert!(waits, "{family}/{state}"),
            (_, "plain" | "composer" | "working") => assert!(!waits, "{family}/{state}"),
            other => panic!("unknown fixture {other:?}"),
        }
    }
}

#[test]
fn quoted_menus_and_old_dialogs_do_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(!w(&[
        "● Steps in the README:",
        "1. Yes, install it",
        "2. No, skip it",
        "›"
    ]));
    assert!(!w(&["> 1. Yes", "  2. No", "› ", "? for shortcuts"]));
    assert!(w(&[
        "△ Permission required",
        "Allow once   Allow always   Reject",
        "⇆ select  enter confirm"
    ]));
    assert!(w(&[
        "❯ Yes, proceed",
        "  Always allow: rm",
        "  No, reject (type to add feedback)"
    ]));
}

#[test]
fn replies_and_prose_that_look_like_a_dialog_do_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    // A "yes" the user sent, answered with "No …", above a newer empty composer
    // (agy and Grok, both without a "? for shortcuts" footer while working).
    assert!(!w(&[
        "> Yes, do it",
        "  No changes were needed.",
        ">",
        "esc to cancel"
    ]));
    assert!(!w(&[
        "❯ Yes, do it",
        "No changes were needed.",
        "╭────╮",
        "│ ❯  │",
        "╰────╯"
    ]));
    // No selection marker and no hotkey column.
    assert!(!w(&["Yes, use plan a", "No, use plan b"]));
    // The buttons named in a sentence.
    assert!(!w(&["Press Allow once or Reject in the dialog."]));
    // The controls sit above a numbered list, not below it.
    assert!(!w(&["enter submit  esc dismiss", "1. Build", "2. Test"]));
    assert!(!w(&["Enter:submit", "1 (○) Red", "2 (○) Blue"]));
}

// A draft in the live composer must not bring back the conversation above it.

#[test]
fn a_grok_draft_does_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(!w(&[
        "❯ Yes, do it                      8:01 AM",
        "No changes were needed.           8:01 AM",
        "Worked for 2.0s",
        "╭──────────────────────╮",
        "│ ❯ now run the tests  │",
        "╰──── Grok 4.7 (medium) ─╯",
        "Shift+Tab:mode  │  Ctrl+x:shortcuts",
    ]));
}

#[test]
fn an_agy_draft_does_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let rule = "────────────────────────";
    // Working: the footer is not "? for shortcuts" then.
    let agy = |draft: &[&str]| {
        let mut rows = vec!["> Yes, do it", "  No changes were needed.", rule];
        rows.extend(draft);
        rows.extend([rule, "esc to cancel          auto · Gemini Neon · high"]);
        w(&rows)
    };
    assert!(!agy(&["> now run the tests"]));
    assert!(!agy(&["> now run the tests", "  and the linter"]));
    // A draft that itself reads like the two answers.
    assert!(!agy(&["> yes, ship it", "  no need to wait"]));
}

#[test]
fn a_claude_draft_does_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let rule = "────────────────────────";
    // The draft is the "yes", the reply above it the "no".
    assert!(!w(&[
        "  No tests failed.",
        "✻ Brewed for 0s · done 7:49 AM",
        rule,
        "❯ yes, ship it",
        rule,
        "-- INSERT -- ⏸ manual mode on",
    ]));
}

// In shell mode the composer's prompt is `!`.

#[test]
fn a_grok_shell_mode_composer_does_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(!w(&[
        "❯ Yes, do it                      8:01 AM",
        "No changes were needed.           8:01 AM",
        "╭──────────────────────╮",
        "│ ! ls                 │",
        "╰──── Grok 4.7 (medium) ─╯",
        "Shift+Tab:mode  │  Ctrl+x:shortcuts",
    ]));
}

#[test]
fn an_agy_shell_mode_composer_does_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let rule = "────────────────────────";
    assert!(!w(&[
        "> Yes, do it",
        "  No changes were needed.",
        rule,
        "! ls",
        rule,
        "esc to cancel          auto · Gemini Neon · high",
    ]));
}

#[test]
fn a_claude_shell_mode_composer_does_not_wait() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let rule = "────────────────────────";
    assert!(!w(&[
        "❯ Yes, do it",
        "⏺ Done.",
        "  No changes were needed.",
        rule,
        "! yes",
        rule,
        "-- INSERT -- ⏸ manual mode on",
    ]));
}

#[test]
fn grok_approval_rows_wait_only_in_a_live_dialog() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let dialog = [
        "┃  2 (●) Yes, proceed",
        "┃  3 (○) No, reject (type to add feedback)",
        "┃  4 (○) Never allow: rm -rf",
        "┃",
        "2/4:select  │  Tab:next option  │  Esc:scrollback",
    ];
    assert!(w(&dialog));
    // Quoted in a reply, footer included, above an empty composer.
    let composer = [
        "╭────╮",
        "│ ❯  │",
        "╰────╯",
        "Shift+Tab:mode  │  Ctrl+x:shortcuts",
    ];
    assert!(!w(&[&dialog[..], &composer[..]].concat()));
    // Radio rows alone, or below the footer.
    assert!(!w(&dialog[..4]));
    assert!(!w(&[&dialog[4..], &dialog[..4]].concat()));
}

#[test]
fn a_dialog_waits_whichever_answer_is_selected() {
    let w = |l: &[&str]| awaits_approval(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(w(&["  Yes, I trust this folder", "> No, exit"]));
    assert!(w(&["  Yes, proceed", "❯ Always allow: rm", "  No, reject"]));
    assert!(w(&["  Yes", "  No, not now", "❯ No, never"]));
    assert!(w(&[
        "┃  1 (●) Red",
        "┃  2 (○) Blue",
        "┃",
        "┃  ↑/↓ navigate   Enter:submit"
    ]));
}

#[test]
fn only_a_finished_reply_that_asks_is_a_closing_question() {
    for (family, state, rows) in fixtures() {
        let asks = matches!(family.as_str(), "agy" | "grok" | "opencode") && state == "plain";
        assert_eq!(
            closing_question(&family, &rows).as_deref(),
            asks.then_some("Do you prefer red or blue?"),
            "{family}/{state}"
        );
    }
}

/// `family`'s plain screen with its closing question replaced by `reply`.
fn plain_with_reply(family: &str, reply: &[&str]) -> Vec<String> {
    let (_, _, rows) = fixtures()
        .into_iter()
        .find(|(f, state, _)| f == family && state == "plain")
        .unwrap();
    let at = rows
        .iter()
        .rposition(|r| r.trim().starts_with("Do you prefer red or blue?"))
        .unwrap();
    let reply = reply.iter().map(|r| r.to_string());
    let mut out = rows[..at].to_vec();
    out.extend(reply);
    out.extend_from_slice(&rows[at + 1..]);
    out
}

#[test]
fn a_closing_question_is_never_the_users_prompt_or_a_tool_row() {
    // The prompt and its wrapped lines, with no reply below it.
    for (family, prompt) in [
        (
            "agy",
            ["> Which file did you change, and", "  should I review it?"],
        ),
        (
            "grok",
            [
                "     ❯ Which file did you change, and     8:01 AM",
                "       should I review it?",
            ],
        ),
        (
            "opencode",
            [
                "  ┃  Which file did you change, and",
                "  ┃  should I review it?",
            ],
        ),
    ] {
        let rows = plain_with_reply(family, &prompt);
        assert_eq!(closing_question(family, &rows), None, "{family}");
    }
    for (family, row) in [
        ("agy", "● Ran (grep foo?"),
        ("agy", "? Which color do you prefer?"),
        ("grok", "     ◆ Ask Do you prefer red or blue?"),
        ("opencode", "     + Thought: is it done?"),
        ("opencode", "     $ grep foo?"),
    ] {
        let rows = plain_with_reply(family, &["", row]);
        assert_eq!(closing_question(family, &rows), None, "{family}: {row}");
    }
}

#[test]
fn a_closing_question_is_the_last_paragraph_of_the_reply() {
    for family in ["agy", "grok", "opencode"] {
        let q = |reply: &[&str]| closing_question(family, &plain_with_reply(family, reply));
        assert_eq!(
            q(&["", "  All tests pass.", "  Shall I push?        8:02 AM"]).as_deref(),
            (family == "grok").then_some("All tests pass. Shall I push?"),
            "{family}: only Grok prints a clock"
        );
        assert_eq!(
            q(&["", "  All tests pass.", "", "  Shall I push?"]).as_deref(),
            Some("Shall I push?"),
            "{family}"
        );
        assert_eq!(q(&["", "  Why? Because.", "  Done."]), None, "{family}");
    }
}

#[test]
fn a_wrapped_question_is_quoted_whole() {
    for (family, indent, clock) in [
        ("agy", "  ", ""),
        ("grok", "     ", "    8:01 AM"),
        ("opencode", "     ", ""),
    ] {
        let ask = |rows: &[&str]| {
            let mut reply = vec![String::new()];
            reply.extend(rows.iter().map(|r| format!("{indent}{r}")));
            // Grok prints the time at the right edge of the first row.
            reply[1].push_str(clock);
            let reply: Vec<&str> = reply.iter().map(String::as_str).collect();
            closing_question(family, &plain_with_reply(family, &reply))
        };
        assert_eq!(
            ask(&[
                "Shall I rename the setting, move the old value over and",
                "update the documentation too?"
            ])
            .as_deref(),
            Some("Shall I rename the setting, move the old value over and update the documentation too?"),
            "{family}"
        );
        // Over 160 characters: the sentence that asks, here over two rows.
        assert_eq!(
            ask(&[
                "The setting is renamed and every caller is changed, and the old",
                "name still works with a warning in the log until the next release.",
                "Shall I also update",
                "the documentation?"
            ])
            .as_deref(),
            Some("Shall I also update the documentation?"),
            "{family}"
        );
    }
}

/// `rows` with `draft` typed into `family`'s composer.
fn with_draft(family: &str, mut rows: Vec<String>, draft: &[&str]) -> Vec<String> {
    let is_input = |r: &String| match family {
        "agy" => r.trim() == ">",
        "grok" => r.contains('❯'),
        _ => r.trim() == "┃",
    };
    let at = rows.iter().rposition(is_input).unwrap();
    let typed = draft.iter().enumerate().map(|(i, text)| match family {
        "agy" => format!("{} {text}", if i == 0 { ">" } else { " " }),
        "grok" => format!("  │ {} {text}   │", if i == 0 { "❯" } else { " " }),
        _ => format!("  ┃  {text}"),
    });
    rows.splice(at..=at, typed.collect::<Vec<_>>());
    rows
}

#[test]
fn a_draft_in_the_composer_neither_asks_nor_hides_the_question() {
    for family in ["agy", "grok", "opencode"] {
        for draft in [
            &["some text"][..],
            &["is it done?"],
            &["Red, I think.", "", "Or is blue better?"],
        ] {
            let q = |reply: &str| {
                let rows = plain_with_reply(family, &["", reply]);
                closing_question(family, &with_draft(family, rows, draft))
            };
            assert_eq!(q("  Done."), None, "{family}: {draft:?}");
            assert_eq!(
                q("  Shall I push?").as_deref(),
                Some("Shall I push?"),
                "{family}: {draft:?}"
            );
        }
    }
}
