<script module lang="ts">
  // The currently-mounted canvas, held at MODULE scope (only one is open) so an
  // in-flight generate() survives a brief remount.
  let liveId: string | null = null;
</script>

<script lang="ts">
  // The D2 canvas: a live preview of the scene's `.d2` SOURCE PLUS a full editor.
  // Modeled 1:1 on MermaidCanvas.svelte (same pan/zoom surface, zoombar, code
  // pane, live canvasDocBus effect, save guard against scene switches) — the
  // only real differences are the renderer (renderD2, WASM/lazy-loaded) and a
  // Sketch-mode pill whose state rides along in the doc as `sketch`. You edit
  // the diagram three ways, all writing the SAME `canvas.d2` file: (1) the agent
  // via "Ask Otto", (2) directly in the Code panel, (3) — nothing is converted to
  // Mermaid/Excalidraw; this stays D2. Pan/zoom the preview.
  import { PAN_LABEL } from '../../lib/canvas/panKeys';
  import { CANVAS_PAN_HELP, PanZoom, type Transform } from '../../lib/canvas/pointerZoom';
  import { toastAgentEdit } from './agentUndo';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { announce } from '../../lib/announce.svelte';
  import { onMount, onDestroy, tick, untrack } from 'svelte';
  import { canvas } from '../../lib/stores/canvas.svelte';
  import { canvasDocBus } from '../../lib/events.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { renderD2 } from './d2';
  import { svgToPngDownload } from './export';
  import { copyText } from '../../lib/clipboard';
  import type { CanvasDoc, CanvasFormat } from '../../lib/canvas/types';
  import { docFromAssist } from './assistDoc';
  import { previewD2Changes } from './canvasOps';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import CodeEditor from '../../lib/components/CodeEditor.svelte';

  interface Props {
    readonly?: boolean;
  }
  let { readonly = false }: Props = $props();

  // The scene THIS editor is mounted for — saves target THIS id, never
  // canvas.currentId (which on a scene switch already points at the next scene).
  const sceneId = canvas.currentId;
  const saveContext = canvas.saveContext;

  let surface = $state<HTMLDivElement | null>(null);
  let content = $state<HTMLDivElement | null>(null);
  let svgHtml = $state('');
  let renderError = $state('');
  let renderErrorKind = $state<'startup' | 'compile' | null>(null);
  let notD2 = $state(false);
  let generating = $state(false);
  let exportingPng = $state(false);
  let codeOpen = $state(false);
  // OT-34.23: stage & preview D2 edits before replacing the scene source.
  let previewBeforeReplace = $state(true);
  let stagedD2 = $state<string | null>(null);
  const d2Preview = $derived(
    stagedD2 !== null ? previewD2Changes(1, canvas.source ?? '', stagedD2) : null,
  );
  // Seeded synchronously (not in onMount) — canvas.rawDoc is already populated
  // by the store's open() before this component mounts, and the render $effect
  // below must see the right value on its very first run.
  let sketch = $state((canvas.rawDoc as CanvasDoc | null)?.sketch ?? false);

  // Pan/zoom transform (driven by PanZoom — pointerZoom.ts).
  let view = $state<Transform>({ scale: 1, tx: 0, ty: 0 });
  let userAdjusted = false;
  let dragging = $state(false);
  const pz = new PanZoom({
    surface: () => surface,
    get: () => view,
    set: (t) => (view = t),
    adjusted: () => userAdjusted,
    setAdjusted: (on) => (userAdjusted = on),
    onDragging: (on) => (dragging = on),
  });
  let renderToken = 0;
  let lastRendered = '';
  let lastRenderedSketch = false;
  let lastRenderedDark = false;

  // The agent + the user share ONE file. Save the edited D2 SOURCE (+ the sketch
  // toggle, which rides along in the doc) to THIS scene (guarded: if the scene
  // switched, drop the stale save).
  async function saveD2(value: string): Promise<void> {
    if (canvas.saveContext !== saveContext || canvas.currentId !== sceneId || !sceneId) return;
    const doc: CanvasDoc = { type: 'otto-canvas', version: 1, format: 'd2' as CanvasFormat, source: value, sketch };
    canvas.source = value; // drives the live preview re-render
    canvas.rawDoc = doc;
    try {
      await canvas.persistDoc(sceneId, doc, saveContext);
    } catch (e) {
      if (canvas.currentId === sceneId)
        toastError('Couldn’t save the canvas', e);
    }
  }
  let codeTimer: ReturnType<typeof setTimeout> | null = null;
  /** The code-pane text a pending debounce has not saved yet. */
  let pendingCode: string | null = null;
  function onCode(value: string): void {
    if (canvas.saveContext !== saveContext) return;
    if (previewBeforeReplace) {
      stagedD2 = value === (canvas.source ?? '') ? null : value;
      void renderNow(value);
      return;
    }
    if (codeTimer) clearTimeout(codeTimer);
    pendingCode = value;
    // Unsaved typing wins over live agent pushes (ingestDoc skips while dirty).
    if (sceneId) canvas.stageDoc(sceneId, { type: 'otto-canvas', version: 1, format: 'd2', source: value, sketch }, saveContext);
    codeTimer = setTimeout(() => {
      codeTimer = null;
      pendingCode = null;
      void saveD2(value);
    }, 500);
  }
  function applyStagedD2(): void {
    if (stagedD2 === null) return;
    const next = stagedD2;
    stagedD2 = null;
    void saveD2(next);
  }
  function cancelStagedD2(): void {
    stagedD2 = null;
    void renderNow(canvas.source ?? '');
  }
  /** Unmount (scene switch / navigation) inside the debounce window: PUT the
   *  last typed text straight to THIS scene — `saveD2` would drop it, since
   *  currentId already points at the next scene. */
  function flushPendingCode(): void {
    if (codeTimer) clearTimeout(codeTimer);
    codeTimer = null;
    if (pendingCode === null || !sceneId) return;
    const doc: CanvasDoc = { type: 'otto-canvas', version: 1, format: 'd2' as CanvasFormat, source: pendingCode, sketch };
    pendingCode = null;
    void canvas.persistDoc(sceneId, doc, saveContext).catch((e: unknown) =>
      toastError('Couldn’t save the canvas', e),
    );
  }
  function toggleSketch(): void {
    sketch = !sketch;
    if (codeTimer) {
      clearTimeout(codeTimer);
      codeTimer = null;
    }
    const src = pendingCode ?? canvas.source ?? '';
    pendingCode = null;
    void saveD2(src);
  }

  /** Render the current source to SVG (D2 WASM) and auto-fit. */
  async function renderNow(src: string): Promise<void> {
    const token = ++renderToken;
    const text = (src ?? '').trim();
    if (!text) {
      svgHtml = '';
      renderError = '';
      renderErrorKind = null;
      notD2 = false;
      lastRendered = '';
      return;
    }
    // Guard: a scene whose source is Excalidraw JSON (e.g. mislabelled) is not
    // D2 — show a clear message instead of a raw D2 parse error.
    if (text.startsWith('{') && /"(type|elements)"\s*:/.test(text.slice(0, 80))) {
      notD2 = true;
      svgHtml = '';
      renderError = '';
      renderErrorKind = null;
      return;
    }
    notD2 = false;
    const dark = ui.resolvedScheme === 'dark';
    if (text === lastRendered && sketch === lastRenderedSketch && dark === lastRenderedDark) {
      // Undo back to the last valid diagram hits cache: clear any prior syntax error.
      renderError = '';
      renderErrorKind = null;
      return;
    }
    const out = await renderD2(`cv-${sceneId ?? 'x'}-${token}`, text, { sketch, dark, isStale: () => token !== renderToken });
    if (token !== renderToken) return; // superseded
    if (out.error || !out.svg) {
      renderError = out.error || 'Couldn’t render the diagram';
      renderErrorKind = out.errorKind ?? 'compile';
      announce(`Diagram error: ${renderError}`);
      return; // keep the last good SVG on screen
    }
    renderError = '';
    renderErrorKind = null;
    lastRendered = text;
    lastRenderedSketch = sketch;
    lastRenderedDark = dark;
    svgHtml = out.svg;
    await tick();
    pz.sizeSvg(content);
  }

  export function fitView(): void {
    pz.fitView();
  }

  let exportSeq = 0;
  function fileBase(): string {
    return (canvas.scene?.title ?? 'canvas').replace(/[^\w.-]+/g, '-');
  }
  /** Exports always use the LIGHT theme: a downloaded diagram lands in docs
   *  and slides (the PNG gets a white backing), whatever the app scheme. */
  async function exportSvg(): Promise<SVGSVGElement | null> {
    const src = (pendingCode ?? canvas.source ?? '').trim();
    if (!src) return null;
    let markup: string | undefined;
    if (!lastRenderedDark && svgHtml && src === lastRendered && sketch === lastRenderedSketch) {
      markup = svgHtml;
    } else {
      const out = await renderD2(`cv-export-${sceneId ?? 'x'}-${++exportSeq}`, src, { sketch, dark: false });
      if (!out.svg) {
        toasts.error('Couldn’t export the diagram', out.error || 'Diagram error');
        return null;
      }
      markup = out.svg;
    }
    const parsed = new DOMParser().parseFromString(markup, 'image/svg+xml');
    return parsed.querySelector('svg');
  }
  async function downloadSvg(): Promise<void> {
    const svg = await exportSvg();
    if (!svg) return;
    downloadBlob(new Blob([new XMLSerializer().serializeToString(svg)], { type: 'image/svg+xml' }), `${fileBase()}.svg`);
  }
  function retryRender(): void {
    lastRendered = '';
    renderError = '';
    renderErrorKind = null;
    void renderNow(stagedD2 ?? pendingCode ?? canvas.source ?? '');
  }

  async function downloadPng(): Promise<void> {
    if (exportingPng) return;
    const svg = await exportSvg();
    if (!svg) return;
    exportingPng = true;
    try {
      const res = await svgToPngDownload(svg, `${fileBase()}.png`);
      if (res?.scaledDown) {
        toasts.info('Exported scaled PNG', `Capped to ${res.width}×${res.height} px to stay within raster limits.`);
      }
    } catch (e) {
      toastError('Couldn’t export PNG', e);
    } finally {
      exportingPng = false;
    }
  }
  async function copySource(): Promise<void> {
    const ok = await copyText(pendingCode ?? canvas.source ?? '');
    if (ok) toasts.success('Copied', 'D2 source copied to clipboard.');
    else toasts.error('Couldn’t copy', 'Select the text and copy it manually.');
  }

  /** Ask the agent to edit this scene's .d2 source. */
  export async function generate(prompt: string): Promise<boolean> {
    const p = prompt.trim();
    if (!p || generating) return false;
    generating = true;
    userAdjusted = false;
    // The result belongs to THIS scene even if the user switches away while
    // the agent works (the server commits it there).
    const sceneId = canvas.currentId;
    const saveContext = canvas.saveContext;
    canvas.pushConvo('user', p, sceneId);
    try {
      const res = await canvas.assist(p, 'flow');
      // Read before finishAssistTurn: a stop or a save during the turn must not
      // offer Undo back to the pre-turn diagram.
      const kept = canvas.assistKeptSaved(res.note, sceneId);
      // A stop's body is the scene as read at stop time. Reload the stored
      // scene instead, so a save that landed after that read is the one shown.
      if ((res.note ?? '').startsWith('Stopped')) {
        if (sceneId) await canvas.reloadAfterStop(sceneId);
        canvas.pushConvo('assistant', res.note || 'Saved changes stay on the board.', sceneId);
        if (canvas.currentId !== sceneId || canvas.saveContext !== saveContext) {
          toasts.info('Saved changes kept', 'The scene you asked from still has your saved edits.');
        } else toasts.info('Saved changes kept', res.note || 'Your edits stay on the board.');
        return true;
      }
      const doc = docFromAssist(res, 'd2', sketch);
      const src = doc?.source ?? '';
      if (!src.trim()) {
        canvas.pushConvo('assistant', res.note || 'No diagram was produced.', sceneId);
        if (kept) toasts.info('Saved changes kept', 'Your edits stay on the board.');
        else toasts.info('Nothing to draw', res.note || 'The agent did not return a diagram.');
        return false;
      }
      if (canvas.currentId !== sceneId || canvas.saveContext !== saveContext) {
        if (kept) toasts.info('Saved changes kept', 'The scene you asked from still has your saved edits.');
        else toasts.success('Ask Otto finished', 'The diagram was saved to the scene you asked from.');
        return true;
      }
      // ingestDoc drops a source that is not the document saved during this turn.
      const applied = canvas.ingestDoc(doc!, sceneId);
      canvas.pushConvo('assistant', res.note || (kept ? 'Saved changes stay on the board.' : 'Updated the canvas.'), sceneId);
      if (kept) toasts.info('Saved changes kept', res.note || 'Your edits stay on the board.');
      else if (applied) toastAgentEdit(sceneId, 'Otto edited the diagram', res.note || 'Diagram updated.');
      void canvas.refreshSession();
      return true;
    } catch (e) {
      canvas.pushConvo('assistant', `Failed: ${loadErrorText(e)}`, sceneId);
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

  // Live edits: translate the canvas_updated push into the store (+ pick up a
  // sketch-flag change made by the agent, e.g. a follow-up "sketchier" request).
  // Tracks ONLY the bus tick; the store consumes each push once (r3-02-01).
  $effect(() => {
    const t = canvasDocBus.tick;
    untrack(() => {
      const doc = canvasDocBus.doc as CanvasDoc | null;
      if (canvas.ingestPush(t, canvasDocBus.sceneId, doc) && typeof doc?.sketch === 'boolean') sketch = doc.sketch;
    });
  });

  // Render whenever the active preview/saved source, sketch toggle, or app theme changes.
  $effect(() => {
    const src = stagedD2 ?? canvas.source; // dependency (OT-34.23: keep staged preview in sync across theme/sketch changes)
    const _sk = sketch; // dependency
    const _scheme = ui.resolvedScheme; // dependency
    void renderNow(src ?? '');
  });

  onMount(() => {
    liveId = canvas.currentId;
    // Opening Code or resizing a split pane changes the preview's viewport.
    // Keep the automatic fit until the user deliberately pans or zooms.
    let rafId = 0;
    const observer = new ResizeObserver(() => {
      if (rafId) return;
      rafId = requestAnimationFrame(() => { rafId = 0; if (!userAdjusted && svgHtml) pz.fit(); });
    });
    if (surface) observer.observe(surface);
    return () => { if (rafId) cancelAnimationFrame(rafId); observer.disconnect(); };
  });
  onDestroy(() => {
    ++renderToken;
    flushPendingCode();
    if (liveId === canvas.currentId) liveId = null;
  });
</script>

<div class="board">
  <div class="lanes">
    {#if codeOpen && !readonly}
      <section class="code-pane" aria-label="D2 source">
        <div class="code-head">
          <span><Icon name="layers" size={13} /> D2 source</span>
          <label class="preview-chk" title="Preview diagram changes before replacing the saved D2 source">
            <input type="checkbox" bind:checked={previewBeforeReplace} data-testid="d2-preview-mode" />
            <span>Preview first</span>
          </label>
        </div>
        {#if d2Preview?.hasChanges}
          <div class="d2-stage-bar" data-testid="d2-change-preview">
            <div class="d2-stage-meta">
              <strong>Previewing changes</strong>
              <span class="mono">
                +{d2Preview.addedNodes.length} / −{d2Preview.removedNodes.length} nodes ·
                {d2Preview.lineChanges.length} {d2Preview.lineChanges.length === 1 ? 'line' : 'lines'}
              </span>
              {#each d2Preview.warnings as w (w)}
                <span class="d2-warn"><Icon name="warning" size={12} /> {w}</span>
              {/each}
            </div>
            <div class="d2-stage-acts">
              <button type="button" class="btn small ghost" onclick={cancelStagedD2} data-testid="d2-cancel-preview">Cancel</button>
              <button type="button" class="btn small primary" disabled={!d2Preview.balancedBraces} onclick={applyStagedD2} data-testid="d2-apply-preview">Replace source</button>
            </div>
          </div>
        {/if}
        <div class="code-body">
          <CodeEditor
            path="canvas.d2"
            root=""
            content={stagedD2 ?? canvas.source ?? ''}
            readOnly={false}
            completionSource={() => null}
            onchange={onCode}
          />
        </div>
      </section>
    {/if}

    <div class="preview-wrap">
      <!-- A focusable application surface: arrow keys pan it (panKeys.ts); pz.attach wires tabIndex + listeners. -->
      <div
        class="surface"
        class:grabbing={dragging}
        role="application"
        aria-label={PAN_LABEL}
        title={CANVAS_PAN_HELP}
        bind:this={surface}
        {@attach (el) => pz.attach(el)}
      >
        {#if svgHtml}
          <div
            class="content"
            bind:this={content}
            style="transform: translate({view.tx}px, {view.ty}px) scale({view.scale}); transform-origin: 0 0;"
          >
            <!-- eslint-disable-next-line svelte/no-at-html-tags -->
            {@html svgHtml}
          </div>
        {:else if notD2}
          <div class="empty">
            <EmptyState icon="shapes" title="This canvas holds Excalidraw content" body="It’s labeled D2 but contains an Excalidraw scene. Create a new Excalidraw canvas to edit those shapes." />
          </div>
        {:else if !renderError}
          <div class="empty">
            <EmptyState icon="layers" title="D2 diagram" body="Describe it in Ask Otto, or open Code to edit the D2 yourself — both write the same diagram and render here live." />
          </div>
        {/if}

        {#if renderError}
          {#if renderErrorKind === 'startup'}
            <div class="err"><LoadState what="the D2 renderer" variant="compact" error={renderError} empty onretry={retryRender} /></div>
          {:else}
            <div class="err">
              <Icon name="x" size={14} /> Diagram error: {renderError}
            </div>
          {/if}
        {/if}
      </div>

      <div class="mode-bar">
        <span class="mode-chip"><Icon name="layers" size={12} /> D2{#if readonly} · Preview{/if}</span>
        {#if !readonly}
          <button
            class="sketch-toggle"
            class:on={sketch}
            aria-pressed={sketch}
            onclick={toggleSketch}
            title="Hand-drawn sketch style"
          >
            <Icon name="edit" size={12} /> Sketch
          </button>
          <button
            class="code-toggle"
            class:on={codeOpen}
            aria-pressed={codeOpen}
            onclick={() => (codeOpen = !codeOpen)}
            title="Edit the D2 source"
          >
            <Icon name="edit" size={12} /> Code
          </button>
        {/if}
      </div>

      {#if svgHtml}
        <div class="zoombar">
          <button onclick={() => pz.zoomBy(1 / 1.2)} title="Zoom out" aria-label="Zoom out">
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><path d="M3.5 8h9" /></svg>
          </button>
          <button class="pct" onclick={fitView} title="Fit to screen" aria-label="Zoom {Math.round(view.scale * 100)}% — fit to screen">{Math.round(view.scale * 100)}%</button>
          <button onclick={() => pz.zoomBy(1.2)} title="Zoom in" aria-label="Zoom in"><Icon name="plus" size={14} /></button>
          <span class="sep"></span>
          <button onclick={downloadSvg} title="Download SVG" aria-label="Download SVG">
            <Icon name="file" size={14} />
          </button>
          <button onclick={() => void downloadPng()} disabled={exportingPng} title={exportingPng ? 'Exporting PNG…' : 'Download PNG'} aria-label="Download PNG">
            <Icon name="image" size={14} />
          </button>
          <button onclick={() => void copySource()} title="Copy source" aria-label="Copy source">
            <Icon name="copy" size={14} />
          </button>
        </div>
      {/if}
    </div>
  </div>
</div>

<style>
  .board {
    container-type: inline-size;
    position: relative;
    width: 100%;
    height: 100%;
    min-height: 0;
    overflow: hidden;
    background: var(--bg);
  }
  .lanes {
    display: flex;
    width: 100%;
    height: 100%;
    min-height: 0;
  }
  .code-pane {
    flex: 0 0 min(440px, 42%);
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    border-inline-end: 1px solid var(--border);
    background: var(--surface);
  }
  .code-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
    flex: none;
  }
  .code-head span:first-child {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .preview-chk {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
    cursor: pointer;
  }
  .d2-stage-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 8px;
    padding-block: 8px;
    padding-inline: 12px;
    border-block-end: 1px solid var(--border);
    background: var(--info-soft);
    font-size: var(--fs-xs);
  }
  .d2-stage-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .d2-warn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--warning);
  }
  .d2-stage-acts {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .code-body {
    flex: 1 1 auto;
    min-height: 0;
    overflow: hidden;
  }
  .code-body :global(.cm-editor) {
    height: 100%;
  }
  .preview-wrap {
    flex: 1 1 auto;
    position: relative;
    min-width: 0;
    min-height: 0;
    background-image: radial-gradient(
      circle,
      color-mix(in srgb, var(--text) 12%, transparent) 1px,
      transparent 1px
    );
    background-size: 22px 22px;
  }
  .surface {
    position: absolute;
    inset: 0;
    overflow: hidden;
    cursor: grab;
    touch-action: none;
  }
  .surface:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .surface.grabbing {
    cursor: grabbing;
  }
  .content {
    position: absolute;
    top: 0;
    left: 0; /* ui-guards: allow — pan/zoom transform space is physical (x grows rightward) */
    will-change: transform;
  }
  .content :global(svg) {
    display: block;
  }
  .empty {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    pointer-events: none;
  }
  .err {
    position: absolute;
    left: 50%; /* ui-guards: allow — centred with translateX(-50%), direction-neutral */
    bottom: 64px;
    transform: translateX(-50%);
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-width: 80%;
    padding: 6px 12px;
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--danger) 16%, var(--surface));
    border: 1px solid var(--danger);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .mode-bar {
    position: absolute;
    top: 12px;
    inset-inline-start: 12px;
    z-index: 5;
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .mode-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 4px 8px;
    border-radius: 999px;
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    box-shadow: var(--glass-shadow);
  }
  .sketch-toggle,
  .code-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 4px 10px;
    border-radius: 999px;
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text);
    font-size: var(--fs-xs);
    font-weight: 600;
    cursor: pointer;
    box-shadow: var(--glass-shadow);
  }
  .sketch-toggle:hover,
  .sketch-toggle.on,
  .code-toggle:hover,
  .code-toggle.on {
    border-color: var(--accent);
    color: var(--accent-text);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .sketch-toggle, .code-toggle { min-height: 36px; }
  }
  .zoombar {
    position: absolute;
    bottom: 16px;
    inset-inline-end: 16px;
    z-index: 5;
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 4px;
    border-radius: 999px;
    background: var(--surface);
    border: 1px solid var(--border);
    box-shadow: var(--glass-shadow);
  }
  .zoombar button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 30px;
    height: 30px;
    padding: 0 6px;
    border: none;
    background: none;
    color: var(--text);
    font-size: var(--fs-l);
    font-weight: 600;
    cursor: pointer;
    border-radius: 999px;
  }
  .zoombar button:hover {
    background: var(--hover);
  }
  .zoombar .pct {
    font-size: var(--fs-s);
    min-width: 48px;
  }
  .zoombar .sep {
    width: 1px;
    height: 18px;
    background: var(--border);
    margin: 0 2px;
  }
  @container (max-width: 700px) {
    .lanes { flex-direction: column; }
    .code-pane {
      flex-basis: 40%;
      border-inline-end: 0;
      border-block-end: 1px solid var(--border);
    }
    .zoombar { inset-inline-end: 8px; bottom: 12px; }
  }
  @media (pointer: coarse), (max-width: 640px) {
    .zoombar button { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
</style>
