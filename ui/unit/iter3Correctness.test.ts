import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import { clampViewportBox, computeAnchoredPlacement } from '../src/lib/anchorPlace.ts';
import {
  createDimensionGuard,
  createKeyedBatcher,
  createMicrotaskBatcher,
  createRafCoalescer,
} from '../src/lib/rafCoalesce.ts';
import {
  safeJsonParse,
  safeJsonParseArray,
  safeJsonParseObject,
  safeJsonParseResult,
  safeJsonParseWith,
} from '../src/lib/safeJson.ts';
import { isImeComposing } from '../src/lib/safeNum.ts';
import { discoverIdeProjects, parseSavedAdditionalRoots } from '../src/modules/threads/ideProjectModel.ts';
import { openDescendants } from '../src/modules/threads/threadClosePlan.ts';
import { sarifCompleteness } from '../src/modules/ide/security/sarifCompleteness.ts';
import { questionAnswerError, urlToOpen } from '../src/modules/threads/runtime/questions.ts';

describe('floating UI viewport floor & max-height clamping (anchorPlace.ts)', () => {
  test('tall popover taller than viewport never gets negative top and caps maxH inside viewport', () => {
    const placed = computeAnchoredPlacement(
      { top: 520, bottom: 548, left: 100, right: 240 },
      { width: 320, height: 1400 },
      { width: 1024, height: 600 },
      { prefer: 'below', align: 'start', gap: 6, margin: 8 },
    );
    assert.ok(placed.top >= 8, `top must be >= 8, got ${placed.top}`);
    assert.ok(placed.left >= 8, `left must be >= 8, got ${placed.left}`);
    assert.ok(placed.maxH <= 600 - 16, `maxH must fit viewport, got ${placed.maxH}`);
    assert.ok(placed.top + placed.maxH <= 600 - 8, 'popover bottom must stay within viewport');
  });

  test('tiny mobile-keyboard viewport caps maxH to available height without negative top', () => {
    const placed = computeAnchoredPlacement(
      { top: 40, bottom: 64, left: 20, right: 140 },
      { width: 360, height: 500 },
      { width: 375, height: 100 },
      { prefer: 'below', align: 'start', gap: 6, margin: 8 },
    );
    assert.ok(placed.top >= 8);
    assert.ok(placed.left >= 8);
    assert.ok(placed.maxH <= 84, `tiny viewport maxH should be <= 84, got ${placed.maxH}`);
  });

  test('near-right-edge and RTL alignment clamp left cleanly inside viewport', () => {
    const ltr = computeAnchoredPlacement(
      { top: 40, bottom: 68, left: 950, right: 1010 },
      { width: 300, height: 200 },
      { width: 1024, height: 768 },
      { prefer: 'below', align: 'start', rtl: false },
    );
    assert.ok(ltr.left >= 8 && ltr.left + 300 <= 1024 - 8);

    const rtl = computeAnchoredPlacement(
      { top: 40, bottom: 68, left: 12, right: 60 },
      { width: 300, height: 200 },
      { width: 1024, height: 768 },
      { prefer: 'below', align: 'start', rtl: true },
    );
    assert.equal(rtl.left, 8);
  });

  test('clampViewportBox guards negative/NaN/Infinity inputs and oversized boxes', () => {
    const a = clampViewportBox(-50, -200, 320, 900, { width: 800, height: 500 }, 8);
    assert.equal(a.left, 8);
    assert.equal(a.top, 8);
    assert.equal(a.maxH, 484);

    const b = clampViewportBox(NaN, Infinity, 200, 120, { width: 800, height: 500 }, 8);
    assert.equal(b.left, 8);
    assert.equal(b.top, 8);
  });
});

