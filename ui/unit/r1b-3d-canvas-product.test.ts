import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

const { disposeClonedInstance, disposeTree } = loadSource(
  new URL('../src/lib/design/scene3d/build.ts', import.meta.url),
  {
    './presets': { resolveMaterial: () => ({}), plainColors: {} },
    './tokens': { resolveColor: (_ref: string | undefined, _kit: unknown, fallback: string) => fallback },
  },
);

const { GltfTemplateCache } = loadSource(
  new URL('../src/lib/design/scene3d/gltfCache.ts', import.meta.url),
  {
    './build': { disposeTree },
  },
);

function loadCanvasFiles(authedTextImpl: (path: string) => Promise<string>) {
  const fileCacheMod = loadSource(
    new URL('../src/modules/canvas/canvasFileCache.ts', import.meta.url),
    {},
  );
  const refsMod = loadSource(
    new URL('../src/modules/canvas/canvasFileRefs.ts', import.meta.url),
    {},
  );
  return loadSource(
    new URL('../src/modules/canvas/canvasFiles.ts', import.meta.url),
    {
      '../../lib/api/client': { authedText: authedTextImpl },
      './canvasFileCache': fileCacheMod,
      './canvasFileRefs': refsMod,
    },
  );
}

function fakeMesh(opts: { geoSize?: number; matProps?: Record<string, unknown>; withSkeleton?: boolean } = {}) {
  let geoDisposed = 0;
  let matDisposed = 0;
  let skelDisposed = 0;
  const texturesDisposed: string[] = [];
  const tex = (name: string) => ({
    isTexture: true,
    image: { width: 64, height: 64 },
    dispose() {
      texturesDisposed.push(name);
    },
  });
  const material: Record<string, unknown> = {
    map: tex('map'),
    aoMap: tex('aoMap'),
    clearcoatMap: tex('clearcoatMap'),
    ...(opts.matProps ?? {}),
    dispose() {
      matDisposed += 1;
    },
  };
  const geometry = {
    attributes: { position: { array: new Float32Array(opts.geoSize ?? 30) } },
    dispose() {
      geoDisposed += 1;
    },
  };
  const skeleton = opts.withSkeleton
    ? {
        dispose() {
          skelDisposed += 1;
        },
      }
    : undefined;
  const node = {
    isMesh: true,
    isSkinnedMesh: !!opts.withSkeleton,
    geometry,
    material,
    skeleton,
    children: [] as unknown[],
    traverse(fn: (o: unknown) => void) {
      fn(this);
      for (const c of this.children) {
        (c as { traverse: (f: (o: unknown) => void) => void }).traverse(fn);
      }
    },
  };
  return {
    node,
    counts: () => ({ geoDisposed, matDisposed, skelDisposed, texturesDisposed }),
  };
}

test('disposeClonedInstance preserves shared template resources while disposing clone skeleton', () => {
  const shared = fakeMesh({ withSkeleton: false });
  let cloneSkelDisposed = 0;
  const cloneHolder = {
    children: [
      {
        ...shared.node,
        isSkinnedMesh: true,
        skeleton: {
          dispose() {
            cloneSkelDisposed += 1;
          },
        },
        traverse(fn: (o: unknown) => void) {
          fn(this);
        },
      },
    ],
    traverse(fn: (o: unknown) => void) {
      fn(this);
      for (const c of this.children) c.traverse(fn);
    },
  };
  disposeClonedInstance(cloneHolder as never);
  assert.equal(cloneSkelDisposed, 1);
  assert.equal(shared.counts().geoDisposed, 0);
  assert.equal(shared.counts().matDisposed, 0);
  assert.deepEqual(shared.counts().texturesDisposed, []);
});

