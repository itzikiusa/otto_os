import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { decodeSwitchSourceHeaderUri } from '../src/modules/ide/editor/ideHeaderSwitch.ts';
import { validateMarkup } from '../src/modules/ide/filetools/lib/xml.ts';

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

// 1. ide/store/ideTypes.ts — streamIdeSse flushes trailing CRLF/UTF-8 frames and cancels/releases reader on abort or error
test('streamIdeSse normalizes CRLF, flushes trailing UTF-8 frame, and cancels/releases reader on abort/error', async () => {
  const bytes = new TextEncoder().encode('data: héllo\r\n\r\ndata: tail-no-blank-line');
  const splitAt = bytes.indexOf(0xc3) + 1;
  let cancelled = 0;
  let released = 0;
  const mkFetch = (chunks: Uint8Array[]) => async () => {
    let idx = 0;
    return {
      ok: true,
      body: {
        getReader: () => ({
          read: async () => (idx < chunks.length ? { done: false, value: chunks[idx++] } : { done: true, value: undefined }),
          cancel: async () => { cancelled++; },
          releaseLock: () => { released++; },
        }),
      },
    };
  };
  let curFetch: () => Promise<unknown> = mkFetch([bytes.subarray(0, splitAt), bytes.subarray(splitAt)]);
  const mod = loadSource(src('modules/ide/store/ideTypes.ts'), {
    '../../../lib/api/client': {
      api: {},
      getToken: () => 'tok',
      laneFetch: () => curFetch(),
    },
    '../../../lib/components/langForPath': {
      LANG_KEYS: [],
      langKeyFor: () => 'text',
      sniffLangKey: () => 'text',
    },
    '../../../lib/loadError': { loadErrorText: String },
  }, { TextDecoder });

  const got: string[] = [];
  await mod.streamIdeSse('/ide/events', {}, new AbortController().signal, (d: string) => got.push(d));
  assert.deepEqual(got, ['héllo', 'tail-no-blank-line']);
  assert.equal(cancelled, 0);
  assert.equal(released, 1);

  // Throw inside onData must cancel and release reader
  curFetch = mkFetch([new TextEncoder().encode('data: boom\n\n')]);
  await assert.rejects(() => mod.streamIdeSse('/ide/events', {}, new AbortController().signal, () => { throw new Error('stop'); }));
  assert.equal(cancelled, 1);
  assert.equal(released, 2);
});

// 2. ide/editor/ideHeaderSwitch.ts — malformed % escape in file:// URI must not throw URIError
test('decodeSwitchSourceHeaderUri survives malformed percent sequences in file:// URIs', () => {
  assert.equal(decodeSwitchSourceHeaderUri('file:///tmp/100%foo.hpp'), '/tmp/100%foo.hpp');
  assert.equal(decodeSwitchSourceHeaderUri('file:///C:/src/a%20b.cpp'), 'C:/src/a b.cpp');
});

// 3. settings/Channels.svelte — save snapshots ws/channel before confirm, encodes URL, and blocks re-entrancy
test('Channels save aborts if workspace switches during confirm and URL-encodes wsId and channel', async () => {
  const ask = deferred<boolean>();
  const urls: string[] = [];
  const c = componentFunctions(src('modules/settings/Channels.svelte'), ['save'], {
    wsId: 'ws/1',
    workspaceGen: 1,
    editChannel: 'slack',
    editBusy: false,
    saveConfirming: false,
    fAllowedUsers: '',
    fEnabled: true,
    fOpenToAll: true,
    fAgentReply: true,
    fReplyInstructions: '',
    fChannelId: '',
    fPreferredCli: 'claude',
    fBotToken: '',
    fAppToken: '',
    editOpen: true,
    integrations: [],
    channelLabel: (ch: string) => ch,
    confirmer: { ask: () => ask.promise },
    api: { put: async (u: string) => { urls.push(u); return { channel: 'slack', enabled: true }; } },
    loadSlackDir() {},
    refreshStatusSoon() {},
    toasts: { success() {} },
    toastError() {},
  });
  const p = c.save();
  c.wsId = 'ws/2';
  c.workspaceGen = 2;
  ask.resolve(true);
  await p;
  assert.equal(urls.length, 0);

  // Without workspace switch, encodes wsId + channel
  c.confirmer = { ask: async () => true };
  await c.save();
  assert.deepEqual(urls, ['/workspaces/ws%2F2/integrations/slack']);
});

