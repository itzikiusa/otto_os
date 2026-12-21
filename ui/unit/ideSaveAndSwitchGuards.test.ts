import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

class ApiError extends Error {
  status: number;
  constructor(status: number) { super(`HTTP ${status}`); this.status = status; }
}

function ideModules(
  api: Record<string, unknown>,
  confirmAnswers: boolean[] = [],
  chooseValue: string | null | (string | null)[] = null,
  globals: Record<string, unknown> = {},
) {
  const asked: string[] = [];
  const toastLog: string[] = [];
  const lsWrites: string[] = [];
  const confirmer = { ask: async (msg: string) => { asked.push(msg); return confirmAnswers.shift() ?? false; }, choose: async (msg: string) => {
    asked.push(msg);
    return { value: Array.isArray(chooseValue) ? (chooseValue.shift() ?? null) : chooseValue };
  } };
  const toasts = { success: (t: string) => toastLog.push(`ok:${t}`), error: (t: string) => toastLog.push(`err:${t}`), info: () => {} };
  const prefs = { autoSave: false, localHistoryEnabled: false, localHistoryRetentionDays: 7 };
  const client = { api, ApiError, getToken: () => '', laneFetch: () => { throw new Error('unused'); } };
  const imports = {
    svelte: { tick: async () => {} },
    '../../../lib/api/client': client,
    '../../../lib/components/cm-ide-drafts': { readIdeUndoDraft: () => null, removeIdeUndoDraft: () => {}, writeIdeUndoDraftImmediate: () => {} },
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => prefs },
    '../../../lib/confirm.svelte': { confirmer },
    '../../../lib/toast.svelte': { toasts },
    '../../../lib/toastError': { toastError: (t: string) => toastLog.push(`err:${t}`) },
    '../../../lib/ideProjectsModel': { loadNamedIdeProjectsLocal: () => [], saveNamedIdeProjectsLocal: () => {}, fetchNamedIdeProjectsFromServer: async () => [], parseNamedIdeProject: () => null },
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: {} },
    '../../../lib/storage': { lsGet: () => null, lsSet: (k: string) => { lsWrites.push(k); }, lsRemove: () => {} },
    '../../../lib/components/cm-ide-lsp': { disposePooledLspClients: async () => {} },
  };
  const opts = { relative: true };
  const cache = new Map();
  const buf = loadSource(new URL('../src/modules/ide/store/ideBufferPerf.ts', import.meta.url), imports, globals, opts, cache);
  const helpers = loadSource(new URL('../src/modules/ide/shell/ideProjectHelpers.ts', import.meta.url), imports, globals, opts, cache);
  const projects = loadSource(new URL('../src/modules/ide/shell/ideProjectsManager.ts', import.meta.url), imports, globals, opts, cache);
  return { buf, helpers, projects, asked, toastLog, prefs, lsWrites };
}

function tab(path: string, content: string, savedContent = content) {
  return { path, name: path.split('/').pop(), content, savedContent, dirty: content !== savedContent, eol: '\n', sha256: 'sha-0', readOnly: false, truncated: false };
}

function host(tabs: ReturnType<typeof tab>[]) {
  const target = { kind: 'local', workspace_id: null, root: '/repo', connection_id: null, connection_name: null };
  return {
    target, targetPayload: { ...target, project_folders: ['/repo'] }, tabs, activePath: tabs[0]?.path ?? null,
    canEditCollab: true, collabIsGuest: false, resolvePath: (p: string) => p,
    loadGutter: async () => {}, loadSymbols: async () => {},
  };
}

test('a second save of the same file waits for the first and sends the sha256 it got back', async () => {
  const sent: (string | undefined)[] = [];
  const first = deferred<{ sha256: string }>();
  let calls = 0;
  const api = { put: async (_p: string, body: { expected_sha256?: string }) => {
    sent.push(body.expected_sha256);
    calls += 1;
    return calls === 1 ? first.promise : { sha256: 'sha-2' };
  } };
  const { buf } = ideModules(api);
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'x = 2', 'x = 1')]);
  const a = buf.performSaveFile(h, perf, '/repo/a.ts', false, { silent: true });
  const b = buf.performSaveFile(h, perf, '/repo/a.ts');
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(sent, ['sha-0'], 'the second PUT must not start while the first is in flight');
  first.resolve({ sha256: 'sha-1' });
  assert.equal(await a, true);
  assert.equal(await b, true);
  assert.deepEqual(sent, ['sha-0', 'sha-1']);
  assert.equal(h.tabs[0].sha256, 'sha-2');
  assert.equal(perf.savesInFlight.size, 0);
});

