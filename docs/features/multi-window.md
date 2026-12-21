# Multi-window

Open any number of Otto windows, each an independent workspace surface — its
own current module, workspace selection, session tabs, split panes and view
mode — and get the exact same window set back after a relaunch: same frames
(position/size/screen/fullscreen), same workspace, same tabs, same view.

> TL;DR — **File → New Window** (`⌘⇧N`) opens another full Otto window.
> Closing a window forgets it; **quitting** (`⌘Q`, or closing the last window)
> snapshots the whole set and the next launch restores it. Sessions always live
> in the daemon — windows only hold *references*, so nothing restarts or
> duplicates when windows come and go.

---

## How it works

```
apps/desktop/src-tauri/src/windows.rs      window registry + lifecycle
  ~/Library/Application Support/Otto/windows.json
  { "next_id": 3, "windows": [ {label,x,y,w,h,fullscreen}, … ] }

ui/src/lib/win.ts                          per-window identity + key namespacing
  windowId  = ?win=<id> (browser/E2E)  ||  window.__OTTO_WIN__ (Rune)  ||  'main'
  winKey(k) = k                 for the main window (legacy keys, zero migration)
            = otto_win_<id>::k  for secondary windows
```

- **Registry (Rust).** The shell saves the window label, physical frame and
  display scale in `windows.json`. A corrupt or missing file gives a single
  main window. The host restores frames in macOS points and repositions
  windows if a display is missing. For old files without a scale, it uses the
  connected displays and window size to estimate the original scale. This
  can be ambiguous when two displays have overlapping pixel coordinates.
  The host supplies `window.__OTTO_WIN__='<label>'` before the SPA loads.
  If only a hosted room or pop-out remains, Open Otto and deep links open a
  regular workspace and leave that window intact.
- **Per-window SPA state.** All layout keys the workspace store persists
  (`otto_workspace`, `otto_tabs_<ws>`, `otto_view_mode`) plus the router's
  `otto_last_route` go through `winKey()`. Windows share one localStorage, so
  namespacing is what keeps two windows from clobbering each other. State for
  windows that no longer exist is GC'd on boot via the `windows_registry`
  command.
- **Resume a module.** The router remembers the last route seen under every
  sidebar module (keyed by its nav id, so Database / Message Brokers resume
  under Connections) in `sessionStorage` under `winKey('otto_last_by_module')`.
  A sidebar, bottom-nav or ⌘K "Go to" click on another module reopens that
  route (e.g. the exact Kubernetes pod drawer); clicking the module that is
  already active goes to its main page, as does **Open … main page** on the
  module's context menu. Share / room routes are never remembered; the
  side-by-side pane keeps its memory in RAM only. It survives a reload, not a
  relaunch (relaunch restores `otto_last_route`).
- **Close vs quit.** A window can cancel a close while saving edits. Otto
  removes a secondary window's saved frame only after that window closes.
  Quitting with `⌘Q` or closing the last workspace preserves the layout
  for the next launch.
- **Menu routing.** Menu accelerators are app-wide on macOS, so the shell
  emits `otto://menu` to the **focused** window's logical host webview, and
  `menu.ts` listens per webview. Detached companions map back to their owner;
  pane focus determines which document handles pane-local actions. Otherwise
  `⌘W` would close a tab in every window at once.
- **Embedded browser.** Browser-tab child webviews anchor to the window whose
  Browser panel opened them; their `otto://browser-url` / `otto://browser-new-tab`
  events are emitted to that window only, and hide-all/close-all are scoped per
  window.

## Saving an export

When you download an Otto file such as a transcript, an API response or a
Design Hall export on macOS, a Save sheet opens in the window where you
requested it. Choose a folder and filename, then click **Save**. macOS asks
before replacing an existing file. **Cancel** leaves the destination alone.
In a browser, the browser handles downloads.

Leave that window open until the export finishes. A reload or a closed
window ends any unfinished transfer. If the destination changes while the
file is being prepared, choose a new name and try again.

