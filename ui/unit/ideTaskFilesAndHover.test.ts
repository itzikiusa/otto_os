import assert from 'node:assert/strict';
import { test } from 'node:test';
import { EditorState } from '@codemirror/state';
import { forEachDiagnostic, setDiagnostics } from '@codemirror/lint';
import { keptDiagnosticsResetEffects, shouldClearKeptDiagnostics } from '../src/lib/components/cm-editor-swap.ts';
import {
  createLazyDocReader,
  isHoverStillCurrent,
  isSelectorTokenOnLine,
  resolveIdeHoverPipeline,
} from '../src/lib/components/cm-ide-hover-fast.ts';
import { deferred, loadSource } from './sourceHarness.ts';

function loadTaskModules(overrides: Record<string, unknown> = {}) {
  const routerCalls: string[] = [];
  const toastLog: string[] = [];
  const taskTargets: Record<string, unknown> = {};
  const storageMap = new Map<string, string>();
  let idSeq = 0;
  const authState = {
    me: { id: 'u1' },
    can: (_f: string, _a: string) => true,
  };
  const wsState = { current: { id: 'ws1' }, currentId: 'ws1' };
  const router = {
    parts: ['ide'] as string[],
    module: 'ide',
    replace: (p: string) => routerCalls.push(`replace:${p}`),
    goChecked: async (p: string) => { routerCalls.push(`go:${p}`); return true; },
  };
  const storageApi = {
    lsGet: (k: string) => storageMap.get(k) ?? null,
    lsSet: (k: string, v: string) => { storageMap.set(k, v); },
    lsRemove: (k: string) => { storageMap.delete(k); },
  };
  const imports = {
    '../../../lib/components/cm-editor-smart': { getIdeViewPosition: () => null },
    '../../../lib/router.svelte': { router },
    '../lib/router.svelte': { router },
    '../../../lib/stores/auth.svelte': { auth: authState },
    '../lib/stores/auth.svelte': { auth: authState },
    '../../../lib/stores/workspace.svelte': { ws: wsState },
    '../lib/stores/workspace.svelte': { ws: wsState },
    '../../../lib/taskTargets.svelte': { taskTargets },
    '../lib/taskTargets.svelte': { taskTargets },
    '../../../lib/toast.svelte': { toasts: { info: (t: string, b?: string) => toastLog.push(`${t}:${b ?? ''}`) } },
    '../../../lib/ideProjectsModel': {
      normalizeProjectPath: (p: string) => p.replace(/\/+$/, ''),
      fetchNamedIdeProjectsFromServer: async () => [],
    },
    '../lib/ideProjectsModel': {
      normalizeProjectPath: (p: string) => p.replace(/\/+$/, ''),
      fetchNamedIdeProjectsFromServer: async () => [],
    },
    '../../../lib/recentHistory': { readHistory: () => ({ entries: [] }) },
    '../lib/api/client': { api: {} },
    '../lib/lightMode.svelte': { lightMode: { active: false }, lightRouteAllowed: () => true },
    '../lib/sidebar': { builtinEnabled: () => true },
    '../lib/stores/git.svelte': { git: { allRepos: [], statusById: {}, activeRepoId: null, subTabFor: () => 'graph' } },
    '../lib/stores/sessionBuckets': { sessionRoute: () => 'agents/x' },
    '../lib/paletteSessions': { listedSession: () => true },
    '../lib/rememberWork': { rememberWork: () => {} },
    '../lib/id': { newId: () => `visit-${++idSeq}` },
    '../lib/storage': storageApi,
    './storage.ts': storageApi,
    './id.ts': { newId: () => `visit-${++idSeq}` },
    ...overrides,
  };
  const cache = new Map();
  const recentHistory = loadSource(
    new URL('../src/lib/recentHistory.ts', import.meta.url),
    imports,
    {},
    { relative: true },
    cache,
  );
  const fullImports = {
    '../lib/recentHistory': recentHistory,
    ...imports,
  };
  const taskFiles = loadSource(
    new URL('../src/modules/ide/shell/ideTaskFiles.ts', import.meta.url),
    fullImports,
    {},
    { relative: true },
    cache,
  );
  const restoreTabs = loadSource(
    new URL('../src/modules/ide/shell/restoreEditorTabs.ts', import.meta.url),
    fullImports,
    { window: { location: { hash: '#/ide/task/u-task' } } },
    { relative: true },
    cache,
  );
  const destinations = loadSource(
    new URL('../src/shell/taskDestinations.ts', import.meta.url),
    fullImports,
    { window: { location: { hash: '#/ide' } } },
    { relative: true },
    cache,
  );
  return { taskFiles, restoreTabs, destinations, recentHistory, router, routerCalls, toastLog, authState, wsState, taskTargets };
}

