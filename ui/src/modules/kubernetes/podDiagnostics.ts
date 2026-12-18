import { getCollator, getDateTimeFormat } from '../../lib/intlCache.ts';
// Pure client-side Pod crash diagnostics, event sorting/formatting, and friendly
// log-error helpers. Zero Svelte imports so `node --test` can exercise directly.
import type { K8sEvent } from '../../lib/api/types';

export interface TerminatedInfo {
  reason: string;
  exitCode: number;
  signal: number;
  message: string;
  finishedAt: string;
}

export interface WaitingInfo {
  reason: string;
  message: string;
}

export interface PodContainerDiag {
  name: string;
  image: string;
  init: boolean;
  ready: boolean;
  restarts: number;
  stateKind: 'running' | 'waiting' | 'terminated' | 'unknown';
  stateLabel: string;
  startedAt: string;
  waiting: WaitingInfo | null;
  terminated: TerminatedInfo | null;
  lastTerminated: TerminatedInfo | null;
}

export interface PodConditionDiag {
  type: string;
  status: string;
  reason: string;
  message: string;
}

export interface PodDiagnostics {
  containers: PodContainerDiag[];
  /** Primary crash or container-start issue to headline above Overview/Events. */
  primaryIssue: PodContainerDiag | null;
  /** Best container to target for `--previous` logs (must have a restart or recorded termination). */
  primaryPreviousIssue: PodContainerDiag | null;
  /** Unhealthy conditions (`status !== 'True'`), e.g. PodScheduled / Ready / ContainersReady. */
  unhealthyConditions: PodConditionDiag[];
}

interface RawTerminated {
  reason?: string;
  exitCode?: number;
  signal?: number;
  message?: string;
  finishedAt?: string;
}

interface RawContainerStatus {
  name?: string;
  image?: string;
  ready?: boolean;
  restartCount?: number;
  state?: {
    running?: { startedAt?: string };
    waiting?: { reason?: string; message?: string };
    terminated?: RawTerminated;
  };
  lastState?: {
    terminated?: RawTerminated;
  };
}

function parseTerminated(t: RawTerminated | undefined): TerminatedInfo | null {
  if (!t) return null;
  return {
    reason: (t.reason ?? '').trim(),
    exitCode: typeof t.exitCode === 'number' ? t.exitCode : 0,
    signal: typeof t.signal === 'number' ? t.signal : 0,
    message: (t.message ?? '').trim(),
    finishedAt: (t.finishedAt ?? '').trim(),
  };
}

/** Human hint for common Linux / Kubernetes container exit codes. */
export function exitCodeHint(exitCode: number, reason = '', signal = 0): string {
  if (reason === 'OOMKilled') return 'Out of memory (OOMKilled)';
  if (exitCode === 137 || signal === 9) return 'SIGKILL — OOMKilled or killed by liveness probe';
  if (exitCode === 143 || signal === 15) return 'SIGTERM — graceful termination';
  if (exitCode === 139 || signal === 11) return 'SIGSEGV — segmentation fault';
  if (exitCode === 134 || signal === 6) return 'SIGABRT — process aborted';
  if (exitCode === 127) return 'Command not found';
  if (exitCode === 126) return 'Command cannot execute (permission or format)';
  if (exitCode === 1 || exitCode === 2) return 'Application error';
  if (exitCode > 128 && exitCode < 192) return `Killed by signal ${exitCode - 128}`;
  return '';
}

function issueRank(c: PodContainerDiag): number {
  if (c.waiting?.reason === 'CrashLoopBackOff') return 5;
  if (c.waiting && /Err|BackOff|Invalid|CreateContainer/i.test(c.waiting.reason)) return 4;
  if (c.terminated && (c.terminated.exitCode !== 0 || c.terminated.reason === 'OOMKilled' || c.terminated.reason === 'Error')) return 3;
  if (c.lastTerminated && (c.lastTerminated.exitCode !== 0 || c.lastTerminated.reason !== 'Completed')) return 2;
  if (c.restarts > 0) return 1;
  return 0;
}

