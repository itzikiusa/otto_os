import { getNumberFormat } from '../../lib/intlCache.ts';
// Self-contained HTML export of the usage report (GET /usage/report), in the
// spirit of ccusage's daily/monthly/session tables: tokens first, cost as a
// secondary column. Pure (no Svelte, no DOM) so it is unit-testable under
// `node --test`; every interpolated string goes through `esc`.

import type { SessionUsage, UsageReport } from '../../lib/api/usage.svelte';
import { displayPrice } from './pricing.ts';
import { analyze, coverage } from './reportBreakdown.ts';
import { escapeHtml } from '../../lib/html.ts';

/** HTML-escape text for element content and double-quoted attributes. */
export function esc(v: unknown): string {
  return escapeHtml(String(v ?? ''));
}

const US_INT_FMT = getNumberFormat('en-US');

/** Full integer with thousands separators (report tables want exact counts). */
export function fmtInt(n: number): string {
  return Number.isFinite(n) ? US_INT_FMT.format(Math.round(n)) : 'Not reported';
}

/** "$12.34" / "<$0.01" / "$0". */
export function fmtUsd(n: number): string {
  if (!Number.isFinite(n)) return 'Not reported';
  if (!n) return '$0';
  if (n < 0.01) return '<$0.01';
  return '$' + n.toFixed(2);
}

type Row = {
  price_bases?: string[];
  pricing?: { price_basis: string }[];
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
};

/** The five token columns + cost, in ccusage's order. */
export const TOKEN_HEADERS = ['Input', 'Output', 'Cache write', 'Cache read', 'Total tokens', 'Cost and basis'];

/** A missing label says nothing about whether a provider ran inside Otto. */
export function reportSessionName(s: SessionUsage): string {
  const name = s.title || s.session_id;
  if (s.workspace_id === 'external' && !s.kind) return 'Unattributed · ' + name;
  if (!s.kind && !s.title) return 'Unmatched · ' + name;
  return s.historical ? 'History · ' + name : name;
}

export function reportPrice(r: Row): string {
  const bases = r.price_bases ?? [...new Set(r.pricing?.map(s => s.price_basis))];
  return bases.length ? displayPrice(r.cost_usd, bases, fmtUsd) + ' · ' + bases.join(' + ') : fmtUsd(r.cost_usd);
}

/** Retain the authoritative rounded totals. Only their labels are derived. */
export function reportPrices(report: UsageReport) {
  const byMonth = new Map<string, Set<string>>();
  const all = new Set<string>();
  for (const day of report.daily) {
    const month = day.day.slice(0, 7);
    const bases = byMonth.get(month) ?? new Set<string>();
    for (const basis of day.price_bases ?? []) {
      all.add(basis);
      bases.add(basis);
    }
    byMonth.set(month, bases);
  }
  return {
    total: { ...report.totals, price_bases: [...all] },
    monthly: report.monthly.map(m => ({ ...m, price_bases: [...(byMonth.get(m.month) ?? [])] })),
  };
}

export function tokenCells(r: Row): string[] {
  return [
    fmtInt(r.input_tokens),
    fmtInt(r.output_tokens),
    fmtInt(r.cache_write_tokens),
    fmtInt(r.cache_read_tokens),
    fmtInt(r.total_tokens),
    reportPrice(r),
  ];
}

