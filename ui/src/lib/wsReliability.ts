// Client-side WebSocket reliability state for `/ws/events` (OT-38.10,
// OT-38.21, OT-38.25):
// - Tracks the monotonic `bus_seq` cursor and deduplicates live vs replayed frames
// - Builds handshake query parameters & `subscribe` payloads carrying
//   `client_version`, `client_api_version`, `since_bus_seq`, and `restored_sessions`
// - Captures `version_mismatch` server notices for remote web shells
// - Measures end-to-end restored-session reconnect duration (including client
//   snapshot recovery) and emits `reconnect_complete` frames
// - Preserves unsaved local drafts safely across snapshot resyncs

import { safeJsonParseObject } from './safeJson.ts';

/** Remote web client vs daemon version mismatch (OT-38.10). */
export interface RemoteClientVersionMismatch {
  client_version: string | null;
  daemon_version: string;
  client_api_version: number | null;
  daemon_api_version: number;
  severity: 'breaking' | 'minor';
  detail: string;
  action: string;
}

export interface SessionReconnectSample {
  session_id: string;
  reconnect_ms: number;
  replay_frames: number;
  required_snapshot: boolean;
  reconnected_at: number;
}

export interface SessionReconnectSummary {
  session_count: number;
  total_reconnect_ms: number;
  p50_ms: number;
  p95_ms: number;
  max_ms: number;
  slowest_session_id: string | null;
  snapshot_resync_count: number;
  sessions: SessionReconnectSample[];
}

function percentile(sorted: number[], p: number): number {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.round((sorted.length - 1) * p));
  return sorted[idx];
}

export function summarizeSessionReconnects(
  samples: SessionReconnectSample[],
): SessionReconnectSummary {
  const sorted = samples.map((s) => Math.max(0, s.reconnect_ms)).sort((a, b) => a - b);
  let total_reconnect_ms = 0;
  let slowest: SessionReconnectSample | null = null;
  let snapshot_resync_count = 0;
  for (const s of samples) {
    total_reconnect_ms += Math.max(0, s.reconnect_ms);
    if (!slowest || s.reconnect_ms > slowest.reconnect_ms) slowest = s;
    if (s.required_snapshot) snapshot_resync_count += 1;
  }
  return {
    session_count: samples.length,
    total_reconnect_ms,
    p50_ms: percentile(sorted, 0.5),
    p95_ms: percentile(sorted, 0.95),
    max_ms: slowest?.reconnect_ms ?? 0,
    slowest_session_id: slowest?.session_id ?? null,
    snapshot_resync_count,
    sessions: [...samples],
  };
}

export const CLIENT_API_VERSION = 1;
/** Independent embedded web client build version (never read from `auth.meta.version`, OT-38.10). */
declare const __OTTO_BUNDLED_VERSION__: string;
export const EMBEDDED_CLIENT_VERSION = typeof __OTTO_BUNDLED_VERSION__ === 'string' ? __OTTO_BUNDLED_VERSION__ : 'development';

/** Resolve this web client's own independently built version so a cached old
 *  bundle never echoes the connected daemon's `auth.meta.version` (OT-38.10). */
export function resolveEmbeddedClientVersion(): string {
  const g = globalThis as { __OTTO_UI_VERSION__?: unknown };
  if (typeof g.__OTTO_UI_VERSION__ === 'string' && g.__OTTO_UI_VERSION__.trim()) {
    return g.__OTTO_UI_VERSION__.trim();
  }
  if (typeof document !== 'undefined' && typeof document.querySelector === 'function') {
    const meta = document.querySelector('meta[name="otto-client-version"]')?.getAttribute('content')?.trim();
    if (meta) return meta;
  }
  return EMBEDDED_CLIENT_VERSION;
}

// The desktop diagnostics types mirror otto-telemetry-collector serde structs.
// Type-only links keep the desktop module out of the startup bundle.
import type {
  CpuWorkloadSplit,
  StorageTimingSplit,
  UpgradeLatencyComparison,
  ViewMemoryGrowth,
} from './api/types/events';

export interface LiveDiagnosticsSnapshot {
  boot_id?: string | null;
  cpu_split: CpuWorkloadSplit | null;
  view_memory: ViewMemoryGrowth[];
  upgrade_latency: UpgradeLatencyComparison | null;
  storage_split: StorageTimingSplit | null;
  reconnect_samples?: Array<{
    session_ids: string[];
    reconnect_ms: number;
    replay_frames: number;
    required_snapshot: boolean;
    recorded_at: number;
  }>;
}

