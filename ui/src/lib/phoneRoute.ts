// Route matching happens before decoding the individual path segments.
// In particular, the handoff parser decodes query values exactly once.
import { parseHandoffFromFragment, parsePairHandoff, type HandoffBinding, type PairState } from './phone/pairState.ts';

export function capturePhoneRoute(
  raw: string, parts: readonly string[], save: (state: PairState | null) => void,
): { route: string; handoff: HandoffBinding | null } | null {
  if (parts[0] === 'pair' && parts.length >= 2) {
    const segments = raw.split('/');
    const pair = parsePairHandoff(segments);
    // A nested fragment must not replace the QR's original path. An invalid
    // code clears the previous claim instead of silently reviving it.
    const destination = segments.slice(2).join('/').split('?')[0];
    const next = pair?.next === destination ? destination : null;
    save(pair ? {
      code: pair.code, next,
      ...(next && pair.handoff ? { handoff: pair.handoff } : {}),
    } : null);
    return { route: 'pair', handoff: null };
  }

  // A paired phone and an approved PairPage both land on the same deep link.
  // Strip only handoff coordinates, and take the destination from the path.
  if (!/^(agents|threads)\/[A-Za-z0-9_-]{1,64}\?m=/.test(raw)) return null;
  const route = raw.split('?')[0];
  const parsed = parseHandoffFromFragment(raw);
  return { route, handoff: parsed?.route === route ? parsed.binding : null };
}
