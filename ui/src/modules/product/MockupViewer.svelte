<script lang="ts">
  // MockupViewer — renders a single mockup attachment by type, isolating all
  // untrusted/agent-controlled content from the parent DOM (design §8):
  //   • image (incl. svg) → <img src={authed blob url}>  (svg rendered AS AN
  //     IMAGE, never inlined — avoids SVG-borne script execution).
  //   • html (text/html) → sandboxed <iframe srcdoc={content}>; sandbox does NOT
  //     include allow-scripts by default. A per-mockup "Enable interactivity"
  //     toggle adds allow-scripts (never allow-same-origin: the frame can't reach
  //     the daemon or cookies), loads the page through lib/render/isolatedPage.ts
  //     where its scripts can run, and shows a visible warning.
  //   • mermaid (text/vnd.mermaid or *.mmd) → mermaid.render() → SVG STRING, then
  //     embedded inside a SANDBOXED iframe srcdoc (NOT inlined into the parent
  //     DOM, since mermaid input is agent/user-controlled).
  // The render box is exposed to a sibling MockupAnnotations overlay so pins sit
  // exactly over the mockup.
  import { announceShown } from '../../lib/announce.svelte';
  import { onMount } from 'svelte';
  import { isolatedPage } from '../../lib/render/isolatedPage';
  import { renderMermaid } from '../../lib/render/mermaid';
  import { authedBlobUrl, authedText } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  import MockupAnnotations from './MockupAnnotations.svelte';
  import type { ProductAttachment } from './types';

  interface Props {
    attachment: ProductAttachment;
    /** When given, render THIS source (html / mermaid) instead of fetching the
     *  attachment's bytes — the Design Arena owns the in-memory, autosaved source
     *  and re-renders the viewer as it changes. Ignored for images. */
    source?: string | null;
    /** The arena has its own toolbar; hide the viewer's file-name strip. */
    hideToolbar?: boolean;
    /** Arena "Enable interactivity" lives in its inspector — mirror it here. */
    allowScripts?: boolean;
  }
  let { attachment, source = null, hideToolbar = false, allowScripts = $bindable(false) }: Props = $props();

  // Mermaid loads on the first diagram (lib/render/mermaid.ts: lazy, strict
  // security, auto-rendering off) — never with the Product page's chunk.

  // ── Derived type classification ─────────────────────────────────────────────
  type Kind = 'image' | 'html' | 'mermaid' | 'unknown';
  function classify(a: ProductAttachment): Kind {
    const mime = (a.mime || '').toLowerCase();
    const name = (a.filename || '').toLowerCase();
    if (mime === 'text/vnd.mermaid' || name.endsWith('.mmd')) return 'mermaid';
    if (mime === 'text/html') return 'html';
    // svg + raster images both render as <img>.
    if (mime === 'image/svg+xml' || mime.startsWith('image/')) return 'image';
    return 'unknown';
  }
  const kind = $derived(classify(attachment));

  // ── State ─────────────────────────────────────────────────────────────────
  // image: authed blob URL.
  let imgUrl = $state<string | null>(null);
  // html: raw content text rendered in the iframe srcdoc.
  let htmlContent = $state<string | null>(null);
  // mermaid: the rendered SVG string (embedded in a sandboxed iframe srcdoc).
  let mermaidSvg = $state<string | null>(null);

  let rendering = $state(false);
  let renderError = $state<string | null>(null);

  // The render-box element passed to the annotation overlay so pins anchor to it.
  let renderBox = $state<HTMLDivElement | null>(null);

  // Object URLs we created (revoke on unmount / re-render).
  let createdUrls: string[] = [];

  // Unique counter so mermaid render ids never collide across re-renders.
  let mermaidSeq = 0;

  // ── Helpers ─────────────────────────────────────────────────────────────────

  /** Fetch attachment bytes as text (authed; a 401 re-auths like any call). */
  function fetchText(id: string): Promise<string> {
    return authedText(`/product/attachments/${encodeURIComponent(id)}`);
  }

  /** Wrap an SVG string in a minimal sandboxed HTML doc for iframe srcdoc. */
  function svgDoc(svg: string): string {
    return `<!doctype html><html><head><meta charset="utf-8">` +
      `<style>html,body{margin:0;padding:8px;background:#fff;}` + // ui-guards: allow — rendered page canvas (the mockup’s own white page)
      `svg{max-width:100%;height:auto;display:block;margin:0 auto;}</style></head>` +
      `<body>${svg}</body></html>`;
  }

  // Generation counter: a blob URL that resolves AFTER revokeCreated() ran (the
  // attachment changed / the viewer unmounted mid-fetch) is revoked on the spot
  // instead of being pushed into a list nobody will revoke again.
  let gen = 0;
  function revokeCreated(): void {
    gen++;
    const stale = createdUrls.splice(0);
    for (const u of stale) URL.revokeObjectURL(u);
  }

  // ── Render pipeline — re-runs whenever the attachment OR the source changes ──
  $effect(() => {
    // Read the attachment id + source so this effect re-runs on change; the
    // returned cleanup cancels a pending debounced render.
    return scheduleRender(attachment, source);
  });

  /** Live edit of a diagram already on screen (the code view's keystrokes):
   *  debounce, and renderFor keeps the last good SVG meanwhile. Anything else
   *  renders now. Returns the cleanup that drops a still-pending render. */
  function scheduleRender(a: ProductAttachment, src: string | null): (() => void) | undefined {
    if (src !== null && renderedFor === a.id) {
      const t = setTimeout(() => void renderFor(a, src), LIVE_DEBOUNCE_MS);
      return () => clearTimeout(t);
    }
    void renderFor(a, src);
    return undefined;
  }

  $effect(() => {
    // Revoke object URLs on unmount.
    return () => revokeCreated();
  });

  /** Attachment id whose Mermaid diagram is on screen (plain, not reactive):
   *  a source edit of THAT diagram re-renders in place. */
  let renderedFor: string | null = null;
  const LIVE_DEBOUNCE_MS = 200;
  /** A mid-edit parse error, shown under the last good diagram. */
  let liveError = $state<string | null>(null);

  async function renderFor(a: ProductAttachment, src: string | null): Promise<void> {
    // Typing in the code view used to blank the diagram to "Rendering…" and
    // remount the annotation overlay per keystroke (refetching annotations and
    // dropping a half-placed pin). Keep the last good SVG while re-rendering.
    const live = src !== null && renderedFor === a.id && mermaidSvg !== null && classify(a) === 'mermaid';
    if (!live) {
      rendering = true;
      renderError = null;
      imgUrl = null;
      htmlContent = null;
      mermaidSvg = null;
      renderedFor = null;
    }
    liveError = null;
    revokeCreated();
    const myGen = gen;
    try {
      const k = classify(a);
      if (k === 'image') {
        const url = await authedBlobUrl(`/product/attachments/${encodeURIComponent(a.id)}`);
        if (myGen !== gen) {
          URL.revokeObjectURL(url); // superseded while in flight
          return;
        }
        createdUrls.push(url);
        imgUrl = url;
      } else if (k === 'html') {
        const text = src ?? (await fetchText(a.id));
        if (myGen !== gen) return;
        htmlContent = text;
      } else if (k === 'mermaid') {
        const text = src ?? (await fetchText(a.id));
        if (myGen !== gen) return;
        if (!text.trim()) {
          mermaidSvg = '';
        } else {
          const id = `otto-mermaid-${Date.now()}-${mermaidSeq++}`;
          const { svg, error, stale } = await renderMermaid(id, text, { isStale: () => myGen !== gen });
          if (stale || myGen !== gen) return; // superseded while mermaid loaded/rendered
          if (svg === undefined) throw new Error(error ?? 'Diagram error');
          mermaidSvg = svg;
          renderedFor = a.id;
        }
      } else {
        renderError = `Unsupported mockup type: ${a.mime || 'unknown'}`;
      }
    } catch (e) {
      if (myGen !== gen) return; // a newer render owns the box
      const msg = loadErrorText(e);
      // A source override means the user is TYPING (code view) — a transient
      // Mermaid parse error is expected mid-edit; show it inline, don't toast.
      // Mid-edit, the last good diagram (and its pins) stays above the error.
      if (live) liveError = msg;
      else renderError = msg;
      if (src === null) toasts.error('Couldn’t render mockup', msg);
    } finally {
      if (myGen === gen) rendering = false;
    }
  }

  onMount(() => {
    // No-op; kept for symmetry / future hooks.
  });
