# Rooms

Rooms has two parts: **My computers**, to use another Mac of your own from this
one, and **Rooms with people**, to meet and work in one session.

## My computers: use your other Mac

### Set up

1. On the other Mac: **Rooms → Let my other Macs control this one**. It is off by
   default and only a person at that Mac can turn it on (Touch ID or the
   password). Otto then lists what is missing, each line with its button:

   | Line | Where it is kept |
   |---|---|
   | Other Macs can reach this one | Otto's network listener; one restart of Otto |
   | Show this Mac's screen | Privacy & Security → Screen Recording |
   | Use the mouse and keyboard | Privacy & Security → Accessibility; from macOS 27.3 **System & App Protection Override** |
   | Talk to Macs on the same network | Privacy & Security → Local Network. Over Tailscale it works without this |
   | Stay awake while plugged in (optional) | Not in macOS: Otto's menu bar item, **Keep Awake → Always While on Power** |

   If Otto is not in macOS's list, add it there with **+**.
2. On this Mac: **Add a Mac…**, pick it, compare the six digits on both, and
   approve on the other one with **Control this Mac** ticked. Nothing is ticked
   beforehand, and **Run commands** ([Remote work](./remote-work.md)) is a
   separate right. A Mac that was only allowed to run commands gets **Allow**. One
   that was allowed by an older Otto is paired again first: remove this Mac there
   from the list, and add it again.
3. Away from home both Macs need Tailscale. A Mac added at home opens from
   afar too: Otto keeps all its addresses and uses the one that answers. If it is not
   found by itself, its Tailscale address goes under **Not in the list?**. A computer that is
   in the list already gets a new address with **⋯ → Change address…**.

### Use

- **Open** shows the Mac in a window of its own; **⋯ → Open in this window** shows
  it in the page, with agents beside it in the Side panel. One window at a time
  shows a Mac: opening it here closes its own window, and a window that lost it
  says **Open in another window** with **Show it here**. The buttons next to
  **Open** lead to the last three screens or apps.
- Every connected display is a tab, left to right as they stand there. **+** adds
  one running app as a tab. When a display is unplugged, the main one is shown
  with a note.
- `⌃⌥←` / `⌃⌥→` and `⌃⌥1`–`⌃⌥9` switch tabs, `⌃⌥F` full screen, `⌃⌥Esc` gives
  the keyboard back to Otto. These four never reach the other Mac.
- **Send…**: Lock Screen, Spotlight, Switch App, Mission Control, Force Quit. It is
  not there when that Mac shows only chosen apps.
- **⋯**: Send all shortcuts (macOS on the Mac you sit at has to allow Otto under
  Accessibility; Otto unticks it and offers **Allow…** when it does not), Sharpness (Automatic, Sharp, Light), Actual size, View
  only, Copy here paste there, Full screen, Details, Disconnect. These choices are
  kept for each computer, on this Mac, except View only.
- Copied text goes both ways while the window is open. Copies that an app marks as
  secret do not.

### What the list says

| Line | What to do |
|---|---|
| On this network, Direct, Relayed | Open it. Relayed goes through a Tailscale server and is a little slower |
| Locked | Open it and type its password. With **Only these apps** there, unlock it on that Mac |
| In use by … | **Open**, then **Take over…** ends their connection |
| Stopped there | Someone pressed Stop. They choose **Allow again** in Rooms on that Mac |
| Control is off there, Not allowed yet | Rooms on that Mac |
| Can't show its screen | Allow Screen Recording there |
| Needs an update | Update Otto on that Mac |
| Not reachable | Wake it; check that it is online and Otto is open. With a new address: **⋯ → Change address…** |
| Another computer answered | Nothing was sent. If you installed Otto again there, remove it and add it again |

### Rules

- One Mac controls another at a time. The person at the controlled Mac always goes
  first and has **Stop**.
- **More options** on the controlled Mac limits others to chosen apps: choose
  **Only these apps**, tick them in the list of installed apps, and **Save**. Nothing
  else is shown then, and nothing at all while that Mac is locked. The same place
  locks it again after a session that unlocked it.
- If something other than Otto changes these settings, control is off until a person
  at that Mac turns it on and allows the other Macs again. Nobody gets in while Otto
  can't read the Keychain there.
- Pictures, keys and copied text go straight between the two apps, encrypted. They
  are not in a log, the audit or a web page.
- macOS 14 or later and the Otto app on both Macs. The controlled one also needs a
  built-in video encoder; Otto says so there when it has none. A browser or a paired phone shows
  the list and cannot open a Mac.

