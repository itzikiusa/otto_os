import { safeJsonParseResult } from '../../../lib/safeJson.ts';
// Stop and Restart with a quick kill (the Services list, the Run panel and the toolbar).
// Stop asks the program to end: the daemon sends SIGTERM and gives it 30 s; the run
// reports `stopping` meanwhile, and Stop again (`force`) kills its whole process group
// at once. Restart stops, waits for the end, then starts; pressed again while the
// old program is still stopping, it kills it now (the waiting Restart then starts).

import { api, ApiError } from '../../../lib/api/client';
import type { Poller } from '../../../lib/poll';
import { toastError } from '../../../lib/toastError';
import type * as DebugEnvMod from './ideDebugAndEnvController';
import { ideTargetKey, streamIdeSse, type IdeRunState, type IdeTargetSpec } from './ideTypes';

interface RunHost {
  target: IdeTargetSpec;
  activeRun: IdeRunState | null;
  runsHistory: IdeRunState[];
}

export interface StopChoice { kind: 'run' | 'debug'; id: string; label: string; force: boolean }

/** The toolbar's Stop with more than one run or debug session live: the ones to pick from
 *  (it never picks one silently). `null`: one at most, Stop acts on the shown one. */
export function stopChoices(runs: readonly IdeRunState[], debugs: readonly { id: string; name: string; state: string }[]): StopChoice[] | null {
  const live = runs.filter((r) => r.status === 'running');
  const sessions = debugs.filter((s) => s.state !== 'exited');
  if (live.length + sessions.length <= 1) return null;
  return [
    ...live.map((r) => ({ kind: 'run' as const, id: r.id, label: `${r.stopping ? 'Kill' : 'Stop'} ${r.title}`, force: Boolean(r.stopping) })),
    ...sessions.map((s) => ({ kind: 'debug' as const, id: s.id, label: `Stop debugging ${s.name}`, force: false })),
  ];
}

/** POST stop (`force`: kill now). `null` when the daemon no longer has the run. */
export async function requestRunStop(runId: string, force: boolean): Promise<IdeRunState | null> {
  try {
    const q = force ? '?force=true' : '';
    return (await api.post<{ run: IdeRunState }>(`/ide/runs/${encodeURIComponent(runId)}/stop${q}`, {})).run;
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return null;
    toastError(force ? 'Couldn’t kill run' : 'Couldn’t stop run', e);
    throw e;
  }
}

/** Stop `runId`; when it is the Run panel's run, show the answer (an ended run joins the
 *  history and `dropWatch` stops following it; a live one ends on its own stream). */
export async function stopIdeRun(host: RunHost, runId: string | undefined, force: boolean, dropWatch: () => void, restarting = false): Promise<IdeRunState | null> {
  if (!runId) return null;
  // Restart must distinguish a 404 (already gone) from a failed stop.
  const pending = requestRunStop(runId, force);
  const run = await (restarting ? pending : pending.catch(() => undefined));
  const cur = host.activeRun;
  if (run === undefined || cur?.id !== runId) return run ?? null;
  // A kill ends the program within milliseconds: its stream's end frame can land before
  // this answer (still `running`), which must not bring the run back to life.
  if (run?.status === 'running' && cur.status !== 'running') return run;
  const next: IdeRunState = run ?? { ...cur, status: cur.status === 'running' ? 'stopped' : cur.status, stopping: false };
  host.activeRun = next;
  if (next.status !== 'running') {
    const a = next.output.length > 200 ? { ...next, output: next.output.slice(-200) } : next;
    host.runsHistory = [a, ...host.runsHistory.filter((x) => x.id !== a.id)].slice(0, 8);
    dropWatch();
  }
  return run;
}

/** Show a run in the Run panel (opens it) and follow it live; null when it was already
 *  shown, the project changed or the run is gone (said in a toast). */
export async function showIdeRun(
  host: DebugEnvMod.DebugAndEnvHost,
  runId: string,
  prevPoller: Poller | null,
  prevSseCtl: AbortController | null,
  loadMod: () => Promise<typeof DebugEnvMod>,
): Promise<{ poller: Poller | null; sseCtl: AbortController | null } | null> {
  host.openBottomTab('run');
  if (host.activeRun?.id === runId) return null;
  const k = ideTargetKey(host.target);
  try {
    const { run } = await api.get<{ run: IdeRunState }>(`/ide/runs/${encodeURIComponent(runId)}`);
    const m = await loadMod();
    if (ideTargetKey(host.target) !== k) return null;
    return m.followIdeRun(host, run, () => ideTargetKey(host.target) !== k, prevPoller, prevSseCtl);
  } catch (e) {
    toastError('Couldn’t show the run', e);
    return null;
  }
}

/** A closed stream alone does not establish that the process stopped. */
export async function waitForRunEnd(runId: string, timeoutMs = 45_000): Promise<boolean> {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), timeoutMs);
  const url = `/ide/runs/${encodeURIComponent(runId)}`;
  const ended = (r: IdeRunState) => r?.id === runId && ['passed', 'failed', 'stopped'].includes(r.status);
  let confirmed = false;
  try {
    await streamIdeSse(`${url}/events`, {}, ctl.signal, (raw) => {
      try {
        const parsed = safeJsonParseResult<Parameters<typeof ended>[0]>(raw); if (parsed.ok && ended(parsed.value)) { confirmed = true; ctl.abort(); }
      } catch { /* keepalive */ }
    });
  } catch { /* aborted or disconnected */ } finally {
    clearTimeout(timer);
  }
  if (confirmed) return true;
  try {
    const { run } = await api.get<{ run: IdeRunState }>(url);
    if (ended(run)) return true;
    toastError('Couldn’t restart run', new Error('The previous run is still stopping. Try again when it ends.'));
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return true;
    toastError('Couldn’t verify that the previous run stopped', e);
  }
  return false;
}

const restarting = new Set<string>();

/** Restart a live run: stop it, wait for the end, `start()`. A second Restart while the
 *  first waits only kills the old program now; the first one starts the new run. */
export async function restartRun(
  runId: string,
  stop: (force: boolean) => Promise<IdeRunState | null>,
  start: () => Promise<void>,
): Promise<void> {
  if (restarting.has(runId)) {
    await stop(true).catch(() => {}); // requestRunStop already reported the error
    return;
  }
  restarting.add(runId);
  try {
    const run = await stop(false);
    if (run?.status === 'running' && !await waitForRunEnd(runId)) return;
  } catch {
    return;
  } finally {
    restarting.delete(runId);
  }
  await start();
}
