// Iteration 1 deterministic UI & startup performance regression guards.
// Proves every Track 1 Iteration 1 optimization (O(n^2)->O(n)/O(1), $state.raw,
// WeakMap memoization, hoisted RegExp, and startup/server-readiness retry gate)
// with zero DOM/Playwright dependencies.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildFilterRows, tailPatches, type StagePage } from '../src/modules/ci/jenkins/log/logRows.ts';
import { planFill } from '../src/modules/database/grid-fill.ts';
import { groupFindings, canBulk } from '../src/modules/git/findingsTriage.ts';
import { groupByFile } from '../src/modules/git/reviewTriage.ts';
import { layoutLanes } from '../src/modules/git/graph-lanes.ts';
import { mergeDepItems } from '../src/lib/components/cm-ide-deps-model.ts';
import { triageApprovalDetails } from '../src/shell/triageModel.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import type { CommitInfo, Finding, JenkinsLogBlock, JenkinsLogOutline, JenkinsLogStage, McpApproval, Notice, ReviewComment } from '../src/lib/api/types';

test('startup readiness gate: warming() retries shell GETs on transient startup lag while /meta stays fast-fail', async () => {
  const { daemonReads } = loadSource(new URL('../src/lib/daemonReads.ts', import.meta.url), {}, {
    TypeError,
    setTimeout: (fn: () => void) => setTimeout(fn, 0),
  });

  const callsByPath = new Map<string, number>();
  const client = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    '../daemonReads': { daemonReads },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, {
    location: { port: '7700', origin: 'http://127.0.0.1:7700' },
    fetch: async (url: string) => {
      const path = new URL(url).pathname.replace(/^\/api\/v1/, '');
      const n = (callsByPath.get(path) ?? 0) + 1;
      callsByPath.set(path, n);
      if (path === '/meta') return new Response('starting', { status: 503 });
      // Simulate ottod cold-start transient failures on first 2 attempts, then 200 OK.
      if (n === 1) throw new TypeError('connection refused');
      if (n === 2) return new Response('warming', { status: 503 });
      return new Response(JSON.stringify({ ok: true }), { status: 200, headers: { 'content-type': 'application/json' } });
    },
  });

  // Unarmed: non-boot read still fails in 1 call (preserves healthy failure semantics).
  await assert.rejects(() => client.laneFetch('int', '/notifications', { method: 'GET' }), TypeError);
  assert.equal(callsByPath.get('/notifications'), 1);

  // Armed via warming() (as App.svelte / TrayPage.svelte do on startup ready):
  // initial shell reads outside BOOT_READ silently retry through transient startup errors.
  callsByPath.clear();
  daemonReads.warming();
  for (const path of ['/notifications', '/mcp/approvals', '/workspaces/w1/repos', '/connections']) {
    const resp = await client.laneFetch('int', path, { method: 'GET' });
    assert.equal(resp.status, 200, `${path} should recover silently during warming window`);
    assert.equal(callsByPath.get(path), 3);
  }

  // Cold probe /meta must NOT stall inside warming() retries so App.svelte offline backoff stays responsive.
  const metaResp = await client.laneFetch('int', '/meta', { method: 'GET' });
  assert.equal(metaResp.status, 503);
  assert.equal(callsByPath.get('/meta'), 1);

  // Supervisor daemon swap during an in-flight /meta read MUST retry against the new daemon (not throw).
  const oldMeta = deferred<Response>();
  let swapMetaCalls = 0;
  const { daemonReads: swapReads } = loadSource(new URL('../src/lib/daemonReads.ts', import.meta.url), {}, {
    TypeError,
    setTimeout: (fn: () => void) => setTimeout(fn, 0),
  });
  const swapClient = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    '../daemonReads': { daemonReads: swapReads },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, {
    location: { port: '7700', origin: 'http://127.0.0.1:7700' },
    fetch: async () => (++swapMetaCalls === 1 ? oldMeta.promise : new Response('{"version":"new"}', { status: 200 })),
  });
  const inflightMeta = swapClient.laneFetch('int', '/meta', { method: 'GET' });
  swapReads.suspend();
  swapReads.resume();
  oldMeta.resolve(new Response('{"version":"old"}', { status: 200 }));
  assert.equal(await (await inflightMeta).text(), '{"version":"new"}');
  assert.equal(swapMetaCalls, 2);
});

