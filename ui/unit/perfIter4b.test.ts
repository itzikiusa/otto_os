// Iteration 4 Wave 4B deterministic UI performance regression & proof guards.
// Proves Track 1 Wave 4B optimizations across Slice B (modules/ide..workflows,
// excl. ide/security/) using zero-DOM Node unit tests + RegExp/Intl instrumentation.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { highlightMatchSegments } from '../src/modules/ide/search/ideFindInPathModel.ts';
import { coverageTree } from '../src/modules/ide/store/ideCoverageTree.ts';
import { buildDedupedBulkRepos, dedupeFsDirEntries } from '../src/modules/ide/shell/bulkRepoModel.ts';
import { resetClock } from '../src/modules/threads/runtime/usageLimit.ts';
import { outageTime } from '../src/modules/usage/usageHealth.ts';
import { budgetProblem, budgetTime, readingText } from '../src/modules/usage/unattendedBudget.ts';
import { exemptCandidates, readExempt, sameExempt, sandboxBody } from '../src/modules/settings/sandboxExempt.ts';
import { appliedOf, expiryOf } from '../src/modules/settings/memoryReview/memoryReviewModel.ts';
import { taskDefinition } from '../src/modules/scheduled-tasks/taskEdits.ts';
import { VAULT_COLLATOR, VAULT_INT_FMT } from '../src/modules/vault/graphTruncation.ts';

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

test('ideFindInPathModel: highlightMatchSegments caches compiled RegExp (1 cold, 0 warm across 100 rows)', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const mod = loadSource(
    new URL('../src/modules/ide/search/ideFindInPathModel.ts', import.meta.url),
    {},
    { RegExp: CountingRegExp },
  );

  reCount = 0;
  const first = mod.highlightMatchSegments('const order = createOrder(id);', 'order', { wholeWord: false }) as { text: string; hit: boolean }[];
  assert.equal(first.filter((s) => s.hit).length, 2);
  assert.equal(reCount, 1, `Expected 1 RegExp on cold query, got ${reCount}`);

  reCount = 0;
  for (let i = 0; i < 100; i++) {
    const segs = mod.highlightMatchSegments(`line ${i}: order -> Order`, 'order', { wholeWord: false }) as { text: string; hit: boolean }[];
    assert.equal(segs.filter((s) => s.hit).length, 2);
  }
  assert.equal(reCount, 0, `Expected 0 RegExp constructions across 100 warm highlights, got ${reCount}`);

  // Direct ESM parity
  assert.equal(highlightMatchSegments('foo bar foo', 'foo', { wholeWord: true }).filter((s) => s.hit).length, 2);
});

test('ideProjectMemory, ideCoverageTree, bulkRepoModel: 0 per-call Intl.Collator & exact depth/coverage/dedup ordering', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  const memMod = loadSource(
    new URL('../src/modules/ide/store/ideProjectMemory.ts', import.meta.url),
    { '../../../lib/storage': { lsGet: () => null, lsSet: () => {} } },
    { Intl: CountingIntl },
  );
  const covMod = loadSource(new URL('../src/modules/ide/store/ideCoverageTree.ts', import.meta.url), {}, { Intl: CountingIntl });
  const repoMod = loadSource(new URL('../src/modules/ide/shell/bulkRepoModel.ts', import.meta.url), {}, { Intl: CountingIntl });

  reset();

  // 1. expandedToRemember: parents before children with precomputed slash depth
  const expanded: Record<string, boolean> = {};
  for (let i = 0; i < 60; i++) {
    expanded[`/repo/pkg${i}/sub/leaf`] = true;
    expanded[`/repo/pkg${i}`] = true;
    expanded[`/repo/pkg${i}/sub`] = true;
  }
  const remembered = memMod.expandedToRemember(expanded, ['/repo']) as string[];
  assert.equal(remembered[0], '/repo/pkg0');
  assert.ok(remembered.indexOf('/repo/pkg1') < remembered.indexOf('/repo/pkg1/sub'));
  assert.deepEqual([...(memMod.expandedToRemember({ '/repo/a/b': true, '/repo/a': true, '/repo': true }, ['/repo']) as string[])], ['/repo/a', '/repo/a/b']);

  // 2. coverageTree: single-pass directory totals + hoisted collator
  const covFiles = [
    { path: 'src/b.ts', covered: [1, 2], partial: [3], missed: [4] },
    { path: 'src/a.ts', covered: [1], partial: [], missed: [2, 3, 4] },
    { path: 'lib/z.ts', covered: [1, 2, 3, 4], partial: [], missed: [] },
  ];
  const tree = covMod.coverageTree(covFiles, '') as { dir: string; covered: number; total: number; files: { name: string }[] }[];
  assert.deepEqual([...tree.map((d) => d.dir)], ['lib', 'src']);
  assert.equal(tree[1].covered, 4);
  assert.equal(tree[1].total, 8);
  assert.deepEqual([...tree[1].files.map((f) => f.name)], ['a.ts', 'b.ts']);
  assert.equal(coverageTree(covFiles as never, '').length, 2);

  // 3. bulkRepoModel: dedup + hoisted collator
  const repos = [
    { name: 'zeta', path: '/ws/zeta', languages: ['go'] },
    { name: 'alias_alpha', path: '/ws/alpha/', languages: ['rust'] },
    { name: 'alpha', path: '/ws/alpha', languages: ['rust'] },
  ];
  const deduped = repoMod.buildDedupedBulkRepos(repos) as { entries: { name: string; path: string }[] };
  assert.deepEqual([...deduped.entries.map((e) => e.name)], ['alpha', 'zeta']);
  assert.equal(buildDedupedBulkRepos(repos as never).entries.length, 2);
  assert.equal(dedupeFsDirEntries([{ name: 'b', path: '/b', kind: 'dir' }, { name: 'a', path: '/a', kind: 'dir' }]).map((e) => e.name).join(','), 'a,b');

  assert.equal(counts().colCount, 0, `Expected 0 per-call Intl.Collator constructions, got ${counts().colCount}`);
});

