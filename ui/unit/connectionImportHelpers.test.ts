import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildSavedConnectionIndex,
  computeSelectionSummary,
  defaultImportEnvironment,
  describeEndpointChange,
  matchUniqueTarget,
  reconcileImportResults,
} from '../src/modules/connections/importHelpers.ts';
import type { Connection, ConnectionSection, ParsedConnection } from '../src/lib/api/types';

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
  assert.deepEqual(outcomes.get(0), { status: 'created' });
  assert.deepEqual(outcomes.get(1), { status: 'failed', error: 'import target kind does not match' });
  assert.deepEqual(outcomes.get(2), { status: 'created' });
});

test('an imported row named or hosted like prod starts as Production (C-455)', () => {
  assert.equal(defaultImportEnvironment(parsed({ name: 'orders-prod' })), 'prod');
  assert.equal(defaultImportEnvironment(parsed({ name: 'orders', params: { host: 'db.prd.internal' } })), 'prod');
  assert.equal(defaultImportEnvironment(parsed({ name: 'orders', params: { conn_string: 'mongodb://app@mongo.live.example/db' } })), 'prod');
  assert.equal(defaultImportEnvironment(parsed({ name: 'products-staging', params: { host: 'reproduce.local' } })), 'dev');
});
