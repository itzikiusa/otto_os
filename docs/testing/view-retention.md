# View retention

A renderer can be discarded independently of the work it displays. Switching modules must leave the terminal process running, retain unsaved edits and return readers to their previous position. The test fixture uses a temporary notes file, a shell in an isolated daemon and two synthetic threads with the same file path in different workspaces.

## Limits and ownership

| Surface | What stays available | Retention limit |
| --- | --- | --- |
| IDE | The open file owns the draft. The editor can reconstruct undo, selection and scroll state. | One editor per visible pane. The IDE keeps up to 12 recent tab states per editor, each up to 512,000 document characters. The window cache also holds up to 12 serialized states. Dirty drafts outlive renderer eviction. |
| Agent terminal | The daemon owns the PTY. Reattaching after eviction requests its current snapshot. | A window parks up to six engines for five minutes, with up to 500 scrollback lines each and a combined 16 MiB cell estimate. Parked engines release WebGL. |
| Structured thread | A parked projection retains recent messages, with separate reading positions for up to eight panes per thread. Live readers disconnect when released. | Up to ten inactive projections, falling to five above 256 KiB of estimated payload, and a combined 24 MiB ceiling. The cache drops an oversized projection on close. |
| Thread inspector | A read-only source tab keeps its scroll position and selected file. A preview can retain its own media or frame state while another tab is selected. | One active source reader and zero hidden source editors. Closing the inspector releases its visited surfaces. Its file tab key includes daemon, workspace and session. |

The terminal estimate uses 48 bytes per cell across both the normal buffer and the alternate screen. Two 300-column terminals holding 550 normal rows and 50 alternate rows each use an estimated 17,280,000 bytes. Counting just their alternate screens would charge 1,440,000 bytes and incorrectly keep both. The production budget also applies to a single oversized terminal and to output parsed while detached. These estimates cover selected cache contents. Browser heap, GPU allocation and native process footprint differ.

On an account change the window drops idle terminal connections, find queries and parked thread projections. An old pane closing after that signal cannot reinsert its engine or projection. The idle and hover prefetchers check the current account and route access again immediately before importing a page. A requested navigation still uses the normal router.

## Local regression checks

From `ui/` with the isolated Playwright harness and an available slot, run the focused tests below. Use a different free slot when another process owns 43.

```sh
npm run test:unit -- unit/termPark.test.ts unit/runtimeLiveSyncAndScroll.test.ts unit/apiClientPerf.test.ts unit/prefetchPlan.test.ts unit/threadsInspectorMobile.test.ts

OTTO_E2E_SLOT=43 OTTO_RETENTION_EVIDENCE=1 OTTO_TASK_THEME=light OTTO_TASK_SCREENSHOTS=1 \
  npm run test:e2e -- --project=desktop-browser --workers=1 e2e/desktop-view-retention.spec.ts

OTTO_E2E_SLOT=43 OTTO_RETENTION_EVIDENCE=1 OTTO_TASK_THEME=dark OTTO_TASK_SCREENSHOTS=1 \
  npm run test:e2e -- --project=desktop-webkit --workers=1 e2e/desktop-view-retention.spec.ts
```

The normal run exercises two switches. Evidence mode repeats eight times and prints one JSON record per surface after two animation frames. Chromium collects garbage before reporting JavaScript heap, backing storage, document and listener counts. Both engines count mounted editors, terminals, frames and document elements. Compare like surfaces after warmup. Shell output and newly loaded modules both increase memory during the first cycles.

The browser test simulates the identity invalidation signal with unchanged daemon credentials, verifies a new socket and checks a shell-local value that only the original process can return. The editor must still be dirty, the temporary file must be unchanged, and Undo and Redo must work. A second test switches inspector tabs and closes and reopens the inspector. A third holds a file read open and observes DOM changes during a workspace switch. No previous file body may appear alongside the new thread.

A fourth test signs in as two different editors in separate workspaces of the temporary daemon. The second sign-in must never show the first editor's thread, workspace or unsent draft, even during loading. The thread index resets all cached lists and freshness markers on identity change. `unit/threadsRuntimeUnread.test.ts` holds old list and detail requests across the transition and checks successful and failed responses.

These checks complement the [session continuity tests](session-identity.md). For restart coverage run `cargo test -p otto-sessions --test persist_restart` and `cargo test -p otto-agent-protocol --test it runtime_holder_survival::` in the root workspace. Native WebView memory and an installed app update require separate verification.

## Observed retention

In the December 14 local comparison, 12 switches per flow left a hidden source editor behind another inspector tab in every baseline observation. The updated reader left zero. Chromium's median whole-page element count in that state fell from 918 to 542, its DOM listener count fell from 333 to 278, and its post-collection JavaScript heap fell from 36.71 to 36.35 MiB. WebKit's element count fell from 912 to 542. These measurements motivated releasing the hidden reader while keeping the existing editor, terminal and thread budgets.

A longer Chromium run alternated the editor with the shell and the thread inspector with another tab, a closed panel and Help. It kept terminal output unchanged between the first and final visits. Across 48 cycles, each surface had constant node and listener counts during cycles 40–47. The post-collection JavaScript heap range within that window stayed below 0.12 MiB per surface. Median heap was 0.225–0.344 MiB higher than during cycles 20–27. Treat these observations as a local reference, since development tooling, typed output and browser versions affect whole-page memory.
