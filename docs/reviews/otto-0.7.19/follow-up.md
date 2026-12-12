# Additional findings

These are follow-up review entries, including coverage gaps and test fixes. Some address different failure modes in one control. They are separate from the original 260 requests.

## Second review · 136 entries

1. **ACP and releases** · Provider swaps could retain the previous named login in Settings.
2. **ACP and releases** · Invalid Last-Modified dates could break rendering.
3. **ACP and releases** · Last-Modified could allow stale authenticated profile catalogs through browser caching.
4. **ACP and releases** · The late workflow version echo masked shell command failures.
5. **ACP and releases** · A run could change during retry preflight.
6. **ACP and releases** · A retry POST could finish before Actions showed its new attempt and prematurely stop the watch.
7. **Connections** · The desktop row menu could obscure the last four pixels of long metadata. The hover/focus state now reserves the shared button width. The desktop long-host regression passed.
8. **Connections** · A library session close skipped the workbench guard for unsaved edits. Both paths call the same guard. The initially loaded library now defers the sessions strip and SFTP browser until needed. The Connections bundle measured 34.6 KB against 36.8 KB in build5.
9. **Connections** · A filtered Vertical view kept the selection internally while showing the previous record at the top. It now aligns the selected header after layout. The test requires 90% of that heading in view.
10. **Connections** · The action bar for selected records could expose only part of Delete on a phone. A compact Actions menu now keeps all selection controls fully on screen. The browser test measures the visible bounds of each button.
11. **Connections** · A Count rows preview could follow a changed destination during a confirmation. The preview is bound to the frozen scope and canceled on stale settings or scope. The unit test counts requests.
12. **Connections** · The old network test expected a newly saved profile to retarget the current session automatically, contrary to the picker’s explicit-selection behavior. The test now verifies the session is unchanged, explicitly chooses the new endpoint, and verifies selection and the original conflict and status flows.
13. **Connections** · Small mobile query-variable inputs could shrink to nothing beside type and escape controls. The form now wraps with a full-width name and finger-sized inputs.
14. **Daily** · Git's detached cache invalidation middleware dropped the caller's task-local credential. A real new-worktree setup in a throwaway repository failed with HTTP 403 for an onboarded person. Wrapped the existing spawned future in carry_request_credential, preserving the permission gate, root restrictions and detached cancellation behavior. Added a Rust middleware test for a person, a restricted agent and an unscoped request. The existing cancellation test still checks the status cache generation.
15. **Daily** · A stale draft save acknowledgement or old GET could replace newer input. The writer now keeps unsaved text and reports a missing revision increment. Corrected the browser fixture to implement draft revisions and conflicts.
16. **Daily** · An unloaded conversation could leave both shell attention indicators set if the terminal event arrived without a later provider update. The shell now handles that event directly.
17. **Daily** · Initial list reconciliation read snapshots for all waiting child rows, duplicating the view's reads. Reconciliation now updates already observed rows. The inbox unit uses 200 unseen rows. A separate 20-child exercise by the scrolling owner confirmed exactly 20 reads.
18. **Daily** · An unchanged file tab could display a newly generated report's old content indefinitely. Explicit selection now rechecks the document and retains the active reader and position for unchanged content. Changed reports restore their source position too.
19. **Daily** · A narrow Preview or Source action disappeared after keyboard activation. A single persistent action keeps focus when its label changes.
20. **Daily** · A selected provider becoming unavailable could make all enabled radios unreachable by Tab. The first available radio now accepts focus. Sending still requires an explicit valid choice.
21. **Daily** · During a slow folder check a changed account, folder or message could be lost or sent under a different identity. The form becomes inert while checking and submitting. Cancel invalidates preflight before opening discard confirmation. The two session modes now retain separate account selections.
22. **Daily** · Long launch targets could obscure the provider and account on phones. The target gets the footer's full width on narrow screens. The mode control suppresses effort when the provider lacks it.
23. **Daily** · The narrow composer could wrap Send alone against the leading edge. Compact control spacing now keeps the final action at the trailing edge. The 320 px test checks position and unclipped model text.
24. **Daily** · While discarding an unsent opening prompt, ⌘Enter could start that session underneath the confirmation. The launch shortcut now yields to confirmation, composition and handled events. The delayed folder check regression test presses ⌘Enter on Keep editing.
25. **Daily** · Touch Return submitted the opening message despite having no launch hint. Touch Return now inserts a line break, as it does elsewhere in chat. A 320 × 568 browser test uses a touch-first mobile context.
26. **Daily** · Mock-mode approval decisions bypassed real shell event delivery and left a stale tab badge in the walkthrough. Mock emit now uses the real shell route with a typed event envelope. The approval test verifies the persisted waiting indicator before and after a decision.
27. **Daily** · Moving focus off a provider card by clicking its label broke horizontal arrow navigation. An unmodified left or right key on the containing sheet now resumes movement, leaving typing, steppers, other groups and nested surfaces alone.
28. **Daily** · A keyboard launch into an existing pane could leave the new shell without focus because that pane stayed selected throughout. SessionView now reacts to a different session in the same leaf and keeps the dialog and phone guards. The existing desktop-new-session-keys regression test passed twice consecutively.
29. **Paired sessions** · WebKit delivered portrait and short-landscape media changes separately. The intermediate state dismissed the local draft. Terminal controls now recognize short touch screens and keep the draft mounted through that transition.
30. **Paired sessions** · Submitting immediately after returning to portrait could hand off the old landscape grid. A captured trace printed 15 rows and 69 columns. A takeover now samples the pane before sending while ordinary input keeps its settled dimensions. The paired test rotates and sends immediately, then exercises five keyboard opening and closing cycles.
31. **Paired sessions** · A resize could reach the watch channel between snapshot validation and the grid read. The daemon now samples the channel first. A stale attempt requests a fresh capture and grid together.
32. **Paired sessions** · The independent review found missing emulator reply signatures. DECRQM, DECRQSS, OSC 4 and window size reports stay passive. Both a real xterm unit and a mounted browser terminal distinguish these from user keys.
33. **Git** · An older repository overview could win over a fresh status request and surface a draft under the wrong branch after a rapid checkout. Treat the overview as initial data. Order direct reads by request start.
34. **Git** · A delayed commit could clear an identical message on the other branch. Clear only the branch that submitted it.
35. **Git** · A removed remote or stale forge URL could still suggest a push and start failing push-target lookups for an unborn branch. Verify the remotes on unpublished branches. The offline module journey now completes without the two rev-parse failures.
36. **Git** · Folder controls could accept a second tap while the first stage write was changing their meaning. Disable affected folders and files until the index confirms the change.
37. **Git** · The Android landscape keyboard hint clipped the bottom of the primary button. Reserve space for the wrapped hint.
38. **Git** · Stage hunk and Discard hunk were small adjacent touch targets. Give each a 44px touch height.
39. **Git** · A text filter could leave the bulk Viewed action operating on hidden files. Use the same file scope across the tree, counters, diff and bulk action.
40. **Git** · The demo was missing branch tips and showed a load error. Populate refs from the fixture commits.
41. **Git** · Demo commit and push replies could refer to an old head. Use the fixture's current commit and status.
42. **Git** · The Git help still promised a watchable terminal for headless drafts. Document the actual background and streaming behavior.
43. **Git** · Non-persistent Claude drafts supplied usage outside the transcript tailer. Record one terminal total per Git PR or commit draft, keeping account and workspace scope. New tests cover duplicate result frames, zero and mixed-model costs, and replay of the durable journal with ClickHouse down. No prompts, paths or output are stored in the attribution row.
44. **Infrastructure** · A pending filter or viewport measurement could reapply a previous programmatic jump to the end of container logs. The list releases that target after manual scroll. The regression test scrolls to 600 px in a 190-line log and switches containers.
45. **Infrastructure** · A repeated Jenkins stage name could open another matrix branch in the console. Failure rows now ask Graph View for the exact JUnit node on demand and cancel a superseded request.
46. **Infrastructure** · One open Kafka cluster could put Close alone on a separate row on phones. Close moved into the header menu. Topic metadata yields space to the name at narrow widths.
47. **Infrastructure** · Read-only Kafka topic views still offered disabled write actions in secondary menus and could switch into a hidden Produce tab via a command. Both paths now honor the read-only state.
48. **Infrastructure** · Pending S3 presign and delete confirmations could re-read a new bucket or production flag. Both now use the original target. A pending download directory picker closes on navigation.
49. **Infrastructure** · A CSV preview that hit its display cap before an unfinished final record could suppress the warning. The parser continues scanning the bounded response without retaining more records. The unit test covers a capped, truncated preview.
50. **Insights** · The toggle hints described UTC periods even though the scheduler uses the daemon's calendar. The preview now keeps host dates unchanged and converts only the future boundary for a remote reader.
51. **Insights** · Config updates returned only the saved toggles and provider. That erased live attempt details until reopening. GET and PUT now return the same preview and status fields, while PUT sends only writable settings.
52. **Insights** · The agent controls used fixed minimum widths and the missing-skill warning could force its neighbors past the phone edge. The controls now shrink to fit and actions wrap.
53. **Panels** · Closing a desktop shell panel could briefly create a modal from the old row width and move focus into the first unrelated control. The shared detail pane now measures after layout before restoring a suspended sheet.
54. **Panels** · The narrow panel switch could lose the original toggle when its host unmounted. Focus recovery now recognizes the same control in the replacement header.
55. **Panels** · An auto-opened Marks editor lost its in-progress comment when the shell narrowed the page. Interaction now keeps Marks selected. Registered panes keep their content mounted while suspended, including an agent question during rotation.
56. **Panels** · The compact API picker repeated the method and the narrow name field cut off the generated label. The picker uses the safe path and one badge, and the name field uses a clear placeholder.
57. **Panels** · Matching hosts at 390 px pushed the active close button offscreen. The hostname now occupies its own row underneath the badge and path. Regression checks require both complete fixture hosts and the active close button in the viewport.
58. **Panels** · Automatically collapsing the API list during a failed load could conceal Retry. The list now remains available on error. Four mobile device profiles exercised this path.
59. **Product** · The Product tabs clipped Learnings at 320 px. Responsive padding now keeps all five visible.
60. **Product** · The selected studio checkmark clipped the longest example. A 320 px probe found no overflowing menu children after shortening the examples.
61. **Product** · Vault rows measured 30 px on a narrow screen. Phone and tablet navigation and the virtual list now use the same 44 px offsets.
62. **Product** · A ready LSP transport could report clean code before any diagnostics arrived. The IDE now tracks the first actual report independently and resets it on disconnect.
63. **Product** · A second background open could retry another request's failure without a user action. It now shares the pending read.
64. **Product** · Unresolved user paths could replace the Svelte-managed HTML boundary. They now lose their interaction attributes in place.
65. **Product** · A disabled voice provider could not be selected to see its setup instructions. Its editor now opens with generation blocked and no voice catalog call.
66. **Product** · A late voice catalog could override a preset picked while it loaded. It now resolves the most recent selection.
67. **Product** · Malformed reference rows could reach rendering, and correcting advanced JSON could close the field mid-edit. Both cases have regression checks.
68. **Product** · A hidden local diff performed work on every edit. Diff rendering now waits for the disclosure to open, and deferred Skills activity reduced the page bundle to 41.8 KB in build 5.
69. **Product** · Publishing during a save could proceed after fresh edits arrived. Publication now waits for a clean editor and the same target.
70. **Threads** · A forced snapshot could discard the known sequence of events that arrived during the read. Replay now retains a separate high-water mark for that interval. A test overflows the buffer during a forced snapshot, then checks all 48 events.
71. **Threads** · An old detail request could clear a newer request for the same item after reopening. Cleanup checks the promise identity.
72. **Threads** · A timeline memo keyed by the previous first turn stayed reachable through every prepend. The existing item pass now releases superseded memos.
73. **Threads** · WebKit issued 85 ResizeObserver loop warnings in a large history run. The live tail still skips offscreen layout. Paging measures the fixed window at real heights, avoiding the cycle of estimated height, scroll adjustment and observer delivery. Both browser engines finished the 1,000-turn fixture without a resize-loop warning.
74. **Threads** · Find could mount an old result, then lose it to automatic forward paging before highlighting it. The provider positions the row before the next frame, and automatic forward paging requires forward movement. The 600-message test now checks viewport visibility of the oldest match and a return to the latest while still mounting 200 rows.
75. **Threads** · The worktree discovery effect still scanned paths when the inbox updated. In a 2,031-row browser fixture with 100 repos the first pass read 10,100 repo paths over 10 characters. Reusing an indexed resolver removed those reads after warmup. Two animation frames after each input took 33–34 ms on this shared machine. This measurement includes both frame intervals on an isolated development build.
76. **Threads** · The command list still searched the parent timeline for a swarm member on every row even though those rows can only be commands or timers. Removed that work and the unreachable agent controls. The separate subagent detail remains available.
77. **Threads** · Independent Reading and Working positions shared projection trimming. Jump to latest in one layout could discard the other saved row. Trimming now keeps the contiguous suffix through the oldest other reading position and one context turn. A 180-turn browser case went back to the same line within 4 px. The mobile unit case verifies that the 24-turn tail is restored once both follow. The active data span can exceed the ordinary tail while another layout is reading older history. The 200 mounted row limit and 24 MiB parked estimate still apply.
78. **Settings** · Holding Enter on the token label could also accept the newly presented confirmation. The label consumes its own key event and the review requires a separate action.
79. **Settings** · A token review opened by one identity could outlive a change of owner. The handler checks the current identity again before creation.
80. **Settings** · The browser allowed selecting the Mac-only Classic panel even though the store forced the Browser module. Classic now explains its platform requirement and stays disabled on web. An old saved Classic preference still loads the web-compatible panel.
81. **Settings** · The archive checkbox could issue two requests. One reactive load now owns each scope change.
82. **Settings** · Paging responses from an older archive query could append to a new selection. The response must belong to the active request generation.
83. **Settings** · On a narrow phone, session actions were off to the side of a wide internal table. Rows now stack, retain the owner and put transcript consequences in the row menu.
84. **Settings** · A credential test could report a result after changing or deleting its account. Jira and Git ignore superseded results. Git also ignores replies after leaving the page.
85. **Settings** · Threads limit fields remained editable while a save could overwrite those edits. The three shared fields lock until the write settles. Device-only choices remain immediate.
86. **Settings** · The effective invite summary could imply a loopback request always produced a local-only link. The fallback now explains the possible LAN listener and distinguishes it from a saved domain.
87. **Settings** · A preview capture could show a mock-mode notification or an unrendered usage chart. Capture now waits for notifications to leave and for real chart content.
88. **Settings** · Search Enter and the first displayed result could disagree for moved modules. Related links follow Settings results, and Enter activates the first visible match.
89. **Settings** · Session deletion copy could imply all retained usage data disappears. It now states that the transcript is removed and Usage may keep the title and time.
90. **Settings** · Changing Queue, Steer or tool visibility moved following sections. Stable descriptions explain the choices without resizing the help block.
91. **Settings** · Clipboard settings on phone or web referred to “this Mac”. The page now names where the history lives and where to enable it.
92. **Settings** · The Logs initial error offered both Refresh and Retry. Only Retry appears while the initial read has failed.
93. **Settings** · The Sessions initial error offered the same duplicate control. It now has one recovery button.
94. **Settings** · The Plugins initial error also showed two recovery controls. The header action returns after recovery.
95. **Settings** · The Storage intro instructed people to click a hidden Refresh action. It now explains measurement without relying on the current control label.
96. **Settings** · The Git account test action measured 22 px tall on phone. All row actions now use the shared 36 px minimum.
97. **Settings** · A pending grant write could show a save receipt beneath a different user. Both affected pickers lock while updating. Selection changes clear the previous receipt.
98. **Settings** · Switching accounts from A to B and back to A could join an obsolete pending permission read. The editor requests a fresh response and discards outdated results.
99. **Settings** · The two role editors could issue conflicting full replacements of one workspace membership list. An active write locks the other view and a late membership read cannot replace accepted edits.
100. **MCP and Slack** · Duplicate team labels could match in directory order or shadow a disconnected team ID. Exact IDs win, ambiguous labels fail closed.
101. **MCP and Slack** · An incomplete directory could report a false unique recipient. Resolve fresh pages before opening a DM and request a member ID if incomplete.
102. **MCP and Slack** · A caller-supplied derived bot channel could misstate rule scope. Reject it before lookups and require a workspace rule for this field.
103. **MCP and Slack** · A late preview could remain visible after switching sender or workspace. Invalidate responses, errors and pending confirmations when inputs change.
104. **MCP and Slack** · A long list pushed the policy checker out of reach. Moved it above individual rules.
105. **MCP and Slack** · On phones Audit clipped the tool name. Expanded the filter, showed the rule name and labelled the unfiltered summary.
106. **MCP and Slack** · The fixture originally returned a page to callers expecting an array. Corrected both forms and added regression tests.
107. **MCP and Slack** · The overview consumed too much page code on unrelated tabs. Lazy loading reduced MCP from 23.3 KB to 11.7 KB gzip against 20.2 KB in build4.log.
108. **Touch** · An adjacent focus in a tablet pane could suppress a pull with no onscreen keyboard. The action now checks keyboard visibility and the touched surface. Tests cover keyboard interruption and an adjacent hardware focus.
109. **Touch** · A transient blur between text fields could retain a stale viewport height. Tests cover a real window resize, ten focus cycles and a later simulated 190 px keyboard.
110. **Touch** · The progress pill cut off the end of Working on the iPad inbox. The pill now fits its text and a range assertion checks the label. Final iPad and 320 px captures in touch-shots show both words in full.
111. **Touch** · Removing the last route before resolving the held request could resume it early. The adapter retains ownership until release. Settings and Usage independently exercised it.
112. **Touch** · The hit test treated horizontally scrolled Git tabs as unreachable. It now brings each tab into view, tests its center and four inset points and restores the scroll position.
113. **Touch** · A WebKit cold load timed out in the second capture. The signoff test now waits explicitly for the composer before measuring it.
114. **Usage** · Viewing Report directly briefly mounted the overview. The route now reads only status and report data.
115. **Usage** · Feature filter changes repeated the history request. A stable scope key keeps a single 1,000-row result while filters change.
116. **Usage** · The report and HTML download described unmatched activity as outside Otto. Both distinguish Unattributed, Unmatched and historical records.
117. **Usage** · Recovery from an unavailable ClickHouse looked like a fresh install and lost the displayed window. Retained figures now show the last good time and a retry.
118. **Usage** · An anonymous provider root could reuse a row across home changes. Client fallback requires a matching named account. The daemon checks the home.
119. **Usage** · Storage title opt-out could leave the previous title in cached report tables if replacement failed. Changing the policy clears those cached reads. Setting defaults on as requested by the parent. There is no destructive removal of old titles.
120. **Usage** · Single, bulk, tab, palette and thread delete confirmations promised removal of all history. They now explain that transcripts go away and Usage may keep titles and times. Matching Appearance copy updated, AdminSessions owned by Settings agent.
121. **Usage** · Partial Claude rate-limit events after restart could displace other passive windows. Per-window observation times and scoped merge retain older valid windows and clear expired percentages. The opt-in check stays excluded.
122. **Usage** · Bulk-close browser test used the obsolete count class and could select duplicate fixture names from earlier projects. Scoped fixture to its workspace and verified the shared count text plus confirmation.
123. **Work** · Reopening the goal launcher could replace a draft. The existing open form wins.
124. **Work** · A paused task still described its next run as definite. The label and announcement now describe the conditional forecast.
125. **Work** · Rename channel accepted whitespace. It shares the inline validation used by Create.
126. **Work** · A second channel submitted while a prior POST was pending could disappear. Validation keeps the newer name editable. The pending-create test now drives the actual dialog twice.
127. **Work** · A late channel creation could return the list to the previous workspace. Store and view keep workspace ownership.
128. **Work** · A stale channel failure could replace a newer same-workspace retry. The latest request now owns the result.
129. **Work** · Restricted cluster rows could present misleading health or zeroes. They show restricted access.
130. **Work** · Partial pod collection and failed pods were omitted. The zoom view exposes both.
131. **Work** · A monitor request rejecting before cluster setup finished could surface as an unhandled rejection. Setup and overview now have rejection handlers immediately.
132. **Work** · The RTL guide count visually reordered its leading number. The heading follows the first strong character and the RTL test checks character positions.
133. **Work** · The RTL dashboard reordered the Kubernetes request rate. It now isolates numbers and units. The 390 px test measures the first and last characters.
134. **Work** · Insights tabs shifted horizontally as the subtitle changed. Shared page tabs now stay put and have 44 px phone hit areas.
135. **Work** · A routines outage repeated the warning and pushed New task below the fold. The 320 px case verifies one notice and an unobstructed action.
136. **Work** · The offline workflow queue ignored search, workflow and status filters. Failed now excludes completed rows.

