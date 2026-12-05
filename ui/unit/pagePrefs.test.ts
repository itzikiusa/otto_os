import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { importRunes, svelteClient } from './runesHarness.ts';
import type { pagePrefs } from '../src/lib/stores/pagePrefs.svelte.ts';

const load = async (): Promise<typeof pagePrefs> =>
  (await importRunes<{ pagePrefs: typeof pagePrefs }>(new URL('../src/lib/stores/pagePrefs.svelte.ts', import.meta.url))).pagePrefs;

const defaults = ['pull', 'push', 'stash', 'pop'];

function useStorage(t: TestContext, storage: Pick<Storage, 'getItem' | 'setItem'>): void {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: storage });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'localStorage', previous);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  });
}

test('page preferences toggle actions independently and persist each page’s default view', async (t) => {
  const storage = new Map<string, string>();
  useStorage(t, {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => storage.set(key, value),
  });
  const prefs = await load();

  assert.deepEqual(prefs.pinnedActions('git', defaults), defaults);
  assert.equal(prefs.defaultView('git', 'graph'), 'graph');
  prefs.pinnedActions('git', defaults).pop();
  assert.deepEqual(prefs.pinnedActions('git', defaults), ['pull', 'push', 'stash', 'pop']);

  prefs.toggleAction('git', 'pull', defaults);
  prefs.toggleAction('git', 'fetch', defaults);
  prefs.setDefaultView('git', 'review');
  prefs.setDefaultView('workflows', 'runs');
  assert.deepEqual(prefs.pinnedActions('workflows', ['run']), ['run']);

  const reloaded = await load();
  assert.deepEqual(reloaded.pinnedActions('git', defaults), ['push', 'stash', 'pop', 'fetch']);
  assert.equal(reloaded.defaultView('git', 'graph'), 'review');
  reloaded.resetPage('git');

  const reset = await load();
  assert.deepEqual(reset.pinnedActions('git', defaults), defaults);
  assert.equal(reset.defaultView('git', 'graph'), 'graph');
  assert.equal(reset.defaultView('workflows', 'editor'), 'runs');
});

test('an empty pin selection survives reload and updates Svelte consumers', async (t) => {
  let stored: string | null = null;
  useStorage(t, {
    getItem: () => stored,
    setItem: (_: string, value: string) => { stored = value; },
  });
  const prefs = await load();
  const { effectRoot, effect, flushSync } = await svelteClient();
  const seen: string[][] = [];
  const stop = effectRoot(() => effect(() => { seen.push(prefs.pinnedActions('git', ['pull'])); }));
  try {
    flushSync();
    flushSync(() => prefs.toggleAction('git', 'pull', ['pull']));
    assert.deepEqual(seen, [['pull'], []]);
    assert.deepEqual((await load()).pinnedActions('git', ['pull']), []);
  } finally {
    stop();
  }
});

test('invalid or unavailable storage still allows changing preferences in memory', async (t) => {
  useStorage(t, {
    getItem: () => '{broken',
    setItem: () => { throw new Error('Storage unavailable'); },
  });
  const prefs = await load();
  assert.deepEqual(prefs.pinnedActions('git', defaults), defaults);
  prefs.setDefaultView('git', 'prs');
  assert.equal(prefs.defaultView('git', 'graph'), 'prs');
  prefs.resetPage('git');
  assert.equal(prefs.defaultView('git', 'graph'), 'graph');
});

test('a views-only page restores a valid default and falls back when that view is removed', async (t) => {
  const pageId = 'settings';
  const views = [{ id: 'appearance', label: 'Appearance' }, { id: 'notifications', label: 'Notifications' }];
  let stored: string | null = null;
  useStorage(t, {
    getItem: () => stored,
    setItem: (_key, value) => { stored = value; },
  });
  const prefs = await load();

  assert.equal(prefs.defaultView(pageId, 'appearance', views), 'appearance');
  prefs.setDefaultView(pageId, 'notifications');
  const reloaded = await load();
  assert.equal(reloaded.defaultView(pageId, 'appearance', views), 'notifications');
  assert.equal(reloaded.defaultView(pageId, 'appearance', views.slice(0, 1)), 'appearance');
  assert.deepEqual(JSON.parse(stored!), { settings: { view: 'notifications' } });
});

test('an actions-only page can pin from an empty toolbar and reset to its defaults', async (t) => {
  const pageId = 'toolbar';
  let stored: string | null = null;
  useStorage(t, {
    getItem: () => stored,
    setItem: (_key, value) => { stored = value; },
  });
  const prefs = await load();

  assert.deepEqual(prefs.pinnedActions(pageId), []);
  prefs.toggleAction(pageId, 'refresh');
  const reloaded = await load();
  assert.deepEqual(reloaded.pinnedActions(pageId), ['refresh']);
  assert.deepEqual(JSON.parse(stored!), { toolbar: { actions: ['refresh'] } });
  reloaded.resetPage(pageId);
  assert.deepEqual((await load()).pinnedActions(pageId), []);
});

test('Customize anchors its menu to the trigger and enables filtering for long menus', () => {
  const trigger = {};
  const items = Array.from({ length: 11 }, (_, index) => ({ label: `Action ${index + 1}` }));
  const options = { pageId: 'git' };
  const ctxMenu = {
    seq: 4,
    showAt(anchor: unknown, choices: unknown, placement: { align: string; filter: boolean }) {
      assert.equal(anchor, trigger);
      assert.equal(choices, items);
      assert.equal(placement.align, 'end');
      assert.equal(placement.filter, true);
      this.seq++;
    },
  };
  const component = new URL('../src/lib/components/CustomizeViewButton.svelte', import.meta.url);
  const handler = componentFunctions(component, ['openMenu'], {
    options,
    ctxMenu,
    menuSequence: -1,
    customizeViewItems(config: unknown) {
      assert.equal(config, options);
      return items;
    },
  });
  handler.openMenu({ currentTarget: trigger });
  assert.equal(handler.menuSequence, 5);
});