test('a queued save with no path saves the tab that was active when it was requested', async () => {
  const sent: string[] = [];
  const first = deferred<{ sha256: string }>();
  const api = { put: async (_p: string, body: { path: string }) => {
    sent.push(body.path);
    return sent.length === 1 ? first.promise : { sha256: 'sha-2' };
  } };
  const { buf } = ideModules(api);
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'x = 2', 'x = 1'), tab('/repo/b.ts', 'y = 2', 'y = 1')]);
  const a = buf.performSaveFile(h, perf, '/repo/a.ts', false, { silent: true });
  const queued = buf.performSaveFile(h, perf);
  h.activePath = '/repo/b.ts';
  first.resolve({ sha256: 'sha-1' });
  assert.equal(await a, true);
  assert.equal(await queued, true);
  assert.deepEqual(sent, ['/repo/a.ts', '/repo/a.ts']);
  assert.equal(h.tabs[1].dirty, true, 'b was never asked to save');
});

test('Overwrite disk after a 409 re-saves inside the queued save instead of waiting on itself', async () => {
  const sent: (string | undefined)[] = [];
  const api = { put: async (_p: string, body: { expected_sha256?: string }) => {
    sent.push(body.expected_sha256);
    if (sent.length === 1) throw new ApiError(409);
    return { sha256: 'sha-forced' };
  } };
  const { buf } = ideModules(api, [], 'overwrite');
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'mine', 'theirs')]);
  assert.equal(await buf.performSaveFile(h, perf, '/repo/a.ts'), true);
  assert.deepEqual(sent, ['sha-0', undefined], 'the forced PUT drops expected_sha256');
  assert.equal(h.tabs[0].sha256, 'sha-forced');
  assert.equal(perf.conflictedPaths.has('/repo/a.ts'), false);
  assert.equal(perf.savesInFlight.size, 0);
});

test('switching to a named project keeps the current tabs when the discard prompt is declined', async () => {
  const { projects, lsWrites } = ideModules({});
  const switches: unknown[] = [];
  let answer = false;
  const h = {
    ...host([tab('/repo/a.ts', 'edited', 'saved')]),
    namedProjects: [{ id: 'p2', name: 'other', primary_root: '/other', folders: ['/other'] }],
    activeProjectId: 'p1', additionalRoots: [], hasClosedAllTabs: false,
    confirmDiscardUnsaved: async () => answer,
    setLocalTarget: async (root: string, _ws: unknown, opts: unknown) => { switches.push([root, opts]); return true; },
    openFile: async () => {},
  };
  await projects.activateNamedProject(h, 'p2');
  assert.deepEqual(switches, [], 'declined: no switch');
  assert.deepEqual(lsWrites, [], 'declined: the old project tabs are not snapshotted');
  answer = true;
  await projects.activateNamedProject(h, 'p2');
  assert.equal(switches.length, 1);
  assert.equal((switches[0] as [string, { discardConfirmed: boolean }])[0], '/other');
  assert.equal((switches[0] as [string, { discardConfirmed: boolean }])[1].discardConfirmed, true, 'already asked: setLocalTarget must not ask again');
});

test('switching target asks before dropping unsaved tabs and stops when declined', async () => {
  const { buf, helpers, asked } = ideModules({}, [], [null, 'discard']);
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'edited', 'saved'), tab('/repo/b.ts', 'same')]);
  let flushed = 0;
  const noSave = async () => false;
  assert.equal(await helpers.confirmDiscardOnSwitch(h, perf, async () => { flushed += 1; }, noSave), false);
  assert.equal(asked.length, 1);
  assert.match(asked[0], /“a\.ts” has unsaved changes/);
  assert.equal(flushed, 0, 'autosave off: nothing to flush');
  assert.equal(await helpers.confirmDiscardOnSwitch(h, perf, async () => {}, noSave), true);
  const clean = host([tab('/repo/b.ts', 'same')]);
  assert.equal(await helpers.confirmDiscardOnSwitch(clean, perf, async () => {}, noSave), true);
  assert.equal(asked.length, 2, 'clean tabs switch without a prompt');
});

test('switching target offers Save all: saved tabs switch, a failed save stays', async () => {
  const { buf, helpers } = ideModules({}, [], ['save', 'save']);
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'edited', 'saved'), tab('/repo/b.ts', 'same')]);
  const saved: string[] = [];
  const save = async (p: string) => {
    saved.push(p);
    const t = h.tabs.find((x) => x.path === p)!;
    t.savedContent = t.content; t.dirty = false;
    return true;
  };
  assert.equal(await helpers.confirmDiscardOnSwitch(h, perf, async () => {}, save), true);
  assert.deepEqual(saved, ['/repo/a.ts'], 'only the dirty tab is saved');
  const h2 = host([tab('/repo/c.ts', 'edited', 'saved')]);
  assert.equal(await helpers.confirmDiscardOnSwitch(h2, perf, async () => {}, async () => false), false);
});

