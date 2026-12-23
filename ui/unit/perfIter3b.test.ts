import test from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { formatMarkup, validateMarkup } from '../src/modules/ide/filetools/lib/xml.ts';
import { diagramLayout } from '../src/modules/loops/diagramLayout.ts';
import { graphError, graphLayers } from '../src/modules/loops/graph.ts';
import { structuredModel } from '../src/modules/vault/structuredNote.ts';
import { openApiBodySchemas, openApiExample, openApiParams, openApiResponses } from '../src/modules/vault/openApiHelpers.ts';
import { categoryCounts, filterGroups, groupSkills } from '../src/modules/skills-lab/skillGroups.ts';
import { pickTestTarget } from '../src/modules/ide/agentDebug/ideAgentTarget.ts';
import { compileFileMask, matchesFileMask } from '../src/modules/ide/search/ideQuickOpenModel.ts';
import { argsLine, recentDenials, summarySentences } from '../src/modules/mcp/mcpHome.ts';
import { nextRunWords, railOrder } from '../src/modules/personal-agents/agentHome.ts';
import { statText, statTitle } from '../src/modules/insights/insightsListHelpers.ts';

function makeCountingIntl() {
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
    reset: () => { dtfCount = 0; nfCount = 0; colCount = 0; },
  };
}

function makeCountingRegExp() {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
    apply(target, thisArg, args) {
      reCount++;
      return Reflect.apply(target, thisArg, args);
    },
  });
  return {
    CountingRegExp,
    get: () => reCount,
    reset: () => { reCount = 0; },
  };
}

test('ideServicesModel: O(C+R+D) serviceRows, hoisted Intl.Collator & WeakMap search haystacks', () => {
  const intl = makeCountingIntl();
  const mod = loadSource(
    new URL('../src/modules/ide/services/ideServicesModel.ts', import.meta.url),
    { '../../../lib/storage': { lsGet: () => null, lsSet: () => {} } },
    { Intl: intl.CountingIntl },
  );

  const configs = Array.from({ length: 400 }, (_, i) => ({
    id: `cfg-${i}`,
    name: `Service ${String(i).padStart(3, '0')}`,
    runner: i % 2 === 0 ? 'go' : 'node',
  }));
  const runs = [
    ...Array.from({ length: 400 }, (_, i) => ({ id: `r-old-${i}`, config_id: `cfg-${i}`, title: `Service ${String(i).padStart(3, '0')}`, status: 'passed' })),
    ...Array.from({ length: 100 }, (_, i) => ({ id: `r-live-${i}`, config_id: `cfg-${i * 4}`, title: `Service ${String(i * 4).padStart(3, '0')}`, status: 'running' })),
    { id: 'r-title', config_id: 'deleted-id', title: 'Service 003', status: 'running' },
  ];
  const debugs = Array.from({ length: 50 }, (_, i) => ({
    id: `dbg-${i}`,
    configId: `cfg-${i * 8 + 1}`,
    state: 'running',
    stopping: false,
  }));

  intl.reset();
  const t0 = performance.now();
  const rows = Array.from(mod.serviceRows(configs, runs, debugs, (c: { id: string }) => (Number(c.id.slice(4)) % 2 === 0 ? '/repo/a' : '/repo/b')) as Array<{ cfg: { id: string }; live: boolean; run: { id: string } | null; debug: { id: string } | null }>);
  assert.equal(rows.length, 400);
  // Running run beats earlier passed run in O(R) pass
  assert.equal(rows[0].run?.id, 'r-live-0');
  assert.equal(rows[0].live, true);
  // Fallback match by title when config_id is not in active configs
  assert.equal(rows[3].run?.id, 'r-title');
  assert.equal(rows[3].live, true);
  // Debug session matched in O(1)
  assert.equal(rows[1].debug?.id, 'dbg-0');
  assert.equal(rows[1].live, true);

  for (let i = 0; i < 10; i++) {
    const items = Array.from(mod.serviceItems(rows, i % 2 === 0 ? 'service 0' : 'node', [], (g: string) => g) as unknown[]);
    assert.ok(items.length > 0);
  }
  const elapsed = performance.now() - t0;
  assert.equal(intl.counts().colCount, 0, 'Expected 0 per-call Collator constructions');
  assert.ok(elapsed < 500, `Expected fast linear serviceRows/serviceItems, got ${elapsed.toFixed(1)}ms`);
});

