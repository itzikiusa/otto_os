<script lang="ts">
  // One mockup or picture a run made, as it looks. An agent wrote it, so an
  // HTML page runs only in the isolated preview document (`sandbox=
  // "allow-scripts"`, never with `allow-same-origin`; no network): its own
  // scripts work, and it reaches nothing of Otto. Its styles, scripts and
  // pictures come from the run's changes. The daemon sends HTML and SVG as
  // plain text; an SVG is drawn as an image, a picture or PDF from its bytes.
  import { authedBlob, authedBlobUrl, authedResponse, isAbortError } from '../../lib/api/client';
  import * as factoryApi from '../../lib/api/factory';
  import { filePreviewKind, isBinaryPreviewKind } from '../../lib/components/filePreviewKind';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { DEVICE_SIZES } from '../../lib/design/DeviceFrame.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import MockupFrame from '../ide/mockups/MockupFrame.svelte'; // ui-guards: allow — the one isolated mockup frame
  import type { Snippet } from 'svelte';
  import Self from './AssetPreview.svelte';
  import { pageParts, viewedSig, type ShownFile } from './factoryDiff';

  let { itemId, file, files, revision, lead, onopen, onclose }: {
    itemId: string;
    file: ShownFile;
    /** Every changed file, for what a page loads and links to. */
    files: ShownFile[];
    /** Changes when the item did: the file is read again. */
    revision: number;
    /** The start of the tool row. */
    lead?: Snippet;
    /** A link of the page to another one of the run. */
    onopen: (file: ShownFile) => void;
    /** Set in the large view, which this closes. */
    onclose?: () => void;
  } = $props();

  const FilePreview = lazyComponent(() => import('../../lib/components/FilePreview.svelte'));
  const path = $derived(file.change.path);
  const task = $derived(file.task?.task_id ?? null);
  const name = $derived(path.slice(path.lastIndexOf('/') + 1));
  const kind = $derived(filePreviewKind(path));
  const page = $derived(kind === 'html');
  const binary = $derived(isBinaryPreviewKind(kind));
  const url = $derived(factoryApi.factoryFilePath(itemId, path, task));
  const bytes = $derived.by(() => {
    const at = url;
    return (): Promise<string> => authedBlobUrl(at);
  });

  let text = $state<string | null>(null);
  let error = $state<string | null>(null);
  let attempt = $state(0);
  /** Where a link of the page leads: a place in that page. */
  let jump = $state.raw({ path: '', to: '' });
  const fragment = $derived(jump.path === path ? jump.to : '');
  /** What the page asked for and does not get. */
  let absent = $state.raw<string[]>([]);
  let blocked = $state(false);
  let shown = '';
  $effect(() => {
    void attempt;
    void revision;
    const at = url;
    if (at !== shown) {
      text = null;
      absent = [];
      blocked = false;
    }
    shown = at;
    error = null;
    if (binary) return;
    const ctl = new AbortController();
    // The same text leaves the page as it is, with what the person did in it.
    void authedResponse(at, { signal: ctl.signal })
      .then((r) => r.text())
      .then((t) => {
        if (ctl.signal.aborted || t === text) return;
        absent = [];
        text = t;
      })
      .catch((e: unknown) => { if (!ctl.signal.aborted && text === null) error = loadErrorText(e); });
    return () => ctl.abort();
  });

  const parts = $derived(pageParts(files, task));
  const pages = $derived([...parts.keys()].filter((p) => filePreviewKind(p) === 'html'));
  const manifest = $derived({ path, entry: path, pages, assets: [...parts.keys()].filter((p) => !pages.includes(p)), skipped: 0 });
  /** Changes when a style, script or picture of the page did: it loads again. */
  const look = $derived(files.filter((f) => parts.has(f.change.path)).map((f) => viewedSig(f.change)).join('\n'));
  /** A part that cannot be read leaves the rest of the page as it is. */
  async function read(part: string, signal: AbortSignal): Promise<Blob> {
    try {
      const blob = await authedBlob(factoryApi.factoryFilePath(itemId, part, parts.get(part)));
      signal.throwIfAborted();
      return blob;
    } catch (e) {
      if (!isAbortError(e)) absent = [...absent, part];
      return new Blob([]);
    }
  }
  function follow(entry: string, to: string): void {
    blocked = false;
    jump = { path: entry, to };
    const next = files.find((f) => f.change.path === entry && (f.task?.task_id ?? null) === (parts.get(entry) ?? null));
    if (entry !== path && next) onopen(next);
  }

  let device = $state<'desktop' | 'iphone'>(viewport.isPhone ? 'iphone' : 'desktop');
  let across = $state(0);
  let down = $state(0);
  /** A desktop page gets a desktop's width also in a narrow column: smaller. */
  const width = $derived(device === 'iphone' ? DEVICE_SIZES.iphone.w : Math.max(DEVICE_SIZES.desktop.w, across));
  const scale = $derived(across ? Math.min(1, across / width) : 1);
  let large = $state(false);
  /** The page's own column clips and would hold a full-window view. */
  function portal(node: HTMLElement): { destroy(): void } {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }
