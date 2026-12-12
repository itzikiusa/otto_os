# Combined verification · 12 December 2026

[Prioritized checklist](checklist.md) · [40 previews](gallery.html) · [Performance and raw samples](performance.md) · [Usage accounting](telemetry.md)

Base `bc417aee5`. The verification runs used isolated fixtures. No installed app was rebuilt or restarted. No credentials were copied. No live Slack messages were sent.

## What ran

| Check | Result |
| --- | --- |
| Changed Rust code and dependents | Formatting and Clippy passed for 9 crates. Nextest ran 10,541 tests across 52 crates, all passed. It skipped 214. One doc test passed, two ignored. |
| Frontend | UI guards, Svelte, app, node, test and E2E type checks passed. 5,775 tests in 902 files passed with zero skips. |
| Production preview | Vite built the UI. The gzip gate passed with the existing 3% tolerance. Five byte budgets decreased. No budget or guard was relaxed. |
| Desktop Chromium | 113 passed in one production run. It covered the structured runtime, keyboard setup, providers, children, MCP, councils, navigation, file and panel layout, History, Usage, remote entry and all ten workspace layouts. |
| Phones | 68 passed in a combined WebKit iPhone and Chromium Android production run. Ten project-specific skips included one tablet case on both phones. That case passed on iPad and Galaxy Tab portrait. The other tests ran on their intended phone. |
| Additional browser checks | 42 desktop and 20 iPhone development checks passed. Fourteen repeated phone checks passed after the provider cancellation fix. The five repeats each for worker approval and minimap navigation also passed. |
| Performance | The 100,000-turn and 10,000-thread production tests passed in Chromium and WebKit. Three more Chromium checks measured 60 and 300 turns, filtering and ten switches across 500 sessions, plus typing on a throttled phone. Timing goals are tracked separately. |
| Preview images | All 40 decoded on desktop and at 375 px in both Chromium and WebKit without page overflow. |
| Other | Repository guards, line-count ratchet and Git whitespace checks passed. The changed tray source passed rustfmt. Packaging, signing, installation, the native WebKit shell and physical devices were excluded. |

These are overlapping checks. Adding the rows would double-count coverage. The feature reports describe focused results on earlier snapshots, setup-specific skips and retests. After the last inbox response-order fix, the focused production retest passed 33 desktop and 12 iPhone checks. Both indexed benchmarks were repeated. The combined Rust gate includes the final daemon changes.

## Reproduce

Run these commands from the checkout root. The UI legs were run separately from the Rust changed-code gate. The isolated daemon and fake agents came from this checkout.

```sh
CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=0 NEXTEST_PROFILE=ci scripts/check.sh --check --no-ui
cargo build -j 4 -p ottod -p otto-agent-protocol --bins
rustfmt --edition 2021 --check apps/desktop/src-tauri/src/tray.rs
git diff --check
python3 scripts/loc-ratchet.py
python3 scripts/repo-guards.py --all
cd ui
npm run check
OTTO_UNIT_WORKERS=3 npm run test:unit
```

Use an unoccupied local slot and ports for each concurrent run. The following example uses one slot in sequence. The build and budget checks can use a temporary directory without touching an existing build. The budget script resolves paths relative to its own directory.