test('ide/filetools/lib/xml & format: cached raw-close RegExps, O(N) inline memo & sticky JSON scanner', () => {
  const re = makeCountingRegExp();
  const xmlMod = loadSource(
    new URL('../src/modules/ide/filetools/lib/xml.ts', import.meta.url),
    {},
    { RegExp: re.CountingRegExp },
  );
  const fmtMod = loadSource(
    new URL('../src/modules/ide/filetools/lib/format.ts', import.meta.url),
    {
      '../../../../lib/database/sql-util.ts': { maskQueryPlaceholders: (s: string) => ({ masked: s, tokens: [] }), unmaskQueryPlaceholders: (s: string) => s },
      '../../../../lib/loadError.ts': { loadErrorText: (e: unknown) => String(e) },
      './csv.ts': { parseCsv: () => [], stringifyCsv: () => '' },
      './xml.ts': { formatMarkup, MarkupError: Error, validateMarkup },
    },
  );

  // Build 1,200-tag HTML with repeated <script>/<style> blocks and deep nesting
  const parts: string[] = ['<html><body>'];
  for (let i = 0; i < 200; i++) {
    parts.push(`<div class="c${i}"><span><b>item ${i}</b></span><script>var x=${i};</script><style>.a${i}{color:red}</style></div>`);
  }
  parts.push('</body></html>');
  const html = parts.join('');

  re.reset();
  const t0 = performance.now();
  const formatted = xmlMod.formatMarkup(html, 'html', 2) as string;
  const formattedAgain = xmlMod.formatMarkup(formatted, 'html', 2) as string;
  const elapsed = performance.now() - t0;
  assert.equal(formatted, formattedAgain, 'formatMarkup must remain idempotent');
  assert.ok(re.get() <= 4, `Expected <= 4 RegExp constructions across 1,200-tag HTML, got ${re.get()}`);
  assert.ok(elapsed < 500, `Expected linear HTML formatting, got ${elapsed.toFixed(1)}ms`);

  // Regression: a long preceding sibling must NEVER poison memo for a short following sibling
  const longText = 'x'.repeat(110);
  const siblingOut = formatMarkup(`<div><span>${longText}</span><span class="b"><b>Short!</b></span></div>`, 'html', 2);
  assert.ok(siblingOut.includes('  <span class="b"><b>Short!</b></span>'), `Short sibling must stay on one line:\n${siblingOut}`);

  // Verify direct XML validation + deep inline tree parity
  assert.equal(validateMarkup('<root><a x="1">hi</a></root>', 'xml'), null);
  const bigJson = `[${Array.from({ length: 2_000 }, (_, i) => `${i}.25`).join(',')}, bad]`;
  const off = fmtMod.jsonErrorOffset(bigJson) as number;
  assert.ok(off > bigJson.length - 10 && off < bigJson.length, `Expected offset near 'bad', got ${off}`);
});

