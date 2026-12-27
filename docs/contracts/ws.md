# Otto WebSocket Contract (FROZEN)

Ordinary WS endpoints below use a bearer token validated BEFORE the upgrade
completes; invalid token → HTTP 401, no upgrade.

Session rooms have separate capability-authenticated [room sockets](./rooms.md);
room credentials are never accepted by ordinary terminal/event sockets.

- The event stream (`/ws/events`) accepts the token via the
  `Sec-WebSocket-Protocol` request header — the client offers
  `["otto-bearer", "<token>"]` and the server echoes back `otto-bearer` on
  success. This keeps the token out of the URL/query string (which is logged by
  proxies and servers). A `?token=<bearer token>` query parameter is **not**
  accepted (401) — on this or any other daemon socket (S11-312).
- The terminal stream (`/ws/term/{session_id}`) accepts the token the same way:
  prefer `Sec-WebSocket-Protocol: otto-bearer, <token>` (server echoes back
  `otto-bearer` on success, keeping the share token out of the URL). `?token=`
  is refused (401); so are `/ws/lsp`, `/ws/api-client/stream` and
  `/ws/browser/{tab_id}/live`, which take the bearer the same way.

## 1. Terminal stream — `WS /ws/term/{session_id}`

Auth: `Sec-WebSocket-Protocol: otto-bearer, <token>` (server echoes
`otto-bearer` subprotocol on success, keeping the bearer token out of the URL).
A `?token=<bearer token>` query parameter is refused (401). A token that verifies is never refused; an IP whose tokens fail
validation too many times gets 429 (instead of 401) for further FAILED attempts.
The IP is the tunnel-aware client IP (the `trusted_client_ip_header` setting's
header — by default `CF-Connecting-IP` for a loopback request naming a non-Funnel
Public link domain — else the socket peer; IPv6 is keyed by /64, and a full
throttle map fails closed for untracked IPs). A store error is 503 and
never counted.

**Attach intent — `?view=1` (optional).** By default an attach that may type
resumes an exited-but-resumable agent session (`ensure_live`: the provider CLI
is respawned with `--resume` so the terminal comes back live). A client that
only *shows* the session, such as a grid tile or embedded agent-output
viewer, adds `view=1` to avoid spawning the CLI. Automatic reconnects use
the pane's current `resumeOnOpen` setting. Passive panes keep `view=1`,
while a focused pane configured to resume can wake the session. For a dormant session opened with `view=1`, the
initial `status` frame reports the dormant value
(`reconnectable`) and the `scrollback` reply is empty (`epoch` 0). The first
`input` frame with `user: true` on such a socket is the resume: the server
resumes the session, moves the socket onto the new process (`status` + an
unsolicited `scrollback`, as on revival) and **does not deliver that
keystroke** (the CLI is still starting). Emulator replies (`user: false`)
never wake it. Read-only viewers never resume either way.

**Daemon restarts.** A session running in a PTY holder (setting
`session_persistence`, default on for sessions you start) keeps its process
across a daemon restart: the socket drops, the client re-attaches with the
same intent as on a dropped socket and gets `status: running` plus a full `scrollback`
snapshot with a NEW `epoch` (the re-adopted PTY is a new incarnation on this
daemon), so it rebuilds from the snapshot exactly as after a respawn — same
process, same screen and history. Other sessions report `reconnectable` /
`exited` as before. A socket that drops right after an `exit` frame is the
daemon going away (a live socket outlives its session's exit): clients should
re-attach once view-only to learn the real state rather than stay on that
exit.

Role: workspace **viewer** may attach (read-only); **editor**+ may send input/resize.
Input frames from viewers are silently dropped server-side (and a single JSON
`{"type":"error","code":"forbidden"}` is sent once).

**Re-authorization cadence (no wire change).** The write capability is decided
once, at the upgrade, and then re-validated **periodically off the socket's own
loop** — never per frame: an `input` frame is written to the PTY without waiting
on the state DB, so an unrelated slow SQLite statement can no longer freeze a
terminal in either direction. The re-check runs every **5 s** for a plain
agent/shell session and every **1 s** for a resource-bound one (k8s / AWS / a
connection session, where a revoked grant must drop the socket promptly). The
capability only ever **narrows** for a live connection: a share downgraded from
editor to viewer stops accepting input within one interval and never regains it
without reconnecting. Revocation (share token revoked/expired, session access
withdrawn) closes THAT viewer's socket within one interval — the session itself
keeps running (a lapsed share, an expired impersonation or a logout elsewhere
never kills the owner's agent; a transient store error keeps the last verdict) —
and immediately, regardless of
cadence, when the server force-terminates the session (`{"type":"terminated"}`,
below). Clients need no change: keep sending, and treat a dropped socket or a
`forbidden` error frame as the authoritative answer.

**Liveness.** Same rules as `/ws/events` (§2): a server Ping every 30 s; no
client frame (a Pong counts) for 60 s closes the socket, and so does one server
send blocked for 10 s. The viewer's PTY subscription is dropped with it;
reconnect on close (`crates/otto-sessions/src/ws.rs`).

### Client → server (JSON text frames)

```json
{"type":"input","data":"<base64 bytes>","user":true,"cols":120,"rows":32}  // optional measured grid on direct input
{"type":"resize","cols":120,"rows":32}
{"type":"scrollback","lines":2000,"cols":160,"rows":48}   // snapshot request; optional grid = "resize to this first" (see below)
{"type":"search","query":"foo"}                     // server-side ring-buffer search (see below)
{"type":"claim","cols":160,"rows":48}               // explicit takeover with a grid, passive attach without one
{"type":"pause"}                                    // flow control: stop sending me output (see below)
{"type":"resume"}                                   // flow control: send again (+ one snapshot if anything was held back)
{"type":"resync","lines":2000}                      // (optional "cols"/"rows" as on scrollback) typed over a dropped local backlog: discard my queued output, send ONE snapshot (see below)
{"type":"credit","window":1048576}                  // credit flow control: send me at most `window` unacknowledged binary bytes (see below)
                                                    // optional "binary_snapshots":true → snapshots in the binary form (below)
{"type":"ack","bytes":4194304}                      // credit: cumulative binary bytes consumed (parsed or dropped) since the grant
{"type":"probe","id":7}                             // latency probe: answered at once with `probe_ack` (see below); read-only safe
```

**Attach with grid (`scrollback` / `resync` `cols`+`rows`).** Optional. When
both are present and this viewer may resize (it can input and holds size
authority — the same rule as `resize`), the server resizes the PTY and its
emulator to that grid BEFORE capturing the snapshot, so the reply is already
at the client's width and the TUI's SIGWINCH repaint arrives as ordinary live
bytes after it. One attach therefore costs one snapshot (no follow-up
"compact" once the client's resize confirms). A viewer that may not resize
gets the snapshot at the current grid (the grid is ignored); a same-size grid
is a no-op. Older servers ignore the fields.

**History depth.** The `lines` of the client's latest `scrollback`/`resync`
(0 → the full emulator depth, 4000; larger values are clamped to it) is also
the depth of every snapshot the server sends on its own for this socket
(credit skip/stall recovery, lag, `resume`, revival) — a 2000-row embed is
never sent 4000 rows it would trim. Before the first request: 4000.

**Credit flow control (`credit` / `ack`) — preferred.** `pause`/`resume`
cannot bound the client's backlog: whatever the server sends during the
pause frame's round trip still lands, so the overshoot grows with the send
rate (Otto measured 3–14 MB against a 2 MB watermark). A client that opts in
sends `credit` first thing on the socket; the server answers
`{"type":"credit","window":W}` (the offer clamped to 64 KB–8 MB; 0/absent →
1 MB) and from that frame on (frames are ordered) never has more than `W`
binary bytes out that the client has not acknowledged. The client acks the
**cumulative** count of credited binary bytes it consumed — parsed by its
emulator OR dropped (a queue superseded by a snapshot) — at least every
`W/4` (Otto: every 64 KB); an unreported remainder below that never stalls
the stream. Snapshots and other text frames are not counted. Per viewer,
read-only safe, never affects the PTY or other viewers.

- Output produced while the window is full is held server-side, up to one
  more window: any burst up to `2 × W` is delivered losslessly, in order.
- Beyond that the held output is discarded and, once the client has drained
  to `≤ W/4` unacknowledged, replaced by ONE unsolicited `scrollback`
  snapshot (the lagging-viewer resync). Normal output never gets there.
- `input` while output is held (the viewer is more than a window behind,
  e.g. `^C` mid-flood) turns the held output into that snapshot too, so the
  interrupt is not queued behind a window of stale output.
- Any snapshot the server sends (`scrollback` reply, `resync`, lag, revival)
  supersedes held output; it is never sent after it.
- No ack progress for **2 s** while output waits → the server drops the
  held output and owes ONE snapshot, sent once the client has drained to
  `≤ W/4` (as for an overflow). The window is never reopened without acks,
  so a stalled renderer (blocked main thread, napped window) holds at most
  `W` unacknowledged bytes however long it stalls; a client that acks what
  it parses and drops always reaches the snapshot.
- Stale, duplicate or too-large acks are clamped/ignored. A new connection
  starts without credit. `pause`/`resume` are still honored on a credit socket.
- **Compatibility.** An older server ignores `credit`/`ack` (unknown frames)
  and never answers — the client stays on `pause`/`resume`. Clients that never
  send `credit` get exactly the `pause`/`resume` behavior below.

**Flow control (`pause` / `resume`) — fallback.** A browser WebSocket drains the socket
eagerly, so the daemon never feels TCP backpressure from a slow *renderer*
(xterm parses ~5.5–8 MB/s in WebKit; `cat`/`yes` produce far more). Clients
count bytes handed to their emulator until it has parsed them and send
`pause` above a high watermark (Otto: 2 MB) and `resume` below a low one
(256 KB). Per viewer, read-only safe (viewers may send both), never affects the
PTY or other viewers:

- While paused the server stops reading this viewer's output stream; the
  bounded broadcast ring drops what it can't hold (the sender never blocks).
- On `resume`, if any output was held back, the server discards it and sends
  ONE unsolicited `scrollback` snapshot (the same lagging-viewer resync) before
  live bytes continue; if nothing was produced it just continues (no rebuild).
- A paused stream auto-resumes **2 s** after the last `pause` (same snapshot
  rule), so a lost `resume` can never freeze a pane. A client still draining
  above its low watermark re-sends `pause` about once a second to stay paused.
- A new connection always starts unpaused.

**`resync`.** Clients may keep received output in a queue in front of their
emulator (Otto feeds xterm ≤ 64 KB at a time, ≤ 128 KB inside it). When the
user types while more than 256 KB is queued (typically `^C` mid-flood), the
client drops that queue — it would only scroll past what the interrupt
already stopped — and sends `resync`. The server discards this viewer's own
queued output (already reflected in the emulator), leaves any `pause`, and
ALWAYS answers with one `scrollback` snapshot of up to `lines` rows (0 → the
full emulator depth) before live bytes continue. Clients send `resync` before
any `resume` its drop triggers; a `resume` arriving after it is a no-op.
Read-only safe (per viewer, never touches the PTY).

Every non-empty snapshot is authoritative: the server swaps the output
subscription at capture and retires earlier queued output. Clients must apply
the reply even if the user starts selecting or scrolling after requesting it;
discarding it permanently loses updates included only in that snapshot. Avoid
optional resize-compaction requests while a selection or reading position is
active, rather than discarding an in-flight reply.

A snapshot can therefore arrive while the client still has older output queued
in its emulator; it must apply the reset IN ORDER after that backlog (Otto
prefixes the snapshot with RIS `ESC c` in that case) rather than resetting
synchronously and letting stale bytes parse on top of the rebuild.

**Room control.** `input.user` defaults to `true` for older clients. Current clients
send `false` for automatic terminal replies (DA/DSR/OSC responses); these and
`resize`/`claim` never take control from a room driver. During an active room,
only explicit input from the unscoped session owner can reclaim the driver seat.
Scoped shares and other users, including administrators, cannot bypass the room
through this socket or ordinary HTTP input. Grant epochs are rechecked by the
PTY writer, including queued input and partial-write tails. A write attempt
already in flight cannot be recalled; authorized writes use chunks of at most
256 bytes, with a fresh epoch check before each attempt. Ending the room leaves
its process alive.

**Size authority.** Each session has one PTY. A primary pane sends a bare
`claim` on attach. This only succeeds if no other attached viewer controls
the grid. Previews do not claim. A successful claim sticks until a new claim
or keystroke takes over, including while the owner is detached. An explicit
`claim` with both dimensions takes control and sizes the PTY. Merely returning
to a window or opening the software keyboard does not take control.
A direct user `input` may include both `cols` and `rows` to transfer the grid
before queuing the keystroke. Emulator replies (`user:false`) never claim or
apply dimensions. All permissions, including room driver restrictions, still
apply. Passive resize requests are checked against the current owner at the
moment of resize. A detached owner's last grid stays in effect until claimed.

**Grid feed (`grid`, server → client).** Every viewer is told the PTY's real
grid and who sizes it: once right after the attach `status`, then on every
change — a resize, a claim / typing that moves authority, the owner's socket
closing, a respawn:

```json
{"type":"grid","cols":100,"rows":30,"owner":"other"}  // "self" = this socket owns the size, "other" = another ATTACHED socket does, "none" = nobody attached does
```

`cols`/`rows` are 0 while no process is live. Other viewers mirror the
owner's grid for terminal output and retain their own preferred dimensions
for explicit takeover. The visible primary viewer can reclaim a vacant grid
after the other viewer disconnects. Older servers ignore extra input fields,
so clients can precede the first keystroke with a sized claim.

A nonempty `scrollback` reply, both JSON and binary header, may also include
`cols`, `rows` and `grid_revision`. These describe the captured screen.
The grid revision changes on resize within an epoch, even if the final size
matches the original. The daemon replaces a snapshot invalidated during
formatting with a new capture and subscription. Render replay at the captured
size so screen clearing and cursor addressing also work across different
viewer heights. For older servers use the latest grid feed.

**Resize semantics.** A `resize` matching the PTY's current grid is dropped
server-side before the ioctl — no SIGWINCH, no emulator rewrap, no meta
write — so clients may re-push their grid unconditionally on focus/reconnect.
Clients should send at most ONE `resize` per settled layout change (pure
trailing debounce), and only after the measured grid re-measures IDENTICAL
~150ms later: a macOS window/fullscreen animation can pause longer than a
settle window mid-flight, and a single mid-animation measurement SIGWINCHes
the TUI into re-rendering its transcript at a transient width that then
fossilizes in scrollback (measured: 0.8s at 69×44 on a 165×48 pane). Every
SIGWINCH makes agent TUIs reprint their live region, and codex re-emits
transcript lines that permanently accumulate in scrollback. Clients must
NOT rebuild their buffer from a `scrollback` snapshot mid-resize; the
client terminal's own native reflow is authoritative for the live view.
ONE deterministic rebuild is allowed (and recommended for agent panes)
~1s AFTER a stability-confirmed grid change lands: a bottom-anchored TUI's
post-widen repaint leaves a blank void between the rejoined transcript and
its live region, and the snapshot (contiguous by construction) closes it —
the automated version of the manual reconnect users performed. Skip it
while the viewport is scrolled up (a rebuild yanks it to the bottom).

### Server → client

- **Binary frames**: raw PTY output bytes — write straight into xterm.
- **JSON text frames**:

```json
{"type":"credit","window":1048576}                  // one grant per socket; subsequent live output bytes count against the window
{"type":"scrollback","data":"<base64 bytes>","epoch":3}  // response to scrollback request; send BEFORE live bytes resume.
{"type":"scrollback","epoch":3,"binary":true,"len":1834012}  // binary form (perf 01 N3), only to a client whose `credit`
                                                    // offer carried "binary_snapshots":true and only for a non-empty
                                                    // snapshot: the VERY NEXT frame is one binary frame of `len` bytes —
                                                    // the snapshot payload, NOT live output: it is never counted against
                                                    // the credit window. Saves the +33 % base64 and the client's
                                                    // multi-MB JSON.parse. Applies to every snapshot on that socket
                                                    // (reply, resync, lag/skip resync, revival).
                                                    // `data` is a FULL rebuild: formatted history rows + a coherent
                                                    // current-screen frame + input-mode restoration (bracketed paste,
                                                    // keypad). The client MUST reset its terminal and repaint from this
                                                    // snapshot — appending under locally-kept scrollback duplicates the
                                                    // transcript once per reconnect. `epoch` = PTY spawn counter
                                                    // (0/absent when no live handle), informational.
                                                    // Also pushed unsolicited to resync a viewer whose output stream
                                                    // lagged (dropped chunks) or whose dead session came back alive.
{"type":"status","status":"working"}                // running|working|idle|exited|reconnectable
{"type":"exit","code":0}                            // child exited; socket stays open. When the session is respawned
                                                    // (resume/restart from any client or engine) the server moves this
                                                    // socket onto the new process within ~1 s — or at the next `input` —
                                                    // and sends `status` (live value) + an unsolicited `scrollback`
                                                    // (new `epoch`); clients drop their exited state on a live `status`.
{"type":"terminated"}                               // session force-terminated (admin terminate / share-link revoke); socket closes immediately after
{"type":"error","code":"forbidden","message":"..."}
{"type":"error","code":"input_failed","message":"..."} // input not delivered: no live process, or the process is not reading
                                                    // its terminal (not drained in 15 s). Timeout cancels a write only
                                                    // before its first chunk starts. A started write drains in order
                                                    // while the PTY and input authorization remain valid. Sent once per
                                                    // failing stretch. Past 1 MiB queued per socket the server stops
                                                    // reading client frames until the PTY drains (TCP backpressure), and
                                                    // consecutive queued frames are coalesced into one PTY write.
{"type":"search_result","query":"foo","matches":[{"line":42,"text":"foo bar baz"},...]}  // up to 200 matches; always valid JSON
                                                    // (text is ANSI-stripped but may contain tabs/C0 bytes, JSON-escaped)
{"type":"probe_ack","id":7,"echo":{"last_ms":3.2,"avg_ms":4.1,"max_ms":48.0,"samples":120}}  // reply to `probe`; `echo` null with no live PTY
```

A viewer acknowledges cumulative live bytes it received under the grant.
Dropping queued frames superseded by a snapshot returns their bytes to the
window. The viewer keeps its cumulative acknowledgment counter across snapshots.

#### Latency probe (`probe` / `probe_ack`)

Diagnostics for the terminal latency HUD (opt-in in the UI:
`localStorage['otto.debug.termLatency']='1'`). The connection loop answers a
`probe` immediately with `probe_ack` carrying the same `id` (default 0), so the
client's round trip is websocket + daemon loop with no child process in the
path. `echo` is the PTY's keystroke-echo clock since spawn: the time from an
input write reaching the PTY to the child's first output after it (`last_ms`,
`avg_ms` — an EWMA with α = 1/8 —, `max_ms`, `samples`). It measures "first
output after input", so a spinner frame landing in between under-reads a
sample. `null` when the viewer has no live PTY. Viewers (read-only) may probe.

#### Server-side search (`{"type":"search"}`)

Grep the persistent ring-buffer scrollback (10 000 lines, survives WS reconnects) for `query`
(plain substring, case-insensitive, ANSI-stripped). The server replies with a single
`{"type":"search_result","query":"…","matches":[{"line":<ring-index>,"text":"<plain>"},…]}`
frame containing up to 200 matches in buffer order (oldest → newest); when more
lines match, the newest 200 are returned (the scan runs newest-first, off the
socket's worker and outside the PTY's locks). Empty `query` is
a no-op (no reply). This complements the xterm `SearchAddon` (which searches only the
current emulator viewport, lost on reconnect) — use server search when the session has
been reopened or when looking for output that scrolled off the visible viewport.

Unlike `exit` (the child process ended but the socket stays open so the user can
read the final output), `terminated` is the server forcibly dropping this viewer:
it is sent once and the socket is closed right after. Clients should treat it as
"this session is gone" (admin terminated it, or a mobile share-link was revoked).

Multiple clients may attach to one session simultaneously; all receive the same
output broadcast. Input is interleaved in arrival order. On attach the server
sends current `status` immediately.

## 1b. Remote live browser — `WS /ws/browser/{tab_id}/live`

The screencast + input channel of a tab's **remote** live session (a
daemon-owned Chromium — see api.md "Browser — remote live view"). The session
must already exist (`POST /api/v1/browser/tabs/{id}/live`); otherwise the
upgrade is refused with 404.

**Auth** (validated BEFORE the upgrade): `Sec-WebSocket-Protocol: otto-bearer,
<token>` (server echoes `otto-bearer`); `?token=` is refused (401).
Share-scoped and MCP-only tokens → 403. Browser origins must match the
request authority or qualify under Otto's desktop and development origin policy.
The caller must hold `Feature::Browser` ≥ View, have workspace Viewer access,
and be the session's owner, a workspace Admin or root. Driving
(every input/nav/resize/control/dialog frame) additionally needs workspace
**editor** + `Feature::Browser` ≥ Edit; a watch-only viewer's input frames are
dropped and one `{"type":"error","code":"forbidden"}` is sent. The grant is
re-validated every 5 s off the socket loop (token revoked / role lost → the
socket closes with `{"type":"closed","reason":"revoked"}`; a lost Edit only
narrows to watch-only).

Frames are capped at 256 KiB client → server. At most 8 viewers per session.
Output writes have a 5-second deadline. Input is limited to 16 queued commands
per viewer and a shared 2 MiB budget per session. The queue prioritizes
discrete input over motion and replies with `input_busy` if a discrete command
cannot be accepted. Unresponsive and non-acknowledging connections are detached.

### Server → client

**Binary frames — screencast frames.** One frame per message, self-describing:

```
byte 0        : format version = 1
bytes 1..5    : u32 big-endian N = length of the JSON header
bytes 5..5+N  : UTF-8 JSON header
bytes 5+N..   : the image (JPEG)
```

Header:

```json
{"seq":42,"mime":"image/jpeg","width":1280,"height":800,
 "device_width":1280,"device_height":800,"page_scale_factor":1,
 "offset_top":0,"scroll_x":0,"scroll_y":320,"timestamp":1727170000.123}
```

`width`/`height` are the image's pixel size; `device_width`/`device_height`
the viewport in CSS px (map a pointer position `(px, py)` on the drawn image to
viewport CSS px as `x = px * device_width / drawn_width`,
`y = py * device_height / drawn_height`). **Backpressure:** the client acks
every frame it has DRAWN with `{"type":"ack","seq":42}`; the daemon keeps at
most 2 un-acked frames in flight per viewer and otherwise holds only the
**newest** frame (older ones are dropped, never queued). The stream adapts JPEG
quality, resolution and frame rate to viewer progress. A newly attached viewer
can receive the latest frame without restarting capture. Hidden viewers receive
no frames, and capture stops when the last visible viewer hides or detaches.

**JSON text frames:**

```json
{"type":"state","session":{…BrowserLiveSession…}}           // on attach, and on every change (url/title/loading/history/controller/viewers/state)
{"type":"cursor","cursor":"pointer"}                          // CSS cursor under the pointer (default|pointer|text|move|grab|grabbing|not-allowed|wait|progress|crosshair|help|col-resize|row-resize|ew-resize|ns-resize|…)
{"type":"clipboard","text":"selected text"}                   // copy or cut selection, only to the initiating viewer; capped at 100 000 characters
{"type":"dialog","dialog_type":"alert|confirm|prompt|beforeunload","message":"…","default_prompt":"…","url":"…"}   // a JS dialog is blocking the page; answer with a `dialog` frame (auto-dismissed after 60 s)
{"type":"blocked","host":"10.0.0.1","reason":"ssrf"}          // a navigation/redirect was refused by the SSRF guard (host only)
{"type":"popup","url":"https://…"}                            // the page tried to open a new window; the popup is closed — the client may open `url` in a new tab
{"type":"download","status":"blocked|quarantined","filename":"report.pdf","bytes":1234}
{"type":"approval","approval_id":"…","status":"pending|approved|denied","title":"Submit form on example.com"}   // an agent's outward action is waiting on / was decided by a human
{"type":"console","entry":{"seq":1,"level":"log|info|warning|error|debug","text":"…","timestamp":1.5,"source":"https://…:12"}}   // opt-in DevTools console/exception stream (bounded 200 entries)
{"type":"network","entry":{"request_id":"…","method":"GET","url":"https://ex.com/api?…","resource_type":"Fetch","status":200,"failed":false,"duration_ms":42,"timestamp":1.5}}   // opt-in DevTools network metadata (query strings & credentials redacted)
{"type":"devtools_snapshot","snapshot":{"enabled":true,"console":[…],"network":[…]}}
{"type":"inspected","element":{"tag":"button","id":"save","classes":["primary"],"selector":"#save","text":"Save","outer_html":"…","rect":{"x":0,"y":0,"width":80,"height":32},"styles":{"display":"flex","position":"relative","color":"…","background":"…","font":"…"}}}
{"type":"error","code":"forbidden|not_driver|bad_frame|nav_failed|input_failed|engine_unavailable","message":"…"}
{"type":"closed","reason":"closed|idle|crashed|revoked|replaced"}   // the session ended; the socket closes right after
```

### Client → server (JSON text frames)

```json
{"type":"ack","seq":42}
{"type":"visibility","visible":false}
{"type":"mouse","action":"move|down|up|wheel","x":412.5,"y":88,"button":"left|middle|right|back|forward|none","buttons":1,"click_count":1,"delta_x":0,"delta_y":120,"modifiers":0}
{"type":"key","action":"down|up","key":"a","code":"KeyA","text":"a","key_code":65,"location":0,"repeat":false,"modifiers":0}
{"type":"text","text":"日本"}                                    // committed IME / insertText
{"type":"ime","text":"にほ","selection_start":2,"selection_end":2}   // in-progress IME composition (Input.imeSetComposition)
{"type":"paste","text":"clipboard contents"}                     // ≤ 100 000 chars, inserted as text (the daemon never reads the host clipboard)
{"type":"nav","action":"goto|back|forward|reload|stop","url":"https://…"}   // goto is netguard-checked
{"type":"resize","width":1280,"height":800,"device_scale_factor":2}         // CSS px; clamped to 200..3840 × 200..2160, dsf 1..3
{"type":"control","action":"take_over|hand_back"}
{"type":"dialog","accept":true,"prompt_text":"…"}
{"type":"emulate","viewport":{"width":393,"height":852,"device_scale_factor":3},"emulation":{"preset_id":"iphone-16-pro","mobile":true,"has_touch":true,"user_agent":"…","color_scheme":"dark","orientation":"portrait"}}
{"type":"devtools","enabled":true}
{"type":"clear_devtools"}
{"type":"inspect","x":240,"y":180}
```

- `x`/`y` are viewport CSS px (see the frame header). `modifiers` is the CDP
  bitmask: Alt=1, Ctrl=2, Meta/Command=4, Shift=8. `buttons` is the DOM
  `MouseEvent.buttons` bitmask. `wheel` uses `delta_x`/`delta_y` in CSS px.
- `key` frames carry DOM `KeyboardEvent.key`/`code`; `text` is the character
  a keydown produces (omit for non-printing keys). The daemon maps them onto
  `Input.dispatchKeyEvent` (`keyDown` with `text` → a `char`-producing
  keydown, `rawKeyDown` otherwise; `windowsVirtualKeyCode` derived from `code`
  when `key_code` is absent). macOS editing shortcuts (⌘A/⌘C/⌘V/⌘X/⌘Z) are sent
  as the matching editing `commands`.
- Mouse moves closer than 8 ms to the previous dispatched move are dropped
  server-side (clicks, wheels and keys never are).
- Input from a viewer while `controller == "agent"` → `not_driver` (send
  `take_over` first). The first input while `controller == "none"` makes this
  viewer's user the driver.

## 1c. LSP WebSocket bridge — `WS /ws/lsp?lang=&root=&connection_id=&file=`

Auth: `Sec-WebSocket-Protocol: otto-bearer, <token>` (echoed as `otto-bearer`;
`?token=` → 401). Scoped share tokens, MCP-only tokens and agent-session
credentials are refused with 403 (`RootRoute::Lsp`).

- **ESLint (`lang=eslint`, local only):** a companion of the JS / TS server. `file` is
  required; the server is keyed to the nearest `package.json` at or above it (inside `root`)
  that lists `eslint`, and loads that project's own `node_modules/eslint` (`404`
  `eslint_not_configured` / `eslint_not_installed` otherwise). It starts only for a trusted
  project (`403` `eslint_requires_trust`). The bridge answers its `workspace/configuration`
  with the ESLint settings; diagnostics are pulled (`textDocument/diagnostic`), and its fixes
  are commands whose `workspace/applyEdit` reaches a socket of that server. Own cap
  `MAX_ESLINT_SERVERS = 2`, outside the language-server caps.