// ---------------------------------------------------------------------------
// OT-16.28: Restore cursor locations for background files linked to a task
// ---------------------------------------------------------------------------

const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

test('OT-16.28: captures exact (line, col) for active and background files using tab.cursor and view-position fallback', () => {
  const { taskFiles } = loadTaskModules();
  const gammaText = Array.from({ length: 12 }, (_, i) => `function step${i + 1}() {}`).join('\n');
  const step10Offset = gammaText.indexOf('step10') + 2;

  const ide = {
    target: { kind: 'local' as const, workspace_id: 'ws1', root: '/repo' },
    collabRoom: null,
    collabIsGuest: false,
    focusedPath: '/repo/alpha.ts',
    activeProject: null,
    projectRoots: [{ path: '/repo' }],
    cursorInfo: { line: 12, col: 5 },
    tabs: [
      { path: '/repo/alpha.ts', name: 'alpha.ts', cursor: { line: 12, col: 5 } },
      { path: '/repo/beta.ts', name: 'beta.ts', cursor: { line: 48, col: 9 } },
      { path: '/repo/gamma.ts', name: 'gamma.ts', content: gammaText },
    ],
  };

  const report = taskFiles.buildEditorCaptureReport(ide, 'ws1', (_root: string, p: string) =>
    p === '/repo/gamma.ts' ? { head: step10Offset } : null,
  );

  assert.equal(report.excluded.length, 0);
  assert.deepEqual(
    plain(report.included.map((l: { file: string; line: number; col: number }) => [l.file, l.line, l.col])),
    [
      ['/repo/alpha.ts', 12, 5],
      ['/repo/beta.ts', 48, 9],
      ['/repo/gamma.ts', 10, 12],
    ],
  );
});