function depsModel(post: () => Promise<unknown>) {
  const toastLog: string[] = [];
  const toasts = { success: (t: string) => toastLog.push(`ok:${t}`), error: (t: string) => toastLog.push(`err:${t}`), info: () => {} };
  const mod = loadSource(new URL('../src/lib/components/cm-ide-deps-model.ts', import.meta.url), {
    '../api/client.ts': { api: { post }, ApiError },
    '../toast.svelte.ts': { toasts },
  }, {}, { relative: true });
  return { mod, toastLog };
}

const GO_MOD = 'module x\n\ngo 1.22\n\nrequire github.com/a/b v1.0.0\n';
const DEP = { name: 'github.com/a/b', current_version: 'v1.0.0', line: 5 };

test('a dependency update the daemon failed to run is reported, not faked with a text edit', async () => {
  const { mod, toastLog } = depsModel(async () => { throw new ApiError(500); });
  const res = await mod.executeIdeDepAction({ root: '/repo', path: '/repo/go.mod', content: GO_MOD, action: 'update_one', dep: DEP, version: 'v1.2.0' });
  assert.equal(res.ok, false);
  assert.equal(res.updated_content, undefined);
  assert.match(toastLog.join(), /^err:Couldn’t run/);
});

test('an action whose tool did not run (200, ok false) is reported', async () => {
  const { mod, toastLog } = depsModel(async () => ({ ok: false, output: "failed to run 'go': No such file or directory" }));
  const res = await mod.executeIdeDepAction({ root: '/repo', path: '/repo/go.mod', content: GO_MOD, action: 'tidy' });
  assert.equal(res.ok, false);
  assert.match(toastLog.join(), /^err:Couldn’t run tidy/);
});

test('an action the daemon has no runner for (400) falls back to editing the manifest text', async () => {
  const { mod, toastLog } = depsModel(async () => { throw new ApiError(400); });
  const res = await mod.executeIdeDepAction({ root: '/repo', path: '/repo/go.mod', content: GO_MOD, action: 'update_one', dep: DEP, version: 'v1.2.0' });
  assert.equal(res.ok, true);
  assert.match(res.updated_content, /github\.com\/a\/b v1\.2\.0/);
  assert.match(toastLog.join(), /^ok:Updated github\.com\/a\/b/);
});

test('performCloseTab keeps the tab open if newer keystrokes arrive while Save is in flight (#45)', async () => {
  const writeGate = deferred<{ sha256: string }>();
  const api = { put: async () => writeGate.promise };
  const { buf } = ideModules(api, [], 'save');
  const perf = new buf.IdeBufferPerfController();
  const t = tab('/repo/edit.ts', 'v1-unsaved', 'v0-disk');
  const h = {
    ...host([t]),
    hasClosedAllTabs: false,
    splitPath: null,
    closeSplit: () => {},
    saveFile: (p: string) => buf.performSaveFile(h, perf, p),
  };

  const closing = buf.performCloseTab(h, perf, '/repo/edit.ts');
  await new Promise((r) => setTimeout(r, 0));
  // User types newer text while the save HTTP PUT is still pending.
  perf.recordEdit(h, '/repo/edit.ts', 'v2-typed-during-save');
  writeGate.resolve({ sha256: 'sha-1' });
  await closing;

  assert.equal(h.tabs.length, 1, 'tab must remain open because newer edits arrived during save');
  assert.equal(perf.isTabDirty(h.tabs[0]), true);
  assert.equal(perf.getBuffer(h, '/repo/edit.ts'), 'v2-typed-during-save');
});

test('OT-16.01: threeWayMergeLines merges independent edits cleanly and exposes original base on overlapping conflicts', async () => {
  const { threeWayMergeLines } = await import('../src/modules/ide/store/ideConflictMerge.ts');
  const base = 'const a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n';
  const mine = 'const a = 100;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n';
  const theirs = 'const a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 400;\n';

  const clean = threeWayMergeLines(base, mine, theirs, 'On disk · Agent edit');
  assert.equal(clean.kind, 'clean');
  assert.equal(clean.conflicts.length, 0);
  assert.equal(clean.mergedText, 'const a = 100;\nconst b = 2;\nconst c = 3;\nconst d = 400;\n');

  const conflictMine = 'const a = 111;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n';
  const conflictTheirs = 'const a = 222;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n';
  const conflicted = threeWayMergeLines(base, conflictMine, conflictTheirs, 'On disk · Agent edit');
  assert.equal(conflicted.kind, 'conflict');
  assert.equal(conflicted.conflicts.length, 1);
  assert.equal(conflicted.conflicts[0].baseStartLine, 1);
  assert.deepEqual(conflicted.conflicts[0].baseLines, ['const a = 1;']);
  assert.deepEqual(conflicted.conflicts[0].mineLines, ['const a = 111;']);
  assert.deepEqual(conflicted.conflicts[0].theirsLines, ['const a = 222;']);
  assert.match(conflicted.mergedText, /\|\|\|\|\|\|\| Last shared revision\nconst a = 1;\n/);
});

