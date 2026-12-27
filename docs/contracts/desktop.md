# Desktop bridge

Otto uses [Rune](https://github.com/anomalyco/rune) for the macOS application,
Metal surface, main window and native view. The embedded WKWebView runs the
same Svelte interface as the web client. Rust owns the additional windows,
panels, menus, local data stores and desktop operations. The daemon API and
WebSocket contracts remain in [api.md](api.md) and [ws.md](ws.md).

The desktop crate stays under `apps/desktop/src-tauri` for existing build paths.
The origin `tauri://localhost` is a compatibility identifier for existing
WebKit data, cookies, IndexedDB and daemon origin checks. Changing it would
disconnect users from their saved workspace state. The desktop runtime uses
Rune and Wry. Neither the Rust crate nor the frontend needs the Tauri runtime.

## Message delivery

The browser-facing API is [ui/src/lib/native](../../ui/src/lib/native).
It sends an invocation with a command, a named JSON argument object, a
per-view key, a document identifier and a request number. A reply includes
the document identifier, number, success flag and value or error. The caller
receives a promise. Unit results are null and clipboard image and icon data
are decoded to an ArrayBuffer. A new page cannot resolve an earlier page's
promise. A window or view created with a reused label has its own serial.

Only the main frame of an allowed bundled document receives
`window.__OTTO_DESKTOP__`. External browser tabs, paired computers, room guests
and preview frames receive no desktop bridge. Native code derives the calling
view and window itself. A clipboard panel can call only clipboard commands.
The `screen_*` commands answer app windows, pop-outs and hosted-room windows
only. Browser access, pane relays and hosted-room context retain their own owner
checks. The standalone web UI keeps its web behavior.

## Commands

Each line names a command and the keys of its argument object. Order is for
readability. Optional keys can be absent. The [dispatcher](../../apps/desktop/src-tauri/src/native/bridge.rs)
deserializes the arguments and delegates to the feature implementation.
The [contract test](../../ui/unit/desktopBridge.test.ts) checks this list
against the dispatcher. Keep both in sync.

### Windows, zoom and events

```text
window_guard(enabled)
window_close()
window_destroy()
window_drag()
window_toggle_maximize()
window_focus()
view_zoom(scale)
save_export(request)
pane_event(target, event, payload)
```

### External links, documents and system notifications

```text
plugin:opener|open_url(url)
plugin:opener|open_path(path)
plugin:opener|reveal_item_in_dir(paths)
plugin:notification|is_permission_granted()
plugin:notification|request_permission()
plugin:notification|notify(options)
```

### Detachable panes

```text
pane_open(route, bounds)
pane_layout(bounds, visible)
pane_state()
pane_to_host(message)
pane_to_guest(message)
pane_detach(pane)
pane_return()
pane_window_action(action, monitor)
pane_monitors()
pane_close()
pane_focus(pane)
```

### Daemon and Dock

```text
daemon_status()
daemon_start()
daemon_restart()
daemon_install()
set_badge_count(count)
```

### Browser and file previews

```text
browser_read_local_file(address)
browser_open(id, url, tabs, private, x, y, width, height)
browser_open_file(id, path, neighbours, x, y, width, height)
browser_attach(id, x, y, width, height)
browser_action(id, action, value)
browser_download(download, action)
browser_bounds(id, x, y, width, height)
browser_navigate(id, url)
browser_eval(id, js)
browser_reload(id)
browser_show(id)
browser_hide(id)
browser_hide_all()
browser_close(id)
browser_close_all()
browser_devtools(id)
browser_clear_data()
```

A tab opens only `http`, `https` and `about:blank`. No page can move a tab to a
`file:` address, and no page can call a command. `tabs: true` says that the
caller handles page events: without it a window a page opens gets a window of
its own, and the page events below stay off. `private: true` gives the tab a
store that exists only while it is open.

`browser_open_file` shows an HTML file as a normal page: scripts and network
on, reload when the file changes, its own data store, and no bridge. The page
can read its own folder and nothing outside it. The answer is
`{path, folder, alone}`. `alone` says why it got only itself: `wide` (the home
folder or above it, a disk, or Otto's own data), `downloaded` (it came from the
internet) or `shared` (directly in Desktop, Documents or Downloads). For the
last two `neighbours: true`, after the person agrees, gives it the folder.

`browser_attach` places a tab that a page opened for itself (`adopted` below).
It never loads an address, because that would end `window.opener`.

`browser_action` runs one action and returns its answer: `find`
(`{text, backwards}`, answers `{found}`), `zoom` (0.25 to 5), `print`, `pdf`
(asks where to save, answers `{saved}`), `back`, `forward`, `stop`, `reload`,
`reload-fresh`, `proceed` (past a certificate error, answers a boolean; its
value is the `url` of the error the person was asked about, and another one is
refused),
`focus`, `report` (send `state` again), `snapshot` (`{image}`, a JPEG `data:`
address of the page as it is, shown where the page was while a menu or dialog
lies over it) and `suspend`. `suspend` unloads a
hidden tab and keeps its history, scroll and forms in memory for the next
`browser_open` with the same address. It answers `{suspended, reason}` and
refuses while the tab is `visible`, `loading`, `playing`, in `capture`, in
`fullscreen`, may hold `typed` text (what a person typed or picked in a field or
an editor and did not send; also when the page cannot tell), has a `download`, a `dialog` or an open
`inspector`, is `private`, or is `linked` to a page that opened it or that it
opened. A page that gives no answer within 3 seconds is `busy` and stays loaded.

`browser_download` takes `cancel` or `reveal`. The path of a download stays
native.

Pages report through `otto://browser-page` with the payload `[tabId, event]`:

| `event.kind` | Fields |
|---|---|
| `state` | `url`, `title`, `loading`, `progress` (0 to 1), `back`, `forward`, `security` (`secure`, `mixed`, `insecure`, `exception`, `file`, `none`), `from` (who opened a page that has no address of its own yet). `url` is the document on screen, never one still loading |
| `committed` | `url`: a new page took the tab |
| `stayed` | `url`: the address asked for brought no page (a download, an answer without content, or loading was stopped). `url` is still on screen |
| `icon` | `url`, `icon` (a `data:image/…` address, at most 100 KiB) |
| `error` | `url`, `host`, `detail`, `proceed`, `reason`: `certificate`, `client-certificate`, `tls`, `dns`, `refused`, `offline`, `lost`, `timeout`, `redirects`, `insecure`, `file`, `crashed`, `stopped` (before the tab's first page came), `other` |
| `open` | `url`, `background`, `private`: open this address in a new tab |
| `adopted` | `tab`, `url`, `from`, `private`: the page opened a tab that keeps its opener. `url` is always `about:blank`: the page that opened it can write into it until its own first page arrives. `from` is the opener's origin, or empty |
| `closed` | The page closed itself |
| `open-file`, `outside` | `path`: a local page opens a file in its folder, or asked for one outside it |
| `changed`, `missing` | The local file changed while text was typed in the page, or it is gone |
| `blocked` | `scheme`: an address no page may open, or `popup` when too many windows are open |
| `chord` | `chord`: a browser key pressed inside the page (`find`, `find-next`, `find-previous`, `address`, `reload`, `print`, `zoom-in`, `zoom-out`, `zoom-reset`, `back`, `forward`) |
| `download` | `id`, `state` (`active`, `done`, `failed`, `cancelled`), `name`, `from`, `received`, `total`, `detail` |

`otto://browser-url` (`[tabId, url]`) follows the address of each document a tab
shows, and repeats it when what was asked for brought no page. No event gives an
address that is only being loaded, so a caller never shows one as the page's.
Every address of a page comes without `user:password@`, except in `open`, which
asks the caller to load it. Titles and file names come on one line, without
characters that turn the direction of text; a path is as the address encodes it.
Message boxes, the sign-in sheet of a site, the file chooser, print and the camera and
microphone question belong to macOS and need nothing from the caller. Browser
extensions, page notifications and location are not supported.

### Window registry, snips and shortcuts

```text
windows_registry()
snip_get_shortcut()
snip_set_shortcut(accel)
open_snip_window(snipId)
shortcuts_list()
shortcuts_set(id, accel)
shortcuts_reset(id)
```

### Assistant bar, menu bar and Keep Awake

```text
bar_show()
bar_hide()
bar_toggle()
bar_resize(height, width, radius)
tray_set_status(running, needsYou)
tray_popover_hide()
tray_info()
keep_awake_state()
keep_awake_start(minutes)
keep_awake_stop()
```

### Clipboard

```text
clipboard_status()
clipboard_set(enabled, paused)
clipboard_clear()
clipboard_open_settings(pane)
clipboard_hide()
clipboard_list(query, kind)
clipboard_text(id)
clipboard_image(id, thumb)
clipboard_icon(bundleId)
clipboard_paste(id, paste)
clipboard_pin(id, pinned)
clipboard_delete(id)
```

`clipboard_open_settings("accessibility")` opens the place where macOS keeps the
permission to press keys: Accessibility, or System & App Protection Override
from macOS 27.3 on.

### Another Mac's screen

```text
screen_open(session, x, y, width, height)
screen_bounds(session, x, y, width, height)
screen_visible(session, visible)
screen_focus(session)
screen_show(session, target)
screen_options(session, view_only, all_shortcuts, actual, max_side, clipboard)
screen_send(session, shortcut)
screen_snapshot(session)
screen_fullscreen(session)
screen_close(session)
screen_ask_shortcuts()
```

A native view shows a screen or an app of another Mac and takes this Mac's mouse
and keyboard for it. `session` comes from the daemon's REST answer. The daemon
gives the app the key and the address for it over `desktop.sock`; the page never
sees them. `screen_open` waits up to 3 seconds for them. They work once, within
60 seconds. Opening an open session again only places and shows its view. A view
belongs to the page that opened it: no other page can use its session, and it
closes with a reload or the window. Side panes, small panels, browser tabs and
pages of other computers cannot use these commands.

The place is in points from the top left of the page. The view lies above all of
the page, so a page hides it while a menu or a dialog is open and shows
`screen_snapshot` instead: a JPEG `data:` address, or an empty text before the
first picture. No other command or event carries a picture, a key or copied text.

`target` is `screen:<id>` or `app:<bundle id>` from the last `state`. In
`screen_options` every key is needed. `max_side` is the longest side of the picture
in pixels, 0 for 2560. Until the first call: control on, `all_shortcuts` off, the
picture fits the view, and the clipboard is not shared. `shortcut` is `lock`,
`spotlight`, `switch_app`, `mission_control` or `force_quit`. `screen_send` is
refused in view only and while the other Mac is not connected.

`all_shortcuts` needs macOS's permission for mouse and keyboard on this Mac, the
viewing one; `grab` says whether it is there. `screen_ask_shortcuts` opens the
page in System Settings where a person gives it.

`otto://screen` reports with the payload `[session, event]`:

| `event.kind` | Fields |
|---|---|
| `state` | The other Mac, whole, when something in it changed: `screens` (`id`, `name`, `x`, `y`, `width`, `height`, `main`), `apps` (`id`, `name`), `showing`, `width`, `height`, `locked`, `can_control`, `can_capture`, `paused` (the person there uses it now), `note` (a sentence, or null), `encoder` |
| `link` | `phase`: `connecting`, `connected`, `reconnecting` or `ended`, `why`: a sentence or null, and `code`: `replaced`, `network` or null. `ended` always has a `why`. `replaced` comes with `ended` when this same Mac opened the other one again, in another window for example: a page must not reopen that session by itself, or two windows end each other forever. `network` means that macOS on this Mac keeps Otto off the local network. With `connecting` or `reconnecting` Otto goes on trying, and the same phase without `code` follows once a person allowed it; after 60 seconds it is `ended`. The last picture stays, dimmed, until `screen_close` |
| `stats` | Once a second while connected: `fps`, `delay_ms`, `slow_ms` (the slowest 5%), `link_ms`, `mbps`, `loss` (0 to 1) |
| `chord` | `chord`: a shortcut that stays with this Mac: `previous`, `next`, `1` to `9`, `leave` or `fullscreen` |
| `grab` | `on`: whether macOS lets Otto take the shortcuts it keeps for itself, such as ⌘Tab. Only while `all_shortcuts` is on: when it is turned on, and when the answer changes |

While another Mac controls this one, the menu bar item turns red with an open
ring, and a click on it shows **Controlled by <name>** and **Stop**.

### Pop-outs, remote computers and rooms

```text
open_popout(route, title)
open_in_otto(route)
open_room_window(url)
open_remote_otto(origin, fingerprint, profile)
open_tailscale_otto(origin, profile)
check_tailscale_dns(origin)
forget_remote_profile(origin, fingerprint, profile)
open_remote_pane(origin, fingerprint, profile, mode, bounds, instance)
update_remote_pane(instance, bounds, visible)
close_remote_pane(instance)
open_host_room_window(origin, credential)
get_host_room_context()
```

Tailscale Serve opens privately by default. On macOS 14 or later an optional
per-account UUID v4 selects an isolated website data store for that exact HTTPS
origin. Serve uses macOS trust on the default HTTPS port. To remove its store,
pass a null fingerprint and the same origin and profile to `forget_remote_profile`.
Pinned connections still require their fingerprint and use separate stores.

### Application updates

```text
update_state()
update_check(quick)
update_download()
update_download_newer()
update_restart(expectedVersion)
update_set_auto(on)
update_set_prereleases(on)
update_skip(version)
update_result_seen()
```

## Saving a file

The optional local export path starts with a `choose` request carrying a
suggested name and the byte length. The native save dialog returns an opaque
ticket or null on cancellation. Each `chunk` carries the ticket, byte offset
and base64 data. Its boolean reply indicates completion. An `abort` request
with the ticket abandons the transfer. The chosen path stays native.

## Events and closing

Event subscriptions are local to the document. The JavaScript facade handles
`plugin:event|listen` and `plugin:event|unlisten` using callback IDs without
sending subscription messages across the native boundary. Targeted events
must name the current view. Native broadcasts visit bundled views only.
Menu events go to the focused host. Detached companions route to their owner.
Native window, panel, tab and pane changes run in delivery order within a
view. Browser evaluation waits for earlier changes and the first document
commit. An evaluation cannot hold up closing the tab.

An editor listening for `otto://close-requested` arms the native close guard
until its final listener leaves or a new document commits. Native close
requests wait for the editor to save, cancel or finish closing. Closing a
detached companion reattaches its pane. A regular close detaches the viewer
from the daemon. Quitting snapshots registered windows and leaves daemon
sessions running.

See the [migration checks](../testing/rune-migration.md) for verification.