function table(caption: string, lead: string[], rows: { lead: string[]; r: Row }[], totals?: Row): string {
  if (rows.length === 0) {
    return `<section><h2>${esc(caption)}</h2><p class="dim">No usage in this window.</p></section>`;
  }
  const head = [...lead, ...TOKEN_HEADERS]
    .map((h, i) => `<th${i >= lead.length ? ' class="num"' : ''} scope="col">${esc(h)}</th>`)
    .join('');
  const body = rows
    .map(
      ({ lead: l, r }) =>
        `<tr>${l.map((c) => `<td>${esc(c)}</td>`).join('')}${tokenCells(r)
          .map((c, i) => `<td class="num${i === 5 ? ' cost' : ''}">${esc(c)}</td>`)
          .join('')}</tr>`,
    )
    .join('\n');
  const foot = totals
    ? `<tfoot><tr><th scope="row"${lead.length > 1 ? ` colspan="${lead.length}"` : ''}>Total</th>${tokenCells(totals)
        .map((c, i) => `<td class="num${i === 5 ? ' cost' : ''}">${esc(c)}</td>`)
        .join('')}</tr></tfoot>`
    : '';
  return `<section><h2>${esc(caption)}</h2><div class="scroll"><table><thead><tr>${head}</tr></thead><tbody>
${body}
</tbody>${foot}</table></div></section>`;
}

function measurementTable(report: UsageReport): string {
  const detail = report.breakdown;
  const head = '<section><h2>Measurement coverage</h2>';
  if (!detail) return head + '<p>Detailed measurements unavailable.</p></section>';
  const { partial } = analyze(report, detail, { account: null, excludeBenchmarks: false });
  const rows = coverage(report, detail);
  const cells = rows.map(row => {
    const spend = row.usd == null || (!row.usd && row.basis === 'unknown') ? '—' : fmtUsd(row.usd);
    const values = [row.provider, row.surface, row.status, fmtInt(row.count), row.basis || '—', row.rate || '—', row.mode || '—', spend];
    return '<tr>' + values.map(v => '<td>' + esc(v) + '</td>').join('') + '</tr>';
  }).join('');
  const history = report.unmetered_session_count == null ? 'Unmeasured history unavailable.'
    : (report.unmetered_sessions?.length ?? 0) < report.unmetered_session_count ? 'Unmeasured session list is capped.' : '';
  return head + '<p>Measured counts are events. Unmeasured counts are sessions. ' + history +
    (partial ? ' Retained details cover only part of the report.' : '') + '</p>' +
    '<div class="scroll"><table><thead><tr><th>Provider</th><th>Surface</th><th>Coverage</th><th>Count</th><th>Pricing</th><th>Rate date</th><th>Billing</th><th>Spend</th></tr></thead><tbody>' +
    cells + '</tbody></table></div></section>';
}

function pricingTable(report: UsageReport): string {
  const rows = report.models.flatMap(model => (model.pricing ?? []).map(slice => {
    const values = [slice.day, model.provider, model.model, slice.account_id || 'Unknown', slice.billing_mode || 'Unknown',
      slice.price_basis || 'unknown', slice.priced_as_of || '—', fmtInt(slice.events),
      slice.price_basis === 'unknown' && !slice.cost_usd ? '—' : fmtUsd(slice.cost_usd)];
    return '<tr>' + values.map(v => '<td>' + esc(v) + '</td>').join('') + '</tr>';
  }));
  if (!rows.length) return '';
  return '<section><h2>Pricing by model</h2><div class="scroll"><table><thead><tr><th>Day</th><th>Provider</th><th>Model</th><th>Account</th><th>Billing</th><th>Basis</th><th>Rate date</th><th>Events</th><th>Spend</th></tr></thead><tbody>' +
    rows.join('') + '</tbody></table></div></section>';
}

/** Build the downloadable report: one HTML file, inline CSS, no external
 *  assets, light/dark via `prefers-color-scheme`. */