test('OT-16.01: interleaved typing + external agent edit + delayed save merges both independent edits without losing fresh keystrokes', async () => {
  const base = 'const a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n';
  const agentDisk = 'const a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 40;\n';
  const firstPut = deferred<never>();
  const putBodies: Array<{ content: string; expected_sha256?: string }> = [];
  const api = {
    get: async () => ({ path: '/repo/a.ts', content: agentDisk, sha256: 'sha-agent', read_only: false, truncated: false, binary: false }),
    put: async (_p: string, body: { content: string; expected_sha256?: string }) => {
      putBodies.push({ content: body.content, expected_sha256: body.expected_sha256 });
      if (putBodies.length === 1) return firstPut.promise;
      return { sha256: 'sha-merged' };
    },
  };
  const infoLog: string[] = [];
  const { buf } = ideModules(api);
  const perf = new buf.IdeBufferPerfController();
  const t = tab('/repo/a.ts', 'const a = 10;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n', base);
  const replaced: string[] = [];
  const h = {
    ...host([t]),
    targetQuery: (extra: Record<string, string>) => new URLSearchParams(extra).toString(),
    replaceBufferContent: (_p: string, next: string) => { replaced.push(next); return true; },
    describeConflictOrigin: () => ({ kind: 'agent', label: 'Agent edit (Claude)', sessionId: 's1', sessionTitle: 'Claude' }),
  };

  // Start delayed save of user's v1 edit while agent edits line 4 on disk and user types v2 on line 1.
  const saving = buf.performSaveFile(h, perf, '/repo/a.ts');
  await new Promise((r) => setTimeout(r, 0));
  perf.recordEdit(h, '/repo/a.ts', 'const a = 100;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n');
  firstPut.reject(new ApiError(409));

  assert.equal(await saving, true);
  assert.equal(putBodies.length, 2);
  assert.equal(putBodies[0].expected_sha256, 'sha-0');
  assert.equal(putBodies[1].expected_sha256, 'sha-agent', 're-save uses fresh disk sha instead of blind overwrite');
  const expectedMerged = 'const a = 100;\nconst b = 2;\nconst c = 3;\nconst d = 40;\n';
  assert.equal(putBodies[1].content, expectedMerged, 'both user v2 edit and agent line-4 edit are preserved');
  assert.equal(replaced.at(-1), expectedMerged);
  assert.equal(h.tabs[0].sha256, 'sha-merged');
  assert.equal(perf.isTabDirty(h.tabs[0]), false);
  assert.equal(infoLog.length, 0);
});

test('OT-16.01: overlapping agent edit conflict identifies agent origin, quotes original base, and passes baseText to Compare', async () => {
  const base = "const title = 'original';\nconst count = 1;\n";
  const mine = "const title = 'user-edit';\nconst count = 1;\n";
  const agentDisk = "const title = 'agent-edit';\nconst count = 1;\n";
  const dispatched: Array<{ type: string; detail: Record<string, unknown> }> = [];
  const api = {
    get: async () => ({ path: '/repo/a.ts', content: agentDisk, sha256: 'sha-agent', read_only: false, truncated: false, binary: false }),
    put: async () => { throw new ApiError(409); },
  };
  const { buf, asked } = ideModules(api, [], 'compare', {
    window: {
      dispatchEvent: (ev: { type: string; detail: Record<string, unknown> }) => { dispatched.push(ev); return true; },
    },
    CustomEvent: class {
      type: string;
      detail: Record<string, unknown>;
      constructor(type: string, init?: { detail?: Record<string, unknown> }) { this.type = type; this.detail = init?.detail ?? {}; }
    },
  });
  const perf = new buf.IdeBufferPerfController();
  const h = {
    ...host([tab('/repo/a.ts', mine, base)]),
    targetQuery: (extra: Record<string, string>) => new URLSearchParams(extra).toString(),
    describeConflictOrigin: () => ({ kind: 'agent', label: 'Agent edit (Claude)', sessionId: 's1', sessionTitle: 'Claude' }),
  };

  assert.equal(await buf.performSaveFile(h, perf, '/repo/a.ts'), false);
  assert.equal(asked.length, 1);
  assert.match(asked[0], /Agent edit \(Claude\)/, 'conflict prompt identifies the agent edit');
  assert.match(asked[0], /Last shared revision: const title = 'original';/, 'conflict prompt shows original shared base');
  assert.equal(dispatched.length, 1);
  assert.equal(dispatched[0].type, 'otto:ide-open-compare');
  assert.equal(dispatched[0].detail.leftLabel, 'On disk · Agent edit (Claude)');
  assert.equal(dispatched[0].detail.clipboardText, agentDisk);
  assert.equal(dispatched[0].detail.baseText, base);
  assert.equal(dispatched[0].detail.baseLabel, 'Last shared revision (base)');
  assert.equal(perf.conflictDetails.get('/repo/a.ts')?.baseContent, base);
});

