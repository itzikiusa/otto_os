// Request tab batch-close and dirty confirmation tests (lib/stores/apiClient/tabs.svelte.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { transpileFileCached } from './sourceHarness.ts';
import { apiClientParts } from './apiClientParts.ts';
import { strictRequire } from './strictRequire.ts';
import * as loadError from '../src/lib/loadError.ts';
import { HistoryRefresh, HistoryDetail } from '../src/lib/stores/apiHistory.ts';
import * as scriptRuntime from '../src/lib/api/scripts.ts';
import * as graphqlVars from '../src/lib/api/graphqlVars.ts';
import * as secretShapes from '../src/lib/api/apiSecretShapes.ts';

interface ConfirmCall {
  message: string;
  opts?: Record<string, unknown>;
}

function setup(confirmAnswer: boolean | (() => boolean) = true) {
  const ws = { currentId: 'A' };
  const confirmCalls: ConfirmCall[] = [];
  const api: Record<string, any> = {
    get: async () => [],
    patch: async () => ({}),
    post: async () => ({}),
    long: { post: async () => ({}), get: async () => ({}) },
  };
  const parts = apiClientParts();
  const context = {
    exports: {} as Record<string, any>,
    $state: Object.assign((v: unknown) => v, { snapshot: (v: unknown) => v, raw: (v: unknown) => v }),
    $derived: (v: unknown) => v,
    crypto: { randomUUID },
    URL,
    URLSearchParams,
    AbortController,
    DOMException,
    setTimeout,
    clearTimeout,
    performance,
    encodeURIComponent,
    localStorage: { getItem() { return null; }, setItem() {} },
    require: strictRequire([
      ...parts.entries,
      ['/announce.svelte', { announce() {} }],
      ['/api/client', { api, isAbortError: () => false, newHostConfirmHost: () => null }],
      ['/workspace.svelte', { ws }],
      ['/toast.svelte', { toasts: { error() {}, success() {}, info() {} } }],
      ['/confirm.svelte', {
        confirmer: {
          ask: async (message: string, opts?: Record<string, unknown>) => {
            confirmCalls.push({ message, opts });
            return typeof confirmAnswer === 'function' ? confirmAnswer() : confirmAnswer;
          },
        },
      }],
      ['/apiHistory', { HistoryRefresh, HistoryDetail }],
      ['/apiSecretShapes', secretShapes],
      ['/scriptRunner', { runScript: async () => ({}) }],
      ['/graphqlVars', graphqlVars],
      ['/lazyModule', { announceModule() {} }],
      ['/plural', { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` }],
      ['/api/scripts', scriptRuntime],
      ['/importers', { isImportedEnvironment: () => false }],
      ['/api/types', { isSecretRef: (v: any) => !!v?.$secret }],
      ['/loadError', loadError],
    ]),
  };
  parts.load(context);
  transpileFileCached(new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url)).runInNewContext(context);
  return { v: context.exports.apiClient, confirmCalls };
}

test('closeOtherTabs closes clean tabs without prompting and focuses the kept tab', async () => {
  const { v, confirmCalls } = setup(true);
  v.openTab();
  v.openTab();
  const keepId = v.tabs[1].tabId;

  const closed = await v.closeOtherTabs(1);
  assert.equal(closed, true);
  assert.equal(confirmCalls.length, 0);
  assert.equal(v.tabs.length, 1);
  assert.equal(v.tabs[0].tabId, keepId);
  assert.equal(v.activeTab, 0);
});

test('closeOtherTabs summarizes multiple dirty tabs in a single confirmation modal', async () => {
  const { v, confirmCalls } = setup(true);
  v.draft = { ...v.draft, name: 'First', url: 'https://a.test' };
  v.openTab();
  v.draft = { ...v.draft, name: 'KeepMe', url: 'https://keep.test' };
  v.openTab();
  v.draft = { ...v.draft, name: 'Third', url: 'https://c.test' };
  v.openTab();
  v.draft = { ...v.draft, name: 'Fourth', url: 'https://d.test' };

  const closed = await v.closeOtherTabs(1);
  assert.equal(closed, true);
  // One single batched confirmation for all 3 dirty tabs (never 3 separate dialogs).
  assert.equal(confirmCalls.length, 1);
  assert.match(confirmCalls[0].message, /3 tabs have unsaved changes/);
  assert.match(confirmCalls[0].message, /First/);
  assert.match(confirmCalls[0].message, /Third/);
  assert.match(confirmCalls[0].message, /Fourth/);
  assert.equal(confirmCalls[0].opts?.danger, true);
  assert.equal(v.tabs.length, 1);
  assert.equal(v.tabs[0].name, 'KeepMe');
});

test('closeTabsToRight respects cancellation and keeps all tabs intact', async () => {
  const { v, confirmCalls } = setup(false);
  v.draft = { ...v.draft, name: 'A', url: 'https://a.test' };
  v.openTab();
  v.draft = { ...v.draft, name: 'B', url: 'https://b.test' };
  v.openTab();
  v.draft = { ...v.draft, name: 'C', url: 'https://c.test' };

  const closed = await v.closeTabsToRight(0);
  assert.equal(closed, false);
  assert.equal(confirmCalls.length, 1);
  assert.match(confirmCalls[0].message, /2 tabs have unsaved changes/);
  assert.equal(v.tabs.length, 3);
});

test('closeTabsToRight removes only right-hand tabs and preserves active tab on the left', async () => {
  const { v, confirmCalls } = setup(true);
  v.draft = { ...v.draft, name: 'A' };
  v.openTab();
  v.draft = { ...v.draft, name: 'B' };
  v.openTab();
  v.draft = { ...v.draft, name: 'C', url: 'https://c.test' };
  v.openTab();
  v.draft = { ...v.draft, name: 'D', url: 'https://d.test' };
  v.switchTab(0);

  const closed = await v.closeTabsToRight(1);
  assert.equal(closed, true);
  assert.equal(confirmCalls.length, 1);
  assert.deepEqual(Array.from(v.tabs, (t: any) => t.name), ['A', 'B']);
  assert.equal(v.activeTab, 0);
});

test('closeAllTabs prompts once for all dirty tabs and resets to one clean blank tab', async () => {
  const { v, confirmCalls } = setup(true);
  v.draft = { ...v.draft, name: 'One', url: 'https://one.test' };
  v.openTab();
  v.draft = { ...v.draft, name: 'Two', url: 'https://two.test' };
  const ctrl = new AbortController();
  v.tabSet.patchSlot(v.tabs[0].tabId, { ctrl, sending: true });

  const closed = await v.closeAllTabs();
  assert.equal(closed, true);
  assert.equal(confirmCalls.length, 1);
  assert.match(confirmCalls[0].message, /2 tabs have unsaved changes/);
  assert.equal(ctrl.signal.aborted, true);
  assert.equal(v.tabs.length, 1);
  assert.equal(v.tabs[0].url, '');
  assert.equal(v.activeTab, 0);
});

test('duplicateDraft(source) duplicates an inactive tab without mutating the active tab', () => {
  const { v } = setup(true);
  v.draft = { ...v.draft, name: 'Alpha', url: 'https://alpha.test', method: 'POST' };
  v.openTab();
  v.draft = { ...v.draft, name: 'Beta', url: 'https://beta.test', method: 'GET' };

  v.duplicateDraft(v.tabs[0]);
  assert.equal(v.tabs.length, 3);
  assert.equal(v.draft.name, 'Alpha copy');
  assert.equal(v.draft.url, 'https://alpha.test');
  assert.equal(v.draft.method, 'POST');
});

test('oversized (>200 KB) tab bodies never silently restore as runnable empty bodies (UX #75)', () => {
  const storage = new Map<string, string>();
  const ws = { currentId: 'A' };
  const parts = apiClientParts();
  const makeStore = () => {
    const context = {
      exports: {} as Record<string, any>,
      $state: Object.assign((v: unknown) => v, { snapshot: (v: unknown) => v, raw: (v: unknown) => v }),
      $derived: (v: unknown) => v,
      crypto: { randomUUID },
      URL,
      URLSearchParams,
      AbortController,
      DOMException,
      setTimeout,
      clearTimeout,
      performance,
      encodeURIComponent,
      localStorage: {
        getItem: (k: string) => storage.get(k) ?? null,
        setItem: (k: string, val: string) => void storage.set(k, val),
      },
      require: strictRequire([
        ...parts.entries,
        ['/announce.svelte', { announce() {} }],
        ['/api/client', { api: { get: async () => [], patch: async () => ({}), post: async () => ({}), long: { post: async () => ({}), get: async () => ({}) } }, isAbortError: () => false, newHostConfirmHost: () => null }],
        ['/workspace.svelte', { ws }],
        ['/toast.svelte', { toasts: { error() {}, success() {}, info() {} } }],
        ['/confirm.svelte', { confirmer: { ask: async () => true } }],
        ['/apiHistory', { HistoryRefresh, HistoryDetail }],
        ['/apiSecretShapes', secretShapes],
        ['/scriptRunner', { runScript: async () => ({}) }],
        ['/graphqlVars', graphqlVars],
        ['/lazyModule', { announceModule() {} }],
        ['/plural', { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` }],
        ['/api/scripts', scriptRuntime],
        ['/importers', { isImportedEnvironment: () => false }],
        ['/api/types', { isSecretRef: (v: any) => !!v?.$secret }],
        ['/loadError', loadError],
      ]),
    };
    parts.load(context);
    transpileFileCached(new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url)).runInNewContext(context);
    return context.exports.apiClient;
  };

  const bigBody = 'x'.repeat(210_000);
  const store1 = makeStore();
  store1.tabSet.swapTo('A');
  store1.draft = { ...store1.draft, method: 'POST', url: 'https://big.test', body_mode: 'raw', body: bigBody };
  // Same-session workspace swap A -> B -> A preserves the full body seamlessly.
  ws.currentId = 'B';
  store1.tabSet.swapTo('B');
  ws.currentId = 'A';
  store1.tabSet.swapTo('A');
  assert.equal(store1.draft.body.length, bigBody.length);
  assert.equal(store1.replayIssue(), null);

  // Cold restart (fresh store reading localStorage only): never silently runnable with empty body.
  const store2 = makeStore();
  store2.tabSet.swapTo('A');
  assert.equal(store2.draft.body, '');
  assert.match(store2.replayIssue() ?? '', /200 KB/);
});