## Rooms with people

A room lets its owner invite up to three people, with or without one running
local agent or shell session to share. Guests use room credentials; they do not sign in
to the host's Otto account. The host approves entry and remains in charge of
terminal input, presenting permissions and moderation.

## Start and join

1. Choose **Rooms → Start a room**, or open a running local session and choose
   **Start room** from its More menu to share that session.
   Your display name is filled in. A shared terminal includes its available
   history; anyone granted control can execute commands with that session's
   permissions.
2. Choose **Start room**. The room opens in its own native window (in a browser,
   in its own tab); your workspace and sidebar stay where they are. **Open room**
   on the Rooms page focuses that window again. A view-only invitation is already
   copied, with one line saying who can open it: only this Mac, your network, your
   Tailscale network, or anyone with the link. When this Mac is on a local network
   and in Tailscale, **Who is it for?** offers **People on this network** and
   **People in my Tailscale**. Changing it copies the new link; it is still the same
   invitation. **Copy again** copies it once more (**Copy invitation** when copying
   failed). If the invitation could not be made,
   the room is open all the same: choose **Invite someone…** in it.
3. Send the invitation. For another person, or for one who may control the
   terminal, choose **Invite someone…** in the room, set **Maximum access** to
   **View only** or **May be granted control**, then **Create invitation** and
   **Copy invitation**. A room without a session has no terminal, so it does not
   ask for the access. Each invitation is single-use and expires after ten minutes.
4. In another Otto, open **Rooms → Join room…**, paste the invitation and review
   its destination. Enter a display name and wait for the host to admit you.
5. The host can admit, decline or remove a participant. With a session, the host
   also sets each participant's **Access**. An editor requests control; the host
   grants the exclusive driver seat. Viewers cannot type. The host can take control
   back at any time, including by typing in the original session pane.
6. **End room…** in the room's ⋯ menu disconnects participants and ends sharing.
   A shared session and its agent continue running.

The Rooms lobby keeps itself current on every window and device you are signed
in to: a room started or ended elsewhere, one that ended by itself, and the
number of people in it. Only the room's owner is told.

**A room without a session** has people, chat, voice, shared screens, annotations
and recaps, and no terminal. You can have several at once. A session cannot be
added later: start a room from that session instead.

**A room with a session** shares one already-running local process. Connection
terminals, remote SSH/database sessions and resource-bound agents are ineligible. A
process exit or replacement ends sharing instead of silently attaching guests to a
new process. Rooms last at most eight hours and are not restored after daemon restart.

## Chat and voice

Chat is separate from terminal input and never becomes an agent prompt. Messages
are attributed by the server. A room retains up to 200 messages, with a maximum
of 4096 UTF-8 bytes per message. Chat history disappears when the room ends.

Voice requires an explicit **Join audio** gesture and microphone permission.
The host coordinates room audio; guests join after the host. Microphone mute,
room moderation and leaving audio are separate from terminal access. The host
mixes audio for each guest without sending that guest their own microphone.

## Presenting and highlighting

The host can grant presenting permission to multiple participants. Each person
can share one source at a time, selected through the platform's capture picker.
The available screen, window, application or tab choices depend on the browser
and macOS capture implementation. A particular IDE window can be shared when
that picker offers it. Otto does not silently select a capture source.

A guest asks with **Request to present**. Every shared screen is a tab, after
**Session** when the room has one, and fills the room below the tabs. A new
screen opens by itself while you only watch the session, or when the room has
none. It never covers a terminal you type in or a screen you chose: its tab gets
a dot. When the screen you watch ends, the newest other shared screen opens, or
the session. Your own screen opens by itself only in a room without a session
where nobody else shares.

**Side by side**, at the end of the tabs, shows two screens at once, one above the
other when the space is taller than wide. It is there while a shared screen is open
and at least two are shared, not on the **Session** tab. It shows the two you looked
at last. A place that is still free goes to a screen you have not opened yet, but a
new screen never replaces one on view. When one of the two ends, the other stays.
The choice is remembered for later rooms in the same app or browser; a guest has a
separate one for each host address.

The terminal stays running under a screen and keeps its size. What you open does
not change what anyone else sees.

The open screen gets the full picture, and two side by side share its bandwidth.
The other screens arrive as small, slow pictures, so that a tab shows something at
once; a phone receives only what is on view, and a hidden window nothing. The host
still receives what it forwards.

