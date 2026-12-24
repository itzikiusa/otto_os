---
id: agents
title: Agents
group: Work
route: agents
summary: Run Claude Code, Codex, Antigravity, custom agent CLIs and plain shells as live terminal sessions you can split, tile, hand over and resume.
---

## What it's for

In Agents you can open a **Terminal** session or a **Thread** in a pane. A terminal session runs a CLI on your Mac and a thread gives you a conversation with an agent. Otto keeps them running when you close the window. Open [Threads](#/walkthroughs/threads) for an inbox with approvals and review notes.

## Getting started

1. On first use, set up a workspace and choose an installed agent CLI. If Otto found none, install one and choose **Re-check**. Recommended skills are optional. **Start your first agent** opens a session and asks the agent to explain your project. To start without that request, choose **Dismiss** to close the setup guide and continue below.
2. To start a session yourself, choose **New session** or press `⌘T`. Keep **Terminal** for a command line or choose **Thread** for a conversation.
3. Choose an available provider. Hover over a disabled card to see why it is unavailable. You can enter a **First message** or leave it blank.
4. Open **Options** to check the **Workspace**. With **No workspace**, the default working folder is your home folder. Check the destination before starting.
5. In **Options** you can also set a **Title** or use **Browse…** to choose a **Working folder**.
6. Choose **Start session** for a terminal or **Start thread** for a conversation. You can also press `⌘↵`. The new pane opens in Agents.

## Everything it can do

**Starting sessions**
- Providers: `claude` (Claude Code CLI), `codex` (Codex CLI), `agy` (Antigravity), `shell` (a login shell), plus custom providers added in Settings → Providers.
- Start several at once: use the `−` / `+` stepper on each card (up to 20 per provider). "2 codex, 3 claude and 1 shell" is one trip; the batch opens tiled. A title becomes a numbered base name ("fix tests 1", "fix tests 2"…).
- Pin a model for the session (single-provider batches only), pick a subscription account for `claude` or `codex` (**Add account**, **Sign in**, **Check sign-in**), and choose a network profile that tunnels named endpoints through an SSH bastion.
- The working folder can be any folder on this Mac, inside a workspace or not. Recent folders are suggested. Missing folders are created.
- **Additional directories** are passed to the agent as `--add-dir` (ignored for `shell`).
- **Browser tools** (`claude`, `codex`): gives the agent a real browser through MCP.
- **Preview context** (`claude`, `codex`, in a workspace): shows exactly which skills, soul and context Otto will inject before the agent starts.
- **New session (no workspace)**: from ⌘K or by right-clicking the Agents list. These sessions appear in a **No workspace** group in the sidebar.
- Session names come from your naming theme (Settings → Session Names) when you leave the title blank.

**Views**
- **One** shows a tab per open session. Drag tabs to reorder. **×** or a middle-click closes the view; the session keeps running. Right-click a tab for Rename, Close others, Close all tabs, Reopen closed tab, Share…, Open in New Window (desktop app) and **End session…**.
- **Next that needs you**, beside One and Tiles, counts the sessions waiting for you, says which workspace the next one is in, and opens it.
- **Split panes**: split any pane left/right/up/down, up to 15 panes. Drag any divider (arrow keys, `Home` and `End` also work on a focused divider). Drag a pane by its grip onto another pane's center to swap, or onto an edge to split beside it. Layout presets: Equal columns, Equal rows, One above two, One beside two, Grid (the page's ⋯ › **Arrange panes**, the pane ⋯ menu or ⌘K). The layout is remembered per workspace.
- **Tiles**: every session of the current workspace in a grid. **Tiles from all workspaces**, in the page's ⋯, adds the others. Point at a tile's header for Terminal or Chat and zoom; they are in its ⋯ too. Up to 15 tiles are live at once; the rest show a light placeholder and only connect when you click **Click to attach**, so opening the grid doesn't wake every suspended agent. Drag tiles to reorder. **Free layout**, in the page's ⋯, turns the grid into split panes.
- A **Terminal** pane stays a terminal. To open a conversation alongside it, choose **New session** and select **Thread**.

**Terminal**
- Full scrollback survives reconnects (the daemon keeps 10,000 lines per session). Find (`⌘F`, or the search button in the pane header) searches the screen and the daemon's full buffer. `⌘F` reaches the active pane's terminal even when you last clicked its header or a side panel
- Click (or `⌘`/`⌃`-click) a URL to open it in your browser, or a file reference like `src/App.svelte:42` to open it in the Files panel.
- `⌥`-drag selects text in agent CLIs (they capture the mouse); the selection stays while the agent keeps writing, until you copy, click or type. `⌘C` copies it, with or without `⌥` still held. Copy-on-select is a toggle in the pane's ⋯ menu.
- Paste an image and Otto uploads it, then types the saved file's path into the terminal.
- `⇧↵` inserts a newline in the agent's prompt instead of submitting.
- Terminal font size: the zoom keys while the terminal is focused, or *Settings → Appearance → Terminal font size*.

**Broadcast**
- Choose **Broadcast** above the panes when at least two terminal sessions are visible and all are in one workspace or all are under **No workspace**. Type a message and press `Enter` to send it to those sessions. Choose **Exit broadcast** to leave, or press `Esc` in the field to exit and clear the draft.
- To choose recipients, press `⌘⇧B` to open **Broadcast message**. All eligible live sessions start selected. Review **Sessions** before pressing `Enter` to send.

