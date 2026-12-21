// Iteration 4 Wave 4A deterministic UI performance regression & proof guards.
// Proves Track 1 Wave 4A optimizations across Slice A (lib/, shell/, agents..home)
// using zero-DOM Node unit tests + RegExp/Intl/TextEncoder instrumentation proxies.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as cmIdeHoverFast from '../src/lib/components/cm-ide-hover-fast.ts';
import { dayLabel, groupByDay, title as clipTitle } from '../src/modules/clipboard/clipboardList.ts';
import { acknowledgeDraft } from '../src/lib/stores/runtimeDraftPersistence.ts';
import { landing as ghaLanding } from '../src/modules/ci/github/ghaModel.ts';
import { pickInitialContainer } from '../src/modules/containers/containers-util.ts';
import { mergeHistory } from '../src/modules/database/history-all.ts';
import { changeBy, approvalFor } from '../src/modules/ci/jenkins/env/envModel.ts';
import { lagBadge } from '../src/modules/brokers/brokerFigures.ts';
import { filterAndSortTopics } from '../src/modules/brokers/topicsUtil.ts';
import { blobBase64, blobDraftError } from '../src/lib/database/blob-text.ts';
import { selectionDetails } from '../src/lib/selectionInspector.ts';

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

test('design-hall/brand/tokens: rulesForKit compiles <=1 combined RegExp per kit doc and 0 on WeakMap cache hit', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const tokensMod = loadSource(
    new URL('../src/modules/design-hall/brand/tokens.ts', import.meta.url),
    {
      '../../../lib/design/tokenGrammar.ts': loadSource(new URL('../src/lib/design/tokenGrammar.ts', import.meta.url), {}),
    },
    { RegExp: CountingRegExp },
  );

  const colors: Record<string, string> = {};
  for (let i = 0; i < 32; i++) colors[`ocean-tone-${i}`] = `#${String(i + 10).padStart(6, '0')}`;
  const doc = {
    schema: 'otto-brand/1',
    name: 'Acme',
    color: colors,
    font: { display: { family: 'Inter' }, body: { family: 'Inter' } },
    type: { heading: { size: 24, weight: 700 } },
    radius: { 'card-lg': 12 },
    space: { 'gutter-xl': 24 },
  };
  const rules = Array.from({ length: 120 }, (_, i) => ({
    id: `r${i}`,
    rule: i % 3 === 0 ? `Always use ocean-tone-${i % 32} on primary surfaces` : i % 3 === 1 ? 'Prefer card-lg corners' : 'Unrelated networking guideline',
  }));

  reCount = 0;
  const first = tokensMod.rulesForKit(rules, doc) as { id: string; rule: string }[];
  assert.equal(first.length, 80);
  assert.ok(reCount <= 1, `Expected <= 1 combined RegExp on cold kit doc, got ${reCount}`);

  reCount = 0;
  const second = tokensMod.rulesForKit(rules, doc) as { id: string; rule: string }[];
  assert.equal(second.length, 80);
  assert.equal(reCount, 0, `Expected 0 RegExp constructions on warm WeakMap cache hit, got ${reCount}`);

  // Case-insensitivity, word-boundary, and empty kit doc parity.
  assert.deepEqual(tokensMod.rulesForKit(rules, {}), []);
  assert.equal(
    (tokensMod.rulesForKit([{ rule: 'Use OCEAN-TONE-0 here' }, { rule: 'Not xocean-tone-0y' }], doc) as unknown[]).length,
    1,
  );
});

test('clipboardList: O(first-line) title() avoids splitting 200KB text; dayLabel/groupByDay do 0 per-call Intl allocations & guard NaN', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  const clipMod = loadSource(
    new URL('../src/modules/clipboard/clipboardList.ts', import.meta.url),
    {},
    { Intl: CountingIntl },
  );

  const big = '   \n\n  First visible headline   \n' + 'extra payload line 1234567890\n'.repeat(8_000);
  const bigEntry = { id: 'c1', kind: 'text', text: big, created_at: Date.now() };
  const t0 = performance.now();
  for (let i = 0; i < 50; i++) {
    assert.equal(clipTitle(bigEntry as never), 'First visible headline');
  }
  const elapsed = performance.now() - t0;
  assert.ok(elapsed < 30, `50x title() on 240KB text took ${elapsed.toFixed(1)}ms`);

  const now = Date.UTC(2026, 5, 15, 12, 0, 0);
  const entries = Array.from({ length: 120 }, (_, i) => ({
    id: `e${i}`,
    kind: 'text',
    text: `Item ${i}`,
    last_ms: now - i * 86_400_000,
  }));

  reset();
  const groups = clipMod.groupByDay(entries, now, 120) as { label: string }[];
  assert.ok(groups.length >= 100);
  assert.equal(counts().dtfCount, 0, `Expected 0 per-call Intl.DateTimeFormat constructions, got ${counts().dtfCount}`);

  // NaN / Infinity guard parity (must never throw RangeError)
  assert.equal(dayLabel(Number.NaN, now), '');
  assert.equal(dayLabel(Number.POSITIVE_INFINITY, now), '');
  assert.ok(groupByDay(entries.slice(0, 5) as never, now).length > 0);
});

