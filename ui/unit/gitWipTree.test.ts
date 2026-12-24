import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  KIND_LETTER, addCounts, bucketChanges, buildTree, countsOf, discardConfirm, filterChanges, listRows, plainPick, plainRows, splitPath, sumLines, treeRows, wipCountInputs, wipTarget, type TFolder,
} from '../src/modules/git/wip/wipTree.ts';
import type { FileChange, FileDiff } from '../src/lib/api/types';

// The WIP panel's file-list model: the list view puts the file name first
// with its directory beside it, the tree view folds folders, and both give
// every row the stable key the panel's focus restore and windowing rely on.

const ch = (path: string, kind: FileChange['kind'] = 'modified'): FileChange => ({
  path,
  orig_path: null,
  kind,
  staged: false,
  unstaged: true,
});

test('splitPath separates the file name from its directory', () => {
  assert.deepEqual(splitPath('a/b/c.ts'), { name: 'c.ts', dir: 'a/b' });
  assert.deepEqual(splitPath('README.md'), { name: 'README.md', dir: '' });
});

test('an untracked directory is a named change with its literal trailing slash in both views', () => {
  const changes = [ch('src/generated/', 'untracked'), ch('assets/', 'untracked')];
  assert.deepEqual(splitPath('src/generated/'), { name: 'generated/', dir: 'src' });
  assert.deepEqual(splitPath('assets/'), { name: 'assets/', dir: '' });
  for (const rows of [listRows(changes), treeRows(buildTree(changes), () => false)]) {
    assert.deepEqual(rows.filter(r => r.node.type === 'file').map(r => [r.node.name, r.key]).sort(), [
      ['assets/', 'f:assets/'], ['generated/', 'f:src/generated/'],
    ]);
  }
});

test('a plain list is every change by file name, with the folder only where two share a name', () => {
  const rows = plainRows([ch('src/b/index.ts'), ch('README.md')], [ch('src/a/index.ts')], [ch('docs/new.md', 'untracked')]);
  assert.deepEqual(rows.map((r) => [r.file.name, r.dir, r.section]), [
    ['index.ts', 'src/a', 'unstaged'], ['index.ts', 'src/b', 'staged'], ['new.md', '', 'untracked'], ['README.md', '', 'staged'],
  ]);
  // Including a file changes its side, not its place.
  const after = plainRows([ch('src/b/index.ts'), ch('README.md'), ch('src/a/index.ts')], [], [ch('docs/new.md', 'untracked')]);
  assert.deepEqual(after.map((r) => r.id), rows.map((r) => r.id));
  assert.equal(KIND_LETTER.untracked, 'A', 'a new file reads as added');
});

test('a half-included file is one row; a staged deletion under a new file keeps two', () => {
  const half = plainRows([ch('a.ts')], [ch('a.ts')], []);
  assert.deepEqual(half.map((r) => [r.id, r.section, r.mixed]), [['a.ts', 'unstaged', true]]);
  const two = plainRows([ch('a.ts', 'deleted')], [], [ch('a.ts', 'untracked')]);
  assert.deepEqual(two.map((r) => [r.section, r.mixed]), [['staged', false], ['untracked', false]]);
  assert.equal(new Set(two.map((r) => r.id)).size, 2);
});

test('Shift picks the rows between, and only those the click changes', () => {
  const rows = plainRows([ch('a'), ch('c')], [ch('b'), ch('c')], [ch('d', 'untracked')]);
  assert.deepEqual(plainPick(rows, 'b', null, false, true), ['b']);
  assert.deepEqual(plainPick(rows, 'd', 'a', true, true), ['b', 'c', 'd'], 'a is included already');
  assert.deepEqual(plainPick(rows, 'a', 'd', true, false), ['a', 'c'], 'leaving out takes the included parts');
  assert.deepEqual(plainPick(rows, 'b', 'gone', true, true), ['b']);
  assert.deepEqual(plainPick(rows, 'gone', 'a', true, true), []);
});

