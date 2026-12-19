import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const threads = (rel: string) => new URL(`../src/modules/threads/${rel}`, import.meta.url);
const agents = (rel: string) => new URL(`../src/modules/agents/${rel}`, import.meta.url);
const git = (rel: string) => new URL(`../src/modules/git/${rel}`, import.meta.url);
const rooms = (rel: string) => new URL(`../src/modules/rooms/${rel}`, import.meta.url);
const comp = (rel: string) => new URL(`../src/lib/components/${rel}`, import.meta.url);

// ── HIGH #6 · Queue Undo never deletes unrelated trailing prompts ────────────

test('HIGH #6 RuntimeQueueBar Undo re-enqueues removed prompt without unqueuing B or C', async () => {
  const unqueued: string[] = [];
  const prompted: { sessionId: string; body: Record<string, unknown> }[] = [];
  const pushed: { lvl: string; title: string; body: unknown; action?: { label: string; run: () => void } }[] = [];
  const edited: { text: string; sessionId: string }[] = [];
  let failPrompt = true;
  const runtimeDrafts = { epoch: 0 };

  const s = componentFunctions(threads('runtime/RuntimeQueueBar.svelte'), ['requeueEntry', 'remove'], {
    sessionId: 'sess-1',
    runtimeDrafts,
    busyIds: new Set<string>(),
    queued: [
      { id: 'q-a', text: 'Prompt A', attachments: 0, created_at: '2026-12-01T00:00:00Z' },
      { id: 'q-b', text: 'Prompt B', attachments: 0, created_at: '2026-12-01T00:00:01Z' },
      { id: 'q-c', text: 'Prompt C', attachments: 0, created_at: '2026-12-01T00:00:02Z' },
    ],
    loadErrorText: (err: unknown) => (err instanceof Error ? err.message : String(err)),
    onedit: (text: string, _atts: unknown[], targetSessionId: string) => {
      edited.push({ text, sessionId: targetSessionId });
    },
    runtimeThreads: {
      unqueue: async (_sid: string, id: string) => {
        unqueued.push(id);
        return { text: 'Prompt A', attachments: [], settings: { effort: 'high' } };
      },
      prompt: async (sid: string, body: Record<string, unknown>) => {
        prompted.push({ sessionId: sid, body });
        if (failPrompt) throw new Error('network down');
      },
    },
    toasts: {
      push: (lvl: string, title: string, body: unknown, _ms: number, opts?: { action?: { label: string; run: () => void } }) => {
        pushed.push({ lvl, title, body, action: opts?.action });
      },
    },
    toastError() {},
  });

  await s.remove({ id: 'q-a', text: 'Prompt A', attachments: 0, created_at: '2026-12-01T00:00:00Z' });
  assert.deepEqual(unqueued, ['q-a']);
  const undoAction = pushed[0]?.action;
  assert.ok(undoAction, 'Undo action must be offered');
  assert.equal(undoAction.label, 'Undo');

  // Even when re-enqueuing A fails, B and C must NEVER be unqueued, and a
  // recovery "Move to draft" toast is offered for the removed prompt.
  undoAction.run();
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(unqueued, ['q-a'], 'B and C must never be deleted during Undo');
  assert.equal(prompted.length, 1);
  assert.equal(prompted[0].body.text, 'Prompt A');
  assert.equal(prompted[0].body.effort, 'high');
  assert.equal(prompted[0].body.delivery, 'queue');
  assert.equal(pushed.length, 2);
  assert.equal(pushed[1].lvl, 'error');
  assert.equal(pushed[1].action?.label, 'Move to draft');

  // Retrying Undo after transient error succeeds cleanly.
  failPrompt = false;
  undoAction.run();
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(unqueued, ['q-a']);
  assert.equal(prompted.length, 2);

  // Move to draft recovery puts the removed prompt back in the composer.
  pushed[1].action?.run();
  assert.deepEqual(edited, [{ text: 'Prompt A', sessionId: 'sess-1' }]);

  // A toast can outlive the account or remote connection it belongs to.
  await s.remove({ id: 'q-a', text: 'Prompt A', attachments: 0, created_at: '2026-12-01T00:00:00Z' });
  assert.equal(pushed[2].action?.label, 'Undo');
  runtimeDrafts.epoch++;
  pushed[2].action?.run();
  pushed[1].action?.run();
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(unqueued, ['q-a', 'q-a']);
  assert.equal(prompted.length, 2);
  assert.deepEqual(edited, [{ text: 'Prompt A', sessionId: 'sess-1' }]);
});

