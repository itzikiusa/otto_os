# Otto Feature Guides

In-depth, **code-grounded** documentation for every Otto feature — one guide per
feature. Each guide is the definitive reference for that area: what it is, how to
set it up (including tokens, accounts, and ready-to-paste manifests), a full
walkthrough of every sub-feature, the relevant REST/WebSocket surface, an explicit
**capabilities & limitations** section, security notes, and troubleshooting.

> **How to read these.** This index is the map; the README's
> [feature tour](../../README.md) is the elevator pitch. The API itself is
> specified in [`docs/contracts/`](../contracts/) — that contract is
> **authoritative** and these guides describe the running implementation against
> it. Where the two diverge, each guide documents the *code's actual behavior* and
> flags the drift; see [Known drift](#known-drift-between-docs-and-code) below.
>
> _Last verified against the codebase: **2026-09-02**._
>
> **Building or changing a feature's UI?** Follow the
> [design guidelines](../design/guidelines/README.md): tokens, page chrome,
> components, agent-facing patterns, copy, accessibility and the UI review
> checklist.

---

## Agents & automation

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [Rooms](./session-rooms.md) | **My computers**: see and control your other Macs, every screen or a single app as a tab. **Rooms with people**: admission, exclusive terminal control, chat, voice, concurrent presenters, personal pinning and permitted annotations, with or without a session. | My computers: turn on **Let my other Macs control this one** on the other Mac and compare a code; Tailscale away from home. Rooms with people: remote guests need a reachable HTTPS origin. |
| [Home](./home.md) | The personal **dashboard**: up to 4 views of up to 8 live boxes (Agents, a DB dashboard, Kubernetes, Insights, Usage) on a 12-column grid — slide between views (arrows / dots / keys / swipe) with a **30 s auto-rotation**, resize any box in grid units, zoom one to fill the page. Per-device layout; no daemon surface of its own. | `#/home` — first sidebar entry; seeds a default view on first visit. |
| [Agent sessions](./agent-sessions.md) | Running `claude` / `codex` / `agy` / shell as PTY-backed, resumable, idle-suspending sessions — the terminal WS protocol, split/tile, trust & prompt-guard, the activity trail, and driving sessions programmatically. | No setup beyond an agent CLI on `PATH`. |
| [Threads (Experimental)](./threads.md) | Inbox-style conversational workspace (`#/threads`): one list by workspace whose rows keep their place (Approval · Question · Failed · Done · Working, Pinned and History), single · Split · Grid, the composer (Queue vs Steer, Delegate to…, provider switch), subagents and compared models, the approval dock, one side panel (Changes, Files, Browser, More) and one git action in the header, review notes, MCP & ACP, phone layout and shortcuts. | `#/threads` in the Work sidebar group. |
| [Threads — structured agent runtime](./threads-structured-runtime.md) | How T3 Code drives agent CLIs over structured stdio protocols (Claude Agent SDK, Codex app-server, ACP) and how Otto mirrors it: the entity-upsert event model, ACP lifecycle, replay/snapshot, restart recovery, and the PTY safety pipeline applied unchanged. | API only so far; Antigravity, Grok, opencode and Muse over ACP. |
| [Factory](./factory.md) | A board of work items, each one tracked spec → plan → build → verify → review → ship over a Thread Flows run, with gates that need a person, the checks with who ran them, findings, and a confirmed pull request. | A project workspace with a registered repository and an enabled structured agent CLI. |
| [Thread Flows](./thread-flows.md) | The engine behind Factory: preset-driven planning, implementation and review, with live tasks, clarifications, findings and resource health. | A project workspace and an enabled structured agent CLI. |
| [Agent UI control](./agent-ui-control.md) | An agent in an Otto session **drives Otto's own modules where you can see them**: Database Explorer, API client, Git, Browser, Kubernetes, AWS, Kafka, Vault, Workflows, Scheduled Tasks, Personal Agents, Home and the older goal loops' history, usually in the side pane next to its terminal, with a driving bar, highlights and Stop. It's granted per session. Reads and navigation just run; writes ask with an attributed confirm you can allow for the session; prod/guarded targets and outward actions always ask. One catalog (`docs/contracts/ui-commands.json`) → the `otto.ui_*` tools. | Session toolbar **⋯ → Allow UI control**, or **Allow for this session** when the agent first asks. |
| [Agent coverage](./agent-coverage.md) | Which modules an agent can operate itself, per surface (MCP tools × UI-control commands): full / partial / none, plus the most valuable missing operations. | Reference only. |
| [Conversation view, Tasks & Outputs](./conversation-view.md) | The Claude/Codex-app-style **chat** rebuilt from the provider's own transcript on disk (hosted by Threads; the session pane's Terminal · Chat toggle was removed), the two-way **task tracker** (agent plan in, board tasks out via one nudge sweep), and the **Outputs** panel (files/PRs/images with sandboxed previews). | No setup — works for any `claude`/`codex` session. |
| [Agent context injection](./agent-context-injection.md) | How Otto delivers a workspace's soul/skills/memory/hooks into each agent CLI via **out-of-tree bundles** (`~/.otto/context/…`) + per-client launch flags (`--add-dir`, `--append-system-prompt-file`, codex `developer_instructions`) — never touching the repo. Includes the **per-provider matrix** and a **how-to-add-a-new-provider** checklist. | None — automatic at spawn. |
| [AI code review](./code-review.md) | Fan out review agents (one per lens × provider) over a **PR** or your **local working tree**; live per-agent findings, retry, grace period, and the PR-review config. Lenses are data-driven from installed `review` skills. | PR mode needs a git token ([git guide](./git.md)). |
| [Goals](./goal-loops.md) | Goals inside Workflows (Goal Loops folded in): give a **goal**, criteria and a **budget** (iterations + active time) in the **New goal** form; an agent works in an isolated `otto-wf/<run>` worktree (or a research folder) and a **check** step decides every criterion with evidence — a command, a checker agent, or you — until all are met or the run is held **Paused / Blocked / Out of budget** (Resume, Extend and resume…, notes for the next step). The older goal loops are a read-only history with **Continue as a goal**. [Goal templates](./goal-loop-templates.md): the seven **Start from…** kinds. | Workflows → **Run… → A goal…**, or ⌘K **New goal…**; an agent CLI on `PATH`. |
| [Workflows](./workflows.md) | The visual workflow engine — steps + edges + triggers. Agent steps run as **threads on the structured runtime** (terminal runner behind a switch), **independent steps side by side**, provider · model · effort per step, steps that need no agent (check out a PR, run a script, post review comments, check criteria), the **Runs** inbox and a page per run (**Needs you**, holds, Retry step, usage limits that park until the reset), thread retention, one **live status message** in the chat thread, **Optimize**, restart resume, the 2-run queue, multi-repo runs, and the API-client automation runner. | Build in the Workflows tab; manual / webhook / schedule (incl. cron) / event / chat triggers fire today. |
| [Scheduled Tasks](./scheduled-tasks.md) | Recurring agent jobs — a prompt on a cadence (interval / daily / weekly) → a Markdown report → deliver to Slack / Telegram / email / webhook (redacted on the way out). Built-in **ticket-followup-review** preset; also driveable over 7 `otto.*` MCP tools. | Create one in the Scheduled Tasks tab (needs an agent CLI on `PATH`). |
| [Personal Agents](./personal-agents.md) | Grok-bot-style preset agents — a named persona with a **pinned provider + model**, its own memory folder, **1..N schedules** each with a directive, optional browser use, per-agent channel delivery, chat-anytime, and **user-visible rooms** for inter-agent messaging. Includes the per-session model pinning + hourly-refreshed **model catalog** foundation. | Personal Agents tab; four editable example agents are seeded disabled. |