test('threadGitMenus: saveWorktreeSetup fires /worktrees and /settings GETs concurrently (2x RTT)', async () => {
  const started: string[] = [];
  let resolveWt!: (v: unknown) => void;
  let resolveSettings!: (v: unknown) => void;
  let putBody: unknown = null;

  let menuItems: { label?: string; action?: () => void; children?: { label?: string; action?: () => void }[] }[] = [];
  const mod = loadSource(
    new URL('../src/modules/threads/threadGitMenus.ts', import.meta.url),
    {
      '../../lib/api/client': {
        api: {
          get: (url: string) => {
            started.push(url);
            if (url.includes('/worktrees')) return new Promise((r) => { resolveWt = r; });
            return new Promise((r) => { resolveSettings = r; });
          },
          put: async (_url: string, body: unknown) => {
            putBody = body;
            return {};
          },
        },
        postNdjsonStream: async () => {},
      },
      '../../lib/api/git': { gitApi: {} },
      '../../lib/clipboard': { copyWithToast: async () => {} },
      '../../lib/confirm.svelte': { confirmer: { promptText: async () => 'npm ci' } },
      '../../lib/contextmenu.svelte': { ctxMenu: { showAt: (_a: unknown, items: typeof menuItems) => { menuItems = items; } } },
      '../../lib/loadError': { loadErrorText: String },
      '../../lib/router.svelte': { router: { go: () => {} } },
      '../../lib/stores/git.svelte': { git: {} },
      '../../lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', ws: { currentId: 'w1' } },
      '../../lib/toast.svelte': { toasts: { success: () => {} } },
      '../../lib/toastError': { toastError: () => {} },
      './threadsHelpers': { compactPath: (s: string) => s, projectNameFromCwd: (s: string) => s },
      './worktreeProjects.svelte': { worktreeProjects: {} },
      './threadsStore.svelte': { threads: { scriptsFor: () => [{ name: 'Setup', command: 'npm ci' }], setInspectorTab: () => {} } },
    },
  );

  (mod.openOpenInMenu as (a: unknown, o: unknown) => void)(
    {},
    { repo: { id: 'repo/1', name: 'r', path: '/main' }, cwd: '/main' },
  );
  const setupMenu = menuItems.find((i) => i.children?.some((c) => c.label?.includes('Setup')));
  const runItem = setupMenu?.children?.find((c) => c.label?.includes('Setup'));
  assert.ok(runItem?.action, 'Expected worktree setup menu item');
  runItem.action();
  await Promise.resolve();
  // Both GETs must already be in flight BEFORE either resolves!
  assert.deepEqual([...started].sort(), ['/repos/repo%2F1/worktrees?light=true', '/settings']);
  resolveWt([{ path: '/main', is_main: true }]);
  resolveSettings({ worktree_setup: {} });
  await new Promise((r) => setTimeout(r, 15));
  assert.ok(putBody && typeof putBody === 'object');
});

