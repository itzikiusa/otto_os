---
id: getting-started
title: Getting started
group: Basics
summary: Set up Otto, add a workspace and run your first agent session in a few minutes.
---
## What it's for

Otto is a macOS app that runs coding-agent CLIs (Claude Code, Codex, Antigravity, a plain shell or your own provider) as live sessions, and connects them to your repos, pull requests, databases, clusters, docs and chat tools.

Everything runs through a local daemon, `ottod`, on your Mac. The daemon owns the sessions, so they keep running when you close the window, reload the UI or open Otto from another device. The app is a view onto that daemon.

This page covers the first run and the shape of the window. Every other section of this guide covers one area of Otto in detail.

## Getting started

To find a page, choose **More** in the sidebar or **Menu** on a small screen. With a keyboard, press `⌘K` and type its name.
<!-- audience:phone -->
On a phone, open **Menu → Commands** at the bottom of the screen.

<!-- end-audience -->

<!-- audience:root -->
1. **Set the root password.** On first launch a setup wizard asks for a root password (at least 10 characters) and an optional display name. The root account manages users, workspaces and daemon settings.
<!-- end-audience -->

2. **Create your first workspace.** Give it a name and the folder it maps to. You can skip this step and add one later (`⌘K` → **New workspace…** or **File → New Workspace…**).
<!-- audience:editor -->
3. **Open a project.** In [IDE](#/walkthroughs/ide), open the project switcher and choose **New project…**. On a phone the switcher is at the bottom of **Files**. Paste a path and choose **Scan**. If your folder is missing, select **All folders**. For the exact path you entered, select **Use this folder**. Choose **Create project** and open a file.
4. **Try an agent.** In [Agents](#/walkthroughs/agents), set up a workspace and check that Otto found your agent CLI. If you just installed one, choose **Re-check**. **Start your first agent** opens a session and asks the agent to explain your project. To start without that request, choose **Dismiss** to close the setup guide, then choose **New session** or press `⌘T`. For a conversation, open [Threads](#/walkthroughs/threads) and use the composer or choose **New thread**.
<!-- end-audience -->

<!-- audience:root -->
5. **Add a connection.** The owner can open [Connections](#/walkthroughs/connections) and choose **New connection**. With no profiles yet, choose a kind such as **MySQL** in the dialog. With existing profiles, first pick a category from the menu.
<!-- end-audience -->
6. **Open a saved report.** In the [IDE guide](#/walkthroughs/ide), see **Security reports**. Choose your named local project, then **Security**. Select a date under **Report** to read earlier results. Use **Scan now** only to request a new report. **Back to IDE** returns to your files. For summaries of agent activity, open [Insights](#/walkthroughs/insights). The owner can run reports there.
7. **Find a command.** Press `⌘K` to look up a module, session, repository or saved workspace task.

## Provider glossary

- **CLI** means command-line interface. Claude Code uses `claude`, Codex uses `codex` and Antigravity uses `agy`.
- **Account** selects the subscription or credentials an agent uses. **Model** chooses the engine that answers. **Effort** controls reasoning when available.
- **Plan** asks for a proposed approach. **Supervised** requests approval for commands and changes. Neither is a read-only guarantee.
- **Context** is what the model can consider in a turn. A **token** is a piece of input or output, often part of a word.
- **MCP** connects the agent to tools and data. Check a tool’s permissions before approving a request.

## Shared terms

- **Workspace** — the shared space for agent sessions, repositories, connections, review runs and **Workspace context** (**Settings → Workspace context**).
- **Project** — an open folder or a named **IDE** project with one or more folders, run configurations and toolchains.
- **Session vs Thread** — a terminal **session** runs a command line. A **thread** is a conversation. In **Agents**, use `⌘T` to choose **Terminal** or **Thread**. **Threads** brings your conversations together in one inbox. Both kinds of work continue when you reload Otto.
- **Reports, groups, occurrences and review states** — **IDE → Security** saves scan **reports** per named local project. Each report organizes individual **occurrences** into **groups** (by rule or package) with explicit **review states** (**Open**, **In progress**, **Not relevant**, **False positive**, plus **Confirmed**, **Deferred**, **Accepted risk** and **Duplicate** in **Review history**). **Insights** saves periodic narrative reports across all agent activity.

## Everything it can do

**The window**
- **Sidebar**: frequently used modules appear first. Expand **More** to see the others. Press `⌘1` to show or hide the sidebar. Reorder or hide items in **Settings → Appearance → Sidebar**, or use **Customize sidebar** at the bottom of the expanded sidebar.
- **Tab bar**: your open sessions and connections. Right-click a tab to close others, close to the right, reopen a closed tab, share a session, open it in a new window, or switch between the tabbed and tiled views.
- **Side panel**: an icon rail on the right of every page. Click an icon to open that tab (Git, Files, Notes, Browser, API; beside an agent session also Activity, Outputs, Canvas and Info); click it again to fold back to the rail. In a session, Git and Files follow the session's folder; elsewhere they use the workspace folder, and the folder bar picks another. Press `⌘J` to toggle it. Drag its edge to resize it; double-click the edge to reset.
- **Status bar**: working agents, the network listener state, the current branch and a clock. The floating bar docks here as a small **Ask Otto** chip.
- **Floating bar**: the "Type or speak…" pill at the bottom of the window. It's the command bar and Ask Otto in one. See [Command bar](#/walkthroughs/command-bar).

**Workspaces and sessions**
- A workspace groups sessions, repositories and connections around a folder. Switch workspaces from the sidebar or with ⌘K → "Switch to workspace …". Add one with ⌘K → "New workspace…", or **File → New Workspace…**.
- New sessions can also run with **No workspace**. They start in your home folder and are listed under "No workspace" in the sidebar.
- Closing the window or reloading the UI leaves the daemon running. If an agent exits, check its session status before resuming.
- Choose what closing a tab does in **Settings → Appearance → Closing a session tab**: ask every time, always archive (resumable later) or always delete.

**Moving around**
- Press `⌘K` and search for a command such as **Go to IDE**. You can also find modules hidden from your sidebar.
- `⌘⇧←` and `⌘⇧→` move back and forward through the pages you visited.
- Press `?` anywhere outside a text field for the keyboard shortcut sheet.
- **Help → Otto Help** in the menu bar, or **Help** at the bottom of the sidebar, opens this guide.

**Make it yours** (Settings → Appearance, saved per device)
- Theme: Native (macOS vibrancy and the system accent), Pro Dark or Warm. Scheme: Auto, Light or Dark.
- Accent color, backdrop (None, Subtle or Wallpaper, including your own photo) and **Reduce transparency**.
- Layout direction: left-to-right or right-to-left.
- Terminal font (System, Cousine or Menlo) and an optional right-to-left mode for terminal text.
- Floating bar behavior: Auto, Always full, Docked or Hidden.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `⌘K` | Open the command bar (commands, search and Ask Otto) |
| `⌘I` | Ask Otto in plain English |
| `⌘T` | New session |
| `⌘W` | Close the current tab |
| `⌘1` | Show or hide the sidebar |
| `⌘J` | Show or hide the Side panel |
| `⌘,` | Open Settings |
| `?` | Show all keyboard shortcuts |

The full list is in [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts).

## Tips and limits

- The daemon listens on `127.0.0.1:7700`, so only your Mac can reach it by default. Reaching Otto from a phone or another computer is opt-in. See [Phone and remote](#/walkthroughs/phone-and-remote).
- If a module is missing from the sidebar, check **More** or look it up with `⌘K`. If you still cannot open it, ask your workspace admin which features your role can use.
- Otto starts agent CLIs for you but doesn't install them. Install `claude`, `codex` or another CLI yourself, then press ⌘U to update every installed CLI in one go later.
- Settings under Appearance are saved per device, so your phone and your Mac can look different.
- Tokens and passwords are stored in the macOS Keychain, never in Otto's database.

## Related

- [Command bar](#/walkthroughs/command-bar)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
- [Agents](#/walkthroughs/agents)
- [Threads](#/walkthroughs/threads)
- [IDE](#/walkthroughs/ide)
- [Connections](#/walkthroughs/connections)
- [Insights](#/walkthroughs/insights)
- [Home](#/walkthroughs/home)
- [Desktop app](#/walkthroughs/desktop-app)
- [Phone and remote](#/walkthroughs/phone-and-remote)
