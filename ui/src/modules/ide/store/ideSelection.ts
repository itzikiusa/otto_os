import type { IdeBufferHost } from './ideBufferPerf';
import type { IdeEditorSelectionRange } from './ideTypes';

export function computeFallbackSelection(content: string, cursorInfo: IdeBufferHost['cursorInfo']): IdeEditorSelectionRange {
  const first = cursorInfo.selections[0];
  if (first && first.anchor !== first.head) {
    const from = Math.max(0, Math.min(content.length, Math.min(first.anchor, first.head)));
    const to = Math.max(from, Math.min(content.length, Math.max(first.anchor, first.head)));
    const startLine = content.slice(0, from).split('\n').length;
    const slice = content.slice(from, to);
    return { from, to, startLine, endLine: startLine + Math.max(0, (slice.endsWith('\n') ? slice.slice(0, -1) : slice).split('\n').length - 1), text: slice };
  }
  const lines = content.split('\n');
  const ln = Math.max(1, Math.min(lines.length, cursorInfo.line || 1));
  let from = 0;
  for (let i = 0; i < ln - 1; i++) from += lines[i].length + 1;
  const text = lines[ln - 1] ?? '';
  return { from, to: from + text.length, startLine: ln, endLine: ln, text };
}

export function applyFallbackPrefixSuffix(cur: string, cursorInfo: IdeBufferHost['cursorInfo'], prefix: string, suffix: string): string {
  const lines = cur.split('\n');
  const selectedLines = new Set<number>();
  if (cursorInfo.selections.length > 0) {
    for (const sel of cursorInfo.selections) {
      const from = Math.min(sel.anchor, sel.head);
      const to = Math.max(sel.anchor, sel.head);
      const end = to > from && cur[to - 1] === '\n' ? to - 1 : to;
      const last = cur.slice(0, end).split('\n').length - 1;
      for (let ln = cur.slice(0, from).split('\n').length - 1; ln <= last; ln++) selectedLines.add(ln);
    }
  } else selectedLines.add(Math.max(0, cursorInfo.line - 1));
  return lines.map((txt, idx) => (selectedLines.has(idx) ? `${prefix}${txt}${suffix}` : txt)).join('\n');
}
