# Otto reliability review · 16 December 2026

This review started from `37b32032d`, the merge for [Otto 0.8.1](https://github.com/itzikiusa/otto_os/pull/296). The changes here came **after** that release.

## What broke in Discard

The Changes panel offered a folder such as `.github/hooks/`. The daemon expanded Git status into individual files such as `.github/hooks/impeccable.json` and looked for an exact match to the folder. It found no match, returned HTTP 409 and left the files in place.

[The path resolver](../../../crates/otto-git/src/local/discard.rs) now selects untracked descendants at directory boundaries. Recovery and removal use the same list. It leaves ignored files and tracked edits alone and stops on embedded repositories. A backup requires a first commit and a resolved index.

The [browser regression](../../../ui/e2e/desktop-git-graph-wip.spec.ts) first returned 409. After the change the same request returned 200. The test covers Cancel, discarding one folder, discarding both, Undo after the panel closes and the contents on disk. The [Rust tests](../../../crates/otto-git/src/local/engine_safety_tests.rs) exercise literal names, neighboring directories, symlinks, staged changes and large selections. Round 2 also checks that Undo does not replay unrelated staged changes.

| View | Light | Dark |
|---|---|---|
| Folder confirmation | [Light](screens/discard-light.png) | [Dark](screens/discard-dark.png) |
| IDE Quick Open on a phone | [Light](screens/qo-iphone-portrait-light.png) | [Dark](screens/qo-iphone-portrait-dark.png) |

## Five review rounds

The review began with common tasks such as opening a workspace, resuming an agent, typing in a terminal, saving an edit and preparing a commit. Later rounds split those areas into smaller assignments and extended coverage through daemon services, integrations and less frequent settings. This prioritization is an estimate of daily use.

The five rounds used 10, 15, 19, 20 and 20 fresh reviewer assignments respectively. From the second round onward reviewers rechecked earlier behavior and looked for additional failures. A dash means an area had no separately listed findings that round. For example, the earlier agent reviews included Threads.

Each entry below describes a failure and its correction, with a test reference, reproduction or code trace. The IDs count **1,137 recorded findings**. One shared fix can address several failures and one regression test can cover more than one finding. Related symptoms can share an underlying cause. The total excludes verification retries and follow-up repairs to the review changes themselves. Cross-round checks found no identical entries. Source line numbers refer to the review snapshot and can shift as later fixes land.

| Area | [Round 1](round-1.md) | [Round 2](round-2.md) | [Round 3](round-3.md) | [Round 4](round-4.md) | [Round 5](round-5.md) | Total |
|---|---:|---:|---:|---:|---:|---:|
| Discard and recovery | 8 | 1 | — | — | — | 9 |
| Agents, rooms and sharing | 12 | 15 | 9 | 12 | 10 | 58 |
| IDE | 13 | 24 | 16 | 12 | 10 | 75 |
| Shell and navigation | 14 | 17 | 17 | 12 | 10 | 70 |
| Git and pull requests | 9 | 11 | 13 | 14 | 6 | 53 |
| Home, CI, usage, insights and skills | 21 | 27 | 23 | 16 | 11 | 98 |
| API client, browser and MCP | 13 | 26 | 16 | 13 | 12 | 80 |
| Databases, connections and brokers | 13 | 20 | 16 | 19 | 10 | 78 |
| Workflows, tasks and personal agents | 13 | 18 | 17 | 18 | 10 | 76 |
| Product, designs and Vault | 13 | 24 | 16 | 15 | 19 | 87 |
| Cloud, Kubernetes, containers and simulators | 17 | 25 | 15 | 10 | 11 | 78 |
| Session and workspace state | — | 15 | 17 | 12 | 11 | 55 |
| Session runtime and transcripts | — | 12 | 7 | 8 | 8 | 35 |
| Files, storage and recovery services | — | 16 | 12 | 8 | 7 | 43 |
| Scheduling, workflows, reviews and channels | — | 12 | 11 | 6 | 5 | 34 |
| Data and API services | — | 21 | 12 | 10 | 10 | 53 |
| Threads | — | — | 6 | 8 | 8 | 22 |
| Terminal | — | — | 9 | 10 | 9 | 28 |
| Preferences and device settings | — | — | 12 | 13 | 14 | 39 |
| Infrastructure services | — | — | 16 | 11 | 14 | 41 |
| CI consoles | — | — | — | 14 | 11 | 25 |
| **Total** | 146 | 284 | 260 | 241 | 206 | **1137** |

## Test results

| Check | Result |
|---|---|
| UI unit suite | 7,679 passed across 1,082 files. Zero failed or skipped. |
| Type checking | Svelte reported zero errors and warnings. The app, Node, browser and unit test TypeScript configurations passed. |
| Production UI | Build passed. All existing bundle budgets passed without raising the limits. |
| Static checks | Workspace formatting, Clippy with warnings denied, repository checks and performance checks passed. All 19 changed UI guard limits decreased. |
| Rust workspace | 11,371 passed and 222 ignored across 99 test targets and 55 doc-test targets. The only failure was a Slack time assertion. The complete rebuilt `otto-channels` library test target then passed 230 of 230. |
| Browser | All 448 selected desktop cases passed across the initial run, focused repeats and Rooms project. The final device run passed 64 applicable cases. |

The Slack mock expected every two-hour window to start on a whole second. [The corrected assertion](../../../crates/otto-channels/src/slack_tools_tests.rs) checks the six-digit timestamp against the two-hour bounds immediately before and after the request. [A fixed-clock case](../../../crates/otto-channels/src/slack_api_tests.rs) covers the fractional value. The full workspace run was not repeated after this test-only correction. The macOS linker warned about the unwind table size in large debug test binaries.

An earlier run hit the free-space limit during linking. A second run used two build jobs. The mock flow fixture now sets its disk threshold to zero, as in the other mock-executor tests. The production threshold is unchanged.

## Combined verification

[Browser results by spec](browser.md) include 438 passes on the initial 448-case desktop run. The seven failures were in the API, local browser, IDE, Product and side panel. All 32 tests in the affected suites passed on the final repeat. The three desktop skips ran separately under the Rooms configuration and all passed. On mobile, a first pass failed to load the conflict resolver module. The isolated repeat passed 64 tests and skipped 60 combinations excluded by the specs for that device.

The combined run also uncovered issues beyond the counts above.

- Unchecking one file invalidated the list of included files before the remaining paths were staged. Three commit flows caught this during review. [The unit test](../../../ui/unit/gitStageOptimistic.test.ts) simulates the list clearing. [The browser tests](../../../ui/e2e/desktop-git-commit-card.spec.ts) commit from the actual index.
- The side panel could focus Home just as the page became inert during navigation. Workspace notes could save the previous input. [The side panel tests](../../../ui/e2e/desktop-rpanel-tabs.spec.ts) check keyboard focus on Git and the final character of a note after reload.
- A dedicated [browser regression](../../../ui/e2e/desktop-skills-ownership.spec.ts) writes screenshots to Playwright output so reruns preserve the historical review images. The API tests now check the active request and persisted addresses even when a named request already exists. The [IDE test](../../../ui/e2e/desktop-ide-editor-mount.spec.ts) checks both parked editors and actual file teardown. The [Rooms media test](../../../ui/e2e/desktop-rooms-live.spec.ts) ends a room from the host menu after repeated screen replacements.
- Eight initial bundle measurements exceeded the existing limits. Optional editors, forms and side panels now load separately. The Canvas redirect can resolve mirrored boards without loading the Product store.

### Reproduce the checks

Use the toolchain in [AGENTS.md](../../../AGENTS.md). UI verification used Node 26.13 and the locked dependencies. Browser suites use throwaway daemons. The Rooms project uses fake audio and video devices. Some Rust integration tests need local toolchains, including Go and Delve. The IDE integration target ran with a temporary home directory and a compatible Delve installation.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --no-fail-fast -- --test-threads=4
python3 scripts/loc-ratchet.py
python3 scripts/repo-guards.py --ui
python3 scripts/perf-guards.py

cd ui
npm run check
npm run test:unit
npm run build
node scripts/bundle-budget.mjs
export OTTO_E2E_BIN="$PWD/../target/debug/ottod"
export OTTO_E2E_SWEEP_ORPHANS=0 OTTO_E2E_SLOT=83 OTTO_E2E_PORT=17883 OTTO_E2E_PW_PORT=15883
npx playwright test --project=desktop-browser --workers=1 desktop-git-graph-wip.spec.ts desktop-git-commit-card.spec.ts desktop-git-commit-draft.spec.ts
npx playwright test --project=desktop-browser --workers=1 desktop-rpanel-tabs.spec.ts desktop-ide-editor-mount.spec.ts desktop-api-tabs-persist.spec.ts
npx playwright test --config=e2e/rooms-live.config.ts
npx playwright test --project=iphone-portrait --project=ipad-landscape --workers=2 git-mobile.spec.ts
```

### Limits

This review used temporary repositories, fixtures, local toolchains and simulated providers. The tests did not perform real cloud deployments, contact customers or exercise every third-party service. Browser tests do not cover every native macOS webview, keychain, clipboard or device interaction. A desktop installer was not packaged for this follow-up.

Some operations still rely on a final read before a write. Simultaneous changes in another window can occur in the gap, for example when restoring an archived session or editing a scheduled task. IDE replacements recheck file hashes during Apply. Edits between the earlier preview and Apply may change the matches, and multi-file writes are sequential. External provider changes and native device behavior need integration coverage beyond the fixtures.