test('Jenkins logRows: buildFilterRows O(H+S) and tailPatches O(S) scale cleanly on 800-stage builds', () => {
  const stageCount = 800;
  const stages: JenkinsLogStage[] = [
    { id: 0, depth: 0, name: 'root', kind: 'root', status: 'running', lines: [0, 100_000], bytes: [0, 1_000_000], blocks: 1, errors: 0, warnings: 0 },
  ];
  for (let i = 1; i <= stageCount; i++) {
    stages.push({
      id: i,
      parent: i <= 20 ? 0 : ((i - 1) % 20) + 1,
      depth: i <= 20 ? 1 : 2,
      name: `Stage-${i}`,
      kind: 'stage',
      status: 'running',
      lines: [i * 100, i * 100 + 99],
      bytes: [i * 1000, i * 1000 + 999],
      blocks: 2,
      errors: 0,
      warnings: 0,
    });
  }
  const outline: JenkinsLogOutline = {
    job: 'pipeline',
    number: 1,
    fetched: 1_000_000,
    lines: 100_000,
    more: true,
    complete: false,
    errors: 0,
    warnings: 0,
    stages,
  };
  const blocks = new Map<number, JenkinsLogBlock>();
  const hits: { line: number; stage: number; block: number; text: string }[] = [];
  for (let i = 1; i <= 2_000; i++) {
    const stage = (i % stageCount) + 1;
    const block = i;
    blocks.set(block, { id: block, stage, kind: 'plain', title: `blk-${block}`, status: 'ok', lines: [i, i + 1], bytes: [0, 10], errors: 0, warnings: 0 });
    hits.push({ line: i, stage, block, text: `error line ${i}` });
  }

  const t0 = performance.now();
  const rows = buildFilterRows(outline, { hits, blocks });
  const filterMs = performance.now() - t0;
  assert.equal(rows.length, 4_000);
  const firstCtx = rows[0];
  assert.equal(firstCtx.t, 'ctx');
  if (firstCtx.t === 'ctx') assert.equal(firstCtx.path, 'Stage-2');
  assert.ok(filterMs < 200, `buildFilterRows took ${filterMs.toFixed(1)}ms (expected O(H+S))`);

  // tailPatches: stage 1 grew only because its child stage 21 grew to the same end line.
  const nextStages = stages.map((s) =>
    s.id === 1 || s.id === 21 ? { ...s, lines: [s.lines[0], 99_999] as [number, number] } : s,
  );
  const nextOutline: JenkinsLogOutline = { ...outline, stages: nextStages };
  const pages = new Map<number, StagePage>();
  for (let i = 0; i <= stageCount; i++) pages.set(i, { list: [], total: 0 });

  const t1 = performance.now();
  const patch = tailPatches(outline, nextOutline, pages);
  const patchMs = performance.now() - t1;
  assert.deepEqual(patch.stages, [21], 'parent stage whose end line matches grown child must be skipped');
  assert.ok(patchMs < 100, `tailPatches took ${patchMs.toFixed(1)}ms (expected O(S))`);
});

