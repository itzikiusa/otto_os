// Pass 5 session operational guardrails:
// - OT-05.14: Mark input sent from the phone in the activity trail
// - OT-05.15: Let sessions stay awake only until the current build exits
// - OT-05.16: Preview affected tabs before changing an idle suspension policy
// - OT-05.17: Offer read-only reattachment when a session already has a writer
// - OT-05.25: Let users focus the last pane that requested input
//
// Pure TypeScript — zero DOM imports — wired into SessionP5Bar.svelte,
// IdlePolicyPreviewModal.svelte, SessionView.svelte, and Splits.svelte.

import { redactSecrets } from '../../lib/components/termShellTelemetry.ts';
import type { ActiveWriterInfo, WriterReattachOffer } from '../../lib/components/termRuntimeGuards.ts';

export type { ActiveWriterInfo, WriterReattachOffer };

// ── OT-05.14: Mark input sent from the phone in the activity trail ──────────

export type InputOrigin = 'desktop' | 'phone' | 'room' | 'agent';

export interface InputTrailEntry {
  seq: number;
  sessionId: string;
  origin: InputOrigin;
  deviceLabel: string | null;
  byteCount: number;
  preview: string;
  timestampMs: number;
}

const MAX_TRAIL_ENTRIES = 100;

/**
 * Per-session input activity trail that explicitly marks input sent from a
 * phone (`origin === 'phone'`) and deduplicates by `(sessionId, seq)` so
 * reconnects never repeat entries (OT-05.14).
 */
export class SessionInputTrail {
  private readonly bySession = new Map<string, InputTrailEntry[]>();
  private readonly seenSeq = new Map<string, Set<number>>();
  private readonly maxEntries: number;

  constructor(maxEntries = MAX_TRAIL_ENTRIES) {
    this.maxEntries = Math.max(1, maxEntries);
  }

  record(entry: Omit<InputTrailEntry, 'preview'> & { rawText: string }): InputTrailEntry | null {
    let seen = this.seenSeq.get(entry.sessionId);
    if (!seen) {
      seen = new Set();
      this.seenSeq.set(entry.sessionId, seen);
    }
    if (seen.has(entry.seq)) return null;
    seen.add(entry.seq);

    const safePreview = redactSecrets(entry.rawText)
      .text.replace(/\r?\n/g, ' ↵ ')
      .trim()
      .slice(0, 120);

    const stored: InputTrailEntry = {
      seq: entry.seq,
      sessionId: entry.sessionId,
      origin: entry.origin,
      deviceLabel: entry.deviceLabel ?? (entry.origin === 'phone' ? 'Phone' : null),
      byteCount: entry.byteCount,
      preview: safePreview,
      timestampMs: entry.timestampMs,
    };

    let list = this.bySession.get(entry.sessionId);
    if (!list) {
      list = [];
      this.bySession.set(entry.sessionId, list);
    }
    list.push(stored);
    if (list.length > this.maxEntries) {
      list.shift();
    }
    return { ...stored };
  }

  entries(sessionId: string): readonly InputTrailEntry[] {
    return this.bySession.get(sessionId) ?? [];
  }

  phoneEntries(sessionId: string): InputTrailEntry[] {
    return (this.bySession.get(sessionId) ?? []).filter((e) => e.origin === 'phone');
  }

  latestPhoneEntry(sessionId: string): InputTrailEntry | null {
    const phones = this.phoneEntries(sessionId);
    return phones.length > 0 ? { ...phones[phones.length - 1] } : null;
  }

  clear(sessionId: string): void {
    this.bySession.delete(sessionId);
    this.seenSeq.delete(sessionId);
  }
}

// ── OT-05.15: Stay awake only until the current build exits ─────────────────

export type StayAwakeScope =
  | { mode: 'off' }
  | { mode: 'until_build_exits'; buildId: string; command: string; armedAtMs: number }
  | { mode: 'pinned'; armedAtMs: number };

export interface StayAwakeSessionSnapshot {
  sessionId: string;
  scope: StayAwakeScope;
  keepsAwake: boolean;
  lastReleasedAtMs: number | null;
  lastBuildExitCode: number | null;
  badgeLabel: string | null;
}

/**
 * Manages scoped keep-awake holds per session so "Stay awake until build exits"
 * releases automatically as soon as the tracked build completes (OT-05.15).
 */
export class BuildStayAwakeController {
  private readonly states = new Map<
    string,
    {
      scope: StayAwakeScope;
      lastReleasedAtMs: number | null;
      lastBuildExitCode: number | null;
    }
  >();

  private ensure(sessionId: string) {
    let s = this.states.get(sessionId);
    if (!s) {
      s = { scope: { mode: 'off' }, lastReleasedAtMs: null, lastBuildExitCode: null };
      this.states.set(sessionId, s);
    }
    return s;
  }

