// Several debug sessions in one IDE window, as in JetBrains: which session an
// incoming snapshot shows, what the session switcher lists, the live session a
// new launch would repeat, and one breakpoint verification for all sessions.
//
// Import-free (type-only imports), so Node runs it directly in unit tests.

import type { IdeBreakpoint, IdeDebugSessionSnapshot } from '../store/ideTypes';

type Snap = IdeDebugSessionSnapshot;
type Launch = { program: string; test_name?: string | null; attach_port?: number | null; attach_pid?: number | null };

export const isEndedDebug = (s: { state: string }): boolean => s.state === 'terminated' || s.state === 'error';

/** What an incoming snapshot does to the view: `show` it (the selected session,
 *  one the person just launched, or a new stop while no other session is
 *  paused), `mark` it in the switcher (a new stop while another session is
 *  paused: the view is not taken), or `keep` it quietly. */
export function routeDebugSnapshot(
  sessions: readonly Snap[],
  selectedId: string | null,
  prev: Snap | null,
  next: Snap,
  launched = false,
): 'show' | 'mark' | 'keep' {
  if (launched || next.id === selectedId || !sessions.some((s) => s.id === selectedId)) return 'show';
  const newStop = next.state === 'paused' && (prev?.state !== 'paused' || (next.stop_seq ?? 0) > (prev.stop_seq ?? 0));
  if (!newStop) return 'keep';
  return sessions.some((s) => s.id !== next.id && s.state === 'paused') ? 'mark' : 'show';
}

/** `snap` replaces its session in place, or joins at the end (start order). */
export function upsertDebugSession(sessions: readonly Snap[], snap: Snap): Snap[] {
  const i = sessions.findIndex((s) => s.id === snap.id);
  return i < 0 ? [...sessions, snap] : sessions.map((s, j) => (j === i ? snap : s));
}

/** The same run configuration, or the same program / test / attach target. */
export function sameDebugLaunch(s: Pick<Snap, 'config_id' | 'launch'>, configId: string | null | undefined, launch: Launch | null | undefined): boolean {
  if (configId || s.config_id) return (s.config_id ?? null) === (configId ?? null);
  const a = s.launch;
  return Boolean(a && launch) && a!.program === launch!.program && (a!.test_name ?? '') === (launch!.test_name ?? '')
    && (a!.attach_port ?? null) === (launch!.attach_port ?? null) && (a!.attach_pid ?? null) === (launch!.attach_pid ?? null);
}

/** The live session a launch of `configId` / `launch` would run a second time. */
export function liveDebugTwin(sessions: readonly Snap[], configId: string | null | undefined, launch: Launch | null | undefined): Snap | null {
  return sessions.find((s) => !isEndedDebug(s) && sameDebugLaunch(s, configId, launch)) ?? null;
}

/** A relaunch replaces the ended sessions of the same launch in the switcher. */
export function withoutEndedTwins(sessions: readonly Snap[], snap: Snap): Snap[] {
  return sessions.filter((s) => s.id === snap.id || !isEndedDebug(s) || !sameDebugLaunch(s, snap.config_id, snap.launch));
}

/** "Debug review.py (python-bdb-dap)" → "review.py". */
export function debugSessionLabel(snap: Pick<Snap, 'title'>): string {
  const t = (snap.title || '').replace(/\s*\([^)]*\)\s*$/, '').replace(/^Debug\s+/, '').trim();
  return t || 'The current debug session';
}

/** One row of the session switcher (and of the Services list). */
export interface IdeDebugSessionItem {
  id: string;
  /** The run configuration's name, else the program or test. */
  name: string;
  config_id: string | null;
  language: string;
  state: 'starting' | 'running' | 'paused' | 'exited';
  selected: boolean;
  /** Stopped while another session was paused: not shown yet. */
  attention: boolean;
}

export function debugSessionItems(
  sessions: readonly Snap[],
  selectedId: string | null,
  attention: readonly string[],
  configName: (id: string) => string | undefined,
): IdeDebugSessionItem[] {
  return sessions.map((s) => ({
    id: s.id,
    name: (s.config_id && configName(s.config_id)) || debugSessionLabel(s),
    config_id: s.config_id ?? null,
    language: s.language,
    state: isEndedDebug(s) ? 'exited' : s.state === 'paused' || s.state === 'starting' ? s.state : 'running',
    selected: s.id === selectedId,
    attention: attention.includes(s.id),
  }));
}

/** Breakpoints are shared: one is verified when any live session bound it (a
 *  session that never got it, another language's file, says nothing). Null
 *  when no session is live. */
export function mergedBreakpoints(sessions: readonly Snap[]): IdeBreakpoint[] | null {
  const live = sessions.filter((s) => !isEndedDebug(s));
  if (live.length === 0) return null;
  const by = new Map<string, IdeBreakpoint>();
  for (const s of live) {
    for (const bp of s.breakpoints ?? []) {
      const key = `${bp.path}:${bp.line}`;
      const cur = by.get(key);
      if (!cur || (typeof bp.verified === 'boolean' && cur.verified !== true)) by.set(key, bp);
    }
  }
  return [...by.values()];
}

/** Re-attach on mount to the live sessions launched from THIS project's root,
 *  oldest first (the daemon lists newest first). A daemon that does not send
 *  `target_root` yet: every live session, since there is nothing to compare. */
export function reattachableSessions<S extends { state: string; target_root?: string | null }>(sessions: readonly S[], root: string): S[] {
  const norm = (p: string): string => p.replace(/\/+$/, '');
  return sessions
    .filter((s) => !isEndedDebug(s) && !(typeof s.target_root === 'string' && s.target_root && norm(s.target_root) !== norm(root)))
    .reverse();
}

/** The session to show after a re-attach: the one shown last, else the newest. */
export function pickShownSession<S extends { id: string }>(live: readonly S[], remembered: string | null): S | null {
  return live.find((s) => s.id === remembered) ?? live.at(-1) ?? null;
}

/** localStorage key of the session a project's debugger shows. */
export const debugSelectionKey = (targetKey: string): string => `otto.ide.debugSelected:${targetKey}`;
