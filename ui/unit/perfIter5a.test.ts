// Iteration 5 Wave 5A (Final Convergence) deterministic UI performance & startup-readiness guards.
// Proves Track 1 Wave 5A optimizations across Slice A (lib/, shell/, App.svelte, agents..home)
// using zero-DOM Node unit tests + RegExp/Intl/Date.parse instrumentation proxies.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { collectionPaths } from '../src/lib/api/apiVars.ts';
import { columnStats } from '../src/modules/database/column-stats.ts';
import { applyOrder } from '../src/lib/stores/sessionOrder.ts';
import { shownListQuery, bucketSessions } from '../src/lib/stores/sessionBuckets.ts';
import { transformStringManipulation } from '../src/lib/components/cm-ide-refactor-core.ts';
import { groupBranches, recentBranches } from '../src/modules/git/ref-menus.ts';
import { groupVoicesByLocale } from '../src/modules/design-hall/tts/ttsPresets.ts';
import { checkpoint } from '../src/modules/agents/workEvidence.ts';
import { daemonReads } from '../src/lib/daemonReads.ts';

function makeIntlCounters() {
  let dtfCount = 0;
  let nfCount = 0;
  let colCount = 0;
  const RealDTF = Intl.DateTimeFormat;
  const RealNF = Intl.NumberFormat;
  const RealCol = Intl.Collator;
  const CountingIntl = {
    ...Intl,
    DateTimeFormat: new Proxy(RealDTF, {
      construct(target, args, newTarget) {
        dtfCount++;
        return Reflect.construct(target, args, newTarget);
      },
    }),
    NumberFormat: new Proxy(RealNF, {
      construct(target, args, newTarget) {
        nfCount++;
        return Reflect.construct(target, args, newTarget);
      },
    }),
    Collator: new Proxy(RealCol, {
      construct(target, args, newTarget) {
        colCount++;
        return Reflect.construct(target, args, newTarget);
      },
    }),
  };
  return {
    CountingIntl,
    counts: () => ({ dtfCount, nfCount, colCount }),
    reset: () => {
      dtfCount = 0;
      nfCount = 0;
      colCount = 0;
    },
  };
}

test('lib/api/apiVars: collectionPaths builds 400-node tree in O(N log N) via byParent Map with 0 per-call Intl.Collator', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  const mod = loadSource(new URL('../src/lib/api/apiVars.ts', import.meta.url), {}, { Intl: CountingIntl });

  const cols: { id: string; parent_id: string | null; name: string; position: number }[] = [];
  for (let i = 0; i < 40; i++) {
    cols.push({ id: `r${i}`, parent_id: null, name: `Root ${String(40 - i).padStart(2, '0')}`, position: i % 5 });
    for (let j = 0; j < 9; j++) {
      cols.push({ id: `c${i}_${j}`, parent_id: `r${i}`, name: `Child ${9 - j}`, position: j % 3 });
    }
  }

  reset();
  const t0 = performance.now();
  const out = mod.collectionPaths(cols) as { id: string; path: string; depth: number }[];
  const elapsed = performance.now() - t0;

  assert.equal(out.length, 400);
  assert.equal(out[0].depth, 0);
  assert.equal(out[1].depth, 1);
  assert.ok(out[1].path.startsWith(`${out[0].path} / `));
  assert.equal(counts().colCount, 0, `Expected 0 per-call Intl.Collator constructions, got ${counts().colCount}`);
  assert.ok(elapsed < 40, `collectionPaths on 400 nodes took ${elapsed.toFixed(1)}ms`);

  // Direct ESM parity
  assert.equal(collectionPaths(cols as never).length, 400);
});

