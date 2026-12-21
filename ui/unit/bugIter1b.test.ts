// Regression tests for Iteration 1 Wave 1B UI bug fixes across
// ui/src/lib/ and ui/src/modules/{agents,ci,database,design-hall,git}/.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

// 1. GitPanelWorktrees.svelte — pruneStale count capture, repoId across confirm, ABA loadSeq + URL encoding
test('GitPanelWorktrees.pruneStale toasts actual removed count and drops stale repo switch across confirm', async () => {
  const toasts: Array<[string, string]> = [];
  const posted: string[] = [];
  const confirm = deferred<boolean>();
  const s = componentFunctions(src('modules/git/GitPanelWorktrees.svelte'), ['pruneStale'], {
    repoId: 'repo/a',
    staleCount: 3,
    busyPath: '',
    worktrees: [
      { path: '/wt/1', prunable: true },
      { path: '/wt/2', prunable: true },
      { path: '/wt/3', prunable: true },
    ],
    plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`,
    confirmer: { ask: () => confirm.promise },
    api: {
      post: async (url: string) => {
        posted.push(url);
        return [{ path: '/wt/main', prunable: false }];
      },
    },
    toasts: { success: (t: string, m: string) => toasts.push([t, m]) },
    toastError: assert.fail,
  });

  const p = s.pruneStale();
  confirm.resolve(true);
  await p;
  assert.equal(posted[0], '/repos/repo%2Fa/worktrees/prune');
  assert.equal(toasts[0]?.[1], '3 stale worktree entrys removed');
  assert.equal(s.worktrees.length, 1);

  // Switching repo while confirm is open must abort the prune completely.
  const confirm2 = deferred<boolean>();
  s.confirmer.ask = () => confirm2.promise;
  s.staleCount = 2;
  s.repoId = 'repo/a';
  const p2 = s.pruneStale();
  s.repoId = 'repo/b';
  confirm2.resolve(true);
  await p2;
  assert.equal(posted.length, 1);
});

test('GitPanelWorktrees.load drops ABA stale responses and encodes repoId', async () => {
  const r1 = deferred<unknown[]>();
  const r2 = deferred<unknown[]>();
  const calls: string[] = [];
  let idx = 0;
  const s = componentFunctions(src('modules/git/GitPanelWorktrees.svelte'), ['load'], {
    repoId: 'r/1',
    currentNorm: '/a',
    loadSeq: 0,
    loadAbort: null,
    loading: false,
    loadError: null,
    worktrees: [],
    unseen: new Set(),
    AbortController,
    normPath: (p: string) => p,
    loadSeen: () => ({}),
    saveSeen: () => {},
    reduceSeen: (_seen: unknown, _list: unknown) => ({ seen: {}, unseen: new Set() }),
    loadErrorText: String,
    api: {
      bg: {
        get: (url: string) => {
          calls.push(url);
          return idx++ === 0 ? r1.promise : r2.promise;
        },
      },
    },
  });

  const first = s.load('r/1');
  const second = s.load('r/1');
  r2.resolve([{ path: '/newer' }]);
  await second;
  r1.resolve([{ path: '/stale' }]);
  await first;
  assert.equal(calls[0], '/repos/r%2F1/worktrees');
  assert.equal(s.worktrees.length, 1);
  assert.equal(s.worktrees[0].path, '/newer');
});

test('GitPanelWorktrees.removeWorktree ignores stale repo switch across confirm', async () => {
  const posted: string[] = [];
  const confirm = deferred<boolean>();
  const s = componentFunctions(src('modules/git/GitPanelWorktrees.svelte'), ['removeWorktree'], {
    repoId: 'r/a',
    busyPath: '',
    worktrees: [{ path: '/wt/feat', is_main: false, prunable: false }],
    worktreeRemovePlan: () => ({ blocked: false, title: 'Remove', message: 'msg', confirmLabel: 'Remove', force: false }),
    worktreeName: (w: { path: string }) => w.path,
    cleanupRemovedTab: () => {},
    confirmer: { ask: () => confirm.promise },
    toasts: { error: assert.fail, success: assert.fail },
    toastError: assert.fail,
    ApiError: Error,
    api: {
      get: async () => ({ path: '/wt/feat', is_main: false, prunable: false }),
      post: async (url: string) => {
        posted.push(url);
        return [];
      },
    },
  });

  const p = s.removeWorktree({ path: '/wt/feat', is_main: false, prunable: false });
  await Promise.resolve();
  await Promise.resolve();
  s.repoId = 'r/b';
  confirm.resolve(true);
  await p;
  assert.equal(posted.length, 0);
});

// 2. ContextPacketDialog.svelte — stale preview overwrite & URL encoding
test('ContextPacketDialog.loadPreview drops slow Session A response after switching to Session B', async () => {
  const pA = deferred<{ redactions: unknown[]; preview: string }>();
  const pB = deferred<{ redactions: unknown[]; preview: string }>();
  const urls: string[] = [];
  const s = componentFunctions(src('lib/components/ContextPacketDialog.svelte'), ['loadPreview'], {
    workspaceId: 'ws/1',
    pickedSessionId: 'ses/A',
    kind: 'api',
    payload: { ok: true },
    preview: null,
    previewErr: null,
    previewSeq: 0,
    previewAbort: null,
    destroyed: false,
    AbortController,
    loadErrorText: String,
    api: {
      post: (url: string) => {
        urls.push(url);
        return urls.length === 1 ? pA.promise : pB.promise;
      },
    },
  });

  const loadA = s.loadPreview('ses/A');
  s.pickedSessionId = 'ses/B';
  const loadB = s.loadPreview('ses/B');
  pB.resolve({ redactions: [], preview: 'B' });
  await loadB;
  pA.resolve({ redactions: [{ kind: 'secret', count: 9 }], preview: 'A' });
  await loadA;

  assert.equal(urls[0], '/workspaces/ws%2F1/agents/ses%2FA/context-packet/preview');
  assert.equal(urls[1], '/workspaces/ws%2F1/agents/ses%2FB/context-packet/preview');
  assert.equal(s.preview.preview, 'B');
});

// 3. SoundCreate.svelte — poller lifecycle & workspace-switch stale clips
test('SoundCreate stops active poller on stopPoller/workspace switch and drops stale clips', async () => {
  let stopped = 0;
  let pollFn: (() => Promise<void>) | null = null;
  const clipA = deferred<Array<{ id: string; created_at: string }>>();
  const clipB = deferred<Array<{ id: string; created_at: string }>>();
  let call = 0;

  const s = componentFunctions(src('modules/design-hall/create/SoundCreate.svelte'), ['stopPoller', 'loadClips', 'make'], {
    ws: { currentId: 'wsA' },
    what: 'sound',
    place: '',
    hear: 'rain',
    repeat: false,
    can: true,
    starting: false,
    job: null,
    clips: [],
    clipsSeq: 0,
    activePoller: null,
    destroyed: false,
    toasts: { warn: assert.fail },
    pollWhileVisible: (fn: () => Promise<void>) => {
      pollFn = fn;
      return {
        stop: () => {
          stopped++;
        },
      };
    },
    mapi: {
      listTtsClips: ({ workspace_id }: { workspace_id: string }) => {
        call++;
        if (workspace_id === 'wsA') return clipA.promise;
        return clipB.promise;
      },
      startAudioJob: async () => ({ id: 'job1', status: 'running', progress_pct: 10 }),
      getAudioJob: async () => ({ id: 'job1', status: 'succeeded', progress_pct: 100 }),
    },
  });

  // Workspace-switch stale clips race
  const loadA = s.loadClips('wsA');
  s.ws.currentId = 'wsB';
  const loadB = s.loadClips('wsB');
  clipB.resolve([{ id: 'b1', created_at: '2026-01-02' }]);
  await loadB;
  clipA.resolve([{ id: 'a1', created_at: '2026-01-01' }]);
  await loadA;
  assert.equal(s.clips.length, 2); // sound + music both resolve with b1
  assert.equal(s.clips[0].id, 'b1');

  // Poller stops cleanly on stopPoller() (invoked by onDestroy & workspace switch)
  await s.make();
  assert.ok(s.activePoller !== null);
  s.stopPoller();
  assert.equal(stopped, 1);
  assert.equal(s.activePoller, null);
  // Stale tick after stopPoller must not touch job
  s.job = null;
  await pollFn!();
  assert.equal(s.job, null);
  assert.ok(call >= 4);
});

// 4. VoiceCreate.svelte — multi-await stale guard in load() & makeThemTalk()
test('VoiceCreate.load drops stale multi-stage results on workspace/who switch', async () => {
  const voicesA = deferred<Array<{ id: string }>>();
  const voicesB = deferred<Array<{ id: string }>>();
  const s = componentFunctions(src('modules/design-hall/create/VoiceCreate.svelte'), ['load'], {
    ws: { currentId: 'wsA' },
    who: 'charA',
    provider: null,
    voices: [],
    characters: [],
    speaker: null,
    clips: [],
    error: null,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    pickVoiceProvider: (ps: unknown[]) => ps[0] ?? null,
    listArtifacts: async ({ workspace_id }: { workspace_id: string }) => [
      { id: workspace_id === 'wsA' ? 'charA' : 'charB', format: 'glb', meta: { create: { kind: 'character' } } },
    ],
    mapi: {
      listTtsProviders: async () => [{ id: 'p1' }],
      listTtsVoices: () => (s.ws.currentId === 'wsA' ? voicesA.promise : voicesB.promise),
      listTtsClips: async ({ workspace_id }: { workspace_id: string }) => [{ id: `clip-${workspace_id}` }],
    },
  });

  const pA = s.load('wsA', 'charA');
  await Promise.resolve();
  await Promise.resolve();
  s.ws.currentId = 'wsB';
  s.who = 'charB';
  const pB = s.load('wsB', 'charB');
  voicesB.resolve([{ id: 'vB' }]);
  await pB;
  voicesA.resolve([{ id: 'vA' }]);
  await pA;

  assert.equal(s.speaker, 'charB');
  assert.equal(s.voices[0]?.id, 'vB');
  assert.equal(s.clips[0]?.id, 'clip-wsB');
});

// 5. ResultView.svelte — stale load & error race
test('ResultView.load drops stale artifact response and error after id change', async () => {
  const a1 = deferred<{ artifact: { id: string; title: string } }>();
  const a2 = deferred<{ artifact: { id: string; title: string } }>();
  const s = componentFunctions(src('modules/design-hall/create/ResultView.svelte'), ['load'], {
    id: 'art1',
    artifact: null,
    error: null,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    getArtifact: (aid: string) => (aid === 'art1' ? a1.promise : a2.promise),
  });

  const p1 = s.load('art1');
  s.id = 'art2';
  const p2 = s.load('art2');
  a2.resolve({ artifact: { id: 'art2', title: 'Second' } });
  await p2;
  a1.reject(new Error('stale failure'));
  await p1;

  assert.equal(s.artifact?.id, 'art2');
  assert.equal(s.error, null);
});

// 6. ProductionView.svelte — stale error overwrite on production switch
test('ProductionView.load drops stale error when production id changes', async () => {
  const p1 = deferred<void>();
  const p2 = deferred<void>();
  const s = componentFunctions(src('modules/design-hall/create/ProductionView.svelte'), ['load'], {
    id: 'prod1',
    error: null,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    createStore: {
      refreshProduction: (pid: string) => (pid === 'prod1' ? p1.promise : p2.promise),
    },
  });

  const r1 = s.load('prod1');
  s.id = 'prod2';
  const r2 = s.load('prod2');
  p2.resolve();
  await r2;
  p1.reject(new Error('old prod failed'));
  await r1;
  assert.equal(s.error, null);
});

// 7. GhaConsole.svelte — preserve loaded pins on transient error + drop stale overlapping loadPins & loadWorkflows
test('GhaConsole.loadPins preserves existing pins on transient error and drops stale overlapping reads', async () => {
  const mem: Record<string, { pins?: unknown[]; workflows: Map<string, unknown>; wfRev?: Map<string, number> }> = {
    c1: { pins: [{ repo: 'a/b', workflow_id: 1 }], workflows: new Map() },
  };
  let landed = 0;
  const s = componentFunctions(src('modules/ci/github/GhaConsole.svelte'), ['loadPins', 'loadWorkflows'], {
    connId: 'c1',
    pins: [{ repo: 'a/b', workflow_id: 1 }],
    workflows: mem.c1.workflows,
    pinsRev: new Map<string, number>(),
    memFor: (id: string) => mem[id],
    land: () => { landed++; },
    loadErrorText: String,
    ghaApi: {
      pins: async () => { throw new Error('503 transient'); },
      workflows: async () => [],
    },
  });

  // Transient failure must NOT wipe already-loaded pins to []
  await s.loadPins('c1');
  assert.equal(s.pins.length, 1);
  assert.equal(s.pins[0].repo, 'a/b');
  assert.equal(landed, 0);

  // Cold start (pins === null) error still unlocks landing with []
  s.pins = null;
  await s.loadPins('c1');
  assert.equal(s.pins.length, 0);
  assert.equal(landed, 1);

  // Overlapping loadPins: slower first read cannot overwrite newer second read
  const slow = deferred<unknown[]>();
  const fast = deferred<unknown[]>();
  let n = 0;
  s.ghaApi.pins = () => (n++ === 0 ? slow.promise : fast.promise);
  const f1 = s.loadPins('c1');
  const f2 = s.loadPins('c1');
  fast.resolve([{ repo: 'new/repo', workflow_id: 2 }]);
  await f2;
  slow.resolve([{ repo: 'old/repo', workflow_id: 1 }]);
  await f1;
  assert.equal(s.pins[0].repo, 'new/repo');

  // Overlapping loadWorkflows: slower first refresh cannot overwrite newer second refresh
  const wfSlow = deferred<unknown[]>();
  const wfFast = deferred<unknown[]>();
  let wn = 0;
  s.ghaApi.workflows = () => (wn++ === 0 ? wfSlow.promise : wfFast.promise);
  const w1 = s.loadWorkflows('c1', 'org/repo');
  const w2 = s.loadWorkflows('c1', 'org/repo');
  wfFast.resolve([{ id: 2, name: 'Newer' }]);
  await w2;
  wfSlow.reject(new Error('stale error'));
  await w1;
  const state = s.workflows.get('org/repo');
  assert.equal(Array.isArray(state), true);
  assert.equal(state[0].name, 'Newer');
});

// 8. LocalReviewPanel.svelte — loadPinned monotonic pinnedGen
test('LocalReviewPanel.loadPinned drops stale overlapping responses and avoids duplicate timers', async () => {
  const slow = deferred<{ id: string; status: string }>();
  const fast = deferred<{ id: string; status: string }>();
  let n = 0;
  const s = componentFunctions(src('modules/git/LocalReviewPanel.svelte'), ['clearPinnedTimer', 'loadPinned'], {
    focusId: 'rev1',
    pinned: null,
    pinnedLoading: false,
    pinnedError: null,
    pinnedTimer: null,
    pinnedGen: 0,
    disposed: false,
    ApiError: Error,
    loadErrorText: String,
    appLive: { connected: () => true },
    api: { get: () => (n++ === 0 ? slow.promise : fast.promise) },
  });

  const p1 = s.loadPinned('rev1');
  const p2 = s.loadPinned('rev1', true);
  fast.resolve({ id: 'rev1', status: 'completed' });
  await p2;
  slow.resolve({ id: 'rev1', status: 'running' });
  await p1;

  assert.equal(s.pinned.status, 'completed');
  assert.equal(s.pinnedTimer, null);
});

// 9. artifactDownload.ts — saveEndpointFor without query string
test('saveEndpointFor appends /save both with and without query string', () => {
  const mod = loadSource(src('modules/ci/jenkins/artifactDownload.ts'), {
    '../../../lib/api/client': { api: {}, authedResponse: () => {}, isAbortError: () => false },
    '../../../lib/downloadBlob': { downloadBlobUrl: () => {} },
    '../../../lib/pathLinks/open': { canRevealInFinder: () => false, revealInFinder: () => {} },
  });
  assert.equal(
    mod.saveEndpointFor('/gha/connections/c1/artifacts/42/download?repo=org%2Fapp'),
    '/gha/connections/c1/artifacts/42/download/save?repo=org%2Fapp',
  );
  assert.equal(
    mod.saveEndpointFor('/jenkins/controllers/j1/jobs/web/builds/9/log'),
    '/jenkins/controllers/j1/jobs/web/builds/9/log/save',
  );
});

// 10. FileHistoryPanel.svelte — loadMore stale response & moreBusy race
test('FileHistoryPanel.loadMore drops stale page after file switch and keeps newer busy state', async () => {
  const pA = deferred<Array<{ sha: string }>>();
  const s = componentFunctions(src('modules/git/FileHistoryPanel.svelte'), ['loadMore'], {
    repoId: 'r1',
    path: 'a.ts',
    commits: [{ sha: 'c1' }],
    hasMore: true,
    moreBusy: false,
    moreError: null,
    moreSeq: 0,
    moreAbort: null,
    PAGE: 30,
    AbortController,
    renameTrace: null,
    fileRenamesPageUrl: (id: string, p: string, lim: number, off: number) => `/repos/${id}/file-history/renames?path=${p}&limit=${lim}&offset=${off}`,
    mergeDaemonRenameTraces: (_a: unknown, b: unknown) => b,
    logUrl: (id: string, p: string, off: number) => `/repos/${id}/log?path=${p}&offset=${off}`,
    loadErrorText: String,
    api: { get: (u: string) => (u.includes('renames') ? Promise.resolve(null) : pA.promise) },
  });

  const req = s.loadMore();
  assert.equal(s.moreBusy, true);
  // Simulate switching files + starting a new loadMore on file b.ts
  s.path = 'b.ts';
  s.commits = [{ sha: 'b1' }];
  s.moreSeq++;
  s.moreBusy = true;
  pA.resolve([{ sha: 'a2' }]);
  await req;

  assert.equal(s.commits.length, 1);
  assert.equal(s.commits[0].sha, 'b1');
  assert.equal(s.moreBusy, true);
});

// 11. GhaReads.svelte — cleanupReads aborts active downloads & suppresses post-unmount toastError
test('GhaReads.cleanupReads aborts in-flight artifact downloads and suppresses post-unmount toastError', async () => {
  let capturedSignal: AbortSignal | null = null;
  let toasted = 0;
  const dl = deferred<boolean>();
  const s = componentFunctions(src('modules/ci/github/GhaReads.svelte'), ['cleanupReads', 'download'], {
    connection: 'c1',
    run: { repo: 'org/app' },
    busy: {},
    rev: 1,
    destroyed: false,
    activeDownloads: new Set<AbortController>(),
    AbortController,
    ghaApi: { artifactPath: () => '/gha/artifact' },
    streamArtifactDownload: (_path: string, _name: string, signal: AbortSignal) => {
      capturedSignal = signal;
      return dl.promise;
    },
    toastError: () => { toasted++; },
  });

  const runDl = s.download({ id: 7, name: 'build' });
  assert.equal(s.activeDownloads.size, 1);
  s.cleanupReads();
  assert.equal(capturedSignal!.aborted, true);
  assert.equal(s.rev, 2);
  dl.reject(new Error('aborted'));
  await runDl;
  assert.equal(toasted, 0);
});

// 12. TtsVoicePreview.svelte — stale confirm cancel must not stop a newer preview
test('TtsVoicePreview does not stop a replacement preview when an earlier confirm is cancelled', async () => {
  const c1 = deferred<boolean>();
  const c2 = deferred<boolean>();
  let calls = 0;
  const s = componentFunctions(src('modules/design-hall/tts/TtsVoicePreview.svelte'), ['stop', 'preview'], {
    workspace: 'ws1',
    provider: { id: 'p1', kind: 'openai', name: 'OpenAI' },
    voice: 'alloy',
    speed: 1,
    format: 'mp3',
    sample: 'hello',
    request: null,
    player: null,
    active: false,
    error: '',
    AbortController,
    URL: { revokeObjectURL: () => {}, createObjectURL: () => 'blob:x' },
    Audio: class { onended = null; pause() {} play() { return Promise.resolve(); } },
    loadErrorText: String,
    previewTts: async () => new Blob(),
    confirmer: { ask: () => (++calls === 1 ? c1.promise : c2.promise) },
  });

  const p1 = s.preview();
  // User stops first preview, then immediately starts a second preview
  s.stop();
  const p2 = s.preview();
  const secondReq = s.request;
  // First confirmation dialog closes with false — must NOT cancel secondReq!
  c1.resolve(false);
  await p1;
  assert.equal(s.request, secondReq);
  assert.equal(secondReq.signal.aborted, false);
  assert.equal(s.active, true);
  c2.resolve(false);
  await p2;
  assert.equal(s.active, false);
});

// 13 & 14. ExportDialog.svelte & ImportDialog.svelte — unmount aborts active streams
test('ExportDialog.cleanupExport and ImportDialog.cleanupImport abort in-flight stream controllers', () => {
  const expAbort = new AbortController();
  const exp = componentFunctions(src('modules/database/ExportDialog.svelte'), ['cleanupExport'], {
    closed: false,
    exportAbort: expAbort,
  });
  exp.cleanupExport();
  assert.equal(exp.closed, true);
  assert.equal(expAbort.signal.aborted, true);
  assert.equal(exp.exportAbort, null);

  const impAbort = new AbortController();
  const imp = componentFunctions(src('modules/database/ImportDialog.svelte'), ['cleanupImport'], {
    importAbort: impAbort,
  });
  imp.cleanupImport();
  assert.equal(impAbort.signal.aborted, true);
  assert.equal(imp.importAbort, null);
});

// 15. ResourceAccess.svelte — review() & save() drop stale results after generation bump
test('ResourceAccess.review and save drop stale results and preserve busy state after generation change', async () => {
  const rev = deferred<{ token: string; issues: unknown[] }>();
  const sav = deferred<{ rules: unknown[] }>();
  const s = componentFunctions(src('lib/components/ResourceAccess.svelte'), ['review', 'save'], {
    policy: { rules: [{ id: 'r1' }] },
    original: '',
    preview: null,
    previewSnapshot: '',
    previewCurrent: true,
    error: '',
    notice: '',
    busy: false,
    generation: 1,
    announce: () => {},
    toasts: { success: assert.fail },
    resourceAccess: { invalidate: assert.fail },
    accessApi: {
      preview: () => rev.promise,
      save: () => sav.promise,
    },
  });

  const pRev = s.review();
  s.generation = 2;
  s.policy = { rules: [{ id: 'r2' }] };
  rev.resolve({ token: 'stale-tok', issues: [] });
  await pRev;
  assert.equal(s.preview, null);

  s.preview = { token: 'tok2', issues: [] };
  const pSav = s.save();
  s.generation = 3;
  sav.resolve({ rules: [{ id: 'stale-saved' }] });
  await pSav;
  assert.equal(s.policy.rules[0].id, 'r2');
});

// 16. ShareModal.svelte — sessionId switch across confirmOutward & loadShares
test('ShareModal.generate aborts if sessionId changes across confirmOutward and loadShares drops stale session', async () => {
  const confirm = deferred<boolean>();
  const list = deferred<{ shares: Array<{ id: string }> }>();
  let posted = 0;
  const s = componentFunctions(src('modules/agents/ShareModal.svelte'), ['generate', 'loadShares'], {
    sessionId: 'sesA',
    role: 'viewer',
    ttlSecs: 3600,
    durationSecs: 3600,
    label: '',
    recipientEmail: '',
    TTL_OPTIONS: [],
    DURATION_OPTIONS: [],
    generating: false,
    shares: [],
    sharesLoading: false,
    sharesError: null,
    revokedIds: new Set<string>(),
    mintedShareId: null,
    mintedUrl: null,
    mintedRole: 'viewer',
    mintedRemote: true,
    mintedLan: false,
    destroyed: false,
    sharesAbort: null,
    AbortController,
    confirmOutward: () => confirm.promise,
    toasts: { success: assert.fail },
    toastError: assert.fail,
    loadErrorText: String,
    removeShare: () => {},
    api: {
      get: () => list.promise,
      post: async () => { posted++; return { url: 'u', info: { id: 'x' } }; },
    },
  });

  const g = s.generate();
  const l = s.loadShares();
  s.sessionId = 'sesB';
  confirm.resolve(true);
  list.resolve({ shares: [{ id: 'stale-share' }] });
  await Promise.all([g, l]);
  assert.equal(posted, 0);
  assert.equal(s.shares.length, 0);
});

// 17. secretRequests.svelte.ts — load() cannot resurrect settled request or overwrite newer live request
test('secretRequests.load never resurrects settled requests or overwrites newer WS requests', async () => {
  const pendingLoad = deferred<{ items: Array<{ request_id: string; session_id: string; prompt: string }> }>();
  const mod = loadSource(src('lib/stores/secretRequests.svelte.ts'), {
    '../api/client': {
      api: {
        bg: { get: () => pendingLoad.promise },
        post: async () => ({}),
      },
    },
  });
  const store = mod.secretRequests;
  const loadP = store.load();
  // While load() is in flight: req1 is settled via WS, and ses2 receives a newer req2_new
  store.applyEvent({ type: 'secret_request_updated', request_id: 'req1', session_id: 'ses1', pending: false });
  store.applyEvent({ type: 'secret_request_updated', request_id: 'req2_new', session_id: 'ses2', pending: true, prompt: 'New prompt' });
  pendingLoad.resolve({
    items: [
      { request_id: 'req1', session_id: 'ses1', prompt: 'Old settled' },
      { request_id: 'req2_old', session_id: 'ses2', prompt: 'Stale prompt' },
      { request_id: 'req3', session_id: 'ses3', prompt: 'Still pending' },
    ],
  });
  await loadP;
  assert.equal(store.bySession.ses1, undefined);
  assert.equal(store.bySession.ses2?.request_id, 'req2_new');
  assert.equal(store.bySession.ses3?.request_id, 'req3');
});

// 18. database/model.ts — loadRowLimit survives throwing localStorage
test('database/model.loadRowLimit falls back to default when localStorage throws', () => {
  const mod = loadSource(
    src('lib/stores/database/model.ts'),
    {
      '../../api/client': { ApiError: Error },
      '../../database/sql-util': { defaultVarSpec: () => ({}) },
      '../../editor-history': { forgetEditorState: () => {} },
      '../../database/grid-tab-state': { dropGridState: () => {} },
      '../db-result-budget': { resultBudget: () => ({}) },
      '../../id': { newId: () => 'id' },
    },
    {
      localStorage: {
        getItem() { throw new Error('SecurityError'); },
      },
    },
  );
  assert.equal(mod.loadRowLimit(), mod.DEFAULT_ROW_LIMIT);
});

// 19. DesignBoard.svelte, PieceLook.svelte, PrConversation.svelte — timer replacement & unmount cleanup
test('DesignBoard.loadScene cancels previous suppressTimer on overlapping loads', () => {
  const cleared: unknown[] = [];
  const callbacks: Array<() => void> = [];
  let nextId = 1;
  const s = componentFunctions(src('lib/design/DesignBoard.svelte'), ['loadScene'], {
    excaliApi: { updateScene: () => {}, scrollToContent: () => {} },
    suppressChange: false,
    suppressTimer: null,
    lastApplied: '',
    parse: () => null,
    normalizeScene: () => [],
    dataUrlFiles: () => ({}),
    setTimeout: (fn: () => void) => {
      callbacks.push(fn);
      return nextId++;
    },
    clearTimeout: (id: unknown) => cleared.push(id),
  });

  s.loadScene('{}');
  s.loadScene('{"elements":[]}');
  assert.equal(cleared.length, 1);
  assert.equal(cleared[0], 1);
  assert.equal(s.suppressTimer, 2);
  callbacks[1]();
  assert.equal(s.suppressChange, false);
  assert.equal(s.suppressTimer, null);
});

test('PieceLook.clearSkeletonTimer and PrConversation.scrollIntoViewOnFocus clear pending timers cleanly', () => {
  const cleared: unknown[] = [];
  const pl = componentFunctions(src('modules/design-hall/create/PieceLook.svelte'), ['clearSkeletonTimer'], {
    skeletonTimer: 42,
    clearTimeout: (id: unknown) => cleared.push(id),
  });
  pl.clearSkeletonTimer();
  assert.equal(cleared[0], 42);
  assert.equal(pl.skeletonTimer, null);

  let scrolled = 0;
  const cbs: Array<() => void> = [];
  const pcCleared: unknown[] = [];
  let tid = 10;
  const pc = componentFunctions(src('modules/git/PrConversation.svelte'), ['scrollIntoViewOnFocus'], {
    scrollTimer: null,
    scrollBehavior: () => 'auto',
    setTimeout: (fn: () => void) => {
      cbs.push(fn);
      return tid++;
    },
    clearTimeout: (id: unknown) => pcCleared.push(id),
  });
  const detachedEl = { isConnected: false, scrollIntoView: () => { scrolled++; } };
  pc.scrollIntoViewOnFocus({ currentTarget: detachedEl });
  pc.scrollIntoViewOnFocus({ currentTarget: detachedEl });
  assert.equal(pcCleared[0], 10);
  cbs[1]();
  assert.equal(scrolled, 0);
});
