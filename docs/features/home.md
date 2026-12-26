# Home — the personal dashboard

> **Route:** `#/home` · **Sidebar:** first entry (ungated) · **Code:** `ui/src/modules/home/`
> _Last verified against the codebase: **2026-12-23**._

Home opens on **the answer**: a headline that counts what waits on you
("5 things need you"), then the date and what is working in one line. Below it
is **one list with three views** in one row style:

| View | What it lists |
|---|---|
| **Now** | what waits on you: approvals (answered in the row), agent sessions, threads and workflow runs, then unread updates. **Recent**, **Snoozed** and **Action receipts** are folded lines below |
| **Catch up** | what changed since your last visit (it was called Morning briefing) |
| **Timeline** | the workspace's activity in order of time (it was called Work timeline) |

A quiet column beside the list, the same for all three views, shows what is
**Working**, what is **Next** (scheduled tasks due within 24 hours) and the
plan **Limits** closest to running out. It asks for nothing. On a narrow page it
moves under the list. A group with nothing in it is not drawn.

The headline and the sidebar's **Home** row count the same things: pending
approvals in this workspace, sessions and threads waiting on you, and workflow
runs that wait for an approval, are blocked or are out of budget. "Nothing needs
you" shows only once the approvals have been read.

The floating bar is the page's one primary, docked under the list (it stays put
while the page scrolls); a phone or tablet, which has no in-app bar, gets the
same **Ask anything** entry under the headline, opening the command sheet.
Below, a **Pinned** section as wide as the page holds the widgets, with the
spaces, *Add widget* and cycling in its header row. A first visit pins nothing
— the list already names the agents — so the section is one calm line with
quick-add chips.

The Pinned widgets are a **general dashboard** that fronts the rest of the app: up to **4 views**,
each a **12-column grid of up to 8 live boxes** (Agents, Mission Control, a DB
dashboard, Kubernetes, Insights, Usage, Classrooms). Views **slide** — arrows, dots, `←`/`→`,
swipe — and can **auto-rotate every 30 seconds** (opt-in); every box can be **resized** in
grid units and **zoomed** to fill the page. The layout is a per-device preference
(localStorage), not workspace data: nothing about Home goes through the daemon.

## Setup

None. Home is visible to every authenticated member. On first visit it seeds one
view ("Overview") with only the widgets that have data — Kubernetes when a
cluster is registered, a DB dashboard when one exists; the list above covers
agents and threads. Each **box kind**
is gated by the same RBAC feature as the module it fronts (see the table below);
the "Add box" picker only offers kinds the user can view.

## Walkthrough

### Requests and work updates

From the notification bell or Agents, choose the approval count to open
**Now** with everything that needs you in the current workspace. Opening a request leaves the decision
to you. If another reviewer decides it, Otto removes the request and updates
the badges when it receives the decision. A request that expires or closes
while you are deciding shows a message explaining why the decision failed.

A workflow run that waits for your approval is in the same list, as "‹name›
wants to go ahead" with the step it waits at. **Review** opens the run, where
you decide.

**Updates** lists unread workspace notices, including failed tasks and
blocked workflows. Open an update to inspect the original work. **Mark read**
acknowledges the notice. It leaves the task and its outcome unchanged.

Choose **Snooze 15 min** on a request or update to set it aside on this
device. Expand **Snoozed** and choose **Show now** to bring it back earlier.
Only identifiers and timing are stored with your local snoozes. A fresh
update about the same task appears again. A snooze never extends an approval
deadline.

### Action receipts

Expand **Action receipts** on Home to check recent Jira comments from the
story overview, Jenkins builds, PR approvals, requests for changes, PR
closures and workflow starts. **Open destination** checks the original
workspace and opens the relevant item. It does not repeat the action.

**Accepted** means the destination acknowledged the request. A queued build
can still fail later. A rejected request leaves the draft editable. When a
response is lost, **Outcome unknown** means the action may have happened.
Otto blocks another submission to the same destination until you check.
Choose **Record result** in the form, the notification or Home. If you
verified delivery, choose **It arrived**. If you verified nothing was sent,
choose **It wasn’t sent**, edit and submit when ready. Cancel if unsure.

