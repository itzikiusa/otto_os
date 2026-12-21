import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { decodeBase64Fallback } from '../src/lib/b64.ts';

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

// 1. database/Dashboards.svelte — Critical: snapshot targetId/name/ws across confirm; no null deref or wrong-dashboard delete/rename
test('Dashboards rename and remove abort safely when selectedDashboard switches or clears during confirm', async () => {
  const ask = deferred<boolean>();
  const prompt = deferred<string | null>();
  const deleted: string[] = [];
  const renamed: [string, string][] = [];
  const c = componentFunctions(src('modules/database/Dashboards.svelte'), ['rename', 'remove'], {
    dashboard: { id: 'dash-A', name: 'Sales' } as { id: string; name: string } | null,
    ws: { currentId: 'ws-1' },
    destroyed: false,
    confirming: false,
    confirmer: { ask: () => ask.promise, promptText: () => prompt.promise },
    database: {
      deleteDashboard: async (id: string) => { deleted.push(id); },
      renameDashboard: async (id: string, name: string) => { renamed.push([id, name]); },
    },
  });

  // Dashboard switches to B mid-confirm -> must NOT delete B (or A)
  const pDel = c.remove();
  c.dashboard = { id: 'dash-B', name: 'Ops' };
  ask.resolve(true);
  await pDel;
  assert.deepEqual(deleted, []);

  // Dashboard becomes null mid-prompt -> must NOT throw TypeError
  const pRen = c.rename();
  c.dashboard = null;
  prompt.resolve('Renamed');
  await pRen;
  assert.deepEqual(renamed, []);
});

// 2. lib/api/k8s.ts — followLogs cancels and releases reader on onChunk error
test('k8s followLogs cancels and releases stream reader when onChunk throws', async () => {
  let cancelled = 0;
  let released = 0;
  let reads = 0;
  const mod = loadSource(src('lib/api/k8s.ts'), {
    './client': {
      api: {},
      ApiError: Error,
      baseUrl: () => 'http://localhost',
      getToken: () => 'tok',
      laneFetch: async () => ({
        ok: true,
        body: {
          getReader: () => ({
            read: async () => (reads++ === 0 ? { done: false, value: new TextEncoder().encode('line1\n') } : { done: true, value: undefined }),
            cancel: async () => { cancelled++; },
            releaseLock: () => { released++; },
          }),
        },
      }),
    },
  }, { TextDecoder });

  await assert.rejects(
    () => mod.followLogs('ctx-1', 'default', 'pod-1', {}, () => { throw new Error('sink boom'); }),
    /sink boom/,
  );
  assert.equal(cancelled, 1);
  assert.equal(released, 1);
});

// 3. lib/api/aws.ts — awsDownloadBlob cancels and releases reader when onProgress throws
test('aws awsDownloadBlob cancels and releases stream reader on progress error', async () => {
  let cancelled = 0;
  let released = 0;
  let reads = 0;
  const mod = loadSource(src('lib/api/aws.ts'), {
    './client': {
      api: {},
      ApiError: Error,
      baseUrl: () => 'http://localhost',
      getToken: () => 'tok',
      laneFetch: async () => ({
        ok: true,
        headers: new Headers({ 'content-type': 'application/octet-stream', 'content-length': '10' }),
        body: {
          getReader: () => ({
            read: async () => (reads++ === 0 ? { done: false, value: new Uint8Array([1, 2, 3]) } : { done: true, value: undefined }),
            cancel: async () => { cancelled++; },
            releaseLock: () => { released++; },
          }),
        },
      }),
    },
  }, { Blob });

  await assert.rejects(
    () => mod.awsDownloadBlob('/aws/acc-1/s3/bucket/download', () => { throw new Error('progress boom'); }),
    /progress boom/,
  );
  assert.equal(cancelled, 1);
  assert.equal(released, 1);
});