// ── HIGH #7 · NewThreadStage + RuntimeStartComposer workspace & draft capture ─

test('HIGH #7 NewThreadStage captures destination workspace & draftKey before checkFolder', async () => {
  let resolveCheck!: (v: { ok: boolean; message?: string }) => void;
  const started: { wsId: string; cwd: string | null }[] = [];
  const remembered: { wsId: string; dir: string | null }[] = [];
  const clearedDrafts: { key: string; val: string }[] = [];

  const s = componentFunctions(threads('NewThreadStage.svelte'), ['launch', 'started'], {
    targetWs: 'ws-A',
    scratchActive: false,
    stageDraftKey: 'threads-stage:ws-A:/repo-a',
    cwd: '/repo-a',
    homePath: '/Users/me',
    newWt: null,
    flowBar: null,
    composer: null,
    cwdError: '',
    openInBeside: false,
    auth: { meta: null },
    ws: { currentId: 'ws-A' },
    api: { get: async () => ({}) },
    checkFolder: () => new Promise((r) => { resolveCheck = r; }),
    placeholderTitle: (seed: string) => seed || 'Thread',
    harnessLabel: (p: string) => p,
    isRuntimeProvider: () => true,
    runtimeThreads: {
      start: async (wsId: string, body: { cwd: string | null }) => {
        started.push({ wsId, cwd: body.cwd });
        return { id: 'thr-1' };
      },
    },
    threads: {
      draftCwd: '/repo-a',
      draftWorkspaceId: 'ws-A',
      paneIds: [],
      rememberProject() {},
      selectThread() {},
      openBeside() {},
    },
    threadsChrome: {
      rememberProject: (wsId: string, dir: string | null) => remembered.push({ wsId, dir }),
    },
    saveTransientComposerDraft: (key: string, val: string) => clearedDrafts.push({ key, val }),
    toastError() {},
  });

  const launchPromise = s.launch({
    provider: 'claude',
    runtime: true,
    council: false,
    background: false,
    model: null,
    effort: null,
    interactionMode: 'full',
    plan: false,
    withPrompt: true,
    message: 'Fix bug in A',
    titleSeed: 'Fix bug in A',
    attachments: [],
    accessMode: 'approval-required',
    raw: false,
  });
  await Promise.resolve();
  // User switches to workspace B while checkFolder is in flight!
  s.targetWs = 'ws-B';
  s.ws.currentId = 'ws-B';
  s.stageDraftKey = 'threads-stage:ws-B:/repo-b';
  s.cwd = '/repo-b';

  resolveCheck({ ok: true });
  const ok = await launchPromise;
  assert.equal(ok, true);
  assert.deepEqual(started, [{ wsId: 'ws-A', cwd: '/repo-a' }], 'launch must go to ws-A, never ws-B');
  assert.deepEqual(remembered, [{ wsId: 'ws-A', dir: '/repo-a' }]);
  assert.deepEqual(clearedDrafts, [{ key: 'threads-stage:ws-A:/repo-a', val: '' }]);
});