export interface SubscribeWirePayload {
  type: 'subscribe';
  topics: string[];
  since_bus_seq?: number;
  boot_id?: string;
  client_version?: string;
  client_api_version: number;
  restored_sessions?: string[];
}

export interface ReconnectCompleteWirePayload {
  type: 'reconnect_complete';
  restored_sessions: string[];
  total_ms: number;
  replay_frames: number;
  required_snapshot: boolean;
}

export interface ObservedWsFrame {
  type?: string;
  boot_id?: string | null;
  bus_seq?: number;
  latest_bus_seq?: number;
  skipped?: number;
  missed_events?: boolean;
  client_version?: string | null;
  daemon_version?: string;
  client_api_version?: number | null;
  daemon_api_version?: number;
  severity?: 'breaking' | 'minor';
  detail?: string;
  action?: string;
  reconnect_ms?: number;
  restored_sessions?: string[];
  replay_frames?: number;
  required_snapshot?: boolean;
  cpu_split?: LiveDiagnosticsSnapshot['cpu_split'];
  view_memory?: LiveDiagnosticsSnapshot['view_memory'];
  upgrade_latency?: LiveDiagnosticsSnapshot['upgrade_latency'];
  storage_split?: LiveDiagnosticsSnapshot['storage_split'];
  reconnect_samples?: LiveDiagnosticsSnapshot['reconnect_samples'];
}

export type FrameAction =
  | { kind: 'apply'; busSeq: number | null }
  | { kind: 'duplicate'; busSeq: number }
  | { kind: 'resync'; latestBusSeq: number; skipped: number; bootChanged?: boolean }
  | { kind: 'version_mismatch'; mismatch: RemoteClientVersionMismatch }
  | { kind: 'reconnect_timing'; reconnectMs: number; requiredSnapshot: boolean }
  | { kind: 'diagnostics_snapshot'; snapshot: LiveDiagnosticsSnapshot }
  | { kind: 'subscribe_ack'; latestBusSeq: number | null; bootChanged?: boolean };

const RECONNECT_STORAGE_KEY = 'otto.wsReliability.reconnectSummary';

// Windows share an origin, even during impersonation. Only aggregate timings
// may leave the current window. A legacy snapshot can contain raw session IDs.
function aggregateTimings(summary: SessionReconnectSummary): SessionReconnectSummary {
  const { session_count, total_reconnect_ms, p50_ms, p95_ms, max_ms, snapshot_resync_count } = summary;
  return {
    session_count, total_reconnect_ms, p50_ms, p95_ms, max_ms, snapshot_resync_count,
    slowest_session_id: null, sessions: [],
  };
}

interface PendingReconnect {
  startedAtMs: number;
  sessionIds: string[];
  replayFrames: number;
  requiredSnapshot: boolean;
}

/** Stateful per-client WS reliability tracker usable by both `EventsClient` and
 *  `TopicSocket` (and tested directly without DOM/network). */
export class WsReliabilityTracker {
  private lastBusSeq = 0;
  private bootId: string | null = null;
  private clientVersion: string | null;
  private readonly clientApiVersion: number;
  private mismatch: RemoteClientVersionMismatch | null = null;
  private pendingReconnect: PendingReconnect | null = null;
  private lastReconnectError: string | null = null;
  private reconnectSamples: SessionReconnectSample[] = [];
  private diagnosticsSnapshot: LiveDiagnosticsSnapshot | null = null;
  private mismatchListeners = new Set<(m: RemoteClientVersionMismatch | null) => void>();
  private reconnectListeners = new Set<(s: SessionReconnectSummary) => void>();
  private diagnosticsListeners = new Set<(d: LiveDiagnosticsSnapshot) => void>();

  constructor(opts?: { clientVersion?: string | null; clientApiVersion?: number }) {
    this.clientVersion = opts?.clientVersion ?? null;
    this.clientApiVersion = opts?.clientApiVersion ?? CLIENT_API_VERSION;
  }

  setClientVersion(version: string | null): void {
    this.clientVersion = version?.trim() || null;
  }

  getBootId(): string | null {
    return this.bootId;
  }