test('OT-16.01: closing a tab during a 409 auto-merge re-save never loses fresh keystrokes', async () => {
  const base = 'line1\nline2\nline3\n';
  const agentDisk = 'line1\nline2\nline3-agent\n';
  const secondPut = deferred<{ sha256: string }>();
  let putCount = 0;
  const api = {
    get: async () => ({ path: '/repo/close.ts', content: agentDisk, sha256: 'sha-agent', read_only: false, truncated: false, binary: false }),
    put: async () => {
      putCount += 1;
      if (putCount === 1) throw new ApiError(409);
      return secondPut.promise;
    },
  };
  const { buf } = ideModules(api, [], 'save');
  const perf = new buf.IdeBufferPerfController();
  const t = tab('/repo/close.ts', 'line1-user\nline2\nline3\n', base);
  const h = {
    ...host([t]),
    hasClosedAllTabs: false,
    splitPath: null,
    closeSplit: () => {},
    targetQuery: (extra: Record<string, string>) => new URLSearchParams(extra).toString(),
    saveFile: (p: string) => buf.performSaveFile(h, perf, p),
  };

  const closing = buf.performCloseTab(h, perf, '/repo/close.ts');
  // Wait until the 409 auto-merge has issued PUT #2.
  while (putCount < 2) await new Promise((r) => setTimeout(r, 0));
  // User types fresh keystrokes while the auto-merged PUT #2 is still in flight.
  perf.recordEdit(h, '/repo/close.ts', 'line1-user\nline2-fresh-keystrokes\nline3-agent\n');
  secondPut.resolve({ sha256: 'sha-merged' });

  assert.equal(await closing, false, 'tab must remain open so fresh keystrokes are never lost');
  assert.equal(h.tabs.length, 1);
  assert.equal(perf.isTabDirty(h.tabs[0]), true);
  assert.equal(perf.getBuffer(h, '/repo/close.ts'), 'line1-user\nline2-fresh-keystrokes\nline3-agent\n');
});