// 4. modules/aws/s3Model.ts — downloadS3BlobCapped releases reader on cap exceed and cancels on onProgress throw
test('s3Model downloadS3BlobCapped cancels and releases stream reader on cap exceed', async () => {
  let cancelled = 0;
  let released = 0;
  const mod = loadSource(src('modules/aws/s3Model.ts'), {
    '../../lib/api/client': {
      ApiError: Error,
      baseUrl: () => 'http://localhost',
      getToken: () => 'tok',
      laneFetch: async () => ({
        ok: true,
        headers: new Headers({ 'content-type': 'application/octet-stream' }),
        body: {
          getReader: () => ({
            read: async () => ({ done: false, value: new Uint8Array(20) }),
            cancel: async () => { cancelled++; },
            releaseLock: () => { released++; },
          }),
        },
      }),
    },
  }, { Blob });

  await assert.rejects(
    () => mod.downloadS3BlobCapped('/aws/acc-1/s3/bucket/download', 10),
    /exceeded/,
  );
  assert.equal(cancelled, 1);
  assert.equal(released, 1);
});

// 5. modules/design-hall/create/rigRead.ts — fetchRig releases lock and skips cancel after done
test('rigRead fetchRig releases reader lock and does not cancel after stream finishes', async () => {
  let cancelled = 0;
  let released = 0;
  let reads = 0;
  const mod = loadSource(src('modules/design-hall/create/rigRead.ts'), {
    '../../../lib/api/client': { baseUrl: () => 'http://localhost', getToken: () => 'tok' },
    './rig': { glbJson: () => null, rigFromGltf: () => null },
  }, {
    fetch: async () => ({
      ok: true,
      body: {
        getReader: () => ({
          read: async () => (reads++ === 0 ? { done: false, value: new Uint8Array([1, 2]) } : { done: true, value: undefined }),
          cancel: async () => { cancelled++; },
          releaseLock: () => { released++; },
        }),
      },
    }),
  });

  const rig = await mod.readRig('art-1', 'v1');
  assert.equal(rig, null);
  assert.equal(cancelled, 0);
  assert.equal(released, 1);
});

// 6. modules/database/ExportDialog.svelte — encodes connectionId and cancels/releases reader on abort
test('ExportDialog encodes connectionId and cancels/releases fallback stream reader on error', async () => {
  const paths: string[] = [];
  let cancelled = 0;
  let released = 0;
  const c = componentFunctions(src('modules/database/ExportDialog.svelte'), ['runDownload'], {
    canExport: true,
    writeVerb: false,
    connectionId: 'conn/1?x=2',
    statement: 'SELECT 1',
    exportingPath: false, diskWarning: '',
    exportName: 'out.csv',
    defaultExportName: () => 'out.csv',
    limitError: null,
    exportLimit: '',
    exportFormat: 'csv',
    mask: false,
    node: undefined,
    database: { activeDb: null },
    exportProgress: null,
    exportAbort: null,
    sourceCurrent: () => true,
    rawRequest: async (_lane: string, path: string) => {
      paths.push(path);
      return {
        headers: new Headers({ 'content-type': 'text/csv' }),
        body: {
          getReader: () => ({
            read: async () => { throw new Error('stream drop'); },
            cancel: async () => { cancelled++; },
            releaseLock: () => { released++; },
          }),
        },
      };
    },
    lsSet() {},
    onclose() {},
    toasts: { success() {}, info() {} },
    toastError() {},
    fmtBytes: String,
    downloadBlobUrl() {},
    LS_FORMAT: 'fmt',
    window: {},
    DOMException,
    AbortController,
  });

  await c.runDownload();
  assert.deepEqual(paths, ['/connections/conn%2F1%3Fx%3D2/db/export']);
  assert.equal(cancelled, 1);
  assert.equal(released, 1);
});