test('cm-ide-quickfix: Java single-pass import word set and Go hoisted RegExp stay fast on 2,000-line files', () => {
  const qf = loadSource(
    new URL('../src/lib/components/cm-ide-quickfix.ts', import.meta.url),
    {
      '@codemirror/lint': { forEachDiagnostic() {} },
      '@codemirror/state': { EditorSelection: { cursor: (p: number) => p } },
      './cm-ide-semantic-model.ts': { getCachedSemanticDoc: () => ({ docText: '' }) },
      './cm-ide-semantic.ts': {
        detectSemanticLang: (p: string) => (p.endsWith('.java') ? 'java' : p.endsWith('.go') ? 'go' : 'other'),
        analyzeGoImports: () => ({ entries: [] }),
        inferGoImportPkgNames: (imp: string, alias?: string) => ({ names: [alias || imp.split('/').pop() || ''] }),
      },
      './cm-ide-semantic-widgets.ts': { editOffset: () => 0 },
    },
    {},
    { relative: true },
  );

  // Build 2,000-line Java file with 100 imports (50 used, 50 unused).
  const javaLines: string[] = ['package demo;'];
  for (let i = 0; i < 100; i++) javaLines.push(`import com.example.Type${i};`);
  javaLines.push('public class BigService {');
  for (let i = 0; i < 50; i++) javaLines.push(`  private Type${i} field${i};`);
  for (let i = 0; i < 1_900; i++) javaLines.push(`  int v${i} = ${i} + 1;`);
  javaLines.push('}');
  const javaDoc = javaLines.join('\n');

  const t0 = performance.now();
  const fixes = qf.computeDeterministicQuickFixes(javaDoc, 'BigService.java', 'java', 60);
  const javaMs = performance.now() - t0;
  const optFix = fixes.find((f: { id: string }) => f.id === 'java-optimize-imports');
  const rmFix = fixes.find((f: { id: string }) => f.id === 'java-remove-import-60');
  assert.ok(optFix, 'should propose Optimize all imports');
  assert.ok(rmFix, 'should propose removing unused Type58 import at line 60');
  assert.equal(optFix.edits[0].new_text.split('\n').length, 50, 'should keep exactly the 50 used imports');
  assert.ok(javaMs < 200, `Java quickfix took ${javaMs.toFixed(1)}ms`);

  // Go fallback path (>300 lines) with hoisted RegExp.
  const goLines: string[] = ['package main'];
  for (let i = 0; i < 350; i++) goLines.push(`// pad ${i}`);
  goLines.push('import "example.com/pkg/alpha"');
  const impLine = goLines.length;
  for (let i = 0; i < 2_000; i++) goLines.push(`var x${i} = ${i}`);
  const unusedGo = goLines.join('\n');
  const usedGo = unusedGo + '\nvar y = alpha.Run()';

  const t1 = performance.now();
  assert.equal(qf.isGoImportUnusedInDoc(unusedGo, impLine), true);
  assert.equal(qf.isGoImportUnusedInDoc(usedGo, impLine), false);
  const goMs = performance.now() - t1;
  assert.ok(goMs < 150, `Go fallback unused-import check took ${goMs.toFixed(1)}ms`);
});

test('O(n^2)->O(n) bucket builders: planFill, groupFindings, groupByFile, originLabels', () => {
  // 1. grid-fill planFill over 5,000 cells in one column.
  const cells = Array.from({ length: 5_000 }, (_, rowIdx) => ({ rowIdx, colIdx: 0 }));
  const t0 = performance.now();
  const filled = planFill('series', cells, (c) => (c.rowIdx === 0 ? '10' : c.rowIdx === 1 ? '12' : null));
  const fillMs = performance.now() - t0;
  assert.equal(filled.length, 4_998);
  assert.equal(filled[0].value, '14');
  assert.equal(filled[filled.length - 1].value, String(10 + 2 * 4999));
  assert.ok(fillMs < 250, `planFill(5000) took ${fillMs.toFixed(1)}ms`);

  // 2. findingsTriage groupFindings over 5,000 findings.
  const findings: Finding[] = Array.from({ length: 5_000 }, (_, i) => ({
    id: `f-${i}`,
    review_id: 'rev-1',
    repo_id: 'repo-1',
    workspace_id: 'ws-1',
    path: `src/file${i % 10}.ts`,
    line: 5_000 - i,
    line_end: 5_000 - i,
    severity: (['critical', 'high', 'medium', 'low', 'info'] as const)[i % 5],
    status: 'open',
    category: 'perf',
    title: `Finding ${i}`,
    body: `Body ${i}`,
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
  })) as unknown as Finding[];
  const t1 = performance.now();
  const grouped = groupFindings(findings, 'severity');
  const grpMs = performance.now() - t1;
  assert.equal(grouped.length, 5);
  assert.equal(grouped[0].key, 'critical');
  assert.equal(grouped[0].items.length, 1_000);
  assert.equal(canBulk(findings[0], 'accept'), true);
  assert.ok(grpMs < 250, `groupFindings(5000) took ${grpMs.toFixed(1)}ms`);

  // 3. reviewTriage groupByFile over 3,000 comments.
  const comments: ReviewComment[] = Array.from({ length: 3_000 }, (_, i) => ({
    id: `c-${i}`,
    path: i % 30 === 0 ? null : `src/mod${i % 5}.ts`,
    line: 3_000 - i,
    severity: i % 3 === 0 ? 'bug' : 'warn',
    body: `Comment ${i}`,
  })) as unknown as ReviewComment[];
  const t2 = performance.now();
  const byFile = groupByFile(comments);
  const revMs = performance.now() - t2;
  assert.equal(byFile.length, 6);
  assert.equal(byFile[byFile.length - 1].path, null, 'general comments stay last');
  assert.ok(revMs < 200, `groupByFile(3000) took ${revMs.toFixed(1)}ms`);

  // 4. apiClient originLabels over 5,000 rows.
  const { originLabels } = loadSource(
    new URL('../src/lib/stores/apiClient/home.svelte.ts', import.meta.url),
    {
      '../workspace.svelte': { ws: { workspaces: [] } },
      './tabs.svelte': { hasDraftInput: () => false, sanitizeDraft: (x: unknown) => x, tabsKey: (w: string) => `t:${w}` },
      './collectionsSync': { foldsKey: (w: string) => `f:${w}` },
    },
    {},
    { relative: true },
  );
  const apiRows = Array.from({ length: 5_000 }, (_, i) => ({
    id: `r-${i}`,
    name: `Collection ${i % 25}`,
    workspace_id: `ws-${i % 3}`,
  }));
  const t3 = performance.now();
  const labels = originLabels(apiRows, (id: string) => `WS:${id}`);
  const origMs = performance.now() - t3;
  assert.equal(labels.size, 5_000);
  assert.equal(labels.get('r-0'), 'WS:ws-0');
  assert.ok(origMs < 150, `originLabels(5000) took ${origMs.toFixed(1)}ms`);
});

