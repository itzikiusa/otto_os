// A checkpoint represents one complete recorded hunk. Diff snippets, guesses
// about shifted line numbers and whole-file replacements are never applied.
export type Checkpoint = { line: number; before: string[]; after: string[] };
export const HISTORY_LIMIT = 2 * 1024 * 1024;

export function checkpoints(patch: string | undefined, path: string): Checkpoint[] {
  if (!patch || patch.length > HISTORY_LIMIT || /[\r\0]/.test(patch)) return [];
  const lines = patch.split('\n');
  if (lines.at(-1) === '') lines.pop();
  let pos = 0;
  if (lines[0]?.startsWith('--- ')) {
    if (lines[pos++] !== '--- a/' + path || lines[pos++] !== '+++ b/' + path) return [];
  }
  const chunks: Checkpoint[] = [];
  let last = 0, offset = 0;
  while (pos < lines.length) {
    const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?: .*)?$/.exec(lines[pos++]);
    if (!match) return [];
    const start = Number(match[1]), left = Number(match[2] ?? 1);
    const line = Number(match[3]), right = Number(match[4] ?? 1);
    if (!left || !right || !start || line <= last || line - start !== offset ||
        !Number.isSafeInteger(start + left) || !Number.isSafeInteger(line + right)) return [];
    const before: string[] = [], after: string[] = [];
    let added = false;
    while (before.length < left || after.length < right) {
      const item = lines[pos++];
      if (!item || ![' ', '+', '-'].includes(item[0])) return [];
      if (item[0] !== '+') before.push(item.slice(1));
      if (item[0] !== '-') after.push(item.slice(1));
      if (item[0] === '+') added = true;
      if (before.length > left || after.length > right) return [];
    }
    if (!added || after.join('\n') === before.join('\n')) return [];
    chunks.push({ line, before, after });
    last = line + right - 1;
    offset += right - left;
  }
  return chunks;
}

// Keep the original line ending, final newline, and all unrelated bytes.
// Require a unique postimage at the recorded position, including context.
function validateTextEncoding(content: string): string | null {
  if (/[\0\uFFFD]/.test(content) || /\r(?!\n)/.test(content) || (content.includes('\r') && /(^|[^\r])\n/.test(content))) {
    return 'This file needs a manual review of its encoding or line endings.';
  }
  return null;
}

function splitContentLines(content: string): { eol: '\r\n' | '\n'; lines: string[]; lineCount: number } {
  const eol: '\r\n' | '\n' = content.includes('\r') ? '\r\n' : '\n';
  const lines = content.split(eol);
  const lineCount = lines.length - Number(content.endsWith(eol));
  return { eol, lines, lineCount };
}

function spliceLines(
  lines: string[],
  eol: '\r\n' | '\n',
  startZeroBased: number,
  afterLen: number,
  before: string[],
): string {
  const result = lines.slice(0, startZeroBased).concat(before, lines.slice(startZeroBased + afterLen)).join(eol);
  if (new TextEncoder().encode(result).length > HISTORY_LIMIT) {
    throw new Error('The restored file exceeds the Local History size limit.');
  }
  return result;
}

export function restoreText(content: string, { line, before, after }: Checkpoint): string {
  const encodingError = validateTextEncoding(content);
  if (encodingError) throw new Error(encodingError);
  const { eol, lines, lineCount } = splitContentLines(content);
  const start = line - 1;
  const end = start + after.length;
  if (end > lineCount || after.some((s, i) => s !== lines[start + i])) {
    throw new Error('These lines or their context changed. Review the file manually.');
  }
  const haystack = eol + content + (content.endsWith(eol) ? '' : eol);
  const needle = eol + after.join(eol) + eol;
  if (haystack.indexOf(needle) !== haystack.lastIndexOf(needle)) {
    throw new Error('These lines appear more than once. Review the file manually.');
  }
  return spliceLines(lines, eol, start, after.length, before);
}

