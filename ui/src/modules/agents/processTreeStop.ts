// Verified session process-tree ownership classification and selective stop
// planner (OT-05.03), mirroring `crates/otto-sessions/src/process_tree.rs`.
//
// Pure TypeScript so the modal and unit tests share exact ownership semantics:
//   - `owned_attached`: session root, same PGID/SID, or attached descendant
//     (selected by default to stop).
//   - `owned_detached`: detached process (`setsid` / new PGID / reparented to
//     PID 1) with verified `OTTO_SESSION_ID` marker or verified detached
//     ancestry (e.g. detached build worker — selectable per-process).
//   - `unrelated`: process in the same host or workspace with NO verified link
//     to this session (e.g. unrelated dev server — locked non-selectable and
//     NEVER stopped).
import type { Session } from '../../lib/api/types';

import type {
  ProcessOwnership,
  OwnershipEvidence,
  ProcessSnapshot,
  SessionTreeTarget,
  ClassifiedProcess,
  SessionStopPlan,
  StopSignalResult,
  ProcessStopOutcome,
  SelectiveStopReport,
} from '../../lib/api/types/processes';
export type {
  ProcessOwnership,
  OwnershipEvidence,
  ProcessSnapshot,
  SessionTreeTarget,
  ClassifiedProcess,
  SessionStopPlan,
  StopSignalResult,
  StopAction,
  ProcessStopOutcome,
  SelectiveStopReport,
  InspectProcessesResponse,
} from '../../lib/api/types/processes';

const START_TIME_SKEW_MS = 5_000;

const OWNERSHIP_RANK: Record<ProcessOwnership, number> = {
  owned_attached: 0,
  owned_detached: 1,
  unrelated: 2,
};

function uniqueSortedPorts(ports: Iterable<number>): number[] {
  return [...new Set(ports)].filter((p) => Number.isFinite(p) && p > 0).sort((a, b) => a - b);
}

function formatPorts(ports: number[]): string {
  const unique = uniqueSortedPorts(ports);
  if (unique.length === 0) return '';
  return `listening on ${unique.map((p) => `:${p}`).join(', ')}`;
}

function effectSummaryFor(
  snapshot: ProcessSnapshot,
  ownership: ProcessOwnership,
  evidence: OwnershipEvidence,
): string {
  const ports = formatPorts(snapshot.listening_ports);
  if (ownership === 'owned_attached') {
    const base = evidence === 'session_root'
      ? 'Session root — stops with this session'
      : 'Attached child — stops with this session';
    return ports ? `${base} (${ports})` : base;
  }
  if (ownership === 'owned_detached') {
    const base = 'Detached process spawned by this session — select to stop';
    return ports ? `${base} (${ports})` : base;
  }
  const base = 'Unrelated — will NOT be stopped';
  return ports ? `${base} (${ports})` : base;
}

function belongsToOtherSession(snapshot: ProcessSnapshot, target: SessionTreeTarget): boolean {
  const marker = snapshot.env_session_marker?.trim();
  return Boolean(marker && marker !== target.session_id);
}

function hasMatchingSessionMarker(snapshot: ProcessSnapshot, target: SessionTreeTarget): boolean {
  return Boolean(target.session_id && snapshot.env_session_marker === target.session_id);
}

function predatesSession(snapshot: ProcessSnapshot, target: SessionTreeTarget): boolean {
  if (target.session_start_time == null || snapshot.pid === target.root_pid || snapshot.start_time <= 0) {
    return false;
  }
  return snapshot.start_time + START_TIME_SKEW_MS < target.session_start_time;
}

function isDetachedFromSession(snapshot: ProcessSnapshot, target: SessionTreeTarget): boolean {
  if (snapshot.pid === target.root_pid) return false;
  const samePgid = target.root_pgid > 0 && snapshot.pgid === target.root_pgid;
  const sameSid = (target.root_sid ?? 0) > 0 && snapshot.sid === target.root_sid;
  if (samePgid || sameSid) return false;
  const newSid = (target.root_sid ?? 0) > 0 && snapshot.sid > 0 && snapshot.sid !== target.root_sid;
  const newPgid = target.root_pgid > 0 && snapshot.pgid > 0 && snapshot.pgid !== target.root_pgid;
  return newSid || (newPgid && snapshot.pgid === snapshot.pid) || snapshot.ppid <= 1;
}

