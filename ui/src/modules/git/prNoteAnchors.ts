// Unpublished PR note anchoring & re-anchoring across head pushes, rebases,
// file moves, repeated lines and deleted anchors (OT-14.16).
// Pure TypeScript (no Svelte/DOM imports) so `node --test` verifies every case.
import type { DiffLine, DiffResp, FileDiff } from '../../lib/api/types';
import { safeJsonParse } from '../../lib/safeJson.ts';

export type DiffNoteSide = 'LEFT' | 'RIGHT';

export type AnchorConfidence = 'exact' | 'moved' | 'ambiguous' | 'outdated' | 'pending_verification';

export interface UnpublishedPrNote {
  id: string;
  /** PR identity key (e.g. `${repoId}#${prNumber}`). */
  prKey: string;
  /** Reviewed commit SHA when this note was anchored. */
  head_sha: string;
  /** File path at the reviewed revision. */
  path: string;
  /** Prior file path if the file was renamed at capture time. */
  old_path: string | null;
  /** Original diff side: LEFT (old/deleted) or RIGHT (new/added/context). */
  side: DiffNoteSide;
  /** Original old-side line number, when present. */
  old_line: number | null;
  /** Original new-side line number, when present. */
  new_line: number | null;
  /** Exact text of the anchored diff line (without +/- marker). */
  line_text: string;
  /** Up to 2 lines of surrounding context before the anchor on a compatible side. */
  context_before: readonly string[];
  /** Up to 2 lines of surrounding context after the anchor on a compatible side. */
  context_after: readonly string[];
  /** Local unpublished comment text (never posted automatically). */
  body: string;
  updated_at: number;
}

export interface AnchorCandidate {
  path: string;
  old_path: string | null;
  side: DiffNoteSide;
  old_line: number | null;
  new_line: number | null;
  line_text: string;
  context_before: readonly string[];
  context_after: readonly string[];
  renamed: boolean;
  contextScore: number;
  lineDelta: number;
}

export interface ReanchoredNote {
  note: UnpublishedPrNote;
  status: AnchorConfidence;
  reason: string;
  /** Present for 'exact' and 'moved'; null for 'ambiguous', 'outdated', and 'pending_verification'. */
  target: AnchorCandidate | null;
  /** Candidate locations when status is 'ambiguous' (must be confirmed explicitly). */
  candidates: readonly AnchorCandidate[];
  /** Path to open/load when status is 'pending_verification' (unloaded lazy hunks). */
  pendingPath?: string | null;
  headChanged: boolean;
  evaluatedHead: string | null;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem?(key: string): void;
}

const CONTEXT_WINDOW = 2;
const STORAGE_PREFIX = 'otto_pr_unpublished_notes:';

export function toNoteSide(side: 'old' | 'new'): DiffNoteSide {
  return side === 'old' ? 'LEFT' : 'RIGHT';
}

export function fromNoteSide(side: DiffNoteSide): 'old' | 'new' {
  return side === 'LEFT' ? 'old' : 'new';
}

export function sameHeadSha(a: string | null | undefined, b: string | null | undefined): boolean {
  const x = (a ?? '').trim().toLowerCase();
  const y = (b ?? '').trim().toLowerCase();
  if (!x || !y) return false;
  return x.length <= y.length ? y.startsWith(x) : x.startsWith(y);
}

/** Primary line number on the note's original diff side. */
export function noteLineNumber(anchor: Pick<UnpublishedPrNote, 'side' | 'old_line' | 'new_line'>): number | null {
  return anchor.side === 'LEFT' ? anchor.old_line : anchor.new_line;
}

/** Stable coordinate key within a PR, distinguishing LEFT/RIGHT and old/new lines. */
export function noteAnchorId(
  path: string,
  side: DiffNoteSide,
  oldLine: number | null,
  newLine: number | null,
): string {
  return `${path}\0${side}\0${oldLine ?? ''}\0${newLine ?? ''}`;
}

/**
 * Stable draft identity distinct from bare line coordinates (OT-14.16):
 * binds the draft to its reviewed `head_sha` so typing a new comment on head B
 * at the same coordinates never overwrites an unresolved draft from head A.
 */
export function noteDraftId(
  path: string,
  side: DiffNoteSide,
  oldLine: number | null,
  newLine: number | null,
  headSha: string | null | undefined,
): string {
  const rev = (headSha ?? '').trim().toLowerCase();
  const coords = noteAnchorId(path, side, oldLine, newLine);
  return rev ? `${rev}\0${coords}` : coords;
}

