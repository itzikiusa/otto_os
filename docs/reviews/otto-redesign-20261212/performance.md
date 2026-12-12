# Threads performance · 12 December 2026

## Final inbox regression run

After adding sequence checks for late approval replies, both isolated 100,000-turn runs passed again. Twenty cached clicks measured **7.1 / 7.7 / 8.3 ms** on Chromium and **23 / 24 / 32 ms** on WebKit, median / p95 / worst. Chromium had 0 of 40 frame intervals over 33 ms. WebKit had 12 of 41. Neither browser had an interval over 50 ms. Parked conversations made zero event reads. The Chromium run measured 365 MB physical footprint for the daemon, ClickHouse, renderer and fixture child, and 881 MB summed RSS. The packaged app remains unmeasured. [Final Chromium samples](final-chromium.json) · [Final WebKit samples](final-webkit.json)

## Combined build retest

In the preceding run both engines used fresh fixtures after the runtime and navigation changes. This measures the production web UI and the debug daemon. It excludes hardware input, GPU presentation and the installed macOS shell. [Chromium data](combined-chromium.json) · [WebKit data](combined-webkit.json)

| Measurement in ms, median / p95 / worst | Chromium | WebKit |
| --- | ---: | ---: |
| First 40-turn request, one cold sample | 19.4 | 18.9 |
| 50 warm 40-turn requests | 5.2 / 7.6 / 23.1 | 5.1 / 7.0 / 9.7 |
| 50 seeks in 100,000 turns | 3.9 / 6.2 / 11.0 | 3.9 / 5.5 / 18.8 |
| 10 searches in 10,000 summaries | 3.5 / 4.0 / 4.0 | 3.7 / 4.5 / 4.5 |
| 20 warm clicks to readable content | 7.5 / 8.2 / 8.9 | 22 / 24 / 31 |
| Same clicks through the next frame callback | 15.5 / 15.8 / 15.8 | 23 / 36 / 45 |
| Frame intervals over 33 ms / over 50 ms / total intervals | 0 / 0 / 40 | 10 / 1 / 41 |

This Chromium click sample met the 10 ms goal. WebKit still exceeds it. Both had zero event reads from the parked conversation during five idle seconds. The Chromium run ended at 0% sampled daemon CPU and 1.2% of one core for the renderer over that interval. Host busy time was 9.8% on that run and 10.9% on the WebKit run. The latter daemon sampled at 4.2%. WebKit renderer metrics were unavailable.

The combined measured Chromium physical footprint was 366 MB, comprising 68 MB daemon, 145 MB ClickHouse, 151 MB renderer and 2 MB fixture child. Their summed RSS was 899 MB. The cost of the packaged app, browser parent and GPU is unknown. A 500 MB total limit remains unverified.

### Why WebKit remains slower

In a separate diagnostic, 40 switches spent about 194 ms in removing the previous view, 193 ms in focus and 164 ms reading layout height. These timings include browser layout work. Blurring before removal shifted the cost to blur. Extra CSS containment gave no material gain. Suppressing focus entirely in a temporary diagnostic brought the median to 12 ms and left the composer unable to accept the first keystroke immediately. The current code keeps immediate keyboard access. No profiling overrides are present in the measured build.

### Typing and search

The [Chromium runtime sample](typing.json) used fake local providers and a separate 300-turn thread. Plain typing through the next paint took 1.0 ms median and 1.3 ms p95 on desktop, and 3.7 ms median and 4.4 ms p95 in an iPhone viewport with 4× CPU throttling. Slash and mention menus peaked at 17.4 and 30 ms on the emulated phone. The desktop mention menu peaked at 35.5 ms. These short popup samples have only five or six observations each. No long task appeared while opening either the 60- or 300-turn conversation. In the throttled browser the first content at 300 turns appeared after 116 ms and the composer became interactive after 137 ms. These navigation timings include browser-driver waits and use a different workload from a cached click. Other browser tests ran concurrently.

The 500-row, 20-project synthetic sidebar recorded 13 event reads during startup, 4.0 ms median and 8.7 ms p95 for filtering, and 10 successful switches with Playwright actionability and visibility checks included. The runtime benchmark now waits for the visible composer and sidebar, mocks the global list with or without query parameters and scrolls each virtual row into view. The former source imports failed on production previews. The first preview attempt also timed out waiting for a mocked row because the bare global list route was missing. All three selected scenarios passed after correction.

## Earlier baseline and comparisons

