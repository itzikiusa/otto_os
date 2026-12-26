// Private tabs and tabs a page opened for itself live in this window only: the
// daemon, other windows, agents and the disk never hear of a private one.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

type Tab = { id: string; url: string; title: string; mode: string; private?: boolean; local?: boolean };
const row = (id: string, url = `https://${id}.test`): Tab => ({ id, url, title: id, mode: 'live' });

function fixture(rows: Record<string, Tab[]> = { ws: [] }) {
  const calls: string[] = [];
  const stored = new Map<string, string>();
  const localStorage = {
    getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => { stored.set(k, v); }, removeItem: (k: string) => { stored.delete(k); },
  };
  let n = 0;
  const { browser } = loadSource(new URL('../src/lib/stores/browser.svelte.ts', import.meta.url), {
    '../loadError': { loadErrorText: String }, '../nativeBrowser': { nativeBrowserAvailable: true },
    './browserLive.svelte': { browserLive: { renderer: 'native' } }, '../lazyModule': { announceModule() {} },
    '../id': { newId: () => String(++n) }, './pagePrefs.svelte': { pagePrefs: { defaultView: (_p: string, d: string) => d } },
    '../api/browser': new Proxy({}, { get: (_t, name: string) => async (...args: unknown[]) => {
      calls.push(`${name} ${JSON.stringify(args)}`);
      if (name === 'listTabs') return rows[args[0] as string] ?? [];
      if (name === 'listAnnotations') return [];
      if (name === 'createTab') return { ...row(`t${++n}`, args[1] as string), workspace_id: args[0] };
      if (name === 'navigateTab') return { ...row(args[0] as string), ...(args[1] as object) };
      return undefined;
    } }),
  }, { localStorage });
  return { browser, calls, stored };
}

test('nothing about a private tab reaches the daemon or the disk', async () => {
  const { browser, calls, stored } = fixture();
  await browser.loadTabs('ws');
  const tab = browser.openPrivateTab('https://secret.test/a');
  assert.equal(browser.activeId, tab.id);
  browser.trackLiveNav(tab.id, 'https://secret.test/b', 'Secret');
  assert.equal(browser.activeTab.url, 'https://secret.test/b');
  await browser.navigate('https://secret.test/c');
  assert.equal(browser.activeTab.url, 'https://secret.test/c');
  await browser.loadAnnotations('https://secret.test/c');
  await browser.closeTab(tab.id);
  assert.equal(browser.tabs.length, 0);
  await new Promise((r) => setTimeout(r, 1200)); // past the timer that remembers addresses
  assert.equal(calls.filter((c) => c.includes('secret')).join(), '');
  assert.equal(calls.filter((c) => c.includes(tab.id)).join(), '');
  assert.equal([...stored.values()].join().includes('secret'), false);
});

test('a private tab survives a refresh and a visit to another workspace, in its own only', async () => {
  const { browser } = fixture({ ws: [row('a')], other: [row('b')] });
  await browser.loadTabs('ws');
  const tab = browser.openPrivateTab('https://secret.test/');
  await browser.sync();
  assert.equal(browser.tabs.map((t: Tab) => t.id).join(), `a,${tab.id}`);
  await browser.loadTabs('other');
  assert.equal(browser.tabs.map((t: Tab) => t.id).join(), 'b');
  await browser.loadTabs('ws');
  assert.equal(browser.tabs.map((t: Tab) => t.id).join(), `a,${tab.id}`);
});

test('a window opened by a page of another workspace waits there', async () => {
  const { browser, calls } = fixture({ ws: [row('a')], other: [] });
  await browser.loadTabs('ws');
  browser.adoptTab({ id: 'pop', workspace_id: 'other', url: 'https://login.test/', private: false });
  assert.equal(browser.tabs.map((t: Tab) => t.id).join(), 'a');
  await browser.loadTabs('other');
  assert.equal(browser.tabs.map((t: Tab) => t.id).join(), 'pop');
  assert.equal(calls.some((c) => c.startsWith('createTab')), false);
});