test('disposeTree disposes all material texture slots, skeletons, and light shadows', () => {
  const m = fakeMesh({ withSkeleton: true });
  let shadowDisposed = 0;
  let lightDisposed = 0;
  const light = {
    isLight: true,
    shadow: {
      dispose() {
        shadowDisposed += 1;
      },
    },
    dispose() {
      lightDisposed += 1;
    },
    traverse(fn: (o: unknown) => void) {
      fn(this);
    },
  };
  const root = {
    children: [m.node, light],
    traverse(fn: (o: unknown) => void) {
      fn(this);
      for (const c of this.children) c.traverse(fn);
    },
  };
  disposeTree(root as never);
  assert.equal(m.counts().geoDisposed, 1);
  assert.equal(m.counts().matDisposed, 1);
  assert.equal(m.counts().skelDisposed, 1);
  assert.deepEqual(m.counts().texturesDisposed, ['map', 'aoMap', 'clearcoatMap']);
  assert.equal(shadowDisposed, 1);
  assert.equal(lightDisposed, 1);
});

test('GltfTemplateCache keeps shared template alive until last instance releases and warm budget evicts', async () => {
  const releasedRefs: string[] = [];
  const disposedTemplates: string[] = [];
  const makeTemplate = (name: string, bytes: number) => ({
    name,
    traverse(fn: (o: unknown) => void) {
      fn({
        geometry: { attributes: { position: { array: new Uint8Array(bytes) } } },
        material: null,
      });
    },
  });

  const cache = new GltfTemplateCache({
    maxWarmCount: 1,
    maxWarmBytes: 4096,
    onReleaseRef: (ref: string) => releasedRefs.push(ref),
    disposeFn: (root: unknown) => disposedTemplates.push((root as { name: string }).name),
  });

  await cache.acquire('obj1', 'refA', async () => makeTemplate('A', 2048) as never);
  await cache.acquire('obj2', 'refA', async () => makeTemplate('A', 2048) as never);
  cache.release('obj1');
  assert.deepEqual(disposedTemplates, [], 'surviving instance keeps template alive');
  assert.deepEqual(releasedRefs, []);

  cache.release('obj2');
  assert.deepEqual(disposedTemplates, [], 'fits inside warm cache');

  // Exceed warm count/bytes with refB -> evicts refA
  await cache.acquire('obj3', 'refB', async () => makeTemplate('B', 3000) as never);
  cache.release('obj3');
  assert.deepEqual(disposedTemplates, ['A']);
  assert.deepEqual(releasedRefs, ['refA']);
});

test('TtsAudioCache enforces byte budget while protecting pinned active clip', () => {
  const revoked: string[] = [];
  let seq = 0;
  const { TtsAudioCache } = loadSource(
    new URL('../src/modules/design-hall/tts/ttsStudioHelpers.ts', import.meta.url),
    {
      '../../../lib/api/media': {},
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      './ttsPresets': { matchPresetByCharacter: () => null, parseDialogueScript: () => [] },
    },
    {
      URL: {
        createObjectURL: () => `blob:${++seq}`,
        revokeObjectURL: (u: string) => revoked.push(u),
      },
    },
  );
  const cache = new TtsAudioCache(1000);
  cache.put('c1', { size: 600 } as Blob, 'c1'); // pinned
  cache.put('c2', { size: 500 } as Blob, 'c1'); // over 1000? c1 is pinned, c2 is newest -> both stay until unpinned or c3 arrives
  cache.put('c3', { size: 400 } as Blob, 'c1'); // evicts c2 (oldest unpinned), keeps pinned c1
  assert.ok(cache.get('c1'), 'pinned active clip retained');
  assert.equal(cache.get('c2'), undefined, 'unpinned older clip evicted under byte cap');
  assert.ok(revoked.includes('blob:2'));
});

