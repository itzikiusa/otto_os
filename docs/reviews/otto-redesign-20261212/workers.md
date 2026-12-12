# Threads goals and delegated work

## P0 · Stop reporting work that never started or already ended

- [x] A follow-up sent while Claude was reporting a completed background job could disappear. The isolated daemon trace showed a steer acknowledged inside the agent's own turn, followed by a terminal event and no answer. The fake provider models this turn by ignoring interleaved input. The composer now queues in that specific state, and the daemon also guards older clients or a race with a turn change. Normal user-started Claude turns retain Steer.
- [x] The Codex driver treated unknown collaboration tools as launches. Listing, messaging, waiting and interrupting workers now update known receivers. An interrupted or failed launch settles its own card. A successful launch stays separate from the child's eventual result.
- [x] Codex can send a `subAgentActivity` item after the parent becomes idle. It now updates the worker without starting another parent turn. A named start can establish a worker independently. Duplicate notifications and later launch results for that receiver reuse its card.
- [x] A provider-session update with the last background task removed omits the list. Several panes then fetched old tasks from the session row. They now honor the newest full state, including an empty list, and suppress background work on closed sessions.
- [x] An old completion could hide a resumed worker or close another worker with the same title. Task identity and start time now take precedence. A child waiting on approval stays visible as **Needs you**.
- [x] A cached child's pending request or running turn could override a newer completed session row during replay. The newer sequence now wins. Selecting the most recent answer also avoids sorting turns and rescanning every message for each empty turn.
- [x] The Antigravity roster dropped the reported phase and model. It now preserves both and recognizes terminal phases even if the provider did not mark a worker killed.

## P1 · Keep the goal and workers in view

- [x] Native Codex goals survive replay, reconnect and compaction. The goal disclosure shows the full objective, state, active step, reported counters or missing progress, and pending requests. A provider clear or native thread replacement removes it. Secret masking includes goal text.
- [x] Workflow steps link to their run's criteria and include the full assignment when the pinned goal definition is available. Flow roots show their objective and a direct link to the monitor's worker list. The count excludes the root and deduplicates session IDs.
- [x] **Delegated work** includes linked descendants and native cards without counting prose claims, flow workers or council peers again. It exposes reported progress, model, outcomes and errors. The roster opens real linked sessions and native task details. Arrow keys, Home, End and Escape work on its rows.
- [x] Returning from a child keeps the parent's draft and explicitly expanded child rows. An initial test caught the short-screen layout hiding the only worker in landscape. The corrected default keeps that row visible. A keyboard resize cannot change the initial fold.
- [x] Shared task results now invalidate when details change even if the one-line preview is unchanged. Parent prose updates no longer rebuild the entire native roster. Matching terminal notices on replay used to copy and search all prior cards for each notice. It now indexes them once.

## Verification

| Check | Result |
| --- | --- |
| Codex app-server schema generated locally with CLI 0.177.3 | Verified goal and collaboration shapes without provider credentials |
| `otto-agent-protocol` grouped tests covering Codex, ACP, queue, steer, timeouts and persistence | 107 library tests and 31 integration tests passed. These overlap the queue report. |
| `otto-core` event round trip | 1 passed |
| Eleven focused UI unit files covering goals, task identity, replay, delegation, children, task stops, composer state and projection | 124 passed, no skips |
| `desktop-threads-runtime.spec.ts` on an isolated daemon with fake providers | 8/8 passed, including the 4,000-token stream. Reproduced the missing Claude reply with `bg 2` followed by `agent 2`. With the UI fix the existing test passed on the same 14:37 daemon build, including the nested card, result, reopen and delete. The server regression `claude_steer_during_its_own_turn_waits_in_the_queue` runs in the subsequent Rust gate. |
| Playwright with mock data, Vite and one worker | 12 phone cases passed across WebKit iPhone portrait, SE and landscape, and Chromium Android. Three Chromium desktop cases passed. The tests cover mixed RTL and long objectives, keyboard travel, live clearing, nested workers, child return, draft retention and split opening. |
| Native roster replay microbenchmark with 2,000 completed cards and matching notices | One warmup and seven measured iterations per version. Median 25.67 ms at `bc417aee5` and 2.47 ms after indexing. Both returned exactly 2,000 rows. The measurement excludes rendering and transport. |

## Limits

- The native goal display is read-only. Provider-managed goal editing stays with the provider. Workflow and flow controls use their existing run actions.
- A provider that sends only prose has no structured goal or worker count to display. The roster uses available worker details and existing child projections, avoiding a subscription to every historic child.
- Browser checks used mock sessions or an isolated daemon with fake providers and emulated devices. They did not exercise a live provider account, physical keyboard, workflow execution or a real flow. The integrated build and full gates are tracked in the main checklist.
