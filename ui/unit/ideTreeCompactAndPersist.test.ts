// IDE Project Tree persistence, default-collapsed roots, and GoLand-compact view-model tests.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';
import type { IdeFsEntry, IdeProjectRoot } from '../src/modules/ide/store/ideTypes.ts';

function memStorage() {
  const map = new Map<string, string>();
  return {
    map,
    lsGet: (k: string) => map.get(k) ?? null,
    lsSet: (k: string, v: string) => void map.set(k, v),
    lsRemove: (k: string) => void map.delete(k),
    ssGet: (k: string) => map.get(`ss:${k}`) ?? null,
    ssSet: (k: string, v: string) => void map.set(`ss:${k}`, v),
    ssRemove: (k: string) => void map.delete(`ss:${k}`),
  };
}

function loadTreeStack(storage = memStorage(), apiOverrides: Record<string, unknown> = {}) {
  const imports = {
    svelte: { tick: async () => {} },
    '../../../lib/api/client': {
      api: {
        get: async () => ({ root: '/Users/dev/app', entries: [] }),
        post: async () => ({}),
        ...apiOverrides,
      },
      ApiError: class extends Error { status = 0; },
      getToken: () => '',
      laneFetch: () => { throw new Error('unused'); },
    },
    '../../../lib/components/cm-ide-drafts': { readIdeUndoDraft: () => null, removeIdeUndoDraft: () => {}, writeIdeUndoDraftImmediate: () => {} },
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({}) },
    '../../../lib/confirm.svelte': { confirmer: {} },
    '../../../lib/toast.svelte': { toasts: { success: () => {}, info: () => {}, error: () => {} } },
    '../../../lib/toastError': { toastError: () => {} },
    '../../../lib/ideProjectsModel': {
      loadNamedIdeProjectsLocal: () => [],
      saveNamedIdeProjectsLocal: () => {},
      fetchNamedIdeProjectsFromServer: async () => [],
      parseNamedIdeProject: () => null,
    },
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { rootsForLocal: () => [], saveRootsForLocal: () => {} } },
    '../../../lib/storage': storage,
    '../../../lib/poll': { pollWhileVisible: () => ({ stop: () => {}, now: () => {} }) },
    '../../../lib/components/cm-ide-lsp': { disposePooledLspClients: async () => {} },
  };
  const cache = new Map();
  const slices = loadSource(new URL('../src/modules/ide/store/ideStateSlices.svelte.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const sw = loadSource(new URL('../src/modules/ide/store/ideProjectSwitch.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const mem = loadSource(new URL('../src/modules/ide/store/ideProjectMemory.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const helpers = loadSource(new URL('../src/modules/ide/shell/ideProjectHelpers.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const manager = loadSource(new URL('../src/modules/ide/shell/ideProjectsManager.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const types = loadSource(new URL('../src/modules/ide/store/ideTypes.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const vm = loadSource(new URL('../src/modules/ide/store/ideTreeViewModel.ts', import.meta.url), imports, {}, { relative: true }, cache);
  return { slices, sw, mem, helpers, manager, types, vm, storage };
}

test('project folders pin the primary and naturally sort disambiguated names without reordering saved roots', () => {
  const { slices } = loadTreeStack();
  const extra = ['/work/Repo10', '/b/api', '/work/repo2', '/a/api'];
  const roots: IdeProjectRoot[] = slices.computeIdeProjectRoots('/work/z-primary', extra);
  const folders: IdeProjectRoot[] = slices.sortedProjectFolders(roots);
  assert.deepEqual(Array.from(folders, r => r.name), ['z-primary', 'api — a', 'api — b', 'repo2', 'Repo10']);
  assert.deepEqual(Array.from(roots, r => r.path), ['/work/z-primary', ...extra]);
});

function makeHost(root: string, additionalRoots: string[] = [], activeProjectId: string | null = null) {
  const host = {
    target: { kind: 'local' as const, workspace_id: null, root, connection_id: null, connection_name: null },
    activeProjectId,
    additionalRoots: [...additionalRoots],
    get projectRoots(): IdeProjectRoot[] {
      if (!this.target.root) return [];
      return [
        { path: this.target.root, name: this.target.root.split('/').pop() || this.target.root, isPrimary: true },
        ...this.additionalRoots.map((p) => ({ path: p, name: p.split('/').pop() || p, isPrimary: false })),
      ];
    },
    get targetPayload() {
      return { ...this.target, additional_roots: this.additionalRoots, project_folders: this.projectRoots.map((r) => r.path) };
    },
    showHidden: false,
    treeLoading: false,
    treeError: null as string | null,
    treeRootEntries: [] as IdeFsEntry[],
    childrenByDir: {} as Record<string, IdeFsEntry[]>,
    expandedDirs: {} as Record<string, boolean>,
    runConfigs: [] as unknown[],
    detectedConfigs: [] as unknown[],
    selectedConfigId: null as string | null,
    tabs: [] as unknown[],
    closedTabPaths: [] as string[],
    hasClosedAllTabs: false,
    activePath: null as string | null,
    splitPath: null as string | null,
    splitDirection: null as 'right' | 'down' | null,
    gutterByPath: {},
    symbolsByPath: {},
    problems: [],
    usages: [],
    searchResults: [],
    replacePreview: null,
    navHistory: [],
    navIndex: -1,
    jumpRequest: null,
    collabIsGuest: false,
    targetOs: '',
    targetArch: '',
    projectEnv: null,
    treeRevealRequest: null,
    collabState: { reset: () => {}, collabIsGuest: false },
    debugState: { reset: () => {}, activeDebug: null, sessions: [] },
    envState: { reset: () => {}, activeRun: null, runsHistory: [] },
    resolvePath: (p: string) => p,
    targetQuery: () => '',
    toggleDir: async () => {},
    openInSplit: () => {},
    closeSplit: () => {},
    syncWorkspacePort: () => {},
    loadTree: async () => {},
    openFile: async () => {},
    saveEnvironment: async () => true,
  };
  return host;
}

test('collapsed primary root stays collapsed across project switch and app reload', () => {
  const storage = memStorage();
  const { slices } = loadTreeStack(storage);
  const host = makeHost('');

  // Open project A: starts collapsed by default.
  slices.resetTargetLifecycleState(host, { kind: 'local', workspace_id: null, root: '/w/proj-a', connection_id: null, connection_name: null }, () => {});
  assert.equal(host.expandedDirs['/w/proj-a'], false, 'new project root starts collapsed');

  // User expands root + subfolder, then collapses root.
  host.expandedDirs = slices.toggledExpansion(host.expandedDirs, '/w/proj-a', true);
  host.expandedDirs = slices.toggledExpansion(host.expandedDirs, '/w/proj-a/src', true);
  slices.persistIdeTreeExpansion(host);
  host.expandedDirs = slices.toggledExpansion(host.expandedDirs, '/w/proj-a', false);
  slices.persistIdeTreeExpansion(host);
  assert.equal(host.expandedDirs['/w/proj-a'], false);
  assert.equal(host.expandedDirs['/w/proj-a/src'], undefined);

  // Switch to project B, then switch back to project A.
  slices.resetTargetLifecycleState(host, { kind: 'local', workspace_id: null, root: '/w/proj-b', connection_id: null, connection_name: null }, () => {});
  assert.equal(host.expandedDirs['/w/proj-b'], false);
  slices.resetTargetLifecycleState(host, { kind: 'local', workspace_id: null, root: '/w/proj-a', connection_id: null, connection_name: null }, () => {});
  assert.equal(host.expandedDirs['/w/proj-a'], false, 'collapsed root stays collapsed after project switch');
  assert.equal(host.expandedDirs['/w/proj-a/src'], undefined);

  // Simulate app reload / IDE page re-hydration (fresh module instance sharing localStorage).
  const reloaded = loadTreeStack(storage);
  const freshHost = makeHost('');
  reloaded.slices.resetTargetLifecycleState(freshHost, { kind: 'local', workspace_id: null, root: '/w/proj-a', connection_id: null, connection_name: null }, () => {});
  assert.equal(freshHost.expandedDirs['/w/proj-a'], false, 'collapsed root stays collapsed across reload');
});

test('mixed multi-root project preserves expanded roots while keeping collapsed roots collapsed across page leave, switch, and reload', () => {
  const storage = memStorage();
  const { slices } = loadTreeStack(storage);
  const host = makeHost('', [], 'proj-multi');

  slices.resetTargetLifecycleState(
    host,
    { kind: 'local', workspace_id: null, root: '/w/svc-a', connection_id: null, connection_name: null },
    () => {},
    ['/w/svc-b', '/w/svc-c'],
  );
  // All 3 roots start collapsed.
  assert.equal(host.expandedDirs['/w/svc-a'], false);
  assert.equal(host.expandedDirs['/w/svc-b'], false);
  assert.equal(host.expandedDirs['/w/svc-c'], false);

  // User leaves primary svc-a collapsed, expands svc-b and svc-b/pkg, keeps svc-c collapsed.
  host.expandedDirs = slices.toggledExpansion(host.expandedDirs, '/w/svc-b', true);
  host.expandedDirs = slices.toggledExpansion(host.expandedDirs, '/w/svc-b/pkg', true);
  // Page leave persists state immediately.
  slices.persistIdeTreeExpansion(host);

  // Switch away to another project and come back.
  host.activeProjectId = 'proj-other';
  slices.resetTargetLifecycleState(host, { kind: 'local', workspace_id: null, root: '/w/other', connection_id: null, connection_name: null }, () => {}, []);
  host.activeProjectId = 'proj-multi';
  slices.resetTargetLifecycleState(
    host,
    { kind: 'local', workspace_id: null, root: '/w/svc-a', connection_id: null, connection_name: null },
    () => {},
    ['/w/svc-b', '/w/svc-c'],
  );
  assert.equal(host.expandedDirs['/w/svc-a'], false, 'primary root stays collapsed');
  assert.equal(host.expandedDirs['/w/svc-b'], true, 'expanded secondary root restores open');
  assert.equal(host.expandedDirs['/w/svc-b/pkg'], true, 'expanded subfolder under open root restores open');
  assert.equal(host.expandedDirs['/w/svc-c'], false, 'other secondary root stays collapsed');

  // Reload from localStorage.
  const reloaded = loadTreeStack(storage);
  const freshHost = makeHost('', [], 'proj-multi');
  reloaded.slices.resetTargetLifecycleState(
    freshHost,
    { kind: 'local', workspace_id: null, root: '/w/svc-a', connection_id: null, connection_name: null },
    () => {},
    ['/w/svc-b', '/w/svc-c'],
  );
  assert.equal(freshHost.expandedDirs['/w/svc-a'], false);
  assert.equal(freshHost.expandedDirs['/w/svc-b'], true);
  assert.equal(freshHost.expandedDirs['/w/svc-b/pkg'], true);
  assert.equal(freshHost.expandedDirs['/w/svc-c'], false);
});

test('creating a new multi-repo project starts all roots collapsed even if primary folder was previously expanded standalone', () => {
  const storage = memStorage();
  const { slices } = loadTreeStack(storage);
  const host = makeHost('');

  // Standalone folder opened & expanded earlier.
  slices.resetTargetLifecycleState(host, { kind: 'local', workspace_id: null, root: '/Users/dev/go_admission', connection_id: null, connection_name: null }, () => {});
  host.expandedDirs = slices.toggledExpansion(host.expandedDirs, '/Users/dev/go_admission', true);
  slices.persistIdeTreeExpansion(host);

  // Now create & activate a new named 20-repo project sharing that primary root.
  const extra19 = Array.from({ length: 19 }, (_, i) => `/Users/dev/go_svc_${i + 1}`);
  host.activeProjectId = 'proj-20-go';
  slices.resetTargetLifecycleState(
    host,
    { kind: 'local', workspace_id: null, root: '/Users/dev/go_admission', connection_id: null, connection_name: null },
    () => {},
    extra19,
  );
  assert.equal(host.expandedDirs['/Users/dev/go_admission'], false, 'primary root in newly created project starts collapsed');
  for (const r of extra19) {
    assert.equal(host.expandedDirs[r], false, `${r} starts collapsed`);
  }
});

test('adding a single folder or syncing env roots never auto-expands the newly added root', async () => {
  const storage = memStorage();
  const { slices, helpers, manager } = loadTreeStack(storage, {
    post: async () => ({ env: { additional_roots: ['/w/svc-new'] }, additional_roots: ['/w/svc-new', '/w/svc-bulk'] }),
    get: async () => ({ root: '/w/svc-new', entries: [{ name: 'main.go', path: '/w/svc-new/main.go', kind: 'file' }] }),
  });
  const host = makeHost('/w/svc-main');
  host.expandedDirs = { '/w/svc-main': true };

  const ok = await helpers.attachProjectFolder(slices.withoutAutoExpandingNewRoots(host), '/w/svc-new');
  assert.equal(ok, true);
  assert.deepEqual([...host.additionalRoots], ['/w/svc-new']);
  assert.equal(host.expandedDirs['/w/svc-main'], true, 'existing open root stays open');
  assert.equal(host.expandedDirs['/w/svc-new'], false, 'newly added folder defaults to collapsed');

  // Bulk attaching folders also keeps every newly added folder collapsed.
  const added = await manager.attachProjectFoldersBatch(slices.withoutAutoExpandingNewRoots(host), ['/w/svc-bulk'], { quiet: true });
  assert.equal(added, 1);
  assert.equal(host.expandedDirs['/w/svc-bulk'], false, 'bulk-attached folder defaults to collapsed');
  assert.equal(host.expandedDirs['/w/svc-main'], true, 'existing open root still stays open');

  // Env-synced additional roots also default to collapsed.
  slices.syncAdditionalRootsFromEnvState(host, ['/w/svc-env'], () => {});
  assert.equal(host.expandedDirs['/w/svc-env'], false, 'env-synced root defaults to collapsed');

  // A folder removed from the project in another window leaves this tree too.
  host.childrenByDir = { ...host.childrenByDir, '/w/svc-env': [], '/w/svc-env/a': [], '/w/svc-env2': [] };
  let changed = 0;
  slices.syncAdditionalRootsFromEnvState(host, [], () => { changed++; }, ['/w/svc-env']);
  assert.equal(host.additionalRoots.includes('/w/svc-env'), false);
  assert.equal(host.expandedDirs['/w/svc-env'], undefined);
  assert.deepEqual(Object.keys(host.childrenByDir).filter((d) => d.startsWith('/w/svc-env')), ['/w/svc-env2']);
  assert.equal(changed, 1);
});

test('autoOpenInitialEntry reads first directory via loadTree without auto-expanding it', async () => {
  const { types } = loadTreeStack();
  const calls: string[] = [];
  const store = {
    collabIsGuest: false,
    tabs: [],
    hasClosedAllTabs: false,
    treeRootEntries: [{ name: 'cmd', path: '/w/app/cmd', kind: 'dir' as const }],
    childrenByDir: { '/w/app/cmd': [{ name: 'main.go', path: '/w/app/cmd/main.go', kind: 'file' as const }] },
    loadTree: async (d?: string) => { calls.push(`loadTree:${d}`); },
    toggleDir: async (d: string) => { calls.push(`toggleDir:${d}`); },
    openFile: async (p: string) => { calls.push(`openFile:${p}`); },
  };
  await types.autoOpenInitialEntry(store);
  assert.deepEqual(calls, ['loadTree:/w/app/cmd', 'openFile:/w/app/cmd/main.go']);
});

test('GoLand-compact tree view model: 22px fine row height, home-shortened root path hints, default-collapsed roots', () => {
  const { vm } = loadTreeStack();
  assert.equal(vm.IDE_TREE_ROW_H_FINE, 22);
  assert.equal(vm.IDE_TREE_ROW_H_COARSE, 40);
  assert.equal(vm.ideTreeRowHeight(false), 22);
  assert.equal(vm.ideTreeRowHeight(true), 40);

  assert.equal(vm.formatTreeRootPath('/Users/itzik/go_admission', false), '~/go_admission');
  assert.equal(vm.formatTreeRootPath('/home/dev/services/auth', false), '~/services/auth');
  assert.equal(vm.formatTreeRootPath('/Users/itzik/scratches', true), '');

  const roots: IdeProjectRoot[] = [
    { path: '/Users/itzik/go_admission', name: 'go_admission', isPrimary: true },
    { path: '/Users/itzik/go_billing', name: 'go_billing', isPrimary: false },
  ];
  const rootEntries: IdeFsEntry[] = [
    { name: 'cmd', path: '/Users/itzik/go_admission/cmd', kind: 'dir' },
    { name: 'go.mod', path: '/Users/itzik/go_admission/go.mod', kind: 'file' },
  ];
  const childrenByDir: Record<string, IdeFsEntry[]> = {
    '/Users/itzik/go_admission/cmd': [{ name: 'main.go', path: '/Users/itzik/go_admission/cmd/main.go', kind: 'file' }],
    '/Users/itzik/go_billing': [{ name: 'billing.go', path: '/Users/itzik/go_billing/billing.go', kind: 'file' }],
  };

  // Empty expandedDirs => both roots start collapsed!
  const collapsedNodes = vm.buildVisibleTreeNodes({
    projectRoots: roots,
    treeRootEntries: rootEntries,
    childrenByDir,
    expandedDirs: {},
    dirErrors: {},
    treeFilter: '',
    showHidden: false,
    nestRelatedFiles: false,
    nestOpen: {},
    isScratches: false,
  });
  assert.equal(collapsedNodes.length, 2, 'only collapsed root rows show');
  assert.equal(collapsedNodes[0].entry.name, 'go_admission');
  assert.equal(collapsedNodes[0].subtitle, '~/go_admission');
  assert.equal(collapsedNodes[0].depth, 0);
  assert.equal(vm.isTreeNodeExpanded(collapsedNodes[0], {}), false);
  assert.equal(collapsedNodes[1].subtitle, '~/go_billing');
  assert.equal(vm.isTreeNodeExpanded(collapsedNodes[1], {}), false);

  const collapsedProj = vm.buildTreeProjection(collapsedNodes, {}, false);
  assert.equal(collapsedProj.navRows[0].expanded, false);
  assert.equal(collapsedProj.navRows[1].expanded, false);

  // Expanding primary root reveals its direct children at depth 1 while secondary stays collapsed.
  const expandedDirs = { '/Users/itzik/go_admission': true, '/Users/itzik/go_billing': false };
  const openNodes = vm.buildVisibleTreeNodes({
    projectRoots: roots,
    treeRootEntries: rootEntries,
    childrenByDir,
    expandedDirs,
    dirErrors: {},
    treeFilter: '',
    showHidden: false,
    nestRelatedFiles: false,
    nestOpen: {},
    isScratches: false,
  });
  assert.deepEqual(
    Array.from(openNodes, (n: { entry: { name: string }; depth: number }) => [n.entry.name, n.depth]),
    [
      ['go_admission', 0],
      ['cmd', 1],
      ['go.mod', 1],
      ['go_billing', 0],
    ],
  );
  const openProj = vm.buildTreeProjection(openNodes, expandedDirs, false);
  assert.equal(openProj.navRows[0].expanded, true);
  assert.equal(openProj.navRows[3].expanded, false);
});

test('bulk attach cannot report a failed write as zero changes or cross a project switch', async () => {
  const host = makeHost('/w/a');
  const denied = loadTreeStack(memStorage(), { post: async () => { throw new Error('denied'); } });
  const offline = { ...host, target: { ...host.target, kind: 'ssh', connection_id: 'offline' } };
  let attempts = 0;
  const remote = loadTreeStack(memStorage(), { post: async () => { attempts++; } });
  assert.equal(await remote.manager.attachProjectFoldersBatch(offline, ['/w/b']), null);
  assert.equal(attempts, 0, 'a disconnected remote project cannot receive local folders');
  assert.equal(await denied.manager.attachProjectFoldersBatch(host, ['/w/a']), 0);
  assert.equal(await denied.manager.attachProjectFoldersBatch(host, ['/w/b']), null);
  assert.deepEqual(host.additionalRoots, []);
  const switched = loadTreeStack(memStorage(), { post: async () => {
    host.target.root = '/w/c';
    return { additional_roots: ['/w/b'] };
  } });
  assert.equal(await switched.manager.attachProjectFoldersBatch(host, ['/w/b']), null);
  assert.deepEqual(host.additionalRoots, []);
});
