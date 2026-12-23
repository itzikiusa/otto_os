import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  byLastUsed, groupItems, directoryGroups, recentIds, rowLine, spanText, targetText, usedText, hostOf, liveRowWord, matches, rankItems, resolveActiveSearchItem, rowWord, scoreMatch, sectionPath, shortReason, stepSearchSelection, fromConnection, fromCluster, CHECK_FRESH_MS,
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
  assert.equal(groups[2].listedAbove, true);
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

test('one list: open rows first, then pinned, then sections in their own order, and nothing twice', () => {
  // The saved position decides, not the name and not the order they arrive in.
  const sections = [sec('e', 'Empty', null, 1), sec('p', 'Platform', null, 0)];
  const items = [
    fromConnection(conn({ id: 'orders', name: 'orders-db', section_id: 'p', pinned: true })),
    fromConnection(conn({ id: 'bastion', name: 'bastion', kind: 'ssh', section_id: 'p' })),
    fromConnection(conn({ id: 'events', name: 'events', pinned: true })),
    fromConnection(conn({ id: 'edge', name: 'edge-01', kind: 'ssh' })),
  ];
  const open = new Set(['orders', 'bastion']);
  const groups = directoryGroups(items, sections, { narrowed: false, flat: false, order: null, isOpen: (i) => open.has(i.id) });
  assert.deepEqual(groups.map((g) => [g.label, g.items.map((i) => i.id)]), [
    ['Open now', ['bastion', 'orders']],
    ['Pinned', ['events']],
    ['Platform', []],
    ['Empty', []],
    ['Ungrouped', ['edge']],
  ]);
  assert.deepEqual(groups.map((g) => !!g.listedAbove), [false, false, true, false, false], 'a section whose rows are above is not called empty');
});

test('sorted by last use the list is flat, and the never used come last by name', () => {
  const items = ['b', 'a', 'd', 'c'].map((id) => fromConnection(conn({ id, name: id, last_opened_at: { a: '2026-01-02T00:00:00Z', b: '2026-01-03T00:00:00Z' }[id] })));
  const sorted = byLastUsed(items, recentIds(items));
  assert.deepEqual(sorted.map((i) => i.id), ['b', 'a', 'c', 'd']);
  const groups = directoryGroups(sorted, [sec('p', 'P')], { narrowed: false, flat: true, order: { column: 'used', descending: false } });
  assert.deepEqual(groups.map((g) => [g.label, g.items.map((i) => i.id)]), [[null, ['b', 'a', 'c', 'd']]]);
});

test('targetText names the engine and the database, host or broker count', () => {
  assert.equal(targetText(fromConnection(conn({ params: { host: 'db.internal', database: 'shop' } }))), 'MySQL, shop');
  assert.equal(targetText(fromConnection(conn({}))), 'MySQL, db.internal:3306');
  assert.equal(targetText(fromConnection(conn({ kind: 'ssh', params: { host: 'bastion.internal' } }))), 'SSH, bastion.internal');
  const cluster = (servers: string) => fromCluster({ id: 'k', name: 'kafka', bootstrap_servers: servers, environment: 'dev', read_only: false } as BrokerCluster);
  assert.equal(targetText(cluster('b1:9092, b2:9092,b3:9092')), 'Kafka, 3 brokers');
  assert.equal(targetText(cluster('b1:9092')), 'Kafka, 1 broker');
});

test('usedText counts calendar days; spanText is short', () => {
  const now = new Date(2026, 11, 22, 9, 0).getTime();
  const at = (...d: [number, number, number, number, number]) => new Date(...d).toISOString();
  assert.equal(usedText(null, now), 'Never used');
  assert.equal(usedText('not a date', now), 'Never used');
  assert.equal(usedText(at(2026, 11, 22, 9, 0), now), 'Used just now');
  assert.equal(usedText(at(2026, 11, 22, 8, 46), now), 'Used 14 min ago');
  assert.equal(usedText(at(2026, 11, 22, 1, 0), now), 'Used 8 h ago');
  assert.equal(usedText(at(2026, 11, 21, 23, 50), now), 'Used yesterday', 'ten hours ago, but the day before');
  assert.match(usedText(at(2026, 11, 18, 9, 0), now), /^Used .*18/);
  assert.match(usedText(at(2025, 11, 18, 9, 0), now), /2025/);
  assert.deepEqual([30_000, 14 * 60_000, 3 * 3_600_000, 50 * 3_600_000, NaN].map(spanText), ['', '14 min', '3 h', '2 days', '']);
});

test('rowLine: what is open, why the last test failed, else when it was last used', () => {
  const now = Date.parse('2026-01-10T12:00:00Z');
  const row = { opened: false, drafts: 0, lastOpened: null as string | null };
  const failedCheck = { ok: false, message: 'timeout', at: now - 60_000 };
  assert.deepEqual(rowLine(null, row, now), { text: 'Testing…', tone: '' });
  assert.deepEqual(rowLine(rowWord(failedCheck, now, ago), { ...row, check: failedCheck }, now), { text: 'Last test failed: timeout', tone: 'bad' });
  assert.deepEqual(rowLine(rowWord(undefined, now, ago), row, now), { text: 'Never used', tone: '' });
  const connected = liveRowWord('connected', 12, undefined, now, ago);
  assert.deepEqual(rowLine(connected, { ...row, opened: true, drafts: 1 }, now), { text: 'Connected, 1 draft', tone: 'live' });
  assert.deepEqual(rowLine(connected, { ...row, opened: true, since: now - 14 * 60_000 }, now), { text: 'Connected 14 min', tone: 'live' });
  assert.deepEqual(rowLine(rowWord(undefined, now, ago), { ...row, opened: true }, now), { text: 'Open', tone: '' }, 'a tab restored but not dialed yet');
  // A test you ran shows its result; the check an open leaves behind does not hide "Used …".
  const good = { ok: true, latencyMs: 14, at: now - 60_000 };
  assert.deepEqual(rowLine(rowWord(good, now, ago), { ...row, check: good }, now), { text: 'Reachable, 14 ms', tone: 'live' });
  assert.equal(rowLine(rowWord(good, now, ago), { ...row, check: good, lastOpened: new Date(now - 62_000).toISOString() }, now).text, 'Used 1 min ago');
});

test('pins lead a sorted list and last use is a snapshot', () => {
  const items = Array.from({ length: 8 }, (_, n) => fromConnection(conn({
    id: String(n), name: String(n), last_opened_at: `2026-01-0${n + 1}T10:00:00Z`,
  })));
  items[7].conn!.pinned = true;
  const recent = recentIds(items);
  const groups = directoryGroups(items, [], { narrowed: false, flat: false, order: null });
  assert.deepEqual(groups.map(g => g.items.map(i => i.id)), [['7'], ['0', '1', '2', '3', '4', '5', '6']]);
  const sorted = directoryGroups(items, [], { narrowed: false, flat: true, order: { column: 'name', descending: true } });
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
