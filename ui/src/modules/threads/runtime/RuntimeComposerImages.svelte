<script lang="ts">
  // The images / PDFs waiting in a runtime composer, each removable before
  // the message is sent: an image shows as a readable preview (aspect kept,
  // never cropped) that opens full size on click, a PDF as its name.
  import Icon from '../../../lib/components/Icon.svelte';
  import { formatBytes } from '../../../lib/metric-format';
  import type { ComposerFile } from '../../../lib/stores/runtimeDrafts.svelte';
  import Lightbox from '../../../lib/components/Lightbox.svelte';

  let { images, onremove }: { images: ComposerFile[]; onremove: (index: number) => void } = $props();
  let opened = $state.raw<ComposerFile | null>(null);
  const fileSize = (b64: string): string => formatBytes(Math.max(0, Math.round((b64.length * 3) / 4)));

  // Cache decoded Blob object URLs per ComposerFile so multi-MB base64 strings
  // aren't re-decoded as inline data: URLs on every render.
  const urlCache = new WeakMap<ComposerFile, string>();
  const activeUrls = new Map<ComposerFile, string>();

  function toObjectUrl(img: ComposerFile): string {
    const hit = urlCache.get(img);
    if (hit) return hit;
    if (typeof URL !== 'undefined' && typeof URL.createObjectURL === 'function' && typeof atob === 'function') {
      try {
        const bin = atob(img.data_base64);
        const bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        const url = URL.createObjectURL(new Blob([bytes], { type: img.mime || 'application/octet-stream' }));
        urlCache.set(img, url);
        activeUrls.set(img, url);
        return url;
      } catch {
        /* fallback to data URI */
      }
    }
    const fallback = `data:${img.mime};base64,${img.data_base64}`;
    urlCache.set(img, fallback);
    return fallback;
  }

  $effect(() => {
    const keep = new Set<ComposerFile>(images);
    if (opened) keep.add(opened);
    for (const [file, url] of activeUrls) {
      if (!keep.has(file)) {
        activeUrls.delete(file);
        urlCache.delete(file);
        if (url.startsWith('blob:')) URL.revokeObjectURL(url);
      }
    }
  });
  $effect(() => () => {
    for (const [file, url] of activeUrls) {
      urlCache.delete(file);
      if (url.startsWith('blob:')) URL.revokeObjectURL(url);
    }
    activeUrls.clear();
  });
</script>

<div class="rt-images" data-testid="runtime-images">
  {#each images as img, i (i)}
    {@const sizeLabel = fileSize(img.data_base64)}
    {#if img.mime.startsWith('image/')}
      {@const previewUrl = toObjectUrl(img)}
      <span class="rt-thumb">
        <button type="button" class="rt-thumb-open" aria-label="Open {img.name}" title="{img.name} ({sizeLabel})" onclick={() => (opened = img)}>
          <img src={previewUrl} alt={img.name} />
        </button>
        <span class="rt-thumb-size">{sizeLabel}</span>
        <button type="button" class="rt-thumb-x" aria-label="Remove {img.name}" title="Remove" onclick={() => onremove(i)}>
          <Icon name="x" size={12} />
        </button>
      </span>
    {:else}
      <span class="rt-image" title="{img.name} ({sizeLabel})">
        <Icon name="file" size={12} /><span class="ellipsis" dir="auto">{img.name}</span>
        <span class="rt-file-size">{sizeLabel}</span>
        <button type="button" class="icon-btn" aria-label="Remove {img.name}" title="Remove" onclick={() => onremove(i)}>
          <Icon name="x" size={12} />
        </button>
      </span>
    {/if}
  {/each}
</div>

{#if opened}
  <Lightbox src={toObjectUrl(opened)} alt={opened.name} testid="runtime-image-full" onclose={() => (opened = null)} />
{/if}

<style>
  .rt-images {
    max-block-size: min(196px, 24dvh);
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 2px;
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 8px;
  }
  .rt-thumb {
    position: relative;
    max-inline-size: 100%;
  }
  /* Readable, uncropped: 160px tall, width from the aspect (64–240px). */
  .rt-thumb-open {
    display: grid;
    place-items: center;
    min-inline-size: 64px;
    min-block-size: 64px;
    max-inline-size: 100%;
    padding: 0;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    cursor: zoom-in;
  }
  .rt-thumb-open:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .rt-thumb img {
    display: block;
    block-size: min(160px, 20dvh);
    inline-size: auto;
    min-inline-size: 64px;
    max-inline-size: min(240px, 100%);
    object-fit: contain;
  }
  .rt-thumb-size {
    position: absolute;
    inset-block-end: 4px;
    inset-inline-start: 4px;
    padding: 0 4px;
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    pointer-events: none;
  }
  .rt-file-size {
    flex: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .rt-thumb-x {
    position: absolute;
    inset-block-start: 4px;
    inset-inline-end: 4px;
    display: grid;
    place-items: center;
    inline-size: 22px;
    block-size: 22px;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: 50%;
    background: var(--surface);
    color: var(--text);
    cursor: pointer;
  }
  .rt-image {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-inline-size: 220px;
    padding-inline: 8px 2px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
</style>
