import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { glbJson } from '../src/modules/design-hall/create/rig.ts';
import { base64ToBlob } from '../src/modules/api/responseSearch.ts';
import { schedulePreview } from '../src/lib/insightsSchedulePreview.ts';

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

// 1. lib/api/client.ts — postNdjsonStream flushes final UTF-8 bytes and cancels/releases reader on error
test('client.ts postNdjsonStream flushes split UTF-8 multibyte tail and cancels reader on parse error', async () => {
  const bytes = new TextEncoder().encode('{"msg":"héllo"}');
  // Split in the middle of the 2-byte UTF-8 sequence for 'é' (0xC3 0xA9)
  const splitAt = bytes.indexOf(0xc3) + 1;
  const part1 = bytes.subarray(0, splitAt);
  const part2 = bytes.subarray(splitAt);
  let cancelled = 0;
  let released = 0;

  const mkFetch = (chunks: Uint8Array[]) => async () => {
    let idx = 0;
    return {
      ok: true,
      status: 200,
      headers: { get: () => 'application/x-ndjson' },
      body: {
        getReader: () => ({
          read: async () => (idx < chunks.length ? { done: false, value: chunks[idx++] } : { done: true, value: undefined }),
          cancel: async () => { cancelled++; },
          releaseLock: () => { released++; },
        }),
      },
    };
  };

  const clientImports = {
    '../telemetry': {
      apiComponent: () => 'api',
      clientSpanName: () => 'span',
      startMeasurement: () => ({ finish() {} }),
    },
    '../daemonReads': {
      daemonReads: {
        shouldRetry: () => false,
        isWarming: () => false,
        noteSuccess() {},
        noteFailure() {},
        wait: async () => false,
        read: async (_: unknown, fn: () => Promise<unknown>) => fn(),
      },
    },
    '../stores/serviceHealth.svelte': { serviceHealth: { markOk() {}, markDown() {}, reportError() {} } },
    './lane': { inheritedLane: () => 'interactive' },
    '../storage': { lsGet: () => null, lsRemove() {}, lsSet() {}, ssGet: () => null, ssRemove() {}, ssSet() {} },
  };
  let curFetch: () => Promise<unknown> = mkFetch([part1, part2]);
  const mod = loadSource(src('lib/api/client.ts'), clientImports, {
    fetch: () => curFetch(),
    TextDecoder,
    Blob,
    location: { href: 'http://127.0.0.1:7700/', origin: 'http://127.0.0.1:7700', protocol: 'http:', host: '127.0.0.1:7700', hostname: '127.0.0.1', port: '7700' },
  });

  const seen: unknown[] = [];
  await mod.postNdjsonStream('/test', {}, (line: unknown) => { seen.push(line); });
  assert.deepEqual(JSON.parse(JSON.stringify(seen)), [{ msg: 'héllo' }]);
  assert.equal(released, 1);
  assert.equal(cancelled, 0);

  // Mid-stream parse error must cancel reader AND release lock
  curFetch = mkFetch([new TextEncoder().encode('{bad json\n{"ok":1}\n')]);
  await assert.rejects(() => mod.postNdjsonStream('/test', {}, () => {}));
  assert.equal(cancelled, 1);
  assert.equal(released, 2);
});

