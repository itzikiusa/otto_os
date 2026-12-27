import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  brokerClusterToTarget,
  buildImportItem,
  buildSavedConnectionIndex,
  computeSelectionSummary,
  defaultImportEnvironment,
  describeEndpointChange,
  folderSections,
  matchUniqueTarget,
  reconcileImportResults,
  stillNeedsPassword,
  summarizeParams,
} from '../src/modules/connections/importHelpers.ts';
import type { BrokerCluster, Connection, ConnectionSection, ParsedConnection } from '../src/lib/api/types';

const conn = (over: Partial<Connection>): Connection => ({
  id: 'c1',
  workspace_id: null,
  name: 'app-db',
  kind: 'mysql',
  params: { host: 'old.internal', port: 3306, user: 'app', db: 'main' },
  secret_ref: null,
  first_command: null,
  section_id: null,
  environment: 'dev',
  read_only: false,
  created_by: 'u1',
  created_at: '2026-01-01T00:00:00Z',
  ...over,
});

const parsed = (over: Partial<ParsedConnection>): ParsedConnection => ({
  source: 'dbeaver',
  name: 'app-db',
  kind: 'mysql',
  params: { host: 'new.internal', port: 3306, user: 'app', db: 'main' },
  supported: true,
  needs_password: true,
  note: null,
  ...over,
});

const sec = (id: string, name: string, parent_id: string | null = null): ConnectionSection => ({
  id,
  workspace_id: 'w1',
  parent_id,
  name,
  position: 0,
  scope: 'connections',
  created_by: 'u1',
  created_at: '2026-01-01T00:00:00Z',
});

test('buildSavedConnectionIndex matches unique (kind, name) and ignores ambiguous duplicates', () => {
  const saved = [
    conn({ id: 'c1', name: 'orders', kind: 'mysql', environment: 'staging' }),
    conn({ id: 'c2', name: 'dup', kind: 'mysql', environment: 'dev' }),
    conn({ id: 'c3', name: 'dup', kind: 'mysql', environment: 'prod' }),
    conn({ id: 'c4', name: 'dup', kind: 'postgres', environment: 'dev' }),
  ];
  const idx = buildSavedConnectionIndex(saved);
  assert.equal(matchUniqueTarget(idx, parsed({ name: 'orders', kind: 'mysql' })), 'c1');
  assert.equal(matchUniqueTarget(idx, parsed({ name: 'dup', kind: 'mysql' })), '');
  assert.equal(matchUniqueTarget(idx, parsed({ name: 'dup', kind: 'postgres' })), 'c4');
  assert.equal(idx.byKind.get('mysql')?.length, 3);
  assert.equal(idx.byKind.get('redis'), undefined);
});

test('describeEndpointChange surfaces target env, section, and endpoint diff before import', () => {
  const sections = [sec('s1', 'Platform'), sec('s2', 'Prod', 's1')];
  const paths = new Map([
    ['s1', 'Platform'],
    ['s2', 'Platform / Prod'],
  ]);
  const target = conn({
    id: 'prod-1',
    name: 'orders',
    environment: 'prod',
    section_id: 's2',
    params: { host: 'prod-1.internal', port: 3306, user: 'ro', db: 'orders' },
  });
  const imp = parsed({
    name: 'orders',
    params: { host: 'prod-2.internal', port: 3307, user: 'ro', db: 'orders' },
  });
  const preview = describeEndpointChange(target, imp, 's1', paths, sections);
  assert.equal(preview.envLabel, 'Production');
  assert.equal(preview.currentSection, 'Platform / Prod');
  assert.equal(preview.nextSection, 'Platform');
  assert.equal(preview.sectionChanged, true);
  assert.equal(preview.endpointChanged, true);
  assert.equal(preview.currentEndpoint, 'ro@prod-1.internal:3306 / orders');
  assert.equal(preview.nextEndpoint, 'ro@prod-2.internal:3307 / orders');
});

