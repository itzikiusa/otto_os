# Mixed evidence in saved reports

This offline benchmark exercises Otto's production review state, summary,
filtering and exact-ID lookup functions with synthetic saved-report objects.
Each worker handles one 10,000-row report at a time. The row count is
cumulative across reports. No single report grows beyond 10,000 rows.

## Reproduce

Run from `ui/` using Node with TypeScript stripping. Choose one command.

```sh
node --experimental-strip-types scripts/security-report-mixed.mjs
node --experimental-strip-types scripts/security-report-mixed.mjs --ten-million
node --experimental-strip-types scripts/security-report-mixed.mjs --hundred-million
node --experimental-strip-types scripts/security-report-mixed.mjs --billion
```

The default checks one report. The 10-million-row case also runs serially.
The two largest cases use up to six workers, limited by CPU availability.
Each worker owns a disjoint range of reports. It keeps counters and timings
and releases references to the previous report when moving to the next.

Standard output contains one JSON result. Progress for parallel runs goes to
standard error. The result includes the suite, version, synthetic flag and
status. Exit codes are 0 for `passed`, 1 for `failed` verification and 2 for
`invalid` options. Both error cases include `ok: false`. To save a result, append `> mixed-1B.json` to the
last command.

## What the test checks

- Every row has a unique fingerprint derived from the global row number.
  One report has 8,000 open rows (`queued`), 1,000 linked to work in progress
  (`pending`) and 1,000 dismissed rows. Exactly 500 dismissed rows carry an
  explicit false-positive label. Those rows count once in the total.
- Ten preset cases cover direct and deeper calls, dependencies, reported
  flows, missing evidence, partial paths, paths crossing a repository boundary
  and a label outside the call and flow categories. Each case specifies
  expected membership independently of Otto's filtering logic.
- Eight overlapping filters must return the expected objects in the expected
  order. Counts can overlap. For example, a reported flow can also cross a
  repository boundary.
- Each report exercises an exact-ID lookup combined with the called filter.
  There are 101 repeated synthetic identifiers per report, with case variants
  on the same row. A repeated identifier must not duplicate a result.
- Paired paths share all steps except their final label. The fixture cycles
  through depths of 2 to 64 steps. Every hundredth report starting at zero,
  plus the last report, also checks free-text matches on the final label.

## Scope

The benchmark measures processing of **supplied** labels. It runs no scanner,
opens no repository and uses no real findings, secrets or network endpoints.
The false-positive count is a review fixture, so these results cannot estimate
scanner accuracy. The test excludes source analysis, data transfer, disk
persistence, browser rendering and simultaneous interactive users. See the
[daemon and browser tests](security-report-scale.md) for stored reports.

## Review status checks in version 2

The current command also checks each row returned by the **In progress**,
**Not relevant** and **False positives** filters, in order. The latter
overlaps the dismissed set. The JSON field `reviewRowsVerified` counts
filter memberships, including that overlap. In the billion-row run, 200
million reviewed occurrences accounted for 250 million memberships.

These runs include the three extra filters in the per-report times. They
use the same data distribution as version 1 below. Every recorded category
count matched across versions at 100 million and one billion rows. The
[JSON results](security-review-benchmark.json) preserve both versions.
Builds and tests also ran on this machine during parts of the measurements.
Compare timings within the same version under similar host load.

| Rows checked | Reports | Workers | Review filter memberships | Elapsed | Report p50 | Report p95 | Peak RSS |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 1 | 1 | 2,500 | 0.037 s | 16.41 ms | 16.41 ms | 97 MiB |
| 10,000,000 | 1,000 | 1 | 2,500,000 | 11.980 s | 10.35 ms | 11.78 ms | 283 MiB |
| 100,000,000 | 10,000 | 6 | 25,000,000 | 21.128 s | 10.69 ms | 12.02 ms | 1,373 MiB |
| 1,000,000,000 | 100,000 | 6 | 250,000,000 | 212.613 s | 10.77 ms | 12.22 ms | 1,445 MiB |

Rows checked is cumulative over the reports column; each report has 10,000
rows. Report p50 and p95 are per report, not per row.

## Original measurements with version 1

The runs used Node 26.10.0 on an Apple M3 Max with 48 GiB of memory and
macOS 27.2.1. Elapsed time includes fixture construction, worker startup,
verification and worker shutdown. The per-report percentiles cover review
state, summary, eight filters, exact-ID lookup and filtering the lookup
results. They exclude fixture generation, assertions and sampled free-text
searches. Peak RSS is the Node process high-water mark across all workers.
Each scale was measured once. These figures describe this host and fixture.

| Rows checked | Reports | Workers | Elapsed | Report p50 | Report p95 | Peak RSS |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 1 | 1 | 0.033 s | 15.00 ms | 15.00 ms | 102 MiB |
| 10,000,000 | 1,000 | 1 | 11.288 s | 9.64 ms | 10.98 ms | 274 MiB |
| 100,000,000 | 10,000 | 6 | 19.922 s | 9.86 ms | 12.82 ms | 1,278 MiB |
| 1,000,000,000 | 100,000 | 6 | 197.058 s | 9.94 ms | 11.18 ms | 1,330 MiB |

The billion-row run averaged about 5.07 million rows per second across the six
workers. It verified 800 million open, 100 million pending and 100 million
dismissed rows. The dismissed rows included 50 million explicitly marked
false positives. It also verified 1,001 sampled free-text searches.

The filters apply to open rows only, so each count is out of the open rows
(80% of the rows checked), not out of every row. Counts overlap.

| Filter on open rows | Of 80 million open (100 million checked) | Of 800 million open (1 billion checked) |
| --- | ---: | ---: |
| Symbol called | 24,000,000 | 240,000,000 |
| Cross-repository trace | 16,000,000 | 160,000,000 |
| No call in build | 8,000,000 | 80,000,000 |
| Dependency only | 16,000,000 | 160,000,000 |
| Needs review | 40,000,000 | 400,000,000 |
| Flow reported | 16,000,000 | 160,000,000 |
| Partial trace | 16,000,000 | 160,000,000 |
| Missing call or flow evidence | 8,000,000 | 80,000,000 |