- **Jenkinsfile (`lang=jenkinsfile`, local only):** Otto's own server, `ottod lsp
  jenkinsfile` — always the running daemon's binary, never a `PATH` lookup — for
  `Jenkinsfile`, `*.jenkinsfile` and `*.groovy`. It runs no project code and makes no
  network calls, so it needs no project trust. The bridge sets `initialize`'s
  `initializationOptions.catalogs` to the daemon's catalogue cache
  (`otto_jenkins::catalog::cache_root()`, under the data dir), never a client's path; the
  client names the controller whose catalogue to read with
  `workspace/didChangeConfiguration { settings: { jenkins: { controller } } }` (`null` =
  the bundled baseline). An SSH target has no Jenkinsfile server.

- **Local target (`connection_id` omitted or empty):** Requires a root
  account: any other caller gets `403` `lsp_requires_root` before the upgrade
  (the UI then attaches no language server, silently). `root` must be an existing directory
  outside Otto's data dir and secret directories (`~/.ssh`, key files). When optional `file` is
  supplied inside an authorized directory, the bridge walks up from `file` to
  the nearest module manifest (`go.mod`, `Cargo.toml`, `build.zig`, `build.zig.zon`,
  `compile_commands.json`, `CMakeLists.txt`, `CMakePresets.json`, `meson.build`, `*.uproject`,
  `*.sln`, `*.slnx`, `*.csproj`, `*.fsproj`, `pom.xml`, `build.gradle*`, `package.json`, `pyproject.toml`) so multi-repo workspaces always bind to the
  active file's module root. Binary discovery checks
  `<data_dir>/toolchains/**/bin` first (prepend to `PATH`, plus managed JDK
  `JAVA_HOME`), then standard developer bin directories (`~/.cargo/bin`,
  `~/go/bin`, `~/.zvm/bin`, `~/.dotnet/tools`, `~/.local/bin`, Homebrew, …), and includes both the built-in
  language servers (`gopls`, `typescript-language-server`, `svelteserver`,
  `vue-language-server`, `ngserver`, `jdtls`, `kotlin-language-server`,
  `rust-analyzer`, `zls`, `clangd`, `csharp-ls` / `OmniSharp` / `fsautocomplete`, `pyright-langserver`, `bash-language-server`,
  `vscode-json-language-server`, `vscode-css-language-server`,
  `vscode-html-language-server`, `marksman`) and any enabled runtime IDE plugin
  language servers (`IdePluginRegistry`). Local spawns inherit the cached user
  login+interactive shell environment (`$SHELL -lic`, e.g. `GOPRIVATE`, plus
  cold-start process `SSH_AUTH_SOCK`/`GOPRIVATE`/`GONOSUMDB`/`GOPATH`/`GOMODCACHE`) merged
  with the project's SDK environment and enforce explicit child memory caps
  (`gopls` `GOMEMLIMIT=512MiB`/`GOGC=75` + `-mod=mod`, `jdtls` `-Xms128m -Xmx768m` + G1 periodic heap return + persistent `-data` cache, `rust-analyzer`
  `RA_LRU_CAP=128`, Node-based LSPs `--max-old-space-size=384`) in a dedicated
  Unix process group (`process_group(0)`). Missing binary → HTTP 503
  `server_unavailable`.
- **Project trust (local and SSH):** `lang=zig`, `lang=kotlin`, `lang=vue`,
  `lang=csharp` and `lang=fsharp` run project code (`build.zig`, the Gradle / Maven
  build import, the Vue plugins named by `tsconfig.json`, the MSBuild design-time
  build), so they need a non-secret `OTTO_IDE_TRUST_ZIG_BUILD=1`,
  `OTTO_IDE_TRUST_KOTLIN_LSP=1`, `OTTO_IDE_TRUST_VUE_LSP=1` or
  `OTTO_IDE_TRUST_DOTNET_LSP=1` (or
  `OTTO_IDE_TRUST_PROJECT_EXECUTION=1`) in the opened root's project environment
  (or a module inside it, never an ancestor); otherwise HTTP 403
  `zig_lsp_requires_trust` / `kotlin_lsp_requires_trust` / `vue_lsp_requires_trust`
  / `dotnet_lsp_requires_trust`
  before the upgrade.
- **Remote SSH target (`connection_id` set):** Resolves the saved SSH
  `Connection` (`ConnectionKind::Ssh`) through the caller's workspace/global
  `Connections` grants and resource access (`discover` + `shell`, plus
  `owner_private_enabled` and SSH option-injection checks). `root` must be a
  non-empty absolute POSIX path on the remote host (`400` otherwise). The
  language server is spawned over `ssh -T` (`BatchMode=yes`, optional key /
  port / ProxyJump) inside `cd <root>` with remote toolchain `PATH` discovery
  (`~/.otto/toolchains/**/bin`, `~/.cargo/bin`, `~/go/bin`,
  `~/.local/bin`, …).
- **Multiplexing, multi-root & back-pressure:** Sockets share one language-server
  process per `(user_id, lang, root, ssh_target)` — never across users — capped
  at `MAX_SERVERS_PER_OWNER = 3` (`MAX_GLOBAL_SERVERS = 3`, `1.2 GiB` combined
  LSP RSS budget that only evicts servers with no socket attached; the count cap
  evicts socket-less servers first and an in-use one only when every server is
  in use, see `otto/lspEvicted` below) LRU per user, reaped after `450ms` once
  detached with zero open documents (or immediately when switching workspace
  roots, and `45s` otherwise) via `shutdown` → `exit` → process-group
  `-SIGTERM`/`-SIGKILL`. JSON-RPC text frames carry bare LSP messages (the
  daemon adds `Content-Length` stdio framing on the child pipe, caps inbound
  headers at 8 KiB / body at 16 MiB, bounds stdin backlog at 8 MiB, rewrites
  client request IDs per socket, enriches `initialize` with any attached
  project folders (`additional_roots` → `workspaceFolders`) and caches the first
  `initialize` result, ref-counts `textDocument/didOpen` + `didClose` per URI,
  routes `textDocument/publishDiagnostics` to sockets holding that URI, and
  pushes `workspace/didChangeWatchedFiles` on build-manifest writes).
- **Server → client notifications from the daemon itself** (bare JSON-RPC
  notifications, never from the language server):
  - `otto/lspAttached` `{ root, lang }` — sent first, once the socket is bound
    to a pooled server (`root` is the resolved module root).
  - `otto/lspEvicted` `{ reason, lang, root }` — the pooled server behind this
    socket is being stopped; the socket closes right after it. `reason`:
    `server_cap` (a new server needed a slot and every server had an open
    editor — the least recently used one went), `build_tags_changed` (the
    project's Go build tags changed), `toolchain_changed` (the project's
    C/C++ toolchain changed, so another clangd runs), `shutdown` (the daemon
    is stopping);
    `memory_budget` / `workspace_switched` only ever stop servers with no
    socket attached, so a client does not see them. The RSS budget never
    stops a server a socket is attached to. A client whose editor is still
    open should reconnect (with backoff; for `server_cap` that re-spawns the
    server and evicts the next least recently used one) and show that
    intelligence restarted; on `shutdown` it waits for the daemon.

## 1d. Mobile Simulators screencast — `WS /ws/simulators/{id}/stream`

Auth: `Sec-WebSocket-Protocol: otto-bearer, <token>` (never `?token=`), gated by `RootRoute::Simulators` (refuses share-scoped, MCP-only, and read-only agent credentials). Requires `Feature::Browser` `View` to watch frames, `Edit` to send drive actions (`tap`, `swipe`, `text`, `key_event`, `open_url`, `orientation`, `appearance`). Grants are re-checked every 5 s off the socket loop (revoked → close; narrowed → drop drive).

Query: `?fps=1..10` (default `2`), `?format=png|jpeg` (default `png`).

- **Server → Client (text JSON)**:
  - `{"type":"hello","device":SimDevice,"fps":2,"can_drive":true}`
  - `{"type":"state","device":SimDevice}`
  - `{"type":"error","code":"...","message":"..."}`
  - `{"type":"warning","code":"busy","message":"Input queue is full. Try the action again."}` is transient. The next drive action can still be accepted.
  - `{"type":"closed","reason":"revoked"}`
- **Server → Client (binary frames)**: identical envelope to `/ws/browser/{tab_id}/live`:
  `[version: u8 = 1][header_len: u32 BE][UTF-8 JSON SimFrameHeader][image bytes]`
  where `SimFrameHeader` is `{"seq":u64,"mime":"image/png","width":u32,"height":u32,"orientation":"portrait"|"landscape"|...,"timestamp_ms":i64}`.
- **Client → Server (text JSON, max 64 KiB)**:
  - Viewer controls: `ack { seq }`, `set_fps { fps }`, `pause`, `resume`, `snapshot`. A snapshot requests a fresh capture even while paused and follows the normal frame credit window.
  - Drive actions (require `Browser:Edit`): `tap`, `swipe`, `text`, `key_event` (Android: `HOME`, `BACK`, `APP_SWITCH`, `ENTER`, `DEL`, `FORWARD_DEL`, `TAB`, `SPACE`, `ESCAPE`, `POWER`, `MENU`, `VOLUME_*`, `DPAD_*`, `CAMERA`, `SEARCH`, `MEDIA_PLAY_PAUSE`, `WAKEUP`, `SLEEP`, or `0..=320`; iOS with `idb`: `HOME`, `LOCK`/`POWER`, `SIRI`, `APPLE_PAY`), `open_url`, `orientation`, `appearance`.

## 1e. Mobile Simulators logs — `WS /ws/simulators/{id}/logs`

Auth: same `Sec-WebSocket-Protocol: otto-bearer, <token>` + `RootRoute::Simulators` + `Feature::Browser` `View` + 5 s grant re-check.

Query: `?filter=<substring>` (case-insensitive match on tag or message), `?level=verbose|debug|info|warn|error|fatal`.

Streams live output from `xcrun simctl spawn <udid> log stream --style compact` (iOS) or `adb -s <serial> logcat -v time` (Android), stopping and killing the child process cleanly when the socket closes:

- **Server → Client (text JSON)**:
  - `{"type":"status","state":"streaming"|"ended","detail":"..."}`
  - `{"type":"log","ts":"...","level":"verbose"|"debug"|"info"|"warn"|"error"|"fatal"|"unknown","tag":"...","pid":123,"message":"..."}`
  - `{"type":"error","code":"...","message":"..."}`

## 2. Event stream — `WS /ws/events`

Server → client only. Each message is one JSON-serialized `otto_core::event::Event`
(see crate; tag field `type`, snake_case). The server filters events: a client
receives a **session-scoped** event only if it is a member (`viewer`+) of the
event's workspace **and** is the session's owner (`created_by`), a workspace
`admin`, or root. Other **workspace-scoped** events (improvement, product, design) reach
every member (`viewer`+) of the workspace. Root receives all. `Notice` events
are delivered to all authenticated clients.

**Liveness.** The server sends a Ping every 30 s (axum also auto-answers client
pings). A client must send *some* frame — a Pong is enough, and every browser
answers Pings on its own — at least every 60 s, or the server closes the socket as
a half-open peer. A single server send that stays blocked for 10 s (a dead peer's
full buffer) also closes it. Clients reconnect on close (`crates/otto-server/src/
ws_events.rs`: `PING_INTERVAL`, `INBOUND_DEADLINE`, `SEND_TIMEOUT`).

**Credential re-validation.** The socket's token is re-checked every 60 s and
within ~1 s of any token revocation (logout, "revoke all", API/MCP/session
token revoke). If it no longer verifies as the same user (revoked, expired —
e.g. an impersonation past its TTL — or the user disabled), the server sends a
Close frame with code **4401** (`credential revoked`) and drops the socket.
Clients must treat 4401 as "signed out", not as a transient drop.

### Agent UI control frames (per connection)

The socket is otherwise server → client. The exceptions are the **agent UI
control** frames (`api.md` "Agent UI control"): an Otto document (the main
window, native side webview, or browser side-pane iframe — each has its own socket) announces itself so
the daemon can address ONE document. These frames are per-connection: they are
never `Event` variants and never enter the broadcast.

Client → server (text JSON, each frame ≤ 64 KiB — a larger frame closes the
socket; malformed frames, frames with out-of-bounds fields and unknown `type`s
are ignored; frames from a non-human credential — an agent session's token, an
MCP token, a share link — are ignored, so such a socket is never a target):

```json
{"type":"hello","client_id":"…","window_id":"…","pane":"main","host_window_id":null,"route":"database","module":"connections","focused":true,"visible":true,"capabilities":["state","open","db_run_query"]}
{"type":"presence","route":"git","module":"git","focused":false,"visible":true}
```

- `hello` — sent after open, and AGAIN on the same socket whenever the
  document's registered command set changes (an update of the same `conn_id`).
  `client_id` = the device id (`session.meta.client_id` of sessions it starts),
  `window_id` = the window; the side pane sends `pane:"side"` with `window_id`
  and `host_window_id` both = its host window's id. `module` is the paneKey of
  `route` (`ui/src/lib/sidePane.ts`). `capabilities` = the catalog command names
  this document implements — a command is only ever sent to a document listing
  it (daemon/UI version skew). Ids ≤ 128 chars, `route` ≤ 2048, ≤ 1024
  capabilities; no control characters.
- Native pane detachment preserves this logical host identity and the same
  document/socket. The temporary physical window is not a new `window_id`.
  Native side-pane visibility supplements DOM visibility because a hidden
  WKWebView can still report `document.visibilityState = "visible"`.
- `presence` — debounced (250 ms) on a route, focus or visibility change.

Server → that ONE connection:

```json
{"type":"hello_ack","conn_id":"01J…","boot_id":"01J…","boot_restore":{"kept_running":5,"suspended":2}}
{"type":"ui_command","id":"01J…","session_id":"…","agent":{"session_id":"…","title":"Fix the report","provider":"claude","cwd":"/Users/me/orders-svc","runtime":"pty"},"command":"db_run_query","args":{"tab_id":"…"},"deadline_ms":45000}
{"type":"ui_command_cancel","id":"01J…","reason":"timeout"}
```

- `hello_ack` — `conn_id` is ephemeral (this socket only); the document sends it
  back as `X-Otto-Ui-Conn` on `POST /ui/commands/{id}/result|progress`.
  `boot_id` (additive) is minted once per daemon process: a different value than
  the one seen before means the daemon restarted (every ephemeral id is gone).
  `boot_restore` (additive; `null` until the boot restore ran) says what that
  restart did to sessions: `kept_running` = re-adopted from their PTY holders
  (same process), `suspended` = sessions that were live but lost their process
  with the previous daemon (now `reconnectable`, stamped
  `meta.suspended = {reason:"restart", at}`). The UI shows "Otto restarted —
  N kept running · M suspended" once per boot id when either is non-zero.
  `meta.suspended.reason` is one of `idle` (idle too long), `cap` (live-session
  limit), `restart` (Otto restarted), `released` (released to free memory) or
  `respawn_failed` (PC-4): an explicit restart killed the old process and the
  new one failed to start — `{reason:"respawn_failed", error:"<cause, ≤300 chars>", at:"<RFC 3339>"}`,
  shown as "Couldn’t restart: <cause>". The `status` event for it is emitted
  only after the status write succeeds.
- `ui_command` — `command` is the bare catalog name (no `ui_` prefix); `args`
  are validated against the entry's schema, with `connection_id` already
  resolved to the canonical id; `deadline_ms` is the DURATION (ms) the daemon
  waits before cancelling (extendable by `progress {awaiting_human:true}`).
  `agent` (additive `cwd`, `runtime`): the calling session's working directory
  (a debug handler's default project) and `runtime` — `structured` for a
  Threads conversation (reply with `POST /runtime-sessions/{id}/prompt`), `pty`
  for a terminal agent session (`POST /sessions/{id}/message`). An older daemon
  omits both; the UI reads them as `''` / `pty`.
- `ui_command_cancel` — stop the command and post nothing. `reason`:
  `timeout`, `revoked` (Stop / Deny — `POST /sessions/{id}/ui-control
  {enabled:false}`), `session_removed`, `caller_gone` (the agent's call ended).

The one broadcast event of the feature is `ui_control_requested` (owner-scoped,
below); a grant change arrives as the session-family `session_meta_updated`
(`meta.ui_control = {enabled, granted_at, granted_by}`).

Connections module state returned by the `state` UI command keeps the existing
selected-connection `tabs` array and adds `connection_tabs`, an array of
`{connection_id, tabs}` groups for all open database connections in that
document. Each tab is `{tab_id, statement, running, has_result, by_agent}`;
`statement` is clipped to 200 characters and state includes no result rows.
`db_list_connections` also includes each connection's `tabs` (empty when closed).
These are UI result additions, not new socket frames. The headless connection
list has no document and does not provide query tabs. A tab ID keeps its owning
connection when focus moves to another connection. If `db_run_query` supplies
both `tab_id` and `connection_id`, they must identify the same connection or the
UI rejects with `invalid_args` before changing the tab or issuing a query.

### Lag resync frame (per connection)

The bus is bounded (1024 events). A socket that falls that far behind (a
suspended webview, a burst of large transcript frames) has events dropped for
it. Instead of leaving the client silently stale until its next reconnect, the
server sends that ONE connection:

```json
{"type":"resync","skipped":37}
```

- `skipped` — how many events were dropped for this socket (informational).
- Like the UI-control frames it is never an `Event` variant and never enters the
  broadcast; live events continue right after it.
- The client must refetch its event-fed state exactly as after a reconnect
  (Otto: `resyncAfterReconnect`, trailing-debounced 500 ms so a burst of lag
  frames costs one refetch). Older clients ignore the unknown `type`.

### Topic subscription (per connection)

Any `/ws/events` socket (not only a human's) may narrow what it receives — the
menu-bar tray needs a handful of types and should not pay for the rest:

```json
{"type":"subscribe","topics":["session_status","notification","mcp_approval_changed"]}
```

- `topics` — `Event` `type` tags; at most 64, each 1–64 chars (a frame over the
  caps, or malformed, is ignored whole). An **empty list clears** the filter.
  Unknown tags are allowed (they simply never match).
- The filter is applied **before** authorization and serialization; delivery
  scopes are unchanged (a topic never widens what a socket may see).
- Per-connection frames (`resync`, `hello_ack`, `ui_command`, …) are always
  delivered.
- The server answers that connection with the active filter (sorted; `null` =
  everything) and the daemon's `boot_id`:

```json
{"type":"subscribe_ack","topics":["mcp_approval_changed","notification","session_status"],"boot_id":"01J…"}
```

A socket that only subscribes (never sends `hello`) is never an agent
UI-control target. Older daemons ignore the frame (the client then just sees
every event it is allowed). Otto: `ui/src/lib/topicSocket.ts` (the tray).

### Full event catalog

Every variant of `otto_core::event::Event` (`crates/otto-core/src/event.rs`). The tag is
the `type` field (snake_case of the variant name); the remaining keys are the payload.
Delivery scope: **session-family events** (`session_status`, `session_agents`, `session_created`,
`session_meta_updated`, `session_renamed`, `session_archive_changed`, `session_removed`, `session_attention`, `trail_appended`,
`tasks_updated`, `transcript_appended`, `transcript_live`, `artifact_added`, `agent_runtime_event`) reach only the session's owner (`created_by`), a workspace
`admin`, or root — and only after the `viewer`+ membership gate on the event's
`workspace_id`; other **workspace-scoped events** (improvement,
`api_history_appended`) reach
every member with `viewer`+ on the event's `workspace_id` (root receives all);
**owner-scoped events** (`ui_control_requested`, `secret_request_updated`,
`notifications_changed`, `ide_fs_changed`, `ide_db_watch_checkpoint`) reach only the user named by their `user_id` (not root);
**broadcast events** (`Notice`, `resource_access_changed`, `connections_changed`, a workspace-less
`mcp_approval_changed`, an id-less `resource_changed`) reach every authenticated client;
`resource_changed` is workspace-scoped when it carries `workspace_id` and owner-scoped when
it carries `user_id` (§ `resource_changed`). The sections below
cover every variant (`Event::type_name()` in
`crates/otto-core/src/event.rs` is the authoritative list; each `## …`/`### …`
heading is one feature family). `ui/unit/eventContract.test.ts` checks every variant's tag is
documented here and that its fields match the `OttoEvent` union in
`ui/src/lib/api/types.ts`.

