import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import { getNumberFormat } from '../../../lib/intlCache.ts';
// Go Optimization tool window (IdeGoOptPanel): the kept view state per project and the
// pure helpers the panel draws from. The state survives leaving the IDE, switching
// projects, a reload and a restart (localStorage, one entry per project root).
import type {
  GoEscapeItem, GoEscapeKind, GoEscapeResp, GoFlameNode, GoProfileKind, GoStructItem, GoStructsResp,
} from '../../../lib/api/types';

export type GoOptTool = 'escape' | 'structs' | 'profile';
export type GoOptScope = 'project' | 'changes' | 'file' | 'custom';

export interface GoProfileForm {
  kind: GoProfileKind;
  source: 'test' | 'url';
  package: string;
  run: string;
  bench: string;
  benchtime: string;
  url: string;
  seconds: number;
}

export interface GoOptView {
  tool: GoOptTool;
  scope: GoOptScope;
  customPath: string;
  /** Escape-analysis kinds the list shows. */
  kinds: GoEscapeKind[];
  /** Mark heap escapes in the editor gutter. */
  annotate: boolean;
  escape: GoEscapeResp | null;
  structs: GoStructsResp | null;
  /** Folded file groups (escape list). */
  folded: string[];
  escapeSel: string | null;
  structSel: string | null;
  escapeScroll: number;
  structScroll: number;
  profileScroll: number;
  profileId: string | null;
  sampleIndex: string | null;
  profileMode: 'top' | 'flame';
  /** Flame graph zoom: the names from the root to the focused node. */
  flameZoom: string[];
  form: GoProfileForm;
}

export const HEAP_KINDS: readonly GoEscapeKind[] = ['escape', 'moved', 'leak'];

export function defaultView(): GoOptView {
  return {
    tool: 'escape', scope: 'project', customPath: '', kinds: [...HEAP_KINDS], annotate: false,
    escape: null, structs: null, folded: [], escapeSel: null, structSel: null,
    escapeScroll: 0, structScroll: 0, profileScroll: 0,
    profileId: null, sampleIndex: null, profileMode: 'top', flameZoom: [],
    form: { kind: 'cpu', source: 'test', package: '.', run: '', bench: '.', benchtime: '', url: 'http://localhost:6060', seconds: 30 },
  };
}

/** Escape items kept in storage; a larger result keeps its head and says so. */
export const STORED_ESCAPE_ITEMS = 3000;
const KEY = 'otto_ide_goopt:';

type StorageLike = Pick<Storage, 'getItem' | 'setItem'>;

export function loadView(storage: StorageLike | null, root: string): GoOptView {
  const base = defaultView();
  try {
    const raw = storage?.getItem(KEY + root);
    if (!raw) return base;
    const saved = safeJsonParseObject<Partial<GoOptView>>(raw, {});
    return { ...base, ...saved, form: { ...base.form, ...(saved.form ?? {}) } };
  } catch {
    return base;
  }
}

export function saveView(storage: StorageLike | null, root: string, view: GoOptView): void {
  if (!root) return;
  const escape = view.escape && view.escape.items.length > STORED_ESCAPE_ITEMS
    ? { ...view.escape, items: view.escape.items.slice(0, STORED_ESCAPE_ITEMS), truncated: true }
    : view.escape;
  try {
    storage?.setItem(KEY + root, JSON.stringify({ ...view, escape }));
  } catch {
    /* quota or private window: the view lasts this session */
  }
}

export const escapeKey = (i: GoEscapeItem): string => `${i.path}:${i.line}:${i.col}:${i.message}`;
export const structKey = (s: GoStructItem): string => `${s.path}:${s.name}`;

/** One row of the escape list: a file header or a diagnostic under it. */
export type EscapeRow =
  | { kind: 'file'; path: string; count: number; folded: boolean }
  | { kind: 'item'; item: GoEscapeItem };

/** The escape list grouped by file (paths sorted), filtered to `kinds`, folded groups collapsed. */
export function escapeRows(items: readonly GoEscapeItem[], kinds: readonly GoEscapeKind[], folded: readonly string[]): EscapeRow[] {
  const kindSet = new Set(kinds);
  const foldedSet = new Set(folded);
  const byFile = new Map<string, GoEscapeItem[]>();
  for (const it of items) {
    if (!kindSet.has(it.kind)) continue;
    const list = byFile.get(it.path);
    if (list) list.push(it);
    else byFile.set(it.path, [it]);
  }
  const rows: EscapeRow[] = [];
  for (const path of [...byFile.keys()].sort()) {
    const list = byFile.get(path)!;
    const isFolded = foldedSet.has(path);
    rows.push({ kind: 'file', path, count: list.length, folded: isFolded });
    if (!isFolded) for (const item of list) rows.push({ kind: 'item', item });
  }
  return rows;
}

