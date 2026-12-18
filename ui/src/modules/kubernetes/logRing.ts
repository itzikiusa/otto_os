import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { getNumberFormat } from '../../lib/intlCache.ts';
// perf K8s R5: the log viewer's capped line buffer, appended IN PLACE.
// `lines.concat(add)` per animation frame copied the whole 20k-line buffer
// (plus a second copy to trim it) ~60×/s while a busy workload streamed; an
// in-place push + front splice touches only the new lines and the trimmed
// head. The caller bumps a version counter so the view re-renders.

const LOG_INT_FMT = getNumberFormat();

/** Append `add` to `buf` in place and trim the head so at most `cap` lines
 *  remain. Returns the lines trimmed off the head (oldest first) — the
 *  caller needs them to drop the same lines from a filtered view. */
export function appendCapped(buf: string[], add: readonly string[], cap: number): string[] {
  // A loop, not push(...add): spreading a huge chunk overflows the call stack.
  for (const l of add) buf.push(l);
  const overflow = buf.length - Math.max(0, cap);
  return overflow > 0 ? buf.splice(0, overflow) : [];
}

/** Keep a filtered view in step with {@link appendCapped}: append the new
 *  matches, then drop as many leading matches as the ring trimmed. */
export function appendFiltered(
  view: string[],
  add: readonly string[],
  trimmed: readonly string[],
  keep: (l: string) => boolean,
): void {
  for (const l of add) if (keep(l)) view.push(l);
  let drop = 0;
  for (const l of trimmed) if (keep(l)) drop++;
  if (drop) view.splice(0, drop);
}

/** Queue `parts` onto the not-yet-rendered `pending` buffer, keeping at most
 *  `cap` lines (the newest). The flush runs on an animation frame, which
 *  WKWebView pauses while the window is hidden — without this cap a busy
 *  stream grew `pending` without bound until the window came back. A loop,
 *  not `push(...parts)` (stack overflow on a huge chunk). */
export function pushPendingCapped(pending: string[], parts: readonly string[], cap: number): void {
  for (const l of parts) pending.push(l);
  const overflow = pending.length - Math.max(0, cap);
  if (overflow > 0) pending.splice(0, overflow);
}

// ---------------------------------------------------------------------------
// Unified byte/char-budgeted log ingest + stream-error framing (v0.7.6)
// ---------------------------------------------------------------------------

/** Structured control-line prefix emitted by `otto-k8s` when `kubectl logs -f`
 *  exits non-zero, so follow failures render as an inline error instead of log text. */
export const STREAM_ERROR_PREFIX = '\x1eotto-k8s-stream-error:';

export interface StreamErrorEvent {
  exit_code: number;
  code: string;
  message: string;
}

export function parseStreamErrorLine(raw: string): StreamErrorEvent | null {
  if (!raw.startsWith(STREAM_ERROR_PREFIX)) return null;
  const payload = raw.slice(STREAM_ERROR_PREFIX.length);
  try {
    const o = safeJsonParseObject<Partial<StreamErrorEvent>>(payload, {});
    return {
      exit_code: typeof o.exit_code === 'number' ? o.exit_code : -1,
      code: typeof o.code === 'string' ? o.code : 'stream_error',
      message: typeof o.message === 'string' && o.message ? o.message : 'Log stream failed.',
    };
  } catch {
    return { exit_code: -1, code: 'stream_error', message: payload || 'Log stream failed.' };
  }
}

/** `[pod/<pod>/<container>] rest` → parts (parsed ONCE on ingest). */
const POD_PREFIX = /^\[pod\/([^/\]]+)\/([^\]]+)\] ?/;

export interface LogLine {
  raw: string;
  pod: string;
  ctr: string;
  /** Offset into `raw` where the message text begins (avoids duplicating `text` and `lower`). */
  textStart: number;
  /** True when the line itself was truncated at `maxLineChars`. */
  truncated?: boolean;
}

export function lineText(l: LogLine): string {
  return l.textStart > 0 ? l.raw.slice(l.textStart) : l.raw;
}

export function lineMatches(l: LogLine, qLower: string, multi: boolean, podFilter: string): boolean {
  if (multi && podFilter && l.pod !== podFilter) return false;
  if (!qLower) return true;
  return l.raw.toLowerCase().includes(qLower);
}

export function parseLogLine(raw: string, isMulti: boolean, truncated = false): LogLine {
  const m = isMulti ? POD_PREFIX.exec(raw) : null;
  if (m) {
    return { raw, pod: m[1], ctr: m[2], textStart: m[0].length, ...(truncated ? { truncated: true } : {}) };
  }
  return { raw, pod: '', ctr: '', textStart: 0, ...(truncated ? { truncated: true } : {}) };
}

export interface LogBudget {
  maxLines: number;
  maxLineChars: number;
  maxBufferChars: number;
}

export const DEFAULT_LOG_BUDGET: LogBudget = {
  maxLines: 20_000,
  maxLineChars: 16_384,
  maxBufferChars: 8 * 1024 * 1024,
};

/**
 * Stateful bounded ingest + ring buffer that enforces ONE shared char/line
 * budget across unfinished `carry`, `pending`, and retained `lines`.
 *
 * - An unfinished line without `\n` stops accumulating at `maxLineChars`;
 *   excess bytes are discarded until the next `\n` and the completed line
 *   carries an explicit `… [truncated N chars]` omission marker.
 * - Both `pending` (while hidden/between frames) and retained `lines` evict
 *   oldest lines whenever either `maxLines` or `maxBufferChars` is exceeded,
 *   recording `omittedLines` / `omittedChars` so the UI displays an explicit
 *   omission notice.
 */