test('OT-16.28: reopening three task files restores each background cursor on focus and preserves newer open positions', async () => {
  const { restoreTabs } = loadTaskModules();
  const scope = { user: 'u1', workspace: 'ws1' };
  const primary = { kind: 'ide' as const, project: null, root: '/repo', file: '/repo/alpha.ts', line: 12, col: 5, label: 'alpha.ts' };
  const beta = { kind: 'ide' as const, project: null, root: '/repo', file: '/repo/beta.ts', line: 48, col: 9, label: 'beta.ts' };
  const gamma = { kind: 'ide' as const, project: null, root: '/repo', file: '/repo/gamma.ts', line: 103, col: 3, label: 'gamma.ts' };

  // Part A: All three files closed — primary opens immediately at (12, 5); siblings carry pendingCursor until focused.
  const openedCalls: Array<{ path: string; opts: Record<string, unknown> }> = [];
  const jumps: Array<{ path: string; line: number; col: number }> = [];
  const ideClosed = {
    target: { kind: 'local', root: '/repo' },
    activeProjectId: null,
    namedProjects: [],
    projectRoots: [{ path: '/repo' }],
    collabIsGuest: false,
    collabRoom: null,
    tabs: [] as Array<{ path: string; deferred?: boolean; pendingCursor?: { line: number; col: number } | null; cursor?: { line: number; col: number } | null }>,
    activePath: null as string | null,
    setLocalTarget: async () => true,
    activateProject: async () => {},
    jumpTo: (path: string, line: number, col: number) => jumps.push({ path, line, col }),
    openFile: async (path: string, opts: { line?: number; col?: number; background?: boolean; defer?: boolean } = {}) => {
      openedCalls.push({ path, opts });
      const existing = ideClosed.tabs.find((t) => t.path === path);
      if (!existing) {
        ideClosed.tabs.push({
          path,
          deferred: Boolean(opts.defer),
          pendingCursor: opts.line && (opts.defer || opts.background) ? { line: opts.line, col: opts.col ?? 1 } : null,
        });
      }
      if (!opts.background) {
        ideClosed.activePath = path;
        if (opts.line) jumps.push({ path, line: opts.line, col: opts.col ?? 1 });
      }
    },
  };

  assert.equal(await restoreTabs.openTaskEditorFiles(ideClosed, 'ide/task/u-task', scope, primary, [beta, gamma]), true);
  assert.equal(ideClosed.activePath, '/repo/alpha.ts');
  assert.deepEqual(jumps, [{ path: '/repo/alpha.ts', line: 12, col: 5 }]);
  assert.deepEqual(ideClosed.tabs.find((t) => t.path === '/repo/beta.ts')?.pendingCursor, { line: 48, col: 9 });
  assert.deepEqual(ideClosed.tabs.find((t) => t.path === '/repo/gamma.ts')?.pendingCursor, { line: 103, col: 3 });

  // Part B: Now verify real `performOpenFile` consumes `pendingCursor` when a deferred background tab is read on focus!
  const api = {
    get: async (url: string) => ({
      path: new URLSearchParams(url.split('?')[1]).get('path'),
      content: 'a\nb\nc\n',
      sha256: 'sha-1',
      read_only: false,
      truncated: false,
      binary: false,
    }),
  };
  const buf = loadSource(
    new URL('../src/modules/ide/store/ideBufferPerf.ts', import.meta.url),
    {
      svelte: { tick: async () => {} },
      '../../../lib/api/client': { api, ApiError: class extends Error {}, getToken: () => '', laneFetch: () => { throw new Error('unused'); } },
      '../../../lib/components/cm-ide-drafts': { readIdeUndoDraft: () => null, removeIdeUndoDraft: () => {}, writeIdeUndoDraftImmediate: () => {} },
      '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({ autoSave: false, maxOpenTabs: 20 }) },
      '../../../lib/confirm.svelte': { confirmer: {} },
      '../../../lib/toast.svelte': { toasts: {} },
      '../../../lib/toastError': { toastError: () => {} },
      '../../../lib/ideProjectsModel': { loadNamedIdeProjectsLocal: () => [], saveNamedIdeProjectsLocal: () => {}, fetchNamedIdeProjectsFromServer: async () => [], parseNamedIdeProject: () => null },
      '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: {} },
      '../../../lib/storage': { lsGet: () => null, lsSet: () => {}, lsRemove: () => {} },
    },
    {},
    { relative: true },
    new Map(),
  );
  const perf = new buf.IdeBufferPerfController();
  const realJumps: Array<[string, number, number]> = [];
  const realHost = {
    target: { kind: 'local', root: '/repo' },
    targetPayload: { kind: 'local', root: '/repo', project_folders: ['/repo'] },
    projectRoots: [{ path: '/repo', name: 'repo', isPrimary: true }],
    tabs: [] as Array<Record<string, unknown>>,
    hasClosedAllTabs: false,
    activePath: '/repo/alpha.ts' as string | null,
    splitPath: null,
    splitDirection: null,
    recentPaths: [] as string[],
    sharedBuffers: {},
    gutterByPath: {},
    symbolsByPath: {},
    symbolsLoading: false,
    problems: [],
    collabIsGuest: false,
    canEditCollab: true,
    cursorInfo: { line: 12, col: 5, cursors: 1, selections: [] },
    resolvePath: (p: string) => p,
    targetQuery: (extra: Record<string, string>) => new URLSearchParams(extra).toString(),
    openInSplit: () => {},
    jumpTo: (p: string, line: number, col = 1) => realJumps.push([p, line, col]),
    pushNavLocation: () => {},
    openFile: async () => {},
    closeSplit: () => {},
    saveFile: async () => true,
    updateBuffer: () => {},
    sendCollabEdit: async () => true,
    loadGutter: async () => {},
    loadSymbols: async () => {},
  };

  await buf.performOpenFile(realHost, perf, false, '/repo/beta.ts', { background: true, defer: true, line: 48, col: 9 });
  assert.deepEqual(realJumps, [], 'background deferred tab must not jump while unfocused');
  // User focuses beta.ts -> triggers deferred load on active tab -> jumps to (48, 9)!
  realHost.activePath = '/repo/beta.ts';
  await buf.performOpenFile(realHost, perf, false, '/repo/beta.ts', { background: true });
  assert.deepEqual(realJumps, [['/repo/beta.ts', 48, 9]]);
  assert.equal(realHost.tabs[0].pendingCursor, null);

  // Part C: Existing already-open files keep their newer cursor position untouched!
  const openCallsPreserve: Array<{ path: string; opts: Record<string, unknown> }> = [];
  const ideAlreadyOpen = {
    ...ideClosed,
    tabs: [
      { path: '/repo/alpha.ts', deferred: false, cursor: { line: 91, col: 2 } },
      { path: '/repo/beta.ts', deferred: false, cursor: { line: 77, col: 14 } },
    ],
    openFile: async (path: string, opts: Record<string, unknown> = {}) => {
      openCallsPreserve.push({ path, opts });
    },
  };
  assert.equal(await restoreTabs.openTaskEditorFiles(ideAlreadyOpen, 'ide/task/u-task', scope, primary, [beta, gamma]), true);
  assert.deepEqual(plain(openCallsPreserve), [
    { path: '/repo/alpha.ts', opts: { preview: false } },
    { path: '/repo/gamma.ts', opts: { background: true, defer: true, preview: false, line: 103, col: 3 } },
  ], 'already-open alpha.ts & beta.ts preserve their newer cursor positions; only closed gamma.ts receives saved task cursor');
});