/** Human-readable verification reason shown beside each classified process. */
export function evidenceLabel(evidence: OwnershipEvidence): string {
  switch (evidence) {
    case 'session_root':
      return 'Session root PID';
    case 'direct_descendant':
      return 'Direct child of session';
    case 'same_process_group':
      return 'Same process group (PGID)';
    case 'same_session_id':
      return 'Same PTY session (SID)';
    case 'env_session_marker':
      return 'Verified OTTO_SESSION_ID marker';
    case 'descendant_of_marked_detached':
      return 'Child of verified detached process';
    case 'no_verified_link':
      return 'No verified session link';
  }
}

/** Classify every candidate process snapshot against `target`. */
export function classifyProcessTree(
  target: SessionTreeTarget,
  snapshots: readonly ProcessSnapshot[],
): ClassifiedProcess[] {
  const byPid = new Map<number, ProcessSnapshot>();
  const childrenOf = new Map<number, number[]>();
  for (const p of snapshots) {
    byPid.set(p.pid, p);
    if (p.ppid > 0 && p.ppid !== p.pid) {
      const list = childrenOf.get(p.ppid);
      if (list) list.push(p.pid);
      else childrenOf.set(p.ppid, [p.pid]);
    }
  }

  const rootSnap = byPid.get(target.root_pid);
  const effectiveSid = target.root_sid ?? (rootSnap && rootSnap.sid > 0 ? rootSnap.sid : null);
  const effectiveTarget: SessionTreeTarget = {
    ...target,
    root_sid: effectiveSid,
  };

  const attached = new Map<number, OwnershipEvidence>();
  const detached = new Map<number, OwnershipEvidence>();

  // Pass 1: Root, same PGID, and same SID.
  for (const p of snapshots) {
    if (belongsToOtherSession(p, effectiveTarget)) continue;
    if (p.pid === effectiveTarget.root_pid) {
      attached.set(p.pid, 'session_root');
      continue;
    }
    if (predatesSession(p, effectiveTarget) && !hasMatchingSessionMarker(p, effectiveTarget)) {
      continue;
    }
    if (effectiveTarget.root_pgid > 0 && p.pgid === effectiveTarget.root_pgid) {
      attached.set(p.pid, 'same_process_group');
    } else if ((effectiveTarget.root_sid ?? 0) > 0 && p.sid === effectiveTarget.root_sid) {
      attached.set(p.pid, 'same_session_id');
    }
  }

  // Pass 2: Verified descendants of the session root.
  const stack: number[] = [];
  if (byPid.has(effectiveTarget.root_pid) || childrenOf.has(effectiveTarget.root_pid)) {
    stack.push(effectiveTarget.root_pid);
  }
  const visited = new Set<number>();
  while (stack.length > 0) {
    const parent = stack.pop()!;
    if (visited.has(parent)) continue;
    visited.add(parent);
    const parentDetached = detached.has(parent);
    const kids = childrenOf.get(parent) ?? [];
    for (const childPid of kids) {
      const child = byPid.get(childPid);
      if (!child || belongsToOtherSession(child, effectiveTarget)) continue;
      if (predatesSession(child, effectiveTarget) && !hasMatchingSessionMarker(child, effectiveTarget)) {
        continue;
      }
      if (parentDetached || isDetachedFromSession(child, effectiveTarget)) {
        if (!attached.has(childPid) && !detached.has(childPid)) {
          const ev: OwnershipEvidence = hasMatchingSessionMarker(child, effectiveTarget)
            ? 'env_session_marker'
            : parentDetached
              ? 'descendant_of_marked_detached'
              : 'direct_descendant';
          detached.set(childPid, ev);
        }
      } else if (!attached.has(childPid)) {
        attached.set(childPid, 'direct_descendant');
      }
      stack.push(childPid);
    }
  }

  // Pass 3: Detached processes carrying verified OTTO_SESSION_ID + their children.
  const detachedSeeds: number[] = [];
  for (const p of snapshots) {
    if (attached.has(p.pid) || belongsToOtherSession(p, effectiveTarget)) continue;
    if (hasMatchingSessionMarker(p, effectiveTarget)) {
      detached.set(p.pid, 'env_session_marker');
      detachedSeeds.push(p.pid);
    }
  }
  const visitedDetached = new Set<number>();
  while (detachedSeeds.length > 0) {
    const parent = detachedSeeds.pop()!;
    if (visitedDetached.has(parent)) continue;
    visitedDetached.add(parent);
    for (const childPid of childrenOf.get(parent) ?? []) {
      const child = byPid.get(childPid);
      if (!child || attached.has(childPid) || belongsToOtherSession(child, effectiveTarget)) continue;
      if (!detached.has(childPid)) detached.set(childPid, 'descendant_of_marked_detached');
      detachedSeeds.push(childPid);
    }
  }

  const classified: ClassifiedProcess[] = snapshots.map((snapshot) => {
    let ownership: ProcessOwnership = 'unrelated';
    let evidence: OwnershipEvidence = 'no_verified_link';
    if (attached.has(snapshot.pid)) {
      ownership = 'owned_attached';
      evidence = attached.get(snapshot.pid)!;
    } else if (detached.has(snapshot.pid)) {
      ownership = 'owned_detached';
      evidence = detached.get(snapshot.pid)!;
    }
    const selectable = ownership !== 'unrelated';
    const default_selected = ownership === 'owned_attached';
    return {
      snapshot,
      ownership,
      evidence,
      selectable,
      default_selected,
      effect_summary: effectSummaryFor(snapshot, ownership, evidence),
    };
  });

  classified.sort((a, b) => {
    const rankDiff = OWNERSHIP_RANK[a.ownership] - OWNERSHIP_RANK[b.ownership];
    if (rankDiff !== 0) return rankDiff;
    const aRoot = a.snapshot.pid === effectiveTarget.root_pid ? 0 : 1;
    const bRoot = b.snapshot.pid === effectiveTarget.root_pid ? 0 : 1;
    if (aRoot !== bRoot) return aRoot - bRoot;
    return a.snapshot.pid - b.snapshot.pid;
  });

  return classified;
}