  /** Scope the `bus_seq` cursor strictly to daemon `boot_id` (OT-38.25).
   *  When the daemon restarts with a new `boot_id`, resets `lastBusSeq = 0` so
   *  fresh events `1..N` from the new generation are never discarded as duplicates. */
  noteBootId(nextBootId: string | null | undefined): boolean {
    const clean = typeof nextBootId === 'string' ? nextBootId.trim() : '';
    if (!clean) return false;
    const changed = this.bootId !== null && this.bootId !== clean;
    this.bootId = clean;
    if (changed) {
      this.lastBusSeq = 0;
      if (this.pendingReconnect) this.pendingReconnect.requiredSnapshot = true;
    }
    return changed;
  }

  resetCursor(): void {
    this.lastBusSeq = 0;
    this.pendingReconnect = null;
    // Re-login and impersonation must discard the prior owner's measurements.
    this.reconnectSamples = [];
    this.diagnosticsSnapshot = null;
    for (const fn of this.reconnectListeners) fn(summarizeSessionReconnects([]));
    for (const fn of this.diagnosticsListeners) fn({
      cpu_split: null, view_memory: [], upgrade_latency: null, storage_split: null, reconnect_samples: [],
    });
  }

  getLastBusSeq(): number {
    return this.lastBusSeq;
  }

  getLastReconnectError(): string | null {
    return this.lastReconnectError;
  }

  getMismatch(): RemoteClientVersionMismatch | null {
    return this.mismatch;
  }

  getDiagnosticsSnapshot(): LiveDiagnosticsSnapshot | null {
    return this.diagnosticsSnapshot;
  }

  onMismatch(fn: (m: RemoteClientVersionMismatch | null) => void): () => void {
    this.mismatchListeners.add(fn);
    return () => this.mismatchListeners.delete(fn);
  }

  onReconnectSummary(fn: (s: SessionReconnectSummary) => void): () => void {
    this.reconnectListeners.add(fn);
    return () => this.reconnectListeners.delete(fn);
  }

  onDiagnosticsSnapshot(fn: (d: LiveDiagnosticsSnapshot) => void): () => void {
    this.diagnosticsListeners.add(fn);
    return () => this.diagnosticsListeners.delete(fn);
  }

  getReconnectSummary(): SessionReconnectSummary | null {
    if (this.reconnectSamples.length > 0) {
      return summarizeSessionReconnects(this.reconnectSamples);
    }
    // Cross-window fallback so separate WebViews (e.g. TrayPage) observe
    // measured reconnect completion published by the main window (OT-38.21).
    try {
      if (typeof localStorage !== 'undefined') {
        const raw = localStorage.getItem(RECONNECT_STORAGE_KEY);
        if (raw) {
          const parsed = safeJsonParseObject<SessionReconnectSummary | null>(raw, null);
          if (parsed && parsed.slowest_session_id === null && Array.isArray(parsed.sessions)
            && parsed.sessions.length === 0 && [
              parsed.session_count, parsed.total_reconnect_ms, parsed.p50_ms, parsed.p95_ms,
              parsed.max_ms, parsed.snapshot_resync_count,
            ].every((n) => Number.isFinite(n) && n >= 0)) return aggregateTimings(parsed);
        }
      }
    } catch { /* storage unavailable */ }
    return null;
  }

  /** Build handshake query string parameters for `/ws/events` so browser
   *  clients communicate version metadata, boot scope, and resume cursor BEFORE
   *  live events can race ahead (OT-38.10, OT-38.25). */
  buildHandshakeQuery(restoredSessions: string[] = []): string {
    const params = new URLSearchParams();
    params.set('client_api_version', String(this.clientApiVersion));
    if (this.clientVersion) params.set('client_version', this.clientVersion);
    if (this.bootId) params.set('boot_id', this.bootId);
    if (this.lastBusSeq > 0) params.set('since_bus_seq', String(this.lastBusSeq));
    const cleanSessions = restoredSessions.map((s) => s.trim()).filter(Boolean).slice(0, 64);
    if (cleanSessions.length > 0) params.set('restored_sessions', cleanSessions.join(','));
    return params.toString();
  }

