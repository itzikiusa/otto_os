// What is left of the plan limits, for the places that name one number: the
// sidebar's Usage row and Home's "Limits". Pure (unit/limitsLeft.test.ts).
// The Usage page's rule holds here too (modules/usage/limitsText.ts): a percent
// is only shown while its reading is fresh and its window has not reset since.
import type { LimitsResp } from './api/types/usage-limits';

/** Under this a limit is worth a word on the sidebar (the Usage page's amber). */
export const LOW_LEFT_PERCENT = 25;

export interface LimitLeft {
  /** Stable per login and window. */
  id: string;
  provider: string;
  /** The login's own name ("default", "work"). */
  account: string;
  /** The window: "Weekly", "5-hour". */
  window: string;
  left: number;
  resetsAt: string | null;
}

/** Every enforced window with a fresh number, the emptiest first. */
export function limitsLeft(resp: LimitsResp | null, now: number): LimitLeft[] {
  if (!resp) return [];
  const out: LimitLeft[] = [];
  for (const a of resp.accounts) {
    if (a.status !== 'ok') continue;
    const taken = a.taken_at ? Date.parse(a.taken_at) : NaN;
    if (Number.isFinite(taken) && now - taken > resp.stale_after_secs * 1000) continue;
    for (const w of a.windows) {
      if (w.active === false || w.reset_since_snapshot || w.left_percent === null) continue;
      const reset = w.resets_at ? Date.parse(w.resets_at) : NaN;
      if (Number.isFinite(reset) && reset <= now) continue;
      out.push({ id: `${a.key} ${w.id}`, provider: a.provider, account: a.label, window: w.name, left: w.left_percent, resetsAt: w.resets_at });
    }
  }
  return out.sort((x, y) => x.left - y.left);
}

/** "8%", and "<1%" for what rounds to nothing but is not. */
export function leftPercent(left: number): string {
  return left > 0 && left < 1 ? '<1%' : `${Math.round(left)}%`;
}
