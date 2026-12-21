// Home desktop state: up to MAX_VIEWS views — shown to the user as spaces
// 01–04 — each holding up to MAX_BOXES widgets on a 12-column grid, with an
// optional 30-second auto-rotation between spaces. Persisted per device in
// localStorage (same idiom as the sidebar personalization in ui.svelte.ts) —
// the layout is a personal preference, not workspace data, so it never goes
// through the daemon. WHICH space is active lives in the shared spaces store
// (lib/stores/spaces.svelte.ts) so the floating bar's 01–04 and Home agree.

import { safeJsonParseArray } from '../../lib/safeJson';
import { HOME_KINDS, isHomeKind, kindDef, type HomeBoxKind } from '../../lib/home/kinds';
import type { Feature } from '../../lib/api/types';
import { spaces } from '../../lib/stores/spaces.svelte';
import { registerHomePort } from '../../lib/uiCommands/homePort';
import { ws } from '../../lib/stores/workspace.svelte';
import { probeSeedData, seedBoxes, type SeedBox } from './seed';

export const MAX_VIEWS = 4;
export const MAX_BOXES = 8;
export const COLS = 12;
/** Smallest footprint a box can be resized to (columns × rows). */
export const MIN_W = 3;
export const MIN_H = 2;
export const MAX_H = 12;
/** Grid row unit + gap, in px — HomePage's grid uses the same numbers. */
export const ROW_PX = 72;
export const GAP_PX = 12;
/** Auto-rotation period. */
export const ROTATE_MS = 30_000;

export interface HomeBox {
  id: string;
  kind: HomeBoxKind;
  /** Column span (MIN_W..COLS). */
  w: number;
  /** Row span (MIN_H..MAX_H). */
  h: number;
  /** Kind-specific settings (dashboard id, window, days…). */
  config: Record<string, unknown>;
}

export interface HomeView {
  id: string;
  name: string;
  boxes: HomeBox[];
}

const LS = {
  views: 'otto_home_views',
  rotate: 'otto_home_rotate',
};

function lsGet(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function lsSet(key: string, val: string): void {
  try {
    localStorage.setItem(key, val);
  } catch {
    /* private mode */
  }
}

function toBox({ kind, config }: SeedBox): HomeBox {
  const { w, h } = kindDef(kind);
  return { id: uid(), kind, w, h, config };
}

function uid(): string {
  return Math.random().toString(36).slice(2, 10) + Date.now().toString(36).slice(-4);
}

function clamp(n: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, n));
}

/** Parse + sanitize a persisted layout; anything malformed is dropped rather
 *  than crashing the page (a stale kind from an older build, hand-edited JSON…). */
function loadViews(raw = lsGet(LS.views)): HomeView[] {
  if (!raw) return [];
  try {
    const parsed = safeJsonParseArray<unknown>(raw, []);
    if (parsed.length === 0) return [];
    const views: HomeView[] = [];
    // Keyed lists and agent lookups require unique ids across the layout.
    const seen = new Set<string>();
    function recoverId(id: unknown): string {
      const key = typeof id === 'string' && id && !seen.has(id) ? id : uid();
      seen.add(key);
      return key;
    }
    for (const v of parsed.slice(0, MAX_VIEWS)) {
      if (!v || typeof v !== 'object') continue;
      const o = v as Partial<HomeView>;
      const boxes: HomeBox[] = [];
      for (const b of Array.isArray(o.boxes) ? o.boxes.slice(0, MAX_BOXES) : []) {
        if (!b || typeof b !== 'object') continue;
        const bo = b as Partial<HomeBox>;
        if (!isHomeKind(bo.kind)) continue;
        const def = kindDef(bo.kind);
        boxes.push({
          id: recoverId(bo.id),
          kind: bo.kind,
          w: clamp(Math.round(Number(bo.w) || def.w), MIN_W, COLS),
          h: clamp(Math.round(Number(bo.h) || def.h), MIN_H, MAX_H),
          config: bo.config && typeof bo.config === 'object' ? { ...bo.config } : {},
        });
      }
      views.push({
        id: recoverId(o.id),
        name: typeof o.name === 'string' && o.name.trim() ? o.name : `View ${views.length + 1}`,
        boxes,
      });
    }
    return views;
  } catch {
    return [];
  }
}

class HomeStore {
  /** Boxes one view can hold (the agent handlers read it via the port). */
  readonly maxBoxes = MAX_BOXES;
  views: HomeView[] = $state(loadViews());
  /** The active view = the active space (shared with the floating bar),
   *  clamped to the views that exist. Writes go through the spaces store. */
  get activeIndex(): number {
    return clamp(spaces.active, 0, Math.max(0, this.views.length - 1));
  }
  set activeIndex(n: number) {
    spaces.select(n);
  }
  /** Auto-slide between views every ROTATE_MS. Default OFF: moving content
   *  must be opt-in (WCAG 2.2.2), and every slide used to re-fetch every box. */
  autoRotate = $state(lsGet(LS.rotate) === '1');
  /** Box currently zoomed to fill the page (null = normal grid). */
  zoomedId: string | null = $state(null);
  /** Rotation is suspended while the user is mid-gesture (resize/drag) or a
   *  sheet is open — bumping a view out from under a drag would be hostile. */
  interacting = $state(false);
  /** Direction of the last view change, for the slide transition. */
  slideDir: 1 | -1 = $state(1);
  /** Bumped on every rotation-timer reset so the progress bar can restart. */
  rotationEpoch = $state(0);

