// Terminal paste safety review helpers (OT-05.06).
// Split out of termFlow.ts so both modules stay compact and unit-testable.

const DANGEROUS_PASTE_RE =
  /(?:^[ \t]*|[\n;&|]\s*)(?:sudo\b|rm\s+[^\n]*-[a-zA-Z]*r[a-zA-Z]*f|rm\s+[^\n]*-[a-zA-Z]*f[a-zA-Z]*r|mkfs\b|dd\s+if=|chmod\s+-R\s+777|:\(\)\s*\{)|(?:curl|wget)\b[^|\n]*\|\s*(?:ba|z)?sh\b/i;

/** Bracketed-paste benign multiline cap before asking for confirmation anyway. */
export const BRACKETED_PASTE_MAX_LINES = 200;
/** Bracketed-paste character cap before asking for confirmation anyway (64 KB). */
export const BRACKETED_PASTE_MAX_CHARS = 65_536;

export interface PasteSafetyOptions {
  /** True when xterm DECSET 2004 bracketed paste mode is active (e.g. Claude/Codex composers). */
  bracketedPasteMode?: boolean;
}

export type PasteSafetyReason =
  | 'bracketed_breakout'
  | 'dangerous_command'
  | 'control_chars'
  | 'invisible_chars'
  | 'large_paste'
  | 'multiline_unbracketed'
  | null;

export interface PasteSafetyResult {
  needsConfirm: boolean;
  dangerous: boolean;
  lineCount: number;
  preview: string;
  bracketedPasteMode: boolean;
  hasControlChars: boolean;
  hasInvisibleChars: boolean;
  breaksBracketedPaste: boolean;
  exceedsBracketedLimit: boolean;
  reason: PasteSafetyReason;
}

const BRACKETED_BREAKOUT_RE = /(?:\x1b\[|\x9b)201~/;
const CONTROL_CHAR_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/;
const INVISIBLE_CHAR_RE = /[\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/;

/** Reveal control, escape, and invisible Unicode characters so paste review
 *  never hides terminal control injection or bidi spoofing. */
export function exposeInvisibleChars(text: string): string {
  return text.replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/g, (ch) => {
    const code = ch.charCodeAt(0);
    if (code === 0x1b) return '⟨ESC⟩';
    if (code === 0x00) return '⟨NUL⟩';
    if (code === 0x7f) return '⟨DEL⟩';
    if (code >= 0x01 && code <= 0x1a) return `⟨^${String.fromCharCode(code + 64)}⟩`;
    if (code < 0xa0) return `⟨0x${code.toString(16).toUpperCase().padStart(2, '0')}⟩`;
    return `⟨U+${code.toString(16).toUpperCase().padStart(4, '0')}⟩`;
  });
}

const PREVIEW_MAX_LINES = 4;
const PREVIEW_MAX_CHARS = 80;
const PREVIEW_CLIP_CHARS = 77;

function flaggedPatternFor(reason: PasteSafetyReason): RegExp | null {
  switch (reason) {
    case 'bracketed_breakout': return BRACKETED_BREAKOUT_RE;
    case 'control_chars': return CONTROL_CHAR_RE;
    case 'invisible_chars': return INVISIBLE_CHAR_RE;
    case 'dangerous_command': return DANGEROUS_PASTE_RE;
    default: return null;
  }
}

/** When a paste warning's offending match falls outside the first 4 lines or
 *  past the 77-character column cut, produce a compact visible escaped excerpt
 *  with 1-based line and column coordinates so the review dialog never hides it. */
function clippedFlaggedExcerpt(
  trimmedLines: readonly string[],
  reason: PasteSafetyReason,
  normalized = trimmedLines.join('\n'),
): string | null {
  const re = flaggedPatternFor(reason);
  if (!re) return null;
  for (let i = 0; i < trimmedLines.length; i++) {
    const line = trimmedLines[i];
    const m = re.exec(line);
    if (!m) continue;
    const leadTrim = m[0].length - m[0].trimStart().length;
    const matchStart = m.index + leadTrim;
    const matchEnd = m.index + m[0].length;
    const exposedPrefixLen = exposeInvisibleChars(line.slice(0, matchStart)).length;
    const exposedMatchLen = exposeInvisibleChars(line.slice(matchStart, matchEnd)).length;
    const clippedByLine = i >= PREVIEW_MAX_LINES;
    const clippedByCol = exposeInvisibleChars(line).length > PREVIEW_MAX_CHARS &&
      exposedPrefixLen + exposedMatchLen > PREVIEW_CLIP_CHARS;
    if (!clippedByLine && !clippedByCol) return null;

    const ctxStart = Math.max(0, matchStart - 20);
    const ctxEnd = Math.min(line.length, matchEnd + 20);
    const rawSlice = line.slice(ctxStart, ctxEnd);
    const escaped = exposeInvisibleChars(rawSlice);
    const prefix = ctxStart > 0 ? '…' : '';
    const suffix = ctxEnd < line.length ? '…' : '';
    return `Flagged at line ${i + 1}, col ${matchStart + 1}: ${prefix}${escaped}${suffix}`;
  }
  // Fallback for multiline dangerous matches (e.g. `curl … |\n sh`) that span lines.
  const full = re.exec(normalized);
  if (full) {
    const leadTrim = full[0].length - full[0].trimStart().length;
    const absStart = full.index + leadTrim;
    const before = normalized.slice(0, absStart);
    const lineIdx = (before.match(/\n/g) ?? []).length;
    const lastNl = before.lastIndexOf('\n');
    const colStart = absStart - (lastNl + 1);
    const line = trimmedLines[lineIdx] ?? '';
    const clippedByLine = lineIdx >= PREVIEW_MAX_LINES;
    const clippedByCol = exposeInvisibleChars(line).length > PREVIEW_MAX_CHARS &&
      exposeInvisibleChars(line.slice(0, colStart)).length > PREVIEW_CLIP_CHARS;
    if (clippedByLine || clippedByCol) {
      const ctxStart = Math.max(0, absStart - 20);
      const ctxEnd = Math.min(normalized.length, full.index + full[0].length + 20);
      const escaped = exposeInvisibleChars(normalized.slice(ctxStart, ctxEnd).replace(/\n/g, ' ↵ '));
      return `Flagged at line ${lineIdx + 1}, col ${colStart + 1}: ${ctxStart > 0 ? '…' : ''}${escaped}${ctxEnd < normalized.length ? '…' : ''}`;
    }
  }
  return null;
}

/** Detect pastes that warrant confirmation before writing to a PTY.
 *  When DECSET 2004 bracketed paste is active (TUI composers like Claude/Codex),
 *  benign multiline pastes up to BRACKETED_PASTE_MAX_LINES deliver without a
 *  modal; dangerous commands (including single-line commands with a terminating
 *  newline), control/invisible injection, bracketed-paste breakout sequences,
 *  and extreme pastes still require explicit review.
 *  When bracketed paste is OFF, multiline review remains active. */
export function inspectPasteSafety(text: string, opts: PasteSafetyOptions = {}): PasteSafetyResult {
  const bracketedPasteMode = Boolean(opts.bracketedPasteMode);
  const normalized = text.replace(/\r\n?/g, '\n');
  const breaksBracketedPaste = BRACKETED_BREAKOUT_RE.test(normalized);
  const hasControlChars = CONTROL_CHAR_RE.test(normalized);
  const hasInvisibleChars = INVISIBLE_CHAR_RE.test(normalized);
  const hasNewline = normalized.includes('\n');
  const lines = hasNewline ? normalized.split('\n') : [normalized];
  const trimmedLines = hasNewline && lines.length > 0 && lines[lines.length - 1] === '' ? lines.slice(0, -1) : lines;
  const lineCount = Math.max(1, trimmedLines.length);
  const dangerousCommand = DANGEROUS_PASTE_RE.test(normalized);
  const dangerous = dangerousCommand || breaksBracketedPaste || hasControlChars;
  const exceedsBracketedLimit = lineCount > BRACKETED_PASTE_MAX_LINES || normalized.length > BRACKETED_PASTE_MAX_CHARS;

  let reason: PasteSafetyReason = null;
  let needsConfirm = false;
  if (breaksBracketedPaste) {
    needsConfirm = true;
    reason = 'bracketed_breakout';
  } else if (hasControlChars) {
    needsConfirm = true;
    reason = 'control_chars';
  } else if (hasInvisibleChars) {
    needsConfirm = true;
    reason = 'invisible_chars';
  } else if (hasNewline) {
    if (dangerousCommand) {
      needsConfirm = true;
      reason = 'dangerous_command';
    } else if (bracketedPasteMode) {
      if (exceedsBracketedLimit) {
        needsConfirm = true;
        reason = 'large_paste';
      }
    } else if (lineCount >= 3) {
      needsConfirm = true;
      reason = 'multiline_unbracketed';
    }
  }

  let preview = '';
  if (needsConfirm || hasNewline) {
    preview = trimmedLines
      .slice(0, PREVIEW_MAX_LINES)
      .map((l) => {
        const visible = exposeInvisibleChars(l);
        return visible.length > PREVIEW_MAX_CHARS ? `${visible.slice(0, PREVIEW_CLIP_CHARS)}…` : visible;
      })
      .join('\n')
      .concat(lineCount > PREVIEW_MAX_LINES ? `\n… (${lineCount - PREVIEW_MAX_LINES} more lines)` : '');
    const excerpt = clippedFlaggedExcerpt(trimmedLines, reason, normalized);
    if (excerpt) preview = `${preview}\n${excerpt}`;
  }

  return {
    needsConfirm,
    dangerous,
    lineCount,
    preview,
    bracketedPasteMode,
    hasControlChars,
    hasInvisibleChars,
    breaksBracketedPaste,
    exceedsBracketedLimit,
    reason,
  };
}

/** Build the review prompt copy for a guarded paste (OT-05.06). */
export function pasteReviewDialog(check: PasteSafetyResult): {
  title: string;
  body: string;
  confirmLabel: string;
  danger: boolean;
} {
  const lineLabel = `${check.lineCount} ${check.lineCount === 1 ? 'line' : 'lines'}`;
  let title: string;
  let lead: string;
  switch (check.reason) {
    case 'bracketed_breakout':
      title = `Paste contains bracketed-paste escape (${lineLabel})?`;
      lead = 'This clipboard text includes an escape sequence that can break out of bracketed paste mode and run commands immediately.';
      break;
    case 'control_chars':
      title = `Paste contains terminal control characters (${lineLabel})?`;
      lead = 'Hidden control or escape bytes are shown as ⟨…⟩ markers below.';
      break;
    case 'invisible_chars':
      title = `Paste contains hidden Unicode characters (${lineLabel})?`;
      lead = 'Zero-width or bidirectional formatting characters are exposed as ⟨U+…⟩ markers below.';
      break;
    case 'dangerous_command':
      title = `Paste potentially destructive command (${lineLabel})?`;
      lead = check.bracketedPasteMode
        ? 'Bracketed paste is active, but this text matches a high-risk command pattern.'
        : 'Bracketed paste is off — newlines may execute commands immediately.';
      break;
    case 'large_paste':
      title = `Paste large block (${lineLabel}) into terminal?`;
      lead = 'This paste exceeds the automatic bracketed-paste size threshold.';
      break;
    default:
      title = `Paste ${lineLabel} into terminal?`;
      lead = 'Bracketed paste is off — each newline may execute immediately.';
      break;
  }
  return {
    title,
    body: `${lead}\n\n${check.preview}`,
    confirmLabel: 'Paste',
    danger: check.dangerous,
  };
}
