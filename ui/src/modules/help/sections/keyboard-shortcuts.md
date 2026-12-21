---
id: keyboard-shortcuts
title: Keyboard shortcuts
group: Basics
summary: Every shortcut that works across Otto, from the command bar to sessions, panes, zoom and the system-wide chords.
---
## What it's for

This page lists every shortcut that works everywhere in Otto, the system-wide chords the desktop app adds, and the page shortcuts that reuse a global chord. A page with many of its own keys (Database, Kubernetes) lists the rest in its guide.

You can also press `?` anywhere outside a text field to open the shortcut sheet over the current page.

## Getting started

1. Press `?` to open the shortcut sheet. Press `Esc` to close it.
2. Press `⌘K` and type any command name. If a command has a shortcut, the result row shows it on the right.
3. Learn the core 4 first: `⌘K` (command bar), `⌘T` (new session), `⌘W` (close tab) and `⌘1` (sidebar).

## Everything it can do

- **Shortcut sheet**: press `?` outside a text field for the same tables as this page, over whatever you are doing.
- **Shortcuts in the command bar**: every ⌘K result that has a shortcut shows it, so searching for a command also teaches its keys.
- **App-wide shortcuts**: navigation, panels, find, reload, zoom and CLI updates work on every page.
- **Sessions and panes**: open, close, reopen and cycle tabs, jump to a tab by number, split the view and move panes around.
- **Terminal keys**: new lines in an agent prompt, copy and paste, scrollback search and a per-terminal font size.
<!-- audience:desktop -->
- **Desktop menus**: new windows, quit, hide, minimise and full screen from the macOS menu bar.
- **System-wide chords**: the desktop app adds chords that work in any app: the Otto bar and snipping.
<!-- end-audience -->
- **Threads**: switch threads, stop the agent, answer an approval and step through your messages without the mouse.
- **Page shortcuts**: a few pages add a chord or reuse a global one for their own action while you're on them. They're listed in the last table below.

## Keyboard shortcuts

**App and navigation**

