// Pure 3-way line/hunk provenance & selective undo engine for Threads (OT-03.03).
// Separates an agent's changes from concurrent human edits — even when both are
// interleaved inside a single unified diff hunk — into `clean_agent`,
// `clean_human`, and `ambiguous_conflict` blocks with one-click clean undo and
// explicit per-conflict resolution (`keep_human`, `revert_to_base`, `keep_agent`, `custom`).

import type { AgentEditRecord } from './changesOwnership.ts';
import {
  arraysEqual,
  detectEol,
  diffLineArrays,
  joinLines,
  normalizeLf,
  reconstructAgentText,
  splitLines,
  type AmbiguousEditRange,
  type DiffOp,
} from './agentUndoDiff.ts';

export { reconstructAgentText } from './agentUndoDiff.ts';

export type SegmentProvenance = 'unchanged' | 'clean_agent' | 'clean_human' | 'ambiguous_conflict';
export type ConflictResolutionKind = 'keep_human' | 'revert_to_base' | 'keep_agent' | 'custom';

export interface ConflictResolution {
  kind: ConflictResolutionKind;
  customText?: string;
}

export interface ProvenanceSegment {
  id: string;
  provenance: SegmentProvenance;
  hunkIndex: number;
  baseStartLine: number;
  baseLines: string[];
  agentStartLine: number;
  agentLines: string[];
  currentStartLine: number;
  currentLines: string[];
  reason: string;
}

export interface SeparatedHunk {
  index: number;
  baseStartLine: number;
  currentStartLine: number;
  segments: ProvenanceSegment[];
  hasCleanAgent: boolean;
  hasCleanHuman: boolean;
  hasAmbiguous: boolean;
}

export interface AgentUndoCounts {
  cleanAgentBlocks: number;
  cleanAgentLines: number;
  cleanHumanBlocks: number;
  cleanHumanLines: number;
  ambiguousBlocks: number;
  ambiguousLines: number;
  totalHunks: number;
  interleavedHunks: number;
}

export interface AgentUndoPlan {
  filePath: string;
  eol: '\n' | '\r\n';
  trailingNewline: boolean;
  baseText: string;
  agentText: string;
  currentText: string;
  segments: ProvenanceSegment[];
  hunks: SeparatedHunk[];
  counts: AgentUndoCounts;
  partialReconstruction: boolean;
  reconstructionNotes: string[];
}

export interface AnalyzeAgentUndoInput {
  filePath: string;
  baseText: string;
  currentText: string;
  agentText?: string;
  agentEdits?: readonly AgentEditRecord[];
}

export interface CleanUndoResult {
  text: string;
  revertedCleanBlocks: number;
  revertedCleanLines: number;
  preservedHumanBlocks: number;
  pendingConflictIds: string[];
}

export interface ResolvedUndoResult {
  text: string;
  revertedCleanBlocks: number;
  preservedHumanBlocks: number;
  resolvedConflictCount: number;
  unresolvedConflictIds: string[];
}

export interface PreviewLine {
  segmentId: string;
  provenance: SegmentProvenance;
  kind: 'context' | 'reverted' | 'kept_human' | 'resolved' | 'removed';
  lineNumber: number | null;
  text: string;
}

interface RawSegment {
  provenance: SegmentProvenance;
  baseStart: number;
  baseLines: string[];
  agentStart: number;
  agentLines: string[];
  currentStart: number;
  currentLines: string[];
  reason: string;
}

interface HumanSlice {
  kind: 'equal' | 'change';
  aStart: number;
  aEnd: number;
  cStart: number;
  cEnd: number;
}

