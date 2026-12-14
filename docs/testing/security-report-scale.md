# Security report review at scale

## Verification on 14 December 2026

The [data for these checks](security-review-verification-2026-12-14.json)
comes from a local checkout based on v0.7.25 with work in progress. These
runs use invented records and test separate parts of the saved-report workflow.
They provide no estimate of detection accuracy, recall or false-positive rate.

| Workload | Observed outcome |
|---|---|
| Isolated daemon storage | 1,000 projects × 10,000 records. Four concurrent imports at a time, 111.020 s to store, 21.512 s to read all project counts back, 132 ms for the offline aggregate policy check |
| Production UI with 10,000 groups in one saved report, Chromium | 369 ms to open, 132 ms to filter, 391 ms to review in one batch |
| Same UI workload, WebKit | 366 ms to open, 167 ms to filter, 424 ms to review in one batch |
| Independent in-memory batches of 500,000 synthetic rows | 100 million verified in 7.64 s and one billion verified in 72.99 s. Maximum four workers. No rows persisted by this benchmark |

These are single observations. The UI tests render the first 100 groups, filter
to the last item, clear the filter and select all matches across pages.
For all three report sizes (170, 1,000 and 10,000), reload confirms no open
items after review. For 170 entries the tester explicitly marks all as
false positives. A stale update fails. Reopening one entry with the correct
previous decision leaves 169 not relevant, including 169 false positives.
The browser exports full counts twice. The offline zero-open policy changes
from pass to failure in both engines.

To capture these UI states, set `OTTO_E2E_REVIEW_SHOTS` to a separate empty
output directory per browser when running `desktop-ide-security-scale.spec.ts`.
Use the isolated daemon and built UI. Screenshots occur outside the timed
actions. CI pass and failure examples are saved as `before.json` and `after.json`.
Observe the difference between the total stored, the number of groups in the
loaded report and the number of elements rendered at once.

## Earlier measurements

On 2026-12-13, a 10,000-finding imported report took a median **335 ms to
open**, **132 ms to filter** and **567 ms to review in one batch**. All nine
Playwright cases passed in 26.8 seconds. The original 10,000-row batch timed
out after 30 seconds and the daemon logged database lock warnings. With the
updated SQLite queries, the slowest of the three batches took 572 ms and the
daemon logged no slow statements or lock warnings.

The [machine-readable results](security-review-benchmark.json) contain the
100-million and billion-row in-memory runs and the two 10-million-row
storage runs with offline policy checks. The version 1 mixed
runs have suite, version, synthetic and status fields added to the original
JSON to match the current command output. Each run used the same host.

## Measurements

Each cell gives the median in milliseconds over three runs. Parentheses show
the observed range when it varied. These measurements include Playwright
overhead on an Apple M3 Max running macOS 27.2.1, Node 26.10.0, Playwright
1.64.1 with Chromium, Vite in development mode and a debug build of `ottod`.
The first run includes cold UI loading. No latency thresholds are inferred
from three local samples.

| Findings | Import | Status before | Open | Filter | Review and refresh | Status after |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 170 | 8 (7–8) | 2 | 153 (150–290) | 131 (123–133) | 290 (273–293) | 4 |
| 1,000 | 29 (28–29) | 6 | 172 (142–174) | 128 (122–131) | 297 (294–457) | 9 (9–10) |
| 10,000 | 267 (265–273) | 37 (37–38) | 335 (321–387) | 132 (128–137) | 567 (565–572) | 77 (74–77) |

- **Import** measures the local `import_sarif` POST after fixture generation.
  Each synthetic row has a distinct rule and points at one line of a text file.
- **Status** measures the `review-status` GET before and after the batch. The
  test checks total, open, in-progress, not-relevant and truncation counts.
- **Open** starts with a click on Security in the IDE. It ends when 100 groups
  are in the DOM and the first has a nonzero height. The test then checks that
  the search box is editable and the full report count is visible.
- **Filter** runs from filling the search box with the last rule name to one
  rendered group, including the 100 ms search delay. The test checks its identity.
- **Review and refresh** runs from clicking Suppress in the confirmation dialog
  until the UI shows the updated review counts. The test verifies one
  `dismiss_findings` request spanning every distinct fingerprint, including
  groups beyond the displayed page. Reloading keeps reviewed results hidden.
  Opting into reviewed findings displays 100 groups with review selection disabled.

The 170-row case also sends a separate API request with one valid fingerprint
and one missing fingerprint. It must return HTTP 409 and leave all 170 open.
In a subsequent run with explicit false-positive tracking, the test checked
**Mark all as false positives** for these 170 findings. The status endpoint
returned 170 not relevant, including 170 false positives. After reloading, the
review summary retained that count and all 100 displayed reviewed groups had
a false-positive label. The 1,000- and 10,000-row cases left the checkbox
unchecked. Both returned zero false positives and showed no such labels.
The 170-row test also downloads the counts file, passes it to the offline
CI command with a zero-open limit and checks the result. Restoring a stale
decision with the wrong false-positive flag returns 409 without modifying
the report. Restoring with the matching flag reopens one row and leaves 169
false positives.