test('Slice B Intl/Time/Collator helpers: 0 per-call Intl allocations + NaN/Infinity/empty-tz guards', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  const paneMod = loadSource(
    new URL('../src/modules/threads/runtime/paneStrip.ts', import.meta.url),
    {
      '../../../lib/loadError': { loadErrorText: String },
      './childThreads': { childState: () => 'idle' },
      './council': { councilMembers: () => [], councilOf: () => null },
      './turnUsage': { threadTokenTotal: () => 0 },
    },
    { Intl: CountingIntl },
  );
  const limitMod = loadSource(new URL('../src/modules/threads/runtime/usageLimit.ts', import.meta.url), {}, { Intl: CountingIntl });
  const healthMod = loadSource(new URL('../src/modules/usage/usageHealth.ts', import.meta.url), {}, { Intl: CountingIntl });
  const budgetMod = loadSource(new URL('../src/modules/usage/unattendedBudget.ts', import.meta.url), {}, { Intl: CountingIntl });
  const postureMod = loadSource(
    new URL('../src/modules/settings/securityPosture.ts', import.meta.url),
    { '../../lib/plural': { plural: (n: number, s: string) => `${n} ${s}` } },
    { Intl: CountingIntl },
  );
  const sandboxMod = loadSource(new URL('../src/modules/settings/sandboxExempt.ts', import.meta.url), {}, { Intl: CountingIntl });
  const memRevMod = loadSource(new URL('../src/modules/settings/memoryReview/memoryReviewModel.ts', import.meta.url), {}, { Intl: CountingIntl });
  const taskMod = loadSource(new URL('../src/modules/scheduled-tasks/taskEdits.ts', import.meta.url), {}, { Intl: CountingIntl });

  // Warm lazy caches once (unattendedBudget UTC + taskEdits lazy collator)
  budgetMod.budgetTime('2026-06-01T10:00:00Z', 'UTC');
  taskMod.taskDefinition({ kind: 'prompt', prompt: 'w', destination: { b: 2, a: 1 } });
  reset();

  // 1. paneStrip
  assert.equal(paneMod.askSeatsText([{ status: 'idle' }, { status: 'dormant' }, { status: 'closed' }]), '2 models (1 stopped — it will restart)');
  const peers = paneMod.projectPeers({ id: '1', cwd: '/repo/', workspace_id: 'w1' }, [
    { id: '1', cwd: '/repo', workspace_id: 'w1', archived: false },
    { id: '2', cwd: '/repo', workspace_id: 'w1', archived: false },
  ]) as { id: string }[];
  assert.deepEqual([...peers.map((p) => p.id)], ['2']);
  const cands = paneMod.addCandidates(
    [
      { id: 'a', archived: false, status: 'idle', last_active_at: '2026-01-01T00:00:00Z' },
      { id: 'b', archived: false, status: 'working', last_active_at: '2026-06-01T00:00:00Z' },
    ],
    [],
    () => false,
  ) as { id: string }[];
  assert.deepEqual([...cands.map((c) => c.id)], ['b', 'a']);

  // 2. usageLimit resetClock (finite + NaN safety)
  const now = Date.UTC(2026, 5, 15, 10, 0, 0);
  assert.ok((limitMod.resetClock(now + 3600_000, now) as string).length > 0);
  assert.equal(limitMod.resetClock(Number.NaN, now), '');
  assert.equal(resetClock(Number.POSITIVE_INFINITY, now), '');

  // 3. usageHealth outageTime
  assert.ok((healthMod.outageTime('2026-06-15T11:00:00Z', new Date(now)) as string).length > 0);
  assert.equal(outageTime('not-a-date', new Date(now)), 'not-a-date');

  // 4. unattendedBudget warm timezone cache + NaN + empty-tz fallback parity
  for (let i = 0; i < 20; i++) {
    assert.ok((budgetMod.budgetTime('2026-06-01T10:00:00Z', 'UTC') as string).includes('2026'));
    assert.ok((budgetMod.readingText({ login: 'a', window: 'w', left_percent: 42.5, observed_at: '2026-06-01T10:00:00Z', current: true }, 'UTC') as string).includes('42.5%'));
  }
  assert.equal(budgetTime('not-a-date', 'UTC'), 'Invalid Date');
  assert.ok(budgetTime('2026-06-01T10:00:00Z', '').includes('GMT'));
  assert.ok(readingText({ login: 'a', window: 'w', left_percent: 10, observed_at: '2026-06-01T10:00:00Z', current: true } as never, 'UTC').includes('10%'));
  assert.equal(budgetProblem({ login: 'a', window: 'w', reserve_percent: 40, interval_minutes: 30, timezone: 'UTC', stop_at: '2026-06-02T02:00', renew_until: null } as never, [{ login: 'a', window: 'w' }] as never), '');

  // 5. securityPosture & sandboxExempt & memoryReviewModel & taskEdits & vault
  const sortedChecks = postureMod.sortChecks([
    { id: '2', status: 'pass', title: 'B', category: 'auth' },
    { id: '1', status: 'fail', title: 'A', category: 'auth' },
  ]) as { id: string }[];
  assert.deepEqual([...sortedChecks.map((c) => c.id)], ['1', '2']);
  assert.deepEqual([...(sandboxMod.exemptCandidates(['codex', 'claude'], {}, []) as string[])], exemptCandidates(['codex', 'claude'], {}, []));
  assert.equal(sameExempt(['a', 'b'], ['b', 'a']), true);
  assert.equal(readExempt({ exempt_providers: ['b', 'a'] }).join(','), 'a,b');
  assert.equal(sandboxBody(undefined, true, 'none', ['b', 'a']).exempt_providers?.join(','), 'a,b');
  assert.ok((memRevMod.appliedOf({ access_count: 2, last_accessed_at: '2026-06-01T10:00:00Z' }) as string).includes('2 times'));
  assert.ok(appliedOf({ access_count: 1, last_accessed_at: 'bad-date' }).includes('bad-date'));
  assert.ok(expiryOf({ expires_at: 'bad-date' }).includes('bad-date'));
  assert.equal(
    taskMod.taskDefinition({ kind: 'prompt', prompt: 'hi', destination: { b: 2, a: 1 } }),
    taskDefinition({ kind: 'prompt', prompt: 'hi', destination: { b: 2, a: 1 } } as never),
  );
  assert.equal(VAULT_COLLATOR.compare('a', 'b') < 0, true);
  assert.equal(typeof VAULT_INT_FMT.format(12345), 'string');

  const c = counts();
  assert.equal(c.dtfCount, 0, `Expected 0 per-call Intl.DateTimeFormat constructions, got ${c.dtfCount}`);
  assert.equal(c.nfCount, 0, `Expected 0 per-call Intl.NumberFormat constructions, got ${c.nfCount}`);
  assert.equal(c.colCount, 0, `Expected 0 per-call Intl.Collator constructions, got ${c.colCount}`);
});

