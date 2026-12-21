import { test } from 'node:test';
import assert from 'node:assert/strict';
import { fromConnection, fromCluster, rankItems, rowWord, liveRowWord } from '../src/modules/connections/connectionRows.ts';
import { duplicatePeers } from '../src/modules/connections/connectionPeers.ts';
import { connectionHops, copySummary, environmentLabel } from '../src/modules/connections/connectionEndpoints.ts';
import type { Connection, BrokerCluster } from '../src/lib/api/types';

const cluster = fromCluster({
  id: 'events', name: 'Events', environment: 'prod', read_only: true,
  bootstrap_servers: 'first:90920, b2.corp:9092, [2001:db8::10]:9093, b2.corp:9092',
  ssh: { host: 'gateway', port: 2222 },
} as BrokerCluster);

test('secondary Kafka addresses match independently and leave cluster identity intact', () => {
  const search = (q: string) => rankItems([cluster], { kind: 'broker', q, section: null }, []);
  for (const [query, address] of [
    ['B2.CORP:9092 prod', 'b2.corp:9092'], ['b2.corp', 'b2.corp:9092'], ['9092', 'b2.corp:9092'],
    ['[2001:db8::10]:9093', '[2001:db8::10]:9093'], ['[2001:DB8::10]', '[2001:db8::10]:9093'],
  ]) {
    const hits = search(query);
    assert.deepEqual(hits.map(i => i.destination), [address], query);
    assert.equal(hits[0].cluster, cluster.cluster);
  }
  for (const q of ['first:9092', 'b2.corp:909', '909', 'b2.corp 9093', '[2001:db8::1]:9093']) {
    assert.deepEqual(search(q), [], q);
  }
  assert.equal(search('gateway:2222')[0].id, 'events');
  assert.equal(cluster.destination, 'first:90920');
  const similar = fromCluster({ ...cluster.cluster!, bootstrap_servers:'db1.example:9092,db.example:9092' });
  assert.equal(rankItems([similar], { kind:'broker', q:'db.example', section:null }, [])[0].destination,'db.example:9092');
});

test('closed stale failure keeps full diagnostic, no current warning, live state wins', () => {
  const check = { ok: false, at: 1234, message: 'Access denied. Verify identity with your administrator.' };
  const now = 1234 + 31 * 60_000;
  const historical = rowWord(check, now, () => '31m ago');
  assert.equal(historical.word, 'Last check failed 31 min ago');
  assert.equal(historical.tone, '');
  assert.equal(historical.reason, 'Access denied');
  assert.ok(historical.tip.includes(check.message));
  assert.equal(liveRowWord('connected', 4, check, now, () => '').word, 'Connected');
  assert.equal(rowWord({ ...check, message: '' }, now, () => '').reason, 'No reason supplied');
});

const profile = (id: string, overrides: Partial<Connection> = {}) => fromConnection({
  id, name: 'orders', workspace_id: 'one', kind: 'mysql', environment: 'staging', read_only: false,
  params: { host: 'private', port: 3306, ssh: { host: 'gateway', user: 'ops', identity_file: 'key.pem' } },
  ...overrides,
} as Connection);

test('shared bastion resolves distinct final destinations, scopes and access labels', () => {
  const staging = profile('stage');
  const prod = profile('prod', { environment: 'prod', read_only: true, params: {
    host: 'private2', port: 3306, ssh: { host: 'gateway', user: 'ops' },
  } });
  const hits = rankItems([staging, prod], { kind: 'all', q: 'gateway:22', section: null }, []);
  assert.deepEqual(hits.map(i => i.destination).sort(), ['private2:3306', 'private:3306']);
  assert.equal(environmentLabel(staging, true), 'Staging · read/write');
  assert.equal(environmentLabel(prod, true), 'Production · read-only');
  assert.equal(copySummary(staging), 'Staging · read/write · MySQL · orders · private:3306 · via gateway');
  assert.deepEqual(duplicatePeers(staging, [
    staging, prod, profile('other', { workspace_id: null }), profile('copy'), profile('user', {
      params: { ...staging.conn!.params, ssh: { host: 'gateway', user: 'someone', identity_file: 'key.pem' } },
    }),
  ]).map(i => i.id), ['copy']);
});

import { describeRoutes, terminalProbe, rotationPending, pendingTabs, routeEdited } from '../src/modules/connections/connectionRoutes.ts';
import { loadSource, deferred } from './sourceHarness.ts';

test('two tunnel copies with distinct outer SSH users are not duplicate profiles', () => {
  const through = (id: string, proxy_jump: string) => profile(id, {params: {host:'db',ssh:{host:'bastion',proxy_jump}}});
  const chosen = through('stage', 'ops@outer');
  assert.deepEqual(duplicatePeers(chosen, [chosen, through('prod','other@outer'), through('copy','ops@outer')]).map(i=>i.id), ['copy']);
});

