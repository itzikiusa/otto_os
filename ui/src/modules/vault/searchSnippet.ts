// A search hit's snippet as HTML. The daemon marks matches with ‹ ›; everything
// else is escaped. Only a balanced ‹…› pair (no nested ‹) becomes a <mark>: a
// stray literal ‹ or › in the note stays text instead of opening or closing tags.
import { escapeHtml } from '../../lib/html';

export function renderSnippet(s: string): string {
  return escapeHtml(s).replace(/‹([^‹›]*)›/g, '<mark>$1</mark>');
}