Session lifecycle (session-family — owner/admin/root, viewer-gated):

```json
{"type":"session_status","session_id":"…","workspace_id":"…","status":{…SessionStatus…}}
{"type":"session_agents","session_id":"…","workspace_id":"…","working_agents":2,"waits_for_command":false}
{"type":"session_created","session":{…Session…}}
{"type":"session_archive_changed","session":{…Session…}}
{"type":"session_meta_updated","session_id":"…","workspace_id":"…","meta":{…}}
{"type":"session_renamed","session_id":"…","workspace_id":"…","title":"…"}
{"type":"session_removed","session_id":"…","workspace_id":"…","owner_id":"…"}
{"type":"session_attention","session_id":"…","workspace_id":"…","reason":"turn_end"|"prompt"|"prompt_open"|"prompt_closed"|"question_open"|"question_closed","text":"…"?}
```

- `session_status` — a session's live status changed (`SessionStatus` enum). `working` =
  its own turn runs, or an agent it started (a background agent, a teammate, an agent of
  those) is still working. A background command is not an agent; only Antigravity, which
  goes on by itself when its command is over, is `working` while one runs.
- `session_agents` — how many child agents keep a `working` session working after its own
  turn ended: the list/get field `working_agents`. `0` = none (its own turn runs, or nothing
  does). `waits_for_command` (the row field of that name; absent from an older daemon) = its
  turn is over and it goes on when its own background command ends (Antigravity only). Sent
  on a change of either; a `session_status` other than `working` also means none and false.
- `session_archive_changed` — archive or restore committed; carries the complete authoritative
  session row (including `archived` and `status`). Clients update active/archive membership
  idempotently in every window. It has the same session-owner/workspace visibility as
  `session_created`; ordinary `session_status: exited` does not imply archival.
- `session_created` — a session was created (by any client or the orchestrator); carries
  the full `Session`.
- `session_meta_updated` — a session's `meta` changed; carries the full merged `meta`
  object so clients update their cached session in place (e.g. live handover-progress flags,
  the agent found running inside a plain shell, the MCP servers a start left out).
- `session_renamed` — a session's `title` changed; carries the new `title` so clients
  update their cached session in place. Emitted on a user rename
  (`PATCH /sessions/{id}`, `meta.title_source = "user"`) and by the background
  provider-title auto-namer adopting the CLI's own session title
  (`meta.title_source = "provider"`).
- `session_removed` — a session row was removed (PTY killed). `owner_id` is the session's
  `created_by`: the row is already deleted when the event is sent, so delivery uses the owner
  carried on the event (like `session_created`) instead of a row lookup — a non-admin owner
  receives it in every window/device.
