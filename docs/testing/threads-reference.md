# Threads and terminal parity

The central question is whether the agent receives the intended task,
workspace, permissions, model and context, and whether its answer survives
interruptions. A matching toolbar alone cannot answer that question.

## What other clients make visible

This is a review of public documentation and source descriptions. These
products were not run against a common model or graded for output quality.

| Client and source | Useful behavior | What to verify in Otto |
|---|---|---|
| [Orca Chat UI](https://orca.dev/docs/agents/native-chat) | Chat or CLI can be chosen for new sessions. A queued follow-up and a live steer have distinct effects. A passage can be quoted in a reply. | Keep the chosen transport visible. Preserve the opening prompt in native terminal mode and distinguish delivered, pending and interrupted messages. |
| [T3 Code sidebar](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md) | Project and worktree context are visible alongside threads. The client accounts for other work in a checkout. | Show where a task will run before sending. Preserve the draft through a worktree setup failure and account changes. |
| [PandaCode](https://github.com/aicodeking/pandacode) | Turn progress, elapsed time, affected files and review are kept near the conversation. | Keep the active plan step readable during long runs. Expose tool results and a route from a changed file back to the draft. |
| [Raycast Agents](https://www.raycast.com/agents) and its [launch notes](https://www.raycast.com/blog/introducing-raycast-agents) | Worktrees, review, terminal access and shared MCP tooling accompany multiple agents. | Test a provider switch with the same checkout and a visible history handoff. Inspect actual server availability after restart. |
| [Codex app](https://openai.com/index/introducing-the-codex-app/) | Project-based parallel work, diff review, reusable skills and sandboxed execution. | Separate permissions from Plan. Carry review context with attribution and keep edits in the right split pane. |
| [Claude Code Desktop](https://code.claude.com/docs/en/desktop) | People can add context, choose permissions and see session information. | Distinguish a path reference from file contents, show what will be sent and make recovery editable. |
| [Zed external agents](https://zed.dev/docs/ai/external-agents) | An external ACP process has its own authentication, configuration and feature set. | Check the live handshake, not just a family name or a remembered model. |

## Findings and task list

The adjacent `otto_rune/docs/parity/BUGS.md` and its composer, conversation,
sidebar, panels and flow reports describe a separate implementation. Their
scores and limits cannot be assigned to this codebase. The checks below are
against `otto_os`. Spec names are relative to `ui/e2e` unless noted.

| Check | Finding in Otto and evidence |
|---|---|
| [x] Effective controls | The composer could keep showing a stale model or access override. Live model, effort and access updates now replace the prior session state, retaining newer unsent edits. `desktop-acp-controls.spec.ts` covers live changes and a supervised draft. `unit/providerModels.test.ts` distinguishes explicit Off and Minimal from the provider default. |
| [x] Plan and access | `/plan task` and `/code task` send the task with the requested planning state while preserving supervision. `/permissions` opens actual access choices. An unsupported Plan on handoff requires a decision. `desktop-threads-client.spec.ts` covers the request and disabled states. `desktop-threads-acp-parity.spec.ts` checks that an unsolicited mode change does not widen access. |
| [x] Context and attachments | The mention menu produces an absolute file path. A separately selected text file sends its reviewed contents. Reload recovers both chips. The fixture agents for Claude, Codex, Gemini, Antigravity, Grok, Muse, OpenCode and Pi echo the UTF-8 message over their individual transports. `desktop-threads-client.spec.ts` also simulates a destination refusing a PDF. `unit/runtimeTextFiles.test.ts` and `unit/threadsStageAttachments.test.ts` check limits and late reads. |
| [x] Workspace references | `desktop-threads-client.spec.ts` selects a real working-tree diff, a note in a throwaway Vault and another fixture thread. A trailing `@git:diff`, `@vault` or `@thread:id` opens review. The sent message contains the edited excerpts and omits the shortcuts. Cancel leaves the text alone. The new-thread picker runs in light, dark and narrow warm RTL layouts. `unit/runtimeWorkspaceContext.test.ts` checks binary, empty and clipped excerpts. |
| [x] Optional workspace instructions | [Launch and resume by provider](../features/threads-structured-runtime.md#launch-and-resume-by-provider) describes Gemini and Muse workspace text. `desktop-workspace-context.spec.ts` and `desktop-threads-workspace-text.spec.ts` cover opt-in, provider changes and keeping background instructions out of slash commands and visible message copies. |
| [x] History and switching | An armed switch uses the destination's choices and discloses that it shares history. `desktop-threads-provider-switch.spec.ts` verifies the actual Claude → Codex → Claude handoff content, boundary and sidebar. `/clear` and a switch cannot silently compete. |
| [x] Approvals and cancellation | In `desktop-threads-client.spec.ts`, each of five ACP fixtures asks before a command. Allow once reaches the agent. Stop interrupts a later hanging turn and a new message completes. `desktop-threads-runtime.spec.ts` also tests Codex approvals, queues and Stop. |
| [x] Resume and failed sends | A scripted resume error offers review of a bounded, editable excerpt. The failed request stays separate. No request is posted until the person sends. `desktop-threads-client.spec.ts` runs this in light, dark and narrow warm RTL layouts. `desktop-thread-revive.spec.ts` exercises a failed reopen and two editable panes. |
| [x] Edited retries and evidence | `unit/threadReplyRecovery.test.ts` checks that Resend cannot restore removed files or earlier access after an edit. `desktop-thread-flows.spec.ts` verifies plain-text evidence and a browser download without opening a new window. |
| [x] Worktree and terminal | `desktop-threads-stage.spec.ts` verifies the displayed checkout and first-send settings. `desktop-threads-client.spec.ts` covers an explicit native terminal start, cancellation of that choice, and reopening the same PTY pane after reload. |
| [x] Navigation and long conversations | A kept-alive Threads page could resume a thread deleted on Agents. `desktop-thread-route-forget.spec.ts` checks this and preserves an error for a directly followed missing link. The history specs exercise bounded reading windows and manual retry. The ACP parity suite covers image answers and tool groups. |
| [x] Workspace isolation | `desktop-thread-pane-requests.spec.ts` checks that reopening an empty workspace leaves the newest foreign thread alone until selected. `unit/threadLaunchContext.test.ts` covers the same checkout linked to distinct workspaces. `desktop-threads-files.spec.ts` checks the saved shell panel returns on leaving Threads. |
| [x] Touch and keyboard | `threads-effort-mobile.spec.ts` checks the account, effective effort and model default after changing models. `threads-composer-mobile.spec.ts` caught a remounted sidebar row panning the zoomed page away from the composer on an Android tablet. Revealing a row now scrolls only its inbox. The drag check also verifies long drafts, horizontal code and the conversation still scroll. |
| [x] Terminal and structured delivery | `desktop-threads-provider-input.spec.ts` compares multiline Unicode prompts delivered through PTY paste and Enter with structured delivery for all eight provider families. It checks model and supported effort choices, supervised access, workspace context and the extra delegation instructions. Antigravity receives a structured context bundle that its terminal launch lacks. |
| [x] Instruction differences | The first ordinary Threads message could contain additional subagent instructions with no indication in the conversation. **Settings → Threads → Include subagent instructions** defaults on and can omit that introduction. **Agent setup** separates the current session, individual recorded turns and pending edits. `desktop-threads-client.spec.ts` checks cross-window preference changes, previous turns and retrying an unavailable history page. `runtime/turn_input.rs` in the protocol tests covers stored inputs and queue recovery. |
| [x] Long answers and tool history | `desktop-threads-reading.spec.ts` checks 260 bold spans, 110 paragraphs with emphasis, 128 highlighted diff additions, a final link and 48 commands. The browser can reach the last entry in each fixture. |
| [x] Restart, archive and time limits | `crates/otto-agent-protocol/tests/runtime/long_threads.rs` walks 513 turns through a restart and sends another. It also creates a new thread alongside 512 closed ones and finds older matches beyond the 500-entry list. The watchdog test in `runtime_tests.rs` simulates two hours of work and a six-minute pause. No-output limits are 15 minutes normally and 45 minutes for active tools. Polling without a change does not reset those timers. |
| [x] Folder identity and inspector | `desktop-threads-inbox.spec.ts` distinguishes projects with the same basename. `desktop-threads-files.spec.ts` checks narrow layouts, a resized divider, separate reading positions, duplicate filenames, remounting, keyboard focus and searches in truncated directories. The server tests distinguish exactly 5,000 entries from an incomplete result. |
| [x] Device sync | `desktop-threads-sync.spec.ts` verifies live pin, history and read state. After a connection loss the second browser catches up on a missed turn and pin without losing its own draft. |
| [x] Plan and retry | `desktop-threads-client.spec.ts` reloads a refused `/plan`, checks the actual next request and switches back with `/code`. Send again and Edit recover the recorded Plan choice. `desktop-ide-agent-links.spec.ts` verifies that removing an IDE selection invalidates an older Resend. |
| [x] Provider confirmations | The ACP `config_acks` tests exercise replies that change other controls. The driver corrects a reset mode and refuses conflicting model or reasoning acknowledgements. The Codex launch and Plan tests check that custom and workspace instructions travel together. |
| [x] Command delivery | A switch with history and a raw slash command are incompatible. `runtime/turn_input.rs` checks active and closed sessions, empty history and multi-component absolute paths. `desktop-threads-provider-switch.spec.ts` verifies that refusing `/compact` leaves the draft and pending provider intact and that a regular message can still complete the handoff. |
| [x] Installed CLI continuity | The [offline checks](#installed-clients-without-provider-accounts) exercise three back-to-back turns. On Pi 1.10.0 the first run's late `agent_settled` could complete the next message with an empty answer. The Pi regression test also restores the driver between these events. |
| [ ] Compare real model outputs | Scripted responses establish request and UI behavior. Model reasoning quality, tool choices on real repositories, real account resumption and provider-specific local configuration remain unmeasured. |

### What the checks do not establish

The public comparisons cover documented interaction patterns. They do
not establish how often any client solves tasks, how fast it responds or
whether a specific installed adapter advertises the same features as the
fixtures. The terminal and structured transports can load different
profiles, MCP servers, instructions, model catalogs or authentication.
Changing transport starts a new thread. A reviewed text excerpt cannot
restore private provider state, tool handles, original attachment bytes
or a native context window. A token in the middle of prose remains text.
Workspace sources require a selection and review before attachment.

## Installed clients without provider accounts

On macOS, put the clients on PATH. Run these commands at the repository root.
The tests are opt-in because the CI runner need not have the CLIs.

```sh
/usr/bin/python3 -I crates/otto-agent-protocol/tests/runtime/installed_offline.py --direct
cargo test --locked -p otto-agent-protocol --test it installed_offline -- --ignored --test-threads=2
```

The control sends one Unicode message through each noninteractive CLI.
The Rust tests use the actual structured drivers and wait for the terminal
event of each specific turn before sending the next message immediately.
The local model checks the requested model and looks for the original
messages and assistant replies in their expected roles and order. It
generates fixed replies using each provider's response format. Each CLI
runs in a disposable checkout and profile under macOS Seatbelt. Network
access is limited to the synthetic loopback endpoint and, for OpenCode
ACP, its own loopback service.

The December 19 run covered Claude Code 2.1.353, Codex 0.179.0, Gemini
0.44.0-preview.0, OpenCode 1.19.5 and Pi 1.10.0. All five passed both
checks. The following are separate checks with narrower scope.

```sh
/usr/bin/python3 -I crates/otto-agent-protocol/tests/runtime/installed_offline.py --signed-out
cargo test --locked -p otto-agent-protocol --test it muse_live_echo_round_trip_and_image -- --ignored
```

- With Grok 1.0.112 and Antigravity 1.6.1 on PATH, the first command
  confirmed ACP v1 and the authentication-required response to
  `session/new` in empty profiles. It never sends `authenticate` or a prompt.
  Outbound networking stays disabled. Antigravity binds its language server
  on loopback during startup. Real model turns remain untested for both.
- The second command expects a local `muse` executable with the built-in
  `echo` provider. The run used a temporary copy of [Muse Code](https://dev.meta.ai/products/muse-code)
  1.5.1-R11278.1 with a separate home, automatic updates disabled and network
  access denied. Its published digest and macOS developer signature matched.
  Otto sent a text turn and an image turn successfully. Echo verifies
  transport and acceptance of the image, not image interpretation.

### Local responsiveness

One production UI run with fixture agents on this Mac opened a 300-turn
conversation from a warm page in 25 ms. The composer accepted focus and
completed two quiet frames at 79 ms. Plain typing took 2.5 ms at the
95th percentile across 43 samples. The streaming run recorded 890 frames
in 14.8 seconds, none longer than 50 ms. During the separate six-thread
soak the 95th percentile for local API requests was 5 ms. A disposable
SQLite database with 10,000 sessions and a 100,000-turn conversation
returned ten inbox search requests in 6.3 ms or less each.

See [runtime measurements](../../ui/e2e/desktop-threads-runtime-perf.spec.ts)
and [index measurements](../../ui/e2e/desktop-threads-index-perf.spec.ts).
These are local observations with synthetic histories. They do not predict
provider latency, answer quality or performance on other hardware.

### Local prompt comparison, 19 December 2026

One diagnostic used the opening text from those five isolated clients
with a local Qwen3 4B model. The interesting result was sensitivity to
extra instructions. The chosen option differed from the direct CLI on
24 of 80 comparisons. Removing the subagent introduction from the same
structured inputs reduced that to 4 of 80. Ten choices went from wrong
to right with the introduction present relative to the direct CLI, and
seven went from right to wrong. This small sample gives no reliable
estimate of the quality of a hosted agent.

| Source of opening messages | Direct CLI | Structured | Structured with the introduction removed |
|---|---:|---:|---:|
| Claude Code | 9/16 | 9/16 | 9/16 |
| Codex | 7/16 | 8/16 | 7/16 |
| Gemini | 8/16 | 8/16 | 8/16 |
| OpenCode | 6/16 | 8/16 | 6/16 |
| Pi | 5/16 | 5/16 | 6/16 |
| Total correct | 35/80 | 38/80 | 36/80 |

The model saw text from the system, developer and user messages in order,
with the synthetic marker replaced by each question. The comparison
omitted tool schemas, provider-specific binary fields and account state.
It mapped developer messages to system messages. The same eight questions
ran twice with the four choices rotated by two positions. They covered
nullish defaults, pagination, ordered map updates and a follow-up, stale
responses, time units, loop control and mutable Python defaults.

The local [Ollama generation API](https://docs.ollama.com/api/generate)
ran with a 16,384-token window and temperature zero. The score used the
most probable A–D token among the first 20 candidates after an answer
prefix. All cases had at least one candidate. The bare question control
scored 7/16. Treat these counts as exploratory. Earlier free-form trials
hit generation limits, and a JSON-constrained control picked A on every
question. The repeated questions, different CLI permission prompts and
small local model all limit interpretation. None of these trials measured
actual hosted reasoning, repository edits or tool execution.

For a closer comparison with terminal input, turn off **Settings → Threads
→ Include subagent instructions**, start a new conversation and check
**Agent setup**. The preference leaves permissions, tools and workspace
settings alone. Keep it on for the usual automatic delegation guidance.

## Repeatable quality comparison

1. Use a disposable checkout at the same revision per run. Lock the CLI
   version, account, model, effort, access, enabled tools, workspace
   instructions and file set. Record differences in the native versus
   structured launch environment without saving tokens or private logs.
2. Give a fresh CLI and a fresh structured thread the same task. Include a
   required file, a failing test and a follow-up that depends on an earlier
   decision. Verify the distinct cases of a path mention, pasted contents
   and no attached context.
3. Check each result against the same expected change, tests, permitted
   tool calls, preserved local edits and follow-up accuracy. Check delivered
   prompts and permissions before attributing a difference to the model.
4. Repeat after Stop, resume, a queued follow-up and an explicit handoff.
   Record reproducible differences by provider, CLI version and transport.
   Track duration separately from quality.

See the [Threads guide](../features/threads.md#composer) for the daily
workflow and the [structured runtime guide](../features/threads-structured-runtime.md)
for admission, persistence and provider behavior.
