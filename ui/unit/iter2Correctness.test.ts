import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import {
  clearIntlCache,
  formatDate,
  formatDateTime,
  formatNumber,
  formatRelativeTime,
  formatTime,
} from '../src/lib/intlCache.ts';
import {
  safeJsonParse,
  safeJsonParseArray,
  safeJsonParseObject,
  safeJsonParseResult,
} from '../src/lib/safeJson.ts';
import { clampPct, isImeComposing, safeDiv, safeMax, safeMin } from '../src/lib/safeNum.ts';
import {
  branchKey,
  resolve,
  type Corrections,
  type JiraBranch,
  type RepoRef,
} from '../src/modules/product/storyLinks/storyLinkModel.ts';
import { hideColumn, pinFirst, visibleOrder } from '../src/modules/database/grid-format.ts';

describe('stale-async cancellation (monotonic reqId guard)', () => {
  test('earlier slower response never overwrites newer state when reqId advances', async () => {
    let reqId = 0;
    let state = 'initial';
    let loading = false;

    const deferred = <T>() => {
      let resolveFn!: (v: T) => void;
      const promise = new Promise<T>((r) => {
        resolveFn = r;
      });
      return { promise, resolve: resolveFn };
    };

    const first = deferred<string>();
    const second = deferred<string>();

    async function load(fetcher: Promise<string>): Promise<void> {
      const id = ++reqId;
      loading = true;
      try {
        const next = await fetcher;
        if (id !== reqId) return;
        state = next;
      } finally {
        if (id === reqId) loading = false;
      }
    }

    const p1 = load(first.promise);
    const p2 = load(second.promise);

    // Second (newer) request finishes first
    second.resolve('newer-data');
    await p2;
    assert.equal(state, 'newer-data');
    assert.equal(loading, false);

    // First (stale) request settles later — must NOT overwrite state or loading
    first.resolve('stale-data');
    await p1;
    assert.equal(state, 'newer-data');
    assert.equal(loading, false);
  });

  test('double-submit re-entrancy guard blocks concurrent mutations for same key', async () => {
    const inFlight = new Set<string>();
    let calls = 0;

    async function removeItem(id: string): Promise<boolean> {
      if (inFlight.has(id)) return false;
      inFlight.add(id);
      try {
        calls++;
        await Promise.resolve();
        return true;
      } finally {
        inFlight.delete(id);
      }
    }

    const [a, b, c] = await Promise.all([removeItem('x'), removeItem('x'), removeItem('y')]);
    assert.equal(a, true);
    assert.equal(b, false);
    assert.equal(c, true);
    assert.equal(calls, 2);

    // Subsequent call after completion succeeds again
    assert.equal(await removeItem('x'), true);
    assert.equal(calls, 3);
  });
});

describe('IME composition guard (isImeComposing)', () => {
  test('blocks Enter submission while IME composition is active (isComposing or keyCode 229)', () => {
    assert.equal(isImeComposing({ isComposing: true }), true);
    assert.equal(isImeComposing({ isComposing: false, keyCode: 229 }), true);
    assert.equal(isImeComposing({ isComposing: false, keyCode: 13 }), false);
    assert.equal(isImeComposing({ isComposing: false }), false);
  });
});

describe('safe numeric & div-by-zero helpers (safeNum.ts)', () => {
  test('safeMin / safeMax handle empty, NaN, ±Infinity, and huge arrays without stack overflow', () => {
    assert.equal(safeMin([], 7), 7);
    assert.equal(safeMax([], -1), -1);
    assert.equal(safeMin([NaN, Infinity, -Infinity], 0), 0);
    assert.equal(safeMax([NaN, Infinity, -Infinity], 0), 0);
    assert.equal(safeMin([10, NaN, 3, Infinity, 8]), 3);
    assert.equal(safeMax([10, NaN, 3, -Infinity, 8]), 10);

    // 150,000 elements would throw RangeError with Math.max(...arr)
    const huge = Array.from({ length: 150_000 }, (_, i) => i - 50_000);
    assert.equal(safeMin(huge), -50_000);
    assert.equal(safeMax(huge), 99_999);
  });

  test('safeDiv and clampPct guard 0 denominators and NaN/Infinity', () => {
    assert.equal(safeDiv(10, 0), 0);
    assert.equal(safeDiv(10, 0, -1), -1);
    assert.equal(safeDiv(NaN, 5), 0);
    assert.equal(safeDiv(10, Infinity), 0);
    assert.equal(safeDiv(15, 3), 5);

    assert.equal(clampPct(NaN), 0);
    assert.equal(clampPct(Infinity), 0);
    assert.equal(clampPct(-12), 0);
    assert.equal(clampPct(42.5), 42.5);
    assert.equal(clampPct(180), 100);
  });
});

