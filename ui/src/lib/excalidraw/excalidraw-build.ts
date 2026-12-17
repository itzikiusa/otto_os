// Build a valid, correctly-positioned Excalidraw scene from the agent's SIMPLIFIED
// element list — WITHOUT @excalidraw/convertToExcalidrawElements, which scatters a
// shape's label into a bound-text element at (0,0). We place every shape, attach its
// label as a CENTERED bound text (Excalidraw re-derives a bound text's position from
// its container, so it can't collapse), route arrows between shape centres with real
// bindings, and keep standalone text. The result is fed through restoreElements to
// fill any remaining internals.
//
// Simplified input (what the agent writes):
//   shape:  {type:'rectangle'|'ellipse'|'diamond', id, x, y, width, height,
//            backgroundColor?, strokeColor?, fillStyle?, roundness?, label?:{text,fontSize?,fontFamily?}}
//   arrow:  {type:'arrow', start:{id}, end:{id}, strokeColor?, label?:{text}}
//   text:   {type:'text', x, y, text, fontSize?}

import { unescapeHtml } from '../html';
import type { BinaryFileData, BinaryFiles } from '@excalidraw/excalidraw/types';

export interface ExcalidrawLabelInput {
  text?: unknown;
  fontFamily?: unknown;
  fontSize?: unknown;
}

export interface ExcalidrawElementLike {
  id?: unknown;
  type?: unknown;
  x?: unknown;
  y?: unknown;
  width?: unknown;
  height?: unknown;
  strokeColor?: unknown;
  backgroundColor?: unknown;
  fillStyle?: unknown;
  fontSize?: unknown;
  fontFamily?: unknown;
  text?: unknown;
  textAlign?: unknown;
  label?: ExcalidrawLabelInput | string | null;
  start?: { id?: string } | null;
  end?: { id?: string } | null;
  startBinding?: { elementId?: string; focus?: number; gap?: number } | null;
  endBinding?: { elementId?: string; focus?: number; gap?: number } | null;
  points?: number[][];
  containerId?: string | null;
  boundElements?: Array<{ type: string; id: string }> | null;
  versionNonce?: unknown;
  seed?: unknown;
  isDeleted?: boolean;
  fileId?: string | null;
  [k: string]: unknown;
}

export interface ExcalidrawAppStateLike {
  viewBackgroundColor?: string;
  gridSize?: number | null;
  gridModeEnabled?: boolean;
  [k: string]: unknown;
}

export interface ExcalidrawSceneRaw {
  elements?: ExcalidrawElementLike[];
  appState?: ExcalidrawAppStateLike;
  files?: Record<string, unknown>;
}

export interface ExcalidrawApi {
  updateScene: (scene: { elements?: ExcalidrawElementLike[]; appState?: Partial<ExcalidrawAppStateLike> }) => void;
  scrollToContent: (
    elements?: readonly ExcalidrawElementLike[],
    opts?: { fitToContent?: boolean; animate?: boolean },
  ) => void;
  getSceneElements: () => readonly ExcalidrawElementLike[];
  getAppState: () => ExcalidrawAppStateLike;
  getFiles?: () => Record<string, unknown>;
  addFiles?: (files: BinaryFileData[] | Array<{ id: string; dataURL: string; [k: string]: unknown }>) => void;
}

export interface ExcalidrawModuleLike {
  restoreElements?: (els: ExcalidrawElementLike[], local: null) => ExcalidrawElementLike[];
  getSceneVersion?: (els: readonly ExcalidrawElementLike[]) => number;
  exportToBlob?: (opts: {
    elements: readonly unknown[];
    appState?: Record<string, unknown>;
    files?: unknown;
    mimeType?: string;
    exportPadding?: number;
  }) => Promise<Blob>;
  exportToSvg?: (opts: {
    elements: readonly unknown[];
    appState?: Record<string, unknown>;
    files?: unknown;
    exportPadding?: number;
  }) => Promise<SVGSVGElement>;
}

export interface ExcalidrawWindow extends Window {
  EXCALIDRAW_ASSET_PATH?: string;
}

export type ExcalidrawFilesArg = BinaryFiles | Record<string, unknown> | undefined;

interface BuiltElement extends ExcalidrawElementLike {
  id: string;
  type: string;
  x: number;
  y: number;
  width: number;
  height: number;
  boundElements: Array<{ type: string; id: string }>;
}

