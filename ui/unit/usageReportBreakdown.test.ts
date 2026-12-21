import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { UsageReport } from '../src/lib/api/types/usage.ts';
import { analyze, comparableModels, coverage, evidence, subtotal, taskExport, type Activity, type ReportBreakdown } from '../src/modules/usage/reportBreakdown.ts';
import { buildReportHtml } from '../src/modules/usage/reportHtml.ts';

const turn = (ordinal: number, input: number | null) => ({
  ordinal, input, exact: true, failed_repeats: 0, attachments: 0, workers: 0, timed_workers: 0,
  worker_ms: 0, elapsed_ms: 0, prompts: 0, prompt_bytes: 0, repeated_bytes: 0,
});

const event = (fields: Partial<Activity> = {}): Activity => ({
  account_id: 'A', task: 'Review R', provider: 'pi', model: 'same', day: '2026-12-20',
  session_id: 's', surface: 'Threads', billing_mode: 'api', category: 'review', price_basis: 'recorded',
  priced_as_of: '', events: 1, tokens: 10, usd: 3, ...fields,
});

const selection = { account: 'A', excludeBenchmarks: true };
const first = event({ day: '2026-12-19', usd: 0, turns: [turn(1, 0)] });
const repeat = event({ turns: [{ ...turn(2, 40), failed_repeats: 1, attachments: 3, file_reads: [1, 0, null], workers: 2, timed_workers: 2,
  elapsed_ms: 6000, worker_ms: 10000, prompts: 2, prompt_bytes: 6, repeated_bytes: 3 }] });
const detail: ReportBreakdown = {
  today: '2026-12-20', truncated: false, runtime_available: true,
  resources: [{ day: '2026-12-19', samples: 1, cpu_pct: 0, peak_rss_mb: 48 }],
  rows: [first, repeat, event({ account_id: 'B', usd: 900, category: 'product', turns: [turn(3, 999)] }),
    event({ category: 'skilleval', usd: 67 }), event({ model: 'other', price_basis: 'fallback', usd: 7 })],
};
const report = {
  generated_at: '2026-12-20', scope: 'own', otto_only: true, days: 4, breakdown: detail,
  daily: [{ day: '2026-12-19', events: 1 }, { day: '2026-12-20', events: 4 }],
  totals: { total_tokens: 50, cost_usd: 977 }, sessions: [], unmetered_sessions: [
    { session_id: 'unmeasured', kind: 'agent', provider: 'pi', title: 'secret' },
    { session_id: 's', kind: 'thread', provider: 'pi' },
  ], unmetered_session_count: 2, models: [], monthly: [], daily_models: [],
} as unknown as UsageReport;

test('account and benchmark filters preserve the same-model boundary, confirmed zero and absent dates', () => {
  const a = analyze(report, detail, selection);
  assert.equal(a.partial, false);
  assert.equal(a.totals.usd, 10);
  assert.equal(a.days[1].totals.events, 0);
  assert.equal(a.days[2].totals.usd, 0);
  assert.equal(a.days[2].totals.events, 1);
  assert.equal(a.days[2].delta, null);
  assert.equal(a.largest?.delta, 10);
  assert.equal(a.days[2].host?.cpu_pct, 0);
  assert.equal(a.days[1].host, undefined);
  assert.equal(analyze(report, detail, { account: 'B', excludeBenchmarks: false }).largest, undefined);
  assert.equal(analyze(report, detail, { ...selection, excludeBenchmarks: false }).totals.usd, 77);
  assert.equal(analyze(report, { ...detail, truncated: true }, selection).largest, undefined);
  assert.equal(analyze(report, { ...detail, rows: detail.rows.slice(0, -1) }, selection).partial, true);
});

test('turn evidence separates siblings, repeat spend, observed input zero and missing metadata', () => {
  const a = analyze(report, detail, selection);
  const metrics = evidence(a.filtered);
  assert.equal(metrics.jumps[0].delta, 40);
  assert.deepEqual(metrics.contexts, []);
  const context = evidence([event({ turns: [0, 400, 700, null, 2500, 100].map((value, i) =>
    ({ ...turn(i + 1, 0), context_used_tokens: value })) })]);
  assert.deepEqual(context.contexts.map(c => c.delta), [-2400, 400, 300]);
  assert.equal(metrics.loop.usd, 3);
  assert.equal(metrics.loopShare, 1);
  assert.equal(metrics.siblings[0].worker_ms - metrics.siblings[0].elapsed_ms, 4000);
  assert.equal(metrics.repeatedShare, .5);
  assert.equal(metrics.attachments, 3);
  assert.deepEqual(metrics.files.map(f => f.reads), [1, 0, null]);
  assert.equal(evidence(detail.rows).jumps.length, 1);
  const missing = evidence([first, event({ turns: [turn(2, null)] }), event({ turns: [turn(3, 500)] })]);
  assert.equal(missing.jumps.length, 0);
  assert.equal(missing.repeatedShare, null);
  assert.equal(evidence([first]).loopShare, null);
  assert.equal(evidence([repeat, event({ price_basis: 'unknown', turns: [turn(4, 10)] })]).loopShare, null);
});

test('matched categories compare only two models from account A', () => {
  const models = comparableModels(detail.rows);
  assert.deepEqual(models.map(m => [m.account_id, m.model, m.total.usd]), [['A', 'same', 3], ['A', 'other', 7]]);
  assert.deepEqual(comparableModels([first, event({ model: 'other', account_id: 'B' })]), []);
});

test('standalone coverage keeps unmeasured terminals, fallback prices and measured zero apart', () => {
  const rows = coverage(report, detail);
  assert.equal(rows.find(r => r.status === 'Unmeasured')?.count, 1);
  assert.ok(rows.some(r => r.surface === 'Terminal' && r.usd === null));
  assert.ok(rows.some(r => r.surface === 'Threads' && r.basis === 'fallback' && r.usd === 7));
  const html = buildReportHtml({ ...report, breakdown: { ...detail, rows: [...detail.rows, event({ provider: '<script>', price_basis: 'unknown' })] } });
  assert.match(html, /Measurement coverage/);
  assert.match(html, /Terminal.*Unmeasured/);
  assert.match(html, /Threads.*Measured.*fallback/);
  assert.match(html, /&lt;script&gt;/);
  assert.doesNotMatch(html, /secret|<script>/);
});

test('task export allowlist drops prompts, titles, arguments and annotations, retaining price basis and scope', () => {
  const source = { ...repeat, title: 'secret', prompt: 'secret', note: 'secret', args: 'secret' };
  const file = taskExport(report, { ...detail, rows: detail.rows.map(row => row === repeat ? source : row) }, selection);
  assert.doesNotMatch(JSON.stringify(file), /secret|session_id|turns/);
  assert.equal(file.account_id, 'A');
  assert.equal(file.otto_only, true);
  assert.equal(file.partial, false);
  assert.equal(file.tasks.length, 2);
  assert.equal(file.totals.usd, 10);
  assert.equal(file.tasks.reduce((sum, row) => sum + row.tokens, 0), 30);
  assert.equal(subtotal([event({ price_basis: 'unknown', usd: 0 })]).unknown, 1);
});
