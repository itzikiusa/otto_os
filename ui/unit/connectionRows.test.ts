import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  groupItems, directoryGroups, recentIds, hostOf, liveRowWord, matches, rankItems, resolveActiveSearchItem, rowWord, scoreMatch, sectionPath, shortReason, stepSearchSelection, fromConnection, fromCluster, CHECK_FRESH_MS,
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

test('deeply nested connections retain every ancestor in paths, search and filters', () => {
  const sections = Array.from({ length: 21 }, (_, i) =>
    sec(String(i), i ? `Level ${i}` : 'Warehouse', i ? String(i - 1) : null));
  const item = fromConnection(conn({ section_id: '20' }));
  const path = sections.map(s => s.name).join(' / ');
  assert.equal(sectionPath(sections, '20'), path);
  assert.equal(groupItems([item], sections, true)[0].label, path);
  assert.deepEqual(rankItems([item], { q: 'warehouse', kind: 'all', section: null }, sections), [item]);
  assert.deepEqual(rankItems([item], { q: '', kind: 'all', section: '0' }, sections), [item]);
});

test('section walks stop at a repeated ancestor', () => {
  const sections = [sec('a', 'A', 'b'), sec('b', 'B', 'a')];
  assert.equal(sectionPath(sections, 'a'), 'B / A');
  assert.equal(matches(fromConnection(conn({ section_id: 'a' })), { q: '', kind: 'all', section: 'other' }, sections), false);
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

test('fuzzy search matches across punctuation/separators, abbreviations, and fields ordered by closest match', () => {
  const secs = [sec('ams', 'AMS'), sec('ams-p', 'PROD', 'ams'), sec('mga', 'MGA')];
  const items = [
    fromConnection(conn({ id: 'exact', name: 'ams - prod', environment: 'prod', section_id: 'ams-p' })),
    fromConnection(conn({ id: 'long', name: 'ams - prod - analytics - replica', environment: 'prod', section_id: 'ams-p' })),
    fromConnection(conn({ id: 'rev', name: 'prod - ams', environment: 'prod', section_id: 'ams-p' })),
    fromConnection(conn({ id: 'env', name: 'ams-orders', environment: 'prod', section_id: 'ams' })),
    fromConnection(conn({ id: 'sec-only', name: 'billing-db', environment: 'dev', section_id: 'ams-p' })),
    fromConnection(conn({ id: 'wrong', name: 'mga - prod', environment: 'prod', section_id: 'mga' })),
    fromConnection(conn({ id: 'wrong2', name: 'ams - stg', environment: 'staging', section_id: 'ams' })),
    fromConnection(conn({ id: 'ch', name: 'telemetry', kind: 'clickhouse', params: { host: 'ch-eu-1.internal', port: 8123 } })),
  ];

  // "ams prod" finds "ams - prod" first, then longer prefix, reversed order, name+env, section-only; excludes non-matches.
  const ranked = rankItems(items, { q: 'ams prod', kind: 'all', section: null }, secs);
  assert.deepEqual(
    ranked.map((i) => i.id),
    ['exact', 'long', 'rev', 'env', 'sec-only'],
  );

  // Single-token fuzzy subsequence ("amsprd") also finds "ams - prod" ahead of longer names.
  const sub = rankItems(items, { q: 'amsprd', kind: 'all', section: null }, secs);
  assert.equal(sub[0].id, 'exact');
  assert.ok(!sub.some((i) => i.id === 'wrong' || i.id === 'wrong2'));

  // Acronym / initials ("ch") matches ClickHouse without polluting unrelated rows.
  const chHits = rankItems(items, { q: 'ch', kind: 'all', section: null }, secs);
  assert.deepEqual(chHits.map((i) => i.id), ['ch']);

  // Typing "ams - prod" scores exact raw match higher than "ams - prod - analytics - replica".
  const sExact = scoreMatch(items[0], { q: 'ams - prod', kind: 'all', section: null }, secs)!;
  const sLong = scoreMatch(items[1], { q: 'ams - prod', kind: 'all', section: null }, secs)!;
  assert.ok(sExact > sLong);
});

test('search selection stays pinned to connection ID when ranked results reorder', () => {
  const items = [
    fromConnection(conn({ id: 'c1', name: 'alpha' })),
    fromConnection(conn({ id: 'c2', name: 'beta' })),
    fromConnection(conn({ id: 'c3', name: 'gamma' })),
  ];
  let activeId = stepSearchSelection(items, null, 1);
  assert.equal(activeId, 'c2');
  assert.equal(resolveActiveSearchItem(items, activeId)?.id, 'c2');

  // Reorder rows while keeping the same count: selection must follow ID 'c2', not index 1.
  const reordered = [items[2], items[0], items[1]];
  assert.equal(resolveActiveSearchItem(reordered, activeId)?.id, 'c2');
  // Stepping up from 'c2' (now at index 2) moves to 'c1' (index 1).
  activeId = stepSearchSelection(reordered, activeId, -1);
  assert.equal(activeId, 'c1');
  // If selected ID disappears from filtered results, fall back to first match.
  assert.equal(resolveActiveSearchItem([items[0], items[2]], 'c2')?.id, 'c1');
});

test('pins are unique, precede connected sections, and leave each original folder intact', () => {
  const sections = [sec('alpha', 'Alpha'), sec('beta', 'Beta')];
  const items = [
    fromConnection(conn({ id: 'one', name: 'Warehouse', section_id: 'alpha', pinned: true })),
    fromConnection(conn({ id: 'two', name: 'Live', section_id: 'beta' })),
    fromConnection(conn({ id: 'three', name: 'Accounts', pinned: true })),
  ];
  const groups = groupItems(items, sections, false, i => i.id === 'two');
  assert.deepEqual(groups.map(g => g.label), ['Pinned', 'Beta', 'Alpha']);
  assert.deepEqual(groups.flatMap(g => g.items.map(i => i.id)), ['three', 'one', 'two']);
  assert.equal(groups[2].allPinned, true);
  assert.equal(groups[0].items[1].sectionId, 'alpha');
  const filtered = rankItems(items, { q: '', kind: 'all', section: 'alpha' }, sections);
  assert.deepEqual(groupItems(filtered, sections, true).map(g => g.label), ['Pinned']);
  assert.deepEqual(groupItems(items, [], false).map(g => g.label), ['Pinned', 'Other connections']);
  assert.deepEqual(groupItems(items, [], false, undefined, () => true).map(g => g.label), ['Pinned']);
  assert.deepEqual(groupItems(items, [], false, undefined, () => false).map(g => g.label), [null]);
});

test('address searches keep IP octets and ports together, including behind a tunnel', () => {
  const rows = [
    ['a', '10.0.0.1', 3306], ['b', '10.0.0.11', 33060], ['c', '10.0.0.1', 33060],
    ['d', 'orders.example.com', 3306], ['e', 'orders.example.com', 33060],
  ].map(([id, host, port]) => fromConnection(conn({
    id: String(id), environment: 'prod', params: { host, port, ssh: { host: 'bastion' } },
  })));
  const search = (q: string) => rankItems(rows, { q, section: null, kind: 'all' }, []).map(i => i.id);
  assert.deepEqual(search('prod 10.0.0.1:3306'), ['a']);
  assert.deepEqual(search('10.0.0.1'), ['a', 'c']);
  assert.deepEqual(search('ORDERS.example.com:3306'), ['d']);
  assert.deepEqual(search('10.0.0.11:3306'), []);
});

test('database names, engine abbreviations and environment can be combined', () => {
  const find = (params: Connection['params']) => matches(
    fromConnection(conn({ kind: 'postgres', environment: 'staging', params })),
    { q: 'pg stg ledger', kind: 'all', section: null }, [],
  );
  assert.ok(find({ database: 'ledger' }));
  assert.ok(find({ db: 'ledger' }));
  assert.equal(find({ user: 'ledger' }), false);
  assert.equal(find({ db: ['ledger'] }), false);
});

test('stg matches staging but never the middle of PostgreSQL or unrelated production hosts', () => {
  const items = ['dev', 'staging', 'prod'].map(environment => fromConnection(conn({
    kind: 'postgres', environment: environment as Connection['environment'], params: { host: 'postgres.example' },
  })));
  assert.deepEqual(rankItems(items, { q: 'stg', kind: 'all', section: null }, []), [items[1]]);
});

test('library keeps pins in place and snapshots recent order separately', () => {
  const items = Array.from({ length: 8 }, (_, n) => fromConnection(conn({
    id: String(n), name: String(n), last_opened_at: `2026-01-0${n + 1}T10:00:00Z`,
  })));
  items[7].conn!.pinned = true;
  const recent = recentIds(items);
  const groups = directoryGroups(items, [], 'library', false, false, null);
  assert.deepEqual(groups.map(g => g.items.map(i => i.id)), [['0', '1', '2', '3', '4', '5', '6', '7']]);
  const sorted = directoryGroups(items, [], 'pinned', false, false, { column: 'name', descending: true });
  assert.deepEqual(sorted[0].items.map(i => i.id), recent);
  items[2].lastOpened = '2026-02-01T00:00:00Z';
  assert.equal(recent[0], '7');
  assert.equal(recentIds(items)[0], '2');
});

test('a fuzzy hit on a common folder cannot flood direct AMS results', () => {
  const sections = [sec('root', 'Platform'), sec('service', 'Services', 'root')];
  const rows = ['AMS Billing', 'London Billing'].map(name => fromConnection(conn({ id: name, name, section_id: 'service' })));
  assert.deepEqual(rankItems(rows, { q: 'AMS', kind: 'all', section: null }, sections), [rows[0]]);
});