/** Restore a recorded hunk at an EXPLICITLY user-chosen 1-based line number.
 *  Never searches or relocates on its own: the chosen line must match `after`
 *  line-for-line right now, or it throws so the user re-reviews. */
export function restoreTextAt(content: string, { before, after }: Checkpoint, chosenLine: number): string {
  const encodingError = validateTextEncoding(content);
  if (encodingError) throw new Error(encodingError);
  if (!Number.isSafeInteger(chosenLine) || chosenLine < 1) {
    throw new Error('Choose a valid line number before restoring.');
  }
  const { eol, lines, lineCount } = splitContentLines(content);
  const start = chosenLine - 1;
  const end = start + after.length;
  if (end > lineCount || after.some((s, i) => s !== lines[start + i])) {
    throw new Error('The chosen lines no longer match the recorded edit. Review the file again.');
  }
  return spliceLines(lines, eol, start, after.length, before);
}

export interface MatchCandidate {
  /** 1-based line number where `chunk.after` currently appears. */
  line: number;
  /** Signed line offset from the originally recorded `chunk.line`. */
  delta: number;
  /** Up to 2 lines immediately before this occurrence for disambiguation. */
  contextBefore: string[];
  /** Up to 2 lines immediately after this occurrence for disambiguation. */
  contextAfter: string[];
}

export type CheckpointDiagnosis =
  | {
      kind: 'exact';
      line: number;
      restored: string;
    }
  | {
      kind: 'moved';
      recordedLine: number;
      candidate: MatchCandidate;
      /** Preview of restoring ONLY if the user explicitly confirms this moved location. */
      proposedRestored: string;
    }
  | {
      kind: 'duplicate';
      recordedLine: number;
      atRecordedLine: boolean;
      /** All matching occurrences — user MUST choose one explicitly. */
      candidates: MatchCandidate[];
    }
  | {
      kind: 'missing';
      recordedLine: number;
    }
  | {
      kind: 'unsupported';
      reason: string;
    };

/** Classify how a recorded hunk relates to the current file content without
 *  silently relocating or picking among duplicate matches. */
export function analyzeCheckpoint(content: string, chunk: Checkpoint): CheckpointDiagnosis {
  const encodingError = validateTextEncoding(content);
  if (encodingError) return { kind: 'unsupported', reason: encodingError };

  const { eol, lines, lineCount } = splitContentLines(content);
  const { line: recordedLine, before, after } = chunk;
  const candidates: MatchCandidate[] = [];

  for (let start = 0; start + after.length <= lineCount; start++) {
    let ok = true;
    for (let i = 0; i < after.length; i++) {
      if (lines[start + i] !== after[i]) {
        ok = false;
        break;
      }
    }
    if (!ok) continue;
    const matchLine = start + 1;
    candidates.push({
      line: matchLine,
      delta: matchLine - recordedLine,
      contextBefore: lines.slice(Math.max(0, start - 2), start),
      contextAfter: lines.slice(start + after.length, Math.min(lineCount, start + after.length + 2)),
    });
  }

  if (candidates.length === 0) {
    return { kind: 'missing', recordedLine };
  }

  if (candidates.length > 1) {
    return {
      kind: 'duplicate',
      recordedLine,
      atRecordedLine: candidates.some((c) => c.line === recordedLine),
      candidates,
    };
  }

  const only = candidates[0];
  try {
    const restored = spliceLines(lines, eol, only.line - 1, after.length, before);
    if (only.line === recordedLine) {
      return { kind: 'exact', line: recordedLine, restored };
    }
    return { kind: 'moved', recordedLine, candidate: only, proposedRestored: restored };
  } catch (e) {
    return { kind: 'unsupported', reason: e instanceof Error ? e.message : 'Unable to preview restore.' };
  }
}