test('ideDockPrefs & Slice B $state.raw stores: cached O(1) hiddenSet and unproxied wholesale arrays', () => {
  // 1. ideDockPrefs cached Set tracks reference updates
  let prefs = { hiddenDockTabs: ['console', 'problems'] };
  const dockMod = loadSource(
    new URL('../src/modules/ide/debug/ideDockPrefs.svelte.ts', import.meta.url),
    {
      '../../../lib/idePreferences.svelte': {
        IDE_PREFS_EVENT: 'e',
        IDE_PREFS_STORAGE_KEY: 'k',
        idePreferences: {
          get current() { return prefs; },
          update(patch: Partial<typeof prefs>) { prefs = { ...prefs, ...patch }; },
        },
      },
    },
  );
  const dp = dockMod.ideDockPrefs as {
    isDockTabHidden(id: string): boolean;
    toggleDockTabHidden(id: string, all: readonly string[]): void;
    ensureDockTabVisible(id: string): void;
  };
  assert.equal(dp.isDockTabHidden('console'), true);
  assert.equal(dp.isDockTabHidden('terminal'), false);
  dp.toggleDockTabHidden('terminal', ['console', 'problems', 'terminal']); // cannot hide last visible tab
  assert.equal(dp.isDockTabHidden('terminal'), false);
  dp.ensureDockTabVisible('console');
  assert.equal(dp.isDockTabHidden('console'), false);

  // 2. $state.raw Slice B stores stay unproxied
  const rawSeen: string[] = [];
  const deepArrays: unknown[] = [];
  const stateFn = Object.assign(
    <T>(v: T): T => {
      if (Array.isArray(v)) deepArrays.push(v);
      return v;
    },
    {
      raw: <T>(v: T): T => {
        if (Array.isArray(v)) rawSeen.push('array');
        return v;
      },
    },
  );
  const globals = {
    $state: stateFn,
    $derived: Object.assign(<T>(v: T) => v, { by: <T>(fn: () => T) => fn() }),
  };

  const coMod = loadSource(
    new URL('../src/modules/product/caseOrder.svelte.ts', import.meta.url),
    {
      svelte: { tick: async () => {} },
      '../../lib/announce.svelte': { announce: () => {} },
      '../../lib/toastError': { toastError: () => {} },
    },
    globals,
  );
  assert.ok(typeof coMod.CaseOrder === 'function');
  new (coMod.CaseOrder as new (opts: Record<string, unknown>) => unknown)({
    ids: () => [],
    save: async () => {},
  });
  assert.ok(rawSeen.length >= 1, 'caseOrder.ids must use $state.raw');
  assert.equal(deepArrays.length, 0, 'caseOrder must not wrap arrays in deep $state');

  rawSeen.length = 0;
  deepArrays.length = 0;
  const svcMod = loadSource(
    new URL('../src/modules/ide/services/ideServicesLive.svelte.ts', import.meta.url),
    {
      '../../../lib/loadError': { loadErrorText: String },
      '../store/ideTypes': { streamIdeSse: () => () => {} },
    },
    globals,
  );
  assert.ok(svcMod.ideServicesLive, 'ideServicesLive singleton must be exported');
  assert.ok(rawSeen.length >= 1, 'ideServicesLive.runs must use $state.raw');
  assert.equal(deepArrays.length, 0, 'ideServicesLive must not wrap arrays in deep $state');
});
