// The Browser page follows tabs, marks, saved sign-ins, engine settings,
// bookmarks and simulators changed elsewhere (audit C 59 to 62 and 65).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadErrorText } from '../src/lib/loadError.ts';

const tab = (id: string, url = `https://${id}.test`) => ({ id, url, title: id, mode: 'reader' });
function fixture(rows: { tabs: unknown[]; marks: unknown[]; fail?: boolean }) {
  const { browser } = loadSource(new URL('../src/lib/stores/browser.svelte.ts', import.meta.url), {
    '../loadError': { loadErrorText }, '../nativeBrowser': { nativeBrowserAvailable: false },
    './browserLive.svelte': { browserLive: {} }, '../lazyModule': { announceModule() {} }, '../id': { newId: () => 'id' }, './pagePrefs.svelte': { pagePrefs: { defaultView: (_page: string, fallback: string) => fallback } },
    '../api/browser': {
      listTabs: async () => { assert.equal(browser.loadingTabs, false); if (rows.fail) throw new Error('offline'); return rows.tabs; },
      listAnnotations: async () => { if (rows.fail) throw new Error('offline'); return rows.marks; },
      getPage: async (_: string, url: string) => ({ url, title: url, markdown: '' }),
    },
  });
  browser.wsId = 'ws';
  browser.tabs = [tab('a'), tab('b'), tab('c')];
  browser.activeId = 'b';
  browser.annotations = [{ id: 'm1', url: 'https://b.test' }];
  return browser;
}

test('a tab closed elsewhere leaves the strip and the open tab stays open', async () => {
  const browser = fixture({ tabs: [tab('b'), tab('c')], marks: [{ id: 'm1', url: 'https://b.test' }] });
  await browser.loadAnnotations('https://b.test');
  const { annotations } = browser;
  const [, open] = browser.tabs;
  await browser.sync();
  assert.equal(browser.tabs.map((t: { id: string }) => t.id).join(''), 'bc');
  assert.equal(browser.activeId, 'b');
  assert.equal(browser.tabs[0], open, 'an unchanged tab keeps its identity');
  assert.equal(browser.annotations, annotations);
});

test('the open tab closed elsewhere hands over to the one in its place', async () => {
  const browser = fixture({ tabs: [tab('a'), tab('c')], marks: [] });
  await browser.sync();
  assert.equal(browser.activeId, 'c');
});

test('marks of the open page changed elsewhere show', async () => {
  const browser = fixture({ tabs: [tab('a'), tab('b'), tab('c')], marks: [{ id: 'm2', url: 'https://b.test' }] });
  await browser.sync();
  assert.equal(browser.annotations.map((m: { id: string }) => m.id).join(), 'm2');
});

test('a failed background read keeps tabs and marks and shows no error', async () => {
  const browser = fixture({ tabs: [], marks: [], fail: true });
  await browser.sync();
  assert.equal(browser.tabs.length, 3);
  assert.equal(browser.annotations.length, 1);
  assert.equal(browser.tabsError, '');
  assert.equal(browser.annotationsError, '');
});

test('engine settings changed elsewhere show with no loading state; a failure keeps them', async () => {
  let next: unknown = { builds: [], settings: { headed: true }, install: null, platform_supported: true, sessions: 2 };
  const { browserLive } = loadSource(new URL('../src/lib/stores/browserLive.svelte.ts', import.meta.url), {
    '../api/browserLive': { liveStatus: async () => { assert.equal(browserLive.loading, false); if (!next) throw new Error('offline'); return next; } },
    '../live': { appLive: { connected: () => true } }, '../api/client': { ApiError: class extends Error {} },
    '../loadError': { loadErrorText: String }, '../nativeBrowser': { nativeBrowserAvailable: false }, '../lazyModule': { announceModule() {} }, '../id': { newId: () => 'id' }, './pagePrefs.svelte': { pagePrefs: { defaultView: (_page: string, fallback: string) => fallback } },
  });
  await browserLive.sync();
  assert.equal(browserLive.status, null, 'nothing shown yet: the page loads it itself');
  browserLive.status = { builds: [], settings: { headed: false }, install: null, platform_supported: true, sessions: 0 };
  await browserLive.sync();
  assert.equal(browserLive.status.settings.headed, true);
  assert.equal(browserLive.status.sessions, 2);
  next = null;
  await browserLive.sync();
  assert.equal(browserLive.status.sessions, 2);
  assert.equal(browserLive.loadError, '');
});

test('saved sign-ins re-read quietly and survive a failure', async () => {
  let fail = false;
  const s = componentFunctions(new URL('../src/modules/browser/CredentialsPanel.svelte', import.meta.url), ['load'], {
    workspaceId: 'ws', loadSeq: 0, loading: false, loadError: '', creds: [{ id: 'a' }], loadErrorText: String,
    browserApi: { listCredentials: async () => { assert.equal(s.loading, false); if (fail) throw new Error('offline'); return [{ id: 'a' }, { id: 'b' }]; } },
  });
  await s.load('ws', true);
  assert.equal(s.creds.length, 2);
  fail = true;
  await s.load('ws', true);
  assert.equal(s.creds.length, 2);
  assert.equal(s.loadError, '');
});

test('a bookmark saved in another window of this browser shows', () => {
  const data = new Map<string, string>();
  let fire: (e: { key: string | null }) => void = () => {};
  const { browserBookmarks: bookmarks } = loadSource(new URL('../src/modules/browser/bookmarks.svelte.ts', import.meta.url), {
    '../../lib/safeJson.ts': { safeJsonParse: (raw: string) => JSON.parse(raw) },
  }, {
    localStorage: { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => data.set(k, v) },
    window: { addEventListener: (_: string, fn: typeof fire) => { fire = fn; } }, URL,
  });
  bookmarks.load('ws');
  assert.equal(bookmarks.items.length, 0);
  data.set('otto_browser_bookmarks_ws', JSON.stringify([{ url: 'https://a.test/', title: 'A', addedAt: '' }]));
  fire({ key: 'something_else' });
  assert.equal(bookmarks.items.length, 0);
  fire({ key: 'otto_browser_bookmarks_ws' });
  assert.equal(bookmarks.items.length, 1);
});

test('the simulator list follows the local tools quietly, and waits for an action in flight', async () => {
  let devices = [{ id: 'd1', state: 'booted' }];
  let reads = 0;
  let fail = false;
  const s = componentFunctions(new URL('../src/modules/browser/simulators/SimulatorPanel.svelte', import.meta.url), ['sync'], {
    loading: false, busyId: null as string | null, loadSeq: 1, devices: [{ id: 'd1', state: 'shutdown' }], status: null, platformErrors: {}, error: '',
    simInstaller: { running: false, load: async () => {} },
    simulatorsApi: { devices: async () => { reads++; assert.equal(s.loading, false); if (fail) throw new Error('offline'); return { devices, status: { ios: {} } }; } },
  });
  assert.equal(await s.sync(), true);
  assert.equal(s.devices[0].state, 'booted');
  const shown = s.devices;
  assert.equal(await s.sync(), true);
  assert.equal(s.devices, shown, 'no change, no re-render');
  fail = true;
  assert.equal(await s.sync(), false, 'a failure backs the poll off');
  assert.equal(s.devices, shown);
  assert.equal(s.error, '');
  s.busyId = 'd1';
  await s.sync();
  assert.equal(reads, 3);
});
