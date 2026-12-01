import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  groupItems, hostOf, liveRowWord, matches, rowWord, sectionPath, shortReason, fromConnection, fromCluster, CHECK_FRESH_MS,
} from '../src/modules/connections/connectionRows.ts';
import type { BrokerCluster, Connection, ConnectionSection } from '../src/lib/api/types';

const conn = (over: Partial<Connection>): Connection => ({
  id: 'c1', workspace_id: null, name: 'orders', kind: 'mysql', params: { host: 'db.internal', port: 3306 }, secret_ref: null,
  first_command: null, section_id: null, environment: 'dev', read_only: false, created_by: 'u', created_at: '2026-01-01T00:00:00Z', ...over,
});
const ago = (at: number): string => `at ${at}`;
const sec = (id: string, name: string, parent_id: string | null = null, position = 0): ConnectionSection => ({
  id, workspace_id: 'w', parent_id, name, position, scope: 'connections', created_by: 'u', created_at: '',
});

test('hostOf: host:port, a tunnel reads via → target, a URI never shows credentials', () => {
  assert.equal(hostOf(conn({})), 'db.internal:3306');
  assert.equal(hostOf(conn({ params: { host: 'prod-mysql', port: 3306, ssh: { host: 'bastion' } } })), 'bastion → prod-mysql:3306');
  assert.equal(hostOf(conn({ kind: 'mongodb', params: { uri: 'mongodb+srv://admin:s3cret@cluster0.mongodb.net/app?retryWrites=true' } })), 'cluster0.mongodb.net');
  assert.equal(hostOf(conn({ kind: 'custom', params: {} })), '');
});

test('rowWord: no check is "Not checked"; a fresh success is quiet Reachable with latency; a stale one is Not checked again', () => {
  const now = 10_000_000;
  assert.equal(rowWord(undefined, now, ago).word, 'Not checked');
  const ok = rowWord({ ok: true, latencyMs: 14.2, serverVersion: '8.0.36', at: now - 60_000 }, now, ago);
  assert.equal(ok.word, 'Reachable');
  assert.equal(ok.tone, '');
  assert.equal(ok.latency, '14 ms');
  assert.equal(ok.tip, `Last checked at ${now - 60_000} · 8.0.36`);
  const stale = rowWord({ ok: true, latencyMs: 14, at: now - CHECK_FRESH_MS - 1 }, now, ago);
  assert.equal(stale.word, 'Not checked');
  assert.equal(stale.tip, `Last checked at ${now - CHECK_FRESH_MS - 1}`);
});

test('rowWord: a failure is Can’t connect with a short reason; an auth failure is Needs sign-in — whatever its age', () => {
  const now = 10_000_000;
  const err = rowWord({ ok: false, message: 'dial tcp 10.0.0.4:3306: connect: connection refused', at: now - 5 * 86_400_000 }, now, ago);
  assert.equal(err.word, 'Can’t connect');
  assert.equal(err.tone, 'danger');
  assert.ok(err.reason && err.reason.length <= 60);
  assert.equal(rowWord({ ok: false, message: "Access denied for user 'app'@'10.0.0.1' (using password: YES)", at: now }, now, ago).word, 'Needs sign-in');
  assert.equal(shortReason(''), null);
});

test('sectionPath follows parents; matches searches name, kind, host and section path', () => {
  const secs = [sec('p', 'PLATFORM'), sec('s', 'STG', 'p')];
  assert.equal(sectionPath(secs, 's'), 'PLATFORM / STG');
  const item = fromConnection(conn({ section_id: 's' }));
  const f = (q: string, kind = 'all', section: string | null = null) => matches(item, { q, kind, section }, secs);
  assert.ok(f('orders') && f('MYSQL') && f('db.internal') && f('platform / stg'));
  assert.ok(!f('postgres'));
  assert.ok(f('', 'mysql') && !f('', 'redis'));
  assert.ok(f('', 'all', 'p'), 'a parent section includes its sub-sections');
  assert.ok(!f('', 'all', ''), 'a filed row is not ungrouped');
});

