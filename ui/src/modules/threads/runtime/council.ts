import { getCollator } from '../../../lib/intlCache.ts';
// Council (docs/features/threads-structured-runtime.md "Council"): one prompt
// to 2–10 agents, each its own thread, then a judge. The pure parts — the seat
// selection and which threads belong to a council. Unit-tested in
// unit/threadsCouncil.test.ts.
import type { CouncilMeta, RuntimeSession } from '../../../lib/api/types';

export const COUNCIL_MIN_SEATS = 2;
export const COUNCIL_MAX_SEATS = 10;

/** A seat picked in the new-thread stage. */
export interface CouncilSeat {
  provider: string;
  accountId?: string;
  model: string | null;
  effort: string | null;
}

const sameSeat = (a: CouncilSeat, b: CouncilSeat): boolean =>
  a.provider === b.provider && (a.accountId ?? '') === (b.accountId ?? '') &&
  (a.model ?? '') === (b.model ?? '') && (a.effort ?? '') === (b.effort ?? '');

/** Add `seat` (up to ten) or, when it is already picked, take it out. */
export function toggleSeat(seats: readonly CouncilSeat[], seat: CouncilSeat): CouncilSeat[] {
  const i = seats.findLastIndex((s) => sameSeat(s, seat));
  if (i !== -1) return seats.filter((_, j) => j !== i);
  return seats.length >= COUNCIL_MAX_SEATS ? [...seats] : [...seats, seat];
}

/** The agent chip with several picked: "Opus, Sol" / "Opus, Sol, +1". */
export function councilChipLabel(labels: readonly string[]): string {
  return labels.length <= 2 ? labels.join(', ') : `${labels[0]}, ${labels[1]}, +${labels.length - 2}`;
}

/** `meta.council`, when well formed. */
export function councilOf(s: Pick<RuntimeSession, 'meta'> | null | undefined): CouncilMeta | null {
  const c = s?.meta?.council;
  if (!c || typeof c !== 'object' || typeof c.id !== 'string' || typeof c.seat !== 'number') return null;
  return c.role === 'seat' || c.role === 'synthesis' ? c : null;
}

/** The council `id` belongs to: its seats (seat order) and its latest
 *  synthesis. Closed seats stay (their answers still count). */
const COUNCIL_COLLATOR = getCollator();

export function councilMembers(
  all: readonly RuntimeSession[],
  id: string,
): { meta: CouncilMeta; seats: RuntimeSession[]; synthesis: RuntimeSession | null } | null {
  const me = all.find((s) => s.id === id);
  const meta = councilOf(me);
  if (!me || !meta) return null;
  const root = me.parent_id ?? me.id;
  const seats: RuntimeSession[] = [];
  let synthesis: RuntimeSession | null = null;
  for (const s of all) {
    if (s.id !== root && s.parent_id !== root) continue;
    const cm = councilOf(s);
    if (cm?.id !== meta.id) continue;
    if (cm.role === 'seat') seats.push(s);
    else if (cm.role === 'synthesis' && (!synthesis || COUNCIL_COLLATOR.compare(s.created_at, synthesis.created_at) > 0)) {
      synthesis = s;
    }
  }
  seats.sort((a, b) => (councilOf(a)?.seat ?? 0) - (councilOf(b)?.seat ?? 0));
  return { meta, seats, synthesis };
}

/** The threads linked under `parentId` that are its children. A council's
 *  seats and syntheses sit under seat 1 as its peers, never as its
 *  background tasks: they are left out. */
export function linkedChildren(all: readonly RuntimeSession[], parentId: string): RuntimeSession[] {
  return all.filter((s) => {
    const root = s.meta?.root_session_id;
    const parent = s.meta?.source === 'thread_flow' && typeof root === 'string' && root && root !== s.id
      ? root : s.parent_id;
    return parent === parentId && s.id !== parentId && !councilOf(s);
  });
}