This history is local to your browser or app on this device, account and
workspace. It keeps the latest 50 settled receipts plus unresolved attempts,
with destination identifiers, action, times and outcome. Comment contents,
build parameters, workflow inputs and provider URLs stay out of receipts.
When device storage is unavailable, **Send once** asks for explicit
confirmation and keeps the receipt in that window until reload. Check
other windows and devices before retrying an uncertain action.

### Recent and Continue

**Recent** combines the current workspace’s local editor files, saved queries,
connections and pull requests with saved task links, paused or finished
foreground sessions and recent designs. When a file or review also belongs to
a saved task, it appears once. **Continue** prefers your last available saved
task, then another recent item. Its label tells you which destination will open.
If Otto cannot verify a link, it stays on Home and offers the next available
item. You can retry the original link or remove it.

Opening a connection from Recent shows its details. Select the original
connection in Database Explorer before reopening a saved query. Opening the
query preserves any unsaved edits and leaves execution to **Run**.

The device keeps up to 50 recent visits per account and workspace, including
local paths and display names. Saved task visits use a reference to the
original link. File contents, SQL, request bodies and headers stay out of
history. Use **Remove from Recent** on a row, or **Manage recent history**
to clear this workspace or all your workspaces on this device. Your tasks,
files, designs, sessions and pinned widget layouts stay in place. Opening an
item again or updating a design can bring it back into Recent.

### Catch up (on-demand)

Choose the **Catch up** tab to assemble a quiet, on-demand summary of what needs
your review since your last visit. It loads only when you open it, and never
changes your default opening route, sends
automatic messages, starts agent runs, or triggers active provider checks.

It reuses already-accessible read-only data for the current workspace (pending
approvals, waiting sessions and threads, work updates, scheduled-task and
personal-agent routines, open pull requests and local reviews, cached CI build
pins, local action receipts) alongside account-level Kubernetes monitor status,
existing Insights reports and passive remaining-usage readings. Each line links
to its evidence and deduplicates overlapping notices so the same event appears
once. Items completed or resolved overnight are listed separately from
unresolved work.

If a source is partial, unavailable, stale or fails to load — including missing
usage or quota readings, or when a workspace has more than 6 repositories or a
repository exceeds the initial 10-PR page cap — Catch up names that source
(with **Check all repos**, **Open Git**, or a source-specific
**Retry** button) and never presents an empty list as a clean slate. A source
that answered in full is not mentioned. On each
unresolved row you can **Review** (read-only navigation to the evidence),
**Snooze 15 min** (sharing snooze state with Home and Notifications for
approvals and work updates), or **Dismiss** (hiding that exact revision until
it changes).

While it is open Catch up keeps itself current: each source is read again
when something it shows changes, and every few minutes otherwise. Pull request
lists come from a remote host, so they are read at most every two minutes (every
fifteen after **Check all repos**). A refresh never moves focus or announces
anything. What could be read shows at once, even when another part failed: a
pull request host that can’t be reached never holds back your local reviews. The
first failed read of a source is silent; the second in a row marks it, and its
last data stays. While pull requests can’t be read, the **Updated** time waits
for them and their host is tried less often, down to every 30 minutes.
**Refresh** reads everything at once.

Preferences, visit timestamps,
snoozes and dismissals are stored per account and workspace in `localStorage`
(`otto.briefing.v1.*`) using only opaque IDs, revisions and timestamps — never
titles, payloads or secrets.

### Timeline (on-demand)

Choose the **Timeline** tab to open a lazy-loaded, chronological view of already-accessible activity in the current workspace:
agent sessions, threads, workflow runs, Git commits, pull requests, local AI
reviews, saved task links, action receipts and work updates. Repeated
notifications fold into the same durable event instead of creating duplicates,
and events from other workspaces never appear.

For a saved issue, a dated entry shows when you last visited its link. Pull
requests show the opening time when supplied and the latest state with the
provider’s update time. The PR author may differ from the person who merged
it. A late notification keeps the original event’s time. The task filter also
includes a saved PR’s head commit when its full ID matches a loaded commit in
the same repository. Abbreviated IDs and branch names cannot establish this link.

