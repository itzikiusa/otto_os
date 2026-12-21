// Per-terminal Pass 5 runtime controller wired into Terminal.svelte so
// Terminal.svelte stays compact while every P5 guardrail operates on the live
// WS / PTY stream (OT-05.02, OT-05.04, OT-05.05, OT-05.08, OT-05.09, OT-05.11,
// OT-05.12, OT-05.13, OT-05.14, OT-05.15, OT-05.17, OT-05.18, OT-05.19,
// OT-05.20, OT-05.23, OT-05.24, OT-05.26).

import {
  CommandBoundaryIndex,
  ScrollbackOverflowTracker,
  cleanCommandForCopy,
  stripAnsiControlSequences,
  type CommandBlock,
  type ScrollbackGapBannerModel,
} from './termScrollbackOps.ts';
import {
  BracketedPasteReconnectTracker,
  TerminalBellMuter,
  type BellMuterState,
  type BracketedPasteStatus,
  type PtyDimensionAuthorityView,
  type WriterReattachOffer,
} from './termRuntimeGuards.ts';
import {
  isShellProvider,
  parseCompilerDiagnostic,
  resolveDiagnosticTarget,
  type ResolvedDiagnosticTarget,
} from './termShellTelemetry.ts';
import type {
  WsTermInputTrailEntry,
  WsTermOverflowGap,
  WsTermWriterLease,
} from './termProtocol.ts';
import { termSessionP5, type TermSessionP5Registry } from './termSessionP5Registry.ts';
import type { PaneVisibility, TermOutputScheduler } from './termOutputScheduler.ts';

export interface TermP5ChromeSnapshot {
  gapBanner: ScrollbackGapBannerModel | null;
  ptyAuthority: PtyDimensionAuthorityView | null;
  writerOffer: WriterReattachOffer | null;
  bracketedPaste: BracketedPasteStatus | null;
  bellState: BellMuterState | null;
  commandBlocks: readonly CommandBlock[];
  writerReadOnly: boolean;
}

const textDecoder = new TextDecoder();

/** Detect whether a command string looks like an active build/test/watch task
 *  for hidden-pane build repaint throttling (OT-05.09). */
export function isBuildLikeCommand(cmd: string): boolean {
  return /\b(?:cargo|npm|pnpm|yarn|vite|tsc|webpack|esbuild|make|cmake|gradle|mvn|go\s+(?:build|test)|pytest|jest|vitest|ninja|bazel|docker\s+build)\b/i.test(
    cmd,
  );
}

/** Per-terminal instance coordinator for Pass 5 features. */
export class TermP5Bridge {
  private sessionId: string;
  private rootCwd: string;
  private readonly registry: TermSessionP5Registry;
  private readonly overflowTracker = new ScrollbackOverflowTracker();
  private readonly bpTracker = new BracketedPasteReconnectTracker();
  private readonly bellMuter = new TerminalBellMuter(1);
  private readonly onChange: (snap: TermP5ChromeSnapshot) => void;
  private readonly scheduler?: TermOutputScheduler;
  private readonly paneSchedId?: string;

  private ptyAuthority: PtyDimensionAuthorityView | null = null;
  private writerOffer: WriterReattachOffer | null = null;
  private writerReadOnly = false;
  private visibility: PaneVisibility = 'visible';
  private buildActive = false;
  private hadDisconnect = false;
  private isShellSession = true;
  private inAlternateScreen = false;
  private pendingKeyEchoes: Array<{ token: string; sentAtMs: number; recordedAtMs: number }> = [];

  private get commandIndex(): CommandBoundaryIndex {
    return this.registry.commandIndex;
  }

