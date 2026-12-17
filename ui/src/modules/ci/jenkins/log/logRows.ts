// The structured log as rows (design §4.1, §4.2): the outline's stages, a
// stage's blocks and an open block's body flattened into one list for the
// virtual list, honouring what is open. Pure; the view model feeds it what is
// loaded so far and the kept fold state, and renders whatever comes back —
// an unloaded page of blocks or an unloaded body is one row that asks for it
// when it scrolls into view.
import type { JenkinsLogBlock, JenkinsLogOutline, JenkinsLogStage } from '../../../../lib/api/types';

export type Tone = 'danger' | 'warning' | 'success' | 'info' | 'dim';

export interface Cell {
  text: string;
  tone?: Tone;
  href?: string;
  /** 0..1: a time bar in the cell. */
  bar?: number;
  mono?: boolean;
}

/** One row of a block's formatted body (the renderers' output). Every row
 *  carries a log line index (for anchors and hits); rows a renderer reorders
 *  carry their part's first line so the list stays in line order. */
export type BodyRow =
  /** A log line as it is (ANSI, links); `lang` highlights it as code, `n` is a gutter number. */
  | { r: 'line'; line: number; lang?: string; n?: number }
  /** Text the renderer made (pretty JSON); `html` when highlighted. */
  | { r: 'text'; line: number; text: string; html?: string; n?: number; tone?: Tone; indent?: number }
  /** A sub-header: `+ cmd`, an HTTP call, a test suite. */
  | { r: 'title'; line: number; tag?: string; text: string; right?: string; tone?: Tone; href?: string }
  | { r: 'cells'; line: number; cells: Cell[]; cols: string; head?: boolean; tone?: Tone }
  | { r: 'chips'; line: number; chips: { k: string; v: string; changed?: boolean }[] }
  | { r: 'kv'; line: number; k: string; v: string }
  /** A placeholder another builder fills (the input step's approval card). */
  | { r: 'slot'; line: number; slot: 'input'; data: Record<string, unknown> }
  /** A sub-fold ("38 framework frames"): its rows show when open. */
  | {
      r: 'fold';
      line: number;
      id: string;
      label: string;
      open?: boolean;
      rows: BodyRow[];
      /** Shown after the label while closed (`… 3 keys }`). */
      summary?: string;
      tone?: Tone;
      /** The label is highlighted HTML (escaped by its renderer), with a gutter number and indent (JSON nodes). */
      html?: boolean;
      n?: number;
      indent?: number;
    };

export type Row =
  | { t: 'stage'; key: string; depth: number; line: number; stage: JenkinsLogStage; open: boolean }
  | { t: 'block'; key: string; depth: number; line: number; block: JenkinsLogBlock; open: boolean }
  /** The next page of a stage's blocks. */
  | { t: 'more'; key: string; depth: number; line: number; stage: number; offset: number }
  /** A block whose body is loading. */
  | { t: 'wait'; key: string; depth: number; line: number; block: number }
  | { t: 'body'; key: string; depth: number; line: number; block: number; body: BodyRow; fold?: { id: string; open: boolean } }
  /** Filter results: a hit's stage and block, kept for context… */
  | { t: 'ctx'; key: string; depth: number; line: number; path: string; block?: JenkinsLogBlock }
  /** …and the hit itself. */
  | { t: 'hit'; key: string; depth: number; line: number; text: string; ts?: number };

export interface FoldState {
  all: 'default' | 'open' | 'closed';
  folds: Record<string, boolean>;
}

export interface StagePage {
  list: JenkinsLogBlock[];
  total: number;
  next?: number;
}

export interface LogData {
  outline: JenkinsLogOutline;
  /** A stage's loaded blocks, contiguous from the first. */
  pages: ReadonlyMap<number, StagePage>;
  /** A block's formatted body (blocks that need no formatting are not here). */
  bodies: ReadonlyMap<number, BodyRow[]>;
  /** Oversized blocks formatted anyway. */
  forced?: ReadonlySet<number>;
}

export interface RowOptions {
  /** Show `[Pipeline] …` marker blocks. */
  steps: boolean;
}

export const stageId = (id: number) => `s${id}`;
export const blockId = (id: number) => `b${id}`;

