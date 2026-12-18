import { safeJsonParse } from '../../../lib/safeJson.ts';
// The Services list's ONE window onto debug sessions: the window's session list
// (`ide.debugHub`) as { id, config id, state, stopping }; `select` / `stop` /
// `restart` act on one session by id (Stop or Restart twice kills: IdeDebugHub).

import { lsGet, lsSet } from '../../../lib/storage';
import { ide } from '../ideStore.svelte';

export interface ServiceDebugSession {
  id: string;
  /** The run configuration it debugs (null: launched from elsewhere). */
  configId: string | null;
  state: 'starting' | 'running' | 'paused';
  /** Stop was pressed and the session has not ended yet: Stop again kills. */
  stopping: boolean;
}

/** A detected (`auto:`) configuration is debugged as an ad-hoc launch, so its session
 *  carries no config id: the first new session after a row's Debug press is that row's.
 *  Kept (session id → config id, the newest 50) so a reload still shows it as Debugging. */
const ROWS_KEY = 'otto.ide.servicesDebugRows';
const byRow = new Map<string, string>(((): [string, string][] => {
  const parsed = safeJsonParse<Record<string, string> | null>(lsGet(ROWS_KEY), null); return parsed && typeof parsed === 'object' ? Object.entries(parsed) : [];
})());
let pending: { configId: string; before: Set<string> } | null = null;

export function serviceDebugSessions(): ServiceDebugSession[] {
  const stoppingSet = new Set(ide.debugState.stopping);
  const out: ServiceDebugSession[] = [];
  for (const s of ide.debugHub.items) {
    if (s.state === 'exited') continue;
    if (pending && !pending.before.has(s.id)) {
      byRow.set(s.id, pending.configId);
      pending = null;
      lsSet(ROWS_KEY, JSON.stringify(Object.fromEntries([...byRow].slice(-50))));
    }
    out.push({ id: s.id, configId: s.config_id ?? byRow.get(s.id) ?? null, state: s.state, stopping: stoppingSet.has(s.id) });
  }
  return out;
}

export function debugService(configId: string): Promise<void> {
  pending = { configId, before: new Set(ide.debugSessions.map((s) => s.id)) };
  return ide.startDebug({ configId });
}

export function selectDebugSession(id: string): void {
  ide.debugHub.select(id);
  ide.openBottomTab('debug');
}

export const stopDebugSession = (id: string): Promise<void> => ide.debugHub.stop(id);

export const restartDebugSession = (s: ServiceDebugSession): Promise<void> => ide.debugHub.restart(s.id);