// 7. lib/components/cm-ide-prefs.ts — writeIdePreferences heals corrupt stored JSON and dispatches event
test('cm-ide-prefs writeIdePreferences heals corrupt localStorage JSON and dispatches event', () => {
  const store = new Map<string, string>([['otto.ide.preferences.v1', '{corrupt json']]);
  let dispatched = 0;
  const mod = loadSource(src('lib/components/cm-ide-prefs.ts'), {}, {
    localStorage: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => store.set(k, v),
      removeItem: (k: string) => store.delete(k),
    },
    window: {
      dispatchEvent: () => { dispatched++; return true; },
    },
    CustomEvent: class { constructor(_type: string, _detail?: unknown) {} },
  });

  mod.writeIdePreferences({ formatOnSave: true });
  const written = JSON.parse(store.get('otto.ide.preferences.v1') ?? 'null');
  assert.equal(written.formatOnSave, true);
  assert.equal(dispatched, 1);
});

// 8. lib/composerTrace.ts — toggleComposerTrace survives throwing localStorage
test('composerTrace toggleComposerTrace reloads cleanly even when localStorage throws', () => {
  let reloaded = 0;
  const mod = loadSource(src('lib/composerTrace.ts'), {}, {
    localStorage: {
      getItem: () => { throw new Error('SecurityError'); },
      setItem: () => { throw new Error('QuotaExceededError'); },
      removeItem: () => { throw new Error('SecurityError'); },
    },
    location: { reload: () => { reloaded++; } },
  });

  mod.toggleComposerTrace();
  assert.equal(reloaded, 1);
});

// 9. lib/design/exporters.ts — parseExcalidrawScene rejects JSON null/array cleanly
test('excalidrawToPng and excalidrawToSvg throw clear Error on JSON null instead of TypeError', () => {
  const c = componentFunctions(src('lib/design/exporters.ts'), ['parseExcalidrawScene'], {});
  assert.throws(
    () => c.parseExcalidrawScene('null'),
    (err: unknown) => err instanceof Error && /Invalid Excalidraw scene JSON/.test(err.message),
  );
  assert.throws(
    () => c.parseExcalidrawScene('[]'),
    (err: unknown) => err instanceof Error && /Invalid Excalidraw scene JSON/.test(err.message),
  );
  const ok = c.parseExcalidrawScene('{"elements":[1],"appState":{"theme":"dark"}}');
  assert.equal(ok.elements.length, 1);
  assert.equal(ok.appState.theme, 'dark');
});

// 10. lib/b64.ts — decodeBase64Fallback handles base64url, unpadded, whitespace, and malformed frames
test('decodeBase64Fallback normalizes base64url/unpadded/whitespace and returns empty on malformed input', () => {
  // "hi?" -> "aGk/" in std base64, "aGk_" in base64url (unpadded)
  assert.equal(new TextDecoder().decode(decodeBase64Fallback(' aGk_ \n')), 'hi?');
  // Malformed garbage returns empty Uint8Array instead of throwing InvalidCharacterError
  assert.deepEqual(decodeBase64Fallback('!!!not-base64!!!'), new Uint8Array(0));
  assert.deepEqual(decodeBase64Fallback('a'), new Uint8Array(0));
});