/** True when `note` matches the given `(path, side, oldLine, newLine)` coordinates. */
export function noteMatchesCoordinates(
  note: Pick<UnpublishedPrNote, 'path' | 'side' | 'old_line' | 'new_line'>,
  path: string,
  side: DiffNoteSide,
  oldLine: number | null,
  newLine: number | null,
): boolean {
  return (
    note.path === path &&
    note.side === side &&
    note.old_line === oldLine &&
    note.new_line === newLine
  );
}

function lineMatchesSide(line: DiffLine, side: DiffNoteSide): boolean {
  if (side === 'LEFT') return line.old_line !== null && line.origin !== 'add';
  return line.new_line !== null && line.origin !== 'del';
}

function lineNumberForSide(line: DiffLine, side: DiffNoteSide): number | null {
  return side === 'LEFT' ? line.old_line : line.new_line;
}

function extractContext(lines: readonly DiffLine[], idx: number, side: DiffNoteSide): {
  before: string[];
  after: string[];
} {
  const before: string[] = [];
  for (let i = idx - 1; i >= 0 && before.length < CONTEXT_WINDOW; i--) {
    if (lineMatchesSide(lines[i], side)) before.unshift(lines[i].content);
  }
  const after: string[] = [];
  for (let i = idx + 1; i < lines.length && after.length < CONTEXT_WINDOW; i++) {
    if (lineMatchesSide(lines[i], side)) after.push(lines[i].content);
  }
  return { before, after };
}

/** Capture a rich unpublished note anchor from the currently reviewed FileDiff. */
export function captureNoteAnchor(params: {
  id?: string;
  prKey: string;
  headSha: string;
  file: FileDiff;
  line: DiffLine;
  body: string;
  now?: number;
}): UnpublishedPrNote {
  const side: DiffNoteSide = params.line.new_line !== null ? 'RIGHT' : 'LEFT';
  let before: string[] = [];
  let after: string[] = [];
  outer: for (const hunk of params.file.hunks) {
    for (let i = 0; i < hunk.lines.length; i++) {
      const l = hunk.lines[i];
      if (
        l.old_line === params.line.old_line &&
        l.new_line === params.line.new_line &&
        l.origin === params.line.origin &&
        l.content === params.line.content
      ) {
        const ctx = extractContext(hunk.lines, i, side);
        before = ctx.before;
        after = ctx.after;
        break outer;
      }
    }
  }
  return {
    id: params.id ?? noteDraftId(params.file.path, side, params.line.old_line, params.line.new_line, params.headSha),
    prKey: params.prKey,
    head_sha: params.headSha.trim(),
    path: params.file.path,
    old_path: params.file.old_path ?? null,
    side,
    old_line: params.line.old_line,
    new_line: params.line.new_line,
    line_text: params.line.content,
    context_before: before,
    context_after: after,
    body: params.body,
    updated_at: params.now ?? Date.now(),
  };
}

function scoreContext(
  origBefore: readonly string[],
  origAfter: readonly string[],
  candBefore: readonly string[],
  candAfter: readonly string[],
): number {
  const total = origBefore.length + origAfter.length;
  if (total === 0) return 0;
  let hits = 0;
  for (let k = 1; k <= origBefore.length; k++) {
    const o = origBefore[origBefore.length - k];
    const c = candBefore[candBefore.length - k];
    if (c !== undefined && c === o) hits++;
  }
  for (let k = 0; k < origAfter.length; k++) {
    if (candAfter[k] !== undefined && candAfter[k] === origAfter[k]) hits++;
  }
  return hits / total;
}

function collectCandidatesInFile(
  note: UnpublishedPrNote,
  file: FileDiff,
  renamed: boolean,
): AnchorCandidate[] {
  const origLine = noteLineNumber(note);
  const out: AnchorCandidate[] = [];
  for (const hunk of file.hunks) {
    for (let i = 0; i < hunk.lines.length; i++) {
      const l = hunk.lines[i];
      if (!lineMatchesSide(l, note.side)) continue;
      if (l.content !== note.line_text) continue;
      const candLine = lineNumberForSide(l, note.side);
      const { before, after } = extractContext(hunk.lines, i, note.side);
      out.push({
        path: file.path,
        old_path: file.old_path ?? null,
        side: note.side,
        old_line: l.old_line,
        new_line: l.new_line,
        line_text: l.content,
        context_before: before,
        context_after: after,
        renamed,
        contextScore: scoreContext(note.context_before, note.context_after, before, after),
        lineDelta: origLine !== null && candLine !== null ? Math.abs(candLine - origLine) : Number.MAX_SAFE_INTEGER,
      });
    }
  }
  return out;
}

