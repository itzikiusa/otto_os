use super::*;
use crate::driver::item;
use otto_core::agent_runtime::{Attachment, PlanStep, ProviderFailure, TurnItemStatus};

struct T {
    items: Vec<TurnItem>,
}

impl T {
    fn new() -> Self {
        Self { items: Vec::new() }
    }
    fn push(&mut self, turn: Option<&str>, kind: TurnItemKind) -> &mut TurnItem {
        let mut i = item(
            format!("i{}", self.items.len()),
            TurnItemStatus::Completed,
            None,
            kind,
        );
        i.ordinal = self.items.len() as u32 + 1;
        i.turn_id = turn.map(Into::into);
        self.items.push(i);
        self.items.last_mut().unwrap()
    }
    fn user(&mut self, turn: &str, text: &str) {
        self.push(
            Some(turn),
            TurnItemKind::UserMessage {
                text: text.into(),
                attachments: Vec::new(),
            },
        );
    }
    fn answer(&mut self, turn: &str, text: &str) {
        self.push(
            Some(turn),
            TurnItemKind::AssistantMessage {
                message_id: "m".into(),
                text: text.into(),
                streaming: false,
            },
        );
    }
    fn build(&self, budget: usize) -> ContextHandoff {
        build(
            self.items.iter(),
            std::iter::empty(),
            "claude",
            "Claude Code",
            "codex",
            budget,
        )
    }
}

#[test]
fn an_empty_thread_hands_over_nothing() {
    let h = T::new().build(BUDGET_TOKENS);
    assert_eq!(h.text, "");
    assert_eq!((h.turns, h.omitted_turns), (0, 0));
    assert_eq!(prompt_text(&h, "hi"), "hi");
}

#[test]
fn turns_keep_message_answer_and_files_but_not_tool_output() {
    let mut t = T::new();
    t.user("a", "add a README");
    t.push(
        Some("a"),
        TurnItemKind::CommandExecution {
            input: "ls".into(),
            output: Some("SECRET-TOOL-OUTPUT".into()),
            exit_code: Some(0),
        },
    );
    t.push(
        Some("a"),
        TurnItemKind::FileChange {
            file_name: "/w/README.md".into(),
            diff_str: Some("+DIFF-BODY".into()),
            old_str: None,
            new_str: None,
        },
    );
    // A subagent's own tool call is the subagent's (counted once).
    t.push(
        Some("a"),
        TurnItemKind::Subagent {
            tool_name: "Task".into(),
            description: Some("look around".into()),
            subagent_type: None,
            prompt: None,
            output: None,
            background: false,
            last_tool: None,
            tool_uses: 3,
        },
    );
    t.push(
        Some("a"),
        TurnItemKind::CommandExecution {
            input: "find".into(),
            output: None,
            exit_code: None,
        },
    )
    .parent_item_id = Some("i3".into());
    t.answer("a", "Added README.md.");
    t.user("b", "now a LICENSE");
    t.answer("b", "Added LICENSE.");
    let h = t.build(BUDGET_TOKENS);
    assert_eq!((h.turns, h.omitted_turns), (2, 0));
    assert!(h.text.starts_with("[Context handoff from Claude Code]"));
    assert!(h.text.ends_with("[End of handoff]"));
    for want in [
        "Person: add a README",
        "Agent: Added README.md.",
        "Files changed: /w/README.md",
        "Agent work: 1 command, 1 subagent",
        "Person: now a LICENSE",
    ] {
        assert!(h.text.contains(want), "missing {want:?} in {}", h.text);
    }
    assert!(!h.text.contains("SECRET-TOOL-OUTPUT") && !h.text.contains("DIFF-BODY"));
    // Oldest first in the block.
    assert!(
        h.text.find("Turn 1 (Claude Code):").unwrap()
            < h.text.find("Turn 2 (Claude Code):").unwrap()
    );
    // The person's new message follows the block whole.
    let long = "x".repeat(200_000);
    assert!(prompt_text(&h, &long).ends_with(&format!("[End of handoff]\n\n{long}")));
}

