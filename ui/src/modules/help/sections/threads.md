---
id: threads
title: Threads
group: Work
route: threads
summary: Run Claude Code, Codex, Antigravity and other agents as conversations in an inbox — approvals, subagents, compared models, git and review notes in one place.
---

## What it's for

Threads (Experimental) is a conversation-first workspace for coding agents. It sits beside the terminal-first **Agents** page: the same agents, read as chats, in one list by workspace, with the thread's folder, branch, changes and subagents one glance away.

## What changed in this release

- The list is the same as in Agents: threads sit under their workspace and **keep their place**. Only the icon and the line under the title change when an agent starts, stops or asks.
- One set of words everywhere: subagents are **Working · Needs you · Done · Failed · Stopped**, compared models are "**2 compared**", approvals are **Allow once · Always allow · Deny · Always deny**.
- **One side panel** with Changes, Files, Browser and More, and the folder, context and subagents at its foot. The next git step is in the header.
- A calmer composer, a **context meter**, **Resume at reset**, ready-to-work worktrees, **review notes** and a **minimap**.
- An MCP tool that needs your approval waits for your answer instead of failing.

## Getting started

1. Open **Threads** in the **Work** group of the sidebar (or press `⌘K` and run **Go to Threads**).
2. If you see **What should we build?**, the composer is ready. If a conversation is open, choose **New thread**. Check the folder and use the agent button to pick an agent and model. Type your opening prompt.
3. To keep work separate in a Git repository, choose **New worktree** from the checkout menu. When you send, Otto creates a branch and worktree and starts the thread there.
4. Press `⌘K` in Threads: it opens on your threads, what needs you first. `↵` opens one, `⌘↵` opens it beside the current one.
5. `⌘`-click a thread (or choose **Open beside**) to read up to 4 threads side by side in **Split** or **Grid**.

## Everything it can do

**Inbox**
- **One list**, by workspace, newest first. Rows never move by themselves. Press **needs you** or **working** above the list to see only those threads, and again to see all.
- **Each row says it in a word**: **Needs you**, **Working**, **Failed**, **Done** or **Idle**, under the title, and then what it is about: "Needs you: wants to run make", "Working: editing files, 4 min", "Idle: finished 2 min ago". A bell marks a thread that waits for you.
- A thread with anything waiting on you — its agent's approval, an MCP server's question or a subagent's approval — reads **Needs you** and counts under **needs you** straight away.
- **Pinned** keeps key threads on top. A thread stays **Working** while the background agents it started are still running. **History** keeps threads you moved there, also while they work, and closed ones.
- The **filter menu** beside the search also has **Select threads**, **Add project…**, **Pull requests**, **Threads settings…**, **Usage…**, refresh and **Hide Threads**. On a phone they are in ⋯.
- **Group by project** (the filter menu) shows a folder per project instead. Otto remembers it on this device.
- **Undo**: pinning, moving to History and dismissing a side chat happen at once. The notice offers **Undo** for 5 seconds, or press **⌘Z** outside a text field.
- **Usage meter**: the footer shows how much of the focused agent's tightest plan limit is used (for example **5h 62%**). It turns amber at 80 % and red at 95 %. Hover it to see every limit and when it resets; click it to open Usage.
- Pins, History and what you have seen follow you: pin on the Mac and the phone shows it pinned straight away.
- Subagents fold under their thread ("2 subagents", or "2 compared" for compared models); when one needs you, the thread's word becomes **Needs you**.

**Thread**
- The top bar: the thread list, the title (double-click or `F2` renames) with its folder and branch, the next git step, the side panel and ⋯ (rename, pin, search, **Send to another thread…**, Continue on phone, Move to History, end, **View**).
- Full GitHub-flavored Markdown, syntax-highlighted code blocks, inline workspace/local image thumbnails with zoomable lightbox, and expandable **Thinking** blocks (including full reasoning prose on Antigravity sessions).
- One centred reading column: your message on the right, the agent's answer as prose. A finished turn's steps fold into one line ("Worked for 2 min 13 s · ran 4 commands"); failures, approvals and questions never fold.
- A turn that changed files ends with a card: "3 changed files +6 −2". Open it for the file list with each file's +/−; **Open diff** (or a file) opens the **Changes** panel on that file.
- Select text in an answer and **Quote** adds it to your message. `⌘F` finds in the whole thread.
- **Minimap**: a long thread (6+ of your messages) has a rail of ticks at the column's edge, one per message you sent. Click to jump, `⌥↑` / `⌥↓` to step; on a phone, ⋯ › **Jump to…**.
- The toolbar ⋯ › **View** › **Tool calls**: *show all* (default), *hide successful* or *hide all*. Failures, approvals, questions and replies always show.
- **Split** and **Grid** show 2–4 threads with a strip of their states and **Message every pane…**.
- **⋯ › Terminal** opens a shell under the conversation: **This thread** has its own, **Folder** is shared by the folder's threads. Select text in it and **Add to chat** attaches it to your message (nothing is sent).

