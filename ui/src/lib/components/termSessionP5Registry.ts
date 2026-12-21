// Shared per-session Pass 5 telemetry registry bridging Terminal.svelte
// (live PTY stream + WS control frames) and SessionView / SessionP5Bar.
//
// Pure TypeScript (no DOM/xterm/Svelte runes) so both the Svelte reactive
// wrapper (`modules/agents/sessionP5Store.svelte.ts`) and Node unit tests
// exercise the exact same state machine.
//
// Covers:
// - OT-05.12: live shell cwd for compiler diagnostic link resolution
// - OT-05.13: reactive OSC 7 shell cwd divergence per session
// - OT-05.14: trusted server-originated phone input activity trail
// - OT-05.15: build-scoped stay-awake state + build-exit callback hook
// - OT-05.18: per-session last completed command exit & output excerpt
// - OT-05.20: shell integration health vs healthy idle process
// - OT-05.24: silent prompt last-successful timestamp

import {
  ShellCwdTracker,
  ShellIntegrationHealthTracker,
  SilentShellPromptTracker,
  isShellProvider,
  redactSecrets,
  type ShellCwdStatus,
  type ShellIntegrationReport,
  type SilentShellPromptStatus,
} from './termShellTelemetry.ts';
import { CommandBoundaryIndex } from './termScrollbackOps.ts';
import type { WsTermInputTrailEntry } from './termProtocol.ts';

function normalizeCommandForMatch(cmd: string | null | undefined): string {
  return (cmd ?? '').trim().replace(/\s+/g, ' ').toLowerCase();
}

function isBuildLikeCommandName(cmd: string): boolean {
  return /\b(?:cargo|npm|pnpm|yarn|vite|tsc|webpack|esbuild|make|cmake|gradle|mvn|go\s+(?:build|test)|pytest|jest|vitest|ninja|bazel|docker\s+build|swift\s+(?:build|test)|xcodebuild)\b/i.test(
    cmd,
  );
}

function doesCompletionMatchBuildHold(
  hold: SessionStayAwakeRecord,
  completed: {
    command: string;
    blockId?: string | null;
    fingerprint?: string | null;
    atMs: number;
  },
): boolean {
  if (hold.mode !== 'until_build_exits') return false;
  if (hold.armedAtMs !== null && completed.atMs < hold.armedAtMs) return false;
  if (hold.commandBlockId) {
    if (completed.blockId && completed.blockId === hold.commandBlockId) return true;
    if (hold.commandFingerprint && completed.fingerprint === hold.commandFingerprint) return true;
    return false;
  }
  const holdNorm = normalizeCommandForMatch(hold.command);
  const doneNorm = normalizeCommandForMatch(completed.command);
  if (holdNorm && holdNorm !== 'current build') {
    if (!doneNorm) return false;
    return doneNorm === holdNorm || doneNorm.startsWith(`${holdNorm} `);
  }
  // Generic "Current build" hold without an explicit block binding: release
  // only when an actual build-like command finishes, never on unrelated shell
  // inspection commands (`ls`, `pwd`, `git status`, `echo`, etc.).
  return isBuildLikeCommandName(doneNorm);
}

export interface SessionLastExitRecord {
  sessionId: string;
  command: string;
  exitCode: number;
  rawOutput: string;
  cwd: string;
  finishedAtMs: number;
}

export interface SessionStayAwakeRecord {
  mode: 'off' | 'until_build_exits' | 'pinned';
  buildId: string | null;
  command: string | null;
  /** Bound command block ID (when armed while a foreground build block is active). */
  commandBlockId?: string | null;
  /** Bound command block fingerprint fallback across reconnects. */
  commandFingerprint?: string | null;
  armedAtMs: number | null;
  lastReleasedAtMs: number | null;
  lastBuildExitCode: number | null;
  badgeLabel: string | null;
}

