---
id: settings
title: Settings
group: Basics
route: settings
summary: Every preference, account, integration and admin control in Otto, grouped into General, Integrations, Agents, System and People.
---
## What it's for

Settings is where you shape how Otto looks and behaves on this device, connect
the accounts Otto works with (Git, Jira, Linear, Slack, Telegram), tune how
agents are launched and what context they get, and — if you administer Otto —
run the daemon, manage people and access, read logs and take backups.

The left column lists the panes in five groups. You only see the panes your role
can open: admin-only panes are hidden rather than shown disabled.

## Getting started

1. Open Settings with **⌘,**, the gear at the bottom of the sidebar, or
   **Go to Settings** in ⌘K. The default pane is **Appearance**.
2. Pick a pane in the left column. Each pane has its own address
   (`#/settings/<pane>`), so Back and Forward work between panes.
3. Most panes save as you change them. Forms with several fields (Providers,
   Workspace context, Self-Improvement, Assistant, Daemon) have a **Save** button.
4. Choose **⋯ → Close settings** or press **⌘⇧←** to return to the previous
   page, or to Agents if there is no previous page. If Settings opened as a
   sheet, use its close button.

Search for **Terminal font** or **Terminal font size** in Settings or ⌘K
and press Enter to focus the control. The links
`#/settings/appearance/terminal-font` and
`#/settings/appearance/terminal-font-size` open the same controls. If another
Settings form is open, choose **Back to Settings** to return with your edits
and filter intact. Opening a control leaves the current value unchanged.
You can also search for **Inbox spacing**, **Color scheme** or **Layout
direction**. The corresponding Appearance links end in `list-density`,
`scheme` and `direction`. When Pro Dark fixes the scheme, the link focuses
the explanation of how to switch themes.

## Everything it can do

### General

**Appearance** — saved per device
- Theme (Native, Pro Dark, Warm), scheme (Auto follows macOS, Light, Dark),
  layout direction (left-to-right or right-to-left) and a custom accent color
  with Reset.
- Backdrop behind the sidebar, toolbar and status bar: None, Subtle, or
  Wallpaper (generated, or your own photo, which stays on this device). A
  **Reduce transparency** switch makes the chrome solid; Otto also follows the
  macOS setting.
- Terminal font (System, Cousine, Menlo) and **Right-to-left text** — per-block
  bidirectional (BiDi) layout works automatically across Threads,
  Markdown and Rooms, plus a **Right-to-left text in the terminal** switch for
  Hebrew, Arabic and other RTL text in raw terminals (reloads open terminals).
- Floating bar mode: Auto, Always full, Docked or Hidden (Hidden makes ⌘K open
  the command palette sheet instead). Desktop window only.
- **Isolate sessions to this device** — show only sessions started here.
- What ending a session does: ask every time, always archive, or always
  delete.
- Database Explorer auto-vertical: per engine (MongoDB, MySQL, PostgreSQL,
  ClickHouse, Redis), open results in the Vertical view when they have more than
  N columns (1–500). On for MongoDB at 10 columns by default, off for the rest. A
  view you pick on a tab (Grid / Vertical / JSON, or ⇧⌘V) always wins.
- Sidebar: show, hide and reorder modules within their section, including
  plugin pages, and **Reset to default**. You can also drag to reorder with
  **Customize sidebar** at the bottom of the expanded sidebar.

**Session names**
- Choose the theme new agent sessions are named from, or **Numbered**
  (`claude #1`, `codex #2`).
- Create custom themes (a label plus one name per line) and delete them. When a
  custom list runs out, names repeat with #2, #3….

**Notifications**
- Days of warning before a stored credential (Git or Jira token) expires, 1–30.
- Native macOS notifications for warnings and errors, and alerts when a session
  finishes or is waiting for input.
- Root only: one-line Slack or Telegram pushes for self-improvement events,
  finished code reviews, finished swarms, ready Insights reports and exceeded
  budget caps. All are off by default.

