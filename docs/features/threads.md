# Threads (Experimental)

`Threads` (`#/threads` and `#/threads/<sessionId>`) is Otto's inbox-style
conversational workspace for coding-agent sessions. It complements the
classic terminal **Agents** page (`#/agents`). New Claude, Codex, Antigravity,
Grok, opencode, pi and Muse threads use the
[structured runtime](threads-structured-runtime.md); an existing terminal
coding session (`claude`, `codex`, `agy`, a custom provider) can open in
Threads through its transcript view, keeping the same live PTY and
conversation. The Help page's Threads guide is the short version of this
page.

## What changed in this release

- **One list, the same as Agents.** Threads sit under their workspace, newest
  first, and keep their place while agents start, stop or ask; the status
  line changes (Needs you · Working · Failed · Done · Idle). Counts
  above the list filter it. Undo instead of confirm.
- **One vocabulary.** Subagents (threads a thread started) are Working · Needs
  you · Done · Failed · Stopped; compared models are "N compared"; every
  approval is **Allow once · Always allow · Deny · Always deny**; **Move to
  History** (was Settle), **Changes** (was Diff), **Reopen** a closed thread
  vs **Revive** a stopped agent.
- **One side panel**: Changes, Files, Browser and More, with the folder,
  context and subagents at its foot. The git action for the checkout's state
  is in the header.
- **Composer**: one primary button (Send · Stop · Queue · Steer), **Delegate
  to…**, the agent's own slash commands, ↑ prompt history, drop files,
  recoverable drafts, **Continue with another provider**.
- **Context meter** and **usage limit as a state** with **Resume at reset**.
- **Ready-to-work worktrees** (`.worktreeinclude`, worktree setup).
- **Review notes** on the diff, the **minimap**, **Settings › Threads**.
- **MCP approvals hold the call**: the agent's tool call goes on as soon as
  you answer; nothing is retried.
- **Phone**: one header row, a keyboard-aware composer, wrapped code blocks.

## Inbox

- The list starts with one row: search, the **filter menu** and **New
  thread**. The menu filters by project (several at once; a "Showing … ·
  Clear" line appears while a filter is on) and ends with the list's own
  actions: **Select threads**, **Add project…** (a folder that shows in the
  list before its first thread), **Pull requests**, **Threads settings…**,
  **Usage…**, expand / collapse all subagents, **Refresh threads and git
  status** and **Hide Threads** (`⌘B`). A phone has them in the page
  header's ⋯.
- When projects share a folder name, the filter and grouped inbox show
  enough of each path to distinguish them, such as `client/api` and
  `server/api`. Focus a row and press Home or End to jump to the first or
  last row of the filtered list. Enter opens the focused conversation.
- If the recent list reaches 500 structured threads, choose **Search all
  threads…** to browse older ones, including closed threads. Type part of
  the title, folder or provider. The results span the workspaces you can
  access and come in pages of 50. Arrow keys move between matches and
  Enter opens one. Opening a closed conversation leaves its agent stopped.
  The search and your place on the page are remembered for this workspace
  while the window stays open.
- **Rows keep their place** (`threadInbox.ts`). Threads are grouped under
  their workspace, newest started first, and an agent that starts, stops or
  asks changes its icon and second line, never its position. Each row is one
  button: the title (bold while it needs you or is Done), and under it the
  status word with what it is about, or **Idle** with the time. The icon says
  conversation or terminal, and is a bell while the thread waits for you.
  Pin / Open beside / ⋯ appear on hover and focus; on touch they are in the
  row's long-press menu. Press a workspace heading to fold it; the thread in
  front of you stays visible.
- **Counts above the list**: **N needs you** and **N working** show only
  those threads, and pressing one again shows everything. Rows do not move.
  A thread that waits for you is counted under **needs you**, not twice.
- **Words, not dots.** Needs you · Working · Failed · Limited · Done · Idle.
  After the word comes what it is about, when the agent told Otto: "Needs you:
  wants to run npm run migrate", "Needs you: which queue library?", "Working:
  editing files, 4 min", "Idle: finished 2 min ago". The branch follows when it
  fits whole; the tooltip always has it. Agents and Home use the same sentence
  (`ui/src/lib/sessionRow.ts` `sessionWants`).
  What it asks for comes from the thread's pending requests (live
  `runtime_request.updated` events; after a reload, one compact read of
  the thread's newest turn — `threadInbox.svelte.ts`), as does the
  working time. Any
  pending request — a runtime approval, an MCP server's ask (`mcpAsks`), a
  subagent's approval — makes the row say Needs you and counts it as
  needing you, even while the provider still reports the turn as working
  (`inboxClass` with the live request count).
- **Done** is "the last turn ended after you last had the thread in front
  of you", on every device: the thread's `meta.thread_seen_at` (written
  once each time you focus it with the window visible, or when a turn ends
  while it is in front of you) against its `meta.last_turn_ended_at`
  (`threadMeta.svelte.ts`). A thread never marked seen anywhere falls back
  to this window's own flag (a turn it saw end off screen). A terminal
  thread whose agent can't report that it finished says **Quiet** instead
  ([agent sessions](./agent-sessions.md#what-otto-knows-about-each-agent)).
- **Background agents keep a thread Working** after its own turn ended, in
  structured and terminal threads; the tooltip says "Working: 2 agents
  running". A background command or timer does not: the thread then reads
  "Background task running". Every "N working" (sidebar, status bar, Home,
  menu bar) counts these threads, also before you open Threads. The counts
  and "waiting on you" are read again after a lost connection.
- **Other windows:** a closed thread that is reopened, messaged or renamed
  somewhere else changes in this list too.
- **Subagents** (threads started from a thread) fold under it by default;
  the row says "N subagents" (or "N compared" for compared models) and, when one of them needs you, the
  thread's own word becomes **Needs you** (the tooltip names it). Opened,
  they are two-line rows with Working · Needs you · Done · Failed ·
  Stopped (**Quiet** instead of Done for a terminal agent that can't report
  that it finished). The focused thread's family opens itself.
- **Pinned** sits on top when there are pins; **History N** (moved to
  History + closed, folded) sits at the bottom. A thread you moved to History
  stays there while it works. The focused thread stays visible inside a folded
  section.
- **Reading from History** leaves the result in History. A closed legacy
  thread opens its saved transcript read-only. Choose **Reopen thread**
  to resume the agent. Use **Move back to Active** for a live thread you
  previously moved to History. Each workspace remembers its own filters,
  focused thread and pane layout. During the same visit you can leave the
  page, switch workspaces or use Back on a phone and return to the same
  row and scroll position. If loading an older page fails, **Retry** picks
  up where it stopped.
- **Group by project** in the filter menu brings back the per-project
  folders (IDE projects first, pinned projects first, each foldable with a
  "1 needs you" note when folded); remembered on this device. A worktree's
  threads file under its repository, also when git made it a moment ago.
- **Undo, not confirm** (`threadUndo.ts`). Pin / unpin, Move to History /
  back and dismissing a side chat act at once with one "… · Undo" notice
  for 5 s; a newer action replaces it, and ⌘Z / Ctrl+Z runs it while focus
  is not in a text field, editor or terminal. Archiving a working session
  still asks first.
- **Pins, History and "seen" live on the thread** (`meta.thread_pinned`,
  `thread_history`, `thread_seen_at`; `PATCH /runtime-sessions/{id}` or
  `PATCH /sessions/{id}` `meta`), so the Mac and a phone agree, live
  (`provider_session.updated` `thread` / `session_meta_updated`). A change
  shows at once; a refused write rolls back with the error toast. This
  browser's old local lists move onto the threads once. A shared / guest
  link cannot change them. The list sorts by when a thread was
  started, so a turn, a pin or a look never reorders it.
- Footer: a **usage meter** — the focused thread's agent's tightest plan window ("5h 62%" used; warning from 80 %,
  danger from 95 %; every window and its reset in the tooltip; click opens
  Usage). It shows when Usage has fresh numbers for that agent (Codex, Claude,
  agy, Grok, Muse logins); there is no footer otherwise. The meter reads
  the Usage page's own `GET /usage/limits` poller
  (`lib/stores/usageLimits.svelte.ts`, 60 s while visible).
- **⌘K opens on your threads** (`lib/paletteThreads.svelte.ts`,
  `threadSwitcher.ts`, `threadSwitcherSource.svelte.ts`): in Threads the
  first group of the ⌘K bar (and of the phone's command sheet, More ›
  Commands) is **Threads**, with one status word per row
  (`threadInbox.ts`): what needs you (**Approval** / **Question**, read
  once per waiting thread when the bar opens), **Failed**, finished unread
  (**Done**), then **Working**, then the rest, in the sidebar's order inside
  each, with the project per row and the order held while it is open.
  Typing filters threads by title and project with the commands; the last
  command row is **New thread: <query>** (the New thread stage with the
  query as the draft). Enter opens in the focused pane, ⌘↵ beside it when
  a split is open. Outside Threads the bar gains **Threads needing you**
  only while one waits (there the word is "Needs you").

## Thread

The **top bar** has the sidebar toggle, the thread's title (double-click or
F2 to rename) with its folder and branch beside it, the next git step
(**Commit…**, **Push**, **Create PR**), ⋯ and the side panel button. On desktop, **⋯ → Open…**
groups starting another thread in the folder, opening the IDE and continuing
on a phone when all three are available. On touch screens, available
destinations appear directly in ⋯. Use **View → Customize view** for toolbar
choices. Desktop View also holds Single, Split and Grid. Pin and Move to
History live on the inbox row. Use ⌘⇧← and ⌘⇧→ to go back and forward.

**Check which agent will answer.** In a structured conversation choose
**⋯ → View → Agent setup…** or search ⌘K for **Agent setup**. Check the
provider, transport, login, folder, model, reasoning level and access.
**Latest turn** shows the recorded settings and whether Otto submitted the
opening message. **Otto added** names any subagent instructions, conversation
handoff and separate workspace text prepared for that message. Use **Previous
turn** and **Next turn** to compare earlier requests, including turns before
a provider switch. The top section continues to show the current session.
The CLI can also load its own files, launch instructions and tools. Older
turns may have only a model and reasoning level. **Next message · unsent**
lists pending changes, including an account handoff.
Check the available attachments, Plan, steer and queue options, then open
**MCP servers…** to see the agent's tool connections. Checking setup sends
no prompt and leaves the draft intact.

**Compare a prompt with the terminal.** In **Settings → Threads** turn off
**Include subagent instructions**. Start a new conversation on this device
using the same account, folder, model and reasoning level. This omits Otto's
short introduction to its delegation tools. You can still delegate explicitly.
Access and workspace sharing stay in force. Existing conversations keep the
messages they already received. A provider switch shares a history excerpt,
so use a new thread for a fresh comparison.

**Copy loaded messages** includes only messages already in the conversation.
**Copy recent messages** reads a bounded excerpt without starting an agent.
If earlier turns are omitted, a note at the top of the copy says so.

**Continue an agent in Threads.** From an agent's **⋯ → Open in Threads** (or the labelled **Threads** button
on a phone), continue reading and messaging the same session as a chat. The
session id, running process, provider conversation, permissions and subagents
stay attached. Only its preferred surface changes; unrelated metadata
is preserved. If saving the preference fails, Otto stays on the current view
and shows the error.