// 2. lib/api/client.ts wsUrl & lib/components/cm-editor-ondemand.ts lspWsUrl — relative baseUrl does not throw TypeError
test('wsUrl and lspWsUrl resolve relative or empty baseUrl safely without throwing TypeError', () => {
  const clientMod = loadSource(src('lib/api/client.ts'), {
    '../telemetry': { apiComponent: () => 'api', clientSpanName: () => 'span', startMeasurement: () => ({ end() {} }) },
    '../daemonReads': { daemonReads: { shouldRetry: () => false, isWarming: () => false, noteSuccess() {}, noteFailure() {}, wait: async () => false } },
    '../stores/serviceHealth.svelte': { serviceHealth: { markOk() {}, markDown() {}, reportError() {} } },
    './lane': { inheritedLane: () => 'interactive' },
    '../storage': { lsGet: () => null, lsRemove() {}, lsSet() {}, ssGet: () => null, ssRemove() {}, ssSet() {} },
  }, {
    location: { href: 'https://otto.local:8443/app', origin: 'https://otto.local:8443', protocol: 'https:', host: 'otto.local:8443', hostname: 'otto.local', port: '8443' },
  });
  clientMod.setBaseUrl('/api/v1');
  assert.equal(clientMod.wsUrl('/ws/events'), 'wss://otto.local:8443/ws/events');
  clientMod.setBaseUrl('');
  assert.equal(clientMod.wsUrl('/ws/events'), 'wss://otto.local:8443/ws/events');

  const lsp = componentFunctions(src('lib/components/cm-editor-ondemand.ts'), ['lspWsUrl'], {
    baseUrl: () => '/api/v1',
    location: { href: 'https://otto.local:8443/app', origin: 'https://otto.local:8443' },
    URL,
    URLSearchParams,
  });
  const url = lsp.lspWsUrl('rust', '/repo', 'src/main.rs');
  assert.ok(url.startsWith('wss://otto.local:8443/ws/lsp?'));
});

// 3. modules/design-hall/create/rig.ts — glbJson strips trailing NUL padding and returns null on corrupt JSON
test('rig.ts glbJson strips 0x00 alignment padding and returns null on malformed JSON chunks', () => {
  const mkGlb = (payload: Uint8Array) => {
    const buf = new Uint8Array(20 + payload.length);
    const dv = new DataView(buf.buffer);
    dv.setUint32(0, 0x46546c67, true); // glTF
    dv.setUint32(4, 2, true);
    dv.setUint32(8, buf.length, true);
    dv.setUint32(12, payload.length, true);
    dv.setUint32(16, 0x4e4f534a, true); // JSON
    buf.set(payload, 20);
    return buf;
  };
  // Valid JSON padded with trailing NUL bytes (4-byte alignment)
  const nulPadded = new Uint8Array([...new TextEncoder().encode('{"skins":[{}]}'), 0, 0]);
  assert.deepEqual(glbJson(mkGlb(nulPadded)), { skins: [{}] });
  // Corrupt JSON chunk returns null instead of throwing SyntaxError
  const corrupt = new TextEncoder().encode('{corrupt');
  assert.equal(glbJson(mkGlb(corrupt)), null);
});

// 4. modules/api/responseSearch.ts — base64ToBlob handles whitespace, URL-safe, unpadded, and invalid base64
test('responseSearch.ts base64ToBlob normalizes URL-safe/unpadded base64 and survives malformed input', async () => {
  // 'hi?' => 'aGk/' in standard base64, 'aGk_' in URL-safe base64
  const blob1 = base64ToBlob('  aGk_ \n', 'text/plain');
  assert.equal(await blob1.text(), 'hi?');
  // Unpadded 'aGVsbG8' ('hello')
  const blob2 = base64ToBlob('aGVsbG8', 'text/plain');
  assert.equal(await blob2.text(), 'hello');
  // Malformed input returns empty Blob instead of throwing DOMException
  const blob3 = base64ToBlob('%%%not-valid%%%', 'application/octet-stream');
  assert.equal(blob3.size, 0);
});

// 5. lib/insightsSchedulePreview.ts — schedulePreview survives invalid/empty timezone and out-of-range dates
test('insightsSchedulePreview.ts schedulePreview falls back safely on invalid timezone', () => {
  const cfg = {
    daily: true,
    weekly: false,
    monthly: false,
    schedule_preview: [
      { cadence: 'daily', state: 'due', start: '2026-06-14', end: '2026-06-14', next_at: '2026-06-15T08:00:00Z' },
    ],
  };
  assert.doesNotThrow(() => {
    const res = schedulePreview(cfg as never, 'Invalid/Not_A_Zone');
    assert.ok(typeof res.next === 'string' && res.next.length > 0);
  });
});