**Snipping** — see [Snipping tool](#/walkthroughs/snip)
- Record, reset (default ⌘⌃⇧2) or disable the system-wide capture shortcut.
  Desktop app only.
- **Take a snip**, plus a reminder of the in-app triggers.

**Browser** — shown when you can view the Browser; see [Browser](#/walkthroughs/browser)
- Where live tabs render on this device: this Mac's web view, or Otto's
  Chromium (streams anywhere and agents can drive it).
- Browser admins: download the browser engine (Apple silicon only, checked
  against a pinned checksum), show the window on this Mac (needs Chrome for
  Testing), and keep downloaded files in quarantine or block them.

**Personal access tokens**
- Create personal access tokens for scripts, CI and the Otto API. The secret is
  shown once — copy it before you dismiss it.
- Filter by personal, session or deleted-session tokens; see last-used and
  expiry; revoke one, or revoke all tokens left by deleted sessions.
- Tokens carry your permissions. You can't create one while impersonating.

### Integrations

**Git Accounts**
- Add, edit and delete GitHub, Bitbucket and GitLab accounts: label, username,
  token, optional organization / workspace / group for repo search and cloning,
  API base URL for self-hosted GitLab, and optional token expiry.
- Tokens live in the macOS Keychain and are used for PR actions and HTTPS
  pushes.

**Jira & Linear accounts**
- Add, edit and delete Jira accounts (label, base URL, email, API token,
  optional expiry) and Linear accounts (label, API key, optional workspace
  URL). Expired or soon-to-expire tokens show a badge.

**Sign-ins**
- For services behind Cloudflare Access that ask for your Microsoft (Entra ID)
  account. Otto opens the page and fills in your user name and password; you only
  confirm the second factor: approve it, match the number or enter the code.
- Otto types the password once, and only on the hosts you ticked. If it is
  refused, Otto stops so that your account is not locked.
- The session renews in the background as long as that needs nobody. Otherwise you
  get a notification. **Open the page** shows a page Otto can't finish.
- Choose the sign-in in a Jenkins, Argo CD or Kubernetes connection, or in an API
  environment. Sign-ins are private to you, but everyone who may use a shared
  connection goes through your session.

**Channels** — see [Channels](#/walkthroughs/channels)
- Slack, Telegram and inbound webhook integrations for the current workspace.
  Tokens and webhook keys are stored in the Keychain.

**MCP Servers** — moved to [MCP](#/walkthroughs/mcp)
- Every MCP server now lives on MCP's Servers page, native
  (written into `.mcp.json` for the agent CLI, not governed) or governed
  (through Otto's gateway). The old Settings link opens it there; the
  Connections MCP switch is "Give sessions … Otto's read-only tools" on its Tools page.

**Language servers**
- Shows which language servers (Go, Python, TypeScript, JavaScript, Svelte (`svelteserver`), Vue (`vue-language-server`), Angular (`ngserver`), Rust, Zig (`zls`), C/C++ (`clangd`), Kotlin (`kotlin-lsp`, or `kotlin-language-server`), .NET C#/F# (`csharp-ls` / `fsautocomplete`), JSON,
  HTML, CSS, SCSS, Markdown, Java and more) are found on your PATH, with their
  install commands.
- Choose **Install…** for one server or **Install missing (N)…** for all available installs. Installation runs in a shell session.

**Sharing**
- A Gmail sender (with an App Password) so Otto can email a 6-digit code to a
  guest before they attach to a shared session.
- The public link domain used in share links and in the emailed link.

### Agents

**Assistant**
- Subscriptions: your Claude and Codex sign-ins, whether a usage limit is hit,
  and each one's share of this week's load.
- Rules: which provider and model handle conversation, code, "think hard" and
  voice requests, plus extra keywords that mean "code" or "think hard". A
  `@claude` or `@codex` prefix, or the model chip on a thread, always overrides.
- When a limit is reached: ask before switching provider, or switch
  automatically.
- Memory: review memories before Otto keeps them, or let it save them with Undo.

**Providers** — needs Settings admin
- **Update all CLIs** now, or daily at a set time (UTC or local), optionally
  reloading open sessions onto the new version.
- Default agent for new sessions and channel replies, and the model used to
  draft PR descriptions and commit messages.
- **Skip permission prompts** (on by default) launches built-in agents with
  their bypass flag; turn it off to use each CLI's own permission mode.
- Hide any provider from every picker, refresh the models catalog, and add
  custom CLIs (command, arguments, resume arguments, update command, model flag).

**Workspace context** — for the workspace selected in the sidebar
- Which library skills are active, the soul (persona), goal, shared
  instructions, workspace memory, decisions, references and artifacts.
- Include MEMORY.md inline and inject a tree-sitter repo map.
- **Materialize** the context files for a provider now, and **Preview** exactly
  what a session start would write. Only workspace admins can edit.

**Self-Improvement** — for the selected workspace
- Enable periodic reviews of recent sessions: cadence in minutes, look-back in
  hours, providers, skill allow-list, and live evolve after each interaction.
- Autonomy: Tiered (safe edits apply, risky ones wait), Propose (every edit
  waits) or Auto.
- **Run now**, evolve the active session, approve or reject pending edits with
  a before/after diff, and see recent runs.
- For every workspace at once (header ⋯): **Reject all suggestions** (applied
  edits stay applied) and **Turn off everywhere**. Turn it back on per
  workspace with **Turn on**.

**Insights** — see [Insights](#/walkthroughs/insights)
- Turn on daily, weekly and monthly HTML reports (all off by default) and pick
  the provider that writes them. Missed runs catch up. Needs the `insights`
  skill.

**Skills** and **Skills Evaluator** — moved to [Skills Lab](#/walkthroughs/skills-eval)
- The skills that ship with Otto are under **Skills Lab → Skills**, **Bundled**
  filter; **Install all bundled skills…** is in the page ⋯ (Settings admins).
- Evaluator defaults are under **Skills Lab → Evaluator**, page ⋯ →
  **Evaluator defaults…**. The old Settings links open them there.

**Context Library** — needs Settings admin
- Edit the Otto-owned library of skills, souls and context snippets that is
  written into each workspace's CLIs, and set the global default soul.

### System — all need the root account

**Daemon**
- Network listener: bind `0.0.0.0` on a chosen port so other devices can reach
  the login page. Off (loopback only) by default.
- Process sandbox: confine agent sessions with macOS Seatbelt so they can only
  write to the workspace, its git folder, CLI caches and temp. Network: Full,
  Loopback only or No network.
- Machine resources: queue background agents while the Mac is busy, how many
  run at once, lower priority, build workers per agent session, and the low
  disk warning (10 GB free by default; 0 turns it off).
- The log file location and a link to the log viewer.

**Plugins** — see [Plugins](#/walkthroughs/plugins)
- Install, enable, disable and remove runtime plugins.

**Trust & Safety**
- Security posture: network listener, binding and the number of active API
  tokens.
- The append-only audit log, filtered by action and date (with 24h, 7d and 30d
  presets), 100 entries per page; copy any entry as JSON.

**Logs**
- View one or all daemon log files, the full file or a tail of up to 50,000
  lines, filter by text, auto-refresh and follow the end.

**Backup & restore**
- **Otto data archive**: download saved data (workflows, scheduled tasks,
  connections, API collections, session records, documents and Vault files).
  Restore previews first, keeps existing items, and leaves restored schedules
  inactive until you enable them.
- **Git backup sync**: write a snapshot of portable configuration into a local
  Git repository, commit it, fetch, pull fast-forward or push, and restore from
  it with a preview.
- **Export connections** for other apps in JSON, CSV and other formats, with or
  without passwords.
- **Settings**: export or import the daemon settings (secrets are filtered),
  download a settings backup with a manifest, or restore one after typing
  `restore` to unlock it.

### People

**Users** — needs Users admin
- Create, enable and disable users, filter the list, copy a username or a user
  as JSON, and impersonate a user.
- Workspace roles (none, viewer, editor, admin), by workspace or by user, with
  **Set all** for one user.
- Feature grants: none, view, edit or admin per feature for each non-root user.

**Groups & access** — root only
- Create groups and manage their members.
- Role presets: named sets of operations (and grantable operations) for a
  resource type, which you copy into a resource's access rules.

**Sessions** — needs Users admin
- Every session across every user, with owner, kind, status and viewer count.
- Terminate or remove sessions one at a time or in bulk, and remove all exited
  sessions.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| ⌘, | Open Settings |
| ⌘⇧← | Close Settings and go back to the previous page |
| ↵ | In the label field under Personal access tokens, review access before creating a token |
| ↵ | In Plugins' source field: install the plugin |
| ↵ | In Logs' line-count field: reload the log |
| Esc | While recording the snip shortcut: cancel recording |

Global shortcuts are listed in [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts).

## Tips and limits

- **Per device vs shared.** Appearance (theme, backdrop, floating bar, sidebar,
  auto-vertical, session isolation, close-tab choice) is saved on this device
  only. Accounts, providers, context and admin settings live on the daemon.
- **Roles.** Providers, Context Library and every System pane need Settings
  admin. Users and Sessions need Users admin. Groups &
  Access and the channel notification switches need root. Opening a pane you
  can't use shows Appearance instead.
- **Workspace panes.** Workspace context, Self-Improvement and Channels apply
  to the workspace selected in the sidebar. The old Projects page
  (`#/projects`) now opens Workspace context, as does **Workspace context** in a
  workspace's menu in the sidebar.
- **Secrets stay in the Keychain.** Git, Jira, channel and email-sender tokens
  are stored in the macOS Keychain; settings exports and backups filter secrets
  out. A connections export with passwords contains readable credentials — keep
  it private and out of Git.
- **Network listener.** Turning it on lets anyone on your network reach the
  login page. Enable it only on trusted networks.
- **Sandbox network.** Loopback only or No network stops agent CLIs reaching
  their model API; use them only for offline shells.
- **Skip permission prompts** is on by default so agents never block. Turn it
  off if you want each tool use approved in the terminal; it applies to new
  sessions only.
- **Token secrets are shown once.** If you lose one, revoke it and create a new
  one.
- Right-click a pane in the left column for **Open ‹pane›**.

## Related

- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
- [Channels](#/walkthroughs/channels)
- [Plugins](#/walkthroughs/plugins)
- [Snipping tool](#/walkthroughs/snip)
- [Browser](#/walkthroughs/browser)
- [MCP](#/walkthroughs/mcp)
- [Insights](#/walkthroughs/insights)
- [Database Explorer](#/walkthroughs/database)