- `session_attention` — an AGENT session signal: `reason: "prompt"` (an interactive approval
  or question prompt is blocked on the operator: Claude's Notification hook or a confirmed
  terminal approval prompt on any agent provider — raises the SPA's sticky "needs you" flag)
  or `"turn_end"` (its turn, and the last agent it started, finished normally: Working→Idle confirmed idle for
  `idle_notice_confirm_secs` with a quiet process tree, `monitor.rs`). Sent **whatever**
  Settings → Notifications "session events" says (that setting only gates persisted notices).
  For a live PTY, `"prompt_open"` and `"prompt_closed"` report the appearance and
  dismissal of an interactive approval or question, even if the session stays idle.
  They update the list/get fields `prompt_waiting` and `waiting` (`kind: "approval"`)
  independently of unread notices.
  Focusing a tab acknowledges its notice while an open prompt still needs an answer.
  `"question_open"` and `"question_closed"` do the same for an agent that ended its turn
  with a question (`waiting.kind: "question"`); `prompt_waiting` stays false. `text` is the
  question, on `question_open` only and omitted otherwise. A second `question_open` replaces
  the first question. An open prompt wins over a question: the question closes first and
  opens again after `prompt_closed` if it is still unanswered. A question raises no notice of
  its own; the turn's normal `turn_end` and `:idle` notice still follow.
  A non-idle status clears the prompt or the question; for a question that is still open
  while the session's child agents work, `question_open` follows the `working` status again.
  Background sessions never send these
  events.

Sessions of the hidden scratch workspace (workspace-less sessions, see api.md
#16a) carry `workspace_id: "scratch"`; delivery rules are unchanged (owner ∨
Admin ∨ root).

Notices & notifications:

```json
{"type":"notice","level":"info|warn|error","title":"…","body":"…"}
{"type":"notification","notice":{…Notice…},"user_id":"…"}
```

- `notice` — free-form transient notice surfaced as a toast (broadcast to all authenticated
  clients).
- `notification` — a **persisted** notification row was created (credential expiry, session
  event, …). The SPA appends it to the notification center and may raise a native OS
  notification for `warn`/`error` severities. Carries the full `Notice` domain object.
  `user_id` is optional (`None` is omitted from the JSON via `skip_serializing_if`): when
  present the notification targets a single user and is delivered only to that user;
  when absent it is delivered per the standard workspace/broadcast scoping.
  A `warn`/`error` notice whose `source_key` ends in `:waiting` with an `open_session` action
  marks the session as "needs you" in the SPA (raised; lowered when the operator enters/focuses
  the session — see `session_attention`). Two producers: Claude's native Notification hook and
  confirmed terminal approval/question prompts on Working→Idle (`session:{id}:waiting`).
  Normal turn completions and shell sessions keep the plain `session:{id}:idle` (`info`) key
  and never raise the "needs you" warning.
  **Automation notices** (`kind: "system"`, `source_key` `automation:<kind>:<id>`): the
  first failed run of a streak of a scheduled task (`scheduled_task`, incl. a failed
  report delivery), personal agent (`personal_agent`) or workflow (`workflow`) posts one
  `error` notice; further failures stay silent until a clean run ends the streak (the
  streak set is in-memory, so after a daemon restart the next failure refreshes the same
  row). A workflow run held `blocked` or out of budget posts one `warn` notice per hold
  (`wf_hold`; a resumed run resets it; a pause posts none), a goal run that succeeds posts
  one `info` notice ("Goal “…” reached its goal", `goal_done:<run>`), an older goal loop
  that was running when this build booted posts one notice (`goal_loop_restart`: paused by
  the update, continue it as a goal), and a workflow run parked at a
  human-approval step posts a `warn` notice once per gate
  (`automation:workflow_approval:<run>:<node>`). Notices are scoped to the
  task/agent/workflow/loop creator (`user_id`) and carry an `open_route` action
  (`{type:"open_route", route, workspace_id?}`; routes: `workflows/<wf>/runs/<run>`,
  `scheduled-tasks/<task>/runs/<run>`, `loops/<loop>`, `personal-agents/<agent>/runs`).
  A user's cancel/stop is never notified.

Activity trail & tasks (session-family — owner/admin/root, viewer-gated):

```json
{"type":"trail_appended","workspace_id":"…","session_id":"…","event":{…TrailEvent…}}
{"type":"tasks_updated","workspace_id":"…","session_id":"…","tasks":[{…AgentTask…}]}
```

- `trail_appended` — a new entry was appended to a session's activity trail.
- `tasks_updated` — a session's task tracker changed; carries the full current task list.

Self-improvement (workspace-scoped):

```json
{"type":"improvement_run_started","workspace_id":"…","run_id":"…"}
{"type":"improvement_run_finished","workspace_id":"…","run_id":"…","status":"done|skipped|failed","applied":0,"pending":0}
{"type":"improvement_edit_applied","workspace_id":"…","run_id":"…","edit_id":"…","target_ref":"…"}
{"type":"improvement_approval_pending","workspace_id":"…","run_id":"…","edit_id":"…","target_ref":"…"}
```

- `improvement_run_started` — a self-reflection run started.
- `improvement_run_finished` — a run finished; `status` ∈ `done|skipped|failed`, with
  `applied`/`pending` edit counts.
- `improvement_edit_applied` — an edit was auto-applied to a skill/memory file
  (`target_ref` names the file).
- `improvement_approval_pending` — an edit is awaiting human approval.

## Usage metrics tick (A9)

Emitted by the metrics sampler after each system-metrics sample is stored:

```json
{"type":"usage_metrics_tick","ts":"2026-06-20T12:00:00Z"}
```

- `ts` — UTC ISO-8601 sample timestamp.
- The UI subscribes and calls `usage.applyMetricsTick()` which triggers a throttled
  `/usage/metrics` refresh so the sparklines update in near-real-time.
- Source: `crates/otto-server/src/monitor.rs` → `spawn_metrics_sampler`.
- Throttle: the UI ignores ticks that arrive within 10 s of the last fetch.

## PR-review status change (A2)

Workspace-scoped. Emitted by `crates/otto-server/src/modules.rs` whenever a
review row transitions state (queued → running → done / error / cancelled —
`cancelled` comes from `POST /reviews/{review_id}/cancel`). A per-agent stop
(`POST /reviews/{review_id}/agents/{index}/stop`) re-emits the event with
`status: "running"` (no new event type) so open panels refresh the agent rows.
Clients that have the Review Panel open use this to trigger an immediate poll
instead of waiting for the next timed tick.

```json
{
  "type": "review_changed",
  "workspace_id": "<Id>",
  "session_id": "<session_id | null>",
  "review_id": "<review_uuid>",
  "status": "queued|running|done|error|cancelled"
}
```

- `session_id` — the session associated with this update; the summarizer's
  managed session on early publication, or the orchestrating session when known.
  May be `null` for review-level status updates.
- `review_id` — UUID of the `reviews` row that changed.
- `status` — the new status string (mirrors the `status` column in `reviews`).
- UI routing: `modules/git/reviewLive.svelte.ts` (`useReviewLive`) serves the PR
  Review tab, the drafts in the Files tab and the local review panel. The id on
  screen is re-read at once. An id the panel doesn't know may be a run started
  elsewhere for the same PR or folder: it asks once, shows the run if it is its
  own, and otherwise ignores that id. A reconnect / lag `resync` asks again.
- A draft comment edited, posted or declined sends `resource_changed` with kind
  `review_comment`, not this event: the run itself didn't move, and this event
  also starts workflows and channel messages.
- TypeScript type: added to the `OttoEvent` discriminated union in
  `ui/src/lib/api/types.ts` as `{ type: 'review_changed'; workspace_id: string;
  session_id?: string | null; review_id: string; status: string }`.

## Review findings workflow (finding_updated / finding_action_started)

Workspace-scoped. Emitted by `crates/otto-server/src/routes/findings.rs`
as the Review Findings workflow advances. The `FindingsBoard.svelte` board
listens to both on `appLive` and refetches the matching review's findings; the
PR Review tab re-reads its merge readiness and triage on them too. Both also
refetch after a reconnect / lag `resync`.

**`finding_updated`** — a finding's workflow `status` (or a tracked field) changed,
emitted after every triage action / transition:

```json
{
  "type": "finding_updated",
  "workspace_id": "<Id>",
  "review_id": "<review_id>",
  "finding_id": "<finding_id>",
  "status": "open|accepted|false_positive|fixed|verified|waived"
}
```

**`finding_action_started`** — an agent-backed action (fix / verify /
regression-test) spawned a live, openable session:

```json
{
  "type": "finding_action_started",
  "workspace_id": "<Id>",
  "review_id": "<review_id>",
  "finding_id": "<finding_id>",
  "action": "fix|verify|regression_test",
  "session_id": "<session_id | null>"
}
```

- `status` (finding_updated) — the new `FindingStatus` (snake_case).
- `session_id` (finding_action_started) — the spawned agent session; omitted/`null`
  when the action ran without one.
- UI routing: `finding_updated`/`finding_action_started` are
  delivered through `appLive`; `FindingsBoard` re-fetches
  `GET /reviews/{id}/findings` when the event's `review_id` matches the open board.
- TypeScript types: added to the `OttoEvent` discriminated union in
  `ui/src/lib/api/types.ts`.

## Goal-loop progress (removed)

`goal_loop_updated` is no longer emitted: goals are workflow runs (`workflow_run_updated`,
whose `overview` carries `goal` and `hold`, goal.md §7.3). The older loops' history page
reads `GET /goal-loops/{id}` when it opens and follows `resource_changed` (`goal_loop`).

## Product AI-run completion (A3)

Workspace-scoped. Emitted by `crates/otto-product/src/run/analysis.rs` at the end of every
AI-run task (analysis, rewrite, test-case generation, plan generation).

```json
{
  "type": "product_changed",
  "workspace_id": "<Id>",
  "story_id": "<Id>",
  "section": "analysis|rewrite|testcases|plan|refine|source|tree",
  "status": "done|partial|error|draft|suggested|changed"
}
```

- `section` — which product tab completed: `analysis`, `rewrite`, `testcases`, or `plan`;
  `refine` is a chat turn that suggested a new body.
- `status` — final state of the run. It is sent once per run, after every write of it
  (questions, stage, history), so a client that re-reads on it sees all of them.
- Everything else arrives as `resource_changed` (`product_story`, `product_learning`): what
  a person or an agent writes through the API, and what the daemon writes by itself — a chat
  message saved while its answer is awaited, a retried lens that settled, a change the story
  watcher brought in. `product_changed` can start a workflow (an `event` trigger); a
  `resource_changed` never does.
- UI routing: `events.svelte.ts` dispatches to `product.applyEvent()` in the product store,
  which fires per-section subscriber callbacks registered by each product tab (`AnalysisTab`,
  `PlanTab`, `RewriteTab`, `TestCasesTab`). Each tab's callback triggers a single poll to
  refresh its data immediately, supplementing the existing timed polling as a fallback.

## Multi-agent plan kickoff (A3)

Workspace-scoped. Emitted by `crates/otto-product/src/run/plan.rs::run_generate_plan` each
time a planning (or the summarizer) session is created during a `plan/generate` run, carrying
the live session ids known so far. Lets the Plan tab tile the planning sessions side-by-side so
the user can watch them (and answer questions when `interactive`).

```json
{
  "type": "plan_run",
  "workspace_id": "<Id>",
  "story_id": "<Id>",
  "session_ids": ["<Id>", "..."],
  "interactive": false
}
```

- `session_ids` — live, openable sessions in spawn order (planners first; the summarizer is
  appended when it starts). The event is re-emitted as each new session appears, so later
  frames are supersets of earlier ones.
- `interactive` — mirrors the request: `false` (the default) means agents run unattended and
  are instructed NOT to ask questions; `true` means the user will answer questions in the tiles.
- UI routing: `events.svelte.ts` → `product.applyPlanRun()` → `PlanTab` subscribers, which call
  `ws.tileSessions(session_ids)` (switch to tiled view + open the sessions) and route to
  `#/agents` on the first frame, then keep a "Watching N planning agents" affordance fresh.

## Workflow run progress (A11)

Workspace-scoped. Emitted by `crates/otto-server/src/workflow_engine.rs` at
every node transition (start, finish, error-skip, branch-skip — a not-taken
edge), whenever a node spawns an openable session (so the run view can open it
live), when a `human_approval` node pauses the run, and when the overall run
reaches a terminal status. `routes/workflows.rs` additionally emits on the
approve/reject decision and on cancel, so open views react without waiting for
the engine's own polls.

The payload carries enough for clients to apply the change **in place** instead
of refetching the whole run per event: `rev` is the run's monotonic revision
after this change, and `node` is the changed node's full `NodeRunState` —
omitted when its serialized size exceeds 32 KiB, in which case (or on a rev
gap / a run-level event) clients converge with one rev-guarded
`GET /workflow-runs/{id}`. A 2.5s fallback poll remains while a viewed run is
non-terminal so the view converges even with no WS connection.

```json
{
  "type": "workflow_run_updated",
  "workspace_id": "<Id>",
  "run_id": "<Id>",
  "status": "running|success|error|canceled",
  "node_id": "<node_id | null>",
  "rev": 7,
  "node": { "node_id": "…", "status": "…", "logs": [], "log_count": 12, "has_output": false, "detail_version": "<sha256>", "…": "…" },
  "nodes_done": 2,
  "nodes_total": 5,
  "waiting_approval": false,
  "overview": { "rev": 7, "state": "needs_you", "headline": "Approve posting 6 comments on PR #412", "…": "…" }
}
```

- `node_id` — the node whose state changed; `null` when the event reflects the
  overall run status (run started / paused for approval / decision / terminal).
- `rev` — the run revision this event reflects (0 = unknown → refetch path).
  Clients drop events/snapshots whose rev is behind what they already show, and
  apply a node payload in place only when `rev` is exactly contiguous.
- `node` — the changed node's SUMMARY: exactly the node shape
  `GET /workflow-runs/{id}/progress` serves (`logs: []` + `log_count`,
  `output: null` + `has_output`, `error` clipped to 1 KiB, `detail_version` =
  hash of the full node). It may carry a bounded `activity` (`NodeActivity`:
  phase, pending task count, ≤ 32 sub-agent rows) while a running agent-backed
  step works. Since perf W5 (was the full `NodeRunState`, ≤ 32 KiB): the run
  view applies a node summary in place when `rev` is exactly contiguous, the
  run is `running`, the node is already listed and the run has no checkpointed
  (loop) pages — skipping the `/progress` GET; anything else refetches. Full
  logs/output still load lazily from the node-detail endpoint by
  `detail_version`. Omitted over 32 KiB (backstop; summaries are far smaller).
- `nodes_done`/`nodes_total` — step progress for the "Running" sidebar, updated
  in place without a second GET (`nodes_total` 0 = unknown, keep last counts).
- `waiting_approval` — true on the pause event; the approve/reject decision
  re-emits with false.
- `overview` — the run's computed `RunOverview` (api.md "Run view"; ≤ 4 KiB
  UTF-8 JSON bytes: `now.node_ids` ≤ 8, `attention` ≤ 8, `deliverables` ≤ 12,
  `goal.awaiting` ≤ 8, `goal.criteria` projected via `ws_projected` to at most
  the last 3 history points per criterion with `progress.values` omitted, then
  remaining contributors clipped/trimmed in priority order to stay ≤ 4 KiB —
  `steps_typical_ms` is the first dropped, `can_steer` is kept;
  omitted if even the minimal bounded representation cannot fit; full 50-round
  history, `progress.values`, and unclipped names stay on HTTP detail reads), so
  attention, queue, phase and wait show without a GET.
  Omitted by emitters that do not compute it; clients keep the last one then.
  The `node` summary carries the run-view node fields `/progress` serves
  (`phase`, `wait`, `attention`, `thread` without digest, …).
- UI routing: `events.svelte.ts` dispatches to `workflowRunBus.apply(event)`
  (run view) **and** `ws.applyWorkflowRunEvent(event)` (in-place "Running"
  sidebar update; a full active-list refetch only for unknown run ids).
- TypeScript type: the `OttoEvent` union in `ui/src/lib/api/types.ts` —
  `{ type: 'workflow_run_updated'; workspace_id: Id; run_id: Id; status:
  string; node_id?: Id | null; rev?: number; node?: NodeRunState | null;
  nodes_done?: number; nodes_total?: number; waiting_approval?: boolean;
  overview?: RunOverview | null }` —
  `NodeRunState.activity?: NodeActivity` rides along inside `node`.

## Skill-eval completion (A11)

Workspace-scoped. Emitted by `crates/otto-server/src/skill_eval.rs` when a
skill evaluation starts, when a round has its score (both `running`), at its end
(done/error/cancelled) and when it is deleted. Lets the Skill-Eval UI drop its
2s×600 polling pattern and refresh on demand.

```json
{
  "type": "skill_eval_updated",
  "workspace_id": "<Id>",
  "run_id": "<eval_id>",
  "status": "running|done|error|cancelled|deleted"
}
```

- `run_id` — the `skill_evals.id` that changed; the row is gone on `deleted`.
- UI routing: `events.svelte.ts` dispatches to `skillEvalBus.apply()`.
- TypeScript type: added to the `OttoEvent` union in `ui/src/lib/api/types.ts`
  as `{ type: 'skill_eval_updated'; workspace_id: Id; run_id: Id; status:
  string }`.
- Eval lab: each matrix **cell** is a `skill_evals` row, so it emits this same
  event; the Matrix view also polls `GET /eval-matrices/{id}` (which lazily settles
  the matrix to `done` once all cells are terminal) for the live grid.

## Skills-review update (A12)

Workspace-scoped. Emitted by `crates/otto-server/src/skill_review.rs` as a skills
review advances (running/done/error/cancelled) or is deleted. Lets the Skills Lab Review panel
refresh on demand; the reviewer/summarizer agent shells stream separately over
each session's `/ws/term/{session_id}`.

```json
{
  "type": "skill_review_updated",
  "workspace_id": "<Id>",
  "review_id": "<skill_review_id>",
  "status": "running|done|error|cancelled|deleted"
}
```

- `review_id` — the `skill_reviews.id` that changed; the row is gone on `deleted`.
- UI routing: `SkillReviewPanel` follows it with `pageLiveQuery`.
- TypeScript type: added to the `OttoEvent` union in `ui/src/lib/api/types.ts`
  as `{ type: 'skill_review_updated'; workspace_id: Id; review_id: Id; status:
  string }`.

## Self-improvement update (A8)

