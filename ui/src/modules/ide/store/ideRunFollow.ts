import { safeJsonParseResult } from '../../../lib/safeJson.ts';
// Follow one run in the Run panel: its event stream (deltas), with a poll while the
// stream is down, until it ends; then it joins the run history.

import { api, ApiError } from '../../../lib/api/client';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
import { toasts } from '../../../lib/toast.svelte';
import type { DebugAndEnvHost } from './ideDebugAndEnvController';
import { mergeRunStreamEvent } from './ideDebugSnapshotSync';
import { streamIdeSse, type IdeRunState } from './ideTypes';

/** Show `run` in the Run panel and keep it live (SSE, a poll when the stream is down)
 *  until it ends; the previous run's watchers stop (that run goes on: Services lists it). */
export function followIdeRun(
  host: DebugAndEnvHost,
  run: IdeRunState,
  stale: () => boolean,
  prevPoller: Poller | null,
  prevSseCtl: AbortController | null,
): { poller: Poller | null; sseCtl: AbortController | null } {
  host.activeRun = run;
  prevPoller?.stop();
  prevSseCtl?.abort();
  const sseCtl = new AbortController();
  let sseActive = false;
  let pollerRef: Poller | null = null;
  const stopBoth = (): void => { sseCtl.abort(); pollerRef?.stop(); };
  const applyRunState = (incoming: IdeRunState): void => {
    if (stale()) { stopBoth(); return; }
    const boundedOutput = incoming.output.length > 2000 ? incoming.output.slice(-2000) : incoming.output;
    const liveRun: IdeRunState = boundedOutput === incoming.output ? incoming : { ...incoming, output: boundedOutput };
    host.activeRun = liveRun;
    if (liveRun.status !== 'running') {
      const archived = liveRun.output.length > 200 ? { ...liveRun, output: liveRun.output.slice(-200) } : liveRun;
      host.runsHistory = [archived, ...host.runsHistory.filter((x) => x.id !== archived.id)].slice(0, 8);
      stopBoth();
    }
  };
  void streamIdeSse(`/ide/runs/${encodeURIComponent(run.id)}/events?deltas=true`, {}, sseCtl.signal, (raw) => {
    if (stale()) { stopBoth(); return; }
    try {
      const parsed = safeJsonParseResult<Parameters<typeof mergeRunStreamEvent>[2]>(raw); if (!parsed.ok) return; const nextSnap = mergeRunStreamEvent(host.activeRun, run.id, parsed.value);
      if (nextSnap) { sseActive = true; applyRunState(nextSnap); }
    } catch { /* heartbeat */ }
  }, () => { if (stale()) { stopBoth(); return; } sseActive = true; }).catch(() => {}).finally(() => { sseActive = false; });
  pollerRef = pollWhileVisible(async (signal) => {
    if (stale()) { stopBoth(); return; }
    if (sseActive && host.activeRun?.status === 'running') return;
    try {
      const r = await api.bg.get<{ run: IdeRunState }>(`/ide/runs/${encodeURIComponent(run.id)}`, signal);
      if (stale()) { stopBoth(); return; }
      applyRunState(r.run);
    } catch (e) {
      if (signal.aborted || stale()) { if (stale()) stopBoth(); return; }
      if (e instanceof ApiError && e.status === 404) {
        if (host.activeRun && host.activeRun.id === run.id) {
          const evicted: IdeRunState = { ...host.activeRun, status: 'failed' };
          host.activeRun = evicted;
          const archived = evicted.output.length > 200 ? { ...evicted, output: evicted.output.slice(-200) } : evicted;
          host.runsHistory = [archived, ...host.runsHistory.filter((x) => x.id !== archived.id)].slice(0, 8);
        }
        toasts.error('Run ended unexpectedly', 'Run state is no longer available on the daemon.');
        stopBoth();
      }
    }
  }, { ms: 750, floorMs: 500, immediate: false });
  return { poller: pollerRef, sseCtl };
}
