import { test } from 'node:test';
import assert from 'node:assert/strict';
import { workspaceFolders } from '../src/shell/remoteWorkspaceLabels.ts';

const row = (id: string, name: string, root_path: string) => ({ id, name, root_path });

test('remote workspaces keep unique names uncluttered, even with a shared folder', () => {
  assert.equal(workspaceFolders([row('a', 'Design', '/tmp/work'), row('b', 'Build', '/tmp/work')]).size, 0);
});

test('a repeated name gets a short distinguishing folder, including the distinguishing parent', () => {
  const workspaces = [
    row('a', 'Design', '/work/studio/source/'),
    row('b', 'design', '/work/lab/source'),
    row('c', 'Build', '/work/lab/source'),
  ];
  const folders = workspaceFolders(workspaces);
  assert.deepEqual([...folders], [['a', 'studio/source'], ['b', 'lab/source']]);
  assert.equal(workspaceFolders([...workspaces].reverse()).get('a'), 'studio/source');
});

test('identical roots can be told apart, including workspace root itself', () => {
  const folders = workspaceFolders([row('a', 'Build', '/'), row('b', 'Build', '/')]);
  assert.equal(folders.get('a'), '/ · a');
  assert.equal(folders.get('b'), '/ · b');
});

test('duplicate paths do not expand unrelated folders or reveal the entire shared root', () => {
  const rows = [
    row('01M9TW-A-112233', 'Build', '/Users/example/projects/studio/source'),
    row('01M9TW-B-112233', 'Build', '/Users/example/projects/studio/source/'),
    row('01M9TW-C-112233', 'Build', '/Users/example/projects/lab/source'),
    row('01M9TW-D-112233', 'build ', '/Users/example/projects/model'),
  ];
  const folders = workspaceFolders(rows);
  assert.deepEqual([...folders.values()], ['studio/source · A-112233', 'studio/source · B-112233', 'lab/source', 'model']);
  assert.deepEqual(workspaceFolders([...rows].reverse()), folders);
});

test('one path can be the entire suffix of another', () => {
  const folders = workspaceFolders([row('a', 'App', '/src'), row('b', 'App', '/project/src')]);
  assert.deepEqual([...folders.values()], ['src', 'project/src']);
});
