// Low-level line diffing, unified patch / string-edit replay, and EOL helpers
// for Threads 3-way selective undo (OT-03.03).

import type { AgentEditRecord } from './changesOwnership.ts';

export interface DiffOp {
  kind: 'equal' | 'change';
  leftStart: number;
  leftEnd: number;
  rightStart: number;
  rightEnd: number;
}

interface ParsedPatchHunk {
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  expectedOld: string[];
  replacementNew: string[];
}

export function detectEol(currentText: string, baseText: string): '\n' | '\r\n' {
  if (currentText.includes('\r\n')) return '\r\n';
  if (currentText.includes('\n')) return '\n';
  return baseText.includes('\r\n') ? '\r\n' : '\n';
}

export function normalizeLf(raw: string): string {
  return raw.replace(/\r\n/g, '\n');
}

export function splitLines(raw: string): string[] {
  const lf = normalizeLf(raw);
  if (lf.length === 0) return [];
  const trimmed = lf.endsWith('\n') ? lf.slice(0, -1) : lf;
  return trimmed.length === 0 ? [''] : trimmed.split('\n');
}

export function joinLines(lines: readonly string[], eol: '\n' | '\r\n', trailingNewline: boolean): string {
  if (lines.length === 0) return '';
  return lines.join(eol) + (trailingNewline ? eol : '');
}

