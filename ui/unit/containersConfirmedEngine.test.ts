import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { readFileSync } from 'node:fs';

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);
const sourceOf = (rel: string) => readFileSync(src(rel), 'utf8');

// C-1: every destructive containers request names the engine the person confirmed.
test('volume delete / prune send the confirmed engine key', async () => {
  const calls: unknown[] = [];
  const vols = componentFunctions(src('modules/containers/VolumesTab.svelte'), ['removeVolume', 'pruneVolumes'], {
    contextKey: 'desktop-linux::/Users/x/.docker/run/docker.sock',
    contextLabel: 'Docker Desktop',
    busyName: null,
    pruning: false,
    confirming: false,
    destroyed: false,
    confirmer: { ask: async () => true },
    containersApi: {
      removeVolume: async (name: string, opts: unknown) => { calls.push(['rm', name, opts]); },
      pruneVolumes: async (opts: unknown) => { calls.push(['prune', opts]); return { deleted: [], space_reclaimed_bytes: 0 }; },
    },
    toasts: { success() {} },
    toastError() {},
    plural: String,
    formatBytes: String,
    volumeUsageState: () => 'unused',
    onrefresh() {},
  });
  await vols.removeVolume({ name: 'postgres_data', in_use: false, size_bytes: 1 });
  await vols.pruneVolumes();
  const expectedEngine = 'desktop-linux::/Users/x/.docker/run/docker.sock';
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [['rm', 'postgres_data', { expectedEngine }], ['prune', { expectedEngine }]]);
});

test('the API client puts expected_engine on image delete, volume delete/prune and system prune', () => {
  const api = sourceOf('lib/api/containers.ts');
  for (const fn of ['removeImage', 'removeVolume', 'pruneVolumes', 'systemPrune']) {
    const body = api.slice(api.indexOf(`  ${fn}:`), api.indexOf('\n  ', api.indexOf(`  ${fn}:`) + 4 + fn.length) + 200);
    assert.match(body, /expected_engine: opts\.expectedEngine/, fn);
  }
  assert.match(sourceOf('modules/containers/containersStore.svelte.ts'), /systemPrune\(\{ include_volumes: false, all_unused_images: false \}, \{ expectedEngine: engineKey \}\)/);
});

test('image delete sends the confirmed engine key', async () => {
  const calls: unknown[] = [];
  const imgs = componentFunctions(src('modules/containers/ImagesTab.svelte'), ['removeImage'], {
    contextKey: 'colima::/Users/x/.colima/default/docker.sock',
    contextLabel: 'Colima',
    busyId: null,
    pruning: false,
    confirming: false,
    destroyed: false,
    imageDisplayName: () => ({ repo: 'app', tag: 'latest' }),
    imageUsageState: () => 'unused',
    formatBytes: String,
    confirmer: { ask: async () => true },
    containersApi: { removeImage: async (id: string, opts: unknown) => { calls.push([id, opts]); } },
    toasts: { success() {} },
    toastError() {},
    onrefresh() {},
  });
  await imgs.removeImage({ id: 'img-1', short_id: 'img1', size_bytes: 100, in_use: false });
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ['img-1', { force: false, expectedEngine: 'colima::/Users/x/.colima/default/docker.sock' }],
  ]);
});
