// Requests a host makes of the language server attached to an editor (rename, quick
// fixes, references). Split out of
// `cm-ide-lsp.ts` (the pooled client); marimo loads on demand like there.

import type { EditorView } from '@codemirror/view';
import {
  flattenWorkspaceEditTextEdits,
  parseLspWorkspaceEdit,
  posToLsp,
  type LspFileTextEdit,
  type ParsedLspWorkspaceEdit,
} from './cm-ide-lsp-completion.ts';
import { validateTextOnlyRenameEdit } from './cm-ide-lsp-workspace-edit.ts';
import { normalizeLocations } from './cm-ide-lsp-dive.ts';
import { pooledLspDocumentVersionFor } from './cm-ide-lsp.ts';

export { validateTextOnlyRenameEdit };

type RpcRequester = { request: (method: string, params: unknown) => Promise<unknown> };

let marimoModCache: typeof import('@marimo-team/codemirror-languageserver') | null = null;
let marimoModPromise: Promise<typeof import('@marimo-team/codemirror-languageserver')> | null = null;

async function pluginOf(view: EditorView) {
  const mod = marimoModCache ?? await (marimoModPromise ??= import('@marimo-team/codemirror-languageserver').then((m) => ((marimoModCache = m), m)));
  return mod.getLanguageServerPlugin(view);
}

function rpcOf(client: object): RpcRequester | null {
  return (client as { client?: RpcRequester }).client ?? null;
}

/**
 * Ask the language server attached to `view` to rename the symbol at 1-based `line`/`column`.
 * `null` when no ready server with rename support owns the file (the caller then
 * falls back to the daemon's text match). Throws `LspWorkspaceEditError` if the server
 * returns an incomplete, unsupported, or stale-revision `WorkspaceEdit` so the caller
 * blocks the rename instead of silently applying partial edits or falling back to text match.
 */
export async function queryPooledLspRename(view: EditorView, line: number, column: number, newName: string): Promise<LspFileTextEdit[] | null> {
  const plugin = await pluginOf(view);
  const doc = view.state.doc;
  if (!plugin?.client.ready || !plugin.client.hasCapability('textDocument/rename') || line < 1 || line > doc.lines) return null;
  const rpc = rpcOf(plugin.client);
  if (!rpc) return null;
  const pos = Math.min(doc.line(line).to, doc.line(line).from + Math.max(0, column - 1));
  let res: unknown;
  try {
    res = await rpc.request('textDocument/rename', { textDocument: { uri: plugin.documentUri }, position: posToLsp(doc, pos), newName });
  } catch {
    return null;
  }
  const pluginVer = (plugin as unknown as { documentVersion?: number }).documentVersion;
  return validateTextOnlyRenameEdit(res, plugin.documentUri, pluginVer, pooledLspDocumentVersionFor);
}

/** One server quick fix at a line, as concrete edits (incomplete/unsupported edits are rejected). */
export interface PooledLspQuickFix {
  title: string;
  kind?: string;
  isPreferred: boolean;
  edits: LspFileTextEdit[];
  workspaceEdit?: ParsedLspWorkspaceEdit;
}

/**
 * The server's `quickfix` code actions for 1-based `line`, with the diagnostics shown on
 * that line in the request context. `null` when no ready server with code actions owns
 * the file (the caller then uses Otto's heuristics).
 */
export async function queryPooledLspCodeActions(view: EditorView, line: number): Promise<PooledLspQuickFix[] | null> {
  const plugin = await pluginOf(view);
  const doc = view.state.doc;
  if (!plugin?.client.ready || !plugin.client.hasCapability('textDocument/codeAction') || line < 1 || line > doc.lines) return null;
  const ln = doc.line(line);
  try {
    type RawAction = { title: string; kind?: string; isPreferred?: boolean; edit?: unknown };
    const raw = ((await plugin.requestCodeActions(view, { start: posToLsp(doc, ln.from), end: posToLsp(doc, ln.to) }, ['quickfix'])) ?? []) as RawAction[];
    // `resolveCodeAction` is private in the typings; it resolves only what lacks an edit.
    // Parallelize resolution and cap at 3 candidates so hover/quick-fix never serializes N round-trips.
    const resolve = (plugin as unknown as { resolveCodeAction: (a: RawAction) => Promise<RawAction> }).resolveCodeAction.bind(plugin);
    const candidates = raw
      .filter((item) => !item.kind || item.kind.startsWith('quickfix'))
      .slice(0, 3);
    const resolved = await Promise.all(candidates.map((item) => resolve(item).catch(() => item)));
    const out: PooledLspQuickFix[] = [];
    for (const action of resolved) {
      const plan = parseLspWorkspaceEdit(action.edit);
      if (plan.error) continue;
      const edits = flattenWorkspaceEditTextEdits(plan);
      if (plan.operations.length > 0) {
        out.push({ title: action.title, kind: 'quickfix', isPreferred: Boolean(action.isPreferred), edits, workspaceEdit: plan });
      }
    }
    return out;
  } catch {
    return null;
  }
}

/** The server's `textDocument/references` at 1-based `line`/`column`; `null` without a ready server that has them. */
export async function queryPooledLspReferences(view: EditorView, line: number, column: number): Promise<Array<{ path: string; line: number; column: number }> | null> {
  const plugin = await pluginOf(view);
  const doc = view.state.doc;
  if (!plugin?.client.ready || !plugin.client.hasCapability('textDocument/references') || line < 1 || line > doc.lines) return null;
  const rpc = rpcOf(plugin.client);
  if (!rpc) return null;
  const pos = Math.min(doc.line(line).to, doc.line(line).from + Math.max(0, column - 1));
  try {
    const res = await rpc.request('textDocument/references', { textDocument: { uri: plugin.documentUri }, position: posToLsp(doc, pos), context: { includeDeclaration: true } });
    return normalizeLocations(res);
  } catch {
    return null;
  }
}

/** Query clangd's `textDocument/switchSourceHeader` extension for the active C/C++ buffer. */
export async function queryPooledLspSwitchSourceHeader(view: EditorView): Promise<string | null> {
  const plugin = await pluginOf(view);
  if (!plugin?.client.ready) return null;
  const rpc = rpcOf(plugin.client);
  if (!rpc) return null;
  try {
    const res = await rpc.request('textDocument/switchSourceHeader', { uri: plugin.documentUri });
    return typeof res === 'string' && res.trim() ? res.trim() : null;
  } catch {
    return null;
  }
}
