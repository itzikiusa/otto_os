<script lang="ts" module>
  import { renderD2 } from '../canvas/d2';
  /** D2 → standalone SVG (⋯ → Export): the same renderer this stage previews with. */
  export async function d2Svg(source: string): Promise<string> {
    const r = await renderD2(`otto-design-export-${Date.now()}`, source);
    if (!r.svg) throw new Error(r.error ?? 'Diagram error');
    return r.svg;
  }
</script>

<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { downloadLink } from '../../lib/downloadLink';
  // The stage of the artifact view (and each side of Compare): renders one
  // version of a design by format with the EXISTING viewers/editors —
  // DeviceFrame + a sandboxed iframe for HTML, the Canvas Mermaid/D2 renderers,
  // the Design Arena's Excalidraw board and scene3d viewport — and, when
  // editable, the shared CodeEditor for text sources. It never saves: every
  // edit goes up through `onchange` and the view owns versions + conflicts.
  //
  // Untrusted content stays isolated: HTML and rendered diagrams only ever run
  // inside `sandbox=""` iframes (no scripts, opaque origin); SVG renders as an
  // <img>; scene3d JSON is parsed + validated before it reaches the viewport.
  import { onDestroy, untrack } from 'svelte';
  import CodeEditor from '../../lib/components/CodeEditor.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { safeJsonParseObject } from '../../lib/safeJson';
  import { buildHtmlPreviewDoc, htmlUsesScripts } from '../../lib/render/previewText';
  import { isolatedPage } from '../../lib/render/isolatedPage';
  import { htmlSandboxFor } from '../../lib/components/filePreviewKind';
  import type { DesignArtifact } from '../../lib/api/types';
  import DeviceFrame, { type DeviceKind } from '../../lib/design/DeviceFrame.svelte';
  import DesignBoard from '../../lib/design/DesignBoard.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import {
    emptyScene,
    parseScene,
    serializeScene,
    type Scene3dDoc,
    type Scene3dObject,
  } from '../../lib/design/scene3d/schema';
  const Scene3DViewportLazy = lazyComponent(() => import('../../lib/design/scene3d/Scene3DViewport.svelte'));
  const SiteStudioLazy = lazyComponent(() => import('./site/SiteStudio.svelte'));
  import { renderMermaid } from '../../lib/render/mermaid';
  import { router } from '../../lib/router.svelte';
  import { brandColors, contrastRatio, renderKind } from './model';
  import { canvasEditorRoute } from './nav';
  import { modelScope } from './studio3d/sources';

  interface Props {
    artifact: DesignArtifact;
    /** Text/JSON source of the shown version (null for binaries). */
    source: string | null;
    /** Object URL of the shown version's bytes (binaries). */
    blobUrl?: string | null;
    /** The design has no version yet: a binary has nothing to load, so say so
     *  instead of "Loading…" forever. */
    noVersion?: boolean;
    readonly?: boolean;
    /** Show the source editor beside the preview (text formats). */
    showSource?: boolean;
    device?: DeviceKind;
    /** scene3d selection (the view's Hierarchy/Inspector share it). */
    selectedId?: string | null;
    /** A compact render for Compare panes (no source pane, no chrome). */
    compact?: boolean;
    /** The editor holds unsaved edits (the site publish sheet warns). */
    dirty?: boolean;
    onchange?: (source: string) => void;
  }
  let {
    artifact,
    source,
    dirty = undefined,
    blobUrl = null,
    noVersion = false,
    readonly = false,
    showSource = false,
    device = 'none',
    selectedId = $bindable<string | null>(null),
    compact = false,
    onchange,
  }: Props = $props();

  const kind = $derived(renderKind(artifact.format));

  // "Fit" HTML: a fixed desktop viewport scaled down (never up) to the pane.
  const FIT_W = 1280;
  let fitW = $state(0);
  let fitH = $state(0);
  const fitScale = $derived(fitW > 0 ? Math.min(1, fitW / FIT_W) : 1);
  const editable = $derived(!readonly && !!onchange);

  // ── otto-canvas (an imported Canvas scene): {type, format, source} ─────────
  interface CanvasDoc {
    type?: string;
    format?: string;
    source?: string;
    [k: string]: unknown;
  }
  const canvasDoc = $derived.by<CanvasDoc | null>(() => {
    if (kind !== 'canvas' || !source) return null;
    return safeJsonParseObject<CanvasDoc | null>(source, null);
  });
  type Inner = { kind: 'mermaid' | 'd2' | 'excalidraw' | 'html' | 'svg' | null; src: string };
  function innerOf(doc: CanvasDoc | null, src: string | null): Inner {
    if (kind === 'canvas') {
      const f = doc?.format;
      const k = f === 'mermaid' || f === 'd2' || f === 'excalidraw' ? f : null;
      return { kind: k, src: typeof doc?.source === 'string' ? doc.source : '' };
    }
    if (kind === 'mermaid' || kind === 'd2' || kind === 'excalidraw' || kind === 'html' || kind === 'svg') {
      return { kind, src: src ?? '' };
    }
    return { kind: null, src: '' };
  }
  /** The LIVE inner source: the source pane, edits and interactive boards. */
  const inner = $derived<Inner>(innerOf(canvasDoc, source));

  // ── Preview source (debounced while typing) ───────────────────────────────
  // Replacing an iframe's `srcdoc` tears the document down and re-parses,
  // re-lays-out and re-fetches it — per keystroke that is tens-to-hundreds of
  // ms and a flashing preview. Edits typed in the source pane refresh the
  // preview once typing settles; any other change (version switch, a live
  // update, a board edit) lands immediately.
  const PREVIEW_DEBOUNCE_MS = 350;
  let preview = $state<string | null>(untrack(() => source));
  let lastTyped: string | null = null;
  $effect(() => {
    const s = source;
    if (s === null || s !== lastTyped || untrack(() => preview) === null) {
      preview = s;
      return;
    }
    const t = setTimeout(() => (preview = s), PREVIEW_DEBOUNCE_MS);
    return () => clearTimeout(t);
  });
  const previewDoc = $derived.by<CanvasDoc | null>(() => {
    if (kind !== 'canvas') return null;
    if (preview === source) return canvasDoc;
    return preview ? safeJsonParseObject<CanvasDoc | null>(preview, null) : null;
  });
  /** What the (non-interactive) previews render: iframe, SVG, diagrams. */
  const shown = $derived<Inner>(preview === source ? inner : innerOf(previewDoc, preview));
  // Scripts stay off (an HTML artifact that draws with script used to render a
  // silent blank page); the notice says why and runs them on request, in the
  // same sandbox + CSP as the Workbench preview (no network, no access to Otto).
  let scriptsFor = $state<string | null>(null);
  const htmlScripts = $derived(scriptsFor === artifact.id);
  const htmlNeedsScripts = $derived(shown.kind === 'html' && htmlUsesScripts(shown.src));
  const htmlSrc = $derived(buildHtmlPreviewDoc(shown.src, { scripts: htmlScripts }));

  /** Emit an edit of the inner source, re-wrapped for canvas docs. */
  function emitInner(next: string): void {
    if (!editable) return;
    if (kind === 'canvas' && canvasDoc) onchange?.(JSON.stringify({ ...canvasDoc, source: next }));
    else onchange?.(next);
  }

  // ── Diagram rendering (mermaid / d2) into a sandboxed frame ───────────────
  let diagramSvg = $state<string | null>(null);
  let diagramError = $state<string | null>(null);
  let renderSeq = 0;
  $effect(() => {
    const k = shown.kind;
    const src = shown.src;
    if (k !== 'mermaid' && k !== 'd2') return;
    const my = ++renderSeq;
    const t = setTimeout(async () => {
      const isStale = () => my !== renderSeq;
      const r = k === 'mermaid' ? await renderMermaid(`dh-stage-${my}`, src, { isStale }) : await renderD2(`dh-${my}`, src, { isStale });
      if (my !== renderSeq) return;
      diagramSvg = r.svg ?? null;
      diagramError = r.svg ? null : (r.error ?? 'Diagram error');
    }, 150);
    return () => clearTimeout(t);
  });

  function svgDoc(svg: string): string {
    return (
      '<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;background:#fff}' + // ui-guards: allow — rendered page canvas (the artifact’s own white page)
      'body{padding:24px;display:flex;justify-content:center}svg{max-width:100%;height:auto}</style></head>' +
      `<body>${svg}</body></html>`
    );
  }

  let svgObjectUrl = $state<string | null>(null);
  $effect(() => {
    const src = shown.kind === 'svg' && shown.src.trim() ? shown.src : null;
    if (!src) {
      svgObjectUrl = null;
      return;
    }
    const url = URL.createObjectURL(new Blob([src], { type: 'image/svg+xml;charset=utf-8' }));
    svgObjectUrl = url;
    return () => URL.revokeObjectURL(url);
  });

  // ── scene3d / models ──────────────────────────────────────────────────────
  const sceneParse = $derived(kind === 'scene3d' && source ? parseScene(source) : null);
  const sceneDoc = $derived<Scene3dDoc | null>(sceneParse?.ok ? sceneParse.doc : null);
  const modelDoc = $derived.by<Scene3dDoc | null>(() => {
    if (kind !== 'model') return null;
    const base = emptyScene();
    const hero: Scene3dObject = {
      id: 'model',
      name: artifact.title,
      type: 'gltf',
      attachment_id: artifact.id,
      position: [0, 0, 0],
      rotation: [0, 0, 0],
      scale: [1, 1, 1],
    };
    return { ...base, objects: [...base.objects, hero] };
  });
  /** gltf references: the model's own bytes, else a v2 `otto://design` src or a
   *  legacy id (a Design Hall artifact, else a Product attachment). */
  function resolveAttachment(aid: string): Promise<string> {
    if (kind === 'model' && aid === artifact.id && blobUrl) return Promise.resolve(blobUrl);
    return models.resolve(aid);
  }
  function releaseAttachment(aid: string): void {
    if (kind === 'model' && aid === artifact.id && blobUrl) return;
    models.releaseRef(aid);
  }
  const models = modelScope();
  onDestroy(() => models.release());

  // ── Brand kit ─────────────────────────────────────────────────────────────
  const brandDoc = $derived.by<Record<string, unknown> | null>(() => {
    if (kind !== 'brand' || !preview) return null;
    return safeJsonParseObject<Record<string, unknown> | null>(preview, null);
  });
  const swatches = $derived(brandColors(brandDoc));

  // Source pane: which file the editor highlights as.
  const editorPath = $derived(
    ({ html: 'design.html', svg: 'design.svg', mermaid: 'design.mmd', d2: 'design.d2' } as Record<string, string>)[
      inner.kind ?? ''
    ] ?? 'design.json',
  );
  const hasSourcePane = $derived(
    !compact && showSource && artifact.format !== 'otto-site' && (inner.kind === 'html' || inner.kind === 'svg' || inner.kind === 'mermaid' || inner.kind === 'd2' || kind === 'brand' || kind === 'json' || kind === 'scene3d'),
  );
  /** The source pane edits the INNER source for canvas docs, the document otherwise. */
  const paneSource = $derived(kind === 'canvas' ? inner.src : (source ?? ''));
  function onPane(v: string): void {
    if (!editable) return;
    if (kind === 'canvas') {
      // emitInner re-wraps the doc; remember the wrapped value it emits.
      lastTyped = canvasDoc ? JSON.stringify({ ...canvasDoc, source: v }) : null;
      emitInner(v);
    } else {
      lastTyped = v;
      onchange?.(v);
    }
  }