test('HIGH #7 RuntimeStartComposer clears only submittedDraftKey when workspace switched mid-launch', async () => {
  let resolveLaunch!: (ok: boolean) => void;
  const savedDrafts: { key: string; val: string }[] = [];
  const extras = new Map<string, unknown>([
    ['threads-stage:ws-A:/a', { context: [{ id: 'c-a' }], picked: [] }],
    ['threads-stage:ws-B:/b', { context: [{ id: 'c-b' }], picked: [] }],
  ]);

  const s = componentFunctions(threads('RuntimeStartComposer.svelte'), ['run'], {
    busy: false,
    blocked: null,
    provider: 'claude',
    runtime: true,
    councilReady: false,
    selectedModel: null,
    accountId: '',
    takesEffort: false,
    selectedEffort: null,
    interactionMode: 'full',
    planSupported: false,
    files: { list: [], picked: [{ id: 'f-b' }], context: [{ id: 'c-a' }] },
    accessMode: 'approval-required',
    ownError: '',
    draftKey: 'threads-stage:ws-A:/a',
    hydratedKey: 'threads-stage:ws-A:/a',
    prompt: 'Draft for A',
    stageExtrasByKey: extras,
    providerReadiness: () => ({ available: true, message: '' }),
    harnessLabel: (p: string) => p,
    toasts: { error() {} },
    saveTransientComposerDraft: (key: string, val: string) => savedDrafts.push({ key, val }),
    onlaunch: () => new Promise<boolean>((r) => { resolveLaunch = r; }),
  });

  const p = s.run({ withPrompt: true, message: 'Draft for A', titleSeed: 'Draft for A', raw: false, background: false });
  await Promise.resolve();
  // User switched to workspace B while A's launch is pending.
  s.draftKey = 'threads-stage:ws-B:/b';
  s.hydratedKey = s.draftKey;
  s.prompt = 'Draft for B';
  s.files.context = [{ id: 'c-b' }];

  resolveLaunch(true);
  assert.equal(await p, true);
  assert.deepEqual(savedDrafts, [{ key: 'threads-stage:ws-A:/a', val: '' }]);
  assert.equal(extras.has('threads-stage:ws-A:/a'), false);
  assert.equal(extras.has('threads-stage:ws-B:/b'), true);
  assert.equal(s.prompt, 'Draft for B', 'workspace B draft must stay intact');
  assert.deepEqual(JSON.parse(JSON.stringify(s.files.context)), [{ id: 'c-b' }]);
});

// ── Medium · Splits Enter & Send route to missed targets only ────────────────

test('Splits routes Enter and Send to missed targets while draft is unchanged', async () => {
  const sentTo: string[][] = [];
  let attempt = 0;
  const s = componentFunctions(agents('Splits.svelte'), ['sendBroadcast', 'onBroadcastKeydown'], {
    broadcastText: 'git status',
    broadcastBusy: false,
    broadcastMode: true,
    broadcastTargets: ['sA', 'sB'],
    targetWorkspace: 'ws-1',
    failedTargets: [],
    failedDraft: null,
    retryMissedTargets: [],
    broadcastToggleBtn: null,
    plural: (n: number, w: string) => `${n} ${w}`,
    toasts: { warn() {}, info() {} },
    toastError() {},
    api: {
      post: async (_url: string, body: { session_ids: string[] }) => {
        attempt += 1;
        sentTo.push([...body.session_ids]);
        // First attempt delivers only to sA, missing sB.
        return { session_ids: attempt === 1 ? ['sA'] : body.session_ids };
      },
    },
  });

  await s.sendBroadcast();
  assert.deepEqual(sentTo, [['sA', 'sB']]);
  assert.deepEqual(JSON.parse(JSON.stringify(s.failedTargets)), ['sB']);
  assert.equal(s.failedDraft, 'git status');

  // Mirror the Svelte $derived value and press Enter: must send ONLY to sB!
  s.retryMissedTargets = ['sB'];
  s.onBroadcastKeydown({ key: 'Enter', shiftKey: false, isComposing: false, preventDefault() {} });
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(sentTo, [['sA', 'sB'], ['sB']], 'Enter retry must NOT re-execute on sA');
  assert.equal(s.broadcastText, '');
  assert.deepEqual(JSON.parse(JSON.stringify(s.failedTargets)), []);
});

// ── Medium · RoomPage propagates case_sensitive & regex search flags ─────────

test('RoomPage.terminalFrame propagates case_sensitive and regex on search frames', () => {
  const s = componentFunctions(rooms('RoomPage.svelte'), ['terminalFrame'], {
    canType: false,
    room: null,
  });
  const out = s.terminalFrame({ type: 'search', query: 'Err\\d+', case_sensitive: true, regex: true });
  assert.deepEqual(JSON.parse(JSON.stringify(out)), {
    type: 'search',
    query: 'Err\\d+',
    case_sensitive: true,
    regex: true,
  });
});