test('matching requests identify their safe destination in the preview, including address templates', async () => {
  const { v, confirmCalls } = setup(false);
  v.draft = { ...v.draft, name: 'Health check', url: 'https://private:password@staging.invalid:4040/status?token=secret#hidden' };
  v.openTab();
  v.draft = { ...v.draft, name: 'Health check', url: '{{production}}/status?token=private' };
  v.openTab();
  v.draft = { ...v.draft, name: 'Health check', method: 'POST', url: 'https://single.invalid/status' };
  assert.doesNotMatch(v.tabLabel(v.draft), /single/);
  assert.equal(await v.closeAllTabs(), false);
  assert.match(confirmCalls[0].message, /Health check · GET \/status · staging.invalid:4040/);
  assert.match(confirmCalls[0].message, /Health check · GET \/status · \{\{production\}\}/);
  assert.doesNotMatch(confirmCalls[0].message, /private|password|secret|hidden|token/);
});

test('a fresh request with only editor choices is kept when opening a different request', async () => {
  for (const edit of [{ name: 'Health check' }, { method: 'POST' }, { body_mode: 'json' }, { ssh_connection_id: 'tunnel' }]) {
    const { v, confirmCalls } = setup(false);
    v.draft = { ...v.draft, ...edit };
    const first = v.draft;
    v.loadRequestIntoDraft({ ...first, name: 'Saved', id: 'saved', url: 'https://example.test' });
    assert.equal(v.tabs[0], first, JSON.stringify(edit));
    assert.equal(await v.closeOtherTabs(1), false);
    assert.equal(confirmCalls.length, 1);
  }
});

