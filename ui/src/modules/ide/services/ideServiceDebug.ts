// The Services list's ONE window onto debug sessions. Today the IDE has at most one
// (`ide.activeDebug`); with several debug sessions in one window this file maps that
// list ({ id, config id, state }) and `select` / `stop` pick the session by id.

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
 *  carries no config id: remember which row started it. */
let launched: { configId: string; before: string | null; session?: string } | null = null;

export function serviceDebugSessions(): ServiceDebugSession[] {
  const d = ide.activeDebug;
  if (!d || d.state === 'terminated' || d.state === 'error') return [];
  // The first session that appears after that Debug press is the row's.
  if (launched && !launched.session && d.id !== launched.before) launched.session = d.id;
  const fromRow = launched?.session === d.id ? launched.configId : null;
  return [{ id: d.id, configId: d.config_id ?? fromRow, state: d.state, stopping: ide.debugStopping }];
}

export function debugService(configId: string): Promise<void> {
  launched = { configId, before: ide.activeDebug?.id ?? null };
  return ide.startDebug({ configId });
}

export function selectDebugSession(_id: string): void {
  ide.openBottomTab('debug');
}

/** Stop (`force`: kill — no graceful `terminate`). */
export function stopDebugSession(_id: string, force: boolean): Promise<void> {
  return force ? ide.debugCommand('kill') : ide.stopDebug();
}

/** Restart: the daemon restarts the session in place; pressed while it stops, kill it
 *  and debug the configuration again. */
export async function restartDebugSession(s: ServiceDebugSession): Promise<void> {
  if (!s.stopping) return ide.restartDebug();
  await ide.debugCommand('kill');
  if (s.configId) await debugService(s.configId);
}