  constructor(opts: {
    sessionId: string;
    rootCwd?: string | null;
    provider?: string | null;
    isShell?: boolean;
    registry?: TermSessionP5Registry;
    scheduler?: TermOutputScheduler;
    paneSchedId?: string;
    onChange: (snap: TermP5ChromeSnapshot) => void;
  }) {
    this.sessionId = opts.sessionId;
    this.rootCwd = opts.rootCwd ?? '';
    this.registry = opts.registry ?? termSessionP5;
    this.scheduler = opts.scheduler;
    this.paneSchedId = opts.paneSchedId;
    this.onChange = opts.onChange;
    if (typeof opts.isShell === 'boolean') {
      this.isShellSession = opts.isShell;
      this.registry.setSessionProvider(this.sessionId, opts.isShell ? 'shell' : 'agent');
    } else if (opts.provider !== undefined && opts.provider !== null) {
      this.isShellSession = isShellProvider(opts.provider);
      this.registry.setSessionProvider(this.sessionId, opts.provider);
    }
    if (this.rootCwd) {
      this.registry.setSessionRoot(this.sessionId, this.rootCwd);
    }
  }

  /** Switch session identity when a Terminal component is reused across panes. */
  setSession(sessionId: string, rootCwd?: string | null, provider?: string | null): void {
    const changed = sessionId !== this.sessionId;
    this.sessionId = sessionId;
    if (rootCwd) {
      this.rootCwd = rootCwd;
      this.registry.setSessionRoot(sessionId, rootCwd);
    }
    if (provider !== undefined && provider !== null) {
      this.isShellSession = isShellProvider(provider);
      this.registry.setSessionProvider(sessionId, provider);
    }
    if (changed) {
      this.ptyAuthority = null;
      this.writerOffer = null;
      this.writerReadOnly = false;
      this.hadDisconnect = false;
      this.inAlternateScreen = false;
      this.pendingKeyEchoes = [];
      this.emit();
    }
  }

  get isWriterReadOnly(): boolean {
    return this.writerReadOnly;
  }

  // ── OT-05.02: Correlated keystroke echo timing ────────────────────────────

  /** Record a printable single-keystroke token for correlated echo timing. */
  noteUserKeystroke(data: string, nowMs: number): void {
    if (!data) return;
    // Detect command submission (Enter) for bell reset (OT-05.23) & shell health (OT-05.20).
    // Restrict missing-hook detection strictly to actual shell sessions outside
    // full-screen alternate-buffer TUIs so agent TUIs never trigger shell warnings.
    if (data.includes('\r') || data.includes('\n')) {
      this.bellMuter.onNextCommand();
      if (this.isShellSession && !this.inAlternateScreen) {
        this.registry.recordCommandSubmitted(this.sessionId);
      }
      this.emit();
    }
    // Correlate printable 1-char typing with its actual echoed character (OT-05.02).
    if (data.length === 1 && data >= ' ' && data <= '~') {
      if (this.pendingKeyEchoes.length >= 32) this.pendingKeyEchoes.shift();
      this.pendingKeyEchoes.push({ token: data, sentAtMs: nowMs, recordedAtMs: Date.now() });
    }
  }

  /** Check whether `chunkText` is a real PTY echo of the oldest pending typed
   *  keystroke(s) — strictly rejecting incidental stdout/status output that
   *  merely happens to contain the same letter (OT-05.02). */
  matchKeystrokeEcho(chunkText: string): number | null {
    if (this.pendingKeyEchoes.length === 0 || !chunkText) return null;
    const wallNow = Date.now();
    // Expire stale un-echoed keystrokes (e.g. password prompts with ECHO off).
    while (this.pendingKeyEchoes.length > 0 && wallNow - this.pendingKeyEchoes[0].recordedAtMs > 2000) {
      this.pendingKeyEchoes.shift();
    }
    if (this.pendingKeyEchoes.length === 0) return null;
    const plain = stripAnsiControlSequences(chunkText);
    // Reject empty, multiline, or long output bursts: a real single/coalesced
    // keystroke echo consists solely of the typed characters without CR/LF.
    if (!plain || plain.length > 32 || plain.includes('\r') || plain.includes('\n')) return null;

    // Match exact single token or exact contiguous prefix of pending typed tokens.
    if (plain.length > this.pendingKeyEchoes.length) return null;
    for (let i = 0; i < plain.length; i++) {
      if (plain[i] !== this.pendingKeyEchoes[i].token) return null;
    }
    const earliest = this.pendingKeyEchoes[0].sentAtMs;
    this.pendingKeyEchoes.splice(0, plain.length);
    return earliest;
  }

