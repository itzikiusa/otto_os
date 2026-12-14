// I13/I15: the committed scale records and the tables that quote them.
// Offline: reads docs/testing JSON + markdown only; runs no workload.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const docs = new URL('../../docs/testing/', import.meta.url);
const json = (name: string) => JSON.parse(readFileSync(new URL(name, docs), 'utf8'));
const md = (name: string) => readFileSync(new URL(name, docs), 'utf8');
const bench = json('security-review-benchmark.json');
const verified = json('security-review-verification-2026-12-14.json');
const REPORT_CAP = 10_000; // MAX_FINDINGS per saved report

type Run = Record<string, any>;
const sum = (o: Record<string, number>) => Object.values(o).reduce((a, b) => a + b, 0);

/** The markdown table whose header row starts with `header`, as rows of cells. */
function table(doc: string, header: string): string[][] {
  const lines = doc.split('\n');
  const at = lines.findIndex((l) => l.startsWith('| ' + header));
  assert.ok(at >= 0, 'table not found: ' + header);
  const rows: string[][] = [];
  for (const line of lines.slice(at)) {
    if (!line.startsWith('|')) break;
    rows.push(line.split('|').slice(1, -1).map((c) => c.trim()));
  }
  return rows.filter((r) => !/^-+:?$|^:?-+:?$/.test(r[0]));
}
const num = (cell: string) => Number(cell.replace(/,/g, '').replace(/\s*(ms|s|MiB)$/, ''));

test('every committed run is synthetic, passed, versioned and named', () => {
  const runs: Run[] = [...bench.runs, ...bench.storage, ...verified.batchIndex];
  assert.equal(verified.synthetic, true);
  for (const run of runs) {
    assert.equal(run.synthetic, true, run.suite);
    assert.equal(run.status, 'passed', run.suite);
    assert.equal(typeof run.version, 'number', run.suite);
    assert.match(run.suite, /^saved-report-(index|mixed|storage)$/);
  }
});

test('cumulative in-memory lookups are batches, not one report; categories partition every row', () => {
  for (const run of [...bench.runs, ...verified.batchIndex].filter((r: Run) => r.suite === 'saved-report-index')) {
    assert.equal(run.verified, run.rows);
    assert.equal(run.batches * run.batch, run.rows, 'rows are a sum of independent batches');
    assert.equal(sum(run.counts), run.rows, 'evidence categories are exclusive');
    assert.equal(run.reports, undefined, 'never reported as saved reports');
  }
});

test('mixed runs: totals are reports × 10,000; review states partition; filters and memberships may overlap', () => {
  for (const run of bench.runs.filter((r: Run) => r.suite === 'saved-report-mixed')) {
    assert.equal(run.size, REPORT_CAP, 'one report never exceeds the cap');
    assert.equal(run.reports * run.size, run.total, 'total is cumulative across reports');
    assert.equal(run.queued + run.pending + run.dismissed, run.total, 'open/pending/dismissed partition the rows');
    assert.ok(run.falsePositives <= run.dismissed, 'false positives are a subset of dismissed');
    assert.ok(sum(run.overlappingFilters) > run.queued, 'filter counts overlap, so they are not a partition');
    for (const n of Object.values(run.overlappingFilters) as number[]) assert.ok(n <= run.queued, 'each filter is out of the open rows');
    if (run.version >= 2) assert.equal(run.reviewRowsVerified, run.pending + run.dismissed + run.falsePositives, 'memberships count the false-positive overlap');
  }
});

test('stored runs: total = reports × 10,000; browser cases stay within one report', () => {
  for (const run of [...bench.storage, verified.storedReports]) {
    assert.equal(run.total, run.reports * REPORT_CAP);
    assert.ok(run.beforeMiB >= run.afterMiB, 'disk free can only shrink while storing');
  }
  for (const run of bench.storage) for (const c of run.browserCases) assert.ok(c.size <= REPORT_CAP);
  for (const engine of Object.values(verified.reviewBrowserRuns) as Run[][]) for (const c of engine) assert.ok(c.size <= REPORT_CAP);
});