export interface SessionInputOriginRecord {
  seq: number;
  sessionId: string;
  origin: 'desktop' | 'phone' | 'room' | 'agent';
  deviceLabel: string | null;
  byteCount: number;
  preview: string;
  timestampMs: number;
}

export class TermSessionP5Registry {
  readonly commandIndex = new CommandBoundaryIndex();
  private readonly cwdTracker = new ShellCwdTracker();
  private readonly healthBySession = new Map<string, ShellIntegrationHealthTracker>();
  private readonly shellEnabledBySession = new Map<string, boolean>();
  private readonly silentTracker: SilentShellPromptTracker;
  private readonly lastExitBySession = new Map<string, SessionLastExitRecord>();
  private readonly trailBySession = new Map<string, SessionInputOriginRecord[]>();
  private readonly trailSeqBySession = new Map<string, Set<number>>();
  private readonly stayAwakeBySession = new Map<string, SessionStayAwakeRecord>();
  private readonly listeners = new Set<() => void>();
  private readonly buildExitListeners = new Set<
    (sessionId: string, buildId: string | null, exitCode: number) => void
  >();
  private version = 0;

  constructor(silentThresholdMs = 30_000) {
    this.silentTracker = new SilentShellPromptTracker(silentThresholdMs);
  }

  get revision(): number {
    return this.version;
  }