  private observeAlternateScreen(text: string): void {
    const enterRe = /\x1b\[\?(?:1049|1047|47)h/g;
    const exitRe = /\x1b\[\?(?:1049|1047|47)l/g;
    let lastEnter = -1;
    let lastExit = -1;
    let m: RegExpExecArray | null;
    while ((m = enterRe.exec(text)) !== null) lastEnter = m.index;
    while ((m = exitRe.exec(text)) !== null) lastExit = m.index;
    if (lastEnter > lastExit) this.inAlternateScreen = true;
    else if (lastExit > lastEnter) this.inAlternateScreen = false;
  }

  // ── Live PTY output & reconnect snapshot ingestion ────────────────────────

  /** Process one live PTY output binary frame across all P5 trackers. */
  onLiveOutput(bytes: Uint8Array, nowMs = Date.now()): {
    text: string;
    matchedKeystrokeAtMs: number | null;
  } {
    if (bytes.byteLength === 0) return { text: '', matchedKeystrokeAtMs: null };
    const text = textDecoder.decode(bytes, { stream: false });
    const matchedKeystrokeAtMs = this.matchKeystrokeEcho(text);

    // OT-05.20: Track alternate-screen TUI entry/exit inside shell sessions.
    if (text.includes('\x1b[?')) this.observeAlternateScreen(text);

    // OT-05.19: Track DEC ?2004 mode transitions live.
    this.bpTracker.observeOutput(text);

    // OT-05.13 & OT-05.12: Live OSC 7 cwd tracking.
    this.registry.observeOsc7Output(this.sessionId, text);

    // OT-05.20: Shell integration health (OSC 133).
    if (this.isShellSession) {
      this.registry.observeShellMarkers(this.sessionId, text);
    }

    // OT-05.24: Output activity resets silence timer.
    this.registry.recordOutputActivity(this.sessionId, nowMs);

    // OT-05.05, OT-05.18, OT-05.24, OT-05.15: Command boundaries & completions.
    const prevBlockCount = this.commandIndex.blocks(this.sessionId).length;
    const completed = this.commandIndex.ingest(this.sessionId, text, nowMs);
    const nextBlockCount = this.commandIndex.blocks(this.sessionId).length;

    // OT-05.23: Reset bell muting on new command boundary (OSC 133 B/C).
    if (text.includes(']133;B') || text.includes(']133;C')) {
      this.bellMuter.onNextCommand();
    }

    // Record completed commands into shared per-session registry.
    for (const block of completed) {
      if (block.exitCode !== null) {
        this.registry.recordCommandCompleted({
          sessionId: this.sessionId,
          command: block.command,
          exitCode: block.exitCode,
          rawOutput: block.outputLines.join('\n'),
          cwd: this.registry.liveShellCwd(this.sessionId) ?? this.rootCwd,
          atMs: block.finishedAtMs ?? nowMs,
          isReplay: false,
          blockId: block.id,
          fingerprint: block.fingerprint,
        });
      }
    }

    // OT-05.09: Update hidden-pane buildActive state automatically.
    const active = this.commandIndex.activeBlock(this.sessionId);
    const nextBuild =
      (!!active && (isBuildLikeCommand(active.command) || active.outputLines.length >= 20)) ||
      (bytes.byteLength >= 4096 && !matchedKeystrokeAtMs);
    if (nextBuild !== this.buildActive) {
      this.setBuildActive(nextBuild);
    }

    if (completed.length > 0 || nextBlockCount !== prevBlockCount) {
      this.emit();
    }
    return { text, matchedKeystrokeAtMs };
  }

  /** Process socket close / unexpected drop before reconnect (OT-05.19). */
  onDisconnect(): void {
    this.hadDisconnect = true;
    this.bpTracker.onDisconnect();
  }

  /** Process a reconnect / attach snapshot frame including any server-reported
   *  replay ring overflow gap (OT-05.04, OT-05.05, OT-05.19, OT-05.24). */
  onSnapshot(opts: {
    bytes: Uint8Array | null;
    overflowGap?: WsTermOverflowGap;
    nowMs?: number;
  }): void {
    const nowMs = opts.nowMs ?? Date.now();
    let changed = false;

    if (opts.overflowGap && opts.overflowGap.dropped_bytes > 0) {
      this.overflowTracker.recordOverflow({
        sessionId: this.sessionId,
        droppedBytes: opts.overflowGap.dropped_bytes,
        overflowCount: opts.overflowGap.overflow_count,
        reason: this.hadDisconnect ? 'reconnect_truncation' : 'replay_overflow',
        atMs: nowMs,
      });
      changed = true;
    }

    const text = opts.bytes?.byteLength ? textDecoder.decode(opts.bytes, { stream: false }) : '';
    const wasReconnect = this.hadDisconnect;
    if (wasReconnect) {
      const drifted = this.bpTracker.onReconnectSnapshot(text);
      this.hadDisconnect = false;
      this.registry.onSessionReconnect(this.sessionId);
      if (drifted) changed = true;
    } else if (text) {
      this.bpTracker.observeOutput(text);
    }

    if (text) {
      if (text.includes('\x1b[?')) this.observeAlternateScreen(text);
      this.registry.observeOsc7Output(this.sessionId, text);
      // On reconnect, historical startup OSC 133 markers replayed from the ring
      // must NOT wipe out an already-detected broken_integration status (OT-05.20).
      if (this.isShellSession && (!wasReconnect || this.registry.shellHealth(this.sessionId, false) === null)) {
        this.registry.observeShellMarkers(this.sessionId, text);
      }
      // Snapshot replay preserves known completion times on the shared index
      // and NEVER invents exit timestamps or releases stay-awake holds (OT-05.15, OT-05.24).
      const completed = this.commandIndex.ingestSnapshotReplay(this.sessionId, text, nowMs);
      for (const block of completed) {
        if (block.exitCode !== null) {
          this.registry.recordCommandCompleted({
            sessionId: this.sessionId,
            command: block.command,
            exitCode: block.exitCode,
            rawOutput: block.outputLines.join('\n'),
            cwd: this.registry.liveShellCwd(this.sessionId) ?? this.rootCwd,
            atMs: block.finishedAtMs ?? undefined,
            isReplay: true,
            blockId: block.id,
            fingerprint: block.fingerprint,
          });
        }
      }
      changed = true;
    }

    if (changed) this.emit();
  }

  // ── OT-05.04: Gap banner actions ──────────────────────────────────────────

  dismissGap(): void {
    this.overflowTracker.dismiss(this.sessionId);
    this.emit();
  }

  // ── OT-05.08: PTY dimension authority (independent of foreignGrid) ────────

  onAuthorityChange(view: PtyDimensionAuthorityView | null): void {
    this.ptyAuthority = view;
    this.emit();
  }

  // ── OT-05.09: Visibility & build state propagation to TermOutputScheduler ─

  setVisibility(visibility: PaneVisibility): void {
    this.visibility = visibility;
    if (this.scheduler && this.paneSchedId) {
      this.scheduler.setVisibility(this.paneSchedId, visibility);
    }
  }

  setBuildActive(active: boolean): void {
    this.buildActive = active;
    if (this.scheduler && this.paneSchedId) {
      this.scheduler.setBuildActive(this.paneSchedId, active);
    }
  }

  get currentVisibility(): PaneVisibility {
    return this.visibility;
  }

  get isBuildActive(): boolean {
    return this.buildActive;
  }

  // ── OT-05.14: Server-originated input trail frames ────────────────────────

  onInputOrigin(entry: WsTermInputTrailEntry): void {
    this.registry.recordServerInputTrail(entry);
  }

  onInputTrail(entries: readonly WsTermInputTrailEntry[]): void {
    this.registry.applyServerInputTrail(entries);
  }

  // ── OT-05.17: Single-writer reattach authority ────────────────────────────

  onWriterAuthority(frame: {
    mode: 'read_write' | 'offer_read_only';
    active_writer: WsTermWriterLease | null;
    allow_explicit_takeover: boolean;
  }): void {
    if (frame.mode === 'offer_read_only' && frame.active_writer) {
      this.writerReadOnly = true;
      this.writerOffer = {
        mode: 'offer_read_only',
        defaultReadOnly: true,
        activeWriter: {
          clientId: frame.active_writer.client_id,
          label: frame.active_writer.label,
          attachedAtMs: frame.active_writer.attached_at_ms,
        },
        canRequestWriteTakeover: frame.allow_explicit_takeover,
        headline: `Read-only attached · ${frame.active_writer.label} is writing`,
        detail: frame.allow_explicit_takeover
          ? 'Reattached read-only so you won’t interrupt or duplicate input. Take write control only when ready.'
          : 'Attached read-only while another client has write control.',
      };
    } else {
      this.writerReadOnly = false;
      this.writerOffer = null;
    }
    this.emit();
  }

  // ── OT-05.19: Bracketed paste status & acknowledge ────────────────────────

  bracketedPasteStatus(): BracketedPasteStatus {
    return this.bpTracker.status();
  }

  acknowledgeBracketedPaste(): void {
    this.bpTracker.acknowledgeChange();
    this.emit();
  }

  // ── OT-05.23: Bell muting gate ────────────────────────────────────────────

  /** Gate an xterm `onBell` callback. Returns `true` when the visual pulse
   *  should fire, `false` when repeated bells in the current command epoch
   *  are muted. */
  shouldAlertBell(): boolean {
    const alert = this.bellMuter.onBell();
    this.emit();
    return alert;
  }

  unmuteBell(): void {
    this.bellMuter.setPermanentlySilenced(false);
    this.bellMuter.onNextCommand();
    this.emit();
  }

  // ── OT-05.11: Clean command copy helper ───────────────────────────────────

  cleanCommand(raw: string): string {
    return cleanCommandForCopy(raw);
  }

  // ── OT-05.12: Compiler diagnostic resolution against worktree + shell cwd ─

  resolveDiagnosticLine(rawLine: string): ResolvedDiagnosticTarget | null {
    const diag = parseCompilerDiagnostic(rawLine);
    if (!diag || !this.rootCwd) return null;
    return resolveDiagnosticTarget(diag, {
      sessionId: this.sessionId,
      worktreeRoot: this.rootCwd,
      shellCwd: this.registry.liveShellCwd(this.sessionId),
    });
  }

  // ── Snapshot for TermP5Chrome ─────────────────────────────────────────────

  snapshot(): TermP5ChromeSnapshot {
    const gap = this.overflowTracker.bannerModel(this.sessionId, true);
    const bp = this.bpTracker.status();
    const bell = this.bellMuter.state();
    return {
      gapBanner: gap.visible ? gap : null,
      ptyAuthority: this.ptyAuthority,
      writerOffer: this.writerOffer,
      bracketedPaste: bp.changedDuringReconnect ? bp : null,
      bellState: bell.pillLabel ? bell : null,
      commandBlocks: [...this.commandIndex.blocks(this.sessionId)],
      writerReadOnly: this.writerReadOnly,
    };
  }

  private emit(): void {
    this.onChange(this.snapshot());
  }
}
