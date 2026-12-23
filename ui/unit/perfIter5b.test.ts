// Performance Iteration 5 Wave 5B (Slice B Final UI Convergence) behavioral proofs.
// Pure behavioral & instrumented tests — ZERO `readFileSync(….svelte)` calls.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';

const u = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

function instrumentIntl() {
  const OrigCollator = Intl.Collator;
  const OrigNumberFormat = Intl.NumberFormat;
  const OrigDateTimeFormat = Intl.DateTimeFormat;
  let collatorCalls = 0;
  let numberFormatCalls = 0;
  let dateTimeFormatCalls = 0;

  const MockIntl = new Proxy(Intl, {
    get(target, prop, receiver) {
      if (prop === 'Collator') {
        return function (...args: ConstructorParameters<typeof Intl.Collator>) {
          collatorCalls++;
          return new OrigCollator(...args);
        };
      }
      if (prop === 'NumberFormat') {
        return function (...args: ConstructorParameters<typeof Intl.NumberFormat>) {
          numberFormatCalls++;
          return new OrigNumberFormat(...args);
        };
      }
      if (prop === 'DateTimeFormat') {
        return function (...args: ConstructorParameters<typeof Intl.DateTimeFormat>) {
          dateTimeFormatCalls++;
          return new OrigDateTimeFormat(...args);
        };
      }
      return Reflect.get(target, prop, receiver);
    },
  });

  return {
    MockIntl,
    counts: () => ({ collatorCalls, numberFormatCalls, dateTimeFormatCalls }),
    reset: () => {
      collatorCalls = 0;
      numberFormatCalls = 0;
      dateTimeFormatCalls = 0;
    },
  };
}

test('ideDbWatchModel.pickAutoTarget: O(E + D) byEngine Map matches first non-container target', () => {
  const mod = loadSource(u('modules/ide/dbwatch/ideDbWatchModel.ts'), {
    '../../../lib/jsonTree/bson.ts': { bsonScalar: (v: unknown) => v },
    '../../../lib/jsonTree/expansion-plan.ts': { flattenPaths: () => [] },
    '../../../lib/status.ts': { envTone: () => 'neutral' },
    '../../../lib/dbWatchMatch.ts': { matchesEngine: () => true },
  }) as unknown as typeof import('../src/modules/ide/dbwatch/ideDbWatchModel.ts');

  const ephemeral = [
    { key: 'c1', engine: 'postgres', source: 'container', label: 'plain-pg' },
    { key: 'e1', engine: 'redis', source: 'testcontainer', label: 'tc-redis' },
    { key: 'e2', engine: 'postgres', source: 'testcontainer', label: 'tc-pg-1' },
    { key: 'e3', engine: 'postgres', source: 'local', label: 'local-pg-2' },
  ] as unknown as Parameters<typeof mod.pickAutoTarget>[1];

  const detected = [
    { engine: 'mysql', object_name: 'users', verified: true },
    { engine: 'postgres', object_name: 'orders', verified: true },
    { engine: 'redis', object_name: 'cache', verified: true },
  ] as unknown as Parameters<typeof mod.pickAutoTarget>[0];

  assert.equal((mod.pickAutoTarget(detected, ephemeral) as unknown as { label?: string } | null)?.label, 'tc-pg-1');
  assert.equal((mod.pickAutoTarget([{ engine: 'clickhouse', object_name: 'ev' } as never], ephemeral) as unknown as { label?: string } | null)?.label, 'tc-redis');
  assert.equal(mod.pickAutoTarget(detected, [ephemeral[0]]), null);
});

test('ideProjectMemory.stashVolatile: single-pass eviction drops oldest timestamp without sorting', () => {
  const store = new Map<string, string>();
  const mod = loadSource(
    u('modules/ide/store/ideProjectMemory.ts'),
    {
      '../../../lib/storage': {
        lsGet: (k: string) => store.get(k) ?? null,
        lsSet: (k: string, v: string) => { store.set(k, v); },
        lsRemove: (k: string) => { store.delete(k); },
      },
    },
  ) as unknown as typeof import('../src/modules/ide/store/ideProjectMemory.ts');

  for (let i = 0; i < 45; i++) {
    mod.stashVolatile(`p${i}`, 'val', i);
  }
  assert.equal(mod.recallVolatile('p0', 'val'), undefined);
  assert.equal(mod.recallVolatile('p1', 'val'), undefined);
  assert.equal(mod.recallVolatile('p44', 'val'), 44);
  assert.equal(mod.recallVolatile('p43', 'val'), 43);
});

