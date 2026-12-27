# AGENTS.md

Guidance for AI coding agents (and humans) working in this repository. Read this
before making changes. It is the single source of truth for build/test commands,
the crate/module map, and the rules for not damaging user work.

> Otto is a macOS desktop app (Rune + Rust daemon + Svelte 5 UI) that runs
> coding-agent CLIs (Claude Code, Codex, …) as first-class sessions and wires
> them into git/PRs, code review, Jira/Confluence, SSH/DB connections, an HTTP
> API client, usage tracking, and Slack/Telegram bridges. See `README.md` for the
> full feature tour.

## Architecture

```
Otto.app (Rune / otto-desktop)
  ├─ Svelte UI (ui/, webview) ──HTTP+WS──▶ ottod (sidecar, 127.0.0.1:7700)
  └─ ottod spawns claude / codex / shell (PTY), git, providers
```

- **`ottod`** — the daemon: an Axum HTTP+WebSocket server on `127.0.0.1:7700`
  (loopback only by default). Owns sessions, PTYs, git, reviews, channels, and
  state (SQLite). Under `launchd` when installed; bundled beside the Rune executable.
- **`ui/`** — Svelte 5 + Vite + TypeScript frontend, embedded into the app at
  build time.
- **`docs/contracts/` is authoritative.** The Rust API (`api.md`, `ws.md`) is the
  source of truth; the TypeScript types in `ui/src/lib/api/types.ts` mirror it.
  Change the contract and the types together.
- **Per-feature guides live in [`docs/features/`](./docs/features/README.md)** —
  setup, full walkthrough, the relevant API/WS surface, capabilities & limits,
  and troubleshooting for every feature (one doc per feature). These are
  code-grounded explainers; `docs/contracts/` remains the API source of truth.

### Rust workspace (`crates/`)

