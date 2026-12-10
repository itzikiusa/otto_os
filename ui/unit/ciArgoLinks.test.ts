// Argo CD for the rest of the CI/CD page (modules/ci/argocd/argoLinks.ts):
// one list read per connection for many names, the Environments tab's Live
// cell (git against the cluster), and "Open in Argo CD" by name.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as model from '../src/modules/ci/argocd/argoModel.ts';
import * as status from '../src/lib/status.ts';
import type { ArgoCdApp } from '../src/lib/api/types/argocd.ts';

const LINKS = new URL('../src/modules/ci/argocd/argoLinks.ts', import.meta.url);
const HEAD = 'abcdef0123456789abcdef0123456789abcdef01';

const app = (name: string, o: Partial<ArgoCdApp> = {}): ArgoCdApp => ({
  name,
  project: 'shop',
  sync: 'Synced',
  health: 'Healthy',
  images: ['registry.example.com/acme/shop:1.2.0-40-abc1234'],
  destination: {},
  auto_sync: false,
  revision: HEAD,
  ...o,
});

function load(apps: Record<string, ArgoCdApp[]>) {
  const reads: string[] = [];
  const opened: unknown[] = [];
  const mod = loadSource(LINKS, {
    '../../../lib/api/argocd': {
      argocdApi: {
        listConnections: async () => (reads.push('connections'), Object.keys(apps).map((id) => ({ id, name: id, environment: 'dev' }))),
        apps: async (id: string) => {
          reads.push(id);
          if (id === 'down') throw new Error('unreachable');
          return apps[id];
        },
      },
    },
    '../../../lib/status': status,
    './argoModel': model,
    './argoOpen.svelte': { argoOpen: { open: (r: unknown) => opened.push(r) } },
  });
  return { mod, reads, opened };
}

test('many names cost one list read per connection, kept 30 s; a connection that fails is skipped', async () => {
  const { mod, reads } = load({ a: [app('shop-dev'), app('shop-prod')], down: [], b: [app('shop-prod', { sync: 'OutOfSync' }), app('other')] });
  const live = await mod.argoLiveFor(['shop-dev', 'shop-prod', 'other', 'missing']);
  assert.deepEqual([...live.keys()].sort(), ['other', 'shop-dev', 'shop-prod']);
  assert.equal(live.get('shop-prod').connection.id, 'a', 'the first connection that has the name wins');
  assert.equal(live.get('shop-dev').version, '1.2.0-40-abc1234');
  await mod.argoLiveFor(['shop-dev']);
  assert.deepEqual(reads, ['connections', 'a', 'down', 'b'], 'the second call read nothing');
  assert.equal((await mod.argoLiveFor(['shop-prod'], 'b')).get('shop-prod').app.sync, 'OutOfSync', 'narrowed to one connection');
  mod.forgetArgoLinks();
  await mod.argoLiveFor(['x']);
  assert.equal(reads.length, 8, 'forgotten: read again');
});

test('the Live cell compares git with the cluster', async () => {
  const { mod } = load({});
  const live = (o: Partial<ArgoCdApp>) => ({ connection: { id: 'a', name: 'a', environment: 'dev' }, app: app('shop', o), version: model.appVersion(app('shop', o)) });
  const row = { argocd_app: 'shop', version: '1.2.0-40-abc1234', commit: { sha: HEAD } };
  const s = (r: typeof row, l?: ReturnType<typeof live>) => JSON.parse(JSON.stringify(mod.liveState(r, l)));
  assert.deepEqual(s(row, live({})), { label: 'Synced', tone: 'ok' });
  assert.deepEqual(s(row, live({ sync: 'OutOfSync' })), { label: 'Git is ahead · not synced', tone: 'warn' });
  assert.deepEqual(s(row, live({ revision: '1111111111111111111111111111111111111111' })), { label: 'Git is ahead · not synced', tone: 'warn' }, 'synced, but to an older commit');
  assert.deepEqual(s({ ...row, commit: { sha: HEAD.slice(0, 7) } }, live({})), { label: 'Synced', tone: 'ok' }, 'a short sha matches');
  assert.deepEqual(s(row, live({ revision: 'main' })), { label: 'Synced', tone: 'ok' }, 'a branch name is not compared as a commit');
  assert.deepEqual(s(row, live({ images: ['acme/shop:1.1.9'] })), { label: 'Runs 1.1.9', tone: 'warn' });
  assert.deepEqual(s(row, live({ health: 'Degraded' })), { label: 'Synced · Degraded', tone: 'bad' });
  assert.deepEqual(s(row, live({ health: 'Progressing' })), { label: 'Synced · Progressing', tone: 'info' });
  assert.equal(mod.liveState(row, undefined), null, 'no such application: empty cell');
  assert.equal(mod.liveState({ version: '1' }, live({})), null, 'no application named: empty cell');
});

test('argoEnvLive reads once and answers per row; openInArgoCd opens by name', async () => {
  const { mod, reads, opened } = load({ a: [app('shop-dev'), app('shop-prod', { app_namespace: 'team', health: 'Missing' })] });
  const cell = await mod.argoEnvLive([{ argocd_app: 'shop-dev' }, { argocd_app: 'shop-prod' }, {}]);
  assert.equal(cell({ argocd_app: 'shop-dev' }).label, 'Synced');
  assert.equal(cell({ argocd_app: 'shop-prod' }).label, 'Synced · Missing');
  assert.equal(cell({}), null);
  assert.equal(reads.length, 2);
  const none = await (load({ a: [] }).mod.argoEnvLive([{}]));
  assert.equal(none({ argocd_app: 'x' }), null, 'no names: no read, no cell');
  assert.equal(await mod.openInArgoCd('shop-prod'), true);
  assert.deepEqual(JSON.parse(JSON.stringify(opened)), [{ connection: 'a', app: 'shop-prod', ns: 'team' }]);
  assert.equal(await mod.openInArgoCd('nope'), false);
  assert.equal(opened.length, 1);
});
