<script lang="ts">
  // This window's downloads. The files are in ~/Downloads; the list goes when
  // Otto quits, and clearing it deletes no file.
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import type { PageDownload } from '../../lib/nativeBrowser';
  import { nativePages } from './native/pages.svelte';

  let { onclose }: { onclose: () => void } = $props();
  const finished = $derived(nativePages.downloads.some((d) => d.state !== 'active'));

  function words(d: PageDownload): string {
    const from = d.from ? ` from ${d.from}` : '';
    switch (d.state) {
      case 'active': return `${formatBytes(d.received)}${d.total > 0 ? ` of ${formatBytes(d.total)}` : ''}${from}`;
      case 'done': return `${formatBytes(d.received || d.total)}${from}`;
      case 'cancelled': return `Canceled${from}`;
      default: return d.detail || `Failed${from}`;
    }
  }
</script>

<Modal title="Downloads" width={520} {onclose}>
  {#if nativePages.downloads.length === 0}
    <EmptyState icon="download" title="No downloads yet" body="Files you download in Otto’s browser go to your Downloads folder." />
  {:else}
    <ul data-testid="downloads">
      {#each nativePages.downloads as d (d.id)}
        <li>
          <Icon name={d.state === 'failed' ? 'warning' : 'download'} size={16} />
          <div class="what">
            <span class="name" title={d.name} dir="auto">{d.name}</span>
            <small class:failed={d.state === 'failed'} dir="auto">{words(d)}</small>
            {#if d.state === 'active'}
              <progress max={d.total > 0 ? d.total : undefined} value={d.total > 0 ? d.received : undefined} aria-label="Downloading {d.name}"></progress>
            {/if}
          </div>
          {#if d.state === 'active'}
            <button type="button" class="btn small" onclick={() => void nativePages.cancel(d.id)}>Cancel</button>
          {:else if d.state === 'done'}
            <button type="button" class="btn small" onclick={() => void nativePages.reveal(d.id)}>Show in Finder</button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#snippet footer()}
    {#if finished}<button type="button" class="btn ghost" title="The files stay where they are" onclick={() => nativePages.clearDownloads()}>Clear list</button>{/if}
    <button type="button" class="btn" onclick={onclose}>Done</button>
  {/snippet}
</Modal>

<style>
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: center; gap: var(--sp-5); padding-block: var(--sp-4); border-block-end: 1px solid var(--separator); }
  li:last-child { border-block-end: 0; }
  .what { flex: 1; min-inline-size: 0; }
  .name { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-m); }
  small { display: block; font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  small.failed { color: var(--danger); }
  progress { inline-size: 100%; block-size: 4px; margin-block-start: var(--sp-2); accent-color: var(--accent-solid); }
</style>
