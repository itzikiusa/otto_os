import { safeJsonParseObject } from '../../../lib/safeJson.ts';
// Stream, watch-evaluation, and snapshot/breakpoint normalization helpers for IDE DAP sessions.

import { api } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import {
  clearWatchPauseMetadata,
  markWatchDeferred,
  stampWatchEvaluation,
  toWatchExpressionItems,
} from '../debug/ideWatchMeta.ts';
import {
  planWatchEvaluationForStep,
  retainSelectedWatchesForRestart,
} from '../ideRunDebugSession.ts';
import { canonicalizeLocalProjectPath } from '../shell/ideProjectHelpers';
import type { DebugAndEnvHost } from './ideDebugAndEnvController';
import {
  ideTargetKey,
  streamIdeSse,
  type IdeBreakpoint,
  type IdeDebugSessionSnapshot,
  type IdeProjectRoot,
  type IdeReplEntry,
  type IdeRunState,
  type IdeTargetSpec,
  type IdeVariable,
  type IdeWatch,
} from './ideTypes';

/** Follow session `sessionId`'s event stream (one per live session); `onLive` says when it is open. */
export function attachDebugSessionStream(
  host: Pick<DebugAndEnvHost, 'target' | 'debugSessions'>,
  sessionId: string,
  onSnapshot: (snap: IdeDebugSessionSnapshot) => void,
  onLive: (open: boolean) => void,
): AbortController {
  const ctl = new AbortController();
  const key = host.target ? ideTargetKey(host.target) : null;
  const stale = (): boolean => key !== null && Boolean(host.target) && ideTargetKey(host.target) !== key;
  void streamIdeSse(`/ide/debug/sessions/${encodeURIComponent(sessionId)}/events?deltas=true`, {}, ctl.signal, (raw) => {
    if (stale()) { ctl.abort(); return; }
    try {
      const parsed = safeJsonParseObject<Record<string, unknown>>(raw, {}) as unknown as IdeDebugSessionSnapshot & { session?: IdeDebugSessionSnapshot };
      const snap = mergeDebugStreamFrame(host.debugSessions.find((s) => s.id === sessionId), parsed.session ?? parsed);
      if (snap) onSnapshot(snap);
    } catch { /* heartbeat */ }
  }, () => {
    if (stale()) { ctl.abort(); return; }
    onLive(true);
  }).catch(() => {}).finally(() => { if (!stale()) onLive(false); });
  return ctl;
}

/** Merge a frame of `/ide/debug/sessions/{id}/events?deltas=true` into `cur`. Entries at or
 *  below `cur.output_seq` are already shown (the first snapshot can hold lines a pending
 *  flush sends again); an `output_omitted` frame keeps the shown output and its `output_seq`. */
export function mergeDebugStreamFrame(
  cur: IdeDebugSessionSnapshot | null | undefined,
  frame: IdeDebugSessionSnapshot,
): IdeDebugSessionSnapshot | null {
  if (!frame?.id) return null;
  if (cur?.id !== frame.id) return frame;
  if (frame.output_delta) {
    const last = cur.output_seq ?? cur.output.at(-1)?.seq ?? 0;
    const fresh = frame.output.filter((e) => !(e.seq && e.seq <= last));
    const merged = fresh.length ? [...cur.output, ...fresh] : cur.output;
    return { ...frame, output: merged.length > 1000 ? merged.slice(-1000) : merged };
  }
  if (frame.output_omitted) return { ...frame, output: cur.output, output_seq: cur.output_seq };
  return frame;
}

const watchEvalCache = new WeakMap<object, { evaluatedKey: string | null; inFlightKey: string | null }>();

function watchEvalKey(dbg: IdeDebugSessionSnapshot, watches: readonly IdeWatch[]): string {
  const sig = watches.map((w) => `${w.id}:${w.expression}`).join('\u0000');
  return `${dbg.id}|${dbg.stop_seq ?? 0}|${dbg.active_thread_id ?? ''}|${dbg.active_frame_id ?? ''}|${sig}`;
}

/** `force`: re-evaluate at the same stop (a variable was edited, Refresh was pressed).
 *  OT-17.14: during automatic stepping (`autoStepping` or `stopped_reason === 'step'` without
 *  `force`), expensive/slow watches are deferred BEFORE dispatching `/evaluate`.
 *  OT-17.16: every accepted result is stamped with session, stop_seq and frame provenance. */