test('after a restart a live tab opens where the person left it, unless it moved elsewhere since', async () => {
  const first = fixture({ ws: [row('a'), row('b')] });
  await first.browser.loadTabs('ws');
  first.browser.trackLiveNav('a', 'https://a.test/deep/page', 'Deep page');
  first.browser.trackLiveNav('b', 'https://b.test/other', 'Other');
  await new Promise((r) => setTimeout(r, 1200));
  const kept = first.stored;
  assert.ok([...kept.values()].join().includes('deep/page'));
  const next = fixture({ ws: [row('a'), row('b', 'https://b.test/moved-by-another-window')] });
  for (const [k, v] of kept) next.stored.set(k, v);
  await next.browser.loadTabs('ws');
  assert.equal(next.browser.tabs.map((t: Tab) => t.url).join(' '), 'https://a.test/deep/page https://b.test/moved-by-another-window');
});

test('a login typed in an address stays out of the daemon, the strip and the disk', async () => {
  const { browser, calls, stored } = fixture({ ws: [row('a')] });
  await browser.loadTabs('ws');
  const full = 'https://sam:hunter2@new.test/';
  const tab = await browser.openLiveTab(full);
  await browser.navigate('https://sam:hunter2@next.test/');
  assert.equal(browser.logins.take(tab.id, 'https://next.test/'), 'https://sam:hunter2@next.test/', 'only the web view gets it');
  const secret = browser.openPrivateTab(full);
  assert.equal(secret.url, 'https://new.test/');
  // Even if a page's own address came with one.
  browser.trackLiveNav('a', 'https://sam:hunter2@a.test/deep');
  await new Promise((r) => setTimeout(r, 1200));
  assert.ok([...stored.values()].join().includes('a.test/deep'));
  assert.equal([...stored.values(), ...calls, ...browser.tabs.map((t: Tab) => t.title)].join().includes('hunter2'), false);
});

test('agents neither see nor move a private tab', async () => {
  const { browser, calls } = fixture({ ws: [row('a')] });
  await browser.loadTabs('ws');
  const secret = browser.openPrivateTab('https://secret.test/');
  let commands: Record<string, (args: object, ctx: object) => Promise<unknown>> = {};
  let state: () => { active_tab: unknown; tabs: number } = () => { throw new Error('not registered'); };
  class UiCommandError extends Error { code: string; constructor(code: string, message: string) { super(message); this.code = code; } }
  loadSource(new URL('../src/lib/uiCommands/browser.ts', import.meta.url), {
    '../uiCommands': { registerUiCommands: (_m: string, c: typeof commands) => { commands = c; }, registerUiState: (_m: string, s: typeof state) => { state = s; }, UiCommandError, whenMounted: async () => undefined },
    '../stores/browser.svelte': { browser }, '../browserSelector': { buildSelector: () => '' }, '../stores/workspace.svelte': { ws: { currentId: 'ws' } },
    '../api/browser': {}, './pagePort': { asUiError: (e: unknown) => e, capList: (l: unknown) => l, highlightWhenReady: async () => undefined, waitFor: async () => undefined },
  });
  const ctx = { signal: new AbortController().signal };
  assert.equal(JSON.stringify([state(), await commands.browser_state({}, ctx)]).includes('secret'), false);
  assert.equal(state().tabs, 1);
  assert.equal(state().active_tab, null);
  const refused = (e: unknown): boolean => (e as UiCommandError).code === 'not_found';
  await assert.rejects(commands.browser_navigate({ url: 'https://x.test' }, ctx), refused);
  await assert.rejects(commands.browser_navigate({ tab_id: secret.id, url: 'https://x.test' }, ctx), refused);
  await assert.rejects(commands.browser_select_tab({ tab_id: secret.id }, ctx), refused);
  await assert.rejects(commands.browser_get_page({}, ctx), refused);
  assert.equal(browser.activeTab.url, 'https://secret.test/');
  assert.equal(calls.some((c) => c.startsWith('navigateTab')), false);
});