The test exercises report handling and persistence across a browser reload.
Scanner accuracy, live targets, daemon restarts and multi-user contention are
outside its scope.

## Reproduce

From the repository root, use a current local debug daemon with UI dependencies
and Playwright Chromium installed. The test harness starts an isolated daemon
and removes its temporary data after the run. Use free ports and a unique slot
when other suites are running.

```sh
export OTTO_E2E_BIN="$PWD/target/debug/ottod"
export OTTO_E2E_SLOT=securityscale OTTO_E2E_PORT=17954 OTTO_E2E_PW_PORT=15284
export OTTO_E2E_SWEEP_ORPHANS=0
cd ui
npm run test:e2e -- --project desktop-browser --workers 1 --repeat-each=3 \
  --output="$(mktemp -d)/results" desktop-ide-security-scale.spec.ts
```

The [spec](../../ui/e2e/desktop-ide-security-scale.spec.ts) logs one JSON
record per passing case and attaches it to the Playwright report as
`security-report-timings`.

## Opt-in storage test with one million findings

The isolated daemon saved **100 reports of 10,000 findings** in 100 separate
disposable projects. Creating the projects, writing their sample files and
importing SARIF took **27.240 seconds**. Reading all 100 review summaries
after the final write took **3.702 seconds**. This was a single run on the same
machine with one request in flight at a time.

All 100 project IDs and all 100 report IDs were distinct. Every report,
including the first, middle and last, still returned 10,000 open findings,
zero reviewed findings and no truncation. The total from the saved summaries
was **1,000,000**. There were no database lock, slow statement or retention
errors. The test covers immediate availability across projects. The existing
10,000-finding limit per report still applies. It does not exercise scheduled
retention, a million-row browser view or a single project with 100 reports.

The temporary volume had 279,777 MiB free before this case and 279,418 MiB
free before teardown. The 359 MiB change includes other activity on the same
volume. Teardown removed the temporary daemon directory. Free space was about
273 GiB both before and after the full four-case run.

Normal runs register only the three browser cases. To run just the storage
case, use the environment variables above from `ui/` and run the following.
The proxy settings keep the daemon's background model catalog refresh offline.
Warnings about the unavailable catalog are expected.

```sh
HTTP_PROXY=http://127.0.0.1:1 HTTPS_PROXY=http://127.0.0.1:1 \
  NO_PROXY=127.0.0.1,localhost,::1 OTTO_E2E_SECURITY_MILLION=1 \
  npm run test:e2e -- --project desktop-browser --workers 1 \
  --output="$(mktemp -d)/results" desktop-ide-security-scale.spec.ts -g 'one million'
```

The opt-in run disables tracing for this spec to avoid retaining request bodies
and attaches the measured totals and timings as `security-storage-timings`.

## Opt-in storage test with ten million findings

The larger case uses 1,000 separate projects, each with one saved report of
10,000 synthetic findings. It checks that all 1,000 project IDs and all 1,000
report IDs are distinct. Only after the final write does it read every
report's status, check every count and sum the totals. It leaves the report
limit unchanged.

### Concurrent project creation

After the project cache fix, the test ran **four project creations in
parallel**. Each project imported its report immediately upon creation,
without retrying or waiting for the other projects. All 1,000 imports
succeeded. Project creation, fixture writes and imports took **100.757
seconds**. Reading and verifying all 1,000 summaries in batches of four took
**19.584 seconds**. Each summary returned 10,000 open findings, zero in
progress, zero not relevant, zero false positives and no truncation.

The first 100 projects took 8.271 seconds to create and populate. The last
100 took 11.913 seconds. Available disk space went from 274,550 MiB to
270,785 MiB on the shared volume during the case. Teardown removed the
temporary daemon directory. The run logged no database lock warnings,
slow statements or retention errors.

### Counts export through CI

Two more runs included saving each summary to its own file and passing
all 1,000 summaries to the [offline CI command](security-review-ci.md)
with a per-project open limit of 10,000. The CLI checked every file in one
process. In both runs all 10 million occurrences remained open. No project
was missing or truncated. The CLI timing includes Node startup.

| Per-project read | Create and import | Read, verify and write JSON | Offline CI |
| --- | ---: | ---: | ---: |
| Join occurrence keys and review decisions for every project | 100.907 s | 24.961 s | 131 ms |
| Skip those joins for projects with no decisions | 101.458 s | 19.443 s | 131 ms |