test('a half-included file counts the lines of both sides', () => {
  assert.deepEqual(addCounts({ added: 2, deleted: 1 }, { added: 3, deleted: 0 }), { added: 5, deleted: 1, incomplete: undefined });
  assert.deepEqual(addCounts(undefined, { added: 3, deleted: 0 }), { added: 3, deleted: 0 });
  assert.deepEqual(addCounts({ added: null, deleted: null }, { added: 3, deleted: 0 }), { added: null, deleted: null });
});

const stat = (path: string, added: number | null, deleted: number | null, is_binary = false): FileDiff =>
  ({ path, old_path: null, hunks: [], is_binary, added, deleted });

test('working totals roll up untracked folders at path boundaries and count a partially staged file once', () => {
  const partial = ch('src/new-old/a.ts');
  const input = wipCountInputs('r', [partial], [partial], 0, 'main', 0, 0, [ch('src/new/', 'untracked')], true);
  const files = [
    stat('src/new/a.ts', 2, 0), stat('src/new/deep/b.ts', 3, 0), stat('src/new/logo.png', null, null, true),
    stat(partial.path, 1, 4),
  ];
  for (const order of [files, [...files].reverse()]) {
    const counts = countsOf({ files: order }, input.untracked);
    assert.equal(counts.size, 2);
    assert.deepEqual(sumLines(input.untracked, counts), { added: 5, deleted: 0, incomplete: false });
    assert.deepEqual(sumLines(input.paths, counts), { added: 6, deleted: 4, incomplete: false });
  }
});

test('a binary-only folder keeps the binary marker and does not invalidate a text total', () => {
  const counts = countsOf({ files: [
    stat('art/a.png', null, null, true), stat('art/b.png', null, null, true), stat('old.txt', 0, 3),
  ] }, ['art/']);
  assert.deepEqual(counts.get('art/'), { added: null, deleted: null, incomplete: false });
  assert.equal(sumLines(['art/'], counts), null);
  assert.deepEqual(sumLines(['art/', 'old.txt'], counts), { added: 0, deleted: 3, incomplete: false });
});

test('an unreadable child or an absent summary row makes only the affected selections incomplete', () => {
  const counts = countsOf({ files: [
    stat('new/large.txt', null, null), stat('new/ok.txt', 7, 0), stat('other.txt', 2, 1),
  ] }, ['new/']);
  assert.equal(counts.get('new/')?.incomplete, true);
  assert.deepEqual(sumLines(['new/'], counts), { added: 7, deleted: 0, incomplete: true });
  assert.deepEqual(sumLines(['missing.txt'], counts), { added: 0, deleted: 0, incomplete: true });
  assert.deepEqual(sumLines(['other.txt'], counts), { added: 2, deleted: 1, incomplete: false });
});

test('list rows sort by file name, then directory, all at depth 0', () => {
  const rows = listRows([ch('src/z/b.ts'), ch('a.ts'), ch('lib/b.ts')]);
  assert.deepEqual(
    rows.map((r) => r.key),
    ['f:a.ts', 'f:lib/b.ts', 'f:src/z/b.ts'],
  );
  assert.ok(rows.every((r) => r.depth === 0 && r.node.type === 'file'));
  const first = rows[1].node;
  assert.equal(first.type === 'file' && first.dir, 'lib');
});

test('tree rows put folders first and skip a collapsed subtree', () => {
  const tree = buildTree([ch('src/a.ts'), ch('src/deep/b.ts'), ch('top.ts')]);
  const open = treeRows(tree, () => false);
  assert.deepEqual(
    open.map((r) => `${r.depth}:${r.key}`),
    ['0:d:src', '1:d:src/deep', '2:f:src/deep/b.ts', '1:f:src/a.ts', '0:f:top.ts'],
  );
  const shut = treeRows(tree, (n: TFolder) => n.path === 'src');
  assert.deepEqual(shut.map((r) => r.key), ['d:src', 'f:top.ts']);
  // The folder still carries its whole subtree for folder-level actions.
  const src = tree[0];
  assert.equal(src.type === 'folder' && src.files.length, 2);
});