#[test]
fn the_budget_keeps_the_newest_whole_turns_and_counts_the_rest() {
    let mut t = T::new();
    for n in 0..10 {
        let id = format!("t{n}");
        t.user(&id, &format!("question {n}"));
        t.answer(&id, &format!("answer {n} {}", "y".repeat(400)));
    }
    // About 110 tokens per turn: a 350-token budget takes three.
    let h = t.build(350);
    assert_eq!((h.turns, h.omitted_turns), (3, 7));
    assert!(h.text.contains("7 earlier turn(s) are not included"));
    for n in 0..10 {
        let whole = format!("answer {n} {}", "y".repeat(400));
        let has_q = h.text.contains(&format!("Person: question {n}\n"));
        // Whole or absent, never cut.
        assert_eq!(has_q, h.text.contains(&whole), "turn {n}");
        assert_eq!(has_q, n >= 7, "turn {n}");
    }
    assert!(h.text.contains("Turn 8 (Claude Code):") && h.text.contains("Turn 10 (Claude Code):"));
}

#[test]
fn a_newest_turn_over_the_budget_is_left_out_not_cut() {
    let mut t = T::new();
    t.user("a", "small");
    t.answer("a", "ok");
    t.user("b", "big");
    t.answer("b", &"z".repeat(10_000));
    let h = t.build(500);
    assert_eq!((h.turns, h.omitted_turns), (0, 2));
    assert!(!h.text.contains(&"z".repeat(100)));
    assert!(h.text.contains("2 earlier turn(s) are not included"));
}

#[test]
fn a_plain_fresh_start_cuts_history_but_an_earlier_handoff_does_not() {
    let mut t = T::new();
    t.user("a", "forgotten");
    t.push(Some("b"), TurnItemKind::SessionBoundary { handoff: None });
    t.user("b", "kept one");
    t.push(
        Some("c"),
        TurnItemKind::SessionBoundary {
            handoff: Some(ContextHandoff {
                from_provider: "codex".into(),
                to_provider: "agy".into(),
                ..Default::default()
            }),
        },
    );
    t.user("c", "kept two");
    let h = t.build(BUDGET_TOKENS);
    assert!(!h.text.contains("forgotten"));
    assert!(h.text.contains("kept one") && h.text.contains("kept two"));
    assert_eq!(h.turns, 2);
    // Each turn names the agent that ran it, across earlier switches.
    assert!(
        h.text.contains("Turn 1 (Codex):\nPerson: kept one"),
        "{}",
        h.text
    );
    assert!(
        h.text.contains("Turn 2 (Antigravity):\nPerson: kept two"),
        "{}",
        h.text
    );
}

#[test]
fn a_handoff_keeps_the_original_request_and_each_delivered_steer() {
    let mut t = T::new();
    t.user("a", "Review all providers");
    t.user("a", "Keep the test harness offline");
    t.user("a", "A rejected interjection");
    t.items.last_mut().unwrap().status = TurnItemStatus::Failed;
    t.user("a", "Unconfirmed delivery");
    t.items.last_mut().unwrap().status = TurnItemStatus::Interrupted;
    t.answer("a", "Done");
    let h = t.build(BUDGET_TOKENS);
    assert_eq!(h.turns, 1);
    assert!(h
        .text
        .contains("Person: Review all providers\nPerson: Keep the test harness offline\n"));
    assert!(!h.text.contains("rejected interjection"));
    assert!(!h.text.contains("Unconfirmed delivery"));
}

#[test]
fn a_plain_fresh_start_also_cuts_the_old_plan() {
    let mut t = T::new();
    t.user("old", "forgotten");
    t.push(Some("new"), TurnItemKind::SessionBoundary { handoff: None });
    t.user("new", "unrelated");
    let old_plan = PlanArtifact {
        id: "old:plan".into(),
        turn_id: Some("old".into()),
        steps: vec![PlanStep {
            id: "step".into(),
            text: "forgotten plan".into(),
            status: PlanStepStatus::Pending,
        }],
        explanation: None,
    };
    let h = build(
        t.items.iter(),
        std::iter::once(&old_plan),
        "claude",
        "Claude Code",
        "codex",
        BUDGET_TOKENS,
    );
    assert!(h.text.contains("Person: unrelated"));
    assert!(!h.text.contains("forgotten"));
}