/** Kinds whose body is just their lines: no `…/log/block` call. */
const PLAIN = new Set(['plain', 'echo', 'step', 'marker', 'setup', 'sleep']);
export function needsBody(b: JenkinsLogBlock, forced?: ReadonlySet<number>): boolean {
  return !PLAIN.has(b.kind) && (!b.oversize || !!forced?.has(b.id));
}

/** §4.2: a finished, successful stage is closed; one that failed, runs or waits is open. */
export function stageOpenByDefault(s: JenkinsLogStage): boolean {
  return s.status === 'failed' || s.status === 'running' || s.status === 'waiting';
}

/** §4.2: blocks that failed are open (and a running or waiting one, and an input step). */
export function blockOpenByDefault(b: JenkinsLogBlock): boolean {
  return b.status === 'failed' || b.status === 'running' || b.status === 'waiting' || b.kind === 'input';
}

/** A stage or block row: the person's choice, else Expand / Collapse all, else the default. */
export function isOpen(f: FoldState, id: string, dflt: boolean): boolean {
  return f.folds[id] ?? (f.all === 'open' ? true : f.all === 'closed' ? false : dflt);
}

/** A sub-fold inside a body: the person's choice, else its renderer's default. */
export function isSubOpen(f: FoldState, id: string, dflt: boolean): boolean {
  return f.folds[id] ?? dflt;
}

/** ⌥-click: open `id` and close each of its siblings (the folds patch). */
export function focusFold(f: FoldState, id: string, siblings: string[]): Record<string, boolean> {
  const folds = { ...f.folds };
  for (const s of siblings) folds[s] = s === id;
  folds[id] = true;
  return folds;
}

/** Expand all / Collapse all: forget the single choices. */
export function foldAll(open: boolean): FoldState {
  return { all: open ? 'open' : 'closed', folds: {} };
}

/** The stage and its ancestors (open them all to reveal a line inside). */
export function stageChain(outline: JenkinsLogOutline, id: number, byId?: ReadonlyMap<number, JenkinsLogStage>): number[] {
  const map = byId ?? new Map(outline.stages.map((s) => [s.id, s]));
  const out: number[] = [];
  for (let s = map.get(id); s && s.kind !== 'root'; s = s.parent === undefined ? undefined : map.get(s.parent)) out.push(s.id);
  out.reverse();
  return out;
}

/** Folds that open everything on the way to a line (a search hit, the first error). */
export function revealFolds(outline: JenkinsLogOutline, stage: number, block: number): Record<string, boolean> {
  const folds: Record<string, boolean> = {};
  for (const s of stageChain(outline, stage)) folds[stageId(s)] = true;
  if (block >= 0) folds[blockId(block)] = true;
  return folds;
}

function pushBody(out: Row[], f: FoldState, blk: number, rows: BodyRow[], depth: number, prefix: string): void {
  rows.forEach((b, k) => {
    if (b.r === 'fold') {
      const id = `${blockId(blk)}/${b.id}`;
      const open = isSubOpen(f, id, b.open ?? false);
      out.push({ t: 'body', key: `${id}+`, depth, line: b.line, block: blk, body: b, fold: { id, open } });
      if (open) pushBody(out, f, blk, b.rows, depth + 1, `${id}.`);
    } else {
      out.push({ t: 'body', key: `${prefix}${k}`, depth, line: b.line, block: blk, body: b });
    }
  });
}

function pushBlock(out: Row[], d: LogData, f: FoldState, b: JenkinsLogBlock, depth: number): void {
  const key = blockId(b.id);
  const open = isOpen(f, key, blockOpenByDefault(b));
  out.push({ t: 'block', key, depth, line: b.lines[0], block: b, open });
  if (!open) return;
  if (!needsBody(b, d.forced)) {
    for (let i = b.lines[0]; i < b.lines[1]; i++) out.push({ t: 'body', key: `l${i}`, depth: depth + 1, line: i, block: b.id, body: { r: 'line', line: i } });
    return;
  }
  const body = d.bodies.get(b.id);
  if (body) pushBody(out, f, b.id, body, depth + 1, `${key}.`);
  else out.push({ t: 'wait', key: `${key}~`, depth: depth + 1, line: b.lines[0], block: b.id });
}