  subscribe(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  onBuildExitRelease(
    fn: (sessionId: string, buildId: string | null, exitCode: number) => void,
  ): () => void {
    this.buildExitListeners.add(fn);
    return () => this.buildExitListeners.delete(fn);
  }

  private bump(): void {
    this.version++;
    for (const fn of this.listeners) fn();
  }

  // ── OT-05.12 & OT-05.13: Session root & live OSC 7 shell cwd ──────────────

  setSessionRoot(sessionId: string, rootCwd: string | null | undefined): void {
    if (!sessionId || !rootCwd) return;
    const before = this.cwdTracker.status(sessionId);
    this.cwdTracker.setSessionRoot(sessionId, rootCwd);
    const after = this.cwdTracker.status(sessionId);
    if (
      before?.rootCwd !== after?.rootCwd ||
      before?.currentCwd !== after?.currentCwd ||
      before?.kind !== after?.kind
    ) {
      this.bump();
    }
  }

  observeOsc7Output(sessionId: string, chunk: string): ShellCwdStatus | null {
    if (!sessionId || !chunk) return null;
    const status = this.cwdTracker.observeOutput(sessionId, chunk);
    if (status) this.bump();
    return status;
  }

  cwdStatus(sessionId: string): ShellCwdStatus | null {
    return this.cwdTracker.status(sessionId);
  }

  liveShellCwd(sessionId: string): string | null {
    return this.cwdTracker.status(sessionId)?.currentCwd ?? null;
  }

  // ── OT-05.20: Shell integration health ────────────────────────────────────

  private ensureHealth(sessionId: string): ShellIntegrationHealthTracker {
    let t = this.healthBySession.get(sessionId);
    if (!t) {
      t = new ShellIntegrationHealthTracker();
      this.healthBySession.set(sessionId, t);
    }
    return t;
  }

  setSessionProvider(sessionId: string, provider: string | null | undefined): void {
    if (!sessionId || !provider) return;
    const enabled = isShellProvider(provider);
    const prev = this.shellEnabledBySession.get(sessionId);
    this.shellEnabledBySession.set(sessionId, enabled);
    if (!enabled) {
      const hadHealth = this.healthBySession.delete(sessionId);
      if (hadHealth || prev !== enabled) this.bump();
    } else if (prev !== enabled) {
      this.bump();
    }
  }

  observeShellMarkers(sessionId: string, chunk: string): void {
    if (!sessionId || !chunk || !chunk.includes(']133;')) return;
    if (this.shellEnabledBySession.get(sessionId) === false) return;
    const tracker = this.ensureHealth(sessionId);
    const prev = tracker.report(false).health;
    tracker.observeOutput(chunk);
    const next = tracker.report(false).health;
    if (prev !== next) this.bump();
  }

  recordCommandSubmitted(sessionId: string): void {
    if (!sessionId) return;
    if (this.shellEnabledBySession.get(sessionId) === false) return;
    const tracker = this.ensureHealth(sessionId);
    tracker.onCommandSubmitted();
    this.bump();
  }

  shellHealth(sessionId: string, processIdle: boolean): ShellIntegrationReport | null {
    if (this.shellEnabledBySession.get(sessionId) === false) return null;
    const tracker = this.healthBySession.get(sessionId);
    if (!tracker) return null;
    return tracker.report(processIdle);
  }

  // ── OT-05.18 & OT-05.24 & OT-05.15: Completed commands & silent prompts ──

  recordCommandCompleted(opts: {
    sessionId: string;
    command: string;
    exitCode: number;
    rawOutput: string;
    cwd?: string | null;
    atMs?: number;
    isReplay?: boolean;
    blockId?: string | null;
    fingerprint?: string | null;
  }): void {
    const { sessionId, command, exitCode, rawOutput } = opts;
    if (!sessionId) return;
    const isReplay = opts.isReplay === true;
    const effectiveCwd = opts.cwd || this.liveShellCwd(sessionId) || '';

    // Historical snapshot replay must NEVER invent an exit timestamp, reset
    // silent-prompt tracking (OT-05.24), overwrite a known live exit, or
    // release an active build stay-awake hold (OT-05.15).
    if (isReplay) {
      if (!this.lastExitBySession.has(sessionId)) {
        this.lastExitBySession.set(sessionId, {
          sessionId,
          command,
          exitCode,
          rawOutput,
          cwd: effectiveCwd,
          finishedAtMs: opts.atMs ?? 0,
        });
        this.bump();
      }
      return;
    }

    const atMs = opts.atMs ?? Date.now();
    this.lastExitBySession.set(sessionId, {
      sessionId,
      command,
      exitCode,
      rawOutput,
      cwd: effectiveCwd,
      finishedAtMs: atMs,
    });
    this.silentTracker.recordPromptCompletion(sessionId, exitCode, atMs, command);

    // Release a build-scoped stay-awake hold ONLY when the matching build
    // actually exits — never on unrelated shell commands (OT-05.15).
    const hold = this.stayAwakeBySession.get(sessionId);
    if (
      hold &&
      doesCompletionMatchBuildHold(hold, {
        command,
        blockId: opts.blockId,
        fingerprint: opts.fingerprint,
        atMs,
      })
    ) {
      const releasedBuildId = hold.buildId;
      this.stayAwakeBySession.set(sessionId, {
        mode: 'off',
        buildId: null,
        command: null,
        commandBlockId: null,
        commandFingerprint: null,
        armedAtMs: null,
        lastReleasedAtMs: atMs,
        lastBuildExitCode: exitCode,
        badgeLabel: null,
      });
      for (const fn of this.buildExitListeners) {
        fn(sessionId, releasedBuildId, exitCode);
      }
    }
    this.bump();
  }

  recordOutputActivity(sessionId: string, atMs = Date.now()): void {
    if (!sessionId) return;
    this.silentTracker.recordOutputActivity(sessionId, atMs);
  }

  onSessionReconnect(sessionId: string): void {
    if (!sessionId) return;
    this.silentTracker.onReconnect(sessionId);
  }

  lastExit(sessionId: string): SessionLastExitRecord | null {
    const rec = this.lastExitBySession.get(sessionId);
    return rec ? { ...rec } : null;
  }

  silentPrompt(sessionId: string, nowMs = Date.now()): SilentShellPromptStatus {
    return this.silentTracker.status(sessionId, nowMs);
  }

  // ── OT-05.14: Trusted input activity trail (phone vs desktop) ─────────────

  recordServerInputTrail(entry: WsTermInputTrailEntry): boolean {
    if (!entry.session_id) return false;
    let seen = this.trailSeqBySession.get(entry.session_id);
    if (!seen) {
      seen = new Set();
      this.trailSeqBySession.set(entry.session_id, seen);
    }
    if (seen.has(entry.seq)) return false;
    seen.add(entry.seq);

    const safePreview = redactSecrets(entry.preview || '').text.trim().slice(0, 120);
    const stored: SessionInputOriginRecord = {
      seq: entry.seq,
      sessionId: entry.session_id,
      origin: entry.origin,
      deviceLabel: entry.device_label ?? (entry.origin === 'phone' ? 'Phone' : null),
      byteCount: entry.byte_count,
      preview: safePreview,
      timestampMs: entry.timestamp_ms,
    };
    let list = this.trailBySession.get(entry.session_id);
    if (!list) {
      list = [];
      this.trailBySession.set(entry.session_id, list);
    }
    list.push(stored);
    if (list.length > 100) list.shift();
    this.bump();
    return true;
  }

  applyServerInputTrail(entries: readonly WsTermInputTrailEntry[]): void {
    let changed = false;
    for (const e of entries) {
      if (this.recordServerInputTrail(e)) changed = true;
    }
    if (changed) this.bump();
  }

  latestPhoneEntry(sessionId: string): SessionInputOriginRecord | null {
    const list = this.trailBySession.get(sessionId);
    if (!list) return null;
    for (let i = list.length - 1; i >= 0; i--) {
      if (list[i].origin === 'phone') return { ...list[i] };
    }
    return null;
  }

  inputTrailEntries(sessionId: string): readonly SessionInputOriginRecord[] {
    return this.trailBySession.get(sessionId) ?? [];
  }

  // ── OT-05.15: Build-scoped stay-awake state ───────────────────────────────

  setStayAwakeState(sessionId: string, next: SessionStayAwakeRecord): void {
    if (!sessionId) return;
    const stored: SessionStayAwakeRecord = { ...next };
    if (stored.mode === 'until_build_exits' && !stored.commandBlockId) {
      const active = this.commandIndex.activeBlock(sessionId);
      if (active && active.running) {
        const holdNorm = normalizeCommandForMatch(stored.command);
        const activeNorm = normalizeCommandForMatch(active.command);
        if (
          !holdNorm ||
          holdNorm === 'current build' ||
          (activeNorm && (activeNorm === holdNorm || activeNorm.startsWith(`${holdNorm} `)))
        ) {
          stored.commandBlockId = active.id;
          stored.commandFingerprint = active.fingerprint;
          if ((!holdNorm || holdNorm === 'current build') && active.command) {
            stored.command = active.command;
          }
        }
      }
    }
    this.stayAwakeBySession.set(sessionId, stored);
    this.bump();
  }

  stayAwake(sessionId: string): SessionStayAwakeRecord {
    const rec = this.stayAwakeBySession.get(sessionId);
    if (rec) return { ...rec };
    return {
      mode: 'off',
      buildId: null,
      command: null,
      commandBlockId: null,
      commandFingerprint: null,
      armedAtMs: null,
      lastReleasedAtMs: null,
      lastBuildExitCode: null,
      badgeLabel: null,
    };
  }

  clearSession(sessionId: string): void {
    this.commandIndex.clear(sessionId);
    this.healthBySession.delete(sessionId);
    this.shellEnabledBySession.delete(sessionId);
    this.lastExitBySession.delete(sessionId);
    this.trailBySession.delete(sessionId);
    this.trailSeqBySession.delete(sessionId);
    this.stayAwakeBySession.delete(sessionId);
    this.bump();
  }
}

/** Shared runtime singleton connecting Terminal.svelte and Agents SessionView. */
export const termSessionP5 = new TermSessionP5Registry();
