# Threads — structured agent runtime (how T3 Code does it → how Otto mirrors it)

Status: new Claude, Codex, Gemini, Grok, Antigravity (`agy acp`), opencode,
pi and Muse Code (`muse acp`) threads use `/runtime-sessions` (§5), including Scratch. Other
harnesses and existing PTY sessions (older Antigravity threads included) keep
their terminal-backed view. Structured threads support recoverable
composer drafts, typed provider questions, fresh context in the same visible
thread, tool-result image previews and selected review/diff context. See the
[Threads walkthrough](threads.md) for the user-facing flows and limits.

Provider comparison citations below describe the historical T3 Code snapshot;
Otto's current wire contracts are [api.md](../contracts/api.md) and
[ws.md](../contracts/ws.md).

**Attribution.** Ported from [T3 Code](https://github.com/pingdotgg/t3code)
(MIT, Copyright (c) 2026 T3 Tools Inc.). The licence is reproduced in
`crates/otto-agent-protocol/NOTICE`, and every ported module says so in its
header. Citations are `path:line` in the clone studied (commit `cefb544af3`,
2026-11-02).

## Why

The terminal-backed Threads view runs the agent CLI in a PTY, types the prompt
into it, and rebuilds
the chat by tailing the CLI's transcript file (`transcript_tail.rs` →
`transcript_appended`). The CLI writes a transcript line only after a block
*completes*. The result is no token streaming, and tool calls, approvals and
"working" state are inferred after the fact.

T3 Code does not scrape a terminal. It drives each CLI over its structured
stdio protocol and renders a live timeline from one normalized event stream.
Otto ports that design rather than inventing its own.

## 1. Providers: what T3 Code runs → what Otto runs

