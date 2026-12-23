// An SSE or WebSocket request into a production cluster: the daemon refuses it
// with a question, and nothing is opened again until the person typed the
// target's name. Runs the real store, question and dialog text.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { safeJsonParse } from '../src/lib/safeJson.ts';
import { routeQuestion } from '../src/lib/api/k8sRoute.ts';

const src = (path: string) => new URL(`../src/lib/${path}`, import.meta.url);
const QUESTION = 'conflict: needs_confirm=k8s_prod: WebSocket /feed goes to service/orders:8080 in shop on the production cluster live-eu; re-send with confirm_target "orders"';
const request = {
  url: 'ws://orders.shop.svc:8080/feed', method: 'GET', headers: [],
  k8s_route: { cluster_id: 'c1', namespace: 'shop', kind: 'service', name: 'orders', port: 8080 },
};
const settled = () => new Promise((done) => setImmediate(done));

function setup() {
  const sockets: Socket[] = [];
  class Socket {
    onopen: () => void = () => {};
    onmessage: (e: { data: string }) => void = () => {};
    sent: any[] = [];
    constructor() { sockets.push(this); }
    send(text: string) { this.sent.push(JSON.parse(text)); }
    close() {}
  }
  const asked: { message: string; opts: any; answer: (typed: string | null) => void }[] = [];
  const confirmer = {
    promptText: (message: string, opts: unknown) => new Promise<string | null>((answer) => { asked.push({ message, opts, answer }); }),
  };
  const confirmProd = loadSource(src('confirmProd.ts'), {
    './confirm.svelte': { confirmer }, './status': { envTone: (key: string) => ({ key }) }, './toast.svelte': { toasts: { info() {} } },
  });
  const { confirmClusterChange } = loadSource(src('stores/apiClient/confirmSend.ts'), {
    '../../api/client': { newHostConfirmHost: () => null }, '../../confirmProd': confirmProd,
  });
  const { apiStream } = loadSource(src('stores/apiStream.svelte.ts'), {
    '../safeJson': { safeJsonParse },
    '../api/client': { baseUrl: () => 'http://localhost:7700', getToken: () => 'token', WS_BEARER_SUBPROTOCOL: 'otto-bearer' },
    '../api/k8sRoute': { routeQuestion },
    './apiClient.svelte': { confirmNewHost: assert.fail },
    './apiClient/confirmSend': { confirmClusterChange },
  }, { $state: Object.assign((v: unknown) => v, { raw: (v: unknown) => v }), URL, WebSocket: Socket });
  const refuse = (socket: Socket) => socket.onmessage({ data: JSON.stringify({ type: 'error', message: QUESTION }) });
  return { apiStream, sockets, asked, refuse };
}

for (const kind of ['sse', 'websocket'] as const) {
  test(`${kind}: a production cluster is named and confirmed before one connection opens`, async () => {
    const { apiStream, sockets, asked, refuse } = setup();
    apiStream.connect('W', kind, request, 'tab');
    sockets[0].onopen();
    assert.equal(sockets[0].sent[0].request.confirm_target, undefined);
    refuse(sockets[0]);
    await settled();
    assert.equal(asked.length, 1);
    assert.match(asked[0].message, /PRODUCTION/);
    assert.match(asked[0].message, /live-eu · service\/orders:8080 in shop/);
    assert.equal(sockets.length, 1, 'nothing opens while the question stands');
    assert.notEqual(apiStream.status, 'open');

    asked[0].answer('orders');
    await settled();
    assert.equal(sockets.length, 2, 'exactly one connection');
    sockets[1].onopen();
    assert.equal(sockets[1].sent.length, 1);
    assert.equal(sockets[1].sent[0].kind, kind);
    assert.deepEqual({ ...sockets[1].sent[0].request }, { ...request, confirm_target: 'orders' });
    sockets[1].onmessage({ data: JSON.stringify({ type: 'open' }) });
    assert.equal(apiStream.status, 'open');

    // Refused all the same: shown, not asked in a circle.
    refuse(sockets[1]);
    await settled();
    assert.equal(asked.length, 1);
    assert.equal(sockets.length, 2);
  });

  for (const [what, typed] of [['Cancel', null], ['a wrong name', 'order']] as const) {
    test(`${kind}: ${what} opens nothing`, async () => {
      const { apiStream, sockets, asked, refuse } = setup();
      apiStream.connect('W', kind, request, 'tab');
      sockets[0].onopen();
      refuse(sockets[0]);
      await settled();
      asked[0].answer(typed);
      await settled();
      assert.equal(sockets.length, 1);
      assert.equal(apiStream.isActiveTab('tab'), false);
    });
  }
}

test('confirming after the tab was closed opens nothing', async () => {
  const { apiStream, sockets, asked, refuse } = setup();
  apiStream.connect('W', 'websocket', request, 'tab');
  sockets[0].onopen();
  refuse(sockets[0]);
  await settled();
  apiStream.closeTab('tab');
  asked[0].answer('orders');
  await settled();
  assert.equal(sockets.length, 1);
});
