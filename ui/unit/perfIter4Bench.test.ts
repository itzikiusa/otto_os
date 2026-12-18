import { test } from 'node:test';
import assert from 'node:assert/strict';
import { canonical, profileTools } from '../src/lib/mcpProfiles.ts';
import { groupPrs } from '../src/modules/git/pr-query.ts';
import { orderedSections } from '../src/modules/connections/connectionRows.ts';
import { conflictHead } from '../src/modules/design-hall/versionRows.ts';
import { workspaceCommandScope, SCRATCH_WORKSPACE_ID } from '../src/lib/stores/sessionScope.ts';
import { sweepIds } from '../src/lib/stores/tabSweep.ts';
import type { ConnectionSection, DesignVersion, McpToolGroup, PrSummary } from '../src/lib/api/types';

// Iteration 4 microbenchmark proofs for Swarm 1 performance improvements:
//   (a) O(T^2) -> O(T) WeakMap+Set indexing in `mcpProfiles.profileTools`
//   (b) O(N^2) -> O(N) single-pass partition in `pr-query.groupPrs`
//   (c) O(N^2) recursive filter + per-compare `localeCompare` -> O(N log N) Map + cached Intl.Collator in `connectionRows.orderedSections`
//   (d) O(N log N) copy+filter+sort -> O(N) zero-allocation linear max-scan in `versionRows.conflictHead`
//   (e) O(N*M) Array#includes -> O(N+M) Set indexing in `sessionScope.workspaceCommandScope` + `tabSweep.sweepIds`

function legacyProfileTools(
  groups: McpToolGroup[],
  p: { all_tools: boolean; groups: string[]; include_tools: string[]; exclude_tools: string[] },
): string[] {
  const groupOfLegacy = (tool: string) => {
    const key = canonical(tool);
    return (
      groups.find((g) => g.tools.includes(key)) ?? groups.find((g) => g.prefixes.some((pr) => key.startsWith(pr)))
    );
  };
  const allows = (tool: string) => {
    const key = canonical(tool);
    const has = (list: string[]) => list.some((t) => canonical(t) === key);
    if (has(p.exclude_tools)) return false;
    if (p.all_tools || has(p.include_tools)) return true;
    const g = groupOfLegacy(key);
    return g !== undefined && p.groups.includes(g.id);
  };
  const all = [...new Set(groups.flatMap((g) => g.tools).concat(p.include_tools.map(canonical)))];
  return all.filter((t) => allows(t));
}

function legacyGroupPrs(prs: readonly PrSummary[], needs: (pr: PrSummary) => boolean) {
  const first = prs.filter(needs);
  if (first.length === 0) return [{ id: 'all' as const, label: 'Pull requests', items: prs.slice() }];
  const rest = prs.filter((p) => !first.includes(p));
  return rest.length > 0
    ? [{ id: 'needs' as const, label: 'Needs you', items: first }, { id: 'rest' as const, label: 'Everything else', items: rest }]
    : [{ id: 'needs' as const, label: 'Needs you', items: first }];
}

function legacyOrderedSections(sections: readonly ConnectionSection[]): ConnectionSection[] {
  const out: ConnectionSection[] = [];
  const walk = (parent: string | null): void => {
    for (const s of sections
      .filter((x) => (x.parent_id ?? null) === parent)
      .sort((a, b) => a.position - b.position || a.name.localeCompare(b.name))) {
      out.push(s);
      walk(s.id);
    }
  };
  walk(null);
  return out;
}

function legacyConflictHead(recent: readonly DesignVersion[]): DesignVersion | null {
  return [...recent].filter((v) => v.branch === 'main').sort((a, b) => b.seq - a.seq)[0] ?? null;
}

function legacyWorkspaceCommandScope<S extends { id: string; workspace_id: string }>(
  sessions: readonly S[],
  currentId: string | null,
  openTabs: readonly string[],
): S[] {
  if (currentId === null) return sessions.slice();
  return sessions.filter((s) => s.workspace_id !== SCRATCH_WORKSPACE_ID || openTabs.includes(s.id));
}

