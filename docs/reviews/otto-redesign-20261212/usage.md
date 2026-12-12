# Usage, allowances and turn counters

[Desktop light](usage-light.png) · [Desktop dark](usage-dark.png) · [320 px iPhone](usage-phone.png)

## What changed

- [x] A late summary could repopulate a cleared range cache. The newest request owns the visible data, timestamp and range cache. A range older than one minute reloads. A visible dashboard refreshes by default, with a pause switch in More actions. Signing out or changing identity invalidates cached values and outstanding reads.
- [x] An initial date-range click could leave a different range on screen. The store rechecks the current range after status resolves and labels retained values with their actual scope until replacement.
- [x] The page no longer requests root budgets for ordinary viewers. It requests the chart code only for populated dashboards. Opening Report from Overview requests the tables once and reuses the summary. Closing Report stops table refreshes. Unfocused limit meters back off and share one poller with the dashboard.
- [x] The Remaining bar filled in the opposite direction to its percentage and accessible meter. Both now measure the amount left. The Threads meter labels its opposite quantity as used. Narrow layouts show allowances before the chart. A manual refresh of the Work fixture changed 87% to 21% in both the label and the fill. Personal Codex stayed at 67% and Team Claude at 44%.
- [x] A 120% budget meter said 120% over. It now says 20% over and exposes 120% of budget to screen readers.
- [x] The time-range buttons measured 36 px on touch after the first adjustment. The final phone checks require a 44 × 44 px minimum. Compact screenshots include a stale reading, a reset window, and a provider without reported limits.
- [x] A resume could select the wrong account or the first of several exhausted windows. It now looks for the exact login and the last applicable exhausted window. A relative wait such as “retry in two hours” starts at the failed turn's completion when known. Reopening the thread preserves that deadline.
- [x] The latest finished turn has a keyboard-accessible disclosure with provider, model, named account when known, input, cache reads, output and reasoning. Optional missing counters say “Not reported”. A reported zero remains visible. A partial packet gives a lower bound when possible. A price without token counters used to read as zero tokens and now says “Tokens not reported”. Gemini, OpenCode and Antigravity report reasoning separately, so their displayed output incorporates that amount once.
- [x] Session rows and exports show a named account when the current provider and owner match. The query combines workspace and profile names for the visible session IDs. An in-memory SQLite query plan used indexed ID lookups on both session tables, workspaces and provider accounts. The tests cover two Codex accounts, a Claude account, a missing account, a provider mismatch and a different owner.

## Storage and freshness

- A tool update could move an older Codex rollout ahead of a newer usage reading. The bounded reverse scan now compares observation times across candidate files. It can still stop early when file times prove the remaining files are older.
- Migration `0275_usage_plan_snapshots.sql` adds one normalized allowance per user and login. Recovery after a failed probe, older result or restart marks the saved value **Stale**, preserves its observation time and removes expired percentages. The SQLite write compares timestamps so out-of-order responses cannot roll back a newer reading. An individual passive Claude window may change while the row's oldest observation time stays fixed.
- Only currently visible logins can recover a reading. Provider account deletion cascades to the saved row. Opt-in Claude checks and isolated or overridden transcript roots bypass the snapshot store. The table contains allowance window data, plan, credits, observation times and login identifiers. It excludes prompts, raw provider messages and credentials.
- The limits API has a 15-second response cache. A normal visible poll runs roughly once a minute. Provider probes have separate caches. “Updated” on the cost summary records the latest successful response. Each login has its own reading age.
- See [the telemetry notes](telemetry.md) for the separate work on ClickHouse rollups and durable journal deduplication.

## Checks

The focused UI run passed 104 tests, including shared diagnostics cases. Loading the chart on demand brought the production Usage bundle from 31.9 KB to 29.0 KB, within its existing 30.2 KB budget.

```sh
cd ui
node --test --test-concurrency=1 unit/usage*.test.ts unit/runtimeUsageLimit.test.ts unit/threadsAttentionDock.test.ts unit/agentsRevisitReads.test.ts unit/threadsPaneStrip.test.ts
```

The first complete Playwright run passed 47 checks and skipped 11 phone-only cases on wide devices. The compact-width and RTL test ran on all six mobile projects. Earlier runs exposed the undersized time controls and missing spaces in account labels. Both were corrected and retested. Desktop used Chromium. The iPhone and iPad projects used WebKit. Android used Chromium. The test daemon used disposable data, a temporary home, fake CLI agents, a blocked outbound proxy and one worker. This pass used the December 8 debug daemon. Provider readings and named-account UI scenarios used fixtures. The isolated local ClickHouse test measured the first 30-day summary request at 5 ms and a repeat at 1 ms on this small test database. Those timings exclude startup and UI rendering.

A second run used the December 12 14:37 daemon and rebuilt fake agents. It passed 46 checks with the same 11 skips. WebKit failed before one iPhone landscape case could start because Playwright lost its parent browser object. The isolated rerun of both landscape specs passed all five applicable tests with one width-specific skip. The first and repeat ClickHouse summary times on that run were 8 ms and 2 ms. The optional partial-counter protocol flag was added after that daemon build and is covered separately.

The final desktop rerun passed 12 checks across `desktop-threads-switch-truth` and `desktop-usage-page`. A fixture with only 15 output tokens displays “At least 15 tokens”. The keyboard disclosure marks input as “Not reported”. This run also rechecked account label spacing.

```sh
OTTO_E2E_SLOT=67 OTTO_E2E_PORT=7867 OTTO_E2E_PW_PORT=5367 OTTO_E2E_SWEEP_ORPHANS=0 \
OTTO_E2E_REQUIRE_FAKES=1 OTTO_E2E_BIN="$PWD/../target/debug/ottod" \
node_modules/.bin/playwright test --workers=1 --project=desktop-browser \
  --project=iphone-portrait --project=iphone-landscape --project=iphone-se \
  --project=ipad-portrait --project=ipad-landscape --project=android-phone \
  e2e/desktop-usage.spec.ts e2e/desktop-usage-page.spec.ts e2e/desktop-usage-remaining.spec.ts \
  e2e/desktop-ux-r2-usage.spec.ts e2e/usage-page-mobile.spec.ts e2e/usage-remaining-mobile.spec.ts \
  e2e/desktop-threads-usage-limit.spec.ts e2e/desktop-threads-switch-truth.spec.ts
```

Browser checks use fixture readings and disposable data. The isolated daemon deliberately bypasses retained plan snapshots. The focused Rust `limits::` run passed 62 tests, including snapshot recovery on temporary SQLite databases. The account, migration and partial-counter tests are part of the workspace gate. Relevant filters are listed below for reproducing the checks.

```sh
cargo test -p otto-core --lib usage_missing_counts_serialize_only_for_incomplete_packets
cargo test -p otto-usage --lib limits::
cargo test -p otto-state --lib account_labels_require_the_same_owner_and_provider
cargo test -p otto-state --test it migration_compat
cargo test -p otto-agent-protocol --lib usage_preserves_zero_without_inventing_missing_counts
```

## Scope

Live provider logins, physical phones, native webview behavior and the installed app were untouched. Long-term analytics retain the existing four aggregate token classes. They cannot reconstruct optional counters omitted in older records. A session-level profile label describes a known current association, and does not prove an account used on every turn of a session that switched logins.