test('executeBatchSynthesis stops cleanly after current line and returns remaining lines', async () => {
  let stopFlag = false;
  let synthCalls = 0;
  const { executeBatchSynthesis } = loadSource(
    new URL('../src/modules/design-hall/tts/ttsStudioHelpers.ts', import.meta.url),
    {
      '../../../lib/api/media': {
        synthesizeTts: async (req: { text: string }) => {
          synthCalls += 1;
          if (synthCalls === 1) stopFlag = true;
          return { id: `clip-${synthCalls}`, title: req.text };
        },
      },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      './ttsPresets': { matchPresetByCharacter: () => null, parseDialogueScript: () => [] },
    },
  );
  const lines = [
    { character: 'Hero', text: 'Line 1', suggestedTitle: 'L1' },
    { character: 'Hero', text: 'Line 2', suggestedTitle: 'L2' },
    { character: 'Hero', text: 'Line 3', suggestedTitle: 'L3' },
  ];
  const providers = new Map([['p1', { id: 'p1', name: 'P1', enabled: true, ready: true }]]);
  const res = await executeBatchSynthesis({
    workspaceId: 'ws1',
    lines,
    presets: [],
    providerId: 'p1',
    voiceId: 'v1',
    speed: 1,
    format: 'wav',
    characterName: '',
    providerById: providers,
    isCurrentWorkspace: () => true,
    shouldStop: () => stopFlag,
    onClip: () => {},
    onProgress: () => {},
  });
  assert.equal(res.okCount, 1);
  assert.equal(res.stopped, true);
  assert.equal(res.remaining.length, 2);
  assert.equal(res.remaining[0].text, 'Line 2');
});

test('resolveFiles processes waves incrementally and reports failed IDs', async () => {
  const batches: number[] = [];
  let reportedFailed: string[] = [];
  const shaOk1 = 'a'.repeat(64);
  const shaOk2 = 'b'.repeat(64);
  const shaFail = 'c'.repeat(64);
  const dSlow = deferred<string>();
  const { resolveFiles } = loadCanvasFiles(async (path: string) => {
    if (path.endsWith(shaOk1)) return 'data:image/png;base64,QQ==';
    if (path.endsWith(shaOk2)) return dSlow.promise;
    throw new Error('404 not found');
  });

  const files = {
    refOk1: { id: 'refOk1', dataURL: `otto-canvas-file:${shaOk1}` },
    refOk2: { id: 'refOk2', dataURL: `otto-canvas-file:${shaOk2}` },
    missing: { id: 'missing', dataURL: `otto-canvas-file:${shaFail}` },
  };
  const known = new Map<string, string>();
  const pending = resolveFiles(files as never, known, {}, new Set(), {
    concurrency: 2,
    onBatch: (b: unknown[]) => batches.push(b.length),
    onFailed: (ids: string[]) => {
      reportedFailed = ids;
    },
  });
  dSlow.resolve('data:image/png;base64,Qg==');
  const out = await pending;
  assert.equal(out.length, 2);
  assert.ok(batches.length >= 1);
  assert.equal(batches.reduce((a, b) => a + b, 0), 2);
  assert.deepEqual(Array.from(reportedFailed), ['missing']);
});

test('acquireStoryAttachments shares one cache across consumers and disposes on final release', async () => {
  let fetches = 0;
  const revoked: string[] = [];
  const { acquireStoryAttachments } = loadSource(
    new URL('../src/modules/product/attachmentUrls.svelte.ts', import.meta.url),
    {
      '../../lib/api/client': {
        authedBlobUrl: async (path: string) => `blob:${path}:${++fetches}`,
      },
      '../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
    },
    { URL: { revokeObjectURL: (u: string) => revoked.push(u) } },
  );
  const overview = acquireStoryAttachments('story-1');
  const panel = acquireStoryAttachments('story-1');
  assert.equal(overview.cache, panel.cache);
  const u1 = await overview.cache.load('att-1');
  const u2 = await panel.cache.load('att-1');
  assert.equal(u1, u2);
  assert.equal(fetches, 1);

  overview.release();
  assert.deepEqual(revoked, [], 'still held by panel');
  panel.release();
  assert.deepEqual(revoked, [u1]);
});