A participant can ask the presenter for annotation permission. Approved people
can point, draw a pen stroke or mark a rectangle over the shared image. The
presenter approves access to their source; the host can revoke or block it.
Marks are tied to the source and its permission generation, expire quickly,
and can be cleared. They are overlays in Otto, not edits to the presented IDE
or drawings on the sharer's desktop. A mark does not follow a line of code when
that line scrolls away.

## Connecting different computers

The daemon remains loopback-only by default. Starting a room does not enable a
network listener, create a tunnel, or publish the host's machine. Remote guests
need an address where they reach the host's Otto UI, HTTP routes and
WebSocket routes. An invitation points at:

1. **Address for invitations** from Connection settings, when one is saved (an
   address of this computer itself, such as `localhost`, counts as empty);
2. otherwise, while the network listener runs, this Mac's address on the local
   network or its Tailscale address. With both, the local network comes first, and
   **Who is it for?** in the start sheet and in **Invite someone…** changes it. Otto
   remembers the last choice on this computer for the next room;
3. otherwise this Mac only.

People on the same network who are not in your Tailscale can open only the local
network link. People elsewhere who are in your Tailscale can open only the
Tailscale one. The invitation says which kind it is. For **Only this Mac can open this link**,
a root administrator also gets **Make it reachable…**, which leads to the network
listener in Settings → Daemon. Turning it on asks first and restarts Otto, which
ends open rooms.

**Check connection** in **Rooms → Connection settings…** (root administrator)
tells who can open your invitations and whether voice and screens will work, and
if not, the one thing to change. A relay server saved without its secret is not
used, and the check says so. It uses the saved settings, so save changes
first. It tries the servers from the window you are in: it proves that they answer
this Mac, not that a guest's network allows them.

**The network listener's certificate.** The listener (Settings → Daemon →
Network listener) serves `https://<this Mac's address>:<port>` with a self-signed
certificate. Invitations that point at it carry the listener certificate's
SHA-256 as a last fragment segment (`#/room/<id>/<code>/<sha256>`). The joining
Otto app pins exactly that certificate for exactly that host:port in its room
window, so the room opens in-app with no certificate prompt; every other site
keeps normal validation. A browser ignores the pin and shows its usual
certificate warning once. An invitation from an older Otto (a LAN address with
no pin) opens in the default browser instead of a blank native window.

A root administrator opens **Rooms → Connection settings…** to set the **Address
for invitations** and, under **Advanced**, the STUN and TURN servers. Leave the
address empty to use this Mac's own addresses; fill it in only for a public HTTPS address you
gave Otto yourself. These settings describe existing network
infrastructure; they do not provision a certificate, reverse proxy or relay.
The TURN shared secret is saved in the host Keychain and is never returned by
the settings API. Admitted participants receive short-lived relay credentials.
**Send voice and screens only through the relay server** needs a TURN server.
Both dialogs, this one and the recaps' **Local engines…**, take settings saved in
another window (`resource_changed`, kind `room_settings`). With unsaved edits
they keep your text and offer **Show saved version**.

WebRTC voice and video also need network connectivity between participants.
STUN helps discover a reachable address; TURN relays media when direct paths
are unavailable. Use infrastructure operated for this purpose. Chat and the
terminal can still work when media connectivity fails. Room credentials do not
grant ordinary API access, and invitations carry their secret in the URL
fragment, which the guest page immediately removes from visible history.

Same-computer rooms still use WebRTC for voice and screens. An empty ICE
configuration may fail to gather usable addresses even on the same computer,
depending on the browser and its permissions. Configure an appropriate STUN or
TURN service under **Advanced** if media cannot connect; Otto does not
silently add a third-party service. A working room page or chat connection does
not establish that the media connection is ready.

Native guest windows are ephemeral and isolated from the local app's native
capabilities. They are confined to the invited origin and room. Credentials live
only in window memory, so reloading or closing the window may require a new
invitation. Disconnecting withdraws control and capture grants immediately;
reconnecting does not restart the microphone or screen automatically.

In a browser, **Open room** (and starting a room) opens the room in its own tab,
so the original tab stays free for other sessions. The credential crosses a
same-origin `postMessage` to the tab it opened — never a URL or storage. With
pop-ups blocked the room opens in place as before.

Inside a room with a session, everyone has the session's **Terminal | Chat** switch (the Chat
view reads the agent's transcript with the room capability), and the terminal
⋯ menu (find, font size, copy on select, redraw; ⌘F / ⌘± / ⌘0). The member who
controls the terminal can also message the agent from Chat, paste images into
the terminal (stored on the host, path typed in), and paste large text.

