# CPU, memory and slow operations

## Changes

- **Usage → System load** and **Usage → Diagnostics** share one on-demand panel. It shows host and daemon CPU and RAM side by side with sample time, active sessions and three-hour system charts. Failed refreshes label saved data and offer Retry. A pending read cannot repopulate the store after an identity change. See `ui/src/modules/usage/SystemLoad.svelte` and `ui/src/lib/api/usage.svelte.ts` (`loadMetrics`).
- Diagnostics now separates host load from process CPU and RSS. Process points are interval maxima. The latest interval is dated, and a missing measurement stays unavailable. The overview uses a raw, replace-only snapshot to avoid proxying thousands of points.
- **Measured operations** filters the response by module and optionally by the saved p95 threshold before pagination. The result displays the effective period after retention limits. Trace details include span start times. Scheduled suggestions display their independent analysis window. Retry preserves unsaved retention settings. See `OttoUsage.svelte`, `telemetryOperations.ts` and `ottoTelemetryStore.svelte.ts` in the Usage module.
- Corrected the in-app Usage guide, including account scope, measured providers, refreshed readings, exports, and Diagnostics.

## Storage and privacy

Diagnostics uses existing ClickHouse materialized views for operation, resource and spike data. The overview merges aggregate states without `FINAL` (`crates/otto-telemetry-collector/src/schema.rs:6–11,55–62`). Server limits apply before the UI filter, including at most 1,000 operation groups by total duration. Trace details and exclusive-time analysis still use bounded raw spans. The separate three-hour system sample query includes pending in-memory samples (`crates/otto-usage/src/engine.rs:2695–2734`). No schema, collector, span or consent changes were needed. Existing UI ingestion restricts names and components in `crates/otto-telemetry/src/ui_ingest.rs` and validates attributes in `types.rs`. The new controls filter existing rows locally.

## Usage accounting

**Three date lookups now avoid `FINAL`.** Initial backfill, restart recovery and verification of pending dates request only `event_date` from each raw table (`crates/otto-usage/src/engine/rollup.rs:24–28,309,360,421`). A replay shares its date with the original because the date is part of the replacement key. Taking distinct dates therefore gives the same result across merges. No migration or history rewrite is needed.

I tested this in temporary ClickHouse Local 26.7.1.237 databases using the pre-change DDL. All three date sets agreed before and after a same-timestamp correction, a forced merge, a TTL change that removed the prior month, and reapplying the old startup DDL with another insert. `EXPLAIN indexes=1` showed both sources using the date predicate and reading only the date column.

| Date lookup | Previous median / p95 | New median / p95 |
| --- | ---: | ---: |
| All days | 9 / 10 ms | 3 / 3 ms |
| Today and yesterday | 3 / 3 ms | 1 / 2 ms |
| Four requested days, one absent | 6 / 7 ms | 2 / 3 ms |

These are local SQL times with two threads, 30 warm measurements per query, alternating execution order and millisecond precision. The fixture had 100,000 generated events across 28 days and 5,000 sessions, inserted twice, plus three durable and three legacy rows. App startup, HTTP and rendering were excluded.

**Token accounting still uses `FINAL` in some paths.** Cached summaries can avoid ClickHouse. Ordinary uncached totals query `usage_rollup_daily`, but a stale rollup can trigger a synchronous rebuild of changed dates before that read (`engine.rs:2396–2485`, `engine/rollup.rs:231–244,439–443,770–785`). The rebuild reads `usage_accounted`. Work-item attribution, historical forecast averages and sub-day session costs also read that view directly (`engine.rs:2057,2145,2276`). Its durable branch uses `FINAL` to count replayed journal writes once (`crates/otto-usage/src/schema.rs:227–243`). Separate one-time maintenance also uses this view to log row counts and compacts legacy parts with `OPTIMIZE` (`engine.rs:3596–3640`).

I tested an incremental materialized view using `argMaxState(input_tokens, ts)` per durable replacement key in the disposable database. It returned zero of 160 preexisting tokens until backfilled. A later correction at the same settlement time lowered one turn from 120 to 100 tokens. Even after forced merges the view reported 160 instead of 140. An older build's TTL change also left 30 expired tokens in the new view. I excluded that candidate. A safe replacement would need a stable revision order for corrections, coverage of preexisting events, and retention reconciliation across versions.

## Verification

The focused embedded ClickHouse test passed in a fresh temporary data directory. It verifies that restart recovery finds yesterday's two identical legacy events and today's corrected durable event, counts replays once, and keeps historical totals after raw data expires. The post-restart result was five events and 1,300 tokens. Formatting checks passed on both changed Rust files.

```sh
cargo test -p otto-usage --test e2e usage_rollup_daily_dedups_preserves_history_and_enforces_min_ttl -- --exact --nocapture
```

From `ui/`, 59 tests passed in this focused run.

```sh
node --test --test-concurrency=1 unit/usageDiagnostics.test.ts unit/pageStatePreservation.test.ts unit/usageDeepSweep.test.ts unit/usageStoreRaces.test.ts unit/usageReportOwnership.test.ts unit/telemetry.test.ts unit/helpGuide.test.ts unit/helpGuideSearch.test.ts
```

The new regressions reproduced silent sample failures and draft loss on Retry before their fixes. The operation filter and its tests cover a module after the first 50 results, a missing module and p95 exactly at the threshold. Additional checks covered stale window responses, retention limits and identity changes. Both changed Svelte components compiled without warnings. Focused TypeScript checking of the new helper and tests passed. The guide parser accepted the updated chapter. The UI tests used fixtures, without a live collector or physical devices.