#[test]
fn an_open_plan_leads_images_and_errors_are_noted() {
    let mut t = T::new();
    t.push(
        Some("a"),
        TurnItemKind::UserMessage {
            text: "see".into(),
            attachments: vec![Attachment {
                id: "img".into(),
                kind: AttachmentKind::Image,
                mime: "image/png".into(),
                name: None,
            }],
        },
    );
    t.push(
        Some("a"),
        TurnItemKind::Error {
            failure: ProviderFailure {
                class: "provider_error".into(),
                message: "rate limited".into(),
                code: None,
                retryable: None,
            },
        },
    );
    let step = |text: &str, status| PlanStep {
        id: text.into(),
        text: text.into(),
        status,
    };
    let open = PlanArtifact {
        id: "p1".into(),
        turn_id: Some("a".into()),
        steps: vec![
            step("write it", PlanStepStatus::Completed),
            step("test it", PlanStepStatus::Pending),
        ],
        explanation: None,
    };
    let done = PlanArtifact {
        id: "p0".into(),
        turn_id: Some("a".into()),
        steps: vec![step("old step", PlanStepStatus::Completed)],
        explanation: None,
    };
    let plans = [done, open];
    let h = build(
        t.items.iter(),
        plans.iter(),
        "claude",
        "Claude Code",
        "gemini",
        BUDGET_TOKENS,
    );
    assert_eq!(h.images_omitted, 1);
    assert!(h
        .text
        .contains("1 image(s) were attached here; they are not handed over."));
    assert!(h.text.contains("Error: rate limited"));
    assert!(h.text.contains("Open plan:\n- [x] write it\n- [ ] test it"));
    assert!(!h.text.contains("old step"));
    assert!(h.text.find("Open plan").unwrap() < h.text.find("Turn 1 (Claude Code):").unwrap());
}

#[test]
fn improved_token_estimator_weights_prose_code_cjk_and_emoji() {
    assert_eq!(estimate_tokens(""), 0);

    // Plain ASCII prose stays close to ~4 chars/token.
    let prose = "a ".repeat(200); // 400 ASCII alnum/space chars -> 100 tokens
    assert_eq!(estimate_tokens(&prose), 100);

    // Dense punctuation/code estimates higher than equal-length plain prose.
    let code = r#"{"a":[1,2,3],"b":{"c":true,"d":"x->y::z()"}}"#;
    let same_len_prose = "a".repeat(code.len());
    assert!(
        estimate_tokens(code) > estimate_tokens(&same_len_prose),
        "code ({}) should cost more tokens than equal-length prose ({})",
        estimate_tokens(code),
        estimate_tokens(&same_len_prose)
    );

    // Multi-byte CJK (~1.25 tokens/char) and 4-byte emoji (~2 tokens/char)
    // are never underestimated relative to naive byte_len / 4.
    let cjk = "禁止修改已发布的数据库迁移文件"; // 15 chars, 45 UTF-8 bytes
    assert!(
        estimate_tokens(cjk) >= cjk.chars().count(),
        "CJK should estimate at least 1 token/char, got {}",
        estimate_tokens(cjk)
    );
    let emoji = "🚀🔥🎉🎯"; // 4 four-byte emoji, 16 UTF-8 bytes
    assert_eq!(estimate_tokens(emoji), 8);
}