Filter the timeline by **time window** (`24h`, `7d`, `30d`, `All`), **Task**,
**Repository**, **Person**, **Agent** or free-text search. Use **Load more** to reveal more
of the current results. Undated saved links appear after dated events and
show **Time unavailable**. Git history and pull requests each cover up to
six repositories per refresh, with up to 20 commits or 15 pull requests per
repository. **All** includes the entire loaded history.

The open timeline adds new commits, reviews and workflow runs by itself and
keeps your place in the list, including a commit made in a terminal. It is also
read again every five minutes. Pull requests come from a remote host, so they
are read at most every two minutes, and less often (down to every 30 minutes)
while that host can’t be reached. Local work keeps appearing meanwhile, and the
second failed read in a row marks the source.

Choose **Resume** to open an entry’s source or restore its saved task link.
Git commits open their repository's history. Returning to Home keeps the
filters and loaded page depth and focuses the previous entry. If that entry
has disappeared, focus moves to the timeline search box. A saved link with a
missing source shows **Source unavailable**. The timeline uses in-memory
state for the current account and workspace. Changing either clears the
filters and selection.

### Time zone and quiet hours

**⋯ → Time zone and quiet hours…** sets the IANA time zone and the quiet-hours
marker once, for both **Catch up** and **Timeline**. They are saved per account
and workspace on this device, in the same record as the other Catch up
preferences, so a time zone set in the earlier Morning briefing still applies.
Quiet hours only mark a time: Otto sends nothing on its own.

### Views

These are the spaces of the **Pinned** section, not the three tabs above.

| Action | How |
|--------|-----|
| Switch view | `‹` / `›` arrows, the dots, `←` / `→` (when no input is focused), a horizontal swipe, or ⌘K → *Home: show "…"* |
| Add a view (max 4) | the dashed `+` next to the dots, or the view-name menu → *Add view* |
| Rename / delete a view | click the view name (or right-click) → *Rename view…* / *Delete view* |
| Auto-rotation | the **30s / Paused** toggle (appears with ≥2 views). Default **off** (moving content is opt-in, WCAG 2.2.2); the thin progress bar under the toolbar shows the countdown, and cycling pauses while the pointer or focus is inside the widgets. Persisted. ⌘K → *Home: pause/resume auto-rotation* |

Rotation is **suspended** while a box is zoomed, a sheet is open, or the user is
mid-gesture (resizing / dragging), and while the tab is hidden — a view is never
swapped out from under an interaction. Any manual navigation restarts the
countdown from zero.

### Boxes

| Action | How |
|--------|-----|
| Add (max 8 per view) | **Add box** → pick a kind |
| Resize | drag the **corner handle** (bottom-end); or focus it and use the arrow keys (one grid unit per press). Width `3..12` columns, height `2..12` rows of 72 px |
| Reorder | drag the **grip** at the start of the header onto another box; or the box menu → *Move left / right* |
| Zoom | the **⤢** button, **double-click the header**, or the box menu → *Zoom in*. `Esc` or **⤡** exits |
| Move to another view | box menu → *Move to "…"* |
| Refresh / open the module / fill width / reset size / remove | box menu (`•` or right-click) |

On phones every box spans the full width (height still applies); resize and
drag-reorder are desktop/tablet affordances.

### Box kinds

