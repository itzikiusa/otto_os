# Channels — Slack & Telegram bridges (+ Broadcast)

> **Summary.** A *channel* bridges a Slack or Telegram conversation to an Otto
> agent session. Inbound messages (and, for Slack, file attachments) are relayed
> into a live agent's terminal; the agent's working trail and final reply (and
> any files it produces) are relayed back to the same chat/thread. One agent per
> conversation thread, reused across follow-ups, auto-reclaimed when idle. The
> Slack side runs over **Socket Mode** (an outbound WebSocket — no public
> webhook URL, no inbound ports); the Telegram side runs over **long-poll
> `getUpdates`**. Bot/app tokens live in the **macOS Keychain**; the SQLite state
> DB stores only opaque key references plus presence flags. This page is the
> end-user + operator guide, including a **copy-pasteable Slack app manifest** and
> the full Telegram BotFather flow. **Broadcast** (a separate, AI-free feature)
> is documented in §6.

---

## 1. Overview

A channel integration is **per-workspace** and **per-channel** — each Otto
workspace can have at most one Slack integration and one Telegram integration.
You configure them in **Settings → Slack, Telegram & webhooks** (`ui/src/modules/settings/Channels.svelte`).

The runtime is the `otto-channels` crate. A long-lived supervisor
(`ChannelManager`, `crates/otto-channels/src/manager.rs`) scans every enabled
integration, resolves its token(s) from the Keychain, and spawns one listener
task per integration:

- **Slack** → `crates/otto-channels/src/slack.rs::run` — opens a Socket Mode
  WebSocket and forwards `message` / `app_mention` events. A zombie-socket
  watchdog force-reconnects when no frame (Slack's own pings included) arrives
  for 75 s, plus a client probe ping every 30 s — a silently-dead TCP
  connection (laptop sleep, Wi-Fi change, NAT timeout) is detected within
  about a minute and Slack redelivers anything queued, instead of messages
  sitting invisible until the connection happens to die on its own. Events are
  handled on spawned tasks, so a slow one (attachment download, session spawn)
  never delays reading/acking the next frame. Events with nothing to forward
  (bot posts and Otto's own feed edits, deletions, joins, unfurl rewrites,
  non-message events) are acked and deduped **before** admission, so they never
  take a conversation slot or make a person's next message "busy".
- **Telegram** → `crates/otto-channels/src/telegram.rs::run` — long-polls
  `getUpdates` and forwards text messages.

Every listener reports its live state to an in-memory health registry
(`crates/otto-channels/src/health.rs`): connecting, connected, reconnecting
(with the reason), failing (the platform rejected the token or config), waiting
for a token, conflict (another workspace already listens with the token), or busy
(connected, but Otto's inbound queue is full — Slack keeps redelivering the
unacknowledged messages until there is room; it clears on the next message taken in).
**Settings → Slack, Telegram & webhooks** polls it (`GET /workspaces/{id}/integrations/status`)
and shows a badge on each enabled Slack/Telegram card — so a bot that is
silently reconnecting, or whose `xapp-` token was revoked, is visible without
reading the daemon log. The Socket Mode dial is bounded (20 s) and every
failure retries with 3 s → 60 s backoff; a rejected app token goes straight to
the 60 s ceiling. Channels and Slack sign-ins saved in another window show on the
open page at once; an edit form keeps what you typed and says when the saved
version changed.

Both feed a shared `Bridge` (`crates/otto-channels/src/bridge.rs`), which maps
the conversation to an agent session and pastes the message into its PTY. A
`Mirror` (`crates/otto-channels/src/mirror.rs`) tails the agent's transcript and
streams a rolling "🧠 working…" feed back, then posts the final reply.

```
Slack thread  ─Socket Mode WSS─┐
                               ├─▶ Bridge ──▶ SessionManager ──▶ agent PTY (claude/codex/…)
Telegram chat ─getUpdates poll─┘                │
                                                ▼
   chat  ◀────────── Mirror (tails transcript) ─┘
        "🧠 working…" feed (edited in place) → "🧠 done — N steps"
        + final reply (inline, or head + investigation.md when long)
        + any ⟦otto-file⟧ attachments the agent asked to upload
```

The supervisor re-scans every **15 s**. Because the generation signature
includes each integration's `updated_at` timestamp, **saving a token/config edit
in the UI takes effect live** — the affected listener is cancelled and respawned
without restarting `ottod`.

### Where it lives

| Concern | Location |
|---|---|
| Crate root / module list | `crates/otto-channels/src/lib.rs` |
| Supervisor (spawn/rescan/respawn) | `crates/otto-channels/src/manager.rs` (`ChannelManager`, `RESCAN_INTERVAL = 15s`) |
| Transport abstraction | `crates/otto-channels/src/adapter.rs` (`Adapter` trait, `Inbound`) |
| Slack adapter + Socket Mode listener | `crates/otto-channels/src/slack.rs` |
| Telegram adapter + long-poll listener | `crates/otto-channels/src/telegram.rs` |
| Inbound routing → session | `crates/otto-channels/src/bridge.rs` (`Bridge`, quick-commands) |
| Outbound feed / reply / files | `crates/otto-channels/src/mirror.rs` (`Mirror`) |
| Transcript tailer | `crates/otto-channels/src/transcript.rs` |
| Self-improvement → channel notifier | `crates/otto-channels/src/improve_notify.rs` |
| Loom bulk seed | `crates/otto-channels/src/seed.rs` |
| HTTP routes | `crates/otto-channels/src/http.rs` |
| Settings UI | `ui/src/modules/settings/Channels.svelte` |
| Broadcast endpoint | `crates/otto-server/src/modules.rs::workspace_broadcast` |
| Broadcast UI | `ui/src/lib/components/BroadcastModal.svelte` |
| Domain / request types | `crates/otto-core/src/domain.rs::Integration`, `crates/otto-core/src/api.rs::{UpsertIntegrationReq,BroadcastReq,BroadcastResp}` |
| Contract (REST) | `docs/contracts/api.md` — *Channel integrations* + *Orchestrator & broadcast* |

### Per-integration settings (the `Integration` record)

These map 1:1 to the **Settings → Slack, Telegram & webhooks** edit form and to
`UpsertIntegrationReq`:

| Field | Meaning |
|---|---|
| `enabled` | Listener runs only when this is on. |
| `bot_token` *(write-only)* | Slack `xoxb-…` / Telegram `123456:ABC…`. Stored in Keychain; never returned. |
| `app_token` *(write-only, Slack only)* | Slack Socket Mode `xapp-…` token. Stored in Keychain; never returned. |
| `channel_id` | **Default chat ID** — the chat the `/test` button and notifications post to (Slack `C…` channel id; Telegram numeric chat id). Not required for relaying inside a live thread. |
| `allowed_users` | Comma-separated **channel-native** user IDs allowed to drive the bot. Blank = **nobody**, unless the explicit "Open to everyone" opt-in (`open_to_all`) is set. (Slack `U…` ids; Telegram numeric user ids.) |
| `agent_reply` | `false` (default) → **Otto relays** the agent's final reply for you. `true` → the agent marks the exact text to send; the agent never posts on its own (Otto still does the posting). See §5. |
| `reply_instructions` | Free-text guidance injected into the trusted-context block (e.g. tone/format). Only surfaced in the UI when `agent_reply` is on. |
| `preferred_cli` | Agent CLI for this channel's sessions (`claude`, `codex`, `shell`, …). Blank → workspace default → global default → `claude`. |
| `has_bot_token` / `has_app_token` | Read-only presence flags (the only token info ever returned to the UI). |

---

## 2. The relay, in detail (read this before configuring)

What actually crosses the bridge — derived directly from `bridge.rs` and
`mirror.rs`:

1. **Inbound message arrives** (Slack `message`/`app_mention`, or a Telegram text
   message). A leading bot `<@U…>` mention is stripped on Slack, and the text is
   decoded from Slack's wire format **once, in the listener**
   (`slack.rs::decode_slack_text`): `&amp;`/`&lt;`/`&gt;` become `&`/`<`/`>`,
   `<@U1|dana>` → `@dana`, `<#C1|ops>` → `#ops`, `<!here>` → `@here`, a link
   `<url|label>` → `label (url)` (an auto-link → the url). Everything downstream —
   the agent, quick commands, workflow triggers — reads that plain text and
   decodes nothing again, so `Name: R&D`, `x < 5` or `Vec<String>` arrive as typed.
2. **Allowed-users gate.** If `allowed_users` is set and the sender's id isn't in
   it, the message is silently dropped. Ids are trimmed and compared
   case-insensitively; a message with no sender id never passes a non-blank list.
   On Slack the gate runs **before** attachments are downloaded. The sender gets no
   reply, but every drop is recorded — at the bridge, at Slack's pre-download gate,
   on the busy path, and for a Telegram file with no caption: the sender is listed
   under **Turned away** on the card (with an **Allow** button), and a workflow
   trigger the message was aimed at reads *Last attempt rejected* (see
   [workflows](./workflows.md)). A blank list
   admits **nobody** (fail closed) — unless the integration is explicitly opened
   to everyone (`open_to_all`, a confirmed opt-in in the editor; integrations
   that predate the flag with a blank list were migrated to it). An open
   integration lets anyone who can message the bot run an agent on your Mac:
   the Channels page flags it **Open to everyone** and the daemon logs a
   `channel OPEN TO EVERYONE` warning on every listener start.
3. **Quick commands.** A message that starts with `/` may be a quick command
   (`/help`, `/sessions`, `/who`, `/stop`, `/new`, `/restart`) and is handled
   locally without touching an agent — see §5.
4. **Session resolution.** The bridge keys on `(workspace_id, chat, thread)`. If a
   live, non-archived session exists for that key it is **reused**; otherwise a
   new agent session is spawned (`SessionKind::Agent`) with the chosen
   `preferred_cli`, titled from the first line of the opening message, tagged
   `meta.source = "channel"`.
5. **Trusted-context wrapping.** The user's text is wrapped in an
   `⟦otto relay⟧ … ⟦/otto relay⟧` block that tells the agent where the message
   came from and how replies are handled. This block is *trusted context added by
   Otto* — the agent is told it is not user input. The agent is explicitly
   instructed **not** to read `.env`, run commands to post, or use any token to
   reply itself; Otto does all the posting.
6. **PTY submit.** The wrapped text is bracket-pasted into the agent's terminal
   and submitted with Enter. Otto waits for the TUI to settle, then confirms the
   prompt was dispatched (re-sending Enter once if it wasn't).
7. **Working feed.** The `Mirror` tails the agent transcript and posts a rolling
   message that it **edits in place** as tool calls happen (throttled to one edit
   per 2.5 s; trimmed to stay under the channel's message limit). Telegram
   additionally shows a "typing…" indicator every 4 s.
   - **Liveness header.** The header rotates through "still working" phrases
     (`🧠 Analyzing…` → `🧠 Summarizing findings…` → …) on a ~3.5 s timer, so the
     user sees the agent is alive even during a long think with no tool calls
     (Slack has no typing indicator — this is its only progress signal).
   - **Home dir hidden.** File paths and shell commands shown in the feed have the
     user's home directory abbreviated to `~` (`/Users/alice/.foo` → `~/.foo`), so
     the trail never leaks the username (`transcript.rs::abbreviate_home`).
   - **Terminal previews.** A shell (`Bash`) call renders the command as a
     formatted code block under a `💻 terminal` label — a readable preview of the
     call (a ``` fenced block on Slack; indented lines on Telegram, whose
     in-place edits carry no parse mode), capped to ~8 lines / 500 chars.
   - **Secrets redacted.** Commands and step summaries are scrubbed before they
     are posted (`secrets_redact.rs`): sensitive `KEY=value` assignments,
     `--password`/`--token` values, `Authorization`/`Bearer`/`Basic` header
     values, mysql `-p<pw>`, `-u user:pass`, URL userinfo, PEM blocks, JWTs,
     AWS keys and e-mails become `[redacted]`. The final reply gets the same
     pass except that e-mail addresses are kept.
8. **Final reply.** On the agent's final message the feed is frozen to
   `🧠 done — N steps` (the liveness rotation stops), and the reply is posted:
   - **Short reply** → posted inline (with channel-native formatting:
     Slack `mrkdwn`, Telegram legacy `Markdown`).
   - **Long reply** (> ~1800 chars) → a short head is posted and the full text is
     attached as `investigation.md`. A rate-limited upload is retried; an upload
     refused for good (Slack `missing_scope`, a group that restricts media, a
     timeout) still posts the head, ending "⚠️ the full reply could not be
     attached (…); open the session in Otto for the rest."
   - **Explicit file attachments** the agent wrote on disk are uploaded if it
     wraps the absolute path in `⟦otto-file⟧/abs/path⟦/otto-file⟧`. A
     rate-limited upload is retried once after the channel's `retry after`
     hint (up to 60 s); a failed one posts "⚠️ Otto could not attach `file`:
     cause" in the thread. Slack's byte upload has a 120 s budget (20 MiB cap).
9. **Self-improvement on the interaction.** When self-improvement is enabled for
   the workspace (`self_improvement.enabled`, and the daemon-level
   `OTTO_SELF_IMPROVE` gate is on), Otto runs a single-interaction improvement
   pass on the just-finished conversation and, if it changed anything, posts a
   one-line summary back **in the same thread** (e.g.
   `🛠️ Self-improvement: updated skill \`frb-grant-failure\``). The pass is
   deduped per turn and stays silent on a no-op. Implemented as an injected
   `InteractionImprover` hook (`otto-server::improve_channels`) so otto-channels
   needs no dependency on the improvement engine. This is distinct from the
   opt-in `channels.notify_self_improvement` notifier, which mirrors *all*
   self-improvement events to the workspace's default chat. See
   `./self-improvement.md`.

**File attachments inbound:** **Slack** downloads every attached file (via
`url_private`, authenticated with the bot token) to a local temp path and tells
the agent where to read it. **Telegram inbound is text-only** — Telegram
documents/photos are *not* downloaded by the listener (only `message.text` is
forwarded). Outbound file uploads work on both channels.

---

## 3. Slack setup

Otto's Slack bridge uses **Socket Mode**. That means:

- **No public URL / no inbound port.** Otto opens an *outbound* WebSocket to
  Slack (`wss://…` obtained from `apps.connections.open`) and receives events
  over it. This is exactly why the daemon can stay **loopback-only** and still
  receive Slack messages.
- **Two tokens are required:**
  - a **Bot User OAuth Token** — `xoxb-…` — used for every Web API call
    (`chat.postMessage`, `chat.update`, file uploads, file downloads);
  - an **App-Level Token** — `xapp-…` — used *only* to open the Socket Mode
    connection (`apps.connections.open`). It carries the `connections:write`
    scope. If this token is missing, the Slack listener **does not start**
    (`manager.rs` logs *"app token missing (needed for Socket Mode), skipping"*).

### 3.1 Create the app from the manifest

1. Go to **https://api.slack.com/apps** → **Create New App** →
   **From an app manifest**.
2. Pick the workspace to install into → **Next**.
3. Paste the manifest below (YAML), review, **Create**.

The manifest enables Socket Mode, subscribes to exactly the events the listener
consumes (`message.channels`, `message.groups`, `message.im`, `message.mpim`,
`app_mention`), and requests exactly the bot scopes the code uses. Scopes not
strictly required by current code are commented inline and marked
`# OPTIONAL`.

```yaml
# Otto — Slack channel bridge.
# Paste at: api.slack.com/apps → Create New App → From an app manifest (YAML).
display_information:
  name: Otto
  description: Bridges a Slack thread to an Otto coding-agent session.
  background_color: "#1f2430"

features:
  bot_user:
    display_name: Otto
    # always_online keeps the bot showing as active while the Socket Mode
    # connection is held open. Cosmetic; safe to leave true.
    always_online: true

oauth_config:
  scopes:
    bot:
      # ---- REQUIRED by the code ----
      # chat.postMessage / chat.update — post the working feed + final reply,
      # and edit the rolling feed message in place (mirror.rs, slack.rs).
      - chat:write
      # Read message events in PUBLIC channels the bot is a member of
      # (handle_event consumes `message` events).
      - channels:history
      # Same, for PRIVATE channels the bot is in.
      - groups:history
      # Same, for 1:1 DMs with the bot.
      - im:history
      # Same, for group DMs (multi-person IMs).
      - mpim:history
      # files.getUploadURLExternal + files.completeUploadExternal — upload the
      # agent's files / investigation.md (slack.rs upload flow). Also used to
      # read `url_private` of inbound attachments (download with the bot token).
      - files:read
      - files:write

      # ---- OPTIONAL (recommended, not strictly required by current code) ----
      # Lets users @-mention the bot to start a thread; pairs with the
      # `app_mention` event below. The code DOES handle app_mention, so if you
      # subscribe to that event (as this manifest does) keep this scope.
      - app_mentions:read
      # Names in Settings → Slack: the allowed-users list shows "Dana Levi
      # @dana" next to each U… id, "Add person…" / "Choose channel…" pickers,
      # and #channel names (GET …/integrations/slack/directory). Without
      # them everything still works — the card just shows bare ids.
      - users:read
      - channels:read
      - groups:read

settings:
  event_subscriptions:
    bot_events:
      # The listener forwards these two event types (slack.rs::handle_event):
      # everything else is acked and ignored.
      - app_mention          # @Otto … (start/continue a thread by mention)
      - message.channels     # messages in public channels the bot is in
      - message.groups       # messages in private channels the bot is in
      - message.im           # direct messages to the bot
      - message.mpim         # messages in group DMs the bot is in
  interactivity:
    # Not used by Otto (no slash commands / buttons). Leave disabled.
    is_enabled: false
  org_deploy_enabled: false
  # Socket Mode = outbound WebSocket. This is what lets ottod stay loopback-only.
  socket_mode_enabled: true
  token_rotation_enabled: false
```

> **JSON variant.** If you prefer JSON in the manifest editor, the same
> definition is:
>
> ```json
> {
>   "display_information": {
>     "name": "Otto",
>     "description": "Bridges a Slack thread to an Otto coding-agent session.",
>     "background_color": "#1f2430"
>   },
>   "features": {
>     "bot_user": { "display_name": "Otto", "always_online": true }
>   },
>   "oauth_config": {
>     "scopes": {
>       "bot": [
>         "chat:write",
>         "channels:history",
>         "groups:history",
>         "im:history",
>         "mpim:history",
>         "files:read",
>         "files:write",
>         "app_mentions:read"
>       ]
>     }
>   },
>   "settings": {
>     "event_subscriptions": {
>       "bot_events": [
>         "app_mention",
>         "message.channels",
>         "message.groups",
>         "message.im",
>         "message.mpim"
>       ]
>     },
>     "interactivity": { "is_enabled": false },
>     "org_deploy_enabled": false,
>     "socket_mode_enabled": true,
>     "token_rotation_enabled": false
>   }
> }
> ```

### 3.2 Install and collect the two tokens

1. **Install to the workspace.** In the app dashboard: **Install App** →
   **Install to Workspace** → **Allow**.
2. **Copy the Bot User OAuth Token.** **OAuth & Permissions** → *Bot User OAuth
   Token* → starts with **`xoxb-`**. This is the **Bot token**.
3. **Create the App-Level Token.** **Basic Information** → *App-Level Tokens* →
   **Generate Token and Scopes**:
   - Name it e.g. `otto-socket`.
   - Add the scope **`connections:write`**.
   - **Generate** → copy the token — starts with **`xapp-`**. This is the
     **App token**.
   (Creating the app from the manifest with `socket_mode_enabled: true` turns
   Socket Mode on; the `xapp-` token is what actually authorizes the connection.)

### 3.3 Paste the tokens into Otto

In Otto: **Settings → Slack, Telegram & webhooks → Slack → Edit**:

- **Bot token** → paste the `xoxb-…`.
- **App token (Socket Mode)** → paste the `xapp-…`.
- **Default channel ID** *(optional)* → the `C…` id of the channel you'll use the
  `Test` button / notifications against (right-click the channel in Slack → *View
  channel details* → copy the **Channel ID** at the bottom).
- **Allowed users** *(optional)* → a list, one person per row. With the
  `users:read` scope each row shows the member's name and `@handle`, and
  **Add person…** picks from the workspace's members; otherwise paste `U…` ids
  (several at once is fine). **Choose channel…** (with `channels:read`) fills the
  default channel the same way. Names are cached for 5 minutes; **Refresh names**
  reloads them.
  To start workflows from posts made through a Slack user token, list the
  sender's member ID explicitly and grant the receiving bot `users:read`.
  Slack may mark these posts with a bot ID. Otto verifies the member with
  Slack before forwarding a fresh post. Bot accounts and edits cannot start runs.
- **Preferred CLI / Agent reply / Reply instructions** as desired (§5).
- Tick **Enabled** → **Save**.

On save, Otto writes the tokens to the macOS Keychain under the references
`chan-bot-{workspaceId}-slack` (bot) and `chan-app-{workspaceId}-slack` (app) and
returns only `has_bot_token` / `has_app_token` flags — **the tokens are never
sent back to the UI or stored in the DB.** Within ~15 s the supervisor starts the
Socket Mode listener (`"starting Slack Socket Mode listener"` in the daemon log)
and the Slack card's badge turns **Connected** once Slack says `hello`.

### 3.4 Invite the bot and start a thread

A bot only receives `message.*` events from channels it is a **member** of:

- In the target Slack channel, type `/invite @Otto` (or *Add apps* from the
  channel's *Integrations* tab).
- Then either **@-mention** the bot (`@Otto investigate ticket FOO-123`) or just
  post in the channel/thread.

**Thread → session mapping.** The bridge keys on `(workspace, channel, thread)`.
Slack's `thread_ts` (falling back to the message `ts`) becomes the thread key, so
**each Slack thread gets its own agent session** and follow-up replies in that
thread go to the same agent. Start a new top-level message to get a new agent.

### 3.5 Verify

Use **Settings → Slack, Telegram & webhooks → Slack → Test** (requires a *Default channel ID*). It
posts **"Otto is connected ✅"** to that channel via `chat.postMessage`. A failure
surfaces the Slack API error string (e.g. `not_in_channel`, `invalid_auth`).

---

## 4. Telegram setup

Otto's Telegram bridge uses **long-poll `getUpdates`** (no webhook, no inbound
port — the daemon stays loopback-only). Only a single **bot token** is needed.

### 4.1 Create the bot with BotFather

1. In Telegram, open a chat with **[@BotFather](https://t.me/BotFather)**.
2. Send **`/newbot`**.
3. Give it a **display name** (e.g. `Otto`) and a **username** ending in `bot`
   (e.g. `my_otto_bot`).
4. BotFather replies with the **HTTP API token** — looks like
   `123456789:AAH...` . That's the **Bot token**.
5. *(Recommended for group use)* Send **`/setprivacy`** → select your bot →
   **Disable**. With privacy *enabled* (the default), the bot only receives
   messages that @-mention it or reply to it in groups; **disabling** lets it see
   all messages in groups it's added to. In a 1:1 chat the bot always sees your
   messages regardless of this setting.

### 4.2 Find the chat id (for the default chat / `Test`)

The relay itself doesn't need a chat id — it replies wherever a message came
from. You only need a **Default chat ID** to use the `Test` button and to receive
notifications (§7):

- **Easiest:** message your bot once, then open
  `https://api.telegram.org/bot<YOUR_TOKEN>/getUpdates` in a browser and read
  `result[].message.chat.id`. (Private chats are positive numbers; groups are
  negative, e.g. `-100…`.)
- Or add a helper like `@RawDataBot` / `@userinfobot` to the chat to print the id.

### 4.3 Paste the token into Otto

**Settings → Slack, Telegram & webhooks → Telegram → Edit**:

- **Bot token** → paste `123456789:AAH…`.
- **Default chat ID** *(optional)* → e.g. `-100123…` or your private chat id.
- **Allowed users** *(optional)* → comma-separated Telegram **numeric** user ids.
- **Preferred CLI / Agent reply / Reply instructions** as desired (§5).
- Tick **Enabled** → **Save**.

On save the token is stored in the Keychain under `chan-bot-{workspaceId}-telegram`
and only `has_bot_token` is returned. Within ~15 s the supervisor starts the
long-poll listener (`"starting Telegram listener"` in the daemon log).

### 4.4 Use it

Message the bot directly, or add it to a group and message there.
**Thread mapping:** Telegram forum-topic threads (`message_thread_id`) form part
of the session key, so each forum topic maps to its own agent; a chat with no
topics maps the whole chat to one agent.

### 4.5 Verify

**Settings → Slack, Telegram & webhooks → Telegram → Test** (requires *Default chat ID*) posts
**"Otto is connected ✅"** via `sendMessage`. A failure surfaces the Telegram
`description` (e.g. `chat not found`, `Unauthorized`).

---

## 5. Using a channel (lifecycle, reply modes, files, commands)

### Reply modes (`agent_reply`)

Either way, **the agent never posts to the chat itself and never touches tokens**
— Otto's bot does all posting. The flag only changes *what text* gets posted:

- **`agent_reply = false` (default).** Otto relays the agent's **entire final
  message** verbatim. Simplest; good for Telegram and quick Q&A.
- **`agent_reply = true`.** The agent may mark the exact text(s) to send by
  wrapping them in `⟦otto-send⟧ … ⟦/otto-send⟧` (multiple blocks allowed). If it
  marks none, its final message is sent as-is. `reply_instructions` (tone/format
  guidance) is injected into the trusted-context block in this mode.

### File attachments

- **Agent → chat:** the agent writes a file to disk and references it as
  `⟦otto-file⟧/absolute/path⟦/otto-file⟧` in its final message. Otto reads the
  raw bytes and uploads them to the thread (Slack external-upload flow / Telegram
  `sendDocument`). The directive markup is stripped from the posted text. A long
  inline reply is auto-attached as `investigation.md`.
  The path is confined (it is agent output, so prompt-injectable, and the upload
  is the daemon's own egress): after resolving symlinks it must live under the
  session's working directory (unless that is `/` or `$HOME`), `/tmp`, the
  daemon's `$TMPDIR`, or Otto's artifact dirs (`insights`, `snips`,
  `workflow-runs`, `otto-runs`, `canvas` under the data dir). Credential
  locations (`~/.ssh`, `~/.aws`, keychains, Otto's `secrets.json` / `otto.db` /
  `bin` / provider accounts…), `.git` internals, credential-looking names
  (`.env*`, `*.pem`, `*.key`, `id_rsa`…), hard-linked files and files over
  20 MB are refused; the refusal is logged and noted in the thread.
- **Chat → agent (Slack only):** attached files are downloaded to temp paths and
  the agent is told where to read them. (Telegram inbound files are not relayed.)
  When the message starts a workflow run, the run also keeps its own copy —
  see *Workflow runs in a thread* below.

### Workflow runs in a thread

A message that starts a workflow (`Action: Workflow`, `run <name>: …`, or a
channel binding — see [Workflows § Triggers](./workflows.md#5-triggers)) turns
the thread into that run's thread. What the bot posts there:

- **One live status message** (the default). The bot posts one message for
  the run — already while the run waits for a run slot — and **edits it in
  place** as the run moves: a first line with the
  workflow's name, its state, "5 of 9 steps" and the elapsed time, then one
  line per step. Edits come at most every 3 seconds and do not notify. Slack
  edits with `chat.update`, Telegram with `editMessageText`; if the message
  can no longer be edited (deleted, or past the service's edit window) the
  bot posts a new status message and edits that one from then on. A daemon
  restart, a Resume and a retry keep editing the same message.
- **Every step's file is still posted**, each with a one-line caption ("✅
  Checkout PR branch · 14s", "❌ Go gates failed — …"), and the final result
  comes with `final-output.md` (or `summary.md`), as before.
- **New messages only when someone must look**: the run needs a person (on
  Slack the person who started the run is mentioned: "⚠️ @dana *PR Reviewer*
  needs you — *Post comments* is waiting for an approval — … Approve it in
  Otto (Workflows → Runs)."), the run is held (paused, blocked, out of
  budget), and the final result.
- **The earlier style is one setting away.** On the workflow's Start step,
  **Updates in the chat thread → A message and a file per step, as before**
  (`chat_updates: per_step`; a chat binding's spec can set it too) brings
  back a start line, a ▶ / ✅ / ❌ line per step with its file, and the 🔍
  review block.

Replies in the run's thread control it: `status`, `skip` (`skip <step name>`
when several steps run), `abort`, `re-review`, `help`. Approving, answering
a question, pausing and resuming are done in Otto — a reply cannot do them.

**Files with the starting message (Slack).** Files attached to the message
that starts a run are downloaded as for any message, and the run keeps its
own copy of each (at most 10 files and 50 MiB per run) under its context
folder; the run page lists them under **Result → Input → Files sent with the
run**, with Preview and Download. A file Slack did not deliver is listed with
the reason. Telegram messages bring no files.

### Lifecycle & idle auto-archive

- **One agent per `(workspace, chat, thread)`**, reused across follow-ups. The
  bridge keeps an in-memory map as the fast path and, when that misses (a daemon
  restart, a listener generation that never saw the thread), finds the thread's
  newest live session by the `channel` / `chat` / `thread` stamped in its
  `meta` — so a thread keeps its agent for as long as that agent is alive.
- A new message on a thread whose session has **exited, been archived or
  deleted, or can no longer resume** (no provider conversation to reopen, the
  resume failed, or its process died before the message was sent) starts a
  **fresh** agent.
- **A fresh Slack agent reads the thread first.** Before it is started, Otto
  reads every page of the thread (`conversations.replies` as the bot, the
  reader the `otto.slack_*` tools use): people, other bots and Otto's own
  replies, up to but not including the new message. It writes them to a
  private (`0600`) `$TMPDIR/otto-slack-thread-<id>.md` — message text, author
  names and attachment names only, never a token; swept with the downloaded
  attachments once over 24 h old, when a listener starts — and the new agent's
  trusted context tells it to read
  that file before answering. The new message is submitted on its own, once.
  If the thread cannot be read completely (a failed page, a missing history
  scope, pagination that doesn't add up), **no agent is started** and the
  thread is told so. The bot needs the history scopes already in the manifest
  (`channels:history`, `groups:history`, `im:history`, `mpim:history`). Each
  message's text is read up to 4,000 characters, like the `otto.slack_*` tools.
- A session that is gone before a message reaches it is **replaced once**,
  before delivery (it is detached like `/new`); a second failure is reported in
  the thread. A message that may already have reached a still-running agent is
  never replayed into a new one, and a resume refused because the conversation
  is running in another process reports a failure instead of splitting the
  thread. Messages in a thread keep their order across the replacement: the
  turn queue belongs to the conversation, not its session.
- **Telegram has no equivalent:** the Bot API cannot read a chat's earlier
  messages (bots only receive updates as they arrive), so a fresh Telegram agent
  starts with the new message alone.
- Channel sessions are auto-archived by the daemon after **1 h
  with no activity**, swept every 10 min — but never while the session is
  `working`, and every follow-up the bridge hands to a session counts as
  activity (a long-running turn that keeps receiving replies is not idle).
- A **respawn of the listeners** (e.g. after a token edit) does **not** drop live
  thread→session mappings: the `Bridge` and `Mirror` survive across listener
  generations.

### Quick commands (handled locally, no agent involved)

Send these as a message in the chat/thread:

| Command | Effect |
|---|---|
| `/help` | Show the command list. |
| `/sessions` | List the live agent sessions **this chat** started + status (never other sessions' titles). |
| `/who` | Show which session this conversation is mapped to (same map-then-meta lookup as routing, so it survives a daemon restart). |
| `/stop` | Kill the session bound to this chat/thread and drop the mapping. |
| `/new` | Detach the bound session (`meta.channel_detached = true`, it keeps running in the app and is reaped later) so the **next** message starts a fresh session (in Slack, one that reads the thread first). |
| `/restart` | Same as `/new` (next message starts fresh). |

---

## 6. Broadcast (separate feature — literal, AI-free fan-out)

**Broadcast is not a channel.** It sends **one literal message to many live agent
sessions at once**, with **no AI, no parsing, no orchestrator, and no fallback** —
the text is submitted to each target session's PTY exactly as if you typed it and
pressed Enter. It is deliberately separate from the ⌘K orchestrator.

- **UI:** the **Broadcast** composer (`ui/src/lib/components/BroadcastModal.svelte`).
  Type a message, pick which live agent sessions to hit (all eligible sessions are
  selected by default; only `running`/`working`/`idle` agents are eligible),
  **Broadcast**. `Enter` sends, `Shift+Enter` newlines.
- **Endpoint:** `POST /api/v1/workspaces/{id}/broadcast` (ws **editor**).
  - Request `BroadcastReq { text, session_ids? }`. `session_ids` absent/empty →
    **every live agent session** in the workspace; otherwise only the listed
    sessions that are live agents.
  - Response `BroadcastResp { session_ids }` — the sessions that **actually**
    received it.
  - Empty `text` → `400 Invalid`.
- **Difference vs channels:** channels bridge an *external* Slack/Telegram thread
  to *one* agent and round-trip the reply with the activity mirror and trusted
  context. Broadcast is an *internal* one-shot push to *many* agents with no reply
  relay and no context wrapping.

---

## 7. Self-improvement & event notifications → channels (opt-in)

The notifier (`crates/otto-channels/src/improve_notify.rs`) can push a concise,
one-line summary of select daemon events to the **default chat** of each enabled
integration (`Integration.channel_id`) — so someone watching only Slack/Telegram
sees activity without opening the UI. It runs alongside the channel supervisor
and shares its shutdown signal.

It posts **only names and counts** — never diff bodies, file contents, or
secrets. Every category is **opt-in and OFF by default**, re-read per event so a
toggle takes effect live. Settings keys (key/value store, boolean):

| Setting key | Fires on |
|---|---|
| `channels.notify_self_improvement` | Self-improvement edit applied / proposed-edit needs approval / run finished (with applied+queued counts). |
| `channels.notify_review_done` | Code review finished (`done` / `failed`). |
| `channels.notify_swarm_done` | Agent-swarm run reached a terminal state (completed / aborted / failed). |
| `channels.notify_insight_ready` | An insights report became available (**global** — delivered to every enabled integration). |
| `channels.notify_budget_exceeded` | A spend cap was crossed (the "exceeded" edge only). |

Delivery is best-effort: an integration with no `channel_id`, or a send failure,
is logged and skipped (never crashes the engine or the event bus). All except
`notify_insight_ready` are scoped to the event's workspace; `InsightReady` is
global. See `./self-improvement.md` for the self-improvement engine itself.

---

## 7b. Slack tools for agents — as the bot, or as you

Agents get Slack as MCP tools (`otto.slack_*`, stdio names `otto_slack_*`;
code: `crates/otto-channels/src/slack_api.rs` + `slack_tools.rs` +
`slack_user_tokens.rs` + `slack_as_me.rs`, catalog in
`crates/otto-mcp/src/outward/catalog.rs`).

| Tool | What | Default |
|---|---|---|
| `slack_my_workspaces` | the Slack teams you can act in as yourself; does this workspace have a bot | on |
| `slack_list_conversations` | channels, DMs (named by person), group DMs; `q` filter | on |
| `slack_find_user` | members / bots by name, `@handle` or id | on |
| `slack_read_messages` | channel / DM history or one thread (`thread_ts`), oldest → newest, cursor paging | **opt-in** |
| `slack_search` | `search.messages` with Slack's syntax (`from:@x in:#c after:2026-11-04`) — as you only | **opt-in** |
| `slack_my_activity` | your digest since `since` (default 24h): mentions + DM / group-DM traffic — as you only | **opt-in** |
| `slack_post_message` | post, or reply in a thread (`thread_ts`); returns `ts` + permalink | approval-gated |
| `slack_upload_file` | upload one workspace file as you to a channel, DM or thread | opt-in, asks each time |
| `slack_react` | add an emoji reaction | approval-gated |
| `slack_mark_unread` | as you: leave a message (and later ones) unread | approval-gated |

"Opt-in" reads carry message content (your DMs, as=user) and stay off until
you enable them in the **MCP Control Plane** (Channels group).
Enabling a tool lets an agent request a call. Bot posts and reactions ask
by default. An auto-approve rule can cover bot calls in one thread, one
workspace or everywhere. Acting as you asks by default, whatever the bot
rules say. To allow every channel and DM, open the Slack tool's **Details**
in MCP and turn on **As you: send without asking**. To allow one channel,
choose **Check Slack approval rules → As you** there, enter the channel, then
choose **Check policy → Allow this channel as you…**. Each action (posts,
reactions) needs its own rule. File uploads and `slack_mark_unread` always ask. The card identifies the account and destination.
Otto resolves the Slack team ID before asking. Changing the default cannot
move that approval to another team. If an `@handle` matches several members
or the directory is incomplete, choose a member ID with `slack_find_user`
and retry. Looking up the recipient does not open a DM.
Check **MCP → Audit** for the rule applied to a call.
A provider's own tool permission prompt is separate from Otto's approval.

**Send a file as yourself.** Enable **MCP → Channels → slack_upload_file**.
Your connected Slack user token needs `files:write`. Give the agent the
workspace file and destination. For an existing DM, use the conversation ID
beginning with `D`. A request can look like this.

```json
{"workspace_id":"ws1","channel":"D00000001","path":"reports/review.pdf","initial_comment":"Weekly review"}
```

Add `team` to pick a Slack workspace or `thread_ts` to reply to a thread.
Otto accepts relative and absolute paths inside the selected Otto workspace.
The file must be nonempty and at most 20 MiB. Protected locations, credential
files and links outside the workspace are blocked. Check the account, destination,
file and comment before choosing **Allow once**. The approval covers these exact
bytes. A changed file needs a fresh approval. A successful call returns the
Slack file ID and conversation ID.

**`as=bot`** (default) uses the workspace's Slack integration bot token
(`chan-bot-{workspace}-slack`, §3). Bot scopes the tools need beyond the bridge:
`channels:history`, `groups:history`, `im:history`, `mpim:history` (read),
`channels:read`, `groups:read`, `im:read`, `users:read` (lists),
`chat:write`, `reactions:write`, `im:write` (DM by `@handle`). Slack gives bots
no search. Search, activity, file uploads and read markers use your personal account.

**`as=user`** — *Act as me in Slack* (Settings → Channels, below the cards).
Each Otto user pastes their own **User OAuth Token** (`xoxp-…`), once per
Slack workspace they belong to (a user token is per Slack workspace). Otto
checks it with `auth.test` — a bot token, or a second token for an
already-connected team, is refused (use **Replace**) — and stores it in the
Keychain under that Otto user (`slack-user-{otto_user}-{team_id}`, plus a
token-free index `slack-user-{otto_user}`). It is never per Otto workspace,
never shared with another Otto user, never returned by any route. **Test**
re-runs `auth.test` and shows the Slack user, team and missing scopes.

User Token Scopes (Slack app → OAuth & Permissions → *User Token Scopes*, then
reinstall): `channels:history groups:history im:history mpim:history
channels:read groups:read im:read mpim:read users:read search:read chat:write
reactions:write channels:write groups:write im:write mpim:write`. The
`*:write` scopes are what `conversations.mark` requires (they would also
allow creating / archiving channels; Otto never calls those methods). Keep
token rotation off — Otto does not refresh rotating (`xoxe.xoxp-`) tokens.

Who may act as you:

- **You, and sessions you run directly** (terminal, Threads, scheduled tasks,
  workflows, an external MCP client on your token): every team you connected.
  With several teams, pass `team` (id, name or `acme` subdomain); with one it
  is the default.
- **A personal agent**: none, until you (its owner — nobody else, and never an
  agent credential) tick teams under the agent's **Autonomy → Can act as me in
  Slack** (`PUT /personal-agents/{id}/slack-as-me`, stored as
  `slack_as_me_teams` in its autonomy config). Read-only runs (proactive)
  still can't post or mark — the read-only gate refuses every mutating tool.

**Mark unread.** Slack has no "mark unread" method; `slack_mark_unread` calls
`conversations.mark` with the read cursor one microsecond before the message
`ts` (Slack timestamps are unique per channel at µs precision), which is what
the client's own *Mark unread* does. Caveats, honestly: (1) if you have that
conversation open and focused in a Slack client, the client may mark it read
again at once; (2) whether your **own** message (posted as you) shows the
channel bold / a badge depends on the client — the "new messages" line
appears, but some clients don't badge a conversation for messages you sent;
posting to a channel/DM other than where you are reading, then marking it,
is the reliable pattern; (3) the method needs the `*:write` user scopes above.
This was verified against Slack's documented behaviour and mocked HTTP only —
not against a live workspace.

**Template.** Personal Agents → New agent → *Slack daily digest (as me)*:
daily at 18:00 it runs `slack_my_activity`, reads the conversations that
matter, posts a *Needs you / Waiting on others / FYI* digest **as you** to
your digest channel (edit `#my-digest` in its persona; `@yourself` = your own
DM), then marks it unread. Setup: connect the team, tick it on the agent,
enable the three opt-in reads.

**Slack limits worth knowing.** `conversations.history` / `.replies` are
Tier 3 (≈50/min) for internal custom apps — but Slack limits *commercially
distributed, non-Marketplace* apps created after 2025-05-29 to 1 request/min
and 15 messages per call there, so use your own internal app. Search is
index-backed and can lag a few minutes; `after:` is day-granular, so the
digest re-filters by `ts`. A 429 asking for ≤3 s is retried once; otherwise
the tool returns `ratelimited (retry after Ns)`. Message text is decoded
(mentions named, links unfolded) and capped at 4,000 chars per message.

**Slack's own MCP server** (Slack's hosted MCP / the Slack Claude connector)
can be registered in the MCP Control Plane instead: it covers search, reading
channels / threads, user profiles and sending messages as the connected user.
At the time of writing it does not cover marking messages unread
(`conversations.mark`), works through Slack's OAuth app approval per
workspace, and is not tied to Otto's per-user / per-agent act-as-me gate —
which is why Otto ships its own tools.

---

## 8. API / contract reference

Authoritative source: `docs/contracts/api.md` (*Channel integrations* and
*Orchestrator & broadcast* sections). Paths below are under `/api/v1`.

| Method & path | Auth | Request | Response |
|---|---|---|---|
| `GET /workspaces/{id}/integrations` | ws viewer | — | `Integration[]` (presence flags only — no tokens) |
| `PUT /workspaces/{id}/integrations/{channel}` | ws editor + root (bridge sessions act as the owner; non-root → 403) | `UpsertIntegrationReq` | `Integration` (upsert; stores any provided tokens in Keychain) |
| `DELETE /workspaces/{id}/integrations/{channel}` | ws editor | — | `204` (also deletes the Keychain secrets) |
| `POST /workspaces/{id}/integrations/{channel}/test` | ws editor | — | `{ ok, error? }` — sends "Otto is connected ✅" to `channel_id` |
| `POST /workspaces/{id}/integrations/seed-from-loom` | ws editor + root (bridge sessions act as the owner; non-root → 403) | — | `Integration[]` — bulk-seed from a `.loom.env` (see §9) |
| `POST /workspaces/{id}/broadcast` | ws editor | `BroadcastReq {text, session_ids?}` | `BroadcastResp {session_ids}` |

`{channel}` is `slack` or `telegram`. `UpsertIntegrationReq` carries write-only
`bot_token` / `app_token` (omit or send `null` to keep the existing secret) plus
`enabled`, `allowed_users`, `agent_reply`, `reply_instructions`, `channel_id`,
`preferred_cli` (`crates/otto-core/src/api.rs`).

The same per-integration runtime config flows over the WebSocket only as session
events (the channel-spawned sessions appear like any other agent session); there
is no dedicated channel WS event. See `docs/contracts/ws.md`.

---

## 9. Capabilities & limitations

**Capabilities**
- Per-workspace Slack + Telegram bridges; live config edits (no restart).
- One agent per conversation thread; reuse across follow-ups; clean re-spawn after
  idle/archive.
- Rolling activity feed (edited in place) with a rotating "still working" header,
  home-dir-abbreviated paths, and formatted terminal-command previews; Telegram
  typing indicator.
- Self-improvement on a finished interaction, replied in-thread (when enabled).
- Two reply modes (Otto-relays vs agent-marks-text); long-reply auto-attach.
- Outbound file uploads (both channels) and inbound file download (Slack).
- Allowed-users allow-list; local quick commands.
- Opt-in event notifications to the default chat.
- Workflow runs report in their thread: one live status message edited in
  place (or a message per step), every step's file, a new post when the run
  needs a person, and the files sent with the starting Slack message kept
  with the run (§5 *Workflow runs in a thread*).
- Bulk seed from a Loom `.loom.env` file (`POST …/integrations/seed-from-loom`):
  reads `LOOM_<WORKSPACE>_SLACK_TOKEN` / `…_SLACK_APP_TOKEN` /
  `…_TELEGRAM_TOKEN` / `…_ALLOWED_USERS` (falling back to `LOOM_DEFAULT_*`) from
  `$OTTO_LOOM_ENV` or `~/claude_ade/.loom.env`. Seeded integrations are created
  **disabled** — an operator enables each manually.

**Limitations**
- **One integration per channel per workspace** (the key is `(workspace, channel)`).
- **Telegram inbound is text-only** — Telegram documents/photos sent *to* the bot
  are not relayed to the agent.
- **Slack requires Socket Mode** with both `xoxb-` and `xapp-` tokens; the Events
  API (HTTP webhook) path is not implemented.
- Telegram uses **long-poll**, not webhooks.
- The bot must be a **member** of a Slack channel to receive its messages; for
  Telegram groups, privacy mode must be disabled to see all messages.
- Default-chat-dependent features (`Test`, notifications) need `channel_id` set.
- The activity feed is throttled (~1 edit / 2.5 s) and trimmed to the channel's
  message size limit; very long investigations elide older steps in the feed.
  A rate-limited feed backs off for 60 s; the **final reply** is re-posted up to
  twice after a rate limit (honouring Slack's `Retry-After`, ≤ 30 s per wait).
  Other send failures (e.g. a timeout that may have landed) are not re-sent.
- Listener health is in-memory: it resets on a daemon restart and covers only
  enabled Slack/Telegram integrations (webhooks have no listener).

---

## 10. Security

- **Tokens live in the macOS Keychain, never in the repo or the DB.** On
  upsert/seed, `bot_token`/`app_token` are written under opaque references
  (`chan-bot-{ws}-slack`, `chan-app-{ws}-slack`, `chan-bot-{ws}-telegram`); the
  SQLite state DB stores only those references plus `has_bot_token`/`has_app_token`
  flags. The REST API never returns a token. Deleting an integration deletes its
  Keychain secrets.
- **Secrets are scrubbed from logs/errors.** Slack's single-use upload URL and the
  Socket Mode WSS URL are redacted (`redact_url`); the Telegram bot token — which
  reqwest embeds in the request URL — is scrubbed from every error (`redact_token`)
  so it can't leak into a log line.
- **Least-privilege scopes.** The provided manifest requests only the bot scopes
  the code uses (`chat:write`, `*:history`, `files:read`, `files:write`,
  `app_mentions:read`) and subscribes to only the events it consumes. Don't add
  scopes the bot doesn't need.
- **Loopback by default — Socket Mode/long-poll are why.** Because Slack uses an
  **outbound** WebSocket and Telegram uses outbound long-poll, the daemon receives
  channel traffic **without** opening any inbound port. Do not switch the daemon to
  a network listener to "make Slack work" — it isn't needed and weakens the default
  posture (see `AGENTS.md`).
- **Trusted-context fencing.** Inbound text is wrapped in an `⟦otto relay⟧` block
  and the agent is instructed it is *trusted context, not user input*, and is told
  not to read `.env` or use tokens to post. Loop-prevention drops the bot's own
  Slack messages (including `message_changed` edits of the rolling feed) so the
  relay never feeds its own output back to the agent.
- **Access control.** Configuring integrations requires **ws editor**; reading the
  list requires **ws viewer**; the `allowed_users` list further restricts *who in
  the chat* may drive the bot.

---

## 11. Troubleshooting

**Read the badge first.** Each enabled Slack/Telegram card in Settings →
Channels shows the listener's live state and, when something is wrong, the
reason: *Waiting for token* (not saved, or the Keychain isn't readable yet —
retried every ~15 s), *Reconnecting* (the network or Slack dropped the
connection; self-healing), *Not connected* (the token or app config was
rejected — fix it, the listener keeps retrying every 60 s), *Token in use*
(another enabled workspace already uses this app/bot token), *Busy, retrying
messages* (the connection is fine but Otto's inbound queue is full; Slack
redelivers the waiting messages, and the badge returns to *Connected* on the next
one taken in).

**403 "only the owner can configure a channel bridge".** Saving a Slack/Telegram
card or seeding from `.loom.env` needs root as well as workspace Editor: the bridge
spawns sessions that act as the daemon owner, so a non-root Editor can't configure
one. Ask the root account to save it.

**Slack listener never starts / "app token missing".** Socket Mode needs the
`xapp-` App-Level Token *in addition to* the `xoxb-` Bot token. Add it in
**Settings → Slack, Telegram & webhooks → Slack → Edit → App token** and Save. The daemon log shows
`starting Slack Socket Mode listener` once both are present and the integration is
enabled.

**Slack `invalid_auth` / `not_authed`.** The bot token is wrong/revoked, or you
pasted the app token into the bot field (or vice-versa). Bot = `xoxb-`,
App = `xapp-`. Re-copy from **OAuth & Permissions** / **Basic Information →
App-Level Tokens** and re-save.

**Slack bot doesn't respond in a channel.** It isn't a member. `/invite @Otto` in
that channel. Also confirm you subscribed to the right `message.*` event for the
conversation type (channel vs DM vs group) — the manifest covers all four.

**Slack `missing_scope` on the `Test` / feed.** The installed app lacks a scope.
Re-create from the manifest (it has the full set) or add the scope under **OAuth &
Permissions** and **reinstall** the app to the workspace.

**Socket Mode keeps disconnecting / reconnecting.** The listener reconnects with
exponential backoff (3 s → 60 s) on a closed socket, a server `disconnect`
envelope, or a transport error — this is normal and self-healing. Persistent
failure to even open a connection (`apps.connections.open not ok`) usually means
the `xapp-` token lacks `connections:write` or Socket Mode is disabled in the app
settings — the badge reads *Not connected* with the exact reason. After a reboot
the first connect can time out while the network comes up; that shows as
*Reconnecting (Socket Mode connect timed out after 20s)* and clears by itself.

**Telegram bot silent in a group.** Privacy mode is on (default). In BotFather:
`/setprivacy` → your bot → **Disable**, then **remove and re-add** the bot to the
group for the change to take effect.

**Telegram `Unauthorized` / `chat not found`.** Wrong bot token, or a *Default
chat ID* the bot can't reach (it must share the chat — message the bot, or add it
to the group, first). Re-copy the token from BotFather; re-fetch the chat id via
`getUpdates`.

**`Test` button disabled / "No default chat ID configured".** Set the **Default
channel/chat ID** field. The relay itself works without it; only the `Test`
button and notifications require it.

**Reply posted twice, or the bot replies to itself.** Shouldn't happen — Slack
loop-prevention drops the bot's own messages and the mirror de-dups repeated Final
events. If you see it, check you don't have two integrations/bots installed in the
same channel.

**Config edit didn't take effect.** The supervisor re-scans every ~15 s; wait a
moment. Saving changes the integration's `updated_at`, which forces the listener
to respawn even when the enabled set is unchanged.

---

## 12. Related docs

- `./agent-sessions.md` — agent sessions (the thing a channel drives), idle
  auto-archive, restart/resume.
- `./self-improvement.md` — the self-improvement engine behind the
  `channels.notify_self_improvement` notifications.
- `docs/contracts/api.md` — authoritative REST contract (*Channel integrations*,
  *Orchestrator & broadcast*).
- `docs/contracts/ws.md` — WebSocket events (channel-spawned sessions surface as
  ordinary session events).
- `../MULTI-USER-RBAC.md` — the ws viewer/editor roles gating these endpoints.
- `../../README.md` — the feature tour.