In an earlier production UI preview, a cached thread became readable in 8.4 ms at the median on Chromium and 24 ms on WebKit. The 10 ms goal remains open across engines and at the tail. The measured macOS physical footprint was 390 MB for the isolated daemon, its direct children and the Chromium renderer. Summed RSS for those processes was 1,032 MB. Neither figure establishes a packaged desktop memory guarantee.

## Findings and fixes

1. **High · Opening or marking an old conversation read could allocate its entire history.** A 40-turn request on a dormant thread with 100,000 turns and 200,000 items took 2,048 ms and raised the debug daemon from 155 to 887 MB RSS. The old fast path for closed threads also deserialized all entities. `runtime/paging.rs:689–752` now uses `otto-state/src/agent_runtime/paging.rs:24–124` and the additive expression index in migration 0277 to read at most the requested turn count plus one predecessor and the matching items. Reading an unloaded history of more than 200 turns or marking it seen no longer requires a resident live agent. The read mark gets a persisted sequence, provider projection and event under the existing hydration lock (`runtime/selection.rs:363–379`).
2. **High · 9,500 of 10,000 fixture threads were absent from inbox search.** The old API and UI kept the latest 500. `http/browse.rs` and `agent_runtime/paging.rs:202` add a keyset-paged metadata search, scoped by owner and workspace before the limit, excluding engine threads. `ThreadHistoryBrowser.svelte` searches all matching structured threads in pages of 50. It aborts superseded requests, checks the exact session before opening and remembers a page, search, scroll and selection per connection, workspace, user and window. A full workspace refresh preserves open panes and older deep links. The existing local filter still searches branches and projects. Server substring search can scan accessible titles, folders and provider names, with ASCII case folding.
3. **High · The inbox eventually mounted 500 rich rows.** `ThreadSidebar.svelte:496,668` and `ThreadRowSlot.svelte` now keep full rows near the viewport, on focus and in expanded families. Each other row has a lightweight keyboard and selection target. One intersection observer per scroll container measures outgoing row heights without counting the phone separator twice. `threadInbox.ts` avoids sorting the discarded main list and rescanning the DOM on text changes. `threadFamilies.ts` appends siblings in linear time. The sidebar now resolves each distinct worktree folder once per refresh instead of looking up its enclosing repository for every thread.
4. **Medium · A cached conversation mounted up to 40 rows before the first paint.** `runtime/timelineWindow.svelte.ts:19–41` starts at the live end with a viewport-sized slice, then expands to the existing 200-row window. A reader returning to an older anchor still gets the full restoration window immediately.
5. **High · Reading reordered persisted history.** Initial Chromium runs on development and production both showed thread 2 ahead of the newer thread 1 after the read receipt arrived. The persisted provider-only update had overwritten `last_active_at`. The write now compares prior background tasks so starting and finishing actual work still advance recency. A plain read preserves the timestamp and advances the sequence. See `AgentRuntimeRepo::upsert_raw_entities` and `read_receipts_preserve_activity_but_task_changes_advance_it`.
6. **Medium · Focus caused 40 full inbox passes on 40 thread switches.** A diagnostic Vite transform traced every pass to `revealedId` in `ThreadSidebar.svelte`. When there are no filters, `matchesFilters` now returns before tracking changes to focus. A repeat run counted zero inbox passes in the switch loop. The replay and draft reads on reopening remain necessary to catch concurrent edits.
7. **Medium · A long animated jump defeated row windowing.** Opening the oldest result from the second page initially mounted and discarded 418 rich rows along the way, increasing sampled Chromium renderer RSS by 62 MB. `ThreadSidebarRow.svelte:69–75` now uses immediate scrolling when the target is more than two viewports away. Nearby reveals still honor the system motion preference. The same jump mounted 21 rich rows on each engine, with a 7 MB increase in sampled Chromium RSS.
8. **Remaining limits.** The exact earlier-turn count traverses preceding index entries. The indexed path still reads all request, plan and session metadata. Open, streaming, unassigned or cross-linked items and pending tail requests use the full projection to keep the existing ordering and pinning semantics. A real prompt can still hydrate all turns. The cost of initially building the SQLite index on an existing large database was outside the read benchmark. The parked projection cache retains at most 10 views, at most 5 when heavy, and has a 24 MiB estimated payload ceiling (`runtime/runtimeView.svelte.ts:50–56,342`). This is a payload budget, separate from total process memory. Active work and additional opened thread summaries can exceed the initial 500 summaries.

## Before and after inbox windowing

These two runs used the existing December 8 debug daemon, the Vite development UI and Playwright's default trace capture in the same active checkout. They isolate the inbox change more closely than a comparison with production. Other agents were editing and compiling in parallel. The first run predates the new backend and the smaller initial timeline window.