## Source control & product delivery

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [Git & Pull Requests](./git.md) | GitKraken-style repo tabs with a commit graph + WIP/staging panel, stage/commit/discard (file or folder), diffs, an interactive conflict resolver covering merge / rebase / cherry-pick / revert / stash-pop, stash → pull/switch → restore, linked worktrees + submodules as first-class tabs, a **Focus** tab (my PRs + my Jira work), PR review-thread resolve/reply, and agent-drafted PRs (watchable drafting session) that auto-push the branch. Includes **per-provider git-token setup**. | **GitHub** PAT, **Bitbucket Cloud** app password, or **GitLab** PAT → Settings → Git Accounts. |
| [Jira & Confluence](./jira-confluence.md) | Connecting an Atlassian account and importing issues/pages (search by project/space, no key prefix), reading, posting comments back, transitioning/assigning issues, and creating/updating Confluence pages (rich storage-format HTML). | **Atlassian Cloud API token** (email + token, Basic auth) → Settings → Issue Accounts. One account drives both Jira & Confluence. |
| [Linear](./linear.md) | Linear behind the same issue interface as Jira — the account decides the tracker. Teams as projects, identifiers as keys, workflow states as transitions, raw `IssueFilter` JSON search (Examples… + cheat sheet), Product import/publish, agents and workflows; what does not apply (Confluence, attachments, editmeta). | **Linear personal API key** (`lin_api_…`) → Settings → Jira & Linear accounts → Add account → Linear. |
| [Product](./product.md) (optional) | The full product-owner workflow on top of Jira/Confluence: multi-lens/multi-provider analysis + summarizer + open questions, rewrite, test-case generation → Confluence publish, the multi-agent **Plan/Tasks** breakdown, Discovery drafts → RFC/story, the global Learnings base, versioned history, and the background watcher. | Enable Product in **Settings → Appearance → Built-in plugins**. Imports require a connected Jira/Confluence account. |
| [Discovery Chat](./discovery-chat.md) | The blank-canvas discovery flow on the Product page — a persistent, resumable agent thread you feed ideas/transcripts, then publish as an **RFC** or a **Jira story**. | On the Product page; agent CLI on `PATH` (+ Jira to publish a story). |
| [Canvas](./canvas.md) | File-backed visual scenes in two modes — **Excalidraw** (`canvas.json`) or **Mermaid** (`canvas.mermaid`); an agent edits the file. The Canvas page is retired: every scene is mirrored into Design Hall and opens there (`#/canvas` forwards). | Design Hall (Whiteboard), an agent session's Canvas tab, or a Product story's Chat. |
| [Design Hall](./design-hall.md) | The **artifact graph** behind every design studio: projects, artifacts, immutable content-addressed versions (`base_version` → 409), typed version-aware links extracted from `otto://design/…` references (cycle rejection, broken-ref badges), FTS search for the References drawer, captured design signals, live read-only mirrors of Product story attachments + Canvas scenes (**Edit here** takes one over), and the design agent tools. The one home for designs: lobby, studios, autosave, versions (view / compare / restore / approve), PNG/SVG export. | **Design Hall → Designs** in the sidebar; a story's Design tab lists its designs. Grant the `design` feature to non-root users. |
| [Create](./create.md) | The plain-words front door for making things (**Design Hall → Create**, the first tab): describe what you want in one box and Otto plans the people, things, voices and sounds, makes them, shows them together as one scene and lets you steer with words and pins; or choose one thing (character, object, voice, sound). Written for a non-technical reader. | **Design Hall** in the sidebar opens on it. Characters and objects need the local Otto Forge kit; voices work with the Mac's own voices. |
| [3D Studio, Voice Studio & Otto Forge](./otto-forge.md) | 3D generation and pipeline stage jobs (generate / game-ready / rig / animate) through registered providers, Voice Studio TTS providers and clips with workspace export, and the local Apple Silicon **Otto Forge** pipeline (`forge/`) that plugs into both: game-ready meshes with LODs and collision, an 895-clip animation library, and Kokoro / Qwen3-TTS dialogue with mouth cues. | 3D: **⋯ → 3D generation providers…** in the Design Hall lobby. Voice: **Design Hall → Voice**. Forge: `forge/install.sh`, then `bin/forge-doctor`. |