test('security-mixed-evidence.md tables quote the JSON with their denominators', () => {
  const doc = md('security-mixed-evidence.md');
  const mixed = (v: number) => bench.runs.filter((r: Run) => r.suite === 'saved-report-mixed' && r.version === v);
  const v2 = table(doc, 'Rows checked | Reports | Workers | Review filter memberships');
  assert.deepEqual(v2[0], ['Rows checked', 'Reports', 'Workers', 'Review filter memberships', 'Elapsed', 'Report p50', 'Report p95', 'Peak RSS']);
  assert.equal(v2.length - 1, mixed(2).length);
  for (const [i, run] of mixed(2).entries()) {
    const [rows, reports, workers, members, elapsed, p50, p95, rss] = v2[i + 1].map(num);
    assert.deepEqual([rows, reports, workers, members, elapsed, p50, p95, rss],
      [run.total, run.reports, run.workers, run.reviewRowsVerified, run.elapsedMs / 1000, run.perReportP50ms, run.perReportP95ms, run.peakRssMiB]);
  }
  const v1 = table(doc, 'Rows checked | Reports | Workers | Elapsed');
  for (const run of mixed(1)) {
    const row = v1.find((r) => num(r[0]) === run.total);
    assert.ok(row, 'v1 row for ' + run.total);
    assert.deepEqual(row.slice(1).map(num), [run.reports, run.workers, Math.round(run.elapsedMs) / 1000, run.perReportP50ms, run.perReportP95ms, run.peakRssMiB]);
  }
  const filters = table(doc, 'Filter on open rows');
  assert.match(filters[0][1], /^Of 80 million open \(100 million checked\)$/);
  assert.match(filters[0][2], /^Of 800 million open \(1 billion checked\)$/);
  const keys: Record<string, string> = { 'Symbol called': 'called', 'Cross-repository trace': 'cross_repo', 'No call in build': 'no_call_found', 'Dependency only': 'dependency_only', 'Needs review': 'needs_review', 'Flow reported': 'flow_reported', 'Partial trace': 'partial', 'Missing call or flow evidence': 'unassessed' };
  const [hundred, billion] = mixed(1);
  assert.equal(hundred.queued, 80_000_000);
  assert.equal(billion.queued, 800_000_000);
  for (const row of filters.slice(1)) {
    assert.equal(num(row[1]), hundred.overlappingFilters[keys[row[0]]], row[0]);
    assert.equal(num(row[2]), billion.overlappingFilters[keys[row[0]]], row[0]);
  }
  assert.match(doc, /cumulative across reports\. No single report grows beyond 10,000 rows/);
});

test('security-report-scale.md tables quote the JSON and say what is cumulative', () => {
  const doc = md('security-report-scale.md');
  const lookups = table(doc, 'Logical rows verified | Batches | Lookups | Elapsed');
  const idx = bench.runs.filter((r: Run) => r.suite === 'saved-report-index');
  assert.equal(lookups.length - 1, idx.length);
  for (const [i, run] of idx.entries()) {
    assert.deepEqual(lookups[i + 1].map(num), [run.rows, run.batches, run.lookups, Math.round(run.elapsedMs / 10) / 100]);
  }
  const ci = table(doc, 'Per-project read | Create and import');
  for (const [i, run] of bench.storage.entries()) {
    assert.deepEqual(ci[i + 1].slice(1).map(num), [run.storeMs / 1000, run.verifyMs / 1000, run.ciMs]);
  }
  const s = verified.storedReports;
  assert.ok(doc.includes(`1,000 projects × 10,000 records. Four concurrent imports at a time, ${(s.storeMs / 1000).toFixed(3)} s to store, ${(s.verifyMs / 1000).toFixed(3)} s to read all project counts back, ${s.ciMs} ms`));
  const [c, w] = [verified.reviewBrowserRuns.chromium.at(-1), verified.reviewBrowserRuns.webkit.at(-1)];
  assert.equal(c.size, REPORT_CAP);
  assert.ok(doc.includes(`${c.openMs} ms to open, ${c.filterMs} ms to filter, ${c.reviewMs} ms to review in one batch`));
  assert.ok(doc.includes(`${w.openMs} ms to open, ${w.filterMs} ms to filter, ${w.reviewMs} ms to review in one batch`));
  const [h, b] = verified.batchIndex;
  assert.ok(doc.includes(`100 million verified in ${(h.elapsedMs / 1000).toFixed(2)} s and one billion verified in ${(b.elapsedMs / 1000).toFixed(2)} s`));
  assert.match(doc, /No rows persisted by this benchmark/);
  assert.match(doc, /neither a billion distinct advisories nor a single\s+billion-row index/);
  assert.match(doc, /single-report limit remains 10,000 saved occurrences/);
});