| Kind | Feature gate | What it shows | Refresh |
|------|--------------|---------------|---------|
| **Agents** | `agents` | working / need-you / idle / open counts and the live session roster (click a row to open it) | live (workspace store) |
| **Mission Control** | `mission_control` | active / needs-approval / total / spend, the by-status chips, and the most recently updated work items (active first). Rows open the item | live `work_graph_updated` + 30 s |
| **DB dashboard** | `database` | any Database Explorer dashboard — the same `WidgetCard` tiles, each on the dashboard's own refresh cadence. Pick the dashboard once; the choice is stored in the box | per dashboard |
| **Kubernetes** | `kubernetes` | one row per registered cluster from the Monitor overview: health, pods, crash/pending, memory vs limits, rps, error %, version drift. Window picker (1h / 6h / 24h / 7d) stored per box. Falls back to the registry (name / env / version) when the monitor isn't collecting | live `k8s_monitor_cycle` + 60 s |
| **Insights** | `insights` | the newest report of each kind with its plain-text summary (zoomed: every report) | 5 min |
| **Usage** | `usage` | spend / tokens / output / events for 1, 7 or 30 days (per box), a daily-spend sparkline, per-provider bars | 60 s |
| **Status pages** | `browser` | one pinned HTML file or web address — see [Status pages](#status-pages) | on `status_page` changes + 5 s |
| **Classrooms** | `agents` | Otto School — a 3D school: a corridor with a door per workspace, classrooms where every session is a kid at a PC showing its live terminal, a robot headmaster on patrol — see [Classrooms](#classrooms-otto-school) | live (session events + the workspace store; screens every 2 s) |

### Status pages

A box for a page someone keeps up to date: a build report, a run's progress, a
team dashboard. Several boxes can each show another page.

- **An agent publishes one** with `browser_publish_status_page` (`path`,
  `title`). It shows with the agent's name. The agent then only writes the file;
  the box follows. An agent can remove only a page it published, and cannot
  take over a page that you or another running session pinned.
- **You pin one** from the box: **Pin a page**, then an HTML file on the
  connected Mac or a web address. Everyone in the workspace sees it; pinning
  and removing need Browser edit access.
- The title in the box switches between pages. **Open in Browser** opens the page
  in the Browser. **⋯ → Remove this page…** takes it off Home and leaves the file.
- The page runs in a sandboxed frame. It cannot read Otto, your sign-in or files
  outside its folder. A file is shown only while it is pinned and to someone who could still open
  it. Someone who may not read files gets the page and what draws it (styles,
  scripts, images), not other documents beside it.
- Scripts with `type="module"`, as in a default Vite build, do not run in the
  frame. The box says so and offers **Open in Browser**.
- A missing file says so and shows again when it returns. A site that refuses to
  be shown inside other pages says so, with **Open in Browser**.
- Up to 40 pages per workspace.

### Classrooms (Otto School)

A real 3D school of everything you have running. Add it from **Add widget →
Classrooms** (default 8 × 6; it is not in the first-visit seed); **Fill the
page** (⤢ in the widget bar) gives it the whole Home area.

**The corridor.** The school opens in a corridor with lockers, a ceiling and
lamps, and **one door per workspace** — the current workspace first, then the
busiest. Each door has a name plate and a big live sign ("✋ 1 needs you ·
● 2 working · ○ 3 idle"); a room that needs you lights its sign amber (red
when a session failed) and floats a ✋ N badge over its door. With nobody
waiting, a chip at the top-left walks you straight into the **busiest room**.
Drag to look around, **W A S D / arrow keys** to walk, the wheel to step
(when the school has focus or fills the page); hover a door for its summary
and **click it to walk in** (Enter walks through the door you face).

**The classroom.** Behind each door is a classroom built from the Blender
kit: tiled floor, a ceiling with light panels, windows on one wall, a green
board with the workspace name, a bookshelf, posters, a corkboard, plants, a
clock, the headmaster's desk, a detention bench — and a full grid of student
desks, each with a PC. **Light** follows the theme: the light theme is a sunny
afternoon (a low sun through the windows throws soft desk shadows, warm lamps
fill in); the dark theme is evening (moonlight, the lamps carry the room, the
window views go dusky). Every
agent session is a **kid at a desk**, one character per provider (Claude,
Codex, Grok, Antigravity, Shell; any other provider gets the generic kid).
Seating is stable (oldest session first) so a status change never shuffles
the room. **Engine sessions** (workflow steps, swarm, review agents, scheduled
tasks… — live ones only) sit in the back row. Up to 36 front + 6 back seats
per room; the rest are counted in the list.

| Session state | Kid | Pin over its head | PC |
|---|---|---|---|
| working (producing output) | types | green | the live terminal scrolls |
| needs you | hand up, a pulsing amber ring on the floor; the headmaster walks over, reads the screen, turns to you and waves | amber, bobbing | amber "Waiting for you" banner |
| idle / running (alive, quiet) | sits back — and may get up and wander; after 15 min idle it **dozes** (head down) | — | last output |
| just stopped working (turn finished / ended / now waits for you) | stands up, **cheers** (waves) and sits back down; the headmaster gives a thumbs-up | — | — |
| reconnecting (events socket down) | sits still | grey | last output |
| ended (exit 0) | stays, relaxed | blue | last output + green "✓ Finished" |
| failed (non-zero exit, when known) | slumps; the headmaster checks it right after the needs-you kids | red | red "Exited with an error" banner |
| suspended (resumable) | empty chair | — | sleeping screen |
| archived | on the detention bench, head down | — | — |

Every animation is driven by the session's real state or a real change of it
— nobody cheers, raises a hand or slumps at random. Pins hide while you lean
over a monitor (Look at screen). The headmaster is drawn a little smaller than
the kit's model so he never hides a whole row.

**Live screens.** Each monitor shows that session's current terminal screen
(`GET /sessions/{id}/screen`), polled every 2 s for the kids the camera can
see in the room you are in (at most 12), and never while the widget is off
screen. The monitor of the selected kid (and the one you lean over with Look
at screen) is repainted at 2× so it stays crisp up close.

**The room lives.** Idle kids get up now and then (at most a third of them at
once) and walk the aisles to the windows, the bookshelf, the board, the
posters or a classmate's desk to chat — and hurry back the moment their
session starts working or needs you. **Otto, the robot headmaster**, patrols
the lanes: kids that need you first (he reads their screen and nods), then
working kids he hasn't checked lately, and in between he points at the board.
Under `prefers-reduced-motion` everybody stays put and camera moves cut.

**Needs you, at a glance.** A **queue** on the stage (top-right in the
corridor, top-left in a room, where the kid card owns the right) lists
every session that needs you, school-wide — longest waiting first, then the
failed ones (collapsible; the first five, the rest in the list). Click a row
to walk into its room onto that kid (its card opens); ↗ opens the session
directly. The List (and the keyboard / screen-reader list in 3D) starts with
the same **Needs you** section.

**Interaction.** Hover a kid for its tooltip — title, provider, state, when it
was last active, its branch and a **peek** at the last 8 lines of its live
terminal as real text; **click** for its card (title,
provider, status, last active, folder, branch) with **Open session**, **Look
at screen** (the camera leans over the kid's shoulder onto the monitor),
**Check on** (sends the headmaster over), **Detention** and **Kick out…**;
**double-click** opens the session. Right-click a kid for the same menu. Drag
orbits, W A S D pans, the wheel zooms; Esc steps back (screen → room →
corridor), and the breadcrumb in the widget bar does the same.

**Headmaster powers** (only for sessions you can manage — Agents:Edit and a
non-viewer role in that workspace; the daemon re-checks):

- **Kick out…** deletes the session (`DELETE /sessions/{id}`) after a danger
  confirm naming the session, its workspace and that its history goes with it
  (no Undo; a working agent or an engine-owned session gets an extra warning).
  The kid stands up and walks out of the door while the headmaster scolds; a
  failed delete walks it back and toasts the reason.
- **Detention** archives the session (resumable; the usual toast with Undo);
  the kid walks to the detention bench. The bench seats the room's three most
  recently archived sessions — **Release from detention** unarchives one. In the
  list, clicking a detention row selects the kid, or shows its menu in List view.
  It never unarchives. Unarchiving is the row's own **Release** button, which is
  disabled, with the reason, for people who can't manage the session. Closing the
  card, or a detention or kick from it, returns focus to the 3D stage.

**List view and accessibility.** The 3D / List switch (stored per widget)
shows the same classrooms as real buttons; in 3D the list stays in the page
for keyboard and screen-reader users (focusing a kid walks into its room and
selects it). Without WebGL — or after the 3D context is lost, with Retry — the
widget falls back to the list.

**Assets and performance.** The characters and the kit are glTF files in
`ui/public/school/`, built headlessly by Blender from
`ui/assets-src/school/` (`blender/build_school.py`; CC0 sources and licences
in `LICENSES.md`; the node / clip contract in `CONTRACT.md`). `three` and the
models load on first mount only (bundle-budget's `LAZY_ONLY_PKG` keeps three
out of the Home chunk). Only the room you are in is built; static kit pieces
are `InstancedMesh`es, the status pins and the needs-you rings are one
`InstancedMesh` each (re-placed per frame without allocating), the lamp count
is fixed (no shader recompiles on a theme switch). The loop runs at ≤ 30 fps
while the box is on screen and active — it pauses when the widget is
scrolled out of view, its space is inactive or the document is hidden — and
the corridor renders on demand. A software renderer drops shadows and half
the lamps. A lost WebGL context remounts the school on its own (at most twice
a minute, keeping the room) before falling back to the list with Retry. Live screens poll
on the open room's id, so a session status event does not restart the poller.
A status change can refresh the screens early, at most once every 2 s. The
session list loads through `freshness()` like the other boxes, so scrolling
back, sliding back or leaving zoom does not refetch it. While the box is zoomed,
the grid copy releases its 3D school, so only one WebGL context is live.

**Data.** `GET /sessions?archived=false&limit=1000` plus
`GET /sessions?archived=true&limit=60` for the benches (#17b, every workspace
you can see, owner-scoped), refetched on `session_created` /
`session_removed` / `session_archive_changed` / `session_renamed`, overlaid
with the workspace store's rows; status and "needs you" come from the store's
event-fed maps.

Every box's poll is a **setTimeout chain** with ±failure back-off (×2 per
consecutive failure, capped ×8) and skips ticks while the tab is hidden, so a
Home page left open overnight doesn't hammer a broken backend.

## API / WS surface

Home has **no endpoints of its own**. Boxes reuse the read endpoints of their
modules (`/sessions` and `/sessions/{id}/screen` for Classrooms, plus `DELETE /sessions/{id}`,
`POST /sessions/{id}/archive` and its unarchive for kick-out / detention / release, `/workspaces/{ws}/workgraph/summary|items`, `/workspaces/{ws}/db/dashboards|widgets`
+ `/db/widgets/{id}/run`, `/k8s/clusters`, `/k8s/monitor/overview`, `/insights/reports`,
`/usage/status`, `/usage/summary`) and the existing WS ticks (`work_graph_updated`,
`k8s_monitor_cycle`). See [`docs/contracts/api.md`](../contracts/api.md).

## Capabilities & limits

- **4 views × 8 boxes**, hard caps (`MAX_VIEWS`, `MAX_BOXES` in `home.svelte.ts`).
- **Per device.** Layout lives in `localStorage` (`otto_home_views`,
  `otto_home_active`, `otto_home_rotate`); it does not sync between machines or
  users. A malformed / stale persisted layout is sanitized on load (unknown kinds
  dropped, sizes clamped) rather than crashing the page.
- **Auto-rotation is fixed at 30 s** (`ROTATE_MS`).
- **Every space stays mounted.** Switching spaces only toggles `hidden` +
  `inert`; boxes in an off-screen space (or under a zoomed box) get
  `active={false}`, stop polling and keep their data, and resume without an
  immediate fetch while that data is within their cadence. A DB-dashboard
  widget set to **manual only** runs once per widget, never again because its
  space came back on screen.
- The DB-dashboard box renders the same `WidgetCard` as the Dashboards tab, so an
  **editor can delete a widget from Home** (with the usual confirm). Editing a
  widget still happens in the Database Explorer.
- Home is **not** the default landing route — `#/` still opens Agents; the desktop
  app restores whatever route the window last showed.

## Troubleshooting

- **A box shows "unavailable" with an error.** The module behind it is off or
  unreachable (e.g. the usage engine / ClickHouse disabled, Kubernetes console
  off). The box keeps its last good data and backs off; open the module for the
  real diagnostics.
- **Rotation never advances.** Needs ≥2 views, the toggle on, no zoomed box, no
  open sheet, and a visible tab.
- **A kind is missing from "Add box".** Your role can't view that feature.
- **Reset everything.** Remove the three `otto_home_*` keys from localStorage
  (DevTools) — the next visit re-seeds the default view.