test('notifications mergeInFlight preserves exact ordering in O(N+M)', () => {
  const { mergeInFlight } = loadSource(
    new URL('../src/lib/stores/notifications.svelte.ts', import.meta.url),
    {
      svelte: { untrack: <T>(fn: () => T) => fn() },
      '../api/client': { api: { get: async () => [] } },
      '../toast.svelte': { toasts: { error() {}, info() {}, success() {} } },
      '../external': { openExternal() {} },
      './workspace.svelte': { ws: { sessionById: new Map() } },
      '../router.svelte': { router: { go() {} } },
      '../noticeRoute': { parseNoticeRoute: () => null },
      '../desktop': { isEmbedded: false },
      '../toastError': { toastError() {} },
      '../loadError': { loadErrorText: String },
      '../confirm.svelte': { confirmer: { ask: async () => false } },
    },
    {},
    { relative: true },
  );

  const mk = (id: string, created_at: string, read = false): Notice => ({
    id, kind: 'system', severity: 'info', title: id, body: '', read, created_at,
  } as unknown as Notice);

  const fetched = [mk('A', '2026-01-01T00:00:10Z'), mk('B', '2026-01-01T00:00:05Z')];
  const ingested = [
    mk('C', '2026-01-01T00:00:12Z'),
    mk('B', '2026-01-01T00:00:20Z'),
    mk('C', '2026-01-01T00:00:15Z'),
    mk('A', '2026-01-01T00:00:08Z'),
  ];
  const merged = mergeInFlight(fetched, ingested);
  assert.deepEqual(
    Array.from(merged, (n: Notice) => `${n.id}@${n.created_at.slice(17, 19)}`),
    ['C@15', 'B@20', 'A@10'],
  );

  // Scale: 300 fetched + 600 ingested merges in O(N+M).
  const bigFetched = Array.from({ length: 300 }, (_, i) => mk(`f-${i}`, '2026-01-01T00:00:01Z', true));
  const bigIngested = Array.from({ length: 600 }, (_, i) => mk(`i-${i % 400}`, `2026-01-01T00:${String(Math.floor(i / 60)).padStart(2, '0')}:${String(i % 60).padStart(2, '0')}Z`));
  const t0 = performance.now();
  const out = mergeInFlight(bigFetched, bigIngested);
  const dt = performance.now() - t0;
  assert.equal(out.length, 300);
  assert.ok(dt < 100, `mergeInFlight(300, 600) took ${dt.toFixed(1)}ms`);
});

