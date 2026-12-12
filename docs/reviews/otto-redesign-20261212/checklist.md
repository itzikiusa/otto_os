# Otto workspace redesign and reliability

Started 12 December 2026 at bc417aee5. Checks use disposable local fixtures. No installed app changes, credential copying or live sends were part of testing. A completed box requires evidence. Open targets and field checks are listed at the end.

[Open the 40 desktop previews](gallery.html) · [Minimal icon](icon.png) · [Combined verification](verification.md)

## Local verification by area

Completed boxes record local test evidence. The installed desktop build, paid accounts, real posting, a second Mac and physical phones remain outside these tests. The entries below cover related discoveries, with the full issue lists in each linked report.

- [x] [Queue](queue.md) · Checked 107 library and 31 integration cases in the combined run. New tests cover five ACP adapters, quoted reply IDs, duplicate completion, abandoned approvals, interrupted dispatch, stop, attachment limits and restart.
- [x] [Composer](composer.md) · 142 units and 10 cases per browser engine. Also fixed unsaved early typing, queue previews, bounded attachment retention, ignored selection, Ctrl/IME and emoji shortcode issues.
- [x] [Slack](slack.md) · 72 UI checks and 8 browser cases. Removed ineffective permanent grants and fixed which thread Activity opens. Posting as a person still requires explicit consent. The original prompt source is unknown.
- [x] [Diagnostics](telemetry.md) · 59 checks. Added system and app resource readings and time and module filters. Fixed failed refresh losing data and edits.
- [x] [Reading](reading.md) · 36 mobile and tablet cases plus desktop paging, embedded view and child navigation. Measured the same line through rotation, image growth, keyboard opening and delayed responses.
- [x] [Files and inspector](files.md) · One owner per link, saved tab selection, independent scrolling, stable width and keyboard return. Includes terminal path links in secondary repositories.
- [x] [Accounts and effort](effort.md) · 18 mobile cases and the outbound effort sequence. Named profiles remain specific to a provider and account.
- [x] [Workers and goals](workers.md) · 124 focused UI tests, 15 browser checks. Includes pending approvals, long objectives, launch versus completion and provider-only work.
- [x] [Usage](usage.md) · 104 focused UI checks and 62 allowance tests. Automatic refresh, stale and expired data, named profiles, reset windows and zero versus missing counters.
- [x] [Git](git.md) · 370 unit tests and 54 browser cases. Commit, draft, staging, auto-fetch, history and search cases used disposable repositories.
- [x] [Agents and Connections](agents-connections.md) · 205 focused unit checks and 48 browser cases. Includes DB navigation, History retry, phone session actions, late responses and focus.
- [x] [Remote access and History](remote.md) · Tested a simulated second HTTPS origin, offline access and restored History selections. Reading a closed transcript stays read-only.
- [x] [Flows and councils](scale.md) · Ten waiting fake ACP workers at a barrier, eight approvals, one refusal, one cancellation and a separate judge. Includes restart, capacity, partial failures and worker order.
- [x] [Performance](performance.md) · Measured the indexed reader and bounded inbox with a production UI. Timed requests and measured ClickHouse, daemon and browser costs separately. See the open timing and memory targets below.
- [x] Rust gate across 52 crates, with nine changed crates linted. 10,541 passed, 214 skipped. One doc test passed and two were ignored. The first run had one Usage timing failure at 47.6 ms. It passed in isolation and on the full repeat without any changes to its 40 ms threshold.

## P0 · Trust the conversation and its data

- [x] ACP dispatch A → B → C exactly once, verify actual input, reconnect and daemon recovery. Cover partial/tool data, Stop, approvals, timeout, child wakes, late completion and explicit retry.
- [x] Reading position in structured, embedded and terminal chat. Measure the same line through streaming, prepends, delayed content, tabs, child return, resize, orientation and software keyboard.
- [x] Mobile effort selection above browser controls. Account-aware Persistent and default/unset across per-turn changes, queue, resume and model switches.
- [x] Open the clicked file on the first click. Unify inspector ownership, stabilize width, preserve files, hierarchy, filters, diff and line position. Keep previews safe.
- [x] Usage freshness, persisted scores, reset times, providers, accounts, missing values and partial failures. Check stale-response ordering.
- [x] Correct Waiting, Working and background activity. Track real progress and completion independently of launch.
- [x] Slack posting policy discrepancy. Respect explicit grants, denials and required outward confirmation. No live sends.
- [x] Git files before commit controls. Clear successful drafts and preserve failures or later edits.

## P1 · Follow work, return to it and operate it