function pushStageItems(out: Row[], d: LogData, f: FoldState, o: RowOptions, stage: JenkinsLogStage, children: Map<number, JenkinsLogStage[]>, depth: number): void {
  const page = d.pages.get(stage.id);
  const blocks = (page?.list ?? []).filter((b) => o.steps || b.kind !== 'marker');
  const subs = children.get(stage.id) ?? [];
  const loadedEnd = page ? (page.next === undefined ? Infinity : (page.list.at(-1)?.lines[1] ?? stage.lines[0])) : stage.lines[0];
  let bi = 0;
  let si = 0;
  // Blocks and child stages in line order, up to what is loaded.
  while (bi < blocks.length || (si < subs.length && subs[si].lines[0] < loadedEnd)) {
    const nb = blocks[bi];
    const ns = si < subs.length && subs[si].lines[0] < loadedEnd ? subs[si] : undefined;
    if (nb && (!ns || nb.lines[0] <= ns.lines[0])) {
      pushBlock(out, d, f, nb, depth);
      bi++;
    } else if (ns) {
      pushStage(out, d, f, o, ns, children, depth);
      si++;
    }
  }
  if (!page || page.next !== undefined) {
    out.push({ t: 'more', key: `${stageId(stage.id)}>${page?.next ?? 0}`, depth, line: Number.isFinite(loadedEnd) ? loadedEnd : stage.lines[0], stage: stage.id, offset: page?.next ?? 0 });
  }
  for (; si < subs.length; si++) pushStage(out, d, f, o, subs[si], children, depth);
}

function pushStage(out: Row[], d: LogData, f: FoldState, o: RowOptions, s: JenkinsLogStage, children: Map<number, JenkinsLogStage[]>, depth: number): void {
  const key = stageId(s.id);
  const open = isOpen(f, key, stageOpenByDefault(s));
  out.push({ t: 'stage', key, depth, line: s.lines[0], stage: s, open });
  if (open) pushStageItems(out, d, f, o, s, children, depth + 1);
}

/** The structured view's rows. */
export function buildRows(d: LogData, f: FoldState, o: RowOptions): Row[] {
  const children = new Map<number, JenkinsLogStage[]>();
  let root: JenkinsLogStage | undefined;
  for (const s of d.outline.stages) {
    if (s.kind === 'root') root = s;
    else {
      const p = s.parent ?? 0;
      const list = children.get(p);
      if (list) list.push(s);
      else children.set(p, [s]);
    }
  }
  const out: Row[] = [];
  if (root) pushStageItems(out, d, f, o, root, children, 0);
  return out;
}

/** "Build › Unit": a stage's path (the root has none). */
export function stagePath(outline: JenkinsLogOutline, id: number, byId?: ReadonlyMap<number, JenkinsLogStage>): string {
  const map = byId ?? new Map(outline.stages.map((s) => [s.id, s]));
  return stageChain(outline, id, map)
    .map((s) => map.get(s)?.name ?? '')
    .join(' › ');
}

/** The filter's rows: each hit under its stage and block header (once per run of hits). */
export function buildFilterRows(
  outline: JenkinsLogOutline,
  f: { hits: { line: number; stage: number; block: number; text: string; ts?: number }[]; blocks: ReadonlyMap<number, JenkinsLogBlock>; next?: number },
): Row[] {
  const out: Row[] = [];
  const byId = new Map<number, JenkinsLogStage>();
  for (let i = 0; i < outline.stages.length; i++) {
    const s = outline.stages[i];
    byId.set(s.id, s);
  }
  const pathCache = new Map<number, string>();
  let at = '';
  for (const h of f.hits) {
    const here = `${h.stage}/${h.block}`;
    if (here !== at) {
      at = here;
      let path = pathCache.get(h.stage);
      if (path === undefined) {
        path = stagePath(outline, h.stage, byId);
        pathCache.set(h.stage, path);
      }
      out.push({ t: 'ctx', key: `c${h.line}`, depth: 0, line: h.line, path, block: f.blocks.get(h.block) });
    }
    out.push({ t: 'hit', key: `h${h.line}`, depth: 1, line: h.line, text: h.text, ts: h.ts });
  }
  if (f.next !== undefined) out.push({ t: 'more', key: `f>${f.next}`, depth: 0, line: f.hits.at(-1)?.line ?? 0, stage: -1, offset: f.next });
  return out;
}