/** Toggle `pid` in the user's selected PID list. Unrelated / non-selectable
 *  processes are strictly locked and can never be selected. */
export function toggleProcessSelection(
  classified: readonly ClassifiedProcess[],
  currentSelected: readonly number[],
  pid: number,
): number[] {
  const entry = classified.find((c) => c.snapshot.pid === pid);
  if (!entry || !entry.selectable) {
    return currentSelected.filter((id) => id !== pid);
  }
  const set = new Set(currentSelected);
  if (set.has(pid)) set.delete(pid);
  else set.add(pid);
  return [...set].sort((a, b) => a - b);
}

/** Plan a selective session stop, guaranteeing unrelated PIDs are never selected. */
export function planSessionStop(
  target: SessionTreeTarget,
  snapshots: readonly ProcessSnapshot[],
  selectedPids?: readonly number[],
): SessionStopPlan {
  const processes = classifyProcessTree(target, snapshots);
  const requested = selectedPids ? new Set(selectedPids) : null;

  const selected: number[] = [];
  const skippedDetached: number[] = [];
  const protectedUnrelated: number[] = [];
  const affectedPorts: number[] = [];
  const preservedPorts: number[] = [];

  for (const proc of processes) {
    const pid = proc.snapshot.pid;
    if (proc.ownership === 'unrelated') {
      protectedUnrelated.push(pid);
      preservedPorts.push(...proc.snapshot.listening_ports);
      continue;
    }
    const isSelected = requested ? requested.has(pid) : proc.default_selected;
    if (isSelected) {
      selected.push(pid);
      affectedPorts.push(...proc.snapshot.listening_ports);
    } else {
      if (proc.ownership === 'owned_detached') skippedDetached.push(pid);
      preservedPorts.push(...proc.snapshot.listening_ports);
    }
  }

  return {
    session_id: target.session_id,
    root_pid: target.root_pid,
    processes,
    selected_pids: selected,
    skipped_owned_detached_pids: skippedDetached,
    protected_unrelated_pids: protectedUnrelated,
    affected_ports: uniqueSortedPorts(affectedPorts),
    preserved_ports: uniqueSortedPorts(preservedPorts),
  };
}

/** Execute a selective stop plan, signaling ONLY selected verified-owned PIDs
 *  (children/detached first, session root last) and never touching unrelated
 *  or unselected processes. */