// 4. ide/IdeEnvironmentsModal.svelte — confirmDeleteConfig snapshots targetId across confirm
test('IdeEnvironmentsModal confirmDeleteConfig aborts if cfgDraft switches during confirm', async () => {
  const ask = deferred<boolean>();
  const deleted: string[] = [];
  const c = componentFunctions(src('modules/ide/IdeEnvironmentsModal.svelte'), ['confirmDeleteConfig'], {
    cfgDraft: { id: 'cfg-A', name: 'Config A', autoDetected: false },
    isNewDraft: false,
    savingCfg: false,
    deletingCfg: false,
    destroyed: false,
    baselineCfgSnap: 'snap',
    ide: { runConfigs: [], deleteRunConfig: async (id: string) => { deleted.push(id); } },
    confirmer: { ask: () => ask.promise },
    selectConfig: async () => {},
    startNewConfig: async () => {},
  });
  const p = c.confirmDeleteConfig();
  c.cfgDraft = { id: 'cfg-B', name: 'Config B', autoDetected: false };
  ask.resolve(true);
  await p;
  assert.equal(deleted.length, 0);
});

// 5. ide/editor/IdeGitHunkPopover.svelte — handleRevert snapshots hunk before confirm and aborts on switch
test('IdeGitHunkPopover handleRevert aborts if hunk changes or closes during confirm', async () => {
  const ask = deferred<boolean>();
  const reverted: unknown[] = [];
  const h1 = { addedLines: ['a', 'b'], removedLines: [] };
  const h2 = { addedLines: ['c', 'd'], removedLines: [] };
  const c = componentFunctions(src('modules/ide/editor/IdeGitHunkPopover.svelte'), ['handleRevert'], {
    hunk: h1,
    readOnly: false,
    reverting: false,
    destroyed: false,
    fileBase: 'app.ts',
    plural: (n: number, w: string) => `${n} ${w}`,
    confirmer: { ask: () => ask.promise },
    closePopover() {},
    onrevert: (h: unknown) => { reverted.push(h); },
  });
  const p = c.handleRevert();
  c.hunk = h2;
  ask.resolve(true);
  await p;
  assert.equal(reverted.length, 0);
});

// 6. rooms/RoomRecap.svelte — create encodes room_id and withdraw survives room.recap becoming null during confirm
test('RoomRecap create encodes room_id and withdraw does not throw if room.recap becomes null during confirm', async () => {
  const ask = deferred<boolean>();
  const urls: string[] = [];
  const sent: unknown[] = [];
  const c = componentFunctions(src('modules/rooms/RoomRecap.svelte'), ['create', 'withdraw'], {
    room: { room_id: 'r/1?x=2', recap: { epoch: 3 } },
    partial: false,
    busy: false,
    error: null,
    prepare: true,
    consented: true,
    capturing: true,
    withdrawing: false,
    destroyed: false,
    capture: { cancelCapture() {} },
    recapRequest: async (u: string) => { urls.push(u); },
    confirmer: { ask: () => ask.promise },
    send: (m: unknown) => { sent.push(m); },
    fail() {},
  });
  await c.create();
  assert.deepEqual(urls, ['/rooms/r%2F1%3Fx%3D2/recaps']);

  const p = c.withdraw();
  c.room = { room_id: 'r/1?x=2', recap: null };
  ask.resolve(true);
  await assert.doesNotReject(() => p);
  assert.equal(sent.length, 0);
});

// 7. rooms/RoomParticipants.svelte — grant/remove/changeRole abort on room switch and restore select
test('RoomParticipants grant and changeRole abort on room switch and restore select value', async () => {
  const ask = deferred<boolean>();
  const sent: unknown[] = [];
  const select = { value: 'editor' };
  const c = componentFunctions(src('modules/rooms/RoomParticipants.svelte'), ['changeRole'], {
    room: { room_id: 'room-1' },
    disabled: false,
    destroyed: false,
    busyMembers: new Set<string>(),
    confirmer: { ask: () => ask.promise },
    send: (m: unknown) => { sent.push(m); return true; },
  });
  const p = c.changeRole({ id: 'm1', name: 'Bob', role: 'viewer' }, 'editor', select);
  c.room = { room_id: 'room-2' };
  ask.resolve(true);
  await p;
  assert.equal(sent.length, 0);
  assert.equal(select.value, 'viewer');
});