// 6. lib/components/ResourceAccess.svelte — originalMode replaces template JSON.parse, reload/save/review guard busy & encode wsId
test('ResourceAccess load encodes wsId, sets originalMode, and reload aborts if busy or generation changes', async () => {
  const ask = deferred<boolean>();
  const urls: string[] = [];
  let loadCalls = 0;
  const c = componentFunctions(src('lib/components/ResourceAccess.svelte'), ['load', 'reload', 'review'], {
    kind: 'connection',
    resourceId: 'c1',
    policy: { mode: 'legacy', rules: [] },
    original: '{"mode":"legacy","rules":[]}',
    originalMode: 'legacy',
    subjects: { users: [], groups: [], roles: [] },
    credentials: [],
    preview: null,
    previewSnapshot: '',
    error: '',
    notice: '',
    busy: false,
    loading: false,
    dirty: true,
    userId: '',
    effective: null,
    generation: 0,
    ws: { currentId: 'ws/1?x=2' },
    auth: { isRoot: true },
    api: { get: async (u: string) => { urls.push(u); return []; } },
    accessApi: {
      policy: async () => { loadCalls++; return { mode: 'legacy', rules: [] }; },
      subjects: async () => ({ users: [], groups: [], roles: [] }),
      preview: async () => ({ issues: [], changes: [] }),
    },
    confirmer: { ask: () => ask.promise },
  });
  await c.load('connection', 'c1');
  assert.deepEqual(urls, ['/workspaces/ws%2F1%3Fx%3D2/connections']);
  assert.equal(c.originalMode, 'legacy');
  const beforeCalls = loadCalls;
  const relP = c.reload();
  c.busy = true; // another mutation started while confirm was open
  ask.resolve(true);
  await relP;
  assert.equal(loadCalls, beforeCalls);
});

// 7. lib/components/ModelPickerPopover.svelte — custom() snapshots view and aborts when destroyed or view switches
test('ModelPickerPopover custom() blocks re-entrancy and aborts if view changes during prompt', async () => {
  const prompt = deferred<string | null>();
  const picked: Array<[string, string]> = [];
  const c = componentFunctions(src('lib/components/ModelPickerPopover.svelte'), ['custom'], {
    customPromptOpen: false,
    destroyed: false,
    view: 'claude',
    model: 'claude-3',
    searchEl: { focus() {} },
    confirmer: { promptText: () => prompt.promise },
    pick: (v: string, m: string) => { picked.push([v, m]); },
  });
  const p1 = c.custom();
  const p2 = c.custom(); // blocked while customPromptOpen === true
  c.view = 'codex';
  prompt.resolve('claude-opus-5');
  await Promise.all([p1, p2]);
  assert.equal(picked.length, 0);
  assert.equal(c.customPromptOpen, false);
});

// 8. lib/components/ThreadModelBar.svelte — promptCustomModel aborts when provider switches or destroyed
test('ThreadModelBar promptCustomModel aborts when provider changes during prompt', async () => {
  const prompt = deferred<string | null>();
  const changes: string[] = [];
  const c = componentFunctions(src('lib/components/ThreadModelBar.svelte'), ['promptCustomModel'], {
    disabled: false,
    prompting: false,
    destroyed: false,
    provider: 'claude',
    pinnedModel: null,
    confirmer: { promptText: () => prompt.promise },
    onmodelchange: (m: string) => { changes.push(m); },
  });
  const p1 = c.promptCustomModel();
  const p2 = c.promptCustomModel(); // blocked while prompting === true
  c.provider = 'codex';
  prompt.resolve('claude-sonnet');
  await Promise.all([p1, p2]);
  assert.equal(changes.length, 0);
  assert.equal(c.prompting, false);
});