export function executeSelectiveStop(
  plan: SessionStopPlan,
  signalPid: (pid: number) => StopSignalResult | { error: string },
): SelectiveStopReport {
  const selectedSet = new Set(plan.selected_pids);
  const ordered = [...plan.processes].sort((a, b) => {
    const aRoot = a.snapshot.pid === plan.root_pid ? 1 : 0;
    const bRoot = b.snapshot.pid === plan.root_pid ? 1 : 0;
    if (aRoot !== bRoot) return aRoot - bRoot;
    return b.snapshot.pid - a.snapshot.pid;
  });

  const stopped_pids: number[] = [];
  const skipped_pids: number[] = [];
  const protected_pids: number[] = [];
  const failed_pids: number[] = [];
  const outcomes: ProcessStopOutcome[] = [];

  for (const proc of ordered) {
    const pid = proc.snapshot.pid;
    if (proc.ownership === 'unrelated') {
      protected_pids.push(pid);
      outcomes.push({
        pid,
        command: proc.snapshot.command,
        ownership: proc.ownership,
        action: 'protected_unrelated',
        detail: 'Protected unrelated process — not signaled',
      });
      continue;
    }
    if (!selectedSet.has(pid)) {
      skipped_pids.push(pid);
      outcomes.push({
        pid,
        command: proc.snapshot.command,
        ownership: proc.ownership,
        action: 'skipped_unselected',
        detail: 'Left running (not selected)',
      });
      continue;
    }

    const res = signalPid(pid);
    if (res === 'signaled') {
      stopped_pids.push(pid);
      outcomes.push({
        pid,
        command: proc.snapshot.command,
        ownership: proc.ownership,
        action: 'stopped',
        detail: 'Stopped via SIGTERM',
      });
    } else if (res === 'already_exited') {
      stopped_pids.push(pid);
      outcomes.push({
        pid,
        command: proc.snapshot.command,
        ownership: proc.ownership,
        action: 'already_exited',
        detail: 'Process had already exited',
      });
    } else {
      failed_pids.push(pid);
      outcomes.push({
        pid,
        command: proc.snapshot.command,
        ownership: proc.ownership,
        action: 'failed',
        detail: res.error,
      });
    }
  }

  return {
    session_id: plan.session_id,
    stopped_pids,
    skipped_pids,
    protected_pids,
    failed_pids,
    outcomes,
  };
}

/** Build a candidate snapshot context from verified `Session` metadata ONLY
 *  when a real OS `pid` (> 0) or verified `meta.process_tree` is present.
 *  Never synthesizes a fake PID (e.g. 1000) when live OS inspection data is absent (OT-05.03). */
export function buildSessionTreeContext(session: Session): {
  target: SessionTreeTarget;
  snapshots: ProcessSnapshot[];
} {
  const meta = (session.meta ?? {}) as Record<string, unknown>;
  const rawPid = typeof meta.pid === 'number' && Number.isInteger(meta.pid) && meta.pid > 0 ? meta.pid : 0;
  const rawPgid = typeof meta.pgid === 'number' && meta.pgid > 0 ? meta.pgid : rawPid;
  const rawSid = typeof meta.sid === 'number' && meta.sid > 0 ? meta.sid : rawPid;
  const createdMs = Date.parse(session.created_at) || Date.now();
  const target: SessionTreeTarget = {
    session_id: session.id,
    root_pid: rawPid,
    root_pgid: rawPgid,
    root_sid: rawSid > 0 ? rawSid : null,
    session_start_time: createdMs,
    workspace_cwd: session.cwd,
  };

  if (Array.isArray(meta.process_tree) && meta.process_tree.length > 0) {
    const valid = meta.process_tree.filter(
      (item): item is ProcessSnapshot =>
        Boolean(item && typeof item === 'object' && typeof (item as ProcessSnapshot).pid === 'number' && (item as ProcessSnapshot).pid > 0),
    );
    if (valid.length > 0) return { target, snapshots: valid };
  }

  if (rawPid <= 0) {
    return { target, snapshots: [] };
  }

  return {
    target,
    snapshots: [
      {
        pid: rawPid,
        ppid: 1,
        pgid: rawPgid,
        sid: rawSid,
        command: session.provider ? `${session.provider} (${session.title})` : session.title,
        cwd: session.cwd,
        env_session_marker: session.id,
        listening_ports: [],
        start_time: createdMs,
      },
    ],
  };
}

/** Format an operator-facing summary from a real daemon `SelectiveStopReport` (OT-05.03). */
export function formatSelectiveStopSummary(report: SelectiveStopReport): string {
  const parts: string[] = [];
  if (report.stopped_pids.length > 0) {
    parts.push(
      `Stopped ${report.stopped_pids.length} ${report.stopped_pids.length === 1 ? 'process' : 'processes'} (${report.stopped_pids.join(', ')})`,
    );
  } else {
    parts.push('No processes were stopped');
  }
  if (report.skipped_pids.length > 0) {
    parts.push(`${report.skipped_pids.length} kept running`);
  }
  if (report.protected_pids.length > 0) {
    parts.push(`${report.protected_pids.length} unrelated protected`);
  }
  if (report.failed_pids.length > 0) {
    parts.push(`${report.failed_pids.length} failed`);
  }
  return parts.join(' · ');
}
