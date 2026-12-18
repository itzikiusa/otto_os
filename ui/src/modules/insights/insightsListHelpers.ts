import { getNumberFormat } from '../../lib/intlCache.ts';
import type { InsightReport } from '../../lib/api/types';
import {
  delta,
  itemStatus,
  parseSummaryCached,
  periodKey,
  reportMetrics,
  type LedgerEntry,
  type MetricKey,
  type ParsedSummary,
} from './insightsParse.ts';

export const METRIC_LABEL: Record<MetricKey, string> = {
  sessions: 'Sessions',
  turns: 'Turns',
  toolErrors: 'Tool errors',
  spend: 'Spend',
  achievement: 'Achievement',
};

export const ROW_STATS: MetricKey[] = ['sessions', 'toolErrors', 'achievement'];

export function createInsightsDerivations() {
  const parsedMemo = new Map<string, { text: string; value: ParsedSummary }>();
  const metricsMemo = new Map<
    string,
    { parsed: ParsedSummary; series: unknown; value: ReturnType<typeof reportMetrics> }
  >();

  return {
    deriveParsed(reports: InsightReport[], fullMdMap: Map<string, string>): Map<string, ParsedSummary> {
      const m = new Map<string, ParsedSummary>();
      for (const r of reports) {
        const k = periodKey(r);
        const text = fullMdMap.get(k) ?? r.summary;
        const hit = parsedMemo.get(k);
        if (hit && hit.text === text) {
          m.set(k, hit.value);
        } else {
          const value = parseSummaryCached(text);
          if (parsedMemo.size > 1000) parsedMemo.clear();
          parsedMemo.set(k, { text, value });
          m.set(k, value);
        }
      }
      return m;
    },
    deriveMetrics(
      reports: InsightReport[],
      parsedByKey: Map<string, ParsedSummary>,
      seriesByKey: Map<string, unknown>,
    ): Map<string, ReturnType<typeof reportMetrics>> {
      const m = new Map<string, ReturnType<typeof reportMetrics>>();
      for (const r of reports) {
        const k = periodKey(r);
        const parsed = parsedByKey.get(k);
        const series = seriesByKey.get(k);
        const hit = metricsMemo.get(k);
        if (hit && hit.parsed === parsed && hit.series === series) {
          m.set(k, hit.value);
        } else {
          const value = reportMetrics(parsed?.metrics ?? {}, series as Parameters<typeof reportMetrics>[1]);
          if (metricsMemo.size > 1000) metricsMemo.clear();
          if (parsed) metricsMemo.set(k, { parsed, series, value });
          m.set(k, value);
        }
      }
      return m;
    },
  };
}

export function kindLabel(k: string): string {
  return k === 'adhoc' ? 'Ad-hoc' : k[0].toUpperCase() + k.slice(1);
}

const INSIGHTS_INT_FMT = getNumberFormat();

export function statText(k: MetricKey, v: number): string {
  const n = Math.round(v);
  if (k === 'achievement') return `${n}% achieved`;
  if (k === 'toolErrors') return `${INSIGHTS_INT_FMT.format(n)} ${n === 1 ? 'error' : 'errors'}`;
  return `${INSIGHTS_INT_FMT.format(n)} ${n === 1 ? 'session' : 'sessions'}`;
}

export function statTitle(k: MetricKey, v: number): string {
  return `${METRIC_LABEL[k]}: ${k === 'achievement' ? `${Math.round(v)}%` : INSIGHTS_INT_FMT.format(Math.round(v))}`;
}

export function summarizeActions(
  parsed: ParsedSummary | undefined,
  ledger: Map<string, LedgerEntry>,
): { total: number; regressed: number; improved: number; fresh: number } {
  const acts = parsed?.actions ?? [];
  let regressed = 0;
  let improved = 0;
  let fresh = 0;
  for (const a of acts) {
    const st = itemStatus(a, ledger);
    if (st === 'regressed') regressed++;
    else if (st === 'improved' || st === 'closed') improved++;
    else if (st === 'new') fresh++;
  }
  return { total: acts.length, regressed, improved, fresh };
}

export function buildRowStats(
  cur: ReturnType<typeof reportMetrics>['values'],
  pv: ReturnType<typeof reportMetrics>['values'],
) {
  return ROW_STATS.filter((k) => cur[k] != null).map((k) => ({
    key: k,
    value: cur[k]!,
    d: delta(k, cur[k], pv[k]),
  }));
}