| Crate | Responsibility |
|-------|----------------|
| `otto-core` | Domain types + the API surface |
| `otto-state` | SQLite persistence + migrations (`crates/otto-state/migrations/`) |
| `otto-rbac` | Auth, roles, API tokens |
| `otto-keychain` | macOS Keychain secret storage |
| `otto-netguard` | Outbound SSRF guard (blocks loopback/private/metadata) |
| `otto-sandbox` | macOS Seatbelt (`sandbox-exec`) confinement for spawned agent/shell sessions |
| `otto-pty` | PTY plumbing |
| `otto-sessions` | Session manager + PTY + trust + prompt-guard |
| `otto-connections` | SSH / MySQL / Redis / MongoDB / ClickHouse sessions |
| `otto-ssh` | Shared SSH-tunnel helper (`-L`/SOCKS5 `-D`, SFTP, Kafka-aware proxy) |
| `otto-dbviewer` | Database Explorer engine |
| `otto-apiclient` | HTTP API-client engines split out of `otto-server`: dynamic gRPC describe/reflect/invoke (tonic + protox + prost-reflect), server-side `pm` request scripts (JavaScript on boa_engine; Python, Shell, Go, Java and Rust as confined programs in `script_run`), the REST execute engine (`engine`: env/secret resolution, secret <-> host binding, cookie jars, SSH/SOCKS tunnels, send, history, automation steps) behind `ApiClientCtx` (impl in otto-server `routes/api_client/ctx.rs`) and the Keychain request/environment secrets (`secrets`); thin axum handlers stay in `otto-server` |
| `otto-apispec` | Reads a repository on disk into a complete OpenAPI 3.0.3 document, every operation linked to file and line — pure (no network, no database): the core (`assemble`, `doc`: parse / validate / compare with the repository's own spec), one reader per language behind `langs::LanguageReader` (`go/`, `langs/*`), and the quick route finders (`routes`) shared with `otto-security` |
| `otto-apirepo` | "API from a repository" — one API-client collection read out of a repository's code (reader: `otto-apispec`): background readings with a review (the reader runs as the child process `ottod repo-reader`, which also finds the Go routes for `otto-security`'s scans), saving (requests, logins, environment, the stored OpenAPI document), updates that keep the person's edits, the "Fill gaps" agent draft and the guarded GET-only try, plus the `/api-client/repo*` routes behind `ApiRepoCtx` (host glue in `otto-server`'s `modules/ctx_impls.rs`) |
| `otto-messaging` | Messages of the API client — a saved request delivered to Kafka, SQS (both through `otto-brokers` / `otto-aws`), RabbitMQ (AMQP 0-9-1, publisher confirms) or ActiveMQ (STOMP, receipts): the RabbitMQ / ActiveMQ connections (DB rows + Keychain secrets), the one guarded send (production asks a person, an unknown outcome is never retried) and the `/api-client/message*` routes behind `MessagingCtx` (host glue in `otto-server`'s `modules/ctx_impls.rs`) |
| `otto-brokers` | Message Brokers (Kafka viewer) |
| `otto-aws` | AWS console — accounts (DB rows + Keychain secrets), the `aws` CLI v2 wrapper and per-service normalizers (S3, SQS, Athena, Logs, EC2, EKS, RDS, …) and the `/aws/*` router; host glue (`AwsCtx`) in `otto-server`'s `modules/ctx_impls.rs` |
| `otto-k8s` | Kubernetes console — everything via `kubectl -o json` (resources, logs, actions, `exec`/k9s PTY sessions, pod HTTP, monitoring) and the `/k8s/*` router; host glue (`K8sCtx`) in `otto-server`'s `modules/ctx_impls.rs` |
| `otto-jenkins` | Jenkins — controllers (DB rows + Keychain API tokens) behind the netguarded `JenkinsClient`, the console's reads and actions (jobs, builds, stages, logs, tests, queue, agents; Build / Abort / Rebuild), Replay and Diagnose, the Jenkinsfile language server (`dsl` parser, the JX `rules` and their quick fixes, the controller's step `catalog`) and the `/jenkins/*` router; host glue (`JenkinsCtx`) in `otto-server`'s `modules/ctx_impls.rs` |
| `otto-argocd` | Argo CD — connections (DB rows + Keychain API tokens) behind the netguarded `ArgoClient`, the reads (applications, tree, history, events, diff, manifests, pod logs, Rollouts) and actions (sync, refresh, rollback, stop, resource actions) and the `/argocd/*` router; host glue (`ArgoCdCtx`) in `otto-server`'s `modules/ctx_impls.rs` |
| `otto-gha` | GitHub Actions — connections (a person's own github.com git account + repositories; DB rows, the token stays otto-git's Keychain item) behind the netguarded, ETag-revalidating `Gh` client, runs / jobs / the jobs graph from the workflow file's `needs` / dispatch inputs / history, the actions (dispatch, re-run, cancel, review pending deployments) and a GitHub front end on the Jenkins log engine (`otto_jenkins::joblog`, generic `LogSource`); the `/gha/*` router; host glue (`GhaCtx`) in `otto-server`'s `modules/ctx_impls.rs` |
| `otto-browser` | In-app browser — reader/live tabs, DOM annotations, Lightpanda-sidecar-or-plain-fetch fetch engine; `pages/`: browsing history, Home's status pages and local pages served by ticket (routes behind `PagesCtx`, host glue in `otto-server`'s `modules/ctx_impls.rs`) |
| `otto-signin` | Sign-ins — signs in to services behind Cloudflare Access + Entra ID in a private daemon-Chromium page (data-driven page recognition in `src/page/`, the person does the 2FA), keeps the cookies in the Keychain, renews silently, and hands them to Jenkins / Argo CD / Kubernetes / the API client through `otto_core::signin::SigninSource`; the `/signins/*` router; host glue (`SigninCtx`) in `otto-server`'s `signins.rs` |
| `otto-orchestrator` | Claude-PTY agent runner + ⌘K plan parsing (summaries, PR/commit drafts) |
| `otto-git` | Repos, diffs, commits, PRs |
| `otto-git-cmd` | Leaf crate: the hardened `git` command builder (`hardened_command`, `HARDENED_GIT_CONFIG`) shared by `otto-git` and `otto-sessions` |
| `otto-issues` | Jira / Confluence integration |
| `otto-channels` | Slack / Telegram bridges |
| `otto-storage` | Settings → Storage — the category registry, on-demand measuring (otto.db `dbstat`, ClickHouse `system.parts`, the data dir), previewed "older than N days" clean-ups, opt-in hourly retention and their audit (behind `StorageCtx`; the `/admin/storage*` handlers in `otto-server`'s `storage.rs`, host glue in `modules/ctx_impls.rs`) |
| `otto-remote-work` | Remote work — run a command of a repository on another Mac, and control another Mac: pairing by matching code with a pinned certificate, the other Mac's own token with two separate rights (commands, control), sending files as git objects, the sandboxed low-priority job runner, runs that reattach and never run twice, Bonjour, who may control a Mac and for how long (`screen.rs`: one session at a time, take over, Stop, macOS's own yes, the audit), the socket to Otto's desktop app (`desktop_link.rs`), and the `/remote-work/*` routes (behind `RemoteWorkCtx`, `Host` and `DesktopApp`; host glue in `otto-server`'s `remote_work.rs`) |
| `otto-screen-link` | The encrypted UDP link of a controlled Mac's screen (pictures, input, clipboard; loss, pacing and repair; no sockets or clocks inside, so it is tested without a network) and the messages between the daemon and the desktop app (`desktop.rs`, over `<data dir>/desktop.sock`) |
| `otto-phone` | Phone access — `tailscale serve` on/off (never Funnel) behind the `TailscaleCli` trait, the opt-in Cloudflare tunnel (`tunnel.rs`: the person's own token, a door only paired phones pass), QR pairing, per-phone device tokens (`otto_rbac::devices`) and the `/phone/*` routes + device-token feature-guard hooks (behind `PhoneCtx`) |
| `otto-improve` | Self-improvement engine |
| `otto-insights` | Insights — opt-in catch-up scheduler + reports/config/run API that runs the `insights` skill in a headless agent session (behind `InsightsCtx`) |
| `otto-context` | Context assembly |
| `otto-assistant` | Personal Agents engine & scheduler (personas, schedules, agent rooms, memory), behind an `AssistantCtx` trait (routes, read-only agent policy and activity feed stay in `otto-server`) |
| `otto-memory` | Workspace-scoped agent knowledge store (keyword/FTS5 recall; no embeddings) |
| `otto-vault` | Vault docs home — file-backed Obsidian-parity markdown vaults + OKF (derived SQLite index: notes, links, tags, FTS, graph) |
| `otto-canvas` | Canvas scene CRUD (file-backed visual scenes) + the agent-assist engine (`assist.rs`; the host hands over its SessionManager via `CanvasAssistCtx::sessions`; the turn runs in the shared assist job) |
| `otto-design` | Design Hall artifact graph — projects, artifacts, content-addressed versions, typed `otto://design` links, FTS search, design signals, idempotent legacy import |
| `otto-design-assist` | Design Hall agent-assist engine — assist turns, variants, learned team rules (the host hands over its SessionManager via `DesignAssistCtx::sessions`; the turn runs in the shared assist job; keeps `otto-design` free of session/agent deps) |
| `otto-media` | Native 3D asset generation providers & jobs (Tencent Hunyuan3D-Omni, Microsoft TRELLIS.2, Custom HTTP/CLI — zero ComfyUI), built-in & extensible TTS engine (macOS `say` + OpenAI-compatible / ElevenLabs / Kokoro / Custom HTTP), and workspace-confined asset export behind `MediaCtx` |
| `otto-mcp` | MCP Control Plane — outbound MCP client + the governance pipeline every governed tool call funnels through; `outward/` holds the outward `otto.*` tool catalog, policy lists, `route_for` self-call map and the MCP HTTP JSON-RPC framing (server glue: `otto-server`'s `mcp_outward` / `mcp_http`) |
| `otto-workflows` | Workflow engine pieces with no server dependency — node catalog, graph validation, retry policy, loop checkpoints, run context files, `prepare_context` helpers, chat + event triggers — behind the `WorkflowCtx` trait (the executor itself is still `otto-server/src/workflow_engine.rs`) |
| `otto-usage` | Embedded ClickHouse usage/metrics |
| `otto-transcript` | The one parser for the agent CLIs' on-disk transcripts (Claude Code, Codex, Antigravity): the usage store's per-line token parsers + cursor stores, and the conversation-view fold into a normalized transcript |
| `otto-telemetry` | Instrumentation leaf: span context, `measure`/`scope` and the `SpanSink` trait (no collector, no otto-usage) |
| `otto-telemetry-collector` | The daemon's `TelemetryService` (implements `SpanSink`), collector, schema and analysis; otto-server/ottod link it under the dependency name `otto-telemetry` |
| `otto-skills` | Bundled, versioned skill library |
| `otto-product` | Product Story Analysis — Jira/Confluence story workflows, the analysis/rewrite/test/plan runners, story watcher, discovery chat, refinement, attachments/annotations, design formats (host hooks via `ProductCtx` / `ProductRunHost` / `ProductStudioHost`) |
| `otto-agent-run` | Agent-run primitives for PTY-driven CLI agents: result-file watcher + recovery (`agent_run`), transcript turn oracle, off-runtime blocking IO, the retrying fan-out runner (`fanout`, `fanout::retry`), the shared assist job (`assist`: `AssistTarget` / `run_assist_job`) and resume authority (`session_turn::resume`) |
| `otto-agent-protocol` | Structured agent runtime, ported from T3 Code (MIT, see its `NOTICE`): agent CLIs as stdio children behind the sans-IO `StructuredDriver` trait (ACP driver on the official `agent-client-protocol` types), the `AgentRuntime` (process plumbing, sequenced entity-upsert events, replay ring + snapshot, persisted projection, one turn at a time), the `otto-fake-agent` ACP test binary, and the `/runtime-sessions` router behind `RuntimeCtx` (impl in otto-server `modules/ctx_impls.rs`); spawns reuse `SessionManager::prepare_runtime_spawn` (the PTY safety pipeline) |
| `otto-factory` | Factory (slice 1) — work items tracked spec → plan → build → verify → review → ship over one otto-flows run each: wire types, store (migration 0313), the pure state machine (`machine`: gates/state/stage), the snapshot mapping, the honest mapping points (`honest`), the service (sync from the flows broadcast, coalesced; `factory_item_updated`) and the `/factory` router behind `FactoryCtx` (host glue in `otto-server`'s `modules/ctx_impls.rs`; flows calls via `otto_flows::factory_hooks`) |
| `otto-review` | Multi-agent code-review engine — reviewer sessions, managed summarizer + deterministic fallback, and the pure core (diff render/caps, configs/budgets, lens expansion, prompts, draft parsing); routes + ctx-bound orchestration stay in `otto-server` |
| `otto-automation` | Scheduled Tasks (cadence, 60 s supervisor, run engine, report delivery) + Goal Loops controller, behind the `AutomationCtx` trait (otto-server's impl: `src/automation_ctx.rs`) |
| `otto-rooms` | Session rooms domain — capability registries, room actions, recap capture/archive/engines, the session-authority sync and per-room maintenance, ICE/TURN settings — behind the `RoomsCtx` trait (otto-server's impl: `src/rooms/ctx.rs`; the handlers, WS upgrades and socket run loops stay in `otto-server`) |
| `otto-ide` | Multi-language IDE engine — Local + Remote SSH targets, OS/arch SDK & toolchain manager, cached login shell env, environments & run configs, DAP debugger, LSP intelligence & `/ws/lsp` host, dependency/vulnerability inspector, content-addressed Local History, live collaborative editing, and runtime IDE plugins (behind `IdeCtx`; host glue in `otto-server`'s `modules/ctx_impls.rs` and `lsp/`) |
| `otto-simulators` | Mobile Simulators & Emulators control plane — dynamic Xcode/`xcrun simctl` + Android SDK/`adb`/`emulator`/`avdmanager` auto-detection, built-in 1-click SDK/runtime installer (`<data_dir>/android-sdk`, `xcodebuild -downloadPlatform iOS`), lifecycle, auto `adb reverse` localhost forwarding, screenshots/WS screencast (`WS /ws/simulators/{id}/stream`), live logs (`WS /ws/simulators/{id}/logs`), and `/simulators/*` REST router (behind `SimulatorsCtx`; host glue in `otto-server`'s `modules/ctx_impls.rs` and `routes/simulators_ws.rs`) |
| `otto-containers` | Local Containers console — Docker Engine API v1.47 over Unix socket (Docker Desktop, Colima, OrbStack, Rancher Desktop, `/var/run/docker.sock`, `DOCKER_HOST`, or embedded headless `kiri` runtime managed by `ContainersService`), context discovery/selection, container/stack/image/volume/network operations, secret env masking + reveal, PTY `docker exec`, and the `/containers/*` REST router (behind `ContainersCtx`; host glue in `otto-server`'s `modules/ctx_impls.rs`) |
| `otto-server` | Axum routes wiring the crates together; also hosts the code-review routes + orchestration, the session-rooms routes and sockets (domain in `otto-rooms`), workflow engine & plugin supervisor. `boot/` is the daemon composition root (`open_state` → `build_ctx` → recovery → `spawn_background`; `ServerCtx::from_parts` is the one context literal, shared with `ServerCtx::for_tests`) |
| `ottod` | The daemon binary: process setup, single-instance lock, listeners, shutdown; drives `otto_server::boot` |

> The Rune desktop shell lives in `apps/desktop/src-tauri` and is a **separate,
> standalone Cargo workspace** (note the `[workspace]` in its `Cargo.toml`). It is
> macOS-only and is **not** part of the root workspace — `cargo build --workspace`
> from the repo root does not build it. The historical folder name keeps
> checkout and cache paths stable. Build the shared UI first for native runs.
> Use `cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml`
> for the host suite. See [native checks](docs/testing/rune-migration.md) for
> probes that never start the installed supervisor.

### UI module areas (`ui/src/modules/`)

`agents`, `api` (REST client), `aws` (AWS console), `brokers` (Kafka viewer),
`browser`, `canvas`, `connections`, `containers` (local containers console), `database` (Database Explorer),
`design-hall` (Design Hall: lobby, artifact view, brand kit, learning log,
3D Studio, Voice Studio), `desktop` (menu-bar tray & floating bar
pages), `git`, `help`, `home` (personal dashboard of live boxes), `ide`
(multi-language IDE), `insights`, `jenkins` (Jenkins console),
`kubernetes` (Kubernetes console), `loops` (goal loops), `mcp` (MCP control
plane), `panels`, `personal-agents` (embedded under unified `Scheduled Tasks`),
`phone` (Phone access QR pairing page), `plugins`, `product` (optional Stories and Learnings page, disabled by default), `rooms`
(session rooms), `scheduled-tasks` (unified Tasks · Agents · Agent channels
hub), `settings`, `share` (remote/mobile), `skills-eval`, `skills-lab`, `snip`
(snipping tool), `threads` (experimental inbox-style conversational workspace:
multi-session splits, file viewer, inspector, session-to-session relay),
`usage`, `vault` (docs home), `workflows`. (Scratches are the IDE's built-in
Scratches project — `ide/shell/ideScratches.svelte.ts`, `ide/filetools/`.) Shared code lives in
`ui/src/lib/` (`api/`, `components/`, `stores/`); the app shell is
`ui/src/shell/` + `ui/src/App.svelte`.

## Build & test commands

> **Native prereq:** the `otto-brokers` crate compiles `librdkafka` from source,
> which needs **CMake** on your `PATH` (`brew install cmake`). Without it any
> build touching that crate fails with a cmake panic from `rdkafka-sys`.
> Everything else is pure Rust/Node. (Prebuilt-`.dmg` end users need none of this.)

The repo has **no Makefile**. Use these directly:

```bash
# Rust (run from repo root)
cargo build --workspace          # build the daemon crates + ottod
cargo test --workspace           # run all Rust tests
cargo fmt --all --check          # formatting (CI-enforced)
cargo clippy --workspace --all-targets -- -D warnings   # lints (CI-enforced)

# UI (run from ui/)
cd ui
npm ci          # install (uses package-lock.json); `npm install` when adding deps
npm run check   # svelte-check + tsc (app + node + e2e tsconfigs) — the type-check gate
npm run build   # production build → ui/dist
npm run dev     # Vite dev server on :5173 (talks to a running ottod)
npm run test:e2e # Playwright mobile/tablet E2E (spins an ISOLATED throwaway daemon
                 # on a temp data dir + port — never touches real sessions/DBs —
                 # serves the live UI via Vite, drives every page across iPhone/iPad
                 # portrait+landscape: fits/scrolls, collapsible sections, real flows
                 # (query→results, commit→diff, terminal I/O), light/dark + RTL).
                 # Slot-isolated via OTTO_E2E_SLOT/OTTO_E2E_PORT/OTTO_E2E_PW_PORT for
                 # parallel per-page runs. Specs: ui/e2e/*.spec.ts.
```

**Everyday gate: `scripts/check.sh`.** It runs CI's gates scoped to what you
changed vs the merge-base with `main` (committed, staged, unstaged, untracked):
`cargo fmt` on the changed crates (each at its own edition), clippy `-D warnings` on the changed crates,
nextest (+ doc-tests) on those crates **and every crate that depends on them**,
and `npm run check` + `npm run test:unit` only if `ui/` changed. A root build
file change (`Cargo.toml`, `Cargo.lock`, `.cargo/`, `.config/`) selects the whole
workspace. Options: `--base REF` (e.g. your batch branch), `--all` (exactly
CI), `--check` (fmt check, no rewrite), `--no-clippy`, `--no-test`, `--no-ui`,
`--dry-run` (print the plan). `CARGO=<wrapper>` routes builds through a
throttle wrapper. Order: the cheap guards (fmt, LOC ratchet, repo-guards,
perf-guards, ~1 s) run first and fail fast; then the UI gates run in the
background (output captured, printed whole at the end) while clippy — with
CI's `--features otto-server/test-util` when otto-server is in scope — and the
tests build; the script fails if either phase fails.

Changes under `examples/plugins/team-performance/` also run that plugin's
unit, server and browser suites serially. Install `ui/` dependencies and
`cd ui && npx playwright install chromium` first; the gate fails if the browser
is unavailable. CI runs this suite in the UI job. `--no-test` skips it.

For a tighter edit/check loop, select the affected package and test target:

```bash
cargo check -p otto-server --lib
cargo test -p otto-server --lib <test_filter>
cargo test -p otto-server --test it <suite>::<test_filter>   # integration suites
cargo nextest run -p otto-server -E 'test(/^runtime_lag::/)'  # same, via nextest
cargo clippy -p otto-server --all-targets -- -D warnings
```

otto-server's integration tests link as ONE binary, `it` (`tests/it.rs`
`#[path]`-includes each `tests/<suite>.rs`; only `snips.rs`, which sets process
env vars, stays standalone). A new `tests/<suite>.rs` must get a `#[path]` line
in `tests/it.rs` — a guard test fails until it does. Scale/perf gates too slow
for every run are `#[ignore]`d and run in CI's "ignored scale gates" step
(locally: `cargo nextest run --run-ignored only -E 'test(/_at_50k_revisions_/)'`).

Include affected consumers when changing shared APIs. These focused commands
give early feedback; the full workspace checks above remain the integration
gates. Do not repeat a passing full suite for each unrelated documentation edit.
Run the UI with Vite during development instead of rebuilding the packaged app.

Keep Cargo features, profiles and toolchain consistent between comparable runs.
Use `cargo build --timings` to separate compilation from test execution and
record cold, unchanged and single-edit timings separately. Coordinate Cargo
commands within a worktree: concurrent builds share a target lock. Different
worktrees must not share `CARGO_TARGET_DIR`; to share one build directory
safely across checkouts, install [`scripts/shared-cargo`](scripts/shared-cargo)
as `cargo` on `PATH` (it queues builds and leaves `CARGO_TARGET_DIR` unset).
Do not run `cargo clean` or delete
old dependency artifacts as routine preparation; age does not establish that a
cached artifact is unused.

Run the daemon and the UI separately for hot-reload during development:

```bash
cargo run -p ottod          # daemon on http://127.0.0.1:7700
cd ui && npm run dev        # UI on http://localhost:5173
```

For faster full-suite execution, install cargo-nextest 0.9.150 and run
`cargo nextest run --workspace`, followed by `cargo test --workspace --doc`.
Nextest uses the resource limits in `.config/nextest.toml`; it does not execute
doc-tests. CI uses its four-process `ci` profile. Standard `cargo test` remains
available without installing another tool. See
[build measurements](docs/testing/build-performance.md) for the comparison.

CI runs the Rust and UI gates above on every push/PR
(`.github/workflows/ci.yml`). The full desktop-app packaging flow (sidecar copy,
Rune build, codesigning, DMG) is documented in `docs/RELEASE.md` and is
macOS-only.

## Conventions

- **Match the surrounding code.** Comment density, naming, and idiom in this repo
  are fairly dense and intentional — mirror the file you're editing.
- **Contracts first.** When you touch an endpoint or WS event, update
  `docs/contracts/*.md` and `ui/src/lib/api/types.ts` in lockstep.
- **Migrations are append-only.** Add a new numbered file under
  `crates/otto-state/migrations/`; never edit or renumber an existing migration.
  Every migration **must stay compatible with the previous build**: a deploy
  rollback boots the old binary on the new schema (`set_ignore_missing`), so
  never drop or rename a table/column, never add a NOT NULL column without a
  DEFAULT to an existing table, and only ever widen a CHECK. A table rebuild
  (`t_new` → copy → drop → rename) is fine if it keeps every column.
  `crates/otto-state/tests/migration_compat.rs` enforces this.
- **Secrets never live in the repo.** Tokens/passwords go through the macOS
  Keychain (`otto-keychain`); the DB stores only opaque key references. Never
  commit `.env`, `*.pem`, `*.key`, `*.p12`, or local DBs (see `.gitignore`).
- **Floating UI must survive long content.** Any menu / dropdown / popover /
  typeahead that positions itself with coordinates must (a) CLAMP into the
  viewport — never "flip" to the other side of the anchor without a floor, a
  popup taller than the window flips to a negative top and becomes unreachable —
  and (b) cap its height (`max-height` vs the viewport + `overflow-y: auto`) so
  every entry stays scrollable when the list is data-driven (repos, branches,
  completions…). Prefer the global `ctxMenu` store (already clamped) over a new
  hand-rolled popup. E2E: assert with `expectFullyInViewport` from
  `ui/e2e/helpers.ts`, seeding ENOUGH items to overflow the window (see
  `ui/e2e/desktop-git-add-menu.spec.ts`).

### Design guidelines (UI)

Any change under `ui/` follows **[docs/design/guidelines/](./docs/design/guidelines/README.md)**.
It covers foundations, layout, components, agent-facing patterns, copy,
accessibility, and the PR review checklist. The rules below are the ones you
must not break:

- **macOS-native, one product.**
  - Every module page renders the shared `PageHeader` (a single unified
    toolbar row with one title and at most one `.primary` action; the rest
    overflow into ⋯) and `PageBody`.
  - A new module is one `SIDEBAR_MODULES` entry (`ui/src/plugins/builtins.ts`) with
    a unique icon and a group. ⌘K "Go to" commands are generated from it.
    Review agent navigation and telemetry opt-ins, then run
    `node ui/scripts/sync-builtin-pages.mjs --write` to refresh the daemon's
    allowlists. See [built-in page plugins](docs/plugins/BUILTINS.md).
  - No in-app windows or docks.
- **Less is more.** One toolbar row, one primary action; rarely used controls
  go into ⋯ / a popover; merge near-duplicate actions; calm empty/start states.
  When in doubt, remove it.
- **Tokens only.**
  - Colours come from `ui/src/lib/tokens.css`: semantic `--danger`,
    `--warning`, `--success`, `--info` (plus `-soft`), and `--accent-text` /
    `-solid` / `-soft`.
  - No hex values in module styles, and no `var(--x)` for a token that doesn't
    exist (`npm run check` fails).
  - Type uses the `--fs-*` scale. Nothing a user must read is below 11 px.
- **Use the shared components.**
  - `Modal` for dialogs.
  - `confirmer.ask()` / `promptText()` / `choose()`. Never native
    `confirm()` / `prompt()` / `alert()`: they are no-ops in the desktop webview,
    and `npm run check` fails on them.
  - `ctxMenu` for menus, `toasts` for action results, `EmptyState` for empty
    pages, and `Icon` with a typed `IconName`.
- **Design every state.**
  - Loading, empty, error and loaded.
  - List/detail pages open on an item, never on an empty "pick one" pane.
  - A failed load shows inline with Retry, not as a raw exception in a toast.
- **Vibrancy on chrome only** (sidebar, toolbar, the floating command bar), never behind
  tables, editors, logs or forms. Animations respect `prefers-reduced-motion`.
- **Agents are visible and ask first.**
  - Agent output is attributed and stays a draft until a person applies it.
  - Anything outward-facing (PR, Jira/Confluence, Slack/Telegram, publish,
    prod) confirms where it goes, what is sent and who sees it.
- **Accessible and responsive.**
  - Real `<button>` controls, and `aria-label` + `title` on icon-only buttons.
  - Visible focus, logical CSS properties for RTL, and no horizontal page
    scroll on phone or tablet.
  - Check light and dark before review.
- **Verify.**
  - `npm run check` passes (its `scripts/ui-guards.mjs` ratchets style debt per
    file against `scripts/ui-guards-baseline.json` — fix new hits; after paying
    debt down run `node scripts/ui-guards.mjs --update-baseline`).
  - Run the [review checklist](./docs/design/guidelines/review-checklist.md).
  - Attach light and dark screenshots to UI PRs.

## Do NOT damage user work

This app manages a user's real sessions, repositories, databases, and local
state. When acting in this repo or driving the running daemon:

- **Never delete or overwrite user data.** Do not drop tables, wipe the SQLite
  state DB, delete a user's local databases, or remove workspace folders.
- **Never run destructive git without explicit, current approval.** No
  `git push --force`, `git reset --hard`, history rewrites, or branch deletion
  unless the user asks for that exact operation in this conversation. Default to
  PRs over the `main` branch (it is protected).
- **Ask before irreversible or outward-facing actions** — anything that publishes
  (opening a PR, posting a Jira/Confluence comment, sending to Slack/Telegram),
  deletes, or touches a remote/production system. Approval in one context does
  not carry to the next.
- **Inspect before you overwrite.** If a file's contents contradict how it was
  described, or you didn't create it, surface that instead of proceeding.
- **Report outcomes faithfully.** If tests fail, say so with the output; if a
  step was skipped, say that. Don't claim work is done until it's verified.
- **Don't weaken security defaults.** The daemon listens on loopback only unless
  the user explicitly enables a network listener; don't change that casually.