</script>

<div class="viewer" class:bare={hideToolbar}>
  <!-- Toolbar -->
  <div class="viewer-toolbar" hidden={hideToolbar}>
    <span class="vt-name" title={attachment.filename}>{attachment.filename}</span>
    <span class="vt-mime">{attachment.mime}</span>
    {#if kind === 'html'}
      <label class="vt-toggle" title="Run scripts inside the sandboxed iframe">
        <input type="checkbox" bind:checked={allowScripts} />
        Enable interactivity
      </label>
    {/if}
  </div>

  {#if kind === 'html' && allowScripts}
    <div class="warn">
      <Icon name="info" size={13} />
      Interactivity is ON — this mockup’s scripts run inside a sandboxed iframe
      (no same-origin access). Only enable for content you trust.
    </div>
  {/if}

  <!-- Render box: the annotation overlay is positioned over this exact element.
       The annotations component renders the overlay (pins + inline editor) as a
       child of this box, plus a side note-list below it. -->
  <div class="render-wrap">
    <div class="render-box" bind:this={renderBox}>
      {#if rendering}
        <div class="render-msg">Rendering…</div>
      {:else if renderError}
        <div class="render-msg err">{renderError}</div>
      {:else if kind === 'image' && imgUrl}
        <!-- SVG and raster images both render as an image (never inlined). -->
        <img class="mockup-img" src={imgUrl} alt={attachment.filename} />
      {:else if kind === 'html' && htmlContent !== null}
        {#if allowScripts}
          {#key htmlContent}
            <iframe class="mockup-frame" title={attachment.filename} sandbox="allow-scripts" use:isolatedPage={{ page: htmlContent }}></iframe>
          {/key}
        {:else}
          <iframe class="mockup-frame" title={attachment.filename} sandbox="" srcdoc={htmlContent}></iframe>
        {/if}
      {:else if kind === 'mermaid' && mermaidSvg !== null}
        <!-- Mermaid SVG embedded inside a sandboxed iframe (never inlined). -->
        <iframe
          class="mockup-frame"
          title={attachment.filename}
          sandbox=""
          srcdoc={svgDoc(mermaidSvg)}
        ></iframe>
      {/if}
    </div>

    <!-- Pinned-annotation overlay + side note list. Mounted once the render box
         exists so the overlay can anchor to it. -->
    {#if liveError}
      <div class="live-err" use:announceShown={liveError}>{liveError}</div>
    {/if}
    {#if !rendering && !renderError && renderBox}
      <MockupAnnotations attachmentId={attachment.id} box={renderBox} />
    {/if}
  </div>
</div>

<style>
  .live-err {
    padding: 4px 8px;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .viewer {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  /* Inside the arena the viewport already has chrome — no double border. */
  .viewer.bare {
    border: none;
    border-radius: 0;
  }
  .viewer-toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }
  .vt-name {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 50%;
  }
  .vt-mime {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-family: var(--font-mono);
  }
  .vt-toggle {
    margin-inline-start: auto;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    cursor: pointer;
    white-space: nowrap;
  }
  .vt-toggle input {
    cursor: pointer;
  }
  .warn {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    font-size: var(--fs-xs);
    color: var(--warning);
    background: color-mix(in srgb, var(--warning) 14%, transparent);
    border-bottom: 1px solid color-mix(in srgb, var(--warning) 30%, transparent);
    flex-shrink: 0;
    line-height: 1.4;
  }
  .render-wrap {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: color-mix(in srgb, var(--text-dim) 5%, transparent);
    padding: 12px;
  }
  /* The render box is position:relative so the absolute overlay anchors to it. */
  .render-box {
    position: relative;
    min-height: 200px;
    background: #fff; /* ui-guards: allow — rendered page canvas (the mockup’s own white page) */
    border-radius: var(--radius-s);
    box-shadow: 0 0 0 1px var(--border);
    overflow: hidden;
  }
  .render-msg {
    padding: 24px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    text-align: center;
  }
  .render-msg.err {
    color: var(--danger);
  }
  .mockup-img {
    display: block;
    max-width: 100%;
    height: auto;
    margin: 0 auto;
  }
  .mockup-frame {
    display: block;
    width: 100%;
    min-height: 480px;
    border: none;
    background: #fff; /* ui-guards: allow — rendered page canvas (the mockup’s own white page) */
  }
</style>