function sliceHumanOps(acOps: readonly DiffOp[], a0: number, a1: number): HumanSlice[] {
  const out: HumanSlice[] = [];
  for (const op of acOps) {
    if (op.leftStart === op.leftEnd) {
      if (op.leftStart > a0 && op.leftStart < a1) {
        out.push({ kind: 'change', aStart: op.leftStart, aEnd: op.leftStart, cStart: op.rightStart, cEnd: op.rightEnd });
      }
      continue;
    }
    if (op.leftEnd <= a0 || op.leftStart >= a1) continue;
    const ovStart = Math.max(op.leftStart, a0);
    const ovEnd = Math.min(op.leftEnd, a1);
    if (op.kind === 'equal') {
      const cOff = ovStart - op.leftStart;
      out.push({ kind: 'equal', aStart: ovStart, aEnd: ovEnd, cStart: op.rightStart + cOff, cEnd: op.rightStart + cOff + (ovEnd - ovStart) });
    } else {
      out.push({ kind: 'change', aStart: ovStart, aEnd: ovEnd, cStart: op.rightStart, cEnd: op.rightEnd });
    }
  }
  return out;
}

function buildSynchronizedAgentGroups(baOps: readonly DiffOp[], acOps: readonly DiffOp[]): DiffOp[] {
  if (baOps.length === 0) return [];
  const merged: DiffOp[] = [];
  let idx = 0;
  while (idx < baOps.length) {
    let cur = { ...baOps[idx++] };
    while (idx < baOps.length) {
      const crosses = acOps.some((op) => op.kind === 'change' && op.leftStart < cur.rightEnd && op.leftEnd > cur.rightEnd);
      if (!crosses) break;
      const next = baOps[idx++];
      cur = {
        kind: cur.kind === 'equal' && next.kind === 'equal' ? 'equal' : 'change',
        leftStart: cur.leftStart,
        leftEnd: next.leftEnd,
        rightStart: cur.rightStart,
        rightEnd: next.rightEnd,
      };
    }
    merged.push(cur);
  }
  return merged;
}

function mapAgentToCurrentLine(acOps: readonly DiffOp[], aPos: number): number {
  for (const op of acOps) {
    if (aPos >= op.leftStart && aPos <= op.leftEnd) {
      return op.kind === 'equal' ? op.rightStart + (aPos - op.leftStart) : op.rightStart;
    }
  }
  const last = acOps[acOps.length - 1];
  return last ? last.rightEnd : 0;
}