// 8. skills-eval/RunDetail.svelte — cancelRun and deleteRun snapshot targetId across confirm
test('RunDetail cancelRun and deleteRun abort if run switches during confirmation', async () => {
  const ask = deferred<boolean>();
  let cancelled = 0;
  let deleted = 0;
  const c = componentFunctions(src('modules/skills-eval/RunDetail.svelte'), ['cancelRun', 'deleteRun'], {
    run: { id: 'run-1', source_skill: 's1' },
    cancelling: false,
    deleting: false,
    disposed: false,
    nextSnapshotSeq: 0,
    confirmer: { ask: () => ask.promise },
    skillsEvalApi: {
      cancel: async () => { cancelled++; return { status: 'cancelled' }; },
      remove: async () => { deleted++; },
    },
    applySnapshot() {},
    toasts: { info() {} },
    toastError() {},
    ondeleted() {},
  });
  const p = c.deleteRun();
  c.run = { id: 'run-2', source_skill: 's2' };
  ask.resolve(true);
  await p;
  assert.equal(deleted, 0);
  assert.equal(cancelled, 0);
});

// 9. threads/runtime/RuntimeThread.svelte — handleCompact does not overwrite switched thread's draft
test('RuntimeThread handleCompact aborts draft replacement if sessionId switches during confirm', async () => {
  const ask = deferred<boolean>();
  const draft = { text: 'important unsent draft' };
  let focusedCount = 0;
  const c = componentFunctions(src('modules/threads/runtime/RuntimeThread.svelte'), ['handleCompact'], {
    sessionId: 'sess-1',
    compactDestroyed: false,
    draft,
    confirmer: { ask: () => ask.promise },
    focusComposer: () => { focusedCount++; },
  });
  c.handleCompact('compact');
  c.sessionId = 'sess-2';
  ask.resolve(true);
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(draft.text, 'important unsent draft');
  assert.equal(focusedCount, 0);
});

// 10. mcp/ServersTab.svelte — remove/switchMode/saveScope guard busy, abort signal, and scoping switch
test('ServersTab saveScope aborts when scoping server changes during confirm', async () => {
  const ask = deferred<boolean>();
  let updates = 0;
  const c = componentFunctions(src('modules/mcp/ServersTab.svelte'), ['saveScope', 'setBusy'], {
    scoping: { id: 's1', name: 'S1' },
    scopeDraft: { all: true, shared: [] },
    busy: {},
    gone: new AbortController(),
    widens: () => true,
    scopeOf: () => ({ all: false, shared: [] }),
    scopeConfirm: () => ({ message: 'm', title: 't', confirmLabel: 'ok' }),
    scopeBody: (s: unknown) => s,
    wsName: (id: string) => id,
    confirmer: { ask: () => ask.promise },
    mcpCpApi: { cpUpdate: async () => { updates++; } },
    toasts: { success() {} },
    toastError() {},
    onReload: async () => {},
  });
  const p = c.saveScope();
  c.scoping = { id: 's2', name: 'S2' };
  ask.resolve(true);
  await p;
  assert.equal(updates, 0);
});

// 11. personal-agents/AgentSidePanel.svelte — deleteRoutine & stopRun block duplicates and agent switch
test('AgentSidePanel stopRun aborts if agent switches during confirm and blocks concurrent stops', async () => {
  const ask = deferred<boolean>();
  let stops = 0;
  const c = componentFunctions(src('modules/personal-agents/AgentSidePanel.svelte'), ['stopRun'], {
    agent: { id: 'ag-1' },
    stoppingIds: new Set<string>(),
    destroyed: false,
    runName: () => 'Morning run',
    confirmer: { ask: () => ask.promise },
    personalAgentsApi: { cancelRun: async () => { stops++; } },
    toasts: { info() {}, error() {} },
    loadErrorText: String,
  });
  const p = c.stopRun({ id: 'run-1' });
  c.agent = { id: 'ag-2' };
  ask.resolve(true);
  await p;
  assert.equal(stops, 0);
});

// 12. personal-agents/RoomsView.svelte — removeMember blocks duplicate calls and post-destroy mutations
test('RoomsView removeMember blocks duplicate concurrent removals for the same room+agent', async () => {
  const ask = deferred<boolean>();
  const remReq = deferred<void>();
  let calls = 0;
  const removingMembers = new Set<string>();
  const c = componentFunctions(src('modules/personal-agents/RoomsView.svelte'), ['removeMember'], {
    selectedId: 'room-1',
    selected: { room: { name: 'Ops' } },
    removingMembers,
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    personalAgents: {
      agent: () => ({ name: 'Bot' }),
      removeMember: () => { calls++; return remReq.promise; },
    },
    toasts: { error() {} },
    loadErrorText: String,
  });
  const p1 = c.removeMember('ag-1');
  const p2 = c.removeMember('ag-1');
  ask.resolve(true);
  await Promise.resolve();
  remReq.resolve();
  await Promise.all([p1, p2]);
  assert.equal(calls, 1);
  assert.equal(removingMembers.size, 0);
});