Use **Thread actions → Open in Terminal** to return to Agents. This action is
available for existing coding-agent PTYs, including nested coding agents; it
does not convert a structured runtime thread or a plain shell into a new agent.
Structured threads keep their own shell under **⋯ → Terminal**.

On compact screens the sidebar and the right panel open on demand. File links,
`/files`, `/diff` and `/btw` open the matching right-panel section, and Escape or the
close button returns to the conversation. Unsent runtime messages, attachments,
model, effort and access choices belong to each thread. Structured runtime
drafts also recover after reload or restart, as described below; they do not
carry into another conversation.

- **Reading column.** Conversation and composer share one column, 760 px
  wide and centred in the pane (single, Split, Grid; a narrower pane or a
  phone fills it with `--sp-6` gutters). Messages are `--fs-l` / 1.6: your
  message a right-aligned bubble (`--surface-2`), the agent's answer plain
  prose. Turns sit `--sp-9` apart; wide code and tables scroll inside the
  column. A transcript (PTY) thread in Threads gets the same column and type
  (`ThreadPane.svelte`); the classic Agents view is unchanged. A message's
  time and **Copy** appear on hover / focus (always on touch; always in the
  accessibility tree).
- **Work fold.** A finished stretch of steps is one dim line with a hairline
  under it: "Worked for 2 min 13 s · ran 4 commands and edited 3 files"
  (`runtime/workLog.ts` `foldLine`, T3's `summarizeToolGroup` sentence).
  While a turn runs, the finished steps before the live one fold to "N earlier
  steps" (`earlierSteps`); a failure, an approval or a question — and what
  follows it — never folds.
- **Tool calls** (toolbar ⋯ › View): *show all* (default), *hide successful*
  or *hide all* (`workLog.ts` `visibleTools`, per device). Failures, gated
  calls, threads the agent opened, replies, questions and notices always show.
- **Changes card.** A finished turn that changed files ends with "3 changed
  files +6 −2 · Open diff", listing each file's +/− (open up to five files,
  folded past that; `runtime/turnChanges.ts`,
  `RuntimeTurnChanges.svelte`). The counts come from the turn's own
  file-change items, the same shape from every driver (a unified `diff_str`,
  or `old_str` / `new_str`); a file whose items carry no text shows its name
  only. **Open diff** or a file opens the Changes panel on that file
  (`threads.changesFocus`).
- **A failed turn** is one block (`runtime/turnFailure.ts`) that names the
  cause — not signed in, usage limit, CLI missing, CLI unsupported, stopped
  unexpectedly, provider error — with Details and Revive.
- **"Reply from …" rows**: a child thread's or another agent's reply that came
  back into this thread is attributed to its sender, not shown as yours.
