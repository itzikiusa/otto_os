import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

// G-035: a write that landed is never reported as failed because the status
// read after it failed — the store keeps the last status and reads it again.

const status = (n: number) => ({
  branch: 'main', upstream: 'origin/main', ahead: 0, behind: 0,
  changes: Array.from({ length: n }, (_, i) => ({ path: `f${i}.ts`, kind: 'modified', staged: true, unstaged: false })),
});
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function fixture() {
  const gets: string[] = [];
  const document = { hidden: false, hasFocus: () => true, addEventListener: () => {}, removeEventListener: () => {} };
  const imports: Record<string, unknown> = {
    '../api/client': { api: {
      get: (url: string) => { gets.push(url); return Promise.reject(new Error('git status timed out after 30s')); },
      post: () => Promise.resolve({ sha: 'abc1234def' }),
    } },
    '../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
    '../gitLivePaths': livePaths, '../latest': latest,
  };
  imports['lib/api/client'] = imports['../api/client'];
  const { git } = loadSource(new URL('../src/lib/stores/git.svelte.ts', import.meta.url), imports, { document, setTimeout, clearTimeout }, { relative: true });
  return { git, gets };
}

test('a commit whose status read fails still resolves with its sha', async () => {
  const f = fixture();
  f.git.setStatus('r1', status(2));
  const r = await f.git.commit('r1', { message: 'feat: x' });
  assert.equal(r.sha, 'abc1234def');
  assert.equal(r.status.branch, 'main');
  assert.equal(f.git.statusById.r1.changes.length, 2, 'the shown status is kept');
  await flush();
  assert.ok(f.gets.length >= 2, `a fresh read is scheduled: ${f.gets.join(', ')}`);
});

test('a write answer carrying status_error keeps the shown status and re-reads', () => {
  const f = fixture();
  f.git.setStatus('r1', status(3));
  const changed = f.git.setStatus('r1', { ...status(0), branch: '', status_error: 'timed out' });
  assert.equal(changed, false);
  assert.equal(f.git.statusById.r1.changes.length, 3);
  assert.deepEqual(f.gets, ['/repos/r1/status?fresh=true']);
});

test('same-path edits that add, resize or remove a large file update the WIP warning', () => {
  const { git } = fixture();
  git.setStatus('r1', status(1));
  for (const size of [7000000, 8000000, undefined]) {
    const next = size ? { ...status(1), large_files: { 'f0.ts': size } } : status(1);
    assert.equal(git.setStatus('r1', next), true);
    assert.equal(git.statusById.r1.large_files?.['f0.ts'], size);
    assert.equal(git.setStatus('r1', structuredClone(next)), false);
  }
});

test('switching which side deleted a conflicted path updates its WIP label', () => {
  const { git } = fixture();
  const conflict = (xy: string) => ({ ...status(0), changes: [{ path: 'f', kind: 'conflicted', staged: false, unstaged: true, xy }] });
  git.setStatus('r1', conflict('UD'));
  git.setStatus('r1', conflict('DU'));
  assert.equal(git.statusById.r1.changes[0].xy, 'DU');
});