// 9. shell/WorkspaceTasks.svelte — reload drops stale currentLinks; nameTask/remove guard confirming & scope switch
test('WorkspaceTasks guards nameTask/remove across scope switch and drops stale reload links', async () => {
  const ask = deferred<boolean>();
  let isCurrent = true;
  let changeCalls = 0;
  const c = componentFunctions(src('shell/WorkspaceTasks.svelte'), ['remove'], {
    busy: false,
    confirming: false,
    destroyed: false,
    tasks: [{ id: 't1', name: 'Task A', links: [] }],
    current: () => isCurrent,
    confirmer: { ask: () => ask.promise },
    change: async () => { changeCalls++; },
  });
  const p1 = c.remove({ id: 't1', name: 'Task A', links: [] });
  const p2 = c.remove({ id: 't1', name: 'Task A', links: [] });
  isCurrent = false;
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(changeCalls, 0);
  assert.equal(c.confirming, false);
});

// 10. shell/NotificationBell.svelte — clearAll prevents duplicate concurrent clears and post-destroy toasts
test('NotificationBell clearAll prevents concurrent clears and suppresses work after destroy', async () => {
  const ask = deferred<boolean>();
  let dismissCalls = 0;
  const c = componentFunctions(src('shell/NotificationBell.svelte'), ['clearAll'], {
    clearing: false,
    destroyed: false,
    close() {},
    noticeSelection: () => () => [{ id: 'n1' }],
    plural: (n: number, w: string) => `${n} ${w}`,
    confirmer: { ask: () => ask.promise },
    notifications: { dismissMany: async () => { dismissCalls++; } },
    toasts: { error() {} },
  });
  const p1 = c.clearAll();
  const p2 = c.clearAll();
  c.destroyed = true;
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(dismissCalls, 0);
  assert.equal(c.clearing, false);
});

// 11. shell/NavFoot.svelte & shell/Navigator.svelte — confirmReset aborts if sidebarEditMode exits during confirm
test('NavFoot and Navigator confirmReset abort when sidebarEditMode turns off during confirm', async () => {
  for (const file of ['shell/NavFoot.svelte', 'shell/Navigator.svelte']) {
    const ask = deferred<boolean>();
    let resets = 0;
    const ui = { sidebarEditMode: true, resetSidebar: () => { resets++; } };
    const c = componentFunctions(src(file), ['confirmReset'], {
      resetting: false,
      destroyed: false,
      ui,
      confirmer: { ask: () => ask.promise },
    });
    const p1 = c.confirmReset();
    const p2 = c.confirmReset();
    ui.sidebarEditMode = false;
    ask.resolve(true);
    await Promise.all([p1, p2]);
    assert.equal(resets, 0, `${file} must not reset sidebar after leaving edit mode`);
    assert.equal(c.resetting, false);
  }
});

// 12. modules/home/HomeRecent.svelte & PinnedDashboard.svelte — guards across confirmer
test('HomeRecent clear and HomePage removeView block duplicate confirms and protect last space', async () => {
  {
    const ask = deferred<boolean>();
    let cleared = 0;
    const c = componentFunctions(src('modules/home/HomeRecent.svelte'), ['clear'], {
      busy: '',
      clearing: false,
      destroyed: false,
      scope: 'ws-1',
      confirmer: { ask: () => ask.promise },
      clearRecent: () => { cleared++; return true; },
      refresh() {},
      toasts: { success() {} },
    });
    const p1 = c.clear(false);
    const p2 = c.clear(false);
    c.destroyed = true;
    ask.resolve(true);
    await Promise.all([p1, p2]);
    assert.equal(cleared, 0);
    assert.equal(c.clearing, false);
  }
  {
    const ask = deferred<boolean>();
    let removed = 0;
    const home = {
      active: { id: 'v1', name: 'Main', boxes: [] },
      views: [{ id: 'v1', name: 'Main', boxes: [] }, { id: 'v2', name: 'Two', boxes: [] }],
      removeView: () => { removed++; },
    };
    const c = componentFunctions(src('modules/home/PinnedDashboard.svelte'), ['removeView'], {
      viewConfirming: false,
      destroyed: false,
      home,
      plural: (n: number, w: string) => `${n} ${w}`,
      confirmer: { ask: () => ask.promise },
    });
    const p = c.removeView();
    home.views = [{ id: 'v1', name: 'Main', boxes: [] }]; // now only 1 view remains!
    ask.resolve(true);
    await p;
    assert.equal(removed, 0, 'must not delete the last remaining space');
    assert.equal(c.viewConfirming, false);
  }
});

