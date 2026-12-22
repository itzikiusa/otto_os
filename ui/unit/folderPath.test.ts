// A path typed or pasted into the folder picker or Factory's repository search.
import assert from 'node:assert/strict';
import test from 'node:test';
import { checkPath, pathProblem, typedPath } from '../src/lib/folderPath.ts';
import { checkPlace, PLAIN_FOLDER } from '../src/modules/factory/setup/placeCheck.ts';

test('what counts as a path, however it was copied', () => {
  assert.equal(typedPath(' /Users/me/code/api/ '), '/Users/me/code/api');
  assert.equal(typedPath('~/code'), '~/code');
  assert.equal(typedPath('~'), '~');
  assert.equal(typedPath("'/Users/me/My Files'"), '/Users/me/My Files');
  assert.equal(typedPath('/Users/me/My\\ Files'), '/Users/me/My Files');
  assert.equal(typedPath('file:///Users/me/My%20Files'), '/Users/me/My Files');
  assert.equal(typedPath('/a/../b//c'), '/b/c');
  for (const words of ['api', 'south/api', 'https://x.test/a', '~other', '']) assert.equal(typedPath(words), null, words);
  assert.equal(typedPath('src/api', '/Users/me'), '/Users/me/src/api');
  assert.equal(typedPath('../x', '/Users/me'), '/Users/x');
  assert.equal(typedPath('api', '/Users/me'), null);
});

const fail = (status: number, message: string) => Promise.reject(Object.assign(new Error(message), { status }));
const stat = (over: object) => ({ exists: true, path: '/r', is_dir: true, is_git_repo: true, ...over });
const preview = (worktrees: number, warnings: string[] = []) => ({ limits: { worktrees }, warnings }) as never;

test('missing, a file, not allowed and a failed check are four messages', async () => {
  const say = async (get: () => Promise<unknown>) => pathProblem(await checkPath('/r', get));
  const all = [
    await say(async () => stat({ exists: false })),
    await say(async () => stat({ is_dir: false })),
    await say(() => fail(403, 'forbidden: /r holds credentials')),
    await say(() => fail(502, 'timed out')),
  ];
  assert.equal(new Set(all).size, 4);
  assert.match(all[0]!, /does not exist/);
  assert.match(all[2]!, /^Not allowed: \/r holds credentials\.$/);
  assert.equal(await say(async () => stat({})), null);
});

test('a place: its own repository, part of one, repositories in it, no Git at all, refused', async () => {
  const at = (s: object, p: () => Promise<never>) => checkPlace('/r', { get: async () => stat(s), preview: p });
  assert.deepEqual(await at({}, async () => preview(3)), { path: '/r', usable: true, kind: 'git', words: 'A Git repository.' });
  assert.equal((await at({ is_git_repo: false }, async () => preview(3))).kind, 'inside');
  const plain = await at({ is_git_repo: false }, async () => preview(0, ['This folder is not in Git: …']));
  assert.deepEqual([plain.usable, plain.kind, plain.words], [true, 'plain', PLAIN_FOLDER]);
  assert.equal((await at({ is_git_repo: false }, async () => preview(3, ['This folder is not a Git repository but holds 2 repositories; the run works on its own branch in each']))).kind, 'holds');
  const refused = await at({}, () => fail(403, '/r is not one project; pick a folder inside it') as never);
  assert.deepEqual([refused.usable, refused.words], [false, 'Not allowed: /r is not one project; pick a folder inside it.']);
  // The question failing says nothing about the folder.
  assert.equal((await at({}, () => fail(502, 'x') as never)).usable, true);
  assert.equal((await checkPlace('/r', { get: async () => stat({ exists: false }), preview: async () => { throw new Error('not asked'); } })).kind, 'missing');
});
