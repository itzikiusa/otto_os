// Runtime debugger checks split from ideRunDebugSession.ts (Pass 5):
// - OT-17.11: Compare variable values between consecutive stops
// - OT-17.12: Highlight the thread that owns a blocked lock when reported
// - OT-17.13: Link a log line to the matching debugger stop
// - OT-17.15: Annotate DB Watch snapshots with transaction visibility
// - OT-17.26: Preserve Unity breakpoint intent across a domain reload and show failed bindings

import type { AdapterBreakpointResponse } from '../ideRunDebugSession.ts';

// ---------------------------------------------------------------------------
// OT-17.11: Compare variable values between consecutive stops
// ---------------------------------------------------------------------------

export interface VariableSnapshotEntry {
  name: string;
  value: string;
  varType?: string | null;
}

export interface ChangedVariableDiff {
  path: string;
  name: string;
  previousValue: string;
  currentValue: string;
  previousType: string | null;
  currentType: string | null;
}

export interface StopVariableComparison {
  previousStopSeq: number;
  currentStopSeq: number;
  changed: ChangedVariableDiff[];
  added: string[];
  removed: string[];
  unchangedCount: number;
}

export function compareStopVariables(
  previousStopSeq: number,
  previousVars: Readonly<Record<string, VariableSnapshotEntry>>,
  currentStopSeq: number,
  currentVars: Readonly<Record<string, VariableSnapshotEntry>>,
): StopVariableComparison {
  const changed: ChangedVariableDiff[] = [];
  const added: string[] = [];
  const removed: string[] = [];
  let unchangedCount = 0;

  for (const path of Object.keys(currentVars).sort()) {
    const curr = currentVars[path];
    const prev = previousVars[path];
    if (!prev) {
      added.push(path);
    } else if (prev.value !== curr.value || (prev.varType ?? null) !== (curr.varType ?? null)) {
      changed.push({
        path,
        name: curr.name,
        previousValue: prev.value,
        currentValue: curr.value,
        previousType: prev.varType ?? null,
        currentType: curr.varType ?? null,
      });
    } else {
      unchangedCount++;
    }
  }
  for (const path of Object.keys(previousVars).sort()) {
    if (!Object.prototype.hasOwnProperty.call(currentVars, path)) removed.push(path);
  }

  return { previousStopSeq, currentStopSeq, changed, added, removed, unchangedCount };
}

// ---------------------------------------------------------------------------
// OT-17.12: Highlight the thread that owns a blocked lock when reported
// ---------------------------------------------------------------------------

export interface ThreadLockReport {
  threadId: number;
  threadName: string;
  waitingOnLockId?: string | null;
  reportedOwnerThreadId?: number | null;
  heldLockIds?: readonly string[];
  lockLabel?: string | null;
}

export interface BlockedLockHighlight {
  lockId: string;
  lockLabel: string;
  ownerThreadId: number;
  ownerThreadName: string;
  blockedThreadIds: number[];
  blockedThreadNames: string[];
  partOfDeadlockCycle: boolean;
  summary: string;
}