function classifyTriple(B: readonly string[], A: readonly string[], C: readonly string[]): RawSegment[] {
  const baOps = diffLineArrays(B, A);
  const acOps = diffLineArrays(A, C);
  const groups = buildSynchronizedAgentGroups(baOps, acOps);
  const raw: RawSegment[] = [];
  const consumedInserts = new Set<number>();

  const push = (seg: RawSegment): void => {
    if (!seg.baseLines.length && !seg.agentLines.length && !seg.currentLines.length) return;
    const prev = raw[raw.length - 1];
    if (prev && prev.provenance === seg.provenance && seg.provenance !== 'ambiguous_conflict' && prev.reason === seg.reason) {
      prev.baseLines.push(...seg.baseLines);
      prev.agentLines.push(...seg.agentLines);
      prev.currentLines.push(...seg.currentLines);
      return;
    }
    raw.push(seg);
  };

  const emitHumanInsertAt = (aPos: number, bPos: number, atDeletion: boolean, deletedBase: string[]): void => {
    const ins = acOps.find((op) => op.kind === 'change' && op.leftStart === aPos && op.leftEnd === aPos);
    if (!ins || consumedInserts.has(aPos)) return;
    consumedInserts.add(aPos);
    const cLines = C.slice(ins.rightStart, ins.rightEnd);
    if (atDeletion) {
      const restored = arraysEqual(deletedBase, cLines);
      push({
        provenance: restored ? 'unchanged' : 'ambiguous_conflict',
        baseStart: bPos + 1,
        baseLines: [...deletedBase],
        agentStart: aPos + 1,
        agentLines: [],
        currentStart: ins.rightStart + 1,
        currentLines: cLines,
        reason: restored
          ? 'Human restored the exact lines removed by the agent.'
          : 'Agent deleted lines at the exact spot where you added new lines.',
      });
      return;
    }
    push({
      provenance: 'clean_human',
      baseStart: bPos + 1,
      baseLines: [],
      agentStart: aPos + 1,
      agentLines: [],
      currentStart: ins.rightStart + 1,
      currentLines: cLines,
      reason: 'Added by you — preserved untouched.',
    });
  };

  if (groups.length === 0) { emitHumanInsertAt(0, 0, false, []); return raw; }

  for (const g of groups) {
    const { leftStart: b0, leftEnd: b1, rightStart: a0, rightEnd: a1 } = g;

    if (g.kind === 'change' && a0 === a1) {
      const bLines = B.slice(b0, b1);
      const hasHumanInsert = acOps.some((op) => op.kind === 'change' && op.leftStart === a0 && op.leftEnd === a0);
      if (hasHumanInsert && !consumedInserts.has(a0)) {
        emitHumanInsertAt(a0, b0, true, bLines);
      } else {
        push({
          provenance: 'clean_agent',
          baseStart: b0 + 1,
          baseLines: bLines,
          agentStart: a0 + 1,
          agentLines: [],
          currentStart: mapAgentToCurrentLine(acOps, a0) + 1,
          currentLines: [],
          reason: 'Removed only by the agent — safe to restore.',
        });
      }
      continue;
    }

    emitHumanInsertAt(a0, b0, false, []);
    const slices = sliceHumanOps(acOps, a0, a1);

    if (g.kind === 'equal') {
      for (const s of slices) {
        const bStart = b0 + (s.aStart - a0);
        const bEnd = b0 + (s.aEnd - a0);
        push({
          provenance: s.kind === 'equal' ? 'unchanged' : 'clean_human',
          baseStart: bStart + 1,
          baseLines: B.slice(bStart, bEnd),
          agentStart: s.aStart + 1,
          agentLines: A.slice(s.aStart, s.aEnd),
          currentStart: s.cStart + 1,
          currentLines: C.slice(s.cStart, s.cEnd),
          reason: s.kind === 'equal' ? 'Unchanged context.' : 'Modified only by you — preserved untouched.',
        });
      }
      continue;
    }

    if (!slices.some((s) => s.kind === 'change')) {
      const cStart = slices.length > 0 ? slices[0].cStart : mapAgentToCurrentLine(acOps, a0);
      const cEnd = slices.length > 0 ? slices[slices.length - 1].cEnd : cStart;
      push({
        provenance: 'clean_agent',
        baseStart: b0 + 1,
        baseLines: B.slice(b0, b1),
        agentStart: a0 + 1,
        agentLines: A.slice(a0, a1),
        currentStart: cStart + 1,
        currentLines: C.slice(cStart, cEnd),
        reason: b0 === b1 ? 'Added only by the agent — safe to remove.' : 'Modified only by the agent — safe to revert to base.',
      });
      continue;
    }

    if (b0 === b1) {
      for (const s of slices) {
        const aLines = A.slice(s.aStart, s.aEnd);
        const cLines = C.slice(s.cStart, s.cEnd);
        if (s.kind === 'equal') {
          push({ provenance: 'clean_agent', baseStart: b0 + 1, baseLines: [], agentStart: s.aStart + 1, agentLines: aLines, currentStart: s.cStart + 1, currentLines: cLines, reason: 'Added only by the agent — safe to remove.' });
        } else if (cLines.length === 0) {
          push({ provenance: 'unchanged', baseStart: b0 + 1, baseLines: [], agentStart: s.aStart + 1, agentLines: aLines, currentStart: s.cStart + 1, currentLines: [], reason: 'You already removed these agent-added lines.' });
        } else {
          push({
            provenance: 'ambiguous_conflict',
            baseStart: b0 + 1,
            baseLines: [],
            agentStart: s.aStart + 1,
            agentLines: aLines,
            currentStart: s.cStart + 1,
            currentLines: cLines,
            reason: aLines.length === 0
              ? 'You inserted lines inside an agent-authored block — choose whether to keep or revert.'
              : 'You edited lines originally inserted by the agent — choose which version to keep.',
          });
        }
      }
      continue;
    }

    const wholeB = B.slice(b0, b1);
    const wholeA = A.slice(a0, a1);
    const cStartAll = slices[0].cStart;
    const cEndAll = slices[slices.length - 1].cEnd;
    const wholeC = C.slice(cStartAll, cEndAll);

    if (arraysEqual(wholeB, wholeC)) {
      push({ provenance: 'unchanged', baseStart: b0 + 1, baseLines: wholeB, agentStart: a0 + 1, agentLines: wholeA, currentStart: cStartAll + 1, currentLines: wholeC, reason: 'Your edits already match the base version.' });
      continue;
    }

    if (wholeB.length === wholeA.length) {
      for (const s of slices) {
        const relStart = s.aStart - a0;
        const relEnd = s.aEnd - a0;
        const bLines = B.slice(b0 + relStart, b0 + relEnd);
        const aLines = A.slice(s.aStart, s.aEnd);
        const cLines = C.slice(s.cStart, s.cEnd);
        if (s.kind === 'equal') {
          const same = arraysEqual(bLines, aLines);
          push({
            provenance: same ? 'unchanged' : 'clean_agent',
            baseStart: b0 + relStart + 1,
            baseLines: bLines,
            agentStart: s.aStart + 1,
            agentLines: aLines,
            currentStart: s.cStart + 1,
            currentLines: cLines,
            reason: same ? 'Unchanged context.' : 'Modified only by the agent — safe to revert to base.',
          });
        } else if (arraysEqual(bLines, cLines)) {
          push({ provenance: 'unchanged', baseStart: b0 + relStart + 1, baseLines: bLines, agentStart: s.aStart + 1, agentLines: aLines, currentStart: s.cStart + 1, currentLines: cLines, reason: 'Already matches base.' });
        } else if (arraysEqual(bLines, aLines) && bLines.length > 0) {
          push({ provenance: 'clean_human', baseStart: b0 + relStart + 1, baseLines: bLines, agentStart: s.aStart + 1, agentLines: aLines, currentStart: s.cStart + 1, currentLines: cLines, reason: 'Modified only by you — preserved untouched.' });
        } else {
          push({
            provenance: 'ambiguous_conflict',
            baseStart: b0 + relStart + 1,
            baseLines: bLines,
            agentStart: s.aStart + 1,
            agentLines: aLines,
            currentStart: s.cStart + 1,
            currentLines: cLines,
            reason: aLines.length === 0
              ? 'You inserted lines inside an agent-modified region — choose what to keep.'
              : 'Both the agent and you modified these lines — choose which version to keep.',
          });
        }
      }
      continue;
    }

    push({
      provenance: 'ambiguous_conflict',
      baseStart: b0 + 1,
      baseLines: wholeB,
      agentStart: a0 + 1,
      agentLines: wholeA,
      currentStart: cStartAll + 1,
      currentLines: wholeC,
      reason: 'Human edit interleaved inside a multi-line agent rewrite — review before reverting.',
    });
  }

  emitHumanInsertAt(A.length, B.length, false, []);
  return raw;
}