#[test]
fn destination_allowance_scales_to_destination_model_and_incoming_prompt() {
    let gemini = destination_allowance(&DestinationTarget::new(
        "gemini",
        Some("gemini-2.5-pro".into()),
    ));
    let claude_1m = destination_allowance(&DestinationTarget::new(
        "claude",
        Some("claude-sonnet-4[1m]".into()),
    ));
    let claude = destination_allowance(&DestinationTarget::new("claude", Some("sonnet".into())));
    let gpt4o_mini =
        destination_allowance(&DestinationTarget::new("codex", Some("gpt-4o-mini".into())));
    let gpt4_32k =
        destination_allowance(&DestinationTarget::new("codex", Some("gpt-4-32k".into())));
    let gpt35 = destination_allowance(&DestinationTarget::new(
        "codex",
        Some("gpt-3.5-turbo".into()),
    ));
    let gpt4_8k = destination_allowance(&DestinationTarget::new("codex", Some("gpt-4".into())));
    let local_4k =
        destination_allowance(&DestinationTarget::new("pi", Some("llama-3-8b-4k".into())));

    assert_eq!(gemini.context_window_tokens, 1_000_000);
    assert_eq!(gemini.handoff_tokens, MAX_HANDOFF_TOKENS);
    assert_eq!(claude_1m.context_window_tokens, 1_000_000);
    assert_eq!(claude.context_window_tokens, 200_000);
    assert_eq!(claude.handoff_tokens, 25_000);
    assert_eq!(gpt4o_mini.context_window_tokens, 128_000);
    assert_eq!(gpt4o_mini.handoff_tokens, BUDGET_TOKENS);
    assert_eq!(gpt4_32k.context_window_tokens, 32_768);
    assert_eq!(gpt4_32k.handoff_tokens, 4_096);
    assert_eq!(gpt35.context_window_tokens, 16_384);
    assert_eq!(gpt35.handoff_tokens, 2_048);
    assert_eq!(gpt4_8k.context_window_tokens, 8_192);
    assert_eq!(gpt4_8k.handoff_tokens, 1_024);
    assert_eq!(local_4k.context_window_tokens, 4_096);
    assert_eq!(local_4k.handoff_tokens, 512);

    // Strictly monotonic scaling from larger to smaller windows.
    assert!(claude.handoff_tokens > gpt4o_mini.handoff_tokens);
    assert!(gpt4o_mini.handoff_tokens > gpt4_32k.handoff_tokens);
    assert!(gpt4_32k.handoff_tokens > gpt35.handoff_tokens);
    assert!(gpt35.handoff_tokens > gpt4_8k.handoff_tokens);
    assert!(gpt4_8k.handoff_tokens > local_4k.handoff_tokens);

    // A large incoming prompt shrinks handoff allowance so handoff + prompt + headroom <= window.
    let tight = destination_allowance(&DestinationTarget {
        provider: "codex".into(),
        model: Some("gpt-4".into()), // 8_192 window, 2_048 headroom
        incoming_prompt_tokens: 5_800,
        ..Default::default()
    });
    assert_eq!(tight.handoff_tokens, 344);
    assert!(
        tight.handoff_tokens + tight.incoming_prompt_tokens + tight.headroom_tokens
            <= tight.context_window_tokens
    );

    // Explicit overrides win cleanly.
    let overridden = destination_allowance(&DestinationTarget {
        provider: "codex".into(),
        model: Some("gpt-5.4".into()),
        context_window_override: Some(16_384),
        max_handoff_tokens_override: Some(600),
        incoming_prompt_tokens: 0,
    });
    assert_eq!(overridden.context_window_tokens, 16_384);
    assert_eq!(overridden.handoff_tokens, 600);
}

// Both fixtures target GPT-4. Select its profile independently of the planner
// to catch a fallback to generic sizing or the default Codex model family.
#[track_caller]
fn assert_gpt4_budget(plan: &HandoffPlan, cap: usize) {
    let report = &plan.report;
    let tokenizer = DestinationTokenizer::OpenAiCl100k;
    let measured = estimate_tokens_with_tokenizer(&plan.handoff.text, tokenizer);
    assert_eq!(report.allowance.handoff_tokens, cap);
    assert!(report.tokenizer_exact);
    assert_eq!(report.tokenizer_name, tokenizer.as_str());
    assert_eq!(report.total_tokens, measured, "cap={cap}");
    assert_eq!(report.destination_estimated_tokens, measured, "cap={cap}");
    assert!(
        measured <= cap,
        "cap={cap}: rendered {measured} tokens exceeded allowance:\n{}",
        plan.handoff.text
    );
    assert_eq!(report.remaining_tokens, cap - measured, "cap={cap}");
}