export async function refreshWatchValues(
  host: DebugAndEnvHost,
  force = false,
  opts?: { autoStepping?: boolean; slowThresholdMs?: number; maxAutoEvalWatches?: number },
): Promise<void> {
  const dbg = host.activeDebug;
  if (!dbg || dbg.state !== 'paused' || host.watches.length === 0) return;
  const evalKey = watchEvalKey(dbg, host.watches);
  let slot = watchEvalCache.get(host);
  if (!slot) {
    slot = { evaluatedKey: null, inFlightKey: null };
    watchEvalCache.set(host, slot);
  }
  if (!force && (slot.evaluatedKey === evalKey || slot.inFlightKey === evalKey)) return;
  slot.inFlightKey = evalKey;
  const snapshotWatches = host.watches.slice();
  const autoStepping = !force && Boolean(opts?.autoStepping ?? dbg.stopped_reason === 'step');
  const plans = planWatchEvaluationForStep(toWatchExpressionItems(snapshotWatches), {
    autoStepping,
    slowThresholdMs: opts?.slowThresholdMs,
    maxAutoEvalWatches: opts?.maxAutoEvalWatches,
  });
  const sessionId = encodeURIComponent(dbg.id);
  const stopSeq = dbg.stop_seq ?? 0;
  const frameId = dbg.active_frame_id ?? undefined;
  const results = new Array<IdeWatch>(snapshotWatches.length);
  // OT-17.16: stage provenance and deferral metadata beside results and commit BOTH
  // only after verifying the same session, stop_seq, frame_id, and watch list are still active.
  const stagedStamps = new Array<{
    id: string;
    expression: string;
    sessionId: string;
    stopSeq: number;
    frameId: number | null;
    evalMs: number;
  } | null>(snapshotWatches.length).fill(null);
  const stagedDeferred = new Array<{ id: string; expression: string; reason: string } | null>(
    snapshotWatches.length,
  ).fill(null);
  const toEvaluate: number[] = [];

  for (let i = 0; i < snapshotWatches.length; i++) {
    const w = snapshotWatches[i];
    const plan = plans[i];
    if (plan?.action === 'defer_during_auto_step') {
      // Preserve prior value & provenance so UI shows prior-pause freshness badge (OT-17.16).
      stagedDeferred[i] = { id: w.id, expression: w.expression, reason: plan.reason };
      results[i] = w;
    } else {
      toEvaluate.push(i);
    }
  }

  let cursor = 0;
  const CONCURRENCY = 4;
  const worker = async (): Promise<void> => {
    while (cursor < toEvaluate.length) {
      const idx = toEvaluate[cursor++];
      const w = snapshotWatches[idx];
      if (!host.activeDebug || host.activeDebug.id !== dbg.id || host.activeDebug.state !== 'paused') break;
      const t0 = typeof performance !== 'undefined' ? performance.now() : Date.now();
      try {
        const resp = await api.bg.post<{ result: string; var_type?: string }>(
          `/ide/debug/sessions/${sessionId}/evaluate`,
          { expression: w.expression, frame_id: frameId, context: 'watch' },
        );
        const t1 = typeof performance !== 'undefined' ? performance.now() : Date.now();
        stagedStamps[idx] = {
          id: w.id,
          expression: w.expression,
          sessionId: dbg.id,
          stopSeq,
          frameId: dbg.active_frame_id ?? null,
          evalMs: Math.max(0, Math.round(t1 - t0)),
        };
        results[idx] = { ...w, value: resp.result, var_type: resp.var_type, error: null };
      } catch (e) {
        results[idx] = { ...w, value: '', error: loadErrorText(e) };
      }
    }
  };
  try {
    if (toEvaluate.length > 0) {
      await Promise.all(Array.from({ length: Math.min(CONCURRENCY, toEvaluate.length) }, () => worker()));
    }
  } finally {
    if (slot.inFlightKey === evalKey) slot.inFlightKey = null;
  }
  const cur = host.activeDebug;
  if (!cur || cur.state !== 'paused' || watchEvalKey(cur, host.watches) !== evalKey) return;
  for (let i = 0; i < snapshotWatches.length; i++) {
    const def = stagedDeferred[i];
    if (def) markWatchDeferred(def.id, def.expression, def.reason);
    const stamp = stagedStamps[i];
    if (stamp) {
      stampWatchEvaluation(stamp.id, stamp.expression, {
        sessionId: stamp.sessionId,
        stopSeq: stamp.stopSeq,
        frameId: stamp.frameId,
        evalMs: stamp.evalMs,
      });
    }
  }
  slot.evaluatedKey = evalKey;
  host.watches = results;
}

