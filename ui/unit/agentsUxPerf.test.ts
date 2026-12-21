import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { buildRepoPathMap, findRepoByPath, nextNeedsYouSession } from '../src/modules/agents/agentsInbox.ts';
import { KEYMAP } from '../src/lib/shortcutSheet.ts';
import { keyContext, installKeyMap, routeFind } from '../src/lib/keys.ts';
import type { Repo, Session } from '../src/lib/api/types';

function makeSession(id: string, workspace_id: string, title = `Session ${id}`, extra: Partial<Session> = {}): Session {
  return {
    id,
    workspace_id,
    kind: 'agent',
    provider: 'claude',
    title,
    status: 'idle',
    cwd: `/work/${id}`,
    provider_session_id: null,
    connection_id: null,
    created_by: 'u1',
    created_at: '2026-11-24T00:00:00Z',
    last_active_at: '2026-11-24T00:00:00Z',
    archived: false,
    meta: {},
    ...extra,
  } as unknown as Session;
}

function makeWorkspaceHarness(routerModule = 'agents') {
  const posts: string[] = [];
  const dels: string[] = [];
  const navs: string[] = [];
  const asks: string[] = [];
  const chooses: string[] = [];
  let splitCount = 0;
  let closeTabPref: 'ask' | 'archive' | 'delete' = 'ask';
  const router = {
    module: routerModule,
    parts: [routerModule],
    go(path: string) { navs.push(path); },
    mayChangeWorkspace: () => true,
  };
  const layout = {
    panes: ['s1'] as string[],
    focusedIndex: 0,
    axis: 'col',
    focusIndex(i: number) { this.focusedIndex = i; },
    bindKey() {},
    restore() {},
    retain() {},
    setFocusedSession() {},
    replaceSession() {},
    persist() {},
    splitFocused() { splitCount++; return true; },
    addBeside() { return true; },
    removeAt() {},
  };
  const ui = {
    sessionIsolation: false,
    get closeTabPref() { return closeTabPref; },
    setCloseTabPref(v: 'ask' | 'archive' | 'delete') { closeTabPref = v; },
  };
  const mod = loadSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), {
    '../api/client': {
      api: {
        get: async () => [],
        post: async (path: string) => {
          posts.push(path);
          const id = path.split('/')[2];
          return makeSession(id, 'ws-other', 'Other Work', { archived: true });
        },
        del: async (path: string) => { dels.push(path); },
        patch: async () => ({}),
      },
      getToken: () => 'tok-1',
    },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    './workflowRuns.svelte': { workflowRuns: { list: [], clear() {}, refresh: async () => {}, apply() {} } },
    '../router.svelte': { router },
    '../toast.svelte': { toasts: { info() {}, error() {}, push() {} } },
    '../confirm.svelte': {
      confirmer: {
        ask: async (msg: string) => { asks.push(msg); return true; },
        choose: async (msg: string) => { chooses.push(msg); return { value: 'archive', remember: false }; },
      },
    },
    './ui.svelte': { ui, clientId: () => 'c1' },
    '../win': { winKey: (k: string) => k },
    '../storage': { lsGet: () => null, lsSet() {} },
    './splitLayout.svelte': { layout },
    './splitLayout': {
      MAX_PANES: 15, LS_PANES: 'p_', keepPane: () => true, parseTabRefs: () => [],
      sessionRef: (id: string) => ({ kind: 'session', id }), storeTabs: () => '[]',
    },
    '../desktop': { isEmbedded: false },
    './sessionScope': {
      SCRATCH_WORKSPACE_ID: 'ws-scratch',
      sessionVerbsApply: (m: string) => m === '' || m === 'agents',
    },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 },
    './sessionPatch': { applyStatusPatches: (x: unknown) => x, canDropExited: () => false, patchSessionIn: (x: unknown) => x, staleStatusIds: () => [] },
    './sessionBuckets': {
      bucketSessions: () => ({ active: [], agent: [], scratch: [], telegram: [], slack: [], plainAgent: [], foregroundActive: [], threads: [] }),
      hiddenFromAgents: () => false, idChunks: () => [], inThreadsScope: () => false,
      isForeground: () => true, isShownKind: () => true, isThreadSurfaceSession: () => false,
      partitionSessionsForWorkspace: () => ({ sessions: [], otherWsSessions: [] }),
      sessionRoute: (_s: unknown, id: string) => `agents/${id}`,
      shownListQuery: () => '', visibleWorkingCount: () => 0, visibleNeedsYouCount: () => 0,
    },
    '../lazy-component.svelte': { whenIdle: () => () => {} },
    '../toastError': { toastError() {} },
  });
  return { ws: mod.ws, router, layout, posts, dels, navs, asks, chooses, getSplitCount: () => splitCount, setPref: (p: 'ask' | 'archive' | 'delete') => { closeTabPref = p; } };
}