#[test]
fn pinned_decisions_survive_long_run_under_tight_smaller_model_budget() {
    let mut t = T::new();
    // Early turn 1 sets governing constraints.
    t.user(
        "t0",
        "[pin] Never edit existing SQLite migration files in place.\n\
         CONSTRAINT: Keep API response fields backward-compatible with v1.\n\
         Start migrating the billing service.",
    );
    t.answer(
        "t0",
        &format!("Started billing migration. {}", "a".repeat(320)),
    );

    // 14 subsequent turns crowd out turn 1 from a smaller 8k destination model.
    for n in 1..15 {
        let id = format!("t{n}");
        t.user(&id, &format!("follow-up task {n}"));
        t.answer(&id, &format!("completed step {n} {}", "b".repeat(420)));
    }

    let open = PlanArtifact {
        id: "plan-1".into(),
        turn_id: Some("t14".into()),
        steps: vec![
            PlanStep {
                id: "s1".into(),
                text: "Update handler".into(),
                status: PlanStepStatus::Completed,
            },
            PlanStep {
                id: "s2".into(),
                text: "Add regression tests".into(),
                status: PlanStepStatus::Pending,
            },
        ],
        explanation: None,
    };

    let mut opts = HandoffOptions::for_target(DestinationTarget::new(
        "codex",
        Some("gpt-4".into()), // 8,192 window -> 1,024-token handoff allowance
    ));
    opts.pinned_decisions.push(PinnedDecision::mandatory(
        "Use CSS design tokens only; never hardcode hex colors.",
    ));

    let plan = build_with_options(
        t.items.iter(),
        std::iter::once(&open),
        "claude",
        "Claude Code",
        "codex",
        &opts,
    );

    assert!(!plan.report.paused_for_overflow);
    assert_gpt4_budget(&plan, 1_024);
    assert_eq!(plan.report.pinned_kept, 3);
    assert_eq!(plan.report.pinned_omitted, 0);
    assert!(plan.report.pinned_reserved_tokens > 0);
    assert!(plan.report.transcript_tokens > 0);
    assert!(plan.report.turns_kept > 0);
    assert!(plan.report.turns_omitted > 0);
    assert!(plan.report.truncated);
    assert_eq!(plan.report.turns_kept + plan.report.turns_omitted, 15);
    assert_eq!(
        plan.report.omitted_turn_previews.len(),
        plan.report.turns_omitted as usize
    );
    assert_eq!(plan.report.omitted_turn_previews[0].turn_number, 1);

    // Turn 1 was crowded out of the transcript, yet ALL 3 pinned decisions survive at the top!
    assert!(!plan.handoff.text.contains("Turn 1 (Claude Code):"));
    for constraint in [
        "Use CSS design tokens only; never hardcode hex colors.",
        "Never edit existing SQLite migration files in place.",
        "Keep API response fields backward-compatible with v1.",
    ] {
        assert!(
            plan.handoff.text.contains(constraint),
            "missing pinned constraint {constraint:?} in:\n{}",
            plan.handoff.text
        );
    }

    // Ordering: Pinned decisions -> Open plan -> Kept recent turns.
    let pin_pos = plan
        .handoff
        .text
        .find("Pinned decisions & constraints")
        .unwrap();
    let plan_pos = plan.handoff.text.find("Open plan:").unwrap();
    let turn_pos = plan.handoff.text.find("Turn 15 (Claude Code):").unwrap();
    assert!(pin_pos < plan_pos && plan_pos < turn_pos);

    // Clear budget & truncation reporting in the rendered block.
    assert!(plan.handoff.text.contains("Handoff budget (codex / gpt-4"));
    assert!(plan.handoff.text.contains("pinned "));
    assert!(plan.handoff.text.contains("transcript "));
    assert!(plan
        .handoff
        .text
        .contains("earlier turn(s) are not included"));
}

#[test]
fn pinned_decisions_pause_switch_when_mandatory_constraints_exceed_allowance() {
    let mut t = T::new();
    t.user("t1", "Work on checkout");
    t.answer("t1", "Done.");

    let mut opts = HandoffOptions::for_target(DestinationTarget {
        provider: "pi".into(),
        model: Some("local-4k".into()),
        max_handoff_tokens_override: Some(120),
        ..Default::default()
    });
    opts.overflow_policy = PinnedOverflowPolicy::PauseOnOverflow;
    opts.pinned_decisions = vec![
        PinnedDecision::mandatory(format!(
            "Constraint A: {}",
            "keep compatibility ".repeat(20)
        )),
        PinnedDecision::mandatory(format!(
            "Constraint B: {}",
            "preserve audit log ".repeat(20)
        )),
    ];

    let plan = build_with_options(
        t.items.iter(),
        std::iter::empty(),
        "claude",
        "Claude Code",
        "pi",
        &opts,
    );

    assert!(plan.report.paused_for_overflow);
    assert!(plan.report.mandatory_pinned_omitted >= 1);
    assert!(plan.report.overflow_tokens > 0);
    assert!(plan.handoff.text.is_empty());
    assert_eq!(plan.report.total_tokens, 0);
    assert_eq!(
        plan.report.omitted_pinned.len(),
        plan.report.pinned_omitted as usize
    );
    assert_eq!(plan.report.omitted_turn_previews.len(), 1);

    let reason = plan.pause_reason().expect("expected pause reason");
    assert!(
        reason.contains("Handoff paused for pi (local-4k)"),
        "{reason}"
    );
    assert!(reason.contains("120-token handoff allowance"), "{reason}");
}