describe('intlCache edge cases (Iter-1 audit hardening)', () => {
  test('formatRelativeTime guards NaN and ±Infinity instead of throwing RangeError', () => {
    clearIntlCache();
    assert.equal(formatRelativeTime(NaN, 'day', undefined, 'en-US'), 'NaN');
    assert.equal(formatRelativeTime(Infinity, 'hour', undefined, 'en-US'), 'Infinity');
    assert.equal(formatRelativeTime(-Infinity, 'minute', undefined, 'en-US'), '-Infinity');
    assert.equal(formatRelativeTime(-1, 'day', { numeric: 'auto' }, 'en-US'), 'yesterday');
  });

  test('date/time/number formatters handle Invalid Date, NaN, and empty string safely', () => {
    assert.equal(formatDateTime(new Date('not-a-date')), 'Invalid Date');
    assert.equal(formatDate(NaN), 'NaN');
    assert.equal(formatTime(''), '');
    assert.equal(formatNumber(NaN, undefined, 'en-US'), 'NaN');
  });
});

describe('safeJsonParseObject & safeJsonParseArray (Iter-1 audit hardening)', () => {
  test('rejects JSON primitives, null, and mismatched container types cleanly', () => {
    const objFallback = { ok: false };
    assert.deepEqual(safeJsonParseObject('null', objFallback), objFallback);
    assert.deepEqual(safeJsonParseObject('42', objFallback), objFallback);
    assert.deepEqual(safeJsonParseObject('true', objFallback), objFallback);
    assert.deepEqual(safeJsonParseObject('"hello"', objFallback), objFallback);
    assert.deepEqual(safeJsonParseObject('[1,2,3]', objFallback), objFallback);
    assert.deepEqual(safeJsonParseObject('{broken', objFallback), objFallback);
    assert.deepEqual(safeJsonParseObject('{"ok":true}', objFallback), { ok: true });

    const arrFallback = ['x'];
    assert.deepEqual(safeJsonParseArray('null', arrFallback), arrFallback);
    assert.deepEqual(safeJsonParseArray('{}', arrFallback), arrFallback);
    assert.deepEqual(safeJsonParseArray('123', arrFallback), arrFallback);
    assert.deepEqual(safeJsonParseArray('["a","b"]', arrFallback), ['a', 'b']);

    // Existing safeJsonParse & safeJsonParseResult semantics remain intact
    assert.equal(safeJsonParse<string | null>('null', 'x'), null);
    assert.equal(safeJsonParseResult('null').ok, true);
  });
});

describe('O(N) Map/Set refactors preserve exact behavior', () => {
  test('storyLinkModel.resolve matches remotes, single & multi-segment names, and corrections', () => {
    const repos: RepoRef[] = [
      { id: '1', workspace_id: 'w', name: 'api', path: '/p/api', remote_url: 'https://github.com/org/api.git' },
      { id: '2', workspace_id: 'w', name: 'web-local', path: '/p/web', remote_url: 'https://github.com/org/web.git' },
    ];
    const branches: JiraBranch[] = [
      { name: 'feat/a', repo: 'api', url: 'https://github.com/org/api/tree/feat/a' },
      { name: 'feat/b', repo: 'org/web', url: 'https://other.host/x' },
      { name: 'feat/c', repo: 'unknown', url: 'https://other.host/y' },
    ];
    const corrections: Corrections = {
      [branchKey(branches[2])]: { repoId: '1', workspaceId: 'w', path: '/p/api', at: 1 },
    };

    const rows = resolve(branches, repos, corrections);
    assert.equal(rows[0].state, 'matched');
    assert.equal(rows[0].repo?.id, '1');
    assert.equal(rows[1].state, 'choose');
    assert.deepEqual(
      rows[1].candidates.map((r) => r.id),
      ['2'],
    );
    assert.equal(rows[2].state, 'picked');
    assert.equal(rows[2].repo?.id, '1');
  });

  test('grid-format pinFirst / visibleOrder / hideColumn keep exact order and guard last column', () => {
    const cols = [{ name: 'a' }, { name: 'b' }, { name: 'c' }, { name: 'd' }];
    assert.deepEqual(visibleOrder([0, 1, 2, 3], cols, ['b']), [0, 2, 3]);
    assert.deepEqual(pinFirst([0, 2, 3], [3, 0, 99]), [3, 0, 2]);
    assert.deepEqual(hideColumn(['a', 'b'], 'c', ['a', 'b', 'c', 'd']), ['a', 'b', 'c']);
    assert.equal(hideColumn(['a', 'b', 'c'], 'd', ['a', 'b', 'c', 'd']), null);
  });
});