export function normalizeIncomingDebugSnapshot(
  host: { target: IdeTargetSpec; readonly projectRoots: IdeProjectRoot[]; resolvePath(p: string): string },
  raw: IdeDebugSessionSnapshot,
): { snap: IdeDebugSessionSnapshot; paused: string | null } {
  const normPath = (p?: string | null): string | null => {
    if (!p) return null;
    const resolved = host.resolvePath(p);
    return host.target.kind === 'local'
      ? canonicalizeLocalProjectPath(resolved, host.projectRoots)
      : resolved;
  };
  const stack_frames = (raw.stack_frames ?? []).map((f) =>
    f.path ? { ...f, path: normPath(f.path) } : f,
  );
  const rawPaused = raw.paused_file || raw.stopped_file || (raw.state === 'paused' ? stack_frames[0]?.path : null);
  const paused = normPath(rawPaused);
  const pausedLine = raw.paused_line || raw.stopped_line || (raw.state === 'paused' ? (stack_frames[0]?.line ?? null) : null);
  const breakpoints = (raw.breakpoints ?? []).map((bp) =>
    bp.path ? { ...bp, path: normPath(bp.path) ?? bp.path } : bp,
  );
  const output = raw.output?.length > 1000 ? raw.output.slice(-1000) : (raw.output ?? []);
  const snap: IdeDebugSessionSnapshot = {
    ...raw,
    paused_file: paused,
    paused_line: pausedLine,
    ...(raw.selected_frame_file ? { selected_frame_file: normPath(raw.selected_frame_file) } : {}),
    stack_frames,
    breakpoints,
    output,
  };
  return { snap, paused };
}

/** DAP variable references are only valid for one stop, and delve hands out the
 *  same numbers again, so every new stop (`stop_seq`, even on the same line of a
 *  loop) or frame drops every cached expansion and seeds each scope from the
 *  snapshot. Keyed on the old numbers, Locals kept showing the first stop's
 *  variables after Continue. */
export function syncStopVariables(
  host: { expandedVariables: Record<number, IdeVariable[]> },
  prev: IdeDebugSessionSnapshot | null,
  snap: IdeDebugSessionSnapshot,
): void {
  const stop = (s: IdeDebugSessionSnapshot | null): string =>
    s?.state === 'paused' ? `${s.id}:${s.stop_seq}:${s.active_thread_id}:${s.active_frame_id}:${s.paused_file}:${s.paused_line}` : '';
  if (snap.state !== 'paused' || stop(prev) === stop(snap)) return;
  const fresh: Record<number, IdeVariable[]> = {};
  for (const sc of snap.scopes ?? []) if (sc.variables_reference > 0 && sc.variables?.length) fresh[sc.variables_reference] = sc.variables;
  host.expandedVariables = fresh;
}

export function syncSnapshotBreakpointsToStore(
  host: { breakpointsByPath: Record<string, IdeBreakpoint[]>; resolvePath?(p: string): string },
  snap: Pick<IdeDebugSessionSnapshot, 'state' | 'breakpoints'>,
): void {
  if (snap.state === 'terminated' || snap.state === 'error') {
    let changed = false;
    const cleared: Record<string, IdeBreakpoint[]> = {};
    for (const [p, list] of Object.entries(host.breakpointsByPath)) {
      cleared[p] = list.map((bp) => {
        if (bp.verified !== undefined || bp.message !== undefined) {
          changed = true;
          const { verified: _v, message: _m, ...rest } = bp;
          return rest;
        }
        return bp;
      });
    }
    if (changed) host.breakpointsByPath = cleared;
    return;
  }

  if (!snap.breakpoints || snap.breakpoints.length === 0) return;
  const incomingByPath = new Map<string, IdeBreakpoint[]>();
  for (let i = 0; i < snap.breakpoints.length; i++) {
    const bp = snap.breakpoints[i];
    if (!bp.path) continue;
    const key = host.resolvePath ? host.resolvePath(bp.path) : bp.path;
    const arr = incomingByPath.get(key);
    if (arr) arr.push(bp);
    else incomingByPath.set(key, [bp]);
  }
  if (incomingByPath.size === 0) return;

  let changed = false;
  const nextMap: Record<string, IdeBreakpoint[]> = { ...host.breakpointsByPath };
  for (const [path, incoming] of incomingByPath.entries()) {
    const existing = nextMap[path];
    if (!existing || existing.length === 0) continue;
    const incomingByLine = new Map<number, (typeof incoming)[number]>();
    for (let i = 0; i < incoming.length; i++) {
      if (!incomingByLine.has(incoming[i].line)) incomingByLine.set(incoming[i].line, incoming[i]);
    }
    const updated = existing.map((ubp, idx) => {
      const match =
        incomingByLine.get(ubp.line) ??
        (incoming.length === existing.length ? incoming[idx] : undefined);
      if (!match) return ubp;
      const nextVerified = typeof match.verified === 'boolean' ? match.verified : ubp.verified;
      const nextMsg = match.message !== undefined ? match.message : ubp.message;
      const nextLine = match.line > 0 ? match.line : ubp.line;
      if (nextVerified !== ubp.verified || nextMsg !== ubp.message || nextLine !== ubp.line) {
        changed = true;
        return { ...ubp, line: nextLine, verified: nextVerified, message: nextMsg };
      }
      return ubp;
    });
    nextMap[path] = updated;
  }
  if (changed) host.breakpointsByPath = nextMap;
}

