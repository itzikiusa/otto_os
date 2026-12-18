// The phone's claim nonce, kept for the lifetime of one pairing code in
// sessionStorage so a reload (or a lost claim response) retries the SAME
// idempotent claim instead of burning the one-time code with a fresh nonce.
// Plain-Node importable for unit tests.
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { newId } from '../../lib/id.ts';

export type NonceStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

const KEY = 'otto_pair_nonce';

function store(s?: NonceStorage | null): NonceStorage | null {
  if (s !== undefined) return s;
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

/** The nonce for `code`: the persisted one if it belongs to this code, else a fresh one (persisted). */
export function claimNonceFor(code: string, s?: NonceStorage | null, make: () => string = newId): string {
  const st = store(s);
  try {
    const raw = st?.getItem(KEY);
    if (raw) {
      const v = safeJsonParseObject<{ code?: unknown; nonce?: unknown }>(raw, {});
      if (v && v.code === code && typeof v.nonce === 'string' && v.nonce.length >= 16) return v.nonce;
    }
  } catch {
    /* corrupt entry: mint a new one */
  }
  const nonce = make();
  try {
    st?.setItem(KEY, JSON.stringify({ code, nonce }));
  } catch {
    /* storage disabled: the in-memory copy still covers this load */
  }
  return nonce;
}

export function clearClaimNonce(s?: NonceStorage | null): void {
  try {
    store(s)?.removeItem(KEY);
  } catch {
    /* ignore */
  }
}