Hosted desktop rooms use a separate authenticated window loading only the room
UI. Navigating the main sidebar does not remount that window, disconnect audio,
or stop screen sharing. Closing its view disconnects the host and pauses capture;
it does not end the underlying session. Reopen it from the originating window's
Rooms lobby. **End room** remains the explicit action that removes guest access.
Host room credentials cross native IPC in memory, never a URL, local storage or
the saved window registry. Closing the room window releases its native context;
the source window retains the capability for reopening while it stays alive.

## Performance and current limits

The media topology uses the host as the WebRTC coordinator. Screens are forwarded
as received video tracks, without canvas recapture in the production client.
The screens on view get the bandwidth; the other tabs get small pictures. These are
the upper limits, and the browser sends less when the connection or the computer
cannot keep up:

| Connection to the host | One screen | Each of two side by side |
| --- | --- | --- |
| Direct | 2560×1440, 60 frames per second, 12 Mbit/s | 1920×1080, 60 frames per second, 6 Mbit/s |
| Direct, three guests who each have a screen open | 1920×1080, 60 frames per second, 8 Mbit/s | 1280×720, 60 frames per second, 4 Mbit/s |
| Through a relay server, or not known yet | 1920×1080, 15 frames per second, 2 Mbit/s | 1280×720, 15 frames per second, 1 Mbit/s |

When the connection is short, a direct one keeps the motion and a relayed one the
sharpness. Every other tab gets 320×180 at 2 frames per second and 100 kbit/s, and
nothing on a phone. All direct guests together stay within 25 Mbit/s, all relayed
ones within 8 Mbit/s.

The synthetic native probe establishes track forwarding in WKWebView with four
simulated participants. It does **not** establish production performance across
four Macs, real screen capture, microphone quality or TURN. In particular,
WKWebView accepted requested preview frame-rate limits but did not reliably
honor them in outbound statistics. Those limits are best effort; the specified
CPU, memory, frame-rate and latency goals require further hardware validation.

One source per presenter is the initial limit. Multiple simultaneous sources
from the same presenter are not included. A guest never gets the mouse or
keyboard of the host's Mac, nor its clipboard or files: terminal control applies
only to the shared session, and *My computers* only to your own Macs.

## Troubleshooting

- **Invitation expired or already used:** ask the host for a fresh invitation.
- **Room full:** four admitted people includes the host; the host can remove a
  participant to make room.
- **Cannot type:** view-only access cannot receive control. Editors must be the
  current driver. Reconnects and permission changes invalidate old input.
- **A guest's link does not open:** check who it was made for. Under **Who is it
  for?**, **People on this network** is for the same Wi-Fi or office network, and
  **People in my Tailscale** for people in your Tailscale network.
- **"Only this Mac can open this link":** as root administrator, choose **Make it
  reachable…**, turn on the network listener, then start the room again. Anyone else
  asks the administrator of this Otto.
- **Chat works but media does not:** open **Connection settings…** on the Rooms page
  and choose **Check connection**. Also check the screen recording and microphone
  permissions. Joining audio requires a deliberate click to resume the browser audio
  context.
- **Sharing stops after a connection loss:** this is deliberate. Rejoin media
  and request the relevant permission again after reconnecting.
- **Room closed after host disconnect:** membership has a thirty-second grace
  period; expiry ends the room while leaving the session alive. A member whose
  socket falls behind the room's 128-notice queue is NOT disconnected: it gets a
  fresh room snapshot and carries on (only the room going away closes it).

The authoritative wire protocol is [Session rooms](../contracts/rooms.md).
Ordinary terminal input also follows the room authority rules documented in
[WebSockets](../contracts/ws.md).

## Session recap and full transcript

A recap combines timestamped speech, room chat, terminal output, source changes,
shared-screen samples and annotations. It produces a saved activity timeline
and an attributed Codex draft with an overview, decisions, action items and open
questions. The full accepted transcript is retained independently of the summary.

The host prepares a recap, then every connected admitted participant opts in.
Capture starts only after the host selects Start. A new participant, consent
withdrawal or disconnection pauses capture and invalidates pending media work.
Resuming requires fresh consent and a host action. Joining voice or presenting
alone does not enable recap capture. A visible room banner shows its state.
Only content already shared into this room is eligible for capture.

Finish stops new capture and shows the remaining recognition jobs while already
accepted speech finishes, for up to three minutes. Ending the room waits for
that finalization. Consent withdrawal still cancels pending work immediately;
timeout or interrupted processing is shown as a coverage gap.