test('separate Explorer and terminal checks never reuse the other identity or default direct on bad input', () => {
  const params = { host: 'private', user: 'db', ssh: { host: 'explorer', user: 'explorer-user', port: 2200, proxy_jump: 'outer' },
    jump: 'admin@terminal', identity_file: 'terminal-key' };
  assert.deepEqual(describeRoutes(params), { explorer: ['outer', 'explorer:2200'], terminal: ['terminal'] });
  assert.deepEqual(terminalProbe(params), { host: 'private', user: 'db', ssh: { host: 'terminal', user: 'admin', identity_file: 'terminal-key' } });
  assert.equal(params.ssh.host, 'explorer');
  assert.throws(() => terminalProbe({ ...params, jump: ' ' }));
  assert.throws(() => terminalProbe({ ...params, jump: 'gateway,wrong' }));
  assert.deepEqual(terminalProbe({ host: 'private', ssh: params.ssh }), { host: 'private' });
});

test('route review ignores order of saved settings while noticing changed hop identities', () => {
  const original = { host: 'db', ssh: { host: 'bastion', user: 'ops', identity_file: 'a' } };
  const reordered = { host: 'db', ssh: { identity_file: 'a', user: 'ops', host: 'bastion' } };
  assert.equal(routeEdited('postgres', original, reordered), false);
  reordered.ssh.identity_file = 'b';
  assert.equal(routeEdited('postgres', original, reordered), true);
});

test('rotated credential requires a successful test still bound to the current form', () => {
  const stored = profile('a', { secret_ref: 'opaque' }).conn!;
  assert.equal(rotationPending(stored, '', false, false), false);
  assert.equal(rotationPending(stored, 'replacement', false, true), true);
  assert.equal(rotationPending(stored, 'replacement', true, false), true);
  assert.equal(rotationPending(stored, 'replacement', true, true), false);
});

test('waiting on a drain covers active and parked pending reads only for the selected profile', () => {
  const rows = [
    { connId: 'one', tab: { name: 'Users', running: true } },
    { connId: 'one', tab: { name: 'Pending', running: false, pending: {} } },
    { connId: 'two', tab: { name: 'Users', running: true } },
  ];
  assert.deepEqual(pendingTabs('one', rows), ['Users', 'Pending']);
  assert.deepEqual(pendingTabs('one', rows.slice(2)), []);
});

test('a queued close never discards new reads or closes a replacement session after confirmation', async () => {
  let sameSession = true;
  const confirmed = deferred<boolean>();
  const closed: string[] = [];
  const database = { openConnIds:['stage'], selectedConnId:'stage', tabs:[], savedQueries:[], connections:[], closeConnection:(id:string)=>closed.push(id) };
  const { closeDbWithGuard } = loadSource(new URL('../src/lib/database/conn-close.ts', import.meta.url), {
    '../confirm.svelte': {confirmer:{ask:()=>confirmed.promise}},
    './grid-tab-state': {}, '../stores/database.svelte': {database},
    './conn-close-prompt': { buildCloseConnPrompt:()=>({title:'Confirm',body:'Review'}) },
  });
  const closing = closeDbWithGuard('stage',()=>sameSession);
  const queued = closeDbWithGuard('stage',()=>sameSession);
  await new Promise(resolve => setImmediate(resolve));
  sameSession = false;
  confirmed.resolve(true);
  await Promise.all([closing,queued]);
  assert.deepEqual(closed,[]);
  await closeDbWithGuard('stage');
  assert.deepEqual(closed,['stage']);
});

test('late clipboard tools cannot steal focus from a newer context menu', async () => {
  const menu = {seq:0,open:false,items:[] as unknown[],show(_e:unknown,items:unknown[]){this.seq++;this.open=true;this.items=items;}};
  const {showProfileMenu} = loadSource(new URL('../src/modules/connections/connectionMenu.ts',import.meta.url), {
    '../../lib/contextmenu.svelte': {ctxMenu:menu}, '../../lib/stores/connectionList.svelte': {connectionList:{captureRevision:()=>()=>true}},
    './connectionCopy': { copyActions:()=>[] },
  });
  showProfileMenu({},profile('a').conn,()=>['A']);
  showProfileMenu({},profile('b').conn,()=>['B']);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(menu.items,['B']);
  showProfileMenu({},profile('a').conn,()=>['Warm']);
  assert.deepEqual(menu.items,['Warm']);
});