test('computeSelectionSummary reports hidden selections when filtered', () => {
  const rows = [
    parsed({ name: 'a', supported: true }),
    parsed({ name: 'b', supported: true }),
    parsed({ name: 'c', supported: false }),
    parsed({ name: 'd', supported: true }),
  ];
  const keep = [true, true, false, false];
  // Filter shows only index 1 and 3 ('b' is selected, 'a' is hidden and selected).
  const summary = computeSelectionSummary(rows, keep, [1, 3]);
  assert.equal(summary.selectableCount, 3);
  assert.equal(summary.selectedCount, 2);
  assert.equal(summary.visibleSelectableCount, 2);
  assert.equal(summary.visibleSelectedCount, 1);
  assert.equal(summary.hiddenSelectedCount, 1);
  assert.equal(summary.allVisibleSelected, false);
});

test('reconcileImportResults keeps failed rows with inline reasons and marks successes', () => {
  const rows = [
    parsed({ name: 'ok-1', kind: 'mysql' }),
    parsed({ name: 'bad-1', kind: 'postgres' }),
    parsed({ name: 'ok-2', kind: 'mysql' }),
  ];
  const outcomes = reconcileImportResults(
    rows,
    [0, 1, 2],
    ['create', 'update', 'create'],
    {
      created: [conn({ id: 'new-1', name: 'ok-1', kind: 'mysql' }), conn({ id: 'new-2', name: 'ok-2', kind: 'mysql' })],
      updated: [],
      skipped: [],
      failed: [{ name: 'bad-1', error: 'import target kind does not match' }],
    },
  );
  assert.equal(outcomes.get(0)?.status, 'created');
  assert.equal(outcomes.get(0)?.conn?.id, 'new-1');
  assert.deepEqual(outcomes.get(1), { status: 'failed', error: 'import target kind does not match' });
  assert.equal(outcomes.get(2)?.conn?.id, 'new-2');
});

test('an imported row named or hosted like prod starts as Production (C-455)', () => {
  assert.equal(defaultImportEnvironment(parsed({ name: 'orders-prod' })), 'prod');
  assert.equal(defaultImportEnvironment(parsed({ name: 'orders', params: { host: 'db.prd.internal' } })), 'prod');
  assert.equal(defaultImportEnvironment(parsed({ name: 'orders', params: { conn_string: 'mongodb://app@mongo.live.example/db' } })), 'prod');
  assert.equal(defaultImportEnvironment(parsed({ name: 'products-staging', params: { host: 'reproduce.local' } })), 'dev');
});

test('Update keeps the target profile name; a create carries the saved password only when kept (C-466, C-458)', () => {
  const row = { ...parsed({ name: 'localhost', saved_password: 'AB12', read_only: true }), kind: 'mysql' as const };
  const target = conn({ id: 't1', name: 'orders-prod' });
  const upd = buildImportItem(row, 'update', { target, environment: 'dev', savePassword: true });
  assert.equal(upd.name, 'orders-prod');
  assert.equal(upd.target_id, 't1');
  assert.equal(upd.saved_password, undefined);
  const made = buildImportItem(row, 'create', { environment: 'prod', savePassword: true, sectionId: 's9' });
  assert.deepEqual(
    { name: made.name, env: made.environment, pw: made.saved_password, ro: made.read_only, sec: made.section_id },
    { name: 'localhost', env: 'prod', pw: 'AB12', ro: true, sec: 's9' },
  );
  assert.equal(buildImportItem(row, 'create', { environment: 'dev', savePassword: false }).saved_password, undefined);
});

test('an update result is matched by target id even though it keeps the target name (C-466)', () => {
  const rows = [parsed({ name: 'localhost' })];
  const outcomes = reconcileImportResults(rows, [0], ['update'], {
    created: [], updated: [conn({ id: 't1', name: 'orders-prod' })], skipped: [], failed: [],
  }, ['t1']);
  assert.equal(outcomes.get(0)?.status, 'updated');
});

test('a row still needs a password when none is saved or the person declines to save it (C-469)', () => {
  assert.equal(stillNeedsPassword(parsed({ needs_password: false, saved_password: 'AB' }), true), false);
  assert.equal(stillNeedsPassword(parsed({ needs_password: false, saved_password: 'AB' }), false), true);
  assert.equal(stillNeedsPassword(parsed({ needs_password: true }), true), true);
  assert.equal(stillNeedsPassword(parsed({ needs_password: false }), true), false);
});

