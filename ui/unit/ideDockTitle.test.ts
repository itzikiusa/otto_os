// The open tool panel's title row, and the pieces of the IDE's one header and bottom row.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';

const { ideDockDetail } = loadSource(new URL('../src/modules/ide/ideDockTitle.ts', import.meta.url), {}, {}, { relative: true });
const read = (p: string): string => readFileSync(new URL('../src/modules/ide/' + p, import.meta.url), 'utf8');

test('a number says what it counts, a state word stays as it is', () => {
  assert.equal(ideDockDetail('problems', 2), '2 in this project');
  assert.equal(ideDockDetail('git', 1), '1 changed file');
  assert.equal(ideDockDetail('git', 3), '3 changed files');
  assert.equal(ideDockDetail('usages', 1), '1 result');
  assert.equal(ideDockDetail('debug', 4), '4 breakpoints');
  assert.equal(ideDockDetail('debug', 'paused'), 'paused');
  assert.equal(ideDockDetail('run', '2 failed'), '2 failed');
});

test('nothing to count says nothing', () => {
  for (const none of [undefined, 0, '']) assert.equal(ideDockDetail('problems', none), '');
});

test('the header and the bottom row take their key hints from the chosen keymap', () => {
  for (const f of ['shell/IdeRunToolbar.svelte', 'shell/IdeHeaderActions.svelte', 'shell/IdeSearchField.svelte', 'editor/IdeStatusStrip.svelte']) {
    const src = read(f);
    assert.match(src, /ideShortcutLabel\(/, f);
    assert.doesNotMatch(src.replace(/^\s*\/\/.*$/gm, ''), /⌃R|⌃D|⌘F2|⇧⌘L|⌘G/, f);
  }
});