/** Where the editor follows a paused session: the frame the person selected,
 *  else the stop itself (`selected_frame_*` is absent on daemons before it). */
export function debugRevealTarget(
  snap: Pick<IdeDebugSessionSnapshot, 'state' | 'paused_file' | 'paused_line' | 'selected_frame_file' | 'selected_frame_line'> | null | undefined,
): { path: string; line: number; key: string } | null {
  if (!snap || snap.state !== 'paused') return null;
  const path = snap.selected_frame_file || snap.paused_file;
  const line = snap.selected_frame_file ? snap.selected_frame_line : snap.paused_line;
  return path && line ? { path, line, key: `${path}:${line}` } : null;
}

/** Apply persisted watch retention selection and clear prior values & pause provenance
 *  on a successful debug restart — works for BOTH in-place restarts (same session ID)
 *  and ended-session relaunches (OT-17.10). */
export function applyWatchRetentionOnRestart(
  host: { replEntries: IdeReplEntry[]; watches: IdeWatch[] },
): void {
  watchEvalCache.delete(host);
  if (host.replEntries.length > 0) host.replEntries = [];
  if (host.watches.length === 0) return;
  const allIds = host.watches.map((w) => w.id);
  clearWatchPauseMetadata(allIds);
  const retainedItems = retainSelectedWatchesForRestart(toWatchExpressionItems(host.watches), false);
  const retainedById = new Set(retainedItems.map((r) => r.id));
  const filtered = host.watches.filter((w) => retainedById.has(w.id));
  const listChanged = filtered.length !== host.watches.length;
  if (listChanged || filtered.some((w) => w.value !== '…' || w.error || w.var_type != null)) {
    host.watches = filtered.map((w) => ({ ...w, value: '…', var_type: null, error: null }));
  }
}

/** A different session arrived (e.g. switching between live sessions in the switcher):
 *  clear REPL results and watch values for the other process, WITHOUT dropping
 *  deselected watches merely on switching sessions (OT-17.10). */
export function resetForNewDebugSession(
  host: { replEntries: IdeReplEntry[]; watches: IdeWatch[] },
  prev: Pick<IdeDebugSessionSnapshot, 'id'> | null | undefined,
  next: Pick<IdeDebugSessionSnapshot, 'id'>,
  opts?: { applyRetention?: boolean },
): void {
  if (!prev || prev.id === next.id) return;
  if (opts?.applyRetention) {
    applyWatchRetentionOnRestart(host);
    return;
  }
  watchEvalCache.delete(host);
  if (host.replEntries.length > 0) host.replEntries = [];
  if (host.watches.length === 0) return;
  clearWatchPauseMetadata(host.watches.map((w) => w.id));
  if (host.watches.some((w) => w.value !== '…' || w.error || w.var_type != null)) {
    host.watches = host.watches.map((w) => ({ ...w, value: '…', var_type: null, error: null }));
  }
}

/** Sequence number of `run.output[0]`: the daemon counts every line ever
 *  written (`output_seq`), and both it and the client trim from the front, so
 *  line `i` is `base + i`. A console clears/keys by this, not by index. */
export function runOutputSeqBase(run: Pick<IdeRunState, 'output' | 'output_seq'>): number {
  return Math.max(1, (run.output_seq ?? run.output.length) - run.output.length + 1);
}

/** Merge a frame of `/ide/runs/{id}/events?deltas=true` into `base`: the first frame is a full
 *  snapshot; later ones append the lines from `output_from_seq` on (`output_delta`, lines
 *  already held are skipped) and new tests (`tests_delta`), or keep unchanged tests
 *  (`tests_omitted`). A frame without either flag replaces the window. */
export function mergeRunStreamEvent(base: IdeRunState | null | undefined, runId: string, frame: IdeRunState): IdeRunState | null {
  if (!frame?.id) return null;
  if (base?.id !== runId || frame.id !== runId) return frame;
  let output = frame.output;
  if (frame.output_delta) {
    const held = base.output_seq ?? base.output.length;
    const skip = frame.output_from_seq ? Math.max(0, held - frame.output_from_seq + 1) : 0;
    output = skip >= frame.output.length ? base.output : [...base.output, ...frame.output.slice(skip)];
  }
  const tests = frame.tests_delta ? [...base.tests, ...frame.tests] : frame.tests_omitted ? base.tests : frame.tests;
  return { ...frame, output, tests };
}