/** The first row that shows `line`, else the closest row before it. A linear
 *  scan: renderers may reorder a body (failures first), so rows are only
 *  roughly in line order; 100k rows scan well under a millisecond. */
export function rowForLine(rows: readonly { line: number }[], line: number): number {
  let best = -1;
  for (let i = 0; i < rows.length; i++) {
    const l = rows[i].line;
    if (l === line) return i;
    if (l < line && (best < 0 || l >= rows[best].line)) best = i;
  }
  return best;
}

/** Ids of the rows at the same level as row `i` inside the same parent (for ⌥-click). */
export function siblingIds(rows: readonly Row[], i: number): string[] {
  const depth = rows[i].depth;
  let a = i;
  while (a > 0 && rows[a - 1].depth >= depth) a--;
  let b = i;
  while (b < rows.length - 1 && rows[b + 1].depth >= depth) b++;
  const out: string[] = [];
  for (let k = a; k <= b; k++) {
    const r = rows[k];
    if (r.depth !== depth) continue;
    if (r.t === 'stage' || r.t === 'block') out.push(r.key);
    else if (r.t === 'body' && r.fold) out.push(r.fold.id);
  }
  return out;
}

/** Scroll toward a line: the row to show, and whether it is the line's own
 *  row (or the closest one, with nothing left to load on the way). */
export function seekRow(rows: readonly Row[], line: number): { index: number; there: boolean } {
  const i = rowForLine(rows, line);
  if (i < 0) return { index: -1, there: false };
  const r = rows[i];
  const there = (r.line === line || (rows[i + 1]?.line ?? Infinity) > line) && r.t !== 'more' && r.t !== 'wait';
  return { index: i, there };
}

/** The kept anchor for the first visible row `top` scrolled `offset` px:
 *  measured from the first row on the same line (where a restore lands),
 *  with `height(i)` for the rows in between. */
export function anchorFor(rows: readonly { line: number }[], top: number, offset: number, height: (i: number) => number): { line: number; offset: number } {
  const line = rows[top]?.line ?? 0;
  let first = top;
  let delta = offset;
  while (first > 0 && rows[first - 1].line === line) delta += height(--first);
  return { line, offset: Math.round(delta) };
}

/** The hit after `k` by `step` (±1), wrapping around. */
export function stepHit(k: number, step: number, count: number): number {
  return count > 0 ? (((k + step) % count) + count) % count : 0;
}

/** A running build's outline grew: the stages whose loaded block list must be
 *  read again from its last block (the open tail), and whether cut-short line
 *  windows must be dropped. Stages not loaded, or not loaded to their end,
 *  cost nothing. */
export function tailPatches(prev: JenkinsLogOutline, next: JenkinsLogOutline, pages: ReadonlyMap<number, StagePage>): { stages: number[]; lines: boolean } {
  const before = new Map<number, JenkinsLogStage>();
  for (let i = 0; i < prev.stages.length; i++) before.set(prev.stages[i].id, prev.stages[i]);
  // Index child end lines by parent once so the check below stays O(S) instead of O(S²).
  const childEnds = new Map<number, Set<number>>();
  for (let i = 0; i < next.stages.length; i++) {
    const c = next.stages[i];
    if (c.parent === undefined) continue;
    let ends = childEnds.get(c.parent);
    if (!ends) {
      ends = new Set();
      childEnds.set(c.parent, ends);
    }
    ends.add(c.lines[1]);
  }
  const stages: number[] = [];
  for (let i = 0; i < next.stages.length; i++) {
    const s = next.stages[i];
    const page = pages.get(s.id);
    if (!page || page.next !== undefined) continue;
    const p = before.get(s.id);
    if (p && p.blocks === s.blocks && p.status === s.status) {
      // Grown only through a child stage at its end (a running branch): its own blocks did not change.
      if (p.lines[1] === s.lines[1] || childEnds.get(s.id)?.has(s.lines[1])) continue;
    }
    stages.push(s.id);
  }
  return { stages, lines: next.lines !== prev.lines };
}
