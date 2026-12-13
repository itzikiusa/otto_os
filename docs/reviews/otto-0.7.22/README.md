# Database Explorer performance review for 0.7.22

**Approve after fixes.** One major and two minor performance issues fixed. No blockers. The review covered table previews, result retention and INSERT drafts.

## Major · Opening a table waited for a network response

In 0.7.21, `ui/src/lib/stores/database/objectOps.svelte.ts:350–377` fetched full table detail to generate a primary-key sort on MySQL and PostgreSQL. A cold preview paid one metadata round trip before creating the tab or even checking for an existing preview. That request can include column, index, foreign-key and DDL work.

The table click now reuses an exact preview or opens one immediately. Select Rows always opens a fresh tab. Both issue a plain, qualified `SELECT *`. The grid can fetch edit metadata after showing rows. Add an explicit unique sort when paging needs stable order.

### Measurements

An isolated daemon served Otto with a mocked MySQL connection, 2,000 tables and a 1,500 ms delay on object detail. The measurement starts at the Select Rows click and ends one animation frame after the editor contains the table name. It excludes the time to open the context menu. These are local samples, with one baseline per browser and three runs after the fix. They measure the UI, not production database throughput.

| Browser | 0.7.21 | 0.7.22 samples | 0.7.22 median |
| --- | ---: | ---: | ---: |
| Chromium | 1,545 ms | 48, 63, 46 ms | 48 ms |
| WebKit | 1,626 ms | 99, 101, 102 ms | 101 ms |

The regression test in `ui/e2e/desktop-db-query-open.spec.ts` holds the metadata response until the editor and rows are visible. It checks the exact SQL and query count without a timing threshold.

## Minor · Opening a new tab skipped the idle grid cleanup

At `ui/src/lib/stores/database.svelte.ts:521`, opening a tab used to bypass the normal switch path. Each inactive result could retain derived search data up to the 48 MiB scan cap plus filter and sort views until another eviction. Opening a tab now uses the same switch handler, which releases derived caches after 30 seconds of inactivity and cancels cleanup on return.

## Minor · Recalculating sizes changed result eviction order

At `ui/src/lib/stores/database/queryRuns.svelte.ts:101–122`, updating byte counts marked every resident tab as recently viewed. The active connection's stale snapshot also counted the first tab again. With six results of 20,000 rows and a 15 MiB budget, tabs two through five were released while the oldest stayed. Resizing now preserves view order and skips the duplicate snapshot. The WebKit test verifies release and reload of the first result.

## INSERT drafts

Generation visits each selected row and column once and quotes column names once per batch. There are no database requests per row. The new action omits only SQL NULL values and retains original column indexes for literal escaping. Multi-row drafts can have a different column list for each row. All-NULL rows use the engine's default-value syntax. Test data includes zero, false, empty text, literal NULL text and integers above JavaScript's safe range.

[Light](light.png) · [Dark](dark.png) · [Phone](phone.png)