</script>

<div class="asset" class:large={!!onclose} data-testid={onclose ? 'asset-large' : 'asset-preview'}>
  <div class="tools" role="group" aria-label="Preview">
    {@render lead?.()}
    {#if onclose}<span class="name ellipsis" dir="ltr" title={path}>{path}</span>{#if file.task}<span class="dim">In progress</span>{/if}{/if}
    <span class="end">
      {#if page}
        <span class="segmented" role="group" aria-label="Page width">
          <button type="button" aria-pressed={device === 'desktop'} onclick={() => (device = 'desktop')}>Desktop</button>
          <button type="button" aria-pressed={device === 'iphone'} onclick={() => (device = 'iphone')}>Phone</button>
        </span>
      {/if}
      {#if onclose}
        <button type="button" class="icon-btn" aria-label="Close" title="Close" onclick={onclose}><Icon name="x" size={16} /></button>
      {:else}
        <button type="button" class="icon-btn" aria-label="View large" title="View large" onclick={() => (large = true)}><Icon name="maximize" size={16} /></button>
      {/if}
    </span>
  </div>
  {#if blocked}
    <p class="note">That link leads to a page that is not among this run’s changes.</p>
  {:else if absent.length}
    <p class="note" title={absent.join('\n')}>Not loaded: <span dir="ltr">{absent[0]}</span>{absent.length > 1 ? ` and ${absent.length - 1} more` : ''}. A preview has no network and loads only files this run changed.</p>
  {/if}
  <div class="look">
    {#if error || (!binary && text === null)}
      <LoadState what={name} variant="panel" loading={!error} {error} empty onretry={() => attempt++} />
    {:else if page && text !== null}
      <div class="stage" dir="ltr" bind:clientWidth={across} bind:clientHeight={down}>
        <div class="paper" style:width="{width}px" style:height="{down / scale}px" style:transform="scale({scale})">
          {#key `${text}\n${look}`}
            <MockupFrame item={manifest} entry={path} source={text} {fragment} scripts placing={false} locate={null} {read}
              onlink={(to) => follow(to.entry, to.fragment)}
              onpin={() => {}}
              onescape={() => onclose?.()}
              onready={(_, missing) => { absent = [...new Set([...absent, ...missing])]; }}
              onblocked={() => (blocked = true)}
              onerror={(message) => (error = message)} />
          {/key}
        </div>
      </div>
    {:else}
      <LazyMount lazy={FilePreview} what="the preview" variant="panel" props={{ path, text: text ?? '', mediaUrl: bytes, mediaRevision: file.task ? String(revision) : '', htmlControls: false }} />
    {/if}
  </div>
</div>
{#if large}
  <div use:portal>
    <Modal fullBleed title="Preview of {name}" onclose={() => (large = false)}>
      <Self {itemId} {file} {files} {revision} {onopen} onclose={() => (large = false)} />
    </Modal>
  </div>
{/if}

<style>
  .asset { display: flex; flex-direction: column; gap: var(--sp-3); min-inline-size: 0; }
  .tools { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-4); min-inline-size: 0; }
  .name { flex: 1; font-size: var(--fs-m); font-weight: 500; }
  .dim, .note { font-size: var(--fs-s); color: var(--text-dim); }
  .end { display: inline-flex; align-items: center; gap: var(--sp-3); margin-inline-start: auto; }
  .note { margin: 0; overflow-wrap: anywhere; }
  .look { display: flex; flex-direction: column; block-size: clamp(420px, 72dvh, 900px); min-inline-size: 0; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; }
  .stage { flex: 1; min-block-size: 0; overflow: hidden; background: var(--surface-2); }
  .paper { position: relative; margin-inline: auto; transform-origin: 0 0; }
  .asset.large { block-size: 100%; gap: 0; background: var(--surface); }
  .large .tools { padding: var(--sp-3) var(--sp-5); border-block-end: 1px solid var(--border); }
  .large .note { padding: var(--sp-2) var(--sp-5); }
  .large .look { flex: 1; block-size: auto; min-block-size: 0; border: 0; border-radius: 0; }
</style>