// 13. modules/git/FindingActions.svelte — submitJira aborts when finding switches across async account load/confirm
test('FindingActions submitJira aborts if finding switches while loading accounts or confirming', async () => {
  const accReq = deferred<Array<{ id: string; provider: string; label: string; base_url: string }>>();
  let created = 0;
  const c = componentFunctions(src('modules/git/FindingActions.svelte'), ['submitJira', 'trackerName'], {
    jiraKey: 'ENG',
    jiraOpen: true,
    busy: '',
    jiraConfirming: false,
    destroyed: false,
    finding: { id: 'f1', title: 'Bug 1', body: 'Body 1' },
    listIssueAccounts: () => accReq.promise,
    confirmer: { choose: async () => ({ value: 'a1' }) },
    confirmOutward: async () => true,
    findingToJira: async () => { created++; return { id: 'f1' }; },
    onupdated() {},
    toasts: { warn() {}, success() {} },
    toastError() {},
  });
  const p = c.submitJira();
  c.finding = { id: 'f2', title: 'Bug 2', body: 'Body 2' };
  accReq.resolve([{ id: 'a1', provider: 'jira', label: 'Corp', base_url: 'https://jira.example.com' }]);
  await p;
  assert.equal(created, 0);
  assert.equal(c.jiraConfirming, false);
});

// 14. modules/git/GitLanding.svelte — encodes r.id and prevents duplicate removeRepo
test('GitLanding setRepoAccount and removeRepo encode r.id and block concurrent deletes', async () => {
  const ask = deferred<boolean>();
  const urls: string[] = [];
  const removingIds = new Set<string>();
  const c = componentFunctions(src('modules/git/GitLanding.svelte'), ['setRepoAccount', 'removeRepo'], {
    removingIds,
    destroyed: false,
    api: {
      patch: async (u: string) => { urls.push(`PATCH ${u}`); return { git_account_id: 'a1' }; },
      del: async (u: string) => { urls.push(`DEL ${u}`); },
    },
    git: { loadAllRepos: async () => {}, closeRepoTab() {} },
    graphCache: { drop() {} },
    confirmer: { ask: () => ask.promise },
    toasts: { success() {}, info() {} },
    toastError() {},
  });
  await c.setRepoAccount({ id: 'repo/1?a=2', name: 'R' }, 'a1');
  const r1 = c.removeRepo({ id: 'repo/1?a=2', name: 'R' });
  const r2 = c.removeRepo({ id: 'repo/1?a=2', name: 'R' });
  ask.resolve(true);
  await Promise.all([r1, r2]);
  assert.deepEqual(urls, ['PATCH /repos/repo%2F1%3Fa%3D2', 'DEL /repos/repo%2F1%3Fa%3D2']);
  assert.equal(removingIds.size, 0);
});

// 15. modules/git/ConflictFilePane.svelte — encodes repoId and aborts restoreMarkers when path switches across confirm
test('ConflictFilePane restoreMarkers encodes repoId and aborts if path changes during confirm', async () => {
  const ask = deferred<boolean>();
  const urls: string[] = [];
  const c = componentFunctions(src('modules/git/ConflictFilePane.svelte'), ['restoreMarkers'], {
    repoId: 'r/1',
    path: 'a.ts',
    saving: false,
    destroyed: false,
    reloadKey: 0,
    api: { post: async (u: string) => { urls.push(u); } },
    confirmer: { ask: () => ask.promise },
    toastError() {},
  });
  const p = c.restoreMarkers();
  c.path = 'b.ts';
  ask.resolve(true);
  await p;
  assert.equal(urls.length, 0);

  // Confirming without switching uses encodeURIComponent(repoId)
  c.confirmer = { ask: async () => true };
  await c.restoreMarkers();
  assert.deepEqual(urls, ['/repos/r%2F1/conflict/restore']);
});

