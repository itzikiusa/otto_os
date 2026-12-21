// Live Unity domain-reload breakpoint intent bridge (OT-17.26).
// Tracks per-session UnityDomainReloadTracker instances, detects domain reload events
// from Unity debug snapshots/output, sends preserved breakpoint intent for rebinding,
// and captures post-reload binding verification reports for the Debugger UI.

import type { AdapterBreakpointResponse } from '../ideRunDebugSession.ts';
import {
  UnityDomainReloadTracker,
  type UnityBreakpointIntent,
  type UnityDomainReloadReport,
} from './ideDebugRuntimeChecks.ts';

export interface UnityReloadSnapshotLike {
  id: string;
  revision?: number;
  adapter?: string;
  language?: string;
  config_id?: string | null;
  stopped_reason?: string | null;
  output?: readonly { seq?: number; text: string }[];
  breakpoints?: readonly {
    path: string;
    line: number;
    enabled?: boolean;
    verified?: boolean;
    message?: string | null;
    condition?: string | null;
    hit_condition?: string | null;
    log_message?: string | null;
  }[];
}

const DOMAIN_RELOAD_RE = /\b(domain\s+reload|reloading\s+assemblies|assembly\s+reload|mono\s+domain\s+reloaded|script\s+recompil)/i;

interface SessionReloadState {
  tracker: UnityDomainReloadTracker;
  lastSeenOutputSeq: number;
  reloadInFlight: boolean;
  pendingRebindSeq: number;
  noticeRevision: number | null;
  latestReport: UnityDomainReloadReport | null;
}

export class UnityReloadSessionBridge {
  #sessions = new Map<string, SessionReloadState>();

