<script lang="ts">
  import { toastError } from '../../lib/toastError';
  // Snip annotation editor — chrome-less full-screen view at `#/snip/{id}`.
  //
  // Single canvas at the image's natural pixel size, CSS-scaled to fit; all
  // geometry stays in image-pixel space (pointer events are mapped through the
  // bounding-rect scale). Every committed mutation schedules a debounced
  // flatten → POST /snips/{id}/annotated, which puts the latest state on the
  // clipboard — the user can paste into a session at any moment (R4).
  import { onMount, tick, untrack } from 'svelte';
  import { router } from '../../lib/router.svelte';
  import { snipApi } from '../../lib/snip';
  import { SnipFollow } from './snipFollow.svelte';
  import SnipMissing from './SnipMissing.svelte';
  import { ApiError } from '../../lib/api/client';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { confirmer } from '../../lib/confirm.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { isDesktopApp, ui } from '../../lib/stores/ui.svelte';
  import type { Anno, Tool } from './annotations';
  import { COLOR_NAMES, FONTS, PALETTE, SIZE_NAMES, STROKES, TOOLS, countUndoPoints, isCanvasKeyboardContext, isTypingTarget } from './snipToolbar';
  import LoadState from '../../lib/components/LoadState.svelte'; import Skeleton from '../../lib/components/Skeleton.svelte';

  type AnnoMod = typeof import('./annotations');
  let annoMod: AnnoMod | null = null;
  let annoModPromise: Promise<AnnoMod> | null = null;
  function ensureAnnoMod(): Promise<AnnoMod> {
    if (annoMod) return Promise.resolve(annoMod);
    annoModPromise ??= import('./annotations').then((m) => {
      annoMod = m;
      if (!savedHash) savedHash = m.annosHash([]);
      return m;
    }).catch((err) => {
      annoModPromise = null;
      throw err;
    });
    return annoModPromise;
  }
  function uploadNeeded(list: Anno[], saved: string): string | null {
    return annoMod ? annoMod.uploadNeeded(list, saved) : (list.length > 0 ? JSON.stringify(list) : null);
  }
  async function flatten(image: HTMLImageElement, list: Anno[]): Promise<Blob> {
    return (await ensureAnnoMod()).flatten(image, list);
  }

  // The shell keys this editor by id; cleanup saves belong to that mounted image.
  const snipId = router.parts[1] ?? '';

  let img: HTMLImageElement | null = $state(null);
  let missing = $state(false);
  let loadError = $state('');
  let imageUrl: string | null = null;
  let destroyed = false;
  let loading = $state(true);
  let canvasEl: HTMLCanvasElement | undefined = $state();
  let wrapEl: HTMLDivElement | undefined = $state();

  // `$state.raw`: every mutation replaces the array (commit/map), so deep
  // proxies only cost a proxy per point of every pen stroke (S3).
  let annos: Anno[] = $state.raw([]);
  let selected: number | null = $state(null); // Anno id
  let tool = $state<Tool>('rect');
  let color: string = $state(PALETTE[0]);
  let strokeIx = $state(1);
  let fontIx = $state(1);

  // Undo/redo: snapshots of the object list (cheap — plain JSON objects).
  // Raw + capped: an hour of editing kept every snapshot forever (S4).
  const UNDO_CAP = 100;
  const UNDO_POINT_BUDGET = 150_000;
  let undoStack: Anno[][] = $state.raw([]);
  let redoStack: Anno[][] = $state.raw([]);
  function pushUndo(s: Anno[]): void {
    const next = [...undoStack.slice(-(UNDO_CAP - 1)), s];
    while (next.length > 1 && countUndoPoints(next) > UNDO_POINT_BUDGET) next.shift();
    undoStack = next;
  }

  // Auto-copy machinery.
  let copyState: 'idle' | 'pending' | 'copying' | 'copied' | 'failed' = $state('idle');
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  let copyInFlight: Promise<boolean> | null = null;
  let leavePending: Promise<boolean> | null = null;
  let closing = false;
  let allowClose = false;
  let deleting = false;
  // Fingerprint of the annotations last saved successfully — an unchanged
  // state is never re-encoded or re-uploaded. Populated once `./annotations` loads.
  let savedHash = '';

  // In-progress drawing / drag state (non-reactive — pointermove is 120 Hz hot).
  let drafting: Anno | null = null;
  let dragMode: 'draw' | 'move' | 'resize' | null = null;
  let dragAnno: Anno | null = null;
  let dragOffset = { x: 0, y: 0 };
  let dragIdx = -1;
  let dragHandle = 0;
  let dragLast = { x: 0, y: 0 };
  // Move/resize history is lazy: the pre-drag snapshot is stashed on
  // pointerdown but only pushed on the first REAL change, so a plain
  // select-click doesn't grow the undo stack or trigger a no-op re-copy.
  let dragSnap: Anno[] | null = null;
  let dragChanged = false;
  let dragActive = $state(false);
  let nextId = 1;
  let nextBadge = 1;

  // Text overlay editing.
  let textDraft = $state<{ x: number; y: number; value: string; editId: number | null } | null>(null);
  let textareaEl: HTMLTextAreaElement | undefined = $state();

  const isSecondaryWindow =
    typeof window !== 'undefined' &&
    !!(window as unknown as { __OTTO_WIN__?: string }).__OTTO_WIN__ &&
    (window as unknown as { __OTTO_WIN__?: string }).__OTTO_WIN__ !== 'main';

  const canvasCursor = $derived(
    tool === 'select' ? (dragActive ? 'grabbing' : 'default') : tool === 'text' ? 'text' : 'crosshair',
  );

  function findAnnoIndex(id: number | null): number {
    if (id === null) return -1;
    for (let i = 0; i < annos.length; i++) {
      if (annos[i].id === id) return i;
    }
    return -1;
  }

  let loadSeq = 0;
  async function loadImage(): Promise<void> {
    const seq = typeof loadSeq === 'number' ? ++loadSeq : 0;
    const stale = () => destroyed || (typeof loadSeq === 'number' && seq !== loadSeq);
    loading = true; missing = false; loadError = '';
    let acquiredUrl: string | null = null;
    try {
      // Load annotation engine in parallel with image fetch; prefer annotated copy if present.
      const modPromise = ensureAnnoMod();
      const blob = await snipApi.saved(snipId);
      acquiredUrl = URL.createObjectURL(blob);
      await modPromise;
      if (stale()) { URL.revokeObjectURL(acquiredUrl); acquiredUrl = null; return; }
      const nextUrl = acquiredUrl;
      acquiredUrl = null;
      saved.is(blob);
      if (imageUrl) URL.revokeObjectURL(imageUrl);
      imageUrl = nextUrl;
      const el = new Image();
      el.onload = () => { if (stale()) return; img = el; loading = false; queueMicrotask(redraw); };
      el.onerror = () => { if (stale()) return; loadError = 'The image couldn’t be decoded. Retry loading the snip.'; loading = false; };
      el.src = nextUrl;
    } catch (e) {
      if (acquiredUrl) URL.revokeObjectURL(acquiredUrl);
      if (stale()) return;
      missing = e instanceof ApiError && e.status === 404;
      loadError = missing ? '' : e instanceof Error ? e.message : 'Couldn’t load the image. Try again.';
      loading = false;
    }
  }

  const saved = new SnipFollow({
    id: snipId,
    showing: () => !(loading || missing || loadError || deleting || destroyed),
    untouched: () => !(annos.length || undoStack.length || redoStack.length || textDraft || dragMode),
    settled: async () => { while (copyInFlight) await copyInFlight; },
    show(image, url) {
      if (copyTimer) { clearTimeout(copyTimer); copyTimer = null; }
      annos = []; undoStack = []; redoStack = []; selected = null; textDraft = null; copyState = 'idle'; savedHash = annoMod?.annosHash([]) ?? '';
      if (imageUrl) URL.revokeObjectURL(imageUrl);
      imageUrl = url; img = image;
    },
    gone: () => { missing = true; },
  });
  useResourceSync({ kinds: ['snip'], ignoreOwn: true, refetch: () => saved.follow() });

  // The editor is a full-screen overlay on the Modal layer: register it so
  // the native browser webview hides under it (untracked: pushModal reads the
  // counter it bumps — see Modal.svelte).
  $effect(() => {
    untrack(() => ui.pushModal());
    return () => untrack(() => ui.popModal());
  });

  let viewportBox = $state({ w: 0, h: 0 });
  onMount(() => {
    void loadImage();
    const ro = typeof ResizeObserver !== 'undefined' && wrapEl
      ? new ResizeObserver((entries) => {
          const r = entries[0]?.contentRect;
          if (!r) return;
          const w = Math.max(1, Math.floor(r.width - 32)), h = Math.max(1, Math.floor(r.height - 32));
          if (w !== viewportBox.w || h !== viewportBox.h) { viewportBox = { w, h }; requestRedraw(); }
        })
      : null;
    if (ro && wrapEl) ro.observe(wrapEl);
    return () => {
      destroyed = true;
      ro?.disconnect();
      if (frameQueued) cancelAnimationFrame(frameQueued);
      if (baseLayer) { baseLayer.width = baseLayer.height = 0; baseLayer = null; }
      if (dragBase) { dragBase.width = dragBase.height = 0; dragBase = null; }
      if (hlMask) { hlMask.width = hlMask.height = 0; hlMask = null; }
      if (copyTimer) { clearTimeout(copyTimer); copyTimer = null; }
      if (imageUrl) URL.revokeObjectURL(imageUrl);
    };
  });

  const displayMetrics = $derived.by(() => {
    if (!img || !annoMod) return { scale: 1, cw: 1, ch: 1, cssW: 0, cssH: 0 };
    const vw = viewportBox.w || (wrapEl ? Math.max(1, wrapEl.clientWidth - 32) : img.width);
    const vh = viewportBox.h || (wrapEl ? Math.max(1, wrapEl.clientHeight - 32) : img.height);
    return annoMod.displayMetricsFor(img.width, img.height, vw, vh, typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1);
  });

  let baseLayer: HTMLCanvasElement | null = null;
  let baseFor: Anno[] | null = null;
  let dragBase: HTMLCanvasElement | null = null;
  let hlMask: HTMLCanvasElement | null = null;
  let hlDrawnPts = 0;
  let hlDrawnId = -1;
  let penDrawnPts = 0;
  let penDrawnId = -1;

  function renderCache(
    existing: HTMLCanvasElement | null,
    reuse: boolean,
    image: HTMLImageElement,
    list: Anno[],
    cw: number,
    ch: number,
    scale: number,
  ): HTMLCanvasElement | null {
    const mod = annoMod;
    if (!mod) return null;
    if (existing && reuse && existing.width === cw && existing.height === ch) return existing;
    const c = existing ?? document.createElement('canvas');
    c.width = cw;
    c.height = ch;
    const bctx = c.getContext('2d');
    if (!bctx) return null;
    mod.render(bctx, image, list, scale);
    return c;
  }

  function redraw(): void {
    const mod = annoMod;
    if (!canvasEl || !img || !mod) return;
    const { scale, cw, ch } = displayMetrics;
    const resized = canvasEl.width !== cw || canvasEl.height !== ch;
    if (resized) { canvasEl.width = cw; canvasEl.height = ch; penDrawnPts = 0; penDrawnId = -1; hlDrawnPts = 0; hlDrawnId = -1; }
    const ctx = canvasEl.getContext('2d');
    if (!ctx) return;
    const selIdx = findAnnoIndex(selected);
    const sel = selIdx >= 0 ? annos[selIdx] : undefined;
    const moving = (dragMode === 'move' || dragMode === 'resize') ? (dragAnno ?? sel) : undefined;
    if (!resized && drafting?.tool === 'pen' && penDrawnId === drafting.id && penDrawnPts >= 1) {
      const len = drafting.points?.length ?? 0;
      if (len > penDrawnPts) { mod.drawPenSegment(ctx, drafting, penDrawnPts, scale); penDrawnPts = len; }
      return;
    }
    const base = drafting
      ? (baseLayer = renderCache(baseLayer, baseFor === annos, img, annos, cw, ch, scale), baseFor = annos, baseLayer)
      : moving
        ? (dragBase = renderCache(dragBase, true, img, annos.filter((a) => a.id !== selected), cw, ch, scale))
        : null;
    if (drafting?.tool === 'highlight' && base) {
      if (!hlMask || hlMask.width !== cw || hlMask.height !== ch || hlDrawnId !== drafting.id) {
        hlMask ??= document.createElement('canvas');
        hlMask.width = cw;
        hlMask.height = ch;
        hlDrawnId = drafting.id;
        hlDrawnPts = 0;
      }
      const hctx = hlMask.getContext('2d');
      const len = drafting.points?.length ?? 0;
      if (hctx && len > hlDrawnPts) {
        mod.drawPathSegment(hctx, drafting, hlDrawnPts, scale, { lineWidth: Math.max(drafting.stroke * 4, 14) });
        hlDrawnPts = len;
      }
      mod.compositeHighlight(ctx, base, hlMask, cw, ch);
    } else if (drafting && base) {
      hlDrawnId = -1; hlDrawnPts = 0;
      mod.renderOver(ctx, base, img, [drafting], scale);
      penDrawnId = drafting.tool === 'pen' ? drafting.id : -1;
      penDrawnPts = drafting.tool === 'pen' ? (drafting.points?.length ?? 0) : 0;
    } else if (moving && base) {
      penDrawnId = -1; penDrawnPts = 0; hlDrawnId = -1; hlDrawnPts = 0;
      if (dragMode === 'move' && (dragOffset.x !== 0 || dragOffset.y !== 0)) {
        mod.renderMoved(ctx, base, img, moving, dragOffset.x, dragOffset.y, scale);
      } else {
        mod.renderOver(ctx, base, img, [moving], scale);
      }
    } else {
      penDrawnId = -1; penDrawnPts = 0; hlDrawnId = -1; hlDrawnPts = 0;
      if (hlMask) { hlMask.width = hlMask.height = 0; hlMask = null; }
      mod.render(ctx, img, drafting ? [...annos, drafting] : annos, scale);
      if (baseLayer) { baseLayer.width = baseLayer.height = 0; baseLayer = null; baseFor = null; }
    }
    if (!moving && dragBase) { dragBase.width = dragBase.height = 0; dragBase = null; }
    const selDraw = moving ?? sel;
    if (selDraw) {
      const boxDraw = dragMode === 'move' && (dragOffset.x !== 0 || dragOffset.y !== 0)
        ? { ...selDraw, x1: selDraw.x1 + dragOffset.x, y1: selDraw.y1 + dragOffset.y, x2: selDraw.x2 + dragOffset.x, y2: selDraw.y2 + dragOffset.y, points: undefined }
        : selDraw;
      if (dragMode === 'move' && selDraw.points && (dragOffset.x !== 0 || dragOffset.y !== 0)) {
        ctx.save();
        ctx.translate(dragOffset.x * scale, dragOffset.y * scale);
        mod.drawSelection(ctx, selDraw, scale);
        ctx.restore();
      } else {
        mod.drawSelection(ctx, boxDraw, scale);
      }
    }
  }

  // At most one repaint per frame, however many pointer events / state
  // changes arrive in between (trackpads and 120 Hz displays deliver several
  // pointermoves per frame).
  let frameQueued = 0;
  function requestRedraw(): void {
    if (frameQueued) return;
    frameQueued = requestAnimationFrame(() => {
      frameQueued = 0;
      redraw();
    });
  }

  $effect(() => {
    // Redraw on any committed state change (annos/selected are reactive), and
    // once the image / canvas exist — the repaint itself runs in a frame
    // callback, outside this effect, so every dependency is read here.
    void annos;
    void selected;
    void img;
    void canvasEl;
    requestRedraw();
  });

  // ── History + auto-copy ────────────────────────────────────────────────────

  function snapshot(): void {
    pushUndo(annos);
    redoStack = [];
  }

  function beginDrag(mode: 'move' | 'resize'): void {
    dragMode = mode;
    dragIdx = findAnnoIndex(selected);
    dragAnno = dragIdx >= 0 ? annos[dragIdx] : null;
    dragOffset = { x: 0, y: 0 };
    dragSnap = annos;
    dragChanged = false;
    dragActive = mode === 'move';
  }

  /** First real mutation of a move/resize commits the stashed snapshot. */
  function markDragChanged(): void {
    if (dragChanged || !dragSnap) return;
    pushUndo(dragSnap);
    redoStack = [];
    dragChanged = true;
  }

  function commit(next: Anno[]): void {
    annos = next;
    scheduleCopy();
  }

  function scheduleCopy(): void {
    if (deleting) return;
    copyState = 'pending';
    if (copyTimer) clearTimeout(copyTimer);
    copyTimer = setTimeout(() => void copyNow(), 800);
  }

  /** Return persistence success independently of clipboard success. */
  async function copyNow(explicit = false): Promise<boolean> {
    if (copyTimer) { clearTimeout(copyTimer); copyTimer = null; }
    while (copyInFlight) await copyInFlight;
    if (deleting) return true;
    if (!img) return uploadNeeded(annos, savedHash) === null;
    const snapshot = annos;
    const hash = uploadNeeded(snapshot, savedHash);
    if (hash === null && !explicit) {
      // Undo restored the saved version before the debounce fired.
      if (copyState === 'pending') copyState = 'idle';
      return true;
    }
    copyState = 'copying';
    const pending = (async () => {
      try {
        if (deleting) return true;
        const png = hash === null ? null : await flatten(img!, snapshot);
        const resp = png === null
          ? await snipApi.copy(snipId)
          : await snipApi.saveAnnotatedPng(snipId, png);
        if (deleting) return true;
        if (png !== null && hash !== null) { savedHash = hash; saved.is(png); }
        copyState = annos !== snapshot ? 'pending' : resp.copied ? 'copied' : 'failed';
        if (!resp.copied) {
          toasts.error('Couldn’t copy to the clipboard', 'Your edits are saved in Otto. Try Copy (⌘C) again.');
        }
        return true;
      } catch (e) {
        if (deleting) return true;
        copyState = 'failed';
        // UX #137: distinguish save/encode failure from clipboard-only failure
        // so we never claim edits are saved when the upload never landed.
        if (hash !== null) {
          toasts.error('Couldn’t save annotations', `${loadErrorText(e)} Your latest edits aren’t saved yet — try Copy (⌘C) again.`);
        } else {
          toasts.error('Couldn’t copy the snip', `${loadErrorText(e)} Try Copy (⌘C) again — the saved snip stays in Otto.`);
        }
        return hash === null;
      }
    })();
    copyInFlight = pending;
    try { return await pending; }
    finally { if (copyInFlight === pending) copyInFlight = null; }
  }

  async function drainPersistence(): Promise<boolean> {
    if (deleting) return true;
    commitText();
    if (copyTimer) { clearTimeout(copyTimer); copyTimer = null; }
    while (copyInFlight) await copyInFlight;
    while (!deleting && uploadNeeded(annos, savedHash) !== null) {
      if (!(await copyNow())) return false;
    }
    return true;
  }

  async function approveLeave(): Promise<boolean> {
    if (allowClose) return true;
    if (leavePending) return leavePending;
    const pending = (async () => {
      if (await drainPersistence()) return true;
      const { value } = await confirmer.choose('The latest annotations couldn’t be saved. Keep the editor open to try again, or discard these changes.', {
        title: 'Annotations not saved',
        options: [
          { label: 'Retry saving', value: 'retry', kind: 'primary' },
          { label: 'Discard changes', value: 'discard', kind: 'danger' },
        ],
      });
      if (value === 'retry') return drainPersistence();
      return value === 'discard';
    })();
    leavePending = pending;
    try { return await pending; }
    finally { if (leavePending === pending) leavePending = null; }
  }

  $effect(() => router.guard(approveLeave));
  onMount(() => {
    if (!isDesktopApp) return;
    let unlisten: (() => void) | undefined;
    void import('#desktop/window').then(async ({ getCurrentWindow }) => {
      const win = getCurrentWindow();
      const stop = await win.onCloseRequested((event) => {
        if (allowClose) return;
        event.preventDefault();
        void close(win);
      });
      if (destroyed) stop(); else unlisten = stop;
    }).catch((e) => toasts.warn('Closing this window won’t ask about unsaved annotations', loadErrorText(e)));
    return () => unlisten?.();
  });

  function undo(): void {
    const prev = undoStack.at(-1);
    if (!prev) return;
    undoStack = undoStack.slice(0, -1);
    redoStack = [...redoStack, annos];
    selected = null;
    commit(prev);
  }

  function redo(): void {
    const next = redoStack.at(-1);
    if (!next) return;
    redoStack = redoStack.slice(0, -1);
    pushUndo(annos);
    selected = null;
    commit(next);
  }

  // ── Pointer handling ───────────────────────────────────────────────────────

  function toImage(e: PointerEvent | MouseEvent): { x: number; y: number } {
    const r = canvasEl!.getBoundingClientRect();
    return {
      x: ((e.clientX - r.left) / r.width) * img!.width,
      y: ((e.clientY - r.top) / r.height) * img!.height,
    };
  }

  function onPointerDown(e: PointerEvent): void {
    const mod = annoMod;
    if (!img || !mod || textDraft) return;
    // Prevent the mousedown default action (focus change / text selection):
    // it would blur — and thereby cancel — a text draft opened by this very
    // click, since the default action runs AFTER the handler.
    e.preventDefault();
    canvasEl!.setPointerCapture(e.pointerId);
    const p = toImage(e);
    dragLast = p;

    if (tool === 'select') {
      canvasEl?.focus({ preventScroll: true });
      const sel = annos.find((a) => a.id === selected);
      if (sel) {
        const h = mod.hitHandle(sel, p.x, p.y);
        if (h !== null) {
          beginDrag('resize');
          dragHandle = h;
          return;
        }
      }
      const hit = mod.hitTest(annos, p.x, p.y);
      selected = hit?.id ?? null;
      if (hit) beginDrag('move');
      return;
    }

    if (tool === 'text') {
      openTextDraft(p.x, p.y, '', null);
      return;
    }

    if (tool === 'badge') {
      snapshot();
      commit([...annos, { id: nextId++, tool: 'badge', x1: p.x, y1: p.y, x2: p.x, y2: p.y, color, stroke: STROKES[strokeIx], font: FONTS[fontIx], n: nextBadge++ }]);
      return;
    }

    dragMode = 'draw';
    drafting = {
      id: nextId++, tool: tool as Anno['tool'], x1: p.x, y1: p.y, x2: p.x, y2: p.y, color, stroke: STROKES[strokeIx], font: FONTS[fontIx],
      ...(tool === 'pen' || tool === 'highlight' ? { points: [p] } : {}),
    };
  }

  function resetDragState(): void {
    dragMode = null; dragAnno = null; dragOffset = { x: 0, y: 0 }; dragIdx = -1; dragSnap = null;
    dragChanged = false; dragActive = false; penDrawnId = -1; penDrawnPts = 0; hlDrawnId = -1; hlDrawnPts = 0;
  }

  function onPointerMove(e: PointerEvent): void {
    const mod = annoMod;
    if (!img || !mod) return;
    const p = toImage(e);
    if (dragMode === 'draw' && drafting) {
      drafting.x2 = p.x; drafting.y2 = p.y; drafting.points?.push(p); requestRedraw();
    } else if (dragMode === 'move' && dragAnno) {
      const dx = p.x - dragLast.x, dy = p.y - dragLast.y;
      dragLast = p;
      if (dx !== 0 || dy !== 0) {
        markDragChanged();
        dragOffset = { x: dragOffset.x + dx, y: dragOffset.y + dy };
        requestRedraw();
      }
    } else if (dragMode === 'resize' && dragAnno) {
      markDragChanged(); dragAnno = mod.resizeAnno(dragAnno, dragHandle, p.x, p.y); requestRedraw();
    }
  }

  function onPointerUp(e: PointerEvent): void {
    try { canvasEl?.releasePointerCapture(e.pointerId); } catch { /* not captured */ }
    const mode = dragMode, finished = dragAnno, offset = dragOffset, idx = dragIdx, changed = dragChanged;
    resetDragState();
    if (mode === 'draw' && drafting) {
      const d = drafting; drafting = null;
      const b = annoMod ? annoMod.bounds(d) : { x: 0, y: 0, w: 0, h: 0 };
      if (!(b.w < 3 && b.h < 3 && !d.points)) { snapshot(); commit([...annos, d]); }
      requestRedraw();
    } else if (mode === 'move' || mode === 'resize') {
      if (changed && finished && idx >= 0 && idx < annos.length) {
        const next = annos.slice();
        next[idx] = mode === 'move' && annoMod ? annoMod.moveAnno(finished, offset.x, offset.y) : finished;
        commit(next);
      }
      requestRedraw();
    }
  }

  function onPointerCancel(): void {
    if (dragMode === null && !drafting) return;
    const wasChanged = dragChanged, prevSnap = dragSnap;
    drafting = null;
    resetDragState();
    if (wasChanged && prevSnap) {
      if (undoStack.at(-1) === prevSnap) undoStack = undoStack.slice(0, -1);
      annos = prevSnap;
    }
    requestRedraw();
  }

  // ── Text tool ──────────────────────────────────────────────────────────────

  function openTextDraft(x: number, y: number, value: string, editId: number | null): void {
    textDraft = { x, y, value, editId };
    // Focus after the full click dispatch (not a microtask): the click's
    // remaining default actions would blur-and-cancel the draft otherwise.
    setTimeout(() => textareaEl?.focus(), 0);
  }

  function fitTextInImage(a: Anno): Anno {
    const ctx = canvasEl?.getContext('2d');
    return img && ctx && annoMod ? annoMod.fitText(ctx, a, img.width, img.height) : a;
  }

  function commitText(): void {
    if (!textDraft) return;
    const { x, y, value, editId } = textDraft;
    textDraft = null;
    const text = value.trimEnd();
    if (!text) {
      if (editId !== null) {
        snapshot();
        commit(annos.filter((a) => a.id !== editId));
      }
      return;
    }
    const r = canvasEl?.getBoundingClientRect();
    const sx = r && img && r.width > 0 ? r.width / img.width : 1;
    const wrapW = img ? Math.max(80, Math.min(img.width - 8, Math.round(260 / sx))) : undefined;
    snapshot();
    if (editId !== null) {
      commit(annos.map((a) => (a.id === editId ? fitTextInImage({ ...a, text, maxW: a.maxW ?? wrapW }) : a)));
    } else {
      commit([
        ...annos,
        fitTextInImage({
          id: nextId++,
          tool: 'text',
          x1: x,
          y1: y,
          x2: x,
          y2: y,
          text,
          maxW: wrapW,
          color,
          stroke: STROKES[strokeIx],
          font: FONTS[fontIx],
        }),
      ]);
    }
  }

  function onDblClick(e: MouseEvent): void {
    const mod = annoMod;
    if (!img || !mod) return;
    const p = toImage(e);
    const hit = mod.hitTest(annos, p.x, p.y);
    if (hit?.tool === 'text') {
      selected = hit.id;
      openTextDraft(hit.x1, hit.y1, hit.text ?? '', hit.id);
    }
  }

  // Overlay position for the textarea (CSS px, from image px).
  const textOverlayStyle = $derived.by(() => {
    if (!textDraft || !canvasEl || !img) return '';
    const r = canvasEl.getBoundingClientRect();
    const wrap = wrapEl?.getBoundingClientRect();
    if (!wrap) return '';
    const sx = r.width / img.width;
    const sy = r.height / img.height;
    // Keep the input reachable at image edges. Committing measures the text
    // separately and fits the annotation itself within the image.
    const width = Math.min(260, wrap.width - 16);
    const left = Math.max(8, Math.min(r.left - wrap.left + textDraft.x * sx, wrap.width - width - 8));
    const top = Math.max(8, Math.min(r.top - wrap.top + textDraft.y * sy, wrap.height - 84));
    const fs = Math.max(11, FONTS[fontIx] * sy);
    return `left:${left}px;top:${top}px;width:${width}px;max-width:${wrap.width - left - 8}px;max-height:${wrap.height - top - 8}px;font-size:${fs}px;color:${color};`;
  });

  // Keyboard placement starts at the image center and shares the pointer selection path.
  async function focusCanvas(): Promise<void> {
    await tick();
    canvasEl?.focus();
  }
  function placeWithKeyboard(): void {
    if (!img) return;
    const current = annos.find(a => a.id === selected);
    if (current?.tool === 'text') {
      openTextDraft(current.x1, current.y1, current.text ?? '', current.id);
      return;
    }
    if (tool === 'select') {
      selected = annos[0]?.id ?? null;
      return;
    }
    const x = Math.round(img.width / 2), y = Math.round(img.height / 2);
    if (tool === 'text') { openTextDraft(x, y, '', null); return; }
    const w = Math.min(120, img.width / 4), h = Math.min(80, img.height / 4);
    const a: Anno = {
      id: nextId++, tool, x1: x - w / 2, y1: y - h / 2, x2: x + w / 2, y2: y + h / 2,
      color, stroke: STROKES[strokeIx], font: FONTS[fontIx],
      ...(tool === 'badge' ? { n: nextBadge++ } : {}),
      ...(tool === 'pen' || tool === 'highlight' ? { points: [{ x: x - w / 2, y }, { x: x + w / 2, y }] } : {}),
    };
    snapshot(); commit([...annos, a]); selected = a.id;
  }

  // ── Keyboard ───────────────────────────────────────────────────────────────

  function onKeydown(e: KeyboardEvent): void {
    // The Delete confirm is up: its keys (Esc, Enter, Tab) belong to it — a
    // Backspace here must not delete the selected annotation behind it.
    if (confirmer.open || e.isComposing || e.keyCode === 229) return;
    if (textDraft) {
      if (e.key === 'Escape') {
        textDraft = null;
        void focusCanvas();
        e.stopPropagation();
      } else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
        commitText();
        void focusCanvas();
        e.stopPropagation();
      }
      return;
    }
    if (e.target === canvasEl && e.key === 'Enter') {
      e.preventDefault(); placeWithKeyboard(); return;
    }
    if (e.target === canvasEl && (e.key === '[' || e.key === ']')) {
      e.preventDefault();
      const index = annos.findIndex(a => a.id === selected);
      if (annos.length === 0) return;
      const next = e.key === ']' ? index + 1 : Math.max(0, index) - 1;
      selected = annos[(next + annos.length) % annos.length].id;
      return;
    }
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === 'z') {
      e.preventDefault();
      if (e.shiftKey) redo();
      else undo();
    } else if (mod && e.key.toLowerCase() === 'c' && !isTypingTarget(e.target) && !window.getSelection()?.toString()) {
      e.preventDefault();
      void copyNow(true);
    } else if ((e.key === 'Delete' || e.key === 'Backspace') && selected !== null && isCanvasKeyboardContext(e.target, canvasEl)) {
      e.preventDefault();
      snapshot();
      commit(annos.filter((a) => a.id !== selected));
      selected = null;
    } else if (e.key === 'Escape') {
      selected = null;
    } else if (!mod && !e.altKey && e.key.length === 1 && !isTypingTarget(e.target)) {
      // Single-letter tool keys — the toolbar tooltips always advertised
      // them (V, R, O…) but nothing listened.
      const t = TOOLS.find((x) => x.key === e.key.toLowerCase());
      if (t) {
        e.preventDefault();
        pickTool(t.id);
      }
    } else if (e.key.startsWith('Arrow') && selected !== null && isCanvasKeyboardContext(e.target, canvasEl)) {
      // UX #136: only nudge the selected annotation when focus is on the canvas
      // or document body, never while navigating toolbar buttons or inputs.
      const mod = annoMod;
      if (!mod) return;
      e.preventDefault();
      const d = e.shiftKey ? 10 : 1;
      const dx = e.key === 'ArrowLeft' ? -d : e.key === 'ArrowRight' ? d : 0;
      const dy = e.key === 'ArrowUp' ? -d : e.key === 'ArrowDown' ? d : 0;
      snapshot();
      commit(annos.map((a) => (a.id === selected ? mod.moveAnno(a, dx, dy) : a)));
    }
  }

  function pickTool(id: Tool): void {
    tool = id;
    if (id !== 'select') selected = null;
  }

  function pickColor(c: string): void {
    color = c;
    const idx = findAnnoIndex(selected);
    if (idx < 0 || annos[idx].color === c) return;
    snapshot();
    const next = annos.slice();
    next[idx] = { ...next[idx], color: c };
    commit(next);
  }

  function pickSize(i: number): void {
    strokeIx = i;
    fontIx = i;
    const idx = findAnnoIndex(selected);
    if (idx < 0) return;
    const cur = annos[idx];
    const nextStroke = STROKES[i];
    const nextFont = FONTS[i];
    if (cur.stroke === nextStroke && cur.font === nextFont) return;
    snapshot();
    const next = annos.slice();
    const updated: Anno = { ...cur, stroke: nextStroke, font: nextFont };
    next[idx] = updated.tool === 'text' ? fitTextInImage(updated) : updated;
    commit(next);
  }

  // Only the first request resumes the close after the shared save decision.
  async function close(win?: import('#desktop/window').Window): Promise<void> {
    if (win || (isDesktopApp && isSecondaryWindow)) {
      if (closing || destroyed) return;
      closing = true;
      let approved = false;
      try {
        approved = await approveLeave();
        if (!approved || destroyed) return;
        const target = win ?? (await import('#desktop/window')).getCurrentWindow();
        if (destroyed) return;
        allowClose = true;
        await target.close();
        return;
      } catch (e) {
        allowClose = false;
        if (destroyed) return;
        if (win || !approved) { toastError('Couldn’t close the editor', e); return; }
      } finally { if (!allowClose) closing = false; }
    }
    if (router.canGoBack) router.back(); // a relaunch restores this route with nothing behind it
    else router.go('agents');
  }

  async function deleteSnip(): Promise<void> {
    if (deleting || destroyed) return;
    const ok = await confirmer.ask('Delete this snip and its annotations? This can’t be undone.', { title: 'Delete snip', danger: true, confirmLabel: 'Delete snip' });
    if (!ok || deleting || destroyed) return;
    if (copyTimer) { clearTimeout(copyTimer); copyTimer = null; }
    deleting = true;
    while (copyInFlight) await copyInFlight;
    if (destroyed) { deleting = false; return; }
    try {
      await snipApi.remove(snipId);
      if (destroyed) return;
      allowClose = true;
      toasts.info('Snip deleted');
      await close();
    } catch (e) {
      deleting = false;
      if (!destroyed) toastError('Couldn’t delete', e);
    }
  }

  const copyLabel = $derived({
    idle: 'Ready',
    copied: 'Copied',
    copying: 'Copying…',
    pending: 'Copying…',
    failed: 'Copy failed',
  }[copyState]);