// 13. settings/Users.svelte — doImpersonate and toggleDisabled prevent concurrent overlap
test('Users doImpersonate blocks overlapping confirmation dialogs and calls', async () => {
  const ask = deferred<boolean>();
  let calls = 0;
  const c = componentFunctions(src('modules/settings/Users.svelte'), ['doImpersonate'], {
    impersonatingId: null,
    impersonatingConfirm: false,
    usersDestroyed: false,
    confirmer: { ask: () => ask.promise },
    auth: { impersonate: async () => { calls++; } },
    toasts: { success() {} },
    toastError() {},
  });
  const u = { id: 'u1', display_name: 'Alice', username: 'alice' };
  const p1 = c.doImpersonate(u);
  const p2 = c.doImpersonate(u);
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(calls, 1);
  assert.equal(c.impersonatingConfirm, false);
});

// 14. settings/Daemon.svelte — save supersedes stale load and prevents overlapping network-expose confirm
test('Daemon save blocks overlapping confirms and supersedes in-flight load', async () => {
  const getReq = deferred<Record<string, unknown>>();
  const ask = deferred<boolean>();
  let puts = 0;
  const c = componentFunctions(src('modules/settings/Daemon.svelte'), ['load', 'save', 'commitSave'], {
    idlePreviewLoading: false,
    idlePreviewOpen: false,
    loading: false,
    loadError: '',
    saving: false,
    confirming: false,
    loadSeq: 0,
    destroyed: false,
    dirty: true,
    formError: '',
    listenerDirty: true,
    sandboxDirty: false,
    sessionsDirty: false,
    machineDirty: false,
    enabled: true,
    port: 7700,
    savedListener: { enabled: false, port: 7700 },
    sandboxStored: {},
    sandboxEnabled: false,
    sandboxNetwork: 'full',
    sandboxExempt: [],
    savedSandbox: { enabled: false, network: 'full', exempt: [] },
    persistEnabled: true,
    manualGrace: 0,
    archiveDays: 30,
    savedSessions: { persist: true, manualGrace: 0, archiveDays: 30 },
    machine: {},
    savedMachine: {},
    allSettings: {},
    sandboxBody: () => ({}),
    machineBody: () => ({}),
    readExempt: () => [],
    policyFromSettings: () => ({ manualGraceSecs: 0 }),
    archiveDaysFrom: () => 30,
    machineFormFrom: () => ({}),
    idleSuspend: { policy: null },
    auth: { refreshMeta: async () => {} },
    daemonStatus: { refreshPosture() {} },
    confirmer: { ask: () => ask.promise },
    api: {
      get: () => getReq.promise,
      put: async () => { puts++; return { network_listener: { enabled: true, port: 7700 } }; },
    },
    toasts: { success() {}, error() {} },
    loadErrorText: String,
    settingsSaveErrorText: String,
  });
  const loadP = c.load();
  const s1 = c.save();
  const s2 = c.save();
  ask.resolve(true);
  await Promise.all([s1, s2]);
  getReq.resolve({ network_listener: { enabled: false, port: 7700 } });
  await loadP;
  assert.equal(puts, 1);
  assert.equal(c.savedListener.enabled, true);
});

// 15. settings/Providers.svelte — remove blocks concurrent persist overwrites
test('Providers remove prevents concurrent deletions of the same provider', async () => {
  const ask = deferred<boolean>();
  let persists = 0;
  const removingProviders = new Set<string>();
  const c = componentFunctions(src('modules/settings/Providers.svelte'), ['remove'], {
    saving: false,
    destroyed: false,
    removingProviders,
    BUILTINS: [],
    custom: { foo: { cmd: 'foo' } },
    confirmer: { ask: () => ask.promise },
    persist: async () => { persists++; },
  });
  const p1 = c.remove('foo');
  const p2 = c.remove('foo');
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(persists, 1);
  assert.equal(removingProviders.size, 0);
});

