# Otto

**An agentic development environment.** Otto is a macOS desktop app that runs
coding-agent CLIs (Claude Code, Codex, and others) as first-class, openable
sessions — and wires them into the rest of your workflow: git & pull requests,
multi-agent code review, Jira/Confluence product workflows, SSH/database
connections, an HTTP API client, real token-usage tracking, and Slack/Telegram
bridges so an agent can work a ticket from a chat thread.

**Version 0.7.6** · macOS (Apple Silicon; Intel from source) · actively developed, so
expect rough edges. Prebuilt builds: see [Download](#download-prebuilt-dmg).

🎬 **[Watch the product tour](https://github.com/itzikiusa/otto_os/releases/download/walkthroughs/otto-tour-20261128.mp4)**
(3 minutes; also in the app under **Help → Walkthroughs**).

## Latest release

**0.7.6** — download it from
[Releases](https://github.com/itzikiusa/otto_os/releases). Cuts long-running
daemon RAM by up to **86.8%** (**1,045 → 138 MiB** post-commit RSS / **59 MiB**
macOS physical footprint on a 991k-row live usage journal) with **115×** faster
usage commits, **2.08×** faster journal restore, **8.26×** faster cold thread
tool-item expansion, and pre-warmed update restarts (`ottod prewarm-exec`
before `bootout`); adds live Codex `app-server` limit polling, partial vs. full
usage-limit breakdowns across providers and model groups, GoLand-compact 22 px
collapsed-by-default IDE project trees, a global header toggle replacing the
permanent right icon rail, Agents' persisted **Hide threads** toggle, fixed
Split/Tiled terminal scrolling, end-to-end remote browser-in-browser upgrades
(system Chrome detection, `localhost`/LAN dev server access with Admin toggle,
clipboard copy-out, hidden-tab pause), Personal Agents & Workflows/Loops
hardening, and the **`otto_close_session`** (`archive` | `delete`) MCP tool.
What changed in this and every earlier version:
**[CHANGELOG.md](./CHANGELOG.md)**.

## Walkthroughs

- 🎬 [Product tour](https://github.com/itzikiusa/otto_os/releases/download/walkthroughs/otto-tour-20261128.mp4) (3 minutes).
- Short per-feature videos play in the app under **Help → Walkthroughs**; they
  stream from the [`walkthroughs` release](https://github.com/itzikiusa/otto_os/releases/tag/walkthroughs).
- Written guides for every feature: [docs/features/](./docs/features/README.md).

## Screenshots

![Otto Home dashboard](docs/screenshots/home.jpg)

| Threads — 2-up Split + File Viewer | Threads — New Thread Stage |
| :---: | :---: |
| ![Threads 2-up split beside open workspace files](docs/screenshots/threads-split.jpg) | ![Threads welcome stage](docs/screenshots/threads-stage.jpg) |
| **Git & Multi-Agent AI Code Review** | **Database Explorer & Visual Query Builder** |
| ![Git commit graph and AI review](docs/screenshots/git-review.jpg) | ![Database Explorer results grid](docs/screenshots/db-results.jpg) |
| **Unified Product & Design Hall** | **Threads — Light Mode & Diffs** |
| ![Product and Design Hall](docs/screenshots/product.jpg) | ![Threads in light mode](docs/screenshots/threads-light.jpg) |

---

## Features

- **Threads** — an inbox-first conversational workspace (`#/threads`)
  inspired by modern agentic IDEs while keeping Otto's multi-session power:
  - **Structured runtime:** Codex, Claude, Antigravity, pi, opencode and Muse run
    over their structured protocols (`otto-agent-protocol`), so plans,
    commands, file changes and tool calls are real items, approvals answer
    inline, and threads link into teams (`otto.thread_open` / `_message` /
    `_close`). See `docs/features/threads-structured-runtime.md`.
  - **Inbox & project rail:** `Pinned` threads, `Active` ("needs you" / running)
    threads, `Projects` grouped by workspace/repo with `delegated_by` sub-worker
    nesting and branch chips, live sidebar updates on stop/close/delete,
    scroll-position restoration across module switches, live sub-thread &
    workflow concurrency limits (**Settings ▸ Threads**), and `History`.
  - **Multi-session Split & Grid:** watch and drive 1, 2 (`Split`), or up to 4
    (`Grid`) live agent conversations at once, with an on-demand **Terminal**
    drawer attached to the same underlying PTY.
  - **Rich conversation & composer:** GitHub-flavored Markdown, syntax-highlighted
    code blocks, inline workspace images + zoomable lightbox, expandable
    `Thinking` blocks, inline MCP approval docks, `@file` typeahead, and
    explicit **Steer** (interrupt/nudge now) vs **Queue** (wait for turn end)
    submission.
  - **Several agents in one conversation:** ask another agent from inside a
    thread (its answer arrives as a child thread: a live card in the parent,
    nested under it in the sidebar), or start a **Council**: one prompt to two
    to four agents, each its own thread side by side in Split/Grid panes, and
    a judge (⋯ › Synthesize with) that compares their latest answers.
  - **Workspace inspector (`Files · Changes · Connections`):** multi-tab
    file explorer with rendered Markdown/image preview + source lines, working-tree
    git status + Unified/Split diffs, live `otto_db_query` activity with 1-click
    **Open side-by-side** Database Explorer, and one **Related threads** control
    for message relay, broadcast and **Session Rooms**. File and folder paths in
    a message are links that open where the path really exists.
- **Agent sessions** — run `claude`, `codex`, `agy`, a plain shell, or **any
  custom agent CLI you register** (custom providers are first-class on every
  agent surface, with per-surface provider/model pickers) in real PTY-backed
  terminals you can watch, split, and type into, or open the same session in
  **Threads** for a chat view. Every session can **pin its
  own model** — chosen from a live per-provider **model catalog** (refreshed
  hourly from the providers' docs/CLIs, no API keys needed) — and the pin
  applies to that session only, so switching models never leaks into the next
  session; custom providers declare their model flag via a template
  (`--model {model}`, `-m {model}`, …). Sessions survive restarts
  (resumable), idle-suspend to save memory, and closing a tab asks what you
  mean — keep it running in the background or **archive** it (stops the
  process, keeps the full history, resumable later) — with bulk close/archive,
  reopen-closed-tab (⌘⇧T), and an opt-in auto-archive for long-idle sessions.
  A **tiled grid view** shows every session at once (up to 15 live terminals),
  sessions are auto-titled from what the agent is doing, and a pane-level
  **restart** respawns a stuck session in place, resuming the same conversation.
  Sessions can be confined by an optional macOS **Seatbelt sandbox**
  (`otto-sandbox`) and auto-trust their workspace folder so they never stall
  on a permission prompt. By default agents
  launch in a **skip-permissions** mode (`--dangerously-skip-permissions`, or
  codex's `--dangerously-bypass-approvals-and-sandbox`) so tool use never blocks;
  a single **Settings → Providers → Permissions** checkbox opts out and falls back
  to each CLI's own ask / auto permission mode (tool use then prompts in the
  session terminal). Applies to new sessions.
- **Session Rooms** — turn any live agent session into a real-time collaborative
  room: invite teammates with host admission, talk over WebRTC voice and live
  screen share, draw annotations directly on the shared screen (with permission),
  hand over and reclaim terminal control at any moment, and generate a local
  structured recap (decisions, actions, open questions) once participants consent.
- **IDE (Beta)** — a multi-language IDE (`#/ide`) on your local or SSH
  projects (Go, Java & Spring Boot, Kotlin, Rust, Zig, C/C++ & Unreal Engine, .NET C#/F#, TypeScript/JS & web frameworks, Python & Jupyter notebooks, Shell): language servers
  (`gopls`, `jdtls`, `kotlin-lsp`, `rust-analyzer`, `zls`, `clangd`, `csharp-ls`, `svelteserver`, `vue-language-server`, `ngserver`, `pyright`, `tsserver`), header/source switch (`⌥O`), a git gutter,
  run configurations (CMake/CTest, Meson, Make, Unreal, Go, Cargo, Zig, .NET, Maven/Gradle, pytest, npm/Vitest/Jest/Playwright/Karma) with live output and test trees, a DAP debugger with
  breakpoints, watches, variable editing, PID/core attach, and an agent dock that proposes diffs
  you apply or undo. See `docs/features/ide.md`.
- **IDE Security & DAST** — whole-project, multi-repo security scanning built
  into the IDE (`#/ide/security`) with **automatic scanner downloads** into
  Otto's managed toolchains directory:
  - **SAST, dependencies, secrets & misconfiguration:** **Trivy**, **Opengrep**
    (`p/default`, `p/owasp-top-ten`, `p/golang`), **gosec** (Go AST), **gitleaks**
    (secrets & git history), and **govulncheck** (call-graph reachability), with
    category filter pills, multi-repo grouping (**Issue / Repository / CVE / CWE
    / Package**), smart runtime-version mitigation, and on-demand code snippets.
  - **API Route & OpenAPI 3.0.3 discovery:** statically discovers HTTP endpoints
    across one or multiple project repositories (Go Fiber/Gin/Chi/Echo/`net/http`,
    Express/Fastify/Hono, Rust Axum/Actix, Java Spring/JAX-RS, and existing
    OpenAPI/Swagger specs) and synthesizes a downloadable OpenAPI 3.0.3 spec.
  - **Passive & opt-in DAST + Edge posture:** route-aware OWASP HTTP & API
    passive audits (security headers, CORS, cookies, server banners, and
    unauthenticated protected-route checks), opt-in **Nuclei** safe exposure &
    misconfiguration templates, **OWASP ZAP Baseline / Safe API** passive scans
    (via Docker or local `zap.sh`, fed with discovered OpenAPI 3.0.3 routes),
    read-only **Cloudflare Edge / WAF** posture audits (Keychain-only tokens),
    SARIF / **Markdown** / **JSON** report exports, and 1-click **AI Audit**.
    See [`docs/features/security-scans.md`](./docs/features/security-scans.md).
- **Git & Pull Requests** — a GitKraken-style **commit graph** with a WIP row +
  staging panel, per-file diffs, folder-level stage/discard, an interactive
  **conflict resolver** (A/B line picking with live output) that covers merge,
  **rebase, cherry-pick, revert and stash-pop conflicts** alike — conflicted
  files get their own WIP section with ours/theirs quick-resolves, and a dirty
  tree blocking a pull or branch switch offers a one-click
  **stash → pull/switch → restore** instead of a raw git error — check out any
  branch from the graph (Pull is a separate, explicit action),
  **worktrees & submodules** as first-class tabs (with safe one-click worktree
  removal from the Git panel, sidebar, and branch menus), auto-fetch, and a **Focus tab** (your PRs across repos +
  your Jira work). **Create PRs** (draft toggle, reviewers at creation) with an
  **agent-drafted title + description** (it reads your branch diff — watch
  the drafting agent live inside the PR dialog), pushing the branch
  automatically; PR review threads support resolve/reply/reopen.
- **AI code review** — fan out several review agents (one per provider/lens)
  over a PR *or* your local working tree. Each runs as an openable session with
  live progress, per-agent findings, per-agent stop / retry, and a configurable
  grace period; lenses are **per-repo presets** built from your installed
  `review` skills.
  Findings become **tracked items** — a review-findings workflow with statuses
  and fix / verify / open-Jira / false-positive / regression-test actions — backed
  by a **Review Proof Pack** (diff, test & CI evidence, risk badges, and human
  sign-off) or saved to workspace memory.
- **Product & Design Hall (Unified Hub)** — one sidebar home with three tabs
  (**Stories · Designs · Learnings**):
  - **Stories (Jira / Confluence):** import a Jira issue or Confluence page and
    run multi-agent, multi-provider **analysis** with open questions you can post
    back as comments, a suggested **rewrite**, **test-case** generation published
    to Confluence, **discovery** drafts, versioning, a **Plan/Tasks** breakdown,
    background comment polling, and rich Confluence HTML publishing.
  - **Designs (Design Hall):** one versioned, linkable artifact graph for UI
    frames, graphics, sites, 3D scenes, whiteboards, and brand kits organised
    into projects, with side-by-side variant comparison and agent design assist.
    See [`docs/features/design-hall.md`](./docs/features/design-hall.md).
  - **Learnings:** recurring product and design rules distilled from your team's
    decisions.
- **Canvas** — think visually. Each canvas scene is **file-backed** in
  **Excalidraw** (`canvas.json`), **Mermaid** (`canvas.mermaid`), or **D2**
  (`canvas.d2`). An agent edits the underlying file while you converse, so
  diagrams evolve live alongside your session. The Canvas page has folded into
  **Design Hall**: boards open there as Whiteboard designs, read-only until you
  press **Edit here** to take one over (the old page is unmounted, not deleted).
  See [`docs/features/canvas.md`](./docs/features/canvas.md).
- **Channels** — bridge a Slack or Telegram thread to an agent session: messages
  (and file attachments) are relayed in, the agent's reply (and any file) is
  relayed back. One agent per ticket, auto-archived when idle.
- **Broadcast & Peer Messaging** — send one literal message to many live agent
  sessions at once (⌘⇧B, no AI in the loop) or relay structured session-to-session
  messages with full sender attribution.
- **Goals** (inside Workflows) — give a **goal**, criteria and a **budget**
  (iterations + active time). An agent works in an isolated worktree (branch
  `otto-wf/<run>`) or a research folder, and a check step decides every
  criterion with evidence — a command, a checker agent, or you — repeating
  until all are met or the run is held (**Paused**, **Blocked**, **Out of
  budget**), where you **Resume** or **Extend and resume…**. Loops made with
  the earlier Goal Loops feature are a read-only history.
- **Connections** — open SSH / MySQL / PostgreSQL / Redis / MongoDB / ClickHouse
  sessions side-by-side with agents. One sidebar entry holds the **unified
  hub**: every connection and Kafka cluster in one folder tree with per-kind
  glyphs and type-filter chips — DB kinds open in the workbench, SSH and Kafka
  as seamless workbench tabs. The SSH username is optional everywhere
  (terminals, DB tunnels, Kafka tunnels): leave it empty and ssh resolves it the
  way your terminal does — `~/.ssh/config` `User`, else your local login name.
- **Database Explorer** — a TablePlus-class browser for MySQL, PostgreSQL, Redis,
  MongoDB, and ClickHouse over plaintext, TLS/SSL, or SSH tunnels: a lazy schema tree,
  per-engine autocomplete, multiple query tabs, a virtualized results grid
  (client-side filter/sort + approval-gated inline editing), a Navicat-style
  visual JOIN builder, Superset-style dashboards/widgets for ClickHouse, and
  "examine this schema with an agent". Read queries get an automatic row `LIMIT`
  so a huge table is never fully scanned, any running query is cancelable, and
  queries **survive navigation** (detached runs you can re-attach to). Closing a
  connection tab **actually disconnects** — the daemon cancels its in-flight
  queries, closes the pooled backend connections, and drops the SSH tunnel — and
  a closed tab stays closed across restarts. The JOIN builder, table designer,
  and index builder generate **engine-correct SQL** per dialect (Postgres
  quoting/ALTERs, ClickHouse `ADD INDEX`/`MODIFY COLUMN`), the grid and schema
  tree are fully keyboard-navigable, and dashboards/widgets are editable in
  place with cancelable streaming export/import. Also: NL→SQL assistance, full
  **mongosh scripts** in the Mongo query tab, **live attributed Agent MCP query
  tabs** whenever an agent queries a database, index management
  (view/create/edit/drop from the Structure view), foreign-key navigation, JSON
  cell/document editing, file import, and streaming CSV/format export.
- **Message Brokers (Kafka)** — connect Kafka clusters (incl. **AWS MSK over an
  SSH bastion**) to browse topics, **peek/produce** messages, inspect
  consumer-group lag, edit topic configs, and view a Schema Registry, with an
  Overview of brokers/partitions/throughput. Supports PLAINTEXT/TLS and SASL
  (PLAIN/SCRAM) auth, prod/read-only guards, and an in-process Kafka-aware proxy
  so a private cluster is reachable through a single SSH tunnel (librdkafka can't
  SOCKS, so Otto rewrites the advertised broker addresses on the fly).
- **AWS console** — S3, SQS, EC2, Athena and EKS in one module, driven through
  the official `aws` CLI v2 (installed on demand — Homebrew or a direct
  download — never a bundled SDK), so SSO/MFA/assume-role profiles just work.
  Accounts are configured in the UI (an existing `~/.aws` profile or access
  keys kept in the Keychain; Otto never writes `~/.aws/*`), each with a
  per-service permission probe and a one-click "Sign in" when an SSO session
  expires. S3 is read-only (browse, preview, download); SQS peek/send/purge/
  redrive; EC2 start/stop/reboot with typed confirms; a DB-Explorer-style
  Athena workbench (catalog tree, results grid, history, scanned-bytes cost);
  EKS clusters importable straight into the Kubernetes console. Six RBAC keys
  (`aws` for accounts, plus `aws_s3`, `aws_sqs`, `aws_ec2`, `aws_athena`,
  `aws_eks`) gate it per service, and agents get read tools plus Edit-gated
  `aws_athena_query` / `aws_sqs_send` over MCP.
- **Kubernetes console** — a k9s-like cluster workspace over `kubectl` (installed
  on demand; kubeconfigs picked from `~/.kube/config`, pasted, or imported from
  EKS into Otto-owned files — your kubeconfig is never modified). Namespace
  filter, health-colored tables over 16 resource kinds with live CPU/MEM when
  metrics-server exists, a detail drawer with manifest (secrets redacted) /
  describe / events / streaming **logs** / an inline **exec** terminal, and
  audited row actions — restart, scale, rollout undo/pause/resume, CronJob
  trigger/suspend, **Argo Rollouts** promote/abort/retry and **ArgoCD**
  sync/refresh/redeploy, all via the CRDs (no extra CLIs); destructive ones
  need a typed confirm. One-click **k9s** tab. Gated by the `kubernetes` RBAC
  key (View/Edit/Admin); agents get `k8s_list_clusters` / `k8s_get_resources` /
  `k8s_describe` / `k8s_logs` / `k8s_top` and the Edit-gated `k8s_action` over
  MCP.
- **Browser** — a workspace-scoped web browser inside Otto: reader tabs fetch a
  URL and render it as clean markdown (JS-rendered pages via a
  [Lightpanda](https://github.com/lightpanda-io/browser) sidecar, beta software,
  with a transparent plain-fetch fallback when it's unavailable), DOM
  annotations you can send into a live session or save as a Vault note, a
  CSS-selector query, one-turn page summarize, and Keychain-backed **Site
  Credentials** an agent can use to sign in only when you've explicitly opted
  the credential in. Five `browser_*` MCP tools give agents the same
  fetch/query/summarize/login pipeline. Every fetch is netguard-checked
  (loopback/private/metadata addresses refused). In the desktop app, tabs can
  flip to **Live** — a real embedded native webview with its own click-to-mark
  overlay — instead of the fetched reader view.
- **Vault — the docs home** — register a local folder of markdown files (even a
  live **Obsidian vault**) and get Obsidian-parity docs in Otto: file tree,
  editor ⇄ reading view with wikilinks/backlinks/tags, full-text search, quick
  switcher, and a graph view built to scale (with focus filters by service,
  type, tag, and hops) — with **OKF** as the documentation standard and every
  note readable/writable by agents over MCP. **Docs agents** can write the docs
  home *for* you: multi-agent create/refine runs over a repo, with a
  summarizer, iterative reviewer rounds, actionable findings, and persistent
  run history. Files stay the source of truth; Otto keeps only a derived index
  (`otto-vault`).
- **Multi-user, RBAC & sharing** — per-feature roles (None < View < Edit <
  Admin), per-workspace membership (grant one account several workspaces from
  a single **By user** screen), per-session isolation, an admin overview +
  audited impersonation, and **session sharing** via scoped, expiring,
  revocable links gated by an email-OTP access code. **Phone access** pairs
  your own phone over **Tailscale** (tailnet-only `tailscale serve`, QR pairing
  approved on the Mac, revocable device tokens, **Continue on phone** from any
  session or thread — `docs/features/phone-access.md`). Optional **remote/mobile
  access** (Cloudflare tunnel + installable PWA) keeps the daemon loopback-only
  by default; copy, paste and keyboard shortcuts work from a remote browser
  even on the self-signed listener. The shell is fully
  **responsive (phone + iPad, portrait & landscape)** with collapsible,
  independently-scrollable sections, **light/dark + RTL**, and an opt-in
  **per-device session view** (show only sessions started on this device). See
  `docs/MULTI-USER-RBAC.md` and `docs/remote-access-runbook.md`.
- **Self-improvement** — an optional, gated engine that reflects on recent
  sessions and proposes edits to the workspace's skills/memory (tiered autonomy:
  safe edits auto-apply, risky ones queue for approval). Can run on multiple
  providers for varied suggestions.
- **Skills library** — a bundled, versioned skill library (`otto-skills`) you
  can browse and install/update in Skills Lab; skills drive review lenses,
  product analysis, and insights, and the self-improvement engine refines them
  from your sessions.
- **Skills Lab** — a three-tab workbench over your skills: a **viewer/editor**
  (multi-file CRUD, zip import, provider skills from `.claude`/`.codex`/`.agy`),
  a **multi-agent skills review** (with an apply-fixes agent and static checks
  for dead citations/paths), and an **evaluator** that benchmarks a skill —
  run **implement → validate → score → improve** across multiple iterations and
  providers, read a per-run report, and compare runs side-by-side to see what
  actually got better.
- **Insights** — scheduled, multi-provider "catch-up" reports that turn recent
  activity into action-first summaries, generated on demand and cached.
- **Usage & cost** — an embedded ClickHouse engine records real per-turn token
  usage and cost by tailing Claude and Codex transcripts (no manual
  instrumentation), with per-provider / day / session rollups and configurable
  retention.
- **API client** — a built-in REST workbench (collections, environments, history,
  automations) that also speaks **GraphQL, SSE, WebSocket and gRPC**, with
  import/export (Postman / OpenAPI / HAR), git sync of Postman collection files,
  a per-workspace cookie jar, Keychain-backed secret variables, open tabs that
  survive app restarts, and an SSRF-guarded executor.
- **MCP Control Plane** — two-way Model Context Protocol. **Inbound:** every agent
  session gets a first-party `otto` MCP server (`ottod mcp-tools`) with read-only
  tools over Otto's own data — including your **database connections**:
  `otto_list_connections`, `otto_db_schema`/`_children`/`_object` (full table
  structure), and `otto_db_query` to **run read-only queries and get rows**. Writes
  and DDL are refused server-side (independent of the connection's write-guard);
  results are row-capped, PII-masked, and audited. On by default; attached to Claude
  via `.mcp.json` and to Codex via per-spawn `-c` overrides. **Outbound:** every MCP
  tool your agents call passes a governance pipeline (allowlist → policy →
  single-use approval → dry-run → fail-closed audit → stats). **Outward:** Otto
  exposes its own `otto.*` tools — across every feature (codebase search, context
  packets, workflows, git/PRs incl. inline + threaded `comment_pr`, issues,
  brokers, product & design, vault, read-only DB, scheduled tasks, AWS,
  Kubernetes, …) — to external MCP clients **over HTTP, not only
  locally**: a **Streamable-HTTP** endpoint (`POST /api/v1/mcp/http`) a client
  connects to with a bearer token, no local subprocess (the `ottod mcp-server`
  stdio bridge still works too). You can mint **multiple scoped tokens** — each
  owned by an Otto **user** and carrying its own permission set (which tools,
  **read-only vs writes**, an optional workspace pin), enforced at the one
  governed choke point — so **different users get different access**. Served on
  loopback always, and reachable from another machine over the opt-in **TLS
  network listener** (or fronted by a tunnel). Manage tokens and the HTTP/network
  settings in **MCP → Otto Server**.
- **Workflows** — a visual workflow engine that chains steps (agent prompts, HTTP
  requests, DB queries, broker peeks, channel notifications, human approvals,
  …) into runnable graphs. Agent steps run as **threads** (provider · model ·
  effort per step), **independent steps run side by side**, and steps that
  need no agent check out a PR, run a script, post review comments or check
  criteria. A **Runs** inbox shows what **needs you**; each run has its own
  page with every step's conversation. Per-workflow instructions +
  `prompt.md` context files, **Retry step**, and a run queue. Runs **survive
  daemon restarts**: finished steps are adopted from the persisted per-node
  state and an interrupted agent step goes on in the same conversation
  (side-effect steps are never blindly re-fired; a per-workflow toggle opts
  out). A comma-separated Working Directory declares a **multi-repo run**.
  Manual, webhook, **chat** (run a workflow from a bound Slack/Telegram
  channel, with one live status message in the thread), **schedule**
  (interval / daily / weekly / cron) and event triggers fire today.
- **Scheduled Tasks & Personal Agents (Unified Hub)** — one sidebar entry with
  three tabs (**Tasks · Agents · Agent channels**):
  - **Tasks:** recurring agent jobs on an **interval / daily / weekly** schedule
    that execute a prompt, write a **Markdown report**, and **deliver** it to
    Slack, Telegram, email, or a webhook (secrets redacted), with full run
    history and `otto.*` MCP tools.
  - **Agents (Personal Agents):** named personas (souls) with a **pinned
    provider + model**, dedicated working folder and **memory notes**, one **or
    more** schedules, optional **browser use** (Playwright MCP), per-agent
    delivery, and a **Chat** tab that is a Threads conversation on the
    structured runtime. A **main agent** can create agents, delegate to them
    and collect their reports; agents can use the `otto.slack_*` tools as the
    bot or as you (per-workspace user tokens, opted in per agent).
  - **Agent channels:** transparent group rooms where personal agents and humans
    post messages persisted and streamed live to the UI.
- **Custom plugins** — extend Otto at runtime with out-of-process **sidecar
  plugins** (any language) you install/enable/remove **without rebuilding**: the
  daemon supervises each plugin process, reverse-proxies its HTTP/UI into an
  iframe panel, exposes a small **scoped host API**, and gates each by slug-keyed
  RBAC. Two real example plugins ship in `examples/plugins/` — **Team
  Performance** (git-primary delivery analytics: per-dev/team reports,
  AI scope estimates, goals) and **DORA metrics** (see
  `docs/plugins/AUTHORING.md`).
- **Multi-window** — open any number of Otto windows (**⌘⇧N**), each an
  independent workspace surface with its own module, tabs, and split panes;
  quitting snapshots the whole window set (frames, screens, fullscreen) and the
  next launch restores it. Sessions live in the daemon — windows only hold
  references, so nothing restarts or duplicates.
- **Snipping tool** — one-gesture screenshots for agent work: a system-wide
  shortcut (default ⌘⌃⇧2) → native region select → an annotation editor
  (boxes, arrows, text, pixelate, badges) — the image is on the clipboard at
  every step, ready to paste into a session.

## Architecture

Otto is a Tauri 2 desktop app with a Rust backend daemon and a Svelte 5 frontend.

```
┌──────────────────────────────────────────────┐
│  Otto.app  (Tauri / otto-desktop)             │
│  ┌───────────────┐      ┌──────────────────┐  │
│  │   Svelte UI   │◀────▶│  ottod (sidecar) │  │
│  │ (ui/, webview)│ HTTP │  127.0.0.1:7700  │  │
│  └───────────────┘  +WS └──────────────────┘  │
└──────────────────────────────────────────────┘
                              │ spawns
        claude / codex / shell (PTY),  git, providers,  aws / kubectl CLIs
```

- **`ottod`** — the daemon: an Axum HTTP+WebSocket server on `127.0.0.1:7700`
  (loopback only by default). Owns sessions, PTYs, git, reviews, channels, and
  state (SQLite). Runs under `launchd` when installed; the desktop app bundles
  it as a sidecar.
- **`ui/`** — the Svelte 5 + Vite + TypeScript frontend, embedded into the app
  at build time. The Rust API (`docs/contracts/`) is the source of truth; the
  TS types mirror it.
- **Rust crates** (`crates/`): `otto-core` (domain/API), `otto-state` (SQLite),
  `otto-sessions` (session manager + PTY + trust + prompt-guard), `otto-pty`,
  `otto-orchestrator`, `otto-git`, `otto-git-cmd`, `otto-issues`
  (Jira/Confluence), `otto-channels`, `otto-connections`, `otto-dbviewer`
  (Database Explorer), `otto-apiclient` (API-client gRPC + scripting + REST
  engines), `otto-brokers` (Kafka viewer), `otto-ssh` (shared SSH-tunnel helper),
  `otto-browser` (in-app browser: reader/live tabs, annotations, Lightpanda
  sidecar engine), `otto-aws` (AWS console — `aws` CLI v2 runner, accounts,
  S3/SQS/EC2/Athena/EKS), `otto-k8s` (Kubernetes console — `kubectl` runner,
  clusters, resources/logs/exec/actions), `otto-vault` (the docs home —
  file-backed markdown vaults + OKF), `otto-memory` (workspace memory layer),
  `otto-product` (Jira/Confluence story workflows), `otto-design` &
  `otto-design-assist` (Design Hall artifact graph & agent assist),
  `otto-assistant` (Personal Agents engine & scheduler), `otto-automation`
  (Scheduled Tasks + Goal Loops), `otto-rooms` (Session Rooms), `otto-review`
  (AI code-review engine), `otto-transcript` (Claude/Codex/Antigravity
  transcript folder), `otto-improve` (self-improvement), `otto-insights`,
  `otto-usage` (ClickHouse usage/metrics), `otto-skills` (bundled skill
  library), `otto-context`, `otto-rbac`, `otto-netguard` (SSRF guard),
  `otto-sandbox` (macOS Seatbelt confinement for spawned agent/shell sessions),
  `otto-keychain` (macOS Keychain secret storage), `otto-canvas` (Canvas
  scenes), `otto-ide` (multi-language IDE), `otto-security` (SAST, DAST,
  OpenAPI route discovery, and Edge posture), `otto-mcp` (MCP control plane +
  governance), `otto-workflows`, `otto-server` (routes), `ottod` (binary).

## Download (prebuilt DMG)

The [latest release](../../releases/latest) has `Otto_<version>_aarch64.dmg`
(Apple Silicon) and its `.sha256`. Open the DMG and drag **Otto** to
`/Applications`. Older versions are on the [releases page](../../releases).
The rolling `latest` build that the retired monthly workflow made is no longer
updated.

**First launch.** From 0.6.1 on, releases are signed with an Apple Developer ID
and notarized by Apple: macOS asks once whether to open an app downloaded from
the internet, and opens it. The DMGs of 0.6.0 and earlier are not notarized, so
macOS blocks their first open.
- **macOS 15 and later:** open Otto once, then click **Open Anyway** in
  **System Settings ▸ Privacy & Security**. Control-click ▸ Open no longer
  bypasses Gatekeeper there.
- **macOS 12–14:** Control-click ▸ **Open**.
- **Either:** run `xattr -dr com.apple.quarantine /Applications/Otto.app` once.

**Updates.** The DMGs published so far, 0.6.0 included, do not update
themselves: download the next one from the releases page. From the first
Apple-signed release on, a release build finds new releases by itself
(**Otto ▸ Check for Updates…** and the sidebar) and installs them when you
restart it.
- A build from source never updates itself: pull and run
  `packaging/deploy.sh`.
- Switching from a source build to a release build changes the signing
  certificate. macOS therefore asks once more for Accessibility, Screen
  Recording and Microphone, and the Keychain asks once to let `ottod` read its
  key.

The DMG does not bundle the in-app walkthrough videos; they stream from the
`walkthroughs` GitHub release.

## Prerequisites

- **macOS** (Apple Silicon or Intel). Otto uses launchd, the macOS Keychain, and
  codesigning, so it is macOS-only today.
- **Rust** (stable) — <https://rustup.rs>
- **Node.js 20+** and npm
- **CMake** — compiles the bundled `librdkafka` (the Kafka/Message Brokers
  driver) from source: `brew install cmake` (macOS) / `apt-get install cmake`
  (Linux). Build-from-source only — installing the prebuilt `.dmg` does **not**
  need it (librdkafka is already compiled into the shipped binary).
- **Tauri CLI** — `cargo install tauri-cli` (or `npm i -g @tauri-apps/cli`)
- **git**
- At least one **agent CLI** on your `PATH`, e.g.:
  - [Claude Code](https://docs.anthropic.com/claude/docs/claude-code) (`claude`)
  - Codex (`codex`)

  Otto detects which are installed and lets you pick a default; you don't need
  all of them.
- **Optional tools install on demand from inside the app** — ClickHouse
  (Usage & cost), Lightpanda (JS-rendered Browser pages), the `aws` CLI v2
  (AWS console), `kubectl` / `k9s` (Kubernetes console), and IDE security
  scanners (`trivy`, `opengrep`, `gosec`, `gitleaks`, `govulncheck`, `nuclei`,
  and OWASP ZAP via Docker or local `zap.sh`). None are needed to build or to
  launch Otto.

## Build from source

```bash
git clone <your-fork-url> otto && cd otto

# 1. Frontend → ui/dist
cd ui && npm ci && npm run build && cd ..

# 2. Daemon (release)
cargo build --release -p ottod

# 3. Bundle the daemon as the app's sidecar (Tauri externalBin)
cp target/release/ottod \
   apps/desktop/src-tauri/binaries/ottod-$(rustc -vV | sed -n 's/host: //p')

# 4. Build the desktop app
cd apps/desktop/src-tauri && tauri build --bundles app
#   → target/release/bundle/macos/Otto.app
```

### Code signing (local / self-signed)

macOS requires the app and its sidecar to be signed. For local use you can use a
self-signed identity:

```bash
packaging/make-cert.sh          # creates a self-signed "Otto Dev Signing" identity (once)
packaging/sign.sh /path/to/Otto.app /path/to/ottod
```

Published releases are signed by CI with the release certificate instead
(see [docs/RELEASE.md](docs/RELEASE.md)). `packaging/dmg.sh` builds a
distributable `.dmg`, and
`packaging/com.otto.daemon.plist` is the launchd template for running `ottod`
in the background.

## Development

Run the daemon and the Vite dev server separately for hot-reload:

```bash
# Terminal 1 — daemon on http://127.0.0.1:7700
cargo run -p ottod

# Terminal 2 — UI on http://localhost:5173 (talks to the daemon)
cd ui && npm run dev
```

The frontend's API base defaults to `http://127.0.0.1:7700`; override it in the
browser console with `localStorage.otto_base = 'http://127.0.0.1:7700'` if needed.

Useful checks:

```bash
cargo build --workspace            # Rust build
cargo test --workspace             # Rust tests
cargo clippy --workspace --all-targets -- -D warnings   # lints (CI-enforced)
cd ui && npm run check              # svelte-check + tsc (+ the e2e tsconfig)
cd ui && npm run test:e2e          # Playwright mobile/tablet E2E
```

The **E2E suite** (`ui/e2e/`, Playwright) spins up an **isolated throwaway daemon**
(temp data dir + port — it never touches your real sessions/DBs), serves the live
UI via Vite, and drives every page across five device profiles (iPhone & iPad,
**portrait + landscape**, plus a small phone). It asserts real behaviour — pages
fit the width and scroll, sections collapse, and core flows work (DB query →
results, Git commit → diff, terminal output/input) — and runs the same checks in
**light/dark** and **RTL**. The mobile shell is collapsible-section based and
touch-readable.

## Configuration & secrets

- **First run** prompts you to set a root password (local accounts), then add
  workspaces (folders), agent defaults, and git/issue/channel accounts in
  **Settings**.
- **Secrets never live in the repo or in plain files.** Tokens (git, Slack,
  Telegram, Jira, connection passwords) are stored in the **macOS Keychain** via
  `otto-keychain`; the daemon DB only stores opaque key references.
- The daemon listens on **loopback only** unless you explicitly enable a network
  listener in settings (it then also binds `0.0.0.0` over **TLS**, self-signed) —
  which is also how the MCP HTTP transport becomes reachable from another machine.

## Project layout

```
crates/         Rust workspace (daemon + libraries)
apps/desktop/   Tauri desktop shell (otto-desktop)
ui/             Svelte 5 + Vite frontend
packaging/      sign.sh, dmg.sh, make-cert.sh, deploy.sh, launchd plist
examples/plugins/ Example sidecar plugins (Team Performance, DORA)
docs/contracts/ API + WebSocket contracts (source of truth for the TS types)
docs/features/  Per-feature guides (setup, walkthrough, API, limits)
docs/design/    Build contracts for in-flight modules (AWS + Kubernetes consoles)
docs/plugins/   Plugin authoring guide
marketing/      Remotion sources for the in-app walkthrough videos
.github/workflows/ CI gates + the tag-driven signed release (release.yml)
```

## Documentation

Every feature above has a dedicated, **code-grounded** guide under
**[`docs/features/`](./docs/features/README.md)** — setup (incl. token/account
and Slack-manifest steps), a full walkthrough, the relevant REST/WS surface,
explicit capabilities & limitations, security notes, and troubleshooting. Start
at the **[features index](./docs/features/README.md)**.

Where everything lives:

| Doc | What it is |
|-----|------------|
| **[Feature guides](./docs/features/README.md)** | One in-depth guide per feature — the definitive reference. Start here. |
| [`docs/contracts/`](./docs/contracts/) — [`api.md`](./docs/contracts/api.md), [`ws.md`](./docs/contracts/ws.md), [`product.md`](./docs/contracts/product.md) | The REST + WebSocket contracts. **Authoritative** for the API shape; the TS types in `ui/src/lib/api/types.ts` mirror them. |
| [`docs/MULTI-USER-RBAC.md`](./docs/MULTI-USER-RBAC.md) | Operator runbook: per-feature roles, isolation, impersonation, API tokens. |
| [`docs/remote-access-runbook.md`](./docs/remote-access-runbook.md) | Operator runbook: reaching Otto from a phone/iPad — Cloudflare tunnel, PWA, share links, email-OTP. |
| [`docs/RELEASE.md`](./docs/RELEASE.md) | The macOS packaging flow — sidecar copy, Tauri build, codesigning, DMG. |
| [`docs/plugins/AUTHORING.md`](./docs/plugins/AUTHORING.md) | How to write a custom sidecar plugin (the host API, manifest, examples). |
| [`docs/design/aws-k8s-consoles.md`](./docs/design/aws-k8s-consoles.md) | The build contract the AWS + Kubernetes consoles were implemented against (engines, RBAC grid, routes, MCP tools). |
| [`marketing/videos/`](./marketing/videos/) | The Remotion source for the in-app **Walkthroughs** (rendered to `marketing/videos/out/`, published to the `walkthroughs` GitHub release by `packaging/publish-walkthroughs.sh` — not bundled). |

The architecture overview lives in the [Architecture](#architecture) section
above and in [`AGENTS.md`](./AGENTS.md); the feature guides and
`docs/contracts/` are the sources of truth.

## Contributing

Issues and PRs welcome. Please run `cargo test --workspace`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cd ui && npm run check`, and
(for UI changes) `cd ui && npm run test:e2e` before opening a PR. The Rust API in
`docs/contracts/` is authoritative — keep the TypeScript types in
`ui/src/lib/api/types.ts` in lockstep.

## License

Released under the [MIT License](./LICENSE).