test('lib/artifactSearch: exactKey caches compiled RegExp (1 cold, 0 warm across repeated queries)', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const mod = loadSource(
    new URL('../src/lib/artifactSearch.ts', import.meta.url),
    {
      './commandSearch.ts': {
        rankCommands: (cmds: unknown[]) => cmds.map((cmd, idx) => ({ cmd, score: 100 - idx })),
      },
    },
    { RegExp: CountingRegExp },
  );

  const cmds = Array.from({ length: 40 }, (_, i) => ({
    id: `repo.${i}`,
    title: i % 2 === 0 ? `Fix OTTO-42 item ${i}` : `Other task ${i}`,
    keywords: i % 2 === 0 ? 'OTTO-42' : 'OTTO-420',
    run: () => {},
  }));
  const q = { term: 'OTTO-42', exact: true };

  reCount = 0;
  const first = mod.rankedArtifacts(cmds, [], q, {}, Date.now(), 20) as { visible: unknown[] };
  assert.equal(first.visible.length, 20);
  assert.equal(reCount, 1, `Expected 1 RegExp compile on cold exact query, got ${reCount}`);

  reCount = 0;
  for (let i = 0; i < 20; i++) {
    const again = mod.rankedArtifacts(cmds, [], q, {}, Date.now(), 20) as { visible: unknown[] };
    assert.equal(again.visible.length, 20);
  }
  assert.equal(reCount, 0, `Expected 0 RegExp compiles on 20 warm exact queries, got ${reCount}`);
});

test('modules/database/column-stats: 0 per-call Intl.NumberFormat across 2,000 rows with exact sum/avg/distinct', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  const mod = loadSource(new URL('../src/modules/database/column-stats.ts', import.meta.url), {}, { Intl: CountingIntl });

  const rows = Array.from({ length: 2_000 }, (_, i) => ({ row: [i % 2 === 0 ? i : String(i)] }));
  let summary = '';
  reset();
  mod.columnStats(rows, 0, (s: string) => { summary = s; });
  assert.ok(summary.includes('sum '));
  assert.ok(summary.includes('avg '));
  assert.ok(summary.includes('distinct'));
  assert.equal(counts().nfCount, 0, `Expected 0 per-call Intl.NumberFormat constructions, got ${counts().nfCount}`);

  // Direct ESM parity
  let direct = '';
  columnStats([{ row: [10] }, { row: ['20'] }], 0, (s) => { direct = s; });
  assert.equal(direct, 'sum 30 · avg 15 · 2 distinct');
});