test('groupItems: sections in tree order with their path, Ungrouped last; every row listed once', () => {
  const secs = [sec('b', 'B', null, 1), sec('a', 'A', null, 0), sec('a1', 'A1', 'a')];
  const items = [
    fromConnection(conn({ id: '1', name: 'z', section_id: 'a1' })),
    fromConnection(conn({ id: '2', name: 'y' })),
    fromCluster({ id: 'k', name: 'kafka', bootstrap_servers: 'b1:9092,b2:9092', section_id: 'b', environment: 'dev', read_only: false } as BrokerCluster),
  ];
  const g = groupItems(items, secs, false);
  assert.deepEqual(g.map((x) => x.label), ['A', 'A / A1', 'B', 'Ungrouped']);
  assert.equal(g[2].items[0].host, 'b1:9092');
  assert.deepEqual(groupItems(items, secs, true).map((x) => x.label), ['A / A1', 'B', 'Ungrouped'], 'narrowed: empty sections drop out');
  assert.deepEqual(groupItems(items, [], false).map((x) => x.label), [null], 'no sections: one heading-less group');
  const all = groupItems(items, secs, false).flatMap((x) => x.items.map((i) => i.id));
  assert.deepEqual([...all].sort(), ['1', '2', 'k']);
});

test('groupItems: connected items sort first within every group and groups with connected items sort first preserving tree order', () => {
  const secs = [sec('a', 'A', null, 0), sec('a1', 'A1', 'a'), sec('b', 'B', null, 1), sec('c', 'C', null, 2)];
  const items = [
    fromConnection(conn({ id: 'a-off', name: 'alpha', section_id: 'a' })),
    fromConnection(conn({ id: 'b-off', name: 'aardvark', section_id: 'b' })),
    fromConnection(conn({ id: 'b-on2', name: 'zeta', section_id: 'b' })),
    fromConnection(conn({ id: 'b-on1', name: 'beta', section_id: 'b' })),
    fromConnection(conn({ id: 'a1-on', name: 'child-live', section_id: 'a1' })),
    fromConnection(conn({ id: 'c-off', name: 'charlie', section_id: 'c' })),
    fromConnection(conn({ id: 'u-on', name: 'ungrouped-live' })),
    fromConnection(conn({ id: 'u-off', name: 'aa-ungrouped-off' })),
  ];
  const connected = new Set(['b-on1', 'b-on2', 'a1-on', 'u-on']);
  const groups = groupItems(items, secs, false, (i) => connected.has(i.id));
  assert.deepEqual(
    groups.map((g) => g.label),
    ['A / A1', 'B', 'Ungrouped', 'A', 'C'],
    'groups with connected items come first in tree order (including Ungrouped), then non-connected groups in tree order',
  );
  assert.deepEqual(
    groups.find((g) => g.label === 'B')!.items.map((i) => i.id),
    ['b-on1', 'b-on2', 'b-off'],
    'connected rows sort alphabetically before non-connected rows inside a group',
  );
  assert.deepEqual(
    groups.find((g) => g.label === 'Ungrouped')!.items.map((i) => i.id),
    ['u-on', 'u-off'],
  );
  // Plain list (no sections) also puts connected first.
  const flat = groupItems(items, [], false, (i) => connected.has(i.id));
  assert.deepEqual(
    flat[0].items.slice(0, 4).map((i) => i.id),
    ['b-on1', 'a1-on', 'u-on', 'b-on2'],
  );
});

test('liveRowWord prefers live open workbench state over missing/stale check', () => {
  const now = 10_000_000;
  const liveDb = liveRowWord('connected', 18.6, undefined, now, ago);
  assert.equal(liveDb.word, 'Connected');
  assert.equal(liveDb.tone, 'success');
  assert.equal(liveDb.latency, '19 ms');

  const liveSsh = liveRowWord('connected', null, undefined, now, ago);
  assert.equal(liveSsh.word, 'Connected');
  assert.equal(liveSsh.tone, 'success');
  assert.equal(liveSsh.latency, null);

  const connecting = liveRowWord('connecting', null, undefined, now, ago);
  assert.equal(connecting.word, 'Connecting…');
  assert.equal(connecting.tone, '');

  const fallback = liveRowWord(null, null, undefined, now, ago);
  assert.equal(fallback.word, 'Not checked');

  // A closed tab with a fresh check says calm Reachable, never green Connected.
  const closedChecked = liveRowWord(null, null, { ok: true, latencyMs: 22, at: now - 5_000 }, now, ago);
  assert.equal(closedChecked.word, 'Reachable');
  assert.equal(closedChecked.tone, '');
  assert.equal(closedChecked.latency, '22 ms');
});
