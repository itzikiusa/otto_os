import type { UsageReport, UsageActivity as Activity, ReportBreakdown } from '../../lib/api/types/usage.ts';
import { calendarDayRange } from './calendarDays.ts';

export type { UsageActivity as Activity, ReportBreakdown } from '../../lib/api/types/usage.ts';
export interface Selection {
  account: string | null;
  excludeBenchmarks: boolean;
}

export function groups<T>(rows: T[], key: (item: T) => string): Map<string, T[]> {
  const by = new Map<string, T[]>();
  for (const row of rows) {
    const name = key(row);
    const found = by.get(name);
    if (found) found.push(row);
    else by.set(name, [row]);
  }
  return by;
}

export const benchmark = (row: Activity) => ['skilleval', 'benchmark'].includes(row.category);

export function subtotal(rows: Activity[]) {
  let usd = 0, tokens = 0, events = 0, unknown = 0;
  for (const r of rows) {
    usd += r.usd;
    tokens += r.tokens;
    events += r.events;
    if (!['recorded', 'estimated', 'fallback'].includes(r.price_basis)) unknown += r.events;
  }
  return { tokens, events, unknown, usd: Math.round(usd * 1e6) / 1e6 };
}

/** Compare only adjacent dates with observed prices. Missing days and
 * unpriced turns cannot establish an increase. */
export function analyze(report: UsageReport, detail: ReportBreakdown, selection: Selection) {
  const all = subtotal(detail.rows);
  const partial = detail.truncated || all.tokens !== report.totals.total_tokens ||
    all.events !== report.daily.reduce((n, d) => n + d.events, 0) ||
    Math.abs(all.usd - report.totals.cost_usd) > report.days * 0.000001;
  const filtered = detail.rows.filter(r => (selection.account === null || selection.account === r.account_id)
    && (!selection.excludeBenchmarks || !benchmark(r)));
  const byDay = groups(filtered, r => r.day);
  const resources = new Map(detail.resources?.map(r => [r.day, r]));
  const dates = calendarDayRange(report.days, [detail.today], detail.today);
  let previous: number | null = null;
  const days = dates.map(day => {
    const rows = byDay.get(day) ?? [];
    const totals = subtotal(rows);
    const known = totals.events && !totals.unknown ? totals.usd : null;
    const delta = previous !== null && known !== null && !partial ? known - previous : null;
    previous = known;
    return { day, rows, totals, delta, host: resources.get(day) };
  });
  const largest = days.filter(d => (d.delta ?? 0) > 0).sort((a, b) => b.delta! - a.delta!)[0];
  return { filtered, totals: subtotal(filtered), partial, days, largest };
}

/** Only compare like categories with at least two named models, within a
 * single login. Generic session kinds cannot prove a matching task. */
export function comparableModels(rows: Activity[]) {
  const eligible = rows.filter(r => r.account_id && r.model &&
    !['', 'agent', 'thread', 'external', 'terminal', 'unknown'].includes(r.category));
  const result = [];
  for (const category of groups(eligible, r => JSON.stringify([r.account_id, r.category])).values()) {
    const models = groups(category, r => JSON.stringify([r.provider, r.model]));
    if (models.size < 2) continue;
    for (const items of models.values()) {
      const { category, provider, model, account_id } = items[0];
      const total = subtotal(items);
      result.push({ account_id, category, provider, model, total });
    }
  }
  return result;
}

export function evidence(rows: Activity[]) {
  const turns = rows.flatMap(row => (row.turns ?? []).map(turn => ({ ...turn, row })));
  const jumps = [];
  const contexts = [];
  for (const session of groups(turns, t => JSON.stringify([t.row.account_id, t.row.session_id, t.row.provider])).values()) {
    session.sort((a, b) => a.ordinal - b.ordinal);
    for (let i = 1; i < session.length; ++i) {
      const a = session[i - 1], b = session[i];
      if (a.ordinal + 1 !== b.ordinal) continue;
      if (a.input != null && b.input != null) {
        jumps.push({ before: a.input, after: b.input, delta: b.input - a.input, turn: b });
      }
      const before = a.context_used_tokens, after = b.context_used_tokens;
      if (before != null && after != null) {
        contexts.push({ before, after, delta: after - before, turn: b });
      }
    }
  }
  contexts.sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta));
  jumps.sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta));
  const matched = turns.filter(t => t.exact && t.row.events === 1);
  const failed = matched.filter(t => t.failed_repeats > 0);
  const measured = subtotal(matched.map(t => t.row));
  const loop = subtotal(failed.map(t => t.row));
  const siblings = turns.filter(t => t.workers > 1);
  const complete = siblings.filter(t => t.prompts === t.workers);
  const bytes = complete.reduce((s, t) => s + t.prompt_bytes, 0);
  const repeated = complete.reduce((s, t) => s + t.repeated_bytes, 0);
  return {
    contexts, jumps, matched, failed, measured, loop,
    loopShare: measured.usd > 0 && !measured.unknown ? loop.usd / measured.usd : null,
    siblings, complete, bytes, repeated,
    repeatedShare: bytes > 0 ? repeated / bytes : null,
    files: turns.flatMap(t => (t.file_reads ?? []).map((reads, i) => ({ turn: t, index: i + 1, reads }))),
    attachments: turns.reduce((s, t) => s + t.attachments, 0),
    turns,
  };
}

export function coverage(report: UsageReport, detail: ReportBreakdown) {
  const rows = [];
  const measured = new Set(detail.rows.map(r => r.session_id));
  const buckets = groups(detail.rows, r => JSON.stringify([r.provider, r.surface, r.price_basis, r.priced_as_of, r.billing_mode]));
  for (const group of buckets.values()) {
    const { provider, surface, price_basis, priced_as_of, billing_mode } = group[0];
    const totals = subtotal(group);
    rows.push({
      provider, surface: surface || 'Unknown', status: 'Measured', basis: price_basis || 'unknown',
      rate: priced_as_of, mode: billing_mode, count: totals.events, usd: totals.usd,
    });
  }
  const missing = report.unmetered_sessions?.filter(s => !measured.has(s.session_id)) ?? [];
  for (const group of groups(missing, s => JSON.stringify([s.provider, s.kind])).values()) {
    const { provider, kind } = group[0];
    const surface = kind === 'thread' ? 'Threads' : kind === 'agent' ? 'Terminal' : 'Unknown';
    rows.push({ provider, surface, status: 'Unmeasured', basis: '', mode: '', rate: '', count: group.length, usd: null });
  }
  return rows;
}

/** Deliberate allowlist. Never serialize source objects, titles, milestone
 * notes, paths, arguments, turn inputs or other freeform session metadata. */
export function taskExport(report: UsageReport, detail: ReportBreakdown, selection: Selection) {
  const { filtered, partial, totals } = analyze(report, detail, selection);
  const byTask = groups(filtered, r => JSON.stringify([r.task, r.account_id, r.provider, r.price_basis, r.priced_as_of, r.billing_mode]));
  return {
    generated_at: report.generated_at, days: report.days, scope: report.scope, otto_only: report.otto_only,
    account_id: selection.account, exclude_benchmarks: selection.excludeBenchmarks,
    partial, totals, tasks: [...byTask.values()].map(items => {
      const { task, account_id, provider, price_basis, priced_as_of, billing_mode } = items[0];
      return { task: task || null, account_id, provider, price_basis, priced_as_of, billing_mode, ...subtotal(items) };
    }),
  };
}