  active: HomeView | null = $derived(this.views[this.activeIndex] ?? this.views[0] ?? null);

  zoomed: HomeBox | null = $derived.by(() => {
    const id = this.zoomedId;
    if (!id) return null;
    for (const v of this.views) {
      const b = v.boxes.find((x) => x.id === id);
      if (b) return b;
    }
    return null;
  });

  constructor() {
    spaces.setNames(this.views.map((v) => v.name));
  }

  retrySeed = $state<(() => void) | null>(null);

  private removed = $state.raw<{ view: string; box: HomeBox; index: number } | null>(null);

  get restorable() {
    const removed = this.removed;
    return removed && this.views.some(v => v.id === removed.view && v.boxes.length < MAX_BOXES) ? removed : null;
  }

  restoreWidget() {
    const old = this.restorable;
    if (!old || this.views.some(v => v.boxes.some(b => b.id === old.box.id))) return;
    this.patchView(old.view, view => {
      const boxes = [...view.boxes];
      boxes.splice(old.index, 0, old.box);
      return { ...view, boxes };
    });
    this.removed = null;
    this.goTo(this.views.findIndex(v => v.id === old.view));
  }

  bookmark(size: string) {
    const key = 'otto.home.layout.' + size;
    const raw = JSON.stringify(this.views);
    lsSet(key, raw);
    return lsGet(key) === raw;
  }

  hasBookmark(size: string) { return !!lsGet('otto.home.layout.' + size); }

  restoreBookmark(size: string) {
    const restored = loadViews(lsGet('otto.home.layout.' + size));
    if (!restored.length) return false;
    this.removed = null;
    this.zoomedId = null;
    this.views = restored;
    this.activeIndex = 0;
    this.persist();
    return true;
  }

  compare(viewId: string, days: 1 | 7) {
    this.patchView(viewId, view => ({ ...view, boxes: view.boxes.map(box => {
      if (box.kind === 'usage') return { ...box, config: { ...box.config, days } };
      if (box.kind === 'k8s') return { ...box, config: { ...box.config, window: days === 1 ? '24h' : '7d' } };
      return box;
    }) }));
  }

  private persist(): void {
    this.retrySeed = null;
    lsSet(LS.views, JSON.stringify(this.views));
    spaces.setNames(this.views.map((v) => v.name));
  }

  /** Only seed widgets for existing clusters and dashboards on first visit.
   *  Persist manual edits immediately. An interrupted read on a first-visit
   *  reload must leave the untouched default eligible for the next visit. */
  ensureDefault(can: (f: Feature) => boolean): void {
    if (this.views.length > 0) return;
    const view: HomeView = { id: uid(), name: 'Overview', boxes: [] };
    this.views = [view];
    this.activeIndex = 0;
    if (!can('kubernetes') && !can('database')) return this.persist();
    const initial = this.views;
    const seeded = JSON.stringify(view.boxes);
    const load = async () => {
      this.retrySeed = null;
      for (;;) {
        const target = ws.currentId;
        const data = await probeSeedData(target, can);
        const cur = this.views;
        if (cur !== initial || JSON.stringify(cur[0].boxes) !== seeded) return;
        if (ws.currentId !== target) continue;
        if (!data) {
          this.retrySeed = load;
          return;
        }
        const boxes = seedBoxes(can, data).map(toBox);
        return this.patchView(view.id, (x) => ({ ...x, boxes }));
      }
    };
    void load();
  }

  // ── Views ────────────────────────────────────────────────────────────────

  addView(name?: string): HomeView | null {
    if (this.views.length >= MAX_VIEWS) return null;
    const v: HomeView = { id: uid(), name: name?.trim() || `View ${this.views.length + 1}`, boxes: [] };
    this.views = [...this.views, v];
    this.goTo(this.views.length - 1);
    this.persist();
    return v;
  }

  renameView(id: string, name: string): void {
    const n = name.trim();
    if (!n) return;
    this.views = this.views.map((v) => (v.id === id ? { ...v, name: n } : v));
    this.persist();
  }

  removeView(id: string): void {
    const idx = this.views.findIndex((v) => v.id === id);
    if (idx < 0) return;
    const active = this.activeIndex;
    if (idx === active) this.zoomedId = null;
    this.views = this.views.filter((v) => v.id !== id);
    // activeIndex already clamps to the shorter list. Sync the bar as well.
    if (idx <= active) this.activeIndex = clamp(idx < active ? active - 1 : active, 0, Math.max(0, this.views.length - 1));
    this.persist();
  }

