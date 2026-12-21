import { formatNumber } from '../../../lib/intlCache.ts';
// Token usage of runtime turns, in words ("12.4k tokens"). Tokens, not money:
// most people run on a subscription, so a token count is the honest measure.
// `turn_token_usage` arrives on `provider_turn.updated` (projection.ts).
// Pure, for any surface that shows a turn or a thread total
// (unit/threadsAttentionDock.test.ts).
import type { ProviderTurn, TurnTokenUsage } from '../../../lib/api/types.ts';

/** Tokens one turn used: what it read plus what it wrote (reasoning is part
 *  of output on Claude and Codex, reported separately on Gemini and
 *  OpenCode, as in otto-usage's runtime_turn_event). */
function turnOutput(u: TurnTokenUsage, provider?: string): number {
  const separate = provider === 'gemini' || provider === 'opencode' || provider === 'agy';
  return separate ? u.output_tokens + (u.reasoning_tokens ?? 0) : u.output_tokens;
}

export function turnTokens(u: TurnTokenUsage | null | undefined, provider?: string): number | null {
  if (!u) return null;
  const n = (Number(u.input_tokens) || 0) + (Number(turnOutput(u, provider)) || 0);
  return n > 0 ? n : null;
}

/** "840 tokens", "12.4k tokens", "1.2M tokens"; '' for nothing. */
export function formatTokens(n: number | null | undefined): string {
  if (!n || !Number.isFinite(n) || n <= 0) return '';
  if (n < 1000) return `${Math.round(n)} ${n === 1 ? 'token' : 'tokens'}`;
  if (n < 1_000_000) {
    const k = n / 1000;
    return `${k < 100 ? trim1(k) : Math.round(k)}k tokens`;
  }
  const m = n / 1_000_000;
  return `${m < 100 ? trim1(m) : Math.round(m)}M tokens`;
}

function trim1(x: number): string {
  return (Math.round(x * 10) / 10).toFixed(1).replace(/\.0$/, '');
}

/** One turn's usage in words, '' while it runs or when unknown. */
export function turnUsageText(turn: Pick<ProviderTurn, 'status' | 'turn_token_usage'> | null | undefined, provider?: string): string {
  if (!turn || turn.status === 'running' || turn.status === 'pending') return '';
  const usage = turn.turn_token_usage;
  const tokens = formatTokens(turnTokens(usage, provider));
  if (usage?.unreported) return tokens ? `At least ${tokens}` : 'Tokens not reported';
  if (usage?.input_tokens === 0 && turnOutput(usage, provider) === 0) return '0 tokens';
  return tokens;
}

/** Included counts are parts of input/output. Missing optional counters
 *  must not be mistaken for a reported zero. */
export function turnUsageBreakdown(u: TurnTokenUsage, provider?: string): { label: string; value: string }[] {
  const count = (n?: number) => typeof n === 'number' && Number.isFinite(n) ? formatNumber(n) : 'Not reported';
  const inputKnown = u.unreported !== 'input' && u.unreported !== 'both';
  const outputKnown = u.unreported !== 'output' && u.unreported !== 'both';
  return [
    { label: 'Input', value: count(inputKnown ? u.input_tokens : undefined) },
    { label: 'Of which cached', value: count(u.cached_input_tokens) },
    ...(u.cache_write_tokens == null ? [] : [{ label: 'Of which written to cache', value: count(u.cache_write_tokens) }]),
    { label: 'Output', value: count(outputKnown ? turnOutput(u, provider) : undefined) },
    { label: 'Of which reasoning', value: count(u.reasoning_tokens) },
  ];
}

/** Every reported turn of a thread added up (a thread / child / seat total). */
export function threadTokenTotal(turns: readonly Pick<ProviderTurn, 'turn_token_usage'>[], provider?: string): number {
  let total = 0;
  for (const t of turns) total += turnTokens(t.turn_token_usage, provider) ?? 0;
  return total;
}