#[test]
fn bounded_overflow_truncation_keeps_within_allowance_and_reports_exact_omissions() {
    let mut t = T::new();
    for n in 0..5 {
        let id = format!("t{n}");
        t.user(&id, &format!("question {n}"));
        t.answer(&id, &format!("answer {n} {}", "z".repeat(240)));
    }

    let pins = vec![
        PinnedDecision::mandatory("Keep all SQL queries parameterized."),
        PinnedDecision::mandatory(format!(
            "Huge mandatory spec: {}",
            "requirement ".repeat(80)
        )),
        PinnedDecision::mandatory("Never call native window.confirm()."),
        PinnedDecision::advisory("Prefer short variable names in local loops."),
    ];

    // Under TruncateWithStats, the oversized pin is omitted while smaller mandatory
    // pins STILL fit, and total output stays strictly within allowance.
    let mut opts = HandoffOptions::for_target(DestinationTarget {
        provider: "codex".into(),
        model: Some("gpt-4".into()),
        max_handoff_tokens_override: Some(180),
        ..Default::default()
    });
    opts.pinned_decisions = pins.clone();
    opts.overflow_policy = PinnedOverflowPolicy::TruncateWithStats;

    let plan = build_with_options(
        t.items.iter(),
        std::iter::empty(),
        "claude",
        "Claude Code",
        "codex",
        &opts,
    );

    assert!(!plan.report.paused_for_overflow);
    assert!(plan.report.truncated);
    assert!(plan.report.pinned_kept >= 2);
    assert!(plan.report.pinned_omitted >= 1);
    assert_eq!(plan.report.mandatory_pinned_omitted, 1);
    assert_eq!(
        plan.report.pinned_kept + plan.report.pinned_omitted,
        pins.len() as u32
    );
    assert!(plan
        .handoff
        .text
        .contains("Keep all SQL queries parameterized."));
    assert!(plan
        .handoff
        .text
        .contains("Never call native window.confirm()."));
    assert!(!plan.handoff.text.contains("Huge mandatory spec:"));
    assert!(plan
        .report
        .omitted_pinned
        .iter()
        .any(|pin| pin.mandatory && pin.text == pins[1].text.trim()));
    assert_gpt4_budget(&plan, 180);

    // Stress-sweep allowances from 0 up to 1024: output must NEVER exceed allowance.
    for cap in [0usize, 5, 14, 20, 40, 80, 120, 180, 300, 600, 1_024] {
        let mut sweep = opts.clone();
        sweep.destination.max_handoff_tokens_override = Some(cap);
        let p = build_with_options(
            t.items.iter(),
            std::iter::empty(),
            "claude",
            "Claude Code",
            "codex",
            &sweep,
        );
        assert_gpt4_budget(&p, cap);
        assert_eq!(
            p.report.pinned_kept + p.report.pinned_omitted,
            pins.len() as u32,
            "cap={cap}"
        );
        assert_eq!(p.report.turns_kept + p.report.turns_omitted, 5, "cap={cap}");
    }
}

#[test]
fn advisory_pins_do_not_pause_switch_under_pause_on_overflow() {
    let mut t = T::new();
    t.user("t1", "Finish refactor");
    t.answer("t1", "Refactored module.");

    let mut opts =
        HandoffOptions::for_target(DestinationTarget::new("codex", Some("gpt-4-32k".into())));
    opts.overflow_policy = PinnedOverflowPolicy::PauseOnOverflow;
    opts.max_pinned_tokens = Some(40);
    opts.pinned_decisions = vec![
        PinnedDecision::mandatory("Preserve public API signatures."),
        PinnedDecision::advisory(format!(
            "Long optional note: {}",
            "extra detail ".repeat(40)
        )),
    ];

    let plan = build_with_options(
        t.items.iter(),
        std::iter::empty(),
        "claude",
        "Claude Code",
        "codex",
        &opts,
    );

    assert!(!plan.report.paused_for_overflow);
    assert_eq!(plan.report.pinned_kept, 1);
    assert_eq!(plan.report.pinned_omitted, 1);
    assert_eq!(plan.report.mandatory_pinned_omitted, 0);
    assert_eq!(plan.report.omitted_pinned.len(), 1);
    assert!(!plan.report.omitted_pinned[0].mandatory);
    assert!(plan
        .handoff
        .text
        .contains("Preserve public API signatures."));
    assert!(plan.handoff.text.contains("Person: Finish refactor"));
    assert!(plan.report.total_tokens <= plan.report.allowance.handoff_tokens);
}

