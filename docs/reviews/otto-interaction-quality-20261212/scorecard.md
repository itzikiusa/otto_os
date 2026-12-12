# Otto 0.7.17 walkthrough scorecard

[Acceptance plan](plan.md) · All scores out of ten · 28 completed tasks, 26 partial, 17 blocked

The 71 walkthroughs cover a production browser build with disposable data and simulated providers. The scores describe what was visible during each recorded task. They include the quality of setup and recovery. Live integrations, the installed app and physical devices remain unverified. The change notes describe subsequent work for 0.7.18. No change has been awarded a new score by assumption.

| Destination | Priority | Coverage | Design | UX | Ease | Function | Responsive | Consistency |
|---|---|---|---:|---:|---:|---:|---:|---:|
| **Sample mean** | | **4.5 overall** | **5.0** | **4.3** | **4.3** | **4.4** | **4.6** | **4.5** |
| Thread file reader | P0 | task | 3 | 1 | 2 | 3 | 3 | 1 |
| Threads | P0 | task | 5 | 4 | 5 | 6 | 4 | 4 |
| Agents | P0 | task | 5 | 5 | 4 | 6 | 4 | 4 |
| IDE | P0 | task | 6 | 5 | 5 | 6 | 4 | 5 |
| Thread approval | P0 | task | 5 | 3 | 4 | 4 | 3 | 4 |
| Usage | P0 | task | 4 | 4 | 3 | 5 | 3 | 4 |
| Workflows | P0 | partial | 5 | 3 | 4 | 3 | 4 | 4 |
| Git | P1 | task | 4 | 4 | 4 | 6 | 3 | 4 |
| Pull request review | P1 | task | 4 | 4 | 4 | 6 | 3 | 4 |
| CI/CD | P1 | task | 5 | 5 | 5 | 5 | 5 | 5 |
| Settings · Groups and access | P1 | blocked | 5 | 3 | 3 | 2 | 4 | 4 |
| Settings · Updates | P1 | blocked | 5 | 3 | 3 | 2 | 4 | 4 |
| Older goal loops | P1 | blocked | 4 | 2 | 3 | 2 | 3 | 3 |
| Rooms | P1 | partial | 5 | 4 | 5 | 4 | 5 | 5 |
| Learnings | P1 | task | 4 | 3 | 3 | 4 | 5 | 4 |
| AWS | P1 | task | 5 | 5 | 5 | 6 | 5 | 5 |
| Personal Agents | P1 | partial | 4 | 3 | 3 | 3 | 4 | 3 |
| Browser | P1 | partial | 4 | 4 | 4 | 5 | 4 | 3 |
| Connections | P1 | task | 5 | 5 | 5 | 7 | 4 | 5 |
| Insights | P1 | blocked | 4 | 3 | 3 | 2 | 4 | 4 |
| MCP Control Plane | P1 | partial | 4 | 4 | 3 | 5 | 3 | 4 |
| New thread | P1 | task | 4 | 5 | 4 | 6 | 4 | 4 |
| Product | P1 | partial | 5 | 4 | 4 | 5 | 5 | 4 |
| Remote Otto | P1 | partial | 6 | 5 | 5 | 5 | 4 | 5 |
| Scheduled Tasks | P1 | partial | 5 | 4 | 5 | 4 | 4 | 4 |
| Settings | P1 | task | 6 | 6 | 5 | 7 | 6 | 5 |
| Settings · Agent accounts | P1 | partial | 5 | 5 | 5 | 4 | 5 | 4 |
| Settings · Appearance | P1 | task | 6 | 4 | 5 | 7 | 5 | 6 |
| Settings · Backup and restore | P1 | partial | 5 | 4 | 4 | 4 | 5 | 5 |
| Settings · Clipboard history | P1 | blocked | 6 | 5 | 4 | 3 | 6 | 5 |
| Settings · Context library | P1 | blocked | 5 | 4 | 5 | 2 | 5 | 5 |
| Settings · Daemon | P1 | partial | 5 | 4 | 4 | 5 | 5 | 5 |
| Settings · Git accounts | P1 | partial | 6 | 6 | 6 | 5 | 4 | 6 |
| Settings · Insights | P1 | blocked | 5 | 4 | 4 | 2 | 6 | 5 |
| Settings · Jira and Linear | P1 | blocked | 5 | 4 | 4 | 2 | 5 | 5 |
| Settings · Keep awake | P1 | blocked | 6 | 5 | 4 | 3 | 6 | 5 |
| Settings · Language servers | P1 | blocked | 5 | 4 | 4 | 2 | 5 | 5 |
| Settings · Logs | P1 | blocked | 5 | 4 | 4 | 2 | 5 | 5 |
| Settings · MCP servers | P1 | partial | 5 | 4 | 4 | 3 | 4 | 3 |
| Settings · Notifications | P1 | partial | 5 | 4 | 4 | 3 | 5 | 4 |
| Settings · Personal access tokens | P1 | partial | 6 | 5 | 5 | 4 | 6 | 5 |
| Settings · Phone access | P1 | blocked | 5 | 4 | 3 | 2 | 5 | 4 |
| Settings · Plugins | P1 | partial | 6 | 5 | 5 | 4 | 5 | 5 |
| Settings · Providers | P1 | partial | 5 | 4 | 4 | 4 | 4 | 5 |
| Settings · Remote computers | P1 | partial | 6 | 6 | 6 | 5 | 6 | 5 |
| Settings · Self-improvement | P1 | blocked | 5 | 4 | 4 | 2 | 6 | 5 |
| Settings · Session names | P1 | blocked | 5 | 4 | 4 | 2 | 5 | 5 |
| Settings · Sessions | P1 | partial | 5 | 5 | 4 | 3 | 5 | 5 |
| Settings · Sharing | P1 | partial | 5 | 4 | 4 | 3 | 5 | 4 |
| Settings · Skills | P1 | partial | 5 | 4 | 4 | 3 | 4 | 4 |
| Settings · Skills evaluator | P1 | partial | 4 | 3 | 4 | 3 | 4 | 4 |
| Settings · Slack, Telegram and webhooks | P1 | partial | 5 | 4 | 4 | 4 | 5 | 4 |
| Settings · Snipping | P1 | blocked | 5 | 4 | 4 | 2 | 5 | 4 |
| Settings · Storage | P1 | blocked | 5 | 5 | 4 | 2 | 6 | 5 |
| Settings · Trust and safety | P1 | partial | 4 | 3 | 4 | 3 | 4 | 4 |
| Settings · Users | P1 | partial | 5 | 5 | 4 | 5 | 5 | 5 |
| Settings · Workspace context | P1 | blocked | 5 | 5 | 4 | 2 | 6 | 5 |
| Stories | P1 | task | 4 | 4 | 4 | 6 | 5 | 4 |
| Voice & 3D studios | P1 | partial | 6 | 5 | 5 | 5 | 5 | 5 |
| API client | P2 | task | 5 | 5 | 5 | 7 | 4 | 5 |
| Containers | P2 | task | 6 | 6 | 6 | 7 | 5 | 5 |
| Database Explorer | P2 | task | 5 | 5 | 5 | 7 | 5 | 5 |
| Design Hall | P2 | task | 5 | 5 | 5 | 6 | 5 | 5 |
| Guides | P2 | task | 5 | 5 | 6 | 6 | 4 | 5 |
| Home | P2 | task | 5 | 5 | 5 | 6 | 5 | 5 |
| Kubernetes | P2 | task | 5 | 5 | 5 | 7 | 4 | 5 |
| Message Brokers | P2 | task | 4 | 4 | 4 | 7 | 5 | 4 |
| Settings · Browser | P2 | task | 6 | 5 | 6 | 6 | 6 | 5 |
| Settings · Threads | P2 | task | 6 | 5 | 6 | 7 | 6 | 7 |
| Skills Lab | P2 | task | 5 | 5 | 4 | 6 | 5 | 5 |
| Vault | P2 | task | 5 | 5 | 5 | 7 | 4 | 4 |