export function arraysEqual(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function parseUnifiedPatchHunks(patch: string): ParsedPatchHunk[] {
  const lines = normalizeLf(patch).split('\n');
  const hunks: ParsedPatchHunk[] = [];
  let i = 0;
  while (i < lines.length) {
    const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(lines[i]);
    if (!m) { i++; continue; }
    const oldStart = Number(m[1]);
    const oldCount = m[2] !== undefined ? Number(m[2]) : 1;
    const newStart = Number(m[3]);
    const newCount = m[4] !== undefined ? Number(m[4]) : 1;
    const expectedOld: string[] = [];
    const replacementNew: string[] = [];
    let leftRem = oldCount;
    let rightRem = newCount;
    i++;
    while (i < lines.length && (leftRem > 0 || rightRem > 0)) {
      const body = lines[i];
      if (body.startsWith('\\ No newline')) { i++; continue; }
      if (body.startsWith(' ')) {
        const text = body.slice(1);
        expectedOld.push(text);
        replacementNew.push(text);
        leftRem--;
        rightRem--;
      } else if (body.startsWith('-')) {
        expectedOld.push(body.slice(1));
        leftRem--;
      } else if (body.startsWith('+')) {
        replacementNew.push(body.slice(1));
        rightRem--;
      } else {
        break;
      }
      i++;
    }
    if (leftRem === 0 && rightRem === 0) {
      hunks.push({ oldStart, oldCount, newStart, newCount, expectedOld, replacementNew });
    }
  }
  return hunks;
}

export interface AmbiguousEditRange {
  /** 1-based inclusive start line in the base/reconstructed text. */
  baseStartLine: number;
  /** 1-based inclusive end line in the base/reconstructed text. */
  baseEndLine: number;
  /** What the lines would become if this candidate occurrence was the agent's edit. */
  candidateAgentLines: string[];
  reason: string;
}

function matchesAt(lines: readonly string[], startIdx: number, expected: readonly string[]): boolean {
  if (startIdx < 0 || startIdx + expected.length > lines.length) return false;
  for (let i = 0; i < expected.length; i++) {
    if (lines[startIdx + i] !== expected[i]) return false;
  }
  return true;
}

function findHunkStart(
  lines: readonly string[],
  preferredIdx: number,
  expected: readonly string[],
): { pos: number; ambiguousStarts: number[] } {
  const clamped = Math.max(0, Math.min(preferredIdx, lines.length));
  if (expected.length === 0) return { pos: clamped, ambiguousStarts: [] };
  if (matchesAt(lines, clamped, expected)) return { pos: clamped, ambiguousStarts: [] };
  const maxOffset = Math.min(32, lines.length);
  for (let delta = 1; delta <= maxOffset; delta++) {
    const up = matchesAt(lines, clamped - delta, expected);
    const down = matchesAt(lines, clamped + delta, expected);
    if (up && down) {
      return { pos: -2, ambiguousStarts: [clamped - delta, clamped + delta] };
    }
    if (up) return { pos: clamped - delta, ambiguousStarts: [] };
    if (down) return { pos: clamped + delta, ambiguousStarts: [] };
  }
  return { pos: -1, ambiguousStarts: [] };
}

function lineIndexAtOffset(text: string, offset: number): number {
  let line = 0;
  for (let i = 0; i < offset && i < text.length; i++) {
    if (text.charCodeAt(i) === 10) line++;
  }
  return line;
}

function findAllOccurrences(text: string, needle: string): number[] {
  const positions: number[] = [];
  if (!needle) return positions;
  let from = 0;
  while (from <= text.length - needle.length) {
    const at = text.indexOf(needle, from);
    if (at < 0) break;
    positions.push(at);
    from = at + Math.max(1, needle.length);
  }
  return positions;
}

function candidateReplacementLines(
  text: string,
  matchStart: number,
  oldLen: number,
  newNorm: string,
): { startLine: number; endLine: number; candidateAgentLines: string[] } {
  const lineStartIdx = text.lastIndexOf('\n', matchStart - 1) + 1;
  const matchEnd = matchStart + oldLen;
  const afterNewline = text.indexOf('\n', matchEnd);
  const lineEndIdx = afterNewline < 0 ? text.length : afterNewline;
  const startLine = lineIndexAtOffset(text, lineStartIdx) + 1;
  const endLine = lineIndexAtOffset(text, Math.max(lineStartIdx, matchEnd - 1)) + 1;
  const replacedSlice =
    text.slice(lineStartIdx, matchStart) + newNorm + text.slice(matchEnd, lineEndIdx);
  return {
    startLine,
    endLine: Math.max(startLine, endLine),
    candidateAgentLines: replacedSlice.split('\n'),
  };
}

/** Replay recorded agent edits (unified patches or oldStr/newStr pairs) onto
 *  `baseText` to reconstruct the pure agent-only file state. Location-free
 *  replacements that match multiple positions in the base text are NEVER
 *  applied to an arbitrary occurrence — every candidate range is returned as
 *  unresolved so concurrent human edits on duplicate lines are never undone. */
export function reconstructAgentText(
  baseText: string,
  agentEdits: readonly AgentEditRecord[],
): {
  agentText: string;
  partialReconstruction: boolean;
  notes: string[];
  ambiguousRanges: AmbiguousEditRange[];
} {
  const ordered = agentEdits
    .map((edit, idx) => ({ edit, idx }))
    .sort((a, b) => (a.edit.timeMs ?? 0) - (b.edit.timeMs ?? 0) || a.idx - b.idx)
    .map((x) => x.edit);

  let text = normalizeLf(baseText);
  const trailing = text.endsWith('\n');
  let partial = false;
  const notes: string[] = [];
  const ambiguousRanges: AmbiguousEditRange[] = [];

  for (const edit of ordered) {
    if (edit.patch) {
      const hunks = parseUnifiedPatchHunks(edit.patch);
      if (hunks.length === 0) {
        partial = true;
        notes.push('Skipped an unparseable agent patch hunk.');
        continue;
      }
      const lines = splitLines(text);
      let lineDelta = 0;
      for (const h of hunks) {
        const preferred = (h.oldStart > 0 ? h.oldStart - 1 : 0) + lineDelta;
        const found = findHunkStart(lines, preferred, h.expectedOld);
        if (found.pos === -2) {
          partial = true;
          notes.push(`Agent patch hunk near line ${h.oldStart} matched multiple locations — review required.`);
          for (const startIdx of found.ambiguousStarts) {
            ambiguousRanges.push({
              baseStartLine: startIdx + 1,
              baseEndLine: startIdx + Math.max(1, h.expectedOld.length),
              candidateAgentLines: [...h.replacementNew],
              reason: 'Recorded patch hunk matched multiple locations in the base file — choose which occurrence to revert.',
            });
          }
          continue;
        }
        if (found.pos < 0) {
          partial = true;
          notes.push(`Agent patch hunk at line ${h.oldStart} did not match base text cleanly.`);
          continue;
        }
        lines.splice(found.pos, h.expectedOld.length, ...h.replacementNew);
        lineDelta += h.replacementNew.length - h.expectedOld.length;
      }
      text = joinLines(lines, '\n', trailing || edit.patch.includes('\n+'));
      continue;
    }

    if (edit.oldStr !== undefined && edit.newStr !== undefined) {
      const oldNorm = normalizeLf(edit.oldStr);
      const newNorm = normalizeLf(edit.newStr);
      if (oldNorm.length === 0) {
        text = text.length === 0 ? newNorm : `${text}${text.endsWith('\n') ? '' : '\n'}${newNorm}`;
      } else {
        const hits = findAllOccurrences(text, oldNorm);
        if (hits.length === 1) {
          const at = hits[0];
          text = text.slice(0, at) + newNorm + text.slice(at + oldNorm.length);
        } else if (hits.length > 1) {
          partial = true;
          notes.push('An agent string replacement matched multiple locations in the base file — explicit review required.');
          for (const at of hits) {
            const candidate = candidateReplacementLines(text, at, oldNorm.length, newNorm);
            ambiguousRanges.push({
              baseStartLine: candidate.startLine,
              baseEndLine: candidate.endLine,
              candidateAgentLines: candidate.candidateAgentLines,
              reason: 'Recorded string replacement matched multiple base locations — choose which occurrence to revert.',
            });
          }
        } else {
          partial = true;
          notes.push('An agent string replacement did not match the base text cleanly.');
        }
      }
    }
  }

  return { agentText: text, partialReconstruction: partial, notes, ambiguousRanges };
}

/** Exact line-level LCS diff with prefix/suffix trimming and bounded fallback
 *  for huge changed slices so memory stays predictable. */
export function diffLineArrays(left: readonly string[], right: readonly string[]): DiffOp[] {
  const n = left.length;
  const m = right.length;
  let prefix = 0;
  while (prefix < n && prefix < m && left[prefix] === right[prefix]) prefix++;
  let suffix = 0;
  while (suffix < n - prefix && suffix < m - prefix && left[n - 1 - suffix] === right[m - 1 - suffix]) {
    suffix++;
  }

  const ops: DiffOp[] = [];
  if (prefix > 0) ops.push({ kind: 'equal', leftStart: 0, leftEnd: prefix, rightStart: 0, rightEnd: prefix });

  const lStart = prefix;
  const lEnd = n - suffix;
  const rStart = prefix;
  const rEnd = m - suffix;
  const ln = lEnd - lStart;
  const rn = rEnd - rStart;

  if (ln === 0 && rn > 0) {
    ops.push({ kind: 'change', leftStart: lStart, leftEnd: lStart, rightStart: rStart, rightEnd: rEnd });
  } else if (rn === 0 && ln > 0) {
    ops.push({ kind: 'change', leftStart: lStart, leftEnd: lEnd, rightStart: rStart, rightEnd: rStart });
  } else if (ln > 0 && rn > 0) {
    if (ln * rn > 4_000_000) {
      ops.push({ kind: 'change', leftStart: lStart, leftEnd: lEnd, rightStart: rStart, rightEnd: rEnd });
    } else {
      const cols = rn + 1;
      const dp = new Int32Array((ln + 1) * cols);
      for (let i = ln - 1; i >= 0; i--) {
        const rowOff = i * cols;
        const nextRow = (i + 1) * cols;
        const lLine = left[lStart + i];
        for (let j = rn - 1; j >= 0; j--) {
          if (lLine === right[rStart + j]) dp[rowOff + j] = dp[nextRow + j + 1] + 1;
          else dp[rowOff + j] = dp[nextRow + j] >= dp[rowOff + j + 1] ? dp[nextRow + j] : dp[rowOff + j + 1];
        }
      }

      let i = 0;
      let j = 0;
      while (i < ln || j < rn) {
        if (i < ln && j < rn && left[lStart + i] === right[rStart + j]) {
          const eqL = lStart + i;
          const eqR = rStart + j;
          while (i < ln && j < rn && left[lStart + i] === right[rStart + j]) { i++; j++; }
          ops.push({ kind: 'equal', leftStart: eqL, leftEnd: lStart + i, rightStart: eqR, rightEnd: rStart + j });
        } else {
          const chL = lStart + i;
          const chR = rStart + j;
          while (i < ln || j < rn) {
            if (i < ln && j < rn && left[lStart + i] === right[rStart + j]) break;
            if (i < ln && (j >= rn || dp[(i + 1) * cols + j] >= dp[i * cols + j + 1])) i++;
            else j++;
          }
          ops.push({ kind: 'change', leftStart: chL, leftEnd: lStart + i, rightStart: chR, rightEnd: rStart + j });
        }
      }
    }
  }

  if (suffix > 0) ops.push({ kind: 'equal', leftStart: lEnd, leftEnd: n, rightStart: rEnd, rightEnd: m });
  return ops;
}