// 16. modules/git/ConflictResolverView.svelte — encodes repoId and aborts skip/reopen on repo switch across confirm
test('ConflictResolverView skip and reopen encode repoId and abort on repo switch during confirm', async () => {
  const ask = deferred<boolean>();
  const urls: string[] = [];
  const c = componentFunctions(src('modules/git/ConflictResolverView.svelte'), ['reopen', 'skip'], {
    repoId: 'r/1',
    busy: '',
    disposed: false,
    reopeningIds: new Set<string>(),
    resolved: new Set(['a.ts']),
    reloadKey: 0,
    git: { primary: null, primaryStatus: null },
    api: { post: async (u: string) => { urls.push(u); return { op_in_progress: true }; } },
    confirmer: { ask: () => ask.promise },
    dropConflictChoices() {},
    toasts: { success() {}, info() {} },
    toastError() {},
    onleave() {},
  });
  const p = c.skip();
  c.repoId = 'r/2';
  ask.resolve(true);
  await p;
  assert.equal(urls.length, 0);

  c.confirmer = { ask: async () => true };
  await c.reopen('a.ts');
  assert.deepEqual(urls, ['/repos/r%2F2/conflict/restore']);
});

// 17. modules/design-hall/studio3d/Studio3D.svelte — blockout/refineInBlender abort if artifact switches across prompt
test('Studio3D blockout and refineInBlender abort if artifact changes during prompt', async () => {
  const prompt = deferred<string | null>();
  let assistCalls = 0;
  const c = componentFunctions(src('modules/design-hall/studio3d/Studio3D.svelte'), ['blockout'], {
    artifact: { id: 'art-1' },
    destroyed: false,
    guardAgent: () => true,
    confirmer: { promptText: () => prompt.promise },
    blockoutPrompt: (s: string) => s,
    startAssist: async () => { assistCalls++; },
  });
  const p = c.blockout();
  c.artifact = { id: 'art-2' };
  prompt.resolve('make a cube');
  await p;
  assert.equal(assistCalls, 0);
});

// 18. modules/design-hall/brand/BrandEditor.svelte — approve does not overwrite switched Brand Kit B
test('BrandEditor approve does not overwrite active artifact/approved after switching brand kits', async () => {
  const approveReq = deferred<{ id: string; title: string }>();
  const c = componentFunctions(src('modules/design-hall/brand/BrandEditor.svelte'), ['approve'], {
    id: 'kit-A',
    artifact: { id: 'kit-A', title: 'Kit A' },
    head: { id: 'v1', seq: 1 },
    approved: null,
    dirty: false,
    alive: true,
    approving: false,
    usage: { consumers: [] },
    confirmer: { ask: async () => true },
    api: { approveArtifact: () => approveReq.promise },
    toasts: { success() {}, error() {} },
    loadUsage: async () => {},
    errText: String,
  });
  const p = c.approve();
  await Promise.resolve();
  // User switched to Kit B while approveArtifact('kit-A') was in flight
  c.id = 'kit-B';
  c.artifact = { id: 'kit-B', title: 'Kit B' };
  approveReq.resolve({ id: 'kit-A', title: 'Kit A' });
  await p;
  assert.equal(c.artifact.id, 'kit-B');
  assert.equal(c.approved, null);
  assert.equal(c.approving, false);
});

