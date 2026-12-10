// Argo CD actions of the CI/CD page (modules/ci/argocd/argoActions.ts, DESIGN
// §8 "Actions"): what each confirmation says and when it asks for the
// application's name, the action list of the ⋯ menu / phone sheet, and that
// nothing is sent unless the person confirmed.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as model from '../src/modules/ci/argocd/argoModel.ts';
import type { ArgoCdAppDetail, ArgoCdConnection, ArgoCdRollout } from '../src/lib/api/types/argocd.ts';

const ACTIONS = new URL('../src/modules/ci/argocd/argoActions.ts', import.meta.url);

function load(answer = true) {
  const asked: Record<string, unknown>[] = [];
  const sent: [string, ...unknown[]][] = [];
  const ok = { message: 'done' };
  const rec = (name: string) => async (...args: unknown[]) => (sent.push([name, ...args]), ok);
  const mod = loadSource(ACTIONS, {
    '../../../lib/confirmProd': {
      confirmProd: async (o: Record<string, unknown>) => (asked.push(o), answer),
      isProdEnv: (e: string) => e === 'prod',
    },
    '../../../lib/status': { sentenceCase: (s: string) => s[0].toUpperCase() + s.slice(1).replace(/-/g, ' ') },
    '../../../lib/toast.svelte': { toasts: { success() {} } },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/api/argocd': {
      argocdApi: { refresh: rec('refresh'), stop: rec('stop'), rollback: rec('rollback'), resourceAction: rec('resourceAction') },
    },
    './argoModel': model,
  });
  return { mod, asked, sent };
}

const conn = (environment: 'dev' | 'staging' | 'prod'): ArgoCdConnection => ({
  id: 'c1',
  name: 'argo-main',
  url: 'https://argocd.example.com/',
  has_token: true,
  environment,
  allow_private: false,
  created_at: '',
  updated_at: '',
});
const ref = { connection: 'c1', app: 'shop-prod' };
const detail = (o: Partial<ArgoCdAppDetail> = {}): ArgoCdAppDetail => ({
  name: 'shop-prod',
  project: 'shop',
  sync: 'Synced',
  health: 'Healthy',
  images: [],
  destination: {},
  auto_sync: false,
  history: [{ id: 2, revision: 'b'.repeat(40) }, { id: 1, revision: 'a'.repeat(40) }],
  conditions: [],
  resources: [],
  external_urls: [],
  sync_policy: { automated: false, prune: false, self_heal: false },
  ...o,
});

test('production asks for the name for everything that changes the cluster, never for a refresh', () => {
  const { mod } = load();
  for (const id of ['sync', 'rollback', 'stop', 'restart', 'resume', 'promote-full', 'abort', 'retry', 'pause']) {
    assert.equal(mod.confirmFor(conn('prod'), 'shop-prod', { id, verb: 'X', what: 'y' }).typed, 'shop-prod', id);
    for (const env of ['dev', 'staging'] as const) assert.equal(mod.confirmFor(conn(env), 'shop-prod', { id, verb: 'X', what: 'y' }).typed, undefined, `${id} on ${env}`);
  }
  for (const id of ['refresh', 'hard_refresh']) assert.equal(mod.confirmFor(conn('prod'), 'shop-prod', { id, verb: 'X', what: 'y' }).typed, undefined, id);
});

test('a production refresh does not claim to change live data; everything else does', () => {
  const { mod } = load();
  const { prodMessage } = loadSource(new URL('../src/lib/confirmProd.ts', import.meta.url), {
    './confirm.svelte': { confirmer: {} },
    './status': { envTone: (e: string) => ({ key: e }) },
    './toast.svelte': { toasts: {} },
  });
  const say = (id: string, env: 'dev' | 'prod' = 'prod') => prodMessage(mod.confirmFor(conn(env), 'shop-prod', { id, verb: 'X', what: 'y' }));
  for (const id of ['refresh', 'hard_refresh']) {
    assert.match(say(id), /^PRODUCTION — this only re-reads; nothing live changes\./, id);
    assert.doesNotMatch(say(id), /changes live data/, id);
  }
  for (const id of ['sync', 'rollback', 'stop', 'restart', 'abort']) assert.match(say(id), /^PRODUCTION — this changes live data\./, id);
  assert.doesNotMatch(say('refresh', 'dev'), /PRODUCTION/);
});

test('every confirmation says what, on which application and who sees it', () => {
  const { mod } = load();
  const c = mod.confirmFor(conn('prod'), 'shop-prod', { id: 'restart', verb: 'Restart', what: 'Restart the pods.', target: { kind: 'Rollout', name: 'web' } });
  assert.match(c.where, /shop-prod · Rollout web on argo-main \(Argo CD\)/);
  assert.match(c.what, /^Restart the pods\. /);
  assert.match(c.what, /everyone who can see the application in Argo CD sees it/);
  assert.equal(c.title, 'Restart on production?');
  assert.equal(c.env, 'prod');
  assert.equal(mod.confirmFor(conn('dev'), 'a', { id: 'refresh', verb: 'Refresh', what: '' }).title, 'Refresh?');
});