  armUntilBuildExits(
    sessionId: string,
    opts: { buildId: string; command: string; nowMs?: number },
  ): StayAwakeSessionSnapshot {
    const s = this.ensure(sessionId);
    s.scope = {
      mode: 'until_build_exits',
      buildId: opts.buildId,
      command: opts.command.trim() || 'Current build',
      armedAtMs: opts.nowMs ?? Date.now(),
    };
    return this.snapshot(sessionId);
  }

  pin(sessionId: string, nowMs = Date.now()): StayAwakeSessionSnapshot {
    const s = this.ensure(sessionId);
    s.scope = { mode: 'pinned', armedAtMs: nowMs };
    return this.snapshot(sessionId);
  }

  clear(sessionId: string): StayAwakeSessionSnapshot {
    const s = this.ensure(sessionId);
    s.scope = { mode: 'off' };
    return this.snapshot(sessionId);
  }

  /** Notify that a build exited. Automatically releases `until_build_exits` when
   *  `buildId` matches (or is omitted), returning true if released. Never touches `pinned`. */
  onBuildExited(
    sessionId: string,
    opts: { buildId?: string; exitCode: number; nowMs?: number },
  ): boolean {
    const s = this.states.get(sessionId);
    if (!s || s.scope.mode !== 'until_build_exits') return false;
    if (opts.buildId && opts.buildId !== s.scope.buildId) return false;
    s.scope = { mode: 'off' };
    s.lastReleasedAtMs = opts.nowMs ?? Date.now();
    s.lastBuildExitCode = opts.exitCode;
    return true;
  }

  keepsAwake(sessionId: string): boolean {
    const s = this.states.get(sessionId);
    return !!s && s.scope.mode !== 'off';
  }

  snapshot(sessionId: string): StayAwakeSessionSnapshot {
    const s = this.ensure(sessionId);
    let badgeLabel: string | null = null;
    if (s.scope.mode === 'until_build_exits') {
      badgeLabel = 'Awake until build exits';
    } else if (s.scope.mode === 'pinned') {
      badgeLabel = 'Stay awake (pinned)';
    }
    return {
      sessionId,
      scope: { ...s.scope },
      keepsAwake: s.scope.mode !== 'off',
      lastReleasedAtMs: s.lastReleasedAtMs,
      lastBuildExitCode: s.lastBuildExitCode,
      badgeLabel,
    };
  }
}

export {
  previewIdlePolicyChange,
  type IdlePolicySpec,
  type IdlePolicyTabCandidate,
  type IdlePolicyImpactKind,
  type IdlePolicyTabImpact,
  type IdlePolicyChangePreview,
} from '../../lib/idlePolicyPreview.ts';

// ── OT-05.17: Offer read-only reattachment when a session already has a writer ─

/**
 * Determine safe reattach mode when a session may already have another active
 * writer (OT-05.17). Defaults to read-only observation so reconnect never
 * steals focus/size or duplicates commands; offers an explicit secondary
 * "Take write control" action when permitted.
 */
export function evaluateWriterReattach(opts: {
  activeWriter: ActiveWriterInfo | null;
  requesterClientId: string;
  requesterCanWrite: boolean;
}): WriterReattachOffer {
  const { activeWriter, requesterClientId, requesterCanWrite } = opts;
  if (!activeWriter || activeWriter.clientId === requesterClientId) {
    return {
      mode: 'read_write',
      defaultReadOnly: !requesterCanWrite,
      activeWriter: activeWriter ? { ...activeWriter } : null,
      canRequestWriteTakeover: false,
      headline: 'Connected with write access',
      detail: 'No other client holds write control for this session.',
    };
  }
  return {
    mode: 'offer_read_only',
    defaultReadOnly: true,
    activeWriter: { ...activeWriter },
    canRequestWriteTakeover: requesterCanWrite,
    headline: `Read-only attached · ${activeWriter.label} is writing`,
    detail: requesterCanWrite
      ? 'Reattached read-only so you won’t interrupt or duplicate input. Take write control only when ready.'
      : 'Attached read-only while another client has write control.',
  };
}

// ── OT-05.25: Focus the last pane that requested input ──────────────────────

export interface InputRequestRecord {
  paneKey: string;
  sessionId: string;
  sessionName: string;
  reason: string;
  requestedAtMs: number;
}

/**
 * Tracks panes/sessions that requested operator input (`needsYou` / approval /
 * prompt) in strict recency order so users can jump focus straight to the last
 * pane that requested input (OT-05.25).
 */
export class InputRequestFocusTracker {
  private readonly stack: InputRequestRecord[] = [];
  private readonly now: () => number;

  constructor(now: () => number = () => Date.now()) {
    this.now = now;
  }

