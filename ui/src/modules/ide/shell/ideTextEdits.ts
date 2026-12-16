// Pure text-edit helpers for applying and previewing a language server's edits
// (1-based lines, UTF-16 columns, as `IdeTextEdit` carries them).

import type { IdeTextEdit } from '../store/ideTypes';

function lineStartsOf(src: string): number[] {
  const starts = [0];
  for (let i = 0; i < src.length; i++) if (src.charCodeAt(i) === 10) starts.push(i + 1);
  return starts;
}

export function textEditToOffsets(src: string, edit: IdeTextEdit): { from: number; to: number } {
  const starts = lineStartsOf(src);
  const toOff = (ln: number, col: number): number => {
    if (Math.floor(ln) > starts.length) return src.length; // past EOF: append (no trailing newline case)
    const idx = Math.max(0, Math.floor(ln) - 1);
    const lineStart = starts[idx];
    const limit = idx + 1 < starts.length ? starts[idx + 1] - 1 : src.length;
    return Math.min(limit, Math.max(lineStart, lineStart + Math.max(0, Math.floor(col) - 1)));
  };
  const from = toOff(edit.start_line, edit.start_col);
  const to = Math.max(from, toOff(edit.end_line, edit.end_col));
  return { from, to };
}

/** Edits at one position apply in their given order (gopls inserts a new file's lines as several edits at 0:0). */
export function applyTextEditsToString(src: string, edits: IdeTextEdit[]): string {
  const resolved = edits
    .map((e, i) => ({ ...textEditToOffsets(src, e), newText: e.new_text, i }))
    .sort((a, b) => b.from - a.from || b.to - a.to || b.i - a.i);
  let out = src;
  for (let i = 0; i < resolved.length; i++) {
    const r = resolved[i];
    out = out.slice(0, r.from) + r.newText + out.slice(r.to);
  }
  return out;
}


/** The changed block of a file, old beside new: the lines between the common head and tail (at most `max`). */
export function changedLines(before: string, after: string, max = 25): Array<{ line: number; before: string; after: string }> {
  const b = before.split('\n');
  const a = after.split('\n');
  let head = 0;
  while (head < b.length && head < a.length && b[head] === a[head]) head++;
  let tail = 0;
  while (tail < b.length - head && tail < a.length - head && b[b.length - 1 - tail] === a[a.length - 1 - tail]) tail++;
  const removed = b.slice(head, b.length - tail);
  const added = a.slice(head, a.length - tail);
  return Array.from({ length: Math.min(max, Math.max(removed.length, added.length)) }, (_, i) => ({ line: head + i + 1, before: removed[i] ?? '', after: added[i] ?? '' }));
}

/**
 * The preview's line on the files an edit writes straight to disk (none is open in a tab, so
 * ⌘Z in the editor cannot undo it): which, which are new, and whether Local History keeps
 * the version each replaces.
 */
export function diskWriteNote(written: string[], created: string[], history: boolean): string | undefined {
  const names = (paths: string[]): string => paths.map((p) => p.slice(p.lastIndexOf('/') + 1)).join(', ');
  const parts: string[] = [];
  if (written.length) parts.push(`Written to disk: ${names(written)}${history ? ' (Local History keeps the previous version)' : ''}`);
  if (created.length) parts.push(`Created: ${names(created)}`);
  return parts.length ? `${parts.join('. ')}. ⌘Z undoes only the open tabs.` : undefined;
}