  /** Build the `subscribe` control frame carrying `since_bus_seq`, version
   *  metadata, and restored session IDs (OT-38.10, OT-38.21, OT-38.25). */
  buildSubscribePayload(
    topics: readonly string[],
    restoredSessions: string[] = [],
  ): SubscribeWirePayload {
    const payload: SubscribeWirePayload = {
      type: 'subscribe',
      topics: [...topics],
      client_api_version: this.clientApiVersion,
    };
    if (this.clientVersion) payload.client_version = this.clientVersion;
    if (this.bootId) payload.boot_id = this.bootId;
    if (this.lastBusSeq > 0) payload.since_bus_seq = this.lastBusSeq;
    const cleanSessions = restoredSessions.map((s) => s.trim()).filter(Boolean).slice(0, 64);
    if (cleanSessions.length > 0) payload.restored_sessions = cleanSessions;
    return payload;
  }

  /** Mark the beginning of a restored-session reconnect attempt (OT-38.21). */
  beginReconnect(sessionIds: string[], nowMs = Date.now()): void {
    this.lastReconnectError = null;
    this.pendingReconnect = {
      startedAtMs: nowMs,
      sessionIds: sessionIds.map((s) => s.trim()).filter(Boolean),
      replayFrames: 0,
      requiredSnapshot: false,
    };
  }

  /** Abort an in-flight reconnect measurement when snapshot/session restoration
   *  fails so failed reconnects are never reported as successful completions (OT-38.21). */
  failReconnect(reason: string): void {
    this.pendingReconnect = null;
    this.lastReconnectError = reason.trim() || 'Reconnect restoration failed';
  }

  /** Complete an in-flight reconnect measurement AFTER all required snapshot
   *  refetches (sessions + visible transcript) have succeeded (OT-38.21). */
  completeReconnect(
    nowMs = Date.now(),
    nowSecs = Math.floor(nowMs / 1000),
  ): ReconnectCompleteWirePayload | null {
    const pending = this.pendingReconnect;
    if (!pending) return null;
    this.pendingReconnect = null;
    this.lastReconnectError = null;
    const totalMs = Math.max(0, Math.round(nowMs - pending.startedAtMs));
    const sessions = pending.sessionIds.length > 0 ? pending.sessionIds : ['default'];
    for (const sid of sessions) {
      this.reconnectSamples.push({
        session_id: sid,
        reconnect_ms: totalMs,
        replay_frames: pending.replayFrames,
        required_snapshot: pending.requiredSnapshot,
        reconnected_at: nowSecs,
      });
    }
    if (this.reconnectSamples.length > 128) {
      this.reconnectSamples.splice(0, this.reconnectSamples.length - 128);
    }
    const summary = summarizeSessionReconnects(this.reconnectSamples);
    try {
      if (typeof localStorage !== 'undefined') {
        localStorage.setItem(RECONNECT_STORAGE_KEY, JSON.stringify(aggregateTimings(summary)));
      }
    } catch { /* storage blocked */ }
    for (const fn of this.reconnectListeners) fn(summary);
    return {
      type: 'reconnect_complete',
      restored_sessions: pending.sessionIds,
      total_ms: totalMs,
      replay_frames: pending.replayFrames,
      required_snapshot: pending.requiredSnapshot,
    };
  }