#[test]
fn plain_fresh_start_clears_inline_pins_but_earlier_handoff_preserves_them() {
    let mut t = T::new();
    t.user("old", "[pin] Obsolete rule before /clear");
    t.push(Some("t1"), TurnItemKind::SessionBoundary { handoff: None });
    t.user("t1", "DECISION: Keep SQLite WAL enabled.");
    t.user("t1", "PIN: Rejected steer must not pin");
    t.items.last_mut().unwrap().status = TurnItemStatus::Failed;
    t.answer("t1", "Noted.");
    t.push(
        Some("t2"),
        TurnItemKind::SessionBoundary {
            handoff: Some(ContextHandoff {
                from_provider: "claude".into(),
                to_provider: "codex".into(),
                ..Default::default()
            }),
        },
    );
    t.user("t2", "- [constraint] Never log raw API keys.");
    t.answer("t2", "Understood.");

    // Duplicate of t1's decision in meta as advisory should deduplicate and stay mandatory.
    let mut opts = HandoffOptions::for_target(DestinationTarget::new("gemini", None));
    opts.pinned_decisions
        .push(PinnedDecision::advisory("Keep SQLite WAL enabled."));

    let plan = build_with_options(
        t.items.iter(),
        std::iter::empty(),
        "codex",
        "Codex",
        "gemini",
        &opts,
    );

    assert_eq!(plan.report.pinned_kept, 2);
    assert!(!plan.handoff.text.contains("Obsolete rule before /clear"));
    assert!(!plan.handoff.text.contains("Rejected steer must not pin"));
    assert!(plan.handoff.text.contains("Keep SQLite WAL enabled."));
    assert!(plan.handoff.text.contains("Never log raw API keys."));
}

#[test]
fn pinned_decisions_from_meta_parses_strings_and_objects() {
    let meta = serde_json::json!({
        "thread_pinned": true,
        "pinned_decisions": [
            "  Keep v1 REST contract  ",
            "",
            { "id": "d2", "text": "No hex colors", "mandatory": false, "source": "ui" },
            { "text": "Only append migrations" },
            { "text": "   " },
            42
        ]
    });
    let pins = pinned_decisions_from_meta(Some(&meta));
    assert_eq!(pins.len(), 3);
    assert_eq!(pins[0].text, "Keep v1 REST contract");
    assert!(pins[0].mandatory);
    assert_eq!(pins[1].id.as_deref(), Some("d2"));
    assert_eq!(pins[1].text, "No hex colors");
    assert!(!pins[1].mandatory);
    assert_eq!(pins[1].source.as_deref(), Some("ui"));
    assert_eq!(pins[2].text, "Only append migrations");
    assert!(pins[2].mandatory);
}

#[test]
fn pinned_decisions_alone_hand_over_even_without_completed_turns() {
    let t = T::new();
    let mut opts =
        HandoffOptions::for_target(DestinationTarget::new("codex", Some("gpt-4".into())));
    opts.pinned_decisions.push(PinnedDecision::mandatory(
        "Always use logical CSS properties for RTL.",
    ));

    let plan = build_with_options(
        t.items.iter(),
        std::iter::empty(),
        "claude",
        "Claude Code",
        "codex",
        &opts,
    );

    assert_eq!(plan.report.pinned_kept, 1);
    assert_eq!(plan.report.turns_kept, 0);
    assert_eq!(plan.report.turns_omitted, 0);
    assert!(plan
        .handoff
        .text
        .contains("Always use logical CSS properties for RTL."));
    assert!(plan.report.total_tokens <= plan.report.allowance.handoff_tokens);
}
