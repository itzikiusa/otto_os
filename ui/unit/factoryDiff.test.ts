// Factory's Build view: the unified patch → DiffViewer shape, the file tree, viewed ticks.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { assetsOf, fileTree, openFile, pageParts, patchToDiff, readViewed, repoGroups, shownFiles, viewedSig, writeViewed } from '../src/modules/factory/factoryDiff.ts';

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

// ── A run over several repositories, still being built ──

const at = (path: string, status: 'added' | 'modified' | 'deleted' = 'added', task_id: string | null = null) => ({ path, status, additions: 3, deletions: 0, task_id });
const repo = (name: string, files: number) => ({ repo: name, name, files, additions: files * 3, deletions: 0 });
const building = {
  files: [at('api/mockups/home.html'), at('api/src/a.rs'), at('api/old.png', 'deleted')],
  repos: [repo('api', 3), repo('api-docs', 0), repo('web', 1)],
  working: [
    { task_id: 't2', title: 'The page', repo: 'web', files: [at('web/shot.PNG', 'added', 't2'), at('web/app.ts', 'modified', 't2')], more: 0 },
    { task_id: 't3', title: 'The guide', repo: 'api-docs', files: [], more: 0 },
  ],
};

test('every repository is listed with its state, its files without its folder', () => {
  const groups = repoGroups({ ...building, files: [...building.files, at('web/b.ts')] }, false);
  assert.deepEqual(groups.map((g) => [g.name, g.state]), [['api', '3 files, +9 −0'], ['api-docs', 'No finished changes yet'], ['web', '1 file, +3 −0']]);
  assert.deepEqual(groups[0].rows.map((r) => `${r.kind}:${r.path}:${r.depth}`), ['dir:api/mockups:0', 'file:api/mockups/home.html:1', 'file:api/old.png:0', 'dir:api/src:0', 'file:api/src/a.rs:1']);
  assert.deepEqual(groups[1].rows, []);
  assert.equal(repoGroups(building, true)[1].state, 'No changes');
});

test('one repository, or an older daemon, stays one plain list', () => {
  assert.deepEqual(repoGroups({ files: building.files, repos: [repo('api', 3)] }, false), []);
  assert.deepEqual(repoGroups({ files: building.files }, true), []);
  assert.equal(shownFiles({ files: building.files }).length, 3);
});

test('what a task is still writing stays apart from the branch, and opens as such', () => {
  const all = shownFiles(building);
  assert.deepEqual(all.map((f) => f.task?.task_id ?? null), [null, null, null, 't2', 't2']);
  assert.equal(openFile(all, null, null)?.change.path, 'api/mockups/home.html');
  assert.equal(openFile(all, null, 'api/src/a.rs')?.change.path, 'api/src/a.rs');
  assert.equal(openFile(all, { path: 'web/app.ts', task: 't2' }, null)?.task?.title, 'The page');
  // Its task finished meanwhile: the same file, on the branch now.
  const later = shownFiles({ files: [at('api/src/a.rs'), at('web/app.ts')], working: [] });
  const open = openFile(later, { path: 'web/app.ts', task: 't2' }, null);
  assert.deepEqual([open?.change.path, open?.task], ['web/app.ts', null]);
  // The same path in both: the one that was picked.
  const both = shownFiles({ files: [at('web/app.ts')], working: building.working });
  assert.equal(openFile(both, { path: 'web/app.ts', task: null }, null)?.task, null);
  assert.equal(openFile(both, { path: 'web/app.ts', task: 't2' }, null)?.task?.task_id, 't2');
  assert.equal(openFile([], { path: 'x', task: null }, 'x'), null);
});

test('mockups and pictures are found by name, a deleted one is not', () => {
  const found = assetsOf(shownFiles(building));
  assert.deepEqual(found.map((f) => [f.change.path, f.task?.task_id ?? null]), [['api/mockups/home.html', null], ['web/shot.PNG', 't2']]);
});

test('a page loads its own task\'s files, else the branch\'s, and never another task\'s', () => {
  const files = shownFiles({
    files: [at('web/look.css'), at('web/app.js'), at('web/old.css'), at('web/notes.md')],
    working: [
      { task_id: 't2', title: 'The page', repo: 'web', files: [at('web/look.css', 'modified', 't2'), at('web/old.css', 'deleted', 't2')], more: 0 },
      { task_id: 't3', title: 'Other', repo: 'web', files: [at('web/app.js', 'modified', 't3'), at('web/x.png', 'added', 't3')], more: 0 },
    ],
  });
  assert.deepEqual([...pageParts(files, 't2')], [['web/look.css', 't2'], ['web/app.js', null]]);
  assert.deepEqual([...pageParts(files, null)], [['web/look.css', null], ['web/app.js', null], ['web/old.css', null]]);
});