test('ideLangAnalyzer, ideAgentTarget & ideQuickOpenModel: 0 per-call RegExp churn & cached masks', () => {
  const re = makeCountingRegExp();
  const intl = makeCountingIntl();
  const langMod = loadSource(
    new URL('../src/modules/ide/editor/ideLangAnalyzer.ts', import.meta.url),
    { '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) } },
    { RegExp: re.CountingRegExp, Intl: intl.CountingIntl },
  );
  const targetMod = loadSource(
    new URL('../src/modules/ide/agentDebug/ideAgentTarget.ts', import.meta.url),
    {},
    { RegExp: re.CountingRegExp },
  );
  const qoMod = loadSource(
    new URL('../src/modules/ide/search/ideQuickOpenModel.ts', import.meta.url),
    {},
    { RegExp: re.CountingRegExp },
  );

  const shContent = [
    '#!/usr/bin/env bash',
    'export build_app=1',
    'function deploy_app() {',
    '  echo $build_app',
    '}',
  ].join('\n');
  const goSuite = [
    'package demo',
    'func TestBillingSuite(t *testing.T) { suite.Run(t, new(BillingSuite)) }',
    'func (s *BillingSuite) TestChargeCard() {}',
  ].join('\n');

  re.reset();
  intl.reset();
  // Shell jump + regex-metachar symbol safety (must not throw or allocate RegExp)
  const fnJump = langMod.resolveLocalFastDive('/a/run.sh', '/a', shContent, 4, 'deploy_app') as { line: number } | null;
  assert.equal(fnJump?.line, 3);
  const varJump = langMod.resolveLocalFastDive('/a/run.sh', '/a', shContent, 4, '$build_app') as { line: number } | null;
  assert.equal(varJump?.line, 2);
  assert.equal(langMod.resolveLocalFastDive('/a/run.sh', '/a', shContent, 4, 'foo[bar+('), null);

  // JSON deep sort with 0 per-call Collators
  const sorted = langMod.transformJsonText('{"b":{"z":1,"a":2},"a":3}', 'sort') as { ok: true; text: string };
  assert.equal(sorted.ok, true);
  assert.equal(intl.counts().colCount, 0);

  // Go testify suite resolution with 0 per-call RegExp
  const picked = targetMod.pickTestTarget([], goSuite, 'go', 'TestChargeCard') as { testName: string };
  assert.equal(picked.testName, 'TestBillingSuite/TestChargeCard');
  assert.equal(re.get(), 0, `Expected 0 RegExp constructions across langAnalyzer & agentTarget, got ${re.get()}`);
  assert.equal(pickTestTarget([], goSuite, 'go', 'TestChargeCard').testName, 'TestBillingSuite/TestChargeCard');

  // File mask compiled once and cached across 500 matches
  re.reset();
  assert.ok(compileFileMask('*.ts, !*.test.ts'));
  for (let i = 0; i < 500; i++) {
    assert.equal(qoMod.matchesFileMask(`file${i}.ts`, `src/file${i}.ts`, '*.ts, !*.test.ts'), true);
    assert.equal(qoMod.matchesFileMask(`file${i}.test.ts`, `src/file${i}.test.ts`, '*.ts, !*.test.ts'), false);
  }
  assert.ok(re.get() <= 2, `Expected <= 2 RegExp constructions for cached file mask, got ${re.get()}`);
  assert.equal(matchesFileMask('app.ts', 'src/app.ts', '*.ts, !*.test.ts'), true);
});

test('loops/diagramLayout & graph: O(V+E) layered Kahn layout, cycle fallback & linear graphError', () => {
  const nodes = Array.from({ length: 16 }, (_, i) => ({
    id: `t-${i}`,
    title: `Task ${i}`,
    instructions: `Do ${i}`,
    depends_on: i > 0 ? [`t-${i - 1}`] : [],
    criterion_ids: [`c-${i}`],
  }));
  const edges = nodes.slice(1).map((n, i) => ({ from: `t-${i}`, to: n.id }));
  const criteria = nodes.map((_, i) => ({
    id: `c-${i}`,
    text: `Crit ${i}`,
    verify_kind: i === 15 ? 'human' : 'auto',
  }));

  const layers = graphLayers({ nodes });
  assert.equal(layers.length, 16);
  assert.equal(layers[0][0].id, 't-0');
  assert.equal(layers[15][0].id, 't-15');
  assert.equal(graphError({ nodes }, criteria as never), null);

  // Human criterion on a non-final node is rejected
  const badCriteria = criteria.map((c, i) => (i === 5 ? { ...c, verify_kind: 'human' } : c));
  assert.match(graphError({ nodes }, badCriteria as never) ?? '', /human acceptance/i);

  // diagramLayout places every node in dependency order and handles cycles cleanly
  const layout = diagramLayout(nodes, edges, 900, false);
  assert.equal(layout.nodes.length, 16);
  for (let i = 1; i < layout.nodes.length; i++) {
    assert.ok(layout.nodes[i].y > layout.nodes[i - 1].y);
  }
  const cyclic = diagramLayout(
    [{ id: 'a', title: 'A' }, { id: 'b', title: 'B' }],
    [{ from: 'a', to: 'b' }, { from: 'b', to: 'a' }],
    600,
    false,
  );
  assert.equal(cyclic.nodes.length, 2);
});

test('vault/structuredNote & openApiHelpers: O(1) outgoing/fm indices & O(S+O) param dedup', () => {
  const outgoing = Array.from({ length: 200 }, (_, i) => ({
    raw_target: `services/svc-${i}.md`,
    dst_path: `services/svc-${i}.md`,
    alias: `Service ${i}`,
  }));
  const note = {
    meta: {
      path: 'services/gateway.md',
      title: 'Gateway',
      okf_type: 'service',
      frontmatter: {
        Status: 'active',
        Owners: ['platform'],
        Dependencies: ['svc-0', 'svc-99', 'Service 199'],
        Datastores: ['orders-db'],
      },
      tags: ['core', 'core'],
      headings: [{ level: 2, text: 'Overview' }, { level: 2, text: 'Dependencies' }],
      reserved: false,
    },
    raw: '# Gateway\n## Overview\nRoutes traffic.\n',
    outgoing,
  };
  const model = structuredModel(note);
  assert.ok(model);
  const deps = model.cards.find((c) => c.key === 'dependencies');
  assert.equal(deps?.items.length, 3);
  assert.equal(deps?.items[0].path, 'services/svc-0.md');
  assert.equal(deps?.items[1].path, 'services/svc-99.md');
  assert.equal(deps?.items[2].path, 'services/svc-199.md');

  // openApiParams O(S+O) Set dedup preserves own-over-shared precedence and drops body params
  const spec = {};
  const own = Array.from({ length: 50 }, (_, i) => ({ name: `p${i}`, in: 'query' }));
  const shared = [
    ...Array.from({ length: 50 }, (_, i) => ({ name: `p${i}`, in: 'query', description: 'shared-dup' })),
    { name: 'id', in: 'path' },
    { name: 'payload', in: 'body' },
  ];
  const merged = openApiParams(spec, { parameters: own }, { parameters: shared });
  assert.equal(merged.length, 51);
  assert.equal(merged.some((p) => p.description === 'shared-dup' || p.in === 'body'), false);

  // WeakMap memoization: openApiExample stringifies once across 50 calls, and bodySchemas/responses return cached refs
  const op = {
    requestBody: { content: { 'application/json': { schema: { type: 'object' }, example: { id: 42, ok: true } } } },
    responses: { '200': { description: 'OK', content: { 'application/json': { schema: { type: 'string' } } } } },
  };
  const realStringify = JSON.stringify;
  let stringifyCount = 0;
  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCount++;
    return realStringify(...args);
  }) as typeof JSON.stringify;
  try {
    const b0 = openApiBodySchemas(spec, op);
    const r0 = openApiResponses(op);
    for (let i = 0; i < 50; i++) {
      assert.equal(openApiBodySchemas(spec, op), b0);
      assert.equal(openApiResponses(op), r0);
      assert.ok((openApiExample(spec, op) ?? '').includes('"id": 42'));
    }
    assert.equal(stringifyCount, 1, `Expected 1 JSON.stringify via WeakMap memoization, got ${stringifyCount}`);
  } finally {
    JSON.stringify = realStringify;
  }
});

