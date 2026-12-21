// Deterministic changed-file focus resolution (OT-03.28):
// covers both row orders, repository/cwd normalization, nested checkouts,
// exact-over-suffix preference, and ambiguous suffix disambiguation.
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { focusRow, focusSettled, liveCandidates, planFocusAction, resolveFocusRow } from '../src/modules/threads/changesFocus.ts';

interface Row {
  path: string;
  id: string;
}

const r = (path: string, id = path): Row => ({ path, id });

describe('resolveFocusRow: exact-over-suffix regardless of row order', () => {
  const orderSuffixFirst = [r('packages/web/src/index.ts'), r('src/index.ts')];
  const orderExactFirst = [r('src/index.ts'), r('packages/web/src/index.ts')];

  it('prefers the exact path in both row orders with repo and cwd', () => {
    const ctx = { repoPath: '/Users/dev/repo', cwd: '/Users/dev/repo' };
    for (const rows of [orderSuffixFirst, orderExactFirst]) {
      const res = resolveFocusRow(rows, 'src/index.ts', ctx);
      assert.equal(res.kind, 'exact');
      assert.equal(res.row.path, 'src/index.ts');
      assert.equal(res.resolvedPath, 'src/index.ts');
      assert.equal(focusRow(rows, 'src/index.ts', ctx)?.path, 'src/index.ts');
    }
  });

  it('prefers the exact path in both row orders even without repo/cwd context', () => {
    for (const rows of [orderSuffixFirst, orderExactFirst]) {
      const res = resolveFocusRow(rows, 'src/index.ts');
      assert.equal(res.kind, 'exact');
      assert.equal(res.row.path, 'src/index.ts');
    }
  });

  it('normalizes ./, duplicate slashes, .. segments, and backslashes before exact matching', () => {
    const ctx = { repoPath: '/Users/dev/repo/', cwd: '/Users/dev/repo/' };
    for (const want of ['./src/index.ts', 'src//sub/../index.ts', 'src\\index.ts', '  src/index.ts  ']) {
      const res = resolveFocusRow(orderSuffixFirst, want, ctx);
      assert.equal(res.kind, 'exact', `expected exact match for ${JSON.stringify(want)}`);
      assert.equal(res.row.path, 'src/index.ts');
    }
  });
});

describe('resolveFocusRow: repository and working directory scoping', () => {
  it('resolves relative paths from a subfolder cwd before root-level exact matches in both row orders', () => {
    const ctx = { repoPath: '/Users/dev/repo', cwd: '/Users/dev/repo/ui' };
    const orders = [
      [r('src/a.ts'), r('ui/src/a.ts')],
      [r('ui/src/a.ts'), r('src/a.ts')],
    ];
    for (const rows of orders) {
      const res = resolveFocusRow(rows, 'src/a.ts', ctx);
      assert.equal(res.kind, 'exact');
      assert.equal(res.row.path, 'ui/src/a.ts');
    }
  });

  it('accepts a repo-relative path when cwd is a subfolder', () => {
    const ctx = { repoPath: '/Users/dev/repo', cwd: '/Users/dev/repo/ui' };
    const orders = [
      [r('other/ui/src/a.ts'), r('ui/src/a.ts')],
      [r('ui/src/a.ts'), r('other/ui/src/a.ts')],
    ];
    for (const rows of orders) {
      const res = resolveFocusRow(rows, 'ui/src/a.ts', ctx);
      assert.equal(res.kind, 'exact');
      assert.equal(res.row.path, 'ui/src/a.ts');
    }
  });

  it('resolves ../ traversal within repo and rejects traversal outside repo', () => {
    const ctx = { repoPath: '/Users/dev/repo', cwd: '/Users/dev/repo/ui' };
    const rows = [r('packages/shared/a.ts'), r('shared/a.ts')];

    const inside = resolveFocusRow(rows, '../shared/a.ts', ctx);
    assert.equal(inside.kind, 'exact');
    assert.equal(inside.row.path, 'shared/a.ts');

    const outside = resolveFocusRow(rows, '../../other/shared/a.ts', ctx);
    assert.equal(outside.kind, 'none');
  });

  it('aligns macOS /private/var and /var (and /private/tmp and /tmp) paths', () => {
    const rows = [r('other/ui/src/a.ts'), r('ui/src/a.ts')];
    const res = resolveFocusRow(rows, '/var/folders/ab/repo/ui/src/a.ts', {
      repoPath: '/private/var/folders/ab/repo',
      cwd: '/var/folders/ab/repo/ui',
    });
    assert.equal(res.kind, 'exact');
    assert.equal(res.row.path, 'ui/src/a.ts');

    const tmpRes = resolveFocusRow(rows, 'src/a.ts', {
      repoPath: '/private/tmp/repo',
      cwd: '/tmp/repo/ui',
    });
    assert.equal(tmpRes.kind, 'exact');
    assert.equal(tmpRes.row.path, 'ui/src/a.ts');
  });

  it('does not confuse sibling repo paths sharing a string prefix', () => {
    const rows = [r('src/a.ts')];
    const res = resolveFocusRow(rows, '/Users/dev/app-v2/src/a.ts', {
      repoPath: '/Users/dev/app',
      cwd: '/Users/dev/app',
    });
    assert.equal(res.kind, 'none');
  });
});