**Hand over**
- **Hand over to…** (pane ⋯ menu or ⌘K) moves an agent's working context to a new agent or an existing one in the same workspace. Otto summarizes the recent work into a brief and types it into the target.
- Options: a focus note, include git state, review the brief before sending, fast summary, and archive the source once you confirm the target received it. Failed deliveries keep the brief and can be retried.

**Session lifecycle**
- Status dots: running, working, idle, exited, suspended (resumable). **Quiet** is idle for an agent that doesn't report when it finishes (every agent except Claude and Codex): it shows no new output, and may be done or still busy. Its tab, row and notification say it went quiet, never that it finished. A session stays **working** while an agent it started is still working (a background agent or a teammate, not a background command such as a dev server; Antigravity also stays working while its own command runs); hover the dot to see "Working: 2 agents running". A **Needs you** badge marks a session waiting for your input or a permission, or whose last reply ended with a question.
- Sessions resume on open after a daemon restart. `claude`, `codex` and `agy` conversations resume when their conversation id was captured. A `shell` always comes back as a fresh shell, and an agent you started inside it is resumed with its own resume command.
- Sessions you start here are never auto-suspended. Background sessions (workflows, reviews, channels…) are suspended after 5 idle minutes to free memory, and the pane header's details chip shows the countdown (hover it, or click it for the full details). **Pin (keep alive)** stops that.
- **Restart session** respawns the process (resuming the conversation when possible). It's in the pane's ⋯ menu and, while an agent is running, in the sidebar row menu (for a stuck process). If the agent is mid-turn, Otto asks first.
- A **×** only closes a view: the session keeps running, and `⌘⇧T` reopens its tab. **End** in the pane header stops the session: archive it to keep its history, or delete it with its history.
- Choose **Select sessions** in the list's filter menu to archive or delete many together. Archived sessions are under **History** at the bottom of the list, where you can restore them.

**Around the session**
- Pane ⋯ menu: Rename…, Additional directories…, Hand over to…, Attach issue…, Attach product story… (injects the refined story into the session), Canvas…, Pin, Archive, Delete.
- Side panel (`⌘J`), beside the focused session: Git, Files, Notes, Activity (the agent's tool calls, commands, file edits and task progress, plus your own notes), Outputs (files, PRs, images and reports the agent produced, with previews), Canvas, Info, Browser and API.
- **Share…** creates a link to watch (Viewer) or type in (Editor) a session, with an expiry, an optional label and an optional emailed one-time code.
- The list: search for a session, switch between **All workspaces** and the current one, and press **needs you** or **working** above it to see only those. Sessions sit under their workspace's heading and keep their place while agents work; the filter menu has recent activity, status, a manual order and **Select sessions**. Refresh, usage and adding a workspace are in the page's ⋯. **Slack and Telegram** and **History** are at the bottom.
- **Update all CLIs** (`⌘U`) runs each provider's update command in a session.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| `⌘T` | New session (`⌃⇧T` when Otto runs in a browser tab) |
| `⌘↵` | Start the session from anywhere in the **New session** sheet |
| `←` `→` `↑` `↓` | Switch between available providers in **New session** (`Home` / `End` for first / last) |
| `+` / `−` | One more / one less session for the selected provider card |
| `⌘W` | Close the tab in front; its session keeps running (`⌃⇧W` in a browser tab) |
| `⌘⇧T` | Reopen closed tab |
| `⌃Tab` / `⌃⇧Tab` | Next / previous tab |
| `⌘]` / `⌘[` | Next / previous session |
| `⌃1`…`⌃9` | Jump to session 1–9 |
| `⌘D` | Split vertically |
| `⌘⇧D` | Split horizontally |
| `⌘⌥←` `⌘⌥→` `⌘⌥↑` `⌘⌥↓` | Move the focused pane left, right, up or down |
| `⌘⌥S` | Swap the focused pane with the next |
| `⌘F` | Find in the terminal |
| `⌘C` / `⌃⇧C` | Copy the terminal selection |
| `⌃⇧V` | Paste into the terminal from the clipboard |
| `⇧↵` | New line in the agent's prompt |
| `⌥`-drag | Select text in an agent terminal |
| `⌘+` / `⌘−` / `⌘0` | Terminal font larger / smaller / reset (terminal focused) |
| `⌘⇧B` | Open **Broadcast message** to choose sessions |
| `⌘U` | Update all agent CLIs |
| `⌘J` | Toggle the Side panel |

## Tips and limits

- Access needs the **Agents** feature: View to watch, Edit to start, type into, restart, archive or hand over. You see only your own sessions; workspace admins see everyone's. A workspace Viewer can watch a terminal but not type.
- Resume depends on the provider's transcript on disk. If the CLI has cleaned it up, the session reopens without its earlier conversation.
- By default agents run with their skip-permissions flag so they never block on tool approval. Turn this off in Settings → Providers (applies to new sessions).
- The OS sandbox is off by default. Turn it on in Settings → Daemon → Process sandbox to limit where agents can write.
- A session started in your home folder is trusted for, and may write anywhere under, `~`. Pick a narrower folder to keep it confined.
- Hand over only works within one workspace, and only to reasoning agents (not `shell`).
- Pop-out windows (**Open in New Window**) are only in the desktop app.
- "Isolate sessions to this device" in Settings → Appearance hides sessions started on other devices. They keep running; check it if a session seems to be missing.

## Related

- [Threads](#/walkthroughs/threads)
- [IDE](#/walkthroughs/ide)
- [Command bar](#/walkthroughs/command-bar)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
- [Phone and remote access](#/walkthroughs/phone-and-remote)
- [Connections](#/walkthroughs/connections)