test('skillGroups, productPageHelpers, agentHome, insightsListHelpers & mcpHome: hoisted Intl & WeakMap caches', () => {
  const intl = makeCountingIntl();
  const sgMod = loadSource(new URL('../src/modules/skills-lab/skillGroups.ts', import.meta.url), {}, { Intl: intl.CountingIntl });
  const ahMod = loadSource(
    new URL('../src/modules/personal-agents/agentHome.ts', import.meta.url),
    { '../../lib/plainText.ts': { firstLine: (s: string) => s, plainText: (s: string) => s }, '../../lib/uiCommands/personalAgentsPort.ts': { paTab: () => 'about' } },
    { Intl: intl.CountingIntl },
  );
  const ilhMod = loadSource(
    new URL('../src/modules/insights/insightsListHelpers.ts', import.meta.url),
    { './insightsParse.ts': { delta: () => null, itemStatus: () => 'new', parseSummaryCached: () => ({}), periodKey: () => '', reportMetrics: () => ({ values: {} }) } },
    { Intl: intl.CountingIntl },
  );
  const mcpMod = loadSource(new URL('../src/modules/mcp/mcpHome.ts', import.meta.url), {}, { Intl: intl.CountingIntl });

  intl.reset();
  const lib = Array.from({ length: 100 }, (_, i) => ({
    name: `skill-${String(i).padStart(3, '0')}`,
    description: `Does thing ${i}`,
    body: `# Skill ${i}`,
    category: `cat-${i % 5}`,
  }));
  const groups = Array.from(sgMod.groupSkills(lib, [], []) as unknown[]);
  assert.equal(groups.length, 100);
  for (let i = 0; i < 10; i++) {
    assert.equal((sgMod.filterGroups(groups, { query: 'thing 42' }) as unknown[]).length, 1);
  }
  assert.equal((sgMod.categoryCounts(groups) as unknown[]).length, 5);
  assert.equal(groupSkills(lib, [], []).length, 100);
  assert.equal(filterGroups(groupSkills(lib, [], []), { query: 'thing 42' }).length, 1);
  assert.equal(categoryCounts(groupSkills(lib, [], [])).length, 5);

  const now = new Date('2026-06-15T10:00:00Z');
  for (let i = 0; i < 200; i++) {
    assert.ok((ahMod.nextRunWords('2026-06-10T09:00:00Z', now) as string).length > 0);
    assert.equal(ahMod.nextRunWords('not-a-date', now), '');
    assert.ok((ilhMod.statText('sessions', 1234 + i) as string).includes('sessions'));
    assert.ok((ilhMod.statTitle('toolErrors', 500 + i) as string).includes('Tool errors'));
  }
  assert.equal(railOrder([{ id: 'b', name: 'Beta' }, { id: 'a', name: 'Alpha' }], (id) => id === 'b')[0].id, 'b');
  assert.equal(nextRunWords('invalid', now), '');
  assert.ok(statText('sessions', 1000).includes('sessions'));
  assert.ok(statTitle('sessions', 1000).includes('Sessions'));

  // mcpHome: hoisted NumberFormat + WeakMap argsLine memoization (1 JSON.parse across 50 reads)
  const realParse = JSON.parse;
  let parseCount = 0;
  JSON.parse = ((...args: Parameters<typeof JSON.parse>) => {
    parseCount++;
    return realParse(...args);
  }) as typeof JSON.parse;
  try {
    const approval = { tool: 'otto.git_push', args_redacted_json: '{"repo":"otto","branch":"main"}' };
    for (let i = 0; i < 50; i++) {
      assert.equal(argsLine(approval), 'otto.git_push · repo otto · branch main');
    }
    assert.equal(parseCount, 1, `Expected 1 JSON.parse via WeakMap memoization, got ${parseCount}`);
  } finally {
    JSON.parse = realParse;
  }
  assert.equal(recentDenials([{ kind: 't', tool: 'x', title: 't', args_redacted_json: '{}', status: 'denied', decided_at: '2026-06-14T00:00:00Z', expires_at: null }], now.getTime()), 1);
  assert.ok(summarySentences({ servers: [{ health_status: 'healthy' }], tools: [{ enabled: true, mutating: false }], rules: 1, approvalsOn: true, approvals: [], now: now.getTime() }).length >= 3);
  assert.ok((mcpMod.summarySentences({ servers: [{ health_status: 'healthy' }], tools: [], rules: 0, approvalsOn: true, approvals: [], now: now.getTime() }) as unknown[]).length >= 3);

  const c = intl.counts();
  assert.equal(c.dtfCount, 0, `Expected 0 per-call DateTimeFormat constructions, got ${c.dtfCount}`);
  assert.equal(c.nfCount, 0, `Expected 0 per-call NumberFormat constructions, got ${c.nfCount}`);
  assert.equal(c.colCount, 0, `Expected 0 per-call Collator constructions, got ${c.colCount}`);
});