describe('resolveFocusRow: nested checkouts', () => {
  it('resolves absolute paths inside a nested checkout and rejects outer-repo paths', () => {
    const ctx = { repoPath: '/Users/dev/outer/nested', cwd: '/Users/dev/outer/nested' };
    const orders = [
      [r('ui/src/a.ts'), r('src/a.ts')],
      [r('src/a.ts'), r('ui/src/a.ts')],
    ];
    for (const rows of orders) {
      const inner = resolveFocusRow(rows, '/Users/dev/outer/nested/src/a.ts', ctx);
      assert.equal(inner.kind, 'exact');
      assert.equal(inner.row.path, 'src/a.ts');

      // Outer repo's file must NOT suffix-match the nested checkout's src/a.ts.
      const outer = resolveFocusRow(rows, '/Users/dev/outer/src/a.ts', ctx);
      assert.equal(outer.kind, 'none');
    }
  });

  it('resolves paths relative to a parent cwd into a nested checkout and rejects siblings', () => {
    const ctx = { repoPath: '/Users/dev/outer/nested', cwd: '/Users/dev/outer' };
    const orders = [
      [r('ui/src/a.ts'), r('src/a.ts')],
      [r('src/a.ts'), r('ui/src/a.ts')],
    ];
    for (const rows of orders) {
      const inside = resolveFocusRow(rows, 'nested/src/a.ts', ctx);
      assert.equal(inside.kind, 'exact');
      assert.equal(inside.row.path, 'src/a.ts');

      const sibling = resolveFocusRow(rows, 'other-nested/src/a.ts', ctx);
      assert.equal(sibling.kind, 'none');

      const outerOnly = resolveFocusRow(rows, 'src/a.ts', ctx);
      assert.equal(outerOnly.kind, 'none');
    }
  });

  it('never strips a nested checkout prefix to match a shallower file in the outer repo', () => {
    const ctx = { repoPath: '/Users/dev/outer', cwd: '/Users/dev/outer' };
    const rows = [r('src/a.ts')];

    // Nested repo file is not in outer repo's working-tree rows.
    assert.equal(resolveFocusRow(rows, '/Users/dev/outer/nested/src/a.ts', ctx).kind, 'none');
    assert.equal(resolveFocusRow(rows, 'nested/src/a.ts', ctx).kind, 'none');
  });

  it('handles symlink-disjoint cwd and repoPath without matching unrelated paths', () => {
    const ctx = { repoPath: '/Volumes/Work/real-repo', cwd: '/Users/dev/link-repo/ui' };
    const rows = [r('ui/src/a.ts'), r('README.md')];

    const linked = resolveFocusRow(rows, '/Users/dev/link-repo/ui/src/a.ts', ctx);
    assert.equal(linked.kind, 'suffix');
    assert.equal(linked.row.path, 'ui/src/a.ts');

    const unrelated = resolveFocusRow(rows, '/Users/dev/other/src/a.ts', ctx);
    assert.equal(unrelated.kind, 'none');
  });
});