// ---------------------------------------------------------------------------
// OT-16.29: Explain omissions when capturing a mixed local and remote editor task
// ---------------------------------------------------------------------------

test('OT-16.29: explains every omission across remote SSH, mixed local+remote, outside-root, unsaved, virtual, and unavailable tabs', () => {
  const { taskFiles } = loadTaskModules();

  // 1. Pure SSH target: never coerces SSH paths to local EditorLinks; exposes owning connection.
  const sshReport = taskFiles.buildEditorCaptureReport(
    {
      target: { kind: 'ssh', root: '/srv/app', connection_id: 'conn-prod-1', connection_name: 'prod-box' },
      collabRoom: null,
      collabIsGuest: false,
      focusedPath: '/srv/app/main.go',
      activeProject: null,
      projectRoots: [{ path: '/srv/app' }],
      cursorInfo: { line: 22, col: 4 },
      tabs: [
        { path: '/srv/app/main.go', name: 'main.go', content: 'secret body never copied' },
        { path: '/srv/app/handler.go', name: 'handler.go', content: 'secret body 2' },
      ],
    },
    'ws1',
  );
  assert.deepEqual(plain(sshReport.included), [], 'SSH paths must never be reinterpreted as local task files');
  assert.equal(sshReport.excluded.length, 2);
  assert.equal(sshReport.excluded[0].reason, 'remote-ssh');
  assert.match(sshReport.excluded[0].explanation, /prod-box/);
  assert.deepEqual(plain(sshReport.owningConnection), { id: 'conn-prod-1', name: 'prod-box', root: '/srv/app' });
  assert.equal(JSON.stringify(sshReport).includes('secret body'), false, 'capture report must never copy file contents');

  // 2. Mixed local target: qualifies local in-root files, explains every single omitted tab.
  const mixedReport = taskFiles.buildEditorCaptureReport(
    {
      target: { kind: 'local', workspace_id: 'ws1', root: '/repo' },
      collabRoom: null,
      collabIsGuest: false,
      focusedPath: '/repo/src/app.ts',
      activeProject: null,
      projectRoots: [{ path: '/repo' }],
      cursorInfo: { line: 15, col: 2 },
      tabs: [
        { path: '/repo/src/app.ts', name: 'app.ts', cursor: { line: 15, col: 2 } },
        { path: '/repo/src/util.ts', name: 'util.ts', cursor: { line: 40, col: 7 } },
        { path: '/srv/remote.go', name: 'remote.go', targetKind: 'ssh', connectionId: 'conn-ssh-2', connectionName: 'staging-ssh' },
        { path: '/other/outside.ts', name: 'outside.ts', external: true },
        { path: 'untitled:scratch-1', name: 'Scratch 1' },
        { path: 'jdt://contents/List.class', name: 'List.class' },
        { path: '/repo/src/broken.ts', name: 'broken.ts', error: 'Permission denied' },
      ],
    },
    'ws1',
  );
  assert.deepEqual(
    plain(mixedReport.included.map((x: { file: string; line: number; col: number }) => [x.file, x.line, x.col])),
    [
      ['/repo/src/app.ts', 15, 2],
      ['/repo/src/util.ts', 40, 7],
    ],
  );
  assert.deepEqual(
    plain(mixedReport.excluded.map((x: { label: string; reason: string }) => [x.label, x.reason])),
    [
      ['remote.go', 'remote-ssh'],
      ['outside.ts', 'outside-root'],
      ['Scratch 1', 'unsaved'],
      ['List.class', 'virtual'],
      ['broken.ts', 'unavailable'],
    ],
  );
  assert.deepEqual(plain(mixedReport.owningConnection), { id: 'conn-ssh-2', name: 'staging-ssh', root: '/repo' });
});

