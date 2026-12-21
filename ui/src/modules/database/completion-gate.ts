// Where the DB query editor should NOT auto-open identifier completion: inside
// literals and comments (typing INSERT … VALUES data, prose). Reads the
// editor's syntax tree, so it is only as right as the tokenizer — the editor
// must run the connection's SQL dialect (`lib/sql-dialects.ts`), or MySQL `\'`
// escapes and `#` comments invert the string/code boundaries.

import { closeCompletion, insertCompletionText, pickedCompletion, snippetCompletion, type Completion } from '@codemirror/autocomplete';
import { ensureSyntaxTree, syntaxTree } from '@codemirror/language';
import type { EditorState } from '@codemirror/state';
import type { DbCompletionItem, DbCompletionKind } from '../../lib/api/types';

// Literal / comment syntax nodes (lang-sql, lang-javascript, the redis stream
// tokens).
const INERT_NODE_RE = /^(?:String|Number|LineComment|BlockComment|Comment|TemplateString|RegExp)$/i;

/**
 * True when `pos` sits in a literal/comment where completion is noise. With
 * `mongo`, a quoted object KEY (`{ "na|`) still completes field names — only
 * string VALUES are inert there.
 */
export function isInertAt(state: EditorState, pos: number, mongo: boolean): boolean {
  // Parse up to the cursor if the background parser hasn't reached it yet (a
  // programmatic jump far below a fresh paste), bounded to 20 ms.
  const tree = ensureSyntaxTree(state, pos, 20) ?? syntaxTree(state);
  const node = tree.resolveInner(pos, -1);
  if (!INERT_NODE_RE.test(node.name)) return false;
  if (
    mongo &&
    /^string$/i.test(node.name) &&
    !node.prevSibling &&
    /Property$/.test(node.parent?.name ?? '')
  ) {
    return false;
  }
  return true;
}

// Server completion kinds → CodeMirror completion "type" (drives the icon).
const CM_TYPE: Partial<Record<DbCompletionKind, string>> = {
  keyword: 'keyword', function: 'function', table: 'class', view: 'class', collection: 'class',
  column: 'property', field: 'property', database: 'namespace', command: 'method', operator: 'operator',
};

/** Server completion items as CodeMirror options. Index columns/fields and
 *  in-scope tables carry a higher score, so they sort above plain columns /
 *  keywords among matching options. */
export function toCompletions(items: readonly DbCompletionItem[], current?: () => boolean): Completion[] {
  return items.map((it) => ({
    label: it.label,
    type: CM_TYPE[it.kind] ?? 'variable',
    detail: it.detail ?? undefined,
    apply: current ? (view, completion, from, to) => {
      // An item can outlive its request while the popup remains open.
      if (!current()) {
        closeCompletion(view);
        return;
      }
      view.dispatch({
        ...insertCompletionText(view.state, it.insert_text ?? it.label, from, to),
        annotations: pickedCompletion.of(completion),
      });
    } : it.insert_text ?? undefined,
    boost: it.score ?? undefined,
  }));
}

const SNIPPETS = 'snippets/';
/** User snippets (C-134): a saved query named "snippets/sel" is offered when
 *  "sel" is typed and expands to its text, Tab moving through ${1:stops}. */
export function snippetCompletions(saved: readonly { name: string; statement: string }[]): Completion[] {
  return saved
    .filter((q) => q.name.startsWith(SNIPPETS) && q.name.length > SNIPPETS.length)
    .map((q) => snippetCompletion(q.statement, { label: q.name.slice(SNIPPETS.length), type: 'text', detail: 'snippet', boost: 99 }));
}