## Findings and retests

Each open box requires a repeat walkthrough. Some recommendations have individual regression tests. A full retest includes the remaining parts of the task.

### Thread file reader · P0

Type a draft → Open the linked report → Switch between Source and Preview → Toggle the right panel twice

The first click opened the correct file. The panel button still looked closed. Pressing it displaced the report with the workspace tree and moved the button about 440 px inward. The next press hid the tree and left the report out of view.

**0.7.18** · One edge button and ⌘J reopen the same file, source mode, line and draft. Workspace tools have a separate menu entry. Workspace tools size to the available row in split view.

- [ ] Use one control at the outer edge. Close and reopen the same document, mode and reading position. Make switching to the workspace tools a separate, labeled choice.

### Threads · P0

Write an unsent question → Switch to the scheduling thread → Return and verify the draft → Select GPT-5.4 and High effort

The draft returned correctly with the fixture draft store. Reasoning choices are hidden behind a button labeled only Codex. The thread row, conversation and top bar repeat the title and project while two icons compete for the right panel.

**0.7.18** · Earlier turns keep the current reading anchor. Scrolling up cancels pending jumps to the latest message. The phone controls have larger tap targets.

- [ ] Show model and current effort beside the draft, including when the provider chooses the default. Keep one panel toggle and preserve the thread, draft and selected effort through a round trip.