  /** Record or bump a pane's input request to the top of the recency stack. */
  recordRequest(entry: Omit<InputRequestRecord, 'requestedAtMs'> & { requestedAtMs?: number }): void {
    const ts = entry.requestedAtMs ?? this.now();
    // Deduplicate by sessionId + paneKey and move to top.
    for (let i = this.stack.length - 1; i >= 0; i--) {
      if (this.stack[i].sessionId === entry.sessionId && this.stack[i].paneKey === entry.paneKey) {
        this.stack.splice(i, 1);
      }
    }
    this.stack.push({
      paneKey: entry.paneKey,
      sessionId: entry.sessionId,
      sessionName: entry.sessionName,
      reason: entry.reason,
      requestedAtMs: ts,
    });
  }

  /** Synchronize currently waiting panes in place WITHOUT re-ordering already
   *  pending requests on rerender or reconnect (OT-05.25).
   *  - Existing waiting sessions keep their exact arrival order (updating paneKey/name if remounted).
   *  - Only newly-waiting sessions are appended to the top of the recency stack.
   *  - Sessions no longer in `waiting` are resolved and removed. */
  syncWaitingPanes(
    waiting: readonly (Omit<InputRequestRecord, 'requestedAtMs'> & { requestedAtMs?: number })[],
  ): void {
    const waitingBySession = new Map<
      string,
      Omit<InputRequestRecord, 'requestedAtMs'> & { requestedAtMs?: number }
    >();
    for (const item of waiting) {
      if (!waitingBySession.has(item.sessionId)) {
        waitingBySession.set(item.sessionId, item);
      }
    }

    // Remove sessions that are no longer waiting and update paneKey/name in place
    // for already-waiting sessions so their original arrival order is preserved.
    for (let i = this.stack.length - 1; i >= 0; i--) {
      const existing = this.stack[i];
      const live = waitingBySession.get(existing.sessionId);
      if (!live) {
        this.stack.splice(i, 1);
      } else {
        existing.paneKey = live.paneKey;
        existing.sessionName = live.sessionName;
        existing.reason = live.reason;
      }
    }

    // Append ONLY newly-waiting sessions in arrival order.
    const existingIds = new Set(this.stack.map((r) => r.sessionId));
    for (const item of waiting) {
      if (existingIds.has(item.sessionId)) continue;
      existingIds.add(item.sessionId);
      this.stack.push({
        paneKey: item.paneKey,
        sessionId: item.sessionId,
        sessionName: item.sessionName,
        reason: item.reason,
        requestedAtMs: item.requestedAtMs ?? this.now(),
      });
    }
  }

  /** Mark a session's input request resolved (user replied / approved). */
  resolveSession(sessionId: string): void {
    for (let i = this.stack.length - 1; i >= 0; i--) {
      if (this.stack[i].sessionId === sessionId) {
        this.stack.splice(i, 1);
      }
    }
  }

  /** Return the most recent pane requesting input among `mountedPaneKeys` (or any
   *  when `mountedPaneKeys` is omitted). Optionally skips `excludePaneKey` when
   *  the user is already focused on another pane and wants to jump. */
  lastRequestingPane(opts?: {
    mountedPaneKeys?: ReadonlySet<string>;
    mountedSessionIds?: ReadonlySet<string>;
    excludePaneKey?: string | null;
  }): InputRequestRecord | null {
    for (let i = this.stack.length - 1; i >= 0; i--) {
      const rec = this.stack[i];
      if (opts?.excludePaneKey && rec.paneKey === opts.excludePaneKey) continue;
      if (opts?.mountedPaneKeys && !opts.mountedPaneKeys.has(rec.paneKey)) {
        if (!opts.mountedSessionIds || !opts.mountedSessionIds.has(rec.sessionId)) continue;
      }
      return { ...rec };
    }
    // If the only waiting pane is the excluded one, still return it so focus stays exact.
    if (opts?.excludePaneKey) {
      for (let i = this.stack.length - 1; i >= 0; i--) {
        const rec = this.stack[i];
        if (opts.mountedPaneKeys && !opts.mountedPaneKeys.has(rec.paneKey)) {
          if (!opts.mountedSessionIds || !opts.mountedSessionIds.has(rec.sessionId)) continue;
        }
        return { ...rec };
      }
    }
    return null;
  }

  pendingRequests(): readonly InputRequestRecord[] {
    return this.stack.map((r) => ({ ...r }));
  }

  get pendingCount(): number {
    return this.stack.length;
  }

  clear(): void {
    this.stack.length = 0;
  }
}

/** Shared runtime singletons used by SessionView / Splits / SessionP5Bar. */
export const sessionInputTrail = new SessionInputTrail();
export const buildStayAwake = new BuildStayAwakeController();
export const inputRequestFocus = new InputRequestFocusTracker();
