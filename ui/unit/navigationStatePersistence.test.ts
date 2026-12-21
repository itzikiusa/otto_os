// App-wide navigation state preservation:
// - Router `openModule` resume for Settings, Help (walkthroughs), IDE security,
//   and Product Learnings (plus second-click-goes-home).
// - Module-level UI state persistence for API, Product, Brokers, Containers, and Jenkins.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { activeNavId, availableModules, goToEntries, moduleHome } from '../src/lib/sidebar.ts';
import * as routeKeys from '../src/lib/routeKeys.ts';
import {
  productRouteFor,
  resetProductPageStateForTests,
  shouldResetProductTab,
  syncProductWorkspace,
} from '../src/modules/product/productPageState.ts';
import {
  getJenkinsViewState,
  resetJenkinsViewStateForTests,
  setJenkinsViewState,
} from '../src/modules/ci/jenkins/jenkinsViewState.ts';

const flush = async () => {
  for (let i = 0; i < 20; i++) await Promise.resolve();
};

function routerFixture(initialHash = '#/agents') {
  const listeners: (() => void)[] = [];
  const location = { hash: initialHash };
  const fire = () => listeners.forEach((l) => l());
  const storage = new Map<string, string>();
  const window = {
    location: new Proxy(location, {
      set(t, k, v) {
        const prev = t.hash;
        (t as Record<string, unknown>)[k as string] = v;
        if (k === 'hash' && v !== prev) queueMicrotask(fire);
        return true;
      },
    }),
    addEventListener: (type: string, fn: () => void) => {
      if (type === 'hashchange') listeners.push(fn);
    },
  };
  const history = {
    replaceState: (_s: unknown, _t: string, h: string) => {
      location.hash = h;
    },
  };
  const { router } = loadSource(
    new URL('../src/lib/router.svelte.ts', import.meta.url),
    {
      'svelte/reactivity': { SvelteMap: Map },
      './win': { winKey: (k: string) => k },
      './storage': {
        lsGet: (k: string) => storage.get(k) ?? null,
        lsSet: (k: string, v: string) => void storage.set(k, v),
      },
      './desktop': { isEmbedded: false },
      './rooms/invites': { captureRoomInvite: () => {} },
      './sidebar': { activeNavId, moduleHome },
      './routeKeys': routeKeys,
      './shareTokenStore': {
        storeShareToken: () => {},
        storedShareToken: () => null,
        dropShareToken: () => {},
      },
      './phonePair': {
        parsePairRoute: () => null,
        savePairState: () => {},
      },
    },
    { window, history },
  );
  router.setResumeScope('ws-1');
  return { router, location, storage };
}

test('moduleHome resolves settings to settings/appearance and walkthroughs to walkthroughs', () => {
  assert.equal(moduleHome('settings'), 'settings/appearance');
  assert.equal(moduleHome('walkthroughs'), 'walkthroughs');
  const helpEntry = goToEntries(availableModules(() => true, [])).find((e) => e.id === 'core.go-walkthroughs');
  assert.ok(helpEntry);
  assert.equal(helpEntry.viaModule, true);
});