- [x] Steer by default only with confirmed support. Keep explicit queue, blocked reason, edit, remove, retry and metadata.
- [x] Persistent objective and worker roster, native goals, Otto loops, flows and nested children. Preserve return path, pending approvals and draft.
- [x] Per-machine, workspace, pane and thread state. Preserve selection, attachments, preferences and navigation across history and stale responses.
- [x] Keyboard path through create, folder, provider, approvals, workers, files and back. Focus return, safe shortcuts, IME, emoji, RTL and LTR code.
- [x] Ten workers at a barrier, capacity and synthesis accounting, failures, retry, restart and cancellation.
- [x] Review performance hotspots, measure 100k turns, 10k inbox, seeks, memory, idle CPU, frames and inactive work. Compare to <10 ms and <500 MB targets. Check telemetry and ClickHouse.
- [x] Remote Otto connection with isolated origin, identity and safe return to local.

## P2 · Consistent workspaces

- [x] Ten selectable, persistent app layouts and themes with real previews across pages, stable navigation, contrast, reduced motion and transparency.
- [x] Cleaner left and right sidebars, one action hierarchy, simplify session menu.
- [x] Consistent Connections with one or several sessions. Review other pages for drift.
- [x] Minimal Otto mark and desktop icon assets.
- [x] Headless evidence for light, dark, narrow, touch, landscape, tablet and RTL. Run scoped Rust tests, UI check, units, isolated Playwright and changed-code gate. Document failures and untested cases.

## Additional findings and verification

Record new issues here as they surface.

### Findings during reproduction

- [x] Agents lost 596 px on WebKit and 322 px on Chromium when the keyboard changed the window. Threads lost 170 px after image growth on Chromium.
- [x] Both Files and the Threads inspector consume one link. Structured workspace resolution consults only PTYs.
- [x] Codex validation drops efforts above xhigh. Default does not clear its pin. Model availability must follow the selected login.
- [x] Queue edit loses execution settings after reconnect. Failed steer drops the edit cache. IME can reopen shortcode suggestions.
- [x] Codex goal events are discarded. Several subagent commands are classified as launches. Interrupted launches stay active.
- [x] Usage file modification time can pick stale samples. Refresh failure clears good values and navigation leaves summaries cached. Remaining bars show used values. Resume can choose another account or window.
- [x] Git unmount races draft persistence. Last-file uncheck fails, bulk exclusion is quadratic, paged searches arrive late and deep history loses position.
- [x] Single Connections tab disappears. Prompt classification mistakes prose for approval and misses prompts after idle. Stale list responses overwrite newer socket updates.
- [x] Mandatory Slack prompts offer ineffective Always, rule scope is ambiguous, and session grants can target an incompatible session type.
- [x] Port 5173 misroutes remote requests to the local daemon.
- [x] Council seats inherit a display limit. Worker admission skips the configured limit. Flow counts include waiting states.
- [x] The inbox can eventually mount every row. A 500-session server cap hides older history.


### Added during integration

- [x] The terminal and master/detail view could take focus from Notes or a file on resize. Desktop and phone-width browser tests confirm focus and selection survive.
- [x] History row placeholders counted a phone separator twice, shifting the selected row. Four mobile regressions passed.
- [x] Closed terminal History entries start a process when opened for reading. Provide a read-only view and explicit Reopen.
- [x] A keyboard blur moved Jump to latest by 26 px before the tap finished. Isolated iPhone and Android regressions passed.
- [x] The last council workers could disappear from the synthesis prompt at 24 KiB. Reserve room for each response.
- [x] Opening or marking 100,000 turns read could load every turn. Targeted indexed-history test passed.
- [x] Runtime task notices replayed a quadratic search. An indexed pass on 2,000 matching cards reduced median time from 25.67 to 2.47 ms.
- [x] Verify switching layouts in Threads restores the correct rail on exit. Check all preview images and scheme-specific accent contrast.
- [x] Verify the command bar keeps focus when a terminal attaches, and DB actions follow the active tab.
- [x] Retest account label spacing, missing counters and the minimum touch target on Usage.
- [x] Confirm updated queue and History types pass the integrated TypeScript check.


### Additional issues from end-to-end checks