function groupSegmentsIntoHunks(raw: readonly RawSegment[]): { segments: ProvenanceSegment[]; hunks: SeparatedHunk[] } {
  const CONTEXT = 2;
  const GAP_MERGE = 3;
  const segments: ProvenanceSegment[] = raw.map((r, i) => ({
    id: `seg-${i}`,
    provenance: r.provenance,
    hunkIndex: -1,
    baseStartLine: r.baseStart,
    baseLines: r.baseLines,
    agentStartLine: r.agentStart,
    agentLines: r.agentLines,
    currentStartLine: r.currentStart,
    currentLines: r.currentLines,
    reason: r.reason,
  }));

  const changeIndices = segments.flatMap((s, i) => (s.provenance !== 'unchanged' ? [i] : []));
  if (changeIndices.length === 0) return { segments, hunks: [] };

  const clusters: Array<{ startIdx: number; endIdx: number }> = [];
  let curStart = changeIndices[0];
  let curEnd = changeIndices[0];
  for (let k = 1; k < changeIndices.length; k++) {
    const nextIdx = changeIndices[k];
    let between = 0;
    for (let j = curEnd + 1; j < nextIdx; j++) between += segments[j].currentLines.length;
    if (between <= GAP_MERGE) curEnd = nextIdx;
    else { clusters.push({ startIdx: curStart, endIdx: curEnd }); curStart = nextIdx; curEnd = nextIdx; }
  }
  clusters.push({ startIdx: curStart, endIdx: curEnd });

  const hunks: SeparatedHunk[] = clusters.map((cluster, hunkIndex) => {
    const hunkSegs: ProvenanceSegment[] = [];
    const before = cluster.startIdx > 0 ? segments[cluster.startIdx - 1] : null;
    if (before && before.provenance === 'unchanged' && before.currentLines.length > 0) {
      const drop = Math.max(0, before.currentLines.length - CONTEXT);
      hunkSegs.push({
        ...before,
        id: `${before.id}-lead-${hunkIndex}`,
        hunkIndex,
        baseStartLine: before.baseStartLine + drop,
        baseLines: before.baseLines.slice(drop),
        agentStartLine: before.agentStartLine + drop,
        agentLines: before.agentLines.slice(drop),
        currentStartLine: before.currentStartLine + drop,
        currentLines: before.currentLines.slice(drop),
      });
    }

    let hasCleanAgent = false;
    let hasCleanHuman = false;
    let hasAmbiguous = false;
    for (let i = cluster.startIdx; i <= cluster.endIdx; i++) {
      const seg = segments[i];
      seg.hunkIndex = hunkIndex;
      if (seg.provenance === 'clean_agent') hasCleanAgent = true;
      else if (seg.provenance === 'clean_human') hasCleanHuman = true;
      else if (seg.provenance === 'ambiguous_conflict') hasAmbiguous = true;
      hunkSegs.push(seg);
    }

    const after = cluster.endIdx + 1 < segments.length ? segments[cluster.endIdx + 1] : null;
    if (after && after.provenance === 'unchanged' && after.currentLines.length > 0) {
      hunkSegs.push({
        ...after,
        id: `${after.id}-trail-${hunkIndex}`,
        hunkIndex,
        baseLines: after.baseLines.slice(0, CONTEXT),
        agentLines: after.agentLines.slice(0, CONTEXT),
        currentLines: after.currentLines.slice(0, CONTEXT),
      });
    }

    const first = hunkSegs[0] ?? segments[cluster.startIdx];
    return { index: hunkIndex, baseStartLine: first.baseStartLine, currentStartLine: first.currentStartLine, segments: hunkSegs, hasCleanAgent, hasCleanHuman, hasAmbiguous };
  });

  return { segments, hunks };
}