export function highlightBlockedLockOwners(
  reports: readonly ThreadLockReport[],
): BlockedLockHighlight[] {
  const nameById = new Map<number, string>();
  const ownerByLock = new Map<string, number>();
  const waitingEdge = new Map<number, number>();

  for (const r of reports) {
    nameById.set(r.threadId, r.threadName);
    for (const held of r.heldLockIds ?? []) ownerByLock.set(held, r.threadId);
  }

  const grouped = new Map<string, { label: string; ownerId: number; blocked: Array<{ id: number; name: string }> }>();
  for (const r of reports) {
    if (!r.waitingOnLockId) continue;
    const ownerId = r.reportedOwnerThreadId ?? ownerByLock.get(r.waitingOnLockId);
    if (ownerId == null) continue;
    waitingEdge.set(r.threadId, ownerId);
    let g = grouped.get(r.waitingOnLockId);
    if (!g) {
      g = { label: r.lockLabel ?? r.waitingOnLockId, ownerId, blocked: [] };
      grouped.set(r.waitingOnLockId, g);
    }
    g.blocked.push({ id: r.threadId, name: r.threadName });
  }

  const inCycle = (start: number): boolean => {
    let cur: number | undefined = start;
    const seen = new Set<number>();
    while (cur != null) {
      const next = waitingEdge.get(cur);
      if (next == null) return false;
      if (next === start) return true;
      if (seen.has(next)) return false;
      seen.add(next);
      cur = next;
    }
    return false;
  };

  return [...grouped.entries()].map(([lockId, g]) => {
    const ownerName = nameById.get(g.ownerId) ?? `Thread #${g.ownerId}`;
    const blockedIds = g.blocked.map((b) => b.id);
    const blockedNames = g.blocked.map((b) => b.name);
    const deadlock = inCycle(g.ownerId) || blockedIds.some((id) => inCycle(id));
    const summary = deadlock
      ? `Deadlock detected: lock “${g.label}” owned by #${g.ownerId} (${ownerName}) blocks ${blockedIds.length} thread.`
      : `Lock “${g.label}” is owned by #${g.ownerId} (${ownerName}), blocking ${blockedIds.length} thread.`;
    return {
      lockId,
      lockLabel: g.label,
      ownerThreadId: g.ownerId,
      ownerThreadName: ownerName,
      blockedThreadIds: blockedIds,
      blockedThreadNames: blockedNames,
      partOfDeadlockCycle: deadlock,
      summary,
    };
  });
}

/** Extract ThreadLockReport entries from DAP thread metadata/names or adapter diagnostic output. */
export function extractThreadLockReports(
  threads: readonly {
    id: number;
    name: string;
    waiting_on_lock_id?: string | null;
    reported_owner_thread_id?: number | null;
    held_lock_ids?: readonly string[];
    lock_label?: string | null;
  }[],
  outputLines: readonly { text: string }[] = [],
): ThreadLockReport[] {
  const reports = new Map<number, ThreadLockReport>();
  const ensure = (id: number, name: string): ThreadLockReport => {
    let r = reports.get(id);
    if (!r) {
      r = { threadId: id, threadName: name, heldLockIds: [] };
      reports.set(id, r);
    }
    return r;
  };

  for (const th of threads) {
    const r = ensure(th.id, th.name);
    if (th.waiting_on_lock_id) r.waitingOnLockId = th.waiting_on_lock_id;
    if (th.reported_owner_thread_id != null) r.reportedOwnerThreadId = th.reported_owner_thread_id;
    if (th.held_lock_ids?.length) r.heldLockIds = [...th.held_lock_ids];
    if (th.lock_label) r.lockLabel = th.lock_label;

    // Parse common adapter thread-name lock annotations (JVM/Go/LLDB):
    // e.g. "worker-1 [waiting lock=mu-orders owner=#10]" or "waiting on <0x1a> (held by thread #10)"
    const waitMatch = /waiting(?:\s+(?:on|to\s+lock))?\s+(?:lock=)?<?([^\s>[\](),]+)>?/i.exec(th.name);
    const ownerMatch = /(?:owner|held\s+by(?:\s+thread|\s+goroutine)?)\s*[=:]?\s*#?(\d+)/i.exec(th.name);
    const holdsMatch = /holds?\s+(?:lock=)?<?([^\s>[\](),]+)>?/i.exec(th.name);
    if (waitMatch && !r.waitingOnLockId) r.waitingOnLockId = waitMatch[1];
    if (ownerMatch && r.reportedOwnerThreadId == null) r.reportedOwnerThreadId = Number(ownerMatch[1]);
    if (holdsMatch) {
      const held = new Set(r.heldLockIds ?? []);
      held.add(holdsMatch[1]);
      r.heldLockIds = [...held];
    }
  }

  for (const line of outputLines) {
    const m = /thread\s*#?(\d+).*?waiting\s+on\s+(?:lock\s+)?([^\s,)]+).*?(?:owner|held\s+by)\s*(?:thread\s*)?#?(\d+)/i.exec(
      line.text,
    );
    if (m) {
      const waiterId = Number(m[1]);
      const lockId = m[2];
      const ownerId = Number(m[3]);
      const waiter = ensure(waiterId, `Thread #${waiterId}`);
      waiter.waitingOnLockId = waiter.waitingOnLockId ?? lockId;
      waiter.reportedOwnerThreadId = waiter.reportedOwnerThreadId ?? ownerId;
      const owner = ensure(ownerId, `Thread #${ownerId}`);
      const held = new Set(owner.heldLockIds ?? []);
      held.add(lockId);
      owner.heldLockIds = [...held];
    }
  }

  return [...reports.values()].filter(
    (r) => Boolean(r.waitingOnLockId) || (r.heldLockIds?.length ?? 0) > 0,
  );
}