test('metadata-only impact resolves SSH IDs and distinguishes ten users of the same route from a different key', async () => {
  const calls: string[] = [];
  const { copiedRoutes, linkedRequests } = loadSource(new URL('../src/modules/connections/routeImpact.ts', import.meta.url), {
    '../../lib/api/client': { api: { get: async (url: string) => {
      calls.push(url);
      return ['selected', 'other'].map(id => ({ name: id, has_ssh: true, ssh_connection_id: id }));
    } } },
    '../../lib/stores/workbenchOpenState.svelte': {}, '../../lib/stores/brokers.svelte': {},
    '../../lib/stores/connectionList.svelte': {}, '../../lib/confirm.svelte': {}, '../../lib/stores/workspace.svelte': {},
    './connectionEndpoints': { connectionHops }, '../../lib/database/connectionTarget': {},
  });
  const selected = { params: { host: 'gateway', user: 'ops', identity_file: 'key.pem' } };
  const shared = Array.from({length: 10}, (_, n) => profile('c' + n, { name: 'Customer ' + n }).conn);
  const different = profile('other', { params: { ssh: { host: 'gateway', user: 'ops', identity_file: 'other.pem' } } }).conn;
  assert.equal(copiedRoutes(selected, [...shared, different], [cluster.cluster]).length, 10);
  assert.deepEqual([...(await linkedRequests('ws', 'selected'))], ['selected']);
  assert.deepEqual(calls, ['/workspaces/ws/api-client/requests/summaries']);
});

test('route changes show affected clients and require explicit approval before reconnecting linked requests', async () => {
  let review = '', label = '', accepted = false, current = true;
  const tabs = { openConnIds: [] as string[], sshTabs: [{connId:'gateway',name:'Terminal',sessionId:'session-234567'}], sshStatus: () => 'live' };
  const { reviewRouteChange, tabNames } = loadSource(new URL('../src/modules/connections/routeImpact.ts', import.meta.url), {
    '../../lib/api/client': { api: { get: async () => [
      {id:'r-111111',method:'GET',name:'Inventory',has_ssh:true,ssh_connection_id:'gateway'},
      {id:'r-222222',method:'POST',name:'Inventory',has_ssh:true,ssh_connection_id:'gateway'},
    ] } },
    '../../lib/stores/workbenchOpenState.svelte': {workbenchOpenState:tabs},
    '../../lib/stores/brokers.svelte': {brokers:{clusters:[{name:'Events',ssh:{host:'old'}}]}},
    '../../lib/stores/connectionList.svelte': {connectionList:{rows:[{kind:'mysql',name:'Users',params:{ssh:{host:'old'}}}], captureRevision:()=>()=>current}},
    '../../lib/confirm.svelte': {confirmer:{ask:async(text:string,opts:{confirmLabel:string})=>{review=text;label=opts.confirmLabel;return accepted;}}},
    '../../lib/stores/workspace.svelte': {ws:{currentId:'w',workspaces:[{id:'w'},{id:'other'}]}},
    './connectionEndpoints': { connectionHops }, '../../lib/database/connectionTarget': {connectionRoute:(c:Connection)=>c.params},
  });
  const saved = {id:'gateway',kind:'ssh',name:'Live profile',params:{host:'old'}};
  assert.equal(await reviewRouteChange(saved,{host:'new'}),false);
  for (const text of ['Terminal #234567','Inventory','Users','Events (Kafka)','old → new','across visible workspaces','GET #111111','POST #222222']) assert.ok(review.includes(text), text);
  assert.equal(label,'Save and allow reconnect');
  accepted = true;
  assert.equal(await reviewRouteChange(saved,{host:'new'}),true);
  tabs.openConnIds.push('database');
  assert.equal(await reviewRouteChange({...saved,id:'database',kind:'postgres'},{host:'new'}),false);
  assert.equal(label,'Keep editing');
  await reviewRouteChange({...saved,id:'database',kind:'postgres',params:{host:'db',ssh:{host:'original',identity_file:'private-key'}}},
    {host:'db',ssh:{host:'replacement',identity_file:'new-key'}});
  assert.match(review,/Database Explorer · original → replacement/);
  assert.match(review,/sign-in user or key changed/);
  assert.doesNotMatch(review,/private-key|new-key/);
  assert.deepEqual([...tabNames([{connId:'database',tab:{name:'Probe'}},{connId:'other',tab:{name:'Other'}}],new Set(['database']))],['Probe']);
  current = false;
  await assert.rejects(reviewRouteChange(saved,{host:'new'}),/connection changed/);
});

