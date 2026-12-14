import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import type { ReviewTrail } from '../src/modules/ide/security/reviewTrail.ts';

type Api = typeof import('../src/modules/ide/security/reviewTrail.ts');
const source = new URL('../src/modules/ide/security/reviewTrail.ts', import.meta.url);
const scope = ['owner-1', 'ws-1', 'a'.repeat(64)] as const;
const issue = { accountId: 'jira_1', key: 'TASK-123' };
const build = { controllerId: 'jk-1', job: 'team/Release job/feature%2Ftest', number: 42 };

function tab() {
  const data = new Map<string, string>();
  const storage = {
    reads: 0, writes: 0, blocked: false, full: false,
    getItem(key: string) {
      this.reads++;
      if (this.blocked) throw new Error('unavailable');
      return data.get(key) ?? null;
    },
    setItem(key: string, value: string) {
      this.writes++;
      if (this.full) throw new Error('quota');
      data.set(key, value);
    },
  };
  function reload() {
    const api = loadSource(source, {}, { sessionStorage: storage, TextEncoder }, { relative: true }) as Api;
    const read = (...args: Parameters<Api['readTrail']>) => structuredClone(api.readTrail(...args));
    return { read, save: api.saveTrail };
  }
  return { ...reload(), reload, data, storage };
}

test('review trail merges provider references across reloads and isolates account, workspace, occurrence and tab', () => {
  const { save, reload, data } = tab();
  assert.equal(save(...scope, { issue }), true);
  const { read, save: update } = reload();
  assert.equal(update(...scope, { build }), true);
  assert.deepEqual(read(...scope), { issue, build });
  assert.deepEqual(read('owner-2', scope[1], scope[2]), {});
  assert.deepEqual(read(scope[0], 'ws-2', scope[2]), {});
  assert.deepEqual(read(scope[0], scope[1], 'b'.repeat(64)), {});
  assert.deepEqual(tab().read(...scope), {});
  const next = { ...issue, key: 'TASK-124' };
  assert.equal(update(...scope, { issue: next }), true);
  assert.deepEqual(reload().read(...scope), { issue: next, build });
  assert.equal(data.size, 1);
});

test('review trail skips storage entirely when any scope identity is missing or malformed', () => {
  const { read, save, storage } = tab();
  const cases: Parameters<Api['readTrail']>[] = [
    [undefined, scope[1], scope[2]], ['', scope[1], scope[2]], [scope[0], null, scope[2]],
    [scope[0], undefined, scope[2]], [scope[0], '/path', scope[2]], [scope[0], scope[1], undefined],
    [scope[0], scope[1], 'raw item'], [scope[0], scope[1], 'z'.repeat(64)],
  ];
  for (const args of cases) {
    assert.equal(save(...args, { build }), false);
    assert.deepEqual(read(...args), {});
  }
  assert.equal(storage.reads + storage.writes, 0);
});

test('review trail projects only typed references in both directions and ignores malformed stored data', () => {
  const { read, save, data } = tab();
  const extra = { title: 'draft', path: '/private/source', url: 'https://example.invalid', status: 'ready' };
  const patch = { ...extra, issue: { ...issue, ...extra }, build: { ...build, ...extra } };
  assert.equal(save(...scope, patch), true);
  const [[key, value]] = data;
  assert.match(key, /^otto\.reviewTrail\.v1\.[a-f0-9]{64}$/);
  assert.deepEqual(JSON.parse(value), { issue, build });
  data.set(key, JSON.stringify(patch));
  assert.deepEqual(read(...scope), { issue, build });
  for (const invalid of ['{', 'null', '[]', JSON.stringify({ build: { ...build, number: '1' } })]) {
    data.set(key, invalid);
    assert.deepEqual(read(...scope), {});
  }
  assert.equal(save(...scope, { build }), true);
  assert.deepEqual(read(...scope), { build });
});

test('invalid trail updates preserve previous references without partial writes', () => {
  const { read, save, storage } = tab();
  assert.equal(save(...scope, { issue }), true);
  for (const patch of [
    null, {}, { build: null }, { issue: { ...issue, accountId: '' } }, { issue: { ...issue, key: 'TASK-0' } },
    { build: { ...build, controllerId: 'https://example.invalid' } },
    ...['/private/file', 'dir/../job', 'team//job', 'https://example.invalid', 'team\njob'].map(job => ({ build: { ...build, job } })),
    ...['1', 0, -1, 0.1, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1].map(number => ({
      issue: { ...issue, key: 'TASK-999' }, build: { ...build, number },
    })),
  ]) assert.equal(save(...scope, patch as ReviewTrail), false);
  assert.equal(storage.writes, 1);
  assert.deepEqual(read(...scope), { issue });
});

test('blocked storage keeps references in this document only and never overwrites unseen links', () => {
  const { read, save, storage, reload } = tab();
  assert.equal(save(...scope, { issue }), true);
  storage.blocked = true;
  assert.equal(save(...scope, { build }), false);
  assert.equal(storage.writes, 1);
  const local = read(...scope);
  assert.deepEqual(local, { build });
  local.build!.number = 8;
  assert.deepEqual(read(...scope), { build });
  assert.deepEqual(read('other', scope[1], scope[2]), {});
  assert.deepEqual(reload().read(...scope), {});
  storage.blocked = false;
  assert.deepEqual(read(...scope), { issue, build });
  assert.equal(save(...scope, { issue }), true);
  assert.deepEqual(reload().read(...scope), { issue, build });
});

test('quota failures return false, prefer newer references and recover on the next successful save', () => {
  const { read, save, storage, reload } = tab();
  assert.equal(save(...scope, { issue }), true);
  storage.full = true;
  const newer = { ...issue, key: 'TASK-203' };
  assert.equal(save(...scope, { issue: newer }), false);
  assert.equal(save(...scope, { build }), false);
  assert.deepEqual(read(...scope), { issue: newer, build });
  assert.deepEqual(reload().read(...scope), { issue });
  storage.full = false;
  assert.equal(save(...scope, { build }), true);
  assert.deepEqual(reload().read(...scope), { issue: newer, build });
});
