// Watch retention persistence & per-pause provenance registry (OT-17.10, OT-17.14, OT-17.16).
// Pure TS (no Svelte runes) so both Svelte components and Node unit tests can import directly.

import { lsGet, lsSet } from '../../../lib/storage.ts';
import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import type { WatchExpressionItem } from '../ideRunDebugSession.ts';

const RETAIN_STORAGE_KEY = 'otto.ide.debug.watchRetain';

export interface WatchRuntimeMeta {
  selectedToRetain: boolean;
  evaluatedSessionId: string | null;
  evaluatedAtStopSeq: number | null;
  evaluatedAtFrameId: number | null;
  lastEvalMs: number | null;
  deferredReason: string | null;
}

const metaByWatchId = new Map<string, WatchRuntimeMeta>();
const listeners = new Set<() => void>();

function loadPersistedRetention(): Record<string, boolean> {
  const raw = lsGet(RETAIN_STORAGE_KEY);
  if (!raw) return {};
  return safeJsonParseObject<Record<string, boolean>>(raw, {});
}

let persistedByExpr: Record<string, boolean> | null = null;

function retentionMap(): Record<string, boolean> {
  if (persistedByExpr === null) persistedByExpr = loadPersistedRetention();
  return persistedByExpr;
}

function saveRetentionMap(): void {
  if (persistedByExpr === null) return;
  try {
    lsSet(RETAIN_STORAGE_KEY, JSON.stringify(persistedByExpr));
  } catch {
    /* non-browser or quota */
  }
}

function notify(): void {
  for (const fn of listeners) fn();
}

export function subscribeWatchMeta(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function getWatchMeta(watchId: string | undefined, expression?: string): WatchRuntimeMeta {
  const key = watchId || (expression ?? '').trim() || '__watch__';
  const existing = metaByWatchId.get(key);
  if (existing) return existing;
  const map = retentionMap();
  const exprKey = (expression ?? '').trim();
  const persisted = exprKey && Object.prototype.hasOwnProperty.call(map, exprKey) ? Boolean(map[exprKey]) : true;
  return {
    selectedToRetain: persisted,
    evaluatedSessionId: null,
    evaluatedAtStopSeq: null,
    evaluatedAtFrameId: null,
    lastEvalMs: null,
    deferredReason: null,
  };
}

export function setWatchRetain(watchId: string | undefined, expression: string, retain: boolean): void {
  const key = watchId || expression.trim() || '__watch__';
  const prev = getWatchMeta(key, expression);
  metaByWatchId.set(key, { ...prev, selectedToRetain: retain });
  const exprKey = expression.trim();
  if (exprKey) {
    retentionMap()[exprKey] = retain;
    saveRetentionMap();
  }
  notify();
}

export function stampWatchEvaluation(
  watchId: string | undefined,
  expression: string,
  stamp: {
    sessionId: string;
    stopSeq: number;
    frameId: number | null;
    evalMs: number;
  },
): void {
  const key = watchId || expression.trim() || '__watch__';
  const prev = getWatchMeta(key, expression);
  metaByWatchId.set(key, {
    ...prev,
    evaluatedSessionId: stamp.sessionId,
    evaluatedAtStopSeq: stamp.stopSeq,
    evaluatedAtFrameId: stamp.frameId,
    lastEvalMs: stamp.evalMs,
    deferredReason: null,
  });
  notify();
}

export function markWatchDeferred(watchId: string | undefined, expression: string, reason: string): void {
  const key = watchId || expression.trim() || '__watch__';
  const prev = getWatchMeta(key, expression);
  metaByWatchId.set(key, {
    ...prev,
    deferredReason: reason,
  });
  notify();
}

export function clearWatchPauseMetadata(watchIds: readonly string[]): void {
  let changed = false;
  for (const id of watchIds) {
    const prev = metaByWatchId.get(id);
    if (!prev) continue;
    metaByWatchId.set(id, {
      ...prev,
      evaluatedSessionId: null,
      evaluatedAtStopSeq: null,
      evaluatedAtFrameId: null,
      deferredReason: null,
    });
    changed = true;
  }
  if (changed) notify();
}

export function resetWatchMetaForTests(): void {
  metaByWatchId.clear();
  persistedByExpr = {};
  notify();
}

export function toWatchExpressionItems(
  watches: readonly { id: string; expression: string; value?: string; var_type?: string | null }[],
): WatchExpressionItem[] {
  return watches.map((w) => {
    const m = getWatchMeta(w.id, w.expression);
    const hasVal = w.value != null && w.value !== '' && w.value !== '…';
    return {
      id: w.id,
      expression: w.expression,
      selectedToRetain: m.selectedToRetain,
      lastValue: hasVal ? w.value : null,
      lastType: w.var_type ?? null,
      evaluatedAtStopSeq: m.evaluatedAtStopSeq,
      evaluatedAtFrameId: m.evaluatedAtFrameId,
      lastEvalMs: m.lastEvalMs,
    };
  });
}