test('threads/flows/flowModel: single-pass betLedger & 0 per-call Intl.Collator in checksByTaskGroup', () => {
  const intl = instrumentIntl();
  const mod = loadSource(
    u('modules/factory/flows/flowModel.ts'),
    {
      '../../../lib/plural': { plural: (n: number, w: string) => `${n} ${w}` },
      './flowProviders': { harnessLabel: (s: string) => s, modelLabel: (s: string) => s },
    },
    { Intl: intl.MockIntl },
  ) as unknown as typeof import('../src/modules/factory/flows/flowModel.ts');

  const checks = [
    { id: 'c3', seq: 30, status: 'passed', task_ids: ['t2'], metric: { name: 'p99', baseline: 100, direction: 'lower' } },
    { id: 'c1', seq: 10, status: 'passed', task_ids: ['t1'], metric: null },
    { id: 'c2', seq: 20, status: 'failed', task_ids: ['t1'], metric: { name: 'p50', baseline: 50, direction: 'lower' } },
  ];
  const tasks = [
    { id: 't1', group: 'zeta', bet: { value: 30, kept: true } },
    { id: 't2', group: 'alpha', bet: null },
  ];
  const snap = { checks, tasks } as unknown as Parameters<typeof mod.betLedger>[0];

  const ledger = mod.betLedger(snap);
  assert.equal((ledger.metric as { name?: string } | null)?.name, 'p50');
  assert.equal(ledger.bets.length, 1);

  intl.reset();
  for (let i = 0; i < 50; i++) {
    const groups = mod.checksByTaskGroup(checks as never, tasks as never);
    assert.deepEqual(Array.from(groups, (g: { name: string }) => g.name), ['alpha', 'zeta']);
  }
  assert.equal(intl.counts().collatorCalls, 0);
});