**Composer**
- **The composer**: **+** attaches a file, mentions a file or agent, turns on **Plan mode** or changes the thread's access; the one button says what it will do: **Send**, **Stop** while the agent works, or **Queue** / **Steer** when you type while it works (**↵** the default, **⌘↵** the other; set in ⋯ › **View**).
- Type `/` for Otto's commands and, under "‹Agent› commands", the agent's own commands and skills; picking one types `/name ` for you to finish.
- In an empty composer **↑** brings back the prompts you sent in this thread (**↓** goes forward).
- Type `@` to attach workspace files; paste or drop images and PDFs anywhere on the thread (a type the agent cannot take is refused by name).
- Your unsent message, attachments and choices are saved per thread and come back after a reload or restart. `/clear` makes the next message start a fresh conversation in the same thread.
- **Context meter**: the small ring beside the model chip shows how full the agent's context window is (the percent appears from 80 %). Click it for the token count and, when the agent has one, **Compact the conversation**. It only appears once the agent has reported its window.
- **Usage limit**: the thread reads **Limited** and offers **Resume at reset** (one short "continue" at the reset time, even after a restart) or **Continue with** another agent.

**Subagents and other providers**
- Just ask: "do this with a Codex subagent and a Grok subagent". The thread's agent checks which providers and models are enabled, delegates, and is woken when each one finishes.
- Or delegate yourself: **Delegate to…** (the people icon, or type `@cod`, `@opus`) adds provider chips; Send opens one subagent each. Their answers go to the thread's agent — tick **Answer to me only** to keep them with you.
- A turn's subagents are one row in the timeline: provider icons, "3 subagents · 2 working", elapsed. Open it for one row each; a row opens its full answer.
- A tool may run as long as it needs. After 45 minutes without output the thread says so once, with **Stop** next to it.
- Under the timeline: "Waiting on 2 subagents · ‹titles› · **Stop**". **Stop** (here or the composer's) stops the thread and all its subagents.
- **Open** puts a subagent in a tab on the right while the thread stays put; ⌘-click opens it in the main view. Settings ▸ Threads makes the main view the default on this device. Inside a subagent, the first line says whose subagent it is, with **Open parent**.
- **Continue with another provider**: pick another agent's model on the model chip and your next message continues the same thread there, after a **Context handoff** divider that shows what was handed over.
- **Compare models**: choose 2–10 workers beside the agent chip. **Repeat last** duplicates the previous model and login. Every worker has a read-only thread. Pick any in the strip to switch between up to four open panes. The strip above them has **Ask every model…**, **Compare answers** and **Continue with this answer**; the thread's ⋯ has **Open side by side** too.

**Approvals**
- What the agent waits on — an approval, a question, a secret — sits in one dock right above the composer. Approvals always offer **Allow once**, **Always allow**, **Deny** and **Always deny** (the "always" ones when the agent offers them), the same for a subagent's ("Approval needed from …") and an MCP server's request. From an empty composer `⌘↵` allows once and `⌘⌫` denies.
- A question form has its options, **Other** for your own words, **Send answer** and **Skip question**.
- An agent that needs a token asks for it privately: the value goes only to that tool call and is masked everywhere after.

**Side panel and git**
- The header has the one git step that comes next (**Commit…**, **Push**, **Create PR** or **PR #N**; hidden when there is nothing to do).
- The foot of the side panel holds the thread's facts: its folder (**Open in ▾**: Files, Git, a terminal, copy path, project scripts), its context and its **Subagents** — running ones with their status, time and **Stop**, earlier ones under **Previous**, and the thread it works under when it is a subagent itself.
- ⋯ › **View** › **Thread details** folds those rows away and brings them back. On a phone, tap the side panel button.
- **Ready-to-work worktrees**: a `.worktreeinclude` in the repo root lists files to copy into each new worktree (`.env`) and, after a `[clone]` line, folders to clone instantly (`node_modules/`). **Worktree setup** (side panel › Folder › Open in) runs a command such as `npm ci` first; **Retry** or **Start without setup** if it fails.
- The side panel's tabs are **Changes** (not committed yet, or the commits a push would send), **Files**, **Browser** and **More**: **Side chat** (ask about the thread without interrupting it), **Pull request** (review conversations, **Add to chat**), **Background tasks**, **Flow Monitor**, **Connections** once the thread queries a database, and **MCP servers**.

**Review notes**
- In **Changes**, click a line number (⇧-click for a range) to write a note. **Send to agent** puts every note into your message as one item; a note whose lines the agent changed reads **Outdated**.

**MCP and ACP**
- **⋯ → MCP servers** lists every server the thread's agent has (Otto's tools, this workspace's servers, the agent's own config), each with a word: Connected, Added, Needs sign-in, Failed, Disabled or Not supported, and why when it isn't connected.
- When the agent calls a tool that needs your approval, it asks right above the composer: **Allow once**, **Deny**, or (for Otto's reversible tools) **Always allow in this workspace**. The call goes on as soon as you answer; nothing has to be retried.
- An MCP server that asks you something shows its question in the same place.
- Turned a server on or off while the agent runs? The thread says **MCP servers changed** with **Restart agent to apply**; the conversation continues.
- ACP agents (Antigravity, Grok, opencode, Muse) answer simple question forms and report their context window; most of them queue a message you send mid-turn instead of steering, and the button says so.

**Phone**
- One header row: the thread list, the title, the right panel and ⋯. The composer stays above the on-screen keyboard and folds what you don't need while you type.
- Code blocks wrap; the thread's details are in the side panel, behind its button; long-press a row for its actions.

**Settings**
- **Settings › Threads** holds this device's Threads choices (Queue / Steer, tool calls, where a subagent opens, list grouping, the thread's details). The toolbar ⋯ › **View** switches the same choices.

## Keyboard shortcuts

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

## Related

- [Agents](#/walkthroughs/agents)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
- [Phone and remote](#/walkthroughs/phone-and-remote)
