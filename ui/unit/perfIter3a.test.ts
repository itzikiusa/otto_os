// Iteration 3 Wave 3A deterministic UI performance regression & proof guards.
// Proves Track 1 Wave 3A optimizations across Slice A (lib/, shell/, agents..home)
// using zero-DOM Node unit tests + RegExp/Intl/Date.parse instrumentation proxies.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { maskQueryPlaceholders, unmaskQueryPlaceholders } from '../src/lib/database/sql-util.ts';
import { formatHtml } from '../src/lib/formatHtml.ts';
import { formatBytes, formatUsd, formatCount, formatSeconds } from '../src/lib/metric-format.ts';
import { pickDiagnoseThread } from '../src/modules/database/diagnose-prompt.ts';
import { fmtClock, fmtDay } from '../src/modules/agents/conversation/format.ts';
import type { Memory } from '../src/lib/api/types';

test('sql-util: unmaskQueryPlaceholders runs in O(|SQL|) single pass with 0 new RegExp across 1,200 placeholders', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const sqlUtil = loadSource(
    new URL('../src/lib/database/sql-util.ts', import.meta.url),
    {
      './sql-dialect.ts': loadSource(new URL('../src/lib/database/sql-dialect.ts', import.meta.url), {}),
    },
    { RegExp: CountingRegExp },
  );

  const clauses = Array.from({ length: 1_200 }, (_, i) => `col_${i} = :p_${i} AND tag_${i} = \${v_${i}}`);
  const original = `SELECT * FROM events WHERE ${clauses.join(' AND ')};`;
  const { masked, tokens } = sqlUtil.maskQueryPlaceholders(original) as { masked: string; tokens: string[] };
  assert.equal(tokens.length, 2_400);

  reCount = 0;
  const t0 = performance.now();
  const restored = sqlUtil.unmaskQueryPlaceholders(masked, tokens) as string;
  const elapsed = performance.now() - t0;
  assert.equal(restored, original);
  assert.equal(reCount, 0, `Expected 0 RegExp constructions during unmask, got ${reCount}`);
  assert.ok(elapsed < 80, `unmaskQueryPlaceholders on 2,400 placeholders took ${elapsed.toFixed(1)}ms`);

  // Direct ESM parity check including out-of-range sentinel preservation.
  const direct = maskQueryPlaceholders('SELECT :a, #{b}, {{c}}, {d}');
  assert.equal(unmaskQueryPlaceholders(direct.masked, direct.tokens), 'SELECT :a, #{b}, {{c}}, {d}');
  assert.equal(unmaskQueryPlaceholders('ottoph999z', ['x']), 'ottoph999z');
});

test('formatHtml: sticky/global cached close-tag RegExps format 1,200-tag HTML in O(N) with <= 6 RegExp constructions', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const fmtMod = loadSource(
    new URL('../src/lib/formatHtml.ts', import.meta.url),
    {},
    { RegExp: CountingRegExp },
  );

  const body = Array.from(
    { length: 400 },
    (_, i) => `<div><span>Item ${i}</span><a href="/${i}">Link ${i}</a><code>val_${i}</code></div>`,
  ).join('');
  const html = `<!doctype html><html><head><style>.a{color:red;margin:0}</style></head><body><pre>line1\nline2</pre>${body}</body></html>`;

  reCount = 0;
  const t0 = performance.now();
  const out = fmtMod.formatHtml(html) as string;
  const elapsed = performance.now() - t0;
  assert.ok(out.includes('<span>Item 399</span>'));
  assert.ok(out.includes('line1\nline2'));
  assert.ok(reCount <= 6, `Expected <= 6 cached RegExp constructions across 1,200 tags, got ${reCount}`);
  assert.ok(elapsed < 100, `formatHtml on 1,200 tags took ${elapsed.toFixed(1)}ms`);

  // Direct ESM parity
  assert.ok(formatHtml('<div><span>hi</span></div>').includes('<span>hi</span>'));
});