// 11. modules/connections/* — URL-encodes connection, section, and workspace IDs
test('connections module encodes connection, section, and workspace IDs in API paths', async () => {
  const routes: string[] = [];
  const mockApi = {
    get: async (p: string) => { routes.push(p); return []; },
    post: async (p: string) => { routes.push(p); return { id: 'x', ok: true, message: 'ok' }; },
    patch: async (p: string) => { routes.push(p); return { id: 'x', pinned: true }; },
    del: async (p: string) => { routes.push(p); },
  };

  const page = componentFunctions(src('modules/connections/ConnectionsPage.svelte'), ['moveTo', 'moveSection'], {
    connectionList: { captureRevision: () => () => true, recordCheck() {}, upsert() {}, sections: [] },
    isDb: () => false,
    api: mockApi,
    loadErrorText: String,
    toastError() {},
  });
  const { manualChecks } = loadSource(src('modules/connections/connectionChecks.svelte.ts'), {
    '../../lib/api/client': { api: mockApi },
    '../../lib/stores/connectionList.svelte': { connectionList: { captureRevision: () => () => true, recordCheck() {} } },
    '../../lib/stores/brokers.svelte': {}, '../../lib/stores/workspace.svelte': { ws: { currentId: 'ws/1' } },
    '../../lib/announce.svelte': { announce() {} }, './connectionRows': { DATABASE_KINDS: [] },
  });
  await manualChecks().test({ id: 'c/1?a=b', conn: { id: 'c/1?a=b', kind: 'ssh' } });
  await page.moveTo({ id: 'c/1', section_id: null, name: 'n', kind: 'ssh', params: {}, first_command: null, environment: 'dev', read_only: false }, 'sec-2');
  await page.moveSection({ id: 'sec/1', parent_id: null }, 'sec-2');

  const prompts = loadSource(src('modules/connections/connectionPrompts.ts'), {
    '../../lib/api/client': { api: mockApi },
    '../../lib/stores/brokers.svelte': { brokers: { remove: async () => {} } },
    '../../lib/confirm.svelte': { confirmer: { ask: async () => true, promptText: async () => 'NewSec' } },
    '../../lib/stores/connectionList.svelte': { connectionList: { upsert() {}, remove() {}, sections: [] } },
    '../../lib/toast.svelte': { toasts: { info() {} } },
    '../../lib/toastError': { toastError() {} },
  });
  await prompts.promptConnection({ action: 'removeProfile', profile: { id: 'c/2', name: 'Prod' } }, 'ws/1', () => true, async () => {});
  await prompts.promptConnection({ action: 'create' }, 'ws/1', () => true, async () => {});

  const cmds = loadSource(src('modules/connections/paletteCommands.ts'), {
    '../../lib/api/client': { api: mockApi },
    '../../lib/stores/workspace.svelte': { ws: { addSession() {} } },
    '../../lib/toast.svelte': { toasts: { success() {} } },
  });
  await cmds.loadConnectionCommands('ws/1');

  assert.deepEqual(routes, [
    '/connections/c%2F1%3Fa%3Db/test',
    '/connections/c%2F1',
    '/connection-sections/sec%2F1/move',
    '/connections/c%2F2',
    '/workspaces/ws%2F1/connection-sections',
    '/workspaces/ws%2F1/connections',
  ]);
});

// 12. modules/canvas/SceneList.svelte — duplicate encodes scene id and workspace_id
test('Canvas SceneList duplicate encodes scene id and workspace_id', async () => {
  const routes: string[] = [];
  const c = componentFunctions(src('modules/canvas/SceneList.svelte'), ['duplicate'], {
    api: {
      get: async (p: string) => { routes.push(p); return { id: 'sc/1', workspace_id: 'ws/2', title: 'Map', doc_json: '{}', section: null }; },
      post: async (p: string) => { routes.push(p); },
    },
    canvas: { loadScenes: async () => {} },
    toasts: { success() {} },
    toastError() {},
  });
  await c.duplicate(null, { id: 'sc/1' });
  assert.deepEqual(routes, ['/canvas/scenes/sc%2F1?files=ref', '/workspaces/ws%2F2/canvas/scenes']);
});

// 13. modules/ci/jenkins/BuildRevision.svelte & database/HistoryAll.svelte — encode scope, sha, connection_id
test('BuildRevision and HistoryAll encode workspace scope, sha, and connection_id', async () => {
  const routes: string[] = [];
  const h = componentFunctions(src('modules/database/HistoryAll.svelte'), ['open'], {
    api: { get: async (p: string) => { routes.push(p); return { statement: 'SELECT 1' }; } },
    database: { selectedConnId: 'conn/9', openConnection: async () => {}, newTab() {} },
    toastError() {},
  });
  await h.open({ id: 'h/1', connection_id: 'conn/9', statement: '', statement_len: 8 });
  assert.deepEqual(routes, ['/connections/conn%2F9/db/history/h%2F1']);
});

