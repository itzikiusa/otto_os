import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import {
  clampViewportBox,
  computeAnchoredPlacement,
  measureNaturalPanelSize,
} from '../src/lib/anchorPlace.ts';
import { reindentJson } from '../src/lib/jsonReindent.ts';
import { formatTable } from '../src/lib/components/cm-md-assist.ts';
import { partMs, runMs } from '../src/modules/ci/github/ghaModel.ts';
import { barPct } from '../src/modules/design-hall/create/progress.ts';
import { linePickFrom } from '../src/modules/git/pr-agent-context.ts';
import { treeRows } from '../src/modules/ci/argocd/argoModel.ts';
import { compareContainers } from '../src/modules/containers/containers-util.ts';
import { orderSections, type GuideSection } from '../src/modules/help/guide.ts';
import { switcherOrder } from '../src/modules/threads/threadSwitcher.ts';
import { doneFold, type StepEntry, type StepItem } from '../src/modules/workflows/runs/stepOrder.ts';
import type { ArgoCdNode, ContainerSummary } from '../src/lib/api/types';

describe('Step 0 Carbon Catches: anchorPlace stylesheet unconstraining & zoomed clampViewportBox', () => {
  test('measureNaturalPanelSize unconstrains stylesheet max-height and max-block-size when inline styles start empty', () => {
    const style = { maxHeight: '', maxBlockSize: '' };
    let seenMaxH = '';
    let seenMaxBlock = '';
    // Simulate a panel constrained by a CSS stylesheet rule (e.g. `.pop { max-height: 160px; max-block-size: 160px; }`)
    // where inline `style.maxHeight` and `style.maxBlockSize` are initially '' until overridden with 'none'.
    const panel = {
      style,
      offsetWidth: 280,
      get offsetHeight() {
        return style.maxHeight === 'none' && style.maxBlockSize === 'none' ? 420 : 160;
      },
      get scrollHeight() {
        seenMaxH = style.maxHeight;
        seenMaxBlock = style.maxBlockSize;
        return style.maxHeight === 'none' && style.maxBlockSize === 'none' ? 420 : 160;
      },
    } as unknown as HTMLElement;

    const size = measureNaturalPanelSize(panel);
    assert.equal(seenMaxH, 'none', 'must set inline maxHeight="none" even when prevMaxH was ""');
    assert.equal(seenMaxBlock, 'none', 'must set inline maxBlockSize="none" even when prevMaxBlock was ""');
    assert.deepEqual(size, { width: 280, height: 420 });
    assert.equal(style.maxHeight, '', 'must restore empty inline maxHeight cleanly in finally');
    assert.equal(style.maxBlockSize, '', 'must restore empty inline maxBlockSize cleanly in finally');
  });

  test('measureNaturalPanelSize restores prior inline constraints even when measurement throws', () => {
    const style = { maxHeight: '180px', maxBlockSize: '200px' };
    const panel = {
      style,
      get offsetWidth() {
        throw new Error('layout failure');
      },
      scrollHeight: 0,
      offsetHeight: 0,
    } as unknown as HTMLElement;

    assert.throws(() => measureNaturalPanelSize(panel), /layout failure/);
    assert.equal(style.maxHeight, '180px');
    assert.equal(style.maxBlockSize, '200px');
  });

  test('measureNaturalPanelSize skips redundant writes when constraints are already "none"', () => {
    let writes = 0;
    const backing = { maxHeight: 'none', maxBlockSize: 'none' };
    const style = {
      get maxHeight() { return backing.maxHeight; },
      set maxHeight(v: string) { writes++; backing.maxHeight = v; },
      get maxBlockSize() { return backing.maxBlockSize; },
      set maxBlockSize(v: string) { writes++; backing.maxBlockSize = v; },
    };
    const panel = {
      style,
      offsetWidth: 240,
      offsetHeight: 300,
      scrollHeight: 300,
    } as unknown as HTMLElement;

    assert.deepEqual(measureNaturalPanelSize(panel), { width: 240, height: 300 });
    assert.equal(writes, 0);
  });

  test('clampViewportBox scales viewport and coords consistently under CSS zoom > 1 and < 1', () => {
    for (const zoom of [1.25, 1.5, 2]) {
      const vw = 1200;
      const vh = 750;
      const boxW = 300;
      const boxH = 420;
      const margin = 8;
      // Near bottom-right in physical viewport pixels
      const placed = clampViewportBox(1120, 700, boxW, boxH, { width: vw, height: vh }, margin, zoom);
      const cssVw = vw / zoom;
      const cssVh = vh / zoom;
      const renderedH = Math.min(boxH, placed.maxH);

      assert.equal(placed.maxH, Math.max(40, cssVh - 2 * margin));
      assert.ok(placed.left >= margin, `zoom=${zoom}: left >= margin`);
      assert.ok(placed.top >= margin, `zoom=${zoom}: top >= margin`);
      assert.ok(placed.left + boxW <= cssVw - margin + 1e-6, `zoom=${zoom}: fits horizontally in zoomed CSS space`);
      assert.ok(placed.top + renderedH <= cssVh - margin + 1e-6, `zoom=${zoom}: fits vertically in zoomed CSS space`);
      assert.ok((placed.left + boxW) * zoom <= vw - margin * zoom + 1e-6, `zoom=${zoom}: fits inside physical viewport width`);
      assert.ok((placed.top + renderedH) * zoom <= vh - margin * zoom + 1e-6, `zoom=${zoom}: fits inside physical viewport height`);
    }

    // Zoom < 1 (0.75x): viewport expands in CSS px
    const zoomedOut = clampViewportBox(750, 450, 200, 120, { width: 900, height: 600 }, 8, 0.75);
    assert.equal(zoomedOut.left, 900 / 0.75 - 8 - 200);
    assert.equal(zoomedOut.top, 450 / 0.75);
    assert.equal(zoomedOut.maxH, 600 / 0.75 - 16);

    // Invalid zoom falls back to 1; non-finite x/y still clamp cleanly to margin
    const fallback = clampViewportBox(NaN, Infinity, 180, 100, { width: 800, height: 500 }, 8, 0);
    assert.deepEqual(fallback, { left: 8, top: 8, maxH: 484 });

    // Consistency check with computeAnchoredPlacement on maxH ceiling
    const anchored = computeAnchoredPlacement(
      { top: 40, bottom: 70, left: 40, right: 120 },
      { width: 200, height: 900 },
      { width: 1000, height: 600 },
      { margin: 8, zoom: 1.25 },
    );
    const boxed = clampViewportBox(40, 76, 200, 900, { width: 1000, height: 600 }, 8, 1.25);
    assert.ok(anchored.maxH <= boxed.maxH);
  });
});

