import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { safeJsonParse } from '../src/lib/safeJson.ts';
import * as analysis from '../src/lib/stores/streamAnalysis.ts';
import * as guard from '../src/modules/api/prodGuard.ts';

// Run the same transport and request assembly as the console, with a local
// in-memory relay. Record exactly what crossed the socket boundary.
function fixture() {
  const sockets: Socket[] = [];
  const sent: any[] = [];
  class Socket {
    onopen!: () => void;
    onmessage!: (event: {data: string}) => void;
    closed = false;
    constructor() { sockets.push(this); }
    send(frame: string) { sent.push(JSON.parse(frame)); }
    receive(frame: unknown) { this.onmessage({data: JSON.stringify(frame)}); }
    close() { this.closed = true; }
  }
  function load(path: string) {
    const context = {
      exports: {} as Record<string, any>, URL, WebSocket: Socket,
      $state: Object.assign((value: unknown) => value, { raw: (value: unknown) => value }),
      require: () => ({ ...analysis, ...guard, safeJsonParse, baseUrl: () => 'http://localhost:7700', getToken: () => '' }),
    };
    const source = readFileSync(new URL('../src/' + path, import.meta.url), 'utf8');
    runInNewContext(ts.transpileModule(source, {compilerOptions: {
      module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022,
    }}).outputText, context);
    return context.exports;
  }
  const store = load('lib/stores/apiStream.svelte.ts').apiStream;
  const request = load('modules/api/streamRequest.ts').streamRequest;
  function setup(kind: 'websocket' | 'sse', env: string) {
    const draft = { kind, method: 'GET', url: '{{base}}/stream', headers: [], query: [], ssh_connection_id: 'bastion' };
    const req = request(draft, { id: env }, { scope: 'orders' });
    const target = { envName: env, resolvedUrl: 'https://' + env + '.test/stream', isProd: false, reason: '' };
    const connect = () => {
      store.connect('W', kind, req, 'orders', target);
      sockets.at(-1)!.onopen();
      return sockets.at(-1)!;
    };
    const resume = () => store.resume('W', 'orders', req, target, store.epoch);
    return { connect, resume, req, target };
  }
  return { store, sent, sockets, setup };
}

test('pin #12–18 independently of the 500 visible rows and 1000 retained rows, with explicit gaps', () => {
  const {store, setup} = fixture();
  const socket = setup('sse', 'dev').connect();
  socket.receive({type: 'open'});
  function receive(seq: number) {
    socket.receive({ type: 'event', event: 'Private-name', id: 'Private-id',
      data: JSON.stringify({ seq, password: 'Private', credentials: { token: 'Private' }, ok: true }) });
  }
  for (let i = 1; i <= 18; i++) receive(i);
  assert.equal(store.pin(12, 18), true);
  const snapshot = JSON.stringify(store.excerpt);
  assert.doesNotMatch(snapshot, /Private|password|credentials/);
  assert.deepEqual(JSON.parse(snapshot).map((row: any) => [row.number, row.summary.seq]),
    [...Array(7)].map((_, i) => [i + 12, i + 12]));
  for (let i = 19; i <= 618; i++) receive(i);
  assert.equal(store.lastNumber, 618);
  assert.equal(store.status, 'open');
  assert.equal(socket.closed, false);
  assert.equal(JSON.stringify(store.excerpt), snapshot);
  for (let i = 619; i <= 1015; i++) receive(i);
  assert.equal(store.pin(1, 101), false);
  assert.equal(store.pin(0, 5), false);
  assert.equal(store.pin(1, Infinity), false);
  assert.equal(JSON.stringify(store.excerpt), snapshot);
  assert.equal(store.pin(12, 18), true);
  assert.deepEqual(store.excerpt.filter((r: any) => r.unavailable).map((r: any) => r.number), [12,13,14,15]);
  store.clear();
  receive(1016);
  assert.equal(store.items[0].number, 1016);
  assert.equal(store.excerpt.length, 7);
});