Global (everyone-scoped). Emitted by `crates/otto-improve/src/engine.rs` when a
self-improvement run finishes or an approval becomes pending. Lets the
Self-Improvement settings pane refresh on the event instead of guessing with a
blind timer.

```json
{
  "type": "improvement_updated",
  "kind": "run_finished|approval_pending",
  "id": "<run_or_approval_id | null>"
}
```

- `kind` — `"run_finished"` after an `execute_run`/`evolve_session` completes,
  `"approval_pending"` when a new edit awaits approval.
- UI routing: `events.svelte.ts` dispatches to `improvementBus`; the
  Self-Improvement pane refreshes on it and keeps a capped poll fallback.
- TypeScript type: added to the `OttoEvent` union in `ui/src/lib/api/types.ts`
  as `{ type: 'improvement_updated'; kind: string; id?: string | null }`.

---

### `insight_ready`

```json
{
  "type": "insight_ready",
  "period": "daily 2026-06-20",
  "session_id": "<session_id | null>"
}
```

- Emitted by `otto-insights/src/lib.rs` after a scheduled insights run
  completes (conditioned on `period_done()` returning `true`).
- `period` — human-readable label combining the kind (`daily|weekly|monthly`)
  and the run's start date.
- `session_id` — the session that produced the report (set for scheduler
  runs too); `null` only when no session was started.
- Scope: `Everyone` (all connected clients receive this).
- `channels.notify_insight_ready` setting (default off) routes this to
  Slack / Telegram via `otto-channels/improve_notify.rs`.
- TypeScript type: `{ type: 'insight_ready'; period: string; session_id?: Id | null }`.

---

### `budget_exceeded`

```json
{
  "type": "budget_exceeded",
  "workspace_id": "<workspace_id>",
  "provider": "anthropic",
  "spend_usd": 42.50,
  "cap_usd": 40.00,
  "direction": "exceeded"
}
```

- Emitted when a spend cap is crossed (budget enforcement must be enabled).
- `direction` — currently `"exceeded"`; reserved for future `"recovered"` direction.
- Scope: `Everyone` (no per-workspace delivery filter — all admins should see it).
- `channels.notify_budget_exceeded` setting (default off) routes this to
  Slack / Telegram via `otto-channels/improve_notify.rs`.
- TypeScript type: `{ type: 'budget_exceeded'; workspace_id: Id; provider: string; spend_usd: number; cap_usd: number; direction: string }`.

---

### `scheduled_task_run_updated`

```json
{ "type": "scheduled_task_run_updated", "workspace_id": "<Id>", "task_id": "<Id>",
  "run_id": "<Id>", "status": "running|ok|error|canceled|skipped" }
```

- Emitted by `otto_automation::scheduled_tasks_engine` when a scheduled-task run
  starts, finishes (`ok`), errors, is stopped from Otto (`canceled`), or is
  skipped because the workflow it hands off to was still busy (`skipped`).
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- The Scheduled Tasks page re-fetches the task's run history on a matching tick
  instead of polling.
- TypeScript type: `{ type: 'scheduled_task_run_updated'; workspace_id: Id; task_id: Id; run_id: Id; status: string }`.

---

### `personal_agent_run_updated`

```json
{ "type": "personal_agent_run_updated", "workspace_id": "<Id>", "agent_id": "<Id>",
  "run_id": "<Id>", "status": "running|ok|error|canceled" }
```

- Emitted by `otto_assistant::personal_agents_engine` when a personal-agent run
  starts, finishes (`ok`), errors, or is stopped from Otto (`canceled`).
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- The Personal Agents page re-fetches the agent's run history on a matching
  tick instead of polling.
- TypeScript type: `{ type: 'personal_agent_run_updated'; workspace_id: Id; agent_id: Id; run_id: Id; status: string }`.

---

### `personal_agent_changed`

```json
{ "type": "personal_agent_changed", "workspace_id": "<Id>", "agent_id": "<Id>",
  "what": "agent|schedules|deleted|delegations" }
```

- Emitted by `otto_server::routes::personal_agents` and `otto_assistant`
  whenever a personal agent or its routines change, from ANY path: the UI's
  agent / schedule / autonomy / personality / reset routes, the main agent's
  team tools (`otto.personal_agent_create`), an agent's own routine tools
  (`otto.routine_*`) and the Agent admin MCP tools (they call the same
  routes). `delegations` = a hand-off started or settled (the lead's id);
  `agent` also covers an instruction proposal filed / applied.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- Ids only: the Personal Agents store refetches what `what` names (the agent
  row, its schedules, its delegations), so a routine an agent set up in chat
  shows in Routines at once.
- TypeScript type: `{ type: 'personal_agent_changed'; workspace_id: Id; agent_id: Id; what: string }`.

---

### `personal_agent_activity`

```json
{ "type": "personal_agent_activity", "workspace_id": "<Id>", "agent_id": "<Id>",
  "kind": "tool_call|blocked|approval_required|approval_waiting" }
```

- Emitted by `otto_server::personal_agent_activity` when one of a personal
  agent's sessions makes a governed `otto.*` call (allowed, blocked by the
  read-only / rule policy, or forced to approval) or files an approval it now
  waits on.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- Ids only: the agent page's **Activity** tab re-fetches
  `GET /personal-agents/{id}/activity` on a matching tick.
- TypeScript type: `{ type: 'personal_agent_activity'; workspace_id: Id; agent_id: Id; kind: string }`.

---

### `agent_room_message`

```json
{ "type": "agent_room_message", "workspace_id": "<Id>", "room_id": "<Id>",
  "message_id": "<Id>", "author_kind": "agent|user", "author_id": "<Id>",
  "text": "…", "created_at": "<RFC3339>" }
```

- Emitted by `POST /agent-rooms/{id}/messages` (a user post, or an agent post
  over the room MCP tools) after the message is persisted.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- Carries the **whole message** (`message_id` is the `AgentRoomMessage.id`;
  `text` ≤ 16 KB): an open Rooms view appends it to a held feed with no GET
  (deduped by id). With no Rooms view mounted, or for a room never opened, the
  client only bumps the rooms list's `message_count` / `last_message_at`. After
  a WS gap (reconnect / lag `resync`) the shown room re-reads its tail
  (`GET /agent-rooms/{id}/messages?tail=true`). Before 2026-10 the event was
  ids only and every event forced a GET.
- TypeScript type: `{ type: 'agent_room_message'; workspace_id: Id; room_id: Id; message_id: Id; author_kind: string; author_id: Id; text: string; created_at: string }`.

---

### `db_assist_session_started` / `db_assist_updated`

Workspace-scoped. Emitted by `crates/otto-server/src/db_assist.rs` as the DB
Explorer's file-backed "assistant" agent (see api.md → *DB Assistant*) runs a
turn. `db_assist_session_started` fires the moment the agent's session becomes
live (turn start) so the Database page attaches its embedded terminal
immediately, not only after the turn; `db_assist_updated` fires on every
`ANSWER.sql` change while the turn runs (per poll, mid-turn) and once more with
the committed answer.

```json
{ "type": "db_assist_session_started", "workspace_id": "<Id>", "connection_id": "<Id>",
  "assist_id": "<Id>", "session_id": "<Id>" }
{ "type": "db_assist_updated", "workspace_id": "<Id>", "connection_id": "<Id>",
  "assist_id": "<Id>", "sql": "<current proposed query>", "note": "<one-line status>" }
```

- `db_assist_session_started` — the assist's agent session (hidden from the
  Agents list via `meta.source = "db_assist"`) just started its turn; `session_id`
  is the live, attachable session for the matching `assist_id`.