test('git graph: branchTipCommit O(1), chipsFor O(R), layoutLanes zero-spread, and mergeIdeDependencies O(N+M)', () => {
  const commits: CommitInfo[] = Array.from({ length: 10_000 }, (_, i) => ({
    sha: `sha-${i}`,
    short_sha: `s${i}`,
    parents: i < 9_999 ? [`sha-${i + 1}`] : [],
    author: 'dev',
    email: 'dev@example.com',
    date: '2026-01-01T00:00:00Z',
    subject: `commit ${i}`,
    refs: i === 9_990 ? ['HEAD -> main', 'origin/main', 'origin/feature-x', 'feature-x'] : [],
  })) as unknown as CommitInfo[];

  const { createGraphRefIndex } = loadSource(
    new URL('../src/modules/git/graph/graphRefIndex.svelte.ts', import.meta.url),
    {
      '../ref-menus': loadSource(new URL('../src/modules/git/ref-menus.ts', import.meta.url), {}, {}, { relative: true }),
    },
    {},
    { relative: true },
  );

  const idx = createGraphRefIndex({
    refs: {
      local: [{ name: 'main', sha: 'sha-9990', remote: false, is_current: true }],
      remote: [{ name: 'origin/main', sha: 'sha-9990', remote: true, is_current: false }],
      tags: [],
    },
    commits,
    stashes: [],
    worktrees: [],
    status: { branch: 'main' },
    isForeignWorktree: () => false,
  });

  // O(1) lookup via sha AND via commitByRefName fallback (no sha).
  const t0 = performance.now();
  for (let k = 0; k < 500; k++) {
    assert.equal(idx.branchTipCommit({ name: 'main', sha: 'sha-9990', remote: false, is_current: true })?.sha, 'sha-9990');
    assert.equal(idx.branchTipCommit({ name: 'main', sha: '', remote: false, is_current: true })?.sha, 'sha-9990');
  }
  const tipMs = performance.now() - t0;
  assert.ok(tipMs < 150, `1,000 branchTipCommit lookups over 10k commits took ${tipMs.toFixed(1)}ms`);

  const chips = idx.chipsFor(commits[9_990]);
  assert.equal(chips.some((c: { kind: string; label: string; onRemote?: boolean }) => c.label === 'main' && c.onRemote === true), true);

  // layoutLanes over 10k commits.
  const t1 = performance.now();
  const laid = layoutLanes(commits, new Map([['sha-0', 'main']]), null);
  const laneMs = performance.now() - t1;
  assert.equal(laid.rows.length, 10_000);
  assert.equal(laid.laidOut, 10_000);
  assert.ok(laneMs < 300, `layoutLanes(10000) took ${laneMs.toFixed(1)}ms`);

  // mergeDepItems O(N+M) over 1,500 local + 1,500 remote entries.
  const local = Array.from({ length: 1_500 }, (_, i) => ({
    name: `pkg-${i}`,
    ecosystem: 'npm',
    current_version: '1.0.0',
    line: i + 1,
    block_start_line: i + 1,
    end_line: i + 1,
    severity: 'none' as const,
  }));
  const remote = Array.from({ length: 1_500 }, (_, i) => ({
    name: `pkg-${i + 500}`,
    ecosystem: 'npm',
    current_version: '1.0.0',
    latest_version: '1.1.0',
    line: i + 501,
    block_start_line: i + 501,
    end_line: i + 501,
  }));
  const t2 = performance.now();
  const merged = mergeDepItems(local, remote);
  const depMs = performance.now() - t2;
  assert.equal(merged.length, 2_000);
  assert.ok(depMs < 150, `mergeDepItems(1500, 1500) took ${depMs.toFixed(1)}ms`);
});