describe('coalesced batching & dimension guards (rafCoalesce.ts)', () => {
  test('createMicrotaskBatcher coalesces bursty pushes into a single ordered microtask flush', async () => {
    const batches: number[][] = [];
    const batcher = createMicrotaskBatcher<number>((items) => batches.push(items));
    batcher.push(1);
    batcher.pushMany([2, 3, 4]);
    batcher.push(5);
    assert.equal(batcher.size, 5);
    assert.equal(batches.length, 0);

    await Promise.resolve();
    assert.equal(batcher.size, 0);
    assert.deepEqual(batches, [[1, 2, 3, 4, 5]]);

    // clear() cancels queued flush
    batcher.push(99);
    batcher.clear();
    await Promise.resolve();
    assert.deepEqual(batches, [[1, 2, 3, 4, 5]]);
  });

  test('createKeyedBatcher collapses overwrites per key (last-write-wins)', async () => {
    const flushes: Array<Array<[string, number]>> = [];
    const batcher = createKeyedBatcher<string, number>((m) => flushes.push([...m.entries()]));
    batcher.set('a', 1);
    batcher.set('b', 10);
    batcher.set('a', 2);
    batcher.set('a', 3);
    assert.equal(batcher.size, 2);

    await Promise.resolve();
    assert.equal(flushes.length, 1);
    assert.deepEqual(flushes[0], [
      ['a', 3],
      ['b', 10],
    ]);
  });

  test('createRafCoalescer collapses bursts, supports flush and cancel', async () => {
    let calls = 0;
    const trigger = createRafCoalescer(() => {
      calls++;
    });
    trigger();
    trigger();
    trigger();
    assert.equal(trigger.pending, true);
    await Promise.resolve();
    assert.equal(calls, 1);
    assert.equal(trigger.pending, false);

    trigger();
    trigger.cancel();
    assert.equal(trigger.pending, false);
    await Promise.resolve();
    assert.equal(calls, 1);

    trigger();
    trigger.flush();
    assert.equal(calls, 2);
    assert.equal(trigger.pending, false);
  });

  test('createDimensionGuard skips redundant redraws when (w, h, dpr) are unchanged', () => {
    const changed = createDimensionGuard();
    assert.equal(changed(400, 200, 2), true);
    assert.equal(changed(400, 200, 2), false);
    assert.equal(changed(400, 200, 1), true);
    assert.equal(changed(401, 200, 1), true);
    assert.equal(changed(401, 200, 1), false);
  });
});

describe('safeJsonParse edge cases (safeJson.ts)', () => {
  test('guards malformed, empty, null, array/object mismatches, and validates custom guards', () => {
    assert.deepEqual(safeJsonParseObject(null, { a: 1 }), { a: 1 });
    assert.deepEqual(safeJsonParseObject('', { a: 1 }), { a: 1 });
    assert.deepEqual(safeJsonParseObject('null', { a: 1 }), { a: 1 });
    assert.deepEqual(safeJsonParseObject('[1,2]', { a: 1 }), { a: 1 });
    assert.deepEqual(safeJsonParseObject('"str"', { a: 1 }), { a: 1 });
    assert.deepEqual(safeJsonParseObject('{"a":2}', { a: 1 }), { a: 2 });

    assert.deepEqual(safeJsonParseArray('{"a":1}', [9]), [9]);
    assert.deepEqual(safeJsonParseArray('null', [9]), [9]);
    assert.deepEqual(safeJsonParseArray('[1,2,3]', []), [1, 2, 3]);

    assert.equal(safeJsonParse<number>('{bad', 42), 42);
    assert.equal(safeJsonParse<boolean>('false', true), false);

    const emptyRes = safeJsonParseResult('');
    assert.equal(emptyRes.ok, false);
    const nullRes = safeJsonParseResult('null');
    assert.equal(nullRes.ok, true);
    if (nullRes.ok) assert.equal(nullRes.value, null);

    const isPort = (v: unknown): v is { port: number } =>
      v !== null && typeof v === 'object' && typeof (v as { port?: unknown }).port === 'number';
    assert.deepEqual(safeJsonParseWith('{"port":"80"}', isPort, { port: 8080 }), { port: 8080 });
    assert.deepEqual(safeJsonParseWith('{"port":7700}', isPort, { port: 8080 }), { port: 7700 });
  });
});