test('closing restored tabs protects edits while their full saved rows are unavailable', async () => {
  const { v, confirmCalls } = setup(false);
  v.requests = [{ id: 'pending', name: 'Saved' }];
  v.draft = { ...v.draft, name: 'Saved', requestId: 'pending', body: 'local edit' };
  assert.equal(await v.closeAllTabs(), false);
  assert.equal(confirmCalls.length, 1);
  assert.equal(v.draft.body, 'local edit');
});

test('opening a request with reordered extras or provenance is clean until edited', async () => {
  const { v, confirmCalls } = setup(false);
  v.loadRequestIntoDraft({ ...v.draft, name: 'Saved', id: 'saved', url: 'https://example.test',
    extras: { agent: { session_id: 'agent' }, docs_md: 'Intro', scripts: { post: 'test()', pre: 'setup()' }, v: 1 } });
  assert.equal(v.isDirty(v.draft), false);
  v.draft = { ...v.draft, post_response_script: '' };
  assert.equal(await v.closeAllTabs(), false);
  assert.equal(confirmCalls.length, 1);
});

test('a pending batch discard does not cover new edits in a previously blank tab', async () => {
  const {v} = setup();
  v.draft = {...v.draft,body:'before'};
  v.openTab();
  const pending = v.closeAllTabs();
  v.draft = {...v.draft,body:'new edit'};
  assert.equal(await pending,false);
  assert.equal(v.draft.body,'new edit');
});

test('a stale close index cannot erase the last remaining draft', () => {
  const {v} = setup();
  v.draft = {...v.draft,body:'keep'};
  v.closeTab(2);
  assert.equal(v.draft.body,'keep');
});
