// ⌘-click (Ctrl-click) a table name in the query editor opens its Structure
// (C-137). Only names the schema tree has already loaded resolve; anything
// else falls through to the editor's own ⌘-click (add a cursor).
import type { SchemaNode } from '../../lib/api/types';
import { database } from '../../lib/stores/database.svelte';

/** The identifier around `offset` in `text`, or '' . */
export function wordAt(text: string, offset: number): string {
  let a = offset, b = offset;
  while (a > 0 && /[\w$]/.test(text[a - 1])) a--;
  while (b < text.length && /[\w$]/.test(text[b])) b++;
  return text.slice(a, b);
}

/** The loaded table or view named `word` (case-insensitive), preferring one
 *  in the active database. */
export function tableNodeNamed(word: string, levels: Iterable<SchemaNode[]>, activeDb: string | null): SchemaNode | null {
  const w = word.toLowerCase();
  let hit: SchemaNode | null = null;
  for (const kids of levels) {
    for (const n of kids) {
      if ((n.kind !== 'table' && n.kind !== 'view') || n.label.toLowerCase() !== w) continue;
      if (!hit || (activeDb && n.id.startsWith(`db:${activeDb}/`))) hit = n;
    }
  }
  return w ? hit : null;
}

/** Capture-phase mousedown on the editor host: open the clicked table's Structure. */
export function openTableAtPoint(e: MouseEvent): void {
  if (!(e.metaKey || e.ctrlKey) || e.button !== 0) return;
  const r = document.caretRangeFromPoint?.(e.clientX, e.clientY);
  const node = r && r.startContainer.nodeType === Node.TEXT_NODE ? tableNodeNamed(wordAt(r.startContainer.textContent ?? '', r.startOffset), database.childrenCache.values(), database.activeDb || null) : null;
  if (!node) return;
  e.preventDefault();
  e.stopPropagation();
  void database.openObject(node);
}
