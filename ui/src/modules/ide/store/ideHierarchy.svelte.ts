// Call / type hierarchy shown in the Usages dock (`IdeHierarchyTree.svelte`): the
// prepared symbol at the caret is the root; a node loads its callers / callees
// (or supertypes / subtypes) from the language server when it is opened.

import type {
  HierarchyDirection,
  HierarchyEntry,
  HierarchyKind,
  LspHierarchySession,
} from '../../../lib/components/cm-ide-lsp-hierarchy';
import { latestOnly } from '../../../lib/latest';
import { loadErrorText } from '../../../lib/loadError';

export interface HierarchyNode {
  key: string;
  entry: HierarchyEntry;
  depth: number;
  open: boolean;
  loading: boolean;
  /** null until opened once; [] is a leaf. */
  children: HierarchyNode[] | null;
  error: string | null;
}

export interface IdeHierarchyHost {
  openBottomTab(tab: 'usages'): void;
}

/** Asks the language server of one editor to prepare the hierarchy. */
export type HierarchyQuery = () => Promise<LspHierarchySession | 'unsupported' | null>;

/** The hierarchy at a 1-based place (default: the caret) of the editor that holds `el` (null: no editor). */
export function hierarchyQueryAt(el: Element | null, kind: HierarchyKind, line?: number, column?: number): HierarchyQuery {
  return async () => {
    const editor = el?.closest('.cm-editor');
    if (!editor) return null;
    const [{ EditorView }, { queryPooledLspHierarchy }] = await Promise.all([import('@codemirror/view'), import('../../../lib/components/cm-ide-lsp-hierarchy')]);
    const view = EditorView.findFromDOM(editor as HTMLElement);
    if (!view) return null;
    const head = view.state.selection.main.head;
    const ln = view.state.doc.lineAt(head);
    return queryPooledLspHierarchy(view, kind, line ?? ln.number, column ?? head - ln.from + 1);
  };
}

const KIND_NAME: Record<HierarchyKind, string> = { call: 'call hierarchy', type: 'type hierarchy' };

export function defaultDirection(kind: HierarchyKind): HierarchyDirection {
  return kind === 'call' ? 'incoming' : 'subtypes';
}

function nodeOf(entry: HierarchyEntry, depth: number, parentKey: string): HierarchyNode {
  return { key: `${parentKey}/${entry.path}:${entry.line}:${entry.column}:${entry.name}`, entry, depth, open: false, loading: false, children: null, error: null };
}

/** The rows a tree draws: every node whose ancestors are all open. */
export function visibleNodes(roots: readonly HierarchyNode[]): HierarchyNode[] {
  const out: HierarchyNode[] = [];
  const walk = (ns: readonly HierarchyNode[]) => {
    for (const n of ns) {
      out.push(n);
      if (n.open && n.children) walk(n.children);
    }
  };
  walk(roots);
  return out;
}

class IdeHierarchyState {
  /** null: the Usages dock lists references, not a hierarchy. */
  kind = $state<HierarchyKind | null>(null);
  direction = $state<HierarchyDirection>('incoming');
  roots = $state<HierarchyNode[]>([]);
  loading = $state(false);
  /** Why there is no tree: no server, no such hierarchy, or nothing at the caret. */
  notice = $state<string | null>(null);
  /** A failed request (inline, with Retry). */
  error = $state<string | null>(null);
  private session: LspHierarchySession | null = null;
  private last: { host: IdeHierarchyHost; kind: HierarchyKind; query: HierarchyQuery } | null = null;
  private readonly gate = latestOnly();

  /** Back to the plain Usages list (Find usages ran). */
  close(): void {
    this.gate.cancel();
    this.kind = null;
    this.session = null;
    this.roots = [];
    this.notice = null;
    this.error = null;
    this.loading = false;
  }

  retry(): void {
    if (this.last) void this.open(this.last.host, this.last.kind, this.last.query);
  }

  async open(host: IdeHierarchyHost, kind: HierarchyKind, query: HierarchyQuery): Promise<void> {
    this.last = { host, kind, query };
    const ticket = this.gate.begin();
    this.kind = kind;
    this.direction = defaultDirection(kind);
    this.roots = [];
    this.notice = null;
    this.error = null;
    this.session = null;
    this.loading = true;
    host.openBottomTab('usages');
    try {
      const res = await query();
      if (!ticket.current) return;
      if (res === null) this.notice = `No language server is running for this file, so there is no ${KIND_NAME[kind]}.`;
      else if (res === 'unsupported') this.notice = `The language server for this file doesn’t offer a ${KIND_NAME[kind]}.`;
      else if (res.roots.length === 0) this.notice = `No symbol at the caret has a ${KIND_NAME[kind]}. Place the caret on a ${kind === 'call' ? 'function or method' : 'class, interface or type'} name.`;
      else {
        this.session = res;
        this.roots = res.roots.map((e) => ({ ...nodeOf(e, 0, ''), open: true }));
        await Promise.all(this.roots.map((n) => this.load(n)));
      }
    } catch (e) {
      if (ticket.current) this.error = loadErrorText(e);
    } finally {
      if (ticket.current) this.loading = false;
    }
  }

  setDirection(direction: HierarchyDirection): void {
    if (direction === this.direction) return;
    this.direction = direction;
    const roots = this.roots.map((n) => ({ ...n, open: true, children: null, error: null }));
    this.roots = roots;
    for (const n of this.roots) void this.load(n);
  }

  toggle(node: HierarchyNode): void {
    node.open = !node.open;
    if (node.open && node.children === null) void this.load(node);
  }

  async load(node: HierarchyNode): Promise<void> {
    const session = this.session;
    if (!session) return;
    const direction = this.direction;
    node.loading = true;
    node.error = null;
    try {
      const entries = await session.expand(node.entry.item, direction);
      if (session !== this.session || direction !== this.direction) return;
      node.children = entries.map((e) => nodeOf(e, node.depth + 1, node.key));
    } catch (e) {
      if (session === this.session) node.error = loadErrorText(e);
    } finally {
      node.loading = false;
    }
  }
}

export const ideHierarchy = new IdeHierarchyState();