| Measurement | Before | After inbox windowing |
| --- | ---: | ---: |
| Warm cached click through readable layout, median / p95 / worst ms | 49.6 / 56.9 / 71.8 | 20.8 / 25.3 / 26.2 |
| Through next frame callback, median / p95 / worst ms | 53.1 / 60.7 / 75.4 | 24.3 / 29.3 / 30.8 |
| Frame intervals over 33 ms / over 50 ms / total | 60 / 30 / 150 | 7 / 0 / 103 |
| Elements after idle | 19,452 | 2,223 |
| JS heap after idle, MB | 83 | 49 |
| Inactive thread event requests in five seconds | 0 | 0 |

The second run rendered 21 full rows and 479 placeholders, all 46 px on desktop. Home and End reached and focused the actual first and last controls. A sampling profile attributed about 27% of samples to Playwright DOM snapshot traversal. Final timing runs disable tracing. The first instrument also left a frame loop running during the idle interval, so its renderer CPU is not a comparable baseline.

## Fresh daemon and production UI

Chromium desktop, one worker, production UI preview, debug daemon and Playwright tracing off. These results include loopback HTTP and JSON decoding for API requests. The browser metrics come from a separate series with both conversations already cached. The initial UI load includes assets and browser startup work after navigation. The daemon was already listening and the fixture already seeded.

| Probe | n | Median ms | p95 ms | Worst ms |
| --- | ---: | ---: | ---: | ---: |
| 40-turn tail | 50 | 7.05 | 10.09 | 26.83 |
| Deterministic random seek | 50 | 5.83 | 7.59 | 17.42 |
| Recent 500 from 10,000 | 10 | 11.72 | 14.63 | 14.63 |
| Targeted search over 10,000 | 10 | 4.74 | 5.34 | 5.34 |
| Cached click to visible answer | 20 | 8.40 | 10.10 | 10.10 |
| Cached click to next frame callback | 20 | 15.30 | 15.80 | 16.00 |
| Frame interval | 40 | 16.70 | 17.20 | 17.30 |

The first 40-turn request took 25.23 ms. Daemon RSS went from 156 MB before seeding to 205 MB immediately after that request. Loading the UI took 901 ms. The first uncached browser click with a warm daemon took 39.3 ms to readable layout. 0 frame intervals exceeded 33 ms and 0 exceeded 50 ms.

| Interval | Daemon MB / CPU % | Renderer MB / task % | JS heap MB | ClickHouse MB | Other children MB | Host busy % / non-free GB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Idle 5 seconds | 332 / 0.0 | 273 / 1.0 | 22 | 421 | 6 | 54.3 / 46.3 |
| One fake stream | 207 / 6.4 | 327 / 3.3 | 21 | 423 | 34 | 59.5 / 47.8 |
| Six fake streams | 286 / 13.9 | 325 / 4.8 | 21 | 423 | 168 | 53.7 / 45.4 |

The long conversation issued zero event requests while parked. The browser walked to page two, opened item 86, restored its selection and vertical position within half a pixel, and searched for and opened thread 10,000.

The final run took 40 paired replay and draft reads for 40 switches. Neither engine repeated a full list request or recomputed the inbox during switching. An earlier production run before the long-jump change measured 8.2 / 8.8 / 9.4 ms for a warm Chromium click. Both runs distinguish callback timing from visible layout.

### WebKit and memory limits

The WebKit project repeated the same fixture and behavioral assertions on a fresh daemon. Its first daemon read took 23.69 ms and the first browser click took 79 ms. Across 20 cached clicks layout was 24 / 25 / 25 ms and the next frame callback was 25 / 38 / 39 ms, median / p95 / worst. Across 42 intervals the frame times were 27 / 43 / 51 ms. Ten exceeded 33 ms and one exceeded 50 ms. Fifty seeks measured 5.45 / 6.78 / 77.36 ms. The daemon was at 338 MB RSS and 3.6% CPU at the end of five idle seconds. Chrome DevTools Protocol renderer measurements are unavailable on WebKit.

The macOS `footprint --noCategories` sample immediately after Chromium idle charged 88 MB to the daemon, 145 MB to ClickHouse, 155 MB to the renderer and 2 MB to an auxiliary fixture process. RSS also includes file-backed resident mappings. The binary and database mappings can be substantial, with the daemon configured for 128 MiB SQLite mmap and demand-filled page caches (`crates/otto-state/src/db.rs:43–73`). ClickHouse has existing cache limits and a five-minute idle-stop policy (`crates/otto-usage/src/clickhouse.rs:43–55,1203–1204` and `engine.rs:208–210`). The benchmark ends before that idle stop. Shrinking global caches could add I/O on every query while leaving file-backed mappings largely unchanged. Keep the full transcript and existing caches. The next useful measurement is a signed release build with WebKit process-tree footprint, GPU presentation and a long idle period with Usage closed.