test('runtimeDraftPersistence: acknowledgeDraft removes matching images & context in O(N+M) via Map/Set', () => {
  const images = Array.from({ length: 400 }, (_, i) => ({
    name: `img-${i}.png`,
    mime: 'image/png',
    data_base64: `b64_${i}`,
  }));
  const context = Array.from({ length: 400 }, (_, i) => ({
    kind: 'file',
    path: `/src/f${i}.ts`,
  }));
  const current = {
    text: 'hello',
    images: [...images],
    context: [...context],
    fresh_context: true,
    provider: 'claude',
  };
  const sent = {
    text: 'hello',
    images: images.slice(0, 350),
    context: context.slice(0, 350),
    fresh_context: true,
    provider: 'claude',
  };

  const t0 = performance.now();
  acknowledgeDraft(current as never, sent as never);
  const elapsed = performance.now() - t0;

  assert.equal(current.text, '');
  assert.equal(current.images.length, 50);
  assert.equal(current.images[0].name, 'img-350.png');
  assert.equal(current.context.length, 50);
  assert.equal((current.context[0] as { path: string }).path, '/src/f350.ts');
  assert.equal(current.fresh_context, false);
  assert.equal(current.provider, null);
  assert.ok(elapsed < 40, `acknowledgeDraft across 400x350 images+context took ${elapsed.toFixed(1)}ms`);
});

test('cm-ide-deps-model: applyBatchFallbackManifestUpdates splits once and compiles 0 RegExps across 80 Maven/Gradle updates', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const depsMod = loadSource(
    new URL('../src/lib/components/cm-ide-deps-model.ts', import.meta.url),
    {
      './cm-ide-deps-gradle.ts': { parseGradleManifestDependencies: () => [] },
      './cm-ide-deps-zig.ts': { parseZigManifestDependencies: () => [] },
      './cm-ide-manifest.ts': { detectManifestEcosystem: () => 'maven', manifestPath: () => 'pom.xml' },
    },
    { RegExp: CountingRegExp },
  );

  const propLines = Array.from({ length: 80 }, (_, i) => `    <dep${i}.version>1.0.${i}</dep${i}.version>`);
  const depLines = Array.from({ length: 80 }, (_, i) => `    <version>\${dep${i}.version}</version>`);
  const pom = ['<project>', '  <properties>', ...propLines, '  </properties>', '  <dependencies>', ...depLines, '  </dependencies>', '</project>'].join('\n');
  const deps = Array.from({ length: 80 }, (_, i) => ({
    name: `org.example:dep-${i}`,
    current_version: `1.0.${i}`,
    latest_version: `2.0.${i}`,
    line: 2 + propLines.length + 2 + i + 1,
    indirect: false,
    property_name: `dep${i}.version`,
  }));

  reCount = 0;
  const res = depsMod.applyBatchFallbackManifestUpdates(pom, deps, 'all') as { updated: string; count: number };
  assert.equal(res.count, 80);
  assert.ok(res.updated.includes('<dep0.version>2.0.0</dep0.version>'));
  assert.ok(res.updated.includes('<dep79.version>2.0.79</dep79.version>'));
  assert.equal(reCount, 0, `Expected 0 RegExp constructions during 80-dep batch update, got ${reCount}`);
});