export class BoundedLogRing {
  readonly budget: LogBudget;
  lines: LogLine[] = [];
  pending: LogLine[] = [];
  retainedChars = 0;
  pendingChars = 0;
  omittedLines = 0;
  omittedChars = 0;
  truncatedLines = 0;
  private carry = '';
  private carryDropped = 0;

  constructor(budget: LogBudget = DEFAULT_LOG_BUDGET) {
    this.budget = budget;
  }

  reset(): void {
    this.lines = [];
    this.pending = [];
    this.retainedChars = 0;
    this.pendingChars = 0;
    this.omittedLines = 0;
    this.omittedChars = 0;
    this.truncatedLines = 0;
    this.carry = '';
    this.carryDropped = 0;
  }

  /** Total chars held across retained + pending + unfinished carry. */
  get totalChars(): number {
    return this.retainedChars + this.pendingChars + this.carry.length;
  }

  /** Ingest a decoded text chunk. Returns any structured stream error seen. */
  ingest(text: string, isMulti: boolean): StreamErrorEvent | null {
    let streamErr: StreamErrorEvent | null = null;
    let start = 0;
    for (;;) {
      const nl = text.indexOf('\n', start);
      if (nl < 0) {
        this.appendCarry(text.slice(start));
        break;
      }
      this.appendCarry(text.slice(start, nl));
      const completed = this.finalizeCarry(isMulti);
      if (completed.error) streamErr = completed.error;
      else if (completed.line) this.pushPending(completed.line);
      start = nl + 1;
    }
    return streamErr;
  }

  /** Flush any trailing partial line at EOF. Returns any stream error seen. */
  finish(isMulti: boolean): StreamErrorEvent | null {
    if (!this.carry && this.carryDropped === 0) return null;
    const completed = this.finalizeCarry(isMulti);
    if (completed.error) return completed.error;
    if (completed.line) this.pushPending(completed.line);
    return null;
  }

  /** Move `pending` into `lines`, enforcing both `maxLines` and `maxBufferChars`.
   *  Returns `{ added, trimmed }` so callers can incrementally update filtered views. */
  flush(): { added: LogLine[]; trimmed: LogLine[] } {
    if (!this.pending.length) return { added: [], trimmed: [] };
    const added = this.pending;
    this.pending = [];
    const addedChars = this.pendingChars;
    this.pendingChars = 0;

    for (const l of added) this.lines.push(l);
    this.retainedChars += addedChars;

    const trimmed: LogLine[] = [];
    let drop = 0;
    const maxL = this.budget.maxLines;
    const maxC = this.budget.maxBufferChars;
    // Drop oldest lines until within BOTH line count and total char budget
    // (always keeping at least the single newest line).
    while (
      this.lines.length - drop > 1 &&
      (this.lines.length - drop > maxL || this.retainedChars + this.carry.length > maxC)
    ) {
      const len = this.lines[drop].raw.length;
      this.retainedChars -= len;
      this.omittedLines += 1;
      this.omittedChars += len;
      drop += 1;
    }
    if (drop > 0) {
      const removed = this.lines.splice(0, drop);
      for (const r of removed) trimmed.push(r);
    }
    return { added, trimmed };
  }

  private appendCarry(seg: string): void {
    if (!seg) return;
    // Allow structured stream-error control lines up to 4 KiB even under a tight line cap.
    const isControl =
      this.carry.startsWith('\x1e') || (this.carry.length === 0 && seg.startsWith('\x1e'));
    const limit = isControl ? Math.max(this.budget.maxLineChars, 4096) : this.budget.maxLineChars;
    const room = limit - this.carry.length;
    if (room <= 0) {
      this.carryDropped += seg.length;
      return;
    }
    if (seg.length <= room) {
      this.carry += seg;
    } else {
      this.carry += seg.slice(0, room);
      this.carryDropped += seg.length - room;
    }
  }

  private finalizeCarry(isMulti: boolean): { line?: LogLine; error?: StreamErrorEvent } {
    let raw = this.carry;
    const dropped = this.carryDropped;
    this.carry = '';
    this.carryDropped = 0;

    const err = parseStreamErrorLine(raw);
    if (err) return { error: err };

    if (dropped > 0) {
      raw = `${raw} … [truncated ${LOG_INT_FMT.format(dropped)} chars]`;
      this.omittedChars += dropped;
      this.truncatedLines += 1;
      return { line: parseLogLine(raw, isMulti, true) };
    }
    return { line: parseLogLine(raw, isMulti) };
  }

  private pushPending(line: LogLine): void {
    this.pending.push(line);
    this.pendingChars += line.raw.length;
    const maxL = this.budget.maxLines;
    const maxC = this.budget.maxBufferChars;
    let drop = 0;
    while (
      this.pending.length - drop > 1 &&
      (this.pending.length - drop > maxL || this.pendingChars + this.carry.length > maxC)
    ) {
      const len = this.pending[drop].raw.length;
      this.pendingChars -= len;
      this.omittedLines += 1;
      this.omittedChars += len;
      drop += 1;
    }
    if (drop > 0) this.pending.splice(0, drop);
  }
}