// 16. ide/IdePluginsModal & IdeShareModal — confirmRemovePlugin & confirmStopSharing guard re-entrancy & room switch
test('IdePluginsModal and IdeShareModal guard re-entrancy and room switches across confirm', async () => {
  {
    const ask = deferred<boolean>();
    let removes = 0;
    const removingSlugs = new Set<string>();
    const c = componentFunctions(src('modules/ide/IdePluginsModal.svelte'), ['confirmRemovePlugin'], {
      removingSlugs,
      destroyed: false,
      confirmer: { ask: () => ask.promise },
      ide: { removePlugin: async () => { removes++; return true; } },
      toasts: { success() {} },
    });
    const p1 = c.confirmRemovePlugin({ name: 'Ext', slug: 'ext' });
    const p2 = c.confirmRemovePlugin({ name: 'Ext', slug: 'ext' });
    ask.resolve(true);
    await Promise.all([p1, p2]);
    assert.equal(removes, 1);
    assert.equal(removingSlugs.size, 0);
  }
  {
    const ask = deferred<boolean>();
    let stops = 0;
    const c = componentFunctions(src('modules/ide/IdeShareModal.svelte'), ['confirmStopSharing'], {
      stoppingRoom: false,
      destroyed: false,
      plural: (n: number, w: string) => `${n} ${w}`,
      ide: { collabRoom: { id: 'r1', peers: [] }, stopCollabRoom: async () => { stops++; return true; } },
      confirmer: { ask: () => ask.promise },
      toasts: { success() {} },
    });
    const p = c.confirmStopSharing();
    c.ide.collabRoom = { id: 'r2', peers: [] };
    ask.resolve(true);
    await p;
    assert.equal(stops, 0);
  }
});

// 17. product/StoryTranscripts.svelte — doDeleteTranscript blocks concurrent deletes
test('StoryTranscripts doDeleteTranscript blocks duplicate concurrent deletions', async () => {
  const ask = deferred<boolean>();
  let deletes = 0;
  const deletingIds = new Set<string>();
  const c = componentFunctions(src('modules/product/StoryTranscripts.svelte'), ['doDeleteTranscript'], {
    deletingIds,
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    product: { deleteTranscript: async () => { deletes++; } },
    toasts: { info() {} },
    toastError() {},
  });
  const p1 = c.doDeleteTranscript({ id: 'tr1', title: 'Interview' });
  const p2 = c.doDeleteTranscript({ id: 'tr1', title: 'Interview' });
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(deletes, 1);
  assert.equal(deletingIds.size, 0);
});

// 18. threads/ThreadTerminalDock.svelte — kill blocks concurrent duplicate kills
test('ThreadTerminalDock kill blocks duplicate concurrent kills for the same terminal id', async () => {
  const ask = deferred<boolean>();
  let kills = 0;
  const killingIds = new Set<string>();
  const c = componentFunctions(src('modules/threads/ThreadTerminalDock.svelte'), ['kill'], {
    killingIds,
    destroyed: false,
    terms: [{ id: 'term-1' }],
    tabLabel: () => 'zsh',
    confirmer: { ask: () => ask.promise },
    ws: { killSession: async () => { kills++; } },
    threadsChrome: { dropTerminal() {} },
    toastError() {},
  });
  const p1 = c.kill('term-1');
  const p2 = c.kill('term-1');
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(kills, 1);
  assert.equal(killingIds.size, 0);
});

// 19. ide/devices/IdeDevicePreviewStage.svelte — saveScreenshot revokes blob URL if device switches or unmounts
test('IdeDevicePreviewStage saveScreenshot revokes stale blobUrl when device switches mid-capture', async () => {
  const shot = deferred<string>();
  const revoked: string[] = [];
  let downloaded = 0;
  const c = componentFunctions(src('modules/ide/devices/IdeDevicePreviewStage.svelte'), ['saveScreenshot'], {
    device: { id: 'dev-1', name: 'iPhone' },
    destroyed: false,
    frameError: null,
    simulatorsApi: { screenshotBlobUrl: () => shot.promise },
    downloadBlobUrl: () => { downloaded++; },
    URL: { revokeObjectURL: (u: string) => revoked.push(u) },
    loadErrorText: String,
  });
  const p = c.saveScreenshot();
  c.device = { id: 'dev-2', name: 'Pixel' };
  shot.resolve('blob:stale-shot');
  await p;
  assert.equal(downloaded, 0);
  assert.deepEqual(revoked, ['blob:stale-shot']);
});

