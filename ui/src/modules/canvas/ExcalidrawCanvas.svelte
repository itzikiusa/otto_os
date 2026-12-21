<script module lang="ts">
  import type { ExcalidrawApi } from '../../lib/excalidraw/excalidraw-build';
  // The currently-mounted Excalidraw API, held at MODULE scope (only one canvas
  // is open) so an in-flight generate() survives a brief component remount.
  let liveApi: ExcalidrawApi | null = null;
</script>

<script lang="ts">
  // Plain embedded Excalidraw. Excalidraw is React, so we mount it React-in-Svelte
  // (host div + createRoot + createElement). The scene's SOURCE is a per-scene
  // `canvas.json` Excalidraw scene the agent edits; here we:
  //   source → board   parse + normalise — a full saved doc goes through
  //                    restoreElements (rescuing collapsed labels + routing
  //                    id-only arrows); the agent's simplified form is BUILT
  //                    ourselves (buildExcalidrawElements) with controlled
  //                    geometry + centred labels — never the stock converter,
  //                    which scattered labels to (0,0).
  //   board → source   on ANY manual edit, autosave the FULL Excalidraw scene
  //                    straight back to `canvas.json` (the same file the agent
  //                    edits) — so the user's hand edits update the json too.
  // Agent edits arrive live over `canvas_updated` and reload in place.
  import { onMount, onDestroy, untrack } from 'svelte';
  import { toastAgentEdit } from './agentUndo';
  import { toastError } from '../../lib/toastError';
  import { canvas } from '../../lib/stores/canvas.svelte';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { canvasDocBus } from '../../lib/events.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { CanvasDoc } from '../../lib/canvas/types';
  import { routeArrows } from './excalidrawArrows';
  import { docFromAssist } from './assistDoc';
  import {
    buildExcalidrawElements,
    isSimplified,
    type ExcalidrawAppStateLike,
    type ExcalidrawElementLike,
    type ExcalidrawFilesArg,
    type ExcalidrawModuleLike,
    type ExcalidrawSceneRaw,
    type ExcalidrawWindow,
  } from '../../lib/excalidraw/excalidraw-build';
  import type { Root } from 'react-dom/client';
  import { announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { copyText } from '../../lib/clipboard';
  import { filesForSave, releaseFiles, resolveFiles, sha256Hex } from './canvasFiles';
  import type { ExFile } from './canvasFileRefs';
  import { mergeExcalidrawRegeneration, type CanvasRegionBounds } from './canvasOps';

  interface Props {
    readonly?: boolean;
  }
  let { readonly = false }: Props = $props();

  // The scene THIS editor is mounted for. Captured once (the component is keyed by
  // currentId, so it remounts per scene). Saves target THIS id — never
  // canvas.currentId, which on a scene switch already points at the NEXT scene and
  // would write this Excalidraw doc into a Mermaid scene (corruption).
  const sceneId = canvas.currentId;
  const saveContext = canvas.saveContext;

  let host = $state<HTMLDivElement | null>(null);
  let root: Root | null = null;
  let excaliApi: ExcalidrawApi | null = null;
  let restore: ((els: ExcalidrawElementLike[], local: null) => ExcalidrawElementLike[]) | null = null;
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  let suppressTimer: ReturnType<typeof setTimeout> | null = null;
  let apiReady = $state(false);
  let mountPhase = $state<'loading' | 'ready' | 'error'>('loading');
  let mountError = $state<string | null>(null);
  let parseError = $state<string | null>(null);
  let rawSourceOpen = $state(false);
  let failedFileIds = $state.raw<string[]>([]);
  let retryingFiles = $state(false);
  let lastRawFiles: Record<string, ExFile> | null = null;
  let destroyed = false;
  let generating = $state(false);
  let suppressSave: false | 'load' | 'transient' = false;
  let deferredChange = false;
  let lastApplied = '';
  let pendingDoc: CanvasDoc | null = null;
  // Images out of the autosave body (canvasFiles.ts): file id → sha of every
  // image the server already holds (learned from loaded refs, or after a save
  // that carried it inline lands). Those autosave as refs, not base64.
  const knownFiles = new Map<string, string>();
  // This board's claim on the shared file cache; released on unmount so its
  // images don't outlive it (unless another open board uses them).
  const fileOwner = {};
  const inlineOf = new WeakMap<CanvasDoc, ExFile[]>();

  /** A scene-load fallback fired: tell the user once per scene (it used to
   *  be console-only, so a half-drawn board looked like a silent bug). */
  let layoutWarnedFor: string | null = null;
  function layoutProblem(what: string, err: unknown): void {
    // eslint-disable-next-line no-console
    console.error(`[canvas] ${what}:`, err);
    if (layoutWarnedFor === sceneId) return;
    layoutWarnedFor = sceneId;
    toasts.warn('Part of this drawing couldn’t be laid out', 'Showing it as saved — some shapes or labels may be out of place. Ask Otto to redraw it, or restore a previous version.');
  }

  function safeRestore(arr: ExcalidrawElementLike[]): ExcalidrawElementLike[] {
    if (!restore) return arr;
    try {
      return restore(arr, null);
    } catch (err) {
      layoutProblem('restoreElements failed', err);
      return arr;
    }
  }

  // Turn a stored / agent-written scene into valid Excalidraw elements.
  //   simplified (the agent's form, no internals) → BUILD it ourselves with
  //     controlled geometry + centred bound labels (never trusts the converter,
  //     which scattered labels to 0,0).
  //   full (re-loading a saved doc) → rescue any origin-collapsed labels + route
  //     id-only arrows, then restoreElements.
  function normalizeScene(raw: ExcalidrawSceneRaw | ExcalidrawElementLike[] | null): ExcalidrawElementLike[] {
    const els: ExcalidrawElementLike[] = Array.isArray(raw)
      ? raw
      : Array.isArray(raw?.elements)
        ? raw.elements
        : [];
    if (!els.length) return [];
    // Mixed: an Ask Otto turn rewrites the shapes in the simplified form while the
    // daemon merges the elements it set aside (images, freehand, lines, frames)
    // back in their FULL form — build the former, restore the latter.
    const isFull = (e: ExcalidrawElementLike) => Boolean(e && (e.versionNonce != null || e.seed != null));
    const full = els.filter(isFull);
    if (full.length && full.length < els.length) {
      try {
        return safeRestore([...routeArrows(full), ...buildExcalidrawElements(els.filter((e) => !isFull(e)))]);
      } catch (err) {
        layoutProblem('mixed scene build failed', err);
      }
    }
    if (isSimplified(els)) {
      try {
        return safeRestore(buildExcalidrawElements(els));
      } catch (err) {
        layoutProblem('buildExcalidrawElements failed', err);
      }
    }
    return safeRestore(routeArrows(els));
  }

  function handleFailedFiles(ids: string[]): void {
    if (!destroyed) failedFileIds = ids;
  }

  async function retryFailedImages(): Promise<void> {
    if (retryingFiles || !lastRawFiles || !failedFileIds.length) return;
    retryingFiles = true;
    try {
      const subset: Record<string, ExFile> = {};
      for (const id of failedFileIds) {
        if (lastRawFiles[id]) subset[id] = lastRawFiles[id];
      }
      await resolveFiles(subset, knownFiles, fileOwner, new Set(), {
        onBatch: (batch) => {
          if (excaliApi && !destroyed) applyResolvedFiles(batch);
        },
        onFailed: handleFailedFiles,
      });
    } finally {
      retryingFiles = false;
    }
  }

  // Load a source string into the live editor, replacing the scene + auto-fit.
  function loadScene(source: string): void {
    const ex = liveApi;
    if (!ex) return;
    const trimmed = (source ?? '').trim();
    let raw: ExcalidrawSceneRaw | null = null;
    if (trimmed) {
      const res = safeJsonParseResult<unknown>(trimmed);
      if (!res.ok) {
        parseError = `Malformed Excalidraw JSON: ${loadErrorText(res.error)}`;
        lastApplied = source;
        return;
      }
      const parsed = res.value;
      if (
        !parsed ||
        typeof parsed !== 'object' ||
        Array.isArray(parsed) ||
        ('elements' in parsed && !Array.isArray((parsed as { elements?: unknown }).elements))
      ) {
        parseError = 'Malformed Excalidraw scene: expected a JSON object with an elements array.';
        lastApplied = source;
        return;
      }
      raw = parsed as ExcalidrawSceneRaw;
    }
    parseError = null;
    const elements = normalizeScene(raw);
    suppressSave = 'load';
    try {
      // Re-register the scene's image files (kept across an Ask Otto turn) so
      // image elements never render as broken placeholders. Refs resolve via
      // the immutable file route; files the editor already holds aren't
      // fetched again.
      if (raw?.files && typeof raw.files === 'object') {
        lastRawFiles = raw.files as Record<string, ExFile>;
        const have = new Set(Object.keys(ex.getFiles?.() ?? {}));
        void resolveFiles(lastRawFiles, knownFiles, fileOwner, have, {
          onBatch: (batch) => {
            if (batch.length && liveApi === ex) ex.addFiles?.(batch);
          },
          onFailed: handleFailedFiles,
        });
      } else {
        failedFileIds = [];
      }
      ex.updateScene({ elements, appState: persistedAppState(raw) });
      if (elements.length) ex.scrollToContent(elements, { fitToContent: true, animate: false });
    } finally {
      if (suppressTimer) clearTimeout(suppressTimer);
      suppressTimer = setTimeout(() => {
        suppressTimer = null;
        suppressSave = false;
        if (typeof flushDeferredChange === 'function') flushDeferredChange();
      }, 160);
    }
    lastApplied = source;
  }

  // OT-34.24: track node IDs manually repositioned by the user so partial
  // regeneration preserves their coordinates and avoids overlaps.
  const manuallyMovedIds = new Set<string>();
  const knownNodePositions = new Map<string, { x: number; y: number }>();

  function recordElementPositions(elements: readonly ExcalidrawElementLike[], detectMoves: boolean): void {
    for (const raw of elements) {
      const el = raw as Record<string, unknown>;
      if (el.isDeleted === true || typeof el.id !== 'string') continue;
      const x = typeof el.x === 'number' ? el.x : null;
      const y = typeof el.y === 'number' ? el.y : null;
      if (x == null || y == null) continue;
      const cd = el.customData as Record<string, unknown> | undefined;
      if (cd?.manuallyPositioned === true) manuallyMovedIds.add(el.id);
      const prev = knownNodePositions.get(el.id);
      if (detectMoves && prev && (Math.abs(prev.x - x) > 1 || Math.abs(prev.y - y) > 1)) {
        manuallyMovedIds.add(el.id);
      }
      knownNodePositions.set(el.id, { x, y });
    }
  }

  /** Ask the agent to edit this scene's canvas.json. The server commits it +
   *  streams the edit over canvas_updated; the source effect reloads it. A
   *  stopped turn, or one that kept a save made while it ran, reloads that
   *  stored document and does not offer to draw over it. */
  export async function generate(prompt: string): Promise<boolean> {
    const p = prompt.trim();
    if (!p || generating) return false;
    generating = true;
    const preGenSource = canvas.source ?? '';
    const pinnedSnapshot = [...manuallyMovedIds];
    try {
      const res = await canvas.assist(p);
      // Read before finishAssistTurn: Undo must not restore the pre-turn board.
      const kept = canvas.assistKeptSaved(res.note, sceneId);
      // A stop's body is the scene as read at stop time. Reload the stored
      // scene instead, so a save that landed after that read is the one shown.
      if ((res.note ?? '').startsWith('Stopped')) {
        if (sceneId) await canvas.reloadAfterStop(sceneId);
        if (canvas.currentId !== sceneId || canvas.saveContext !== saveContext) {
          toasts.info('Saved changes kept', 'The scene you asked from still has your saved edits.');
        } else toasts.info('Saved changes kept', res.note || 'Your edits stay on the board.');
        return true;
      }
      const doc = docFromAssist(res, 'excalidraw');
      const src = doc?.source ?? '';
      if (!src) {
        if (kept) toasts.info('Saved changes kept', 'Your edits stay on the board. A drawing that was only previewed is dropped.');
        else toasts.info('Nothing to draw', res.note || 'The agent did not return a diagram.');
        return false;
      }
      // Bound to THIS editor's scene: a switch during the (long) agent turn
      // must not pour the result into the newly-open scene.
      if (canvas.currentId !== sceneId || canvas.saveContext !== saveContext) {
        if (kept) toasts.info('Saved changes kept', 'The scene you asked from still has your saved edits.');
        else toasts.success('Ask Otto finished', 'The drawing was saved to the scene you asked from.');
        return true;
      }
      // OT-34.24: preserve manually positioned nodes across partial regeneration
      // and shift colliding newly generated nodes cleanly before persisting.
      let mergedDoc = doc!;
      if (!kept && pinnedSnapshot.length > 0 && preGenSource) {
        const { source: mergedSrc, merge } = mergeExcalidrawRegeneration(preGenSource, src, pinnedSnapshot);
        if (merge.preservedIds.length > 0 && mergedSrc !== src) {
          mergedDoc = { ...mergedDoc, source: mergedSrc };
          if (sceneId) void canvas.persistDoc(sceneId, mergedDoc, saveContext);
        }
      }
      // ingestDoc drops a source that is not the document saved during this turn.
      const applied = canvas.ingestDoc(mergedDoc, sceneId);
      if (kept) toasts.info('Saved changes kept', res.note || 'Your edits stay on the board.');
      else if (applied) toastAgentEdit(sceneId, 'Otto edited the canvas', res.note || 'Diagram updated.');
      void canvas.refreshSession();
      return true;
    } catch (e) {
      toastError('Couldn’t ask Otto', e);
      return false;
    } finally {
      canvas.finishAssistTurn(sceneId);
      generating = false;
    }
  }
  export function isGenerating(): boolean {
    return generating;
  }

  /** OT-34.25: Return the bounding box & element IDs of the active selection. */
  export function getSelectedRegion(): { bounds: CanvasRegionBounds; nodeIds: string[] } | null {
    if (!excaliApi) return null;
    const appState = excaliApi.getAppState?.() as Record<string, unknown> | undefined;
    const selectedMap = (appState?.selectedElementIds ?? {}) as Record<string, boolean>;
    const elements = excaliApi.getSceneElements();
    const picked = elements.filter((raw) => {
      const el = raw as Record<string, unknown>;
      return el.isDeleted !== true && typeof el.id === 'string' && selectedMap[el.id];
    });
    if (picked.length === 0) return null;
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    const nodeIds: string[] = [];
    for (const raw of picked) {
      const el = raw as Record<string, unknown>;
      const x = Number(el.x ?? 0);
      const y = Number(el.y ?? 0);
      const w = Math.max(1, Number(el.width ?? 120));
      const h = Math.max(1, Number(el.height ?? 60));
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x + w > maxX) maxX = x + w;
      if (y + h > maxY) maxY = y + h;
      if (typeof el.id === 'string') nodeIds.push(el.id);
    }
    if (!Number.isFinite(minX)) return null;
    return {
      bounds: {
        x: Math.round(minX),
        y: Math.round(minY),
        width: Math.max(1, Math.round(maxX - minX)),
        height: Math.max(1, Math.round(maxY - minY)),
      },
      nodeIds,
    };
  }

  /** OT-34.25: Pan & highlight the target region when reopening a region deep link. */
  export function focusRegion(region: CanvasRegionBounds): void {
    if (!excaliApi) return;
    const elements = excaliApi.getSceneElements();
    const inside = elements.filter((raw) => {
      const el = raw as Record<string, unknown>;
      if (el.isDeleted === true || typeof el.id !== 'string') return false;
      const x = Number(el.x ?? 0);
      const y = Number(el.y ?? 0);
      const w = Number(el.width ?? 0);
      const h = Number(el.height ?? 0);
      return x < region.x + region.width && x + w > region.x && y < region.y + region.height && y + h > region.y;
    });
    const apiAny = excaliApi as unknown as { scrollToContent?: (targets?: unknown, opts?: Record<string, unknown>) => void };
    if (inside.length > 0 && typeof apiAny.scrollToContent === 'function') {
      apiAny.scrollToContent(inside, { fitToContent: true, animate: true });
    } else {
      excaliApi.updateScene({
        appState: {
          scrollX: -(region.x - 80),
          scrollY: -(region.y - 80),
        } as unknown as ExcalidrawAppStateLike,
      });
    }
  }

  // Keep mounted Excalidraw in sync when the user switches light/dark scheme.
  $effect(() => {
    const theme = ui.resolvedScheme;
    const api = excaliApi;
    if (!apiReady || !api) return;
    untrack(() => {
      if (api.getAppState?.()?.theme === theme) return;
      suppressSave = 'transient';
      try {
        api.updateScene({ appState: { theme } });
      } finally {
        if (suppressTimer) clearTimeout(suppressTimer);
        suppressTimer = setTimeout(() => {
          suppressTimer = null;
          suppressSave = false;
          flushDeferredChange();
        }, 160);
      }
    });
  });

  // source → board: reload when the source changes from the store (agent edit /
  // live / generate). Skips our own just-saved source (lastApplied).
  $effect(() => {
    const src = canvas.source ?? '';
    if (src !== lastApplied) loadScene(src);
  });

  // live agent edits → store (the source effect above does the reload).
  // Tracks ONLY the bus tick; the store consumes each push once, so a save
  // (dirty → false) can no longer re-apply a stale push (r3-02-01).
  $effect(() => {
    const t = canvasDocBus.tick;
    untrack(() => canvas.ingestPush(t, canvasDocBus.sceneId, canvasDocBus.doc));
  });

  function snapshotDoc(): CanvasDoc | null {
    if (!excaliApi) return null;
    const appState = excaliApi.getAppState();
    // Images the server holds go as refs — the stringify (and the PUT) stay
    // small however big the pasted screenshots are.
    const elements = excaliApi.getSceneElements();
    // Elements too: an image whose file failed to load keeps its ref.
    const { files, inline } = filesForSave((excaliApi.getFiles?.() ?? {}) as Record<string, ExFile>, knownFiles, elements);
    const doc: CanvasDoc = {
      type: 'otto-canvas', version: 1, format: 'excalidraw',
      ...(manuallyMovedIds.size > 0 ? { manual_positions: [...manuallyMovedIds] } : {}),
      source: JSON.stringify({
        type: 'excalidraw', version: 2, source: 'otto',
        elements,
        appState: { viewBackgroundColor: appState.viewBackgroundColor, gridSize: appState.gridSize ?? 20, gridModeEnabled: appState.gridModeEnabled ?? false },
        files,
      }),
    } as CanvasDoc;
    if (inline.length) inlineOf.set(doc, inline);
    return doc;
  }

  /** After `doc` landed: the server now holds its inline images — learn
   *  their content address so later autosaves send refs. */
  function learnSaved(doc: CanvasDoc): void {
    const inline = inlineOf.get(doc);
    if (!inline) return;
    inlineOf.delete(doc);
    for (const f of inline) {
      void sha256Hex(f.dataURL)
        .then((sha) => knownFiles.set(f.id, sha))
        .catch(() => {});
    }
  }

  // Excalidraw fires onChange on every drag frame, scroll, zoom and selection.
  // Serializing the whole scene (base64 files included) per call cost ~1.5 ms
  // and a MB of garbage per frame. Instead: a cheap fingerprint (element
  // version sum + file count + persisted background/grid) drops no-op changes, and the
  // snapshot is taken once, when the 700 ms save timer fires (or on unmount).
  let sceneVersionOf: ((els: readonly ExcalidrawElementLike[]) => number) | null = null;
  let lastFingerprint: string | null = null;
  let changePending = false;

  function flushDeferredChange(): void {
    if (!deferredChange || destroyed || !excaliApi) return;
    deferredChange = false;
    onSceneChange(excaliApi.getSceneElements(), excaliApi.getAppState(), excaliApi.getFiles?.() ?? {});
  }

  function onSceneChange(
    elements: readonly ExcalidrawElementLike[],
    appState: ExcalidrawAppStateLike,
    files: ExcalidrawFilesArg,
  ): void {
    const newFilesCount = files ? Object.keys(files).filter((id) => !knownFiles.has(id)).length : 0;
    const fp = sceneVersionOf
      ? `${sceneVersionOf(elements)}:${newFilesCount}:${appState?.viewBackgroundColor ?? ''}:${appState?.gridSize ?? 20}:${appState?.gridModeEnabled ?? false}`
      : null;
    const unchanged = fp !== null && fp === lastFingerprint;
    const baseline = lastFingerprint === null && fp !== null;
    if (suppressSave) {
      if (suppressSave === 'load' || baseline) {
        lastFingerprint = fp;
        recordElementPositions(elements, false);
      } else if (!unchanged && !readonly && canvas.saveContext === saveContext && sceneId) {
        // User edit landed during a transient image/theme suppression window:
        // do not advance lastFingerprint so it is staged once suppression lifts.
        deferredChange = true;
      }
      return;
    }
    lastFingerprint = fp;
    // The mount's first report only sets the baseline; a scroll, zoom or selection is not an edit.
    if (baseline) {
      recordElementPositions(elements, false);
      return;
    }
    if (unchanged) return;
    recordElementPositions(elements, true);
    if (canvas.saveContext !== saveContext || readonly || !sceneId) return;
    changePending = true;
    if (canvas.currentId === sceneId) canvas.dirty = true; // unsaved, before the snapshot
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = null;
      if (commitPending()) void saveNow();
    }, 700);
  }

  /** Snapshot + stage the pending change; false when there is nothing new. */
  function commitPending(): boolean {
    if (!changePending || !sceneId) return false;
    changePending = false;
    if (canvas.saveContext !== saveContext) return false;
    const doc = snapshotDoc();
    if (!doc || doc.source === pendingDoc?.source) return false;
    pendingDoc = doc;
    canvas.stageDoc(sceneId, doc, saveContext);
    return true;
  }

  async function saveNow(): Promise<void> {
    const doc = pendingDoc;
    if (!doc || !sceneId) return;
    try {
      if (await canvas.persistDoc(sceneId, doc, saveContext)) learnSaved(doc);
      // Newer local drawing wins over the response to an older snapshot.
      if (!destroyed && canvas.saveContext === saveContext && canvas.currentId === sceneId && pendingDoc === doc) {
        lastApplied = doc.source ?? '';
        canvas.source = lastApplied;
      }
    } catch (e) {
      toastError('Couldn’t save the canvas', e);
    }
  }

  // Excalidraw accepts a Promise here: the elements are ready at once and the
  // image refs resolve (one immutable fetch each, HTTP-cached on reopen)
  // before the first paint, so files are part of the baseline, not an edit.
  function persistedAppState(raw: { appState?: { viewBackgroundColor?: string; gridSize?: number | null; gridModeEnabled?: boolean } } | null) {
    return {
      viewBackgroundColor: raw?.appState?.viewBackgroundColor ?? '#ffffff',
      // Current Excalidraw stores the enabled flag separately from its numeric
      // spacing; older Otto documents used null for the disabled default.
      gridSize: raw?.appState?.gridSize ?? 20,
      gridModeEnabled: raw?.appState?.gridModeEnabled ?? false,
    };
  }

  let pendingInitialFiles: Promise<ExFile[]> | null = null;

  function applyResolvedFiles(files: ExFile[]): void {
    const ex = excaliApi;
    if (!ex || destroyed || !files.length) return;
    suppressSave = 'transient';
    try {
      ex.addFiles?.(files);
    } finally {
      if (suppressTimer) clearTimeout(suppressTimer);
      suppressTimer = setTimeout(() => {
        suppressTimer = null;
        suppressSave = false;
        flushDeferredChange();
      }, 160);
    }
  }

  function initialData() {
    const trimmed = (canvas.source ?? '').trim();
    let raw: ExcalidrawSceneRaw | null = null;
    if (trimmed) {
      const res = safeJsonParseResult<unknown>(trimmed);
      if (!res.ok) {
        parseError = `Malformed Excalidraw JSON: ${loadErrorText(res.error)}`;
        lastApplied = canvas.source ?? '';
        pendingInitialFiles = null;
        return { elements: [], appState: persistedAppState(null), scrollToContent: false };
      }
      const parsed = res.value;
      if (
        !parsed ||
        typeof parsed !== 'object' ||
        Array.isArray(parsed) ||
        ('elements' in parsed && !Array.isArray((parsed as { elements?: unknown }).elements))
      ) {
        parseError = 'Malformed Excalidraw scene: expected a JSON object with an elements array.';
        lastApplied = canvas.source ?? '';
        pendingInitialFiles = null;
        return { elements: [], appState: persistedAppState(null), scrollToContent: false };
      }
      raw = parsed as ExcalidrawSceneRaw;
    }
    parseError = null;
    const elements = normalizeScene(raw);
    lastApplied = canvas.source ?? '';
    // Stream embedded image files via addFiles in bounded waves so early images
    // register right away and slow fetches don't block the board.
    if (raw?.files && typeof raw.files === 'object' && Object.keys(raw.files).length > 0) {
      lastRawFiles = raw.files as Record<string, ExFile>;
      pendingInitialFiles = resolveFiles(lastRawFiles, knownFiles, fileOwner, new Set(), {
        onBatch: (batch) => {
          if (excaliApi && !destroyed) applyResolvedFiles(batch);
        },
        onFailed: handleFailedFiles,
      });
    } else {
      pendingInitialFiles = null;
      failedFileIds = [];
    }
    return {
      elements,
      appState: persistedAppState(raw),
      scrollToContent: elements.length > 0,
    };
  }

  async function mountExcalidraw(): Promise<void> {
    mountPhase = 'loading';
    mountError = null;
    try {
      const w = window as ExcalidrawWindow;
      if (!w.EXCALIDRAW_ASSET_PATH) {
        // Fonts are served by Otto (vite.config.ts `excalidrawFonts`), not a CDN.
        w.EXCALIDRAW_ASSET_PATH = `${import.meta.env.BASE_URL}assets/excalidraw/`;
      }
      const [React, { createRoot }, Ex] = await Promise.all([
        import('react'),
        import('react-dom/client'),
        import('@excalidraw/excalidraw'),
        import('@excalidraw/excalidraw/index.css'),
      ]);
      const exMod = Ex as unknown as ExcalidrawModuleLike;
      restore = exMod.restoreElements ?? null;
      sceneVersionOf = exMod.getSceneVersion ?? null;
      if (destroyed || !host) return;
      root?.unmount();
      root = createRoot(host);
      const init = initialData();
      root.render(
        React.createElement(Ex.Excalidraw, {
          excalidrawAPI: (a: unknown) => {
            const api = (a as ExcalidrawApi | null) ?? null;
            excaliApi = api;
            liveApi = api;
            apiReady = !!api;
            if (api && pendingInitialFiles) {
              pendingInitialFiles = null;
            }
          },
          initialData: init as never,
          onChange: onSceneChange as never,
          theme: ui.resolvedScheme,
          name: canvas.scene?.title ?? 'Canvas',
          viewModeEnabled: readonly,
          UIOptions: { canvasActions: { loadScene: false } },
        }),
      );
      mountPhase = 'ready';
    } catch (e) {
      if (!destroyed) {
        mountError = loadErrorText(e);
        mountPhase = 'error';
      }
    }
  }

  onMount(() => {
    void mountExcalidraw();
  });

  onDestroy(() => {
    destroyed = true;
    if (suppressTimer) {
      clearTimeout(suppressTimer);
      suppressTimer = null;
    }
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
      // The last edit is staged here (the timer that would have done it is gone).
      commitPending();
      void saveNow();
    }
    try {
      root?.unmount();
    } catch {
      /* ignore */
    }
    root = null;
    if (liveApi === excaliApi) liveApi = null;
    excaliApi = null;
    releaseFiles(fileOwner);
  });