/** Extract per-container states, last terminations, and unhealthy conditions from a Pod manifest. */
export function parsePodDiagnostics(manifest: unknown): PodDiagnostics {
  const m = (manifest ?? {}) as {
    spec?: { containers?: { name?: string; image?: string }[]; initContainers?: { name?: string; image?: string }[] };
    status?: {
      containerStatuses?: RawContainerStatus[];
      initContainerStatuses?: RawContainerStatus[];
      conditions?: { type?: string; status?: string; reason?: string; message?: string }[];
    };
  };
  const containers: PodContainerDiag[] = [];
  const add = (
    specs: { name?: string; image?: string }[] | undefined,
    statuses: RawContainerStatus[] | undefined,
    init: boolean,
  ): void => {
    const seen = new Set<string>();
    const pushOne = (name: string, image: string, st: RawContainerStatus | undefined): void => {
      if (!name || seen.has(name)) return;
      seen.add(name);
      const waiting = st?.state?.waiting
        ? { reason: (st.state.waiting.reason ?? 'Waiting').trim(), message: (st.state.waiting.message ?? '').trim() }
        : null;
      const terminated = parseTerminated(st?.state?.terminated);
      const lastTerminated = parseTerminated(st?.lastState?.terminated);
      let stateKind: PodContainerDiag['stateKind'] = 'unknown';
      let stateLabel = 'unknown';
      if (st?.state?.running) {
        stateKind = 'running';
        stateLabel = 'Running';
      } else if (waiting) {
        stateKind = 'waiting';
        stateLabel = waiting.reason || 'Waiting';
      } else if (terminated) {
        stateKind = 'terminated';
        stateLabel = terminated.reason || `Terminated (${terminated.exitCode})`;
      }
      containers.push({
        name,
        image: image || st?.image || '',
        init,
        ready: st?.ready === true,
        restarts: typeof st?.restartCount === 'number' ? st.restartCount : 0,
        stateKind,
        stateLabel,
        startedAt: st?.state?.running?.startedAt ?? '',
        waiting,
        terminated,
        lastTerminated,
      });
    };
    for (const spec of specs ?? []) {
      const name = spec.name ?? '';
      const st = (statuses ?? []).find((x) => x.name === name);
      pushOne(name, spec.image ?? '', st);
    }
    for (const st of statuses ?? []) {
      pushOne(st.name ?? '', st.image ?? '', st);
    }
  };

  add(m.spec?.initContainers, m.status?.initContainerStatuses, true);
  add(m.spec?.containers, m.status?.containerStatuses, false);

  let primaryIssue: PodContainerDiag | null = null;
  let bestRank = 0;
  for (const c of containers) {
    const r = issueRank(c);
    if (r > bestRank || (r > 0 && r === bestRank && primaryIssue && c.restarts > primaryIssue.restarts)) {
      bestRank = r;
      primaryIssue = c;
    }
  }

  let primaryPreviousIssue: PodContainerDiag | null = null;
  let bestPrevRank = 0;
  let bestPrevTime = -Infinity;
  for (const c of containers) {
    if (c.restarts <= 0 && !c.lastTerminated) continue;
    const rank = c.lastTerminated && (c.lastTerminated.exitCode !== 0 || c.lastTerminated.reason !== 'Completed')
      ? 3
      : c.waiting?.reason === 'CrashLoopBackOff'
        ? 2
        : 1;
    const finishedMs = c.lastTerminated?.finishedAt ? parseTimestampMs(c.lastTerminated.finishedAt) : -Infinity;
    const t = Number.isFinite(finishedMs) ? finishedMs : -Infinity;
    if (
      rank > bestPrevRank ||
      (rank === bestPrevRank && t > bestPrevTime) ||
      (rank === bestPrevRank && t === bestPrevTime && primaryPreviousIssue && c.restarts > primaryPreviousIssue.restarts)
    ) {
      bestPrevRank = rank;
      bestPrevTime = t;
      primaryPreviousIssue = c;
    }
  }

  const unhealthyConditions: PodConditionDiag[] = [];
  for (const cond of m.status?.conditions ?? []) {
    if (cond.status && cond.status !== 'True') {
      unhealthyConditions.push({
        type: cond.type ?? 'Condition',
        status: cond.status,
        reason: (cond.reason ?? '').trim(),
        message: (cond.message ?? '').trim(),
      });
    }
  }

  return { containers, primaryIssue, primaryPreviousIssue, unhealthyConditions };
}

