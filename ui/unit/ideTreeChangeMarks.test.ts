import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

const git = (name: string) => new URL('../src/modules/ide/git/' + name, import.meta.url);
const overlay = loadSource(git('ideGitTreeOverlay.ts'), {});
const marks = loadSource(git('ideTreeChangeMarks.ts'), { './ideGitTreeOverlay': overlay });
const { buildTreeChangeIndex, compareTreePaths, newFolderAround, placesUnder, stepChange, stepHunk, treeChangeMark, treeChangeMarks, treeChangeSummary } = marks;

const plain = <T,>(v: T): T => JSON.parse(JSON.stringify(v));
const repo = (path: string, changes: object[] | null, extra: object = {}) => ({ id: path, path, aliases: [], changes, ...extra });
const mod = (path: string) => ({ path, kind: 'modified' });
const dir = (path: string, depth = 0) => ({ entry: { path, name: path.split('/').pop()!, kind: 'dir' }, depth });
const file = (path: string, depth = 0) => ({ entry: { path, name: path.split('/').pop()!, kind: 'file' }, depth });

test('a closed folder names its one changed file, or counts them', () => {
  const index = buildTreeChangeIndex([repo('/work/a', [mod('api/v1/handler.go')]), repo('/work/b', [mod('x.go'), mod('y.go'), mod('z/q.go')])], ['/work/a', '/work/b']);
  const one = treeChangeMark(index, '/work/a', 'a', null);
  assert.deepEqual([one.lead, one.text, one.note, one.letter], ['api/v1/', 'handler.go', '', 'M']);
  assert.equal(one.tip, 'api/v1/handler.go');
  assert.match(one.description, /^Contains changes: api\/v1\/handler\.go\./);
  assert.equal(one.label, 'Go to changed file api/v1/handler.go in a');
  assert.equal(treeChangeMark(index, '/work/a/api', 'api', null).lead, 'v1/');
  const many = treeChangeMark(index, '/work/b', 'b', null);
  assert.deepEqual([many.lead, many.text, many.count], ['', '3 changed', 3]);
  assert.equal(many.tip, 'z/q.go\nx.go\ny.go');
  assert.equal(treeChangeMark(index, '/work/c', 'c', null), null);
});

test('a long list keeps the exact count and names the first files only', () => {
  const index = buildTreeChangeIndex([repo('/r', Array.from({ length: 30 }, (_, i) => mod(`f${String(i).padStart(2, '0')}.ts`)), { truncated: true })], ['/r']);
  const m = treeChangeMark(index, '/r', 'r', null);
  assert.equal(m.text, '30+ changed');
  assert.match(m.tip, /f09\.ts\nand 20 more\nGit cut the list/);
  // A folder further down may be missing files as well.
  const deep = buildTreeChangeIndex([repo('/r', [mod('src/a.ts'), mod('src/b.ts')], { truncated: true })], ['/r']);
  assert.equal(treeChangeMark(deep, '/r/src', 'src', null).text, '2+ changed');
});

test('only the deepest closed folder on screen carries the mark', () => {
  const index = buildTreeChangeIndex([repo('/r', [mod('src/api/handler.go'), mod('docs/a.md')])], ['/r']);
  const rows = [dir('/r'), dir('/r/docs', 1), dir('/r/src', 1), dir('/r/src/api', 2), dir('/r/other', 1)];
  const at = (open: string[], shown = rows) => {
    const paths = new Set(shown.map((r) => r.entry.path));
    return treeChangeMarks(shown, index, { expanded: (r: { entry: { path: string } }) => open.includes(r.entry.path), shown: (p: string) => paths.has(p), filtering: false })
      .map((m: { lead: string; text: string } | null) => (m ? m.lead + m.text : null));
  };
  assert.deepEqual(plain(at([], [dir('/r')])), ['2 changed']);
  assert.deepEqual(plain(at(['/r', '/r/src'])), [null, 'a.md', null, 'handler.go', null]);
  assert.deepEqual(plain(at(['/r', '/r/docs', '/r/src', '/r/src/api'], [...rows, file('/r/docs/a.md', 2), file('/r/src/api/handler.go', 3)])).slice(0, 5), [null, null, null, null, null]);
});

test('what has no row is named on the nearest open folder', () => {
  const index = buildTreeChangeIndex([repo('/r', [
    { path: 'src/gone.go', kind: 'deleted' }, { path: 'src/kept.go', kind: 'modified', xy: 'MD' }, mod('src/here.go'), mod('.ci/build.yml'),
  ])], ['/r']);
  const shows = (...names: string[]) => (n: string) => names.includes(n);
  const src = treeChangeMark(index, '/r/src', 'src', shows('here.go'));
  assert.equal(src.text, '2 changed');
  assert.equal(src.tip, 'gone.go (deleted)\nkept.go (deleted)');
  const root = treeChangeMark(index, '/r', 'r', shows('src'));
  assert.deepEqual([root.lead, root.text], ['.ci/', 'build.yml']);
  const gone = treeChangeMark(buildTreeChangeIndex([repo('/r', [{ path: 'gone.go', kind: 'deleted' }])], ['/r']), '/r', 'r', null);
  assert.deepEqual([gone.text, gone.note, gone.letter], ['gone.go', 'deleted', 'D']);
  assert.match(gone.label, /deleted file gone\.go/);
});

