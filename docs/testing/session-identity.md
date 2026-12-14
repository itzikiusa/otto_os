# Session identity across Agents and Threads

A person can open two panes for one session. Each pane has its own reading position. The session owns the running work, draft and queue. Count the session once. A delegated worker has its own session ID and counts separately from its parent.

| Session | Agents and tiles | Home and History | Reconnect |
| --- | --- | --- | --- |
| Terminal | A session tab refers to the PTY session ID. A plain shell exposes the terminal. | A waiting terminal uses the Home row `session:<id>`. Archived sessions belong in History. | A returning pane attaches to the existing session. Opening a view should never submit input. |
| Terminal with a transcript | Chat and Terminal share one session ID. Eligible agents can open in Threads. A handoff changes `meta.surface` and keeps the provider session and ownership. | Home routes a waiting Threads conversation through `thread:<id>`. Its surface determines where to find it in History. | A draft stays with the conversation. Switching layout retains the current worker and split arrangement. |
| Delegated worker | `meta.parent_session_id` relates worker and parent. Grouping, filtering and opening a second split preserve the worker ID. | A worker can move to History while its parent stays live. The waiting worker retains its own action target. | The worker stays selected and its composer keeps focus while the event connection recovers. |
| Structured thread | A thread tab uses the runtime session ID. Agents embeds the same conversation, queue and approval controls as Threads. No terminal switch is offered. | Home de-duplicates a waiting runtime ID against listed threads. The approval opens the matching thread. Agents includes closed runtime rows in History when threads are shown. | Replaying state preserves an unsent draft and a queued message. Only an intentional send or queue action submits a prompt. |

The first visit to another normal view can reuse a reading anchor from the same conversation. An existing pane keeps its own position, including an explicit return to the latest message. The in-memory cache stays bounded to eight views per conversation. Eviction or application exit can clear anchors.

## Comparing edits in Session overview

Open two agent conversations, then select **Agents → Sessions → ⋯ → Session overview**. The sheet compares successful edits and writes or completed top-level file changes from the last 15 minutes. Only records already loaded in the current window count. The sheet displays how many conversations it can compare. It reads no additional transcripts.

Otto groups each file once per workspace and local checkout. When it has no repository metadata, sessions must share the same working folder. An overlap means two recorded patches wrote at least one common line number. Lines may have shifted since the edits. Changes outside the overlapping lines, missing patches and deletions without added lines can still appear as a shared file. Shell commands, unopened conversations, remote paths, evicted history and edits from other tools can escape this check. An empty result gives no assurance that the checkout is conflict-free.

**Compare edits** displays the patch records and links to each session. **Copy coordination note** copies a short note with the relative path and session titles. **Open thread draft** opens Threads for future work. In Git projects, choose **New worktree** in the checkout menu. Opening this draft sends no prompt and leaves existing sessions in place.

## Recover one recorded edit

Open **Agents → Session overview → File checkpoints** with a loaded conversation. Choose an edit and one change, then **Preview restore**. Check the full path, owner, turn, current lines and proposed replacement. Otto looks for the session in the run’s checkpoint summaries for up to two seconds. A reset, missing permission or timeout can leave the reference unavailable. **Copy reference** includes the local path and identifiers. **New thread draft** opens an unsent draft in the checkout. Neither action applies a patch.

Approval saves recovery copies in Local History with session, turn and tool references. The normal IDE save checks the previewed hash. A changed file, unsaved IDE draft, conflicting recorded edit, repeated text or missing context blocks the operation. Later recorded edits that could shift the selected lines also need manual review, even if the text still matches. Other lines stay in place. The action cannot undo messages, pushes, deployments or workflow effects.

This tool covers loaded local edits with complete, supported patches in the current workspace. It requires Local History and a writable text file up to 2 MiB. New files, deleted files, rename operations, moved hunks and partial records require manual review. A draft is a fresh conversation. Copy the reference if you need it there.

## Regression checks

From `ui/`, use the isolated Playwright daemon with the local fake Codex binary and inert shell fixtures.

```sh
npm run test:e2e -- --project=desktop-browser --workers=1 e2e/desktop-agent-checkpoints.spec.ts e2e/desktop-edit-overlap.spec.ts e2e/desktop-session-identity.spec.ts e2e/desktop-agents-chat-pane.spec.ts e2e/desktop-agents-thread-pane.spec.ts
npm run test:unit -- unit/agentCheckpoint.test.ts unit/editOverlap.test.ts unit/conversationPosition.test.ts unit/runtimeLiveSyncAndScroll.test.ts unit/threadsRuntimeFollow.test.ts
```

The identity spec checks the worker in Chat, Terminal, tiles, Threads and History. It follows a structured approval through Home, stops a held fake turn and counts prompt requests and queued replies. It closes the browser’s event socket and waits for its replacement to open. It also reloads the page with a structured draft and queue. Those checks cover browser reconnect. Daemon recovery, native updates and live provider behavior need separate verification.