const HEAP_KIND_SET: ReadonlySet<GoEscapeKind> = new Set(HEAP_KINDS);

/** Editor gutter notes for the heap kinds, when the person switched them on. */
export function escapeAnnotations(view: GoOptView): { path: string; line: number; message: string; severity: 'info' }[] {
  if (!view.annotate || !view.escape) return [];
  const out: { path: string; line: number; message: string; severity: 'info' }[] = [];
  for (const i of view.escape.items) {
    if (HEAP_KIND_SET.has(i.kind)) {
      out.push({ path: i.path, line: i.line, message: `Escape analysis: ${i.message}`, severity: 'info' });
    }
  }
  return out;
}

/** The node the flame graph is zoomed to (the deepest name of `zoom` that still exists). */
export function flameFocus(root: GoFlameNode, zoom: readonly string[]): { node: GoFlameNode; path: string[] } {
  let node = root;
  const path: string[] = [];
  for (const name of zoom) {
    const next = node.children?.find((c) => c.name === name);
    if (!next) break;
    node = next;
    path.push(name);
  }
  return { node, path };
}

export interface FlameRect { node: GoFlameNode; depth: number; x: number; w: number; path: string[] }

const US_NUM_FMT = getNumberFormat('en-US');

/** Icicle layout of `root`'s subtree: x and w are shares (0..1) of `root.value`; rects
 *  narrower than `minW` are dropped (with their children). */
export function flameRects(root: GoFlameNode, base: readonly string[] = [], minW = 0.002): FlameRect[] {
  const out: FlameRect[] = [];
  const total = root.value || 1;
  const walk = (n: GoFlameNode, depth: number, x: number, w: number, path: string[]): void => {
    out.push({ node: n, depth, x, w, path });
    let cx = x;
    for (const c of n.children ?? []) {
      const cw = c.value / total;
      if (cw >= minW) walk(c, depth + 1, cx, cw, [...path, c.name]);
      cx += cw;
    }
  };
  const rootW = root.value / total;
  if (rootW >= minW) walk(root, 0, 0, rootW, [...base]);
  return out;
}

/** A sample value in its unit: 1.2 s, 3.4 MB, 12 345. */
export function formatValue(v: number, unit: string): string {
  const abs = Math.abs(v);
  if (unit === 'nanoseconds') {
    if (abs >= 1e9) return `${(v / 1e9).toFixed(2)} s`;
    if (abs >= 1e6) return `${(v / 1e6).toFixed(1)} ms`;
    if (abs >= 1e3) return `${(v / 1e3).toFixed(1)} µs`;
    return `${v} ns`;
  }
  if (unit === 'bytes') {
    if (abs >= 1024 ** 3) return `${(v / 1024 ** 3).toFixed(2)} GB`;
    if (abs >= 1024 ** 2) return `${(v / 1024 ** 2).toFixed(1)} MB`;
    if (abs >= 1024) return `${(v / 1024).toFixed(1)} kB`;
    return `${v} B`;
  }
  return US_NUM_FMT.format(v);
}

/** Uncommitted Go files (absolute) from the IDE's git status: every repo's changes but deletions. */
export function uncommittedGoFiles(repos: readonly { id: string; path: string }[], statusById: Record<string, { changes: { path: string; kind: string }[] } | null | undefined>): string[] {
  const out: string[] = [];
  for (const r of repos) {
    for (const c of statusById[r.id]?.changes ?? []) {
      if (c.kind !== 'deleted' && c.path.endsWith('.go')) out.push(`${r.path.replace(/\/+$/, '')}/${c.path}`);
    }
  }
  return [...new Set(out)];
}

/** The paths a scope sends (`[]` = whole project); null when the scope has nothing to analyze. */
export function scopePaths(scope: GoOptScope, ctx: { activePath: string | null; customPath: string; changed: readonly string[] }): string[] | null {
  if (scope === 'project') return [];
  if (scope === 'file') return ctx.activePath?.endsWith('.go') ? [ctx.activePath] : null;
  if (scope === 'custom') return ctx.customPath.trim() ? [ctx.customPath.trim()] : null;
  return ctx.changed.length ? [...ctx.changed] : null;
}

/** A Go project: a root `go.mod` / `go.work`, or a Go file open. */
export function isGoProject(rootNames: readonly string[], activePath: string | null): boolean {
  return rootNames.some((n) => n === 'go.mod' || n === 'go.work') || Boolean(activePath?.endsWith('.go'));
}

/** A run id without `crypto.randomUUID` (the phone UI can be plain http). */
export function newRunId(): string {
  return `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
}