export function buildReportHtml(report: UsageReport): string {
  const scope = report.scope === 'own' ? 'Your sessions' : report.otto_only ? 'Otto sessions' : 'All sessions on this Mac';
  const { total: t, monthly } = reportPrices(report);
  const tiles: [string, number][] = [
    ['Total tokens', t.total_tokens],
    ['Input', t.input_tokens],
    ['Output', t.output_tokens],
    ['Cache write', t.cache_write_tokens],
    ['Cache read', t.cache_read_tokens],
  ];
  // Each full-range footer uses the same totals as the in-app report.
  // Re-summing rounded rows can put the estimate on the wrong side of a cent.
  const sections = [
    measurementTable(report),
    pricingTable(report),
    table(
      'Daily',
      ['Date'],
      report.daily.map((d) => ({ lead: [d.day], r: d })),
      t,
    ),
    table(
      'Monthly',
      ['Month'],
      monthly.map((m) => ({ lead: [m.month], r: m })),
      t,
    ),
    table(
      'By model',
      ['Provider', 'Model'],
      report.models.map((m) => ({ lead: [m.provider, m.model || 'unknown'], r: m })),
      t,
    ),
    table(
      'Daily by model',
      ['Date', 'Provider', 'Model'],
      report.daily_models.map((d) => ({ lead: [d.day, d.provider, d.model || 'unknown'], r: d })),
    ),
    table(
      'By session',
      ['Session', 'Workspace', 'Provider / model', 'Last active'],
      report.sessions.map((s) => ({
        lead: [reportSessionName(s), s.workspace_name || (s.workspace_id === 'external' ? '—' : s.workspace_id), [s.provider_slug || s.provider, s.account_label, s.model || 'unknown'].filter(Boolean).join(' · '), s.last_active],
        r: s,
      })),
    ),
  ].join('\n');

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Otto usage report — last ${esc(report.days)} days</title>
<style>
:root { --bg: #ffffff; --fg: #1d1d1f; --dim: #6e6e73; --line: #e5e5ea; --card: #f5f5f7; --accent: #0a66d8; }
@media (prefers-color-scheme: dark) {
  :root { --bg: #1c1c1e; --fg: #f2f2f7; --dim: #a1a1a6; --line: #3a3a3c; --card: #2c2c2e; --accent: #4c9bff; }
}
* { box-sizing: border-box; }
body { margin: 0; padding: 24px 16px 48px; background: var(--bg); color: var(--fg);
  font: 13px/1.45 -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif; }
main { max-width: 1100px; margin: 0 auto; }
h1 { font-size: 22px; margin: 0 0 4px; }
h2 { font-size: 15px; margin: 28px 0 8px; }
.dim { color: var(--dim); }
.tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 8px; margin: 16px 0; }
.tile { background: var(--card); border-radius: 8px; padding: 10px 12px; }
.tile b { display: block; font-size: 18px; font-variant-numeric: tabular-nums; }
.tile span { color: var(--dim); font-size: 12px; }
.scroll { overflow-x: auto; }
table { border-collapse: collapse; width: 100%; font-variant-numeric: tabular-nums; }
th, td { padding: 5px 8px; border-bottom: 1px solid var(--line); text-align: start; white-space: nowrap; }
thead th { color: var(--dim); font-weight: 600; font-size: 12px; }
tfoot th, tfoot td { font-weight: 700; border-top: 2px solid var(--line); }
.num { text-align: end; }
.cost { color: var(--dim); }
footer { margin-top: 32px; font-size: 12px; }
</style>
</head>
<body>
<main>
<h1>Otto usage report</h1>
<p class="dim">${esc(scope)} · last ${esc(report.days)} days · generated ${esc(report.generated_at)}</p>
<div class="tiles">
${tiles.map(([label, v]) => `<div class="tile"><span>${esc(label)}</span><b>${esc(fmtInt(v))}</b></div>`).join('\n')}
<div class="tile"><span>Usage value</span><b>${esc(reportPrice(t))}</b></div>
</div>
${sections}
<footer class="dim">Token counts come from transcripts and measured structured turns. Totals combine recorded and estimated amounts, including fallback rates where used. Unknown prices can leave totals incomplete. Current rate card · ${esc(report.priced_as_of)}.</footer>
</main>
</body>
</html>
`;
}

/** File name for the download: `otto-usage-report-30d-2026-10-03.html`. */
export function reportFileName(report: UsageReport): string {
  const day = (report.generated_at || '').slice(0, 10) || 'report';
  return `otto-usage-report-${report.days}d-${day}.html`;
}