describe('Iteration 5 Swarm 2: crash-proofing, NaN guards, and stack-overflow prevention', () => {
  test('reindentJson handles unmatched closing delimiters and bad indent without RangeError', () => {
    assert.doesNotThrow(() => reindentJson('}'));
    assert.doesNotThrow(() => reindentJson('{}}}]]'));
    assert.doesNotThrow(() => reindentJson('{"a":1}', -4));
    assert.doesNotThrow(() => reindentJson('{"a":1}', Number.NaN));
    assert.equal(reindentJson('{"a":1,"b":[]}'), '{\n  "a": 1,\n  "b": []\n}');
  });

  test('ghaModel runMs and partMs never return NaN on malformed timestamps', () => {
    assert.equal(runMs({ run_started_at: 'not-a-date', created_at: 'bad' }, 1_700_000_000_000), 0);
    assert.equal(partMs({ started_at: 'not-a-date', status: 'in_progress' }, 1_700_000_000_000), null);
    assert.equal(runMs({ duration_ms: 4200, created_at: 'bad' }, 1_700_000_000_000), 4200);
  });

  test('barPct never produces NaN or Infinity when step.of is 0 or negative', () => {
    const a = barPct({ kind: 'object', step: { n: 1, of: 0, label: 'Init' }, progress_pct: 20 }, 5);
    const b = barPct({ kind: 'object', step: { n: 1, of: -3, label: 'Init' }, progress_pct: 20 }, 5);
    assert.ok(Number.isFinite(a) && a >= 20 && a <= 99, `expected finite 20..99, got ${a}`);
    assert.ok(Number.isFinite(b) && b >= 20 && b <= 99, `expected finite 20..99, got ${b}`);
  });

  test('formatTable handles empty input and large markdown tables without stack overflow', () => {
    assert.deepEqual(formatTable([]), []);
    const formatted = formatTable(['| a | bb |', '| --- | ---: |', '| 1234 | 5 |']);
    assert.deepEqual(formatted, ['| a    | bb  |', '| ---- | --: |', '| 1234 | 5   |']);
  });

  test('linePickFrom handles 150,000 diff rows without Math.min/max spread stack overflow', () => {
    const rows = Array.from({ length: 150_000 }, (_, i) => ({
      sign: '+',
      oldLine: null,
      newLine: i + 10,
      code: 'x',
    }));
    const pick = linePickFrom('big.ts', rows);
    assert.ok(pick);
    assert.equal(pick.start, 10);
    assert.equal(pick.end, 150_009);
    assert.equal(pick.side, 'new');
  });

  test('doneFold computes counts and span in one pass without stack overflow', () => {
    const mkItem = (id: string, status: 'success' | 'skipped' | 'running', start: number | null, end: number | null): StepItem =>
      ({ id, kind: 'shell', start, end, node: { id, status, phase: status } }) as unknown as StepItem;
    const entries: StepEntry[] = [
      { type: 'step', step: mkItem('a', 'success', 1000, 1500) },
      { type: 'step', step: mkItem('b', 'skipped', null, null) },
      { type: 'step', step: mkItem('c', 'success', 1400, 2600) },
      { type: 'step', step: mkItem('d', 'running', 2600, null) },
    ];
    assert.deepEqual(doneFold(entries), { entries: 3, done: 2, skipped: 1, ms: 1600 });
  });
});