const SHAPE_TYPES = new Set(['rectangle', 'ellipse', 'diamond']);

function rid(p = 'el'): string {
  return p + Math.random().toString(36).slice(2, 10) + Math.random().toString(36).slice(2, 6);
}
function rnd(): number {
  return Math.floor(Math.random() * 2 ** 31);
}
function num(v: unknown, d = 0): number {
  const n = Number(v);
  return Number.isFinite(n) ? n : d;
}
/** Agents sometimes write labels HTML-escaped; decode once (quotes too, so a
 *  label never shows a literal `&quot;`). */
function clean(s: unknown): string {
  return unescapeHtml(String(s ?? ''));
}
function labelObj(s: ExcalidrawElementLike): ExcalidrawLabelInput | null {
  return s.label && typeof s.label === 'object' ? (s.label as ExcalidrawLabelInput) : null;
}
function labelText(s: ExcalidrawElementLike): string {
  return clean(labelObj(s)?.text ?? s.label ?? '');
}

function common(
  extra: Partial<BuiltElement> & { id: string; type: string; x: number; y: number; width: number; height: number },
): BuiltElement {
  return {
    angle: 0,
    strokeWidth: 2,
    strokeStyle: 'solid',
    roughness: 1,
    opacity: 100,
    groupIds: [],
    frameId: null,
    seed: rnd(),
    versionNonce: rnd(),
    version: 1,
    isDeleted: false,
    boundElements: [],
    updated: Date.now(),
    link: null,
    locked: false,
    ...extra,
  };
}

function makeShape(s: ExcalidrawElementLike, textId: string | null): BuiltElement {
  const width = Math.max(20, num(s.width, 160));
  const height = Math.max(20, num(s.height, 60));
  const type = typeof s.type === 'string' ? s.type : 'rectangle';
  return common({
    id: typeof s.id === 'string' ? s.id : rid('n'),
    type,
    x: num(s.x),
    y: num(s.y),
    width,
    height,
    strokeColor: (typeof s.strokeColor === 'string' && s.strokeColor) || '#1e1e1e',
    backgroundColor: (typeof s.backgroundColor === 'string' && s.backgroundColor) || '#ffffff',
    fillStyle: (typeof s.fillStyle === 'string' && s.fillStyle) || 'solid',
    roundness: type === 'rectangle' ? { type: 3 } : null,
    boundElements: textId ? [{ type: 'text', id: textId }] : [],
  });
}

// A bound text centred on its container. We set x/y to the container centre so it's
// correct even before Excalidraw recomputes; textAlign/verticalAlign + containerId
// make the editor keep it centred.
function makeBoundText(text: string, container: BuiltElement, fontFamily: number, fontSize: number): BuiltElement {
  const lines = text.split(/\n/);
  const longest = lines.reduce((m, l) => Math.max(m, l.length), 1);
  const w = Math.min(Math.max(20, container.width - 10), Math.max(20, longest * fontSize * 0.55));
  const h = Math.max(fontSize, lines.length * fontSize * 1.25);
  return common({
    id: rid('t'),
    type: 'text',
    x: container.x + container.width / 2 - w / 2,
    y: container.y + container.height / 2 - h / 2,
    width: w,
    height: h,
    strokeColor: '#1e1e1e',
    backgroundColor: 'transparent',
    fillStyle: 'solid',
    roundness: null,
    fontSize,
    fontFamily: fontFamily || 2,
    text,
    textAlign: 'center',
    verticalAlign: 'middle',
    containerId: container.id,
    originalText: text,
    lineHeight: 1.25,
    autoResize: true,
  });
}

function makeText(t: ExcalidrawElementLike): BuiltElement {
  const text = clean(t.text ?? labelObj(t)?.text ?? '');
  const fontSize = num(t.fontSize, 20);
  const lines = text.split(/<br\s*\/?>|\n/).map(clean);
  const longest = lines.reduce((m, l) => Math.max(m, l.length), 1);
  return common({
    id: typeof t.id === 'string' ? t.id : rid('t'),
    type: 'text',
    x: num(t.x),
    y: num(t.y),
    width: Math.max(20, longest * fontSize * 0.55),
    height: Math.max(fontSize, lines.length * fontSize * 1.25),
    strokeColor: (typeof t.strokeColor === 'string' && t.strokeColor) || '#1e1e1e',
    backgroundColor: 'transparent',
    fillStyle: 'solid',
    roundness: null,
    fontSize,
    fontFamily: num(t.fontFamily, 2),
    text: lines.join('\n'),
    textAlign: (typeof t.textAlign === 'string' && t.textAlign) || 'left',
    verticalAlign: 'top',
    containerId: null,
    originalText: lines.join('\n'),
    lineHeight: 1.25,
    autoResize: true,
  });
}