### Agents · P0

Switch to the Codex session → Open New session → Choose Thread and type a prompt → Cancel and keep editing

Three different creation controls compete with session tabs and the inbox. The open session calls its second mode Chat, while the creation dialog calls it Thread. The confirmation preserved the unsent prompt.

**0.7.18** · Fixed terminal link parsing across colour changes and reflow. The phone header fits the title and status. Waiting and suspended states agree across views.

- [ ] Keep one create action per context. Label the transcript view and the separate thread explicitly. Show the destination and active agent above the prompt.

### IDE · P0

Expand the project → Open draft.ts → Switch to sync.ts → Filter the tree to sync

The project starts collapsed even with README.md open. The filename appears twice on a phone. No problems sits beside an unavailable language server.

**0.7.18** · The Agent pane grows with the editor row. Local file links open at the line and column in the editor. On small screens the sheet dismisses after a successful open and the draft survives.

- [ ] Reveal the active file on entry, show one filename and distinguish unavailable diagnostics from a clean file.

### Thread approval · P0

Read the command at phone width → Choose Show → Allow the fixture request once → Draft a follow-up

Show disabled automatic following and displayed Approval needed although the whole request was visible. After Allow once the pill changed to New activity above a fully visible conversation. The thread folder lost its leading directories.

**0.7.18** · Show highlights an already visible request in place. The folder can be expanded and long commands wrap.

- [ ] Highlight an already visible request in place. Keep following when the timeline fits and remove the extra pill. Let a tap reveal the full folder without covering the decision.

### Usage · P0

Read the 30-day totals → Compare feature, session and model costs → Request a week during a simulated outage → Return to 30 days

The monthly estimate and forecast dominate even when another range is selected. The failed week request left 7d selected over 30-day numbers. A warning appeared, but interpreting the data required comparing the toolbar, warning and smaller period line.

**0.7.18** · The displayed period, freshness warning and retry stay together. The estimate has less prominence. The narrow layout keeps the scope visible.

- [ ] Make the period actually shown and its cost the headline. Keep the scope, last successful timestamp and Retry together. Separate projected spend, reset balances and unavailable readings. Verify refresh and persistence with a provider trace.

### Workflows · P0

Filter failed runs → Open a failed review → Return to Runs → Inspect workflow definitions → Return to the inbox

Go to Runs drops the Failed selection. The mock history includes successful runs under Failed and lacks the selected detail. Those two data issues need a separate check against the daemon.

**0.7.18** · Fixed a crash when starting a workflow with a goal. Phone landscape uses the same navigation rules as portrait.

- [ ] Retain filters, focused row and list position across detail and return. Align the mock with the history endpoint and test the same path with a real isolated run.

### Git · P1

Inspect the included diff helper → Switch to the viewer file → Draft a commit summary → Inspect commit options → Dismiss and retain the draft

At 1360 px the branch tree, graph, changes, diff and composer compete. Most commit messages are abbreviated after two words. The diff close button occupies its own line. On a 390 px phone the changes sheet covers history immediately.

**0.7.18** · The phone landscape diff has a dedicated reading view. Back restores selection and the commit draft.

- [ ] Make branch navigation collapsible when reviewing changes. Keep diff controls on one row, show the active file in full and return to the same history row after dismissing the draft.

### Pull request review · P1

Read the failing checks and conversation → Open the 23 changed files → Filter for files with comments → Select the matching file and inspect its discussion → Return to the conversation

Commented only reduces the tree to one result while the diff still shows 23 files. The active Pull requests tab fades midway through its label. On a 390 px phone the first file starts 334 px below the top.

**0.7.18** · Commented only now filters the file tree and the diff. Clearing the filter retains the active file.

- [ ] Select a matching diff when the current selection is filtered out. Reserve room for the active tab, put occasional repository actions in More and combine the repeated file counts.