test('Slice A sessionOrder, sessionBuckets, refactor-core, ref-menus, ttsPresets & workEvidence: 0 per-call Intl + NaN safety', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  const orderMod = loadSource(new URL('../src/lib/stores/sessionOrder.ts', import.meta.url), {}, { Intl: CountingIntl });
  const bucketMod = loadSource(new URL('../src/lib/stores/sessionBuckets.ts', import.meta.url), {}, { Intl: CountingIntl });
  const refacMod = loadSource(new URL('../src/lib/components/cm-ide-refactor-core.ts', import.meta.url), {}, { Intl: CountingIntl });
  const refMenuMod = loadSource(new URL('../src/modules/git/ref-menus.ts', import.meta.url), {}, { Intl: CountingIntl });
  const ttsMod = loadSource(new URL('../src/modules/design-hall/tts/ttsPresets.ts', import.meta.url), {}, { Intl: CountingIntl });
  const workEvMod = loadSource(
    new URL('../src/modules/agents/workEvidence.ts', import.meta.url),
    { './editReference.ts': { editSource: () => null } },
    { Intl: CountingIntl },
  );

  reset();

  // 1. sessionOrder
  const ordered = orderMod.applyOrder(
    [{ id: 'a', last_active_at: '2026-01-01T00:00:00Z' }, { id: 'b', last_active_at: '2026-06-01T00:00:00Z' }],
    [],
  ) as { id: string }[];
  assert.deepEqual([...ordered.map((x) => x.id)], ['b', 'a']);
  assert.equal(applyOrder([{ id: 'a', last_active_at: '2026-01-01T00:00:00Z' }], []).length, 1);

  // 2. sessionBuckets
  assert.ok((bucketMod.shownListQuery(['workflow', 'channel', 'agent']) as string).includes('channel,agent,workflow'));
  assert.ok(shownListQuery(['z', 'a']).includes('channel,a,z'));
  assert.ok(bucketSessions([], new Map()).active.length === 0);

  // 3. cm-ide-refactor-core
  assert.equal(refacMod.transformStringManipulation('b\na\nc', 'sort_lines'), 'a\nb\nc');
  assert.equal(transformStringManipulation('b\na', 'sort_lines'), 'a\nb');

  // 4. git/ref-menus
  const grouped = refMenuMod.groupBranches([
    { name: 'feat/z', remote: false },
    { name: 'main', remote: false },
    { name: 'alpha', remote: false },
  ]) as { loose: { label: string }[]; folders: { name: string }[] };
  assert.deepEqual([...grouped.loose.map((l) => l.label)], ['alpha', 'main']);
  assert.equal(groupBranches([{ name: 'a', remote: false } as never]).loose.length, 1);
  assert.equal(recentBranches([{ name: 'b', tip_time: 1 } as never, { name: 'a', tip_time: 2 } as never]).loose[0].label, 'a');

  // 5. ttsPresets
  const vg = ttsMod.groupVoicesByLocale([
    { id: 'v2', name: 'Zed', locale: 'en_US' },
    { id: 'v1', name: 'Ada', locale: 'en_US' },
    { id: 'v3', name: 'NoLoc', locale: '' },
  ]) as { locale: string; voices: { name: string }[] }[];
  assert.equal(vg[0].locale, 'en_US');
  assert.deepEqual([...vg[0].voices.map((v) => v.name)], ['Ada', 'Zed']);
  assert.equal(groupVoicesByLocale([{ id: '1', name: 'A', locale: 'en_US' }]).length, 1);

  // 6. workEvidence checkpoint guarded DateTimeFormat (survives invalid resume_at)
  assert.ok((workEvMod.checkpoint('Scheduled', { status: 'Idle' }, { meta: { resume_at: '2026-06-01T10:00:00Z' } }, 0) as string).startsWith('Resume requested for '));
  assert.ok(checkpoint('Scheduled', { status: 'Idle' } as never, { meta: { resume_at: 'not-a-date' } } as never, 0).includes('not-a-date'));

  const c = counts();
  assert.equal(c.dtfCount, 0, `Expected 0 per-call Intl.DateTimeFormat constructions, got ${c.dtfCount}`);
  assert.equal(c.nfCount, 0, `Expected 0 per-call Intl.NumberFormat constructions, got ${c.nfCount}`);
  assert.equal(c.colCount, 0, `Expected 0 per-call Intl.Collator constructions, got ${c.colCount}`);
});

test('personalAgents.presence: zero-sort single-pass priority (needs_you > working > idle) with 0 Intl.Collator', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  const mod = loadSource(
    new URL('../src/lib/stores/personalAgents.svelte.ts', import.meta.url),
    {
      '../api/personalAgents': { personalAgentsApi: {} },
      '../loadError': { loadErrorText: String },
      '../personalAgentBadges': { personalAgentOf: (m: { personal_agent_id?: string } | null) => m?.personal_agent_id ?? null },
      '../lazyModule': { announceModule: () => {} },
      '../latest': { latestByKey: () => () => true },
      '../poll': { mapLimit: async () => [] },
      './agentRunsWorking.svelte': { agentRunsWorking: { set: () => {} } },
    },
    {
      Intl: CountingIntl,
      $state: Object.assign(<T>(v: T) => v, { raw: <T>(v: T) => v }),
      $derived: Object.assign(<T>(v: T) => v, { by: <T>(fn: () => T) => fn() }),
    },
  );
  const store = mod.personalAgents as {
    threads: { id: string; status: string; last_active_at: string; meta: { personal_agent_id: string } }[];
    runningByAgent: Record<string, boolean>;
    runsByAgent: Record<string, { status: string }[]>;
    presence(id: string): string;
  };
  store.threads = [
    { id: 't1', status: 'working', last_active_at: '2026-06-01T10:00:00Z', meta: { personal_agent_id: 'a1' } },
    { id: 't2', status: 'awaiting_permission', last_active_at: '2026-06-01T09:00:00Z', meta: { personal_agent_id: 'a1' } },
    { id: 't3', status: 'closed', last_active_at: '2026-06-01T11:00:00Z', meta: { personal_agent_id: 'a2' } },
  ];
  reset();
  assert.equal(store.presence('a1'), 'needs_you');
  assert.equal(store.presence('a2'), 'idle');
  store.runningByAgent = { a2: true };
  assert.equal(store.presence('a2'), 'working');
  assert.equal(counts().colCount, 0, `Expected 0 Intl.Collator calls inside presence(), got ${counts().colCount}`);
});