</script>

<div class="excali-wrap">
  {#if parseError}
    <div class="excali-banner err" use:announceShown={{ text: parseError, assertive: true }} data-testid="excalidraw-parse-error">
      <span>{parseError}</span>
      <button type="button" class="btn small" onclick={() => (rawSourceOpen = true)}>View source</button>
    </div>
  {:else if failedFileIds.length > 0}
    <div class="excali-banner warn" data-testid="excalidraw-files-error">
      <LoadState
        what="board images"
        variant="compact"
        loading={retryingFiles}
        error={`${failedFileIds.length} board ${failedFileIds.length === 1 ? 'image' : 'images'} couldn’t load.`}
        empty
        onretry={() => void retryFailedImages()}
      />
    </div>
  {/if}
  {#if mountPhase !== 'ready'}
    <div class="excali-state">
      <LoadState
        what="Excalidraw board"
        variant="page"
        loading={mountPhase === 'loading'}
        error={mountError}
        empty
        onretry={() => void mountExcalidraw()}
      />
    </div>
  {/if}
  <div class="excali" bind:this={host}></div>
</div>

{#if rawSourceOpen}
  <Modal title="Raw Excalidraw source" width={680} onclose={() => (rawSourceOpen = false)}>
    <pre class="raw-src">{canvas.source ?? ''}</pre>
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => void copyText(canvas.source ?? '').then((ok) => ok && toasts.success('Copied raw source'))}>Copy source</button>
      <button type="button" class="btn primary" onclick={() => (rawSourceOpen = false)}>Close</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .excali-wrap {
    width: 100%;
    height: 100%;
    min-height: 0;
    position: relative;
    display: flex;
    flex-direction: column;
  }
  .excali-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 6px 12px;
    font-size: var(--fs-s);
    border-block-end: 1px solid var(--border);
  }
  .excali-banner.err {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .excali-banner.warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .excali-state {
    position: absolute;
    inset: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--bg);
  }
  .excali {
    flex: 1 1 auto;
    width: 100%;
    min-height: 0;
    position: relative;
  }
  .excali :global(.excalidraw) {
    height: 100%;
  }
  .raw-src {
    margin: 0;
    max-height: 55vh;
    overflow: auto;
    padding: 10px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    word-break: break-word;
  }
</style>
