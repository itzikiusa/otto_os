// The columns of the Usage page's export files. Loaded on the first export by
// ./usage.svelte.ts, so the page itself does not carry them.

import type { UsageSummary } from './types';
import type { UsageHistoryRow } from './usage.svelte';

export { downloadJson, exportCsv } from '../components/exporters';

type Row = Record<string, unknown>;

interface Tokens {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

const amounts = (o: Tokens): Row => ({
  input_tokens: o.input_tokens,
  output_tokens: o.output_tokens,
  cache_read_tokens: o.cache_read_tokens,
  cache_write_tokens: o.cache_write_tokens,
  total_tokens: o.total_tokens,
  cost_usd: o.cost_usd,
});

export const modelRows = (s: UsageSummary): Row[] =>
  (s.models ?? []).map((m) => ({ provider: m.provider, model: m.model, events: m.events, ...amounts(m) }));

export const providerRows = (s: UsageSummary): Row[] =>
  s.providers.map((p) => ({ provider: p.provider, events: p.events, ...amounts(p) }));

export const dailyRows = (s: UsageSummary): Row[] =>
  s.daily.map((d) => ({ day: d.day, events: d.events, ...amounts(d) }));

export const featureRows = (s: UsageSummary): Row[] =>
  s.by_kind.map((f) => ({ feature: f.feature, sessions: f.sessions, events: f.events, ...amounts(f) }));

/** An unmetered session leaves its figures empty: they are unknown, not zero. */
export const sessionRows = (sessions: UsageHistoryRow[]): Row[] =>
  sessions.map((s) => ({
    session_id: s.session_id,
    title: s.title ?? '',
    kind: s.kind ?? '',
    workspace: s.workspace_name ?? '',
    provider: s.provider_slug || s.provider,
    provider_family: s.provider,
    account: s.account_label ?? '',
    model: s.model,
    measurement: s.unmetered ? 'unmetered' : 'measured',
    events: s.unmetered ? '' : s.events,
    input_tokens: s.unmetered ? '' : s.input_tokens,
    output_tokens: s.unmetered ? '' : s.output_tokens,
    cache_read_tokens: s.unmetered ? '' : s.cache_read_tokens,
    cache_write_tokens: s.unmetered ? '' : s.cache_write_tokens,
    total_tokens: s.unmetered ? '' : s.total_tokens,
    cost_usd: s.unmetered ? '' : s.cost_usd,
    fallback_priced: s.unmetered ? '' : s.fallback_priced ? 'yes' : 'no',
    first_active: s.first_active ?? '',
    last_active: s.last_active,
    historical: s.historical ? 'yes' : 'no',
  }));