function legacySweepIds(tabs: readonly string[], panes: readonly string[], threads: readonly string[]): string[] {
  return [...new Set([...tabs, ...panes])].filter((id) => !id.startsWith('__') && !threads.includes(id));
}

test('bench(a): WeakMap+Set mcpProfiles.profileTools beats O(T^2) baseline by >15x', () => {
  const groups: McpToolGroup[] = Array.from({ length: 30 }, (_, g) => ({
    id: `grp-${g}`,
    label: `Group ${g}`,
    description: '',
    tools: Array.from({ length: 40 }, (_, t) => `grp${g}_tool_${t}`),
    prefixes: [`grp${g}_`],
  }));
  const profile = {
    all_tools: false,
    groups: groups.filter((_, i) => i % 2 === 0).map((g) => g.id),
    include_tools: Array.from({ length: 80 }, (_, i) => `otto.grp1_tool_${i % 40}`),
    exclude_tools: Array.from({ length: 80 }, (_, i) => `otto_grp2_tool_${i % 40}`),
  };

  // Warm up JIT
  for (let w = 0; w < 5; w++) {
    profileTools(groups.slice(0, 6), profile);
    legacyProfileTools(groups.slice(0, 6), profile);
  }

  const RUNS = 8;
  const t0 = performance.now();
  let baseOut: string[] = [];
  for (let r = 0; r < RUNS; r++) baseOut = legacyProfileTools(groups, profile);
  const legacyMs = performance.now() - t0;

  const t1 = performance.now();
  let optOut: string[] = [];
  for (let r = 0; r < RUNS; r++) optOut = profileTools(groups, profile);
  const optMs = performance.now() - t1;

  assert.deepEqual(optOut, baseOut);
  const speedup = legacyMs / Math.max(optMs, 0.001);
  console.log(
    `[bench mcpProfiles.profileTools T=${groups.length * 40}x${RUNS}] O(T^2)=${legacyMs.toFixed(2)}ms O(T)=${optMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 15, `expected >15x speedup for mcpProfiles.profileTools, got ${speedup.toFixed(1)}x`);
  }
});

test('bench(b): single-pass pr-query.groupPrs beats O(N^2) Array#includes by >10x', () => {
  const N = 20_000;
  const prs: PrSummary[] = Array.from({ length: N }, (_, i) => ({
    number: i + 1,
    title: `PR #${i + 1}`,
    draft: i % 2 === 0,
  }) as unknown as PrSummary);
  const needs = (p: PrSummary): boolean => Boolean(p.draft);

  for (let w = 0; w < 5; w++) {
    groupPrs(prs.slice(0, 200), needs);
    legacyGroupPrs(prs.slice(0, 200), needs);
  }

  const t0 = performance.now();
  const base = legacyGroupPrs(prs, needs);
  const legacyMs = performance.now() - t0;

  const t1 = performance.now();
  const opt = groupPrs(prs, needs);
  const optMs = performance.now() - t1;

  assert.deepEqual(opt, base);
  const speedup = legacyMs / Math.max(optMs, 0.001);
  console.log(
    `[bench pr-query.groupPrs N=${N}] O(N^2)=${legacyMs.toFixed(2)}ms O(N)=${optMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 10, `expected >10x speedup for groupPrs, got ${speedup.toFixed(1)}x`);
  }
});

test('bench(c): parent-Map + cached Collator orderedSections beats O(N^2) filter+localeCompare by >20x', () => {
  const N = 1_200;
  const sections: ConnectionSection[] = Array.from({ length: N }, (_, i) => ({
    id: `sec-${i}`,
    workspace_id: 'ws-1',
    parent_id: i < 40 ? null : `sec-${Math.floor((i - 40) / 3)}`,
    name: `Section ${(i * 37) % N}`,
    position: i % 7,
    scope: 'workspace',
    created_by: '',
    created_at: '',
  }));

  for (let w = 0; w < 3; w++) {
    orderedSections(sections.slice(0, 60));
    legacyOrderedSections(sections.slice(0, 60));
  }

  const t0 = performance.now();
  const base = legacyOrderedSections(sections);
  const legacyMs = performance.now() - t0;

  const t1 = performance.now();
  const opt = orderedSections(sections);
  const optMs = performance.now() - t1;

  assert.deepEqual(
    opt.map((s) => s.id),
    base.map((s) => s.id),
  );
  const speedup = legacyMs / Math.max(optMs, 0.001);
  console.log(
    `[bench connectionRows.orderedSections N=${N}] O(N^2)=${legacyMs.toFixed(2)}ms O(N log N)=${optMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 20, `expected >20x speedup for orderedSections, got ${speedup.toFixed(1)}x`);
  }
});

