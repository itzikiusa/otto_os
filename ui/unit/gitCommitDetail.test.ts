import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// G-159: a commit's whole message comes from GET /repos/{id}/commits/{sha},
// read once per sha; "Copy commit message" copies subject + body.

function fixture(fail = false) {
  const urls: string[] = [];
  const api = { get: (url: string) => {
    urls.push(url);
    return fail ? Promise.reject(new Error('down')) : Promise.resolve({ subject: 'S', body: 'B1\n\nB2' });
  } };
  const mod = loadSource(new URL('../src/lib/api/git.ts', import.meta.url), { './client': { api }, '../plural': { plural: String } }) as typeof import('../src/lib/api/git.ts');
  return { ...mod, urls };
}

test('the whole message is subject, blank line, body', () => {
  const { fullMessage } = fixture();
  assert.equal(fullMessage({ subject: 'S', body: 'B1\n\nB2' }), 'S\n\nB1\n\nB2');
  assert.equal(fullMessage({ subject: 'S', body: '' }), 'S');
});

test('one read per commit; a failed read is retried', async () => {
  const f = fixture();
  await f.gitApi.commitDetail('r1', 'abc1234');
  await f.gitApi.commitDetail('r1', 'abc1234');
  assert.deepEqual(f.urls, ['/repos/r1/commits/abc1234']);
  const g = fixture(true);
  await assert.rejects(g.gitApi.commitDetail('r1', 'abc1234'));
  await Promise.resolve();
  await assert.rejects(g.gitApi.commitDetail('r1', 'abc1234'));
  assert.equal(g.urls.length, 2);
});