function center(e: BuiltElement): { x: number; y: number } {
  return { x: e.x + e.width / 2, y: e.y + e.height / 2 };
}

/** Build the full Excalidraw element list (pre-restore) from a simplified scene. */
export function buildExcalidrawElements(raw: ExcalidrawElementLike[]): ExcalidrawElementLike[] {
  const out: BuiltElement[] = [];
  const byId = new Map<string, BuiltElement>();

  // 1. Shapes (+ centred bound-text labels).
  for (const s of raw) {
    if (!s || typeof s.type !== 'string' || !SHAPE_TYPES.has(s.type)) continue;
    const text = labelText(s);
    const textId = text ? rid('t') : null;
    const shape = makeShape(s, textId);
    out.push(shape);
    byId.set(shape.id, shape);
    if (textId && text) {
      const lbl = labelObj(s);
      const bt = makeBoundText(
        text.replace(/<br\s*\/?>/g, '\n'),
        shape,
        num(lbl?.fontFamily, 2),
        num(lbl?.fontSize, 16),
      );
      bt.id = textId;
      out.push(bt);
    }
  }

  // 2. Standalone text (lane labels, captions) — keep its own position.
  for (const t of raw) {
    if (!t || t.type !== 'text') continue;
    const el = makeText(t);
    out.push(el);
    byId.set(el.id, el);
  }

  // 3. Arrows routed between shape centres, with bindings + (optional) a label.
  for (const a of raw) {
    if (!a || a.type !== 'arrow') continue;
    const sid = a.start?.id ?? a.startBinding?.elementId;
    const eid = a.end?.id ?? a.endBinding?.elementId;
    const s = sid ? byId.get(sid) : null;
    const t = eid ? byId.get(eid) : null;
    if (!s && !t) continue; // nothing to route between
    const sc = s ? center(s) : { x: num(a.x), y: num(a.y) };
    const tc = t ? center(t) : { x: sc.x + 140, y: sc.y };
    const dx = Math.round(tc.x - sc.x);
    const dy = Math.round(tc.y - sc.y);
    const text = labelText(a);
    const arrowId = typeof a.id === 'string' ? a.id : rid('a');
    const textId = text ? rid('t') : null;
    const arrow = common({
      id: arrowId,
      type: 'arrow',
      x: Math.round(sc.x),
      y: Math.round(sc.y),
      width: Math.abs(dx),
      height: Math.abs(dy),
      strokeColor: (typeof a.strokeColor === 'string' && a.strokeColor) || '#6b7280',
      backgroundColor: 'transparent',
      fillStyle: 'solid',
      roundness: { type: 2 },
      points: [
        [0, 0],
        [dx, dy],
      ],
      startBinding: s ? { elementId: s.id, focus: 0, gap: 4 } : null,
      endBinding: t ? { elementId: t.id, focus: 0, gap: 4 } : null,
      startArrowhead: null,
      endArrowhead: 'arrow',
      elbowed: false,
      boundElements: textId ? [{ type: 'text', id: textId }] : [],
    });
    // bind arrow endpoints back on the shapes
    if (s) s.boundElements = [...(s.boundElements ?? []), { type: 'arrow', id: arrowId }];
    if (t) t.boundElements = [...(t.boundElements ?? []), { type: 'arrow', id: arrowId }];
    out.push(arrow);
    if (textId && text) {
      const bt = makeBoundText(text, { ...arrow, width: Math.abs(dx) || 80, height: Math.abs(dy) || 24 }, 2, 14);
      bt.id = textId;
      bt.x = Math.round(sc.x + dx / 2 - bt.width / 2);
      bt.y = Math.round(sc.y + dy / 2 - bt.height / 2);
      out.push(bt);
    }
  }

  return out;
}

/** True when the scene is the agent's simplified form (no Excalidraw internals). */
export function isSimplified(els: ExcalidrawElementLike[]): boolean {
  if (!els.length) return false;
  return !els.some((e) => e && (e.versionNonce != null || e.seed != null));
}