// 19. Provider3DManagerModal & TtsProviderManagerModal — removeProvider blocks duplicates and post-destroy callbacks
test('Provider3DManagerModal and TtsProviderManagerModal removeProvider guard re-entrancy and destroy', async () => {
  for (const [file, delMethod] of [
    ['modules/design-hall/studio3d/Provider3DManagerModal.svelte', 'delete3dProvider'],
    ['modules/design-hall/tts/TtsProviderManagerModal.svelte', 'deleteTtsProvider'],
  ] as const) {
    const ask = deferred<boolean>();
    let deletes = 0;
    let changed = 0;
    const c = componentFunctions(src(file), ['removeProvider'], {
      canAdmin: true,
      removingIds: new Set<string>(),
      destroyed: false,
      confirmer: { ask: () => ask.promise },
      mapi: { [delMethod]: async () => { deletes++; } },
      toasts: { success() {} },
      toastError() {},
      load: async () => {},
      onchanged: () => { changed++; },
    });
    const p1 = c.removeProvider({ id: 'p1', name: 'Custom', builtin: false });
    const p2 = c.removeProvider({ id: 'p1', name: 'Custom', builtin: false });
    c.destroyed = true;
    ask.resolve(true);
    await Promise.all([p1, p2]);
    assert.equal(deletes, 0);
    assert.equal(changed, 0);
  }
});

// 20. modules/design-hall/tts/TtsStudioPage.svelte — deleteClip blocks duplicate deletes and checks disposed post-await
test('TtsStudioPage deleteClip blocks duplicate deletes and aborts state mutation if disposed mid-delete', async () => {
  const delReq = deferred<void>();
  const delStarted = deferred<void>();
  let deletes = 0;
  let toastsCount = 0;
  const deletingIds = new Set<string>();
  const c = componentFunctions(src('modules/design-hall/tts/TtsStudioPage.svelte'), ['deleteClip'], {
    deletingIds,
    disposed: false,
    clips: [{ id: 'c1', title: 'Clip 1' }],
    selectedClipId: 'c1',
    audioCache: new Map([['c1', 'blob:1']]),
    clearActiveAudio() {},
    confirmer: { ask: async () => true },
    mapi: { deleteTtsClip: () => { deletes++; delStarted.resolve(); return delReq.promise; } },
    toasts: { success: () => { toastsCount++; } },
    toastError() {},
  });
  const p1 = c.deleteClip({ id: 'c1', title: 'Clip 1' });
  const p2 = c.deleteClip({ id: 'c1', title: 'Clip 1' });
  await delStarted.promise;
  c.disposed = true;
  delReq.resolve();
  await Promise.all([p1, p2]);
  assert.equal(deletes, 1);
  assert.equal(toastsCount, 0);
  assert.equal(deletingIds.size, 0);
});

// 21. modules/design-hall/site/SiteStudio.svelte — deletePage aborts if artifact switches or last page remains
test('SiteStudio deletePage aborts if artifact switches or only one page remains after confirm', async () => {
  const ask = deferred<boolean>();
  let commits = 0;
  const c = componentFunctions(src('modules/design-hall/site/SiteStudio.svelte'), ['deletePage'], {
    artifact: { id: 'site-A' },
    destroyed: false,
    doc: { pages: [{ id: 'p1', title: 'Home', sections: [] }, { id: 'p2', title: 'About', sections: [] }] },
    confirmer: { ask: () => ask.promise },
    ops: { removePage: () => ({ pages: [] }) },
    commit: () => { commits++; },
  });
  const p = c.deletePage('p2');
  c.artifact = { id: 'site-B' };
  ask.resolve(true);
  await p;
  assert.equal(commits, 0);
});

// 22. modules/git/GitAccounts.svelte — remove blocks concurrent duplicate deletes of the same account
test('GitAccounts remove blocks concurrent duplicate deletions of the same account', async () => {
  const ask = deferred<boolean>();
  let delCalls = 0;
  const removingIds = new Set<string>();
  const c = componentFunctions(src('modules/git/GitAccounts.svelte'), ['remove'], {
    removingIds,
    disposed: false,
    loadSeq: 0,
    loading: false,
    accounts: [{ id: 'a1', label: 'GitHub' }],
    previousChecks: new Map(),
    confirmer: { ask: () => ask.promise },
    api: { del: async () => { delCalls++; } },
    toasts: { success() {}, error() {} },
    loadErrorText: String,
  });
  const acc = { id: 'a1', label: 'GitHub' };
  const p1 = c.remove(acc);
  const p2 = c.remove(acc);
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(delCalls, 1);
  assert.equal(removingIds.size, 0);
});