test('router.openModule resumes settings, walkthroughs, IDE security, and product/learnings', async () => {
  const f = routerFixture('#/agents');

  // Settings: first open lands on settings/appearance; after visiting a sub-section,
  // leaving and returning resumes that sub-section; a second click goes home.
  f.router.openModule('settings');
  await flush();
  assert.equal(f.location.hash, '#/settings/appearance');

  f.router.go('settings/providers');
  await flush();
  f.router.openModule('agents');
  await flush();
  assert.equal(f.location.hash, '#/agents');

  f.router.openModule('settings');
  await flush();
  assert.equal(f.location.hash, '#/settings/providers');

  f.router.openModule('settings');
  await flush();
  assert.equal(f.location.hash, '#/settings/appearance');

  // Help (walkthroughs): remembers last guide across module switches.
  f.router.openModule('walkthroughs');
  await flush();
  assert.equal(f.location.hash, '#/walkthroughs');

  f.router.go('walkthroughs/shortcuts');
  await flush();
  f.router.openModule('agents');
  await flush();

  f.router.openModule('walkthroughs');
  await flush();
  assert.equal(f.location.hash, '#/walkthroughs/shortcuts');

  f.router.openModule('walkthroughs');
  await flush();
  assert.equal(f.location.hash, '#/walkthroughs');

  // IDE security route/query: leaving to Agents and returning resumes security.
  f.router.go('ide/security');
  await flush();
  f.router.openModule('agents');
  await flush();
  assert.equal(f.location.hash, '#/agents');

  f.router.openModule('ide');
  await flush();
  assert.equal(f.location.hash, '#/ide/security');

  f.router.go('ide?view=security');
  await flush();
  f.router.openModule('agents');
  await flush();
  f.router.openModule('ide');
  await flush();
  assert.equal(f.location.hash, '#/ide?view=security');

  f.router.openModule('ide');
  await flush();
  assert.equal(f.location.hash, '#/ide');

  // Product Learnings: switching away and returning resumes #/product/learnings.
  f.router.go('product/learnings');
  await flush();
  f.router.openModule('agents');
  await flush();
  f.router.openModule('product');
  await flush();
  assert.equal(f.location.hash, '#/product/learnings');

  // Database SSH / Kafka pane route under Connections nav id resumes cleanly.
  f.router.go('database/ssh-prod-1');
  await flush();
  f.router.openModule('agents');
  await flush();
  f.router.openModule('connections');
  await flush();
  assert.equal(f.location.hash, '#/database/ssh-prod-1');
});

test('apiPageState preserves view and builderTab across same-workspace remounts and resets view on workspace switch', () => {
  const { apiPageState } = loadSource(
    new URL('../src/modules/api/apiPageState.svelte.ts', import.meta.url),
    {},
  );
  apiPageState.resetForTests();

  assert.equal(apiPageState.syncWorkspace('ws-1'), false);
  apiPageState.view = { kind: 'environments', envId: 'env-stg' };
  apiPageState.builderTab = 'scripts';

  // Remounting ApiPage in the same workspace keeps both view and builderTab.
  assert.equal(apiPageState.syncWorkspace('ws-1'), false);
  assert.deepEqual({ ...apiPageState.view }, { kind: 'environments', envId: 'env-stg' });
  assert.equal(apiPageState.builderTab, 'scripts');

  // Switching to another workspace resets workspace-scoped view to request.
  assert.equal(apiPageState.syncWorkspace('ws-2'), true);
  assert.deepEqual({ ...apiPageState.view }, { kind: 'request' });
  assert.equal(apiPageState.builderTab, 'scripts');
});

test('productPageState only tears down on workspace switch, preserves learnings route, and keeps tab on same story', () => {
  resetProductPageStateForTests();

  // First mount and same-workspace remount never request teardown.
  assert.equal(syncProductWorkspace('ws-1'), false);
  assert.equal(syncProductWorkspace('ws-1'), false);
  // Switching workspace requests teardown.
  assert.equal(syncProductWorkspace('ws-2'), true);
  assert.equal(syncProductWorkspace('ws-2'), false);

  assert.equal(productRouteFor('learnings', 'story-1'), 'product/learnings');
  assert.equal(productRouteFor('stories', 'story-1'), 'product/story-1');
  assert.equal(productRouteFor('stories', null), 'product');

  assert.equal(shouldResetProductTab('story-1', 'story-1'), false);
  assert.equal(shouldResetProductTab('story-1', 'story-2'), true);
  assert.equal(shouldResetProductTab(null, 'story-1'), true);
});

test('brokers store persists active cluster sub-tab per cluster id and clears on workspace switch', async () => {
  const ws = { currentId: 'ws-1' as string | null };
  const api = {
    get: async () => [],
    del: async () => {},
  };
  const { brokers } = loadSource(new URL('../src/lib/stores/brokers.svelte.ts', import.meta.url), {
    '../api/client': { api },
    './workspace.svelte': { ws },
    '../loadError': { loadErrorText: (e: unknown) => String(e) },
    '../resourceSync': { syncResource() { return { stop() {}, resume() {} }; } },
  });

  await brokers.load('ws-1', { withSections: false });
  assert.equal(brokers.tabFor('c1'), 'overview');
  brokers.setTab('c1', 'topics');
  brokers.setTab('c2', 'groups');
  assert.equal(brokers.tabFor('c1'), 'topics');
  assert.equal(brokers.tabFor('c2'), 'groups');

  await brokers.remove('c2');
  assert.equal(brokers.tabFor('c2'), 'overview');
  assert.equal(brokers.tabFor('c1'), 'topics');

  ws.currentId = 'ws-2';
  await brokers.load('ws-2', { withSections: false });
  assert.equal(brokers.tabFor('c1'), 'overview');
});