test('triageApprovalDetails WeakMap memoization parses args JSON once, and $state.raw stores stay unproxied', () => {
  const approval = {
    id: 'a1',
    kind: 'tool_call',
    tool: 'db.write',
    title: 'Write row',
    detail: 'Update ledger balance',
    args_redacted_json: JSON.stringify({ table: 'ledger', amount: 42, memo: 'settlement' }),
    risk_label: 'high',
    requested_by: 'agent-1',
    requested_by_kind: 'agent',
    requested_by_session_id: 's-1',
  } as unknown as McpApproval;

  let parseCalls = 0;
  const origParse = JSON.parse;
  JSON.parse = ((...args: Parameters<typeof JSON.parse>) => {
    parseCalls++;
    return origParse(...args);
  }) as typeof JSON.parse;
  try {
    const first = triageApprovalDetails(approval);
    assert.equal(first.summary, 'Approve db.write on ledger');
    assert.equal(parseCalls, 1, 'must parse args_redacted_json only once (not twice)');
    for (let i = 0; i < 100; i++) {
      assert.equal(Object.is(triageApprovalDetails(approval), first), true, 'warm calls must hit WeakMap cache');
    }
    assert.equal(parseCalls, 1, '100 repeated calls must execute 0 extra JSON.parse calls');
  } finally {
    JSON.parse = origParse;
  }

  // Verify $state.raw stores keep large payloads unproxied.
  const deepProxy = <T>(val: T): T => {
    if (val === null || typeof val !== 'object') return val;
    return new Proxy(val as object, {
      get(target, prop, recv) {
        const inner = Reflect.get(target, prop, recv);
        return typeof inner === 'object' && inner !== null ? deepProxy(inner) : inner;
      },
    }) as T;
  };
  const trackingState = Object.assign((v: unknown) => deepProxy(v), {
    raw: <T>(v: T): T => v,
    snapshot: <T>(v: T): T => v,
  });

  const { triage } = loadSource(
    new URL('../src/shell/triage.svelte.ts', import.meta.url),
    {
      '../lib/api/client': { api: { get: async () => [] } },
      '../lib/api/mcp': { mcpCpApi: {} },
      '../lib/latest': { latestOnly: () => ({ begin: () => ({ current: true, signal: new AbortController().signal }), cancel() {} }) },
      '../lib/poll': { pollWhileVisible: () => ({ stop() {} }) },
      '../lib/loadError': { loadErrorText: String },
      '../lib/router.svelte': { router: { go() {} } },
      '../lib/stores/auth.svelte': { auth: { can: () => true, me: { id: 'u1' } } },
      '../lib/stores/resource-access.svelte': { resourceAccess: { can: () => true, load: async () => {} } },
      '../lib/stores/runtimeAttention.svelte': { runtimeWaiting: () => [] },
      '../lib/stores/workspace.svelte': { ws: { sessions: [], otherWsSessions: [], needsYou: {}, workspaces: [], currentId: 'w1' } },
      '../lib/toast.svelte': { toasts: { success() {}, error() {} } },
      './triageModel': loadSource(new URL('../src/shell/triageModel.ts', import.meta.url), {
        '../lib/stores/sessionBuckets.ts': loadSource(new URL('../src/lib/stores/sessionBuckets.ts', import.meta.url), {}, {}, { relative: true }),
      }, {}, { relative: true }),
    },
    { $state: trackingState },
  );

  const rawApprovals = Array.from({ length: 1_000 }, (_, i) => ({ id: `ap-${i}`, title: `Approval ${i}` }));
  triage.approvals = rawApprovals;
  assert.equal(Object.is(triage.approvals, rawApprovals), true, 'triage.approvals must stay unproxied ($state.raw)');
  assert.equal(Object.is(triage.approvals[0], rawApprovals[0]), true);

  const rawSessions = Array.from({ length: 1_000 }, (_, i) => ({ id: `s-${i}`, provider: 'claude' }));
  triage.fetchedSessions = rawSessions;
  assert.equal(Object.is(triage.fetchedSessions, rawSessions), true, 'triage.fetchedSessions must stay unproxied ($state.raw)');

  const { loops } = loadSource(
    new URL('../src/lib/stores/loops.svelte.ts', import.meta.url),
    {
      '../api/client': { api: { get: async () => [], del: async () => {} } },
      '../loadError': { loadErrorText: String },
      '../latest': { latestOnly: () => ({ begin: () => ({ current: true }), cancel() {} }) },
    },
    { $state: trackingState },
  );
  const rawLoops = Array.from({ length: 1_000 }, (_, i) => ({ id: `loop-${i}` }));
  loops.list = rawLoops;
  assert.equal(Object.is(loops.list, rawLoops), true, 'loops.list must stay unproxied ($state.raw)');
});
