// Factory's Build view: the unified patch → DiffViewer shape, the file tree, viewed ticks.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { fileTree, patchToDiff, readViewed, viewedSig, writeViewed } from '../src/modules/factory/factoryDiff.ts';

const change = { path: 'src/a.rs', status: 'modified' as const, additions: 2, deletions: 1 };

test('a patch becomes one file with numbered hunks', () => {
  const d = patchToDiff('diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,4 @@ fn x\n ctx\n-old\n+new1\n+new2\n end\n\\ No newline at end of file\n', change);
  assert.equal(d.files.length, 1);
  const lines = d.files[0].hunks[0].lines;
  assert.deepEqual(lines.map((l) => [l.origin, l.old_line, l.new_line]), [['context', 10, 10], ['del', 11, null], ['add', null, 11], ['add', null, 12], ['context', 12, 13]]);
  assert.equal(d.total_added, 2);
});

test('renames and binaries are recognised; an empty patch has no hunks', () => {
  assert.equal(patchToDiff('rename from src/old.rs\nrename to src/a.rs\n', change).files[0].old_path, 'src/old.rs');
  assert.equal(patchToDiff('Binary files a/x and b/x differ\n', change).files[0].is_binary, true);
  assert.deepEqual(patchToDiff('', change).files[0].hunks, []);
});

test('the tree lists each directory once, before its files', () => {
  const rows = fileTree([{ ...change, path: 'src/b.rs', task_id: null }, { ...change, path: 'src/a.rs', task_id: null }, { ...change, path: 'README.md', task_id: null }]);
  assert.deepEqual(rows.map((r) => `${r.kind}:${r.path}:${r.depth}`), ['file:README.md:0', 'dir:src:0', 'file:src/a.rs:1', 'file:src/b.rs:1']);
});

test('viewed ticks round-trip and drop when the file changes again', () => {
  const m = new Map<string, string>();
  const st = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
  writeViewed('i1', new Set([viewedSig(change)]), st);
  assert.ok(readViewed('i1', st).has(viewedSig(change)));
  assert.ok(!readViewed('i1', st).has(viewedSig({ ...change, additions: 3 })));
  assert.equal(readViewed('i2', st).size, 0);
});
