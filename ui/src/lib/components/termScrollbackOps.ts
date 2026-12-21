// Pass 5 scrollback overflow gap tracking (OT-05.04), command-boundary &
// exit-status search (OT-05.05), and clean command copy stripping prompts &
// ANSI escape codes (OT-05.11).
//
// Pure TypeScript with zero DOM/xterm dependencies so every edge case runs
// deterministically under Node and wires cleanly into Terminal.svelte /
// TermP5Chrome.svelte.

/** Structured scrollback overflow gap record (OT-05.04). */
export interface ScrollbackOverflowGap {
  sessionId: string;
  droppedBytes: number;
  estimatedDroppedLines: number;
  overflowCount: number;
  reason: 'replay_overflow' | 'ring_eviction' | 'reconnect_truncation';
  detectedAtMs: number;
  /** True once the user explicitly dismissed this gap banner (re-opens if more bytes drop). */
  dismissed: boolean;
}

export interface ScrollbackGapBannerModel {
  visible: boolean;
  headline: string;
  detail: string;
  droppedBytes: number;
  estimatedDroppedLines: number;
  canReloadHistory: boolean;
}

const BYTES_PER_ESTIMATED_LINE = 64;

/** Format a byte count concisely for terminal status strips. */
export function formatCompactBytes(bytes: number): string {
  if (bytes < 1024) return `${Math.max(0, Math.round(bytes))} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

/**
 * Tracks replay / ring-buffer scrollback overflow gaps independently per
 * session (OT-05.04). Reconnects update the monotonic dropped-byte watermark
 * without ever duplicating commands or bleeding state across panes.
 */
export class ScrollbackOverflowTracker {
  private readonly gaps = new Map<string, ScrollbackOverflowGap>();
  private readonly now: () => number;

  constructor(now: () => number = () => Date.now()) {
    this.now = now;
  }

  /** Record overflow reported by daemon ring metadata or snapshot byte jump. */
  recordOverflow(opts: {
    sessionId: string;
    droppedBytes: number;
    overflowCount?: number;
    estimatedDroppedLines?: number;
    reason?: ScrollbackOverflowGap['reason'];
    atMs?: number;
  }): ScrollbackOverflowGap | null {
    if (!opts.sessionId || opts.droppedBytes <= 0) return null;
    const prev = this.gaps.get(opts.sessionId);
    const totalDropped = prev ? Math.max(prev.droppedBytes, opts.droppedBytes) : opts.droppedBytes;
    const grew = !prev || totalDropped > prev.droppedBytes;
    const estLines =
      opts.estimatedDroppedLines ??
      Math.max(1, Math.round(totalDropped / BYTES_PER_ESTIMATED_LINE));
    const next: ScrollbackOverflowGap = {
      sessionId: opts.sessionId,
      droppedBytes: totalDropped,
      estimatedDroppedLines: estLines,
      overflowCount: Math.max(opts.overflowCount ?? (prev ? prev.overflowCount + 1 : 1), 1),
      reason: opts.reason ?? 'replay_overflow',
      detectedAtMs: grew ? (opts.atMs ?? this.now()) : (prev?.detectedAtMs ?? this.now()),
      dismissed: grew ? false : (prev?.dismissed ?? false),
    };
    this.gaps.set(opts.sessionId, next);
    return { ...next };
  }

  /** Record incremental overflow when a reconnect replay truncates older history. */
  recordReconnectTruncation(
    sessionId: string,
    previousTotalBytes: number,
    replayedStartByteOffset: number,
    atMs = this.now(),
  ): ScrollbackOverflowGap | null {
    const gapBytes = Math.max(0, replayedStartByteOffset - previousTotalBytes);
    if (gapBytes <= 0) return null;
    const prev = this.gaps.get(sessionId);
    return this.recordOverflow({
      sessionId,
      droppedBytes: (prev?.droppedBytes ?? 0) + gapBytes,
      overflowCount: (prev?.overflowCount ?? 0) + 1,
      reason: 'reconnect_truncation',
      atMs,
    });
  }

  getGap(sessionId: string): ScrollbackOverflowGap | null {
    const g = this.gaps.get(sessionId);
    return g ? { ...g } : null;
  }

  dismiss(sessionId: string): void {
    const g = this.gaps.get(sessionId);
    if (g) this.gaps.set(sessionId, { ...g, dismissed: true });
  }

  clear(sessionId: string): void {
    this.gaps.delete(sessionId);
  }

  bannerModel(sessionId: string, canReloadHistory = true): ScrollbackGapBannerModel {
    const g = this.gaps.get(sessionId);
    if (!g || g.dismissed || g.droppedBytes <= 0) {
      return {
        visible: false,
        headline: '',
        detail: '',
        droppedBytes: 0,
        estimatedDroppedLines: 0,
        canReloadHistory: false,
      };
    }
    const reasonText =
      g.reason === 'reconnect_truncation'
        ? 'Output exceeded the replay buffer while disconnected'
        : 'Replay buffer overflowed older scrollback';
    return {
      visible: true,
      headline: `Scrollback gap · ~${g.estimatedDroppedLines} lines omitted (${formatCompactBytes(g.droppedBytes)})`,
      detail: `${reasonText}. Commands were not replayed.`,
      droppedBytes: g.droppedBytes,
      estimatedDroppedLines: g.estimatedDroppedLines,
      canReloadHistory,
    };
  }
}

// ── OT-05.11: Clean command copy (strip prompts & ANSI/OSC escape codes) ────

/** Strip ANSI CSI, OSC (including OSC 8 / 133 / 7), DCS, and C0/C1 escapes. */
export function stripAnsiControlSequences(raw: string): string {
  if (!raw) return '';
  return raw
    // OSC sequences terminated by BEL or ST (ESC \)
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
    // DCS / SOS / PM / APC strings terminated by ST
    .replace(/\x1b[PX^_][\s\S]*?(?:\x1b\\|$)/g, '')
    // CSI sequences
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '')
    // Single-char ESC sequences (charset, keypad, etc.)
    .replace(/\x1b[@-Z\\-_]/g, '')
    // Remaining C0 control chars except \n and \t (\r normalized later)
    .replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g, '');
}

// Leading shell prompt patterns matched conservatively at the start of line 0.
const LEADING_PROMPT_PATTERNS: RegExp[] = [
  // PowerShell: `PS C:\Users\me\repo> `
  /^PS\s+[A-Za-z]:\\[^>]*>\s+/,
  // Oh-My-Zsh / Starship arrows: `➜  project git:(main) ✗ ` or `❯ `
  /^(?:➜|❯|λ|▶)\s+(?:[^\s]+\s+(?:git:\([^)]+\)\s*(?:[✗✘✓✔*+!?]\s*)?)?)?/,
  // Optional virtualenv/conda prefix + user@host:path[$%#]
  /^(?:\([^)]+\)\s+)?[A-Za-z0-9._-]+@[A-Za-z0-9._-]+(?::[^\s$%#]*)?\s*[$%#]\s+/,
  // Optional virtualenv + short dir + prompt char: `(venv) repo $ ` or `~/src % `
  /^(?:\([^)]+\)\s+)?(?:[~./A-Za-z0-9_-]+\s+)?[$%#❯➜]\s+/,
];

// Continuation prompts on subsequent lines of a multiline command.
const CONTINUATION_PROMPT_RE = /^(?:(?:d?quote|cmdsubst|pipe|heredoc|bquote|for|if|while|then|else)>|[>.]{1,3}|\|)\s/;

export interface CleanCommandOptions {
  /** Keep multiline continuation lines (default true). */
  preserveMultiline?: boolean;
  /** Strip trailing blank lines (default true). */
  trimTrailingBlankLines?: boolean;
}

/**
 * Clean a copied terminal command by removing ANSI/OSC escape sequences,
 * leading shell prompts, and multiline continuation prompts while preserving
 * the exact executable command text (OT-05.11).
 */
export function cleanCommandForCopy(raw: string, opts: CleanCommandOptions = {}): string {
  const preserveMultiline = opts.preserveMultiline ?? true;
  const trimTrailingBlankLines = opts.trimTrailingBlankLines ?? true;
  if (!raw) return '';

  const normalized = stripAnsiControlSequences(raw).replace(/\r\n/g, '\n').replace(/\r/g, '\n');
  const rawLines = normalized.split('\n');

  // Drop leading completely empty lines so prompt detection inspects the first command line.
  while (rawLines.length > 0 && rawLines[0].trim() === '') {
    rawLines.shift();
  }
  if (rawLines.length === 0) return '';

  const cleaned: string[] = [];
  for (let i = 0; i < rawLines.length; i++) {
    let line = rawLines[i];
    if (i === 0) {
      let stripped = line;
      for (const re of LEADING_PROMPT_PATTERNS) {
        const next = stripped.replace(re, '');
        if (next !== stripped) {
          stripped = next;
          break;
        }
      }
      cleaned.push(stripped.trimEnd());
    } else {
      if (!preserveMultiline) break;
      // Stop if we hit a brand-new standalone prompt line after command content
      // unless the previous line ended with a shell continuation (`\`, `|`, `&&`, `||`).
      const prevLine = cleaned[cleaned.length - 1] ?? '';
      const continuesPrev = /(?:\\|\|\||&&|\|)\s*$/.test(prevLine);
      if (!continuesPrev && LEADING_PROMPT_PATTERNS.some((re) => re.test(line))) {
        let nextCmd = line;
        for (const re of LEADING_PROMPT_PATTERNS) {
          const s = nextCmd.replace(re, '');
          if (s !== nextCmd) {
            nextCmd = s;
            break;
          }
        }
        if (nextCmd.trim() === '') break;
        cleaned.push(nextCmd.trimEnd());
      } else {
        line = line.replace(CONTINUATION_PROMPT_RE, '');
        cleaned.push(line.trimEnd());
      }
    }
  }

  if (trimTrailingBlankLines) {
    while (cleaned.length > 0 && cleaned[cleaned.length - 1].trim() === '') {
      cleaned.pop();
    }
  }
  return cleaned.join('\n').trimStart();
}

// ── OT-05.05: Search output by command boundary and exit status ─────────────

export type ExitStatusFilter = 'all' | 'succeeded' | 'failed' | 'running' | { code: number };

export interface CommandBlock {
  id: string;
  sessionId: string;
  command: string;
  startLine: number;
  endLine: number;
  /** `null` while the command is still running or exited without reporting a code. */
  exitCode: number | null;
  running: boolean;
  startedAtMs: number;
  finishedAtMs: number | null;
  outputLines: string[];
  /** Stable fingerprint preventing duplicate blocks across reconnect snapshots. */
  fingerprint: string;
}

export interface CommandSearchFilter {
  query?: string;
  regex?: boolean;
  caseSensitive?: boolean;
  scope?: 'all' | 'command' | 'output';
  exitStatus?: ExitStatusFilter;
}

export interface CommandSearchHit {
  block: CommandBlock;
  matchedInCommand: boolean;
  matchedOutputLines: { lineOffset: number; absoluteLine: number; text: string }[];
}

// Matches OSC 133 markers: `\x1b]133;A\x07`, `\x1b]133;B\x1b\\`, `\x1b]133;C\x07`, `\x1b]133;D;0\x07`.
const OSC_133_EXACT_RE = /^\x1b\]133;([ABCD])(?:;([^;\x07\x1b]*))?(?:\x07|\x1b\\)$/;

interface SessionStreamState {
  pendingEsc: string;
  lastWasCR: boolean;
  phase: 'idle' | 'command' | 'output';
  sawB: boolean;
  cmdBuf: string;
  cmdStartLine: number;
  outLineBuf: string;
  lineNo: number;
  replayingExisting: CommandBlock | null;
}

function createStreamState(): SessionStreamState {
  return {
    pendingEsc: '',
    lastWasCR: false,
    phase: 'idle',
    sawB: false,
    cmdBuf: '',
    cmdStartLine: 0,
    outLineBuf: '',
    lineNo: 0,
    replayingExisting: null,
  };
}

/**
 * Indexes terminal output into command blocks separated by OSC 133 boundaries
 * per session, retaining incomplete lines and escape sequences across frames
 * and preserving visible text surrounding markers (OT-05.05, OT-05.18, OT-05.24).
 */
export class CommandBoundaryIndex {
  private readonly blocksBySession = new Map<string, CommandBlock[]>();
  private readonly fingerprintsBySession = new Map<string, Set<string>>();
  private readonly activeBySession = new Map<string, CommandBlock>();
  private readonly streamBySession = new Map<string, SessionStreamState>();
  private readonly now: () => number;
  private nextId = 1;

  constructor(now: () => number = () => Date.now()) {
    this.now = now;
  }

  private ensureStream(sessionId: string): SessionStreamState {
    let st = this.streamBySession.get(sessionId);
    if (!st) {
      st = createStreamState();
      this.streamBySession.set(sessionId, st);
    }
    return st;
  }

  /** Ingest raw PTY stream text (containing OSC 133 markers and/or output lines).
   *  Retains incomplete lines and split escape sequences per session across
   *  arbitrary frame boundaries (OT-05.05), preserves visible text on the same
   *  line as markers (OT-05.18), and deduplicates raw reconnect snapshots without
   *  inventing exit timestamps for historical output (OT-05.24).
   *  Returns any command blocks completed (`OSC 133;D`) during this chunk. */
  ingest(
    sessionId: string,
    chunk: string,
    atMs = this.now(),
    opts?: { isReplay?: boolean },
  ): CommandBlock[] {
    if (!sessionId || !chunk) return [];
    let blocks = this.blocksBySession.get(sessionId);
    if (!blocks) {
      blocks = [];
      this.blocksBySession.set(sessionId, blocks);
    }
    let fps = this.fingerprintsBySession.get(sessionId);
    if (!fps) {
      fps = new Set();
      this.fingerprintsBySession.set(sessionId, fps);
    }

    const isReplay = opts?.isReplay === true;
    const st = this.ensureStream(sessionId);
    if (isReplay) {
      st.pendingEsc = '';
      st.lastWasCR = false;
      st.phase = 'idle';
      st.sawB = false;
      st.cmdBuf = '';
      st.cmdStartLine = 0;
      st.outLineBuf = '';
      st.lineNo = 0;
      st.replayingExisting = null;
      this.activeBySession.delete(sessionId);
    }

    const completed: CommandBlock[] = [];
    const matchedBlockIds = isReplay ? new Set<string>() : null;

    const finalizeOrCreateBlock = (cleanCmd: string, startLine: number): CommandBlock => {
      const fp = `${sessionId}:${startLine}:${cleanCmd}`;
      if (!isReplay) {
        const currentActive = this.activeBySession.get(sessionId);
        if (currentActive && currentActive.running) {
          if (cleanCmd) {
            fps!.delete(currentActive.fingerprint);
            currentActive.command = cleanCmd;
            currentActive.fingerprint = fp;
            fps!.add(fp);
          }
          return currentActive;
        }
      } else {
        const currentActive = this.activeBySession.get(sessionId);
        if (
          currentActive &&
          (currentActive === st.replayingExisting ||
            (currentActive.running && matchedBlockIds!.has(currentActive.id)))
        ) {
          return currentActive;
        }
        const existingByFp = blocks!.find(
          (b) => b.fingerprint === fp && !matchedBlockIds!.has(b.id),
        );
        const existingByReplay =
          existingByFp ??
          (cleanCmd
            ? blocks!.find((b) => b.command === cleanCmd && !matchedBlockIds!.has(b.id))
            : undefined);
        if (existingByReplay) {
          matchedBlockIds!.add(existingByReplay.id);
          existingByReplay.startLine = startLine;
          st.replayingExisting = existingByReplay;
          this.activeBySession.set(sessionId, existingByReplay);
          return existingByReplay;
        }
      }

      st.replayingExisting = null;
      const block: CommandBlock = {
        id: `cmd-${this.nextId++}`,
        sessionId,
        command: cleanCmd,
        startLine,
        endLine: startLine,
        exitCode: null,
        running: true,
        startedAtMs: atMs,
        finishedAtMs: null,
        outputLines: [],
        fingerprint: fp,
      };
      fps!.add(fp);
      matchedBlockIds?.add(block.id);
      blocks!.push(block);
      this.activeBySession.set(sessionId, block);
      return block;
    };

    const flushOutputLine = (lineText: string, advanceLine: boolean): void => {
      const active = this.activeBySession.get(sessionId);
      if (active && active !== st.replayingExisting) {
        if (!st.sawB && !active.command && lineText.trim() !== '') {
          active.command = cleanCommandForCopy(lineText);
        } else {
          active.outputLines.push(lineText);
        }
        active.endLine = Math.max(active.endLine, st.lineNo);
      }
      if (advanceLine) {
        st.lineNo++;
        if (active && active !== st.replayingExisting) {
          active.endLine = Math.max(active.endLine, st.lineNo);
        }
      }
    };

    const emitPlainText = (text: string): void => {
      if (!text) return;
      for (let i = 0; i < text.length; i++) {
        const ch = text[i];
        if (ch === '\r') {
          st.lastWasCR = true;
          if (st.phase === 'output') {
            flushOutputLine(st.outLineBuf, true);
            st.outLineBuf = '';
          } else if (st.phase === 'command' && st.cmdBuf.trim().length > 0) {
            // Newline after command text ends the command line even if the shell
            // omitted an explicit OSC 133;C marker before output lines.
            finalizeOrCreateBlock(cleanCommandForCopy(st.cmdBuf), st.cmdStartLine);
            st.phase = 'output';
            st.outLineBuf = '';
            st.lineNo++;
          } else {
            st.lineNo++;
          }
          continue;
        }
        if (ch === '\n') {
          if (st.lastWasCR) {
            st.lastWasCR = false;
            continue;
          }
          if (st.phase === 'output') {
            flushOutputLine(st.outLineBuf, true);
            st.outLineBuf = '';
          } else if (st.phase === 'command' && st.cmdBuf.trim().length > 0) {
            finalizeOrCreateBlock(cleanCommandForCopy(st.cmdBuf), st.cmdStartLine);
            st.phase = 'output';
            st.outLineBuf = '';
            st.lineNo++;
          } else {
            st.lineNo++;
          }
          continue;
        }
        st.lastWasCR = false;
        const code = ch.charCodeAt(0);
        if (code < 0x20 && code !== 0x09) continue;

        if (st.phase === 'command') {
          st.cmdBuf += ch;
          const active = this.activeBySession.get(sessionId);
          if (!isReplay && active && active.running && active !== st.replayingExisting) {
            active.command = cleanCommandForCopy(st.cmdBuf);
          }
        } else if (st.phase === 'output') {
          st.outLineBuf += ch;
        }
      }
    };

    const handleOsc133 = (kind: string, arg: string | undefined): void => {
      if (kind === 'A') {
        if (st.phase === 'command' && !st.cmdBuf.trim()) {
          st.phase = 'idle';
        }
        return;
      }
      if (kind === 'B') {
        st.phase = 'command';
        st.sawB = true;
        st.cmdBuf = '';
        st.cmdStartLine = st.lineNo;
        st.outLineBuf = '';
        st.replayingExisting = null;
        this.activeBySession.delete(sessionId);
        if (!isReplay) {
          finalizeOrCreateBlock('', st.cmdStartLine);
        }
        return;
      }
      if (kind === 'C') {
        const cleanCmd = cleanCommandForCopy(st.cmdBuf);
        const startLine = st.sawB ? st.cmdStartLine : st.lineNo;
        finalizeOrCreateBlock(cleanCmd, startLine);
        st.phase = 'output';
        st.outLineBuf = '';
        return;
      }
      if (kind === 'D') {
        if (st.phase === 'output' && st.outLineBuf.length > 0) {
          flushOutputLine(st.outLineBuf, false);
          st.outLineBuf = '';
        }
        let active = this.activeBySession.get(sessionId);
        if (!active && st.sawB && st.cmdBuf.trim()) {
          active = finalizeOrCreateBlock(cleanCommandForCopy(st.cmdBuf), st.cmdStartLine);
        }
        if (active) {
          const parsed = arg !== undefined && arg !== '' ? Number.parseInt(arg, 10) : 0;
          const code = Number.isFinite(parsed) ? parsed : 0;
          const wasRunning = active.running;
          const matchedExisting = active === st.replayingExisting;
          active.exitCode = code;
          active.running = false;
          // Preserve known completion timestamps on replay; NEVER invent `nowMs`
          // for historical snapshot output (OT-05.24).
          if (!isReplay) {
            active.finishedAtMs = active.finishedAtMs ?? atMs;
          }
          active.endLine = Math.max(active.endLine, st.lineNo);
          this.activeBySession.delete(sessionId);
          st.replayingExisting = null;
          st.phase = 'idle';
          st.sawB = false;
          st.cmdBuf = '';
          st.outLineBuf = '';
          if (wasRunning && !matchedExisting) {
            completed.push(active);
          }
        } else {
          st.phase = 'idle';
          st.sawB = false;
          st.cmdBuf = '';
          st.outLineBuf = '';
        }
      }
    };

    const input = st.pendingEsc ? st.pendingEsc + chunk : chunk;
    st.pendingEsc = '';

    let pos = 0;
    while (pos < input.length) {
      const escIdx = input.indexOf('\x1b', pos);
      if (escIdx < 0) {
        emitPlainText(input.slice(pos));
        break;
      }
      if (escIdx > pos) {
        emitPlainText(input.slice(pos, escIdx));
      }

      // Incomplete lone ESC at end of chunk: retain across frame boundary.
      if (escIdx + 1 >= input.length) {
        st.pendingEsc = input.slice(escIdx);
        break;
      }

      const nextCh = input[escIdx + 1];
      if (nextCh === ']') {
        // OSC sequence: terminated by BEL (\x07) or ST (\x1b\\).
        let endIdx = -1;
        for (let k = escIdx + 2; k < input.length; k++) {
          if (input[k] === '\x07') {
            endIdx = k + 1;
            break;
          }
          if (input[k] === '\x1b') {
            if (k + 1 >= input.length) {
              // Possible split ST (\x1b followed by \\ in next frame).
              endIdx = -2;
              break;
            }
            if (input[k + 1] === '\\') {
              endIdx = k + 2;
              break;
            }
          }
        }
        if (endIdx < 0) {
          // Incomplete OSC split across frames — retain if bounded & single-line.
          const tail = input.slice(escIdx);
          if (tail.length < 512 && !tail.includes('\n')) {
            st.pendingEsc = tail;
            break;
          }
          pos = escIdx + 2;
          continue;
        }
        const seq = input.slice(escIdx, endIdx);
        const m = OSC_133_EXACT_RE.exec(seq);
        if (m) {
          handleOsc133(m[1], m[2]);
        }
        pos = endIdx;
        continue;
      }

      if (nextCh === '[') {
        // CSI sequence: ends with final byte in 0x40..0x7E.
        let endIdx = -1;
        for (let k = escIdx + 2; k < input.length; k++) {
          const code = input.charCodeAt(k);
          if (code >= 0x40 && code <= 0x7e) {
            endIdx = k + 1;
            break;
          }
        }
        if (endIdx < 0) {
          const tail = input.slice(escIdx);
          if (tail.length < 64) {
            st.pendingEsc = tail;
            break;
          }
          pos = escIdx + 2;
          continue;
        }
        pos = endIdx;
        continue;
      }

      // 2-byte ESC sequence (e.g. ESC =, ESC >, ESC M).
      pos = escIdx + 2;
    }

    return completed;
  }

  /** Replay a full reconnect snapshot without duplicating previously indexed
   *  command blocks or output lines (OT-05.05). */
  ingestSnapshotReplay(sessionId: string, snapshotText: string, atMs = this.now()): CommandBlock[] {
    return this.ingest(sessionId, snapshotText, atMs, { isReplay: true });
  }

  /** Return the most recently finished command block for `sessionId`, if any (OT-05.18). */
  latestCompletedBlock(sessionId: string): CommandBlock | null {
    const blocks = this.blocksBySession.get(sessionId);
    if (!blocks) return null;
    for (let i = blocks.length - 1; i >= 0; i--) {
      if (!blocks[i].running && blocks[i].exitCode !== null) return blocks[i];
    }
    return null;
  }

  /** True if `sessionId` currently has an active running command block (OT-05.09, OT-05.15). */
  activeBlock(sessionId: string): CommandBlock | null {
    return this.activeBySession.get(sessionId) ?? null;
  }

  /** Record a structured command block directly (e.g. from reconnect replay or tests).
   *  Deduplicates by `fingerprint` so reconnect never creates duplicate command entries. */
  recordBlock(
    block: Omit<CommandBlock, 'id' | 'fingerprint'> & { id?: string; fingerprint?: string },
  ): CommandBlock {
    let blocks = this.blocksBySession.get(block.sessionId);
    if (!blocks) {
      blocks = [];
      this.blocksBySession.set(block.sessionId, blocks);
    }
    let fps = this.fingerprintsBySession.get(block.sessionId);
    if (!fps) {
      fps = new Set();
      this.fingerprintsBySession.set(block.sessionId, fps);
    }
    const fp = block.fingerprint ?? `${block.sessionId}:${block.startLine}:${block.command}`;
    const dup = blocks.find((b) => b.fingerprint === fp);
    if (dup) {
      // Update exit code / endLine if the block completed across reconnect.
      if (block.exitCode !== null) {
        dup.exitCode = block.exitCode;
        dup.running = false;
        dup.finishedAtMs = block.finishedAtMs ?? dup.finishedAtMs;
      }
      dup.endLine = Math.max(dup.endLine, block.endLine);
      return dup;
    }
    const created: CommandBlock = {
      ...block,
      id: block.id ?? `cmd-${this.nextId++}`,
      fingerprint: fp,
    };
    fps.add(fp);
    blocks.push(created);
    return created;
  }

  blocks(sessionId: string): readonly CommandBlock[] {
    return this.blocksBySession.get(sessionId) ?? [];
  }

  clear(sessionId: string): void {
    this.blocksBySession.delete(sessionId);
    this.fingerprintsBySession.delete(sessionId);
    this.activeBySession.delete(sessionId);
    this.streamBySession.delete(sessionId);
  }

  search(sessionId: string, filter: CommandSearchFilter): CommandSearchHit[] {
    return searchCommandBlocks(this.blocks(sessionId), filter);
  }
}

function matchesExitStatus(block: CommandBlock, status: ExitStatusFilter | undefined): boolean {
  if (!status || status === 'all') return true;
  if (status === 'running') return block.running;
  if (status === 'succeeded') return !block.running && block.exitCode === 0;
  if (status === 'failed') return !block.running && block.exitCode !== null && block.exitCode !== 0;
  return !block.running && block.exitCode === status.code;
}

/** Search command blocks by text/regex query and exit status (OT-05.05). */
export function searchCommandBlocks(
  blocks: readonly CommandBlock[],
  filter: CommandSearchFilter,
): CommandSearchHit[] {
  const scope = filter.scope ?? 'all';
  const query = filter.query?.trim() ?? '';
  let matcher: ((text: string) => boolean) | null = null;

  if (query.length > 0) {
    if (filter.regex) {
      try {
        const re = new RegExp(query, filter.caseSensitive ? '' : 'i');
        matcher = (s) => re.test(s);
      } catch {
        return [];
      }
    } else if (filter.caseSensitive) {
      matcher = (s) => s.includes(query);
    } else {
      const needle = query.toLowerCase();
      matcher = (s) => s.toLowerCase().includes(needle);
    }
  }

  const hits: CommandSearchHit[] = [];
  for (const block of blocks) {
    if (!matchesExitStatus(block, filter.exitStatus)) continue;
    if (!matcher) {
      hits.push({ block, matchedInCommand: true, matchedOutputLines: [] });
      continue;
    }
    const matchedInCommand = (scope === 'all' || scope === 'command') && matcher(block.command);
    const matchedOutputLines: CommandSearchHit['matchedOutputLines'] = [];
    if (scope === 'all' || scope === 'output') {
      for (let i = 0; i < block.outputLines.length; i++) {
        if (matcher(block.outputLines[i])) {
          matchedOutputLines.push({
            lineOffset: i,
            absoluteLine: block.startLine + 1 + i,
            text: block.outputLines[i],
          });
        }
      }
    }
    if (matchedInCommand || matchedOutputLines.length > 0) {
      hits.push({ block, matchedInCommand, matchedOutputLines });
    }
  }
  return hits;
}