test('OT-16.01: real IdeStore.describeConflictOrigin attributes strictly by (target, file, revision) and never guesses first active agent', async () => {
  const wsMock = {
    sessions: [
      { id: 'sess-claude', kind: 'agent', status: 'running', title: 'Claude', provider: 'claude', workspace_id: 'ws-1' },
      { id: 'sess-codex', kind: 'agent', status: 'running', title: 'Codex', provider: 'codex', workspace_id: 'ws-1' },
    ],
  };
  const conflictMod = await import('../src/modules/ide/store/ideConflictMerge.ts');
  const provMod = await import('../src/modules/ide/store/ideAgentWriteProvenance.ts');
  const { LiveRegistry } = loadSource(new URL('../src/lib/live.ts', import.meta.url), { './poll': {} });
  provMod.clearPendingAgentWrites();
  const liveBus = new LiveRegistry();

  // Load the REAL ideStore.svelte.ts module to exercise its actual describeConflictOrigin method!
  const noop = () => {};
  const storeImports = {
    '../../lib/api/client': { api: { bg: { get: async () => null } }, ApiError },
    '../../lib/fileUri': { fileUriToPath: (u: string) => u, pathToFileUri: (p: string) => p },
    '../../lib/idePreferences.svelte': { idePreferences: { maxOpenTabs: 20 } },
    '../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { sync: noop, update: noop } },
    '../../lib/live': { appLive: liveBus },
    '../../lib/poll': {},
    '../../lib/storage': { lsGet: () => null, lsSet: noop, lsRemove: noop },
    '../../lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', ws: wsMock },
    '../../lib/toastError': { toastError: noop },
    './ideTargetRequest': loadSource(new URL('../src/modules/ide/ideTargetRequest.ts', import.meta.url), {}),
    './shell/ideProjectHelpers': new Proxy(
      {
        canonicalizeLocalProjectPath: (p: string) => p,
        normalizeRootPath: (p: string) => p,
      },
      { get: (t, k) => (k in t ? t[k as keyof typeof t] : noop) },
    ),
    './editor/ideSavePrep': { queueFormat: noop, saveEditorFile: noop },
    './store/ideSelection': { applyFallbackPrefixSuffix: () => '', computeFallbackSelection: () => null },
    './store/ideBufferPerf': { IdeBufferPerfController: class {}, loadWorkspaceOpenTabs: () => [], nextTabAccessStamp: () => 1, performAgentEdit: noop, performCloseTab: noop, performOpenFile: noop, saveWorkspaceOpenTabs: noop },
    './store/ideStateSlices.svelte': {
      IdeCollabState: class {}, IdeDebugState: class {}, IdeTargetEnvState: class {},
      computeIdeProjectRoots: () => [], sortedProjectFolders: () => [], fetchIdeWorkspaceTree: noop, loadIdeWorkspaceTree: noop,
      persistIdeTreeExpansion: noop, relistIdeTreeDir: noop, toggledExpansion: () => new Set(), withoutAutoExpandingNewRoots: () => new Set(),
      normalizePathDiagnostics: () => [], onIdeTargetReset: noop, performCloseTabBatch: noop, performCloseTabsToRight: noop,
      resetTargetLifecycleState: noop, syncAdditionalRootsFromEnvState: noop,
    },
    './store/ideTabOrder': { cycleTabPath: () => null, reorderTabs: (t: unknown) => t },
    './search/ideFindInPathState.svelte': { ideFindInPath: {} },
    './store/ideParkedRuns': { setParkedRunReopener: noop },
    './store/ideRunStop': { restartRun: noop, showIdeRun: noop, stopIdeRun: noop },
    './store/ideLazyModules': { debugEnvLoaded: () => false, lspRequested: () => false, loadCollabMod: noop, loadDebugEnvMod: noop, loadLspMod: noop, loadProjMod: noop, loadRepoActionsMod: noop },
    './store/ideRepoTestAndBuildTags': { resolveRepoGoBuildTags: () => [], resolveRepoRootForPath: () => '/repo' },
    './store/ideLaunchGuard': { prepareLaunch: noop },
    './store/ideDebugHub': { IdeDebugHub: class {} },
    './store/ideConflictMerge': conflictMod,
    './store/ideAgentWriteProvenance': provMod,
    './shell/pickerDraft': { newPickerDraft: () => ({}) },
    './store/ideTypes': {},
  };
  const ideStoreMod = loadSource(
    new URL('../src/modules/ide/ideStore.svelte.ts', import.meta.url),
    storeImports,
    {},
    { relative: false },
  );
  const store = ideStoreMod.ide;
  store.target = { kind: 'local', workspace_id: 'ws-1', root: '/repo', connection_id: null, connection_name: null };

  // 1. Codex (second in ws.sessions, behind Claude) writes /repo/app.ts at revision sha-codex-1.
  conflictMod.recordAgentFileWrite({
    target: store.target,
    path: '/repo/app.ts',
    revisionSha256: 'sha-codex-1',
    sessionId: 'sess-codex',
    sessionTitle: 'Codex',
  });

  const codexOrigin = store.describeConflictOrigin('/repo/app.ts', 'sha-codex-1');
  assert.equal(codexOrigin.kind, 'agent');
  assert.equal(codexOrigin.sessionId, 'sess-codex');
  assert.equal(codexOrigin.label, 'Agent edit (Codex)', 'must attribute to Codex, NOT Claude (first in ws.sessions)');

  // 2. Human / unrelated writer edits /repo/app.ts to sha-human-2 while Claude & Codex are both active.
  const humanOrigin = store.describeConflictOrigin('/repo/app.ts', 'sha-human-2');
  assert.equal(humanOrigin.kind, 'external', 'unrelated disk edit must NEVER be attributed to Claude or Codex');
  assert.match(humanOrigin.label, /External edit on disk/i);

  // 3. Same revision hash on a DIFFERENT file or DIFFERENT target must NOT misattribute to Codex.
  assert.equal(store.describeConflictOrigin('/repo/other.ts', 'sha-codex-1').kind, 'external');
  store.target = { kind: 'ssh', workspace_id: 'ws-1', root: '/repo', connection_id: 'conn-1', connection_name: 'prod' };
  assert.equal(store.describeConflictOrigin('/repo/app.ts', 'sha-codex-1').kind, 'external');
  store.target = { kind: 'local', workspace_id: 'ws-1', root: '/repo', connection_id: null, connection_name: null };

  // 4. End-to-end 409 conflict through performSaveFile wired to the REAL store.describeConflictOrigin:
  const base = "const v = 'base';\n";
  const mine = "const v = 'mine';\n";
  let diskContent = "const v = 'codex';\n";
  let diskSha = 'sha-codex-1';
  const api = {
    get: async () => ({ path: '/repo/app.ts', content: diskContent, sha256: diskSha, read_only: false, truncated: false, binary: false }),
    put: async () => { throw new ApiError(409); },
  };
  const { buf, asked } = ideModules(api, [], [null, null]);
  const perf = new buf.IdeBufferPerfController();
  const h = {
    ...host([tab('/repo/app.ts', mine, base)]),
    targetQuery: (extra: Record<string, string>) => new URLSearchParams(extra).toString(),
    describeConflictOrigin: (p: string, sha?: string | null) => store.describeConflictOrigin(p, sha),
  };

  assert.equal(await buf.performSaveFile(h, perf, '/repo/app.ts'), false);
  assert.match(asked[0], /Agent edit \(Codex\)/, '409 prompt must name Codex from verified write provenance');
  assert.doesNotMatch(asked[0], /Claude/);

  // Now simulate a person editing /repo/app.ts to a new revision while Claude & Codex remain active.
  diskContent = "const v = 'human';\n";
  diskSha = 'sha-human-2';
  assert.equal(await buf.performSaveFile(h, perf, '/repo/app.ts'), false);
  assert.match(asked[1], /external disk edit/i, 'unverified disk edit must be labeled external, not Claude');
  assert.doesNotMatch(asked[1], /Claude|Codex/);

  provMod.clearPendingAgentWrites();
});