</script>

<svelte:window onkeydown={onKeydown} />

<div class="snip-editor" data-count={annos.length}>
  <header class="snip-bar" class:desktop-pad={isDesktopApp && isSecondaryWindow} data-otto-drag-region>
    <div class="group tools" role="toolbar" aria-label="Annotation tools">
      {#each TOOLS as t (t.id)}
        <button
          class="tb"
          class:active={tool === t.id}
          data-tool={t.id}
          title={t.title}
          aria-label={t.label}
          aria-pressed={tool === t.id}
          onclick={() => pickTool(t.id)}
        >
          <Icon name={t.icon} size={14} />
          <span class="lbl">{t.label}</span>
        </button>
      {/each}
    </div>
    <div class="group colors" role="toolbar" aria-label="Colors">
      {#each PALETTE as c, i (c)}
        <button
          class="swatch"
          class:active={color === c}
          data-color={c}
          style={`background:${c}`}
          title={COLOR_NAMES[i] ?? c}
          aria-label={`Color: ${COLOR_NAMES[i] ?? c}`}
          aria-pressed={color === c}
          onclick={() => pickColor(c)}
        ></button>
      {/each}
    </div>
    <div class="group sizes" role="toolbar" aria-label="Stroke width">
      {#each ['S', 'M', 'L'] as s, i (s)}
        <button
          class="tb size"
          class:active={strokeIx === i}
          data-stroke={s}
          title={`${SIZE_NAMES[i]} stroke and text`}
          aria-label={`${SIZE_NAMES[i]} stroke and text`}
          aria-pressed={strokeIx === i}
          onclick={() => pickSize(i)}>{s}</button>
      {/each}
    </div>
    <div class="group history">
      <button class="tb" data-act="undo" title="Undo" aria-keyshortcuts="Meta+Z" aria-label="Undo" disabled={!undoStack.length} onclick={undo}>
        <Icon name="undo" size={13} />
      </button>
      <button class="tb" data-act="redo" title="Redo" aria-keyshortcuts="Shift+Meta+Z" aria-label="Redo" disabled={!redoStack.length} onclick={redo}>
        <span class="mirror"><Icon name="undo" size={13} /></span>
      </button>
    </div>
    <!-- Delete lives in its own group, away from the primary Copy, and asks first. -->
    <div class="group">
      <button class="tb snip-del" data-act="delete-snip" title="Delete this snip…" aria-label="Delete this snip…" onclick={() => void deleteSnip()}>
        <Icon name="trash" size={13} />
      </button>
    </div>
    <div class="spacer"></div>
    <span class="snip-copied" role="status" class:ok={copyState === 'copied'} class:bad={copyState === 'failed'}
      title="Every change is copied to the clipboard automatically"
      >{#if copyState === 'copied'}<Icon name="check" size={12} />{:else if copyState === 'failed'}<Icon name="warning" size={12} />{/if}{copyLabel}</span
    >
    <div class="group actions">
      <button class="btn small ghost snip-action" data-act="close" title="Close the editor (the clipboard keeps the latest copy)" onclick={() => void close()}>Close</button>
      <button class="btn small primary snip-action" data-act="copy" title="Copy now (⌘C)" onclick={() => void copyNow(true)}><Icon name="copy" size={12} /> Copy</button>
    </div>
  </header>

  {#if saved.elsewhere}
    {@const changed = saved.elsewhere === 'changed'}
    <Notice title={changed ? 'Annotated in another window' : 'Deleted in another window'} testid="snip-elsewhere" action={changed ? { label: 'Show saved version…', onclick: () => void saved.take() } : undefined}>{changed ? 'Your annotations are kept here. The next one you add replaces that version.' : 'Your annotations stay on screen, but this snip can’t be saved anymore.'}</Notice>
  {/if}
  <div class="snip-body" bind:this={wrapEl}>
    {#if loading}
      <div class="snip-empty"><span class="spinner" style:--spinner-size="24px" aria-hidden="true"></span><Skeleton rows={0} label="the snip" /></div>
    {:else if loadError}
      <LoadState variant="compact" what="the snip" error={loadError} empty onretry={() => void loadImage()} />
    {:else if missing}
      <SnipMissing onclose={() => void close()} />
    {:else}
      <canvas
        class="snip-canvas"
        style:cursor={canvasCursor}
        style:width={displayMetrics.cssW ? `${displayMetrics.cssW}px` : undefined}
        style:height={displayMetrics.cssH ? `${displayMetrics.cssH}px` : undefined}
        bind:this={canvasEl}
        tabindex="0"
        aria-roledescription="annotation canvas"
        aria-label="Snip annotation canvas"
        aria-describedby="snip-keyboard-help"
        onpointerdown={onPointerDown}
        onpointermove={onPointerMove}
        onpointerup={onPointerUp}
        onpointercancel={onPointerCancel}
        onlostpointercapture={onPointerCancel}
        ondblclick={onDblClick}
      ></canvas>
      <p id="snip-keyboard-help" class="snip-keyboard-help">Choose a tool, then press Enter on the image to add it. Use [ and ] to select annotations, arrow keys to move, and Delete to remove. Enter edits selected text.</p>
      <span class="sr-only" role="status">{selected === null ? `${annos.length} annotations` : `Selected ${annos.find(a => a.id === selected)?.tool ?? 'annotation'} ${annos.findIndex(a => a.id === selected) + 1} of ${annos.length}`}</span>
      {#if textDraft}
        <textarea dir="auto"
          class="snip-textentry"
          aria-label="Annotation text"
          style={textOverlayStyle}
          bind:this={textareaEl}
          bind:value={textDraft.value}
          onblur={commitText}
          placeholder="Type… (⌘↩ to commit)"
          rows="2"
        ></textarea>
      {/if}
    {/if}
  </div>
</div>

<style>
  .snip-keyboard-help { position: absolute; inset-inline: 12px; inset-block-end: 8px; margin: 0; padding: 6px 10px; border-radius: var(--radius-s); background: var(--surface); color: var(--text-dim); font-size: var(--fs-xs); pointer-events: none; display: none; }
  .snip-canvas:focus-visible ~ .snip-keyboard-help { display: block; }
  .snip-editor { position: fixed; inset: 0; display: flex; flex-direction: column; background: var(--bg); color: var(--text); z-index: var(--z-modal); }
  .snip-bar { display: flex; align-items: center; gap: 8px; padding: 8px 12px; border-bottom: 1px solid var(--border); background: var(--surface); flex-wrap: wrap; }
  .snip-bar.desktop-pad { padding-inline-start: 84px; }
  .group { display: flex; align-items: center; gap: 2px; }
  .group + .group { border-inline-start: 1px solid var(--border); padding-inline-start: 8px; }
  .spacer { flex: 1; }
  .tb { display: inline-flex; align-items: center; gap: 4px; border: 1px solid transparent; background: none; color: var(--text-dim); border-radius: var(--radius-s); padding: 4px 6px; font-size: var(--fs-s); cursor: pointer; white-space: nowrap; }
  .tb:hover { color: var(--text); background: color-mix(in srgb, var(--text) 8%, transparent); }
  .tb.active { color: var(--text); border-color: var(--accent); background: var(--accent-soft); }
  .mirror { display: inline-flex; transform: scaleX(-1); }
  .tb.snip-del:hover { color: var(--danger); background: var(--danger-soft); }
  .tb:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .swatch { width: 18px; height: 18px; border-radius: 50%; border: 2px solid transparent; cursor: pointer; padding: 0; box-shadow: inset 0 0 0 1px var(--border-strong); }
  .swatch.active { border-color: var(--text); }
  .tb.size { width: 26px; justify-content: center; }
  .snip-copied { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; }
  .snip-copied.ok { color: var(--accent-text); }
  .snip-copied.bad { color: var(--danger); }
  .snip-body { position: relative; flex: 1; overflow: auto; display: grid; place-items: center; padding: 16px; }
  .snip-canvas { max-width: 100%; max-height: 100%; box-shadow: var(--glass-shadow); border-radius: var(--radius-s); touch-action: none; }
  .snip-textentry { position: absolute; min-width: 0; box-sizing: border-box; min-height: 1.4em; background: color-mix(in srgb, var(--bg) 70%, transparent); border: 1px dashed var(--accent); border-radius: var(--radius-s); padding: 2px 4px; font-weight: 600; line-height: 1.25; resize: both; field-sizing: content; outline: none; }
  .snip-textentry:focus { border-style: solid; border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .snip-empty { display: flex; flex-direction: column; gap: 8px; align-items: center; text-align: center; max-width: 360px; color: var(--text-dim); font-size: var(--fs-m); }
  @media (max-width: 640px) {
    .tools { display: grid; grid-template-columns: repeat(5, minmax(36px, 1fr)); width: 100%; }
    .tools .tb { justify-content: center; }
    .snip-action { min-height: 36px; }
    .tb, .tb.size, .swatch { min-width: 36px; min-height: 36px; }
    .snip-bar { gap: 6px; padding: 8px; }
    .colors { flex-wrap: wrap; }
  }
  @media (max-width: 1024px) { .tb .lbl { display: none; } }
</style>