## Final review · 51 entries

1. **Connections** · A browser could silently add the lazy session strip’s height to a restored offset. The regression observed scrollTop 199 instead of 96. Disabling scroll anchoring only on the Connections page body retained 96 with the newly mounted strip.
2. **Connections** · Reserving all of the healthy state for screen readers made the phone badge zero-width. A small check with an accessible Connected label now retains visible health and the query scope. The 320 and 390 tests require a visible badge.
3. **Git** · At 667×320, the file toolbar plus folder ancestors and expanded commit fields hid almost the entire first row. A compact summary now opens on short landscape screens. Edit gives the editor the full working area. Back to files restores the queue. A short phone defaults to a flat list until the person explicitly chooses a grouping.
4. **Git** · At 1440px, opening Changes resized the graph and reinstalled its ResizeObserver during delivery. The observer now tracks the panel separately from the density it measures, preserving first paint and avoiding another delivery.
5. **Settings** · Context library no longer overwrites one tab with another tab’s response, writes unreadable documents, silently retires package support files or permits a case-only rename on a common macOS filesystem. A partial rename names both entries and reopens the saved copy. Global default recovery distinguishes unavailable, missing and absent.
6. **Settings** · Self-improvement locks the fields while submitting. A delayed refresh cannot replace the accepted configuration, and reselecting providers in another order now counts as an edit. Mobile providers have a 36 px minimum target. The hint identifies the first provider because live improvement uses that provider.
7. **Settings** · A desktop → 375 px resize left Save extending to x=425.55. Settings moves its header when the drawer state changes. Fit observers now bind again when the DOM nodes change, and prior nodes can be garbage collected. Width changes tested at 375, 1440 and 320 px, with draft retention. The 375 × 414 light library frame shows a reduced keyboard viewport.
8. **Work** · Switching away from Runs and returning dropped the status and search. Both now belong to the page and clear on workspace change.
9. **Work** · Home range switches were small. Each gets at least 44 × 44 px through tablet width and with coarse pointers.
10. **Work** · Finishing work moved pinned controls beneath the pointer. Home reserves the previous height while a pinned widget has focus or hover, or its picker is open. New approvals can still enlarge the section.
11. **Work** · Task tabs, New task, list actions and phone Retry buttons were small. The phone layouts now give them at least 44 px in height.
12. **Work** · Guide chapter links and video controls were hard to tap on tablets. They now use a 44 px minimum through tablet width.
13. **Usage** · Historical ownership expired before the daily rollup. Ownership now follows rollups, and titles follow the shorter retention period.
14. **Usage** · Generated names may reveal prompt text. The Usage preference hides previous titles and prevents saving new ones while disabled.
15. **Usage** · The report mixed activity-only rows with measured sessions. Unmetered history now has its own count and list.
16. **Usage** · A hard cap hid sessions beyond the first 1,000. History can now request the next page independently for each list.
17. **Usage** · Clock formats differed across history sources. SQLite dates now use the same calendar and precision as ClickHouse.
18. **Usage** · During a recorder restart a missing ClickHouse handle could make every session appear unmetered. An enabled dashboard now reports a retryable error and keeps previously confirmed data.
19. **Usage** · A large owner filter could exceed the SQL parser budget. Above 1,024 IDs the request sends its allow-list as an external table.
20. **Usage** · Uncommon Claude wrapper paths and separate Codex configuration roots could evade discovery. Resolution now follows registered profiles and deduplicates shared directories.
21. **Usage** · Child rollouts with long first lines could lose their parent. The bounded header read and ancestry index handle these without inferring ownership from a directory.
22. **Usage** · Deleting a session removed its named account association. Retained profile references resolve only for matching owner and provider.
23. **Usage** · Pi and other structured providers could lose cache writes or mix them into fresh input. Counter buckets are now kept separate.
24. **Usage** · Successive model calls could overwrite earlier usage in a turn. Runtime counters now accumulate distinct calls.
25. **Usage** · The Codex turn view could mistake cumulative consumption for current context. It now distinguishes call usage and current context.
26. **Usage** · An IDE council or linked child could appear as a generic thread. The usage origin follows creation and deletion.
27. **Usage** · A Git draft could complete during a recorder outage. Durable replay now retains its usage event.
28. **Design and Vault** · At 320 px a Design label could be clipped and redundant menus competed for space. The page now uses the shared overflow menu.
29. **Design and Vault** · Split could restore the preview before its source editor existed. Source position is restored after mounting, including large notes.
30. **Release** · A watch could exit successfully after a failed run. The monitor now returns a nonzero exit code on every unsuccessful conclusion.
31. **Release** · The draft stage now compares the resolved tag to the workflow commit before creating a release.
32. **Settings** · An empty plaintext store could show a Keychain pass. The posture check now consults the active storage mode before reporting protection.
33. **Settings** · Reopening Evaluator defaults immediately after saving could put the notification over Save. The prior notice is dismissed on reopen.
34. **Settings** · Rechecking a language server could push the name and status outside the phone viewport. The 320, 390 and 820 px layouts retain both.
35. **Settings** · The Tailscale handoff distinguished signed out from absent only after the latest correction.
36. **Settings** · The long Slack scopes button could cross the phone edge. It now fits at 320 px.
37. **Settings** · After switching log files the page could stay in Refreshing and stop polling. The isolated daemon test now reads a newly appended line.
38. **Git** · The graph could reinstall its resize observer during delivery. Repeated 1440 to 1800 px cycles now complete without observer warnings.
39. **Home** · A personal Slack post could be approved without its message. Home now opens the specific message and handles expired approvals.
40. **Performance** · Mobile Settings can show only the section index. Readiness now recognizes the actionable search field in that index.
41. **Performance** · A production database import exceeded the existing limit. Row details now load on demand and keep the preview and filter across reopening.
42. **Performance** · The Usage read-after-write test exceeded its 40 ms ceiling twice under load. Ten isolated runs passed. The test now reserves the runner for its measurement and keeps both the original limit and the ClickHouse startup exclusion.
43. **Git** · The push-preview test intercepted a background refresh as the browser closed. The test now observes the real preview response before and after commit. Eight consecutive runs and the 39-test desktop suite passed.
44. **Providers** · A custom Claude executable such as claudeoffice could reach the Usage reader without a launcher-assigned session ID. Launch, resume and the Settings preview now use the same family rule.
45. **Providers** · Grok and Gemini aliases could start without their assigned ID. Unless the provider supplies its own session arguments, they now get the built-in session and resume flags.
46. **Usage** · Grok, Antigravity and Muse transcript lookup used the provider slug as the CLI family. It now looks up the family and exact native ID and retains the configured name.
47. **Providers** · An executable path containing spaces could lose its basename during family detection. The reader now recognizes a real path before parsing inline arguments.
48. **Providers** · The custom provider changes took the registry builder over the function size limit. Session flag detection is now a separate helper. The original size check passed.
49. **Documentation** · The full workspace documentation build found stale symbol references and misread loop notation and IPv6 literals as links. Corrected documentation comments in 13 source files.
50. **Team Performance** · Two estimate tests stopped finding June tickets once their six-month eligibility expired. The server fixture now starts at June 1, 2026. Real rolling windows and the estimate assertions are unchanged.
51. **Pi** · A held session without reported cost could write null where the previous release expects a number. The numeric field now survives rollback and a separate flag preserves an explicit zero. The new test reproduced the old reader error before the fix.