function applyAmbiguousReplayRanges(
  raw: RawSegment[],
  ranges: readonly AmbiguousEditRange[],
): RawSegment[] {
  if (ranges.length === 0) return raw;
  return raw.map((seg) => {
    if (seg.provenance === 'unchanged' || seg.provenance === 'ambiguous_conflict') return seg;
    const segStart = seg.baseStart;
    const segEnd = seg.baseStart + Math.max(1, seg.baseLines.length) - 1;
    const match = ranges.find(
      (r) => segStart <= r.baseEndLine && segEnd >= r.baseStartLine,
    );
    if (!match) return seg;
    return {
      ...seg,
      provenance: 'ambiguous_conflict',
      agentLines:
        seg.agentLines.length === seg.baseLines.length && arraysEqual(seg.agentLines, seg.baseLines)
          ? [...match.candidateAgentLines]
          : seg.agentLines,
      reason: match.reason,
    };
  });
}

/** Analyze a file's base, agent-applied edits, and current working-tree text. */
export function analyzeAgentUndo(input: AnalyzeAgentUndoInput): AgentUndoPlan {
  const eol = detectEol(input.currentText, input.baseText);
  const trailingNewline = input.currentText.length > 0 ? input.currentText.endsWith('\n') : input.baseText.endsWith('\n');

  let agentText = input.agentText;
  let partialReconstruction = false;
  let reconstructionNotes: string[] = [];
  let ambiguousRanges: AmbiguousEditRange[] = [];
  if (agentText === undefined) {
    const rec = reconstructAgentText(input.baseText, input.agentEdits ?? []);
    agentText = rec.agentText;
    partialReconstruction = rec.partialReconstruction;
    reconstructionNotes = rec.notes;
    ambiguousRanges = rec.ambiguousRanges;
  } else {
    agentText = normalizeLf(agentText);
  }

  const raw = applyAmbiguousReplayRanges(
    classifyTriple(splitLines(input.baseText), splitLines(agentText), splitLines(input.currentText)),
    ambiguousRanges,
  );
  const { segments, hunks } = groupSegmentsIntoHunks(raw);

  const counts: AgentUndoCounts = {
    cleanAgentBlocks: 0, cleanAgentLines: 0, cleanHumanBlocks: 0, cleanHumanLines: 0,
    ambiguousBlocks: 0, ambiguousLines: 0, totalHunks: hunks.length, interleavedHunks: 0,
  };
  for (const s of segments) {
    if (s.provenance === 'clean_agent') { counts.cleanAgentBlocks++; counts.cleanAgentLines += Math.max(s.currentLines.length, s.baseLines.length); }
    else if (s.provenance === 'clean_human') { counts.cleanHumanBlocks++; counts.cleanHumanLines += Math.max(s.currentLines.length, s.baseLines.length); }
    else if (s.provenance === 'ambiguous_conflict') { counts.ambiguousBlocks++; counts.ambiguousLines += Math.max(s.currentLines.length, s.baseLines.length, s.agentLines.length); }
  }
  for (const h of hunks) {
    if (Number(h.hasCleanAgent) + Number(h.hasCleanHuman) + Number(h.hasAmbiguous) >= 2 || h.hasAmbiguous) counts.interleavedHunks++;
  }

  return { filePath: input.filePath, eol, trailingNewline, baseText: input.baseText, agentText, currentText: input.currentText, segments, hunks, counts, partialReconstruction, reconstructionNotes };
}

