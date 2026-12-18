<script lang="ts">
  // The vault's page-preview popover (state in previewStore.svelte.ts). Clamped
  // into the viewport: hangs under the anchor, flips above it only when that
  // fits, otherwise pins to the bottom edge; height capped + scrollable.
  import { LINK_PREVIEW_ID, linkPreview } from './previewStore.svelte';
  import { effectiveCssZoom } from '../../lib/anchorPlace';
  import { vault } from './vault.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';

  let el = $state<HTMLElement | undefined>();
  let h = $state(120);
  let scrollable = $state(false);
  $effect(() => {
    void linkPreview.current?.state;
    void linkPreview.current?.text;
    if (el) {
      h = el.offsetHeight;
      scrollable = el.scrollHeight > el.clientHeight + 2;
    } else {
      scrollable = false;
    }
  });
  const style = $derived.by(() => {
    const p = linkPreview.current;
    if (!p) return '';
    const z = effectiveCssZoom(el ?? document.documentElement);
    const vw = window.innerWidth / z, vh = window.innerHeight / z;
    const px = p.x / z, py = p.y / z, pTop = p.top / z;
    const w = Math.max(120, Math.min(320, vw - 16));
    const left = Math.max(8, Math.min(px, Math.max(8, vw - w - 8)));
    const maxH = Math.max(40, Math.min(360, vh - 16));
    const height = Math.min(h, maxH);
    let top = py;
    if (top + height > vh - 8) top = pTop - 6 - height >= 8 ? pTop - 6 - height : Math.max(8, vh - height - 8);
    top = Math.max(8, Math.min(top, Math.max(8, vh - height - 8)));
    return `left:${left}px;top:${top}px;width:${w}px;max-height:${maxH}px`;
  });
</script>

<!-- Escape dismisses a showing preview without moving focus (a11y-6-07). -->
<svelte:window onkeydown={(e) => { if (e.key === 'Escape' && linkPreview.current) linkPreview.hide(); }} />

{#if linkPreview.current}
  {@const p = linkPreview.current}
  <div
    class="lp"
    id={LINK_PREVIEW_ID}
    role="region"
    aria-label={`Preview of ${p.title}`}
    tabindex="-1"
    bind:this={el}
    {style}
    data-testid="vault-link-preview"
    onmouseenter={() => linkPreview.cancelHide()}
    onmouseleave={() => linkPreview.scheduleHide()}
    onfocusin={() => linkPreview.cancelHide()}
    onfocusout={(e) => {
      if (!(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node | null)) linkPreview.scheduleHide();
    }}
  >
    <div class="lp-title">
      <span class="lp-title-text">{p.title}</span>
      {#if p.type}<span class="lp-type">{p.type}</span>{/if}
      <button type="button" class="lp-open" onclick={() => { const target = p.path; linkPreview.hide(); void vault.open(target); }}>Open</button>
    </div>
    <div class="lp-path">{p.path}</div>
    {#if p.state === 'loading'}<Skeleton rows={2} height={12} label="the preview" />
    {:else if p.state === 'error'}<p class="lp-dim">Preview unavailable</p>
    {:else if p.text}<p>{p.text}</p>
    {:else}<p class="lp-dim">Empty note</p>{/if}
  </div>
{/if}

<style>
  .lp {
    position: fixed;
    z-index: var(--z-popover);
    overflow-y: auto;
    padding: 10px 12px;
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-l);
    background: var(--surface);
    box-shadow: var(--glass-shadow);
    font-size: var(--fs-s);
  }
  .lp:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .lp-title { display: flex; gap: 6px; align-items: center; font-weight: 600; overflow-wrap: anywhere; }
  .lp-title-text { flex: 1; min-width: 0; }
  .lp-open {
    flex: none; border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--surface-2); color: var(--accent-text); font: inherit; font-size: var(--fs-xs);
    padding: 1px 6px; cursor: pointer;
  }
  .lp-open:hover { border-color: var(--accent-line); }
  .lp-type {
    font-size: var(--fs-xs);
    font-weight: 400;
    padding: 1px 6px;
    border: 1px solid var(--border);
    border-radius: 999px;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .lp-path { font-size: var(--fs-xs); color: var(--text-dim); margin-block: 2px 6px; overflow-wrap: anywhere; }
  p { margin: 0; overflow-wrap: anywhere; }
  .lp-dim { color: var(--text-dim); }
  @media (prefers-reduced-motion: no-preference) {
    .lp { animation: otto-fade-in var(--dur-enter) var(--ease-out); }
  }
</style>
