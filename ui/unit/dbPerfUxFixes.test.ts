import assert from 'node:assert/strict';
import { test } from 'node:test';
import { buildAllHistoryPath } from '../src/modules/database/history-all.ts';
import { buildCloseConnPrompt } from '../src/modules/database/conn-close-prompt.ts';
import { closedTabCount, discardConfirmPrompt, moveTab, popClosedTab, pushClosedTabs } from '../src/modules/database/queryTabClose.ts';
import { reconcileReviewDrafts } from '../src/modules/database/review-reconcile.ts';
import { partitionSelectedForDelete } from '../src/modules/database/delete-guard-pure.ts';
import {
  colCellAt,
  estimateGridCacheBytes,
  filterRowsChunked,
  scanFor,
  scanProgress,
  scanRowAt,
} from '../src/modules/database/grid-view-cache.ts';
import { decimateSeriesMinMax } from '../src/modules/database/chart-sample.ts';
import { buildDiagramSvg, measureExportCardWidth } from '../src/modules/database/diagram-export.ts';

test('buildAllHistoryPath encodes cursor, scope, search, and limit cleanly', () => {
  assert.equal(buildAllHistoryPath({ connectionIds: [], limit: 50 }), '/db/history?limit=50');
  assert.equal(
    buildAllHistoryPath({
      connectionIds: ['c1', 'c2'],
      connId: 'c1',
      search: 'SELECT 1',
      cursor: { before_created_at: '2026-01-01T00:00:00Z', before_id: '42' },
      limit: 200,
    }),
    '/db/history?connection_id=c1&search=SELECT+1&before_created_at=2026-01-01T00%3A00%3A00Z&before_id=42&limit=200',
  );
  assert.equal(
    buildAllHistoryPath({ connectionIds: ['c1', 'c2'], limit: 50 }),
    '/db/history?connection_ids=c1%2Cc2&limit=50',
  );
});

test('buildCloseConnPrompt returns null for clean tabs and lists dirty parked/live tabs', () => {
  assert.equal(buildCloseConnPrompt('prod-db', [{ name: 'Q1', edits: 0, dirtySaved: false }]), null);
  const prompt = buildCloseConnPrompt('prod-db', [
    { name: 'Users', edits: 2, dirtySaved: false },
    { name: 'Orders', edits: 0, dirtySaved: true },
  ]);
  assert.ok(prompt);
  assert.match(prompt.title, /prod-db/);
  assert.match(prompt.body, /Users \(2 edits\)/);
  assert.match(prompt.body, /Orders/);
});

test('closing a connection or tab with a query still running asks first (C-088)', () => {
  const p = buildCloseConnPrompt('prod-db', [{ name: 'Q1', edits: 0, dirtySaved: false, running: true }]);
  assert.ok(p, 'a running query alone is reason to ask');
  assert.match(p.body, /still running — closing stops it/);
  assert.equal(p.confirmLabel, 'Close & stop');
  const both = buildCloseConnPrompt('prod-db', [
    { name: 'Users', edits: 1, dirtySaved: false, running: true },
    { name: 'Q2', edits: 0, dirtySaved: false, running: true },
  ]);
  assert.match(both!.body, /Users \(1 edit\).*2 queries are still running/);
  assert.equal(discardConfirmPrompt(0, [], 0), null);
  assert.match(discardConfirmPrompt(0, [], 1)!.title, /Stop the running query/);
  assert.match(discardConfirmPrompt(2, [], 1)!.body, /will be lost\. A query is still running/);
});

test('reconcileReviewDrafts keeps drafts whose generated statements were modified or removed', () => {
  const orig = [
    "UPDATE users SET name = 'Alice' WHERE id = 1;",
    "UPDATE users SET name = 'Bob' WHERE id = 2;",
    "UPDATE users SET name = 'Cara' WHERE id = 3;",
  ].join('\n');
  const full = reconcileReviewDrafts('postgres', orig, [0, 1, 2], orig);
  assert.equal(full.appliedRows, null);
  assert.equal(full.keptRows, 0);

  const partial = reconcileReviewDrafts(
    'postgres',
    orig,
    [0, 1, 2],
    "UPDATE users SET name = 'Alice' WHERE id = 1;\nUPDATE users SET name = 'EDITED' WHERE id = 2;",
  );
  assert.deepEqual([...(partial.appliedRows ?? [])], [0]);
  assert.equal(partial.keptRows, 2);
});

test('partitionSelectedForDelete separates visible vs hidden selected indices', () => {
  const sel = new Set([0, 2, 4, 99]);
  const vis = new Set([0, 4]);
  const p = partitionSelectedForDelete(sel, 10, vis);
  assert.deepEqual(p.all, [0, 2, 4]);
  assert.deepEqual(p.visible, [0, 4]);
  assert.equal(p.hiddenCount, 1);
});