### CI/CD · P1

Inspect the failing Linux stage → Read the two failed tests → Compare changes → Return to the build log

In the fixture, the same job and commit each appear twice with little distinction. On phones the stage graph occupies most of the first screen. One failed provider list can block the other providers on first load.

**0.7.18** · When a provider fails, healthy connections remain usable. The error names the provider and Retry keeps the open build. GitHub Actions offers a single review button on the phone.

- [ ] Show the selected failing stage above its evidence and collapse the graph on phones. Distinguish repeated matrix commits and let each provider load or retry independently. Test a failed provider alongside a working one.

### Settings · Groups and access · P1

Find Groups → Check the counts → Switch to Role presets

Both tabs show zero even when the page explicitly reports a failed load. That can be mistaken for an empty access policy.

**0.7.18** · Failed reads no longer show zero groups or roles.

- [ ] Render counts only after a successful read. Preserve the selected tab and explain the unavailable permissions source.

### Settings · Updates · P1

Open Updates in a browser → Try Open Appearance

The browser reports that only root can open Updates while the displayed account is Root. Updates is also desktop-only.

**0.7.18** · The browser now explains that the updater requires the desktop app.

- [ ] Explain that updates run in the Mac app before testing role requirements. Link to the relevant Mac instructions.

### Older goal loops · P1

Retry the older loops list → Reach Workflows via navigation → Open Run → Choose A goal → Observe the form disappear

The migration hint vanishes on a phone. When the archive fails, only Retry remains. In 0.7.17 choosing A goal from Run then throws a null-property error and silently dismisses the picker.

**0.7.18** · A failed archive read now offers a route to Workflows.

- [ ] Keep a visible route to Workflows beside Retry. Let the parent switch dialogs once. Verify an editable goal, one dialog, zero starts, then Cancel and reopen.

### Rooms · P1

Open Join room → Check an incomplete invitation → Correct the code → Review the destination → Cancel before connecting

The missing-code error remains visible after a valid link replaces it. Continue then opens a second dialog above the first. The room list was unavailable in this fixture, so joining and reconnecting remain untested.

**0.7.18** · Replacing an invalid code clears the outdated error.

- [ ] Clear stale validation on input. Review the host and what will be shared in one dialog with an Edit link action. Preserve explicit consent before connecting.

### Learnings · P1

Filter to Cases to avoid → Start a learning → Enter a title and inspect its kind → Cancel and show all

Adding from Cases to avoid selects Pattern to follow. Saving under that default hides the item from the current list. The form also exposes raw JSON.

**0.7.18** · The active filter determines the initial kind so saved examples remain visible.

- [ ] Default to the active kind, keep the saved item visible and move raw references into advanced options.

### AWS · P1

Open S3 in the sandbox → Select acme-data-lake → Filter for report → Inspect the CSV as a table → Switch to raw text

The S3 toolbar repeats the bucket name. The CSV preview says four rows when the table contains three records and a header. The phone preview drops the account and region from view.

**0.7.18** · Removed the repeated bucket name. CSV preview counts data rows without the heading.

- [ ] Show the bucket once, keep the account and region reachable from the preview and count records separately from the header. Check one-row and truncated CSV files.

### Personal Agents · P1

Retry loading assistants → Open Agent channels → Inspect the channel form → Dismiss and return to Agents

The header offers New agent in Agent channels, while a separate plus opens New channel. A failed channel list displays a count of zero even though the total is unknown. The fixture did not supply agents.

**0.7.18** · Channel counts distinguish a failed read from an empty list.

- [ ] Match the visible action to the active tab, hide the count while it is unknown and put recovery beside the affected list.

### Browser · P1

Read a fixture page without JavaScript → Hide the unattached agent → Open browser tools → Inspect the simulated summary and its warning → Open passage marks

An empty Agent pane consumes a third of the reading area. Its controls coexist with the global Side panel and Marks. The page title repeats when the article starts with the same heading. Both article and summary warn about missing JavaScript.

- [ ] Start with the full reader width when no agent is attached. Place Marks and Agent under one clearly labeled control. Keep a single source warning and suppress an identical leading article heading.

### Connections · P1

Open staging Postgres → Draft a query → Return to saved connections → Open staging MySQL → Switch back to the Postgres draft

The draft survives the switch. On a 390 px phone the title shortens both targets to “staging …” and the next tab is cut off. The phone also routes back through Tables to change connections. Test is buried under row actions even for unchecked production targets.