test('OT-16.29: owning SSH connection link selects the specific verified connection without auto-connecting and blocks revoked/missing owners', async () => {
  const apiPostCalls: string[] = [];
  let visibleConnections: Array<{ id: string; name: string; workspace_id?: string | null; kind: string }> = [
    { id: 'conn-staging', name: 'staging-ssh', workspace_id: 'ws1', kind: 'ssh' },
    { id: 'conn-prod', name: 'prod-ssh', workspace_id: 'ws1', kind: 'ssh' },
    { id: 'conn-other-ws', name: 'other-ws-ssh', workspace_id: 'ws2', kind: 'ssh' },
  ];
  let holdConnectionsFetch: ReturnType<typeof deferred<void>> | null = null;
  const { destinations, recentHistory, authState, routerCalls } = loadTaskModules({
    '../lib/api/client': {
      api: {
        get: async (url: string) => {
          if (holdConnectionsFetch) await holdConnectionsFetch.promise;
          assert.equal(url, '/workspaces/ws1/connections');
          return visibleConnections;
        },
        post: async (url: string) => {
          apiPostCalls.push(url);
          return {};
        },
      },
    },
  });
  const scope = { user: 'u1', workspace: 'ws1' };
  authState.can = (feat: string, action: string) => feat === 'connections' && action === 'view';
  assert.equal(destinations.canOpenConnectionLink(), true);

  // 1. Two different owning connections each navigate to their OWN scoped selection route (never generic 'connections' and never auto-connecting).
  assert.equal(await destinations.openOwningConnection(scope, { id: 'conn-staging', name: 'staging-ssh' }, () => true), true);
  assert.equal(await destinations.openOwningConnection(scope, { id: 'conn-prod', name: 'prod-ssh' }, () => true), true);
  assert.equal(routerCalls.length, 2);
  assert.match(routerCalls[0], /^go:connections\/recent\/visit-/);
  assert.match(routerCalls[1], /^go:connections\/recent\/visit-/);
  assert.notEqual(routerCalls[0], routerCalls[1], 'two different connection IDs must produce distinct selection targets');

  const uidStaging = routerCalls[0].replace('go:connections/recent/', '');
  const uidProd = routerCalls[1].replace('go:connections/recent/', '');
  const histEntries = recentHistory.readHistory(scope).entries;
  assert.deepEqual(
    plain(histEntries.find((e: { id: string }) => e.id === uidStaging)?.visit),
    { kind: 'connection', id: 'conn-staging', label: 'staging-ssh' },
  );
  assert.deepEqual(
    plain(histEntries.find((e: { id: string }) => e.id === uidProd)?.visit),
    { kind: 'connection', id: 'conn-prod', label: 'prod-ssh' },
  );
  assert.deepEqual(apiPostCalls, [], 'selecting the owning connection must NEVER auto-connect');

  // 2. Missing owner or connection in another workspace is rejected with ZERO navigation.
  routerCalls.length = 0;
  assert.equal(await destinations.openOwningConnection(scope, { id: 'conn-deleted', name: 'gone-ssh' }, () => true), false);
  assert.equal(await destinations.openOwningConnection(scope, { id: 'conn-other-ws', name: 'other-ws-ssh' }, () => true), false);
  assert.equal(await destinations.openOwningConnection(scope, null, () => true), false);
  assert.deepEqual(routerCalls, [], 'missing or out-of-workspace owner must not navigate');

  // 3. Revoked RBAC access (both up front and mid-flight during fetch) blocks navigation.
  holdConnectionsFetch = deferred<void>();
  const midFlightRevoke = destinations.openOwningConnection(scope, { id: 'conn-staging', name: 'staging-ssh' }, () => true);
  authState.can = () => false;
  holdConnectionsFetch.resolve();
  holdConnectionsFetch = null;
  assert.equal(await midFlightRevoke, false, 'access revoked mid-flight must block navigation');
  assert.equal(destinations.canOpenConnectionLink(), false);
  assert.equal(await destinations.openOwningConnection(scope, { id: 'conn-staging', name: 'staging-ssh' }, () => true), false);
  assert.deepEqual(routerCalls, [], 'must not navigate when connection access is revoked');
  visibleConnections = [];
});