test('Slice A $state.raw stores: workbenchOpenState and jenkinsPane keep wholesale arrays unproxied', () => {
  const rawArrays: unknown[] = [];
  const deepArrays: unknown[] = [];
  const globals = {
    $state: Object.assign(
      <T>(v: T): T => { if (Array.isArray(v)) deepArrays.push(v); return v; },
      { raw: <T>(v: T): T => { if (Array.isArray(v)) rawArrays.push(v); return v; } },
    ),
    $derived: Object.assign(<T>(v: T) => v, { by: <T>(fn: () => T) => fn() }),
  };

  const wbMod = loadSource(
    new URL('../src/lib/stores/workbenchOpenState.svelte.ts', import.meta.url),
    {
      'svelte/reactivity': { SvelteMap: Map },
      './auth.svelte': { auth: { user: null } },
      './workspace.svelte': { ws: { currentId: 'ws1' } },
    },
    {
      ...globals,
      $derived: Object.assign(<T>(v: T) => v, { by: () => null }),
    },
  );
  assert.ok(wbMod);
  assert.ok(rawArrays.length >= 2, 'workbenchOpenState.openConnIds & sshTabs must use $state.raw');
  assert.equal(deepArrays.length, 0, 'workbenchOpenState must not wrap arrays in deep $state');

  rawArrays.length = 0;
  deepArrays.length = 0;
  const jpMod = loadSource(
    new URL('../src/modules/ci/jenkins/jenkinsPane.svelte.ts', import.meta.url),
    {
      '../../../lib/api/jenkins': { jenkinsApi: {} },
      '../../../lib/toastError': { toastError: () => {} },
      './jenkinsModel': { findJob: () => null, isContainer: () => false, jobLabel: () => '' },
      './jenkinsPageMemory': { pinMemory: { get: () => [], set: () => {} } },
      './jenkinsViewState': { getJenkinsLanding: () => null, setJenkinsLanding: () => {}, setJenkinsViewState: () => {}, touchRecent: () => {} },
    },
    {
      ...globals,
      $derived: Object.assign(<T>(v: T) => v, { by: () => null }),
    },
  );
  assert.ok(typeof jpMod.JenkinsPane === 'function');
  new (jpMod.JenkinsPane as new () => unknown)();
  assert.ok(rawArrays.length >= 1, 'jenkinsPane.collapsed must use $state.raw');
  assert.equal(deepArrays.length, 0, 'jenkinsPane must not wrap collapsed in deep $state');
});

test('startup-readiness convergence: daemonReads.warming() retries transient boot failures cleanly until ottod answers', async () => {
  daemonReads.boot();
  daemonReads.warming();
  let attempts = 0;
  const res = await daemonReads.read('/workspaces', null, () => true, async () => {
    attempts++;
    if (attempts === 1) throw new TypeError('fetch failed');
    if (attempts === 2) return new Response('starting', { status: 503 });
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  });
  assert.equal(attempts, 3);
  assert.equal(res.status, 200);

  // /meta must stay fast-fail (never held by warming() retry loop)
  let metaAttempts = 0;
  await assert.rejects(
    daemonReads.read('/meta', null, () => true, async () => {
      metaAttempts++;
      throw new TypeError('connection refused');
    }),
    TypeError,
  );
  assert.equal(metaAttempts, 1);
});