## Team communication

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [Channels — Slack & Telegram](./channels-slack-telegram.md) | Bridge a Slack or Telegram thread to an agent session (messages + files relayed both ways, one agent per ticket, idle auto-archive), plus **Broadcast** (one literal message to many live sessions). | **Slack uses Socket Mode** — includes a **copy-paste app manifest** with the exact scopes/events. **Telegram** via @BotFather (long-poll). |

## Data & infrastructure

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [Connections — SSH & SFTP](./connections-ssh-sftp.md) | Defining connections (SSH / MySQL / PostgreSQL / Redis / MongoDB / ClickHouse) in the unified hub tree (Kafka clusters included), interactive PTY sessions, **SSH tunnels** (`-L` vs SOCKS5 `-D`, with the MongoDB `+srv` reason and the bastion `AllowTcpForwarding` gotcha), and the **SFTP file browser** over SSH. | Add a connection; secrets go to the Keychain. |
| [Session network profiles](./session-network-profiles.md) | Managed per-session bastion TCP forwards, explicit endpoint/environment mappings, live tunnel status and lifecycle cleanup for agent-run programs. | Choose an SSH connection and named endpoints in New session. |
| [Database Explorer](./database-explorer.md) | A TablePlus-class browser for MySQL / PostgreSQL / Redis / MongoDB / ClickHouse: lazy schema tree, per-engine autocomplete, query tabs with true multi-statement batches, an auto row `LIMIT`, cancel and detached runs that survive navigation, a virtualized results grid with approval-gated inline/JSON edits (batched per row), full mongosh scripts, index management from the Structure view, query plans, a visual JOIN builder, ClickHouse dashboards/widgets, "examine schema with an agent", file import and streaming CSV/format export. | Reuses connection profiles; engines configured here. |
| [Message Brokers (Kafka)](./message-brokers.md) | Connect Kafka clusters (incl. **AWS MSK over an SSH bastion** via the in-process Kafka-aware proxy), browse topics, peek/produce, consumer-group lag, topic configs, Schema Registry, and an Overview with CPU/RAM. PLAINTEXT/TLS + SASL PLAIN/SCRAM, prod/read-only guards. | Add a cluster; MSK path documented step-by-step. |
| [Browser](./browser.md) | A workspace-scoped web browser: reader tabs (fetch → markdown, JS-capable via a Lightpanda sidecar with plain-fetch fallback), DOM annotations you can send into a live session or save to the Vault, a CSS-selector query, page summarize, Keychain-backed Site Credentials with opt-in governed agent login, and 5 `browser_*` agent MCP tools. Every fetch is netguard-checked. | Paste a URL in the Browser tab; no setup needed (`brew install lightpanda-io/tap/lightpanda` for JS-rendered pages). |
| [Sign-ins](./sign-ins.md) | Otto signs in to services behind **Cloudflare Access** with an **Entra ID (Azure)** account by itself: provider choice, user name, password (typed once, on the exact hosts you confirmed), then **you only do the second factor** (approve, match the number or enter a code; also on the phone). The session stays in the Keychain, renews silently, and serves Jenkins, Argo CD, Kubernetes and the API client; a refused one reads "Signed out" with a Sign in button. | Settings → **Sign-ins** → Add, then choose it in the connection. Needs Otto's Chromium (Settings → Browser). |
| [Kubernetes console](./kubernetes-console.md) | A k9s-class console over any kubeconfig context (or a pasted kubeconfig / an EKS import): namespaces, nodes, 16 resource kinds incl. **Argo Rollouts** and **Argo CD Applications** with health colouring and metrics, describe/manifest/events (secrets redacted), streaming `logs -f`, `exec` shells and a k9s tab as Otto sessions, and audited actions (restart, scale, rollout undo/promote/abort, Argo sync/refresh/redeploy, CronJob trigger) — every one a plain `kubectl` command. Self-installs `kubectl`/`k9s`; never edits `~/.kube/config`. | Kubernetes → pick a context; `kubectl` installs on demand. |
| [Kubernetes monitoring](./kubernetes-monitoring.md) | Opt-in per-cluster dashboard: user-defined HTTP probes on every pod (`/actuator/info`, `/actuator/prometheus`, `/metrics`… JSON mappings or Prometheus text), metrics-server when RBAC allows (denials shown verbatim), restart **classification** (OOM / crash / liveness / planned rollout·scale·drain·Otto action / unknown) so a deploy never masks an OOM, ClickHouse-backed overview + per-workload trends + events timeline, and a `k8s_health` digest that powers the **Kubernetes watchdog** personal-agent template (15-minute report with a verdict). | Kubernetes → Monitor → cluster → Settings → preset → Test probes → enable. |
| [CI](./ci.md) | Providers: Jenkins. Jenkins controllers and the **CI** page: the job tree (folders, multibranch), queue and agents, a build's stage graph, live log (whole or per stage), tests, artefacts and changes, and confirmed **Build / Abort / Rebuild** (typed job name on prod). In the IDE: Jenkinsfile colouring, Structure, Otto's own Jenkinsfile language server (completion and hover from the controller's step catalogue, go to definition into shared libraries), controller lint on save, six advice rules with quick fixes, **Try on controller (Replay)** with a diff and deploy markers, **Diagnose with an agent**, and read-only `otto.jenkins_*` agent tools. Every controller is shared by everyone with CI access. | CI → **Add connection** (Provider Jenkins: URL, user, API token; CI Admin in Otto). |
| [CI/CD — versions per environment](./ci-environments.md) | The Jenkins job's **Environments** tab: environment presets (branch + path + Argo CD templates) and job links, the version git says each environment runs, compare two environments (version-file diff + source commits), the source repository's releases, the `otto.ci_environments` tool. | Link a job from its link editor; git uses this Mac's SSH access. |
| [Argo CD](./argocd.md) | Argo CD connections (API token in the Keychain, environment tag): applications, tree, history, events, diff, manifests, pod logs and Argo Rollouts; confirmed sync / refresh / rollback / stop and Rollout actions; `otto.argocd_*` agent tools (reads free, actions approval-gated, narrowable auto-approve rules). | Argo CD connection (CI Admin): URL + a local account's API token. |
| [GitHub Actions](./github-actions.md) | GitHub Actions on the CI/CD page: per-repo waiting / running / recent runs (one ETag-revalidated request per repo), a run's jobs graph from the workflow file's `needs` (matrix and reusable workflows grouped), live steps, each finished job's log in the Jenkins log view, annotations, artefacts, changes and history; confirmed run-workflow (inputs), re-run all / failed / one job, cancel and deployment review; `otto.gha_*` agent tools (reads free, actions approval-gated). | Settings ▸ Git accounts (github.com token), then CI/CD → add a GitHub Actions connection with its repositories. |
| [AWS console](./aws-console.md) | Browse and operate AWS through the `aws` CLI v2 per saved **account** (SSO profile or access keys — secrets in the Keychain, `~/.aws` never written): **S3** (read-only browse/preview/download), **SQS** (peek/send/purge/redrive), **EC2** (list/start/stop/reboot), **Athena** (catalog, editor, results in the DB Explorer grid, history), **EKS** (clusters → one-click import into the Kubernetes console). Per-service RBAC, on-demand CLI install, SSO-expiry "Sign in" flow. | Open **AWS**; pick a profile from `~/.aws/config` or paste keys. Installs the CLI if missing. |

## Knowledge & quality

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [Vault](./vault.md) | The **docs home** (`otto-vault`): register a local folder of markdown files (incl. a live Obsidian vault) and get Obsidian-parity browsing/editing — file tree, editor ⇄ reading view, wikilinks + backlinks, tags, one find field for titles and text (FTS5), a scalable graph — plus the **OKF** documentation standard (deterministic validator + templates) and full agent access over MCP. Files are the source of truth; SQLite holds only a derived, rebuildable index. | Local-first, dependency-free; point it at an existing Obsidian vault. |
| [IDE](./ide.md) | Unified **IDE** (`#/ide`, with the built-in **Scratches** project) over **Local** and **Remote SSH** targets: multi-cursor CodeMirror 6 editor with prefix/suffix & JetBrains/Standard keymaps, OS/arch **SDK & Toolchain installer** (Java, Python, Rust, Go, Node/TS), per-project **Environments & Run Configurations**, inline **Gutter Run/Debug**, full **DAP debugger**, **LSP intelligence**, live **DB Watch**, **Share with Friends** live collaboration, runtime **IDE plugins**, plus built-in [Scratches](./scratches.md). | `#/ide` → open a workspace or switch to **Scratches** (`#/workbench`). |
| [Security scans](./security-scans.md) | Local project vulnerability, secret, misconfiguration and license checks using managed Trivy, with static analysis from Opengrep. | Named IDE projects. |
| [Scratches](./scratches.md) | Each user's scratch folder (`~/Otto/Scratches/<user>`) as the built-in **Scratches** project in the IDE, the same in every workspace: ⌘K **New scratch file…**, **Preview** (Markdown, HTML, SVG, Mermaid, D2, JSON), SQL/XML formatting, **Send to…** DB Run on…, API client, a session or the Vault; old Workbench docs copied in once. |
| [Skills library](./skills-library.md) | The bundled, versioned first-party skill catalog you browse and install/update from Settings; how installed skills drive Review lenses, Product analysis, and Insights. | Installs to `<data_dir>/library/skills/`. |
| [Skills Lab (evaluator)](./skills-evaluator.md) | The evaluator tab of the three-tab **Skills Lab** (viewer/editor with multi-file CRUD + zip import, multi-agent skills review with an apply-fixes agent, evaluator): benchmark a skill — run implement → validate → score → improve across iterations/providers, view a run report, and compare runs side-by-side. | Settings → Skill Eval for defaults. |
| [Self-improvement](./self-improvement.md) | The optional, gated engine that reflects on recent sessions and proposes edits to **skills (`SKILL.md`) and memory (`*.md`) only** — never repo code — with tiered autonomy (auto-apply vs. approval queue) and optional channel notifications. | Off by default; enable in Settings. |
| [Review Findings Workflow](./review-findings.md) | Turns AI-review findings into tracked records — an 11-field `Finding`, a 6-state disposition machine, an immutable timeline, seven agent-backed actions (fix/verify/Jira/repo-rule/…), durable repo rules, and an exportable evidence bundle that ingests verified findings into workspace memory. | Sits on top of [AI code review](./code-review.md). |

## API & integration surface

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [API client (REST workbench)](./api-client.md) | The built-in "Postman": collections, request builder (HTTP/SSE/WS/gRPC), environments + `{{vars}}`, response viewer, history, and automations. **Outbound is SSRF-guarded** (localhost/RFC1918/cloud-metadata blocked). | In-app; no external setup. |
| [Storage](./storage.md) | Disk use per category (database tables, usage store, files) with previewed "older than N days" clean-ups and opt-in automatic retention. | Settings → Storage; root administrator. |
| [Backup, restore, and Git snapshots](./backup-restore.md) | Saved-data archives with restore previews, portable Git snapshots and explicit sync, plus connection exports with optional passwords. | Settings → Backup & Restore; root administrator. |
| [Daemon HTTP API](./daemon-http-api.md) | Driving Otto **programmatically** over `ottod` (`http://127.0.0.1:7700/api/v1`): authentication (PAT / login / share / ingest tokens), a navigable domain map of the REST surface, the WebSocket terminal & event streams, the async-202 pattern, and an explicit **what-you-can / cannot** list. | Create a PAT → Settings → Personal Access Tokens. |
| [Resource access and reviewed database changes](./resource-access-and-database-changes.md) | Group and user rules intersect page visibility, resources and operations across DB/SSH, MCP, AWS/S3 and Kubernetes; reviewed MySQL/PostgreSQL changes with immutable approval and attempt history. | Settings → Access groups; open a resource’s Access editor. |
| [MCP](./mcp-control-plane.md) | Govern MCP tool calls in the call path (allowlist → policy → single-use approval → dry-run → fail-closed audit → stats) **and** expose Otto outward as an MCP server (the `otto.*` tool catalog across every feature — workflows, git/PRs, issues, brokers, vault, read-only DB, scheduled tasks, AWS, Kubernetes, … — over scoped per-user tokens, stdio or Streamable-HTTP), with a live-agent gateway. Background: the original [design](./mcp-control-plane-design.md) and [implementation plan](./mcp-control-plane-plan.md). | Register a server, or enable Otto Server in the MCP tab. |

## Observability

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [Usage & cost](./usage-and-cost.md) | The embedded ClickHouse engine that tails Claude/Codex transcripts (zero instrumentation) for per-turn token usage and cost — input/output/cache-read/cache-write breakdown, provider/day/session rollups, system CPU/RAM, retention TTL, and opt-in budgets. | Install ClickHouse via the in-app one-liner. |
| [Insights](./insights.md) | Scheduled, multi-provider "catch-up" reports (daily/weekly/monthly) that turn recent activity into action-first HTML summaries, generated on demand and cached. | Toggle in Settings → Insights. |

## Access, security & UX

| Guide | What it covers | Quick-start note |
|-------|----------------|------------------|
| [Multi-user, RBAC & sharing](./rbac-multiuser-sharing.md) | Per-feature roles (None < View < Edit < Admin) and the grant matrix, per-workspace membership (the **By user** tab grants several workspaces at once), per-session isolation & data ownership, the admin overview + terminate, audited impersonation, API tokens, and the scoped-share + email-OTP model. | First run sets a root password. |
| [Remote Otto MCP](./remote-mcp.md) | Connect Claude Code or Codex directly to another Mac through a certificate-pinned stdio bridge. | Settings → Remote computers → MCP setup. |
| [Remote / mobile access](./remote-mobile-access.md) | Connect to another Otto from Settings → Remote computers, sign in separately, save addresses and find Macs on Tailscale. Includes tunnel and LAN setup, PWA installation, scoped share links and email verification. | The destination needs HTTPS. Local access stays loopback-only by default. |
| [Remote work](./remote-work.md) | Run a build or a test on another Mac with Otto: it sends the project's files (never ignored ones or `.env`), keeps build caches there, streams the output, keeps the exit code and brings back the files you name. That Mac opts in and approves you by a matching code. Agents use it through `otto.remote_*`, with approval. | Settings → Remote computers → Let this Mac run work (there), Add computer (here); then IDE → run menu → Run on another Mac. |
| [Phone access (Tailscale + QR pairing)](./phone-access.md) | Reach Otto from your own phone over your tailnet, or without Tailscale through an opt-in Cloudflare tunnel of your own: turn `tailscale serve` on/off from Settings (never Funnel), pair the phone with a QR + matching 6-digit code approved on the Mac, a revocable per-phone device token, and "Continue on phone" from any session or thread. | Tailscale on the Mac and the phone; owner on the Mac. |
| [Phone version (light)](./phone-light-version.md) | An opt-in, per-device light version for phones: six modules (tabs Threads, Workflows, Connections, Git, API; Usage in the ⋯), Threads as the landing page, a small ⋯ for notifications, Settings, sign out and the machine row, and a calm "not in the light version" page for any other module (its code never loads). | Bottom nav → More → **Light version**; **Full app** to switch back. |
| [Using Otto on mobile](./mobile-usage.md) | Task-oriented: install the PWA, what the touch UI looks like (phone/tablet/desktop shells, bottom nav, drawers), running & typing into a session on a touchscreen (DOM-renderer terminal, key accessory bar), per-device session view, and limits. | Make Otto reachable first (see remote access). |
| [Sharing a session](./session-sharing.md) | Task-oriented: mint a scoped viewer/editor link to **one** session for someone with no account, optionally email-OTP gated; what the guest sees; revoke (with immediate eviction). | OTP shares need a verified Gmail sender. |
| [RTL & responsive shell](./rtl-and-responsive.md) | Right-to-left support (incl. the terminal-bidi mode), the responsive phone/iPad shell (breakpoints, collapsible sections, touch terminal), light/dark theming, the per-device session view, and how the E2E suite verifies it all. | Settings → Appearance. |
| [Multi-window](./multi-window.md) | Open any number of Otto windows (**File → New Window**, `⌘⇧N`), each an independent workspace surface (own module, workspace, session tabs, splits, view mode); quitting snapshots the whole window set (frames/screens/fullscreen) and the next launch restores it. Sessions live in the daemon — windows hold only references, so nothing restarts or duplicates. | Desktop app only; browser/E2E use `?win=<id>`. |
| [Detachable panes](./detachable-panes.md) | Float either side of a split in a native window, move it between displays, and return without recreating the live views or changing agent-control permissions. | macOS desktop app; start with a side-by-side layout. |
| [Snipping Tool](./snipping-tool.md) | One-gesture screenshots for agent work: a system-wide shortcut (default ⌘⌃⇧2, fires while another app is frontmost) → native region select → annotation editor (boxes/arrows/text/pixelate/badges, colors, undo) — the image is **on the clipboard at every step** (capture + each edit auto-copies), ready to paste into a session. | macOS; grant Screen Recording to `ottod` on first capture. |
| [Clipboard History](./clipboard-history.md) | Raycast-style history of what you copied: ⌘⌃⇧V over any app, type to filter, Return pastes back into that app; text, links, file paths and images with source app, size and times copied; pin, delete, pause, clear. Off until you turn it on; stored only on this Mac and never shared with agents or the daemon. | Desktop app only; macOS "Paste from Other Apps" set to Allow; Accessibility for Return to paste. |
| [Keep Awake](./keep-awake.md) | A lighter `caffeinate`: keep the Mac and its display awake for 15 min / 1 h / 2 h / a custom time / indefinitely, from the menu-bar icon, ⌘K or ⌘⌃⇧C; the time left shows beside the menu-bar icon and in the status bar. | Desktop app only; ends on quit or crash. |
| [Updates](./updates.md) | Check for Updates and automatic download for release builds: a quiet sidebar row above Help (Update to … → Downloading… → Restart to update), one Update dialog with sanitised release notes, a restart step that lists what keeps running and what ends, a rollback notice after a failed update, and Settings → Updates. | Desktop app, root, release build; source builds update from git. |
| [Help](./help.md) | The in-app **Help** page (`#/walkthroughs`): one code-grounded README per module plus Basics, searchable by title, text and **shortcut keys**, deep-linkable, with an **Open <module>** button — and one short **tour film** whose chapters link to the guides. Adding a guide is dropping a markdown file in `ui/src/modules/help/sections/`. | Sidebar footer → **Help**, **Help → Otto Help**, or ⌘K → "Go to Help" / "Open the … guide". |
| [Custom plugins](./plugins.md) | Runtime, out-of-process sidecar plugins (install/enable/remove without rebuild): the supervisor, reverse-proxy + iframe UI, the scoped host API, and slug-keyed RBAC. User/operator companion to the [authoring guide](../plugins/AUTHORING.md). | Settings → Plugins (installed app needs a rebuild to surface). |

---

## Conventions

- **Code-grounded.** Every claim is verified against the crate(s) and UI module(s)
  that implement it. Endpoints, WebSocket events, setting keys, and UI labels are
  the real ones. Where a feature is partial, stubbed, or deferred, the guide says so.
- **`docs/contracts/` is authoritative** for the API shape; these guides describe
  behavior and link back to the contract sections.
- **Secrets** (git/Slack/Telegram/Jira/connection passwords) live in the macOS
  **Keychain** via `otto-keychain`; the SQLite DB stores only opaque key references.
  (The one current exception — API-client environment values — is noted in that guide.)
- **Loopback-only by default.** The daemon does not accept network connections
  unless you explicitly enable remote access.

## Known drift between docs and code

These are discrepancies the guides surfaced between the **frozen contracts /
seed docs** and the **running code** (as of 2026-06-26). Each feature guide
documents the code's real behavior; this list is a maintenance to-do for the
contract owners.

- **`ws.md` review statuses** — lists `queued|running|done|error|cancelled`, but the
  review runner only emits `running|done|error` (no cancel path today). See
  [code-review](./code-review.md).
- **`ws.md` budget `direction`** — says `"recovered"` is reserved, but the code
  already emits it (and the UI handles it). See [usage & cost](./usage-and-cost.md).
- **`api.md` Usage table** — omits `GET /usage/by-kind`, `GET /usage/attribution`,
  and `POST /usage/forecast`, which are all wired. See [usage & cost](./usage-and-cost.md).
- **`api.md` Product draft route** — shown as `POST`; the real method is `PATCH`.
  See [product](./product.md).
- **`docs/contracts/product.md`** — still says analysis agents are "claude-backed
  (v1)", but each lens × provider now runs as a real openable session
  (multi-provider is live). See [product](./product.md).
- **Vault** — rebuilt as **Vault v3, the docs home** (file-backed markdown
  vaults + OKF): the old embedder/vector-recall drift item is obsolete — all
  embeddings/vector search were removed, and the memory layer is keyword-only
  (`semantic`/`hybrid` accepted as coercing aliases). See [vault](./vault.md).
- **Skill catalog** — `otto-skills/SKILL_AUTHORING.md` describes a five-category
  catalog, but the crate currently ships `review` (17), `development` (12) and
  `insights` (1) under `crates/otto-skills/assets/skills/`; the `product` skills
  are auto-seeded from `otto-product`. See [skills library](./skills-library.md).
- **Insights auth** — `api.md` labels the endpoints `root`, but the code enforces
  RBAC `Insights` tiers (with config/run effectively root-gated today). See
  [insights](./insights.md).
- **AGENTS.md crate/module map** — previously mislabeled `otto-orchestrator` as the
  review engine (it is the Claude-PTY agent runner / ⌘K planner; the review engine
  is in `otto-server`) and omitted `otto-brokers`, `otto-ssh`, `otto-memory`,
  `otto-netguard` and the `brokers`/`plugins`/`share`/`vault` UI modules. **Fixed**
  alongside these docs.
- **README feature tour** — now also lists **Goal Loops**, **Canvas**,
  **Scheduled Tasks**, **Skills evaluator** and **MCP**
  (previously also missing Custom plugins & Workflows), and as of 2026-09 the
  **Browser**, **AWS console**, **Kubernetes console**, **Personal Agents**,
  **Multi-window** and **Snipping tool**. **Fixed** alongside these docs.
- **`api.md` Canvas `assist_scene`** — the contract (#107) says it "does not
  mutate", but the code commits `doc_json` and broadcasts `CanvasUpdated` /
  `CanvasSessionStarted`. The active `CanvasPage` is file-backed-per-scene; the
  legacy node-graph + Present/Toolbar surface is **unmounted**. See [canvas](./canvas.md).
- **Canvas draft / Discovery method** — the draft-write behind `apply_draft` is
  registered as `patch(update_draft_body)` (real method **PATCH**), and a
  Discovery chat is **one persistent resumable session per chat** (history is not
  replayed). See [discovery-chat](./discovery-chat.md).
- **MCP design doc vs code** — there is no `mcp_gateway_enabled` toggle (gateway
  tools surface additively) and no dedicated `McpApprovalPending` /
  `McpServerHealth` WS event (the gateway uses the generic `notice`). See
  [mcp-control-plane](./mcp-control-plane.md).
- **Review Findings gating** — there is no `Feature::ReviewFindings`; findings are
  gated by `Git`, and repo rules by `Context`. The `Finding` disposition machine
  (`open · accepted · false_positive · fixed · verified · waived`) is distinct
  from the engine detection `state`. See [review-findings](./review-findings.md).

- [Workspace context](projects.md) — workspaces are the shared project boundary: instructions, references, memory and decisions automatically apply to their agent sessions.

- [Subscription accounts](subscription-accounts.md) — separate Claude/Codex subscription logins, per-session selection and stable resume identity.

- [Application telemetry and profiling](./application-telemetry.md) — opt-in local OTel collection, Usage › Diagnostics, CPU/RAM monitoring and daily slow-operation suggestions.