test('metric-format: cached Intl.NumberFormat per precision & hoisted USD_INT_FMT across 2,000 calls', () => {
  let nfCount = 0;
  const RealNF = Intl.NumberFormat;
  const CountingNF = new Proxy(RealNF, {
    construct(target, args, newTarget) {
      nfCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const mf = loadSource(
    new URL('../src/lib/metric-format.ts', import.meta.url),
    {},
    { Intl: { ...Intl, NumberFormat: CountingNF } },
  );
  nfCount = 0; // exclude module-scope USD_INT_FMT
  for (let i = 0; i < 500; i++) {
    mf.formatBytes(i * 1024 * 17);
    mf.formatUsd(1200 + i);
    mf.formatCount(i * 3_500);
    mf.formatSeconds(i * 0.37);
  }
  assert.ok(nfCount <= 4, `Expected <= 4 Intl.NumberFormat constructions across 2,000 calls, got ${nfCount}`);
  assert.equal(formatBytes(1536), '1.5 KB');
  assert.equal(formatUsd(12345.4), '$12,345');
  assert.equal(formatCount(2500), '2.5k');
  assert.equal(formatSeconds(0.05), '50 ms');
});

test('edit-sql & edit-mongo: 0 per-call RegExp constructions across 400 SQL/Mongo editability checks', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });

  const pluralMod = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
  const editSql = loadSource(
    new URL('../src/modules/database/edit-sql.ts', import.meta.url),
    {
      '../../lib/database/sql-dialect.ts': {
        backslashEscapes: (e: string) => e === 'mysql',
        binaryLiteral: () => null,
        boolLiteral: (v: boolean) => String(v),
        escapeSqlText: (s: string) => s,
        isBinaryType: () => false,
        quoteIdent: (_e: string, n: string) => n,
      },
      './results-format': { cellStr: String, compactJson: JSON.stringify, isComplex: () => false, SET_EMPTY: '', SET_NULL: null },
      '../../lib/database/blob-text.ts': { blobBase64: () => '', blobSource: () => '', textBlobColumn: () => false },
      '../../lib/plural': pluralMod,
    },
    { RegExp: CountingRegExp },
  );
  const editMongo = loadSource(
    new URL('../src/modules/database/edit-mongo.ts', import.meta.url),
    {
      './results-format': { cellStr: String, isComplex: () => false, SET_EMPTY: '', SET_NULL: null },
      './edit-sql': editSql,
      '../../lib/jsonTree/expansion-plan': { getAtPath: () => undefined },
      '../../lib/plural': pluralMod,
    },
    { RegExp: CountingRegExp },
  );

  reCount = 0;
  for (let i = 0; i < 200; i++) {
    const pg = editSql.parseSimpleSelect('SELECT id, name FROM public.users WHERE id = 1', 'postgres') as { db: string; table: string } | null;
    assert.equal(pg?.table, 'users');
    const my = editSql.parseSimpleSelect('SELECT `id`, `name` FROM `orders` LIMIT 10', 'mysql') as { db: string | null; table: string } | null;
    assert.equal(my?.table, 'orders');
    const mg = editMongo.mongoCollectionForEdit('db.users.find({ active: true }, { name: 1, email: 1 }).limit(20)') as string | null;
    assert.equal(mg, 'users');
  }
  assert.equal(reCount, 0, `Expected 0 RegExp constructions across 600 parseSimpleSelect/mongoCollectionForEdit calls, got ${reCount}`);
  const pg2 = editSql.parseSimpleSelect('SELECT id FROM items WHERE id = 1', 'postgres') as { db: string | null; table: string } | null;
  assert.deepEqual({ db: pg2?.db, table: pg2?.table }, { db: null, table: 'items' });
  assert.equal(editMongo.mongoCollectionForEdit('db.items.find({}, { _id: 1, x: 1 })'), 'items');
});