function findLineAtOriginalPosition(
  note: UnpublishedPrNote,
  file: FileDiff,
): { sameSide: DiffLine | null; oppositeSide: DiffLine | null } {
  const origLine = noteLineNumber(note);
  if (origLine === null) return { sameSide: null, oppositeSide: null };
  const oppSide: DiffNoteSide = note.side === 'LEFT' ? 'RIGHT' : 'LEFT';
  let sameSide: DiffLine | null = null;
  let oppositeSide: DiffLine | null = null;
  for (const hunk of file.hunks) {
    for (const l of hunk.lines) {
      if (!sameSide && lineMatchesSide(l, note.side) && lineNumberForSide(l, note.side) === origLine) {
        sameSide = l;
      }
      if (!oppositeSide && lineMatchesSide(l, oppSide) && lineNumberForSide(l, oppSide) === origLine) {
        oppositeSide = l;
      }
    }
  }
  return { sameSide, oppositeSide };
}

function sortCandidates(cands: AnchorCandidate[]): AnchorCandidate[] {
  return [...cands].sort((a, b) => {
    if (b.contextScore !== a.contextScore) return b.contextScore - a.contextScore;
    if (a.renamed !== b.renamed) return a.renamed ? 1 : -1;
    return a.lineDelta - b.lineDelta;
  });
}

function sameCoordinates(note: UnpublishedPrNote, c: AnchorCandidate): boolean {
  return c.path === note.path && c.side === note.side && c.old_line === note.old_line && c.new_line === note.new_line;
}

function moveDescription(note: UnpublishedPrNote, target: AnchorCandidate): string {
  const fromLine = noteLineNumber(note);
  const toLine = noteLineNumber(target);
  const sideLabel = target.side === 'LEFT' ? 'old side' : 'new side';
  if (target.renamed || target.path !== note.path) {
    return toLine !== null
      ? `File moved to ${target.path} (line ${toLine}, ${sideLabel})`
      : `File moved to ${target.path}`;
  }
  if (fromLine !== null && toLine !== null && fromLine !== toLine) {
    return `Shifted from line ${fromLine} to line ${toLine} (${sideLabel})`;
  }
  return `Re-anchored on ${target.path} (${sideLabel})`;
}

/**
 * Re-anchor a single unpublished PR note against an updated DiffResp and head SHA.
 * - Preserves original reviewed head_sha, LEFT/RIGHT diff side, and old/new line numbers.
 * - Handles file renames/moves, line shifts, repeated identical lines (ambiguous -> requires confirmation),
 *   and deleted/edited anchors (outdated -> kept local with old context, never silently attached).
 */