describe('IME composition guard (Iter-2 audit hardening)', () => {
  test('guards isComposing, Safari/WKWebView keyCode 229, and Process key', () => {
    assert.equal(isImeComposing({ isComposing: true }), true);
    assert.equal(isImeComposing({ isComposing: false, keyCode: 229 }), true);
    assert.equal(isImeComposing({ isComposing: false, key: 'Process' }), true);
    assert.equal(isImeComposing({ isComposing: false, keyCode: 13, key: 'Enter' }), false);
  });
});

describe('O(N) refactors & stale-async correctness regressions', () => {
  test('openDescendants traverses multi-level trees, skips closed rows, and resists cycles', () => {
    const rows = [
      { id: 'c1', status: 'closed', meta: { child_of: { id: 'root' } } },
      { id: 'c2', status: 'active', meta: { child_of: { id: 'root' } } },
      { id: 'g1', status: 'active', meta: { child_of: { id: 'c1' } } },
      { id: 'cycle', status: 'active', meta: { child_of: { id: 'g1' } } },
      // cycle back to root must not infinite-loop
      { id: 'root', status: 'active', meta: { child_of: { id: 'cycle' } } },
    ];
    const desc = openDescendants(rows, 'root');
    assert.deepEqual(
      desc.map((r) => r.id),
      ['c2', 'g1', 'cycle'],
    );
  });

  test('discoverIdeProjects & parseSavedAdditionalRoots deduplicate canonical paths and merge folders', () => {
    assert.deepEqual(parseSavedAdditionalRoots('["/a/b/","/a/b","~","/c"]'), ['/a/b', '/c']);
    const projects = discoverIdeProjects({
      namedProjects: [
        { id: 'p1', name: 'App', primaryRoot: '/work/app', folders: ['/work/app', '/work/lib/'], pinned: false },
        { id: 'p2', name: 'App Dup', primaryRoot: '/work/app/', folders: ['/work/app/', '/work/shared'], pinned: true },
      ],
    });
    assert.equal(projects.length, 1);
    assert.equal(projects[0].pinned, true);
    assert.deepEqual(projects[0].folders, ['/work/app', '/work/lib', '/work/shared']);
  });

  test('sarifCompleteness deduplicates error notifications in first-seen order', () => {
    const res = sarifCompleteness({
      runs: [
        {
          results: [],
          invocations: [
            {
              executionSuccessful: false,
              toolExecutionNotifications: [
                { level: 'error', message: { text: 'timeout' } },
                { level: 'error', message: { text: 'oom' } },
                { level: 'error', message: { text: 'timeout' } },
              ],
            },
          ],
        },
      ],
    });
    assert.equal(res.incomplete, true);
    assert.deepEqual(res.reasons, ['timeout', 'oom']);
  });

  test('questionAnswerError & urlToOpen validate Map-indexed answers accurately', () => {
    const questions = [
      {
        id: 'q1',
        header: 'Docs',
        prompt: 'Open docs?',
        kind: 'single' as const,
        required: true,
        allow_empty: false,
        allow_free_text: false,
        open_url: 'https://example.com',
        options: [
          { value: 'open', label: 'Open' },
          { value: 'skip', label: 'Skip' },
        ],
      },
    ];
    assert.equal(questionAnswerError(questions, [{ question_id: 'q1', type: 'single', value: 'open' }]), null);
    assert.equal(
      questionAnswerError(questions, [{ question_id: 'q1', type: 'single', value: 'invalid' }]),
      'Choose an offered answer.',
    );
    assert.equal(urlToOpen(questions, [{ question_id: 'q1', type: 'single', value: 'open' }]), 'https://example.com');
    assert.equal(urlToOpen(questions, [{ question_id: 'q1', type: 'single', value: 'skip' }]), null);
  });
});