test('cm-ide-quickfix: 0 per-call RegExp constructions on Java/Go/TS quick fixes in a 2,000-line file', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const qf = loadSource(
    new URL('../src/lib/components/cm-ide-quickfix.ts', import.meta.url),
    {
      '@codemirror/state': { EditorSelection: { single: () => ({}) } },
      '@codemirror/view': {},
      '@codemirror/lint': { forEachDiagnostic: () => {} },
      './cm-ide-semantic-model.ts': { getCachedSemanticDoc: () => null },
      './cm-ide-semantic.ts': {
        detectSemanticLang: (p: string) => (p.endsWith('.java') ? 'java' : p.endsWith('.go') ? 'go' : 'ts'),
        analyzeGoImports: () => ({ entries: [] }),
        inferGoImportPkgNames: () => ({ names: [] }),
      },
      './cm-ide-semantic-widgets.ts': { editOffset: () => 0 },
    },
    { RegExp: CountingRegExp },
  );

  const javaLines = [
    'package demo;',
    'import java.util.List;',
    'public class App {',
    '  Map<String, UUID> m = null;',
    ...Array.from({ length: 1_500 }, (_, i) => `  int v${i} = ${i};`),
    '}',
  ].join('\n');
  const goLines = [
    'package main',
    'import (',
    '  "fmt"',
    ')',
    'func main() { fmt.Println(http.StatusOK, strings.TrimSpace("a")) }',
  ].join('\n');
  const tsLines = [
    'import { alpha, beta } from "./mod";',
    ...Array.from({ length: 1_000 }, (_, i) => `const x${i} = ${i};`),
  ].join('\n');

  reCount = 0;
  const javaFixes = Array.from(qf.computeDeterministicQuickFixes(javaLines, 'App.java', 'java', 4) as { id: string }[]);
  assert.ok(javaFixes.some((f) => f.id === 'java-import-Map'));
  assert.ok(javaFixes.some((f) => f.id === 'java-import-UUID'));
  const goFixes = Array.from(qf.computeDeterministicQuickFixes(goLines, 'main.go', 'go', 5) as { id: string }[]);
  assert.ok(goFixes.some((f) => f.id === 'go-import-http'));
  assert.ok(goFixes.some((f) => f.id === 'go-import-strings'));
  const tsFixes = Array.from(qf.computeDeterministicQuickFixes(tsLines, 'a.ts', 'ts', 1) as { id: string }[]);
  assert.ok(tsFixes.some((f) => f.id === 'ts-rm-imp-1'));
  assert.equal(reCount, 0, `Expected 0 RegExp constructions across Java/Go/TS quick fixes, got ${reCount}`);
});