| Keys | Action |
|---|---|
| `⌘K` | Floating bar — commands and Ask Otto (the palette sheet on phone, tablet, in a pop-out or with the bar hidden) |
| `⌘I` | Ask Otto in plain English (not in a code editor) |
| `⌘,` | Open Settings |
| `?` | Show the keyboard shortcut sheet |
| `⌘1` | Show or hide the sidebar |
| `⌘B` | Hide or show this page's list (Threads, Files, Tables …) |
| `⌥⌘B` | Hide or show this page's details pane |
| `⌘J` | Show or hide the Side panel |
| `⌘⇧←` / `⌘⇧→` | Go back / forward through the pages you visited (not while typing in a field) |
| `⌘\` | Open or close the side-by-side pane |
| `⌥-click` | On a sidebar item: open it side by side |
| `⌥↑` / `⌥↓` | In the sidebar: move a Favorite up / down (any row while customizing) |
| `⌘F` | Find: in the focused terminal or query editor, else in the active session's terminal, otherwise on the page |
| `⌘⇧R` | Reload the UI. Sessions keep running in the daemon |
| `⌘U` / `⌘⇧U` | Update all installed agent CLIs (asks first; not in a text field) |
| `⌘⇧S` | Take a snip: capture a screen region and annotate it |
| `⌘⇧B` | Broadcast a message to your sessions |
| `⌘⇧A` | Open the cross-workspace triage bar (approvals and waiting sessions) |

**Command bar**

| Keys | Action |
|---|---|
| `↑` / `↓` | Move through the results |
| `↵` | Run the selected row |
| `⌘↵` | Ask Otto with what you typed |
| `⌃1` – `⌃4` | Switch space (while the bar has focus) |
| `Esc` | Close space settings, clear the text, then close the bar |
| `⇥` | In the palette sheet: switch between Commands and Plain English |
| `⌘↵` | In Plain English mode: plan the request |

**Sessions and tabs**

| Keys | Action |
|---|---|
| `⌘T` | New session |
| `⌃⇧T` | New session, when Otto runs in a browser tab (the browser keeps `⌘T`) |
| `⌘W` | Close the current tab |
| `⌃⇧W` | Close the current tab, when Otto runs in a browser tab |
| `⌘⇧T` | Reopen the last closed tab |
| `⌃⇥` / `⌃⇧⇥` | Next / previous tab |
| `⌘]` / `⌘[` | Next / previous session (not in a code editor) |
| `⌃1` – `⌃9` | Jump to session tab 1–9 |
| `⌥⌘N` | Jump to the next session that needs you |
| `←` / `→` | Move between tabs when a tab has focus (`Home` / `End` for the first / last) |
| `⌥⇧←` / `⌥⇧→` | Move the focused tab left / right (also in the tab's right-click menu) |
| `⌫` | Close the focused tab |

**New session dialog**

| Keys | Action |
|---|---|
| `←` / `→` | Choose a provider |
| `+` / `-` | Add or remove one more session of the selected provider |
| `⌘↵` | Create the sessions |

On a provider card, `↑` and `↓` also move between available providers. Use `Home` or `End` to jump to the first or last available provider.

**Split panes**

| Keys | Action |
|---|---|
| `⌘D` | Split vertically (not in a code editor) |
| `⌘⇧D` | Split horizontally |
| `⌘⌥←` / `⌘⌥→` | Move the focused pane left / right |
| `⌘⌥↑` / `⌘⌥↓` | Move the focused pane up / down |
| `⌘⌥S` | Swap the focused pane with the next one |

**Terminal**

| Keys | Action |
|---|---|
| `⇧↵` | New line in an agent's prompt instead of sending it |
| `⌘C` | Copy the selected terminal text (`⌃C` still interrupts) |
| `⌘V` | Paste |
| `⌘F` | Search the scrollback (also the pane header's search button) |
| `↵` / `⇧↵` | In terminal search: older / newer match |
| `↑` / `↓` | In terminal search: step through the full-scrollback results list |
| `⌘+` / `⌘-` / `⌘0` | Terminal font bigger / smaller / reset (while the terminal has focus) |

**Find on page**

| Keys | Action |
|---|---|
| `↵` / `⇧↵` | Next / previous match |
| `Esc` | Close find |

**Zoom**

| Keys | Action |
|---|---|
| `⌘+` | Zoom in (the terminal font when a terminal has focus) |
| `⌘-` | Zoom out |
| `⌘0` | Reset zoom |

<!-- audience:desktop -->
**Desktop app menus**

| Keys | Action |
|---|---|
| `⌘⇧N` | New window |
| `⌘Q` | Quit Otto and remember your windows for next launch |
| `⌘H` | Hide Otto |
| `⌘M` | Minimise the window |
| `⌃⌘F` | Enter or exit full screen |
| `⌘A` | Select all |
| `⌃⌘Space` | Emoji & Symbols picker |

**System-wide (desktop app, work in any app)**

| Keys | Action |
|---|---|
| `⌥Space` | Show or hide the Otto bar over any app |
| `⌘⌃⇧2` | Take a snip |

<!-- end-audience -->

**Threads**

| Keys | Action |
|---|---|
| `⌘T` | New thread (instead of a terminal session) |
| `⌥⌘↓` / `⌥⌘↑` | Next / previous thread in the list |
| `⌥⌘N` | Open the next thread that needs you |
| `⌘K` | Threads first: `↵` opens one, `⌘↵` opens it beside the current one |
| `F2` | Rename the thread (or double-click its title) |
| `⌘Z` | Undo the last pin, Move to History or side-chat dismiss (outside a text field) |
| `↵` / `⌘↵` | Send; while the agent works, the default delivery (Queue or Steer) / the other one |
| `Esc` / `⌘.` | Stop the agent (`Esc` twice when the composer has text) |
| `⌘↵` / `⌘⌫` | With an approval waiting and the composer empty: Allow once / Deny |
| `⇧⇥` | Turn Plan mode on or off |
| `↑` / `↓` | In an empty composer: earlier / later prompts you sent in this thread |
| `⌥↑` / `⌥↓` | In a long thread: previous / next message of yours (not while typing) |
| `⌘F` | Find in the thread, older loaded messages included |

**Page shortcuts**

| Keys | Action |
|---|---|
| `⌘S` | Save what you are editing: a Vault note, a skill, a Design Hall artifact, a brand kit, an API request or a database query |
| `⌘E` | In a Vault note: switch between editing and reading |
| `⌘O` / `⌘N` | On the Vault page: open or switch vault / new note |
| `⌘F` | In the Git graph: search commits instead of the page |
| `⌘⇧F` | On the Git page: fetch |
| `⌘⇧L` | On the Git page: pull |
| `⌘⇧P` | On the Git page: push (or publish) the branch |
| `⌥⌘S` | On the Git page: stash the working changes |
| `⌘⇧O` | On the Git page: switch branch (type to filter) |
| `⌘B` | In a Database query: collapse or restore the schema sidebar |
| `⌥⌘V` | In a Database query: paste from the clipboard ring (copies made in Otto) |
| `⌘R` | In a live browser tab: reload the page instead of Otto |
| `⌘↵` | On the API page: send the request |
| `⌘T` | On the API page: new request tab instead of a new session |
| `⌘D` | On the API page: duplicate the request instead of splitting |
| `⌘⌥←` / `⌘⌥→` | In a Database pane: previous / next query tab instead of moving the pane |
| `?` | In a Kubernetes cluster view: that view's own key hints instead of this sheet |

## Tips and limits

- Shortcuts shown with `⌃` (like `⌃⇥` and `⌃1`) need the Control key. `⌘1` shows or hides the sidebar; `⌃1` jumps to the first session tab.
- Adding `⌥` changes a shortcut. For example, `⌘B` toggles the list and `⌥⌘B` toggles the details pane on pages that support them.
- In the [IDE](#/walkthroughs/ide), the active keymap takes precedence over matching app shortcuts. Open **Keymap** in IDE settings to check the bindings for **JetBrains**, **VS Code / Standard** or **Vim**.
- In a terminal, `⌘C` or `⌃⇧C` copies selected text. Paste with `⌘V` or `⌃⇧V`. `⌃C` still interrupts the running program.
- In a browser tab, the browser keeps `⌘T`, `⌘W` and `⌘⇧T` for itself. Use `⌃⇧T` and `⌃⇧W` instead, or install Otto as an app.
<!-- audience:phone -->
- On a phone, choose **Menu → Commands** for the command palette. A terminal session’s **⋯** menu includes **New session…** and **Find in terminal**. With multiple sessions and edit access, choose **Share and hand over → Broadcast to all sessions…**.
<!-- end-audience -->
<!-- audience:desktop -->
- The system-wide chords only work while the desktop app is running. Change or turn off the snip chord in **Settings → Snipping**. If another app already holds a chord, only that chord stops working.
<!-- end-audience -->
- Backspace outside a text field does nothing, so a missed click never navigates away from the page.

<!-- audience:desktop -->
## Clipboard History (desktop app)

- **Default global shortcut:** `⌘⌃⇧V` opens the floating Clipboard History panel over any app (customizable in **Settings → Clipboard history**).
- **Keyboard-first flow:** type immediately to filter text, links, files, and images; use `↑` / `↓` to move selection, `↵` to paste into the active app (or copy if Accessibility isn’t granted), and `⌘K` for **Copy to Clipboard**, **Pin/Unpin**, **Delete Entry**, **Pause Capture**, or **Clear History**.

<!-- end-audience -->

## Related

- [Command bar](#/walkthroughs/command-bar)
- [Desktop app](#/walkthroughs/desktop-app)
- [Phone and remote](#/walkthroughs/phone-and-remote)
- [Agents](#/walkthroughs/agents)
- [Getting started](#/walkthroughs/getting-started)