- [ ] Keep one compact, scrollable switcher that shows the active engine and environment in full. Put Test beside Open on the unchecked connection. Check one, two and ten tabs against the same draft and focus sequence.

### Insights · P1

Retry the report list → Check Health → Return to Reports → Inspect schedule settings

Reports, Health and Schedule settings show essentially the same generic failure with no clue which dependency needs repair. The fixture lacks report data. Schedule settings disappears on Health.

- [ ] Keep the schedule shortcut stable. Identify the unavailable service, last successful report and next recovery step. Verify an actual report and its detail view.

### MCP Control Plane · P1

Inspect the approval overview → Open Tools → Expand Slack → Inspect the message tool’s approval setting → Dismiss without changing policy → Check pending approvals

The tool dialog offers Auto-approve everywhere without explaining which calls still need consent. The page mentions exceptions elsewhere. On a phone the empty rules section pushes the actual tools below the fold. This fixture cannot establish why a live Slack call prompted.

**0.7.18** · Server, tool and audit counts distinguish unavailable data from empty results.

- [ ] Show the effective rule, acting account and mandatory consent exceptions in the tool dialog. Link to the matching audit entry. Condense the empty rules section to one line above the tools.

### New thread · P1

Draft a retry investigation → Change Full access to Supervised → Inspect the target folder menu → Start the fixture thread

The project appears in the question, composer and checkout row. Two different controls choose it. The branch repeats while access mode is squeezed between the provider and Send. The fixture opened with Full access selected.

- [ ] Use one editable destination beside the access selector. Keep branch and worktree as one decision. Show a clear explanation when the chosen access permits unattended changes.

### Product · P1

Open Create from a draft → Try a sample prompt → Compare creation types → Return to Designs

Create and Designs both ask what to make. The manual picker offers four types and one is unavailable. The design picker offers a different set.

**0.7.18** · Clarified the creation choices and draft guidance.

- [ ] Give Create one set of available types, keep drafts when switching modes and reserve Designs for browsing.

### Remote Otto · P1

Enter an address with an unsupported path → Check the validation message → Find a Mac through simulated Tailscale discovery → Select the online Mac → Inspect the destination and sign-in prompt → Cancel before opening another computer

An invalid URL gets a useful inline correction. Choosing a Mac immediately resets the picker to Choose a Mac, leaving only the address as confirmation. On a phone Connect is 26 px tall. Second-machine sign-in remains unverified.

- [ ] Keep the selected computer visible beside the resolved address until edited. Increase the touch target and distinguish discovery from verified Otto service identity.

### Scheduled Tasks · P1

Draft a new task → Name it and write the prompt → Choose Daily → Review time zone and delivery → Pause the draft

A generic failure sits below the daily time without saying whether the schedule is valid. A separate personal-routines error competes with New task. The recording stops before creation or delivery.

- [ ] Name the failed preview, preserve the draft, offer Retry beside it and show the next fire time with its zone. Summarize unrelated routine errors separately.

### Settings · P1

Filter for Git → Open Git accounts → Search for usage → Clear the filter

Searching for usage shows Storage in the list while the Git account list stays on screen. The change in search scope is easy to miss.

- [ ] Label the results as matches and keep the current selection visible. Offer a direct route to Usage alongside its related settings.

### Settings · Agent accounts · P1

Select Codex → Open Add account

The CLI reports installed but account discovery has failed and the catalog has no models. Three states compete without a clear first recovery action.

- [ ] Tie each model and effort list to a login. Put catalog age and a targeted refresh next to that login.

### Settings · Appearance · P1

Preview Git → Choose Horizon → Switch to Paper → Preview Usage

Selecting a layout moves the chooser and applies a new theme immediately. Git previews also change between light and dark, making the layouts hard to compare.

- [ ] Keep the chooser stationary, use the same example and color scheme for both previews, and offer Apply and Undo.

### Settings · Backup and restore · P1

Inspect archive controls → Enter a candidate backup repository → Clear the draft

Archive, Git backup, export and restore options share a long view. A run-history retention control also appears here, near unrelated repository controls.

- [ ] Separate archive and restore paths. Show inclusions, exclusions, destination and overwrite effects before confirming a change.

### Settings · Clipboard history · P1

Filter for clipboard → Open Clipboard history → Clear the filter

