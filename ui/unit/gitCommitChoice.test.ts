// The commit button: "Commit 2 files" until the person picks "Commit and push"
// for that repository; its label always says what a click does.
import { afterEach, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { commitLabel, commitPushes, rememberCommitPush } from '../src/modules/git/wip/commitChoice.ts';

const g = globalThis as unknown as { localStorage?: unknown };
const before = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
const kept = new Map<string, string>();
const use = (value: unknown): void => void Object.defineProperty(g, 'localStorage', { value, configurable: true, writable: true });

beforeEach(() => {
  kept.clear();
  use({
    getItem: (k: string) => kept.get(k) ?? null,
    setItem: (k: string, v: string) => void kept.set(k, v),
    removeItem: (k: string) => void kept.delete(k),
  });
});
afterEach(() => {
  if (before) Object.defineProperty(globalThis, 'localStorage', before);
  else delete g.localStorage;
});

test('a repository only commits until "Commit and push" is picked there, and goes back with "Commit only"', () => {
  assert.equal(commitPushes('r1'), false);
  rememberCommitPush('r1', true);
  assert.equal(commitPushes('r1'), true);
  assert.equal(commitPushes('r2'), false, 'the choice belongs to one repository');
  rememberCommitPush('r1', false);
  assert.equal(commitPushes('r1'), false);
  assert.equal(kept.size, 0);
});

test('without storage the button only commits, and picking still works', () => {
  const off = (): never => { throw new Error('storage is off'); };
  use({ getItem: off, setItem: off, removeItem: off });
  rememberCommitPush('r1', true);
  assert.equal(commitPushes('r1'), false);
});

test('the label says how many files go in, and the push only when there is one', () => {
  assert.equal(commitLabel('Commit', 2, false), 'Commit 2 files');
  assert.equal(commitLabel('Commit', 1, true), 'Commit 1 file and push');
  assert.equal(commitLabel('Amend', 0, false), 'Amend');
  assert.equal(commitLabel('Amend', 0, true), 'Amend and push');
});
