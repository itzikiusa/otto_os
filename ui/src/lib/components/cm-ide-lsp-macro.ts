// rust-analyzer's "Expand macro recursively": the `rust-analyzer/expandMacro` extension
// request at a position of the file in an editor. It answers for a macro call
// (`vec!`, `println!`, a `macro_rules!` one) and for a proc-macro derive with the
// caret on the derive's name; built-in derives (`Debug`, `Clone`) answer nothing.

import type { EditorView } from '@codemirror/view';
import { posToLsp } from './cm-ide-lsp-completion.ts';

export interface ExpandedMacro {
  name: string;
  expansion: string;
}

/**
 * Expand the macro at 1-based `line`/`column` of the file in `view`. `null` when no
 * ready language server owns the file; `'none'` when there is no macro to expand there.
 */
export async function expandMacroInView(view: EditorView, line: number, column: number): Promise<ExpandedMacro | 'none' | null> {
  const plugin = (await import('@marimo-team/codemirror-languageserver')).getLanguageServerPlugin(view);
  const doc = view.state.doc;
  if (!plugin?.client.ready || line < 1 || line > doc.lines) return null;
  const rpc = (plugin.client as unknown as { client?: { request: (m: string, p: unknown) => Promise<unknown> } }).client;
  if (!rpc) return null;
  const pos = Math.min(doc.line(line).to, doc.line(line).from + Math.max(0, column - 1));
  const res = (await rpc.request('rust-analyzer/expandMacro', { textDocument: { uri: plugin.documentUri }, position: posToLsp(doc, pos) })) as Partial<ExpandedMacro> | null;
  return typeof res?.expansion === 'string' ? { name: res.name || 'macro', expansion: res.expansion } : 'none';
}