A desktop-only feature is searchable in the browser but the page stops at a single availability sentence.

- [ ] Mark it Mac only in search and show where to turn it on or clear its history on that device.

### Settings · Context library · P1

Open library skills → Switch to Souls → Switch to Context

All three tabs reduce to the same generic failure. The word Souls has no local explanation.

- [ ] Describe each source in everyday language, distinguish unavailable content from an empty library and identify the repair path.

### Settings · Daemon · P1

Inspect network options → Expand advanced resource settings → Open the log viewer

Network, sandbox, retention and CPU controls form one long list. Jumping to Logs leaves no visible route back to the previous subsection.

- [ ] Group by task and scope. Keep pending saves and restart requirements visible while moving between related sections.

### Settings · Git accounts · P1

Inspect the GitHub account → Cancel → Inspect the Bitbucket account

The active account per host is unclear. The 375 px browser probe clipped both account labels in the list.

- [ ] Wrap the account name, mark host defaults and display the last connection result beside Test.

### Settings · Insights · P1

Find Insights settings → Read the scheduling note → Retry loading

A failed schedule request obscures whether reports are active and when a missed report might run.

- [ ] Separate schedule availability from previous reports and show the most recent confirmed run in local time.

### Settings · Jira and Linear · P1

Find Jira → Open issue accounts → Retry loading

The only result is an ambiguous unavailable resource message. It does not distinguish missing accounts from a failed service.

- [ ] Separate disconnected, unauthorized and unavailable states. Keep setup or repair reachable for each provider.

### Settings · Keep awake · P1

Filter for keep awake → Open Keep awake → Clear the filter

The browser explains where controls live but provides no indication of which machine or timer they affect.

- [ ] Name the host, mark controls as desktop only and show the active end time when available.

### Settings · Language servers · P1

Find language servers → Read detection guidance → Retry discovery

A failed inventory makes every language disappear. A generic Retry and a separate header Refresh compete.

- [ ] Offer one retry, keep the last known language list and distinguish discovery failure from a missing executable.

### Settings · Logs · P1

Find Logs → Check the log directory → Retry the log read

The path appears in a small header, Copy is unavailable, and Retry and Refresh offer no explanation of how to retrieve local diagnostics.

- [ ] Keep Copy folder path available independently of the log stream and show the next recovery step on the host Mac.

### Settings · MCP servers · P1

Follow the MCP settings link → Inspect external servers → Open approvals → Check audit history

The link leaves Settings. A failed server read still shows zero servers, and the compact tab strip hides destinations offscreen.

**0.7.18** · Failed server reads leave the count unknown.

- [ ] Mark the destination before navigation, preserve the Settings query on return and show unknown counts until a successful read.

### Settings · Notifications · P1

Retry loading alerts → Follow the workspace channels link

Device alerts, daemon-wide preferences and workspace channels share the view. A failed read disables only some controls.

- [ ] Group controls by audience, show who can edit each scope and explain which notifications remain effective during a failed read.

### Settings · Personal access tokens · P1

Type a sample token label → Retry the token list

The Create token action stays enabled above a failed token list. Access inheritance and a ten-year lifetime are separated by the form.

- [ ] Put the owner, scope and expiry in a single review before creation. Mark existing token visibility as unknown during a failed read.

### Settings · Phone access · P1

Find Phone access → Inspect pairing requirements → Retry phone access

Two nearly identical failures fill the screen. Neither identifies whether device pairing or the network is unavailable.

- [ ] Lead with an ordered readiness check and a single recovery action. Keep already-paired device status independently visible.

### Settings · Plugins · P1

Enter a local plugin path → Clear the draft

Plugin installation and assignment live in different sections. The permissions and intended audience are unavailable before installation.

- [ ] Preview the requested permissions, plugin source and intended users before confirmation.

### Settings · Providers · P1

Read the defaults → Inspect the custom provider form → Dismiss the form

Advanced update settings dominate the page before the provider list. The custom form presents several template syntaxes at once.

- [ ] Group the current provider, login and model first. Disclose update policy and argument templates on demand.

### Settings · Remote computers · P1

Expand Tailscale discovery → Enter an example HTTPS address → Review the destination without connecting

Connect opens another browser tab. The confirmation shows a URL but cannot establish whether Otto is running on that host.

- [ ] Name the action Open in browser. Keep the local session distinct and show the remote identity after sign-in.

### Settings · Self-improvement · P1