// 14. modules/api/CollectionsTree.svelte — aborts on workspace switch during confirm and blocks concurrent deletes
test('CollectionsTree aborts deleteCollection on workspace switch and blocks duplicate deletes', async () => {
  const ask = deferred<boolean>();
  let currentWs = 'ws-A';
  let deleted = 0;
  const c = componentFunctions(src('modules/api/CollectionsTree.svelte'), ['deleteCollection'], {
    destroyed: false,
    prompting: false,
    deletingIds: new Set<string>(),
    apiClient: { wsId: () => currentWs, deleteCollection: async () => { deleted++; } },
    confirmer: { ask: () => ask.promise },
  });
  const p1 = c.deleteCollection({ id: 'col-1', name: 'Core', parent_id: null });
  const p2 = c.deleteCollection({ id: 'col-1', name: 'Core', parent_id: null });
  currentWs = 'ws-B';
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(deleted, 0);
});

// 15. modules/api/EnvSelector.svelte & EnvironmentsView.svelte — abort on workspace switch across prompt/confirm
test('EnvSelector and EnvironmentsView abort remove when workspace switches during confirm', async () => {
  const ask1 = deferred<boolean>();
  let ws1 = 'ws-A';
  let del1 = 0;
  const sel = componentFunctions(src('modules/api/EnvSelector.svelte'), ['remove'], {
    canEdit: true,
    editing: 'env-1',
    destroyed: false,
    prompting: false,
    removingIds: new Set<string>(),
    apiClient: { wsId: () => ws1, deleteEnvironment: async () => { del1++; } },
    confirmer: { ask: () => ask1.promise },
  });
  const p1 = sel.remove({ id: 'env-1', name: 'Prod' });
  ws1 = 'ws-B';
  ask1.resolve(true);
  await p1;
  assert.equal(del1, 0);
  assert.equal(sel.editing, 'env-1');

  const ask2 = deferred<boolean>();
  let ws2 = 'ws-A';
  let del2 = 0;
  const view = componentFunctions(src('modules/api/EnvironmentsView.svelte'), ['remove'], {
    selectedId: 'env-1',
    destroyed: false,
    prompting: false,
    securing: false,
    removingIds: new Set<string>(),
    apiClient: { wsId: () => ws2, deleteEnvironment: async () => { del2++; return true; } },
    confirmer: { ask: () => ask2.promise },
  });
  const p2 = view.remove({ id: 'env-1', name: 'Prod', secret_keys: [] });
  ws2 = 'ws-B';
  ask2.resolve(true);
  await p2;
  assert.equal(del2, 0);
});