describe('Iteration 5 Swarm 1: cached Collator & O(1) ranking regressions', () => {
  test('argoModel treeRows orders nodes deterministically with O(1) KIND_RANK + cached Collator', () => {
    const mk = (uid: string, kind: string, name: string): ArgoCdNode =>
      ({ uid, kind, name, version: 'v1', parents: [] }) as unknown as ArgoCdNode;
    const rows = treeRows(
      [mk('3', 'ConfigMap', 'zeta'), mk('1', 'Deployment', 'beta'), mk('2', 'Deployment', 'alpha'), mk('4', 'Pod', 'p1')],
      new Set(),
    );
    assert.deepEqual(rows.map((r) => `${r.node.kind}/${r.node.name}`), [
      'Deployment/alpha',
      'Deployment/beta',
      'Pod/p1',
      'ConfigMap/zeta',
    ]);
  });

  test('compareContainers orders by running rank, newest created, then cached Collator name', () => {
    const mk = (name: string, state: string, created: number): ContainerSummary =>
      ({ id: name, name, state, created }) as unknown as ContainerSummary;
    const sorted = [mk('z', 'running', 100), mk('a', 'running', 100), mk('b', 'exited', 200)].sort(compareContainers);
    assert.deepEqual(sorted.map((c) => c.name), ['a', 'z', 'b']);
  });

  test('orderSections & switcherOrder preserve exact ordering via cached Collator', () => {
    const sections: GuideSection[] = [
      { id: 'b', title: 'Zulu', group: 'Work', summary: '', body: '', shortcuts: [] },
      { id: 'a', title: 'Alpha', group: 'Work', summary: '', body: '', shortcuts: [] },
    ];
    assert.deepEqual(orderSections(sections).map((s) => s.title), ['Alpha', 'Zulu']);

    const ordered = switcherOrder(
      [
        { id: 't1', cls: 'rest', lastActive: '2026-01-01T00:00:00Z' },
        { id: 't2', cls: 'rest', lastActive: '2026-01-02T00:00:00Z' },
      ],
      [],
    );
    assert.deepEqual(ordered.map((t) => t.id), ['t2', 't1']);
  });
});