test('getAnySession + canEditSession resolve per-workspace role and end other-workspace sessions with real titles', async () => {
  const h = makeWorkspaceHarness('agents');
  h.ws.workspaces = [
    { id: 'ws-cur', name: 'Current', root_path: '/cur', my_role: 'admin' },
    { id: 'ws-other', name: 'Other', root_path: '/other', my_role: 'editor' },
    { id: 'ws-view', name: 'ReadOnly', root_path: '/ro', my_role: 'viewer' },
  ];
  h.ws.currentId = 'ws-cur';
  const curS = makeSession('s-cur', 'ws-cur', 'Cur Agent');
  const otherS = makeSession('s-other', 'ws-other', 'Billing Fix');
  const viewerS = makeSession('s-view', 'ws-view', 'Read Only Agent');
  const scratchS = makeSession('s-scr', 'ws-scratch', 'Scratch Agent');
  h.ws.sessions = [curS, scratchS];
  h.ws.otherWsSessions = [otherS, viewerS];

  assert.equal(h.ws.getAnySession('s-cur')?.id, 's-cur');
  assert.equal(h.ws.getAnySession('s-other')?.id, 's-other');
  assert.equal(h.ws.getAnySession('missing'), null);

  assert.equal(h.ws.canEditSession(curS), true);
  assert.equal(h.ws.canEditSession(otherS), true);
  assert.equal(h.ws.canEditSession(viewerS), false, 'viewer role in other workspace blocks edit even when admin in current');
  assert.equal(h.ws.canEditSession(scratchS), true);

  // Closing an other-workspace session archives it and shows its real title in confirm dialog.
  await h.ws.requestCloseTab('s-other');
  assert.equal(h.chooses.length, 1);
  assert.ok(h.chooses[0].includes('Billing Fix'), `expected title in close confirm: ${h.chooses[0]}`);
  assert.deepEqual(h.posts, ['/sessions/s-other/archive']);

  // Deleting an other-workspace session names its real title in confirm dialog.
  h.ws.otherWsSessions = [otherS];
  await h.ws.requestDeleteSession('s-other');
  assert.ok(h.asks.some((m) => m.includes('Billing Fix')), 'delete confirm shows real other-workspace title');
  assert.deepEqual(h.dels, ['/sessions/s-other']);

  // confirmRestart names the other-workspace session when mid-turn.
  h.ws.otherWsSessions = [otherS];
  h.ws.statusMap['s-other'] = 'working';
  const ok = await h.ws.confirmRestart('s-other');
  assert.equal(ok, true);
  assert.ok(h.asks.at(-1)?.includes('Billing Fix'), 'restart confirm shows real other-workspace title');
});

test('ws.cycleTab, focusSessionByIndex, and split are guarded by sessionVerbsApply(router.module)', () => {
  const h = makeWorkspaceHarness('git');
  h.ws.tabRefs = [{ kind: 'session', id: 's1' }, { kind: 'session', id: 's2' }];

  for (const mod of ['git', 'threads', 'api', 'ide', 'vault']) {
    h.router.module = mod;
    h.ws.cycleTab(1);
    h.ws.focusSessionByIndex(2);
    h.ws.split('col');
  }
  assert.deepEqual(h.navs, [], 'non-Agents modules must never mutate or navigate to Agents');
  assert.equal(h.getSplitCount(), 0, 'ws.split must not split panes outside Agents');

  h.router.module = 'agents';
  h.ws.cycleTab(1);
  h.ws.focusSessionByIndex(1);
  h.ws.split('col');
  assert.deepEqual(h.navs, ['agents/s2', 'agents/s1']);
  assert.equal(h.getSplitCount(), 1);
});