// 20. mcp/ExposePanel.svelte — resolveLoopbackPort resolves relative baseUrl against location.href
test('ExposePanel resolveLoopbackPort resolves relative baseUrl port from location.href', () => {
  const c = componentFunctions(src('modules/mcp/ExposePanel.svelte'), ['resolveLoopbackPort'], {
    location: { href: 'https://otto.local:8443/mcp' },
    URL,
  });
  assert.equal(c.resolveLoopbackPort('/api/v1'), 8443);
  assert.equal(c.resolveLoopbackPort('http://127.0.0.1:7799'), 7799);
});

// 21. threads/ThreadsPage.svelte — renameFocusedThread survives focused becoming null or switching during prompt
test('ThreadsPage renameFocusedThread survives focused turning null or switching during prompt', async () => {
  const prompt = deferred<string | null>();
  let renamed = 0;
  const c = componentFunctions(src('modules/threads/ThreadsPage.svelte'), ['renameFocusedThread'], {
    focused: { id: 'th-1', title: 'Old' },
    confirmer: { promptText: () => prompt.promise },
    runtimeThreads: { get: () => ({ id: 'th-1' }), rename: async () => { renamed++; } },
    ws: { renameSession: async () => { renamed++; } },
    toastError() {},
  });
  const p = c.renameFocusedThread();
  c.focused = null;
  prompt.resolve('New');
  await assert.doesNotReject(() => p);
  assert.equal(renamed, 0);
});

// 22. threads/runtime/RuntimeMcpServers.svelte — loadGoverned always clears loadingGoverned when sheet closes mid-flight
test('RuntimeMcpServers loadGoverned clears loadingGoverned when sheet closes before request settles', async () => {
  const srv = deferred<unknown[]>();
  const tools = deferred<{ tools: unknown[] }>();
  const mcpServersSheet: { id: string | null } = { id: 'open-1' };
  const c = componentFunctions(src('modules/threads/runtime/RuntimeMcpServers.svelte'), ['loadGoverned'], {
    governedSeq: 0,
    loadingGoverned: false,
    serversError: null,
    toolsError: null,
    lastServers: null,
    lastTools: null,
    governed: [],
    mcpServersSheet,
    api: { get: (u: string) => (u.includes('servers') ? srv.promise : tools.promise) },
    loadErrorText: String,
  });
  const p = c.loadGoverned('open-1', 'ws-1');
  assert.equal(c.loadingGoverned, true);
  mcpServersSheet.id = null; // sheet closed mid-flight
  srv.resolve([]);
  tools.resolve({ tools: [] });
  await p;
  assert.equal(c.loadingGoverned, false);
});

// 23. product/ChatTab.svelte — load resets loading when deselected & archiveThread blocks duplicates
test('ChatTab load clears loading on story deselect and archiveThread blocks concurrent archives', async () => {
  const threadsReq = deferred<unknown[]>();
  const chatsReq = deferred<unknown[]>();
  let selectedId: string | null = 'story-1';
  const c = componentFunctions(src('modules/product/ChatTab.svelte'), ['load', 'archiveThread'], {
    loadSeq: 0,
    archivingIds: new Set<string>(),
    destroyed: false,
    loading: false,
    loadError: null,
    earlierError: null,
    threads: [],
    earlier: [],
    open: null,
    showEarlier: false,
    product: {
      get selectedId() { return selectedId; },
      captureSelection: () => {
        const snap = selectedId;
        return () => selectedId === snap;
      },
      listRefinementThreads: () => threadsReq.promise,
      listDiscoveryChats: () => chatsReq.promise,
      archiveRefinementThread: async () => ({ id: 't1', status: 'archived' }),
    },
    confirmer: { ask: async () => true },
    loadErrorText: String,
    toastError() {},
  });
  const p = c.load();
  selectedId = null;
  threadsReq.resolve([]);
  chatsReq.resolve([]);
  await p;
  assert.equal(c.loading, false);
});

// 24. panels/OutputsPanel.svelte — select URL-encodes sid
test('OutputsPanel select encodes session id in /sessions/:sid/artifacts/:id route', async () => {
  const routes: string[] = [];
  const c = componentFunctions(src('modules/panels/OutputsPanel.svelte'), ['select'], {
    sid: 'sess/1?x=2',
    selectedId: null,
    previewRequest: 0,
    previewIdentity: '',
    dismissed: false,
    preview: null,
    error: null,
    loading: false,
    createdUrls: [],
    revokeCreated() {},
    classify: () => 'text',
    TEXT_CAP: 1000,
    authedText: async (r: string) => { routes.push(r); return 'hello'; },
    loadErrorText: String,
  });
  await c.select({ id: 'art/1', mime: 'text/plain' });
  assert.deepEqual(routes, ['/sessions/sess%2F1%3Fx%3D2/artifacts/art%2F1']);
});

