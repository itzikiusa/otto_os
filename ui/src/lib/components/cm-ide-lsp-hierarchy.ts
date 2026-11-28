// Call hierarchy (`textDocument/prepareCallHierarchy`, `callHierarchy/incomingCalls` /
// `outgoingCalls`) and type hierarchy (`textDocument/prepareTypeHierarchy`,
// `typeHierarchy/supertypes` / `subtypes`) from the language server attached to an
// editor. The Usages dock draws the answer as a tree and expands a node on demand.

import type { EditorView } from '@codemirror/view';
import { posToLsp } from './cm-ide-lsp-completion.ts';
import { fileUriToPath } from '../fileUri.ts';

export type HierarchyKind = 'call' | 'type';
/** Callers / callees for a call hierarchy, supertypes / subtypes for a type hierarchy. */
export type HierarchyDirection = 'incoming' | 'outgoing' | 'supertypes' | 'subtypes';

interface LspRange { start: { line: number; character: number }; end: { line: number; character: number } }
export interface RawHierarchyItem {
  name: string;
  kind: number;
  detail?: string;
  uri: string;
  range: LspRange;
  selectionRange: LspRange;
  data?: unknown;
}

/** One node: the symbol, and the 1-based place a click opens (a call site for a caller). */
export interface HierarchyEntry {
  item: RawHierarchyItem;
  name: string;
  detail: string;
  path: string;
  line: number;
  column: number;
  /** How many call sites the edge has (1 for a type hierarchy). */
  sites: number;
}

export interface LspHierarchySession {
  kind: HierarchyKind;
  roots: HierarchyEntry[];
  expand: (item: RawHierarchyItem, direction: HierarchyDirection) => Promise<HierarchyEntry[]>;
}

const PROVIDER: Record<HierarchyKind, string> = { call: 'callHierarchyProvider', type: 'typeHierarchyProvider' };
const PREPARE: Record<HierarchyKind, string> = { call: 'textDocument/prepareCallHierarchy', type: 'textDocument/prepareTypeHierarchy' };
const EXPAND: Record<HierarchyDirection, string> = {
  incoming: 'callHierarchy/incomingCalls',
  outgoing: 'callHierarchy/outgoingCalls',
  supertypes: 'typeHierarchy/supertypes',
  subtypes: 'typeHierarchy/subtypes',
};

export function hierarchyEntry(item: RawHierarchyItem, site?: LspRange, sites = 1): HierarchyEntry {
  const at = (site ?? item.selectionRange).start;
  return { item, name: item.name, detail: item.detail ?? '', path: fileUriToPath(item.uri), line: at.line + 1, column: at.character + 1, sites };
}

/** A server's expand answer as entries: a caller opens at its first call site; a callee or a type at its name. */
export function expandEntries(direction: HierarchyDirection, raw: unknown): HierarchyEntry[] {
  if (!Array.isArray(raw)) return [];
  if (direction === 'incoming') {
    return (raw as Array<{ from: RawHierarchyItem; fromRanges?: LspRange[] }>).filter((c) => c?.from)
      .map((c) => hierarchyEntry(c.from, c.fromRanges?.[0], Math.max(1, c.fromRanges?.length ?? 1)));
  }
  if (direction === 'outgoing') {
    return (raw as Array<{ to: RawHierarchyItem; fromRanges?: LspRange[] }>).filter((c) => c?.to)
      .map((c) => hierarchyEntry(c.to, undefined, Math.max(1, c.fromRanges?.length ?? 1)));
  }
  return (raw as RawHierarchyItem[]).filter((i) => i?.uri).map((i) => hierarchyEntry(i));
}

/**
 * Prepare a hierarchy at 1-based `line`/`column` of the file in `view`. `null` when no
 * ready language server owns the file; `'unsupported'` when it has no such hierarchy.
 */
export async function queryPooledLspHierarchy(view: EditorView, kind: HierarchyKind, line: number, column: number): Promise<LspHierarchySession | 'unsupported' | null> {
  const plugin = (await import('@marimo-team/codemirror-languageserver')).getLanguageServerPlugin(view);
  const doc = view.state.doc;
  if (!plugin?.client.ready || line < 1 || line > doc.lines) return null;
  const caps = (plugin.client as unknown as { capabilities?: Record<string, unknown> | null }).capabilities;
  if (!caps?.[PROVIDER[kind]]) return 'unsupported';
  const rpc = (plugin.client as unknown as { client?: { request: (m: string, p: unknown) => Promise<unknown> } }).client;
  if (!rpc) return null;
  const pos = Math.min(doc.line(line).to, doc.line(line).from + Math.max(0, column - 1));
  const res = await rpc.request(PREPARE[kind], { textDocument: { uri: plugin.documentUri }, position: posToLsp(doc, pos) });
  const roots = (Array.isArray(res) ? (res as RawHierarchyItem[]) : []).map((i) => hierarchyEntry(i));
  return {
    kind,
    roots,
    expand: async (item, direction) => expandEntries(direction, await rpc.request(EXPAND[direction], { item })),
  };
}