// ---------------------------------------------------------------------------
// OT-16.32: Warm editor diagnostics stability & zero-copy warm hover
// ---------------------------------------------------------------------------

test('OT-16.32: cached tab switches keep warm LSP diagnostics intact across alternating large files and clear only on stale or cold LSP', () => {
  const bigA = Array.from({ length: 4000 }, (_, i) => `export const a${i} = ${i};`).join('\n');
  const bigB = Array.from({ length: 4000 }, (_, i) => `export const b${i} = ${i};`).join('\n');

  const countDiags = (st: EditorState): number => {
    let n = 0;
    forEachDiagnostic(st, () => { n += 1; });
    return n;
  };

  let stateA = EditorState.create({ doc: bigA });
  stateA = stateA.update(setDiagnostics(stateA, [{ from: 0, to: 12, severity: 'error', message: 'err in A' }])).state;
  let stateB = EditorState.create({ doc: bigB });
  stateB = stateB.update(setDiagnostics(stateB, [{ from: 0, to: 12, severity: 'warning', message: 'warn in B' }])).state;

  // Alternating warm switches keep diagnostics intact (0 reset effects -> 0 squiggle flicker).
  for (let i = 0; i < 6; i++) {
    const effA = keptDiagnosticsResetEffects(stateA, { lsp: true, stale: false, hasWarmLsp: true });
    const effB = keptDiagnosticsResetEffects(stateB, { lsp: true, stale: false, hasWarmLsp: true });
    assert.equal(effA.length, 0);
    assert.equal(effB.length, 0);
    assert.equal(countDiags(stateA), 1);
    assert.equal(countDiags(stateB), 1);
  }

  // Stale text or disconnected/cold LSP clears cached marks cleanly.
  assert.equal(shouldClearKeptDiagnostics({ lsp: true, stale: true, hasWarmLsp: true }), true);
  assert.equal(shouldClearKeptDiagnostics({ lsp: true, stale: false, hasWarmLsp: false }), true);
  const resetStale = keptDiagnosticsResetEffects(stateA, { lsp: true, stale: true, hasWarmLsp: true });
  stateA = stateA.update({ effects: resetStale }).state;
  assert.equal(countDiags(stateA), 0, 'stale cached document clears outdated diagnostics');
});