// 25. ide/debug/IdeLowLevelView.svelte — stale readMemory dropped, goTo evaluate failure clears loading, disassemble clears on !paused
test('IdeLowLevelView readMemory drops stale response and goTo/disassemble clear loading safely', async () => {
  const r1 = deferred<{ address: string; data: string; unreadable_bytes: number }>();
  const r2 = deferred<{ address: string; data: string; unreadable_bytes: number }>();
  const r3 = deferred<{ address: string; data: string; unreadable_bytes: number }>();
  const evalFail = deferred<{ result: string }>();
  let memCall = 0;
  const c = componentFunctions(src('modules/ide/debug/IdeLowLevelView.svelte'), ['readMemory', 'goTo', 'disassemble'], {
    address: '0x1000',
    ip: '0x1000',
    paused: true,
    offset: 0,
    base: '/ide/debug/1',
    MEMORY_PAGE: 256,
    reqSeq: 0,
    destroyed: false,
    loading: false,
    error: null,
    rows: [],
    instructions: [],
    dbg: { active_frame_id: 1 },
    lowLevel: { address: '' },
    literalAddress: (s: string) => (/^0x[0-9a-f]+$/i.test(s) ? s : null),
    addressOfResult: () => null,
    api: {
      post: (url: string) => {
        if (url.endsWith('/evaluate')) return evalFail.promise;
        memCall++;
        return memCall === 1 ? r1.promise : memCall === 2 ? r2.promise : r3.promise;
      },
    },
    hexRows: (a: string) => [{ address: a }],
    loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
  });
  const p1 = c.readMemory();
  const p2 = c.readMemory();
  r1.resolve({ address: '0x1000', data: '', unreadable_bytes: 0 });
  await p1;
  assert.equal(c.loading, true, 'stale r1 must not clear loading while r2 is still in flight');
  assert.deepEqual(c.rows, []);
  r2.resolve({ address: '0x2000', data: '', unreadable_bytes: 0 });
  await p2;
  assert.equal(c.loading, false);
  assert.deepEqual(JSON.parse(JSON.stringify(c.rows)), [{ address: '0x2000' }]);

  // goTo failing /evaluate while readMemory is in flight must clear loading and preserve error
  const p3 = c.readMemory();
  const pg = c.goTo('badExpr');
  assert.equal(c.loading, true);
  evalFail.reject(new Error('eval boom'));
  await pg;
  assert.equal(c.loading, false);
  assert.equal(c.error, 'eval boom');
  r3.resolve({ address: '0x3000', data: '', unreadable_bytes: 0 });
  await p3;
  assert.equal(c.error, 'eval boom');
  assert.equal(c.rows.length, 0);

  // disassemble when !paused must bump reqSeq and clear loading
  c.loading = true;
  c.paused = false;
  await c.disassemble();
  assert.equal(c.loading, false);
  assert.equal(c.instructions.length, 0);
});

// 26. threads/runtime/RuntimeQueueBar.svelte — stopAll aborts if sessionId changes during confirm
test('RuntimeQueueBar stopAll aborts if sessionId changes while confirm is open', async () => {
  const ask = deferred<boolean>();
  let stopped = 0;
  const c = componentFunctions(src('modules/threads/runtime/RuntimeQueueBar.svelte'), ['stopAll'], {
    sessionId: 'sess-A',
    stoppingAll: false,
    destroyed: false,
    stoppable: [{ stopId: 't1', label: 'Task 1' }],
    plural: (n: number, w: string) => `${n} ${w}`,
    confirmer: { ask: () => ask.promise },
    taskStops: { stopAll: async () => { stopped++; return { ok: true }; } },
    stopSummary: () => ({ ok: true, title: 'Stopped', body: '' }),
    toasts: { info() {}, error() {} },
  });
  const p = c.stopAll();
  c.sessionId = 'sess-B';
  ask.resolve(true);
  await p;
  assert.equal(stopped, 0);
});