See [Chromium samples](performance-chromium.json) and [WebKit samples](performance-webkit.json) for the full run data, including CPU and memory during background streams.

## Measurement method

`ui/e2e/desktop-threads-index-perf.spec.ts` seeds a fresh isolated SQLite database, guarded by the harness temp directory, real path, port and workspace identity. The deterministic fixture contains 10,000 structured sessions and one long thread with 100,000 completed turns, Hebrew, Arabic, emoji and TypeScript blocks. The API probes verify the returned item, turn ordinal and exact count before every slice. The UI opens the last answer and a one-turn neighbor alternately, 20 times each. A warm click starts at the real row's DOM click handler and ends when the last answer text occupies a hit-testable rectangle in the active transcript. This includes forced style and layout. The next frame callback is a separate opportunity to paint. Hardware input latency, GPU presentation, Tauri and physical phones were not measured by this probe.

Daemon and renderer RSS are separate decimal MB samples from macOS `ps`. JS heap is a subset of renderer memory. The browser process and GPU are outside these figures. Process CPU from `ps` is a point sample, renderer task time is a fraction of one core over the interval, and host CPU is the busy fraction of all cores from Node's OS counters. Host memory is total minus free, including caches. RSS sums may double-count shared mappings. Background tests use the fake Codex app-server and check all requested streams are working concurrently, the inactive transcripts are unmounted and no event polls hit the parked long thread.

## Traceability

The existing `ui.thread.open`, `threads.snapshot_cold`, `threads.snapshot_slice` and `threads.hydrate_db` spans separate UI replay, unloaded history, live slicing and full hydration. UI telemetry maps `runtime-sessions` to Threads after removing query strings (`ui/src/lib/telemetryRuntime.ts:19,28–34`). No search text, prompts, credentials or file contents were added to spans. Usage → Diagnostics aggregates by component and time period via materialized views and merge functions in `crates/otto-telemetry-collector/src/schema.rs:6–11,56–61`. See [telemetry](telemetry.md) for the diagnostics checks and the independent token accounting dependency on `FINAL`.

## Reproduction

Use a fresh daemon build with the matching fake binaries beside it, a fresh UI production build in `ui/dist`, and an unoccupied slot. Run the benchmark by itself. The fixture occupies the entire isolated inbox.

```sh
cargo test -j 2 -p otto-state -p otto-agent-protocol --lib -- indexed_history browse_threads read_receipts_preserve_activity
cargo test -j 2 -p otto-agent-protocol --lib --test it -- acp_queue indexed_history
cd ui
node --test --test-concurrency=1 unit/threadsRuntimeUnread.test.ts unit/threadsRuntimeFollow.test.ts unit/threadsInbox.test.ts unit/threadsChildren.test.ts unit/threadsReveal.test.ts unit/threadsUxPerf.test.ts unit/threadsSidebarPool.test.ts unit/threadsWorktreeProjects.test.ts
OTTO_E2E_SWEEP_ORPHANS=0 OTTO_E2E_REQUIRE_FAKES=1 OTTO_E2E_PREVIEW=1 \
  OTTO_E2E_BIN="$PWD/../target/debug/ottod" OTTO_E2E_SLOT=63 \
  OTTO_E2E_PORT=17763 OTTO_E2E_PW_PORT=15163 \
  OTTO_THREADS_INDEX_PERF_OUT=/tmp/otto-threads-index.json \
  ./node_modules/.bin/playwright test desktop-threads-index-perf.spec.ts \
    --project=desktop-browser --workers=1 --trace=off
```

For WebKit, run a separate invocation with `OTTO_THREADS_INDEX_ENGINE=webkit`, `--project=desktop-webkit` and a different output filename. Both final runs passed. The initial order failure was reproduced on both Vite development and production builds before the fix. A temporary trace run also lost its button during live module replacement. All reported production timings use a stable preview.

The indexed history regression passed. A second run against the fresh shared gate test binary passed the scope, empty-thread fallback and read-receipt regressions. The ACP queue selection also passed six tests. One intermediate compilation saw a concurrent worker's incomplete `reopen_linked` change. The combined state/protocol rerun passed after that implementation landed. The production UI build, UI guards and scoped E2E TypeScript check passed. The focused UI selections passed 45 tests, including the parked cache limit and restoration checks.