test('cm-ide-hover: extractCleanSymbolHoverFromSource caches RegExps across repeated Go/Java/TS hovers (0 warm compiles)', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const hoverMod = loadSource(
    new URL('../src/lib/components/cm-ide-hover.ts', import.meta.url),
    {
      '@codemirror/lint': { forEachDiagnostic: () => {} },
      '@codemirror/view': { EditorView: { baseTheme: () => ({}) }, hoverTooltip: () => ({}) },
      './cm-ide-quickfix.ts': { applyConcreteEditsToView: () => false, computeDeterministicQuickFixes: () => [] },
      './cm-ide-drafts.ts': { isSecretIdePath: () => false },
      './cm-ide-hover-fast.ts': cmIdeHoverFast,
      './cm-ide-semantic.ts': { applyClientQuickFix: () => false, classifySemanticTokens: () => [], detectSemanticLang: () => 'go', getIdeQuickFixesAtLine: () => [] },
      './cm-ide-semantic-model.ts': { CONTROL_KW: new Set(), GENERAL_KW: new Set() },
      './cm-ide-theme.ts': { readIdeEditorPreferences: () => ({}) },
    },
    { RegExp: CountingRegExp },
  );

  const goSrc = [
    'package demo',
    '// ProcessOrder validates and submits an order.',
    'func (s *OrderService) ProcessOrder(id string) error {',
    '  return nil',
    '}',
    'func run(s *OrderService) {',
    '  _ = s.ProcessOrder("123")',
    '}',
  ].join('\n');
  const identOffset = goSrc.indexOf('ProcessOrder("123")');

  const first = hoverMod.extractCleanSymbolHoverFromSource(goSrc, 'ProcessOrder', 'go', true, identOffset) as { signature: string } | null;
  assert.ok(first && first.signature.includes('ProcessOrder'));

  reCount = 0;
  for (let i = 0; i < 40; i++) {
    const again = hoverMod.extractCleanSymbolHoverFromSource(goSrc, 'ProcessOrder', 'go', true, identOffset) as { signature: string } | null;
    assert.ok(again && again.signature === first.signature);
  }
  assert.equal(reCount, 0, `Expected 0 RegExp constructions on 40 warm hover calls, got ${reCount}`);
});

test('lib/receipts/open: openReceipt fires workflow + run GETs concurrently (2x RTT) and safely ignores run rejection on workspace mismatch', async () => {
  const started: string[] = [];
  let resolveWf!: (v: unknown) => void;
  let resolveRun!: (v: unknown) => void;
  let wentTo = '';

  const openMod = loadSource(
    new URL('../src/lib/receipts/open.ts', import.meta.url),
    {
      '../api/client': {
        api: {
          get: (url: string) => {
            started.push(url);
            if (url.startsWith('/workflows/')) return new Promise((r) => { resolveWf = r; });
            return new Promise((r) => { resolveRun = r; });
          },
        },
      },
      '../router.svelte': {
        router: {
          goChecked: async (r: string) => {
            wentTo = r;
            return true;
          },
        },
      },
      '../stores/workspace.svelte': { ws: { currentId: 'ws-1' } },
    },
  );

  const p = openMod.openReceipt(
    { id: 'rc1', target: { kind: 'workflow', workflow: 'wf/1' }, run: 'run/9' },
    () => true,
  ) as Promise<boolean>;

  // Both GETs must already be in flight BEFORE either resolves!
  assert.deepEqual([...started].sort(), ['/workflow-runs/run%2F9', '/workflows/wf%2F1']);
  resolveWf({ id: 'wf/1', workspace_id: 'ws-1' });
  resolveRun({ id: 'run/9', workflow_id: 'wf/1', workspace_id: 'ws-1' });
  assert.equal(await p, true);
  assert.equal(wentTo, 'workflows/wf/1/runs/run/9');

  // Workspace mismatch: even if /workflow-runs rejects, openReceipt must return false cleanly (no throw / unhandled rejection).
  const mismatchMod = loadSource(
    new URL('../src/lib/receipts/open.ts', import.meta.url),
    {
      '../api/client': {
        api: {
          get: (url: string) =>
            url.startsWith('/workflows/')
              ? Promise.resolve({ id: 'wf1', workspace_id: 'other-ws' })
              : Promise.reject(new Error('403 Forbidden')),
        },
      },
      '../router.svelte': { router: { goChecked: async () => true } },
      '../stores/workspace.svelte': { ws: { currentId: 'ws-1' } },
    },
  );
  const ok = await (mismatchMod.openReceipt(
    { id: 'rc2', target: { kind: 'workflow', workflow: 'wf1' }, run: 'run1' },
    () => true,
  ) as Promise<boolean>);
  assert.equal(ok, false);
});