Find self-improvement → Check workspace scope → Retry the settings read

The fallback does not say whether automatic changes are currently enabled or what can be changed.

- [ ] Show the last confirmed mode, an example suggestion and a recovery action for the source that failed.

### Settings · Session names · P1

Find Session names → Open the section → Retry the theme list

A failed theme request takes away the whole list. There is no indication of how the next session will be named.

- [ ] Keep a sample name and the last known theme visible. Explain how to restore the theme list.

### Settings · Sessions · P1

Find Sessions → Review the action descriptions → Include archived sessions

The history explanation helps but the filter works over a failed list, so the current result and archive count cannot be verified.

- [ ] Keep the last known count and its age visible and put the history impact next to the selected session’s action.

### Settings · Sharing · P1

Enter an example sharing domain → Retry the active links list

A writable domain field sits below two separate load errors. Sender readiness and domain readiness are difficult to assess together.

- [ ] Show sender, domain and guest access as a short checklist. Separate active link failures from share setup.

### Settings · Skills · P1

Open the moved Skills section → Visit Review → Visit Evaluator

The old link opens Skills Lab with no Settings return action. Review and evaluation each introduce separate setup and failure states.

- [ ] Keep a return link and summarize what each mode runs, what it changes and what it costs before the form.

### Settings · Skills evaluator · P1

Open evaluator defaults → Retry loading defaults → Cancel and inspect the evaluation form

The link launches a large modal in another module. Cancelling exposes a second error and an unrelated new evaluation form.

- [ ] Give defaults a stable route, preserve the Settings origin and return there on cancel.

### Settings · Slack, Telegram and webhooks · P1

Review workspace and personal Slack entries → Inspect the connection form → Dismiss it without credentials

Personal Slack identities appear beside failed workspace channel settings. The form lists many scopes, while the effective sender and permission rule are hard to verify.

- [ ] Keep personal and bot identities separate and preview the effective workspace, sender and approval rule before sending.

### Settings · Snipping · P1

Find Snipping → Read shortcut availability → Try the in-app capture

The browser offers capture even though the global shortcut is Mac-only. The failed capture leaves a technical request error in a brief toast.

- [ ] Keep capture failure beside Take a snip and explain whether to check the Mac permission, desktop app or daemon connection.

### Settings · Storage · P1

Find Storage → Check what cleanup excludes → Retry the size measurement

The exclusions are useful, but a failed measurement leaves no age, last known size or category-specific reason.

- [ ] Show measurement time and an unavailable marker per category. Keep cleanup disabled where amounts are unknown.

### Settings · Trust and safety · P1

Inspect storage and audit availability → Choose Last 7 days → Return to Today

Three load failures coexist with usable audit filters. Unknown security posture is hard to distinguish from a healthy one.

- [ ] Lead with one explicit unknown state, preserve independent checks and keep a single targeted recovery next to each failed source.

### Settings · Users · P1

Check accounts → Switch workspace roles to By user → Inspect the account menu → Dismiss it

The role table looks usable while feature grants fail below it. Bulk changes and individual permissions are hard to reconcile.

- [ ] Summarize effective access by user and make unavailable grant sources explicit before enabling bulk changes.

### Settings · Workspace context · P1

Find workspace context → Check the workspace → Retry loading instructions

The workspace is clear but a failed read leaves no way to tell which instructions an agent would receive.

- [ ] Name unavailable sources and offer an effective-context preview that flags unavailable sections.

### Stories · P1

Filter for uploads → Select the matching draft → Explore Discover and Deliver → Return to the story

A filter can leave an unrelated draft and its publishing actions active. Instructions point to Analysis and Questions while both are hidden under Discover.

- [ ] Keep unsaved work and mark when the open draft falls outside the results. Link instructions to their actual destination.

### Voice & 3D studios · P1

Choose the Hero voice → Enter a clip title and dialogue → Inspect providers before generation

Voice presets and generation controls are separated from provider readiness. Voice and 3D have different entry points. This recording stops before synthesis and covers Voice only.

- [ ] Show provider readiness beside Generate and group studio entry points. Verify synthesis, playback, 3D export and return separately.

### API client · P2

Create a request → Enter the status URL and query parameter → Send to the isolated fixture and inspect the JSON → Start a second request → Return to the original result

The response survives switching tabs. The method badge repeats the start of the generated tab name. At 390 px, GET /status becomes GET… beside a second GET, making requests hard to distinguish. The empty collection column still occupies a large part of the desktop.

