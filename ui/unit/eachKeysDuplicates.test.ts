import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { keyAt, uniqueBy } from '../src/lib/eachKeys.ts';

// A keyed `{#each}` whose key repeats throws (production builds too) and
// blanks the page. These are the keys the fixed sites now use.
const keys = <T>(items: readonly T[], value: (item: T) => unknown) => items.map((item, i) => keyAt(value(item), i));
const allUnique = (ks: string[]) => new Set(ks).size === ks.length;

test('Jenkins choice params with repeated choice values get unique keys', () => {
  const choices = ['dev', 'prod', 'dev', '', ''];
  const ks = keys(choices, (c) => c);
  assert.ok(allUnique(ks));
  assert.equal(ks.length, 5);
  assert.notEqual(keyAt('1', 23), keyAt('12', 3), 'index and value cannot run together');
});

test('Jira linked issues repeated by the daemon are deduped for display and keyed uniquely', () => {
  const links = [
    { rel: 'blocks', key: 'QA-1' },
    { rel: 'blocks', key: 'QA-1' },
    { rel: 'is blocked by', key: 'QA-1' },
    { rel: 'relates to', key: 'QA-2' },
  ];
  const shown = uniqueBy(links, (l) => `${l.rel}\u0000${l.key}`);
  assert.deepEqual(shown.map((l) => `${l.rel}:${l.key}`), ['blocks:QA-1', 'is blocked by:QA-1', 'relates to:QA-2']);
  assert.ok(allUnique(keys(shown, (l) => l.key)), 'same key under two relations still renders');
  assert.deepEqual(uniqueBy(null, (x) => x), []);
});

test('Go structs with several blank `_` fields get unique keys', () => {
  const fields = [{ name: '_' }, { name: 'a' }, { name: '_' }, { name: '_' }];
  assert.ok(allUnique(keys(fields, (f) => f.name)));
});


test('plan tasks sharing a fold id and day separators keep unique keys', () => {
  const tasks = [{ ext_id: 't1', title: 'Fix' }, { ext_id: 't1', title: 'Fix' }, { ext_id: undefined, title: 'Ship' }];
  assert.ok(allUnique(keys(tasks, (t) => t.ext_id ?? t.title)));
  const timeline = readFileSync(new URL('../src/modules/threads/runtime/timeline.ts', import.meta.url), 'utf8');
  assert.doesNotMatch(timeline, /id: `day:\$\{(day|last)\}`/, 'a bare date repeats across a midnight step-back');
});
