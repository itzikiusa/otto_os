# Otto

Run coding agents side by side on your Mac. Ask Claude Code or Codex to trace a
bug, follow the commands it runs, and review the resulting diff against the
same checkout. Otto keeps the conversation, terminal, editor and Git history
together in a workspace.

**[Download for Apple Silicon](https://github.com/itzikiusa/otto_os/releases/latest)** ·
[Watch the three-minute tour](https://github.com/itzikiusa/otto_os/releases/download/walkthroughs/otto-tour-20261128.mp4) ·
[Feature guides](docs/features/README.md) ·
[Build from source](#build-from-source) ·
[Changelog](CHANGELOG.md)

![Two agent conversations open side by side in Threads, with a workspace file on the right](docs/screenshots/threads-split.jpg)

## Download (prebuilt DMG)

1. Open the [latest stable release](https://github.com/itzikiusa/otto_os/releases/latest)
   and download `Otto_<version>_aarch64.dmg` for an Apple Silicon Mac.
2. Open the signed, notarized disk image and drag **Otto** into **Applications**.
3. To use a coding agent, install its CLI and sign in with that provider.
   The first-run tool check shows what Otto can find. You can also start with a shell.

For Intel Macs, use the [local build instructions](docs/RELEASE.md#local-build).
Linux hosts can run the [daemon and browser UI](#linux).

### Updates

On a release build, the root account can use **Otto → Check for Updates…**.
Otto can download and prepare an update in the background. You choose when to
restart. To try preview builds, turn on **Settings → Updates → Include release
candidates**. See the [update guide](docs/features/updates.md) for what happens
to running sessions.

### What's new in 0.8.4

- **Next-generation local Security Scanner.** Adds native GitHub Actions CI/CD scanning, native Dockerfile/Kubernetes/Terraform IaC scanning (100% F1 in 4.2 ms), a 19-rule zero-leak secret detector, expanded polyglot AST SAST rules (including Rust & TS Prototype Pollution/ReDoS/JWT/Python SSTI), 6-ecosystem lockfile dependency chains with direct-parent upgrade guidance, polyglot call-graph reachability, `osv-scanner`/`cargo-audit`/`grype` adapters, transitive multi-engine consensus, `.ottoignore`/`.snyk` expiry policies, and SARIF v2.1.0 round-trip parity.
- **Full-application performance overhaul (5 iterations, 2,655 verified improvements).** Major algorithmic and I/O speedups across all 57 Rust crates, SQLite schema/queries (`0307`–`0310` with 50 redundant B-trees dropped), Tauri desktop, and all 38 Svelte 5 UI modules — including pooled HTTP clients, hoisted `LazyLock<Regex>`, streaming parsers, cached `Intl`/`RegExp` helpers, and 315 audited `$state.raw` collections.
- **Broad reliability, security, and UI correctness hardening (5 iterations, 2,044 verified fixes).** Unified symlink-safe atomic persistence (`0o600` preserved from creation), bounded HTTP body caps, CLI `--` & process-group guards, UTF-8/overflow/mutex hardening, zoom-safe viewport clamping, IME composition guards, and zero raw `JSON.parse()` calls left in `ui/src/`.

Read the [0.8.4 release notes](CHANGELOG.md#whats-new-in-084) or browse the [full changelog](CHANGELOG.md).

## Your first workspace

Set a password for Otto’s local root account and choose a project directory
you trust. A [workspace](docs/features/projects.md) gives sessions a common
folder, instructions and project decisions.

> **Check access before starting an agent.** Built-in terminal agents skip
> permission prompts by default. To use the CLI’s own permission mode for new
> sessions, turn off **Skip permission prompts** in **Settings → Providers →
> Permissions**. Workflow steps have separate access settings. New agent
> threads in workflows default to **Full access**, which allows commands and
> file edits without asking. Choose **Supervised** in the step for approvals.

Open **Threads → New thread** and choose a repository and provider. Select
**Supervised** in the composer if you want the agent to ask before running
commands or changing files. Try a question you can check against the code.

> Trace one request from its entry point to storage. Link the files and tests
> that explain the behavior. Leave the working tree unchanged.

Open the linked files to check the answer. For a change that needs several
agents, pick a [Thread Flow](docs/features/thread-flows.md) and enable **Pause
after planning** to review the checklist before implementation. Use **Git**
to inspect the changes and decide what to stage.

### Check what will go into a commit

Open **Git → History → Changes**. When the index is empty, Otto checks
all the listed changes by default. A new folder can appear as one path.
Its line count includes every non-ignored text file inside. Uncheck a file
to leave it out, or use **Pick hunks** to include part of an edit.

The **Included** total follows the proposed commit. Filtering changes which
rows you see and which files a bulk action affects. It does not change what
you have already included. Binary files add no lines. If Otto cannot read a
file or a new file exceeds the 4 MiB summary limit, the header says
**Incomplete line count**. See the [Git guide](docs/features/git.md) for
staging, recovery, and limits on very large change lists.

### Undo a discard

In **Changes**, check the selection before confirming. Discarding a
collapsed untracked folder removes its untracked files and leaves ignored
files and tracked edits in place. When Otto saves a backup, choose **Undo**
in the notification or open **Recovery** within 30 days. Git needs a first
commit and a resolved index to save that backup.

## Features

Press **⌘K** to jump to a page. Use **⌘⇧N** to open a [second window](docs/features/multi-window.md)
if you want to keep a session in view while working elsewhere.

### Work with agents

- **[Threads](docs/features/threads.md)** brings questions and approvals to the top of the inbox. Compare agents in a split view, delegate part of a task or leave review notes on a diff.
- **[Agents](docs/features/agent-sessions.md)** opens interactive terminals for coding CLIs, custom providers and shells. Split panes, leave a session running in the background or return to an archived conversation.
- **[Rooms](docs/features/session-rooms.md)** lets a teammate join a live session. Share your screen, annotate it and hand over terminal control.
- **[Workflows](docs/features/workflows.md)** connects agent steps, scripts, requests and approvals. Run independent steps in parallel, inspect a failed step or set a [goal](docs/features/goal-loops.md) with acceptance criteria and a budget.
- **[Personal Agents](docs/features/personal-agents.md)** have their own instructions, memory and schedules. Set up [recurring reports](docs/features/scheduled-tasks.md) or connect [Slack or Telegram](docs/features/channels-slack-telegram.md) to work from a conversation.

### Build and review

- **[IDE](docs/features/ide.md)** opens local and SSH projects with language servers, test runners and a debugger. Use [Scratches](docs/features/scratches.md) for snippets and [Security](docs/features/security-scans.md) to investigate findings.
- **[Git](docs/features/git.md)** shows commit history, worktrees, conflicts and pull requests. Run a [multi-agent review](docs/features/code-review.md) on a PR or local changes and [track findings](docs/features/review-findings.md) through verification.
- **[Product](docs/features/product.md)** turns [Jira and Confluence](docs/features/jira-confluence.md) or [Linear](docs/features/linear.md) work into stories and test cases. Compare versions in [Design Hall](docs/features/design-hall.md), sketch a [whiteboard](docs/features/canvas.md) or [create assets](docs/features/create.md).
- **[Vault](docs/features/vault.md)** indexes a folder of Markdown notes with search, backlinks and a graph. In **Skills Lab**, [install skills](docs/features/skills-library.md) and [compare evaluation runs](docs/features/skills-evaluator.md).

### Inspect systems and usage

- **[Connections](docs/features/connections-ssh-sftp.md)** brings SSH, SFTP, [Kafka](docs/features/message-brokers.md) and [Database Explorer](docs/features/database-explorer.md) together. Query MySQL, PostgreSQL, Redis, MongoDB and ClickHouse, including through SSH tunnels.
- **[API](docs/features/api-client.md)** organizes requests, environments and history for HTTP, GraphQL, SSE, WebSocket and gRPC. Open [Browser](docs/features/browser.md) to annotate a page and send it to a session.
- **[CI/CD](docs/features/ci.md)** covers Jenkins, [GitHub Actions](docs/features/github-actions.md) and [Argo CD](docs/features/argocd.md). Inspect local containers, [AWS resources](docs/features/aws-console.md) and [Kubernetes workloads](docs/features/kubernetes-console.md) from the same sidebar.
- **[Usage](docs/features/usage-and-cost.md)** shows reported tokens, plan limits and session history. Local ClickHouse powers the breakdowns. Costs are estimates and can differ from your bill. Add a view to [Home](docs/features/home.md) or schedule an [Insights](docs/features/insights.md) report.

## Screenshots

These examples use sample projects and data. Open an image for the full view.

| [Git · Pull request files](docs/reviews/otto-081-rc2/git-files.png) | [API · Request and response](docs/reviews/otto-081-rc2/api-dark.png) |
| :--- | :--- |
| ![Changed files and checks for a pull request](docs/reviews/otto-081-rc2/git-files.png) | ![A saved orders request and its JSON response](docs/reviews/otto-081-rc2/api-dark.png) |
| **[Workflows · Failed run](docs/reviews/otto-081-rc2/workflows-failed.png)** | **[Usage · Daily breakdown](docs/reviews/otto-081-rc2/usage-detail.png)** |
| ![Release validation stopped at a failed step](docs/reviews/otto-081-rc2/workflows-failed.png) | ![Daily usage chart, model contributions and plan limits](docs/reviews/otto-081-rc2/usage-detail.png) |
| **[Connections · Saved profiles](docs/reviews/connections-081/desktop-browser-library-light.png)** | **[Database Explorer · Query results](docs/screenshots/database-workbench.jpg)** |
| ![Connection names, engines, environments and status](docs/reviews/connections-081/desktop-browser-library-light.png) | ![A SQL editor with a schema tree and results grid](docs/screenshots/database-workbench.jpg) |

More views are available in the [screenshot gallery](docs/screenshots/) and
the [RC2 review](docs/reviews/otto-081-rc2/README.md). For short videos,
open **Help → Walkthroughs** in Otto.

## Configuration & secrets

- **Local data.** On macOS the default data directory is `~/Library/Application Support/Otto`. Check **Settings → Trust & safety** for the active secret store. macOS supports Keychain items or an encrypted store with its master key in Keychain. [Backups](docs/features/backup-restore.md) exclude stored credentials and repository working trees.
- **Remote access.** The daemon listens on `127.0.0.1:7700` by default. Pair another Mac in **Settings → Remote computers**. To continue a session on your phone, [pair over Tailscale](docs/features/phone-access.md) and approve the device on your Mac. See [remote access](docs/remote-access-runbook.md) and [roles and permissions](docs/MULTI-USER-RBAC.md) before sharing access.
- **Agent tools.** The [MCP Control Plane](docs/features/mcp-control-plane.md) manages tools, approval rules and scoped tokens. Connect [external clients](docs/features/remote-mcp.md) or grant an agent [control of Otto’s UI](docs/features/agent-ui-control.md) for a session. Agent providers and integrations can receive the prompts and data you send them.

## Build from source

### macOS

Start with Xcode Command Line Tools, Git and [rustup](https://rustup.rs/).
The repository pins [Rust](rust-toolchain.toml) and [Node](.nvmrc). The
example uses Homebrew for native dependencies and nvm for Node.js and npm.

```bash
git clone https://github.com/itzikiusa/otto_os.git
cd otto_os
brew install cmake openssl@3
nvm install
npm --prefix ui ci
npm --prefix ui run build
cargo build --locked --release -p ottod --features embed-ui
```

Build the UI first. The `embed-ui` feature packages `ui/dist` into the daemon
so it can serve the browser UI. To try it alongside an installed copy, use a
separate data directory and an unused port.

```bash
OTTO_DATA_DIR="$HOME/.otto-dev" OTTO_PORT=7788 ./target/release/ottod
```

Open <http://127.0.0.1:7788/>. For the native desktop app, follow the
[local build and signing checklist](docs/RELEASE.md#local-build).
The [deployment script](packaging/README.md) replaces the installed app
and relaunches it. Source builds get updates by rebuilding from Git.

### Linux

The [Linux installer](install-linux.sh) builds the headless daemon and
browser UI. The native desktop shell requires macOS. Run
`./install-linux.sh --help` to review dependency installation, memory
requirements and the optional systemd service. The installer selects a
plaintext file store for secrets with owner-only permissions.

## Development

For UI hot reload, stop the example daemon above with **Ctrl+C**. Run the
following commands in separate terminals from the repository root. The UI
defaults to port 7700 for the daemon. This example uses port 7788 and a
separate development database.

```bash
# Terminal 1
OTTO_DATA_DIR="$HOME/.otto-dev" OTTO_PORT=7788 cargo run --locked -p ottod
```

```bash
# Terminal 2
npm --prefix ui run dev -- --port 5173 --strictPort
```

In a fresh browser profile at <http://localhost:5173/>, run this once in the
developer console. To restore the default, remove the `otto_base` key and reload.

```js
localStorage.setItem('otto_base', 'http://127.0.0.1:7788')
location.reload()
```

### Architecture

The [Tauri 2 shell](apps/desktop/src-tauri/) hosts the [Svelte 5 UI](ui/) and
supervises [`ottod`](crates/ottod/). The UI communicates with the Rust daemon
over HTTP and WebSockets. The daemon owns sessions, Git operations, integrations
and SQLite state. The desktop shell has its own Cargo workspace.

| Reference | Start here |
| --- | --- |
| [Repository map](AGENTS.md) | Crates, UI modules and build conventions |
| [REST](docs/contracts/api.md) and [WebSocket](docs/contracts/ws.md) contracts | API shapes mirrored in the [TypeScript types](ui/src/lib/api/types.ts) |
| [Daemon HTTP API](docs/features/daemon-http-api.md) | Authentication and scripting |
| [Plugin authoring](docs/plugins/AUTHORING.md) | Extend Otto with a sidecar and try the [example plugins](examples/plugins/) |
| [Release checklist](docs/RELEASE.md) | Build, sign, notarize and publish a release |

## Contributing

Run `scripts/check.sh --check` from the repository root for checks scoped to
your changes. Rust tests in this script use `cargo-nextest`. For UI changes,
follow the [design guidelines](docs/design/guidelines/README.md) and run the
relevant [Playwright scenarios](ui/e2e/) in Chromium and WebKit. This example
checks startup and recovery with a temporary profile. Set `OTTO_E2E_BIN` so
the tests use the daemon you just built instead of the installed version.

```bash
(cd ui && npx playwright install chromium webkit)
cargo build --locked -p ottod -p otto-agent-protocol --bins
OTTO_E2E_BIN="$PWD/target/debug/ottod" \
  npm --prefix ui run test:e2e -- desktop-startup-perf.spec.ts
```

## License

[MIT](LICENSE)