/** One-click deterministic undo of ONLY selected `clean_agent` portions.
 *  When `opts.revertCleanIds` is provided, unchecked clean blocks remain untouched. */
export function applyCleanAgentUndo(
  plan: AgentUndoPlan,
  opts?: { revertCleanIds?: ReadonlySet<string> },
): CleanUndoResult {
  const outLines: string[] = [];
  let revertedCleanBlocks = 0;
  let revertedCleanLines = 0;
  let preservedHumanBlocks = 0;
  const pendingConflictIds: string[] = [];

  for (const seg of plan.segments) {
    if (seg.provenance === 'clean_agent') {
      const shouldRevert = opts?.revertCleanIds ? opts.revertCleanIds.has(seg.id) : true;
      if (shouldRevert) {
        outLines.push(...seg.baseLines);
        revertedCleanBlocks++;
        revertedCleanLines += Math.max(seg.currentLines.length, seg.baseLines.length);
      } else {
        outLines.push(...seg.currentLines);
      }
    } else if (seg.provenance === 'clean_human') {
      outLines.push(...seg.currentLines);
      preservedHumanBlocks++;
    } else if (seg.provenance === 'ambiguous_conflict') {
      outLines.push(...seg.currentLines);
      pendingConflictIds.push(seg.id);
    } else {
      outLines.push(...seg.currentLines);
    }
  }
  return { text: joinLines(outLines, plan.eol, plan.trailingNewline), revertedCleanBlocks, revertedCleanLines, preservedHumanBlocks, pendingConflictIds };
}