describe('resolveFocusRow: suffix fallback and ambiguous suffix disambiguation', () => {
  it('returns an explicit ambiguous result for two suffix-only hits in both row orders', () => {
    const ctx = { repoPath: '/Users/dev/repo', cwd: '/Users/dev/repo' };
    const orderAB = [r('packages/a/src/a.ts'), r('packages/b/src/a.ts'), r('README.md')];
    const orderBA = [r('README.md'), r('packages/b/src/a.ts'), r('packages/a/src/a.ts')];

    for (const rows of [orderAB, orderBA]) {
      const res = resolveFocusRow(rows, 'src/a.ts', ctx);
      assert.equal(res.kind, 'ambiguous');
      assert.equal(res.want, 'src/a.ts');
      assert.deepEqual(
        res.candidates.map((c) => c.path),
        ['packages/a/src/a.ts', 'packages/b/src/a.ts'],
      );
      // Convenience focusRow never silently picks the first row when ambiguous.
      assert.equal(focusRow(rows, 'src/a.ts', ctx), null);
    }
  });

  it('uses suffix fallback only when a single unique suffix hit exists', () => {
    const ctx = { repoPath: '/Users/dev/repo', cwd: '/Users/dev/repo' };
    const rows = [r('packages/a/src/a.ts'), r('packages/b/src/b.ts')];
    const res = resolveFocusRow(rows, 'src/a.ts', ctx);
    assert.equal(res.kind, 'suffix');
    assert.equal(res.row.path, 'packages/a/src/a.ts');
  });

  it('scopes suffix matches to the thread cwd before falling back repo-wide', () => {
    const ctx = { repoPath: '/Users/dev/repo', cwd: '/Users/dev/repo/ui' };
    const singleInCwd = [r('api/src/a.ts'), r('ui/pkg/src/a.ts')];
    const res1 = resolveFocusRow(singleInCwd, 'src/a.ts', ctx);
    assert.equal(res1.kind, 'suffix');
    assert.equal(res1.row.path, 'ui/pkg/src/a.ts');

    const twoInCwd = [r('api/src/a.ts'), r('ui/pkg2/src/a.ts'), r('ui/pkg1/src/a.ts')];
    const res2 = resolveFocusRow(twoInCwd, 'src/a.ts', ctx);
    assert.equal(res2.kind, 'ambiguous');
    assert.deepEqual(
      res2.candidates.map((c) => c.path),
      ['ui/pkg1/src/a.ts', 'ui/pkg2/src/a.ts'],
    );
  });

  it('treats an absolute path matching two rows as ambiguous when repoPath is unknown, and exact when known', () => {
    const orders = [
      [r('src/a.ts'), r('ui/src/a.ts')],
      [r('ui/src/a.ts'), r('src/a.ts')],
    ];
    for (const rows of orders) {
      const unknown = resolveFocusRow(rows, '/repo/ui/src/a.ts');
      assert.equal(unknown.kind, 'ambiguous');
      assert.deepEqual(
        unknown.candidates.map((c) => c.path),
        ['src/a.ts', 'ui/src/a.ts'],
      );

      const outerRepo = resolveFocusRow(rows, '/repo/ui/src/a.ts', { repoPath: '/repo' });
      assert.equal(outerRepo.kind, 'exact');
      assert.equal(outerRepo.row.path, 'ui/src/a.ts');

      const nestedRepo = resolveFocusRow(rows, '/repo/ui/src/a.ts', { repoPath: '/repo/ui' });
      assert.equal(nestedRepo.kind, 'exact');
      assert.equal(nestedRepo.row.path, 'src/a.ts');
    }
  });

  it('enforces path segment boundaries on suffix matches', () => {
    const rows = [r('src/extra-a.ts')];
    assert.equal(resolveFocusRow(rows, 'a.ts', { repoPath: '/repo', cwd: '/repo' }).kind, 'none');
  });

  it('handles empty inputs and focusSettled invariants', () => {
    assert.equal(resolveFocusRow([], 'src/a.ts').kind, 'none');
    assert.equal(resolveFocusRow([r('src/a.ts')], null).kind, 'none');
    assert.equal(resolveFocusRow([r('src/a.ts')], '   ').kind, 'none');

    assert.equal(focusSettled({ hit: false, loading: false, loadedFor: 'repo-1', repoId: 'repo-2' }), false);
    assert.equal(focusSettled({ hit: false, loading: true, loadedFor: 'repo-2', repoId: 'repo-2' }), false);
    assert.equal(focusSettled({ hit: false, loading: false, loadedFor: 'repo-2', repoId: 'repo-2' }), true);
    assert.equal(focusSettled({ hit: true, loading: true, loadedFor: null, repoId: 'repo-2' }), true);
  });
});

