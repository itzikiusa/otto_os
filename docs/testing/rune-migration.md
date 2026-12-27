# Otto desktop and Threads task list

The working tree is Otto. The separate Otto Rune prototype is a comparison source. Its scope excludes features that must continue working here, including agent terminals. Keep the local daemon, workspace model, data stores, browser UI and permissions.

### Task 1: Establish what needs to survive

**Goal:** Measure against the existing app and check the comparison inventory.

- [x] Read the prototype’s parity reports and inspect both architectures.
- [x] Reconcile the inventory counts and distinguish prototype issues from Otto regressions.
- [x] Inventory the desktop commands and map their callers.

**Verify:** Count unique items independently and check every previously registered command against the new dispatch table.

### Task 2: Move the desktop host to Rune

**Goal:** Run the full Otto workspace in a Rune-managed Mac window. Depends on Task 1.

- [x] Pin Rune and mount the shared frontend in a native view.
- [x] Replace framework IPC with a typed Otto bridge and restrict it to bundled content.
- [x] Preserve the existing app identity, origin, storage, sidecar and permissions.
- [x] Port window lifecycle, menus, shortcuts, tray, clipboard, bar, snipping and pop-outs.
- [x] Exercise browser isolation, paired computers, rooms and detachable panes.
- [x] Preserve signed updates and replace app packaging and CI build commands.

**Verify:** Build the app, run native tests and open a disposable smoke fixture without touching a running installation.

### Task 3: Improve provider fidelity

**Goal:** Make thread settings and conversation continuity match the actual provider session.

- [x] Compare terminal and structured paths for the supported providers.
- [x] Test and fix startup ordering, rejected settings, resume and error handling.
- [x] Verify capabilities, turn delivery and provider-specific behavior with local fixtures.

**Verify:** Run the affected Rust protocol, runtime and session tests.

### Task 4: Improve Threads workflows

**Goal:** Address usability and reliability gaps using evidence from Otto and other clients.

- [x] Compare Orca, T3 Code, PandaCode, Raycast Agents, Codex and Claude.
- [x] Improve the composer, conversation and recovery workflows.
- [x] Test the changed workflows on desktop and touch layouts.

**Verify:** Run focused UI tests and review light and dark captures.

### Task 5: Retire Product and prepare built-in plugins

**Goal:** Remove Product from the default application while preserving existing records and other tools.

- [x] Introduce a registry for built-in contributions and feature activation.
- [x] Remove Product from default navigation, commands, tabs and loading.
- [x] Keep Design Hall, media tools and legacy data reachable.
- [x] Exercise plugin lifecycle and stale routes.

**Verify:** Test disabled and enabled states and confirm direct links cannot load a disabled page.

### Task 6: Check the integrated result

**Goal:** Record repeatable checks and remaining gaps. Depends on Tasks 2–5.

- [x] Run scoped Rust and UI gates and the production UI build.
- [x] Check packaging, native behavior and the final diff.
- [x] Record what was verified locally and what still needs a signed build or live providers.

**Verify:** Match claims to commands and observations in the verification notes.

## Architectural decisions