function parseTimestampMs(iso: string | null | undefined): number {
  if (!iso) return Number.NEGATIVE_INFINITY;
  const ms = Date.parse(iso.includes('T') ? iso : iso.replace(' ', 'T') + (iso.endsWith('Z') ? '' : 'Z'));
  return Number.isFinite(ms) ? ms : Number.NEGATIVE_INFINITY;
}

const EVENT_COLLATOR = getCollator();

const EVENT_FULL_TIME_FMT = getDateTimeFormat(undefined, {
  year: 'numeric',
  month: 'numeric',
  day: 'numeric',
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
});

/** Sort Kubernetes object events problems-first (Warning before Normal), newest-first within each group. */
export function sortResourceEvents(events: readonly K8sEvent[]): K8sEvent[] {
  const decorated = new Array<{ ev: K8sEvent; warn: number; ms: number }>(events.length);
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    decorated[i] = { ev, warn: ev.type !== 'Normal' ? 0 : 1, ms: parseTimestampMs(ev.last_seen) };
  }
  decorated.sort((a, b) => {
    if (a.warn !== b.warn) return a.warn - b.warn;
    if (a.ms !== b.ms) return b.ms - a.ms;
    return EVENT_COLLATOR.compare(b.ev.last_seen ?? '', a.ev.last_seen ?? '');
  });
  return decorated.map((d) => d.ev);
}

/** Compact relative age (`45s ago`, `3m ago`, `2h ago`, `5d ago`) + full local timestamp for tooltips. */
export function formatEventTime(iso: string | null | undefined, nowMs = Date.now()): { rel: string; full: string } {
  if (!iso) return { rel: '—', full: '' };
  const ms = parseTimestampMs(iso);
  if (!Number.isFinite(ms)) return { rel: iso, full: iso };
  const sec = Math.max(0, Math.floor((nowMs - ms) / 1000));
  let rel: string;
  if (sec < 60) rel = `${sec}s ago`;
  else if (sec < 3600) rel = `${Math.floor(sec / 60)}m ago`;
  else if (sec < 48 * 3600) rel = `${Math.floor(sec / 3600)}h ago`;
  else rel = `${Math.floor(sec / 86400)}d ago`;
  return { rel, full: EVENT_FULL_TIME_FMT.format(new Date(ms)) };
}

/** Split a Kubernetes label selector on top-level commas only so set-based
 *  expressions like `tier in (front,back)` remain intact as one chip. */
export function splitSelectorTerms(expr: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < expr.length; i++) {
    const ch = expr[i];
    if (ch === '(') depth++;
    else if (ch === ')') depth = Math.max(0, depth - 1);
    else if (ch === ',' && depth === 0) {
      const part = expr.slice(start, i).trim();
      if (part) out.push(part);
      start = i + 1;
    }
  }
  const tail = expr.slice(start).trim();
  if (tail) out.push(tail);
  return out;
}

/** Detect when a historical Monitor Previous-logs link points at a pod that was
 *  recreated (UID changed) or restarted again after the recorded incident. */
export function logsInstanceMismatchNote(opts: {
  expectedPodUid: string;
  actualPodUid: string;
  expectedFinishedAt: string;
  actualFinishedAt: string;
}): string {
  if (opts.expectedPodUid && opts.actualPodUid && opts.actualPodUid !== opts.expectedPodUid) {
    return 'This pod was recreated since the recorded event — logs below belong to the newer pod instance.';
  }
  if (opts.expectedFinishedAt && opts.actualFinishedAt) {
    const exp = parseTimestampMs(opts.expectedFinishedAt);
    const act = parseTimestampMs(opts.actualFinishedAt);
    if (Number.isFinite(exp) && Number.isFinite(act) && Math.floor(act / 1000) > Math.floor(exp / 1000)) {
      return 'A newer restart occurred after the recorded event — Kubernetes only retains the most recent previous container logs.';
    }
  }
  return '';
}

/** Map raw kubectl `--previous` errors into clear operator guidance. */
export function friendlyLogsError(raw: string, previous: boolean): string {
  if (!raw) return '';
  if (previous && /previous terminated container .* not found/i.test(raw)) {
    return 'No previous terminated container logs exist for this pod (either the container has not restarted yet, or Kubernetes already recycled the pod).';
  }
  return raw;
}
