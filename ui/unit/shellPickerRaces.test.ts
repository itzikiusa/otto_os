import assert from 'node:assert/strict';
import test from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { emptyHistory, parseShortcuts, rememberFolder, settleFolder, toggleFavorite } from '../src/lib/components/folderNavigation.ts';

function picker() {
  const browse = deferred<{ path: string }>();
  const stored = { favorites: [] as string[], recents: [] as string[] };
  const c = componentFunctions(new URL('../src/lib/components/FolderPicker.svelte', import.meta.url),
    ['load', 'favoriteCurrent', 'setFavorite', 'updateShortcuts'], {
      gridElement: null, filter: 'old', chosen: null, files: false, requestSeq: 0, requestController: null,
      view: { path: '/one' }, loading: false, error: null, storageKey: 'test', lastAttempt: null,
      localStorage: {
        getItem: () => JSON.stringify(stored),
        setItem: (_key: string, raw: string) => Object.assign(stored, JSON.parse(raw)),
      },
      shortcuts: parseShortcuts(null), history: emptyHistory(), crumbsElement: null,
      tick: async () => {}, AbortController, settleFolder, parseShortcuts, rememberFolder, toggleFavorite,
      api: { get: () => browse.promise }, formatBrowseError: String,
    });
  return { c, browse, stored };
}

test('folder listing clears the previous filter but preserves typing while browsing', async () => {
  for (const edit of [false, true]) {
    const { c, browse } = picker();
    const opening = c.load('/two');
    if (edit) c.filter = 'src';
    browse.resolve({ path: '/two' });
    await opening;
    assert.equal(c.view.path, '/two');
    assert.equal(c.filter, edit ? 'src' : '');
  }
});

test('two windows choosing Add favorite before storage sync do not remove the folder', () => {
  const { c, stored } = picker();
  stored.favorites.push('/other', '/one');
  c.favoriteCurrent();
  assert.deepEqual([...stored.favorites], ['/other', '/one']);
  stored.favorites = ['/other'];
  c.favoriteCurrent();
  assert.deepEqual([...stored.favorites], ['/other']);
});

function tasksDialog() {
  const read = deferred<{ id: string }[]>();
  const links = [{ id: 'link' }];
  const tasks = [{ id: 'first', links }, { id: 'second', links: [] }];
  const saved = { raw: 'original', tasks };
  const access = deferred<void>();
  const opened: string[] = [];
  const ctx = componentFunctions(new URL('../src/shell/WorkspaceTasks.svelte', import.meta.url), ['reload', 'open'], {
    snapshot: saved, tasks, scope: {}, loading: false, busy: false, links: [], includeTabs: false,
    selected: '', error: '', current: () => true, currentLinks: () => read.promise, readTasks: () => saved,
    linkIdentity: (item: { id: string }) => item.id, close() {},
    openTaskLink: async (_scope: unknown, item: { id: string }, _links: unknown, current: () => boolean) => {
      await access.promise;
      if (!current()) return false;
      opened.push(item.id);
      return true;
    },
  });
  return { ctx, read, access, opened, saved, links, tasks };
}

test('late item matching never resets the saved task chosen during loading', async () => {
  for (const manual of [true, false]) {
    const { ctx, read, links } = tasksDialog();
    const work = ctx.reload();
    if (manual) ctx.selected = 'second';
    read.resolve(links);
    await work;
    assert.equal(ctx.selected, manual ? 'second' : 'first');
  }
});

test('a saved link removed during the access check is not opened', async () => {
  const { ctx, access, opened, saved, links, tasks } = tasksDialog();
  const work = ctx.open(tasks[0], links[0]);
  Object.assign(ctx, { readTasks: () => ({ ...saved, raw: 'updated' }) });
  access.resolve();
  await work;
  assert.deepEqual(opened, []);
  assert.match(ctx.error, /saved task changed/i);
  assert.equal(ctx.busy, false);
});