test('buildRepoPathMap + findRepoByPath resolve exact and nested cwd paths via O(depth) Map lookup', () => {
  const repos = [
    { id: 'r1', path: '/Users/dev/otto/' },
    { id: 'r2', path: '/Users/dev/otto/sub-repo' },
  ] as Repo[];
  const map = buildRepoPathMap(repos);
  assert.equal(findRepoByPath('/Users/dev/otto', map)?.id, 'r1');
  assert.equal(findRepoByPath('/Users/dev/otto/crates/otto-server', map)?.id, 'r1');
  assert.equal(findRepoByPath('/Users/dev/otto/sub-repo/src', map)?.id, 'r2');
  assert.equal(findRepoByPath('/Users/other/project', map), null);
  assert.equal(findRepoByPath(null, map), null);
});

test('nextNeedsYouSession cycles across flagged sessions and wraps around', () => {
  const list = [
    makeSession('a', 'w1'),
    makeSession('b', 'w1'),
    makeSession('c', 'w2'),
    makeSession('d', 'w1', 'Archived', { archived: true }),
  ];
  const flags: Record<string, boolean> = { b: true, c: true, d: true };
  assert.equal(nextNeedsYouSession(list, 'a', (id) => !!flags[id])?.id, 'b');
  assert.equal(nextNeedsYouSession(list, 'b', (id) => !!flags[id])?.id, 'c');
  assert.equal(nextNeedsYouSession(list, 'c', (id) => !!flags[id])?.id, 'b');
  assert.equal(nextNeedsYouSession([list[1]], 'b', (id) => !!flags[id]), null, 'does not jump to already-active sole session');
});

test('routeFind consults keyContext.pageFind before fallback, and KEYMAP documents ⌘⇧A and ⌥⌘N', () => {
  let pageFindCalls = 0;
  let fallbackCalls = 0;
  const origDoc = globalThis.document;
  (globalThis as Record<string, unknown>).document = {
    querySelectorAll: () => [],
    activeElement: null,
  };
  try {
    keyContext.openFind = null;
    keyContext.pageFind = () => { pageFindCalls++; return true; };
    routeFind(() => { fallbackCalls++; });
    assert.equal(pageFindCalls, 1);
    assert.equal(fallbackCalls, 0);

    // When pageFind declines (e.g. overlay open), fallback runs.
    keyContext.pageFind = () => false;
    routeFind(() => { fallbackCalls++; });
    assert.equal(fallbackCalls, 1);

    // Focused terminal / CodeEditor openFind still beats pageFind.
    let editorFindCalls = 0;
    keyContext.openFind = () => { editorFindCalls++; };
    keyContext.pageFind = () => { pageFindCalls++; return true; };
    routeFind(() => { fallbackCalls++; });
    assert.equal(editorFindCalls, 1);
    assert.equal(pageFindCalls, 1);
  } finally {
    keyContext.openFind = null;
    keyContext.pageFind = null;
    (globalThis as Record<string, unknown>).document = origDoc;
  }

  const allKeys = KEYMAP.flatMap((g) => g.bindings.map((b) => b.keys));
  assert.ok(allKeys.includes('⌘⇧A'), 'KEYMAP documents ⌘⇧A triage bar');
  assert.ok(allKeys.includes('⌥⌘N'), 'KEYMAP documents ⌥⌘N jump to next needsYou session');
});

test('installKeyMap delegates ⌃Tab and ⌃1-9 to keyContext.pageChords before global dispatch', () => {
  const listeners: Record<string, (e: KeyboardEvent) => void> = {};
  const origWin = globalThis.window;
  const origDoc = globalThis.document;
  (globalThis as Record<string, unknown>).window = {
    addEventListener(type: string, fn: (e: KeyboardEvent) => void) { listeners[type] = fn; },
    removeEventListener() {},
  };
  (globalThis as Record<string, unknown>).document = { activeElement: null };
  const dispatched: string[] = [];
  const claimed: string[] = [];
  const uninstall = installKeyMap((action) => dispatched.push(action));
  try {
    keyContext.pageChords = (e) => {
      claimed.push(`${e.ctrlKey ? '^' : ''}${e.key}`);
      return true;
    };
    const mk = (init: Partial<KeyboardEvent>) => ({
      key: '', code: '', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false,
      preventDefault() {},
      ...init,
    }) as KeyboardEvent;

    listeners.keydown(mk({ ctrlKey: true, key: 'Tab' }));
    listeners.keydown(mk({ ctrlKey: true, key: '2' }));
    assert.deepEqual(claimed, ['^Tab', '^2']);
    assert.deepEqual(dispatched, []);
  } finally {
    keyContext.pageChords = null;
    uninstall();
    (globalThis as Record<string, unknown>).window = origWin;
    (globalThis as Record<string, unknown>).document = origDoc;
  }
});