test('the Sync dialog is ready on production only with the exact name typed', () => {
  const { mod } = load();
  assert.equal(mod.syncReady(conn('dev'), 'shop-prod', ''), true);
  assert.equal(mod.syncReady(conn('prod'), 'shop-prod', ''), false);
  assert.equal(mod.syncReady(conn('prod'), 'shop-prod', 'shop'), false);
  assert.equal(mod.syncReady(conn('prod'), 'shop-prod', 'Shop-prod'), false, 'case matters');
  assert.equal(mod.syncReady(conn('prod'), 'shop-prod', ' shop-prod '), true, 'surrounding spaces are not a mismatch');
});

test('the action list: Sync first, unavailable ones say why, a Rollout brings its own verbs', () => {
  const { mod } = load();
  const calls: string[] = [];
  const rollouts: ArgoCdRollout[] = [
    { namespace: 'shop', name: 'web', strategy: 'canary', paused: true, aborted: false, actions: [{ name: 'resume', disabled: false }, { name: 'retry', disabled: true }, { name: 'custom-thing', disabled: false }] },
  ];
  const base = {
    rollouts,
    onsync: () => calls.push('sync'),
    onapp: (id: string) => calls.push(id),
    onrollback: () => calls.push('rollback'),
    onresource: (a: string, t: { kind: string; name: string; group?: string; version?: string }) => calls.push(`${a}:${t.kind}/${t.name}:${t.group}/${t.version}`),
  };
  const items = mod.appActionItems({ ...base, detail: detail(), canEdit: true });
  assert.deepEqual(Array.from(items, (i: { id: string }) => i.id), ['sync', 'refresh', 'hard_refresh', 'rollback', 'stop', 'shop/web:resume', 'shop/web:retry', 'shop/web:custom-thing']);
  assert.equal(new Set(items.map((i: { id: string }) => i.id)).size, items.length, 'ids are unique');
  const by = (id: string) => items.find((i: { id: string }) => i.id === id);
  assert.equal(by('stop').disabled, 'No sync is running');
  assert.equal(by('rollback').disabled, undefined);
  assert.equal(by('shop/web:retry').disabled, 'Not available in this state');
  assert.equal(by('shop/web:resume').label, 'Promote…');
  assert.equal(by('shop/web:custom-thing').label, 'Custom thing…');
  assert.equal(by('shop/web:resume').group, 'Rollout · web');
  by('shop/web:resume').run();
  by('refresh').run();
  assert.deepEqual(calls, ['resume:Rollout/web:argoproj.io/v1alpha1', 'refresh']);

  const runningAuto = mod.appActionItems({ ...base, detail: detail({ auto_sync: true, operation: { phase: 'Running' } }), canEdit: true });
  assert.equal(runningAuto.find((i: { id: string }) => i.id === 'stop').disabled, undefined, 'a running sync can be stopped');
  assert.match(runningAuto.find((i: { id: string }) => i.id === 'rollback').disabled, /Auto-sync is on/);
  const single = mod.appActionItems({ ...base, rollouts: [], detail: detail({ history: [{ id: 1, revision: 'x' }] }), canEdit: true });
  assert.equal(single.find((i: { id: string }) => i.id === 'rollback').disabled, 'No earlier sync in History');

  const viewer = mod.appActionItems({ ...base, detail: detail({ operation: { phase: 'Running' } }), canEdit: false });
  assert.ok(viewer.every((i: { disabled?: string }) => i.disabled === 'Needs CI Edit'), 'View only: every action disabled, with the reason');
});

test('nothing is sent when the person does not confirm', async () => {
  const { mod, asked, sent } = load(false);
  assert.equal(await mod.runAppAction(conn('prod'), ref, 'stop'), null);
  assert.equal(await mod.runAppAction(conn('dev'), ref, 'refresh'), null);
  assert.equal(await mod.runRollback(conn('prod'), ref, { id: 1, revision: 'a'.repeat(40) }), null);
  assert.equal(await mod.runResourceAction(conn('prod'), ref, 'abort', { kind: 'Rollout', name: 'web' }), null);
  assert.equal(asked.length, 4, 'each one asked');
  assert.deepEqual(sent, []);
});

test('a confirmed action sends exactly what was confirmed, with the application as confirm_name', async () => {
  const { mod, asked, sent } = load(true);
  await mod.runAppAction(conn('prod'), ref, 'stop');
  await mod.runAppAction(conn('prod'), ref, 'hard_refresh');
  await mod.runAppAction(conn('dev'), ref, 'refresh');
  await mod.runRollback(conn('prod'), { ...ref, ns: 'team' }, { id: 7, revision: 'c'.repeat(40) });
  const target = { kind: 'Deployment', name: 'api', namespace: 'shop', group: 'apps', version: 'v1' };
  await mod.runResourceAction(conn('dev'), ref, 'restart', target);
  assert.deepEqual(JSON.parse(JSON.stringify(sent)), [
    ['stop', ref, 'shop-prod'],
    ['refresh', ref, true],
    ['refresh', ref, false],
    ['rollback', { ...ref, ns: 'team' }, { confirm_name: 'shop-prod', id: 7 }],
    ['resourceAction', ref, { confirm_name: 'shop-prod', action: 'restart', ...target }],
  ]);
  assert.match(String(asked[3].what), /#7 \(revision ccccccc\)/);
  assert.equal(asked[0].danger, true, 'Stop sync is drawn as dangerous');
  assert.equal(asked[2].danger, false);
});