- `db_assist_updated` — the agent's working answer changed. `sql` is the current
  proposed query (its `ANSWER.sql`, else a fenced `sql` block in the reply); `note`
  is a one-line status (its `NOTE.txt`, else the reply's first line). Emitted
  per-poll mid-turn and once with the final committed answer.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- UI routing: the Database page's DB Assistant panel attaches the session on
  `db_assist_session_started` and renders each `db_assist_updated` (`sql` in a
  read-only block with Insert/Run) as the agent works.
- TypeScript types: in the `OttoEvent` union in `ui/src/lib/api/types.ts` as
  `{ type: 'db_assist_session_started'; workspace_id: Id; connection_id: Id; assist_id: Id; session_id: Id }`
  and `{ type: 'db_assist_updated'; workspace_id: Id; connection_id: Id; assist_id: Id; sql: string; note: string }`.

---

### `db_mcp_activity`

Workspace-scoped, and only for users with the Database View grant. Emitted when an agent session calls a database tool (`otto_db_query`, `otto_query_db`, `otto_db_schema`, `otto_db_children`, `otto_db_object`), once with `status: "started"` before driver execution and once with `status: "finished"` (including bounded column names and up to 10 preview rows, none for a Thread Flow fact collector) or `status: "error"` afterwards.

```json
{
  "type": "db_mcp_activity",
  "workspace_id": "<Id>",
  "connection_id": "<Id>",
  "session_id": "<Id|null>",
  "session_title": "<string|null>",
  "activity_id": "<Id>",
  "tool": "otto_db_query",
  "sql": "SELECT * FROM users LIMIT 5",
  "node": "db:shop",
  "status": "started|finished|error",
  "row_count": 5,
  "duration_ms": 14,
  "columns": ["id", "email"],
  "rows_preview": [[1, "a@example.com"]],
  "error": null,
  "ts": "<RFC3339>"
}
```

- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- TypeScript mirror: `{ type: 'db_mcp_activity'; workspace_id: Id; connection_id: Id; session_id: Id | null; session_title: string | null; activity_id: string; tool: string; sql: string | null; node: string | null; status: 'started' | 'finished' | 'error'; row_count: number | null; duration_ms: number | null; columns: string[]; rows_preview: unknown[][]; error: string | null; ts: string }`.

---

### `api_history_appended`

Workspace-scoped. Emitted after a human Send, an agent saved-request execution
or an automation-run step successfully appends an API-client history row (an
automation step's row is filed `source: "human"` — its stored `request.source`
is the `"automation_run"` marker). It carries identifiers and
source metadata only — never request fields, responses, credentials, or other
secret values.

```json
{
  "type": "api_history_appended",
  "workspace_id": "<Id>",
  "entry_id": "<Id>",
  "source": "agent|human",
  "session_id": "<Id|null>",
  "request_id": "<Id|null>"
}
```

- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- `session_id` is present for an agent call identified by `X-Otto-Session`;
  human sends use null, and so do outward MCP calls (`source: "agent"` with a
  null `session_id`). `request_id` is set for saved-request execution and
  null for the ad-hoc `/api-client/execute` route.
- TypeScript mirror: `{ type: 'api_history_appended'; workspace_id: Id;
  entry_id: Id; source: 'agent' | 'human'; session_id: Id | null;
  request_id: Id | null }`.

---

### `api_run_progress`

Workspace-scoped. Emitted by an API automation run after each completed step
and once when the run ends (with its final `status`). Counts and status only —
never a step result, request, response or secret. The running view fetches
`GET …/automation-runs/{run_id}?after=<steps it has>` on it instead of polling
blind (the poll stays as a slow fallback).

```json
{
  "type": "api_run_progress",
  "workspace_id": "<Id>",
  "automation_id": "<Id>",
  "run_id": "<Id>",
  "status": "running|passed|failed|cancelled|interrupted",
  "steps_done": 12
}
```

- Scope: `Workspace` (members with viewer+ on `workspace_id`).
- TypeScript mirror: `{ type: 'api_run_progress'; workspace_id: Id;
  automation_id: Id; run_id: Id; status: ApiAutomationRun['status'];
  steps_done: number }`.

---

### `api_client_changed`

Workspace-scoped (perf N4). Emitted after a saved API-client object is
created, updated, deleted (or, for an environment, activated) through the
REST routes — by a person or by an agent tool (`otto.api_upsert_request` and
the other agent writes go through the same routes) — and once per kind after
`POST …/secure-all` changes rows (`id: null`). Ids only. Clients that cache the
request tree / environments / automations (the UI keeps a 60 s list cache)
drop or patch their copy on it instead of waiting for the cache to expire.
An import creates its requests one by one, so it arrives as a burst —
coalesce before refetching.

```json
{
  "type": "api_client_changed",
  "workspace_id": "<Id>",
  "kind": "request|collection|environment|automation|saved_part",
  "id": "<Id>|null",
  "deleted": false
}
```

- Scope: `Workspace` (members with viewer+ on `workspace_id`).
- TypeScript mirror: `{ type: 'api_client_changed'; workspace_id: Id;
  kind: 'request' | 'collection' | 'environment' | 'automation' | 'saved_part';
  id: Id | null; deleted: boolean }`.

---

### `canvas_updated` / `canvas_session_started`

Workspace-scoped. Emitted by `crates/otto-canvas/src/assist.rs` while an
Ask-AI agent turn edits a scene's backing source file (live, per-poll) and once
more with the committed result; `canvas_session_started` fires at the START of
the turn so the Canvas Assistant panel can attach the agent's shell immediately
instead of waiting for it to finish.

```json
{ "type": "canvas_updated", "workspace_id": "<Id>", "scene_id": "<Id>", "doc": {"type":"otto-canvas","format":"mermaid","source":"..."} }
{ "type": "canvas_session_started", "workspace_id": "<Id>", "scene_id": "<Id>", "session_id": "<Id>" }
```

- `doc` — the opaque canvas document (`{type,format,source,…}`); the open editor
  re-renders it for the matching `scene_id` without a refetch.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- UI routing: `events.svelte.ts` → `canvasDocBus.apply()` (`canvas_updated`); sets
  `canvas.sessionId` directly for the open scene (`canvas_session_started`).
- TypeScript types: `{ type: 'canvas_updated'; workspace_id: Id; scene_id: Id; doc: unknown }`
  and `{ type: 'canvas_session_started'; workspace_id: Id; scene_id: Id; session_id: Id }`.

### `mockup_updated` / `mockup_session_started`

Workspace-scoped. Emitted by `crates/otto-server/src/mockup_assist.rs` (live
per-poll while the design agent edits the file, and once with the committed
result), by `otto_product::media` on every `PUT /product/attachments/{aid}/content`
save from the UI, by `routes/swarm_ingest.rs` when a swarm agent publishes an
artifact, and by `design_blender.rs` for each output a Blender render job
attaches — same shape and timing as the canvas pair above, but for a product
story's design artifact.

```json
{ "type": "mockup_updated", "workspace_id": "<Id>", "story_id": "<Id>", "attachment_id": "<Id>", "format": "html|mermaid|excalidraw|scene3d|<mime>", "content": "..." | null }
{ "type": "mockup_session_started", "workspace_id": "<Id>", "story_id": "<Id>", "attachment_id": "<Id>", "session_id": "<Id>" }
```

- `format` — a `DesignFormat` name for the four text formats; for uploaded /
  rendered binaries (`image/png`, `model/gltf-binary`) it is the attachment's mime.
- `content` — `Option<String>`: the new source for text formats; **an explicit
  `null`** (never omitted — no `skip_serializing_if`) for binaries and payloads over
  4 MB, in which case clients re-fetch `GET /product/attachments/{aid}`.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`).
- UI routing: `events.svelte.ts` → `mockupAssist.ingestLive()` (`mockup_updated`;
  the `null`-content branch re-fetches) / `mockupAssist.setSession()`
  (`mockup_session_started`); the Product → Design arena re-renders the viewer
  for the matching `attachment_id`. If the user has unsaved local edits the
  panel asks before replacing (no silent clobber).
- TypeScript types: `{ type: 'mockup_updated'; workspace_id: Id; story_id: Id; attachment_id: Id; format: string; content: string | null }`
  and `{ type: 'mockup_session_started'; workspace_id: Id; story_id: Id; attachment_id: Id; session_id: Id }`.

### `design_artifact_updated` / `design_link_updated` / `design_learning_update`

Workspace-scoped Design Hall graph events, emitted by `crates/otto-design`
(`service.rs`) for every change to the artifact graph (`/design/*` REST, the
live legacy-source sync and its startup/admin catch-up pass). They supersede `mockup_updated` /
`canvas_updated` for graph-aware clients; both legacy events keep firing for
their own routes.

```json
{ "type": "design_artifact_updated", "workspace_id": "<Id>", "artifact_id": "<Id>", "format": "html|scene3d|otto-canvas|png|…", "change": "created|content|meta|approved|archived|deleted|live|thumbnail|comments", "version_id": "<Id>" | null, "content": "..." | null }
{ "type": "design_link_updated", "workspace_id": "<Id>", "artifact_id": "<Id>", "link_id": "<Id>" | null, "target_artifact_id": "<Id>" | null, "target_version_id": "<Id>" | null, "reason": "created|deleted|extracted|target_approved|target_updated|target_deleted" }
{ "type": "design_learning_update", "workspace_id": "<Id>", "kind": "variant_chosen|…|shipped|rule_proposed", "signal_id": "<Id>" | null, "artifact_id": "<Id>" | null }
```

- `design_artifact_updated` — one per committed version (`created`, `content`:
  PUT content, named commit, live / catch-up `sync` of a mirrored Canvas scene
  or story attachment) with `version_id` set, and one per
  metadata change (`meta`, `approved`, `archived`, `deleted`) with
  `version_id: null` except `approved` (the approved version). `thumbnail`
  (`version_id: null`, `content: null`): a new rendered thumbnail was stored
  (`PUT /design/artifacts/{id}/thumbnail`) — refresh the image only; it is
  not an edit (`updated_at` unchanged), so never re-render in response.
  `comments` (`version_id: null`, `content: null`): a review comment on the
  design was added, edited, resolved/reopened or deleted — re-fetch
  `GET /design/artifacts/{id}/comments`; the design itself did not change. `live`
  (`version_id: null`) is an UNCOMMITTED mid-turn save by a design-assist agent
  on the working copy — already validated for the format (an invalid,
  half-written file is never broadcast); the turn's commit follows as
  `content`. Variant turns never emit `live`. `content` is the
  UTF-8 source for text/JSON formats ≤ 64 KB (was 4 MB — every open design
  window parses every event); an explicit `null` (never omitted)
  for binaries, oversized payloads and metadata changes → clients re-fetch
  `GET /design/artifacts/{id}/content`.
- `design_link_updated` — `artifact_id` is always the CONSUMER (link source).
  `created` / `deleted`: an explicit link changed. `extracted`: the document's
  `otto://design/…` references were re-indexed on save and the extracted set
  changed. `target_approved`: the target got a new approved version (sent to
  every `follow_approved` consumer — teal pulse + "now vN"). `target_updated`:
  the target got a new head (sent to `follow_latest` consumers).
  `target_deleted`: the target was hard-deleted (the link is now `broken`).
- `design_learning_update` — a design signal was captured (`POST
  /design/signals`, or automatically: `edit_after_draft`, `status_change`,
  `shipped`, `agent_draft`, `variant_accepted` / `variant_rejected`, `adopted`
  — `POST /design/artifacts/{id}/adopt`), or —
  `kind: "rule_proposed"`, `signal_id`/`artifact_id` null — a learning pass
  queued new team rules for approval (`GET /design/learned`).
- Scope: `Workspace` (members with viewer+ on `workspace_id`), like the canvas /
  mockup events.
- TypeScript types: the `design_artifact_updated` / `design_link_updated` /
  `design_learning_update` members of `OttoEvent` in `ui/src/lib/api/types.ts`
  (`DesignArtifactChange`, `DesignLinkUpdateReason`, `DesignSignalKind`). The
  UI routes all three into `designBus` (`ui/src/lib/events.svelte.ts`), a short
  sequenced log each open Design Hall view reads once; a WS reconnect bumps its
  `resyncTick` so open views reload.

### `design_source_changed`

Workspace-scoped cue that a legacy design SOURCE — a Canvas scene or a Product
story attachment — was created, saved or deleted by a path that emits neither
`canvas_updated` nor `mockup_updated` (a person's Canvas save / create /
delete in `crates/otto-canvas/src/http.rs`; attachment upload / patch /
delete in `crates/otto-product/src/media.rs`).

```json
{ "type": "design_source_changed", "workspace_id": "<Id>", "kind": "canvas_scene|product_attachment", "id": "<scene or attachment Id>" }
```

- Consumer: `otto_design::sync::run_live` (the Design Hall live sync) re-mirrors
  that one source ~1.5 s after its last `canvas_updated` / `mockup_updated` /
  `design_source_changed` (per-source trailing debounce, so an agent's
  per-poll writes merge into one sync). What changed in the graph then arrives
  as the usual `design_artifact_updated` (`created`, `content` for a `sync`
  head, `archived` when the source row is gone), which is what Design Hall
  views follow.
- Consumer: the Canvas editor page re-reads its scene list and its open board
  on `kind: "canvas_scene"` (a board with unsaved strokes keeps them).
- Scope: `Workspace` (members with viewer+ on `workspace_id`).
- UI routing: no store route (listed in `LIVE_ONLY_EVENTS`,
  `ui/src/lib/events/routes/index.ts`); `CanvasPage` reads it with `onLive`.
- TypeScript type: `{ type: 'design_source_changed'; workspace_id: Id; kind: 'canvas_scene' | 'product_attachment'; id: Id }`.

### `design_assist_updated` / `design_variants_ready`

Workspace-scoped states of the unified design-assist pipeline
(`crates/otto-design-assist/src/lib.rs`).

```json
{ "type": "design_assist_updated", "workspace_id": "<Id>", "artifact_id": "<Id>", "turn_id": "<Id>", "status": "starting|running|done|unchanged|conflict|failed", "mode": "generate|refine|critique|a11y|variant", "branch": "main|variant/<run>/<k>", "session_id": "<Id>" | null, "version_id": "<Id>" | null, "error": "..." | null }
{ "type": "design_variants_ready", "workspace_id": "<Id>", "artifact_id": "<Id>", "run_id": "<Id>", "base_version_id": "<Id>" | null, "version_ids": ["<Id>"], "failed": 0 }
```

- `design_assist_updated` — `starting` when `POST …/assist` / `…/variants`
  accepted the turn, `running` the moment its agent session is live (attach
  the shell by `session_id`), then exactly one terminal state: `done` (a
  version was committed — `version_id`; a main turn also emits the usual
  `design_artifact_updated {change:"content"}`), `unchanged` (no change; always
  for `critique`), `conflict` (the head moved meanwhile — the draft was kept as
  the side version `version_id` on `variant/<turn_id>/1`), `failed` (`error`).
  The full turn (references offered, verified citations, findings, summary) is
  `GET /design/artifacts/{artifact_id}/assist`. Optional ids travel as explicit
  `null`.
- `design_variants_ready` — every turn of a variants run finished;
  `version_ids` are the committed variant versions (the head is untouched),
  `failed` the turns that produced nothing. Accept one with `POST
  /design/artifacts/{id}/variants/{version}/accept`.
- Scope: `Workspace` (members with viewer+ on `workspace_id`).
- TypeScript types: the `design_assist_updated` / `design_variants_ready`
  members of `OttoEvent` (`DesignAssistStatus`, `DesignAssistMode`).

### `canvas_refs_changed`

Workspace-scoped. Emitted by `crates/otto-server/src/canvas_refs.rs` whenever a
Canvas scene is attached to or detached from an agent session.

```json
{ "type": "canvas_refs_changed", "workspace_id": "<Id>", "session_id": "<Id>" }
```

- Emitted after `POST /sessions/{sid}/canvas-refs` and
  `DELETE /sessions/{sid}/canvas-refs/{scene_id}`.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`), like
  the other canvas events — Canvas is a workspace-shared tool, not owner-gated.
- UI routing: `events.svelte.ts` → `canvasRefsBus.apply()`; the session's Canvas
  panel (`CanvasPanel.svelte`) re-fetches `GET /sessions/{id}/canvas-refs` when
  the event's `session_id` matches the open session.
- TypeScript type: `{ type: 'canvas_refs_changed'; workspace_id: Id; session_id: Id }`.

### `repo_status_changed`

Workspace-scoped. Emitted by `crates/otto-git/src/watch.rs` when a watched
repository's working tree, index or refs change on disk: an editor save, a CLI
`git add`, commit, checkout or branch update.

```json
{ "type": "repo_status_changed", "workspace_id": "<Id>", "repo_id": "<Id>", "paths": ["src/a.rs"], "refs": false }
```

- What is watched: a repo becomes watched on `GET /repos/{id}/status` or
  `POST /repos/{id}/fetch`. It stops after 15 min with neither request, or when
  it is unregistered. At most 32 repos are watched at once (LRU). The OS
  watcher is FSEvents on macOS and inotify on Linux. A linked worktree also
  watches its common git dir's `refs/`, `packed-refs` and `worktrees/`. A repo folder
  replaced at the same path (new device/inode) is re-armed on the next request.
- Filtering: these changes are ignored:
  - `.git` internals other than `index`, `HEAD`, `packed-refs`, `refs/`,
    `MERGE_HEAD`/`CHERRY_PICK_HEAD`/`REVERT_HEAD`/`REBASE_HEAD`,
    `rebase-merge`/`rebase-apply`, `config`, `logs/refs/stash`,
    `BISECT_LOG`, `sequencer`, and the worktree list: `worktrees/<name>`
    itself and its `HEAD`, `locked` and `gitdir` (never its index or logs);
  - `node_modules` (build folders such as `target`, `dist`, `build` are
    left to `.gitignore`: a tracked file there still counts);
  - paths ignored by the top-level and first-level `.gitignore` files, or by
    `info/exclude`.
- Timing: one event per burst, 150 ms after the first change, and at most one
  per 400 ms per repo. The last change of a burst is never dropped.
- Payload: `paths` (optional) lists the repo-relative worktree paths (files or
  directories) the burst touched, deduped. It is **absent** when the daemon
  can't tell: more than 64 paths, a dropped-events rescan, or a change inside
  `.git` that can alter every file's diff (`index`, `HEAD`, branch refs,
  merge/rebase state). It is present and **empty** when only remote-tracking
  refs, tags or the worktree list moved. Clients re-read `GET /repos/{id}/status` either way; it
  is local and lock-free (`GIT_OPTIONAL_LOCKS=0`), so it can't retrigger the
  watcher.
- Payload: `refs` (always sent; absent from an older daemon) is true when the
  burst moved refs, `HEAD`, the stash reflog, `config` (remotes, upstreams),
  the worktree list or operation state. Clients re-read branch / graph / stash lists exactly
  then; without the field they guess (paths absent or empty → refs moved).
- Scope: `Workspace`. The status read applies the per-repo role check.
- UI routing: `events.svelte.ts` → `git.applyRepoChanged()`.
  - Refresh: the store re-reads status for any repo it shows, one read at a
    time per repo. A hidden window reads once, when it becomes visible again.
  - Diff: the store unions the `paths` of coalesced events into
    `git.liveChanged[repo]` and bumps `git.liveRev[repo]`. The WIP panel
    re-reads the open file's diff in place only when that set is unknown or
    contains the file (or a parent directory), and only in the focused window:
    a visible but unfocused window marks the diff stale and re-reads it once
    on its next focus/visibility.
- TypeScript type: `{ type: 'repo_status_changed'; workspace_id: Id; repo_id: Id; paths?: string[]; refs?: boolean }`.

### `ide_fs_changed`

Owner-scoped. Emitted by `crates/otto-ide/src/fs_watch.rs` when entries are
created, removed or renamed directly inside a folder an IDE project tree shows,
or when a file an IDE editor shows is written, replaced or deleted:
a terminal, an agent session, git (checkout/pull/stash) or any other program
changed the project on disk.

```json
{ "type": "ide_fs_changed", "user_id": "<Id>", "client_id": "<tree id>", "dirs": ["/abs/project/src"] }
```

- What is watched: each tree's lease, `POST /ide/fs/watch` (`api.md`, IDE):
  its local project roots and the folders it shows (the primary root, expanded
  folders, open attached roots). One OS watcher (FSEvents on macOS, inotify on
  Linux) per root, shared by every lease naming it. It stops when no lease names
  the root: a tree releases its lease when it leaves the project or unmounts,
  and the daemon drops a lease not re-posted for 3 min (the UI re-posts every
  60 s). Broad roots (`/`, `/Users`, …) and Remote SSH targets are not watched.
- Filtering: only a change whose PARENT is a shown folder counts, so a build
  writing into a collapsed `target/` (or `node_modules`, or `.git`) sends
  nothing. Content and metadata writes (a save) never count for `dirs`; a write,
  replacement or delete of one of the lease's `files` counts wherever it lies.
- Timing: one event per burst, 150 ms after the first change, and at most one
  per 400 ms per root; a branch switch touching 10k files is one event naming
  at most the tree's shown folders. A dropped-events rescan names all of them.
- Payload: `dirs` are absolute, spelled as the tree registered them; one event
  per lease (`client_id`) watching the root. `files` (absent when empty) are the
  lease's files that changed, spelled the same way; `dirs` is then `[]` when no
  folder changed. The files on screen have a lease of their own
  (`ui/src/modules/ide/store/ideCleanTabWatch.ts`): an unedited one is read again
  in place, one with unsaved edits is left alone.
- UI routing: a `liveEvents` subscriber in `IdeProjectTree.svelte` →
  `IdeTreeLive.apply` (`ui/src/modules/ide/store/ideTreeLive.ts`): the tree with
  that `client_id` re-lists the named folders it still shows, in place (one
  listing per folder at a time). Window focus and a `resync` re-list every
  shown folder — also the only refresh a Remote SSH tree gets.
- TypeScript type: `{ type: 'ide_fs_changed'; user_id: Id; client_id: string; dirs: string[]; files?: string[] }`.

### `ide_db_watch_checkpoint`

Owner-scoped (the watch's creator only — not root, not workspace admins).
Emitted by the DB Watch engine (`crates/otto-ide/src/db_watch/watch.rs`) after
each checkpoint of a watch (`POST /ide/db-watch/watches`, `api.md`, IDE): the
baseline at start, every debugger stop of the bound session (its `stop_seq`
changed — selecting a frame never counts), a bound run leaving `running`, the
bound session ending, and a manual `…/snapshot`.

```json
{ "type": "ide_db_watch_checkpoint", "user_id": "<Id>", "watch_id": "<id>", "root": "/abs/project",
  "seq": 4, "reason": "stop", "changed_rows": 2, "failed_items": 0 }
```

- `seq` is the checkpoint number (0 = baseline). Under rapid stepping the daemon
  takes one checkpoint at a time and coalesces every stop that arrives meanwhile
  into ONE follow-up, so `seq` can advance by one while `stop_seq` advanced by
  ten; it never goes backwards.
- `changed_rows` counts added + modified + removed rows against the previous
  checkpoint over all items; `failed_items` counts items whose read failed.
- A cue only: no rows ride the event. The IDE refetches
  `GET /ide/db-watch/watches/{watch_id}`, whichever dock tab is shown.
- TypeScript type: `{ type: 'ide_db_watch_checkpoint'; user_id: Id; watch_id: string; root: string; seq: number; reason: 'start' | 'stop' | 'run_end' | 'session_end' | 'manual'; changed_rows: number; failed_items: number }`.

### `transcript_appended` / `transcript_live` / `artifact_added`

Conversation view (`docs/design/conversation-view.md` §4.3). Emitted by
`crates/otto-server/src/transcript_tail.rs` (the per-session live tail, armed by
`GET /sessions/{id}/transcript` on a live session — which then pages the
tail's own fold, so the first delta continues exactly from that page; 700 ms
poll).

```json
{"type":"transcript_appended","workspace_id":"…","session_id":"…","cursor":"<record_index>","turns":[{…Turn…}]}
{"type":"transcript_live","workspace_id":"…","session_id":"…","text":"⏺ Still exploring…","input":"option 2","status":"~ | Fable 5.1 | ▓▓░░ 11%","branch":"main"}
{"type":"artifact_added","workspace_id":"…","session_id":"…","artifact":{…Artifact…}}
```

- `transcript_appended` — the session's transcript grew. `turns` are the turns
  touched by the new records, each sent WHOLE (a turn whose tool results just
  landed is re-sent) — clients replace by `Turn.id`. A turn's `usage`
  (`TurnUsage | null`, see api.md "Per-turn token usage") rides along: a Codex
  `token_count` record touches the assistant turn it lands on, so the turn is
  re-sent with its grown `usage`. `cursor` is the index of the
  LAST folded record (`after_cursor`). A payload over 64 KB is first shrunk:
  tool results' `text` (then `patch`) are cut to 4 KB (then 1 KB, 256 B, 0)
  and flagged `result.elided: true` — fetch the whole block with
  `GET …/transcript/tool/{tool_id}` when the step is expanded (`bytes` /
  `truncated` still describe the stored result). A delta still over 64 KB
  after that (prose/inputs alone) ships as is up to 512 KB; only one over
  512 KB is sent with `turns: []`: re-fetch `GET …/transcript`.
  Records that touch no turn (sidecar lines) send no frame. Session-family scoped
  (owner / workspace admin / root, viewer-gated) — transcript prose and tool
  output never reach other users.
- `transcript_live` — the agent's in-progress response as currently drawn on
  the session's terminal screen (plain text rows between the last prompt echo
  and the input box, spinner rows dropped, ≤ 16 KB tail). The provider writes
  a transcript record only when a block COMPLETES, so this is the sub-turn
  streaming signal; pushed at most once per tail poll (700 ms) and only when
  the text changed. `text: ""` = nothing streaming. Clients show it as a draft
  under the last turn while the session is `working` and drop it once the
  folded turn covers it. `input` = unsent text in the terminal's input box
  (the CLI appends a chat send to it and submits ONE message, so the chat shows
  it as the prefix); `status` = the CLI's own status rows under the box (model,
  context %, plan limits, mode …) joined by " · "; `branch` = the session cwd's
  git branch from `.git/HEAD` (re-read every 10 s). Session-family scoped.
- `artifact_added` — the fold found a new artifact (written file, PR link, image).
  Carries the full `Artifact`. Session-family scoped.
- TypeScript types live in `ui/src/lib/api/types.ts` (`// ── Transcript`).

### `agent_runtime_event`

Structured agent runtime (`docs/features/threads-structured-runtime.md`,
REST: api.md "Structured agent runtime"). One sequenced provider-runtime
event of a runtime session (T3 Code's `ProviderAdapterV2Event` model, MIT),
published on the streaming path, never through the internal bus.

```json
{"type":"agent_runtime_event","workspace_id":"…","session_id":"…","owner_id":"…","event":{"session_id":"…","sequence":42,"ts":"2026-11-04T10:00:00Z","type":"turn_item.updated","turn_item":{"id":"…","turn_id":"…","ordinal":3,"status":"running","title":null,"started_at":"…","completed_at":null,"updated_at":"…",…assistant_message fields: message_id, text "Hel", streaming true…}}}
```

- `event` is a `RuntimeEvent`: `session_id`, `sequence`, `ts` plus one of
  (`type` tag → payload): `provider_session.updated {provider_session}`
  (the current `model` and `effort` replace previous values, including on
  reset to `null`. `access_mode?` mirrors `RuntimeSession.access_mode`,
  including agent-initiated narrowing. Older snapshots may omit it.
  `provider_session.thread?` holds the session's client-owned thread meta —
  `{thread_pinned?, thread_history?, thread_seen_at?}` plus an armed
  `resume_at` (api.md `POST /runtime-sessions/{id}/resume-at`), absent when none is
  set — so a pin / History / "seen" written on one device reaches every
  other client at once; api.md `PATCH /runtime-sessions/{id}`),
  `provider_thread.updated {provider_thread}` (whole entity including the
  optional `goal` from api.md "Provider goals". A clear removes that field),
  `provider_turn.updated
  {provider_turn}`, `turn_item.updated {turn_item}`,
  `runtime_request.updated {runtime_request}`, `plan.updated {plan}`,
  `queue.updated {queued_prompts}`, `commands.updated {commands: [{name,
  description?, hint?}]}` (the agent's own slash commands, whole: Claude
  `initialize.commands`, ACP `available_commands_update`, pi `get_commands`,
  Codex `skills/list`; descriptions one line ≤ 160 chars, ≤ 400 commands;
  also `RuntimeSnapshot.commands`), `mcp_servers.updated {mcp_servers:
  [{name, source: otto|workspace|cli, state: connected|starting|added|
  needs_auth|failed|disabled|unsupported, reason?}]}` (the MCP servers the
  thread's agent has, whole: at each spawn what Otto gave it — `added` — and
  the enabled control-plane servers it could not take, `unsupported` with
  why; then refined by name from what the CLI reports — Claude `system
  init.mcp_servers`, Codex `mcpServer/startupStatus/updated` — which also
  adds the CLI's own servers as `source: cli`; ≤ 100; persisted; also
  `RuntimeSnapshot.mcp_servers`), `command_output.delta {item_id, chunk}`,
  `turn.terminal {turn_id, status: completed|interrupted|cancelled|failed,
  failure?, reason?}` (`reason: "stalled"` = the stall watchdog stopped it),
  `session.closed {}` (thread closed and moved to History, including automatic close of a cold session), and
  `session.deleted {}` (thread permanently deleted).
  Entities are sent WHOLE (replace by id); `turn_item.type` ∈ `user_message |
  assistant_message | reasoning | todo_list | file_change |
  command_execution | dynamic_tool | web_search | approval_request |
  system_notice | session_boundary | subagent | error`. A `session_boundary`
  marks the first accepted turn of an explicit fresh provider conversation in
  the same Otto thread; preceding history remains. After a provider or account switch it
  carries `handoff: {from_provider, to_provider, from_account_id?, to_account_id?, from_model?, to_model?, turns,
  omitted_turns, images_omitted, text}` (api.md "Continue on another
  provider"); `provider_session.provider?` / `provider_slug?` / `account_id?` name the
  provider and subscription login the thread runs on now.
  Request IDs are opaque, scoped to one provider process, and never reused by
  a replacement process. A `subagent`'s own activity items carry
  `parent_item_id` (the card). A `system_notice` whose `title` is `Model`,
  `Effort` or `Access` is a selection change that took effect there
  (id `selection:<id>`, message e.g. `Model: opus → sonnet`; api.md
  `POST …/prompt`). `provider_turn.model?` /
  `provider_turn.effort?` are the model and effort the turn started with
  (a refused switch rewrites `model` to the one kept).
  `provider_turn.input?` in updates and snapshots is the opening message's
  prepared input summary from [Turn input](api.md). It contains
  `{provider, access_mode, plan?, delegation_instructions?, history_handoff?, workspace_text?}`.
  The last four keys are flags omitted when false. Older or agent-initiated
  turns can omit the whole summary. Check the opening user message for
  its delivery status even when the summary is present.
  `queue.updated`'s `queued_prompts[].error?` marks a failed delivery or a
  delivery interrupted by a daemon restart. It waits for explicit retry,
  editing or removal. Queue events carry summaries only. The
  DELETE queue response includes the original attachments and turn overrides
  for Edit and Undo. `provider_turn.origin: "agent"` marks a turn
  the agent started on its own; `provider_session.background_tasks` lists
  pending background work (api.md "Background work and the agent's own
  turns"); `provider_session.capabilities` (`{steer, images, files,
  efforts?, plan}`) is what the running driver reported after its handshake
  (api.md `RuntimeSession.capabilities`). ACP configuration changes publish
  a fresh list, including no tiers when only the default remains. A partial
  update without the effort option keeps the previous list. `provider_session.effort`
  is the current reasoning pin, or null for default. An effort selected
  with a prompt changes the session and its original turn upon provider
  acknowledgement. Pi can return a lower level when the model limits it.
  An initial `user_message` waiting for startup or settings is `pending`.
  Its next update is `completed` on transport submission, `failed` if
  startup or settings failed before submission, or `interrupted` on
  cancellation or uncertain delivery. Its ID and ordinal are stable.
  A Codex, Pi or Grok interjection, or a Claude steer waiting on
  a setting change, has `user_message` status `pending`,
  `completed` on acceptance, `failed` on rejection or `interrupted` if
  delivery is uncertain. It can include an explanatory `error`.
  The Codex effort list describes
  the driver. Intersect it with the chosen account and model's
  `supported_efforts` to populate a picker. `provider_session.title` is the
  thread's title (a rename, or the agent's own name for it while
  `title_auto`). `provider_thread.context_usage {used_tokens, max_tokens?,
  …}` is the context window the conversation fills (Claude's last message vs
  `modelUsage.contextWindow`, Codex `thread/tokenUsage/updated`, ACP
  `usage_update {used, size}`, pi's last message usage vs the model's
  `contextWindow`). In `provider_turn.turn_token_usage`, input includes cache
  reads and writes. A provider omitting required input or output totals sets the optional
  `unreported` to `input`, `output` or `both`. This includes a cost-only update.
  Numeric fields stay present for compatibility and may be partial. Show
  a lower bound only when positive counts are known.
  Optional `cached_input_tokens` (reads), `cache_write_tokens`, `cache_write_1h_tokens` (the part
  of the writes kept for an hour, Claude) and `reasoning_tokens` preserve a
  reported zero. An absent counter means the provider did not supply it.
  OpenCode and Antigravity report reasoning separately from output.
  Codex and Claude include it in output. `answered_by` is the model that answered, as the
  provider named it (`claude-opus-5-6` for a turn asked for `opus`). `provider_turn.turn_token_usage.cost_usd` is what the turn
  cost where the provider says (Claude `total_cost_usd`, ACP
  `usage_update.cost`, pi `usage.cost.total` — each the difference of a
  running total). `session_cost_usd` (Claude) is that running total itself,
  which a resumed session goes on from; never add it up. `model_calls` (requests to the
  model), `first_context_tokens` (the first one's input) and `peak_context_tokens` (the largest)
  are there where the provider reports each request (Claude, Codex, pi, Antigravity). A `dynamic_tool` item may list `image_files` (paths served
  by api.md `GET …/items/{item_id}/images/{n}`). Streaming upserts of one item arrive at most once
  per 50 ms (always the latest text). A failed tool item
  (`command_execution`, `dynamic_tool`, `web_search`, `file_change`) carries
  `error` — the tool's error text, ≤ ~2 KB. A `user_message` lists its
  `attachments: [{id, kind: "image"|"file", mime, name?}]` (bytes via `GET
  /runtime-sessions/{id}/attachments/{attachment_id}`). An `approval_request`
  item carries `tool_item_id` (the tool call it gates, when known) and, once
  cancelled, `cancel_reason` ∈ `agent | interrupt | closed` (also on its
  `runtime_request`); `agent` = the provider withdrew it (Claude does when a
  parallel sibling ends) or the turn ended. Several requests can be pending
  at once (parallel tool calls); answer them in any order. Shapes:
  `ui/src/lib/api/types/agent-runtime.ts`.
- What drives the UI (as in T3 Code's web client): streaming text =
  `assistant_message` / `reasoning` items with `streaming: true`; tool cards
  = `command_execution` / `file_change` / `dynamic_tool` / `web_search` items (+ live
  `command_output.delta`); approvals = `runtime_request.updated` with
  `status: pending` paired with its `approval_request` item (answer via
  `POST /runtime-sessions/{id}/requests/{request_id}`); plan =
  `plan.updated` / `todo_list`; working = `provider_session.status`
  `running` / `waiting`, stop enabled while a turn is `running`.
- Session-family scoped, owner inline: delivered to `owner_id` (the
  session's creator), a workspace admin, or root — after the `viewer`
  membership gate. Runtime sessions are not `sessions` rows, so the owner
  rides the event instead of being looked up.
- A client that missed events (socket `resync`, reconnect, a `sequence`
  gap) calls `GET /runtime-sessions/{id}/events?after_sequence=<last seen>`
  and drops WS events whose `sequence` it already holds.

### `browser_tab_updated` / `browser_annotation_added`

Workspace-scoped. Emitted by `crates/otto-server/src/routes/browser.rs` when a
browser tab is created or navigated (including the reader-mode fetch pipeline
adopting the fetched page's title) and when a DOM annotation is created. `tab`
and `annotation` are the serialized `otto_state::browser::{BrowserTab,
BrowserAnnotation}` rows (opaque here — otto-core can't depend on otto-state,
like `canvas_updated`'s `doc`).

```json
{ "type": "browser_tab_updated", "workspace_id": "<Id>", "tab": {"id":"…","workspace_id":"…","url":"…","title":"…","mode":"reader","created_at":"…"} }
{ "type": "browser_annotation_added", "workspace_id": "<Id>", "annotation": {"id":"…","workspace_id":"…","tab_id":"…","url":"…","selector":"…","excerpt":"…","text":"…","comment":"…","color":"…","created_at":"…"} }
```

- `browser_tab_updated` — emitted after `POST /workspaces/{wid}/browser/tabs`
  and `PATCH /browser/tabs/{id}` (a mode change and/or navigation).
- `browser_annotation_added` — emitted after
  `POST /workspaces/{wid}/browser/annotations`.
- Scope: `Workspace` (delivered to members with viewer+ on `workspace_id`), like
  the other canvas-family live-edit events.
- TypeScript types: `{ type: 'browser_tab_updated'; workspace_id: Id; tab: unknown }`
  and `{ type: 'browser_annotation_added'; workspace_id: Id; annotation: unknown }`.

### `browser_live_session_updated` / `browser_engine_install_updated`

Remote live browser (api.md "Browser — remote live view").

```json
{ "type": "browser_live_session_updated", "workspace_id": "<Id>", "tab_id": "<Id>", "owner_id": "<Id>", "state": "ready" }
{ "type": "browser_engine_install_updated", "build": "chrome", "version": "149.0.7827.55", "state": "downloading", "received_bytes": 52428800, "total_bytes": 157286400, "error": null }
```

- `browser_live_session_updated` — a tab's remote live session was opened,
  became ready, crashed or closed (`state` ∈ `starting|ready|crashed|closed`).
  Deliberately carries **no URL/title** (the session is private to its owner —
  fetch `GET /browser/tabs/{id}/live`, or attach the live WS, for details).
  Scope: `Workspace` (viewer+ on `workspace_id`). Settings → Browser re-reads
  its count of open live sessions on it.
- `browser_engine_install_updated` — the Chromium download job changed state
  (`state` ∈ `downloading|verifying|extracting|installed|failed`; progress ticks
  at most 4/s while downloading; `error` is set on `failed`). Machine-wide like
  `k8s_install_updated`: scope `Everyone`.
- TypeScript: `{ type: 'browser_live_session_updated'; workspace_id: Id; tab_id: Id; owner_id: Id; state: BrowserLiveSessionState }`
  and `{ type: 'browser_engine_install_updated'; build: BrowserChromeBuild; version: string; state: BrowserEngineInstallState; received_bytes: number; total_bytes: number | null; error: string | null }`.

### `aws_account_updated` / `aws_install_updated`

Global scope (the AWS account registry is a global library, like connections)
— delivered to every authenticated client; the client re-lists
`GET /aws/accounts` and RBAC filtering happens on that call. Emitted by
`crates/otto-aws` (`accounts.rs` / `install.rs`).

```json
{ "type": "aws_account_updated", "account_id": "<Id>", "deleted": false }
{ "type": "aws_install_updated", "tool": "aws", "state": "running" }
```

- `aws_account_updated` — after `POST /aws/accounts`, `PATCH /aws/accounts/{id}`,
  `DELETE /aws/accounts/{id}` (`deleted: true`) and after a permission probe
  refreshed `permissions_json`.
- `aws_install_updated` — on every installer state change
  (`idle → running → done | failed`); the UI polls `GET /aws/status` for the
  `log_tail` while `running`.
- TypeScript types: `{ type: 'aws_account_updated'; account_id: Id; deleted: boolean }`
  and `{ type: 'aws_install_updated'; tool: 'aws'; state: 'idle'|'running'|'done'|'failed' }`.

### `k8s_cluster_updated` / `k8s_install_updated`

Global scope (every authenticated client) — the Kubernetes console's cluster
registry and its installers are global, like connections. Emitted by
`crates/otto-k8s` (`clusters.rs` on create / import / patch / delete;
`install.rs` on every installer state transition).

```json
{ "type": "k8s_cluster_updated", "cluster_id": "<Id>", "deleted": false }
{ "type": "k8s_install_updated", "tool": "kubectl", "state": "running" }
```

- `k8s_cluster_updated` — after `POST /k8s/clusters`, `POST /k8s/clusters/import`,
  `PATCH /k8s/clusters/{id}` (including a `kubeconfig_yaml` replace),
  `POST /k8s/clusters/{id}/refresh-kubeconfig`, the AWS EKS import
  (`deleted: false`) and `DELETE /k8s/clusters/{id}` (`deleted: true`); a
  refused write emits nothing. Clients re-fetch `GET /k8s/clusters` (or drop the
  row; a view open on a deleted cluster returns to the list). The event is the
  only cue, so a client re-fetches the list after the socket reconnects or the
  server sends `resync` (events may have been missed).
- `k8s_install_updated` — `tool ∈ kubectl | k9s`, `state ∈ running | done | failed`
  (`idle` is never broadcast). Clients polling `GET /k8s/status` every 1.5 s during
  an install can stop on `done`/`failed`; the full `InstallJob` (log tail, error)
  is only in `/k8s/status`.
- TypeScript types: `{ type: 'k8s_cluster_updated'; cluster_id: Id; deleted: boolean }`
  and `{ type: 'k8s_install_updated'; tool: 'kubectl' | 'k9s'; state: string }`.

### `k8s_monitor_cycle`

Global scope. Emitted by `crates/otto-k8s/src/monitor/collector.rs` after every
monitoring cycle of an enabled cluster (see `api.md` "Kubernetes monitoring").

```json
{ "type": "k8s_monitor_cycle", "cluster_id": "<Id>", "ok": true,
  "pods_scraped": 106, "pods_failed": 2, "cycle_ms": 28417 }
```

- `ok` — samples were written this cycle (`false` = the cluster was unreachable
  or the ClickHouse write failed; `GET /k8s/clusters/{id}/monitor` carries the
  error text in `status.last_error`).
- Clients on the Monitor dashboard re-fetch `GET /k8s/monitor/overview` and the
  open cluster's `…/monitor/workloads`; nothing else needs to react.
- TypeScript: `{ type: 'k8s_monitor_cycle'; cluster_id: Id; ok: boolean; pods_scraped: number; pods_failed: number; cycle_ms: number }`.

Workflow node updates include additive `NodeRunState.review_ids: string[]`
(default `[]`). The association is emitted when each review starts, before its
sessions or result exist, and retained when the node finishes. `review_changed`
is also emitted when the managed summarizer's session ID is persisted; its
`session_id` identifies that session. Consumers fetch `GET /reviews/{review_id}`
for the existing agent `status`, `fallback`, and `note` fields, including retries
after workflow completion. No new event type is introduced.

Personal Agent Memory/Context document edits use the versioned HTTP responses
documented in `api.md`; they do not introduce a WS event. New runs/chats snapshot
saved Context, while existing sessions retain their initial context.

### `ui_control_requested`

Agent UI control (`api.md` "Agent UI control"). An agent in `session_id` called
an `otto.ui_*` tool but the session has no grant. **Owner-scoped**: delivered
ONLY to the session owner's connections (`user_id`) — not workspace admins, not
root — at most once per 10 s per session. The UI shows an inline prompt beside
the session — **Allow for this session** (`POST /sessions/{id}/ui-control
{enabled:true}`) / **Deny** (`{enabled:false}`); the waiting call (≤ 15 s)
proceeds on Allow and otherwise answers `pending_grant`.

```json
{"type":"ui_control_requested","user_id":"…","workspace_id":"…","session_id":"…","session_title":"Fix the report","module":"connections","command":"db_run_query"}
```

`module` is the paneKey the command targets (`shell` for navigation), `command`
the bare catalog name. Emitted by `crates/otto-server/src/ui_bridge.rs`.

### `secret_request_updated`

A thread's agent called `otto.request_secret` (`api.md` UI5–UI6).
**Owner-scoped** like `ui_control_requested`. `pending: true` (with `prompt`,
optional `name`) shows the private card in that thread; `pending: false` (the
call ended: answered, declined or timed out) removes it. It never carries the
value.

```json
{"type":"secret_request_updated","user_id":"…","workspace_id":"…","session_id":"…","request_id":"…","pending":true,"prompt":"A GitHub token to push the release","name":"GH_TOKEN"}
```

Emitted by `crates/otto-agent-protocol/src/runtime/secret_request.rs`
(routes: `crates/otto-server/src/secret_request.rs`).

### `mcp_approval_changed` / `resource_access_changed` / `connections_changed` / `notifications_changed`

Invalidation cues (TRANSPORT_PLAN stage 2) that let the UI drop its pollers:
each says "the list you cached changed — refetch it"; none carries the data.

```json
{"type":"mcp_approval_changed","approval_id":"01J…","workspace_id":"01J…","status":"pending"}
{"type":"mcp_approval_changed","status":"expired"}
{"type":"resource_access_changed","kind":"connection","resource_id":"01J…"}
{"type":"resource_access_changed"}
{"type":"connections_changed"}
{"type":"notifications_changed","user_id":"01J…"}
```

- `mcp_approval_changed` — an `mcp_approvals` row was created (`pending`),
  decided (`approved` / `denied`), `consumed`, or a sweep `expired` some
  (`approval_id` absent). Emitted from `McpApprovalRepo` itself (a process-wide
  hook `ottod` points at the bus), so every writer — governance pipeline,
  outward MCP, assistant, live browser — is covered. **Scope:** with
  `workspace_id` → that workspace's members (viewer+); without (workspace-less
  approvals, consume/expiry) → every authenticated client. It carries no
  title/tool/args; `GET /mcp/approvals` applies visibility on the refetch.
  Consumers: the tray, the MCP page badge + Approvals tab, Home.
- `resource_access_changed` — a successful write that can change effective
  access: `PUT /access/{kind}/{id}` (→ `kind` + `resource_id`), access
  groups/roles, `/users/{id}/grants|plugin-grants`, `PATCH|DELETE /users/{id}`,
  `/workspaces/{id}/members…` (→ no fields = "re-check everything"). Emitted by
  an outer middleware (`crates/otto-server/src/live_events.rs`) after a 2xx.
  **Scope:** every authenticated client (opaque ids only). Consumer: the UI's
  access-decision cache (`resource-access.svelte.ts`), which re-checks the
  named resource (or all) instead of every resource every 15 s.
- `connections_changed` — a successful write to the connection library:
  `POST /workspaces/{id}/connections`, `…/connections/import/create`,
  `PATCH|DELETE /connections/{id}`, `POST /connections/{id}/duplicate`,
  `PATCH /connections/{id}/pin`, `POST /connections/{id}/open|opened` (both
  stamp `last_opened_at`), and any write under
  `/workspaces/{id}/connection-sections` or `/connection-sections/{id}` (not
  the per-connection `db/*`, `sftp/*` or `test` routes). Emitted by
  the same middleware (`live_events.rs`) after a 2xx. **Scope:** every
  authenticated client (no data). Consumer: the UI's one connection list
  (`lib/stores/connectionList.svelte.ts`), read by the Connections page and
  the DB workbench, which refetches instead of each page fetching on mount.
- `notifications_changed` — the caller's notice list changed without a new
  notice (`POST /notifications/{id}/read`, `/notifications/read-all`,
  `DELETE /notifications/{id}`, `DELETE /notifications`, and the bulk
  `POST /notifications/read` / `POST /notifications/dismiss` — ONE event per
  batch, none when the batch changed nothing). **Owner-scoped**
  (`user_id` only). Consumer: the tray's "needs you" glyph.

Clients keep a slow safety poll (Otto: 5 min, `ui/src/lib/live.ts` `liveQuery`)
and refetch after a reconnect / `resync`; while the socket is down they fall
back to their old poll cadence.

### `resource_changed`

The generic "a listed object changed — refetch your list" cue, so a create,
edit, reorder or delete made by one client (another window, a phone, a second
computer) shows in every other client without a reload.

```json
{"type":"resource_changed","kind":"db_dashboard","op":"created","workspace_id":"01J…","origin":"9f2c…"}
{"type":"resource_changed","kind":"vault","op":"deleted","workspace_id":"01J…","id":"01J…"}
{"type":"resource_changed","kind":"jenkins_controller","op":"updated"}
{"type":"resource_changed","kind":"api_token","op":"deleted","id":"01J…","user_id":"01J…"}
```

- **Emitted** by one `route_layer` on the protected API router
  (`crates/otto-sessions/src/live_resources.rs` `notify_resource_changes`)
  after a **2xx** non-GET call whose matched route template is listed for a
  kind in `RESOURCE_RULES` — handlers do nothing. A failed write sends
  nothing. A route two lists show emits once per kind
  (`POST /scheduled-tasks/{id}/convert-to-workflow` → `workflow` +
  `scheduled_task`). One write is announced by its handler as well: a Vault
  refine turn sends `vault_docs_run` when it starts, because its route answers
  only when the turn ends.
- **Also emitted** (`crates/otto-server/src/live_cues.rs`) for changes no single
  HTTP write stands for: `mcp_audit` after audit rows are written or finalized,
  `mcp_server` when a server's health status or error changes (sweep, governed
  call), `db_history` after query-history rows are written (agents, multi-runs,
  imports and exports too; failed statements are rows as well) — each id-less,
  one cue per ~500 ms burst, sent after the burst's last write — and
  `db_schema` after a statement that may have changed a connection's schema
  (`CREATE`/`ALTER`/`DROP`/`RENAME`, also when it failed: a script can fail
  half-way), whether run directly or as an approved database change, with
  `workspace_id` + the connection's `id`, or neither for a shared connection;
  one cue per connection per ~500 ms burst.
- `op`: `deleted` for DELETE; `created` for a POST to a collection route (no
  object id in the path); otherwise `updated`.
- **Ids only** — never names, contents or secrets. `origin` echoes the
  writer's `X-Otto-Origin` request header (an opaque per-window token, ≤ 64
  `[A-Za-z0-9_-]`; the UI sends it on every write) so a store that already
  applied its own write can skip its own echo.
- **Scope:**
  - a route under `/workspaces/{id}/…` → `workspace_id` (+ `id` when the path
    has one), delivered to that workspace's viewers+ (root receives all);
  - a per-user kind (`api_token`, `name_theme`, `connection_check`,
    `api_cookie`, `jenkins_pin`, `slack_identity`, `provider_account`,
    `share_link`, `email_sender`, `phone`, `ide_debug_session`,
    `room`, `room_recap`, `signin`) → `user_id` =
    the actor (+ `id`), delivered to that user's own windows and devices only;
  - `memory` → `workspace_id` and never an `id`: a workspace's list also holds
    private entries, so its viewers learn only that the list changed;
  - any other route → no `workspace_id`, no `id`: every authenticated client
    gets the bare cue and the list refetch applies visibility (as
    `connections_changed` does). The `workspace` kind is always this shape (a
    deleted or left workspace has no members to scope to).
- **Kinds** (`LIVE_RESOURCE_KINDS` in `ui/src/lib/api/types/events.ts` mirrors the
  table): `workspace` (create/rename/archive/members), `repo`,
  `review_comment` (a review draft edited, posted or declined; id-less),
  `review_config` (one repository's review agents; id-less), `git_account`,
  `issue_account`, `broker_cluster`, `broker_lag_alert`, `jenkins_controller`
  (incl. env links and presets), `jenkins_pin`, `argocd_connection`, `gha_connection` (incl. pins), `mcp_server`
  (control-plane and legacy workspace servers, tool toggles, allowlist,
  discover, health),
  `mcp_profile`, `mcp_policy`, `mcp_auto_approve`, `mcp_otto_server` (Otto's
  own MCP server settings, a workspace's session attach), `mcp_audit`,
  `mcp_token`, `workflow`,
  `workflow_trigger`, `goal_loop` (the older loops' history: deleted, or
  continued as a goal), `insights_config` (the report schedule and agent),
  `insight_report`, `self_improvement` (its settings, and a suggested edit
  approved, rejected or rolled back), `room`, `room_recap`, `room_settings`
  (connection and local recap engines), `scheduled_task`, `agent_room` (rooms and their
  members), `skill` (the `/library` skills, souls,
  context), `vault`, `vault_docs_run` (docs and refine runs; `id` is the
  vault), `ide_run_config` (environments, attached folders and run configurations),
  `ide_toolchain`, `ide_plugin`, `ide_security` (scans and their settings),
  `security_target` (a Security Review's targets, their confirmation and accounts),
  `ide_debug_session` (per user), `thread_flow_preset`, `factory_settings`, `plugin`, `user`, `api_token`,
  `settings` (`/settings`, import, PR-review, skill-eval), `db_saved_query`,
  `db_dashboard` (dashboards and widgets), `db_history`, `db_schema`,
  `connection_check` (the actor's own test results), `api_cookie` (the actor's
  cookie jar was cleared), `message_connection` (a RabbitMQ or ActiveMQ
  connection of the API client's messages), `api_repo` (a reading of a repository moved on, a
  collection made or updated from one, its "Fill gaps" run; `id` is the job or
  the collection), `snip` (annotated or deleted), `network_profile`,
  `name_theme`,
  `channel` (a workspace's Slack / Telegram / webhook setup), `slack_identity`
  (your "act as me" tokens and default workspace), `workspace_context` (also a
  repo rule added, switched or deleted: id-less, its route names no workspace),
  `memory` (remembered material: add, edit, state, forget, merge, import),
  `provider_account`, `share_link` (made, revoked), `email_sender`, `phone`
  (paired devices, serving, the tunnel), `storage` (automatic clean-up settings),
  `database_storage` (compacted, or a compaction scheduled),
  `telemetry_config` (local diagnostics: collection, retention, analysis),
  `usage_settings` (budgets, the unattended budget, retention, the engine),
  `usage_limits` (a login's plan-limit check switched or run),
  `product_story` (a story and everything on its tabs: draft, questions, notes,
  attachments and their pins, transcripts, chats, versions, test cases,
  analyses), `product_learning`, `design_project`, `media_provider` (3D and
  voice), `media_clip`, `media_job` (3D and sound jobs; page-asset and film productions when
  a person starts, steers, edits or cancels one),
  `golden_task`, `eval_matrix`, `browser_tab`, `browser_annotation`,
  `browser_credential`, `signin` (a sign-in made, changed, pointed at a
  connection, and every step of a run), `status_page` (pinned to Home or removed; a change of the
  file itself has no event, Home asks the list), `browser_settings`.
- **Sent by the daemon itself**, in the same shape and with no `origin`, when no
  request made the change: `plugin` when a plugin's process exits by itself,
  `settings` after the nightly CLI update records its run, `storage` after a
  clean-up (asked for or automatic) removed something, `phone` to the owner
  when a phone finishes pairing, and `memory` (with its `workspace_id`) when
  exporting a review's proof pack remembered verified findings: that route
  names no workspace. After the CLI update `/meta` already has the new
  versions when `settings` arrives.
- **Insights and rooms, also from the daemon itself**, always
  with `op: updated` and no `id`:
  - `insight_report` — an Insights run (scheduled or manual) started, or ended
    with or without a report (`otto-insights` `run_insights`). Every client gets
    the bare cue. `insight_ready` stays the "a scheduled report is ready" notice;
  - `room` — to the room owner only (`user_id`): someone was admitted or left,
    or the room ended without a REST call (its session exited, the host was gone
    past the grace period, it expired, or it was ended from the room window);
  - `room_recap` — to the recap owner only: capture started, paused or stopped,
    or a draft summary finished or failed.
- `signin` is also sent by the daemon to the sign-in's owner, id-less, at every
  step of a run: it starts, waits for the person (`waiting_2fa`, `needs_you`),
  ends, is renewed or expires. It carries no state: the page asks `GET /signins`.
- `remote_work` is sent only by the daemon, id-less and to every client: another
  Mac asks to run work here or to control this one, or was answered; control was
  turned on, stopped or allowed, or a session started or ended; a computer or a
  command changed, or a run changed state. It carries nothing else: the pages ask `/remote-work/*`,
  which answers root only. A run's output has no event: `GET
  /remote-work/runs/{id}/output?wait=` waits for it.
- `media_job`, `media_clip` and `product_story` are also sent by the daemon
  itself when it writes one without a request (a 3D or sound job ends, a sound
  job or a production saves a clip, a chat message or a watched change is
  stored; a production's own progress sends no cue): `op: "updated"`, the object's
  workspace and id, no `origin` (`Event::resource_updated`).
- **Consumers** follow it through `syncResource` / `useResourceSync`
  (`ui/src/lib/resourceSync.ts`): one trailing-debounced refetch per burst,
  only for their workspace (or a workspace-less cue), nothing while the window
  or kept-alive page is hidden (one read when shown), a refetch after a
  reconnect / lag `resync` and after the window was hidden ≥ 5 min, and a
  deleted open object returns its view to the list with an inline notice.
- **Guards:** `crates/otto-server/tests/live_resources.rs` fails when a
  registered mutating route is neither in `RESOURCE_RULES` nor classified as
  "not a list write" (with its reason), when a rule names no registered route,
  or when the kinds drift from the TS list or this section;
  `ui/unit/resourceSync.test.ts` fails on a kind no UI code subscribes to.
- Resources with their own specific event keep it (`connections_changed`,
  `aws_account_updated`, `k8s_cluster_updated`, `personal_agent_changed`,
  `api_client_changed`, `design_*`, `product_changed`, …).

### Tool result image previews

`turn_item.updated` / runtime snapshots preserve `dynamic_tool.images?` as
`[{ mime: string, data_base64: string }]`, alongside the existing `output?`
text. Omitted or empty `images` means no preview and remains compatible with
older stored turns. Supported MIME types are `image/png`, `image/jpeg`,
`image/gif`, and `image/webp`; base64 has no data URL prefix. Provider adapters
validate base64 and raster signatures before retaining at most four images,
1 MiB decoded per image and 2 MiB decoded total per tool result. Unsupported,
malformed, remote-only, or over-limit images become an omission notice in
`output`; their payload is not copied into the text. Structured MCP metadata
and accompanying text remain visible. The UI displays bounded inline images
only; it never fetches a provider image URL or renders HTML/SVG.


Structured questions use the same `runtime_request.updated` whole-entity upsert
and snapshot/replay lifecycle. `kind: "question"` carries `questions`, optional
`question_title`, and, after resolution, `answers` (shapes in api.md
"Structured runtime questions"). They do not create `approval_request` items.
Several forms can be pending at once. Provider withdrawal, interruption,
terminal turns and daemon restart settle/expire them using the same request
status and response-capability rules as approvals. The full question data
remains available even when its original tool row is folded or omitted.

### Adaptive review progress

Adaptive review scope uses the existing `review_changed` event. It is broadcast when
assessment starts and when the persisted `Review.scope_plan` becomes available;
clients refetch the review. No extra event shape is introduced. A fix-goal launch
returns a Goal Loop id and subsequent progress/cancellation uses the existing Goal
Loop event contract.

## Factory item updates

`/ws/events` delivers `factory_item_updated` to viewers of the item's
workspace who have the Agents View grant (the same rule as
`thread_flow_updated`). It is sent on every change of an item: changes made
through the Factory routes, and changes of the item's flow run, coalesced
over about 0.4 s. When the start queue moves, every waiting item gets one (its
`position` or `queue_reason` changed). A change of the workspace's Factory
settings is a `resource_changed` of kind `factory_settings`.

```json
{ "type": "factory_item_updated", "workspace_id": "<id>", "item_id": "<id>", "rev": 12, "state": "needs_you", "deleted": false }
```

`rev` grows with every change. `state` is the item's state after it, so a
count of items that need the person needs no refetch. `deleted: true` means the item was archived;
drop it. Clients refetch the item (and its list row) on this event, and
refetch everything after a reconnect or a `resync` frame. See the
[Factory REST contract](./api.md#factory).

## Thread Flow updates

`/ws/events` delivers `thread_flow_updated` to viewers of the event's
workspace with the Agents View grant. A client can subscribe to that topic and match `run_id` or
`root_session_id` to its open flow.

```json
{
  "type": "thread_flow_updated",
  "workspace_id": "<id>",
  "run_id": "<id>",
  "root_session_id": "<id>",
  "kind": "task",
  "payload": { "id": "<task-id>", "run_id": "<id>", "status": "in_review" }
}
```

`root_session_id` is omitted when the run has no linked thread. The payload is
the full changed row for `step`, `task`, `question`, `finding`, `agent` and
`check` (a `ThreadFlowCheck`).
The example abbreviates the task row. The `run` payload is a lean header: the
`ThreadFlowRun` without `prompt`, `permissions`, `waits`, `config`, `context_digest`,
`summary_markdown`, `comparison` and `metrics` (status, current step, error,
timestamps, `directions` and `review_scores` stay); when `prompt`, `permissions`, `waits`, `config` or
`context_digest` changed it carries `"_clipped": true`, so clients refetch the snapshot. The
command of a permission request is in no `permissions` event: the snapshot shows it to those who may
read it. An agent's live line (`activity` of an `agent` row) still names the command it runs or ran
("Running …", "Ran …"), for every viewer of the workspace. The `metrics` payload is `FlowRunMetrics`. The `summary`
payload is
`{summary_markdown: string | null, comparison: ComparisonMetric[] | null}`.
The `run` header carries `outcome` (a stopped run's deterministic result, see
api.md "Stopped runs"); a `question` row carries `recommended` and
`auto_answer_at` (the time the lead answers it; `null` waits for the person).
Events are broadcast as soon as the data and audit record commit together. A payload over 64 KiB is clipped and carries `"_clipped": true`:
treat it as a signal to refetch the REST snapshot rather than as the row. Use
the REST snapshot after reconnect or a `resync` frame. See the
[Thread Flows REST contract](./api.md#thread-flows).

**Live line.** `thread_flow_updated` `agent` payloads carry `last_message`,
`last_activity_at`, `quiet_secs` (written at most once per second per agent when
the line changes, plus the 5 s watchdog tick); `workflow_run_updated` `node.activity`
may carry `live` (`LiveLine`, see api.md), persisted at most every 5 s.
