import { SvelteMap } from 'svelte/reactivity';
import { api } from '../../../lib/api/client';
import type { RuntimeSession, RuntimeSwarm } from '../../../lib/api/types';
import type { SwarmMemberLite } from './swarmTasks';

const rosters = new SvelteMap<string, readonly SwarmMemberLite[]>();
const requested = new Map<string, { key: string }>();
const EMPTY: readonly SwarmMemberLite[] = [];

export function swarmRoster(id: string): readonly SwarmMemberLite[] {
  return rosters.get(id) ?? EMPTY;
}

/** Read the board when inspecting an agy thread. Share the request across its
 *  sidebars and refresh when a turn settles (ACP sends no board events). */
export async function loadSwarmRoster(session: RuntimeSession | null, turnId?: string): Promise<void> {
  if (session?.provider !== 'agy') return;
  const { id } = session;
  const key = JSON.stringify([session.native_thread_id, turnId, session.last_turn_status]);
  if (requested.get(id)?.key === key) return;
  const request = { key };
  requested.set(id, request);
  try {
    const { members } = await api.get<RuntimeSwarm>(`/runtime-sessions/${encodeURIComponent(id)}/swarm`);
    if (requested.get(id) === request) rosters.set(id, members.map(({ name, killed, model, phase }) => ({ name, killed, model, phase })));
  } catch (error) {
    if (requested.get(id) !== request) return;
    if ((error as { status?: number } | null)?.status === 404) rosters.delete(id);
    else requested.delete(id);
  }
}