export function reanchorNote(
  note: UnpublishedPrNote,
  nextDiff: DiffResp,
  nextHeadSha: string | null | undefined,
): ReanchoredNote {
  const evaluatedHead = (nextHeadSha ?? '').trim() || null;
  const headChanged = !!(note.head_sha && evaluatedHead && !sameHeadSha(note.head_sha, evaluatedHead));

  // 1. Resolve file: exact path first, then explicit git rename (old_path match).
  const exactFile = nextDiff.files.find((f) => f.path === note.path) ?? null;
  const renamedFile =
    exactFile === null
      ? (nextDiff.files.find(
          (f) => f.old_path === note.path || (note.old_path !== null && f.old_path === note.old_path),
        ) ?? null)
      : null;

  const targetFile = exactFile ?? renamedFile;
  const wasRenamed = exactFile === null && renamedFile !== null;

  // If the file is present but hunks are omitted (lazy summary not loaded yet):
  // when the head changed or file was renamed, NEVER fabricate a moved target or
  // contextScore=1 from the old note — mark `pending_verification` until the
  // updated patch is loaded and actual candidates can be evaluated (OT-14.16).
  if (targetFile && targetFile.hunks.length === 0 && targetFile.hunks_omitted) {
    if (headChanged || wasRenamed) {
      return {
        note,
        status: 'pending_verification',
        reason: `Load ${targetFile.path} to verify this note against ${evaluatedHead?.slice(0, 7) ?? 'the updated head'} before re-anchoring`,
        target: null,
        candidates: [],
        pendingPath: targetFile.path,
        headChanged,
        evaluatedHead,
      };
    }
    return {
      note,
      status: 'exact',
      reason: 'Anchor pending diff load on same head',
      target: {
        path: targetFile.path,
        old_path: targetFile.old_path ?? null,
        side: note.side,
        old_line: note.old_line,
        new_line: note.new_line,
        line_text: note.line_text,
        context_before: note.context_before,
        context_after: note.context_after,
        renamed: false,
        contextScore: 1,
        lineDelta: 0,
      },
      candidates: [],
      pendingPath: targetFile.path,
      headChanged,
      evaluatedHead,
    };
  }

  let candidates: AnchorCandidate[] = [];
  if (targetFile) {
    candidates = collectCandidatesInFile(note, targetFile, wasRenamed);
  } else {
    // File was moved/renamed across a force-push without explicit old_path metadata:
    // search other loaded files on the SAME diff side only.
    for (const f of nextDiff.files) {
      if (f.hunks.length === 0) continue;
      candidates.push(...collectCandidatesInFile(note, f, true));
    }
  }

  // 2. Zero matches on the original diff side -> outdated (NEVER silently attach to wrong side or edited line).
  if (candidates.length === 0) {
    let reason = targetFile
      ? 'Original line was removed in the updated diff'
      : `File ${note.path} is no longer in this pull request diff`;
    if (targetFile) {
      const pos = findLineAtOriginalPosition(note, targetFile);
      if (pos.sameSide) {
        reason = `Line ${noteLineNumber(note)} on ${note.side} side now has different code`;
      } else if (pos.oppositeSide) {
        reason = `Original ${note.side}-side anchor was removed (only ${note.side === 'LEFT' ? 'RIGHT' : 'LEFT'} side exists at line ${noteLineNumber(note)})`;
      }
    }
    return {
      note,
      status: 'outdated',
      reason,
      target: null,
      candidates: [],
      headChanged,
      evaluatedHead,
    };
  }

  const sorted = sortCandidates(candidates);

  // 3. Single unambiguous match.
  if (sorted.length === 1) {
    const only = sorted[0];
    if (sameCoordinates(note, only)) {
      return {
        note,
        status: 'exact',
        reason: headChanged ? 'Anchor unchanged on updated revision' : 'Anchored at original line',
        target: only,
        candidates: [],
        headChanged,
        evaluatedHead,
      };
    }
    // If file wasn't explicitly linked via path/old_path, require confirmation when context doesn't match strongly.
    if (!targetFile && only.contextScore < 1) {
      return {
        note,
        status: 'ambiguous',
        reason: `File ${note.path} moved — confirm match in ${only.path}`,
        target: null,
        candidates: sorted,
        headChanged,
        evaluatedHead,
      };
    }
    return {
      note,
      status: 'moved',
      reason: moveDescription(note, only),
      target: only,
      candidates: [],
      headChanged,
      evaluatedHead,
    };
  }

  // 4. Multiple matches (repeated identical line):
  // Only auto-resolve when the exact original coordinates still exist with identical context on the same head,
  // OR when one candidate has a 100% surrounding-context match and every other candidate scores strictly lower.
  if (!headChanged) {
    const exactHit = sorted.find((c) => sameCoordinates(note, c));
    if (exactHit) {
      return {
        note,
        status: 'exact',
        reason: 'Anchored at original line',
        target: exactHit,
        candidates: [],
        headChanged: false,
        evaluatedHead,
      };
    }
  }

  const hasContext = note.context_before.length + note.context_after.length > 0;
  const best = sorted[0];
  const second = sorted[1];
  if (hasContext && best.contextScore === 1 && second.contextScore < 1) {
    const exactCoords = sameCoordinates(note, best);
    return {
      note,
      status: exactCoords ? 'exact' : 'moved',
      reason: exactCoords ? 'Anchor unchanged on updated revision' : moveDescription(note, best),
      target: best,
      candidates: [],
      headChanged,
      evaluatedHead,
    };
  }

  return {
    note,
    status: 'ambiguous',
    reason: `${sorted.length} matching lines found on ${note.side} side — confirm the intended anchor`,
    target: null,
    candidates: sorted,
    headChanged,
    evaluatedHead,
  };
}

export function reanchorNotes(
  notes: readonly UnpublishedPrNote[],
  nextDiff: DiffResp,
  nextHeadSha: string | null | undefined,
): ReanchoredNote[] {
  return notes.map((n) => reanchorNote(n, nextDiff, nextHeadSha));
}