test('OT-16.01 R2-1: production appLive ingestion attributes Codex file_change/transcript write with two active agents and falls back to unverified for unrelated writer', async () => {
  const wsMock = {
    sessions: [
      { id: 'sess-claude', kind: 'agent', status: 'running', title: 'Claude', provider: 'claude', workspace_id: 'ws-1', cwd: '/repo' },
      { id: 'sess-codex', kind: 'agent', status: 'running', title: 'Codex', provider: 'codex', workspace_id: 'ws-1', cwd: '/repo' },
    ],
  };
  const conflictMod = await import('../src/modules/ide/store/ideConflictMerge.ts');
  const provMod = await import('../src/modules/ide/store/ideAgentWriteProvenance.ts');
  const { LiveRegistry } = loadSource(new URL('../src/lib/live.ts', import.meta.url), { './poll': {} });
  provMod.clearPendingAgentWrites();
  const liveBus = new LiveRegistry();

  const base = "const mode = 'base';\n";
  const mine = "const mode = 'user-local';\n";
  let diskContent = "const mode = 'codex-v1';\n";
  let diskSha = 'sha-codex-live-1';

  const noop = () => {};
  const storeImports = {
    '../../lib/api/client': {
      api: {
        bg: {
          get: async () => ({ path: '/repo/app.ts', content: diskContent, sha256: diskSha, read_only: false, truncated: false, binary: false }),
        },
      },
      ApiError,
    },
    '../../lib/fileUri': { fileUriToPath: (u: string) => u, pathToFileUri: (p: string) => p },
    '../../lib/idePreferences.svelte': { idePreferences: { maxOpenTabs: 20 } },
    '../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { sync: noop, update: noop } },
    '../../lib/live': { appLive: liveBus },
    '../../lib/poll': {},
    '../../lib/storage': { lsGet: () => null, lsSet: noop, lsRemove: noop },
    '../../lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', ws: wsMock },
    '../../lib/toastError': { toastError: noop },
    './ideTargetRequest': loadSource(new URL('../src/modules/ide/ideTargetRequest.ts', import.meta.url), {}),
    './shell/ideProjectHelpers': new Proxy(
      { canonicalizeLocalProjectPath: (p: string) => p, normalizeRootPath: (p: string) => p },
      { get: (t, k) => (k in t ? t[k as keyof typeof t] : noop) },
    ),
    './editor/ideSavePrep': { queueFormat: noop, saveEditorFile: noop },
    './store/ideSelection': { applyFallbackPrefixSuffix: () => '', computeFallbackSelection: () => null },
    './store/ideBufferPerf': { IdeBufferPerfController: class {}, loadWorkspaceOpenTabs: () => [], nextTabAccessStamp: () => 1, performAgentEdit: noop, performCloseTab: noop, performOpenFile: noop, saveWorkspaceOpenTabs: noop },
    './store/ideStateSlices.svelte': {
      IdeCollabState: class {}, IdeDebugState: class {}, IdeTargetEnvState: class {},
      computeIdeProjectRoots: () => [], sortedProjectFolders: () => [], fetchIdeWorkspaceTree: noop, loadIdeWorkspaceTree: noop,
      persistIdeTreeExpansion: noop, relistIdeTreeDir: noop, toggledExpansion: () => new Set(), withoutAutoExpandingNewRoots: () => new Set(),
      normalizePathDiagnostics: () => [], onIdeTargetReset: noop, performCloseTabBatch: noop, performCloseTabsToRight: noop,
      resetTargetLifecycleState: noop, syncAdditionalRootsFromEnvState: noop,
    },
    './store/ideTabOrder': { cycleTabPath: () => null, reorderTabs: (t: unknown) => t },
    './search/ideFindInPathState.svelte': { ideFindInPath: {} },
    './store/ideParkedRuns': { setParkedRunReopener: noop },
    './store/ideRunStop': { restartRun: noop, showIdeRun: noop, stopIdeRun: noop },
    './store/ideLazyModules': { debugEnvLoaded: () => false, lspRequested: () => false, loadCollabMod: noop, loadDebugEnvMod: noop, loadLspMod: noop, loadProjMod: noop, loadRepoActionsMod: noop },
    './store/ideRepoTestAndBuildTags': { resolveRepoGoBuildTags: () => [], resolveRepoRootForPath: () => '/repo' },
    './store/ideLaunchGuard': { prepareLaunch: noop },
    './store/ideDebugHub': { IdeDebugHub: class {} },
    './store/ideConflictMerge': conflictMod,
    './store/ideAgentWriteProvenance': provMod,
    './shell/pickerDraft': { newPickerDraft: () => ({}) },
    './store/ideTypes': {},
  };

  // Boot the REAL IdeStore — its constructor wires appLive -> attachIdeAgentWriteProvenance!
  const store = loadSource(
    new URL('../src/modules/ide/ideStore.svelte.ts', import.meta.url),
    storeImports,
    {},
    { relative: false },
  ).ide;
  store.target = { kind: 'local', workspace_id: 'ws-1', root: '/repo', connection_id: null, connection_name: null };

  // 1) Codex completes a runtime file_change on /repo/app.ts (NO manual recordAgentFileWrite!).
  liveBus.dispatch({
    type: 'agent_runtime_event',
    event: {
      session_id: 'sess-codex',
      type: 'turn_item.updated',
      turn_item: {
        id: 'item-codex-1',
        turn_id: 'turn-1',
        ordinal: 1,
        type: 'file_change',
        status: 'completed',
        title: 'Edit app.ts',
        file_name: 'app.ts',
        old_str: "const mode = 'base';",
        new_str: "const mode = 'codex-v1';",
        started_at: null,
        completed_at: null,
        updated_at: '2026-01-01T00:00:00Z',
      },
    },
  });
  await new Promise((r) => setTimeout(r, 0));

  const api = {
    get: async () => ({ path: '/repo/app.ts', content: diskContent, sha256: diskSha, read_only: false, truncated: false, binary: false }),
    put: async () => { throw new ApiError(409); },
  };
  const { buf, asked } = ideModules(api, [], [null, null, null]);
  const perf = new buf.IdeBufferPerfController();
  const h = {
    ...host([tab('/repo/app.ts', mine, base)]),
    targetQuery: (extra: Record<string, string>) => new URLSearchParams(extra).toString(),
    reconcileDiskWriteProvenance: (p: string, c: string, s: string, b: string) => store.reconcileDiskWriteProvenance(p, c, s, b),
    describeConflictOrigin: (p: string, s?: string | null) => store.describeConflictOrigin(p, s),
  };

  assert.equal(await buf.performSaveFile(h, perf, '/repo/app.ts'), false);
  assert.match(asked[0], /Agent edit \(Codex\)/, 'live agent_runtime_event must attribute 409 conflict to Codex, NOT Claude');
  assert.doesNotMatch(asked[0], /Claude/);

  // 2) Next, Claude writes /repo/app.ts via transcript_appended edit tool call -> attributes to Claude!
  diskContent = "const mode = 'claude-v2';\n";
  diskSha = 'sha-claude-live-2';
  liveBus.dispatch({
    type: 'transcript_appended',
    session_id: 'sess-claude',
    turns: [{
      id: 'turn-claude-2',
      role: 'assistant',
      blocks: [{
        kind: 'tool_call',
        tool: 'edit',
        name: 'Edit',
        title: 'Edit app.ts',
        input: { file_path: '/repo/app.ts', old_string: "const mode = 'base';", new_string: "const mode = 'claude-v2';" },
        result: { ok: true, file_path: '/repo/app.ts', patch: null, text: 'ok', truncated: false, bytes: 2, image_ids: [] },
      }],
    }],
  });
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(await buf.performSaveFile(h, perf, '/repo/app.ts'), false);
  assert.match(asked[1], /Agent edit \(Claude\)/, 'live transcript_appended edit must attribute new revision to Claude');
  assert.doesNotMatch(asked[1], /Codex/);

  // 3) Unrelated human writer edits /repo/app.ts while BOTH Claude & Codex remain active -> unverified external!
  diskContent = "const mode = 'human-v3';\n";
  diskSha = 'sha-human-live-3';
  assert.equal(await buf.performSaveFile(h, perf, '/repo/app.ts'), false);
  assert.match(asked[2], /external disk edit/i, 'unrelated writer must retain external/unverified fallback');
  assert.doesNotMatch(asked[2], /Claude|Codex/);

  provMod.clearPendingAgentWrites();
});
