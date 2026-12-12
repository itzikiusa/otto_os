# Structured Threads queue and steering

## Failures and coverage

- [x] A bridge returning a quoted decimal JSON-RPC ID left B and C waiting indefinitely. The fake agent sent partial text, a tool, a permission request, then two copies of the same success. The old code timed out after 15 seconds waiting for B's permission request. ACP now matches only the exact decimal echo of an outbound request. Provider permission, question and client request IDs keep their own types.
- [x] A provider could end its turn after asking permission. The timeline canceled the question but the ACP driver retained a hidden wait, blocking settlement of the next autonomous turn. The driver now clears abandoned requests at terminal response, autonomous completion and process exit.
- [x] Grok could interject during approval and lose an effort change on an interjection. ACP steering waits in the queue when approval is pending or the effort differs. Any provider that is stopping queues the follow-up. No new steering capability is assumed for a provider with no native steering command.
- [x] A deferred Steer used to replace a queue ID and move the message behind later prompts. Keep it in place with its ID and settings. Interrupt still sends it first.
- [x] A stopped agent could be started by a later child reply or question. Leave the reply queued until a person sends a prompt or revives the agent.
- [x] A 16 MiB event backlog limit could discard the SQLite queue row even though queue admission allows 64 MiB of attachments. Account for attachments separately from events while keeping both budgets bounded.
- [x] A daemon exit between dispatch and recording removal could repeat a prompt on restart. Before each queued dispatch, mark the persisted message for review. On recovery the uncertain message waits for an explicit Retry and later messages can proceed. Ordinary connected clients retain the existing queue until the attempt resolves.
- [x] Grok could interject despite a Plan mode change. Both ACP steering paths must queue the mode change.
- [x] Normalizing a prompt copied all attachment bytes even when the model and effort were already trimmed. Manual delivery copied the entire prompt again to change delivery mode. Borrow already-normalized input and pass the delivery override separately.

## Evidence

The initial filtered Rust suite passed 13 existing queue tests. New regression tests failed before the fixes on the quoted ID, stale approval, Grok interjection and changed queue ID. Two further tests reproduced a child starting a stopped process and a rejected 16 MiB queue snapshot. The first multi-adapter test also incorrectly assumed a snapshot while replay events were available. A one-event replay ring now forces the intended snapshot.

The driver fixtures launch the local fake stdio agent against the five ACP adapters Gemini, Agy, Grok, opencode and Muse. The transitions use provider-generated requests and the final echo to check ordering. The reconnect test reads a second client snapshot during B. No visible UI is required for dispatch. Restart coverage also uses the process-holder fixtures for Claude, Codex, Gemini and Agy.

The grouped check `cargo test -j 2 -p otto-agent-protocol --lib --test it -- codex::tests acp::tests queue steer handshake_timeout silent_turn persister --test-threads=2` passed 107 library tests and 31 integration tests. All eight ACP queue cases passed, including cancel after stall, an adapter crash, duplicate completion and deferred steering. The four-provider holder restart test passed. The storage tests confirmed the attachment name was durable and that the guarded prompt waited for Retry after reopening the store.

A further 10 targeted integration cases passed on the same test binary. They cover background subagents and pending approvals across restart, child interruption and parent closure, autonomous Agy turns, approval routing and round trips, Codex interruption and the provider retry watchdog.

The final grouped check `cargo test -j 2 -p otto-agent-protocol --lib --test it -- acp::tests queue steer handshake_timeout silent_turn persister council_ concurrent_peers synthesis_waits fresh_context reopen_ --test-threads=2` passed 84 library tests and 46 integration tests. It covers Grok Plan changes and borrowing normalized prompts. These counts overlap the earlier run. The shell wrapper hit a reserved variable after Cargo finished. A direct rerun of the built binaries passed all five targeted library and nine integration checks with exit code zero. Earlier shared builds briefly failed on in-progress linked-thread creation, council and reopen edits. The completed runs include those changes.

The production line-count check and scoped rustfmt checks passed. This is a focused runtime check. The main workspace checklist tracks UI and workspace-wide checks.

## Scope

The reported ACP adapter and exact terminal response remain unknown. Tests use temporary accounts, SQLite stores and fake providers. No installed CLI, account credentials, live Otto session or physical device was used. A restart during a queued write cannot establish whether the provider accepted that input. Otto asks the person to inspect the conversation before retrying.