  goTo(i: number): void {
    if (this.views.length === 0) return;
    const n = ((i % this.views.length) + this.views.length) % this.views.length;
    // Compare with the RAW shared index: the bar may sit on a space past
    // Home's last view (shown clamped); picking that view re-syncs the bar.
    if (n === spaces.active) return;
    this.slideDir = n > this.activeIndex ? 1 : -1;
    this.activeIndex = n;
    this.zoomedId = null;
    this.rotationEpoch += 1;
  }
  next(): void {
    if (this.views.length < 2) return;
    this.slideDir = 1;
    this.activeIndex = (this.activeIndex + 1) % this.views.length;
    this.zoomedId = null;
    this.rotationEpoch += 1;
  }
  prev(): void {
    if (this.views.length < 2) return;
    this.slideDir = -1;
    this.activeIndex = (this.activeIndex - 1 + this.views.length) % this.views.length;
    this.zoomedId = null;
    this.rotationEpoch += 1;
  }

  setAutoRotate(on: boolean): void {
    this.autoRotate = on;
    this.rotationEpoch += 1;
    lsSet(LS.rotate, on ? '1' : '0');
  }

  /** Whether the timer should be ticking right now. */
  get rotating(): boolean {
    return this.autoRotate && this.views.length > 1 && this.zoomedId === null && !this.interacting;
  }

  // ── Boxes ────────────────────────────────────────────────────────────────

  private patchView(viewId: string, f: (v: HomeView) => HomeView, save = true): void {
    this.views = this.views.map((v) => (v.id === viewId ? f(v) : v));
    if (save) this.persist();
  }

  /** Flush in-memory layout edits (e.g. after a pointer-drag resize ends). */
  commitLayout(): void {
    this.persist();
  }

  addBox(viewId: string, kind: HomeBoxKind, config: Record<string, unknown> = {}): HomeBox | null {
    const v = this.views.find((x) => x.id === viewId);
    if (!v || v.boxes.length >= MAX_BOXES) return null;
    const box = toBox({ kind, config });
    this.patchView(viewId, (x) => ({ ...x, boxes: [...x.boxes, box] }));
    return box;
  }

  removeBox(viewId: string, boxId: string): void {
    const view = this.views.find(v => v.id === viewId);
    const index = view?.boxes.findIndex(b => b.id === boxId) ?? -1;
    if (!view || index < 0) return;
    this.removed = { view: view.id, box: view.boxes[index], index };
    if (this.zoomedId === boxId) this.zoomedId = null;
    this.patchView(viewId, (x) => ({ ...x, boxes: x.boxes.filter((b) => b.id !== boxId) }));
  }

  resizeBox(viewId: string, boxId: string, w: number, h: number, save = true): void {
    const cw = clamp(Math.round(w), MIN_W, COLS);
    const ch = clamp(Math.round(h), MIN_H, MAX_H);
    const v = this.views.find((x) => x.id === viewId);
    const b = v?.boxes.find((x) => x.id === boxId);
    if (!b || (b.w === cw && b.h === ch)) return;
    this.patchView(
      viewId,
      (x) => ({
        ...x,
        boxes: x.boxes.map((bb) => (bb.id === boxId ? { ...bb, w: cw, h: ch } : bb)),
      }),
      save,
    );
  }

  /** Move a box to `targetIndex` within its view (drag-reorder / menu). */
  moveBox(viewId: string, boxId: string, targetIndex: number): void {
    this.patchView(viewId, (x) => {
      const from = x.boxes.findIndex((b) => b.id === boxId);
      if (from < 0) return x;
      const boxes = [...x.boxes];
      const [b] = boxes.splice(from, 1);
      boxes.splice(clamp(targetIndex, 0, boxes.length), 0, b);
      return { ...x, boxes };
    });
  }

  /** Move a box to another view (appended). Refuses when the target is full. */
  moveBoxToView(fromViewId: string, boxId: string, toViewId: string): boolean {
    const from = this.views.find((v) => v.id === fromViewId);
    const to = this.views.find((v) => v.id === toViewId);
    const box = from?.boxes.find((b) => b.id === boxId);
    if (!from || !to || from === to || !box || to.boxes.length >= MAX_BOXES) return false;
    if (this.zoomedId === boxId) this.zoomedId = null;
    this.views = this.views.map((v) => {
      if (v.id === fromViewId) return { ...v, boxes: v.boxes.filter((b) => b.id !== boxId) };
      if (v.id === toViewId) return { ...v, boxes: [...v.boxes, box] };
      return v;
    });
    this.persist();
    return true;
  }

  updateBoxConfig(viewId: string, boxId: string, patch: Record<string, unknown>): void {
    this.patchView(viewId, (x) => ({
      ...x,
      boxes: x.boxes.map((b) => (b.id === boxId ? { ...b, config: { ...b.config, ...patch } } : b)),
    }));
  }

  toggleZoom(boxId: string): void {
    this.zoomedId = this.zoomedId === boxId ? null : boxId;
  }

  /** Kinds this user may add (RBAC view gate). */
  availableKinds(can: (f: Feature) => boolean) {
    return HOME_KINDS.filter((k) => can(k.feature));
  }
}

export const home = new HomeStore();
// The `otto.ui_home_*` handlers (lib/uiCommands/home.ts) reach the store
// through this port — lib/ never imports modules/.
registerHomePort(home);