function linesForConflictResolution(seg: ProvenanceSegment, resolution: ConflictResolution | undefined): string[] {
  if (!resolution || resolution.kind === 'keep_human') return seg.currentLines;
  if (resolution.kind === 'revert_to_base') return seg.baseLines;
  if (resolution.kind === 'keep_agent') return seg.agentLines;
  const custom = resolution.customText ?? '';
  return custom.length === 0 ? [] : normalizeLf(custom).split('\n');
}

/** Apply selective undo combining clean-agent reverts, preserved human edits,
 *  and explicit per-conflict user choices. */
export function applyResolvedUndo(
  plan: AgentUndoPlan,
  resolutions: Readonly<Record<string, ConflictResolution | undefined>>,
  opts?: { revertCleanIds?: ReadonlySet<string> },
): ResolvedUndoResult {
  const outLines: string[] = [];
  let revertedCleanBlocks = 0;
  let preservedHumanBlocks = 0;
  let resolvedConflictCount = 0;
  const unresolvedConflictIds: string[] = [];

  for (const seg of plan.segments) {
    if (seg.provenance === 'clean_agent') {
      const shouldRevert = opts?.revertCleanIds ? opts.revertCleanIds.has(seg.id) : true;
      if (shouldRevert) { outLines.push(...seg.baseLines); revertedCleanBlocks++; }
      else outLines.push(...seg.currentLines);
    } else if (seg.provenance === 'clean_human') {
      outLines.push(...seg.currentLines);
      preservedHumanBlocks++;
    } else if (seg.provenance === 'ambiguous_conflict') {
      const choice = resolutions[seg.id];
      if (choice) resolvedConflictCount++;
      else unresolvedConflictIds.push(seg.id);
      outLines.push(...linesForConflictResolution(seg, choice));
    } else {
      outLines.push(...seg.currentLines);
    }
  }
  return { text: joinLines(outLines, plan.eol, plan.trailingNewline), revertedCleanBlocks, preservedHumanBlocks, resolvedConflictCount, unresolvedConflictIds };
}

/** Build a live hunk-scoped preview of the resulting lines. */
export function buildResultingHunkPreview(
  hunk: SeparatedHunk,
  resolutions: Readonly<Record<string, ConflictResolution | undefined>>,
  opts?: { revertCleanIds?: ReadonlySet<string> },
): PreviewLine[] {
  const out: PreviewLine[] = [];
  let lineNo = hunk.currentStartLine;

  for (const seg of hunk.segments) {
    if (seg.provenance === 'unchanged') {
      for (const text of seg.currentLines) out.push({ segmentId: seg.id, provenance: 'unchanged', kind: 'context', lineNumber: lineNo++, text });
      continue;
    }
    if (seg.provenance === 'clean_human') {
      for (const text of seg.currentLines) out.push({ segmentId: seg.id, provenance: 'clean_human', kind: 'kept_human', lineNumber: lineNo++, text });
      continue;
    }
    if (seg.provenance === 'clean_agent') {
      const shouldRevert = opts?.revertCleanIds ? opts.revertCleanIds.has(seg.id) : true;
      if (shouldRevert) {
        for (const text of seg.currentLines) out.push({ segmentId: seg.id, provenance: 'clean_agent', kind: 'removed', lineNumber: null, text });
        for (const text of seg.baseLines) out.push({ segmentId: seg.id, provenance: 'clean_agent', kind: 'reverted', lineNumber: lineNo++, text });
      } else {
        for (const text of seg.currentLines) out.push({ segmentId: seg.id, provenance: 'clean_agent', kind: 'context', lineNumber: lineNo++, text });
      }
      continue;
    }
    const nextLines = linesForConflictResolution(seg, resolutions[seg.id]);
    if (!arraysEqual(seg.currentLines, nextLines)) {
      for (const text of seg.currentLines) out.push({ segmentId: seg.id, provenance: 'ambiguous_conflict', kind: 'removed', lineNumber: null, text });
    }
    for (const text of nextLines) out.push({ segmentId: seg.id, provenance: 'ambiguous_conflict', kind: 'resolved', lineNumber: lineNo++, text });
  }
  return out;
}