/** Explicitly confirm a candidate anchor for a moved/ambiguous note, binding it to the new head SHA. */
export function confirmReanchoredNote(
  note: UnpublishedPrNote,
  candidate: AnchorCandidate,
  nextHeadSha: string | null | undefined,
  now = Date.now(),
): UnpublishedPrNote {
  const head = (nextHeadSha ?? '').trim() || note.head_sha;
  return {
    ...note,
    id: noteAnchorId(candidate.path, candidate.side, candidate.old_line, candidate.new_line),
    head_sha: head,
    path: candidate.path,
    old_path: candidate.old_path,
    side: candidate.side,
    old_line: candidate.old_line,
    new_line: candidate.new_line,
    line_text: candidate.line_text,
    context_before: [...candidate.context_before],
    context_after: [...candidate.context_after],
    updated_at: now,
  };
}

function defaultStorage(): StorageLike | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

export function loadUnpublishedNotes(prKey: string | undefined, storage: StorageLike | null = defaultStorage()): UnpublishedPrNote[] {
  if (!prKey || !storage) return [];
  try {
    const raw = storage.getItem(STORAGE_PREFIX + prKey);
    if (!raw) return [];
    const parsed = safeJsonParse<unknown>(raw, null);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (n): n is UnpublishedPrNote =>
        !!n &&
        typeof n.id === 'string' &&
        typeof n.path === 'string' &&
        (n.side === 'LEFT' || n.side === 'RIGHT') &&
        typeof n.body === 'string' &&
        n.body.trim() !== '',
    );
  } catch {
    return [];
  }
}

export function saveUnpublishedNotes(
  prKey: string | undefined,
  notes: readonly UnpublishedPrNote[],
  storage: StorageLike | null = defaultStorage(),
): void {
  if (!prKey || !storage) return;
  try {
    const nonEmpty = notes.filter((n) => n.body.trim() !== '');
    if (nonEmpty.length === 0) storage.removeItem?.(STORAGE_PREFIX + prKey);
    else storage.setItem(STORAGE_PREFIX + prKey, JSON.stringify(nonEmpty));
  } catch {
    /* ignore storage quota / private mode errors */
  }
}

export function upsertUnpublishedNote(
  notes: readonly UnpublishedPrNote[],
  next: UnpublishedPrNote,
): UnpublishedPrNote[] {
  const trimmed = next.body.trim();
  if (!trimmed) return notes.filter((n) => n.id !== next.id);
  const idx = notes.findIndex((n) => n.id === next.id);
  if (idx < 0) return [...notes, next];
  const copy = notes.slice();
  copy[idx] = next;
  return copy;
}

export function removeUnpublishedNote(
  notes: readonly UnpublishedPrNote[],
  id: string,
): UnpublishedPrNote[] {
  return notes.filter((n) => n.id !== id);
}

/** Locate the DiffLine matching `(oldLine, newLine)` inside a FileDiff. */
export function findDiffLine(file: FileDiff, oldLine: number | null, newLine: number | null): DiffLine | null {
  for (const h of file.hunks) {
    for (const l of h.lines) {
      if (l.old_line === oldLine && l.new_line === newLine) return l;
    }
  }
  return null;
}

/** Remove ONLY the draft note belonging to `(coordinates, headSha)` (OT-14.16).
 *  Preserves unresolved drafts at the same coordinates from earlier heads. */
export function removeUnpublishedNoteForHead(
  notes: readonly UnpublishedPrNote[],
  path: string,
  side: DiffNoteSide,
  oldLine: number | null,
  newLine: number | null,
  headSha: string | null | undefined,
): UnpublishedPrNote[] {
  const rev = (headSha ?? '').trim();
  return notes.filter((n) => {
    if (!noteMatchesCoordinates(n, path, side, oldLine, newLine)) return true;
    if (rev && n.head_sha && !sameHeadSha(n.head_sha, rev)) return true;
    return false;
  });
}

/** Sync an active composer's text into the unpublished local notes list.
 *  Uses revision-scoped draft identity so typing, saving, or clearing on head B
 *  never overwrites or discards an unresolved draft from head A at the same
 *  coordinates (OT-14.16). */
