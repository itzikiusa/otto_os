---
id: home
title: Home
group: Work
route: home
summary: Your personal desktop — a glance at what needs you today, plus up to 4 spaces of live widgets.
---
## What it's for

Home is the page to keep open when you want the whole picture at once. Its headline answers one question: what needs you? Below it is one list with three views: **Now** (what waits on you), **Catch up** (what changed since your last visit) and **Timeline** (everything in order of time). A quiet column beside the list shows what is **Working**, what is **Next** and what is left of your plan **Limits**. Under **Pinned** sit the active space's live widgets — tiles for Agents, DB dashboards, Kubernetes, Insights, Usage, Status pages, PR review queue and Workflows.

Spaces 01–04 on Home are the same spaces as the floating command bar's 01–04, so switching in one switches the other. Home is always opt-in: Otto's default opening route stays **Agents**.

## Getting started

1. Open **Home** from the sidebar. On your first visit Otto creates a space called "Overview" with the widgets your role can see (Agents, Kubernetes, DB dashboard).
2. Under **Pinned**, choose **Add widget** and pick a widget.
3. Drag the corner handle to resize it, and drag the grip in its header onto another widget to reorder.
4. Choose **+** next to the space tabs to add another space (up to 4). Home stays on the space you pick. To cycle between spaces every 30 seconds, choose **Paused** next to the tabs (or ⌘K **Cycle spaces every 30 s**); choose **30s** to stop again.
5. Double-click a widget's header to zoom it to fill the page. Press `Esc` to exit.

## Everything it can do

**Today (attention and recent work)**
- A headline that counts what waits on you ("5 things need you"), then the date and what is working. "Nothing needs you" shows only after the approvals have been read. When a source fails, Home says "Some sources unavailable" with an inline **Retry**.
- **Now:** pending approvals first (with inline **Approve**, **Deny** and **Snooze 15 min**), then agent sessions, workflow runs and threads waiting on you. A workflow that waits for your approval reads "‹name› wants to go ahead"; choose **Review** to decide on its run. A group with nothing in it isn't shown.
- **Working, Next and Limits:** beside the list — working sessions, threads and workflow runs with the step they are on, scheduled tasks due within the next 24 hours, and the plan limits closest to running out. On a narrow window the column moves under the list.
- **Updates & Snoozed:** unread work notices (failed builds, blocked runs, review updates) with **Snooze 15 min** and **Mark read**, plus a folded **Snoozed** list to bring items back early.
- **Action receipts:** folded under the list — recent outward actions (tickets, builds, PRs, workflows) with their outcome and safe return links.
- **Recent & Continue:** folded under the list. Find accessible files, saved queries, connections, pull requests, interrupted tasks, completed work and Design Hall artifacts under **Recent**. Choose **Continue** to resume the last usable task. Clearing history per workspace or device leaves original items untouched.
- **Catch up (on-demand):** what the morning briefing was. A summary of this workspace since your last visit: changes, approvals, PRs, builds, incidents and passive usage/quota, with **Review** / **Snooze** / **Dismiss** on each row. A source is named only when it couldn't be read or covers part of your repositories, with its own **Retry**.
- **Timeline (on-demand):** what the work timeline was. This workspace's activity in order of time, with task, repository, person, agent and time-window filters, search, and links back to each source.
- **Time zone and quiet hours…** in the toolbar's **⋯** menu sets both once, for **Catch up** and **Timeline**, in this workspace on this device.
- Rows only appear for features your role can view and for the active workspace. Fetched lists refresh every 60 seconds while Home is open; Catch up and Timeline load only when you open them.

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
- **Usage:** spend, tokens and events per provider for the last 1, 7 or 30 days, the last 7 days at first. Point at the widget for the period buttons; zoom in for the figures and the daily-spend sparkline. Refreshes every 60 seconds.
- **Status pages:** a page someone keeps up to date, such as a build report. An agent can publish one, or choose **Pin a page** and give an HTML file on the connected Mac or a web address. It follows every write to the file. Use the title to switch pages, **Open in Browser** for the full page, and **⋯ → Remove this page…** to take it off Home. The file stays.
- **PR review queue:** open pull requests and active AI code reviews across your workspace repositories. Zoom in for the counts and every pull request's status.
- **Workflows:** active workflow and goal runs alongside the workspace's workflows.
- **Widget controls:** Refresh, Zoom in / Exit zoom, and **⋯** (or right-click) for Open *module*, Move left / right, Fill width, Reset size, Move to another space, and Remove box.
- **Resize:** 3–12 columns wide and 2–12 rows tall (72 px per row). Focus the corner handle and use the arrow keys to resize one grid unit at a time.
- Widget refreshes back off after repeated failures and skip ticks while the window is hidden.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `←` / `→` | Previous / next space (when no field is focused); on **Now**, **Catch up** or **Timeline**, the next view |
| `Esc` | Exit a zoomed widget |
| `←` `→` `↑` `↓` | Resize a widget one grid unit (with its corner handle focused) |
| `⌃1`–`⌃4` | Pick a space (while the floating command bar is focused) |

## Tips and limits

- Home is visible to everyone signed in. Each widget kind needs view access to the feature behind it (Agents, Database, Kubernetes, Insights, Usage, Browser, Git, Workflows). If a widget is missing from **Add widget**, your role can't view that feature.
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