| Provider | T3 Code runs | Otto runs |
|---|---|---|
| **Claude** | The **Claude Agent SDK** (`@anthropic-ai/claude-agent-sdk ^0.3.284`, `apps/server/package.json:37`), in-process: `query()` (`apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts:1090`). The SDK spawns the `claude` CLI (`binaryPath` setting, default `claude`, `packages/contracts/src/settings.ts:715`, passed as `pathToClaudeCodeExecutable`, `ClaudeAdapterV2.ts:1651-1653`) and speaks its stream-json control protocol. Options: `permissionMode` from the runtime mode (`:2573-2620`), `includePartialMessages: true` (`:1617`), the `claude_code` system-prompt preset (`:1660`), `sessionId` on the first run and `resume` afterwards (`:1578-1580`). The ACP adapter `claude-agent-acp` is used only as a Registry agent (`packages/provider-acp-registry/src/server/adapter.ts:195-210`); T3 Code bundles no npm ACP adapter (`packages/provider-acp-registry/package.json:35-42`) | **The same SDK transport, ported to Rust** (`crates/otto-agent-protocol/src/claude.rs`). It runs the installed `claude` directly with the SDK's argv (`sdk.mjs` `ProcessTransport.initialize`): `--output-format stream-json --verbose --input-format stream-json --permission-prompt-tool stdio --permission-mode default --include-partial-messages [--model m] (--session-id <uuid> \| --resume <id>)`, env `CLAUDE_CODE_ENTRYPOINT=sdk-ts`. No Node, and **no npm package is needed** |
| **Codex** | `codex app-server` (`["app-server", …launchArgs]`, `apps/server/src/provider/codexLaunchArgs.ts:12-15`). The binary is the `binaryPath` setting (default `codex`, `CodexAdapterV2.ts:1561`) or an optional managed install of 0.156.1 (`apps/server/src/provider/CodexInstallation.ts:61-98`). Env: `CODEX_HOME` (a shadow home that overlays `auth.json`, `Drivers/CodexHomeLayout.ts:11-77`) and `CODEX_INTERNAL_ORIGINATOR_OVERRIDE` (`CodexProvider.ts:452-457`). Typed client: `packages/effect-codex-app-server`, generated from `openai/codex` `687a119f` (`scripts/generate.ts:16-19`) | `codex [context flags] app-server` (`src/codex.rs`). The context hook adds `--add-dir=…`, `-c developer_instructions=…` (top-level options `app-server` rejects after it) and `CODEX_HOME` (the Otto context bundle's shadow home), exactly as for a PTY codex session. No originator override. Wire shapes were checked against `codex app-server generate-json-schema` of the installed **0.166.0** |
| **Gemini** | No first-party adapter. It is the ACP Registry entry `gemini` (npm `@google/gemini-cli`, `AcpRegistrySupport.test.ts:1693-1720`). The registry is fetched from `cdn.agentclientprotocol.com` (`AcpRegistrySupport.ts:51`), npm-installed into T3's own prefix (`:1252-1294`), and launched with the registry's argv/env (`:1877-1917`). The exact flag comes from the live registry JSON and is not in the repo | `gemini --acp` (the installed CLI's own flag) plus `--model m`, into the ACP driver (`src/acp.rs`, `AcpDriver::gemini`) |
| **Grok** | `grok` from `binaryPath` (`packages/provider-grok/src/server/acpSupport.ts:67`). Argv per runtime mode (`:47-58`): `agent stdio`; `--permission-mode auto agent stdio`; `agent --always-approve stdio`; for approval-required, `--permission-mode default agent stdio`. Env `GROK_OAUTH2_REFERRER=t3code` (`:66-74`). `_meta` `{clientType:"extension"}` on initialize and `{cancelTrigger:"ctrl_c"}` on cancel (`:98-101`). Auth method `xai.api_key` when `XAI_API_KEY` is set, else `cached_token` (`:21-25`, `:77-81`) | `grok --permission-mode default [-m model] [--rules=<context>] agent stdio` (`AcpDriver::grok`). The context flags must come before `agent`: the subcommand rejects a trailing `--rules` (verified against grok 1.0.70). Same `_meta` and auth preference. Otto omits the T3-specific referrer and never launches the `auto` variant; full-access is `agent --always-approve stdio` |
| **Antigravity** | Only as the ACP Registry agent `antigravity-acp`, an npm adapter (`packages/client-runtime/src/providerClients.ts:39-43`) | **agy's own ACP server** (`AcpDriver::agy`): `agy acp [--dangerously-skip-permissions]`, the flag only for full access. Mode, model and Otto's context bundle go over the protocol (below). No npm adapter |

Installed CLIs it was built against: claude 2.1.318, codex-cli 0.166.0,
gemini (with `--acp`), grok 1.0.70 (`agent stdio`, ACP protocol v1), agy
1.5.8 (`acp`), opencode 1.19.5 (`acp`), pi 1.5.0 (`--mode rpc`), Muse Code
1.4.20 (`acp`).

**Claude, ACP or SDK?** T3 Code's own Claude provider is the SDK path. The
ACP adapter (`@agentclientprotocol/claude-agent-acp`) is only a Registry
agent, and it would need an npm install. Otto therefore mirrors the SDK path.
The SDK is a thin TypeScript layer over `claude`'s stdio protocol, so the
Rust port speaks that protocol to the CLI already on the machine. Otto
installs nothing.

### Live check (2026-11-04)

Each provider was run once through the full runtime: an isolated `ottod`
(temp data dir, port 7813), a scratch git repo, the prompts "reply with ok",
"create a file with a shell command" (answering the approval) and a long
count that was interrupted after the first delta, then `close`.

| Provider | Result | First delta |
|---|---|---|
| Claude (`haiku`) | all three turns as expected; the Bash approval arrived and was answered; interrupt ended the turn `interrupted` in ~0.1 s | 1.9–2.9 s (cold start included) |
| Codex | the same. The first run failed: the context hook's `--add-dir=` must precede `app-server`, so the subcommand is now a `tail_arg` | 1.8–5.3 s |
| Grok | text, reasoning, the tool and the interrupt all worked, but **no approval was asked**: with the user's own `~/.grok/config.toml` `[ui] permission_mode = "always-approve"`, `grok agent stdio` ignores `--permission-mode default` and `_meta.yoloMode: false`. It follows the user's grok config, as a PTY grok session does (T3 Code passes the same argv) | 2.1–4.8 s |
| Antigravity (`agy acp` 1.5.8, `gemini-3.8-flash-low`; 2026-11-13) | text, the context bundle (AGENTS.md rule obeyed, the indexed skill read on demand), a shell approval (`request_permission`, options `allow` / `deny`) answered and run **in the session cwd**, a full-access respawn (`--dangerously-skip-permissions` + `session/load` kept the history), `session/cancel` → `stopReason: cancelled`, and the prompt response's `usage` all worked | 2–6 s |
| Gemini | not run: the account is refused at `session/new` (`-32000`, "This client is no longer supported for Gemini Code Assist for individuals … migrate to Antigravity"). Each prompt fails with that message, and the next prompt respawns the CLI | — |

## 2. Session lifecycle

### Launch and resume by provider

These are Otto's built-in launch paths. A structured Thread and a terminal
session can use the same working directory, project, provider account and
[workspace context](agent-context-injection.md#per-provider-reference).
They still have separate native conversations. This table records the
launch templates and structured behavior exercised by local fixtures.
An installed CLI and its account determine the available models, modes,
commands and tools. For a comparison of answers and actual work, see the
[repeatable quality comparison](../testing/threads-reference.md#repeatable-quality-comparison).

| Provider | Terminal resume | Structured launch and resume | What to check in Threads |
|---|---|---|---|
| Claude Code | `--resume <id>` | Stream JSON with `--session-id` or `--resume` | Wait for model, effort and permission acknowledgements. The CLI can report its session ID after receiving input. |
| Codex | `resume <id>` using the captured rollout | `codex app-server`, then `thread/start` or `thread/resume` | Preserve the thread ID while another writer holds it. Confirm the model and effort on turn acceptance. |
| Pi | `--session-id <id>` | `pi --mode rpc` with `--session <id>` to resume | Check `get_state` for the ID and the actual thinking level. Otto stores Pi's `off` as `none`. |
| Gemini | `--resume <id>` | `gemini --acp`, then ACP session setup | Use the advertised modes. Workspace text is opt-in. Sign-in and account restrictions still apply. |
| Grok | `--resume <id>` | `grok … agent … stdio`, then ACP session setup | The CLI selects access at launch. Otto handles client filesystem and terminal calls. A running turn can receive an interjection. |
| Antigravity | `--conversation <id>` using the captured conversation | `agy acp`, then ACP session setup | Model changes can alter available thought levels. Only this adapter infers tiers from model suffixes. |
| OpenCode | Starts fresh | `opencode acp`, then ACP session setup | Confirm model, effort and build or plan mode in order. Avoid resuming whichever session last used the folder. |
| Muse Code | Starts fresh | `muse acp`, then ACP session setup | Use supported permission modes and model options. Workspace text is opt-in. |

For ACP, Otto prefers `session/resume` and can use `session/load` when
advertised. A missing resume capability or confirmed missing conversation
can start a new conversation with a [visible context handoff](#per-turn-model-effort-and-images).
Busy writers and other transient failures preserve the original ID. Both
**Revive** and sending a message allow one retry of the initial launch.
Automated engine threads require the original conversation.

Check the whole response at each step of ACP configuration. Changing
models can change the available effort levels and reset Plan. A model or
effort response showing Code while Plan is selected triggers a separate
mode request. A later reply that changes a previously confirmed model or
the requested effort stops the send with `configuration_changed`. Retry
starts a new process. On Antigravity, explicit effort options for the
current model take precedence over levels inferred from model suffixes.

Codex uses the last command-line `developer_instructions` setting. When
Otto adds workspace instructions to a custom launcher it carries forward
the effective custom text, followed by the workspace block. Both the
terminal and structured launch get the combined setting. Codex uses its
built-in planning instructions during Plan. Leaving Plan restores the
launch instructions. Otto reads these overrides from the argument list
without opening custom scripts or user configuration files.

The launch templates live in `crates/otto-sessions/src/providers.rs`.
Structured adapters, the shared resume policy and the fixture-backed tests
live in `crates/otto-agent-protocol/{src,tests}`.

`ui/e2e/desktop-threads-provider-input.spec.ts` opens a terminal and a
structured conversation in the same disposable checkout for every row.
It checks the text the fixture received after PTY paste and Enter or
protocol dispatch, the model, reasoning flags, workspace marker, structured
approval settings and delegation instructions. The checks exercise Codex `minimal`
and Pi `none` (sent as `off`), including a Pi refusal before the first
successful message. A pending input leaves recovery history available
until dispatch. The fixture saves only match results. The adjacent
`desktop-threads-workspace-text.spec.ts` covers opt-in Gemini and Muse
sharing across commands, follow-ups, fresh starts and revocation.

### Claude (SDK control protocol; `claude.rs`)

1. **Spawn and initialize.** Spawn with the argv above. Send
   `{type:"control_request", request_id, request:{subtype:"initialize"}}`
   (the SDK's `Query.initialize`). The prompt is queued until the
   `control_response` arrives. `system/init` reports the session id and
   model (`ClaudeAdapterV2.ts:3000`).
2. **Prompt.** Send `{type:"user", message:{role:"user", content:[{type:"text"}]},
   parent_tool_use_id:null}` (the SDK's `send`).
3. **Stream.** The CLI emits `stream_event`s. Text and thinking deltas grow
   one item per content block. The full `assistant` frame adds the
   `tool_use` blocks (text that was already streamed is not re-emitted), and
   the `user` frame's `tool_result` settles the tool. A call the CLI marks
   `tool_result_meta[].non_execution_kind: "interrupted"` (a new message or
   Stop cut it short) settles `interrupted`, shown as stopped, not failed;
   `"cancelled"` settles `cancelled` (T3 Code #34183).
4. **Permission round-trip.** The CLI sends
   `control_request {subtype:"can_use_tool", tool_name, input,
   permission_suggestions, tool_use_id}`, which becomes a pending runtime
   request plus an `approval_request` item. The answer is a
   `control_response {subtype:"success", response: PermissionResult}`,
   built by `permissionResultFromDecision` (`ClaudeAdapterV2.ts:3502-3545`):

   | Decision | Answer |
   |---|---|
   | accept | `allow` + the original input |
   | accept for session | `allow` + `updatedPermissions`: the suggestions re-targeted to `session`, else an `addRules` allow rule for the tool |
   | decline | `deny` |
   | cancel | `deny` + `interrupt:true` |

   Otto drops `setMode` suggestions, because a session-wide mode switch is a
   wider grant than the one tool approved. T3 Code drops them under a
   managed ceiling. A `control_cancel_request` (the CLI withdrew the
   question) closes the request `cancelled`.
5. **Interrupt.** Every open question is answered `cancel`, then
   `control_request {subtype:"interrupt"}` is sent (T3 Code:
   `queryRuntime.interrupt()`, `:1298-1300`). A Stop that lands while a
   prompt is still starting (its agent spawning or resuming) is kept and
   stops that turn as soon as it runs (T3 Code #34912).
6. **Turn end.** The `result` message, mapped by `terminalStatusFromResult`
   (`:3708-3738`):

   | `result` | Turn status |
   |---|---|
   | `terminal_reason` `aborted_*` | interrupted |
   | `success` without `is_error` | completed |
   | errors mentioning interrupt / cancel | interrupted / cancelled |
   | anything else | failed |

   Usage: input is `input` + cache read + cache creation, and output is
   `output` tokens. A turn that ends interrupted or cancelled settles the
   text still streaming as `interrupted`, not completed; on an
   `aborted_streaming` result the reply shown last is re-marked too
   (T3 Code #34597).

   Context meter: the last root message's `usage` (input + cache + output,
   not the turn's sum) against `result.modelUsage[<that message's
   model>].contextWindow`, the window this Claude process enforces
   (settings such as `CLAUDE_CODE_DISABLE_1M_CONTEXT` shrink it). Another
   model's entry never stands in (T3 Code #31370, open upstream).
7. **Tool → item.** `CLAUDE_KNOWN_TOOL_CLASSIFICATIONS` (`:2819-2860`):

   | Claude tool | Item type |
   |---|---|
   | Bash | `command_execution` |
   | Edit, MultiEdit, Write, NotebookEdit | `file_change` |
   | WebFetch, WebSearch | `web_search` |
   | anything else | `dynamic_tool` |
   | a root `TodoWrite` | the plan (`:9313`) |

   An `Agent` / `Task` call is a **`subagent` item** (a card) instead of a
   `dynamic_tool`. The subagent's own frames (`parent_tool_use_id` = that
   call) become items with `parent_item_id` = the card, in the card's turn:
   text from its complete `assistant` frames (its partial stream events would
   interleave with the root's, so they are skipped) and tool calls settled by
   its `user` tool results. Its permission questions reach a person and point
   at its own tool. T3 Code builds a separate subagent tree; Otto keeps one
   flat item list with parent links (`claude_tasks.rs`).

8. **Background work and the agent's own turns** (`claude_tasks.rs`, frames
   of Claude Code 2.1.318). `system` frames `task_started {task_id,
   tool_use_id, description, task_type, is_backgrounded}`, `task_progress`,
   `task_updated {patch: {status, is_backgrounded}}` and `task_notification
   {task_id, status, summary}` track the CLI's tasks; older CLIs are covered
   by the launch tool results ("Command running in background with ID: …",
   "Async agent launched … agentId: …"). A task counts as **background** when
   the CLI says so or its tool call asked for `run_in_background`; those are
   the provider session's `background_tasks` until they finish, then a
   `system_notice` ("Background command finished: …"). A background
   subagent's card stays `running` past its turn until its task ends.

   When a background task finishes after the turn, the CLI feeds its
   notification to the model and runs a turn **on its own**. Root output
   that arrives with no prompt of ours running opens an **agent turn**
   (`DriverEvent::TurnStarted` → `provider_turn.origin: "agent"`, no user
   message); its `result` ends it. It runs like any turn: the thread is
   working, Stop interrupts it, and a message sent meanwhile is queued, never
   interleaved. A session is busy while a turn runs **or** background work is
   pending (`latest_reply` / `PeerReply.busy`, `background_tasks`).

9. **Steering.** A message with `delivery: "steer"` is written to the CLI's
   stdin while the turn runs; the CLI hands it to the model at its next step
   (the SDK's streaming input). It is a `user_message` of the running turn.
   A model or effort picked with it switches first (`set_model` /
   `apply_flag_settings`), so the rest of the turn uses it (T3 Code #34564);
   the session's stored model follows on the next prompt.
   Codex steers with `turn/steer`, pi with its RPC `steer`, and Grok with
   `_x.ai/interject` (`{sessionId, text, content?: [image blocks]}`; the
   running tool finishes and the model reads the message at its next step;
   only a `{status: "queued"}` answer is a delivery, anything else shows as
   a failed row — T3 Code #37335). Antigravity accepts another
   `session/prompt` in the current turn. Both ACP adapters wait for a new
   turn for pending approvals or input, or a change to effort or Plan mode. The driver
   advertises `capabilities.steer`. Without it, or while stopping, Otto
   queues the message for the next turn.
10. **Resume.** A resumed CLI (`--resume`) gets
   `MCP_CONNECTION_NONBLOCKING=0` unless the daemon's environment sets it:
   Claude Code then connects its MCP servers before the first request
   instead of telling the agent they all disconnected (T3 Code #34822).
   If Claude reports a different session ID, Otto stops the process and
   retains the saved ID. Claude can report this after accepting the first
   message, so check delivery before sending it again.
11. **Escaped jobs.** Claude Code starts some jobs in a process group of
   their own, which the group kill misses. While the session is busy its
   process tree is recorded once a second (`ps`); when the process is
   gone, each recorded job still running (same pid and start time) is
   killed (`runtime/descendants.rs`, T3 Code #34505).

### Codex (`codex app-server`; `codex.rs`)

The framing is newline-delimited JSON-RPC **without** a `"jsonrpc"` member:
`{id, method, params}` (`packages/effect-codex-app-server/src/protocol.ts:106-110`,
`:517-537`).

1. **Initialize.** `initialize {clientInfo, capabilities:{experimentalApi:true,
   optOutNotificationMethods:["turn/diff/updated"]}}`, then the
   `initialized` notification (`CodexAdapterV2.ts:1763-1801`, `:233-237`).
2. **Thread.** Send `thread/start {cwd, model?, approvalPolicy, sandbox}`.
   With a known thread, send
   `thread/resume {threadId, excludeTurns:true, …}` instead (`:7061-7108`).
   A busy writer or unavailable account leaves this thread intact.
   A confirmed missing rollout follows the recovery rules below.
3. **Prompt.** `turn/start {threadId, input:[{type:"text", text}],
   approvalPolicy, sandboxPolicy}` (`buildCodexTurnStartParams`, `:744-818`).
4. **Runtime mode.** T3 Code's approval-required mode is
   `approvalPolicy:"untrusted"` + `sandboxPolicy:{type:"readOnly"}`
   (`:703-742`). When Otto's Seatbelt confines the process, the inner
   sandbox becomes `{type:"externalSandbox"}`, with thread-level
   `danger-full-access` inside the outer jail. A nested Seatbelt fails, and
   PTY codex drops its own sandbox under Otto's in the same way
   (`otto-sessions` `interaction_mode_apply`). Approvals still go to a
   person.
5. **Stream** (`:4364-4955`).

   | Codex notification | Result |
   |---|---|
   | `item/started`, `item/completed` | Upsert one item per Codex item: `agentMessage`, `reasoning`, `commandExecution`, `fileChange`, `mcpToolCall` / `dynamicToolCall`, `webSearch`, `contextCompaction` |
   | `item/agentMessage/delta`, `item/reasoning/summaryTextDelta`, `item/reasoning/textDelta` | Grow the text |
   | `item/commandExecution/outputDelta` | `command_output.delta` |
   | `turn/plan/updated` | The plan |
   | `thread/tokenUsage/updated` | Usage (`last` → turn, `total` + `modelContextWindow` → context) |
   | `mcpServer/startupStatus/updated` `failed` | A `system_notice` "MCP server <name> failed to start" with Codex's error, once, in the running turn or the next one (T3 Code #34771) |
   | `error` with `willRetry:false` | Kept as the failure |
   | `turn/completed` | `completed`, `interrupted` or `failed` (`mapCodexTurnStatus`, `:359-372`) |

   Item status follows `codexItemStatus` (`:392-414`): `inProgress` →
   running, `declined` → cancelled.

   Effort rides `turn/start`, so changing it never resumes the loaded thread
   (T3 Code #32915), and Otto never sends a reasoning `summary`, so Codex
   uses the user's own `model_reasoning_summary` (T3 Code #35089).
6. **Approvals** (`:5277-5640`).

   | Codex request | Kind | Answer |
   |---|---|---|
   | `item/commandExecution/requestApproval` | command | `{decision: accept \| acceptForSession \| decline \| cancel}` |
   | `item/fileChange/requestApproval` | file-change | same as above |
   | `item/permissions/requestApproval` | permission | the requested profile with scope `turn` / `session`, or an empty profile (`:609-621`) |

   `serverRequest/resolved` closes a request that Codex settled itself.
   `item/tool/requestUserInput` produces a typed question request (see §3).
   Its answers preserve native question IDs and arrays of selected values;
   skip returns an empty native answer map. Other unsupported server requests,
   including Codex elicitations, client-executed dynamic tool calls and auth
   refresh, get JSON-RPC `-32601`. Completed MCP/dynamic tool result items are
   displayed independently of that unsupported server-call mechanism.
   The v1 `execCommandApproval` / `applyPatchApproval` (`:576-590`) belong
   to the conversation API that Otto does not use.
7. **Interrupt.** Open requests are answered `cancel`. Then Otto
   sends `turn/interrupt {threadId, turnId}` (`:7567`); if the Codex turn id
   is not known yet, it is sent once `turn/start` answers.

### ACP: Gemini and Grok (`acp.rs`)

T3 Code's ACP runtime is `packages/provider-acp/src/server/AcpSessionRuntime.ts`
plus `adapter.ts`.

1. **Initialize.** Otto advertises client filesystem and terminal
   capabilities for Grok. Other adapters keep their own tools. T3 Code
   advertises neither for Claude-ACP, Gemini or Grok
   (`AcpSessionRuntime.ts:1789-1803`, `adapter.ts:2297-2306`). T3 Code prefers the ACP
   v2 preview and falls back to v1 (`packages/effect-acp/src/client.ts:679-703`).
   Otto speaks **v1**, which both installed agents answer.
2. **Session.** ACP [session setup](https://agentclientprotocol.com/protocol/v1/session-setup)
   exposes two independent capabilities. With a known ID, use `session/resume`
   if `sessionCapabilities.resume` is present, even without `loadSession`.
   Use `session/load` only if advertised, including as a fallback when the
   preferred resume fails for a reason other than authentication. The driver
   filters replayed history. An unusable
   or mismatched session ID stops a queued prompt before delivery.
3. **Auth.** Authentication is **lazy**. Only after `session/new`,
   `session/resume` or `session/load` fails
   with `-32000` does Otto send `authenticate {methodId}`, with the
   flavour's preferred advertised method or else the first `agent`-type
   method, and then retry once (`:1065-1078`, `:2164-2208`). Terminal and
   env-var methods are never sent. A second failure is reported, and the
   person signs in with the CLI.
4. **Prompt.** `session/prompt`; the response carries `stopReason`.
   `agent_message_chunk`s with the same `messageId` append to one message,
   also when a thought or another message came in between: it keeps its
   streamed text and its place (T3 Code #33604). An opencode model written
   as a config option that failed for any reason but a refusal (`-32602`)
   is written again before the next prompt (T3 Code #34782).

   | `stopReason` | Turn status |
   |---|---|
   | `cancelled` | interrupted |
   | `end_turn` | completed |
   | `max_tokens`, `max_turn_requests`, `refusal` | failed, with a `provider_error` failure whose `code` (and the turn's `reason`) is the stop reason and whose message says why; a refusal also says the agent won't remember the message (T3 Code #28797) |

   T3 Code: `adapter.ts:8181-8230`.
5. **Permission round-trip** (`adapter.ts:6353-6527`).
   `session/request_permission` becomes a pending request plus an
   `approval_request` item. The answer uses `selectPermissionOptionId`
   (`adapter.ts:1255-1266`):

   | Decision | ACP option kind |
   |---|---|
   | accept | `allow_once` |
   | accept for session | `allow_always` |
   | decline | `reject_once` |
   | decline always (offered only when the agent offers it) | `reject_always`, else `reject_once` |
   | cancel, or no matching option | `{outcome:"cancelled"}` |

   The answer is never a wider grant than asked for.
6. **Interrupt.** Every open permission is answered `cancelled`, then
   `session/cancel` is sent (`AcpSessionRuntime.ts:2366-2405`;
   `adapter.ts:5754-5790`).

### Antigravity (`agy acp`; `AcpDriver::agy`)

Probed against agy 1.5.8 by speaking ACP from a script, then end to end
through the driver. It is a plain ACP v1 agent:

1. **Handshake.** `initialize` advertises `loadSession`, image and
   embedded-context prompts, `sessionCapabilities {resume, close, load, list,
   additionalDirectories}`, `_meta.antigravity.systemPrompt.append` and four
   auth methods (`oauth-personal`, …; a signed-in CLI never asks).
   `session/new|load` return `models {availableModels, currentModelId}`,
   `modes {currentModeId: "default", availableModes: default, accept-edits,
   auto, plan}` and `configOptions` (model family, thought level, mode).
2. **Model.** `session/set_model {modelId}` with the full id
   (`gemini-4-argon-high`); `agy acp` has no `--model`. Sent once the
   session is ready, so a switch respawns + loads.
3. **Access.** approval-required / auto-accept-edits are `session/set_mode
   default` / `accept-edits`, sent right after the session opens when it is
   not already in that mode, and live afterwards. Full access is the launch
   flag `--dangerously-skip-permissions` (`auto` still asks before commands
   that leave agy's sandbox), so entering or leaving it respawns and loads.
   An unknown mode is `-32602`.
4. **Context bundle.** agy (PTY, print mode and ACP alike) runs a shell
   command in the alphabetically-first workspace root, whatever the session
   cwd: with `--add-dir=~/.otto/context/agy/<cwd>` (or
   `additionalDirectories`) every command ran inside the bundle. So the
   bundle is no workspace root: otto-context names it in
   `OTTO_AGY_CONTEXT_DIR`, the driver takes that out of the spawn's env
   (`StructuredDriver::adopt_spec`, on a blocking thread) and sends the
   bundle's `AGENTS.md` plus an index of its skills (name, description,
   absolute `SKILL.md`) as `session/new|load`
   `_meta.antigravity.systemPrompt.append`. A PTY agy gets no bundle at all
   (correct cwd over Otto's context; its own `~/.gemini` rules and skills
   still load).
5. **Stream.** `agent_thought_chunk`, `agent_message_chunk`, `tool_call` /
   `tool_call_update` (`kind: execute` with `rawInput.CommandLine`; a denied
   tool ends `failed` with empty content), `plan`; also
   `available_commands_update`, `usage_update`, `session_info_update` and an
   echoed `user_message_chunk`, which Otto ignores. `session/load` replays
   the history (dropped). The prompt response carries a draft `usage`
   (`inputTokens` excludes `cachedReadTokens`), reported as the turn's usage.
6. **Interrupt.** `session/cancel` → the prompt answers `stopReason:
   cancelled` at once; the process stays up.

### opencode (`opencode acp`) and pi (`pi --mode rpc`)

Verified live on 2026-11-05 against **opencode 1.19.5** (npm `opencode-ai`; re-verified on 2.3.0 and **2.4.1**, see "Live 2026-11-24")
and **pi 1.5.0** (npm `@earendil-works/pi-coding-agent`), by speaking each
protocol from a script.

**opencode** runs through the ACP driver (`AcpDriver::opencode`):

- `initialize` reports `loadSession: true`, stdio + HTTP MCP and image /
  embedded-context prompts. `session/new {cwd, mcpServers}` returns the
  `ses_…` id and one config option, `model`. `session/set_config_option
  {configId: "model", value: "provider/model"}` selects the model. There is
  no model flag and no modes.
- A stdio `mcpServers` entry with its `env` reached the server: a probe tool
  returned its env secret to the model.
- `session/load` with the earlier id remembered the earlier turn. The replayed
  history is dropped.
- **opencode 2.3.0** (re-verified live 2026-11-23, see
  [ACP capabilities](./acp-capabilities.md)): `OPENCODE_PERMISSION` is gone
  (2.3.0 ignores it and ran a shell command unasked), so the access mode is
  now a `permission` object in `OPENCODE_CONFIG_CONTENT` (inline config,
  merged over the user's), which restores `session/request_permission`.
  2.3.0 also advertises `effort` and `mode` (`build` / `plan`) config
  options: Otto offers effort and plan mode through `session/set_config_option`.
  The binary lives in `~/.opencode/bin`, which ottod now adds to its PATH.
- The access mode (1.19.5: `OPENCODE_PERMISSION`; 2.x: `{"permission": …}`
  in `OPENCODE_CONFIG_CONTENT`) is this JSON object, merged over the user's
  config:

  | Mode | permission object |
  |---|---|
  | full access | `{"*":"allow"}` |
  | auto-accept edits | `{"*":"ask", "read"/"glob"/"grep"/"list"/"edit": "allow"}` |
  | approval required | the same without `edit` |

  A bare string such as `"allow"` makes `session/new` fail with "OpenCode
  service failure (directory)". Without the env, opencode allows everything,
  so every mode sets it. In approval-required mode the bash call arrived as
  `session/request_permission` with the options `once` / `always` /
  `reject`.
- A non-JSON line can appear on stdout (`[auto-update-checker] …`). The
  driver skips it.
- Free models (`opencode/big-pickle`, `…-free`) work without a login.

**pi** runs through its own RPC mode (`PiDriver`):

- `get_state` reports `data.sessionId` (a UUID) and `data.model`. A prompt
  answers `{disposition: "started"}`. Events then follow:
  `message_update.assistantMessageEvent` (`text_delta`, `toolcall_*`),
  `tool_execution_start|end {toolCallId, toolName, args, result.content,
  isError}`, `agent_end {messages, willRetry}`, then `agent_settled
  {aborted}`.
- A turn ends at `agent_settled` once the process has sent one. pi 0.x has
  no `agent_settled`, so there the turn ends at a `willRetry: false`
  `agent_end`. For a new process the first non-retrying end releases
  the turn immediately. Its matching settlement cannot close a subsequent
  prompt, even if the queue drains or the daemon reattaches between events.
- A provider failure is not a refused prompt. The prompt is `started`, and
  the run ends with the last assistant message's `stopReason: "error"` +
  `errorMessage`. Seen live: an expired openai-codex OAuth refresh and the
  OpenCode Zen free-tier 429.
- Resume is `--session <id>`.
- Thinking is `set_thinking_level` (`off` … `xhigh`, `max` in 1.x).
- No approvals: the access mode is the tool set. Restricted modes add
  `--tools … --exclude-tools mcp__*`, because MCP tools can write and pi
  cannot ask first.

**pi MCP.** pi 1.x reads `~/.pi/agent/mcp.json` and, in trusted projects
only, `.pi/mcp.json`. Otto edits neither. For each spawn it writes a private
extension, `<tmp>/otto-mcp/<session>.pi-mcp.js` (mode 0600), and passes
`-e <file>`. The extension calls `pi.registerMcpServer(name, config)` for:

- `otto`;
- `otto-browser`, when the session opts in;
- the workspace's enabled user servers.

These registrations last only for that session. Details:

- **Exposure.** Each server is `deferred`, so pi's `tool_search` loads its
  tools on demand.
- **Credentials.** `otto` and `otto-browser` carry no env. pi starts stdio
  servers with its own environment, which holds the session's Otto
  credential.
- **User env.** User-server env values are escaped for pi's interpolation
  (`$` → `$$`, `!` → `$!`).
- **Names.** Names pi refuses, or duplicates once `-` and `_` count as the
  same, are listed in `mcp_skipped`.
- **Cleanup.** The file is removed with the session's credentials.

Terminal pi sessions get the same `-e` file.

Verified live with real pi 1.5.0 and a scripted OpenAI-compatible model:

- `tool_search` loaded `mcp__otto__otto_list_workspaces` from the real
  `ottod mcp-tools`. The call returned the workspaces using the
  credential inherited from the environment.
- A probe server received its escaped env (`s3cr$$et$!x` → `s3cr$et!x`).
- The pi TUI started with `--session-id … -e …` and connected the server.

The model had to be scripted because neither of pi's own providers had a
working login on the test machine.

**Terminal sessions** (`crates/otto-sessions/src/providers.rs`):

- **pi:** `pi --session-id <otto sid> [--model p/m] [--thinking level]`. pi
  1.x creates the cwd's session with that id, or reopens it, so the same
  argv starts and resumes it. pi 0.x has no `--session-id`.
- **opencode:** `opencode [--auto] [--model p/m]`. `-s <id>` only opens an
  existing session (an unknown id is "Session not found"), and opencode mints
  its own ids. `-c` would resume the cwd's most recent session and cross-wire
  sessions that share a folder. So terminal opencode sessions are **not
  resumable** and start fresh on every respawn. The ACP path resumes
  exactly.
- **Models:** `opencode models` lists one `provider/model` per line. It takes
  about 2 s warm, so its probe gets 10 s. `pi --offline --list-models` prints
  a `provider model context …` table, read as `provider/model` ids.

### Muse Code (`muse acp`; `AcpDriver::muse`)

Built against **Muse Code 1.4.20** (`curl -fsSL https://dev.meta.ai/install.sh
| bash`: `~/.local/bin/muse` is a bash launcher that keeps the versioned
binary beside it up to date). T3 Code drives Muse over its own session
protocol (`muse serve`, `packages/provider-muse`); Otto uses the ACP server
Muse ships (`muse acp`, ACP v1) through the shared ACP driver instead of a
second protocol stack. What it advertises (verified live):

- `initialize`: `loadSession`, `promptCapabilities {image, embeddedContext}`
  (images and PDFs), MCP over stdio and HTTP, one auth method `muse-login`
  ("Sign in with a device code shown in your browser").
- `session/new|load`: the modes `allowAll`, `promptUnmatched`, `onRequest`
  (default), `denyUnmatched` — approval policies, no plan mode — and, from
  Muse's model catalog once signed in, a `thought_level` config option.
  `session/load` replays the history and continues the session.
- Updates: `session_info_update.title` (a generated name), `usage_update`
  (context used / size), the usual message, thought and tool updates,
  `available_commands_update` (its skills plus `/compact`).

How Otto launches it: `muse acp --trust-workspace [--model <id>]
[--disable-sandbox]` with `MUSE_NO_AUTO_UPDATE=1`.

- **Access mode** is a live `session/set_mode`: approval-required
  `promptUnmatched`, auto-accept-edits `onRequest` (Muse's default: asks only
  when an action needs it), full access `allowAll`.
- **Model** is `--model` (a change respawns and loads the session); the list
  comes from `muse serve`'s `model/list` (below). **Effort** is the
  `thought_level` option, sent by the tier name Muse lists (`minimal` …
  `max`, `ultra` behind its experiment); the picker orders them low to high.
- **Sandbox:** Muse's own OS sandbox is turned off (`--disable-sandbox`, in a
  thread and a terminal session alike) only when Otto's Seatbelt confines the
  process (macOS refuses a nested sandbox); otherwise it stays on. `--trust-workspace` loads the folder's skills and rules, as every other
  CLI's pre-trusted cwd does.
- **Seatbelt home rules** (`otto-sandbox`, terminal and thread alike; the
  per-provider table is `otto_sandbox::providers::PROVIDERS`): Muse may
  write its session logs, index and runtime sockets
  (`$XDG_DATA_HOME/muse/{sessions,session-server,runtime,local-tracing}` and
  that folder's top-level files). Its config home `$XDG_CONFIG_HOME/muse` is
  deny-by-default: only `auth.json` (a login's token refresh, plus the temp
  siblings of its atomic rewrite) is writable — never `settings.json`,
  `AGENTS.md`, `skills/`, `plugins/`, `hooks/`, `rules/`, or
  `$XDG_DATA_HOME/muse/{plugins,skills}` (code every later session loads).
  The `$XDG_*` homes come from the daemon's environment (default
  `~/.config` / `~/.local/share`, as the Skills Lab reads them); the denies
  cover both the moved and the default home. A read-only session also can't
  write the project's `.muse/` (unverified as Muse's project folder).
  Verified before the narrowing: `muse acp` runs a turn under the generated
  agent profile; the `auth.json`-only config home is not re-verified.
- **Updates:** `MUSE_NO_AUTO_UPDATE=1` keeps the launcher from checking for a
  new binary on every spawn (T3 Code does the same). Otto's update pass runs
  the launcher's synchronous refresh: `MUSE_NO_AUTO_UPDATE=0 MUSE_SYNC_UPDATE=1
  MUSE_UPDATE_INTERVAL_SECONDS=0 muse --version`. The "installed binary is
  missing; rerun the installer" error comes from the launcher when it cannot
  read `.muse-version` beside itself; Otto's Seatbelt leaves reads open, and
  with auto-update off the launcher writes nothing.
- **Sign-in:** a signed-out Muse refuses `session/new` with "log in to Muse
  before opening a session". Otto never calls `authenticate` for it
  (`AcpFlavor::no_authenticate`): `muse-login` would open a browser from the
  daemon. The thread shows Muse's message; run `muse login` (or set
  `META_API_KEY`) and retry.
- **Models:** `muse serve --disable-shell --disable-write --no-session-log`
  answers `initialize` → `initialized` → `model/list` on stdin, signed in or
  not: `modelId`, `displayLabel`, `variants` (effort tiers) and
  `defaultReasoningEffort`. `muse-spark-1.3` shows as "Muse Spark 1.3".
- **Terminal sessions:** `muse --trust-workspace [--yolo] [--model id]`.
  Muse mints its own session ids and `muse resume --last` would cross-wire
  sessions that share a folder, so terminal Muse starts fresh on every
  respawn, like opencode; the ACP path resumes exactly. A restart Otto makes
  for a settings change (model, folders, MCP tools) therefore asks first
  (`/meta.provider_resumable`), the nightly CLI update leaves the session on
  the old binary, and the effort control is hidden (no terminal effort flag;
  `/meta.provider_terminal_effort`). Otto's MCP tools reach a terminal Muse
  session only if Muse reads the workspace `.mcp.json` (unverified); a thread
  gets them through ACP `mcpServers`.
- **Not delivered:** Otto's context bundle (no system-prompt flag or setting —
  Muse reads the tree's and the user's own rules, `~/.claude/skills` and
  `~/.codex/skills` included), so a persona-carrying run refuses Muse as it
  does Gemini.
- **Live check:** `cargo test -p otto-agent-protocol --test runtime muse_live
  -- --ignored` runs the installed `muse acp` (its offline `echo` provider,
  no login) through the runtime and this flavor: a prompt round-trip and an
  image prompt.

### Access modes

The session's `access_mode` is T3 Code's `RuntimeMode` without `auto`:
`approval-required`, `auto-accept-edits`, `full-access`. The creation default
follows Settings › Providers: full access while skip-permission prompts is
enabled, approval-required otherwise. Each driver passes it the way T3 Code does (table in `docs/contracts/api.md`
"Structured agent runtime"): Claude's `--permission-mode` (`default` /
`acceptEdits` / `bypassPermissions` + `--allow-dangerously-skip-permissions`,
`ClaudeAdapterV2.ts:2573-2681`), switched live with the control protocol's
`set_permission_mode`; Codex's per-turn `approvalPolicy` + `sandboxPolicy`
(`codexRuntimeModeTurnDefaults`, `CodexAdapterV2.ts:703-742`, the sandbox
kept `externalSandbox` under Otto's Seatbelt); Grok's argv
(`grokAcpSpawnArgs`, `acpSupport.ts:47-58`; no accept-edits variant, so that
mode asks); Gemini's `--approval-mode` and live `session/set_mode` when
advertised; agy's `session/set_mode` plus its launch-only full access; Muse's
`session/set_mode` approval policies. A driver that cannot switch
live (`StructuredDriver::switches_access_live`) is respawned in the new mode
and resumes its thread, as for a model switch. Otto does NOT port T3 Code's
client-side auto-answering (`clientPolicy.ts:143-200`): whatever the CLI
still asks reaches a person. Otto's Seatbelt, folder trust and prompt guard
apply in every mode.

### Live 2026-11-24: opencode 2.4.1 and pi 1.6.0

Updated on the test machine: `opencode upgrade` (2.3.0 → 2.4.1), and pi
from `@mariozechner/pi-coding-agent@0.65.0` to
`@earendil-works/pi-coding-agent@1.6.0` (`npm rm -g` the old package, which
owned the `pi` bin, then `npm i -g`). Runs through an isolated daemon (own
data dir and port) with a real Codex beside them; gemini CLI and Grok are out
of scope for live checks (account: the owner's gemini login is not relevant;
no Grok subscription).

| | opencode 2.4.1 | pi 1.6.0 |
|---|---|---|
| A thread starts and answers | yes (live) | starts (`get_state`, commands, live); **no answer: pi has no signed-in provider** (empty `auth.json`, no API key) — the thread now says "pi has no signed-in provider · run `pi` and /login" (unit; the raw pi message was seen live) |
| Otto MCP tools reach it | yes: `otto_broadcast_message` through its code-mode `execute` (live) | the `otto` server is registered by Otto's `-e` extension (`mcp_servers.updated: otto added`, live); no call without a model |
| A governed call approved in the thread | yes: the `mcp_approvals` card for `otto.broadcast_message` raised by the thread, approved, the waiting call ran (live) | – (login) |
| Supervised asks first | yes: command and the MCP `execute` each asked (live, `acp_live`) | pi has no approval round-trip; Supervised is the read-only tool set (code) |
| Subagent of a Codex parent | yes: Codex opened it with `otto_thread_open`, it answered, the reply woke Codex (live) | – (login) |
| Parent delegating to Codex | yes: it opened a Codex child (`child_of … by: agent`), which answered (live) | – (login) |
| Provider switch Codex → it → Codex | yes: the handoff carried the word to it and back (live) | – (login) |
| Context meter / usage | `usage_update`: 40 918 of 1 048 576 tokens, cost 0 (free model) (live) | context window from `get_state` (0 with no model) |
| Elicitation | none sent in these runs | – |
| Cancel, reopen (`session/resume`) | yes (live, `acp_live`) | – |
| Sign-in failure | "opencode has no signed-in provider for <model> · pick a model from a provider you are signed in to" (unit; not reproduced live: opencode lists only its configured providers' models, all signed in here) | see above |

### ACP per provider (re-verified live 2026-11-23)

Installed versions and what each advertised: [ACP capabilities](./acp-capabilities.md).
"live" = an `acp_live` test or a recorded wire run on the installed CLI;
"fake" = `otto-fake-agent`; "unit" = a driver test on recorded wire lines.

| Feature | gemini 0.43 — account (owner: not relevant) | agy 1.5.15 | grok 1.0.92 — account (owner: no subscription) | opencode 2.3.0 → 2.4.1 | muse 1.4.25 |
|---|---|---|---|---|---|
| Starts a session | **no**: the CLI refuses personal accounts ("no longer supported… migrate to Antigravity"); the thread shows that message (live) | yes (live) | yes (live) | yes (live) | yes (live) |
| Otto MCP tools (`mcpServers` stdio) | – | yes (live) | yes under full access (live) | yes (live) | yes (live) |
| Supervised asks first | – | yes (live) | **no**: grok denies unapproved tools without a request ("denied by prompt policy"); a notice says so and suggests Full access (live + unit) | yes, through `OPENCODE_CONFIG_CONTENT` (live) | only for actions Muse's own rules don't cover; a workspace shell write ran unasked (live) |
| Auto-accept edits | `--approval-mode auto_edit` | `accept-edits` mode | `--permission-mode acceptEdits` (code; not run live) | permission object | `onRequest` |
| Plan mode | only if advertised (none: no session) | yes (live) | no ACP plan mode | yes, `mode` option (unit; advertised live) | none |
| Model / effort | flag / none | live / `thought_level` | flag / `reasoning_effort` | live / `effort` | live / none offered |
| Agent switches mode/model itself | chips follow (fake + unit) | same | – (no modes) | same (model option) | same; muse sends `current_mode_update` (live) |
| Slash commands reach the thread | – | 81 (live) | 235 (live) | 4 (live) | 84 (live) |
| A typed `/command` runs | – | **no**: `/compact` went to the model as text (live) | not run | not run | not run |
| Stop | – | yes (live) | yes (live) | yes (live) | yes (live) |
| Reopen keeps the session | – | `session/resume` (live) | `session/resume` (live) | `session/resume` (live) | yes once prompted; an un-prompted session is "not found" and starts fresh with a notice (live) |
| Notices, compaction, image / link answers | shown when sent (unit); no live agent sent any | | | | |
| `fs/*`, `terminal/*` served by Otto | off | off (agent keeps its own tools) | **on**: reads, writes and commands go through Otto; the command's output streams into its row (live) | off (own tools) | off (own tools) |
| Steer a running turn | – | yes (replacement `session/prompt`, fake + unit) | yes (`_x.ai/interject`) | no | no |

`fs/*` and `terminal/*` are served per flavour (`AcpFlavor::client_fs` /
`client_terminal`), on for **grok** only: a live turn per agent showed grok
is the one that uses them (`fs/read_text_file`, `terminal/create` →
`wait_for_exit` → `output` → `release`); agy, opencode and muse keep their
own tools whatever is advertised. What Otto does
(`acp_client.rs`, `runtime/client_calls.rs`):

- Files stay inside the thread's folder (canonical paths: no `..` or symlink
  escape); reads up to 8 MB.
- A write becomes a file-change row with its diff. Under approval-required it
  waits for the person (a File change approval); a refusal answers the agent
  with an error.
- A command runs under the agent's own sandbox profile (the `sandbox-exec -p`
  wrapper of its prepared spec) and env, asks first under approval-required,
  and streams its output into the running command row as it arrives (grok
  never embeds `terminal` content, so the open `execute` call whose command
  it runs gets it). Output is kept up to the agent's `outputByteLimit`
  (default 1 MB); at most 16 terminals per thread; all are killed when the
  thread closes.
- Live (grok 1.0.92, full access): the command's output streamed through
  Otto and a requested file landed in the folder.

Decision: control-plane MCP servers keep reaching ACP agents only through
Otto's governed `otto` bridge (approvals, audit, per-workspace enablement),
never as direct `http` entries in `mcpServers`, even where the agent
advertises http.

url-mode `elicitation/create` is one question naming the URL; choosing
"Open in the browser" answers `accept` and opens the page (unit; no
installed agent sent one).

## 3. The normalized event model

T3 Code's adapters emit `ProviderAdapterV2Event`
(`packages/provider-core/src/server/ProviderAdapter.ts:84-182`). These are
**entity upserts**, not deltas: an item is re-sent whole, with its
accumulated text and a `streaming` flag. The ingestor sequences and persists
them as domain events (`apps/server/src/orchestration-v2/ProviderEventIngestor.ts:464-640`).

`otto_core::agent_runtime` is that model. Event `type` tags are T3 Code's;
fields are snake_case (Otto's wire convention):

| T3 Code event | Otto payload |
|---|---|
| `provider_session.updated` | `provider_session {status: starting\|ready\|running\|waiting\|stopped\|error, cwd, model, updated_at, last_error}` (`orchestrationV2.ts:950`) |
| `provider_thread.updated` | `provider_thread {native_thread_id, context_usage?, updated_at}` (`:1074-1083`) |
| `provider_turn.updated` | `provider_turn {id, ordinal, status: pending\|running\|completed\|interrupted\|failed\|cancelled, started_at, completed_at, turn_token_usage?}` (`:1168-1189`) |
| `turn_item.updated` | `turn_item {id, turn_id, ordinal, status, title, started_at, completed_at, updated_at, error?, type, …}` (`error`: a failed tool's text, ≤ ~2 KB); `type` is one of the item types below (`:1495-1819`) |
| `runtime_request.updated` | `runtime_request {id, turn_id, kind: command\|file_read\|file_change\|mcp_elicitation\|permission\|question, status: pending\|resolved\|expired\|cancelled, response_capability: {type: live\|not_resumable, reason?}, created_at, resolved_at, decision?, cancel_reason?, questions?, question_title?, answers?}` (`:1205-1231`; question fields are Otto additions) |
| `plan.updated` | `plan {id, turn_id, steps[{id, text, status: pending\|running\|completed}], explanation?}` (`:1320-1370`) |
| `command_output.delta` | `{item_id, chunk}`. The only delta, never persisted |
| `turn.terminal` | `{turn_id, status: completed\|interrupted\|cancelled\|failed, failure?, reason?}` |

Turn item types:

| Item type | Fields |
|---|---|
| `user_message` | `text`, `attachments?[{id, kind: image\|file, mime, name?}]` (bytes at `GET /runtime-sessions/{id}/attachments/{attachment_id}`) |
| `assistant_message` | `message_id`, `text`, `streaming` |
| `reasoning` | `text`, `streaming` |
| `todo_list` | |
| `file_change` | `file_name`, `diff_str?`, `old_str?`, `new_str?` |
| `command_execution` | `input`, `output?`, `exit_code?` |
| `dynamic_tool` | `tool_name`, `input`, `output?`, `images?[{mime, data_base64}]` |
| `web_search` | `patterns` |
| `approval_request` | `request_id`, `request_kind`, `prompt?`, `reason?`, `options[{decision, label}]`, `tool_item_id?`, `cancel_reason?` (`agent` / `interrupt` / `closed`) |
| `session_boundary` | `handoff?` (a provider switch: `{from_provider, to_provider, from_model?, to_model?, turns, omitted_turns, images_omitted, text}`); rendered as **New session**, or **Context handoff · A → B**, before the accepted fresh prompt |
| `system_notice` | `message` |
| `error` | `failure` |

Approval decisions (`ProviderApprovalDecision`, `providerPolicy.ts:58-64`)
are `accept | accept_for_session | accept_always | decline | cancel`.

**Envelope.** Each event carries `{session_id, sequence, ts}` flattened
beside the payload.

**Otto additions.** `queue.updated {queued_prompts}` (the session's queued
messages, whole), `provider_session.background_tasks`,
`provider_turn.origin`, the `subagent` item and `parent_item_id`. T3 Code
carries subagents and background work as their own entities
(`subagent.updated`, `background_work.updated`); Otto folds them into the
session and the item list.

**Not ported** (no Otto consumer yet): `app_thread.created`,
`node.updated`, and the item
types for checkpoints, handoffs, forks and file_search. Typed questions live
on `runtime_request.updated` with `kind: "question"`; they do not require a
separate user-input turn item. `message.updated` is also not ported, because the
`assistant_message` item carries the same text.

**Who owns what.** In T3 Code, adapters own their processes and the
orchestration layer sequences, persists, and turns a failed terminal into an
`error` item. Otto splits the work the same way, but its drivers are
**sans-IO** (`StructuredDriver`, `driver.rs`). The runtime owns the child,
so every spawn passes Otto's safety pipeline. It also owns turns (ids,
ordinals, status), item ordinals, sequencing, request resolution and
cancellation, and the process-death terminal. A dead process fails the turn
as `transport_error`, as in T3 Code (`adapter.ts:2245-2277`). A driver
returns `DriverStep {events, writes, signal}`.

**Coalescing.** T3 Code flushes Codex deltas every 50 ms
(`CodexAdapterV2.ts:212`) and coalesces live thread events over a 50 ms
window (`ThreadLiveEventCoalescer.ts:18`). Otto's runtime coalesces every
streaming upsert of an item to one per `RuntimeConfig::stream_coalesce`
(50 ms):

- the first chunk goes out at once;
- the latest held text is flushed when the window ends, or before any other
  event;
- text only grows.

### Provider retries and compactions

Every driver reports a provider retry and a context compaction the same way
(T3 Code #33151, #29208, #24334): as `system_notice` work rows, so the
person sees why a turn is waiting instead of a bare "Working".

| Provider | Retry (one row per turn, `<turn>:provider-retry`, updated in place) | Compaction (one row, `<turn>:compaction`) |
|---|---|---|
| Claude | `system` `api_retry` → "Provider retry 2 of 10 · overloaded" | `system` `status: compacting` → "Compacting context…" (running), `compact_boundary` → "Context compacted" |
| Codex | `error` with `willRetry: true` → "Provider retry · <message>" (a final `error` still fails the turn) | the `contextCompaction` item → "Context compacted" |
| pi | `auto_retry_start` → "Provider retry 1 of 3 · <errorMessage>" | `auto_compaction_start` / `_end` |
| ACP (Gemini, Grok, agy, opencode, Muse) | none reported by the protocol | none reported |

A retry row is not progress: its updates do not reset the 15-minute stall
watchdog, so a provider stuck retrying is still stopped as stalled
(`RETRY_NOTICE_SUFFIX`, `runtime.rs` `emit`).

### Typed provider questions

`runtime_request.updated` with `kind: "question"` carries the full form:
`questions[{id, header, prompt, kind: single|multi|text, required,
allow_free_text, allow_empty?, options[{value, label, description?}]}]` and
optional `question_title`. It remains available in snapshots even when its
tool row or the event replay window is no longer visible. The UI renders
**Needs your answer** separately from permission approvals; settled forms
remain under **Previous questions**.

| Provider path | Supported input and native reply |
|---|---|
| Claude `AskUserQuestion` | Text, single choice and multi-select, with free-text alternatives. The original question text keys `updatedInput.answers`; multi-select values use Claude's comma-separated format. |
| Codex `item/tool/requestUserInput` | Text and single choice, with free-text alternatives. Native question IDs map to `{answers: [...]}` arrays. |
| ACP `elicitation/create` | Session-scoped `mode: "form"` with flat text, string enum/titled single choices, and arrays of string choices. Replies preserve schema property names and values. An optional single choice `<id>` with an optional `<id>__other` text field (OMP's ask dialog) is one question with a free-text alternative; typed text is returned as `<id>__other` (T3 Code #34867). This is the upstream draft extension; not every ACP provider emits it. |

`POST /runtime-sessions/{id}/requests/{request_id}` accepts `{answers: [...]}`
with tagged `single`, `multi` or `text` entries, or `{question_action:
"decline"|"cancel"}`. The UI's **Skip question** uses decline. ACP preserves
the native dismissal action, Claude denies only the question tool, and Codex
returns an empty answer map. Dismissal marks the request cancelled without
approving a tool or sending ordinary chat text.

Required IDs, answer types, duplicate entries and offered values are validated
before consuming the request. Native Claude/Codex required answers must be
nonempty. Unconstrained ACP text and multi-select fields allow empty values,
including when required: the property must be present. Numeric/boolean fields,
nested schemas, extra validation constraints, URL/auth/request-scoped ACP
elicitations and secret questions are refused with an explicit provider
error/denial. No answer is fabricated. The pi driver has no typed question
adapter.

Public request IDs are scoped to the live process generation; replies map back
to the preserved native RPC ID. Pending requests can be answered out of order.
Withdrawn, interrupted or closed requests become cancelled; daemon recovery
expires them as not resumable. An old card cannot answer a replacement
process's request. Question payloads and responses are separate from permission
decisions, so one cannot be used in place of the other.

### MCP in a thread (every provider)

What reaches a thread's agent, and how it is shown (live-checked 2026-11-23
against claude 2.1.330, codex 0.171.0, agy 1.5.15, grok 1.0.92, muse 1.4.23):

- **Delivery.** Claude, Codex and pi get Otto's `otto` server and the
  workspace's native servers through their launcher (`--mcp-config`, `-c`,
  `-e`); ACP agents (Gemini, Antigravity, grok, opencode, Muse) in
  `session/new|load.mcpServers`, plus `otto-browser` when the thread opted
  in. Before an ACP spawn Otto takes its own entries out of that CLI's
  project file (agy `.agents/mcp_config.json`, Gemini `.gemini/settings.json`,
  grok `.grok/config.toml`; for Muse and opencode every managed `.mcp.json`
  entry), so the file can't start a second, tokenless `otto` — Muse refused
  the whole session over the clashing names. pi 0.x has no
  `registerMcpServer`: it gets nothing and says so.
- **Server list** (`mcp_servers.updated`, thread ⋯ → MCP servers): what the
  spawn gave (`added`) and skipped (`unsupported`, with why), refined by
  name from Claude's `system init.mcp_servers` and Codex's
  `mcpServer/startupStatus/updated` (both also list the CLI's own servers).
  ACP agents report no status: their servers stay "Added".
- **Approvals.** An approval-gated Otto or governed tool asks in the thread's
  attention dock; the governed call waits up to 5 min and runs on the answer.
  Supervised Codex asks MCP tool approval itself, as an elicitation with an
  empty form (`_meta.codex_approval_kind: "mcp_tool_call"`): it is an approval
  (Allow · Always allow · Allow for this thread · Deny).
- **Elicitation.** Claude's `elicitation` control request and Codex's
  `mcpServer/elicitation/request` are question cards (answers go back as
  `{action, content}`; URL mode is declined). ACP `elicitation/create` was
  already one. Live: agy answers `cancel` itself and Muse hangs, neither
  forwards a server's elicitation over ACP; grok never forwarded one.
- **Results.** Governed servers' content blocks pass through the bridge
  unchanged (images stay images); resource links, resources and audio read as
  words, never base64; an ACP MCP result given only as `rawOutput` is read.
  Cards are titled "<server> · <tool>" for every provider's spelling.
  Live: agy returns no result content for a successful MCP call (it keeps
  images in its own brain folder), grok 1.0.92 fails the turn
  ("Internal error") on an MCP image result.
- **Changes mid-thread.** The bridge sends `tools/list_changed` after a call
  when the enabled Otto / governed tools changed; a native server turned on or
  off shows "MCP servers changed · Restart agent to apply". Live (Claude
  2.1.330): a tool enabled during a turn was found and called in the same
  turn, after a daemon restart and resume. A provider switch, `/clear` and a
  revive each respawn through the same spawn preparation (fake e2e).
- **Codex persist.** "Allow for this thread" / "Always allow" answer
  `{action: accept, content: {}, _meta: {persist: "session" | "always"}}` —
  the values Codex itself offers in the request's `_meta.persist`, read by
  `parse_mcp_tool_approval_elicitation_response` (codex-rs/core
  `mcp_tool_call.rs`; the generated schema types `_meta` as free JSON).
- **Subagents.** Live: a Claude `Task` subagent and a Codex spawned agent both
  called a workspace MCP server; an Otto child thread gets its own spawn
  preparation (its own `otto` credential and the workspace's servers).

### Tool-result images

`dynamic_tool.images?` contains `{mime, data_base64}` records alongside
`output?`, preserving accompanying text and structured MCP metadata. Claude
(including nested subagent tools), Codex MCP, and ACP/OpenCode image content
use the shared `tool_images.rs` extraction and validation path. OpenCode inline
file attachments can also arrive in ACP `rawOutput`.

Only inline PNG, JPEG, GIF and WebP are retained: valid base64 and matching
raster signatures, at most four images, 1 MiB decoded per image and 2 MiB decoded
total per result. Unsupported, malformed, remote-only or over-limit images
produce a text omission notice. No provider image URL is fetched and no HTML
or SVG is rendered. Old stored tool items without `images` continue to work.
`RuntimeToolImages` rechecks payloads at the rendering boundary, shows
thumbnails in expanded work rows, and opens the shared modal for enlargement,
including keyboard close/focus return and phone layouts. Decoder failures show
an image error without losing the tool text.

### Per-turn model, effort and images

`POST …/prompt` takes `{text, model?, effort?, images?: [{mime,
data_base64}]}`. T3 Code sends its model selection with every turn
(`ClaudeAdapterV2.ts:1224-1260`, `CodexAdapterV2.ts` `turn/start`, ACP
`session/set_model` / `set_config_option`, `AcpSessionRuntime.ts:2698-2715`);
Otto takes the cheapest correct path per provider:

| Provider | Model switch | Effort | Images |
|---|---|---|---|
| Claude | live: `control_request {subtype:"set_model"}` (the SDK's `setModel`) | live: `apply_flag_settings {effortLevel}` | `image` blocks, `source: {type:"base64"}` (`ClaudeAdapterV2.ts:2410-2414`) |
| Codex | `turn/start {model}` (this turn and later ones) | `turn/start {effort}` (up to `persistent` where advertised); a steered message at another effort waits for the next turn (`turn/steer` carries none) | `{type:"image", url:"data:<mime>;base64,…"}` inputs (`CodexAdapterV2.ts:3268-3269`) |
| Gemini, Grok (ACP) | restart with `--model` / `-m`, then `session/resume` / `session/load` | Grok: `reasoning_effort`; Gemini: none | `image` blocks when `promptCapabilities.image` (`adapter.ts:7035`, `:7777`) |
| Antigravity, opencode, Muse (ACP) | live: `session/set_model` / the `model` config option | Antigravity: `thought_level`; opencode: `effort`; Muse: only where the session advertises `thought_level` (1.4.25 does not) | `image` blocks |
| Pi | restart with `--session <id>` | the RPC's thinking level | images |

Pick a model and reasoning level from the composer chip, or type `/model`
or `/effort`. A specific command such as `/effort persistent` changes the
next turn locally. On touch screens, the picker follows the visible area
above the keyboard and browser controls. Escape closes it and returns focus
to the chip. Choose **Default** under Reasoning to clear an effort pin.

Codex combines the runtime's capabilities with the selected login's
catalog. Choose a model before selecting Persistent. The model must
advertise it. An explicit incompatible Codex effort is refused before
the requested change takes effect. Changing models clears an incompatible
inherited level. Other drivers can drop unsupported levels with a notice
when they learn their capabilities during startup.

When a native conversation is confirmed missing or the CLI has no resume
capability, Otto marks the point in the timeline and prepares a bounded handoff
for the same provider and account. A regular message carries that handoff once.
The handoff survives restart. Slash commands remain commands and leave it
waiting. Starting with fresh context cancels it. The handoff follows the same
history and attachment limits as a provider switch.

An explicit model selection sticks across restarts. A provider-reported
default remains unpinned. Claude confirms model, effort and permission
changes before receiving the message. A model refusal fails that message.
A permission or plan refusal stops the process before it can run under
the old policy. Codex confirms the model and effort when it accepts
[`turn/start`](https://developers.openai.com/codex/app-server/).
Pi reads the selected thinking level back from the CLI when available
so the chip reflects any limit the model applied.

ACP drivers use the [session configuration](https://agentclientprotocol.com/protocol/v1/session-config-options)
categories and values the agent actually advertises. This includes grouped
choices and vendor-specific IDs. They check queued input against the
negotiated capabilities, then wait for setting replies in order. A rejected
plan request never runs as a regular edit. A refused effort leaves the
previous level active and appears on the timeline. Codex, Pi and Grok
mark a steered message pending until the provider responds. Claude does
the same while waiting for a switch, then marks the message sent on write.
If the turn ends first, check the timeline before retrying an uncertain
delivery. Otto never resends it automatically.

### Stopping background work

The turn's Stop (`POST …/interrupt`) never stops background work (a
`run_in_background` command, a background subagent, a timer): its answer
says how many tasks still run (`{interrupted, background_tasks}`). A person
stops them with `POST …/tasks/{task_id}/stop` (one) or `POST …/tasks/stop`
(all), owner-or-admin, person only (`runtime/task_stop.rs`,
`http/tasks.rs`):

| Provider | How | Outcome |
|---|---|---|
| Claude | control request `stop_task {task_id}` (the SDK's `stopTask`); the CLI ends the task with `task_updated` / `task_notification` `killed` | `native`; a refusal ("callback not registered") falls back to asking |
| Codex | a spawned agent: `turn/interrupt {threadId, turnId}` on its child thread (shape from codex-cli 0.169.0's app-server schema) | `native`, or `asked` while Codex has not named the child's turn |
| ACP (Gemini, Grok, Antigravity, opencode, Muse), Pi | no per-task protocol call | `asked`: a steered message (queued where the agent cannot steer, or a turn of its own when idle) naming each task, asking the agent to stop it with its own task-stop tool |

The task is marked `stopping` and leaves the list only when the provider
settles it (a `task_settlement` `stopped` notice). Unconfirmed after 30 s
(native) or 180 s (asked) the mark clears and `stop_error` says it still
runs. Otto kills a process (`signal`) only when it knows for certain it is
the task's own; no driver knows a task's pid today, so that outcome is
reserved. On a parent Stop, Codex also interrupts each running child
thread, and a child keeps its card open until its own `turn/completed`.

Close and Delete still stop everything in the thread's process group (and,
for Claude, the descendants that left it). Linked child threads outlive a
closed parent by design.

Live check (same isolated daemon): a 16 px red PNG, then a switch, then a
follow-up. Claude (haiku → `sonnet` + `low`) and Codex (`gpt-6.1-sol` →
`gpt-6-luna` + `low`) both answered "Red", switched (the Claude transcript
and the Codex rollout show the new model on the second and third turns)
and still remembered the image.

## 4. History, replay and restarts

- **T3 Code.** Every domain event is stored with a sequence
  (`OrchestrationV2StoredEvent`, `orchestrationV2.ts:2264-2269`). A client
  subscribes with `afterSequence` and gets the events since. Past 128 events
  or 1 MiB, or for an unknown sequence, it gets a snapshot and then live
  events (`apps/server/src/orchestration-v2/ThreadStream.ts:18-20`, `:91-118`).
- **Otto.** Each session has its own `sequence`, strictly increasing and
  never reused. An in-memory ring holds 4096 events / 8 MiB, and an entity
  projection is persisted in `agent_runtime_entities` (migration 0197):
  the latest JSON per entity, with streaming text written once it settles.
  `GET /runtime-sessions/{id}/events?after_sequence=` returns
  `{kind:"events"}` within the ring and T3 Code's 128 / 1 MiB limits, and
  `{kind:"snapshot"}` otherwise. That is the same contract.
- **Sequence floor.** Each session row keeps `seq_reserved`. Before a child
  is used, 65 536 sequences are durably reserved, and again whenever the
  count reaches the reservation. A restarted daemon resumes above
  `max(last_seq, seq_reserved)`.
- **What is resumed.** The provider's own id is persisted as
  `native_thread_id`:

  | Provider | Resume key | How Otto resumes |
  |---|---|---|
  | Claude | session id | `--resume` |
  | Codex | thread id | `thread/resume` |
  | ACP (Antigravity included) | session id | `session/load` |

  T3 Code persists the same `nativeThreadRef` (`adapter.ts:861-903`,
  `orchestrationV2.ts:145-151`).
- **Daemon restart: the agent keeps running.** With **Settings → Daemon →
  Sessions → "Keep sessions running when the daemon restarts"**
  (`session_persistence`, default on), a structured child runs inside a
  detached **runtime holder** (`ottod runtime-holder`, `crates/otto-agent-protocol/src/holder/`;
  own session via `setsid`, a 0600 socket in `<data dir>/runtime-holders/`)
  instead of as a direct child of `ottod`, for **every provider**:
  - **The holder buffers output.** Every stdout line gets a sequence number
    and stays in a bounded ring (16 MiB) until the daemon acknowledges it.
  - **The daemon checkpoints** into the holder (`runtime/held_proc.rs`): the
    driver's protocol state (`StructuredDriver::snapshot_state` — the
    driver struct serialized whole; MCP servers, whose env carries the
    session credential, are never in it), the running turn, its streaming
    items, the request-id generation and the last acknowledged line —
    throttled to every 250 ms while lines stream, immediately on critical
    transitions and at shutdown.
  - **Shutdown detaches** (`AgentRuntime::shutdown_for_restart`): the child
    and its holder keep running. Closing, deleting, a respawn and the
    child's own exit still end it.
  - **Boot adopts** (`runtime/held_adopt.rs`): the new daemon re-attaches to
    each holder socket, restores a fresh driver from the checkpoint, and
    replays the lines after the acknowledged one — the turn continues and
    completes in the new daemon.
  - **No session reaches a holder.** Seatbelt-confined sessions are denied
    `connect()` to the socket directory and its `/tmp/otto-rth-*` fallback,
    and to the PTY holders' sockets.
- **Without holders** (the setting off, a child with a network profile, a
  socket directory Otto can't keep private — another account owning the
  `/tmp/otto-rth-*` fallback, logged as a warning — or an unadoptable child)
  a structured
  child dies with the daemon. At boot (`AgentRuntime::recover`, from
  `recover_before_serve`):
  - every in-flight turn ends **`interrupted`**, and so do its open items;
  - every pending request becomes `expired` / `not_resumable`;
  - the provider session becomes `stopped`.

  T3 Code's `ProviderRuntimeRecoveryService` does the same, except that it
  marks runs `cancelled` (`:271`, `:369-396`). Otto says `interrupted`
  because the daemon stopped the turn. The next prompt respawns the CLI and
  resumes the provider's own session id. The interrupted turn's partial work
  is whatever the provider itself saved. T3 Code can also auto-continue
  (`RestartContinuation.ts:33-36`); it never keeps the process, Otto does.
  Background work dies with the child: recovery clears `background_tasks`,
  and open background subagent cards settle `interrupted` (also when the
  process exits or the thread closes).
- **The queue survives a restart.** A message sent with `delivery: "queue"`
  (or `"interrupt"`) while a turn runs is stored whole (text, images, files)
  as the projection's `queue` entity. After a restart `recover` sends what is
  queued when a PERSON queued any of it (respawning the CLI, resuming its
  thread). A queue holding only child threads' replies does not respawn the
  agent: they wait for the person's next message or **Revive** (`reopen`),
  then go out in order. One message goes out per turn, oldest first. Before
  sending a queued message, Otto saves a retry guard. A restart during that
  delivery leaves the message marked for review. Check the conversation
  before choosing Retry. Later messages can proceed. A child thread whose turn
  the restart cut off tells its parent: "Codex was interrupted when Otto
  restarted: …" (`stopped` on its card) and, when the parent's agent asked
  it, one queued reply saying so — once, without respawning the parent.
- **Stall watchdog.** Progress resets the inactivity clock. A turn can run
  for hours while it makes progress. After 15 minutes of silence, or 45
  minutes while a tool runs, the runtime interrupts it with
  `turn.terminal reason: "stalled"` and a `system_notice`. An ACP terminal
  command gets the tool allowance even when the provider omits its tool
  card. Polling unchanged output cannot extend the deadline. A silent
  file read cannot suspend it indefinitely. A pending approval or pending
  background work suspends the check (`RuntimeConfig::stall_after` and
  `stall_tool_after`).
- **Revive and delete.** `POST /runtime-sessions/{id}/reopen` clears
  `closed` (in order with the close's own write) and respawns a closed or dormant agent with
  its resume key, without sending a prompt of its own (what waits in its
  queue — a child thread's reply — then goes out). An already-live process is preserved. If the process exits before it is ready, the runtime resumes
  once more unless the exit says the conversation is gone ("No
  conversation found"): a passing failure keeps the provider's conversation
  (T3 Code #34762). A second temporary failure keeps the old key.
  Only confirmed conversation loss or an unsupported resume starts a new
  conversation, with a visible recovery handoff. Engine threads require
  the original session. The old key remains until recovery succeeds. Concurrent reopens and prompts share
  the per-session spawn lock: one process per thread. `DELETE
  /runtime-sessions/{id}` closes the session, then removes its row (entities
  cascade) and attachments.
- **Personal-agent runs** (`personal_agent_threads.rs`) wait until the
  thread is idle — no turn, its own included, no background work — and stays
  idle for 5 s. Only then do they take the report (the report file, else the
  last answer across turns) and close the thread. Background work counts as
  progress, with a 45 min stuck allowance while it is pending. A closed run
  thread can be reopened as a normal conversation (its meta is kept).

### Explicit fresh context (`/clear`)

`/clear` arms the next prompt with `fresh_context: true`; Cancel clears only
that intent. It does not send a prompt, terminate work or create another Otto
thread. `/new` retains its separate-thread behavior. Fresh intent is part of
the saved composer draft.

With an idle conversation, **+ → Start fresh with recent messages…** and
the recovery action on resume or context-limit errors prepare that same
flag. `runtime/recentMessages.ts` takes only completed top-level user and
assistant text from completed, non-agent-origin turns in the loaded window
since the last `session_boundary`. It limits the editable excerpt to 12
messages, 8,000 UTF-16 units per message and 32,000 overall. Any omission
or clipping is disclosed in the dialog. The assembled prompt contains only
the excerpt that the person explicitly kept. Restoring the failed request
and its attachments uses the existing edit path for an empty draft.

The runtime serializes admission with ordinary prompts, queue delivery, close
and reopen. A running turn, background task, queued message or pending request
causes **409**, before the old process is removed. Fresh prompts are never
queued, steered or used to interrupt current work. An otherwise idle closed
thread can reopen straight into a fresh conversation.

On admission, the old process is stopped, the native identity/context projection
is temporarily cleared and a new provider is initialized without a resume key.
Only after initialization and local `driver.prompt` acceptance does the runtime
persist the new identity and emit one `session_boundary` item before the new
user message. Existing history, files, session ID, ownership and workspace stay
intact. Failed initialization or rejected local prompt input restores the old
native identity and closed state when applicable, with no boundary. A later
provider error after acceptance is a failed turn in the newly committed
conversation. The frontend keeps the submitted draft and fresh intent on a
rejected send.

### Continue on another provider

A prompt whose `provider` names another enabled provider with a structured
driver (built-in or a named account) is an explicit fresh context onto that
provider (`runtime/fresh.rs`, after T3 Code's `ProviderSwitchService`
`create_with_handoff`). Under the same admission lock and 409s, the old process
is dropped and the session is moved in memory: `provider`,
`meta.provider_slug`, the prompt's `model` (else the provider default), no
effort, the new provider's baseline capabilities. The normal spawn then
prepares everything provider-specific. `runtime/handoff.rs` builds the block
from the projection (after T3 Code's `handoffBudget.ts`): turns since the last
plain boundary, whole, newest first within 16,000 estimated tokens; per turn the
message, final answer, changed paths, a tool-call count, errors; an open plan
first; images counted, never sent. `start_turn` sends block + message to the
driver and records only the message. `commit_fresh` persists provider, meta,
model and effort (`set_provider`; no schema change) and emits the boundary
with `handoff`; `provider_session.updated` carries `provider` /
`provider_slug`. A failure restores every moved field and the native identity,
and adds no boundary. The UI uses the destination's baseline capabilities
until it receives its own live session. Simultaneous fresh-start and
handoff intents require the person to choose which to keep. Browser tests
use `ui/e2e/fake-pi.mjs` for Pi's RPC transport.

An explicit provider or login switch with history rejects a raw provider
slash command before retiring the old agent. Otherwise the history prefix
would turn the command into prose. Empty handoffs allow commands. The
recorded input flag refers to actual history text. Multi-component absolute
paths remain ordinary prompts.

### Durable composer state

`GET/PUT /runtime-sessions/{id}/draft` uses `{revision, draft}` records backed by
`runtime_composer_drafts`, scoped to user, workspace and runtime session. The
human-only routes reject managed-agent, MCP and share credentials. Draft
content includes text, attachments (bytes and names), model, effort,
`access_mode`, `plan`, `fresh_context`, `provider` (an armed switch), `account_id`,
and attributed context chips. Action
flags such as sending, stopping and replay sequence are live UI state only.
No draft content is put in browser local storage.

The frontend uses one serialized writer per draft with a 200 ms debounce,
plus a best-effort flush on page hide. **Restoring / Saving / Saved** and an
inline **Retry** report persistence. Send waits for recovery; edits during a
late load survive, and added context merges by stable ID. A revision mismatch
returns **409**, suspending automatic writes; explicit Retry reloads the
revision and saves this window's local version. It does not merge competing
text. An accepted prompt or queue operation acknowledges only the submitted
snapshot. It clears unchanged local model, effort and access overrides so a
live confirmation, reset or refusal can take effect. Edits made while
sending survive. Failed sends retain the draft. Recovery never sends it
automatically.

The writer preserves Plan and account choices even without message text.
The empty account ID explicitly selects the default login. An older
daemon that omits a requested Plan leaves the local choice in place and
shows a warning without retrying indefinitely. A new target selected during
a failed switch keeps its own provider and login together.

Limits: 1 MiB text, 20 attachments at 10 MiB decoded each, 32 context chips at
128 KiB text each, and 24 MiB total serialized draft/request size. Attachment
MIME types are PNG, JPEG, GIF, WebP and PDF, validated against base64 bytes and
file signatures; prompt-time provider restrictions still apply. Each
person/workspace has a 64 MiB / 128 nonempty-draft quota. Clearing content stays
possible at quota; preference-only records do not consume a nonempty-draft
slot. Payloads older than 30 days since their last save expire during recovery
and draft reads/writes, including preferences and attachment bytes. Revision
tombstones remain until thread deletion, which cascades the row. Quota and
validation failures are explicit; content is not silently truncated.

### Selected review and diff context

`runtime/composerContext.ts` also assembles file and folder mentions as
resolved paths, a terminal selection as text, and a reviewed recovery
excerpt as prior conversation text. An explicitly picked UTF-8 text file
uses a `document:` ID and the existing `diff` context kind. Its label and
contents are readable before send. The picker, drop and paste paths enforce
128 KiB per text file and 512 KiB of text files in total, checking again
after concurrent reads. Native images and PDFs stay in the media fields.

**Add workspace context…** is available at the start and during a
conversation. `WorkspaceContextDialog.svelte` fetches the selected working
diff, active structured thread or Vault note on demand. Both composers
recognize trailing `@git:diff`, `@thread:ID` and `@vault` shortcuts. Only
**Add to draft** accepts an excerpt. The displayed text is editable and
limited to 128 KiB per chip. A partial result is labeled. An earlier
thread supplies up to 12 completed top-level messages from its recent
turns since the last session boundary. The selected text remains a
snapshot until you replace or remove it.

The inspector's Pull request surface loads complete comment conversations;
**Add to chat** preserves the comment/replies, author, PR URL, location and
outdated/resolved status. Changes offers whole-file, hunk and line selection
in unified or split view, preserving the diff target and old/new line numbers.
Selections are independent chips; repeat selection replaces the matching chip
without touching typed text. The chips can be removed or opened in a readable
modal on desktop or phone. They are appended with attribution only on send,
without an automatic prompt or a canned fix instruction. Loaders abort and
clear old results on owner changes; the inspector rechecks the focused runtime
thread before updating its draft or returning focus.

## 5. How the web client consumes it (T3 Code → Otto Threads)

T3 Code loads a snapshot, then subscribes with `afterSequence`, and folds
each event into a projection (`packages/client-runtime/src/state/threads.ts:937-1027`,
`orchestrationV2Projection.ts:270-420`).

| Element | T3 Code | Otto |
|---|---|---|
| Streaming text | `turn_item.updated` with `streaming: true`, replaced by id (`apps/web/src/session-logic.ts:635-669`, `:867-895`) | same |
| Tool and work-log cards | `command_execution` / `file_change` / `web_search` / `dynamic_tool` items (`session-logic.ts:400-545`) plus live command output (`orchestration.subscribeCommandOutput`) | the same items plus `command_output.delta` |
| Approvals | Pending `runtimeRequests` paired with their `approval_request` item (`packages/client-runtime/src/state/threadRequests.ts:229-284`), answerable only while `responseCapability` is `live`; answered by `runtime-request.respond {requestId, decision}` (`operations/commands.ts:879-890`) | `POST /runtime-sessions/{id}/requests/{request_id} {decision}` |
| Plan | `todo_list` / `plan.updated` (`session-logic.ts:517`, `:672-690`) | same |
| Stop | `thread.stop` / `run.interrupt` (`commands.ts:784-876`), shown while the phase is running (`session-logic.ts:1124-1146`) | `POST …/interrupt` |
| Working | provider-session / run status (`session-logic.ts:1124-1134`) | provider-session status |

## 6. Official crates

- **ACP.** `agent-client-protocol` **5.9.0**. Standard messages use
  its v1 wire types (`InitializeRequest`,
  `AuthenticateRequest`, `NewSessionRequest`, `LoadSessionRequest`,
  `PromptRequest`, `CancelNotification`, `SessionNotification`,
  `RequestPermissionRequest/Response`, …). Otto does not use the crate's
  connection runtime: Otto's runtime must own the process (for the safety
  pipeline), and the driver stays sans-IO and unit-testable. The driver
  also reads session identity, vendor extensions and changing
  `configOptions` independently of the standard wire types.
- **Codex.** crates.io `codex-app-server-protocol` is **0.63.0**, published
  from a fork (`namastexlabs/codex`). It lags the installed codex-cli
  **0.166.0** by about a hundred releases (`thread/*`, `turn/*` and `item/*`
  are not in it), so it is not used. T3 Code generates its own client from
  an upstream commit (`scripts/generate.ts:16-19`). Otto keeps a minimal
  typed surface in `codex.rs`, checked against
  `codex app-server generate-json-schema` of 0.166.0. When upstream
  publishes a current crate, swap it in.
- **Claude.** There is no official Rust SDK. `claude.rs` ports the
  TypeScript SDK's transport: its argv and the control-protocol messages
  `initialize`, `can_use_tool`, `interrupt` and `control_cancel_request`.

## 7. Safety: identical to PTY agent sessions

Every spawn goes through `SessionManager::prepare_runtime_spawn`
(`crates/otto-sessions/src/manager/runtime_spawn.rs`). It calls the same
private helpers as `SessionManager::create`, in the same order:

1. `refuse_while_shutting_down`;
2. `check_session_cwd`, which refuses `/`, `$HOME` while confined, its
   parents, and Otto's data dir;
3. `trust::ensure_trusted_async` (claude, codex and grok pre-trust);
4. the context hook (`--add-dir` / `--append-system-prompt-file` /
   `--settings` for claude, `developer_instructions` + `CODEX_HOME` for
   codex, `--rules` for grok, `OPENCODE_CONFIG` for opencode,
   `--append-system-prompt` / `--skill` for Pi, and the
   `OTTO_AGY_CONTEXT_DIR` env for agy, which the driver turns into the
   system-prompt append);
5. a driver's `tail_args` (grok's `agent stdio`);
6. `apply_sandbox`, **last**, over the fully built argv: the
   `process_sandbox` Seatbelt profile, same `sandbox_decision`.

A named provider account and a workspace network profile apply as for a
terminal session; an unknown or unusable account or profile fails the spawn.
A child with a network profile is not held across a daemon restart (its
tunnels end with the daemon): it resumes by a respawn with fresh tunnels.

The runtime validates linked projects against the workspace and uses a
thread-specific bundle for curated project text. Gemini and Muse support
[optional workspace text in a separate ACP prompt block](./agent-context-injection.md#sharing-workspace-text-with-gemini-and-muse).
Both start off. A failed launch or rejected input restores the previous
model, effort and access choices before another prompt can enter.

The PTY prompt guard types keystrokes to accept folder-trust or "press
Enter" dialogs on a terminal screen. A structured child has no terminal:
trust is pre-seeded as above, and every approval arrives as a pending
runtime request **that only a person can answer**. Access rules:

- the answer route is person-only and is an `Admin`-class approval gate in
  `policy::route_class`;
- every other write is person-only too;
- reads need workspace `viewer` + owner-or-admin;
- WS delivery is session-family (owner, workspace admin, root).

Provider permissions follow the selected access mode (§2), including explicit
full-access settings. Remaining permission requests still require a person.
Typed question answers use a separate payload and never grant a permission;
secret question forms are refused instead of being collected into history.

### 7.1 Unattended turns (workflow steps, reviews, personal agents)

Engines that run an agent with nobody watching wait with
`AgentRuntime::run_turn` / `await_settled` (`runtime/unattended.rs`): the
call returns when the thread has *settled* — no turn, no background work,
nothing queued or announced for the queue (a sub-thread's answer is noted on
its parent before the child looks idle), no pending request, no busy
agent-opened sub-thread at any depth, and at most 10 s after background work
ends for the agent's own follow-up turn. It is event-driven (every `emit`
wakes it); deadline, no progress, the 45-minute background limit, cancel, the
loop guard and a restart that cut the turn end it with their own reason.
Requests waiting on a person come out as `NeedsYou` / `Resumed` events
(a sub-thread's question only once its opener's agent left it pending).

`ThreadStepRunner` (`src/step_runner.rs`) is the workflow engine's
`StepRunner` on top: it waits for a machine place, opens or continues a
thread, nudges once for a missing handoff file, waits out a plan usage limit
whose reset is known and continues the same thread, and keeps the digest
(`runtime/digest.rs`) the run view needs after retention
(`runtime/retention.rs`) deletes the thread. Engine threads stay out of the
person's lists; see `docs/contracts/api.md` "Engine threads". The user-facing
side — the runner switch (`wf_step_runner`), how long a step's thread is kept
(24 h after a successful run, 7 days after a failed one), `continue_from`, the
4-sub-thread cap and what a restart does to a running step — is in
[Workflows § How an agent step runs](./workflows.md#how-an-agent-step-runs).

## 8. Code map

| Path | What |
|---|---|
| `crates/otto-core/src/agent_runtime.rs` | event model + REST DTOs |
| `crates/otto-agent-protocol/src/driver.rs` | `StructuredDriver` contract (sans-IO) |
| `crates/otto-agent-protocol/src/{claude,codex,acp,pi}.rs` | the drivers |
| `crates/otto-agent-protocol/src/claude_tasks.rs` | Claude background tasks, subagent cards, their nested activity |
| `crates/otto-agent-protocol/src/runtime.rs`, `runtime/{fresh,request_ids}.rs` | processes, turns, sequencing, coalescing, replay, recovery, fresh context and process-scoped request IDs |
| `crates/otto-agent-protocol/src/holder/`, `runtime/held_proc.rs`, `runtime/held_adopt.rs` | children that survive a daemon restart: the runtime holder, checkpoints, adoption |
| `crates/otto-agent-protocol/src/{questions,tool_images}.rs` | native question schema normalization and bounded tool image extraction |
| `crates/otto-agent-protocol/src/http/drafts.rs`, `crates/otto-state/src/agent_runtime/drafts.rs` | draft validation, authorization, revision checks, quotas and expiry |
| `crates/otto-agent-protocol/src/{host,process,ring,http}.rs` | safety host, child I/O, replay ring, `/runtime-sessions` router |
| `crates/otto-agent-protocol/src/bin/otto-fake-{agent,codex,claude}.rs` | test doubles (ACP agent, `codex app-server`, Claude SDK stream-json with background work / subagents / steering) |
| `crates/otto-state/src/agent_runtime.rs`, migration `0197_agent_runtime.sql` | persistence |
| `ui/src/lib/api/types/agent-runtime.ts` | TS mirror |
| `ui/src/modules/threads/runtime/projection.ts`, `timeline.ts` | event fold (T3 Code's projection reducer); what the view derives (pending requests, phase, rows) |
| `ui/src/modules/threads/runtime/runtimeThreads.svelte.ts` | session rows (live status) and actions |
| `ui/src/modules/threads/runtime/runtimeView.svelte.ts` | an open thread's projection: live events, replay after a gap / reconnect (loads with the view) |
| `ui/src/modules/threads/runtime/Runtime{Thread,WorkRow,ApprovalRow}.svelte` | timeline, work-log rows, inline approvals, composer with Stop (sending to a closed thread reopens it) |
| `ui/src/modules/threads/runtime/{RuntimeWorkFold.svelte,RuntimeWorkGroup.svelte,workLog.ts}` | the quiet work log: a finished stretch folds into "Worked for …", a running group names its live call "+N more", labels without `cd <dir> &&` and with paths relative to the thread's folder, durations, "exit N" |
| `ui/src/modules/threads/runtime/{RuntimeBannerStack.svelte,banners.ts}` | everything above the composer in one priority order (error > question / approval > plan > queue > notices), at most two in full |
| `ui/src/modules/threads/runtime/Runtime{SubagentCard,AgentRow,ThreadCallRow}.svelte`, `agentRows.ts` | one compact row for another agent: a subagent, or the agent's `thread_open` / `thread_message` call |
| `ui/src/modules/threads/runtime/Runtime{QueueBar,TurnStatus}.svelte` | background work, the queue (Steer / Send now / Edit / Remove) and Closed · Reopen; the turn's status line (working, own turn, stopped, stalled, partly done) |
| `ui/src/modules/threads/{RelatedThreadsList,ThreadPopover}.svelte`, `relatedThreads.ts`, `relatedCollect.ts`, `relatedMessage.ts` | ⋯ › Send to another thread… (connected threads, rooms; open, open beside, message, start a room) |
| `ui/src/modules/threads/ThreadDetailsCard.svelte` (on the shell `ui/src/lib/components/DetailsCard.svelte`), `ui/src/lib/components/ProjectBadge.svelte`, `threadDetails.ts`, `threadSubagents.ts` | the thread details card (folder, branch, the one git action, Changes, Subagents) and the project badge |
| `ui/src/lib/paletteThreads.svelte.ts`, `ui/src/lib/threadSwitch.ts`, `ui/src/modules/threads/{threadSwitcher.ts,threadSwitcherSource.svelte.ts}` | ⌘K's Threads group (needs you first, frozen while open, New thread: <query>) |
| `ui/src/modules/threads/worktreeBranch.ts` | a new thread's worktree branch name (prompt slug, repo prefix, collision suffix, dated) |
| `ui/src/modules/threads/threadsPageMenu.ts` | the toolbar ⋯: the thread's actions, then New thread, Send to another thread…, Thread details, Terminal drawer and the layout |
| `ui/src/lib/stores/runtimeDraftPersistence.ts`, `runtimeDraftRecovery.svelte.ts`, `runtimeDrafts.svelte.ts` | draft snapshot acknowledgement, serialized persistence and recovery |
| `ui/src/modules/threads/runtime/Runtime{Questions,QuestionCard,ToolImages,ContextChips,DraftStatus}.svelte` | typed questions, image enlargement, context preview/removal and save status |
| `ui/src/modules/threads/runtime/composerContext.ts` | attributed review conversations and file/hunk/line excerpts assembled on send |
| `ui/src/modules/threads/runtime/runtimeMenu.ts` | the thread menu: Reopen, Close, Delete (confirmed unless "Closing a session tab" is Always delete) |
| `crates/otto-agent-protocol/src/runtime/council.rs`, `ui/src/modules/threads/runtime/{council.ts,councilStage.svelte.ts,councilStore.svelte.ts,CouncilStagePicker.svelte}` | Council: seats created all or none, the judge's prompt from each seat's latest exchange; the stage multi-select, seats opened in panes, the ⋯ council items |
| `ui/e2e/desktop-threads-runtime.spec.ts` | E2E against `otto-fake-codex` and `otto-fake-claude` (global-setup's shims exec them for `app-server` / `--input-format stream-json`) |

## 9. Gaps and next steps

- **Threads UI.** Runtime threads raise the shared "needs you" flag while
  an approval or typed question waits, sit in History once closed (renamable;
  opening or messaging one reopens it),
  and take the view's slash commands (`/btw` side chat — itself a PTY
  thread — `/diff`, `/files`, `/terminal`, `/new`, `/clear`, `/fork`, `/review`);
  any other `/command` goes to the agent as typed (T3 Code's provider
  commands). The thread's terminal drawer is a plain shell in its folder
  (`meta.terminal_of`). The composer's model / effort pick and attached
  images ride `POST …/prompt` (`model`, `effort`, `images`).
- **Idle agent processes are released** (T3 Code #32325, #34934): every
  minute, a loaded thread whose agent has been quiet for
  `thread_idle_release_minutes` (daemon setting, `PUT /settings`; default
  `30`, `0` = never) has its CLI process and MCP servers stopped the way a
  Close stops them, and its spawn credential revoked. A finished child
  thread goes after at most 5 minutes. The thread stays open (`dormant`;
  "Agent stopped. Your next message resumes it.") and its next message
  respawns the agent with the provider's resume (`--resume`,
  `session/load`, …). Never while a turn, background work, an approval or
  question, a starting prompt or a queued message is pending. A held child's
  holder exits with it, so a daemon restart adopts nothing for it.
  The same minute drops from memory (projection, replay ring, DB writer)
  every loaded thread that no longer needs it: released, closed or failed,
  and any thread with no agent process quiet for a minute (never spawned in
  this daemon life, or its agent exited cleanly), its queued DB writes
  flushed before anyone loads it again. A thread masking a secret from a
  private request stays. A client that missed events then resumes from the
  snapshot. (`runtime/auto_close.rs`)
- **Keeping the Mac awake** (T3 Code #34128): while any thread's turn runs
  or starts, or any terminal agent session is `working`, the daemon holds one
  `caffeinate -i -w <ottod pid>` and releases it 60 s after the last one ends
  (polled every 15 s; `crates/otto-agent-protocol/src/runtime/keep_awake.rs`). `-i` blocks
  idle sleep only, so closing the lid still sleeps, and `-w` ends the hold
  with the daemon.
- **Features T3 Code has that Otto does not yet:** restart continuation
  (Otto keeps the process instead, §4), steering for ACP agents other than Grok and Antigravity, Codex `thread/unarchive`,
  Claude thinking summaries, subagent / background tracking for the other
  providers, ACP v2.
- **Known limits.** A Claude resume key is persisted once the CLI answers its
  handshake, so a daemon that dies before that loses the resume (the next
  spawn starts fresh). A subagent's streamed text is not shown live (its
  complete messages are).
- ~~Named provider accounts and network profiles~~ — done: applied as for a
  terminal session; an unknown or unusable account or profile fails the spawn.
- ~~Otto MCP tools for structured sessions~~ — done: `prepare_runtime_spawn`
  mints the per-session `otto` credential and applies the workspace's enabled
  MCP servers. Claude / Codex get them as a terminal session does
  (`.mcp.json` + `claude --mcp-config` with Otto's managed entries, codex
  `-c`); ACP agents (Gemini, Grok, Antigravity, opencode, Muse) get
  them in `session/new|load.mcpServers` with each server's env. pi (1.x) gets
  them through a private per-session `-e` extension that registers each
  server (see "opencode and pi" above). The credential is revoked when the
  process exits or the thread closes.
- **Agent UI control** (done): a thread's agent can drive Otto beside it — open a DB connection, run queries in your Database Explorer, detach the pane into its own window — with the same per-thread grant as terminal sessions (see [Agent UI control](./agent-ui-control.md#threads)).
- **Linked threads** (`/runtime-sessions/{id}/peers`, `otto.thread_open` /
  `_list` / `_message` / `_read`): a thread's agent opens other threads
  (`parent_id` = the group's root), messages them and reads their replies —
  an orchestrator driving codex / gemini / grok workers. The Threads sidebar
  nests the group; the toolbar's **Related threads** chip lists it (see
  [Threads layout](#threads-layout)); an embed shows a small "N linked" chip
  of its own.

### Council: one prompt, several agents

T3 Code lets you pick several models in the new-thread picker; one send then
starts one thread per model with the same prompt
(`apps/web/src/components/chat/useMultipleModelSend.ts`, `chatViewSend.ts`
`startFanoutThread`). Otto's **Council** does the same and keeps the answers
together, then adds the step T3 Code leaves to you: a judge.

**Starting one.** In the new-thread stage, **Compare models** (beside the agent
chip) turns the agent menu into a multi-select: every model picked becomes a
seat, and picking it again takes it out. A ⌘- or ⇧-click on a model starts
the selection with the current pick. With 2–10 seats the chip reads e.g.
"Opus, Sol, +1" and the send button "Ask 3"; one seat sends nothing and
asks for another. **Repeat last** adds another independent worker with the
same provider, model, effort and account. Each named account is validated
against its owner and provider. Changing the account for the next pick
leaves previously selected workers on their own logins.

**What the daemon makes** (`POST /workspaces/{id}/runtime-sessions/council`,
`crates/otto-agent-protocol/src/runtime/council.rs`):

- one linked group: seat 1 is the root, seats 2–10 are linked to it, every
  seat carries `meta.council {id, seat, role: "seat", effort?}`;
- every seat is **read-only** (`meta.read_only`: the read-only Seatbelt
  profile and tool list) and approval-required, so parallel agents in one
  folder never clash on files;
- all seats or none: a seat that cannot start removes the ones already
  made, and the error names it ("seat 2 (codex): …"); the stage keeps the
  picks so a retry is one click;
- the prompt goes to every seat at once. No new WebSocket events: each seat
  streams on its own session channel.

**Where the answers appear.** A council is a linked group of normal
threads, as in T3 Code: there is no council view. After **Ask N** the seats
open side by side (two in Split, up to four in Grid, seat 1 focused).
The strip shows all workers. Scroll along it and pick any worker to open
its timeline, status, Stop, approvals, queue and composer. On a phone or
with more than four workers, **Compare** holds the group actions.
⌘↵ starts the council in the background instead: the stage stays and a toast
"Started N threads" offers **Show**. In the sidebar the seats nest under
seat 1 like any child thread (each child row reads as its agent); the
family's dot speaks for them all. The header's **Related threads** chip lists
the other seats and the synthesis with their status — on a phone that is how
you switch seats — and the parent chip leads seats 2–10 back to seat 1.

**The ⋯ thread menu** of any council thread holds the three council actions
(`councilMenuItems` in `runtime/councilStore.svelte.ts`):

- **Open side by side** shows up to four panes, including the latest
  synthesis when there is one.
- **Ask every model…** — one prompt dialog, then the same text to each open
  seat as its next turn (`POST …/prompt` with `delivery: "queue"`, so a seat
  still working queues it);
- **Compare answers with ▸ <judge>** — seat 1's provider first, any runtime
  provider can judge; disabled while a seat works. The judge opens as a
  linked child thread in a pane beside the seats. A refusal from the daemon
  shows as a toast with its reason.

**Synthesis** (`POST /runtime-sessions/{id}/council/synthesize`) judges each
seat's **latest exchange**: its last message from a person and the answer
after it, so a follow-up typed in one seat counts. The judge thread is linked
to seat 1 (`role: "synthesis"`, read-only, titled "… · synthesis") and its
prompt is built by the daemon: the question (or each seat's own question
when they differ), each seat's answer (≤ 24 000 characters; one cut off by
a Stop or a restart is marked as possibly incomplete), a line naming every
seat **without** an answer — never silently dropped — and the task: where
they agree, where they disagree and who is right, a pick or a merge, open
questions. It is sent without the "Opened by …" header (the daemon wrote it,
not an agent). **409** while a seat or an earlier synthesis still works,
while seat 1 is closed, before any seat has answered, or when the group is
full.

**Limits.** Up to ten workers. The linked thread limit in Settings →
Threads applies to open peers. It defaults to 20 besides the root.
Ten workers need nine linked slots. A later synthesis needs one more
slot, and a closed worker's answer still counts. At capacity, close an
old comparison or a finished peer before starting another. Critical
memory pressure also prevents starting a council. A council is started and watched by a person,
so it is not a background source and takes no admission slot. Councils from
before this layout may still carry a `council_rounds` entity on seat 1; it is
no longer read.

**Left for later, on purpose:** letting seats edit, each in its own
worktree (T3 Code's writable fan-out); scored rubrics; merging the chosen
seat's work back; an `otto.council` MCP tool; cost in dollars.

### Threads inside a thread

T3 Code shows a thread that belongs to another one in three places, the
same for every provider, and Otto now does too.

**What a person sees in T3 Code** (read from its source:
`apps/web/src/components/chat/V2LifecycleRow.tsx`, `ProviderSubagentBar.tsx`,
`ThreadLineageWorkflowRow.tsx`, `ThreadRelationshipsControl.tsx`,
`packages/client-runtime/src/state/subagentRuntime.ts`,
`packages/contracts/src/orchestratorMcp.ts` `delegate_task`,
`docs/user/composer.md`, `docs/user/thread-sidebar.md`):

- *Inside the parent's timeline*: a delegated child is one compact row
  (`SubagentTimelineLink`) — the provider's avatar with a status ring, its
  title, one line of progress while it runs and of its result once settled,
  the status word, elapsed time and a chevron; the whole row opens the
  child, a hover card adds model, effort and the full result. When the child
  ends, a notification row says "Finished" / "Failed" / "Stopped" with the
  time. Agents a workflow runs group under one header ("2/3 agents",
  phases, "Stop entire workflow"). Inside the child, the composer gives way
  to a bar: provider, model, effort, live status, "Runs on its own", **Open
  parent**.
- *On the side*: the header's **Related threads** / **Agents** control lists
  the parent and its subagents with status icons; the sidebar keeps one row
  per thread and folds working threads into a "Working" section.
- *Starting one*: the agent calls `delegate_task` (provider, model, effort);
  its completion wakes the parent ("Completion wakes this thread, so end your
  turn"). A person types `@opus` / `@gpt` in the composer to name a model
  for the agent; Shift-click several models in a new thread's picker sends
  one prompt to each.

**Goals in a conversation.** A provider that publishes a structured goal
(currently Codex) gets a persistent summary above the transcript. Expand the
summary to read the whole objective, status, active plan step and any budget or
usage the provider reported. A provider clear removes the summary. It survives
replay and compaction because it belongs to the provider thread. This display
is read-only. Approval and question controls remain above the composer.
For a workflow goal, open **Criteria** from the step to review the owning run.
The pinned assignment appears in the details when available. For a flow,
the summary links to its workers in the Flow Monitor. The flow's own pause,
resume and review actions stay in its banner.

**Delegated work.** Expand the count above a conversation to see the provider's
own subagents and linked Otto sessions. Arrow keys, Home and End move through
the rows. Escape folds the roster. A linked row opens the child thread with a
path back to its parent. Open a native row to inspect its reported work. The
roster includes nested sessions once and leaves flow workers in the monitor.
The count comes from structured events and session links. A Codex launch
without a receiver remains queued until the provider reports the child or a
failure. A successful launch leaves the child working until it settles.

- **The agent drives** — by default a top-level thread's first regular message (and the first
  after a fresh context) reaches its agent with short delegation rules ahead
  of the person's words (`runtime/delegation.rs`; the timeline keeps the
  person's text): delegate with `otto.thread_open` (one subagent per part, a
  self-contained task), call `otto.thread_capabilities` once first (the
  providers, models and efforts enabled here —
  `GET /runtime-sessions/{id}/subagent-targets`), never substitute a missing
  provider, never poll — completion wakes you — and report a failed subagent
  instead of retrying it. `otto.thread_open` answers "Completion wakes this
  thread … Do not poll it". So "do this with a Codex subagent and a Gemini
  subagent" typed to a Claude (or Codex) thread is enough. A subagent's first
  message reads as a task: `[Subagent task from thread "…" (…, id …). Do the
  work yourself; start no subagents unless this task says to. …]`. It keeps
  its opener's MCP profiles, browser opt-in and network profile, and — on the
  same provider slug — its named account. **Settings → Threads → Include
  subagent instructions** controls the optional introduction on this device
  through `skip_delegation_instructions`. Explicit delegation, supervision,
  launch context, workspace sharing and history transfers are independent.
  **Agent setup** uses the recorded `ProviderTurn.input` flags and the
  opening message's delivery status. Those flags describe preparation,
  including on a turn that never reached its provider. A slash command
  or a refused setting leaves the next ordinary message eligible.
- **A person delegates too** — **Delegate to…** (the people icon, or `@cod`,
  `@opus`) adds provider chips above the text; Send opens one subagent per
  chip (`POST /runtime-sessions/{id}/children`, 1–4, this thread's folder and
  access or narrower). By default the subagent gets the message, its images
  and a bounded block of the conversation so far (≤ 6 000 characters, newest
  kept), and its answer goes to the thread's agent like an agent-opened one;
  **Answer to me only** (off by default) keeps it with the person.
- **1. The timeline row** — a turn's subagents are ONE row
  (`RuntimeChildGroup.svelte`, `turnSubagents` in `childThreads.ts`): up to
  three stacked provider icons and "+N", "3 subagents", the tally ("2 working
  · 1 done"), elapsed, and a chevron to one row each (provider icon, title,
  status word, elapsed, one-line result) whose full answer still opens inline.
  A provider's own subagent (Claude's Task, Codex's agents, agy's swarm) is a
  subagent like any other in that row. A subagent's "finished" notice adds no
  second line (it still draws the row when its start is not in the timeline).
- **2. The waiting line** — under the timeline: "Waiting on 2 subagents and 1
  command · <titles> · **Stop**" (`liveStatus.ts`). The strip above the
  composer and thread details keep only commands and timers, as **Background
  tasks**.
- **3. The attention dock** — a subagent's approval shows above the parent's
  composer, "Approval needed from <title>", answered there through the
  subagent's own request route (`RuntimeChildApprovals.svelte`; only
  subagents whose row says they wait on the person are loaded).
- **4. Thread details' Subagents section** — `subagentSection` in
  `childThreads.ts` gives its rows: the parent first, the working ones, then
  "Previous".
- **Opening one** — a click (its row's Open, Answer) opens it as a tab in the
  right panel while the parent stays put (`RuntimeSubagentPane.svelte`);
  ⌘/Ctrl-click opens it in the main view, and one per-device setting
  (Settings ▸ Threads, `threadsChrome.subagentsIn`) flips the default. Its first
  message reads "Task from <parent>". Having it open counts as looking at it
  (`thread_seen_at`), as does opening its answer inline. On a phone the
  panel is a full-height sheet. Inside a subagent a fixed line reads
  "Subagent of <parent> · <task> · **Open parent**".
- **One Stop** — the composer's Stop and the waiting line's Stop call
  `POST /runtime-sessions/{id}/stop-family`: the thread's turn and every open
  subagent's (recursively) turn and background work (the waiting line also
  the thread's own background work). A subagent stopped this way does not wake
  the thread again. Each subagent row keeps its own Stop.
- **Hearing back** — each answer the thread's agent asked for is queued for
  it as `[Reply from subagent "…" (codex, id …): its turn finished. …]` + the
  answer (cut at 16,000 characters; a failed turn carries its error); replies
  waiting together go out as one turn ("2 subagents finished"). A stopped
  parent keeps replies and questions queued for Revive or the next message
  from a person. A closed parent gets nothing. The parent's row rolls up its subagents
  (`childRollup`: working / needs you / failed) from the rows alone.
- **Compare models** — the new-thread stage's **Compare models** (was "Ask
  several" / Council) sends one prompt to 2–10 read-only threads;
  **Compare answers** (was Synthesize) adds the judge.

- **Questions go to the agent first** — a subagent's QUESTION wakes the
  thread's agent with it (`runtime/child_question.rs`), which answers with
  `otto.thread_answer` (`POST …/peers/{peer}/answer`) when the task or the
  person's instructions settle it; otherwise it asks the person and the
  question shows in the parent's dock as "Question from <title>". An
  APPROVAL always goes to the person.
- **Provider switch** — after a switch the thread's subagents stay linked
  (same thread id), and the new provider's first turn carries the delegation
  rules again.

- **Removing a finished subagent** — `otto.thread_close` with `remove:true`
  deletes a subagent the thread's own agent opened, once it has answered
  (refused while it works or has open subagents of its own). Its answer has
  already reached the parent; the parent keeps a compact record
  (`meta.removed_children`: id, provider, model, title, status, usage) and its
  card reads "Codex finished: … · removed", with no Open link.

Not yet: a worktree per subagent, fork / merge and `@thread` mentions.

Meta and markers: a child carries `meta.child_of {id, by: "person" |
"agent"}` (the opener; `parent_id` stays the group's root). The parent's
notices end in `[otto-thread:<id>[,<id>…]:started|finished|failed|stopped|removed]`
(`threadNoticeOf` in `runtime/childThreads.ts`). Code:
`crates/otto-agent-protocol/src/runtime/children.rs`;
`crates/otto-agent-protocol/src/runtime/{delegation.rs,family.rs}`;
`ui/src/modules/threads/runtime/{childThreads.ts,askAgents.ts,askTargets.svelte.ts,childNav.ts,liveStatus.ts,RuntimeAskAgent.svelte,RuntimeChildCard.svelte,RuntimeChildGroup.svelte,RuntimeChildNotice.svelte,RuntimeChildApprovals.svelte,RuntimeSubagentPane.svelte,RuntimeSubagentOf.svelte,ThreadParentChip.svelte}`,
`ui/src/modules/threads/threadFamilies.ts`.

### Threads layout

After T3 Code's header and work log, so the conversation stays the loudest
thing on screen:

- **Toolbar** — sidebar, breadcrumb, Thread details and ⋯. See the
  [thread menu](threads.md#thread) for Open, View and copy options. The
  terminal drawer is also available through `/terminal` and ⌘K. Use
  **Send to another thread…** to open the relay and rooms.
- **Related threads**: one chip beside the title, shown only while the thread
  has related threads (linked by `otto.thread_open`, a delegated thread's
  parent and workers, its side chat). Its popover lists them with their
  status, the thread's session rooms and its recent cross-thread messages;
  each row opens, opens beside or messages; **Message a thread…** reaches any
  thread (or all of them) and **Start a room…** starts a session room. It
  replaced the Peers tab, the pane's "To:" relay bar and the ⋯ items "Send
  message to peer…" / "Session room…". A sidebar row's "Send message from
  active thread…" opens the same message sheet directly.
- **Right panel**: Browser, Files, Changes (key C), Pull request and Side chat; the
  terminal is the drawer (no Terminal surface); **Connections** joins the +
  menu once the thread has database activity (or its tab is open).
- **Work log**: a finished stretch of tool calls and thinking folds into one
  "Worked for 2m 14s · 6 steps" line that opens to every call. A stretch that
  is still running, or holds a failure, an approval (pending or decided), a
  notice, a subagent or a task list never folds. Thinking reads inline (three
  lines, then More). A running group reads "npm test +2 more". Rows drop a
  leading `cd <dir> &&` / `cd <dir>;`, show paths relative to the thread's
  folder and each call's duration, and a failed command reads "exit 1".
- **Other agents**: a subagent and the agent's `thread_open` /
  `thread_message` calls share one compact row — provider, name, model ·
  effort, status, elapsed time, a one-line result and Open (⇧-click: beside).
- **Above the composer**: one stack in one order — error, then a UI-control
  request, then the plan, the queue (or Revive), then the fresh-context
  notice; the rest fill up to two and fold into "N more: …". What the agent
  waits on — an approval, a question, a secret — is the **attention dock**
  right above the composer, never folded (⌘↵ approves, ⌘⌫ declines from an
  empty composer). On phones and short windows the plan is one line and
  queued messages fold. On a phone with the keyboard up the page folds more
  (see [Threads › On a phone and a tablet](./threads.md#on-a-phone-and-a-tablet)).
- **Stop**: next to Send while a turn runs; Esc (twice with text in the
  composer) or ⌘. stop it.
- **Composer**: the draft's save state shows only when saving failed (with
  Retry). One model chip; effort is picked inside its popover.

### Revive and responsive width

A stopped agent shows **Revive** above the composer and **Revive thread** in its menu. This starts the agent again without sending a message, keeps the same Otto thread and history, and resumes the provider conversation when available. A live agent is left alone. Closed threads in History have the same action; sending a message also revives them. If the provider has lost its conversation, Otto keeps the visible history and shows the recent context prepared for the next message.

The conversation and composer use the available pane width with matching, responsive gutters. Wide screens can show wider answers and code; split panes and phones size themselves independently.

### Daemon additions (2026-11)

- **`RuntimeSession.last_turn_status`** — `"completed" | "failed" |
  "interrupted"`, absent otherwise. It describes the latest turn; a cancel,
  a Stop, a stall stop and a turn cut by a restart all read `"interrupted"`.
  Absent before any turn ends and while a turn is pending or running; a
  failure stays on the row until the next turn starts, and survives a
  restart. **`last_error_class`** — only with `"failed"`: `"usage_limit"`,
  `"auth"` or `"provider"` (treat an unknown value as `"provider"`). A child
  card reads its state from the row alone: `status: awaiting_permission` →
  needs you, `working` → running, then `last_turn_status`.
- **Council meta** — `meta.council {id, seat, role: "seat" | "synthesis",
  effort?, provider?, model?}`; `seat` is 1-based, the synthesis is `0`;
  `provider` is the custom slug picked, else the built-in id. Seat titles read
  `<council> · Seat <n> · <Provider>[ <model>][ <Effort>]` and the judge's
  `<council> · synthesis` — read the meta, never parse the title.
- **Loop guard** — per linked group, since the last person's prompt, the
  daemon counts agent-to-agent messages (`…/peers/{peer}/message`, `…/peers`
  with a prompt, a child's reply wake). After **16** the next is refused with
  409; a held wake stays queued with `Held: these linked threads exchanged 16
  agent-to-agent messages without you. Send it to continue.`, and ONE
  `system_notice` goes into the root's timeline ("Linked threads paused after
  16 agent-to-agent messages. Send a message in any of them to continue.").
  A person's prompt in any member, or a daemon restart, resets it.
- **Waiting notice** — a structured thread waiting on an approval, a question
  or a secret raises one notification per waiting episode: `{kind: "session",
  severity: "warn", title: "Agent needs attention", source_key:
  "session:<id>:waiting", action: {type: "open_route", route: "threads/<id>"}}`
  with the body `<thread title> · wants approval: … | asks: … | asks for a
  secret: …`; it is marked read when the episode ends. Background-source
  threads raise none. The bell labels its action **Open thread**, and the
  menu-bar tray opens the thread from it.

### Embedding a thread in another module

One runtime thread can live inside another module's chrome — today a personal
agent's chat; next, a pull request's left column and a connection's
"diagnose" panel — so the person does not switch windows. The host loads the
view through `ui/src/lib/runtimeThreadPort.ts` (`loadRuntimeThreadView()`,
bound by the shell at boot) and renders it with these props:

| Prop | Default | Meaning |
|------|---------|---------|
| `sessionId`, `workspaceId` | — | The runtime thread and its workspace. The embed reads only that row (`GET /runtime-sessions/{id}`) and its linked group (`GET /runtime-sessions/{id}/peers`), never the workspace's whole thread list. A failed read shows inline with Retry. |
| `agentName` | — | A personal agent's chat: "Message Scout…", and the model/access pickers give way to the agent's settings. |
| `focusOnMount` | `false` | Take keyboard focus when mounted. Embeds beside other work leave it off. |
| `compact` | `false` | Denser gutters for a narrow column (≥ 280 px, usable at 390 px), plus a slim title bar with **Open in Threads**. |
| `onmaximize()` | — | The host grows the embed. The maximise button renders only when given. |
| `ondetach(id)` | — | The host moves the thread out (a window, a tab). The detach button renders only when given; without it a compact embed (or a linked thread shown in place) offers **Open in Threads** (`openInThreads`). |
| `onstatus(status)` | — | Called on mount with the host's thread state and on every change: `'idle'`, `'working'` (a turn, a starting session or background work), `'needs-you'` (an approval or question waits; outranks working) or `'closed'`. Lets a folded host header show a dot without reading the Threads stores. |
| `hostCommands` | — | The view-level slash commands the host carries out (`RuntimeHostCommands`). With `newThread`, a compact embed's bar also shows a **New thread** (+) button. |
| `draft` | — | With `sessionId: null`: no thread yet. The embed renders the Threads start composer (`RuntimeStartComposer`, the same one the new-thread stage uses: agent · model · effort through the model picker, the access chip, attach, `@`, `/`) under the host's `lead` and suggestion chips, and starts the thread through the Threads store (see below). |
| `onhandle(handle)` | — | The embed's send for the host's own asks (a menu, a file, a line pick): `handle.send(text, { accessMode })`. Before a thread it starts one with the composer's picks; after, it reopens a closed thread and queues behind a running turn, through the store, so the access chip, the closed state and the working dot stay true. |
| `contextOnFresh()` | — | Text put before the first message after `/clear` (fresh context), so the agent knows again what it is looking at (a PR's context block). |
| `readOnly` | `false` | A thread another feature drives (a workflow step's): no composer and no **Open in Threads**; its approval and question cards stay answerable, and editing or reviving a turn is off. The runtime adds no guard of its own. |
| `onunavailable(reason)` | — | Called once when the thread is gone or not readable: `'deleted'` (the row or its conversation answers 404, or the thread was removed while shown) or `'forbidden'` (403). The embed then renders nothing of its own (no error, no Retry), so the host shows its own fallback — a workflow step shows the step's digest. |

`hostCommands` handlers (all optional): `openDiff(id)` for `/diff`,
`openFiles(id)` for `/files`, `openTerminal(id)` for `/terminal`,
`newThread(id, beside)` for `/new` (`beside` = false) and `/fork` (true), and
`sideChat(id, question)` for `/btw`. A command with no handler is hidden from
the slash popup, and typed by hand it goes to the agent like any other
`/command` — never a silent no-op. `/clear` (fresh context) and `/review` (a
prompt) belong to the thread and always work. Threads is just another host
(`ui/src/modules/threads/runtime/threadsHost.ts`).

`draft` (`RuntimeEmbedDraft`): `workspaceId`, `cwd` (fixed; null = the
workspace root), `title`, `source` / `origin` (below), `defaultAccess` (the
chip's first value; PR questions and diagnoses use `approval-required`),
`confirmAccess(mode)` (asked when the person picks a more permissive mode),
`suggestions` (`{label, prompt()}`, each a whole first message),
`placeholder`, `lead` (a snippet above the composer), `transformFirstPrompt`
(wraps a TYPED first message, e.g. with the PR's context) and
`onstarted(session)` (the host keeps the id; the embed then shows the
thread). The draft composer offers only agents that run a structured thread
and are installed (`isRuntimeProvider(p, auth.meta)`, custom providers
included), and says in words what the picked access mode allows. Hosts never
call the runtime routes themselves: the session port
(`loadIdeRuntimeSessionPort()`) carries `runtimeThreads.start` (with
`accessMode`, `source`, `origin`, `titleAuto`, `plan`; a daemon that refuses
the embed fields gets a plain thread), `findByOrigin(workspaceId, source,
originId, rememberedId?)` (no linked threads, an OPEN thread before a closed
one, then the newest), `reopen`, `close` and `prompt`. A pull request's
**New thread** closes its thread (it stays in History) and returns to the
draft, where another agent can be picked; the lookup then finds the new one.
Connections' Diagnose works the same way: the consent text is the draft's
lead, "Start the diagnosis" its suggestion; an existing thread is offered to
run the checks again (reopened if closed, queued behind a running turn).

Threads an embed starts should carry a `meta.source` from
`EMBEDDED_THREAD_SOURCES` (`ui/src/modules/threads/threadOrigins.ts`:
`pr-agent`, `connection-diagnose`): the Threads sidebar keeps them out of the
projects and History, in their own folded group ("Pull requests",
"Connections", "Helpers"). A personal agent's routine runs fold into one
**Agent runs** group the same way (newest first, 20 at a time); its chat
stays under the agent's name.

The daemon side of that tag. `meta` is server-owned, so a page names the
source in the create body instead — `POST /workspaces/{id}/runtime-sessions`
with `source` (`pr-agent` or `connection-diagnose`) and an optional
`origin: {kind, id, label?}` (`kind` `pr` for `pr-agent`, `connection` for
`connection-diagnose`; `id` 1–200 characters, e.g. `<repo>#<number>` or the
connection id; `label` ≤ 200). The daemon validates them in one place
(`otto_core::agent_runtime::embedded_meta`: any other source, an `origin`
without a `source`, a mismatched kind or a bad length is a 400) and stores
exactly `meta.source` / `meta.origin`; nothing else in the body reaches
`meta`. The page finds its thread again with
`GET /workspaces/{id}/runtime-sessions?source=pr-agent&origin_id=<repo>#<n>`
(URL-encode the id): the caller's own matching threads (all, for an admin),
newest activity first, closed ones included so the page can offer to reopen
rather than start over. A thread the agent opens from an embedded one
(`…/peers`) inherits its `source` / `origin` and stays in the same group.

Embedded threads close themselves. Shortly after boot and then hourly, the
runtime closes every open thread with an embedded source that has had no
activity for `embedded_thread_auto_close_hours` (daemon setting, `PUT
/settings`; default `12`, `0` = never) — the same Close a person clicks: the
agent stops, the thread stays in History and reopens on demand. It never
closes one with a turn or background work running, or with an approval or
question waiting on the person, and closes at most 50 per pass (the rest wait
for the next hour); each close is logged at info. The sweep lives in
`crates/otto-agent-protocol/src/runtime/auto_close.rs`; the
`json_extract(meta, '$.source')` index keeps both the lookup and the sweep
off a full scan.