</script>

{#snippet page(cls: string, style?: string)}
  {#if htmlScripts}
    {#key htmlSrc}
      <iframe class={cls} {style} title={artifact.title} sandbox={htmlSandboxFor(true)} use:isolatedPage={{ page: htmlSrc }}></iframe>
    {/key}
  {:else}
    <iframe class={cls} {style} title={artifact.title} sandbox={htmlSandboxFor(false)} srcdoc={htmlSrc}></iframe>
  {/if}
{/snippet}

<div class="stage" class:split={hasSourcePane} class:compact>
  <div class="view" data-testid="design-stage">
    {#if artifact.format === 'otto-site'}
      <LazyMount lazy={SiteStudioLazy} what="Site Studio" variant="panel">
        {#snippet children(SiteStudio)}
          <SiteStudio {artifact} {source} {dirty} readonly={!editable} {compact} onchange={(s: string) => editable && onchange?.(s)} />
        {/snippet}
      </LazyMount>
    {:else if kind === 'html' || inner.kind === 'html'}
      {#if htmlNeedsScripts && !compact}
        <div class="scripts-notice" data-testid="design-artifact-scripts-notice">
          {#if htmlScripts}
            <span>Scripts on · sandboxed: no network, no access to Otto.</span>
            <button type="button" class="btn small ghost" onclick={() => (scriptsFor = null)}>Turn off</button>
          {:else}
            <span>This page uses scripts, which are off. Turn scripts on to see it (sandboxed: no network, no access to Otto).</span>
            <button type="button" class="btn small" onclick={() => (scriptsFor = artifact.id)}>Turn scripts on</button>
          {/if}
        </div>
      {/if}
      {#if compact || device === 'none'}
        <!-- Fit: render at a 1280px desktop viewport and scale it into the pane,
             so a page reads as a page (not reflowed to the pane’s width). -->
        <div class="fit" bind:clientWidth={fitW} bind:clientHeight={fitH}>
          {@render page('doc scaled', `width:${FIT_W}px;height:${Math.ceil(fitH / fitScale)}px;transform:scale(${fitScale})`)}
          {#if !compact}<span class="fit-label">Desktop · {FIT_W} px · {Math.round(fitScale * 100)}%</span>{/if}
        </div>
      {:else}
        <DeviceFrame {device}>
          {@render page('doc')}
        </DeviceFrame>
      {/if}
    {:else if shown.kind === 'svg'}
      <div class="paper center">
        {#if svgObjectUrl}<img class="svg" src={svgObjectUrl} alt={artifact.title} />{:else}<p class="msg">Empty SVG.</p>{/if}
      </div>
    {:else if shown.kind === 'mermaid' || shown.kind === 'd2'}
      {#if diagramError}
        <div class="msg err" use:announceShown={{ text: diagramError, assertive: true }}><Icon name="warning" size={14} /> {diagramError}</div>
      {/if}
      {#if diagramSvg}
        <iframe class="doc" title={artifact.title} sandbox="" srcdoc={svgDoc(diagramSvg)}></iframe>
      {:else if !diagramError}
        <p class="msg">Rendering…</p>
      {/if}
    {:else if inner.kind === 'excalidraw'}
      <div class="board">
        <DesignBoard source={inner.src} readonly={!editable} onchange={emitInner} />
      </div>
    {:else if kind === 'canvas'}
      <p class="msg">This Canvas board uses a format Design Hall can’t show yet.{#if artifact.source_kind === 'canvas_scene' && artifact.source_id} <button class="msg-link" onclick={() => router.go(canvasEditorRoute(artifact.source_id!))}>Open the board</button>{/if}</p>
    {:else if kind === 'scene3d'}
      {#if sceneDoc}
        <LazyMount lazy={Scene3DViewportLazy} what="3D viewport" variant="panel">
          {#snippet children(Scene3DViewport)}
            <Scene3DViewport
              doc={sceneDoc}
              readonly={!editable}
              bind:selectedId
              onchange={(d: Scene3dDoc) => editable && onchange?.(serializeScene(d))}
              {resolveAttachment}
              {releaseAttachment}
            />
          {/snippet}
        </LazyMount>
      {:else}
        <div class="msg err">
          <p>Not a valid 3D scene document{editable ? ' — fix it in the source view' : ''}.</p>
          {#if sceneParse && !sceneParse.ok}
            <ul>
              {#each sceneParse.issues.slice(0, 8) as i (i.path + i.message)}
                <li><span class="mono">{i.path || '(root)'}</span> — {i.message}</li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    {:else if kind === 'model' && modelDoc && blobUrl}
      <LazyMount lazy={Scene3DViewportLazy} what="3D viewport" variant="panel" props={{ doc: modelDoc, readonly: true, onchange: () => {}, resolveAttachment, releaseAttachment }} />
    {:else if kind === 'image' && blobUrl}
      <div class="paper center"><img class="img" src={blobUrl} alt={artifact.title} /></div>
    {:else if kind === 'pdf' && blobUrl}
      <object class="doc" data={blobUrl} type="application/pdf" title={artifact.title}>
        <p class="msg">PDF preview isn’t available here. <a href={blobUrl} download={`${artifact.title}.pdf`} onclick={downloadLink}>Download the PDF</a>.</p>
      </object>
    {:else if kind === 'brand'}
      {#if brandDoc}
        <div class="brand">
          <h3>Colors</h3>
          {#if swatches.length}
            <div class="swatches">
              {#each swatches as c (c.name)}
                {@const onWhite = contrastRatio(c.value, '#ffffff')}
                <div class="swatch">
                  <span class="chip-color" style:background={c.value}></span>
                  <span class="sw-name">{c.name}</span>
                  <span class="mono">{c.value}</span>
                  {#if onWhite != null}
                    <span class="ratio" class:fail={onWhite < 4.5} title="Contrast as text on white">on white {onWhite.toFixed(1)}</span>
                  {/if}
                </div>
              {/each}
            </div>
          {:else}
            <p class="msg">No color tokens yet — add them under <span class="mono">color</span> in the source.</p>
          {/if}
          <p class="note"><Icon name="info" size={12} /> <span>Edit colors, type, spacing, logos and voice — with live contrast and an impact preview — in the <a href="#/design/brand/{encodeURIComponent(artifact.id)}" data-testid="design-open-brand-kit">Brand Kit editor</a>.</span></p>
        </div>
      {:else}
        <p class="msg err">The brand kit document isn’t valid JSON.</p>
      {/if}
    {:else if kind === 'json'}
      <p class="msg">Design Hall has no editor for this format. It is stored and versioned; view it as source.</p>
      {#if !compact && !hasSourcePane}
        <div class="source ro" aria-label="Source (read-only)">
          <CodeEditor path="design.json" root="" content={source ?? ''} readOnly={true} completionSource={() => null} onchange={() => {}} />
        </div>
      {/if}
    {:else if (kind === 'image' || kind === 'model' || kind === 'pdf') && !blobUrl}
      <!-- A plain line: it is replaced by the preview itself in a moment. -->
      <p class="msg">{noVersion ? 'No preview yet — this design has no saved version.' : `Loading ${kind === 'pdf' ? 'the PDF' : kind === 'model' ? 'the 3D model' : 'the image'}…`}</p>
    {:else}
      <p class="msg">Design Hall can’t preview {artifact.format} files yet.</p>
    {/if}
  </div>
  {#if hasSourcePane}
    <div class="source" aria-label="Source">
      <CodeEditor
        path={editorPath}
        root=""
        content={paneSource}
        readOnly={!editable}
        completionSource={() => null}
        onchange={onPane}
      />
    </div>
  {/if}
</div>

<style>
  .stage {
    height: 100%;
    min-height: 0;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
  }
  .stage.split {
    grid-template-columns: minmax(0, 1fr) minmax(280px, 42%);
  }
  .view {
    position: relative;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: auto;
  }
  .source {
    min-width: 0;
    min-height: 0;
    border-inline-start: 1px solid var(--border);
    background: var(--surface);
    display: flex;
    flex-direction: column;
  }
  .source.ro {
    flex: 1;
    min-height: 240px;
    border-inline-start: 0;
    border-block-start: 1px solid var(--border);
  }
  .source > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .doc {
    flex: 1;
    width: 100%;
    min-height: 360px;
    border: 0;
    background: white; /* ui-guards: allow — rendered page canvas (the artifact’s own white page) */
  }
  .compact .doc {
    min-height: 0;
  }
  .scripts-notice {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 8px;
    padding: 6px 10px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-xs);
  }
  .fit {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }
  .doc.scaled {
    position: absolute;
    inset-block-start: 0;
    inset-inline-start: 0;
    min-height: 0;
    flex: none;
    transform-origin: 0 0;
  }
  :global([dir='rtl']) .doc.scaled {
    transform-origin: 100% 0;
  }
  .fit-label {
    position: absolute;
    inset-block-end: 10px;
    inset-inline-start: 10px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--surface);
    border: 1px solid var(--border);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  /* A neutral pasteboard (layout.md §4.5) with the image as the artboard on
     it — a full-bleed white stage glared in dark mode. The artboard keeps a
     white backing so transparent SVG/PNG art reads as authored. */
  .paper {
    flex: 1;
    background-color: var(--bg);
    background-image: radial-gradient(circle, color-mix(in srgb, var(--text) 12%, transparent) 1px, transparent 1px);
    background-size: 22px 22px;
  }
  .paper .svg,
  .paper .img {
    background: white; /* ui-guards: allow — rendered page canvas (the artifact’s own white page) */
    border-radius: var(--radius-s);
    box-shadow: var(--shadow-card);
  }
  .compact .paper .svg,
  .compact .paper .img {
    box-shadow: none;
  }
  .center {
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 16px;
  }
  .svg,
  .img {
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
  }
  .board {
    flex: 1;
    min-height: 360px;
    display: flex;
  }
  .board > :global(*) {
    flex: 1;
  }
  .msg {
    margin: 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .msg-link {
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
    color: var(--accent-text);
    text-decoration: underline;
    cursor: pointer;
  }
  .msg.err {
    display: flex;
    flex-direction: column;
    gap: 4px;
    color: var(--danger);
  }
  .msg.err ul {
    margin: 0;
    padding-inline-start: 18px;
    color: var(--text);
  }
  .brand {
    padding: 20px 24px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .brand h3 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .swatches {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(180px, 1fr));
    gap: 10px;
  }
  .swatch {
    display: grid;
    grid-template-columns: auto 1fr;
    grid-template-areas: 'c n' 'c v' 'c r';
    column-gap: 10px;
    padding: 10px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    align-items: center;
  }
  .chip-color {
    grid-area: c;
    width: 40px;
    height: 40px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
  }
  .sw-name {
    grid-area: n;
    font-weight: 600;
    font-size: var(--fs-s);
  }
  .swatch .mono {
    grid-area: v;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ratio {
    grid-area: r;
    font-size: var(--fs-xs);
    color: var(--success);
  }
  .ratio.fail {
    color: var(--danger);
  }
  .note {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  @container (max-width: 760px) {
    .stage.split {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: minmax(0, 1fr) minmax(200px, 40%);
    }
    .source {
      border-inline-start: 0;
      border-block-start: 1px solid var(--border);
    }
  }
</style>