- [ ] Use the path as the generated tab label beside the method badge. Give the selected request space before its status labels and collapse the empty collection pane on first use.

### Containers · P2

Inspect the running payments service → Open Logs → Find ledger warnings → Review resource usage → Pause sampling

The heading repeats Containers and the runtime name. Stack lifecycle icons are only 24 px wide in the phone list. Stop remains prominent even during read-only log and metrics work.

- [ ] Keep runtime and health together. Put stack actions in one labelled menu with the affected container count, and reserve room for the log filter. Check paused, offline and reconnect states.

### Database Explorer · P2

Open the ClickHouse workbench → Expand the shop schema → Write a limited orders query → Run it and inspect ten rows

The desktop repeats the connection in the title and tab but leaves the database as “default database” after expanding shop. In the phone result view the first data row starts more than 370 px down and only two data columns fit in full.

- [ ] Keep the execution target visible beside Run. Distinguish browsing a schema from choosing it. Merge the two result toolbars on phones and offer a one-record view directly from the row.

### Design Hall · P2

Inspect the status filter → Search for recovery → Clear the query → Compare studio choices

The search field and results each show a clear action. The compact studio menu cuts off every explanatory subtitle.

- [ ] Keep one search reset and let studio descriptions wrap. Test the full set of options at 320 px.

### Guides · P2

Search for Threads → Open its written guide → Read the instructions and shortcuts → Launch Threads from the guide

Written help works offline. On entry the unavailable film and 24 chapters push the first guide below most of the desktop viewport. On a phone they precede the guide list itself. Search keeps a total of 34 above 11 matches.

- [ ] Collapse failed media to a retry row, put written results first and show a single filtered count. Keep the direct Open Threads action.

### Home · P2

Zoom into Kubernetes → Switch to seven days → Restore the dashboard → Review available widgets → Dismiss the picker

Zoom expands a two-row cluster list into an almost empty workspace. Status, traffic and errors still occupy a narrow strip. The phone adds a prompt above the work queue, pushing results down.

- [ ] Give zoomed widgets a real detail layout with column names and room for the degraded cluster’s cause. Keep waiting work first and preserve the selected range on return.

### Kubernetes · P2

Open the development cluster → Choose the crashing worker → Read its pod logs

Pod suffixes remain identifiable, but opening Logs cuts the leading and trailing tab names. Three packed rows of stream controls sit above the phone log. The separate resource and navigation lists also squeeze desktop lines.

- [ ] Surface the failing pod, namespace and previous container log first. Keep Search, Wrap and Follow in one row and move stream options to a menu. Verify every tab remains discoverable with keyboard and touch.

### Message Brokers · P2

Select the development cluster → Open Topics → Choose orders → Inspect order-2 and its failure reason

The cluster name appears three times and nested tabs, a breadcrumb and two control rows consume nearly half the workspace before the message list. On a read-only topic the disabled Delete action still competes with reading messages.

- [ ] Use one cluster and topic heading. Keep range, filter and refresh visible. Move export, decoding, timestamps and administration into clearly named menus. Preserve the selected partition and offset on return.

### Settings · Browser · P2

Select Classic session browser → Return to the Browser module

The persisted panel preference is adjacent to a daemon engine warning. It is hard to tell which engine the selected option will use here.

- [ ] Show the active renderer on this device with a concise reason for any fallback. Put daemon installation below it.

### Settings · Threads · P2

Queue the next message → Switch back to Steer → Hide successful tools → Open subagents in the main view

Three compact switches save immediately, followed by numeric limits with a separate Save button. It is unclear which options apply to a running turn.

- [ ] Separate instant changes from saved limits and show what Enter does on an agent that cannot steer.

### Skills Lab · P2

Filter for offline skills → Open offline-audit → Read SKILL.md in Files → Return to Overview

Review names both a page and an action. The category repeats above the filtered result. A light edit affordance makes the transition from viewing to editing easy to miss.

- [ ] Label the action Review this skill, consolidate repeated category counts and distinguish the active editor from its preview.

### Vault · P2

Follow a link in the release checklist → Compare source and preview → Return to reading → Follow a backlink to the checklist

At desktop width the file list and Details stay open in Split. Each side of the note gets about 235 px. Two panel icons and a separate close control compete.

- [ ] Fold Details when Split lacks reading width and restore it on return. Keep one toggle and preserve the reading line.
