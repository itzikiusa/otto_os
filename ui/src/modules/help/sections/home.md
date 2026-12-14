---
id: home
title: Home
group: Work
route: home
summary: Your personal desktop — a glance at what needs you today, plus up to 4 spaces of live widgets.
---
## What it's for

Home is the page to keep open when you want the whole picture at once. The top **Today** area shows a greeting, your active attention lists (**Needs you**, **Working**, **Up next**, **Work updates**, **Snoozed**, **Action receipts**), **Recent** items across modules, and opt-in **Morning briefing** and **Work timeline** views. Below them sit the active space's live widgets — tiles for Agents, DB dashboards, Kubernetes, Insights, Usage, PR review queue and Workflows.

Spaces 01–04 on Home are the same spaces as the floating command bar's 01–04, so switching in one switches the other. Home is always opt-in: Otto's default opening route stays **Agents**.

## Getting started

1. Open **Home** from the sidebar. On your first visit Otto creates a space called "Overview" with the widgets your role can see (Agents, Kubernetes, DB dashboard).
2. Choose **Add widget** in the toolbar and pick a widget.
3. Drag the corner handle to resize it, and drag the grip in its header onto another widget to reorder.
4. Choose **+** next to the space tabs to add another space (up to 4). Home stays on the space you pick. To cycle between spaces every 30 seconds, choose **Paused** next to the tabs (or ⌘K **Cycle spaces every 30 s**); choose **30s** to stop again.
5. Double-click a widget's header to zoom it to fill the page. Press `Esc` to exit.

## Everything it can do

**Today (attention and recent work)**
- A greeting with your name, today's date and a one-line summary ("2 need you · 3 working · 1 work update", or "All quiet" only after every source has answered cleanly). When a source fails, Home says "Some sources unavailable" with an inline **Retry**.
- **Needs you:** pending MCP approvals (with inline **Approve**, **Deny** and **Snooze 15 min**) plus agent sessions and threads waiting on you.
- **Working:** working agent sessions and in-flight workflow runs.
- **Up next:** scheduled tasks due within the next 24 hours.
- **Work updates & Snoozed:** unread work notices (failed builds, blocked runs, review updates) with **Snooze 15 min** and **Mark read**, plus a compact **Snoozed** list to bring items back early.
- **Action receipts:** recent outward actions (tickets, builds, PRs, workflows) with their outcome and safe return links.
- **Recent & Continue:** find accessible files, saved queries, connections, pull requests, interrupted tasks, completed work and Design Hall artifacts under **Recent**. Choose **Continue** to resume the last usable task. Clearing history per workspace or device leaves original items untouched.
- **Morning briefing (on-demand):** closed by default; open it from the Today header for a workspace-scoped summary of overnight changes, approvals, PRs, builds, incidents and passive usage/quota, with per-source **Retry**, partial repository scope disclosure and **Review** / **Snooze 15 min** / **Dismiss** triage.
- **Work timeline (on-demand):** closed by default; open it from the Today header for a workspace-scoped chronological activity trail with task, repository, person, agent, window and timezone filters plus return-preserving links back to each source.
- Rows only appear for features your role can view and for the active workspace. Fetched Today lists refresh every 60 seconds while Home is open; Morning briefing and Work timeline load only when you open or refresh them.

**Spaces**
- Up to 4 spaces, numbered 01–04 and named by you. The active space's name shows in its tab.
- Switch with the tabs, `←` / `→`, a horizontal swipe on touch screens, ⌘K (**Go to space 01 · ‹name›**), or the floating bar's space picker.
- Right-click a tab, or choose **⋯**, to rename, add or delete a space. You can't delete the last space.
- Renaming a space in the floating bar renames it on Home, and the other way round.
- **Cycling** (off by default): when you turn it on with 2 or more spaces, Home moves to the next space every 30 seconds. The choice is saved on this device. A thin progress bar under the toolbar shows the countdown. Cycling pauses while a widget is zoomed, the Add widget sheet is open, you are resizing or dragging, or the window is hidden. Any manual switch restarts the countdown.

**Widgets** (up to 8 per space, on a 12-column grid)
- **Agents:** working, needs-you, idle and open counts, plus the live session list. Click a row to open the session.
- **DB dashboard:** any Database Explorer dashboard, live. Pick the dashboard once; each tile runs on the dashboard's own refresh cadence.
- **Kubernetes:** one row per registered cluster — health, pods, restarts, memory, requests per second, error rate. Window picker: 1h, 6h, 24h or 7d. Refreshes every 60 seconds.
- **Insights:** the newest daily, weekly and monthly report summaries. Refreshes every 5 minutes.
- **Usage:** spend, tokens and events per provider for the last 1, 7 or 30 days, with a daily-spend sparkline. Refreshes every 60 seconds.
- **PR review queue:** open pull requests and active AI code reviews across your workspace repositories.
- **Workflows:** active workflow and goal runs alongside the workspace's workflows.
- **Widget controls:** Refresh, Zoom in / Exit zoom, and **⋯** (or right-click) for Open *module*, Move left / right, Fill width, Reset size, Move to another space, and Remove box.
- **Resize:** 3–12 columns wide and 2–12 rows tall (72 px per row). Focus the corner handle and use the arrow keys to resize one grid unit at a time.
- Widget refreshes back off after repeated failures and skip ticks while the window is hidden.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `←` / `→` | Previous / next space (when no field is focused) |
| `Esc` | Exit a zoomed widget |
| `←` `→` `↑` `↓` | Resize a widget one grid unit (with its corner handle focused) |
| `⌃1`–`⌃4` | Pick a space (while the floating command bar is focused) |

## Tips and limits

- Home is visible to everyone signed in. Each widget kind needs view access to the feature behind it (Agents, Database, Kubernetes, Insights, Usage, Git, Workflows). If a widget is missing from **Add widget**, your role can't view that feature.
- Hard limits: 4 spaces, 8 widgets per space. **Add widget** is disabled when a space is full.
- The layout is saved on this device only. It doesn't sync to your other Macs or to other people.
- Cycling is fixed at 30 seconds.
- On a phone every widget spans the full width, and resizing and drag-to-reorder are turned off. Use **⋯** → Move left / right instead.
- A DB dashboard widget shows the same tiles as the Database Explorer, so an editor can delete a tile from Home (Otto asks first). Edit tiles in the Database Explorer.
- A widget that shows an error keeps its last good data. Open its module for the full diagnostics.

## Related

- [Command bar](#/walkthroughs/command-bar)
- [Agents](#/walkthroughs/agents)
- [Threads](#/walkthroughs/threads)
- [IDE](#/walkthroughs/ide)
- [Git](#/walkthroughs/git)
- [Connections](#/walkthroughs/connections)
- [Insights](#/walkthroughs/insights)
- [Usage](#/walkthroughs/usage)