test('API tunnel recovery uses only the saved ID and reviewed SSH identity, never a request or stored secret', async () => {
  const calls: unknown[] = [];
  const { warmApiTunnel } = loadSource(new URL('../src/modules/connections/routeImpact.ts', import.meta.url), {
    '../../lib/api/client': { api: { post: async (url: string, body: unknown) => {
      calls.push({url,body});
      return {ok:true};
    } } },
    '../../lib/stores/workbenchOpenState.svelte': {}, '../../lib/stores/brokers.svelte': {},
    '../../lib/stores/connectionList.svelte': {}, '../../lib/confirm.svelte': {}, '../../lib/stores/workspace.svelte': {},
    './connectionEndpoints': { connectionHops }, '../../lib/database/connectionTarget': {},
  });
  await warmApiTunnel('w', {id:'stage',params:{host:'gateway',user:'ops',secret:'hidden'},secret_ref:'opaque'});
  assert.equal(JSON.stringify(calls), JSON.stringify([{url:'/connections/unsaved/test?inspect=api_tunnel',
    body:{workspace_id:'w',kind:'ssh',params:{ssh_connection_id:'stage',expected:{host:'gateway',user:'ops'}}}}]));
});

test('diagnosing an edited target identifies stale evidence and prevents late sends', async () => {
  const sent: string[] = [];
  let version = 0;
  const reopen = deferred<void>();
  let closed = false;
  const runtimeThreads = {
    findByOrigin: async () => ({ id: 'thread' }),
    get: () => ({ status: closed ? 'closed' : 'running' }),
    reopen: () => reopen.promise,
    prompt: async (_id: string, body: {text: string}) => { sent.push(body.text); },
  };
  const { connDiagnose: diagnosis } = loadSource(new URL('../src/modules/database/diagnose.svelte.ts', import.meta.url), {
    '../../lib/runtimeThreadPort': { loadIdeRuntimeSessionPort: async () => ({ runtimeThreads }) },
    '../../lib/stores/workspace.svelte': { ws: { currentId: 'workspace' } },
    '../../lib/stores/connectionList.svelte': { connectionList: {
      captureRevision: () => { const n = version; return () => n === version; },
    } },
  }, {}, { relative: true });
  const probe = { message: 'Permission denied' };
  const first = profile('db', { params: { host: 'old-host' } }).conn;
  const next = profile('db', { params: { host: 'new-host' }, secret_ref: 'no-secret-in-divider' }).conn;
  const ready = () => new Promise(resolve => setImmediate(resolve));
  diagnosis.request(first, probe);
  await ready();
  await diagnosis.confirm();
  assert.match(sent[0], /old-host/);
  ++version;
  assert.equal(diagnosis.outdated, true);
  diagnosis.request(next, probe);
  await ready();
  assert.ok(diagnosis.consent);
  await diagnosis.confirm();
  assert.match(sent[1], /## Connection check · \d{4}-\d\d-/);
  assert.match(sent[1], /Earlier evidence is outdated.*destination, credentials/);
  assert.match(sent[1], /new-host/);
  assert.doesNotMatch(sent[1], /old-host|no-secret-in-divider/);
  closed = true;
  diagnosis.request(next, { message: 'Different failure' });
  await ready();
  const confirming = diagnosis.confirm();
  await ready();
  ++version;
  reopen.resolve();
  await confirming;
  assert.equal(sent.length, 2);
});

test('manual retest never probes at render, resolves selected ID and ignores stale results after disconnect', async () => {
  const calls: string[] = [];
  const checks: string[] = [];
  let revision = 1;
  const answer = deferred<object>();
  const { manualChecks } = loadSource(new URL('../src/modules/connections/connectionChecks.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { post: async (url: string) => {
      calls.push(url);
      return url.includes('/db/test') ? answer.promise : { ok: false, message: 'Disconnected' };
    } } },
    '../../lib/announce.svelte': { announce() {} },
    '../../lib/stores/workspace.svelte': { ws: { currentId: 'workspace' } },
    '../../lib/stores/brokers.svelte': { brokers: { clusters: [cluster.cluster] } },
    './connectionRows': { DATABASE_KINDS: ['mysql'] },
    '../../lib/stores/connectionList.svelte': { connectionList: {
      captureRevision: () => { const n = revision; return () => n === revision; },
      recordCheck: (id: string) => checks.push(id),
    } },
  });
  const manual = manualChecks();
  assert.deepEqual(calls, []);
  const active = manual.test(profile('only-me'));
  await manual.test(profile('only-me'));
  ++revision;
  answer.resolve({ ok: false, message: 'Disconnected' });
  await active;
  await manual.test(cluster);
  assert.deepEqual(calls, ['/connections/only-me/db/test', '/brokers/clusters/events/test']);
  assert.deepEqual(checks, ['events']);
});