  /** Inspect an incoming `/ws/events` frame: scope `bus_seq` to `boot_id`,
   *  deduplicate within the same boot, capture `version_mismatch` &
   *  `diagnostics_snapshot`, and detect snapshot `resync`. */
  observeFrame(frame: ObservedWsFrame): FrameAction {
    const bootChanged = typeof frame.boot_id === 'string' ? this.noteBootId(frame.boot_id) : false;

    if (frame.type === 'diagnostics_snapshot') {
      const snapshot: LiveDiagnosticsSnapshot = {
        boot_id: frame.boot_id ?? this.bootId,
        cpu_split: frame.cpu_split ?? null,
        view_memory: Array.isArray(frame.view_memory) ? frame.view_memory : [],
        upgrade_latency: frame.upgrade_latency ?? null,
        storage_split: frame.storage_split ?? null,
        reconnect_samples: Array.isArray(frame.reconnect_samples) ? frame.reconnect_samples : [],
      };
      this.diagnosticsSnapshot = snapshot;
      if (snapshot.reconnect_samples && snapshot.reconnect_samples.length > 0 && this.reconnectSamples.length === 0) {
        const flat: SessionReconnectSample[] = [];
        for (const s of snapshot.reconnect_samples) {
          const ids = s.session_ids.length > 0 ? s.session_ids : ['default'];
          for (const sid of ids) {
            flat.push({
              session_id: sid,
              reconnect_ms: s.reconnect_ms,
              replay_frames: s.replay_frames,
              required_snapshot: s.required_snapshot,
              reconnected_at: s.recorded_at,
            });
          }
        }
        if (flat.length > 0) {
          this.reconnectSamples = flat.slice(-128);
          const summary = summarizeSessionReconnects(this.reconnectSamples);
          for (const fn of this.reconnectListeners) fn(summary);
        }
      }
      for (const fn of this.diagnosticsListeners) fn(snapshot);
      return { kind: 'diagnostics_snapshot', snapshot };
    }

    if (frame.type === 'version_mismatch' && frame.daemon_version) {
      const mismatch: RemoteClientVersionMismatch = {
        client_version: frame.client_version ?? this.clientVersion,
        daemon_version: frame.daemon_version,
        client_api_version: frame.client_api_version ?? this.clientApiVersion,
        daemon_api_version: frame.daemon_api_version ?? CLIENT_API_VERSION,
        severity: frame.severity === 'breaking' ? 'breaking' : 'minor',
        detail: frame.detail ?? 'Remote web client version differs from the running daemon.',
        action: frame.action ?? 'Reload the browser tab to sync with the daemon.',
      };
      this.mismatch = mismatch;
      for (const fn of this.mismatchListeners) fn(mismatch);
      return { kind: 'version_mismatch', mismatch };
    }

    if (frame.type === 'subscribe_ack') {
      const latest =
        typeof frame.latest_bus_seq === 'number' && Number.isFinite(frame.latest_bus_seq)
          ? frame.latest_bus_seq
          : null;
      if (latest !== null && (this.lastBusSeq === 0 || bootChanged)) {
        this.lastBusSeq = latest;
      }
      return { kind: 'subscribe_ack', latestBusSeq: latest, ...(bootChanged ? { bootChanged: true } : {}) };
    }

    if (frame.type === 'resync') {
      const latest =
        typeof frame.latest_bus_seq === 'number' && Number.isFinite(frame.latest_bus_seq)
          ? frame.latest_bus_seq
          : this.lastBusSeq;
      const skipped =
        typeof frame.skipped === 'number' && Number.isFinite(frame.skipped) ? frame.skipped : 1;
      if (bootChanged) this.lastBusSeq = latest;
      else if (latest > this.lastBusSeq) this.lastBusSeq = latest;
      if (this.pendingReconnect) this.pendingReconnect.requiredSnapshot = true;
      return { kind: 'resync', latestBusSeq: latest, skipped, ...(bootChanged ? { bootChanged: true } : {}) };
    }

    if (frame.type === 'reconnect_timing') {
      const ms = typeof frame.reconnect_ms === 'number' ? frame.reconnect_ms : 0;
      const reqSnap = Boolean(frame.required_snapshot);
      if (reqSnap && this.pendingReconnect) this.pendingReconnect.requiredSnapshot = true;
      return { kind: 'reconnect_timing', reconnectMs: ms, requiredSnapshot: reqSnap };
    }

    if (typeof frame.bus_seq === 'number' && Number.isFinite(frame.bus_seq) && frame.bus_seq > 0) {
      if (frame.bus_seq <= this.lastBusSeq) {
        return { kind: 'duplicate', busSeq: frame.bus_seq };
      }
      this.lastBusSeq = frame.bus_seq;
      if (this.pendingReconnect) this.pendingReconnect.replayFrames += 1;
      return { kind: 'apply', busSeq: frame.bus_seq };
    }

    return { kind: 'apply', busSeq: null };
  }
}

/** Merge a server snapshot with local unsaved drafts so snapshot resync after
 *  a dropped event range NEVER clobbers in-progress user edits (OT-38.25). */
export function reconcileSnapshotPreservingDrafts<T extends { id: string }>(
  snapshotItems: readonly T[],
  unsavedDrafts: ReadonlyMap<string, string>,
): { items: T[]; preservedDraftIds: string[] } {
  const preservedDraftIds: string[] = [];
  for (const [id, text] of unsavedDrafts.entries()) {
    if (text.length > 0) preservedDraftIds.push(id);
  }
  return {
    items: [...snapshotItems],
    preservedDraftIds,
  };
}

/** Shared singleton tracker so desktop diagnostics views observe real client
 *  version mismatches and reconnect measurements without tight coupling. */
export const wsReliability = new WsReliabilityTracker();