- [x] A Claude agent-origin turn could accept Steer and discard a message. The browser now queues for this interval. The original failure and all eight runtime checks passed after the UI fix. The Rust gate covers the daemon guard.
- [x] View changes replaced an expanded project summary with nothing on compact Changes. Restored the summary and tested it after a local commit and desktop-to-phone resize.
- [x] The layout switch in a folded Threads view incorrectly restored Atlas navigation over Studio on exit. Transient folding is now separate from each layout's saved value. A formerly failing test confirms the top bar stays in place.
- [x] Fixed three stale test assumptions. The terminal check now confirms before terminating its disposable process. The six panel tests target the current picker and tabs. The Threads tests check the actual two-line inbox and compact worker tabs.
- [x] A landscape keyboard left 0 px for chat. Opening the composer and jumping to the latest line now keep reading space in the emulated device matrix.
- [x] Four usage and account cases needed separate handling. A missing counter looked like a zero, a mixed provider could show the previous account, an expired reading showed a percentage, and a cost-only packet implied zero tokens.
- [x] A date-presence query paid the cost of finalizing token records. Three probes now use raw dates. Duplicate, corrected, expired and rollback fixtures show why canonical token totals still need deduplication. See [ClickHouse evidence](telemetry.md).
- [x] Reading short archived threads could mutate their activity timestamp and reorder the inbox. Reading 40 different conversations rebuilt the filtered list 40 times with no filters. Verified unchanged order and zero redundant filter passes.
- [x] A long scroll to a distant search result mounted 418 rich rows. Instant distant jumps reduced that to 21, with a 7 MB increase in sampled Chromium RSS instead of 62 MB.
- [x] WebKit sometimes painted Send at 32 × 24 px while loading styles. The first display now waits for the conversation layout. All 12 repeated iPhone and iPad portrait and landscape checks passed at 44 × 44 px or larger.
- [x] Copying a long conversation could silently omit older pages. Both the menu and copied text identify excerpts. A new browser test checks that copying deliberately loaded pages makes no older-page requests. Reading a closed council seat or unopened thread for copying no longer loads a live subscription or synchronizes the draft.
- [x] Queue ran 3.7 px beyond the right edge on iPhone. At 320 px the keyboard left only 18 px for typing and hid the model button. After reducing the visible chip labels, the text area has 282 px and the model control has a 44 px target. The access warning remains visible.
- [x] The shared inbox failed to recover on Retry because Scratch retained its original error. Retry the same global request once and check both empty lists recover.
- [x] The toolbar had grown to 12 top-level commands. Group desktop destinations under Open and move Customize view under View. Verify the nine-command ceiling on the default toolbar and retain keyboard access.
- [x] Two tests attempted to load Vite source modules in production. Use visible controls and verify all three mock provider statuses on close. Check that revisiting an expanded group preserves its state through Settings.

- [x] An approval received just after startup was invisible on a phone. The live event now invalidates both the shared response and any read in flight. Checked with a real local MCP bridge, including a second client update and a late reply in the unit fixture.
- [x] After answering a worker with Shift+Tab and Enter the keyboard cursor was lost. Restore focus to the parent draft without interrupting a user who has moved on. Verified five consecutive runs.
- [x] The minimap highlighted a neighboring question after loading older turns. Its scroll target and cached positions could disagree. Keep the selection while the scroll position is unchanged and release it on scrolling. Check stepping near the end and input method shortcuts.
- [x] Cancelling a pending provider change modified an unbound draft and raised Svelte warnings. The owner now cancels the switch. Two repeat phone runs had zero ownership warnings.
- [x] Layout commands displaced frequent shortcuts. Restore the command ordering and check search, Enter, Escape, right-to-left hints and persisted layout.
- [x] A test for closing terminal tabs incorrectly counted the separate private terminal. Check both the closed tabs and survival of the private terminal.
- [x] Review fixtures were missing cross-workspace thread reads. The keyboard creation fixture also lacked provider capabilities. Use the correct endpoint and check the first outgoing request with a named account, Astra Persistent and a mixed Hebrew, Arabic and emoji draft.

