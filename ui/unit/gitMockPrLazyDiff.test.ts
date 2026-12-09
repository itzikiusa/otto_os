// G-584: the mock PR diff behaves like the daemon's, so PR e2e specs run the
// lazy loader (summary first, one file at a time, "Load anyway", a push).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mockPrDiff } from '../src/lib/api/mock-prs.ts';
import type { DiffResp } from '../src/lib/api/types';

const sample: DiffResp = {
  files: [{ path: 'b.ts', old_path: 'a.ts', is_binary: false, status: 'renamed', hunks: [{ header: '@@ -1 +1 @@', lines: [] }] }],
};
const get = (num: string, q: string) => mockPrDiff(num, new URLSearchParams(q), sample);

test('summary=true lists files without hunks', () => {
  for (const num of ['51', '52']) {
    const r = get(num, 'summary=true');
    assert.ok(r.files.length > 1);
    for (const f of r.files) {
      assert.deepEqual(f.hunks, []);
      assert.equal(f.hunks_omitted, f.is_binary ? null : true, f.path);
    }
  }
});

test('#52 has a rename, a binary and an over-cap file; full=true loads the last', () => {
  const all = get('52', '').files;
  assert.ok(all.some((f) => f.status === 'renamed') && all.some((f) => f.is_binary));
  const capped = get('52', 'path=data/fixtures/players.json').files;
  assert.equal(capped.length, 1);
  assert.equal(capped[0].too_large, true);
  assert.deepEqual(capped[0].hunks, []);
  const full = get('52', 'path=data/fixtures/players.json&full=true').files[0];
  assert.equal(full.hunks[0].lines.length, 6000);
  assert.equal(get('52', 'path=a.ts&old_path=a.ts').files[0].path, 'b.ts', 'a rename is found by its old name');
});

test('a pushed head (rev) changes the first file and nothing else', () => {
  const before = get('51', '').files;
  const after = get('51', 'rev=c7e57a11').files;
  assert.notDeepEqual(after[0].hunks, before[0].hunks);
  assert.deepEqual(after.slice(1), before.slice(1));
});