```sh
preview=$(mktemp -d)
mkdir -p "$preview/scripts"
cp scripts/bundle-budget.mjs scripts/bundle-budget.json "$preview/scripts/"
ln -s "$PWD/src" "$preview/src"
npm run build -- --outDir "$preview/dist"
node "$preview/scripts/bundle-budget.mjs"
export OTTO_E2E_BIN="$PWD/../target/debug/ottod" OTTO_E2E_REQUIRE_FAKES=1 OTTO_E2E_SWEEP_ORPHANS=0
export OTTO_E2E_SLOT=65 OTTO_E2E_PW_PORT=15165 OTTO_E2E_PORT=17765 OTTO_E2E_PREVIEW=1
export HTTPS_PROXY=http://127.0.0.1:1 HTTP_PROXY=http://127.0.0.1:1 NO_PROXY='localhost,127.0.0.1,::1'
./node_modules/.bin/vite preview --host localhost --port "$OTTO_E2E_PW_PORT" --outDir "$preview/dist" --strictPort &
preview_pid=$!
# Once the preview reports ready, run each selection independently.
./node_modules/.bin/playwright test --workers=1 --project=desktop-browser 'desktop-threads-(runtime|children|status|composer|switch-truth|settings|usage-limit|details|details-layout|clean|files|history-return)\.spec\.ts' desktop-workspace-looks desktop-remote-computers desktop-threads-reading.spec.ts desktop-threads-context.spec.ts desktop-threads-stage.spec.ts desktop-threads-subagents.spec.ts desktop-threads-council-flow.spec.ts desktop-rpanel-tabs desktop-usage-page.spec.ts desktop-threads-mcp-ask.spec.ts desktop-threads-mcp.spec.ts desktop-threads-minimap.spec.ts desktop-threads-review-context.spec.ts desktop-threads-switcher.spec.ts
./node_modules/.bin/playwright test --workers=1 --project=iphone-portrait --project=android-phone 'threads-(reading|subagents|children|provider-switch|composer|effort|details|status|acp-parity|files)-mobile\.spec\.ts' threads-goal.spec.ts threads-flows-mobile.spec.ts threads-stage-mobile.spec.ts threads-mcp-ask-mobile.spec.ts threads-mcp-mobile.spec.ts threads-review-round-mobile.spec.ts threads-next-mobile.spec.ts
OTTO_THREADS_RT_PERF=1 OTTO_THREADS_RT_PERF_OUT="$preview/typing.json" ./node_modules/.bin/playwright test --workers=1 --project=desktop-browser desktop-threads-runtime-perf.spec.ts -g 'opening a 60|a 500-thread sidebar|phone, 4' --trace=off
```

For the final status retest, run these selections with the same preview and environment.

```sh
./node_modules/.bin/playwright test --workers=1 --project=desktop-browser 'desktop-threads-(status|mcp|mcp-ask|subagents|switcher|history-return|children|sync|details-layout)\.spec\.ts'
./node_modules/.bin/playwright test --workers=1 --project=iphone-portrait threads-status-mobile.spec.ts threads-subagents-mobile.spec.ts threads-mcp-mobile.spec.ts threads-inbox-mobile.spec.ts threads-switcher-mobile.spec.ts threads-next-mobile.spec.ts
kill -TERM "$preview_pid"
```

## Failures and limitations

- The first changed-code runs exposed Clippy issues. One subsequent test measured a Usage write-read at 47.6 ms against 40 ms. It passed alone and on the complete rerun with the threshold unchanged. The macOS debug linker reported a large unwind table. Vite externalized Node file and path imports in the glTF dependency.
- One Node invocation exited with code 134 before printing any test output. The next full run and the final run passed. The cause of that process exit remains unknown.
- Earlier desktop checks caught competing panel ownership, an incorrect private-terminal assertion, the missing approval update, minimap selection reverting to a neighboring question and focus loss on worker approval. The phone tests also caught hidden controls, keyboard overlap and lost reading position. The [checklist](checklist.md) links the before and after evidence.
- No live credentials were used. The actual affected ACP version, original Slack caller and service-side provider quotas remain unknown. Named accounts can be selected at thread creation. A handoff uses the destination provider’s default login. Personal Slack actions retain per-action consent. Remote access opens a separate HTTPS browser context using the remote computer’s own authentication.
- Native provider goals show the information the provider sends. Editing remains with the provider. Reading positions, expansion and draft attachment caches are bounded. Some exact positions are kept only for the current app session. No migration guesses the owner of previously unscoped file tabs.