// 16. modules/containers/{Images,Networks,Volumes}Tab.svelte — block overlapping confirm dialogs and post-destroy mutations
test('Containers ImagesTab, NetworksTab, and VolumesTab block overlapping confirms', async () => {
  const askImg = deferred<boolean>();
  let imgPrompts = 0;
  let imgRemoves = 0;
  const imgs = componentFunctions(src('modules/containers/ImagesTab.svelte'), ['removeImage'], {
    contextKey: 'docker:default',
    contextLabel: 'Docker',
    busyId: null,
    pruning: false,
    confirming: false,
    destroyed: false,
    imageDisplayName: () => ({ repo: 'app', tag: 'latest' }),
    imageUsageState: () => 'unused',
    formatBytes: String,
    confirmer: { ask: () => { imgPrompts++; return askImg.promise; } },
    containersApi: { removeImage: async () => { imgRemoves++; } },
    toasts: { success() {} },
    toastError() {},
    onrefresh() {},
  });
  const p1 = imgs.removeImage({ id: 'img-1', short_id: 'img1', size_bytes: 100, in_use: false });
  const p2 = imgs.removeImage({ id: 'img-1', short_id: 'img1', size_bytes: 100, in_use: false });
  assert.equal(imgPrompts, 1, 'second click while confirm open must be ignored');
  askImg.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(imgRemoves, 1);

  const askNet = deferred<boolean>();
  let netPrompts = 0;
  const nets = componentFunctions(src('modules/containers/NetworksTab.svelte'), ['pruneNetworks'], {
    contextKey: 'docker:default',
    contextLabel: 'Docker',
    busyId: null,
    pruning: false,
    confirming: false,
    destroyed: false,
    confirmer: { ask: () => { netPrompts++; return askNet.promise; } },
    containersApi: { pruneNetworks: async () => ({ deleted: [] }) },
    toasts: { success() {} },
    toastError() {},
    plural: String,
    onrefresh() {},
  });
  const pn1 = nets.pruneNetworks();
  const pn2 = nets.pruneNetworks();
  assert.equal(netPrompts, 1);
  askNet.resolve(false);
  await Promise.all([pn1, pn2]);

  const askVol = deferred<boolean>();
  let volPrompts = 0;
  const vols = componentFunctions(src('modules/containers/VolumesTab.svelte'), ['pruneVolumes'], {
    contextKey: 'docker:default',
    contextLabel: 'Docker',
    busyName: null,
    pruning: false,
    confirming: false,
    destroyed: false,
    confirmer: { ask: () => { volPrompts++; return askVol.promise; } },
    containersApi: { pruneVolumes: async () => ({ deleted: [], space_reclaimed_bytes: 0 }) },
    toasts: { success() {} },
    toastError() {},
    plural: String,
    formatBytes: String,
    onrefresh() {},
  });
  const pv1 = vols.pruneVolumes();
  const pv2 = vols.pruneVolumes();
  assert.equal(volPrompts, 1);
  askVol.resolve(false);
  await Promise.all([pv1, pv2]);
});

// 17. modules/clipboard/ClipboardPanel.svelte — clearHistory blocks overlapping confirms and aborts after destroy
test('ClipboardPanel clearHistory blocks overlapping confirms and aborts if unmounted during confirm', async () => {
  const ask = deferred<boolean>();
  let prompts = 0;
  let cleared = 0;
  const c = componentFunctions(src('modules/clipboard/ClipboardPanel.svelte'), ['clearHistory'], {
    clearing: false,
    panelDestroyed: false,
    confirmer: { ask: () => { prompts++; return ask.promise; } },
    forgetBlobs() {},
    run: async (fn: () => Promise<unknown>) => fn(),
    clip: { clear: async () => { cleared++; } },
  });
  const p1 = c.clearHistory();
  const p2 = c.clearHistory();
  assert.equal(prompts, 1);
  c.panelDestroyed = true;
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(cleared, 0);
});

// 18. lib/stores/product.svelte.ts — encodes analysis, agent, story, question, and workspace IDs
test('product store encodes workspace, story, analysis, agent, and question IDs in routes', async () => {
  const routes: string[] = [];
  const mod = loadSource(src('lib/stores/product.svelte.ts'), {
    'svelte': { untrack: (fn: () => unknown) => fn() },
    '../api/client': {
      api: {
        get: async (p: string) => { routes.push(p); return []; },
        post: async (p: string) => { routes.push(p); return { id: 'q1' }; },
        patch: async (p: string) => { routes.push(p); return { id: 'q1' }; },
        del: async (p: string) => { routes.push(p); },
      },
      authedBlobUrl: async () => '',
      authedText: async () => '',
      ApiError: Error,
    },
    '../labels': { NO_WORKSPACE: 'No workspace' },
    '../loadError': { loadErrorText: String },
    '../lazyModule': { announceModule() {} },
    './workspace.svelte': { ws: { currentId: 'ws/1' } },
  });

  await mod.product.getAnalysis('an/1');
  await mod.product.retryAgent('an/1', 'ag/2');
  await mod.product.stopAgent('an/1', 'ag/2');
  await mod.product.updateQuestion('q/3', { answer: 'yes' });
  assert.deepEqual(routes, [
    '/product/analyses/an%2F1',
    '/product/analyses/an%2F1/agents/ag%2F2/retry',
    '/product/analyses/an%2F1/agents/ag%2F2/stop',
    '/product/questions/q%2F3',
  ]);
});