test('OT-16.32: paired baseline vs candidate warm hover eliminates whole-doc copies across alternating documents and rejects stale replies', async () => {
  const largeLinesA = Array.from({ length: 5000 }, (_, i) => `const value_${i} = pool.Submit(task_${i});`).join('\n');
  const largeLinesB = Array.from({ length: 5000 }, (_, i) => `const other_${i} = queue.Execute(job_${i});`).join('\n');
  const docA = EditorState.create({ doc: largeLinesA }).doc;
  const docB = EditorState.create({ doc: largeLinesB }).doc;

  // Line-local selector check is O(1) and never touches full doc.
  assert.equal(isSelectorTokenOnLine('const x = pool.Submit(t);', 'const x = pool.'.length), true);
  assert.equal(isSelectorTokenOnLine('const x = pool . Submit(t);', 'const x = pool . '.length), true);
  assert.equal(isSelectorTokenOnLine('const r = 1..Submit;', 'const r = 1..'.length), false);
  assert.equal(isSelectorTokenOnLine('const x = Submit(t);', 'const x = '.length), false);

  // Identical 40-hop alternating schedule (docA <-> docB, alternating tokens & replies)
  // used for BOTH baseline (eager doc.toString) and candidate (lazy reader) passes.
  const HOPS = 40;
  const schedule = Array.from({ length: HOPS }, (_, i) => (
    i % 2 === 0
      ? {
          doc: docA,
          filePath: '/repo/a.go',
          hoverWord: 'Submit',
          md: '```go\nfunc (p *Pool) Submit(task func())\n```',
          def: { path: '/repo/pool.go', line: 10 },
        }
      : {
          doc: docB,
          filePath: '/repo/b.go',
          hoverWord: 'Execute',
          md: '```go\nfunc (q *Queue) Execute(job func())\n```',
          def: { path: '/repo/queue.go', line: 24 },
        }
  ));

  let activeDoc: unknown = docA;
  const fakeView = { get state() { return { doc: activeDoc }; }, dom: { isConnected: true } };

  const runPairedPass = async (eagerBaseline: boolean) => {
    let toStringCalls = 0;
    let materializedBytes = 0;
    const samplesMs: number[] = [];
    for (let i = 0; i < schedule.length; i++) {
      const step = schedule[i];
      activeDoc = step.doc;
      const spyDoc = {
        toString: () => {
          toStringCalls += 1;
          const s = step.doc.toString();
          materializedBytes += s.length * 2; // UTF-16 bytes allocated by JS string materialization
          return s;
        },
      };
      const t0 = performance.now();
      const eagerText = eagerBaseline ? spyDoc.toString() : null;
      const reader = createLazyDocReader(spyDoc);
      const res = await resolveIdeHoverPipeline({
        hoverWord: step.hoverWord,
        warmLsp: true,
        filePath: step.filePath,
        isCurrent: () => isHoverStillCurrent(fakeView, step.doc),
        queryPooledHover: () => Promise.resolve(step.md),
        queryPooledDef: () => Promise.resolve(step.def),
        parsePooledMarkdown: (md) => ({ md }),
        queryColdHttpHover: async () => { throw new Error('warm LSP must not hit cold HTTP hover'); },
        extractLocalSourceFallback: () => { throw new Error('warm LSP hit must not run local AST fallback'); },
        getDocText: () => (eagerText !== null ? eagerText : reader.read()),
      });
      samplesMs.push(performance.now() - t0);
      assert.equal(res.stale, false);
      assert.equal(res.parsed?.md, step.md);
      if (!eagerBaseline) assert.equal(reader.materialized, false);
    }
    const sorted = [...samplesMs].sort((a, b) => a - b);
    const p95Ms = sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * 0.95))];
    const totalMs = samplesMs.reduce((a, b) => a + b, 0);
    return { toStringCalls, materializedBytes, p95Ms, totalMs };
  };

  // Warm up JIT with 2 alternating iterations before paired measurement.
  await runPairedPass(false);
  const baseline = await runPairedPass(true);
  const candidate = await runPairedPass(false);

  console.log(
    `[OT-16.32 paired benchmark] hops=${HOPS} baseline(toString=${baseline.toStringCalls}, materializedBytes=${baseline.materializedBytes}, p95=${baseline.p95Ms.toFixed(3)}ms, total=${baseline.totalMs.toFixed(2)}ms) candidate(toString=${candidate.toStringCalls}, materializedBytes=${candidate.materializedBytes}, p95=${candidate.p95Ms.toFixed(3)}ms, total=${candidate.totalMs.toFixed(2)}ms)`,
  );

  assert.equal(baseline.toStringCalls, HOPS, 'baseline eagerly flattens every alternating hover');
  assert.ok(baseline.materializedBytes > 8_000_000, `baseline allocates >8 MB of doc strings, got ${baseline.materializedBytes}`);
  assert.equal(candidate.toStringCalls, 0, 'candidate warm pooled hover must call doc.toString() zero times');
  assert.equal(candidate.materializedBytes, 0, 'candidate warm pooled hover must materialize zero whole-doc bytes');
  assert.ok(candidate.p95Ms < 25, `warm hover p95 should stay well under 25 ms, got ${candidate.p95Ms.toFixed(3)} ms`);

  // 2. Alternating documents mid-flight: stale replies in BOTH directions (A->B and B->A) are discarded!
  let toStringCallsA = 0;
  const spyDocA = { toString: () => { toStringCallsA += 1; return docA.toString(); } };
  let toStringCallsB = 0;
  const spyDocB = { toString: () => { toStringCallsB += 1; return docB.toString(); } };

  activeDoc = docA;
  const pendingHoverA = deferred<string | null>();
  const readerStaleA = createLazyDocReader(spyDocA);
  const inFlightA = resolveIdeHoverPipeline({
    hoverWord: 'Submit',
    warmLsp: true,
    filePath: '/repo/a.go',
    isCurrent: () => isHoverStillCurrent(fakeView, docA),
    queryPooledHover: () => pendingHoverA.promise,
    queryPooledDef: () => Promise.resolve(null),
    parsePooledMarkdown: (md) => ({ md }),
    queryColdHttpHover: async () => null,
    extractLocalSourceFallback: () => ({ md: 'should never run for stale doc' }),
    getDocText: () => readerStaleA.read(),
  });
  activeDoc = docB;
  pendingHoverA.resolve('```go\nfunc staleFromA()\n```');
  const staleResA = await inFlightA;
  assert.equal(staleResA.stale, true);
  assert.equal(staleResA.parsed, null, 'stale hover reply from docA must be ignored after switching to docB');

  const pendingHoverB = deferred<string | null>();
  const readerStaleB = createLazyDocReader(spyDocB);
  const inFlightB = resolveIdeHoverPipeline({
    hoverWord: 'Execute',
    warmLsp: true,
    filePath: '/repo/b.go',
    isCurrent: () => isHoverStillCurrent(fakeView, docB),
    queryPooledHover: () => pendingHoverB.promise,
    queryPooledDef: () => Promise.resolve(null),
    parsePooledMarkdown: (md) => ({ md }),
    queryColdHttpHover: async () => null,
    extractLocalSourceFallback: () => ({ md: 'should never run for stale doc' }),
    getDocText: () => readerStaleB.read(),
  });
  activeDoc = docA;
  pendingHoverB.resolve('```go\nfunc staleFromB()\n```');
  const staleResB = await inFlightB;
  assert.equal(staleResB.stale, true);
  assert.equal(staleResB.parsed, null, 'stale hover reply from docB must be ignored after switching back to docA');
  assert.equal(toStringCallsA, 0, 'stale hover A must not flatten docA');
  assert.equal(toStringCallsB, 0, 'stale hover B must not flatten docB');

  // 3. Cold fallback (warmLsp: false) lazily materializes docText once only when needed.
  activeDoc = docA;
  const coldReader = createLazyDocReader(spyDocA);
  const coldRes = await resolveIdeHoverPipeline<{ md: string } | { len: number }>({
    hoverWord: 'Submit',
    warmLsp: false,
    filePath: '/repo/a.go',
    isCurrent: () => isHoverStillCurrent(fakeView, docA),
    queryPooledHover: () => null,
    queryPooledDef: () => null,
    parsePooledMarkdown: (md) => ({ md }),
    queryColdHttpHover: async (txt) => ({ len: txt.length }),
    extractLocalSourceFallback: () => null,
    getDocText: () => coldReader.read(),
  });
  assert.equal(coldRes.stale, false);
  assert.equal(coldReader.materialized, true);
  assert.equal(toStringCallsA, 1, 'cold fallback materializes docText lazily exactly once');
});