Both versions group occurrences by repository and check the current roots
inside the authorized project. The second version checks for decisions and
legacy suppressions in the same database snapshot as the aggregate query.
It still counts the actual rows in each root. It uses the full join when a
project has any reviews. In the separate 10,000-row browser cases, reading
the status after dismissing all findings took 26 and 27 ms respectively.

Each version ran once. Background builds and the shared volume can affect
wall time. The earlier verification without file writes and these runs
have different workloads. The two 131 ms measurements cover only the
already exported counts, with no database read, browser or scanner.

### Earlier run with sequential project creation

An initial attempt creating four projects concurrently returned HTTP 404
(`IDE project`) when importing into a newly created project. Before the cache
fix the test created projects sequentially, imported four reports at a time
and read four summaries at a time.

On 2026-12-13 this run stored **10,000,000 findings in 126.480 seconds**
including project creation and fixture writes. Verifying all 1,000 saved
summaries took **8.925 seconds**. Every report had exactly 10,000 open
findings, zero in progress, zero marked not relevant and no truncation.
There were no database lock warnings, slow statements or retention errors.
The first 100 projects took 8.931 seconds to create and populate. The last
100 took 16.282 seconds. These times include both operations.

The temporary daemon directory reached 3.6 GiB. Free space on the shared
volume went from 275,617 MiB to 271,715 MiB before teardown. The harness
removed the temporary daemon directory and the volume had about 269 GiB
free after cleanup.

### Reproduce the concurrent case

The one-million case above uses serial requests throughout, so its throughput
reflects a different workload. From `ui/` with the isolated daemon variables
above, run the following.

```sh
HTTP_PROXY=http://127.0.0.1:1 HTTPS_PROXY=http://127.0.0.1:1 \
  NO_PROXY=127.0.0.1,localhost,::1 OTTO_E2E_SECURITY_MILLION=10 \
  npm run test:e2e -- --project desktop-browser --workers 1 \
  --output="$(mktemp -d)/results" desktop-ide-security-scale.spec.ts -g 'ten million'
```

## Exact report ID lookup in memory

From `ui/`, run the following command on a Node version with type stripping.

```sh
node --experimental-strip-types --expose-gc scripts/security-report-bench.mjs
```

A separate run on the same machine built the local index over 1,000,000
synthetic rows in 165 ms with about 32.8 MiB of additional heap and array
buffers. Over 5,000 exact ID and evidence lookups the median was 1.6 µs
and the 95th percentile was 7.3 µs. This measures index construction and
retrieval of matching offsets. The input uses 50,000 repeated CVE identifiers
and 1,000 repeated CWE identifiers plus a unique final row. Checks cover
shared prefixes, duplicates, missing labels and the last occurrence. More
unique keys can cost more memory.

The benchmark excludes input allocation, parsing, transfer, UI rendering
and free text search. It uses synthetic labels without running scanners or
calling a model. The single-report limit remains 10,000 saved occurrences.

### Larger lookup workloads

The 10-million-row single-index workload took 2.69 s to build, with 183.2 MiB
additional heap and array buffers. Its 5,000 timed retrievals had a median of
19 µs and p95 of 192 µs. The reported results depend on how many rows share
the requested identifiers. Run the following from `ui/`.

```sh
node --experimental-strip-types --expose-gc scripts/security-report-bench.mjs --ten-million
```

The separate bounded test includes fixture generation and verification in
wall time. Four workers process independent batches of 500,000 synthetic
rows. Each batch uses a deterministic seed, 5,003 CVE-shaped identifiers,
251 CWE-shaped identifiers, a unique tail ID and five evidence labels.
The test checks every returned offset and compares the two ID families
against expected membership and ordering. It also checks mixed-case
duplicates and a missing ID sharing a prefix.

| Logical rows verified | Batches | Lookups | Elapsed |
| ---: | ---: | ---: | ---: |
| 100,000,000 | 200 | 5,053,600 | 7.38 s |
| 1,000,000,000 | 2,000 | 50,536,000 | 72.26 s |

These are single observed runs. Rows are generated and discarded in batches.
The numbers describe neither a billion distinct advisories nor a single
billion-row index, persisted database, interactive page or source scan.
The input labels repeat. See [the mixed-evidence workload](security-mixed-evidence.md)
for long trace fixtures and decisions.

```sh
npm run --silent test:security-scale -- --rows 100000000 --batch 500000 --workers 4
npm run --silent test:security-scale -- --rows 1000000000 --batch 500000 --workers 4
```

The command writes one JSON result to stdout and progress to stderr. Exit
codes are 0 for a pass, 1 for verification failure and 2 for invalid options.
Compare `elapsedMs` and `rowsPerSecond` for matching inputs on the same host.
Worker build and verification times are summed across threads and overlap.
Keep `suite`, `version`, row count, batch size, workers and Node version together
with performance results. For routine CI, omit the arguments for a million rows.