export interface CheckpointComparisonSpec {
  /** Label shown on the left side of the IDE comparison view. */
  leftLabel: string;
  /** Left-side comparison text (reconstructed before-file when an occurrence is chosen,
   *  or clearly labeled recorded before & after hunks for manual comparison). */
  leftText: string;
  /** Recorded agent postimage shown as the 3-way base when leftText is a
   *  reconstructed before-file, so a dirty live tab never hides the recorded
   *  after text (OT-05.29). */
  baseText: string | null;
  /** Label for the recorded agent postimage base panel. */
  baseLabel: string | null;
  /** 1-based line to focus in the IDE when opening the file. */
  focusLine: number;
  /** Recorded before hunk text. */
  recordedBefore: string;
  /** Recorded after hunk text. */
  recordedAfter: string;
}

/** Build the comparison payload for opening an IDE comparison view that presents
 *  the recorded before & after text alongside the current file (or unsaved buffer). */
export function buildCheckpointComparison(
  chunk: Checkpoint,
  currentContent: string,
  diagnosis: CheckpointDiagnosis,
  chosenLine: number | null = null,
): CheckpointComparisonSpec {
  const recordedBefore = chunk.before.join('\n');
  const recordedAfter = chunk.after.join('\n');
  const spanEnd = chunk.line + chunk.after.length - 1;

  if (diagnosis.kind === 'exact') {
    return {
      leftLabel: `Recorded before (lines ${chunk.line}–${spanEnd})`,
      leftText: diagnosis.restored,
      baseText: currentContent,
      baseLabel: `Recorded after (agent postimage, lines ${chunk.line}–${spanEnd})`,
      focusLine: chunk.line,
      recordedBefore,
      recordedAfter,
    };
  }

  if (diagnosis.kind === 'moved') {
    const at = diagnosis.candidate.line;
    return {
      leftLabel: `Recorded before (moved line ${chunk.line} → ${at})`,
      leftText: diagnosis.proposedRestored,
      baseText: currentContent,
      baseLabel: `Recorded after (agent postimage, moved line ${chunk.line} → ${at})`,
      focusLine: at,
      recordedBefore,
      recordedAfter,
    };
  }

  if (diagnosis.kind === 'duplicate' && chosenLine !== null) {
    try {
      const restored = restoreTextAt(currentContent, chunk, chosenLine);
      return {
        leftLabel: `Recorded before (chosen line ${chosenLine})`,
        leftText: restored,
        baseText: currentContent,
        baseLabel: `Recorded after (agent postimage, line ${chosenLine})`,
        focusLine: chosenLine,
        recordedBefore,
        recordedAfter,
      };
    } catch {
      /* Fall through to explicit recorded before/after document below. */
    }
  }

  const focusLine = diagnosis.kind === 'duplicate'
    ? (chosenLine ?? diagnosis.candidates[0]?.line ?? chunk.line)
    : chunk.line;
  const headerLines = [
    `=== Recorded edit (originally lines ${chunk.line}–${spanEnd}) ===`,
    '--- Recorded BEFORE (original text to restore) ---',
    recordedBefore,
    '+++ Recorded AFTER (text written by agent) +++',
    recordedAfter,
  ];
  return {
    leftLabel: `Recorded before & after (line ${chunk.line})`,
    leftText: headerLines.join('\n'),
    baseText: null,
    baseLabel: null,
    focusLine,
    recordedBefore,
    recordedAfter,
  };
}

type RecordEdit = { path: string; time: number; patch?: string; truncated?: boolean };

// A matching postimage alone cannot assign ownership when another edit has
// since touched this region or omitted its detail. Allow disjoint changes.
export function contested(chunk: Checkpoint, edit: RecordEdit, owners: Iterable<{ edits: RecordEdit[] }>) {
  for (const owner of owners) {
    for (const e of owner.edits) {
      if (e === edit || e.time < edit.time) continue;
      const other = checkpoints(e.patch, e.path);
      // A deletion can remove these lines and shift an unrelated copy into
      // the very same position. Never assign it to the original author,
      // even when the new text at that location is unique and identical.
      if (e.truncated || !other.length || other.some(h => h.line < chunk.line + chunk.after.length &&
          (h.before.length !== h.after.length || chunk.line < h.line + h.after.length))) return true;
    }
  }
  return false;
}