[OpenCode's Rune](https://github.com/anomalyco/rune) is pinned to
[`974a6c1`](https://github.com/anomalyco/rune/tree/974a6c17c2a99c0d04e817ebe3fb7d29394bd37b)
in the standalone desktop workspace. The [entry point](../../apps/desktop/src-tauri/src/native/mod.rs)
uses Rune for the application, Metal presentation, main window, open URLs,
lifecycle and startup recovery. The workspace is a Rune NativeView with a
WKWebView hosted through Wry. All of Otto’s existing Svelte modules, the web
client, Rust daemon, PTYs and local state remain on their original paths.
Child webviews and panels use AppKit. This preserves the full UI while
desktop ownership moves to Rune. A future native rewrite of each individual
page would be a separate migration.

The [desktop bridge](../contracts/desktop.md) replaces the previous command
registration and event APIs. All 79 application command names from the old
registration are present. Desktop helpers cover window controls, pane events,
zoom, file export, opening and notifications. A checked-in contract test
compares the dispatcher with its documented argument names. The historical
source directory, installed WebKit origin and GitHub signing secret names
remain stable for upgrade compatibility. The old runtime, CLI, frontend SDK
and Rust build dependencies have been removed.

## Recounting the separate prototype

On 19 December 2026 the comparison checkout was at `~/otto_rune`. Its
`docs/parity/README.md` excludes both Product and Agents, including agent
terminals. Replacing this app with that prototype would lose terminal
workflows. The prototype's `BUGS.md` is useful for designing tests for
approvals, configuration, handoff, long conversations and context resolution.
Each finding needs independent confirmation in this repository.

Run `python3 scripts/check-rune-parity.py` to recompute the inventory.
An optional argument selects any other `docs/parity` directory. The script
reads the extracted identifiers, applies the inventory addenda in order and
checks assignment to task files. It leaves the comparison checkout unchanged.

| Count from the prototype audit | All domains | Threads |
| --- | ---: | ---: |
| Raw entries | 20,215 | 1,957 |
| Duplicate entries | 3,049 | 486 |
| Excluded | 988 | 69 |
| Unique in scope | 16,178 | 1,402 |
| Complete | 760 | 60 |
| Partial | 2,426 | 304 |
| Missing | 12,992 | 1,038 |
| Complete as a share of scope | 4.70% | 4.28% |

The headline reads 15,158. Its domain rows sum to 16,158 before the browser
addendum reopens another 20 items. Applying those overrides gives 16,178.
The 588 task files reference 18,196 distinct IDs, including some duplicate
inventory entries. Every open ID is assigned. The percentages describe the
prototype’s inventory at the audit date. They cannot measure model quality
or feature completion in this repository.

## Acceptance checks

Run the following from this repository's root on macOS with the UI
dependencies installed. The standalone Cargo workspace has its own lockfile.

```sh
desktop=apps/desktop/src-tauri
cargo fmt --manifest-path "$desktop/Cargo.toml" --check
cargo clippy --manifest-path "$desktop/Cargo.toml" --locked --all-targets -- -D warnings
cargo test --manifest-path "$desktop/Cargo.toml" --locked -- --test-threads=2
cargo build --manifest-path "$desktop/Cargo.toml" --locked --examples
python3 scripts/check-rune-native.py
python3 scripts/room-media-probe/native.py --binary "$desktop/target/debug/examples/room_native_probe" --cycles 20
cargo test --manifest-path packaging/signer/Cargo.toml --locked --release
npm --prefix ui run build
cargo build --locked -p ottod -p otto-agent-protocol --features ottod/embed-ui --bins
export OTTO_E2E_BIN="$PWD/target/debug/ottod" OTTO_E2E_REQUIRE_FAKES=1 OTTO_SECRETS=file
node ui/scripts/probe-detachable-panes.mjs
```

The picture engine behind My computers in Rooms has its own probe. It needs
Screen Recording for the app that starts it, so run it from Terminal and
allow Terminal, not Otto. It captures every display and the app in front,
measures frame rate, delay and the time to switch, and sends no input:

```sh
cargo run --locked --manifest-path "$desktop/Cargo.toml" --example screen_probe
```

The plugin frame tests need the frontend and the plugin proxy on the same
origin. Use the embedded build above and let Playwright launch an isolated
daemon. Keep its port free. This avoids changing the framing policy to allow
a separate development web server.

```sh
(
  cd ui
  export OTTO_E2E_SLOT=embedded OTTO_E2E_PORT=7842 OTTO_E2E_UI=http://127.0.0.1:7842
  export OTTO_E2E_SWEEP_ORPHANS=0
  npx playwright test --project=desktop-browser --workers=1 e2e/desktop-plugins.spec.ts
)
```

For a distributable bundle, follow [Build artifacts](../RELEASE.md#2-build-artifacts).
Use the same profile for the daemon and shell. The local check used
`--profile dist` for both, with the release job's static OpenSSL settings.

To check an assembled app, run the following after building the debug
examples and fixture agents above and assembling `Otto.app`. Substitute
`release` for `dist` for a release build. The profile selects the bundle.
The isolated native entry point intentionally requires a debug example.

```sh
OTTO_E2E_DESKTOP_PROFILE=dist node ui/scripts/probe-detachable-panes.mjs
```

For the packaged check the probe runs the daemon inside the bundle with
fresh test data. It compares every UI file in the bundle with the actual
bytes served over loopback. The debug check uses `ui/dist` instead.
Both checks copy the frontend into a temporary app, start a disposable
Rune example through Launch Services and leave the installed supervisor
alone. They check both detach directions, live DOM and
draft retention, menu routing, 100–200% zoom, field focus and visible dialog
bounds. Let the probe run in the foreground. Running two focus probes at the same
time can make either application lose its key window.

The [Threads checks](threads-reference.md) record provider behavior and
the live-output comparison protocol. The [plugin guide](../plugins/BUILTINS.md)
covers page activation, data retention and independent runtime processes.
For signing and release procedures see [RELEASE.md](../RELEASE.md).

## Local checks on 19 December 2026

These runs cover different scopes. Several suites exercise the same
workflows, so their counts should not be added together.

| Check | Result |
|---|---|
| `scripts/check.sh --check --no-ui` against main | Formatting and Clippy passed. The affected Rust suites and their consumers passed 11,917 tests with 226 ignored. One doc test passed and two were ignored. |
| Team Performance in that gate | 494 passed, one light-theme assertion skipped in dark mode. |
| UI checks, unit tests, production build and bundle budget | No type or Svelte warnings or errors. All 8,156 unit tests passed. The build stayed within its budgets. |
| Standalone desktop | Formatting and Clippy passed. 203 tests passed with one ignored. All seven native probes and 20 room media cycles passed. |
| Packaging and release tools | 86 packaging tests, 43 CI helper tests and three signer tests passed. Signing fixtures use test keys. |
| Threads on the desktop | 189 Chromium checks passed in development. 69 production WebKit checks passed, including provider switching and resuming after connection loss. |
| Phone and tablet | 54 passed across four layouts with 10 device-specific skips. |
| Real provider executables | Five passed direct CLI and consecutive structured turns with local scripted replies. Muse passed offline echo with text and an image. Grok and Antigravity reached the sign-in boundary. See [scope and versions](threads-reference.md#installed-clients-without-provider-accounts). |
| Packaged UI and daemon | 111 browser checks and six custom plugin checks passed. All 2,741 bundled frontend files matched the build and the HTTP responses. The isolated native host passed both detach directions, all eight scripted provider families, Team Performance and a legacy plugin without a ready message. |

The unsigned local bundle was built for arm64, minimum macOS 12.0.
Both executables matched their build outputs and linked only to system
libraries. The distribution linker warned that the daemon's unwind table
exceeded the compact encoding limit, which may affect exception handling
performance. During the debug native probes Rune reported a 478 ms main
thread pause while mounting a pane. Neither blocked a check. The native
probe uses the debug example with the packaged daemon and resources.
The installed desktop executable and launch agent were left in place.

## Checks that require a release environment

- Exercise an upgrade and rollback between signed, notarized app bundles,
  including launchd handoff, Keychain access and existing per-user WebKit data.
- Exercise actual system consent prompts, global shortcuts alongside other
  apps, microphone and screen capture with the signed application.
- With authorized test accounts, compare CLI and Threads outputs on identical
  tasks and resume real provider histories. The scripted providers check
  behavior at the protocol boundary.