test('$state.raw Slice B stores keep large wholesale payloads completely unproxied', () => {
  const rawSeen = new WeakSet<object>();
  const proxySeen = new WeakSet<object>();
  const stateRune = Object.assign(
    <T>(v: T): T => {
      if (v && typeof v === 'object') {
        const p = new Proxy(v as object, {});
        proxySeen.add(p);
        return p as T;
      }
      return v;
    },
    {
      raw<T>(v: T): T {
        if (v && typeof v === 'object') rawSeen.add(v as object);
        return v;
      },
    },
  );

  const slices = loadSource(
    new URL('../src/modules/ide/store/ideStateSlices.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: {} },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      '../../../lib/storage': { lsGet: () => null, lsSet: () => {} },
      '../shell/ideProjectHelpers': {
        canonicalRootKey: (s: string) => s,
        disambiguateLabels: (xs: { name: string }[]) => xs.map((x) => x.name),
        loadBuildToolPrefsLocal: () => ({ open: false, mavenProfiles: [], springProfiles: [], skipTests: false, offline: false }),
        normalizeRootPath: (s: string) => s,
      },
      '../shell/ideProjectRecents.svelte': { disambiguateLabels: (xs: { name: string }[]) => xs.map((x) => x.name) },
      '../shell/ideTabRestore': { buildSavedTabPayload: () => null },
      '../shell/ideTargetUtils': { ideBasename: (s: string) => s, ideTargetKey: () => 'local' },
      './ideBufferPerf': { saveWorkspaceOpenTabs: () => {} },
      './ideDebugLaunch.svelte': { leaveDebugSessionOnSwitch: () => {} },
      './ideProjectHealth.svelte': { ideProjectHealth: {} },
      './ideProjectSwitch': { enterIdeTarget: () => {}, leaveIdeTarget: () => {}, saveIdeTreeMemory: () => {} },
      './ideTabOrder': { closeRightTabPartition: () => [] },
      './ideTreeDirErrors.svelte': { ideTreeDirErrors: {} },
      './ideTreeLive': { noteIdeTreeDirListed: () => {} },
      './ideTypes': {},
    },
    { $state: stateRune, $derived: <T>(v: T) => v },
  );
  const env = new (slices.IdeTargetEnvState as new () => Record<string, unknown>)();
  const dbg = new (slices.IdeDebugState as new () => Record<string, unknown>)();
  const collab = new (slices.IdeCollabState as new () => Record<string, unknown>)();
  for (const field of ['toolchains', 'detectedSdks', 'installJobs', 'pythonVenvs', 'accelerators', 'dotenvFiles', 'runConfigs', 'detectedConfigs', 'activeMavenProfiles', 'activeSpringProfiles']) {
    assert.equal(rawSeen.has(env[field] as object), true, `IdeTargetEnvState.${field} must use $state.raw`);
    assert.equal(proxySeen.has(env[field] as object), false);
  }
  for (const field of ['watches', 'replEntries']) {
    assert.equal(rawSeen.has(dbg[field] as object), true, `IdeDebugState.${field} must use $state.raw`);
  }
  for (const field of ['collabRooms', 'peerCursors', 'plugins', 'pluginCatalog']) {
    assert.equal(rawSeen.has(collab[field] as object), true, `IdeCollabState.${field} must use $state.raw`);
  }

  const mcpUi = loadSource(
    new URL('../src/modules/mcp/mcpUiState.svelte.ts', import.meta.url),
    {},
    { $state: stateRune },
  );
  assert.equal(rawSeen.has((mcpUi.mcpUiState as { servers: object }).servers), true, 'mcpUiState.servers must use $state.raw');
});
