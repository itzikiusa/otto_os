import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { loadErrorText } from '../src/lib/loadError.ts';

function fixture(summarize: (...args: any[]) => Promise<unknown>) {
  const { browser } = loadSource(new URL('../src/lib/stores/browser.svelte.ts', import.meta.url), {
    '../loadError': { loadErrorText }, '../api/browser': {
      summarize, listTabs: async (ws: string) => [{ id: `${ws}-tab`, url: 'https://example.test', mode: 'reader' }],
      getPage: async (_ws: string, url: string) => ({ url, title: url, markdown: '' }),
      listAnnotations: async () => [],
    },
    '../nativeBrowser': { nativeBrowserAvailable: false }, './browserLive.svelte': { browserLive: {} },
    '../lazyModule': { announceModule() {} }, '../id': { newId: () => 'id' }, './pagePrefs.svelte': { pagePrefs: { defaultView: (_page: string, fallback: string) => fallback } },
  });
  return browser;
}

for (const transition of ['workspace', 'tab', 'leave-and-return']) {
  test(`summary cannot cross a ${transition} transition even at the same URL`, async () => {
    const result = deferred<unknown>();
    const browser = fixture(() => result.promise);
    await browser.loadTabs('A');
    const pending = browser.runSummarize('https://example.test');
    if (transition === 'workspace') await browser.loadTabs('B');
    else {
      browser.tabs.push({ id: 'other', url: 'https://example.test', mode: 'live' });
      browser.select('other');
      if (transition === 'leave-and-return') browser.select('A-tab');
    }
    result.resolve({ summary: 'Old page summary' });
    await pending;
    assert.equal(browser.summary, '');
  });
}

test('superseding a summary aborts its request and preserves the current busy state', async () => {
  const first = deferred<unknown>(), second = deferred<unknown>();
  const signals: AbortSignal[] = [];
  const browser = fixture((_ws, _url, signal) => { signals.push(signal); return signals.length === 1 ? first.promise : second.promise; });
  await browser.loadTabs('A');
  const a = browser.runSummarize('https://example.test');
  const b = browser.runSummarize('https://example.test');
  const aborted = signals[0].aborted;
  first.resolve({ summary: 'Old' }); await a;
  const stillBusy = browser.summarizing;
  const oldShown = browser.summary;
  second.resolve({ summary: 'Current' }); await b;
  assert.equal(aborted, true);
  assert.equal(stillBusy, true);
  assert.equal(oldShown, '');
  assert.equal(browser.summary, 'Current');
  assert.equal(browser.summarizing, false);
});

test('deselect clears reader loading and error state immediately', async () => {
  const browser = fixture(async () => ({ summary: '' }));
  await browser.loadTabs('A');
  browser.loadingPage = true; browser.pageError = 'Old error';
  browser.deselect();
  assert.equal(browser.loadingPage, false);
  assert.equal(browser.pageError, '');
});

test('summary retains fetch provenance and clears it when leaving the page', async () => {
  const browser = fixture(async () => ({ summary: 'Draft', engine: 'plain-fetch', degraded: true }));
  await browser.loadTabs('A');
  await browser.runSummarize('https://example.test');
  assert.equal(browser.summaryEngine, 'plain-fetch');
  assert.equal(browser.summaryDegraded, true);
  browser.deselect();
  assert.equal(browser.summary, '');
  assert.equal(browser.summaryEngine, '');
  assert.equal(browser.summaryDegraded, false);
});

test('finishing an address-bar navigation cannot clear a summary from another tab', async () => {
  const old = deferred<void>();
  const browser = fixture(async () => ({ summary: 'Summary B' }));
  await browser.loadTabs('A');
  browser.navigate = () => old.promise;
  const view = componentFunctions(new URL('../src/modules/browser/BrowserView.svelte', import.meta.url), ['go'], {
    browser, URL, urlInput: 'https://next.test', activeLive: null, startLive: false, privateDraft: false, recordReaderVisit() {}, withoutLogin: (url: string) => url,
  });
  const opening = view.go();
  browser.tabs.push({ id: 'B', url: 'https://other.test', mode: 'reader' });
  browser.select('B');
  await browser.runSummarize('https://other.test');
  old.resolve();
  await opening;
  assert.equal(browser.summary, 'Summary B');
});
