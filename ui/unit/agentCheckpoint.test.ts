import { test } from 'node:test';
import assert from 'node:assert/strict';
import { checkpoints, contested, restoreText } from '../src/modules/agents/agentCheckpoint.ts';

const path = 'src/version.ts';
const header = '--- a/' + path + '\n+++ b/' + path + '\n';
const patch = '@@ -2,3 +2,4 @@\n before\n-old\n+new\n+added\n after\n@@ -6 +7 @@\n-other\n+unchanged\n';
const text = 'head\nbefore\nnew\nadded\nafter\nuser\nunchanged\n';

test('checkpoint undoes one recorded hunk, keeping the other and user edits byte for byte', () => {
  const chunks = checkpoints(header + patch, path);
  assert.equal(chunks.length, 2);
  assert.equal(restoreText(text, chunks[0]), 'head\nbefore\nold\nafter\nuser\nunchanged\n');
  assert.equal(restoreText(text.trimEnd(), chunks[1]), 'head\nbefore\nnew\nadded\nafter\nuser\nother');
  assert.equal(restoreText(text.replaceAll('\n', '\r\n'), chunks[0]), 'head\r\nbefore\r\nold\r\nafter\r\nuser\r\nunchanged\r\n');
});

test('checkpoint refuses changed context, shifted or repeated text, binary and mixed line endings', () => {
  const [hunk] = checkpoints(patch, path);
  for (const content of [text.replace('before', 'user'), text.replace('new', 'other'), 'new\n' + text,
    text + text, text + '\0', text + '\r\n', text + '\uFFFD']) assert.throws(() => restoreText(content, hunk));
});

test('checkpoint requires complete, ordered single-file edit records and matching headers', () => {
  for (const invalid of [header.replace('a/src', 'a/wrong') + patch, header + patch + header + patch,
    patch.slice(0, -11), patch.replace('+7', '+8'), patch + '\\ No newline at end of file\n',
    patch + '\nother output', '@@ -0,0 +1 @@\n+created', '@@ -1 +0,0 @@\n-old', '@@ -1 +1 @@\n same',
    '-old\n+new', '@@ -2,2 +2 @@\n-deleted\n same', '@@ -1 +1 @@\n-a\n+a']) {
    assert.deepEqual(checkpoints(invalid, path), []);
  }
});

test('checkpoint blocks a later overlapping or omitted edit and permits independent work', () => {
  const edit = { path, patch, time: 10 };
  const [chunk] = checkpoints(patch, path);
  const blocked = (other: { path: string; time: number; patch?: string }) =>
    contested(chunk, edit, [{ edits: [edit] }, { edits: [other] }]);
  assert.equal(blocked({ ...edit, time: 9 }), false);
  assert.equal(blocked({ ...edit, time: 10 }), true);
  assert.equal(blocked({ path, time: 11 }), true);
  assert.equal(blocked({ path, time: 12, patch: '@@ -8 +8 @@\n-a\n+b' }), false);
});

test('a later deletion covering the selected lines cannot transfer ownership to identical text', () => {
  const edit = { path, time: 10, patch: '@@ -4 +4 @@\n-before\n+after' };
  const [chunk] = checkpoints(edit.patch, path);
  const later = (patch: string) => contested(chunk, edit, [{ edits: [edit, { path, time: 11, patch }] }]);
  // Lines 2–4 were replaced. At line 4 an unrelated copy of "after"
  // could now appear, passing the current-content and uniqueness checks.
  assert.equal(later('@@ -2,3 +2 @@\n-a\n-b\n-after\n+c'), true);
  assert.equal(later('@@ -2,2 +2 @@\n-a\n-b\n+c'), true);
  assert.equal(later('@@ -2 +2 @@\n-a\n+b'), false);
  assert.equal(later('@@ -5,2 +5 @@\n-a\n-b\n+c'), false);
});