export function syncComposerDraftNote(params: {
  notes: readonly UnpublishedPrNote[];
  prKey: string;
  headSha: string;
  file: FileDiff | undefined;
  composer: { path: string; side: 'old' | 'new'; oldLine: number | null; newLine: number | null };
  body: string;
}): UnpublishedPrNote[] | null {
  const side = toNoteSide(params.composer.side);
  const existingForHead = params.notes.find(
    (n) =>
      noteMatchesCoordinates(n, params.composer.path, side, params.composer.oldLine, params.composer.newLine) &&
      (!params.headSha.trim() || !n.head_sha || sameHeadSha(n.head_sha, params.headSha)),
  );
  if (params.body.trim() === '') {
    if (!existingForHead) return null;
    return removeUnpublishedNote(params.notes, existingForHead.id);
  }
  if (!params.file) return null;
  const line =
    findDiffLine(params.file, params.composer.oldLine, params.composer.newLine) ??
    { old_line: params.composer.oldLine, new_line: params.composer.newLine, origin: params.composer.side === 'old' ? 'del' : 'add', content: '' };
  const targetId =
    existingForHead?.id ??
    noteDraftId(params.composer.path, side, params.composer.oldLine, params.composer.newLine, params.headSha);
  const note = captureNoteAnchor({
    id: targetId,
    prKey: params.prKey,
    headSha: params.headSha,
    file: params.file,
    line,
    body: params.body,
  });
  return upsertUnpublishedNote(params.notes, note);
}

/** Look up an exact-matched draft body for a freshly opened composer line (never returns outdated/ambiguous/pending notes). */
export function findExactDraftBody(
  reanchored: readonly ReanchoredNote[],
  path: string,
  side: 'old' | 'new',
  oldLine: number | null,
  newLine: number | null,
  headSha?: string | null,
): string | undefined {
  const noteSide = toNoteSide(side);
  const rev = (headSha ?? '').trim();
  const exactMatches = reanchored.filter(
    (rn) =>
      rn.status === 'exact' &&
      noteMatchesCoordinates(rn.note, path, noteSide, oldLine, newLine),
  );
  if (exactMatches.length === 0) return undefined;
  if (rev) {
    const sameRev = exactMatches.find((rn) => sameHeadSha(rn.note.head_sha, rev));
    if (sameRev) return sameRev.note.body;
  }
  return exactMatches[0]?.note.body;
}

/** Resolve initial composer text when opening a line composer (OT-14.16).
 *  In PR mode with a stable `stateKey`, revision-aware `reanchored` notes are
 *  authoritative: outdated, ambiguous, or pending_verification drafts NEVER
 *  auto-populate the new revision without explicit confirmation. */
export function resolveComposerOpenText(params: {
  prMode: boolean;
  stateKey: string | undefined;
  reanchored: readonly ReanchoredNote[];
  fallbackDrafts: ReadonlyMap<string, string>;
  fallbackKey: string;
  composer: { path: string; side: 'old' | 'new'; oldLine: number | null; newLine: number | null };
  headSha?: string | null;
}): string {
  if (params.prMode && params.stateKey) {
    return (
      findExactDraftBody(
        params.reanchored,
        params.composer.path,
        params.composer.side,
        params.composer.oldLine,
        params.composer.newLine,
        params.headSha,
      ) ?? ''
    );
  }
  return params.fallbackDrafts.get(params.fallbackKey) ?? '';
}

/** Revision-scoped fallback key for local composer drafts (OT-14.16). */
export function composerDraftKey(
  stateKey: string | undefined,
  c: { path: string; side: string; line: number },
  headSha?: string | null,
): string {
  const head = (headSha ?? '').trim();
  return head
    ? `${stateKey ?? ''}\0${head}\0${c.path}\0${c.side}\0${c.line}`
    : `${stateKey ?? ''}\0${c.path}\0${c.side}\0${c.line}`;
}

/** Delete any fallback composerDrafts entries belonging to a discarded PR note across revisions. */
export function purgeFallbackDraftsForNote(
  drafts: Map<string, string>,
  stateKey: string | undefined,
  note: Pick<UnpublishedPrNote, 'path' | 'side' | 'old_line' | 'new_line'>,
): void {
  const side = fromNoteSide(note.side);
  const line = noteLineNumber(note);
  const prefix = `${stateKey ?? ''}\0`;
  const suffix = `\0${note.path}\0${side}\0${line ?? ''}`;
  for (const k of [...drafts.keys()]) {
    if (k.startsWith(prefix) && k.endsWith(suffix)) drafts.delete(k);
  }
}
