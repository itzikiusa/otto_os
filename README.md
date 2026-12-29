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

### New in 0.8.6

- **[Factory](docs/features/factory.md)** takes a request from plan to pull
  request, across several repositories when the work needs it. You see every
  pull request before it is opened, and Otto never merges or deploys.
- **[Your other Mac](docs/features/session-rooms.md#my-computers-use-your-other-mac).**
  Control it from Rooms, or [send it a build or a test run](docs/features/remote-work.md).
  Both are off until a person at that Mac allows them.
- **[Sign-ins](docs/features/sign-ins.md)** opens services behind Cloudflare
  Access with a Microsoft account. You do only the second factor.
- **[Browser](docs/features/browser.md)** opens whole pages on the Mac, with
  downloads, private tabs and developer tools. Local HTML files run as real pages.
- **[API](docs/features/api-client.md)** builds a collection from a repository's
  code, sends to message queues and runs scripts in six languages.
- **[Security scans](docs/features/security-scans.md)** follow a value across
  files and frameworks and check dependencies in twelve ecosystems.
- **Redesigned pages.** Home, Agents, Threads, Git, IDE, Connections and six more
  put what needs you first. Open pages update by themselves.
- **A new desktop host.** Otto for Mac runs on
  [Rune](https://github.com/anomalyco/rune) and keeps your workspaces, terminal
  tools and data paths.

The [changelog](CHANGELOG.md#whats-new-in-086) has the complete list, with the
notes of every release candidate.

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
agents, start an item in [Factory](docs/features/factory.md) and set its autonomy
to **Ask at every gate** to review the plan before implementation. Use **Git**
to inspect the changes and decide what to stage.

### Compare a thread with the terminal

Use the same provider, login, checkout, model, reasoning level and access
in both sessions. For a closer comparison, turn off **Settings → Threads →
Include subagent instructions** and start a fresh conversation. The CLI can
still load its own project rules and tools. Open **Agent setup** to see the
recorded turn and check the [provider differences](docs/testing/threads-reference.md).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/threads-agent-setup-dark.png">
  <img src="docs/screenshots/threads-agent-setup-light.png" alt="Agent setup shows a submitted handoff and an unsent switch to Plan mode" width="800">
</picture>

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
- **[Factory](docs/features/factory.md)** keeps a queue of work items from request to pull request. Each one runs a [flow](docs/features/thread-flows.md) that plans, builds, checks and reviews on its own branch. Start from a built-in flow or make your own.
- **[Rooms](docs/features/session-rooms.md)** lets a teammate join a live session. Share your screen, annotate it and hand over terminal control. **My computers** opens your other Mac from here.
- **[Workflows](docs/features/workflows.md)** connects agent steps, scripts, requests and approvals. Run independent steps in parallel, inspect a failed step or set a [goal](docs/features/goal-loops.md) with acceptance criteria and a budget.
- **[Personal Agents](docs/features/personal-agents.md)** have their own instructions, memory and schedules. Set up [recurring reports](docs/features/scheduled-tasks.md) or connect [Slack or Telegram](docs/features/channels-slack-telegram.md) to work from a conversation.

### Build and review

- **[IDE](docs/features/ide.md)** opens local and SSH projects with language servers, test runners and a debugger. Use [Scratches](docs/features/scratches.md) for snippets and [Security](docs/features/security-scans.md) to investigate findings.
- **[Git](docs/features/git.md)** shows commit history, worktrees, conflicts and pull requests. Run a [multi-agent review](docs/features/code-review.md) on a PR or local changes and [track findings](docs/features/review-findings.md) through verification.
- **[Design Hall](docs/features/design-hall.md)** compares versions, opens a [whiteboard](docs/features/canvas.md) and lets you [create assets](docs/features/create.md). Existing story collections remain available through the optional [Product page](docs/features/product.md) in Settings → Appearance.
- **[Vault](docs/features/vault.md)** indexes a folder of Markdown notes with search, backlinks and a graph. In **Skills Lab**, [install skills](docs/features/skills-library.md) and [compare evaluation runs](docs/features/skills-evaluator.md).

### Inspect systems and usage

- **[Connections](docs/features/connections-ssh-sftp.md)** brings SSH, SFTP, [Kafka](docs/features/message-brokers.md) and [Database Explorer](docs/features/database-explorer.md) together. Query MySQL, PostgreSQL, Redis, MongoDB and ClickHouse, including through SSH tunnels.
- **[API](docs/features/api-client.md)** organizes requests, environments and history for HTTP, GraphQL, SSE, WebSocket, gRPC and message queues, and builds a collection from a repository. Open [Browser](docs/features/browser.md) to use a site, annotate a page and send it to a session.
- **[CI/CD](docs/features/ci.md)** covers Jenkins, [GitHub Actions](docs/features/github-actions.md) and [Argo CD](docs/features/argocd.md). [Sign-ins](docs/features/sign-ins.md) keeps connections behind Cloudflare Access open. Inspect local containers, [AWS resources](docs/features/aws-console.md) and [Kubernetes workloads](docs/features/kubernetes-console.md) from the same sidebar.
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
- **Remote access.** The daemon listens on `127.0.0.1:7700` by default. Pair another Mac in **Settings → Remote computers**. To continue a session on your phone, [pair over Tailscale or a Cloudflare tunnel of your own](docs/features/phone-access.md) and approve the device on your Mac. See [remote access](docs/remote-access-runbook.md) and [roles and permissions](docs/MULTI-USER-RBAC.md) before sharing access.
- **Agent tools.** The [MCP page](docs/features/mcp-control-plane.md) manages tools, approval rules and scoped tokens. Connect [external clients](docs/features/remote-mcp.md) or grant an agent [control of Otto’s UI](docs/features/agent-ui-control.md) for a session. Agent providers and integrations can receive the prompts and data you send them.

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
export OPENSSL_DIR="$(brew --prefix openssl@3)"
export OPENSSL_ROOT_DIR="$OPENSSL_DIR" OPENSSL_STATIC=1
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

The [desktop shell](apps/desktop/src-tauri/) uses [Rune](https://github.com/anomalyco/rune)
for the application and main window. A Rune native view hosts the same
[Svelte 5 UI](ui/) that runs in the browser. AppKit provides secondary windows
and panels. The desktop supervises [`ottod`](crates/ottod/), and the UI communicates with the Rust daemon
over HTTP and WebSockets. The daemon owns sessions, Git operations, integrations
and SQLite state. The desktop shell has its own Cargo workspace.

| Reference | Start here |
| --- | --- |
| [Repository map](AGENTS.md) | Crates, UI modules and build conventions |
| [REST](docs/contracts/api.md) and [WebSocket](docs/contracts/ws.md) contracts | API shapes mirrored in the [TypeScript types](ui/src/lib/api/types.ts) |
| [Daemon HTTP API](docs/features/daemon-http-api.md) | Authentication and scripting |
| [Plugin authoring](docs/plugins/AUTHORING.md) | Extend Otto with a sidecar and try the [example plugins](examples/plugins/) |
| [Rune migration and native checks](docs/testing/rune-migration.md) | Desktop architecture, parity evidence and isolated probes |
| [Desktop bridge](docs/contracts/desktop.md) | Native commands, arguments, events and window identity |
| [Threads and terminal parity](docs/testing/threads-reference.md) | Provider checks, reference clients and how to compare outputs |
| [Built-in plugin guide](docs/plugins/BUILTINS.md) | Register a page and control its visibility, loading and activation |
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