test('grid-view-cache enforces byte cap and falls back cleanly on uncached tail', async () => {
  const rows = Array.from({ length: 50 }, (_, i) => [`row-${i}-${'x'.repeat(80)}`]);
  scanFor(rows, (v) => String(v), 600);
  assert.ok(scanProgress(rows) > 0 && scanProgress(rows) < 50);
  assert.ok(estimateGridCacheBytes(rows) <= 800);
  assert.ok(scanRowAt(rows, 49, (v) => String(v), 600).includes('row-49'));
  assert.ok(colCellAt(rows, 0, 49, (v) => String(v), 600)?.includes('row-49'));

  // Interruptible chunked filter cancels cleanly before completion.
  let cancelledDone = false;
  let scheduled: (() => void) | null = null;
  const cancel = filterRowsChunked(
    rows,
    (r) => String(r[0]).includes('row-49'),
    () => {
      cancelledDone = true;
    },
    {
      sliceMs: -1,
      schedule: (fn) => {
        scheduled = fn;
        return () => {
          scheduled = null;
        };
      },
    },
  );
  cancel();
  assert.equal(scheduled, null);
  assert.equal(cancelledDone, false);

  const matched = await new Promise<number[]>((resolve) => {
    filterRowsChunked(
      rows,
      (r) => String(r[0]).includes('row-49'),
      (view) => resolve(view.map((v) => v.idx)),
      { sliceMs: 50 },
    );
  });
  assert.deepEqual(matched, [49]);
});

test('decimateSeriesMinMax aligns labels, indices, and multi-series lengths', () => {
  const labels = Array.from({ length: 2000 }, (_, i) => `t-${i}`);
  const s1 = Array.from({ length: 2000 }, (_, i) => (i === 777 ? 999 : i % 10));
  const s2 = Array.from({ length: 2000 }, (_, i) => (i === 1555 ? -400 : 5));
  const out = decimateSeriesMinMax(labels, [{ name: 'a', values: s1 }, { name: 'b', values: s2 }], 100);
  assert.equal(out.aggregated, 2000);
  assert.equal(out.labels.length, out.series[0].values.length);
  assert.equal(out.labels.length, out.series[1].values.length);
  assert.equal(out.labels.length, out.indices.length);
  const peakIdx = out.series[0].values.indexOf(999);
  assert.equal(out.labels[peakIdx], 't-777');
  assert.equal(out.series[1].values[out.series[1].values.indexOf(-400)], -400);
});

test('diagram SVG export uses >= 11px text and widens cards for long columns', () => {
  const table = {
    id: 't1',
    schema: 'public',
    name: 'very_long_table_name_for_export',
    kind: 'table' as const,
    columns: [
      {
        name: 'extremely_long_foreign_key_column_name',
        data_type: 'timestamp with time zone',
        nullable: false,
        primary_key: false,
        foreign_key: true,
      },
    ],
  };
  const w = measureExportCardWidth(table, 234);
  assert.ok(w > 234);
  const svg = buildDiagramSvg({
    tables: [table],
    positions: new Map([['t1', { x: 20, y: 20 }]]),
    edges: [],
    minCardW: 234,
    headerH: 30,
    rowH: 21,
    bodyPad: 5,
    contentW: 400,
    contentH: 300,
    colors: { bg: 'white', surface: 'white', surface2: 'gray', border: 'gray', text: 'black', dim: 'gray', accent: 'blue' },
  });
  assert.ok(!svg.includes('font-size="10"'));
  assert.ok(svg.includes(`rect width="${w}"`));
});

test('the reopen-closed-tab stack is per connection and capped at ten (C-127)', () => {
  const tab = (name: string) => ({ name, statement: `SELECT '${name}'`, vars: {}, timeout_ms: null, mask: false, viewMode: null, agent: null, uid: name });
  pushClosedTabs('dev-c127', [tab('cleanup')]);
  assert.equal(closedTabCount('prod-c127'), 0);
  assert.equal(popClosedTab('prod-c127'), null, 'a tab closed on dev never reopens on prod');
  assert.equal(popClosedTab('dev-c127')?.name, 'cleanup');
  assert.equal(popClosedTab('dev-c127'), null);
  pushClosedTabs('dev-c127', Array.from({ length: 12 }, (_, i) => tab(`t${i}`)));
  assert.equal(closedTabCount('dev-c127'), 10);
  assert.equal(popClosedTab('dev-c127')?.name, 't11', 'most recent first');
});

test('moving a query tab reorders the strip, keeps the active tab and pinned tabs in front (C-146)', () => {
  const tab = (name: string, pinned = false) => ({ name, pinned }) as never;
  const switched: number[] = [];
  const db = { tabs: [tab('P', true), tab('a'), tab('b'), tab('c')], activeTab: 1, switchTab: (i: number) => switched.push(i) };
  moveTab(db, 3, 1);
  assert.deepEqual(db.tabs.map((t: { name: string }) => t.name), ['P', 'c', 'a', 'b']);
  assert.equal(db.activeTab, 2, 'tab "a" is still the active one');
  assert.deepEqual(switched, [2], 'switchTab persists the new order');
  moveTab(db, 1, 0);
  assert.deepEqual(db.tabs.map((t: { name: string }) => t.name), ['P', 'c', 'a', 'b'], 'an unpinned tab cannot pass a pinned one');
  moveTab(db, 3, 4);
  assert.equal(switched.length, 2, 'out of range: no move');
});