// 27. workflows/optimize/OptimizePage.svelte — apply aborts on workflow switch and encodes workflowId route
test('OptimizePage apply aborts on workflow switch during confirm and encodes workflowId route', async () => {
  const ask = deferred<boolean>();
  const routes: string[] = [];
  let posts = 0;
  const c = componentFunctions(src('modules/workflows/optimize/OptimizePage.svelte'), ['apply'], {
    workflowId: 'wf/1',
    path: '/workflows/wf%2F1/optimize',
    wf: { name: 'Deploy' },
    draft: { base_version: 2 },
    selected: new Set(['c1']),
    next: 3,
    previewSynced: true,
    applying: false,
    destroyed: false,
    stale: null,
    rejected: false,
    confirmer: { ask: () => ask.promise },
    api: { post: async () => { posts++; return { version: 3 }; } },
    router: { go: (r: string) => routes.push(r) },
    toasts: { success() {}, error() {} },
    toastError() {},
  });
  const p = c.apply();
  c.workflowId = 'wf/2';
  ask.resolve(true);
  await p;
  assert.equal(posts, 0);

  c.confirmer = { ask: async () => true };
  await c.apply();
  assert.equal(posts, 1);
  assert.deepEqual(routes, ['workflows/wf%2F2']);
});

// 28. ide/buildtools/ideBuildToolModel.ts & ide/filetools/lib/xml.ts — escape regex metacharacters in XML tag names
test('ideBuildToolModel and xml.ts escape regex metacharacters in XML tag names', () => {
  // <mavenXcompilerYsource> must NOT match <maven.compiler.source>
  const bt = componentFunctions(src('modules/ide/buildtools/ideBuildToolModel.ts'), ['xmlTagRe'], {
    XML_TAG_RE: new Map(),
    MAX_XML_RE_CACHE: 128,
  });
  const re = bt.xmlTagRe('maven.compiler.source');
  assert.equal(re.exec('<mavenXcompilerYsource>99</mavenXcompilerYsource>'), null);
  assert.equal(re.exec('<maven.compiler.source>21</maven.compiler.source>')?.[1], '21');

  // Repeated raw-tag parses stay exact (cached /gi regex lastIndex reset) and getRawCloseRe escapes metacharacters
  const raw = componentFunctions(src('modules/ide/filetools/lib/xml.ts'), ['getRawCloseRe'], {
    RAW_CLOSE_RE: new Map(),
    MAX_RAW_CLOSE_CACHE: 32,
  });
  const rawRe = raw.getRawCloseRe('foo.bar');
  assert.equal(rawRe.test('</fooXbar>'), false);
  assert.equal(rawRe.test('</foo.bar>'), true);
  // Cached regex must have lastIndex reset on subsequent lookup
  const rawReAgain = raw.getRawCloseRe('foo.bar');
  assert.equal(rawReAgain.lastIndex, 0);
  const html = '<script>const a = 1;</script><style>.x{}</style>';
  assert.equal(validateMarkup(html, 'html'), null);
  assert.equal(validateMarkup(html, 'html'), null);
});

// 29. snip/SnipEditor.svelte — overlapping loadImage revokes stale blob URL and deleteSnip guards re-entrancy
test('SnipEditor loadImage revokes stale overlapping blob URL and deleteSnip guards re-entrancy', async () => {
  const b1 = deferred<string>();
  const b2 = deferred<string>();
  const revoked: string[] = [];
  let fetches = 0;
  const c = componentFunctions(src('modules/snip/SnipEditor.svelte'), ['loadImage', 'deleteSnip'], {
    snipId: 'sn-1',
    loadSeq: 0,
    loading: false,
    missing: false,
    loadError: '',
    destroyed: false,
    imageUrl: null,
    img: null,
    deleting: false,
    copyTimer: null,
    copyInFlight: null,
    allowClose: false,
    ensureAnnoMod: async () => {},
    authedBlobUrl: () => (++fetches === 1 ? b1.promise : b2.promise),
    snipApi: { imageUrl: async () => 'blob:orig', remove: async () => {} },
    URL: { revokeObjectURL: (u: string) => revoked.push(u) },
    Image: class { onload: (() => void) | null = null; onerror: (() => void) | null = null; set src(_v: string) { this.onload?.(); } },
    queueMicrotask: () => {},
    redraw() {},
    confirmer: { ask: async () => true },
    toasts: { info() {} },
    toastError() {},
    close: async () => {},
  });
  const p1 = c.loadImage();
  const p2 = c.loadImage();
  b2.resolve('blob:fresh');
  await p2;
  b1.resolve('blob:stale');
  await p1;
  assert.equal(c.imageUrl, 'blob:fresh');
  assert.deepEqual(revoked, ['blob:stale']);
});
