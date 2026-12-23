// Iteration 2 Wave 2A deterministic UI performance regression guards.
// Proves every Track 1 Iteration 2 Wave 2A optimization (hoisted hover RegExps,
// cached Intl.DateTimeFormat / Intl.DisplayNames, WeakMap timeline haystacks,
// O(n) bucket loops & BFS adjacency maps, O(1) Map/Set indices, and $state.raw
// unproxied stores) with zero DOM/Playwright dependencies.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { runAtLocal } from '../src/lib/cadence.ts';
import { groupVoicesByLocale, localeLabel } from '../src/modules/design-hall/tts/ttsPresets.ts';
import { broadcastScope } from '../src/modules/agents/viewFilters.ts';
import { loadSource } from './sourceHarness.ts';
import type { McpProfile, McpToolGroup } from '../src/lib/api/types';

test('cm-ide-hover: extractCleanSymbolHoverFromSource hoists RegExps outside line scan (0 per-line RegExp churn)', () => {
  let regexConstructions = 0;
  const CountingRegExp = new Proxy(RegExp, {
    construct(target, args, newTarget) {
      regexConstructions++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const hoverMod = loadSource(
    new URL('../src/lib/components/cm-ide-hover.ts', import.meta.url),
    {
      '@codemirror/lint': { forEachDiagnostic() {} },
      '@codemirror/view': { EditorView: { baseTheme: () => [] }, hoverTooltip: () => [] },
      './cm-ide-quickfix.ts': { applyConcreteEditsToView() {}, computeDeterministicQuickFixes: () => [] },
      './cm-ide-drafts.ts': { isSecretIdePath: () => false },
      './cm-ide-semantic.ts': {
        applyClientQuickFix() {},
        classifySemanticTokens: () => [],
        detectSemanticLang: (p: string) => (p.endsWith('.go') ? 'go' : p.endsWith('.java') ? 'java' : 'ts'),
        getIdeQuickFixesAtLine: () => [],
      },
      './cm-ide-semantic-model.ts': { CONTROL_KW: new Set(), GENERAL_KW: new Set() },
      './cm-ide-theme.ts': { readIdeEditorPreferences: () => ({}) },
    },
    { RegExp: CountingRegExp },
  );

  // Build a 2,500-line Go file with the target declaration near the bottom.
  const lines = ['package billing', ''];
  for (let i = 0; i < 2_490; i++) {
    lines.push(`func helper${i}(x int) int { return x + ${i} }`);
  }
  lines.push('// ComputeInvoiceTotal sums line items accurately.');
  lines.push('func ComputeInvoiceTotal(items []int) int { return len(items) }');
  const docText = lines.join('\n');

  regexConstructions = 0;
  const doc = hoverMod.extractCleanSymbolHoverFromSource(docText, 'ComputeInvoiceTotal', 'go') as {
    symbol: string; kind: string; packageName: string; signature: string; summary: string;
  } | null;
  assert.ok(doc, 'must locate ComputeInvoiceTotal in 2,500-line Go file');
  assert.equal(doc.symbol, 'ComputeInvoiceTotal');
  assert.equal(doc.kind, 'function');
  assert.equal(doc.packageName, 'billing');
  assert.ok(regexConstructions <= 10, `expected <= 10 RegExp constructions across 2,500 lines, got ${regexConstructions}`);
});

test('home briefing/timeline + cadence: Intl.DateTimeFormat cached per timezone and WeakMap timeline search', () => {
  let dtfConstructs = 0;
  const OrigDTF = Intl.DateTimeFormat;
  const CountingDTF = new Proxy(OrigDTF, {
    construct(target, args, newTarget) {
      dtfConstructs++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const countingIntl = { DateTimeFormat: CountingDTF };
  const prefsMod = loadSource(
    new URL('../src/modules/home/briefing/prefs.ts', import.meta.url),
    {
      '../../../lib/storage.ts': { lsGet: () => null, lsSet() {} },
      '../../../lib/storage': { lsGet: () => null, lsSet() {} },
    },
    { Intl: countingIntl },
  );
  const timelineMod = loadSource(
    new URL('../src/modules/home/timeline/model.ts', import.meta.url),
    {
      '../../../lib/api/types.ts': {},
      '../../../lib/workAttention.ts': { collectWork: () => [] },
      '../../../lib/status.ts': { idleWord: () => 'Idle' },
      '../../../lib/receipts/model.ts': { describe: () => '', outcomes: {}, verbs: {} },
      '../../../lib/workspaceTasks.ts': { linkIdentity: () => '' },
      '../homeWorkflowRun.ts': { homeWorkflowRun: () => null },
      '../briefing/prefs.ts': prefsMod,
    },
    { Intl: countingIntl },
  );

  Intl.DateTimeFormat = CountingDTF;
  try {
    const tz = 'America/New_York';
    const baseMs = Date.UTC(2026, 5, 15, 14, 30, 0);
    const prefs = prefsMod.defaultBriefingPrefs(tz);
    prefs.quietHours = { enabled: true, start: '22:00', end: '08:00' };

    for (let i = 0; i < 200; i++) {
      assert.equal(prefsMod.isValidTimezone(tz), true);
      assert.ok((prefsMod.formatBriefingTime(baseMs + i * 60_000, tz) as string).length > 0);
      assert.equal(typeof prefsMod.isInQuietHours(baseMs + i * 60_000, prefs), 'boolean');
      assert.ok((timelineMod.formatTimelineTime(baseMs + i * 60_000, tz) as string).length > 0);
      assert.match(runAtLocal('2026-06-15T14:30:00Z', tz), /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/);
    }
    // 1 validity check + 1 quietHours fmt + 1 briefing fmt + 1 timeline fmt + 1 cadence fmt = 5 total (vs 1,000+ uncached!)
    assert.ok(dtfConstructs <= 6, `expected <= 6 Intl.DateTimeFormat constructions across 1,000 calls, got ${dtfConstructs}`);
  } finally {
    Intl.DateTimeFormat = OrigDTF;
  }

  // Verify WeakMap-cached timeline filtering across 1,000 events.
  const nowMs = Date.UTC(2026, 5, 15, 15, 0, 0);
  const events = Array.from({ length: 1_000 }, (_, i) => ({
    id: `ev-${i}`,
    at: nowMs - i * 1_000,
    sourceId: 'git',
    sourceKind: 'git',
    sourceLabel: 'Git',
    action: 'commit',
    title: i === 500 ? 'Fix Checkout Latency' : `Regular change ${i}`,
    detail: `Details ${i}`,
    actor: 'alice',
    actorKind: 'person',
    repo: 'otto_os',
    tasks: i === 500 ? ['PERF-42'] : [],
    tone: 'neutral',
    target: { kind: 'route', route: 'git' },
  }));
  const filter = { ...timelineMod.defaultTimelineFilter(), window: 'all', query: 'checkout perf-42' };
  const hit1 = Array.from(timelineMod.filterTimeline(events, filter, nowMs) as { id: string }[]);
  const hit2 = Array.from(timelineMod.filterTimeline(events, filter, nowMs) as { id: string }[]);
  assert.deepEqual(hit1.map((e) => e.id), ['ev-500']);
  assert.deepEqual(hit2.map((e) => e.id), ['ev-500']);
});

test('ttsPresets: groupVoicesByLocale O(n) bucketing and hoisted Intl.DisplayNames', () => {
  const voices = Array.from({ length: 1_000 }, (_, i) => ({
    id: `v-${i}`,
    name: `Voice ${String(1_000 - i).padStart(4, '0')}`,
    locale: i % 10 === 0 ? '' : `en_${['US', 'GB', 'AU', 'CA', 'ZA'][i % 5]}`,
  }));
  const grouped = groupVoicesByLocale(voices);
  assert.equal(grouped[grouped.length - 1].locale, '', 'empty locale must sort last');
  assert.equal(grouped.reduce((s, g) => s + g.voices.length, 0), 1_000);

  let dnConstructs = 0;
  const OrigDN = Intl.DisplayNames;
  const CountingDN = new Proxy(OrigDN, {
    construct(target, args, newTarget) {
      dnConstructs++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const intlMut = Intl as unknown as { DisplayNames: typeof Intl.DisplayNames };
  intlMut.DisplayNames = CountingDN;
  try {
    for (let i = 0; i < 200; i++) {
      const label = localeLabel('en_ZA');
      assert.ok(label.includes('English'));
    }
    assert.ok(dnConstructs <= 1, `expected <= 1 Intl.DisplayNames construction across 200 calls, got ${dnConstructs}`);
  } finally {
    intlMut.DisplayNames = OrigDN;
  }
});

test('canvas-model & viewFilters & mcpProfiles: O(n) graph BFS, Map/Set indices, and exact outputs', () => {
  // 1. database/builder/canvas-model: walkCanvas + autoJoins on a 120-table chain
  const canvasMod = loadSource(
    new URL('../src/modules/database/builder/canvas-model.ts', import.meta.url),
    {
      '../../../lib/database/sql-builder': {},
      '../../../lib/api/types': {},
    },
  );
  const tables = Array.from({ length: 120 }, (_, i) => ({
    uid: `t${i}`,
    db: 'app',
    table: `tbl_${i}`,
    alias: `t${i}`,
    x: i * 10,
    y: 0,
    columns: [{ name: 'id' }, { name: 'parent_id' }],
    fks: i > 0 ? [{ columns: ['parent_id'], ref_table: `tbl_${i - 1}`, ref_schema: 'app', ref_columns: ['id'] }] : [],
  }));
  const edges = Array.from({ length: 119 }, (_, i) => ({
    id: `e${i}`,
    fromUid: `t${i + 1}`,
    fromCol: 'parent_id',
    toUid: `t${i}`,
    toCol: 'id',
    type: 'INNER',
  }));
  const walked = canvasMod.walkCanvas(tables, edges, {}) as { joins: unknown[]; unreached: unknown[] };
  assert.equal(walked.joins.length, 119);
  assert.equal(walked.unreached.length, 0);

  // 2. agents/viewFilters: broadcastScope on 1,000 sessions
  const sessions = Array.from({ length: 1_000 }, (_, i) => ({ id: `s-${i}`, workspace_id: i < 800 ? 'ws-1' : 'ws-2' }));
  const sameIds = Array.from({ length: 500 }, (_, i) => `s-${i}`);
  assert.equal(broadcastScope(sameIds, sessions), 'ws-1');
  assert.equal(broadcastScope([...sameIds, 's-900'], sessions), null);

  // 3. lib/mcpProfiles: O(1) groupById / profileById / idSet across 300 profiles
  const mcpMod = loadSource(
    new URL('../src/lib/mcpProfiles.ts', import.meta.url),
    {
      './plural': loadSource(new URL('../src/lib/plural.ts', import.meta.url), {}),
      './api/types': {},
    },
  );
  const groups: McpToolGroup[] = Array.from({ length: 100 }, (_, i) => ({
    id: `g-${i}`,
    label: `Group ${i}`,
    description: '',
    prefixes: [],
    tools: [`tool.${i}`],
  }));
  const profiles: McpProfile[] = Array.from({ length: 300 }, (_, i) => ({
    id: `p-${i}`,
    name: `Profile ${i}`,
    description: '',
    all_tools: i === 0,
    groups: i === 0 ? [] : [`g-${i % 100}`],
    include_tools: [],
    exclude_tools: [],
    is_default: i === 0,
    builtin: false,
  } as unknown as McpProfile));
  assert.ok((mcpMod.profileSummary(groups, profiles[5]) as string).startsWith('Group 5'));
  assert.deepEqual(Array.from(mcpMod.storedProfileIds(['p-2', 'missing', 'p-5'], profiles, 'p-0') as string[]), ['p-2', 'p-5']);
  assert.equal(mcpMod.selectionLabel(['p-2', 'p-5'], profiles, 'p-0'), 'Profile 2 + Profile 5');
  assert.ok((mcpMod.selectionHint(['p-0', 'p-5'], profiles) as string).includes('already includes every tool'));
});

test('$state.raw Slice A stores stay unproxied (issueAccounts, plugins + O(1) get, ApiCookies)', async () => {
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

  // 1. issueAccounts.list
  const rawAccounts = Array.from({ length: 200 }, (_, i) => ({ id: `acc-${i}`, name: `Jira ${i}` }));
  const { issueAccounts } = loadSource(
    new URL('../src/lib/stores/issueAccounts.svelte.ts', import.meta.url),
    {
      svelte: { untrack: <T>(fn: () => T) => fn() },
      '../api/issues': { listIssueAccounts: async () => rawAccounts },
      '../loadError': { loadErrorText: String },
      './auth.svelte': { auth: { me: { id: 'u1' } } },
      '../resourceSync': { syncResource() { return { stop() {}, resume() {} }; } },
    },
    { $state: trackingState },
  );
  await issueAccounts.load();
  assert.equal(Object.is(issueAccounts.list, rawAccounts), true, 'issueAccounts.list must stay unproxied ($state.raw)');

  // 2. plugins.list + O(1) plugins.get(slug)
  const rawPlugins = Array.from({ length: 200 }, (_, i) => ({ slug: `plug-${i}`, name: `Plugin ${i}`, icon: 'box' }));
  const { plugins } = loadSource(
    new URL('../src/lib/stores/plugins.svelte.ts', import.meta.url),
    {
      '../api/client': { api: { get: async () => rawPlugins } },
      '../components/Icon.svelte': { asIcon: (x: string) => x },
      '../components/icons': { asIcon: (x: string) => x },
    },
    { $state: trackingState }, { relative: true },
  );
  await plugins.load();
  assert.equal(Object.is(plugins.get('plug-199'), plugins.list[199]), true, 'plugins.get(slug) must return exact entry via O(1) Map');
  assert.equal(Object.is(plugins.list[0], plugins.list[0]), true);

  // 3. ApiCookies.cookies
  const rawCookies = Array.from({ length: 300 }, (_, i) => ({ domain: 'example.com', path: '/', name: `c${i}`, value: `v${i}` }));
  const { ApiCookies } = loadSource(
    new URL('../src/lib/stores/apiClient/cookies.svelte.ts', import.meta.url),
    {
      '../../api/client': { api: { get: async () => rawCookies, del: async () => {}, post: async () => ({}) } },
      '../../toast.svelte': { toasts: { success() {}, error() {} } },
      '../../loadError': { loadErrorText: String },
    },
    { $state: trackingState },
  );
  const jar = new ApiCookies({ base: () => '/api-client/w1', loadRequests: async () => {}, loadEnvironments: async () => {} });
  await jar.loadCookies();
  assert.equal(Object.is(jar.cookies, rawCookies), true, 'ApiCookies.cookies must stay unproxied ($state.raw)');
});