Recognition runs on the host. Install [whisper.cpp](https://github.com/ggml-org/whisper.cpp)
and download a **multilingual** GGML model using its documented model-download
instructions. In recap settings, select absolute paths to `whisper-cli` and the
model, choose Auto, English or Hebrew, and use 1–4 recognition threads. English
only `.en` models are unsuitable for Hebrew. Otto does not bundle a large speech
model, install it silently, or fall back to a cloud transcription API. A missing
recognizer is shown before capture; the host can explicitly continue without
speech, and the archive records that coverage gap.

The host records separate shared microphone streams, so speaker attribution
comes from room membership, not voice identification. Muted microphones are
excluded. Audio chunks are recognized locally and temporary audio inputs are
removed afterward. Speech recognition can mishear names, code and mixed-language
conversation. Review the transcript and generated commitments before relying on
them. Apple SpeechAnalyzer is not the sole engine because its language and OS
coverage do not cover this feature's requirements.

Shared screens are sampled at most once every 15 seconds per available source,
with unchanged frames skipped. macOS Vision extracts visible text locally; saved
images preserve visual context. This is sampled coverage, **not continuous video
recording**. Hidden/unavailable streams and queue overload produce coverage gaps.
Which tab each person has open stays personal; recap capture does not switch it.
The small pictures of the other tabs are sampled too.

Select Generate summary to send captured evidence and representative shared
images to Codex through your existing ChatGPT sign-in. This uses subscription
allowances and needs no API key. Run `codex login` if setup reports no subscription
sign-in. The summary process disables action-taking tools and cannot operate the
shared terminal. Summaries remain drafts, and generation errors leave the full
transcript available. Long inputs are processed in chunks; requests exceeding the
bounded summary-input limit fail explicitly instead of summarizing only the end.
Local speech recognition and screen OCR do not send media to a transcription API.

Archives are local to the host under Otto's data directory, `room-recaps/`, and
remain after the room ends. Owner-only APIs provide paginated browsing and export.
The archive list shows a recap started or finished elsewhere without a refresh.
No automatic archive deletion is performed. Capture stops at the per-archive
512 MiB quota. Participants do not receive access to host archives merely by
joining a room. Export/copy is a deliberate host action.

Synthetic local speech, screen-text and Codex tests are documented in
[recap validation](../testing/room-recap.md). Actual multi-person microphone
transcription quality and capture-plus-recognition performance remain acceptance
checks on the target hardware.

## Games

The Rooms toolbar also opens [Room games](./room-games.md): a standalone 3D
battle-royale shooter and an eight-racer kart game, against room guests and
computer players. These do not require
a coding session and use separate game-only guest capabilities.
Both relays share one set of capability primitives
(`crates/otto-rooms/src/capability.rs`): token issue, a constant-time
digest compare, the `Sec-WebSocket-Protocol` token parser (which also requires a
43-character token) and the per-member token bucket. In the browser, both
clients wrap one `RelaySocket` (`ui/src/lib/relaySocket.ts`).

## Where the code lives

**My computers.** The UI is `ui/src/modules/rooms/computers/` (`model.ts` holds the
words and rules, `computers.svelte.ts` one open computer) over
`ui/src/lib/nativeScreen.ts`; the native view, capture and input are in
`apps/desktop/src-tauri/src/screen/` and `native/screen_*.m`, the link between the
two Macs in `crates/otto-screen-link`, pairing and permission in
`crates/otto-remote-work`. Contracts: `docs/contracts/api.md` → *Remote work* and
`docs/contracts/desktop.md`.

**Rooms with people.** The UI is `ui/src/modules/rooms/` (`RoomScreens.svelte` and
`room-tabs.ts` for the tabs, `room-reach.ts` for who can open an invitation and
what the check says). The room domain is the `otto-rooms` crate: the registries and room actions
(`registry.rs`, `actions.rs`, `presentation.rs`, `annotations.rs`), the
capability primitives, the session-authority sync and per-room maintenance
worker (`authority.rs`), ICE settings and TURN credentials (`ice.rs`), the
owner lifecycle (`lifecycle.rs`), recap capture, archive, media checks and
engines (`recap/`, `recap_engines/`) and the game relay (`games/`). It reaches
the daemon only through the `RoomsCtx` trait (settings, secrets, audit, the
session manager's room authority, the data dir), which otto-server implements
in `crates/otto-server/src/rooms/ctx.rs`. otto-server keeps the HTTP handlers,
the WebSocket upgrades and the socket run loops (`rooms/`, `game_rooms/`).
