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
Browser access, pane relays and hosted-room context retain their own owner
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
daemon_lock_diagnosis()
daemon_sidecar_status()
quit_blockers()
quit_register_blocker(blocker)
quit_clear_blocker(id)
set_badge_count(count)
```

### Browser and file previews

```text
browser_read_local_file(address)
browser_open(id, url, x, y, width, height)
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

### Window registry, startup, snips and shortcuts

```text
windows_registry()
windows_recover_offscreen()
startup_summary()
startup_mark_interactive(elapsedMs)
startup_record_active_pane(windowLabel, paneId, route)
startup_last_active_pane()
startup_enqueue_indexing(taskId)
startup_poll_indexing()
startup_get_diagnostics_opt_in()
startup_set_diagnostics_opt_in(enabled)
startup_diagnostics_bundle()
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
clipboard_set(enabled, paused, excludedBundleIds)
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

All three `clipboard_set` fields are optional. An omitted or null
`excludedBundleIds` keeps the local policy. An array replaces it and an empty
array clears it. Supply up to 256 dot-separated bundle identifiers of up
to 255 ASCII characters each (letters, digits, hyphens and dots). Matching
ignores case. Status includes `excluded_bundle_ids`. When exclusions are
configured, the capture watcher skips copies if the frontmost app matches
or its identifier is unavailable. Existing history remains intact.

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
update_restart_forced(expectedVersion, force)
update_readiness()
update_report_work(item)
update_mark_checkpointed(id)
update_clear_work(id)
update_checkpoint_ack(requestId, ok, error, checkpointedIds)
update_disk_headroom()
update_set_auto(on)
update_set_prereleases(on)
update_skip(version)
update_result_seen()
update_plugin_compatibility(targetVersion)
update_set_bandwidth_cap(manualKbps, activeCallKbps, activeCall)
update_space_requirements()
update_defer_restart(version, hours, reason)
update_filtered_notes(enabledModules, notes)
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
