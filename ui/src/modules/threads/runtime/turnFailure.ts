// One calm failure state for a turn that failed (or a thread that could not
// start): a plain-language cause line, the provider's raw text kept for
// "Details", and which timeline error row it replaces so the same failure is
// not said twice. Pure (unit/threadsAttentionDock.test.ts).
import type { ProviderFailure, TurnItem } from '../../../lib/api/types.ts';

export type FailureCause = 'signed_out' | 'usage_limit' | 'cli_missing' | 'cli_unsupported' | 'connection' | 'provider' | 'resume' | 'context_full';

export interface FailureView {
  cause: FailureCause;
  /** "Claude Code isn’t signed in" — what the person reads first. */
  title: string;
  /** What to do about it, in one short sentence, or '' when the actions say it. */
  hint: string;
  /** The provider's own words, behind "Details" ('' when there are none). */
  detail: string;
}

/** Classify a provider failure (class + message) into a cause people know. */
export function failureCause(f: Pick<ProviderFailure, 'class' | 'message'> & { code?: string | null } | null): FailureCause {
  const cls = f?.class ?? '';
  const msg = f?.message ?? '';
  // A window limit cannot be fixed by waiting for a subscription reset.
  if (/context[_ -]?(?:length|window|limit).{0,65}(?:exceeded|reached|full|too long)|(?:exceed(?:s|ed)?|larger than).{0,65}context (?:window|length)|prompt (?:is )?too long|too many input tokens/i.test(msg + ' ' + (f?.code ?? ''))) return 'context_full';
  if (/(?:could\s+not|failed\s+to|cannot)\s+resume|open in another .{0,30}client|no conversation found|no such session|session not found/i.test(msg)) return 'resume';
  if (/client is no longer supported/i.test(msg)) return 'cli_unsupported';
  // Codex states it (`codexErrorInfo: "usageLimitExceeded"` → `code`); the rest say it in words.
  if (cls === 'usage_limit' || /usage.?limit/i.test(f?.code ?? '') || /usage.?limit|rate.?limit|(?:weekly|session|5-hour) limit|quota|limit (?:reached|exceeded)|resource_exhausted|\b429\b|too many requests/i.test(msg)) {
    return 'usage_limit';
  }
  if (/not (?:logged|signed) in|log ?in required|please run \/login|\/login|unauthori[sz]ed|\b401\b|invalid api key|authentication|expired (?:token|credentials|session)|oauth/i.test(msg)) {
    return 'signed_out';
  }
  if (/command not found|no such file or directory|ENOENT|executable (?:not found|unavailable)|not installed|cli is disabled|fail(?:ed)? to spawn|cannot find .*(?:cli|binary)/i.test(msg)) {
    return 'cli_missing';
  }
  if (
    cls === 'handshake_error' || cls === 'handshake_timeout' || cls === 'protocol_error' ||
    /unsupported control request|unsupported (?:protocol|version|method)|unknown (?:option|flag|method)|unrecognized (?:option|argument)|upgrade|too old/i.test(msg)
  ) {
    return 'cli_unsupported';
  }
  if (cls === 'transport_error' || /connection (?:reset|refused|closed)|broken pipe|exited unexpectedly|process exited|EOF/i.test(msg)) {
    return 'connection';
  }
  return 'provider';
}

/** The failure block's words for `agent` ("Claude Code", "Codex"). */
export function failureView(f: Pick<ProviderFailure, 'class' | 'message'> & { code?: string | null } | null, agent: string): FailureView {
  const cause = failureCause(f);
  const detail = (f?.message ?? '').trim();
  switch (cause) {
    case 'resume':
      return { cause, title: `${agent} couldn’t resume this conversation`, hint: /open in another/i.test(detail)
        ? 'Close the other client and retry, or review recent messages for a fresh start.'
        : 'Retry with the same login, or review recent messages for a fresh start.', detail };
    case 'context_full':
      return { cause, title: `${agent} ran out of context`, hint: 'Shorten your request or start fresh with selected messages.', detail };
    case 'signed_out':
      return { cause, title: `${agent} isn’t signed in`, hint: `Sign in to ${agent} in a terminal, then send again.`, detail };
    case 'usage_limit':
      return { cause, title: `${agent} reached its usage limit`, hint: '', detail }; // the composer line has the next step
    case 'cli_missing':
      return { cause, title: `${agent} isn’t installed or can’t start`, hint: `Install ${agent}, then send again.`, detail };
    case 'cli_unsupported':
      return { cause, title: `This version of ${agent} isn’t supported`, hint: `Update ${agent}, then send again.`, detail };
    case 'connection':
      return { cause, title: `${agent} stopped unexpectedly`, hint: '', detail };
    default:
      return { cause, title: `${agent} couldn’t finish this turn`, hint: '', detail };
  }
}

/** The error row a failed turn's block stands in for: the turn's last
 *  top-level `error` item. The timeline hides it while the block shows. */
export function turnErrorItem(items: readonly TurnItem[], turnId: string | null | undefined): Extract<TurnItem, { type: 'error' }> | null {
  if (!turnId) return null;
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.turn_id === turnId && !it.parent_item_id && it.type === 'error') return it;
  }
  return null;
}