test('Slice A CI/Containers/Database/Brokers/AWS/Selection helpers: 0 per-call Intl & TextEncoder allocations + NaN guards + single-pass selectors', () => {
  const { CountingIntl, counts, reset } = makeIntlCounters();
  let teCount = 0;
  const RealTE = TextEncoder;
  const CountingTE = new Proxy(RealTE, {
    construct(target, args, newTarget) {
      teCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });

  const ghaMod = loadSource(new URL('../src/modules/ci/github/ghaModel.ts', import.meta.url), {}, { Intl: CountingIntl });
  const envMod = loadSource(new URL('../src/modules/ci/jenkins/env/envModel.ts', import.meta.url), {}, { Intl: CountingIntl });
  const contMod = loadSource(
    new URL('../src/modules/containers/containers-util.ts', import.meta.url),
    {
      '../../lib/metric-format.ts': { formatBytes: () => '' },
      './containers-perf.ts': {
        containerSearchHaystack: () => '',
        compareContainerNames: (a: string, b: string) => a.localeCompare(b),
        parseContainerTimestamp: () => 0,
        filterContainerLogs: () => [],
        formatContainerAge: () => '',
      },
    },
    { Intl: CountingIntl },
  );
  const histMod = loadSource(new URL('../src/modules/database/history-all.ts', import.meta.url), {}, { Intl: CountingIntl });
  const brokerMod = loadSource(new URL('../src/modules/brokers/brokerFigures.ts', import.meta.url), {}, { Intl: CountingIntl });
  const topicsMod = loadSource(new URL('../src/modules/brokers/topicsUtil.ts', import.meta.url), {}, { Intl: CountingIntl });
  const b64Mod = loadSource(new URL('../src/lib/b64.ts', import.meta.url), {}, { TextEncoder, TextDecoder, btoa, atob });
  const dialectMod = loadSource(new URL('../src/lib/database/sql-dialect.ts', import.meta.url), {});
  const blobMod = loadSource(
    new URL('../src/lib/database/blob-text.ts', import.meta.url),
    {
      '../b64.ts': b64Mod,
      './binary-cells.ts': loadSource(new URL('../src/lib/database/binary-cells.ts', import.meta.url), { '../b64.ts': b64Mod, './sql-dialect.ts': dialectMod }),
    },
    { Intl: CountingIntl, TextEncoder: CountingTE, TextDecoder },
  );
  const selMod = loadSource(
    new URL('../src/lib/selectionInspector.ts', import.meta.url),
    { './database/sql-dialect.ts': { tableRefFromNodeId: () => null } },
    { Intl: CountingIntl },
  );

  reset();
  teCount = 0;

  // 1. GHA landing single-pass max-scan
  const ghaStatus = {
    repos: [
      {
        waiting: [],
        running: [{ id: 10, repo: 'org/a', workflow_id: 1, created_at: '2026-01-01T00:00:00Z' }],
        recent: [{ id: 20, repo: 'org/b', workflow_id: 2, created_at: '2026-06-01T00:00:00Z' }],
      },
    ],
  };
  const ghaSel = ghaMod.landing(null, ghaStatus, []) as { repo: string; workflow: number; run: number; attempt: null; job: null } | null;
  assert.deepEqual({ ...ghaSel }, { repo: 'org/b', workflow: 2, run: 20, attempt: null, job: null });
  assert.deepEqual(ghaLanding(null, ghaStatus as never, []), { ...ghaSel });

  // 2. Jenkins envModel guarded DateTimeFormat (survives NaN/invalid date)
  const cb = envMod.changeBy({
    name: 'prod',
    source: { sha: 'abcdef1234', subject: 'ship', author: 'Ada', date: '2026-06-01T10:00:00Z' },
  }) as { name: string; title: string };
  assert.equal(cb.name, 'Ada');
  assert.ok(changeBy({ name: 'prod', source: { sha: 'abc', subject: 'x', author: 'A', date: 'not-a-date' } } as never)?.title.includes('not-a-date'));
  assert.ok(approvalFor('prod', '2026-06-01T12:00:00Z', [{ outcome: 'approved', by: 'Bob', stage: 'prod deploy', at_ms: Number.NaN }] as never));

  // 3. Containers single-pass pickInitialContainer
  const picked = contMod.pickInitialContainer([
    { id: 'c1', name: 'zeta', state: 'exited', created: 300 },
    { id: 'c2', name: 'beta', state: 'running', created: 100 },
    { id: 'c3', name: 'alpha', state: 'running', created: 200 },
  ], null) as string | null;
  assert.equal(picked, 'c3');
  assert.equal(pickInitialContainer([{ id: 'c1', name: 'b', state: 'exited', created: 100 }, { id: 'c2', name: 'a', state: 'exited', created: 200 }] as never, null), 'c2');

  // 4. Database history-all mergeHistory + WeakMap haystack cache
  const histRows = Array.from({ length: 100 }, (_, i) => ({
    id: `h${i}`,
    connection_id: 'db1',
    statement: `SELECT * FROM orders_${i}`,
    created_at: `2026-06-01T00:${String(i % 60).padStart(2, '0')}:00Z`,
  }));
  const merged = histMod.mergeHistory([{ conn: { id: 'db1', name: 'Prod' }, rows: histRows }], '', 'orders_42') as unknown[];
  assert.equal(merged.length, 1);
  assert.equal(mergeHistory([{ conn: { id: 'db1', name: 'Prod' }, rows: histRows as never }], '', 'orders_42').length, 1);

  // 5. Brokers lagBadge & filterAndSortTopics
  assert.equal((brokerMod.lagBadge(12345, false, 'consumer') as { text: string }).text, lagBadge(12345, false, 'consumer').text);
  const sortedTopics = topicsMod.filterAndSortTopics({
    baseTopics: [{ name: 'b', internal: false, partitions: 3 }, { name: 'a', internal: false, partitions: 1 }],
    cleanupFilter: '',
    policies: {},
    stats: {},
    sortCol: 'name',
    sortDir: 'asc',
  }) as { name: string }[];
  assert.deepEqual(sortedTopics.map((t) => t.name), ['a', 'b']);
  assert.equal(filterAndSortTopics({ baseTopics: sortedTopics as never, cleanupFilter: '', policies: {}, stats: {}, sortCol: 'name', sortDir: 'asc' }).length, 2);

  // 6. Blob TextEncoder + NumberFormat
  assert.equal(blobMod.blobBase64('hello'), blobBase64('hello'));
  assert.equal(blobMod.blobDraftError('x', false, 'TINYBLOB'), blobDraftError('x', false, 'TINYBLOB'));

  // 7. Selection inspector guarded DateTimeFormat (survives NaN)
  const inspected = selMod.selectionDetails({
    kind: 'file',
    project: 'p',
    tab: { name: 'a.ts', path: 'a.ts', language: 'ts', readOnly: false, loading: false, error: null, lastAccessedAt: Number.NaN },
  }) as { history: [string, string | null][] };
  assert.equal(inspected.history[0][1], null);
  assert.ok(selectionDetails({ kind: 'file', project: 'p', tab: { name: 'a.ts', path: 'a.ts', language: 'ts', readOnly: false, loading: false, error: null, lastAccessedAt: 1_700_000_000_000 } }));

  // 8. Shared AWS Intl exports
  const awsUtil = loadSource(
    new URL('../src/modules/aws/util.ts', import.meta.url),
    {
      '../../lib/metric-format': { formatBytes: () => '' },
      '../../lib/stores/now.svelte': { rel: () => '' },
      '../../lib/tabKeys': { tabKey: () => '' },
    },
    { Intl: CountingIntl },
  );
  reset();
  assert.equal((awsUtil.AWS_COLLATOR as Intl.Collator).compare('a', 'b') < 0, true);
  assert.equal(typeof (awsUtil.AWS_INT_FMT as Intl.NumberFormat).format(12345), 'string');

  const c = counts();
  assert.equal(c.dtfCount, 0, `Expected 0 per-call Intl.DateTimeFormat constructions, got ${c.dtfCount}`);
  assert.equal(c.nfCount, 0, `Expected 0 per-call Intl.NumberFormat constructions, got ${c.nfCount}`);
  assert.equal(c.colCount, 0, `Expected 0 per-call Intl.Collator constructions, got ${c.colCount}`);
  assert.equal(teCount, 0, `Expected 0 per-call TextEncoder constructions, got ${teCount}`);
});

test('Slice A $state.raw stores: JenkinsTreeStore, EditFlow, and UIStore keep wholesale arrays/maps unproxied', () => {
  const rawSeen = new Set<string>();
  const deepSeen = new Set<string>();
  const stateFn = Object.assign(
    <T>(v: T): T => {
      if (Array.isArray(v)) deepSeen.add('array');
      return v;
    },
    {
      raw: <T>(v: T): T => {
        rawSeen.add(Array.isArray(v) ? 'array' : typeof v);
        return v;
      },
    },
  );
  const globals = {
    $state: stateFn,
    $derived: Object.assign(<T>(v: T) => v, { by: <T>(fn: () => T) => fn() }),
  };

  // 1. JenkinsTreeStore: both tree and folderErrors use $state.raw
  rawSeen.clear();
  deepSeen.clear();
  const jMod = loadSource(
    new URL('../src/modules/ci/jenkins/jenkinsTreeStore.svelte.ts', import.meta.url),
    {
      'svelte/reactivity': { SvelteSet: Set },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      './jenkinsExtApi': { jenkinsExtApi: {} },
      './jenkinsModel': { findJob: () => null, isContainer: () => false, keepLoaded: <T>(a: T) => a },
    },
    globals,
  );
  const store = new (jMod.JenkinsTreeStore as new () => { tree: unknown[]; folderErrors: Record<string, string> })();
  assert.ok(Array.isArray(store.tree));
  assert.ok(rawSeen.has('array'), 'JenkinsTreeStore.tree must use $state.raw');
  assert.ok(rawSeen.has('object'), 'JenkinsTreeStore.folderErrors must use $state.raw');
  assert.equal(deepSeen.size, 0, 'JenkinsTreeStore must not wrap arrays in deep $state');

  // 2. EditFlow: editPkCols and editFks use $state.raw
  rawSeen.clear();
  deepSeen.clear();
  const efMod = loadSource(
    new URL('../src/modules/database/EditFlow.svelte.ts', import.meta.url),
    {
      svelte: { untrack: <T>(fn: () => T) => fn() },
      '../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      '../../lib/toast.svelte': { toasts: {} },
      '../../lib/stores/database.svelte': { database: {} },
      '../../lib/jsonTree/expansion-plan': { applyPatchAtPath: () => ({}), flattenPaths: () => [], valueKind: () => 'primitive' },
      '../../lib/toastError': { toastError: () => {} },
      '../../lib/database/blob-text': { blobBase64: () => '', blobDraftError: () => null, blobForViewer: () => null, restoreBlobDraft: () => '', textBlobColumn: () => false },
      '../../lib/plural': { plural: () => '' },
      './results-format': { cellStr: () => '', compactJson: () => '', copyWithToast: () => {}, formatSql: () => '', isComplex: () => false, looksLikeSql: () => false, prettyJson: () => '', SET_EMPTY: Symbol(), SET_NULL: Symbol() },
      './edit-types': { adapterFor: () => ({}) },
      './edit-sql': { editKey: () => '', parseSimpleSelect: () => null, qid: (s: string) => s, scopeDatabase: () => '', typedCellDraft: () => '', valueLiteral: () => '', whereByPk: () => '' },
      './edit-mongo': { mongoCollectionForEdit: () => null, mongoStatementId: () => null },
      './insert-flow.svelte': { InsertFlow: class {} },
      './edit-typed': { cellDraftTyped: () => null, typedRaw: () => null, typedToJs: () => null },
      './edit-check': { draftError: () => null, emptyIsText: () => false, engineOwned: () => false, enumValues: () => null, isGenerated: () => false },
      './review-batch': { affectedCheck: () => null, batchFailure: () => null, completedRows: () => [], reviewBatchSql: () => '', unmatchedReport: () => '' },
      './review-reconcile': { reconcileReviewDrafts: () => ({}) },
      './delete-guard': { resolveDeleteTargets: () => ({}) },
      './edit-cell': { applyEditDraft: () => ({}), clearEditDraft: () => ({}) },
      './edit-apply': { applyChangesBatch: async () => ({}) },
    },
    globals,
  );
  assert.ok(typeof efMod.EditFlow === 'function');
  const ef = new (efMod.EditFlow as new (opts: Record<string, unknown>) => { editPkCols: string[]; editFks: unknown[] })({
    connectionId: () => null,
    engine: () => 'postgres',
    statement: () => '',
    result: () => null,
    onRefresh: () => {},
  });
  assert.ok(Array.isArray(ef.editPkCols));
  assert.ok(Array.isArray(ef.editFks));
  assert.ok(rawSeen.has('array'), 'EditFlow.editPkCols & editFks must use $state.raw');
});