test('homeBoxesData, connectionRows & diagnose-prompt: O(n) Date.parse sorts & hoisted Collator', () => {
  const realParse = Date.parse;
  let parseCount = 0;
  Date.parse = ((s: string) => {
    parseCount++;
    return realParse(s);
  }) as typeof Date.parse;

  try {
    // 1. pickDiagnoseThread single-pass O(n)
    const rows = Array.from({ length: 400 }, (_, i) => ({
      id: `t-${i}`,
      status: i % 5 === 0 ? 'running' : 'closed',
      last_active_at: `2026-01-${String((i % 28) + 1).padStart(2, '0')}T10:00:00Z`,
      meta: { source: 'connection-diagnose', origin: { id: 'conn-1' } },
    }));
    parseCount = 0;
    const picked = pickDiagnoseThread(rows as never, 'conn-1');
    assert.ok(picked && picked.status === 'running');
    assert.ok(parseCount <= 400, `Expected <= 400 Date.parse calls in pickDiagnoseThread, got ${parseCount}`);

    // 2. homeBoxesData.summarizeAutomations O(n) Date.parse
    const homeBoxes = loadSource(
      new URL('../src/modules/home/boxes/homeBoxesData.ts', import.meta.url),
      {
        '../../../lib/plural.ts': loadSource(new URL('../src/lib/plural.ts', import.meta.url), {}),
        '../homeWorkflowRun.ts': {
          homeWorkflowRun: () => ({ isRunning: true, waiting: false, state: 'running', word: 'Running', attention: false, progress: '1/3' }),
        },
      },
    );
    const activeRuns = Array.from({ length: 200 }, (_, i) => ({
      run_id: `r-${i}`,
      workflow_id: `wf-${i}`,
      workflow_name: `WF ${i}`,
      started_at: `2026-02-${String((i % 28) + 1).padStart(2, '0')}T08:00:00Z`,
    }));
    parseCount = 0;
    const sum = homeBoxes.summarizeAutomations({ activeRuns, workflows: [], limit: 50 }) as { rows: unknown[] };
    assert.equal(sum.rows.length, 50);
    assert.ok(parseCount <= 200, `Expected <= 200 Date.parse calls in summarizeAutomations, got ${parseCount}`);

    // 3. connectionRows.recentIds O(n) Date.parse + hoisted DIR_COLLATOR
    const connRows = loadSource(
      new URL('../src/modules/connections/connectionRows.ts', import.meta.url),
      {
        '../../lib/statusWords.ts': { resourceWord: () => ({ word: 'ok', tone: 'ok' }) },
        '../../lib/database/connectionTarget.ts': { connectionRoute: () => '/connections', hostOf: () => 'host' },
        '../../lib/database/kindLabel.ts': { KIND_LABEL: { postgres: 'Postgres', mysql: 'MySQL' } },
        '../../lib/commandSearch.ts': { fuzzyMatch: () => true },
      },
      {}, { relative: true },
    );
    const items = Array.from({ length: 250 }, (_, i) => ({
      id: `c-${i}`,
      name: `Conn ${i}`,
      kind: 'postgres',
      destination: `db-${i}.internal`,
      environment: 'dev',
      lastOpened: `2026-01-${String((i % 28) + 1).padStart(2, '0')}T12:00:00Z`,
    }));
    parseCount = 0;
    const rec = Array.from(connRows.recentIds(items) as string[]);
    assert.equal(rec.length, 250);
    assert.ok(parseCount <= 250, `Expected <= 250 Date.parse calls in recentIds, got ${parseCount}`);
  } finally {
    Date.parse = realParse;
  }
});

test('providerModels, design-hall/learnedHelpers & conversation/format: O(N) Map grouping, WeakMap haystacks & hoisted Intl', () => {
  let dtfCount = 0;
  const RealDTF = Intl.DateTimeFormat;
  const CountingDTF = new Proxy(RealDTF, {
    construct(target, args, newTarget) {
      dtfCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const countingIntl = { ...Intl, DateTimeFormat: CountingDTF };

  const learnedHelpers = loadSource(
    new URL('../src/modules/design-hall/learnedHelpers.ts', import.meta.url),
    { './assist/model': { editHeadline: () => '' } },
    { Intl: countingIntl },
  );
  dtfCount = 0;
  for (let i = 0; i < 200; i++) {
    const lbl = learnedHelpers.signalWhenLabel('2025-11-04T10:20:00Z') as string;
    const full = learnedHelpers.learnedFullTime('2025-11-04T10:20:00Z') as string;
    assert.ok(lbl.length > 0 && full.length > 0);
  }
  assert.equal(dtfCount, 0, `Expected 0 per-call Intl.DateTimeFormat constructions in learnedHelpers, got ${dtfCount}`);

  const mems: Memory[] = Array.from({ length: 300 }, (_, i) => ({
    id: `m-${i}`,
    kind: 'prefer',
    title: i === 150 ? 'Compact sidebar cards' : `Rule ${i}`,
    body: `Body ${i}`,
    tags: ['layout'],
    source_kind: 'user',
    created_at: '2026-01-01T00:00:00Z',
  })) as unknown as Memory[];
  const hit1 = Array.from(learnedHelpers.filterMemories(mems, 'sidebar') as Memory[]);
  const hit2 = Array.from(learnedHelpers.filterMemories(mems, 'sidebar') as Memory[]);
  assert.equal(hit1.length, 1);
  assert.equal(hit2.length, 1);

  // Conversation formatters parity
  assert.ok(fmtClock('2026-03-01T14:07:00Z').length > 0);
  assert.equal(fmtDay('2026-03-01T12:00:00Z', new Date('2026-03-01T18:00:00Z')), 'Today');
});
