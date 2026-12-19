import { safeJsonParse } from './safeJson.ts';

export const THREAD_PREFS_KEY = 'otto_threads_prefs_v1';
export type MidTurn = 'queue' | 'steer';

type ThreadPrefs = { midTurn?: unknown; tools?: unknown; subagentIn?: unknown; delegationInstructions?: unknown };
export function readThreadPrefs(): ThreadPrefs {
  try {
    const parsed = safeJsonParse<ThreadPrefs | null>(
      localStorage.getItem(THREAD_PREFS_KEY),
      null,
    );
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch {
    return {};
  }
}

/** A send while the turn runs. The alternate shortcut selects the opposite
 * delivery, unless the connected agent cannot accept mid-turn messages. */
export function midTurnDelivery(pref: MidTurn, alt: boolean, canSteer: boolean): { delivery: MidTurn; refused: boolean } {
  const want = alt ? (pref === 'queue' ? 'steer' : 'queue') : pref;
  return want === 'steer' && !canSteer ? { delivery: 'queue', refused: true } : { delivery: want, refused: false };
}