  #state(sessionId: string): SessionReloadState {
    let s = this.#sessions.get(sessionId);
    if (!s) {
      s = {
        tracker: new UnityDomainReloadTracker(),
        lastSeenOutputSeq: 0,
        reloadInFlight: false,
        pendingRebindSeq: 0,
        noticeRevision: null,
        latestReport: null,
      };
      this.#sessions.set(sessionId, s);
    }
    return s;
  }

  getLatestReport(sessionId: string): UnityDomainReloadReport | null {
    return this.#sessions.get(sessionId)?.latestReport ?? null;
  }

  isReloadInFlight(sessionId: string): boolean {
    return this.#sessions.get(sessionId)?.reloadInFlight ?? false;
  }

  pendingRebindSeq(sessionId: string): number {
    return this.#sessions.get(sessionId)?.pendingRebindSeq ?? 0;
  }

  clearSession(sessionId: string): void {
    this.#sessions.delete(sessionId);
  }

  /**
   * Inspect an incoming debug snapshot for Unity domain-reload signals or post-reload
   * breakpoint rebinding responses (OT-17.26).
   *
   * When a reload notice arrives, `onRebindIntent` is called with the preserved intended
   * breakpoints (and a correlation `rebindSeq`), and this call DOES NOT complete the
   * reload from the notice snapshot's stale pre-reload `verified` flags. Only a later
   * post-rebind response (or explicit `completeRebindResponse`) completes the reload
   * against the saved intent.
   */
  observeSnapshot(
    snap: UnityReloadSnapshotLike,
    currentBreakpoints: readonly UnityBreakpointIntent[],
    onRebindIntent?: (intended: readonly UnityBreakpointIntent[], rebindSeq: number) => void,
  ): UnityDomainReloadReport | null {
    const adapter = (snap.adapter ?? '').toLowerCase();
    const isUnity =
      adapter.includes('unity') ||
      adapter.includes('mono') ||
      (snap.stopped_reason ?? '').toLowerCase() === 'domain_reload' ||
      (snap.output ?? []).some((o) => DOMAIN_RELOAD_RE.test(o.text));
    if (!isUnity) return null;

    const st = this.#state(snap.id);
    const out = snap.output ?? [];
    let reloadDetected = (snap.stopped_reason ?? '').toLowerCase() === 'domain_reload';
    for (let i = 0; i < out.length; i++) {
      const seq = out[i].seq ?? i + 1;
      if (seq <= st.lastSeenOutputSeq) continue;
      st.lastSeenOutputSeq = seq;
      if (DOMAIN_RELOAD_RE.test(out[i].text)) {
        reloadDetected = true;
      }
    }

    if (reloadDetected && !st.reloadInFlight) {
      st.tracker.beginDomainReload(currentBreakpoints);
      st.reloadInFlight = true;
      st.pendingRebindSeq += 1;
      st.noticeRevision = typeof snap.revision === 'number' ? snap.revision : null;
      onRebindIntent?.(st.tracker.intendedBreakpoints, st.pendingRebindSeq);
      // Do NOT evaluate `snap.breakpoints` from the reload notice itself — those still hold
      // pre-reload `verified: true` rows before the rebind request has even returned.
      return null;
    }

    // Complete ONLY on a subsequent post-rebind snapshot whose revision advances past the notice.
    if (st.reloadInFlight && snap.breakpoints && snap.breakpoints.length > 0) {
      if (
        typeof snap.revision === 'number' &&
        st.noticeRevision !== null &&
        snap.revision <= st.noticeRevision
      ) {
        return null;
      }
      const hasVerdict = snap.breakpoints.some((b) => typeof b.verified === 'boolean');
      if (hasVerdict) {
        return this.#finishReloadFromSnapshot(st, snap);
      }
    }

    return st.latestReport;
  }

  /** Explicitly correlate a rebind response snapshot with the `rebindSeq` returned to `onRebindIntent`. */
  completeRebindResponse(
    sessionId: string,
    rebindSeq: number,
    snap: UnityReloadSnapshotLike,
  ): UnityDomainReloadReport | null {
    const st = this.#sessions.get(sessionId);
    if (!st || !st.reloadInFlight || st.pendingRebindSeq !== rebindSeq) return null;
    if (!snap.breakpoints || snap.breakpoints.length === 0) return null;
    return this.#finishReloadFromSnapshot(st, snap);
  }

  #finishReloadFromSnapshot(
    st: SessionReloadState,
    snap: UnityReloadSnapshotLike,
  ): UnityDomainReloadReport {
    const responses: AdapterBreakpointResponse[] = (snap.breakpoints ?? []).map((b) => ({
      path: b.path,
      requestedLine: b.line,
      boundLine: b.verified ? b.line : null,
      verified: Boolean(b.verified),
      adapterReason: b.verified ? null : 'failed',
      adapterMessage: b.message ?? null,
      adapterName: snap.adapter || 'monodbg',
    }));
    st.latestReport = st.tracker.completeDomainReload(snap.config_id || snap.id, responses);
    st.reloadInFlight = false;
    st.noticeRevision = null;
    return st.latestReport;
  }

  /** Manually start and complete a reload cycle when the adapter sends an explicit reload notification. */
  beginReload(
    sessionId: string,
    currentBreakpoints: readonly UnityBreakpointIntent[],
    onRebindIntent?: (intended: readonly UnityBreakpointIntent[], rebindSeq: number) => void,
  ): number {
    const st = this.#state(sessionId);
    const seq = st.tracker.beginDomainReload(currentBreakpoints);
    st.reloadInFlight = true;
    st.pendingRebindSeq += 1;
    st.noticeRevision = null;
    onRebindIntent?.(st.tracker.intendedBreakpoints, st.pendingRebindSeq);
    return seq;
  }

  completeReload(
    sessionId: string,
    configId: string,
    postReloadResponses: readonly AdapterBreakpointResponse[],
  ): UnityDomainReloadReport {
    const st = this.#state(sessionId);
    st.latestReport = st.tracker.completeDomainReload(configId, postReloadResponses);
    st.reloadInFlight = false;
    st.noticeRevision = null;
    return st.latestReport;
  }
}

export const unityReloadBridge = new UnityReloadSessionBridge();
