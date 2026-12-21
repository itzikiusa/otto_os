import { untrack } from 'svelte';
import { api } from '../../../lib/api/client';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { ide } from '../ideStore.svelte';
import type { CapturedExceptionEvent, DebuggerStopMarker, UnityDomainReloadReport } from '../ideRunDebugSession';
import { unityReloadBridge } from './ideUnityReloadBridge';

export function createPauseHistory(lastSequence: () => number) {
  const dbg = $derived(ide.activeDebug);
  let capturedExceptions = $state.raw<CapturedExceptionEvent[]>([]);
  let recordedStops = $state.raw<DebuggerStopMarker[]>([]);
  let unityReloadReport = $state.raw<UnityDomainReloadReport | null>(null);
  let staleSourceReport = $state.raw<{
    stale_files: string[];
    rebuild_prompt?: { message: string; matching_revision?: string | null } | null;
  } | null>(null);
  let lastObservedStopKey = '';
  let lastObservedSessionId = '';

  // Track per-pause stop markers (OT-17.13), exception events (OT-17.09),
  // Unity domain reloads (OT-17.26), and stale source-binding prompts (OT-17.02).
  $effect(() => {
    const cur = dbg;
    if (!cur) return;
    untrack(() => {
      if (cur.id !== lastObservedSessionId) {
        lastObservedSessionId = cur.id;
        lastObservedStopKey = '';
        capturedExceptions = [];
        recordedStops = [];
        unityReloadReport = null;
        staleSourceReport = null;
      }

      // OT-17.26: observe Unity domain reload events and re-send saved breakpoint intent.
      const intents = ide.allBreakpoints.map((bp) => ({
        path: bp.path,
        line: bp.line,
        enabled: bp.enabled,
        condition: bp.condition ?? null,
        hitCondition: bp.hit_condition ?? null,
        logMessage: bp.log_message ?? null,
      }));
      const reloadRep = unityReloadBridge.observeSnapshot(cur, intents, () => {
        void ide.syncBreakpointsToSession();
      });
      if (reloadRep) unityReloadReport = reloadRep;

      if (cur.state !== 'paused') return;
      const stopSeq = cur.stop_seq ?? 0;
      const stopKey = `${cur.id}:${stopSeq}`;
      if (stopKey === lastObservedStopKey) return;
      lastObservedStopKey = stopKey;

      const marker: DebuggerStopMarker = {
        stopSeq,
        outputSeqAtStop: lastSequence(),
        configId: cur.config_id ?? cur.id,
        file: cur.paused_file ?? cur.stack_frames[0]?.path ?? null,
        line: cur.paused_line ?? cur.stack_frames[0]?.line ?? null,
        reason: cur.stopped_reason ?? null,
      };
      recordedStops = [...recordedStops.slice(-49), marker];

      const reason = (cur.stopped_reason ?? '').toLowerCase();
      if (reason.includes('exception') || reason.includes('panic') || reason.includes('signal') || reason.includes('throw')) {
        const excEvent: CapturedExceptionEvent = {
          id: `${cur.id}:exc:${stopSeq}`,
          configId: cur.config_id ?? cur.id,
          exceptionType: cur.stopped_reason || 'Exception',
          message: cur.output.at(-1)?.text?.trim() || `Stopped on ${cur.stopped_reason || 'exception'}`,
          threadId: cur.active_thread_id ?? cur.threads[0]?.id ?? 1,
          timestampMs: Date.now(),
          frames: cur.stack_frames,
        };
        capturedExceptions = [...capturedExceptions.slice(-49), excEvent];
      }

      // OT-17.02: fetch source-binding verification status on pause when a stale warning appeared.
      const hasStaleHint =
        cur.output.some((o) => o.text.includes('[source-binding]')) ||
        cur.breakpoints.some((b) => b.message?.includes('Source modified after build'));
      if (hasStaleHint) {
        void api.bg
          .get<{ overall_status: string; stale_files: string[]; rebuild_prompt?: { message: string; matching_revision?: string | null } | null }>(
            `/ide/debug/sessions/${encodeURIComponent(cur.id)}/source-binding`,
          )
          .then((rep) => {
            if (rep.overall_status === 'stale') staleSourceReport = rep;
            else staleSourceReport = null;
          })
          .catch(() => {});
      }
    });
  });

  async function inspectMatchingSourceRevision(filePath: string, revision: string): Promise<void> {
    if (!dbg) return;
    try {
      const resp = await api.get<{ path: string; revision: string; content: string }>(
        `/ide/debug/sessions/${encodeURIComponent(dbg.id)}/source-revision?path=${encodeURIComponent(filePath)}&revision=${encodeURIComponent(revision)}`,
      );
      // Open the exact historical revision content in a dedicated read-only virtual tab
      // so the user inspects the matching built source rather than the edited workspace file (OT-17.02).
      await ide.openReadOnlyRevision({
        filePath: resp.path || filePath,
        revision: resp.revision || revision,
        content: resp.content,
        line: dbg.paused_line ?? 1,
      });
      toasts.info(`Opened read-only ${resp.path} @ ${resp.revision.slice(0, 8)} (${resp.content.split('\n').length} lines)`);
    } catch (e) {
      toastError('Couldn’t load matching source revision', e);
    }
  }

  async function acknowledgeStaleSource(): Promise<void> {
    if (!dbg) return;
    try {
      await api.post(`/ide/debug/sessions/${encodeURIComponent(dbg.id)}/source-binding/ack`, {});
      staleSourceReport = null;
      toasts.info('Acknowledged stale source for this stop; stepping enabled');
    } catch (e) {
      toastError('Couldn’t acknowledge stale source', e);
    }
  }

  return {
    get staleSourceReport() { return staleSourceReport; },
    get capturedExceptions() { return capturedExceptions; },
    get recordedStops() { return recordedStops; },
    get unityReloadReport() { return unityReloadReport; },
    inspectMatchingSourceRevision,
    acknowledgeStaleSource,
  };
}