test('a folder whose only child is a folder merges into one row (G-100)', () => {
  const rows = treeRows(buildTree([ch('a/b/c/x.ts'), ch('a/b/c/y.ts')]), () => false);
  assert.deepEqual(rows.map((r) => `${r.depth}:${r.key}`), ['0:d:a/b/c', '1:f:a/b/c/x.ts', '1:f:a/b/c/y.ts']);
  const top = rows[0].node;
  assert.equal(top.type === 'folder' && top.name, 'a/b/c');
  // A Java-style path: one folder row instead of six, and a fork stays a fork.
  const java = treeRows(buildTree([ch('src/main/java/com/acme/A.java'), ch('src/main/java/com/acme/B.java'), ch('src/test/T.java')]), () => false);
  assert.deepEqual(java.map((r) => r.key), ['d:src', 'd:src/main/java/com/acme', 'f:src/main/java/com/acme/A.java', 'f:src/main/java/com/acme/B.java', 'd:src/test', 'f:src/test/T.java']);
});

test('the discard confirm names the count and the new files it deletes (G-002)', () => {
  const changes = [ch('a.ts'), ch('b.ts'), ch('new1.ts', 'untracked'), ch('new2.ts', 'added')];
  const paths = changes.map((c) => c.path);
  // The virtual "all included" list renders as the staged section: it must not say "staged".
  const all = discardConfirm('staged', 'all 4 included files', paths, changes);
  assert.equal(all.message, 'Discard changes to all 4 included files? This reverts them to the last commit (2 new files will be deleted). When available, the backup appears in Recovery.');
  assert.doesNotMatch(all.message, /staged/);
  assert.equal(discardConfirm('staged', 'a.ts', ['a.ts'], changes).message, 'Discard changes to a.ts? This reverts it to the last commit. When available, the backup appears in Recovery.');
  assert.match(discardConfirm('staged', 'new2.ts', ['new2.ts'], changes).message, /it is a new file and will be deleted/);
  assert.equal(discardConfirm('untracked', 'all 1 new file', ['new1.ts'], changes).confirmLabel, 'Delete');
  assert.match(discardConfirm('unstaged', 'all 2 files', ['a.ts', 'b.ts'], changes).message, /^Discard unstaged changes to all 2 files\? .*staged changes are kept/);
});

test('staging another hunk of a partial file re-reads the staged +/− (G-099)', () => {
  const staged = [ch('a.ts')];
  assert.notEqual(wipCountInputs('r', staged, staged, 0, 'main', 0, 1).unstagedKey,
    wipCountInputs('r', staged, staged, 0, 'main', 0, 0).unstagedKey);
  const before = wipCountInputs('r', [], staged, 0, 'main', 0, 0).stagedKey;
  assert.notEqual(wipCountInputs('r', [], staged, 0, 'main', 0, 1).stagedKey, before, 'same paths, the index moved');
  assert.equal(wipCountInputs('r', [], staged, 5, 'main', 0, 0).stagedKey, before, 'a worktree edit leaves the staged side alone');
});

test('the Changes filter matches a path substring or a kind word (G-095)', () => {
  const list = [ch('src/test/a.ts'), ch('src/b.ts'), ch('notes.txt', 'untracked'), ch('old.ts', 'deleted')];
  assert.deepEqual(filterChanges(list, ' TEST ').map((c) => c.path), ['src/test/a.ts']);
  assert.deepEqual(filterChanges(list, 'untracked').map((c) => c.path), ['notes.txt']);
  assert.equal(filterChanges(list, ''), list, 'no filter: the same list');
});

test('discard warns what a whole folder removes and points to Recovery', () => {
  for (const section of ['staged', 'untracked'] as const) {
    const confirm = discardConfirm(section, 'app/', ['app/'], [ch('app/', 'untracked')]);
    assert.match(confirm.message, /untracked files/i);
    assert.match(confirm.message, /ignored files/i);
    assert.match(confirm.message, /Recovery/);
    assert.doesNotMatch(confirm.message, /Stashes|a new file/);
  }
});

test('a staged deletion and untracked replacement can be selected separately, in either status order', () => {
  const deleted = { ...ch('f', 'deleted'), staged: true, unstaged: false };
  const added = ch('f', 'untracked');
  for (const pair of [[deleted, added], [added, deleted]]) {
    assert.equal(bucketChanges(pair).partial.has('f'), true);
    assert.equal(wipTarget(pair, 'f', true), 'staged');
    assert.equal(wipTarget(pair, 'f', false), 'working');
  }
});