- [x] A second stale reply could bring an answered question or old Working timer back into the inbox. A new visit could also skip loading the current request. Both unit tests failed before the fix. The inbox now ignores an older snapshot and discards responses from past visits. The final production rerun passed 33 desktop and 12 iPhone tests.
- [x] The opt-in runtime benchmark depended on development module imports, used a stale inbox route and silently skipped offscreen rows. Run it against the production preview and require all ten switches. Verify desktop and throttled phone typing.
- [x] Record first-use delays in slash and mention menus separately from plain typing. See the [frame timings](performance.md#typing-and-search).

### Open targets and field checks

- [ ] Under 10 ms across warm opens. The combined build reached 7.1 ms median and 7.7 ms p95 on Chromium. WebKit measured 23 ms median and 24 ms p95. Removing automatic focus still took 12 ms and hurt keyboard use, so focus stays. Cold startup and the paint callback are separate.
- [ ] Under 500 MB for a complete running desktop app. Physical memory for the measured processes was 365 MB in the latest Chromium run, and their summed RSS was 881 MB. The measurement excludes the packaged shell, browser parent and GPU.
- [ ] Physical phones, installed macOS build, a second physical Mac and real providers. The handoff limits this pass to isolated headless checks and fixture accounts.
- [ ] Confirm the exact original Slack prompt from its audit entry. Personal actions keep one-time consent and provider prompts remain separate.
- [ ] Eliminate every use of ClickHouse `FINAL` in token accounting. A simple additive view miscounted replays and corrections. The diagnostics views and three date lookups avoid it. See [the accounting experiment](telemetry.md).
- [ ] Match the original ACP provider, version and terminal response to the specific field incident. Five fixture adapters passed. The original trace was unavailable.

## Release review on desktop, phone and tablet

The first inspection used 63 entry routes and Settings sections at seven sizes. No document extended past the viewport. Some controls still clipped inside their own containers. The focused checks below use WebKit and Chromium with disposable fixtures. Live services, hardware keyboards and physical devices need separate verification.

### P1 · Lost controls and misleading state

- [x] The Home background obscured desktop navigation. Keep the composited background inside Home.
- [x] An unsent phone API request disappeared behind Collections, including when the list failed. Restore the draft on return and provide a resume action. Verified across nine device profiles.
- [x] MCP asserted a policy it could not load. CI and Scheduled Tasks claimed cached results after a first failure. Distinguish unknown policy, initial errors and refresh failures. Pause excludes unavailable agents from both the confirmation and the operation.
- [x] A first menu could appear offscreen under reduced motion. A 0.01 ms duration activated position transitions on otherwise static elements. Disable them and measure menus independently of the previous position. Verify first-open Connections, Workflows actions and Git account controls in nine profiles.
- [x] Narrow Git headers lost the active tab and add button. Check eight repos at 1025 through 1440 px in both directions, plus the long-branch and stability cases.
- [x] On phones, similar Git paths hid filenames and the diff started far below duplicated controls. Keep the basename and reduce the review header.
- [x] The agent launcher hid its target and used Chat for two modes. Show the workspace and folder beside Start, identify a new Thread and keep the provider badge inside the card.
- [x] IDE Tools could briefly cover the editor before styles loaded. Settings overflowed in portrait and landscape. Verify hidden panes and a reachable final setting with a pinned footer.

### P2 · Fit, speed and discoverability

- [x] Git filters protruded from 22 px controls, workflow filters were 20 px and Kubernetes pod names lost their distinguishing suffixes. Exercise the labels and targets on nine phone and tablet profiles.
- [x] Search for Workspace layout or a named layout in Settings. Label each choice by navigation style.
- [x] Show plan balances before local history setup on narrow screens. Increase the touch area for Retry and Home time windows.
- [x] Defer the editor bundle until a project opens. Remove three redundant editor reconfigurations and six repeated stylesheet rules on a warm return. Open collapsed roots explicitly in tests.
- [x] Correct the tray test lint, expanded-root assumptions and the pane test's premature measurement during an opening frame.
- [ ] The ten looks share two navigation families. Compare three distinct task flows for focused reading, multi-agent triage and code review. Keep the layout chooser stationary while previewing, with consistent scheme previews.
- [ ] Reduce repeated checkout details, distinguish failed collections from empty collections, and keep recovery actions close to missing folders and unavailable integrations.
- [ ] Simplify the automation labels and make testing an unchecked connection easier to find. Keep offline guides above an unavailable video and use phone-specific IDE instructions.
- [ ] Verify whether WebKit resize notifications on initial wide-tablet mounts correspond to visible movement on hardware. The geometry sweep alone cannot establish that.
- [x] On small phones, New thread and Attach were too small, a long command could push Copy offscreen and a synthesized mouse movement interrupted long presses. Expand targets, wrap commands, preserve the working directory and track the initiating pointer. Let long titles use two lines.
- [x] Announce All workspaces alongside the selected workspace. Name the unavailable language server in the IDE. Keep the Git comment composer in view when a tap interrupts scrolling.
- [x] The combined production rerun passed 21 desktop cases and 54 phone and tablet cases, including first menus, effort levels, API drafts, filter labels and pod names.
- [x] Git’s phone file menu lacked the navigation import. Tap Open in IDE and verify the selected filename in the destination on four phone and tablet profiles.
- [x] The PR menu test lacked the phone state. Keep up to nine actions even with a failed check and preview links by grouping multiple external destinations under Open. Test both variants.