test('source folders resolve to existing sections and create only the missing ones, nested (C-468)', async () => {
  const sections = [sec('root', 'Imported'), sec('prod', 'Prod', 'root'), sec('other-eu', 'EU', 'other')];
  const made: [string, string | null][] = [];
  const map = await folderSections(['Prod/EU', 'Prod', 'Prod/EU', '', 'Dev'], sections, 'root', async (name, parent) => {
    made.push([name, parent]);
    return sec(`new-${name}`, name, parent);
  });
  assert.deepEqual(made, [['EU', 'prod'], ['Dev', 'root']]);
  assert.deepEqual([...map], [['Prod/EU', 'new-EU'], ['Prod', 'prod'], ['Dev', 'new-Dev']]);
});

test('an Otto export row keeps its own environment (C-456)', () => {
  assert.equal(defaultImportEnvironment(parsed({ name: 'orders-prod', environment: 'staging' })), 'staging');
});

test('Kafka clusters index, summarize, carry optional SR password, and reconcile through import', () => {
  const cluster: BrokerCluster = {
    id: 'k1',
    workspace_id: null,
    name: 'events-prod',
    bootstrap_servers: 'b1.prod:9092,b2.prod:9092',
    security_protocol: 'sasl_ssl',
    sasl_mechanism: 'scram_sha_256',
    sasl_username: 'ops',
    has_sasl_password: true,
    tls_skip_verify: false,
    schema_registry_url: 'https://sr.prod:8081',
    schema_registry_username: 'sr-user',
    has_sr_password: true,
    metrics_url: null,
    color: '#ff5f57',
    ssh: { host: 'bastion.prod', port: 22, user: 'jump' },
    section_id: null,
    environment: 'prod',
    read_only: true,
    created_by: 'u1',
    created_at: '2026-01-01T00:00:00Z',
  };
  const target = brokerClusterToTarget(cluster);
  const idx = buildSavedConnectionIndex([conn({ id: 'c1', name: 'events-prod', kind: 'mysql' }), target]);
  const kafkaRow = {
    source: 'otto' as const,
    name: 'events-prod',
    kind: 'kafka' as const,
    params: {
      bootstrap_servers: 'b1.prod:9092,b2.prod:9092',
      security_protocol: 'sasl_ssl',
      sasl_username: 'ops',
      ssh: { host: 'bastion.prod', port: 22, user: 'jump' },
    },
    supported: true,
    needs_password: false,
    saved_password: 'AABB',
    saved_sr_password: 'CCDD',
    read_only: true,
  };
  assert.equal(matchUniqueTarget(idx, kafkaRow), 'k1');
  assert.equal(summarizeParams('kafka', kafkaRow.params), 'bastion.prod → ops@b1.prod:9092,b2.prod:9092');
  assert.equal(defaultImportEnvironment(kafkaRow), 'prod');
  assert.equal(stillNeedsPassword(kafkaRow, true), false);
  assert.equal(stillNeedsPassword(kafkaRow, false), true);

  const createdWithPw = buildImportItem(kafkaRow, 'create', { environment: 'prod', savePassword: true });
  assert.equal(createdWithPw.saved_password, 'AABB');
  assert.equal(createdWithPw.saved_sr_password, 'CCDD');
  const createdNoPw = buildImportItem(kafkaRow, 'create', { environment: 'prod', savePassword: false });
  assert.equal(createdNoPw.saved_password, undefined);
  assert.equal(createdNoPw.saved_sr_password, undefined);
  const updated = buildImportItem(kafkaRow, 'update', { target, environment: 'dev', savePassword: true });
  assert.equal(updated.target_id, 'k1');
  assert.equal(updated.saved_password, undefined);
  assert.equal(updated.saved_sr_password, undefined);

  const outcomes = reconcileImportResults([kafkaRow], [0], ['create'], {
    created: [],
    updated: [],
    skipped: [],
    failed: [],
    created_clusters: [{ ...cluster, id: 'k-new' }],
  });
  assert.equal(outcomes.get(0)?.status, 'created');
  assert.equal(outcomes.get(0)?.cluster?.id, 'k-new');
});
