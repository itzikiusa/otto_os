// Sending through a Kubernetes cluster, in the real API client store: what the
// daemon is told, the question before a change on production, and that a route
// counts as an edit.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { transpileFileCached } from './sourceHarness.ts';
import { apiClientParts } from './apiClientParts.ts';
import { strictRequire } from './strictRequire.ts';
import * as loadError from '../src/lib/loadError.ts';
import { HistoryRefresh, HistoryDetail } from '../src/lib/stores/apiHistory.ts';
import * as scriptRuntime from '../src/lib/api/scripts.ts';
import * as graphqlVars from '../src/lib/api/graphqlVars.ts';
import * as secretShapes from '../src/lib/api/apiSecretShapes.ts';

const route = { cluster_id: 'c1', namespace: 'shop', kind: 'service', name: 'orders', port: 8080 };
const reply = { status: 200, status_text: 'OK', headers: [], body: 'ok', duration_ms: 1 };
const refusal = new Error('conflict: needs_confirm=k8s_prod: POST /orders goes to service/orders:8080 in shop on the production cluster live; re-send with confirm_target "orders"');

function setup(post: (body: any) => unknown, answer = true) {
  const sent: any[] = [];
  const asked: any[] = [];
  const send = async (_url: string, body: any) => { sent.push(body); return post(body); };
  const api = { get: async () => [], patch: async () => ({}), post: send, long: { post: send, get: async () => ({}) } };
  const parts = apiClientParts(async (question) => { asked.push(question); return answer; });
  const context = {
    exports: {} as Record<string, any>,
    $state: Object.assign((v: unknown) => v, { snapshot: (v: unknown) => v, raw: (v: unknown) => v }),
    $derived: (v: unknown) => v,
    crypto: { randomUUID }, URL, URLSearchParams, AbortController, DOMException, setTimeout, clearTimeout, performance, encodeURIComponent,
    localStorage: { getItem() { return null; }, setItem() {} },
    require: strictRequire([
      ...parts.entries,
      ['/announce.svelte', { announce() {} }],
      ['/api/client', { api, isAbortError: (e: any) => e?.name === 'AbortError', newHostConfirmHost: () => null }],
      ['/workspace.svelte', { ws: { currentId: 'W' } }],
      ['/toast.svelte', { toasts: { error() {}, success() {}, info() {} } }],
      ['/confirm.svelte', { confirmer: {} }],
      ['/apiHistory', { HistoryRefresh, HistoryDetail }],
      ['/apiSecretShapes', secretShapes],
      ['/scriptRunner', { runScript: async () => ({}) }],
      ['/graphqlVars', graphqlVars],
      ['/lazyModule', { announceModule() {} }],
      ['/plural', { plural: (n: number, w: string) => `${n} ${w}` }],
      ['/api/scripts', scriptRuntime],
      ['/importers', { isImportedEnvironment: () => false }],
      ['/api/types', { isSecretRef: (v: any) => !!v?.$secret }],
      ['/loadError', loadError],
    ]),
  };
  parts.load(context);
  transpileFileCached(new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url)).runInNewContext(context);
  return { v: context.exports.apiClient, sent, asked };
}
const saved = (more = {}) => ({
  id: 'r1', workspace_id: 'W', name: 'Orders', method: 'GET', url: 'http://orders.shop.svc:8080', headers: [], query: [],
  body_mode: 'none', body: '', auth: { type: 'none' }, ssh_connection_id: null, extras: null, position: 0,
  updated_at: '2026-01-01T00:00:00Z', ...more,
});

test('a send names its own route, or that it goes directly', async () => {
  const { v, sent } = setup(() => reply);
  v.draft = { ...v.draft, url: 'http://orders.shop.svc:8080', k8s_route: route };
  assert.ok(await v.execute());
  assert.equal(sent[0].k8s_route, route);
  assert.equal(sent[0].send_direct, undefined);
  v.draft = { ...v.draft, k8s_route: null, settings: { timeout_ms: null, follow_redirects: true, verify_ssl: true, send_direct: true } };
  assert.ok(await v.execute());
  assert.equal(sent[1].k8s_route, null);
  assert.equal(sent[1].send_direct, true);
});

test('a change on a production cluster is sent again with the typed name', async () => {
  const { v, sent, asked } = setup((body) => { if (!body.confirm_target) throw refusal; return reply; });
  v.draft = { ...v.draft, method: 'POST', url: 'http://orders.shop.svc:8080', k8s_route: route };
  assert.ok(await v.execute());
  assert.equal(asked.length, 1);
  assert.equal(asked[0].typed, 'orders');
  assert.match(asked[0].where, /live · service\/orders:8080 in shop/);
  assert.deepEqual(sent.map((b) => b.confirm_target), [undefined, 'orders']);
});

test('a declined question sends nothing more and shows no error', async () => {
  const { v, sent } = setup(() => { throw refusal; }, false);
  v.draft = { ...v.draft, method: 'POST', url: 'http://orders.shop.svc:8080', k8s_route: route };
  assert.equal(await v.execute(), null);
  assert.equal(sent.length, 1);
  assert.equal(v.lastError ?? null, null);
  assert.equal(v.sending, false);
});

test('a refusal that comes back after the answer is shown, not asked again', async () => {
  const { v, sent, asked } = setup(() => { throw refusal; });
  v.draft = { ...v.draft, method: 'POST', url: 'http://orders.shop.svc:8080', k8s_route: route };
  assert.equal(await v.execute(), null);
  assert.equal(asked.length, 1);
  assert.equal(sent.length, 2);
});

test('the route is part of the saved request and of what counts as edited', () => {
  const { v } = setup(() => reply);
  v.loadRequestIntoDraft(saved({ k8s_route: route }));
  assert.deepEqual(v.draft.k8s_route, route);
  assert.equal(v.isDirty(v.draft), false);
  v.draft = { ...v.draft, k8s_route: { ...route, port: 9090 } };
  assert.equal(v.isDirty(v.draft), true);
  v.draft = { ...v.draft, k8s_route: null };
  assert.equal(v.isDirty(v.draft), true);
});

test('“directly” is an edit too, and survives a save', () => {
  const { v } = setup(() => reply);
  const settings = { timeout_ms: null, follow_redirects: true, tls_verify: true, send_direct: true };
  v.loadRequestIntoDraft(saved({ extras: { v: 1, settings } }));
  assert.equal(v.draft.settings.send_direct, true);
  assert.equal(v.isDirty(v.draft), false);
  v.draft = { ...v.draft, settings: { ...v.draft.settings, send_direct: false } };
  assert.equal(v.isDirty(v.draft), true);
});
