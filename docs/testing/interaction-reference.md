# Comparing interaction performance

The nightly **Perf gates** job keeps a `performance-webkit-linux-debug` artifact for 30 days, including on failures. Its JSON files cover browser boot, repeated sidebar navigation and a split view with 100 synthetic threads and 100,000 messages. A separate file covers the first useful Home interaction and repeat searches. The job is advisory. Existing per-project checks still run.

Use matching operating systems, architectures, browser engines, UI builds and daemon builds for comparisons. A profile such as `darwin-arm64-webkit-dev-debug` means Playwright WebKit serving Vite source with a debug daemon. A profile containing `preview` serves the compiled UI. Neither profile measures a signed app launch or the installed WKWebView. Keep such runs separate. A missing field indicates that the runner did not supply it.

## Running a reference locally

Use an unused slot in `ui/`, an existing test daemon and one Playwright worker. Pick a fresh output directory for each run. The harness creates a temporary account and workspace.

```sh
export OTTO_E2E_SLOT=41 OTTO_E2E_PORT=7841 OTTO_E2E_PW_PORT=5241
export OTTO_E2E_BIN="$PWD/../target/debug/ottod"
export OTTO_E2E_PERF_DIR="$(mktemp -d)"
npm run test:e2e -- --project=desktop-webkit --workers=1 \
  e2e/desktop-boot-perf.spec.ts \
  e2e/desktop-nav-smooth-perf.spec.ts \
  e2e/desktop-navigation-reference-perf.spec.ts \
  e2e/desktop-palette-reference-perf.spec.ts \
  e2e/desktop-threads-working-set.spec.ts
```

For an existing production bundle, use `OTTO_E2E_PREVIEW=1`. To profile indexed histories, start a separate isolated run. It seeds 100,000 turns in one thread and 10,000 titles via SQLite. The additional browser history checks run when `OTTO_E2E_PERF_DIR` is set.

```sh
export OTTO_E2E_PERF_DIR="$(mktemp -d)"
OTTO_THREADS_INDEX_PERF_OUT="$OTTO_E2E_PERF_DIR/index.json" OTTO_THREADS_INDEX_ENGINE=webkit \
  npm run test:e2e -- --project=desktop-webkit --workers=1 e2e/desktop-threads-index-perf.spec.ts
```

## Reading the evidence

- Environment records include the source revision, dirty working tree flag, declared daemon version, OS and CPU, RAM, power mode when available, headless browser and viewport, page count and measured animation frame interval. A browser frame interval need not equal the hardware display's refresh rate. The first health response is an upper bound that includes the harness's polling interval of up to 500 ms.
- Each boot file separates the first visit from the next visit with a warmed server. Keep shell mount, page paint, and usable content separate. The command bar test waits until Home shows a greeting and an enabled input across two frames. It starts each further measurement inside the browser on keyboard or input dispatch. Stable focus and the correct visible result must persist for two frames. Resource and request totals show startup work without recording URLs. A transfer count of zero may indicate missing browser timing details.
- Navigation measures click to the frame painting a visible destination header. It records one initial pass, which may include prefetch, and then 30 visits to each destination. At most one five-page round starts every two seconds. This avoids WebKit's rapid history update limit. The interval between rounds is excluded from the measurement. The daemon process samples use OS-reported resident memory and CPU after each round. Report their sampled maximum and median of the last five observations. That median describes continued activity.
- The working set report keeps each input and scroll timing, split open and result times, visible message count and anchor drift. The index report times a visible answer in a real SQLite-backed history. Neither test calls a language model.
- Check failures, partial runs and stale data before comparing timing distributions. If a navigation is interrupted, the report identifies the destination and includes all earlier samples. Never treat an absent sample as a zero.

## Budgets and verification

The navigation reference uses the existing 150 ms header budget per warm click. Compare every sample so a single stall cannot disappear from p95. Boot retains the 4,000 ms shell and 4,100 ms first-paint budgets. The shared Linux runner scales timings by three. Counts are unscaled. Command and thread timing distributions are observations until their own thresholds are agreed.

To test attribution, repeat the navigation-only command with a fresh output directory and `OTTO_PERF_DELAY_HOME=1`. This deliberately blocks the third warm Home click for the scaled budget plus 80 ms. The test must fail on Home, list the trial in `slow` and preserve results for the other modules. Remove the variable and rerun with a new output directory. The control should return to range.

The default exception list is empty. Only the new repeat-navigation timing comparison reads `ui/e2e/navigation-exceptions.json`. A reviewed exception must include an exact `component` and `profile`, a `reason`, the GitHub `issue` URL, a run artifact URL as `evidence`, and UTC dates `opened` and `expires` in YYYY-MM-DD format. It expires at midnight on the latter date, at most 14 days after opening. The test rejects invalid, duplicate, future and expired entries. An active match marks a timing regression as excepted and still lists every breach. It cannot bypass incomplete measurements, app errors, existing checks or count limits. Review the artifact and issue before approval. The test validates link formats offline.

## Command search and continuation

Run the local matcher from `ui/` on the same Node version for both snapshots.

```sh
node scripts/command-search-perf.mjs
node scripts/command-search-perf.mjs --scoped
```

Both commands measure 10,000, 50,000 and 100,000 synthetic repository commands, including a rare match at the end, a common hit and two misses. The scoped case measures `in:repo` with continuation. It scans for eligible identities across the local index and keeps the best matching command for each selected identity. Only the highest-ranked page needs highlight indices. Local scoring remains synchronous. A full set of matching keys is retained for the remaining count and to avoid repeating local results among workspace hits.

`desktop-command-search-perf.spec.ts` covers the most recent input, a missing source, Retry, rapid typing, continuation, and switching between workspaces with the destination list still pending. `desktop-palette-reference-perf.spec.ts` checks that explicit search can get repository names even while idle callbacks are paused. Ordinary searches keep the existing command limits. The workspace search endpoint returns up to five hits per permitted source. Show all expands the returned rows only. Further server pages are outside this API.