test('renames, new folders, submodules and nested repositories point to the exact file', () => {
  const index = buildTreeChangeIndex([
    repo('/r', [{ path: 'lib/now.go', orig_path: 'lib/then.go', kind: 'renamed' }, { path: 'fresh/', kind: 'untracked' }, mod('vendor/sub'), mod('vendor/unread')]),
    repo('/r/vendor/sub', [mod('deep/inner.go')]),
  ], ['/r']);
  assert.equal(treeChangeMark(index, '/r/lib', 'lib', null).tip, 'now.go (was lib/then.go)');
  assert.equal(treeChangeMark(index, '/r/vendor/sub', 'sub', null).text, 'inner.go');
  assert.equal(treeChangeMark(index, '/r/vendor/unread', 'unread', null).text, 'changed');
  assert.equal(treeChangeMark(index, '/r/fresh', 'fresh', null).text, 'untracked');
  assert.equal(treeChangeMark(index, '/r/fresh/inside', 'inside', null).text, 'untracked');
  assert.equal(newFolderAround(index, '/r/fresh/inside/a.go').path, 'fresh');
  assert.equal(newFolderAround(index, '/r/lib/now.go'), null);
  // The submodule's own entry gave way to the file inside it: nothing is counted twice.
  assert.equal(index.order.length, 4);
});

test('several project folders, one repository around two of them, and two spellings of one path', () => {
  const index = buildTreeChangeIndex([
    repo('/mono', [mod('web/a.ts'), mod('api/b.go'), mod('not-attached/c.go')]),
    { id: 'link', path: '/private/tmp/app', aliases: ['/link/app', '/tmp/app'], changes: [mod('m.txt')] },
  ], ['/mono/web', '/mono/api', '/link/app']);
  assert.deepEqual(plain(index.order.map((p: { key: string }) => p.key)), ['/mono/web/a.ts', '/mono/api/b.go', '/link/app/m.txt']);
  assert.equal(index.repos, 2);
  assert.equal(index.dirs.has('/mono'), false);
  assert.equal(treeChangeMark(index, '/link/app', 'app', null).text, 'm.txt');
});

test('paths that leave the repository never become a place to go', () => {
  const index = buildTreeChangeIndex([repo('/r', [mod('../x'), mod('a/../../b'), mod('/abs'), mod('')])], ['/r']);
  assert.equal(index.order.length, 0);
});

test('changes are stepped through in tree order, round the ends, from any file', () => {
  assert.deepEqual(['b.go', 'A.go', 'src-other/a', 'src/z', 'src/deep/a', 'a.go'].sort(compareTreePaths), ['src/deep/a', 'src/z', 'src-other/a', 'A.go', 'a.go', 'b.go']);
  const index = buildTreeChangeIndex([repo('/two', [mod('only.go')]), repo('/one', [mod('z.go'), mod('pkg/b.go'), mod('pkg/a.go')])], ['/one', '/two']);
  const step = (from: string | null, d: 1 | -1) => stepChange(index, from, d).key;
  assert.equal(step(null, 1), '/one/pkg/a.go');
  assert.equal(step(null, -1), '/two/only.go');
  assert.equal(step('/one/pkg/a.go', 1), '/one/pkg/b.go');
  assert.equal(step('/one/z.go', 1), '/two/only.go');
  assert.equal(step('/two/only.go', 1), '/one/pkg/a.go');
  assert.equal(step('/one/pkg/a.go', -1), '/two/only.go');
  // From an unchanged file: the nearest change in that direction.
  assert.equal(step('/one/pkg/aa.go', 1), '/one/pkg/b.go');
  assert.equal(step('/one/pkg/aa.go', -1), '/one/pkg/a.go');
  assert.equal(stepChange(buildTreeChangeIndex([], ['/one']), null, 1), null);
  assert.deepEqual(plain(placesUnder(index, '/one/pkg').map((p: { path: string }) => p.path)), ['pkg/a.go', 'pkg/b.go']);
});

test('inside a file the changed places come one after another, then the file is done', () => {
  const hunks = [{ startLine: 3, endLine: 5, anchorLine: 3 }, { startLine: 20, endLine: 19, anchorLine: 19 }, { startLine: 40, endLine: 41, anchorLine: 40 }];
  assert.equal(stepHunk(hunks, 1, 1), 3);
  assert.equal(stepHunk(hunks, 3, 1), 19);
  assert.equal(stepHunk(hunks, 40, 1), null);
  assert.equal(stepHunk(hunks, 40, -1), 19);
  assert.equal(stepHunk(hunks, 4, -1), null);
});

test('the total never claims to be complete while folders are unchecked', () => {
  const index = buildTreeChangeIndex([repo('/a', [mod('1'), mod('2')]), repo('/b', [mod('3')])], ['/a', '/b']);
  const none = buildTreeChangeIndex([], []);
  assert.deepEqual(plain(treeChangeSummary(index, { pending: 0, failed: 0 })), { total: '3 changed in 2 repositories', note: '' });
  assert.deepEqual(plain(treeChangeSummary(index, { pending: 12, failed: 0 })), { total: '3 changed in 2 repositories so far', note: 'checking 12 more' });
  assert.deepEqual(plain(treeChangeSummary(index, { pending: 0, failed: 2 })), { total: '3 changed in 2 repositories', note: '2 not checked' });
  assert.deepEqual(plain(treeChangeSummary(none, { pending: 5, failed: 0 })), { total: '', note: 'Checking 5 folders…' });
  assert.deepEqual(plain(treeChangeSummary(none, { pending: 0, failed: 1 })), { total: '', note: '1 not checked' });
  assert.deepEqual(plain(treeChangeSummary(none, { pending: 0, failed: 0 })), { total: '', note: 'No changes' });
});

test('a file inside an untracked folder is untracked too', () => {
  const o = overlay.buildIdeTreeGitOverlay([repo('/r', [{ path: 'fresh/', kind: 'untracked' }])], ['/r']);
  assert.equal(overlay.ideTreeGitLetter(o, '/r/fresh/deep/a.go'), 'U');
  assert.equal(overlay.ideTreeGitLetter(o, '/r/freshly/a.go'), null);
});