- **Token usage per turn.** Expand the latest finished turn's token count to
  see the model, provider, named account when known, input, output, cache
  reads and reasoning. Missing counters say **Not reported**. A partial
  count reads **At least** when a lower bound is available. Included
  counters appear under their respective totals. The plan meter labels its
  percentage **used**. Usage shows the matching percentage **left**.
  **Resume at reset** uses the failed turn's timestamp for relative waits.
  If the message has no time, it checks exhausted windows on that login.
- **Closing a thread with child threads** says they keep running and offers
  to close them too (`threadClosePlan.ts`).
- **Quote.** Select text in an agent's answer and a **Quote** button appears above it:
  it adds the passage to the composer as a markdown quote (`> …`) below what
  you already typed, caret on a free line under it (T3 Code #33124, #34181).
  It is UI-only, so every provider has it. The button is
  `lib/components/SelectionQuote.svelte`, the text `lib/quote/quote.ts`.
- **Find.** ⌘F opens the app's find bar (next / previous, match count, highlight) over
  the thread like any page. A long thread mounts only its newest 200 rows, so
  past that the thread registers a find provider
  (`modules/threads/runtime/threadFind.ts`) over every loaded message's text:
  a match in an older message widens the mounted window to show it. History
  not loaded yet (above "Load older") is not searched. A focused terminal or
  editor keeps its own ⌘F (T3 Code #10439).
- **Minimap** (`runtime/RuntimeMinimap.svelte`, `runtime/minimap.ts`):
  - A thread with six or more of your messages gets a slim rail at the
    reading column's edge: one tick per message, a failed turn and an
    approval turn marked.
  - The turn you are reading is lit; hover or focus shows the message's
    first line; a click jumps.
  - ⌥↑ / ⌥↓ step between your messages (not while typing).
  - On a phone the toolbar ⋯ › **Jump to…** opens the same list as a sheet.

**Split and Grid** (`ThreadCanvas` / `ThreadPane`):

- Switch between **single**, **Split** (2-up side-by-side), and **Grid**
  (2×2 up to 4 live threads) from the top-bar ⋯ or `⌘K`.
- Each pane renders rich folded turns (`ConversationView`: GFM Markdown,
  syntax-highlighted code blocks, inline workspace images via
  `GET /api/v1/fs/raw` with zoomable lightbox, expandable `Thinking` prose,
  MCP tool cards, and "Reply from …" attribution) plus an
  on-demand slide-up **Terminal** drawer attached to the live PTY.
- **Pane strip.** With 2+ panes a strip shows one status chip per pane —
  Working / Needs you / Answered / Failed / Stopped / Ready — that focuses its
  pane, and **Message every pane…**. The **Add a thread** slot lists
  structured threads too (needs you → working → recent). For compared models
  see *Subagents and other providers* below.
- **Message a thread › All open threads in this project** also reaches the
  structured threads in the same folder and reports who could not receive it
  (`threadRelay.ts`).

## Composer

**Starting a thread** (`NewThreadStage`):

- "What should we build in *project*?" (click the project to switch folder
  or workspace) and a single composer: attach a file (`@path`), one agent
  chip holding the harness, model and reasoning effort (plus "Start without
  a prompt" and "Open beside current thread"), and a round send button.
- Pick **Current checkout**, another worktree, or **New worktree** and check
  the branch and access chip. Where the agent supports **Plan**, press
  `⌃⇧P` to toggle it. The draft keeps Plan until you turn it off, including
  after a refused send or reload. Before a thread exists, the app remembers
  the choice per project while open. `/plan` and `/code` can each take a task
  on the same line. Retrying a failed message uses its recorded Plan choice
  when available. Removing a selection from the IDE context also clears
  the shortcut that would have sent that selection again.
  Neither command changes tool permissions. `/mode` or `/permissions`
  opens the access menu.
- To run the selected agent's native CLI for one new thread, choose **+ →
  Start in terminal…**. Review the login, model, effort, permissions and
  opening message, then choose **Start terminal**. The CLI handles its own
  input and approval prompts. Turn Plan off and remove native images or
  PDFs before starting. Text attachments are included in the opening
  prompt. Existing conversations stay in their original transport.
- **New worktree** (the checkout chip's menu, or **Use a new worktree** on
  the "another thread is working in this checkout" line) records the
  intent only: the chip reads **New worktree from <base>** and nothing is
  asked. Sending the first message names the branch from it — a short
  kebab slug of its first words, under the repo's own prefix when most of
  its branches use one (`feat/…`), `-2`, `-3` on a collision, a dated
  `thread-YYYY-MM-DD-HHMM` when started without a prompt
  (`worktreeBranch.ts`) — creates it (`POST /repos/{id}/worktrees`) and
  then starts the thread there, whichever agent it is. **Name the branch…**
  in the same menu sets the name (prefilled with the generated one).
  Progress shows under the composer; a failure keeps the draft and its
  attachments and shows the error with **Retry**.
- **New-thread stage defaults**: the folder starts at the project you last
  used in this workspace, else a repo of a recent thread, else the workspace's
  repo or root, else **Home** — shown, never silent (`newThreadDefaults.ts`).
  The access chip starts from Settings › Providers › *Skip permission
  prompts* (on = Full access, off = Asks before acting) and the first turn is sent
  with exactly what the chip shows (`threadAccessDefault.svelte.ts`).

**In a thread** (every provider unless a line says otherwise):

- **Composer card.** Input at `--fs-l`, two rows tall, growing to 40 % of the
  pane. Bottom row: **+** (`RuntimeComposerPlus.svelte`: attach an image or
  PDF, mention a file or agent, **Insert emoji…**, **Plan mode**, **Access: …**), **Delegate to…** (the people icon), then only non-default state — the Plan chip while
  Plan is on, the access chip when the thread is not on your default access
  (Settings › Providers › *Skip permission prompts*: on = Full access, off =
  Asks before acting), a compared model's thread (always read-only), or an embed that fixes the access — then
  the model chip (`RuntimeModelControl.svelte`) and one primary button.
- **One primary button** (`runtime/composerSend.ts`): **Send** when idle;
  **Stop** while the agent works and nothing is typed; with a draft, **Queue**
  ("sends when this turn ends", clock icon) or **Steer** ("the agent reads it
  at its next step", bolt icon), Stop then a small quiet control beside it.
  **↵** does the default mid-turn delivery and **⌘↵** (Ctrl+↵ off macOS) the
  other; on a touch-first device ⌘↵ stays the default (it is the only
  keyboard send there). A new device steers where supported and queues
  otherwise. A saved Queue or Steer choice is preserved. Change it under toolbar ⋯ › View ›
  *While working, messages queue / steer* (`threadPrefs.svelte.ts`, also on a
  phone). Steer uses the queue bar's delivery path (`delivery: steer`).
  Agents without the `steer` capability (OpenCode, Muse) show
  Queue and send without a warning. If you use the alternate shortcut
  to request unsupported steering, a notice explains the fallback.
  If the daemon queues a steering request, Otto reports "Queued instead".
  Open a queued message to read it and
  see what it is waiting for. Edit and Undo restore the turn’s model,
  reasoning level, access, Plan setting and attachments on any device.
- **Emoji.** Use **+ → Insert emoji…** to search the emoji list. Type
  `:roc` and press Enter for 🚀. ↑ and ↓ move through suggestions and
  Escape dismisses them. Code and links stay literal.
- **Stop.** While a turn runs with nothing typed, Stop is the composer's one
  button; with a draft it is a small control beside Queue / Steer. **Esc**
  stops (press it twice when the composer has text) and **⌘.** stops
  (`runtime/stopKeys.ts`).
- **Slash popup.** `/` lists Otto's commands, then "<Agent> commands": the
  agent's own commands and skills (`commands.updated` — Claude's initialize
  list, Codex `skills/list`, ACP `available_commands_update`, pi
  `get_commands`), fuzzy filtered, with argument hints. Choosing one types
  `/name ` to finish and send as a normal prompt. An agent command Otto takes
  itself (`/review`, `/clear`, the view commands the host handles) is left
  out. The list scrolls and keeps the active row in view.
- **↑ recalls prompts** (`runtime/promptHistory.ts`): in an empty composer
  ↑ fills the last prompt you sent in this thread, ↑ again goes back, ↓
  forward and past the newest back to empty; any edit leaves history. Not in
  your own draft, with the mention or slash menu open, or during IME
  composition. Text only.
- **Mention a path** with `@` and select a file or folder. The chip contains
  the resolved path. The agent must be able to read it in its environment.
  Use **+ → Text or code file…** to include contents directly. You can
  also paste or drop files. Read each chip before sending. The text becomes
  part of the message and can later be included in a handoff. Otto rejects
  empty, binary, non-UTF-8 and oversized files and some common credential
  filenames. Check for private information yourself before sharing.
- **+ → Add workspace context…** opens the current checkout's text changes,
  other top-level structured threads in this workspace, or a Vault note.
  Choose a file, thread or note, edit the excerpt and choose **Add to
  draft**. The chip is a snapshot. Select the source again to update it.
  For a shortcut, end the draft with `@git:diff`, `@thread:ID` or `@vault`
  and press Send to open review. Cancel keeps the draft. Adding replaces
  the trailing shortcut with a chip. Review the draft and send when ready.
  Thread excerpts include up to 12 completed messages since the last
  session boundary. Attachments and internal tool steps are omitted.
- **Images and PDFs** use the agent's attachment support. If the destination
  changes and can no longer take a file or use Plan, the composer keeps the
  draft and explains the conflict. Remove the file, leave Plan, or cancel
  the switch. Model, effort and access track the live session. Your own
  changes to a draft take precedence until the message is accepted.
- **Terminal selection → Add to chat** (`TerminalAddToChat.svelte`): select
  text in the **Terminal** under the conversation and a
  small **Add to chat** button attaches it to the focused structured
  thread's draft as a "Terminal · N lines" chip (sent as "Terminal output"
  context). Nothing is sent and the draft stays.
- **Notices above the composer** show one quiet line at a time (an urgent
  one always shows); the rest fold into "N more: …" (`runtime/banners.ts`).
  On a phone on its side or with the on-screen keyboard up, every quiet
  notice (the queue strip too) folds into that one line, and a pane under
  420 px tall gets a one-row input with tighter padding, so the latest
  message stays in sight (the timeline keeps following the bottom as the
  keyboard opens).
- **Context meter** (`RuntimeContextMeter.svelte`, `contextMeter.ts`): a
  small ring beside the model chip once the provider has reported how full
  the context window is (`ProviderThread.context_usage`, pushed with
  `provider_thread.updated`, no polling). It shows the percent from 80 %
  (`--warning`) and turns `--danger` at 95 %. Its menu names the tokens and,
  when the agent publishes a `compact` command, offers **Compact the
  conversation** (types `/compact` into the composer; nothing is sent). The
  side panel's foot has the same **Context** row. Providers that report a window:
  Claude Code (the result frame's `modelUsage[model].contextWindow`), Codex
  (`thread/tokenUsage/updated` `modelContextWindow`), ACP agents (agy,
  Grok, opencode, Muse) when they send `usage_update`, pi
  (`context_window`). Until one does, there is no meter.
- **Usage limit as a state** (`usageLimit.ts`, `RuntimeUsageLimit.svelte`,
  `runtime/usage_hook/resume_at.rs`): a turn that failed on the provider's
  usage limit reads **Limited** (sidebar, ⌘K switcher, side panel; ⌘K ranks it
  with Failed) and the composer has ONE line, *"Codex limit reached · resets
  14:00"*, with **Resume at reset** and **Continue with <other provider>**
  (arms the provider switch). The reset time comes from the provider's own
  words (Claude's `…limit reached|<epoch>` / "resets 3pm", Codex "try again
  in 2 hours", Google's "retry in 41s", an ISO time) or else the Usage meter's
  limits snapshot (the shared 60 s visible-only poller, mounted only while
  the line shows and the error does not say); unknown → the line says
  *reset time unknown* and offers only the switch. **Resume at reset** calls
  `POST /runtime-sessions/{id}/resume-at`: the daemon keeps the time in the
  thread's `meta.resume_at` (every client sees *"resumes at 14:00 · Cancel"*
  live), sleeps until then and sends one short continue, unless it was
  cancelled, the thread was closed or its last turn no longer ended on the
  limit. Stop (a family Stop too) and any new message — a provider switch,
  a fresh start — cancel it. A daemon restart re-arms it (`recover`). Detection: Codex's
  structured `usageLimitExceeded`, and for Claude, ACP agents and pi
  their limit text ("usage limit", "rate limit", "quota", "429",
  `RESOURCE_EXHAUSTED`), the same lists the daemon's `error_class` uses.

**Context chips and tool images.** Review conversations and selected diff files, hunks or lines become removable
chips above the runtime composer. Selecting the same item again updates its
chip in place. The existing draft text stays untouched; selection neither
sends a message nor adds an instruction to fix anything. Tap/click a chip to
read its full content, or remove it before sending. On a phone, adding context
closes the inspector and returns focus to the composer. Thread switches discard
late inspector responses so a previous thread's selection cannot enter another
draft. Context is attributed and assembled with your text only when you send.

Expand a tool row to see image previews alongside its text and structured
result. Claude/MCP, Codex MCP and ACP/OpenCode results retain supported inline
PNG, JPEG, GIF and WebP images: at most four, 1 MiB decoded per image and 2 MiB
total per result. Click or tap a thumbnail to enlarge it; Escape or Close returns
to the thumbnail. Unsupported, malformed, remote-only or over-limit images
produce an omission notice. Otto does not fetch tool image URLs or render
HTML/SVG as previews. Images remain available in stored runtime history.

**Recoverable drafts.** The composer saves unsent text, attachments, selected review/diff context,
model, reasoning effort, access mode, the **Next message starts fresh**
choice and an armed provider switch to the daemon's SQLite state, scoped to your user, workspace and
thread. It does not store them in browser local storage. The composer
says nothing while saving works and shows **Draft not saved · Retry** when it
fails; recovery never sends a
message automatically. You can type while a draft loads, but send waits for
recovery. A late load preserves edits made in the meantime.

If saving fails, the draft remains on screen with **Draft not saved** and
**Retry**. When another window has saved a competing version, automatic writes
stop. **Retry** explicitly saves this window's version against the latest
revision; it does not merge competing text. Wait for **Saved** before relying
on recovery after closing the app. A failed send retains the draft. An accepted
send or queued message removes only the submitted content, preserving edits or
attachments added during the request. The session reports the settings
actually applied. A setting the agent declined is no longer sent on every
subsequent message.

**Resend** replays a refused message only while the restored draft still
matches it. After changing the message, context, attachments, account or
permissions, use **Send** to submit the visible draft.

Draft limits are explicit, without silent truncation:

| Limit | Value |
|---|---|
| Text | 1 MiB |
| Attachments | 20; PNG, JPEG, GIF, WebP or PDF, up to 10 MiB decoded each and 16 MiB decoded in total per message |
| Context | 32 chips, up to 128 KiB text per chip |
| Text and code files | Up to 128 KiB each and 512 KiB combined, counted as context |
| Whole draft | 24 MiB serialized, including base64 attachments |
| Per person, per workspace | 64 MiB and 128 drafts with unsent content |
| Retention | 30 days since the last save; expiry also removes attachments and preferences |

The composer refuses a file that would pass the per-file or per-message
attachment limit and says which limit, under the composer; the files already
attached stay. A draft the daemon refuses for its size shows the daemon's
reason with **Retry**, and is not uploaded again until it gets smaller.
Attachment support at send time still depends on the provider. To resolve a
size error, remove an attachment, choose a smaller diff excerpt, or clear an
older draft, then Retry. Preference-only drafts do not use a nonempty-draft
slot. Deleting a thread deletes its saved draft.

**Start fresh in the same thread.** Enter `/clear` to arm **Next message starts fresh**; **Cancel** disarms it.
Nothing is sent or stopped by arming it. Your next accepted message starts a
new provider conversation in the same visible thread, with a **New session**
divider. Earlier messages remain readable, but the new agent conversation has
no memory of them unless you include that context. The thread, folder,
workspace and files remain the same. `/new` still opens a different thread.

**Recover a conversation.** If resume fails or the agent runs out of
context, choose **Start fresh…** on the error. You can also use **+ →
Start fresh with recent messages…** when idle. Review or edit the excerpt,
then choose **Add to draft**. It includes up to 12 loaded messages from
completed turns since the last handoff or reset. It omits media, tools,
reasoning and unfinished messages. To skip the excerpt, choose **Start fresh**.
An empty composer can also restore the failed request and its attachments.
Check the resulting draft and send it yourself. **Cancel** beside the
fresh-start notice disarms the reset. Remove the excerpt chip separately.

Fresh sends require no active turn, background work, queued messages or pending
requests. Finish or stop that work, answer or skip requests, and send or remove
queued messages before retrying. A closed idle thread can start fresh directly.
If initialization or local prompt validation fails, no divider is added, the
previous provider identity is restored for resume, and the draft stays armed.

## Subagents and other providers

- **Subagents** are threads a thread started: the agent's own (a
  provider's subagent such as Claude's Task, or `otto.thread_open`) or yours through
  **Delegate to…** (the people icon, or `@cod`, `@opus` in the composer).
  Each one gets your message and a short summary of the conversation; its
  answer comes back to the thread's agent (or to you with **Answer to me
  only**). A turn's subagents are one timeline row ("3 subagents · 2
  working"), the line under the timeline reads "Waiting on 2 subagents ·
  **Stop**", and the side panel's foot lists them. Stop stops the thread and all
  of its subagents. Their status words are always Working · Needs you · Done
  · Failed · Stopped. **Open** puts one in the right panel's **Subagent** tab
  (⌘-click: the main view; Settings › Threads changes the default). See
  [Threads inside a thread](threads-structured-runtime.md#threads-inside-a-thread).
- **Continue with another provider.** The model chip lists the thread's own provider and, below a divider, every
  other provider that is enabled and installed (named accounts too). Browsing
  one changes nothing; picking one of its models (or **Default model**) arms the
  switch. The composer names the destination and says recent history will
  travel with the message. Nothing is sent or stopped by arming it.
  Choosing `/clear` at the same time requires a decision. Cancel the switch
  to stay with the current agent and start fresh, or choose **Keep history**
  to continue on the new agent.

  If the first message would carry history, use an ordinary message before
  running the new agent's slash commands. Otto leaves the switch armed if
  you try a command such as `/compact` first. To run it here, cancel the switch.
  
  Your next accepted message continues the same thread (id, sidebar row,
  folder, worktree, files, draft) on the new provider. The timeline shows a
  **Context handoff · Claude Code → Codex** divider; open it to read what was
  handed over and how much was left out. The new provider's first prompt is
  that block followed by your message, whole. The block holds whole turns,
  newest first, within about 16,000 tokens (never cut mid-message): your
  messages, the agent's final answers, the files each turn changed, a count of
  its tool calls (tool output is not replayed) and an open plan. Earlier images
  are not handed over, and the divider says how many were left. History before a
  plain **/clear** is not handed over.
  
  The rules are the fresh-start rules: no active turn, background work, queued
  messages or pending requests (the refusal names which one and how to clear
  it). If the new provider fails to start or refuses the message, no divider is
  added, the thread stays on the provider it ran (its conversation resumes), the
  draft stays armed and the reason shows above the composer. MCP servers,
  access mode, model defaults, sandbox and usage are set up for the new provider
  as for a new thread. The chip and the title glyph show the
  provider the thread runs on now. Switching back is another handoff: a fresh
  conversation on that provider, never a resume of the old one.
- **Compare models.** In the new-thread stage turn on **Compare models**
  beside the agent chip. Choose 2–10 workers or use **Repeat last** to run
  the same model, effort and login independently. Each gets a read-only
  thread under the first one in the sidebar. The strip switches between
  workers, with up to four panes open at once. The pane strip reads **Compare models · *title***: chips "2 · Opus",
  **Ask every model…** (a sheet that says which stopped models it restarts),
  **Compare answers** (disabled, with its reason, until a model has answered
  and none is working; the caret picks the model that compares), **Stop all**
  while one works and **Continue with this answer** (opens the new-thread
  stage with the quoted answer; nothing is sent). Pane headers read "2 · Opus
  · High". On a phone or with more than four workers, the strip is a one-tap
  switcher with a **Compare ▾** menu. The thread's ⋯ holds **Open side by side**, **Ask every model…** and
  **Compare answers with ▸** (`runtime/PaneStrip.svelte`,
  `runtime/paneStrip.ts`, `runtime/councilStore.svelte.ts`).

## Threads that Workflows run

A workflow's agent steps, a review's reviewers and summarizer, and a goal's
Work and Check turns run on this same runtime as **engine threads** — but
they are not yours to steer, so they are kept out of this page:

- **Not in any list here.** An engine thread (its `meta.source` is
  `workflow`, `review` or `review_summarizer`) is left out of every Threads
  list — the inbox, History, the ⌘K thread list — and so is each sub-thread
  its agent opens. You read one on its run's page — **Workflows → a run → a step
  → Conversation** — where it is embedded **read-only**: no composer, no
  **Open in Threads**; its approval and question cards stay answerable.
- **Sub-threads.** A step's agent can open sub-threads like any thread
  (`otto.thread_open`, or its provider's own subagents), at most **4** open at
  a time and none while the Mac is critically short of memory. They inherit
  the step's run, show as rows under the step, and are closed with it.
  `otto.thread_close` with `remove: true` deletes a sub-thread the agent
  opened once it has answered (see
  [Threads inside a thread](threads-structured-runtime.md#threads-inside-a-thread)).
- **Closed and removed by the run, not by you.** A step's thread is closed
  when the step settles and kept for **24 hours** after a successful run,
  **7 days** after a failed or canceled one (two settings); then the daemon
  deletes it and the run keeps a summary. Your own threads are never touched
  by this.
- **They count at the machine.** An engine thread's agent is counted at the
  same machine admission gate as every other agent Otto runs; a step waits
  there for its place, and its run page says why.

How a step runs on a thread, the retention settings and the runner switch:
[Workflows](./workflows.md#how-an-agent-step-runs).

## Threads of a Factory run

Flows start and are followed in [Factory](./factory.md), not here. The threads
a run opens still are threads you can read and write to, so they stay in the
list, out of the way:

- **One group.** A run's lead thread and its workers fold into **Factory
  runs**, closed by default, never among your own threads or in History. Runs
  keep their place, newest started first. A run that waits for
  you says **Needs you** on its lead thread, opens the group and stays in the
  **Needs you** filter; a failed one says **Failed**. Folded, the group says
  how many runs need you, else how many failed.
- **One line.** The thread shows which run it is part of, the run's status and
  **Open in Factory**.
- **Send to Factory.** On the new-thread stage, **+ → Send to Factory…** opens
  a new work item with your draft, attachments and folder. A draft that starts
  with a flow's shortcut (`/feat …`) offers the same with that flow picked, and
  Enter asks before it starts as a plain thread. Typing `/` lists the
  workspace's flow shortcuts under **Send to Factory**. In a running thread
  choosing one opens the new work item, and sending `/feat …` asks first. A
  shortcut Otto or the agent already uses (`/review`) stays theirs. The draft
  can't go while an attachment is still being read.

## Approvals

- **Attention dock.** What the agent waits on — an approval, a question form
  or a secret request — sits in one dock directly above the composer
  (`runtime/RuntimeAttentionDock.svelte`, model `runtime/attentionDock.ts`),
  with its live controls; the timeline row only records the request
  ("Waiting for your approval · Answer", which jumps to the dock). Several
  requests step with ‹ / › ("1 of 3"). From an empty composer **⌘↵** allows once
  and **⌘⌫** denies. The dock is capped to a share of its pane (45 % with a
  mouse, 60 % on touch) and never pushes the composer off screen.
- **The buttons** are the same everywhere — a provider's approval, a
  subagent's ("Approval needed from *title*", answered in the parent),
  an MCP server's ask, an ACP agent's: **Allow once**, **Always allow**,
  **Deny**, **Always deny** (the "always" ones only when offered), anything
  else under More (`runtime/approvalOptions.ts`). The timeline records the
  outcome (Denied, Withdrawn by Claude, Expired).
- **In the inbox** any of them makes the thread **Approval** and lifts it out
  of Working (see *Inbox*).

**Questions.** A supported provider question appears in the attention dock under **Needs your answer**, separately
from permission approvals. Choose one option, several options, or type an
answer according to the form. **Other** (with a text box) appears where free text
is allowed. **Send answer** replies to that request; it does not send a normal
chat message or approve a tool. Required answers and offered values are checked
before sending. **Skip question** dismisses the request without granting a
permission. Completed or skipped requests remain under **Previous questions**.

Supported forms are Claude `AskUserQuestion`, Codex
`item/tool/requestUserInput`, and session-scoped ACP `elicitation/create` forms
from providers that emit them (including the Grok/opencode transport).
ACP support is limited to flat text and string-choice fields, including
multiple choices. Numeric/boolean fields, nested forms, validation constraints,
URL/auth/request-scoped elicitations and secret questions are refused explicitly.
The pi and Antigravity adapters do not provide typed question forms.

Several questions can remain open and be answered independently. A provider
withdrawal, Stop or close makes the affected requests no longer answerable. A
daemon restart does not: with session persistence on (the default) the agent
keeps running and its open questions and approvals stay answerable
([how](threads-structured-runtime.md#4-history-replay-and-restarts)). Only an
agent that did not survive the restart must ask again; an old card cannot
answer a new process's request.

**Secrets.** An agent that needs a token or a password calls `otto.request_secret`
(`otto_request_secret` in a session; on by default). A card appears above
the thread's composer, for the thread's owner only: **The agent asks for a
secret: …**, a password field, **Send** and **Decline** (a refusal to share, not a permission decision). The value goes only
into that tool call's result. It is never put in the composer, a draft, the
timeline or Otto's database: the request lives in the daemon's memory for up
to about 3 minutes, and the thread masks the value as `••••••` in everything
it shows or stores afterwards (values shorter than 4 characters are not
masked). A request raised or answered while this window had no connection
shows, or goes, when it is back. The agent CLI's own transcript on disk still records the tool
result, as it does for any tool. Threads only (T3 Code #15907, #30257).

## Side panel and git

- **One git action** (`ThreadGitSteps`) sits in the header and follows the
  checkout's state (**Commit…** → **Push** / **Publish branch** → **Create
  PR** → **PR #N**; the chevron beside it holds all three; push asks where
  it goes first and Create PR uses the Git sheet that names the destination;
  it hides when there is nothing to do — no changes, nothing to push, no PR
  to create).
- **Thread details** (`ThreadDetailsCard`) are the rows at the foot of the
  side panel: the **Folder** with **Open in ▾** (Files, Git, a terminal
  thread, copy path, and the folder's **project scripts**: run one, add one,
  remove one), **Context** and **Subagents** ("None" when there are none). On
  a phone, a tablet or a short window the branch, the git action and
  **Changes +N −M** are listed there too. **Subagents** ("Subagents · 1 needs you · 1 working"): the thread it works under
  first ("↑ parent") when it is itself a subagent, each running subagent
  with its agent's glyph, status word (Working · Needs you · Done · Failed ·
  Stopped), elapsed time and **Stop**, and the rest under **Previous · N**. A
  row with its own thread opens it (on a phone the drawer gives way);
  a turn's own subagent opens its row. Background commands and
  timers stay in the right panel's Background tasks. It works the same for
  terminal threads (folder, git, their subagents).
- ⋯ › View › **Thread details** folds the foot to one line and opens it
  again, on this device; it opens the panel first when that is closed. The
  **Files** tab leaves the foot out, so a file has the full height.
- **Ready-to-work worktree** (`otto-git/src/worktree_ready.rs`,
  `worktreeReady.ts`): a `.worktreeinclude` at the repo root names, in
  gitignore patterns, the untracked or ignored files a new worktree gets.
  They are copied from the MAIN checkout (`.env`, local config; at most
  100 MB in all, the rest is named in a toast with why); the patterns after a
  `[clone]` line (dependency folders) are cloned copy-on-write (`cp -c`,
  APFS clonefile) or, only when the disk cannot clone, symlinked to the main
  checkout (the toast says which). Git itself matches the patterns
  (`ls-files --others --ignored --directory`), so nothing outside the
  checkout and no symlink is ever followed. Example:

  ```
  .env
  config/local.json
  [clone]
  node_modules/
  ```

  A repository's **worktree setup** (Details › Open in › **Worktree setup**:
  one of the project's scripts or another command) is kept on the daemon
  (setting `worktree_setup`, by main checkout), so a worktree made from the
  phone runs it too. After the worktree is made the progress line reads
  *Setting up: npm ci · <its latest output line>* (streamed, at most once a
  second); a failure shows inline (*Setup "npm ci" failed (exit
  1): …*) with **Retry** (runs only the setup again) and **Start without
  setup**; the message is never lost. It runs before any provider starts, so
  it is the same for every agent.

**The side panel** has four tabs: **Changes**, **Files**, **Browser** and
**More**. More lists Side chat, Pull request, Flow Monitor, Background tasks,
Connections and MCP servers; each opens in place, with a back button to the
list. The panel opens with the Side panel button or ⌘J. A filled right
edge on the button means the panel is open. Follow a file link, close the
panel and use the same button or shortcut to return to the file. The folder
appears beside Files and the selected tab shows the filename. Use the folder
button to browse nearby files.

For the workspace tools shared with other pages, choose **⋯ → View → Workspace
tools**. The Side panel button now controls those tools. Choose **⋯ → View →
Thread panel** or follow another file link to switch back.

While the **More** list has focus, press the letter beside a row (or F, C, B) to open it.

- **Background tasks** (structured threads, hidden when there are none):
  the thread's commands and timers — running first with their elapsed
  time, the last finished under one "N finished" line
  (`runtime/agentTasks.ts`, `ThreadAgentsTasks.svelte`). Subagents are not
  listed here: they are the timeline's subagent row, the waiting line, the
  attention dock and the details' Subagents section (see
  threads-structured-runtime.md "Threads inside a thread"). The strip
  above the composer names one background task or counts several ("2
  background tasks"); tapping it opens this section.
- **Subagent** tab: a subagent opened from its row while the parent stays
  put (⌘-click: the main view instead).
- **Files** (key **F** in More). A file link opens the document
  directly. **Browse files** shows the project tree. Use Up and Down to
  move, Right to expand, Left to collapse and Enter to open. The tree's
  **Folder actions** menu lets you choose a folder or type a path. Selecting
  a file in the tree opens a preview tab. Pin it from **File actions** to
  keep it through the next selection. Links from messages are pinned
  automatically. Tabs belong to the current machine, project and thread.
  Use Left and Right on the tab strip, Delete to close a file and Escape
  to leave the panel. Markdown and HTML switch between preview and source.
  HTML previews disable scripts. When an agent or an editor writes the open
  file, its new content appears within a few seconds (`GET /fs/stat` names
  the file's version). Your place stays; while you have text selected in a
  preview, the new content waits. An HTML or PDF preview would start again
  from the top, so it stays as it is and a line above it says **This file
  changed** with **Reload**. A deleted file keeps what was read.
  Source accepts `file:line:column` links,
  keeps code left to right and shares **Wrap lines** with Changes and Git.
  To review the design later, choose **File actions → Save mockup to
  Scratches** on an HTML or ZIP tab. For linked pages and local assets,
  choose **Save folder as a mockup ZIP…** on an HTML tab. Both open
  [the preview in Scratches](./scratches.md#review-mockups-on-another-computer)
  with a single saved file, a page link and private comments.
  **File actions → Insert @file into composer** adds the reference at your
  cursor. A structured thread also gets a removable path context item.
- **Changes** (key **C**; was "Diff"): Working-tree staged/unstaged status + Unified/Split git diff
  viewer. When the branch is ahead of its upstream, a **Not committed ·
  Unpushed N** switch reviews the local commits a push or Create PR would
  send — all of them as one range (`range:<upstream>...HEAD`) or one commit
  at a time (`commit:<sha>`), newest 50. The panel's one row
  has the counts and Refresh; side by side, Wrap lines, next file and hunk and
  **Add file diff to chat** join it while the pointer or the keyboard focus is
  in the panel (always on touch). Each part is named by its lines ("Lines 3 to
  10"). **Add file diff to chat**, **Add
  hunk to chat**, or a line-number button attaches exactly that selection
  to the focused runtime thread's draft, with old/new line numbers.
  A nested checkout is verified from the thread's folder. Switching split
  panes resets the selected commit and file. Edits on disk update the
  list and open file automatically. While you write a new line note,
  Changes holds the quoted lines steady until you save or cancel it.
- **Pull request:** The branch's open PR and its review conversations,
  including replies and outdated/resolved markers. **Add to chat** attaches
  a conversation with its author, PR URL and file/line location. While it is
  on screen Otto asks the forge again every 2 minutes, as it does for the
  **Pull requests** list; a pull request merged meanwhile stays, marked merged.
- **Side chat:** ask about the focused thread without interrupting it —
  `/btw <question>` in its composer, the thread ⋯ menu, or this tab. The
  side chat is a normal agent session tagged `meta.side_of = <main id>`
  (hidden from the thread lists), started in Plan mode with the same
  harness/model, and seeded with the main thread's last 8 turns, folder,
  branch and uncommitted files. **Open as thread** clears the tag and opens
  it beside the main thread; **Dismiss** archives it. In Agents, `/btw` is
  passed to the CLI unchanged.
- **Connections** (offered once the thread has database activity):
  Workspace DB/SSH connections, live `db_mcp_activity` stream whenever an
  agent executes `otto_db_query`, and **Open side-by-side** to launch
  Database Explorer in Otto's split pane.
- Session-to-session messages, broadcasts, opening a related thread beside
  and **Start a room** live in ⋯ › **Send to another thread…**
  (`POST /sessions/{id}/message` with `from_session_id` for a terminal
  thread); the thread's subagents are listed at the foot of the side panel.

## Review notes

In **Changes** (`ThreadChangesTab.svelte`, `runtime/reviewNotes.ts`,
`DiffNote*.svelte`, `DiffReviewBar.svelte`):

- In Changes (uncommitted, the unpushed range or one commit), a line number
  starts a note; ⇧-click another line in the same hunk for a range.
- Unfinished text stays on this device when you switch panes or reload.
  Choose **Continue note** to recover the original quoted lines, even if
  the file has changed. Selecting the same lines also restores the text
  when they still match. **Cancel** discards that unfinished text.
- Notes show under their last line and in one **Review · N notes** bar,
  with **Send to agent** and **Clear**, and Edit / Resolve / Delete on
  each note.
- **Send to agent** sends the saved drafts to the focused thread in one
  message. Each includes the file, new and old line numbers, quoted lines
  and comment. Unfinished edits stay private until you save them.
- **Add to message** attaches the review to your composer. The notes read
  **In message** until the daemon accepts the message. Removing that chip
  or editing an attached note returns the group to **Draft** so the
  original comment cannot be sent alongside its correction.
- After sending, notes read **Sent** and can be resolved. A note whose
  lines are gone from its file's diff (the agent changed them) reads
  **Outdated**; it is not removed.
- With nothing typed, the note box can still add the lines as plain
  context.
- Notes are kept per thread on this device (localStorage, newest 50
  threads × 200 notes). The daemon draft's context items have no field
  for a note's state.
- On a phone the note box is a sheet above the keyboard.

## MCP and ACP

- **⋯ › MCP servers** (`runtime/RuntimeMcpServers.svelte`) lists every
  server the thread's agent has — Otto's tools, this workspace's servers, the
  agent's own config — each with a word (Connected, Added, Needs sign-in,
  Failed, Disabled, Not supported) and why when it is not connected.
- **A governed tool call holds for you** (`otto-mcp` `approval_wait`): it
  asks in the attention dock and goes on as soon as you answer; nothing has to
  be retried. Otto's reversible tools also offer **Always allow in this
  workspace**. An MCP server's question shows in the same place.
- Turning a server on or off while the agent runs shows **MCP servers
  changed · Restart agent to apply**; the conversation continues.
- **ACP agents** (Antigravity, Grok, opencode, Muse) answer
  session-scoped `elicitation/create` forms with flat text and string-choice
  fields (see *Approvals › Questions*), report their context window through
  `usage_update`, and only queue mid-turn messages unless they have the
  `steer` capability (Grok and Antigravity support it).

## Phone and tablet

Threads is the main way to steer agents on the Mac from a phone, so the page
keeps the conversation readable and the composer usable with the on-screen
keyboard up, upright and on its side.

- **One header row.** On a phone (upright or on its side) and on a tablet the
  shell's own top bar steps aside on Threads; the Threads header is the only
  row: thread list, the thread's title, right panel and ⋯. On a phone on its
  side it also holds **Open navigator** (the Navigator drawer carries the
  bell), the row is 40 px, and the thread list is a drawer. Upright, Otto's
  modules are in the bottom bar.
- **The keyboard** (`lib/viewportFit.ts`, `lib/stores/keyboard.svelte.ts`).
  Otto decides "the keyboard is open" once for every page: a text field has
  focus and the visible viewport dropped well below the keyboard-free height
  at this width (iOS shrinks only the visual viewport; Android is told to do
  the same through `interactive-widget=resizes-visual`, and an older
  "resizes-content" Android is measured against the tallest height seen at
  that width). While it is open, `html[data-kb="open"]` hides the bottom bar
  (and the Agents action bar) on every page and `--kb-h` holds its height.
- **Typing in a thread** folds what the reply does not need, the least needed
  first (`threadsTyping.ts`): under 560 px of visible height the terminal
  drawer; under 420 px the plan line and the queued-messages fold; under
  340 px (a phone on its side, an iPhone SE) the header row, and the composer
  becomes one row — text, attach, Stop/Send — with the attention dock showing
  its one-line head while the caret is in the composer. Everything returns
  when the keyboard closes. The composer never leaves the screen: the notices
  and the dock shrink (and scroll inside) first, the timeline keeps at least
  a one-line peek, and a timeline that was following the latest message stays
  at its end as the screen shrinks.
- **Composer at 375 px**: one foot row — Send/Stop, attach, ask-agent, the
  model chip (truncated, never below ~5 letters) and the access mode as its
  icon (its name stays in the label and the menu).
- **Code blocks wrap** on a phone (upright or on its side); the block's
  **Wrap** button turns wrapping off. Diffs keep one line per line and scroll
  sideways — their +/− column is the meaning — and fenced ```` ```diff ````
  blocks show added / removed lines in green / red in both themes.
- **iPad**: Otto's navigator folds to its icon rail while Threads is open
  (`pageChrome.foldNav`; expanding the rail brings it back) and the thread
  list is a column beside the conversation; the right panel stays a drawer.
  Other pages keep the tablet's navigator column.
- **Safe areas**: the installed app draws under the status bar and notch
  (`viewport-fit=cover`); the shell pads each edge once from
  `--safe-top/-bottom/-start/-end` (`app.css`), the bottom bar pads the home
  indicator, and nothing is added above an open keyboard.
- **Menus** are an opaque surface on touch screens, so the conversation never
  shows through a ⋯ menu.

## Settings

**Settings › Threads** (General, this device; `ThreadsSettings.svelte`):
  - While the agent works, Enter: Queue / Steer.
  - Tool calls: Show all / Hide successful / Hide all.
  - Open a subagent in: side panel / main view (`threadPrefs.subagentIn`,
    read by the subagent views).
  - Group the sidebar by project.
  - Show the thread's details in the side panel.

  The toolbar ⋯ › View switches the same prefs.

## Shortcuts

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
| `⌃⇧P` | Turn Plan mode on or off |
| `↑` / `↓` | In an empty composer: earlier / later prompts you sent in this thread |
| `⌥↑` / `⌥↓` | In a long thread: previous / next message of yours (not while typing) |
| `⌘F` | Find in the thread, older loaded messages included |

The same rows are in the **Threads** table of the keyboard-shortcuts guide
and the `?` sheet.

## API and WebSocket surface

- `GET /api/v1/sessions/{id}/transcript` (`?sub=<subagentId>` supported for
  Claude and Antigravity subagents)
- `POST /api/v1/sessions/{id}/message` (optional `from_session_id` records
  structured sender attribution on the workspace trail)
- `GET /api/v1/fs/tree`, `GET /api/v1/fs/read`, `GET /api/v1/fs/raw`
  (workspace-confined binary image streaming with `Content-Security-Policy:
  default-src 'none'` + `X-Content-Type-Options: nosniff`)
- WebSocket event `db_mcp_activity` (`connection_id`, `session_id`,
  `session_title`, `tool`, `sql`, `status`, `row_count`, `duration_ms`,
  `columns`, `rows_preview`)

For structured threads, the corresponding routes are
`GET/PUT /api/v1/runtime-sessions/{id}/draft`,
`POST /api/v1/runtime-sessions/{id}/prompt` (`fresh_context?`), and
`POST /api/v1/runtime-sessions/{id}/requests/{request_id}` (question answers,
skip/cancel, or permission decisions). Live state and replay use
`agent_runtime_event` and `GET /api/v1/runtime-sessions/{id}/events`.
See the [runtime guide](threads-structured-runtime.md) and authoritative
[API](../contracts/api.md) / [WebSocket](../contracts/ws.md) contracts for wire
shapes and authorization.