test('ContainersController preserves activeTab, selectedId, and detailTab across unmount/remount without leaking in-flight boots', async () => {
  const firstStatus = deferred<any>();
  const remembered = new Map<string, string>();
  let statusCall = 0;

  const mod = loadSource(
    new URL('../src/modules/containers/containersStore.svelte.ts', import.meta.url),
    {
      '../../lib/api/containers': {
        containersApi: {
          status: () => {
            statusCall += 1;
            if (statusCall === 1) return firstStatus.promise;
            return Promise.resolve({
              available: true,
              active_context: 'colima',
              socket_path: '/tmp/colima.sock',
              engine_kind: 'colima',
              containers_running: 1,
              containers_paused: 0,
              containers_stopped: 0,
              images_count: 1,
              docker_cli_available: true,
            });
          },
          contexts: async () => ({ active_context: 'colima', active_socket: '/tmp/colima.sock', contexts: [] }),
          runtime: async () => null,
          list: async () => ({ containers: [], stacks: [] }),
          listImages: async () => ({ images: [] }),
        },
      },
      '../../lib/api/client': { ApiError: Error },
      '../../lib/confirm.svelte': { confirmer: { ask: async () => true, promptText: async () => null } },
      '../../lib/toast.svelte': { toasts: { success() {}, info() {}, warn() {} } },
      '../../lib/toastError': { toastError() {} },
      '../../lib/plural': { plural: (n: number, s: string) => `${n} ${s}` },
      '../../lib/lastSelection': {
        recallSelection: (k: string) => remembered.get(k) ?? null,
        rememberSelection: (k: string, v: string) => void remembered.set(k, v),
      },
    },
    {},
    { relative: true },
  );

  mod.resetContainersViewStateForTests();
  const first = new mod.ContainersController();
  const pendingBoot = first.loadStatusAndContexts();
  first.selectContainer('container-42', false, 'logs');
  first.switchTab('images');

  // Unmount cancels in-flight boot responses.
  first.dispose();
  firstStatus.resolve({
    available: true,
    active_context: 'stale',
    socket_path: '/tmp/stale.sock',
    engine_kind: 'unknown',
    containers_running: 0,
    containers_paused: 0,
    containers_stopped: 0,
    images_count: 0,
    docker_cli_available: false,
  });
  assert.equal(await pendingBoot, false);
  assert.equal(first.status, null);

  // Remount restores activeTab, selectedId, and detailTab.
  const second = new mod.ContainersController();
  assert.equal(second.activeTab, 'images');
  assert.equal(second.selectedId, 'container-42');
  assert.equal(second.detailTab, 'logs');

  second.setDetailTab('env');
  const third = new mod.ContainersController();
  assert.equal(third.detailTab, 'env');
});

test('jenkinsViewState preserves job, build number, stageId (including Whole log null), and tab per controller', () => {
  resetJenkinsViewStateForTests();
  assert.equal(getJenkinsViewState('ctrl-a'), null);

  setJenkinsViewState('ctrl-a', { job: 'team/deploy', number: 42, stageId: 'stage-3', tab: 'tests' });
  setJenkinsViewState('ctrl-b', { job: 'nightly', number: 7, stageId: null, tab: 'changes' });

  // The kept state holds more (pane, find, history…); these four are what this test is about.
  const pick = (s: ReturnType<typeof getJenkinsViewState>) => s && { job: s.job, number: s.number, stageId: s.stageId, tab: s.tab };
  assert.deepEqual(pick(getJenkinsViewState('ctrl-a')), {
    job: 'team/deploy',
    number: 42,
    stageId: 'stage-3',
    tab: 'tests',
  });
  assert.deepEqual(pick(getJenkinsViewState('ctrl-b')), {
    job: 'nightly',
    number: 7,
    stageId: null,
    tab: 'changes',
  });
});
