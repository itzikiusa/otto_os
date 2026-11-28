import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as cmState from '@codemirror/state';
import * as cmView from '@codemirror/view';
import { loadSource } from './sourceHarness.ts';

// The bars sit on the report's line numbers: once the text changes they would mark the
// wrong lines, so the gutter drops them (a new report starts fresh).
test('coverage bars go once the document is edited', () => {
  const { coverageGutter } = loadSource(new URL('../src/lib/components/cm-coverage-gutter.ts', import.meta.url), {
    '@codemirror/state': cmState,
    '@codemirror/view': cmView,
  });
  const ext = coverageGutter({ covered: [1], partial: [], missed: [2] });
  const state = cmState.EditorState.create({ doc: 'a\nb\n', extensions: ext });
  const field = ext[0];
  assert.ok(field instanceof cmState.StateField, 'the gutter tracks edits');
  assert.equal(state.field(field), false);
  assert.equal(state.update({ selection: { anchor: 1 } }).state.field(field), false);
  assert.equal(state.update({ changes: { from: 0, insert: '// x\n' } }).state.field(field), true);
  assert.equal(coverageGutter(null).length, 0);
});