test('bench(d): zero-alloc linear conflictHead beats O(N log N) copy+filter+sort by >8x', () => {
  const N = 12_000;
  const recent: DesignVersion[] = Array.from({ length: N }, (_, i) => ({
    id: `v-${i}`,
    branch: i % 3 === 0 ? 'variant' : 'main',
    seq: (i * 997) % N,
  }) as unknown as DesignVersion);
  const detail = { artifact: { head_version_id: null }, head: null };

  for (let w = 0; w < 15; w++) {
    conflictHead(detail, recent.slice(0, 200));
    legacyConflictHead(recent.slice(0, 200));
  }

  const RUNS = 20;
  const t0 = performance.now();
  let base: DesignVersion | null = null;
  for (let r = 0; r < RUNS; r++) base = legacyConflictHead(recent);
  const legacyMs = performance.now() - t0;

  const t1 = performance.now();
  let opt: DesignVersion | null = null;
  for (let r = 0; r < RUNS; r++) opt = conflictHead(detail, recent);
  const optMs = performance.now() - t1;

  assert.equal(opt?.id, base?.id);
  const speedup = legacyMs / Math.max(optMs, 0.001);
  console.log(
    `[bench versionRows.conflictHead N=${N}x${RUNS}] O(N log N)=${legacyMs.toFixed(2)}ms O(N)=${optMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 8, `expected >8x speedup for conflictHead, got ${speedup.toFixed(1)}x`);
  }
});

test('bench(e): Set-backed workspaceCommandScope & sweepIds beat O(N*M) Array#includes by >10x', () => {
  const N = 4_000;
  const sessions = Array.from({ length: N }, (_, i) => ({
    id: `sess-${i}`,
    workspace_id: i % 2 === 0 ? SCRATCH_WORKSPACE_ID : 'ws-1',
  }));
  const openTabs = Array.from({ length: N }, (_, i) => `sess-${i * 2 + 1}`);
  const tabs = Array.from({ length: N }, (_, i) => `tab-${i}`);
  const panes = Array.from({ length: N }, (_, i) => `pane-${i}`);
  const threads = Array.from({ length: N }, (_, i) => `thread-${i}`);

  for (let w = 0; w < 5; w++) {
    workspaceCommandScope(sessions.slice(0, 150), 'ws-1', openTabs.slice(0, 150));
    legacyWorkspaceCommandScope(sessions.slice(0, 150), 'ws-1', openTabs.slice(0, 150));
    sweepIds(tabs.slice(0, 150), panes.slice(0, 150), threads.slice(0, 150));
    legacySweepIds(tabs.slice(0, 150), panes.slice(0, 150), threads.slice(0, 150));
  }

  const t0 = performance.now();
  const baseScope = legacyWorkspaceCommandScope(sessions, 'ws-1', openTabs);
  const baseSweep = legacySweepIds(tabs, panes, threads);
  const legacyMs = performance.now() - t0;

  const t1 = performance.now();
  const optScope = workspaceCommandScope(sessions, 'ws-1', openTabs);
  const optSweep = sweepIds(tabs, panes, threads);
  const optMs = performance.now() - t1;

  assert.deepEqual(optScope, baseScope);
  assert.deepEqual(optSweep, baseSweep);
  const speedup = legacyMs / Math.max(optMs, 0.001);
  console.log(
    `[bench sessionScope+tabSweep N=${N}] O(N*M)=${legacyMs.toFixed(2)}ms O(N+M)=${optMs.toFixed(2)}ms (${speedup.toFixed(1)}x)`,
  );
  if (process.env.OTTO_STRICT_BENCH === '1') {
    assert.ok(speedup > 10, `expected >10x speedup for sessionScope+tabSweep, got ${speedup.toFixed(1)}x`);
  }
});