describe('planFocusAction: loading, stale-repo, exact, suffix, and ambiguous transitions', () => {
  const twoSuffix = [r('packages/b/src/a.ts'), r('packages/a/src/a.ts')];
  const withExact = [r('packages/a/src/a.ts'), r('src/a.ts')];

  it('waits when rows are from a different repo or still loading before falling back to suffix/ask', () => {
    assert.deepEqual(
      planFocusAction({
        rows: twoSuffix,
        want: 'src/a.ts',
        repoPath: '/repo',
        cwd: '/repo',
        repoId: 'repo-new',
        loadedFor: 'repo-old',
        loading: false,
      }),
      { kind: 'wait' },
    );

    // While refreshing this repo, hold off on suffix/ambiguous until loading finishes
    // in case an exact match arrives in the new status snapshot.
    assert.deepEqual(
      planFocusAction({
        rows: twoSuffix,
        want: 'src/a.ts',
        repoPath: '/repo',
        cwd: '/repo',
        repoId: 'repo-1',
        loadedFor: 'repo-1',
        loading: true,
      }),
      { kind: 'wait' },
    );
  });

  it('selects exact matches immediately even while a refresh is in flight', () => {
    const act = planFocusAction({
      rows: withExact,
      want: 'src/a.ts',
      repoPath: '/repo',
      cwd: '/repo',
      repoId: 'repo-1',
      loadedFor: 'repo-1',
      loading: true,
    });
    assert.equal(act.kind, 'select');
    assert.equal(act.row.path, 'src/a.ts');
  });

  it('asks on ambiguous suffix hits once this repo finishes loading and drops unmatched asks', () => {
    const ask = planFocusAction({
      rows: twoSuffix,
      want: 'src/a.ts',
      repoPath: '/repo',
      cwd: '/repo',
      repoId: 'repo-1',
      loadedFor: 'repo-1',
      loading: false,
    });
    assert.equal(ask.kind, 'ask');
    assert.equal(ask.want, 'src/a.ts');
    assert.deepEqual(
      ask.candidates.map((c) => c.path),
      ['packages/a/src/a.ts', 'packages/b/src/a.ts'],
    );

    const drop = planFocusAction({
      rows: twoSuffix,
      want: 'missing.ts',
      repoPath: '/repo',
      cwd: '/repo',
      repoId: 'repo-1',
      loadedFor: 'repo-1',
      loading: false,
    });
    assert.deepEqual(drop, { kind: 'drop' });
  });

  it('tracks live candidate updates and drops stale candidates when files disappear', () => {
    const saved = { want: 'src/a.ts', paths: ['packages/a/src/a.ts', 'packages/b/src/a.ts'] };
    const refreshed = [r('packages/a/src/a.ts', 'updated-a')];
    const live = liveCandidates(refreshed, saved);
    assert.ok(live);
    assert.equal(live.want, 'src/a.ts');
    assert.deepEqual(live.candidates, [r('packages/a/src/a.ts', 'updated-a')]);

    assert.equal(liveCandidates([r('README.md')], saved), null);
    assert.equal(liveCandidates(refreshed, null), null);
  });
});