Some tools write files directly through the daemon and use their own
destination controls.

- **Jenkins and GitHub Actions** stream requested logs and artifacts to
  **Downloads** when the desktop connects to the daemon on this Mac. Finder
  reveals the file. Duplicate names get a numbered suffix.
- **[SFTP](./connections-ssh-sftp.md)** asks for a destination folder.
  **[Database Explorer](./database-explorer.md#10-export)** also offers an
  Otto host path when your role allows it.
- For **[S3](./aws-console.md)** objects over 100 MiB, a root user with S3
  edit access can choose a folder on the daemon host. Other readers open a
  short-lived link in their browser.

The desktop [export command](../contracts/desktop.md#saving-a-file) is
available in bundled Otto documents. Only macOS and the native writer know
the selected path. A preview frame, guest room or page opened inside the
Browser panel cannot use that command.

## Capabilities & limits

- Every window is a full workspace surface: any module, any workspace, any
  session — including the same session in two windows (both attach to the one
  daemon PTY, like two viewers of the same terminal).
- Lists stay current across windows, a phone and a second computer: a
  successful create, edit or delete of a listed object (workspaces, repos, git
  and issue accounts, broker clusters, CI connections, MCP servers / profiles
  / policies / rules / tokens, workflows and triggers, scheduled tasks, agent
  rooms, skills, vaults, thread-flow presets, plugins, users, API tokens,
  settings, saved queries, dashboards, network profiles, name themes) sends
  the id-only `resource_changed` cue (ws.md § `resource_changed`) and every
  other client re-reads that list once. A window that was hidden catches up
  when shown; one that was hidden ≥ 5 min, asleep or reconnected re-reads its
  lists. An object deleted elsewhere while open returns to its list with an
  inline notice. Connections, AWS accounts, Kubernetes clusters, personal
  agents, the API client and Design Hall keep their own events.
- The dock badge (working-agent count) is written by the **main** window only —
  it's app-global, so one writer keeps it consistent.
- **Settings → Notifications → Hide notification previews** is off by default.
  Turn it on to hide titles and details in the menu bar and in new macOS
  banners across Otto windows on this Mac. You can still open each item in
  Otto to see the details. The setting leaves existing macOS notifications,
  the in-app notification center and delivery preferences unchanged.
- The `main` window keeps the pre-multi-window localStorage keys, so upgrading
  (or ignoring the feature entirely) changes nothing.
- Browser/E2E contexts select a window identity with `?win=<id>` — that's how
  the Playwright spec (`ui/e2e/desktop-multiwindow.spec.ts`) exercises the
  namespacing without a native shell.
- Window state is macOS-desktop-only (the shell owns it); the web/remote UI is
  untouched.

## Side by side

Inside one window, any two sidebar sections can sit side by side — e.g. Agents
beside Connections. Right-click a sidebar row → **Open side by side** (or
⌥-click it, or `⌘\` for a picker); `⌘\` again, or the pane's ✕, closes it.

```
ui/src/lib/sidePane.ts                  pure rules + the postMessage protocol (unit/sidePane.test.ts)
ui/src/lib/stores/sidePane.svelte.ts    host: route/split/placement, router delegate, message bridge
ui/src/lib/embedGuest.ts                the pane's half (?embed=1): hands window verbs to the host
ui/src/shell/SidePane.svelte            native surface / browser iframe + loading/error cover
ui/src/shell/SplitDivider.svelte        the resizable, keyboard-operable divider
```

- **The pane is the embedded app** (`?embed=1#/<route>`), in a local native
  child webview on desktop and a same-origin iframe in the browser — its
  own router, stores and event socket, the same token. It renders chrome-less
  and keeps this window's keys (it is part of the window, not a new one).
- **One module per pane.** Either document's router hands a navigation to the
  module the OTHER pane shows over to that pane (`RouteDelegate` in
  `router.svelte.ts`); back/forward skip those entries.
- **Keys.** Window verbs pressed in the pane (⌘K, ⌘T, ⌘1, ⌘,, zoom…) run in the
  window; find, history and terminal zoom stay in the pane; session verbs stay
  there while it shows Agents. ⌘W / ⌘A / End Session from the native menu act
  on the pane when it has focus (⌘W closes a non-Agents pane). The pane's own
  ⌘K commands are mirrored into the window's palette.
- **Sync.** The pane follows the window's workspace; theme/terminal settings
  changed in one pane reach the other (`storage` events); whichever pane shows
  Agents owns the session tabs and the other adopts them.
- **Persisted per device** (`otto_side_pane`): the pane's last route, the
  split (25–75%, 360px floor per pane) and which side it's on. Swap is visual
  (CSS order) — neither pane reloads.
- **Once per window, never in the pane:** the native menu bridge, native
  notifications, WS notice toasts, last-route restore, window-key GC, the
  service worker, git auto-fetch (unless the pane shows Git), the palette's
  own command sets.
- **Detaching.** The desktop app can move either side into a native floating
  window and return it without replacing either live document. Closing the
  detached window returns the split. See [Detachable panes](./detachable-panes.md).
- **Limits.** Creating a split requires desktop width in a normal Otto window
  (not pop-outs, phone or tablet). Native side panes stay alive while detached
  or temporarily hidden. Native browser surfaces inside an embedded pane use
  their web fallback. Each pane is a full app instance — a second event socket
  and store set while it's open.

## Troubleshooting

- **A window reopened off-screen** — shouldn't happen (frames are clamped to
  the available monitors at restore); if a frame is somehow bad, delete
  `~/Library/Application Support/Otto/windows.json` and relaunch.
- **Windows don't restore** — check the file above exists and is valid JSON;
  the shell logs registry save failures to the app's stderr log.
- **Same tab layout in every window** — that's the pre-feature behavior; make
  sure the app was rebuilt (secondary windows need `__OTTO_WIN__` injected by
  the shell).
- **Secondary window won't drag or maximize on double-click** — the custom
  title bar uses the [desktop bridge](../contracts/desktop.md). Only the
  bundled window can handle the gesture. Use the empty part of the title bar
  and check that the app contains the matching frontend and native build.
- **During a desktop update or restart**, workspace windows wait for the
  supervisor when available. Otto retries interrupted reads briefly. If the
  outage lasts longer, choose **Check again** in the status bar or **Retry now**
  on the startup screen. Open editors keep their drafts during
  a daemon-only restart. Otto never automatically resends a write.
- **Every window says it can't reach the daemon** — the offline screen shows
  the desktop supervisor's own diagnosis (`otto://daemon-state`; a window
  opened later reads it through `daemon_status`). "Loaded but not answering"
  is a live but wedged `ottod` that relaunching Otto never replaces: click
  **Restart daemon** there, in the menu-bar popover, or in the menu-bar item's
  right-click menu (`launchctl kickstart -k`, or a reinstall when the job isn't
  loaded). After "install failed: …" the screen also offers **Reinstall
  daemon**. The daemon log is `~/Library/Logs/Otto/ottod.log.YYYY-MM-DD`.
- **The app quit or vanished and you don't know why** — read
  `~/Library/Logs/Otto/desktop.log` (1 MiB, rotates to `desktop.log.1`). One
  line per lifecycle event, in UTC: launch (version, pid), every window close
  request and destroy (label, user close vs programmatic destroy, app windows
  remaining), each exit with its reason (menu quit, last app window closed,
  `ExitRequested` / `Exit`), SIGTERM / SIGINT / SIGHUP, panics (site only —
  details in `desktop-panic.log`), contained AppKit exceptions, uncaught
  Objective-C exceptions, WebContent crashes (the window is reloaded), and an
  `alive` heartbeat every 15 min. A launch after a run that never exited
  cleanly starts with `previous run (pid=…, started=…) ended without a clean
  exit; last event: …` — with no signal or panic before it, the process was
  killed outright (SIGKILL, memory pressure), and the last `alive` bounds when.