test('SSE fixture expects four opens (dev, failed dev resume, dev retry, stage), no cursor crossing environments', (t) => {
  const {store, setup, sockets, sent} = fixture();
  const dev = setup('sse', 'dev');
  const stage = setup('sse', 'stage');
  const first = dev.connect();
  first.receive({type: 'open'});
  first.receive({type: 'event', id: '41', data: 'order'});
  first.receive({type: 'event', id: '', data: 'no ID'});
  assert.equal(dev.resume(), false);
  store.disconnect();
  assert.equal(store.resumeId, '41');
  assert.equal(stage.resume(), false);
  assert.equal(store.resume('W','orders', dev.req, {...dev.target, isProd:true}, store.epoch), false);
  assert.equal(store.resume('W','orders', {...dev.req, url: '/other'}, dev.target, store.epoch), false);
  assert.equal(store.resume('W','orders', dev.req, dev.target, store.epoch - 1), false);
  assert.equal(dev.resume(), true);
  sockets[1].onopen();
  sockets[1].receive({type: 'error', message: 'Event stream request failed (503)'});
  assert.equal(store.status, 'error');
  assert.equal(store.resumeId, '41');
  assert.equal(dev.resume(), true);
  sockets[2].onopen();
  sockets[2].receive({type: 'open'});
  sockets[2].receive({type: 'event', id: '45', data: 'order'});
  assert.match(store.items.at(-1).note, /42–44/);
  assert.equal(store.items.at(-1).number, 3);
  sockets[2].receive({type: 'event', id: '', id_reset: true});
  sockets[2].receive({type: 'closed'});
  assert.equal(store.resumeId, '');
  assert.equal(dev.resume(), false);
  stage.connect().receive({type: 'open'});
  const observed = sent.filter((f) => f.action === 'open').map((f) => [f.request.environment_id, f.resume_from, f.request.ssh_connection_id]);
  assert.deepEqual(observed, [['dev',undefined,'bastion'], ['dev','41','bastion'], ['dev','41','bastion'], ['stage',undefined,'bastion']]);
  t.diagnostic('Observed 4 SSE opens with environments, resume IDs and tunnel ' + JSON.stringify(observed));
});

test('WebSocket fixture expects two opens and three sends, including one failed send, dev and stage', (t) => {
  const {store, setup, sent} = fixture();
  const socket = setup('websocket','dev').connect();
  socket.receive({type:'open'});
  store.setCorrelationField('meta.trace');
  function frame(dir: string, trace: number | string, at: number) {
    const data = JSON.stringify({meta:{trace}});
    if (dir === 'out') store.send(data);
    socket.receive({type:'message', dir, data, elapsed_ms: at});
  }
  frame('out', 1, 100);
  frame('out', '1', 110);
  frame('in', '1', 123.75);
  frame('in', 1, 151);
  assert.equal(store.items.at(-2).replyTo, 2);
  assert.equal(store.items.at(-2).latencyMs, 13.75);
  assert.equal(store.items.at(-1).replyTo, 1);
  assert.equal(store.items.at(-1).latencyMs, 51);
  const stage = setup('websocket','stage').connect();
  stage.receive({type:'open'});
  store.send('{"meta":{"trace":1}}');
  stage.receive({type:'error', message:'upstream send failed'});
  assert.equal(store.status, 'error');
  assert.equal(store.lastNumber, 0);
  const opened = sent.filter((f) => f.action === 'open').map((f) => [f.request.environment_id, f.request.ssh_connection_id]);
  assert.deepEqual(opened, [['dev',null],['stage',null]]);
  assert.equal(sent.filter((f) => f.action === 'send').length, 3);
  t.diagnostic('Observed 2 WS opens (dev, stage), 3 sends, 2 replies (13.75 and 51 ms) and 1 failure');
});

test('never invent matches for malformed, duplicate or evicted values or continuity for opaque IDs', () => {
  const pending: analysis.PendingReplies = new Map();
  const match = (dir: 'in'|'out', data: string) => analysis.correlate(pending, 'id', data, dir, 1, 10);
  assert.equal(match('in', '{').latencyMs, undefined);
  match('out','{"id":1}');
  assert.match(match('out','{"id":1}').note!, /Duplicate/);
  assert.match(match('in','{"id":1}').note!, /Ambiguous/);
  for (let i = 2; i < 504; i++) match('out', JSON.stringify({ id:i }));
  assert.equal(pending.size, 500);
  assert.match(match('in','{"id":2}').note!, /Unmatched/);
  assert.match(analysis.continuity('foo','bar'), /unknown/);
  assert.match(analysis.continuity('7','7'), /Repeated/);
  assert.equal(analysis.continuity('99999999999999999','100000000000000000'), '');
});

test('unusable cursor clears prior confirmation and opaque literal IDs stay out of templates', () => {
  const { store, setup } = fixture();
  const first = setup('sse','dev').connect();
  first.receive({type:'event', id:'1'});
  first.receive({type:'event', id:'bad\rvalue'});
  first.receive({type:'closed'});
  assert.equal(store.resumeId, '');
  assert.equal(analysis.validResumeId('界'.repeat(1366)), false);
  assert.equal(analysis.validResumeId('界'.repeat(1365)), true);
  assert.equal(analysis.validResumeId('{{literal}}'), true);
});