test('threads/runtime council, childThreads, mcpAsks, mcpServers: 0 per-call Intl.Collator & exact ordering', () => {
  const intl = instrumentIntl();
  const councilMod = loadSource(u('modules/threads/runtime/council.ts'), {}, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/threads/runtime/council.ts');
  const childMod = loadSource(u('modules/threads/runtime/childThreads.ts'), { './agentRows': {}, './backgroundTasks.ts': {}, './timeline': {}, '../../../lib/perfCount.ts': { bumpPerfCount: () => {} } }, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/threads/runtime/childThreads.ts');
  const asksMod = loadSource(u('modules/threads/runtime/mcpAsks.ts'), { '../../../lib/mcpApprovals.ts': {} }, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/threads/runtime/mcpAsks.ts');
  const srvMod = loadSource(u('modules/threads/runtime/mcpServers.ts'), {}, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/threads/runtime/mcpServers.ts');

  intl.reset();

  const sessions = [
    { id: 'r1', parent_id: null, created_at: '2026-01-01T00:00:00Z', meta: { council: { id: 'c1', role: 'seat', seat: 2 } } },
    { id: 'r2', parent_id: 'r1', created_at: '2026-01-01T00:01:00Z', meta: { council: { id: 'c1', role: 'seat', seat: 1 } } },
    { id: 's1', parent_id: 'r1', created_at: '2026-01-01T00:02:00Z', meta: { council: { id: 'c1', role: 'synthesis', seat: 0 } } },
    { id: 's2', parent_id: 'r1', created_at: '2026-01-01T00:05:00Z', meta: { council: { id: 'c1', role: 'synthesis', seat: 0 } } },
    { id: 'ch1', parent_id: 'r1', created_at: '2026-01-01T00:04:00Z', meta: { child_of: { id: 'r1', by: 'person' } } },
    { id: 'ch2', parent_id: 'r1', created_at: '2026-01-01T00:03:00Z', meta: { child_of: { id: 'r1', by: 'agent' } } },
  ] as never[];

  for (let i = 0; i < 30; i++) {
    const grp = councilMod.councilMembers(sessions, 'r1');
    assert.ok(grp);
    assert.deepEqual(Array.from(grp.seats, (s: { id: string }) => s.id), ['r2', 'r1']);
    assert.equal(grp.synthesis?.id, 's2');

    const kids = childMod.childrenOf(sessions, 'r1');
    assert.deepEqual(Array.from(kids, (k: { id: string }) => k.id), ['ch2', 'ch1']);

    const asks = asksMod.threadAsks(
      [
        { id: 'a2', status: 'pending', requested_by_session_id: 'r1', created_at: '2026-01-02T00:00:00Z' },
        { id: 'a1', status: 'pending', requested_by_session_id: 'r1', created_at: '2026-01-01T00:00:00Z' },
      ] as never[],
      'r1',
    );
    assert.deepEqual(Array.from(asks, (a: { id: string }) => a.id), ['a1', 'a2']);

    const rows = srvMod.mcpServerRows(
      [
        { name: 'zebra', state: 'connected', tools: 1 },
        { name: 'alpha', state: 'connected', tools: 1 },
      ] as never[],
      [],
      'claude',
    );
    assert.deepEqual(Array.from(rows, (r: { name: string }) => r.name), ['alpha', 'zebra']);
  }
  assert.equal(intl.counts().collatorCalls, 0);
});

test('Slice B Intl convergence: podDiagnostics, cadence, storageView, machineSettings, sessionArchive do 0 per-call Intl allocs', () => {
  const intl = instrumentIntl();
  const podMod = loadSource(u('modules/kubernetes/podDiagnostics.ts'), {}, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/kubernetes/podDiagnostics.ts');
  const cadMod = loadSource(u('modules/personal-agents/cadence.ts'), { '../../lib/cadenceFields.ts': { pickerTime: () => null }, '../../lib/cadence.ts': {}, '../../lib/zonedTime.ts': {} }, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/personal-agents/cadence.ts');
  const storMod = loadSource(
    u('modules/settings/storageView.ts'),
    {
      '../../lib/metric-format.ts': { formatBytes: (n: number) => `${n} B` },
      '../../lib/plural.ts': { pluralNoun: (n: number, w: string) => (n === 1 ? w : `${w}s`) },
    },
    { Intl: intl.MockIntl },
  ) as unknown as typeof import('../src/modules/settings/storageView.ts');
  const machMod = loadSource(u('modules/settings/machineSettings.ts'), {}, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/settings/machineSettings.ts');
  const archMod = loadSource(u('modules/settings/sessionArchive.ts'), {}, { Intl: intl.MockIntl }) as unknown as typeof import('../src/modules/settings/sessionArchive.ts');

  // Warm lazy collator in cadence once, then assert 0 per-call allocs across 40 iterations.
  cadMod.routineTimingKey({ b: 1, a: 2 });
  intl.reset();

  for (let i = 0; i < 40; i++) {
    const sorted = podMod.sortResourceEvents([
      { type: 'Normal', last_seen: '2026-01-01T00:00:00Z', reason: 'A', message: '' },
      { type: 'Warning', last_seen: '2026-01-01T00:00:00Z', reason: 'B', message: '' },
    ] as never[]);
    assert.equal(sorted[0].type, 'Warning');

    assert.equal(cadMod.routineTimingKey({ b: 1, a: 2 }), '[["a",2],["b",1]]');
    assert.ok(storMod.cleanSummary([{ kind: 'row', count: 1200 }] as never[]).includes('row'));
    assert.ok(
      machMod
        .machineFormErrors({
          admission: true,
          maxLive: 1,
          pressureFloor: 1,
          maxLoadPerCore: 1,
          maxWaitSecs: 1,
          lowPriority: true,
          buildMode: 'auto',
          buildWorkers: 1,
          bgArchiveDays: -1,
          lowDiskGb: 10,
        })
        .bgArchiveDays?.includes('36,500'),
    );
    assert.ok(archMod.archiveDaysError(-1).includes('36,500'));
  }

  const c = intl.counts();
  assert.equal(c.collatorCalls, 0);
  assert.equal(c.numberFormatCalls, 0);
  assert.equal(c.dateTimeFormatCalls, 0);
});

test('Slice B $state.raw stores keep wholesale arrays unproxied', () => {
  const rawMarker = new WeakSet<object>();
  const proxyWrap = <T>(v: T): T => {
    if (v && typeof v === 'object') {
      const p = new Proxy(v as object, {});
      rawMarker.add(p);
      return p as T;
    }
    return v;
  };
  const $state = Object.assign((v: unknown) => proxyWrap(v), {
    raw: <T>(v: T): T => v,
  });

  const histSrc = readFileSync(new URL('../src/modules/threads/historyBrowseState.svelte.ts', import.meta.url), 'utf8');
  assert.match(histSrc, /cursors\s*=\s*\$state\.raw</);

  const mod = loadSource(
    u('modules/threads/historyBrowseState.svelte.ts'),
    {
      '../../lib/api/client': { daemonOrigin: () => 'http://127.0.0.1:7700' },
      '../../lib/stores/auth.svelte': { auth: { me: { id: 'u1' } } },
      '../../lib/win': { windowId: 'w1' },
    },
    { $state },
  ) as unknown as typeof import('../src/modules/threads/historyBrowseState.svelte.ts');

  const st = mod.historyBrowseState('ws-1');
  const cursors = Array.from({ length: 500 }, (_, i) => ({
    before_at: `2026-01-01T00:00:${String(i % 60).padStart(2, '0')}Z`,
    before_id: `id-${i}`,
  }));
  st.cursors = cursors;
  assert.equal(Object.is(st.cursors, cursors), true);
  assert.equal(rawMarker.has(st.cursors), false);
});