// ── Medium · Terminal search mode staleness & case-sensitive re-anchor ───────

test('Terminal rejects stale search_result from prior mode and preserves case on re-anchor', () => {
  const sent: unknown[] = [];
  const findCalls: { needle: string; opts: unknown }[] = [];
  const s = componentFunctions(comp('Terminal.svelte'), ['sendServerSearch', 'onTermFrame', 'goToServerMatch'], {
    findQuery: 'Error',
    findCaseSensitive: false,
    findRegex: false,
    serverMatches: [],
    serverMatchIdx: -1,
    serverSearchPending: false,
    serverSearchTimer: null,
    serverSearchQueue: [],
    localMiss: false,
    localFindTimer: null,
    onsearchresult: undefined,
    findResultsEl: null,
    term: {
      buffer: { active: { length: 100 } },
      scrollToLine() {},
      select() {},
    },
    search: {
      findNext: (needle: string, opts?: unknown) => {
        findCalls.push({ needle, opts });
        return false;
      },
    },
    sendJson: (obj: unknown) => sent.push(obj),
    queueMicrotask: () => {},
  });

  // 1. Send case-insensitive search.
  s.sendServerSearch('Error');
  assert.equal(sent.length, 1);
  // 2. Toggle case-sensitive ON before reply 1 arrives.
  s.findCaseSensitive = true;
  // 3. Stale reply from case-insensitive search arrives: MUST be ignored!
  s.onTermFrame({ type: 'search_result', query: 'Error', matches: [{ line: 5, text: 'error lowercase' }] });
  assert.deepEqual(JSON.parse(JSON.stringify(s.serverMatches)), [], 'stale case-insensitive reply must be ignored');

  // 4. Send case-sensitive search and accept its reply.
  s.sendServerSearch('Error');
  s.onTermFrame({ type: 'search_result', query: 'Error', matches: [{ line: 12, text: 'Error uppercase' }] });
  assert.equal(s.serverMatches.length, 1);

  // 5. Re-anchor must search case-sensitively and NEVER fall back to case-insensitive when findCaseSensitive is true.
  s.goToServerMatch(0);
  assert.deepEqual(JSON.parse(JSON.stringify(findCalls)), [
    { needle: 'Error uppercase', opts: { caseSensitive: true, regex: false } },
  ]);
});

// ── Medium · Git RepoView statusGen fences slower overview response ──────────

test('Git RepoView ignores slower recentOverview status after direct refreshStatus settles', async () => {
  let resolveDirect!: () => void;
  let resolveOverview!: (v: { status: { branch: string } }) => void;
  const applied: { id: string; branch: string }[] = [];

  const s = componentFunctions(git('RepoView.svelte'), ['loadStatus'], {
    repo: { id: 'repo-1' },
    statusLoading: false,
    statusGen: 0,
    git: {
      refreshStatus: () => new Promise<void>((r) => { resolveDirect = r; }),
      setStatus: (id: string, st: { branch: string }) => applied.push({ id, branch: st.branch }),
    },
    recentOverview: () => new Promise((r) => { resolveOverview = r; }),
  });

  s.loadStatus('repo-1');
  // Direct status settles first!
  resolveDirect();
  await new Promise((r) => setImmediate(r));
  assert.equal(s.statusLoading, false);

  // Slower overview lands later: must NOT overwrite the fresher direct status.
  resolveOverview({ status: { branch: 'stale-branch' } });
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(applied, [], 'stale overview response must not overwrite direct status');
});

test('a late council launch does not clear a newer draft in the same project', async () => {
  const { getTransientComposerDraft, saveTransientComposerDraft } = await import('../src/lib/stores/runtimeDraftCursor.ts');
  const key = 'threads-stage:ws-council:/project';
  saveTransientComposerDraft(key, 'Original');
  saveTransientComposerDraft(key, 'Edited while launching');
  saveTransientComposerDraft(key, '', 'Original');
  assert.equal(getTransientComposerDraft(key), 'Edited while launching');
  saveTransientComposerDraft(key, '', 'Edited while launching');
  assert.equal(getTransientComposerDraft(key), '');
});