// ---------------------------------------------------------------------------
// OT-17.13: Link a log line to the matching debugger stop
// ---------------------------------------------------------------------------

export interface DebuggerStopMarker {
  stopSeq: number;
  outputSeqAtStop: number;
  configId: string;
  file?: string | null;
  line?: number | null;
  reason?: string | null;
}

export interface LogStopLink {
  outputSeq: number;
  stopSeq: number;
  configId: string;
  matchBasis: 'file_line_and_sequence' | 'preceding_stop_window' | 'latest_stop_before_output';
  file: string | null;
  line: number | null;
}

function parseFileLineTokens(text: string): Array<{ file: string; line: number }> {
  const out: Array<{ file: string; line: number }> = [];
  const re = /(?:^|[\s([{"'`,;])([^\s:()[\]{}"'`,;]+):(\d+)(?=$|[^0-9A-Za-z_])/g;
  for (const m of text.matchAll(re)) {
    const file = m[1].replace(/\\/g, '/');
    const line = Number(m[2]);
    if (file && Number.isInteger(line) && line > 0) {
      out.push({ file, line });
    }
  }
  return out;
}

export function linkLogLineToStop(
  entry: { seq: number; text: string; configId?: string | null },
  stops: readonly DebuggerStopMarker[],
): LogStopLink | null {
  if (stops.length === 0) return null;

  const parsedLocs = parseFileLineTokens(entry.text);
  if (parsedLocs.length > 0) {
    const matches = stops.filter((stop) => {
      if (!stop.file || stop.line == null) return false;
      const normF = stop.file.replace(/\\/g, '/');
      const base = normF.split('/').pop() ?? normF;
      return parsedLocs.some(
        (tok) =>
          tok.line === stop.line &&
          (tok.file === normF || tok.file === base || normF.endsWith(`/${tok.file}`)),
      );
    });
    if (matches.length > 0) {
      matches.sort((a, b) => {
        const aCfg = entry.configId && a.configId === entry.configId ? 0 : 1;
        const bCfg = entry.configId && b.configId === entry.configId ? 0 : 1;
        if (aCfg !== bCfg) return aCfg - bCfg;
        const aDelta = Math.abs(a.outputSeqAtStop - entry.seq);
        const bDelta = Math.abs(b.outputSeqAtStop - entry.seq);
        if (aDelta !== bDelta) return aDelta - bDelta;
        const aAfter = a.outputSeqAtStop >= entry.seq ? 0 : 1;
        const bAfter = b.outputSeqAtStop >= entry.seq ? 0 : 1;
        if (aAfter !== bAfter) return aAfter - bAfter;
        return a.stopSeq - b.stopSeq;
      });
      const best = matches[0];
      return {
        outputSeq: entry.seq,
        stopSeq: best.stopSeq,
        configId: best.configId,
        matchBasis: 'file_line_and_sequence',
        file: best.file ?? null,
        line: best.line ?? null,
      };
    }
  }

  const scoped = entry.configId
    ? stops.filter((s) => s.configId === entry.configId)
    : stops;
  const pool = scoped.length > 0 ? scoped : stops;
  const sorted = [...pool].sort((a, b) => a.outputSeqAtStop - b.outputSeqAtStop);
  const nextStop = sorted.find((s) => s.outputSeqAtStop >= entry.seq);
  if (nextStop) {
    return {
      outputSeq: entry.seq,
      stopSeq: nextStop.stopSeq,
      configId: nextStop.configId,
      matchBasis: 'preceding_stop_window',
      file: nextStop.file ?? null,
      line: nextStop.line ?? null,
    };
  }

  const last = sorted[sorted.length - 1];
  return {
    outputSeq: entry.seq,
    stopSeq: last.stopSeq,
    configId: last.configId,
    matchBasis: 'latest_stop_before_output',
    file: last.file ?? null,
    line: last.line ?? null,
  };
}

// ---------------------------------------------------------------------------
// OT-17.15: Annotate DB Watch snapshots with transaction visibility
// ---------------------------------------------------------------------------

export type DbIsolationLevel =
  | 'read_uncommitted'
  | 'read_committed'
  | 'repeatable_read'
  | 'serializable'
  | 'unknown';

export interface DbWatchTxContext {
  connectionId: string;
  sameSessionAsDebuggee: boolean;
  debuggeeHasOpenTx: boolean;
  /** True when we could not determine whether the debuggee has an open transaction. */
  txStateUnknown?: boolean;
  txId?: string | null;
  isolationLevel: DbIsolationLevel;
}

export interface DbWatchVisibilityAnnotation {
  badgeLabel: string;
  seesUncommittedWrites: boolean;
  warning: string | null;
  detail: string;
}

export function annotateDbWatchVisibility(ctx: DbWatchTxContext): DbWatchVisibilityAnnotation {
  if (ctx.txStateUnknown) {
    return {
      badgeLabel: `Observer conn · tx unknown (${ctx.isolationLevel})`,
      seesUncommittedWrites: ctx.isolationLevel === 'read_uncommitted',
      warning:
        'Transaction state in the paused debuggee could not be observed; uncommitted writes on the debuggee connection may be hidden from DB Watch.',
      detail: `Connection “${ctx.connectionId}” reads independently (isolation=${ctx.isolationLevel}).`,
    };
  }
  if (!ctx.debuggeeHasOpenTx) {
    return {
      badgeLabel: `Committed (${ctx.isolationLevel})`,
      seesUncommittedWrites: false,
      warning: null,
      detail: 'No open debuggee transaction detected; snapshot shows committed state.',
    };
  }

  const txLabel = ctx.txId ? `tx ${ctx.txId}` : 'active tx';
  if (ctx.sameSessionAsDebuggee) {
    return {
      badgeLabel: `In ${txLabel} (uncommitted visible)`,
      seesUncommittedWrites: true,
      warning: null,
      detail: `Snapshot ran inside debuggee ${txLabel} (${ctx.isolationLevel}); uncommitted writes are visible.`,
    };
  }

  const dirty = ctx.isolationLevel === 'read_uncommitted';
  return {
    badgeLabel: dirty ? 'Observer conn · read uncommitted' : 'Observer conn · committed only',
    seesUncommittedWrites: dirty,
    warning: dirty
      ? 'Observer connection uses READ UNCOMMITTED; rows may still roll back.'
      : `Debuggee is paused inside ${txLabel}, but DB Watch ran on an observer connection (${ctx.isolationLevel}); uncommitted writes are hidden.`,
    detail: `Connection “${ctx.connectionId}” isolation=${ctx.isolationLevel}, debuggee=${txLabel}.`,
  };
}

/** Derive DB Watch transaction visibility context from live watch target + paused debugger state. */
export function deriveDbWatchTxContext(
  watch: {
    target?: { label?: string; engine?: string; connection_id?: string | null; ephemeral_id?: string | null };
  } | null | undefined,
  activeDebug: {
    state?: string;
    scopes?: readonly { variables?: readonly { name: string; value: string; var_type?: string | null }[] }[];
    stack_frames?: readonly { name: string }[];
    output?: readonly { text: string }[];
  } | null | undefined,
  expandedVariables: Readonly<Record<number, readonly { name: string; value: string; var_type?: string | null }[]>> = {},
): DbWatchTxContext | null {
  if (!watch?.target) return null;
  const connId = watch.target.label || watch.target.connection_id || watch.target.ephemeral_id || 'db-watch';
  const engine = (watch.target.engine ?? '').toLowerCase();
  const defaultIso: DbIsolationLevel =
    engine === 'mysql' || engine === 'mariadb'
      ? 'repeatable_read'
      : engine === 'postgres' || engine === 'postgresql'
        ? 'read_committed'
        : 'unknown';

  if (!activeDebug || activeDebug.state !== 'paused') {
    // When no debugger is paused (running or detached), we cannot inspect debuggee
    // locals/frames for open transactions; explicitly mark txStateUnknown so snapshots
    // never falsely report "Committed" while an uncommitted transaction may be open (OT-17.15).
    return {
      connectionId: connId,
      sameSessionAsDebuggee: false,
      debuggeeHasOpenTx: false,
      txStateUnknown: true,
      isolationLevel: defaultIso,
    };
  }

  // Inspect paused frame names, variables, and output for active transaction indicators.
  const allVars: Array<{ name: string; value: string; var_type?: string | null }> = [];
  for (const sc of activeDebug.scopes ?? []) {
    for (const v of sc.variables ?? []) allVars.push(v);
  }
  for (const list of Object.values(expandedVariables)) {
    for (const v of list) allVars.push(v);
  }

  let detectedTxId: string | null = null;
  let openTx = false;
  for (const v of allVars) {
    const t = `${v.name} ${v.var_type ?? ''}`.toLowerCase();
    const val = (v.value ?? '').trim();
    if (/(?:^|\b)(?:tx|txn|transaction|sql\.tx|pgx\.tx|dbtx)(?:\b|$)/.test(t) && val && val !== 'nil' && val !== 'null' && val !== 'None' && val !== 'undefined') {
      openTx = true;
      const idMatch = /(?:tx[-_]?id|id)\s*[:=]\s*([A-Za-z0-9_-]+)/i.exec(val);
      detectedTxId = idMatch?.[1] ?? v.name;
      break;
    }
  }
  if (!openTx) {
    const recentOut = (activeDebug.output ?? []).slice(-40);
    for (let i = recentOut.length - 1; i >= 0; i--) {
      const txt = recentOut[i].text;
      if (/\b(?:COMMIT|ROLLBACK)\b/i.test(txt)) break;
      const beginMatch = /\bBEGIN(?:\s+TRANSACTION)?\b(?:\s+tx[=:]?([A-Za-z0-9_-]+))?/i.exec(txt);
      if (beginMatch) {
        openTx = true;
        detectedTxId = beginMatch[1] ?? null;
        break;
      }
    }
  }
  if (!openTx) {
    const inTxFrame = (activeDebug.stack_frames ?? []).some((f) => /\b(InTx|WithTx|Transaction|BeginTx)\b/i.test(f.name));
    if (inTxFrame) openTx = true;
  }

  // DB Watch runs on its own observer connection; when no tx marker is visible in a paused
  // session we explicitly surface txStateUnknown so the developer knows uncommitted writes
  // may be invisible.
  return {
    connectionId: connId,
    sameSessionAsDebuggee: false,
    debuggeeHasOpenTx: openTx,
    txStateUnknown: !openTx,
    txId: detectedTxId,
    isolationLevel: defaultIso,
  };
}

/**
 * Pin transaction visibility to each captured DB Watch snapshot key so resuming the
 * debuggee without taking another snapshot retains the open-tx warning captured with
 * that snapshot instead of rewriting it to Committed (OT-17.15).
 */
export class DbWatchSnapshotVisibilityTracker {
  #bySnapshotKey = new Map<string, DbWatchVisibilityAnnotation>();

  observe(
    snapshotKey: string | null | undefined,
    liveCtx: DbWatchTxContext | null,
  ): DbWatchVisibilityAnnotation | null {
    if (!liveCtx) return null;
    if (!snapshotKey) return annotateDbWatchVisibility(liveCtx);
    const existing = this.#bySnapshotKey.get(snapshotKey);
    if (existing) return existing;
    const computed = annotateDbWatchVisibility(liveCtx);
    this.#bySnapshotKey.set(snapshotKey, computed);
    if (this.#bySnapshotKey.size > 64) {
      const oldest = this.#bySnapshotKey.keys().next().value;
      if (oldest !== undefined) this.#bySnapshotKey.delete(oldest);
    }
    return computed;
  }

  clear(): void {
    this.#bySnapshotKey.clear();
  }
}

// ---------------------------------------------------------------------------
// OT-17.26: Preserve Unity breakpoint intent across a domain reload
// ---------------------------------------------------------------------------

export interface UnityBreakpointIntent {
  path: string;
  line: number;
  enabled: boolean;
  condition?: string | null;
  hitCondition?: string | null;
  logMessage?: string | null;
}

export interface UnityFailedBinding {
  path: string;
  requestedLine: number;
  condition: string | null;
  reason: string;
}

export interface UnityDomainReloadReport {
  reloadSeq: number;
  configId: string;
  intendedBreakpoints: UnityBreakpointIntent[];
  reboundCount: number;
  failedBindings: UnityFailedBinding[];
  intentPreserved: boolean;
  summary: string;
}

export class UnityDomainReloadTracker {
  #reloadSeq = 0;
  #intended: UnityBreakpointIntent[] = [];

  beginDomainReload(currentBreakpoints: readonly UnityBreakpointIntent[]): number {
    this.#reloadSeq += 1;
    this.#intended = currentBreakpoints.map((bp) => ({ ...bp }));
    return this.#reloadSeq;
  }

  get intendedBreakpoints(): readonly UnityBreakpointIntent[] {
    return this.#intended;
  }

  completeDomainReload(
    configId: string,
    postReloadResponses: readonly AdapterBreakpointResponse[],
  ): UnityDomainReloadReport {
    let reboundCount = 0;
    const failedBindings: UnityFailedBinding[] = [];

    for (const intent of this.#intended) {
      if (!intent.enabled) continue;
      const match = postReloadResponses.find(
        (r) => r.path === intent.path && r.requestedLine === intent.line,
      );
      if (match && match.verified) {
        reboundCount++;
      } else {
        failedBindings.push({
          path: intent.path,
          requestedLine: intent.line,
          condition: intent.condition ?? null,
          reason:
            match?.adapterMessage?.trim() ||
            (match
              ? 'Unity Mono debugger couldn’t rebind after domain reload.'
              : 'Assembly wasn’t reloaded or adapter dropped breakpoint.'),
        });
      }
    }

    const summary =
      failedBindings.length === 0
        ? `Domain reload #${this.#reloadSeq}: preserved ${this.#intended.length} intended breakpoint; ${reboundCount} rebound.`
        : `Domain reload #${this.#reloadSeq}: preserved ${this.#intended.length} intended breakpoint; ${reboundCount} rebound, ${failedBindings.length} couldn’t rebind.`;

    return {
      reloadSeq: this.#reloadSeq,
      configId,
      intendedBreakpoints: this.#intended.map((bp) => ({ ...bp })),
      reboundCount,
      failedBindings,
      intentPreserved: true,
      summary,
    };
  }
}
