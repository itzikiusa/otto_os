// Pure diff-row & review-note indexing helpers for ThreadChangesTab.svelte.
import type { DiffLine, Hunk } from '../../lib/api/types';
import type { ReviewNote } from './runtime/reviewNotes';

export interface SplitRow {
  left: DiffLine | null;
  leftIdx: number;
  right: DiffLine | null;
  rightIdx: number;
}

export function buildSplitRows(lines: DiffLine[]): SplitRow[] {
  const out: SplitRow[] = [];
  let i = 0;
  while (i < lines.length) {
    const cur = lines[i];
    if (cur.origin === 'context') {
      out.push({ left: cur, leftIdx: i, right: cur, rightIdx: i });
      i++;
    } else if (cur.origin === 'del') {
      const dels: { line: DiffLine; idx: number }[] = [];
      while (i < lines.length && lines[i].origin === 'del') {
        dels.push({ line: lines[i], idx: i });
        i++;
      }
      const adds: { line: DiffLine; idx: number }[] = [];
      while (i < lines.length && lines[i].origin === 'add') {
        adds.push({ line: lines[i], idx: i });
        i++;
      }
      const max = Math.max(dels.length, adds.length);
      for (let k = 0; k < max; k++) {
        out.push({
          left: dels[k]?.line ?? null,
          leftIdx: dels[k]?.idx ?? -1,
          right: adds[k]?.line ?? null,
          rightIdx: adds[k]?.idx ?? -1,
        });
      }
    } else {
      out.push({ left: null, leftIdx: -1, right: cur, rightIdx: i });
      i++;
    }
  }
  return out;
}

export interface ShownHunk {
  hunk: Hunk;
  hIdx: number;
  /** A prefix of `hunk.lines` (indexes match the full hunk). */
  lines: DiffLine[];
  split: SplitRow[] | null;
}

/** The first `budget` diff lines across `hunks` (a long file renders and
 *  highlights a bounded prefix; "Show more" raises the budget). */
export function windowHunks(hunks: readonly Hunk[], budget: number, split: boolean): { shown: ShownHunk[]; hidden: number } {
  const shown: ShownHunk[] = [];
  let left = budget;
  let hidden = 0;
  hunks.forEach((hunk, hIdx) => {
    if (left <= 0) { hidden += hunk.lines.length; return; }
    const lines = hunk.lines.length > left ? hunk.lines.slice(0, left) : hunk.lines;
    hidden += hunk.lines.length - lines.length;
    left -= lines.length;
    shown.push({ hunk, hIdx, lines, split: split ? buildSplitRows(lines) : null });
  });
  return { shown, hidden };
}

/** O(1) lookup index mirroring `endsAt(note, line)` so diff rows don't filter per line. */
export interface LineNoteIndex {
  byNew: Map<number, ReviewNote[]>;
  byOldOnly: Map<number, ReviewNote[]>;
}

const EMPTY_NOTES: ReviewNote[] = [];

export function indexNotesByLine(notes: readonly ReviewNote[]): LineNoteIndex {
  const byNew = new Map<number, ReviewNote[]>();
  const byOldOnly = new Map<number, ReviewNote[]>();
  const last = (s: string): number | null => {
    if (!s) return null;
    const n = Number(s.split('–').at(-1));
    return Number.isFinite(n) ? n : null;
  };
  for (const n of notes) {
    const nl = last(n.newLines);
    if (nl !== null) {
      let arr = byNew.get(nl);
      if (!arr) byNew.set(nl, (arr = []));
      arr.push(n);
      continue;
    }
    const ol = last(n.oldLines);
    if (ol !== null) {
      let arr = byOldOnly.get(ol);
      if (!arr) byOldOnly.set(ol, (arr = []));
      arr.push(n);
    }
  }
  return { byNew, byOldOnly };
}

export function notesForLine(idx: LineNoteIndex, ln: Pick<DiffLine, 'old_line' | 'new_line'>): ReviewNote[] {
  if (ln.new_line != null) return idx.byNew.get(ln.new_line) ?? EMPTY_NOTES;
  if (ln.old_line != null) return idx.byOldOnly.get(ln.old_line) ?? EMPTY_NOTES;
  return EMPTY_NOTES;
}

export function kindTone(kind: string): 'ok' | 'warn' | 'bad' | 'info' | 'neutral' {
  switch (kind) {
    case 'added':
    case 'untracked':
      return 'ok';
    case 'deleted':
    case 'conflicted':
      return 'bad';
    case 'modified':
      return 'warn';
    default:
      return 'info';
  }
}

/** The letter before a changed file, as in Git: a new file reads "A" whether
 *  or not git knows it yet (`kindLabel` tells the two apart). */
export function kindLetter(kind: string): string {
  return kind === 'untracked' ? 'A' : kind === 'conflicted' ? '!' : kind.slice(0, 1).toUpperCase();
}

export function kindLabel(kind: string): string {
  switch (kind) {
    case 'added': return 'Added';
    case 'untracked': return 'Untracked';
    case 'deleted': return 'Deleted';
    case 'conflicted': return 'Conflicted';
    case 'modified': return 'Modified';
    case 'renamed': return 'Renamed';
    default: return kind.charAt(0).toUpperCase() + kind.slice(1);
  }
}
