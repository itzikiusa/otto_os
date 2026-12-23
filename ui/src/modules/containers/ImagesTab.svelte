<script lang="ts">
  import { getCollator } from '../../lib/intlCache';
  // Images tab: list local Docker images, pull from a registry, inspect
  // digests/tags, launch a container from an image, delete an image, or prune
  // dangling/unused images. All destructive actions confirm with danger: true.
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { containersApi } from '../../lib/api/containers';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { copyWithToast } from '../../lib/clipboard';
  import { formatBytes } from '../../lib/metric-format';
  import { plural } from '../../lib/plural';
  import { rel } from '../../lib/stores/now.svelte';
  import type { ImageSummary } from '../../lib/api/types/containers';
  import {
    RESOURCE_PAGE_SIZE,
    filterImages,
    imageDisplayName,
    imageUsageState,
    paginateItems,
    type ImagePullJob,
  } from './containers-util';

  interface Props {
    images: readonly ImageSummary[];
    usageUnknown?: boolean;
    loading: boolean;
    error: string | null;
    pulling: boolean;
    pullJob?: ImagePullJob | null;
    contextKey?: string;
    contextLabel?: string;
    onrefresh: () => void;
    onpull: () => void;
    oncancelpull?: () => void;
    onretrypull?: (reference: string) => void;
    ondismisspull?: () => void;
    onrunimage: (reference: string) => void;
  }

  let {
    images,
    usageUnknown = false,
    loading,
    error,
    pulling,
    pullJob = null,
    contextKey = '',
    contextLabel = 'the local Docker engine',
    onrefresh,
    onpull,
    oncancelpull,
    onretrypull,
    ondismisspull,
    onrunimage,
  }: Props = $props();

  type ImageSortKey = 'repo' | 'tag' | 'status' | 'created' | 'size';

  let query = $state('');
  let onlyDangling = $state(false);
  let sortKey = $state<ImageSortKey>('created');
  let sortDir = $state<'asc' | 'desc'>('desc');
  let page = $state(1);
  let busyId = $state<string | null>(null);
  let pruning = $state(false);
  let inspected = $state.raw<ImageSummary | null>(null);

  $effect(() => {
    void contextKey;
    inspected = null;
    page = 1;
  });

  $effect(() => {
    void query;
    void onlyDangling;
    page = 1;
  });

  function toggleSort(key: ImageSortKey): void {
    if (sortKey === key) {
      sortDir = sortDir === 'asc' ? 'desc' : 'asc';
    } else {
      sortKey = key;
      sortDir = key === 'created' || key === 'size' ? 'desc' : 'asc';
    }
  }

  function statusRank(img: ImageSummary): number {
    const usage = imageUsageState(img);
    if (usage === 'in_use') return 0;
    if (usage === 'unknown') return 1;
    if (img.dangling) return 3;
    return 2;
  }

  const imageCollator = getCollator();
  const visible = $derived.by(() => {
    const list = filterImages(images, query, onlyDangling);
    const dir = sortDir === 'asc' ? 1 : -1;
    if (sortKey === 'size') return [...list].sort((a, b) => (a.size_bytes - b.size_bytes) * dir);
    if (sortKey === 'created') return [...list].sort((a, b) => (a.created - b.created) * dir);
    if (sortKey === 'status') return [...list].sort((a, b) => (statusRank(a) - statusRank(b)) * dir);
    const decorated = list.map((img) => ({ img, name: imageDisplayName(img) }));
    decorated.sort((a, b) =>
      sortKey === 'tag'
        ? imageCollator.compare(a.name.tag, b.name.tag) * dir
        : (imageCollator.compare(a.name.repo, b.name.repo) || imageCollator.compare(a.name.tag, b.name.tag)) * dir,
    );
    return decorated.map((d) => d.img);
  });
  const paged = $derived(paginateItems(visible, page, RESOURCE_PAGE_SIZE));
  const totalBytes = $derived(images.reduce((sum, i) => sum + i.size_bytes, 0));
  const visibleBytes = $derived(visible.reduce((sum, i) => sum + i.size_bytes, 0));
  const pullLayerCount = $derived(pullJob ? Object.keys(pullJob.layers).length : 0);

  let destroyed = false;
  let confirming = false;
  $effect(() => () => { destroyed = true; });

  async function removeImage(img: ImageSummary): Promise<void> {
    if (busyId || pruning || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const startContext = contextKey;
    const { repo, tag } = imageDisplayName(img);
    const label = repo === '<untagged>' ? img.short_id : `${repo}:${tag}`;
    const usage = imageUsageState(img);
    confirming = true;
    let ok = false;
    try {
      ok = await confirmer.ask(
        usage === 'in_use'
          ? `“${label}” on ${contextLabel} is referenced by a container. Force removing it may leave stopped containers unable to restart.`
          : usage === 'unknown'
            ? `Container usage for “${label}” (${formatBytes(img.size_bytes)}) on ${contextLabel} could not be verified. Remove it anyway?`
            : `Remove image “${label}” (${formatBytes(img.size_bytes)}) from ${contextLabel}?`,
        {
          title: 'Remove image',
          confirmLabel: usage === 'in_use' ? 'Force remove image' : 'Remove image',
          danger: true,
        },
      );
    } finally {
      confirming = false;
    }
    if (!ok || contextKey !== startContext || (typeof destroyed === 'boolean' && destroyed) || busyId || pruning) return;
    busyId = img.id;
    try {
      await containersApi.removeImage(img.id, { force: img.in_use, expectedEngine: startContext });
      if (contextKey !== startContext || (typeof destroyed === 'boolean' && destroyed)) return;
      toasts.success('Image removed', label);
      onrefresh();
    } catch (e) {
      if (contextKey === startContext && !(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t remove image', e);
    } finally {
      busyId = null;
    }
  }

  async function pruneImages(): Promise<void> {
    if (busyId || pruning || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const startContext = contextKey;
    confirming = true;
    let ok = false;
    try {
      ok = await confirmer.ask(
        `Remove all dangling (untagged) images not used by any container on ${contextLabel}? This frees local disk space.`,
        {
          title: 'Prune dangling images',
          confirmLabel: 'Prune images',
          danger: true,
        },
      );
    } finally {
      confirming = false;
    }
    if (!ok || contextKey !== startContext || (typeof destroyed === 'boolean' && destroyed) || busyId || pruning) return;
    pruning = true;
    try {
      const res = await containersApi.pruneImages({ danglingOnly: true });
      if (contextKey !== startContext || (typeof destroyed === 'boolean' && destroyed)) return;
      const count = res.deleted.length;
      toasts.success(
        count > 0 ? `Pruned ${plural(count, 'image')}` : 'No dangling images to prune',
        res.space_reclaimed_bytes > 0 ? `Reclaimed ${formatBytes(res.space_reclaimed_bytes)}` : undefined,
      );
      onrefresh();
    } catch (e) {
      if (contextKey === startContext && !(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t prune images', e);
    } finally {
      pruning = false;
    }
  }
</script>

<div class="ct-res-view">
  <div class="ct-res-bar">
    <div class="ct-res-search">
      <Icon name="search" size={13} />
      <input
        class="ct-res-input"
        type="search"
        dir="auto"
        aria-label="Filter images"
        placeholder="Filter images by repository, tag, or ID…"
        bind:value={query}
      />
      {#if query}
        <button
          type="button"
          class="icon-btn"
          aria-label="Clear image filter"
          title="Clear image filter"
          onclick={() => (query = '')}
        >
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>

    <div class="segmented" role="group" aria-label="Image filter">
      <button
        type="button"
        class:active={!onlyDangling}
        aria-pressed={!onlyDangling}
        onclick={() => (onlyDangling = false)}
      >
        All
      </button>
      <button
        type="button"
        class:active={onlyDangling}
        aria-pressed={onlyDangling}
        onclick={() => (onlyDangling = true)}
      >
        Dangling
      </button>
    </div>

    <div class="ct-res-actions">
      <button type="button" class="btn small" disabled={pulling} onclick={onpull}>
        <Icon name="download" size={12} />
        {pulling ? 'Pulling…' : 'Pull image…'}
      </button>
      <button type="button" class="btn small danger" disabled={pruning || images.length === 0} onclick={() => void pruneImages()}>
        <Icon name="trash" size={12} />
        {pruning ? 'Pruning…' : 'Prune…'}
      </button>
    </div>
  </div>

  {#if pullJob}
    <div class="ct-pull-panel" data-testid="image-pull-panel">
      <div class="ct-pull-head">
        <span class="ct-mono ct-strong" dir="ltr">{pullJob.reference}</span>
        {#if pullJob.status === 'running'}
          <Badge tone="info" label="Pulling" dot live />
        {:else if pullJob.status === 'done'}
          <Badge tone="ok" label="Pulled" />
        {:else if pullJob.status === 'canceled'}
          <Badge tone="warn" label="Canceled" />
        {:else}
          <Badge tone="bad" label="Failed" />
        {/if}
        <span class="ct-pull-summary">
          {pullJob.summary}{#if pullLayerCount > 0} · {plural(pullLayerCount, 'layer')}{/if}
        </span>
        <span class="ct-pull-spacer"></span>
        {#if pullJob.status === 'running' && oncancelpull}
          <button type="button" class="btn small" onclick={oncancelpull}>Cancel</button>
        {:else if ondismisspull}
          <button
            type="button"
            class="icon-btn"
            aria-label="Dismiss pull status"
            title="Dismiss pull status"
            onclick={ondismisspull}
          >
            <Icon name="x" size={12} />
          </button>
        {/if}
      </div>
      {#if pullJob.status === 'error' || pullJob.status === 'canceled'}
        <LoadState
          variant="compact"
          what="image pull"
          error={pullJob.error ?? 'Image pull was canceled.'}
          onretry={onretrypull ? () => onretrypull(pullJob.reference) : undefined}
        />
      {/if}
    </div>
  {/if}

  {#if usageUnknown && images.length > 0}
    <div class="ct-usage-note">
      <Icon name="warning" size={12} />
      <span>Container usage couldn’t be verified — images without reported counts are marked “Usage unknown”.</span>
    </div>
  {/if}

  <LoadState
    what="images"
    {loading}
    {error}
    empty={images.length === 0}
    onretry={onrefresh}
  >
    {#snippet emptyView()}
      <EmptyState
        icon="layers"
        title="No local images"
        body="Pull an image from a registry to inspect or run it here."
        actionLabel="Pull image…"
        actionIcon="download"
        actionKind="secondary"
        onaction={onpull}
      />
    {/snippet}

    {#if visible.length === 0}
      <EmptyState
        icon="search"
        title="No matching images"
        body="Clear the search filter to see all local images."
        actionLabel="Clear filter"
        actionKind="secondary"
        onaction={() => {
          query = '';
          onlyDangling = false;
        }}
      />
    {:else}
      <div class="ct-table-wrap">
        <table class="ct-table">
          <thead>
            <tr>
              <th aria-sort={sortKey === 'repo' ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}>
                <button type="button" class="ct-sort-btn" onclick={() => toggleSort('repo')}>
                  Repository {sortKey === 'repo' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                </button>
              </th>
              <th aria-sort={sortKey === 'tag' ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}>
                <button type="button" class="ct-sort-btn" onclick={() => toggleSort('tag')}>
                  Tag {sortKey === 'tag' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                </button>
              </th>
              <th>ID</th>
              <th aria-sort={sortKey === 'status' ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}>
                <button type="button" class="ct-sort-btn" onclick={() => toggleSort('status')}>
                  Status {sortKey === 'status' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                </button>
              </th>
              <th aria-sort={sortKey === 'created' ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}>
                <button type="button" class="ct-sort-btn" onclick={() => toggleSort('created')}>
                  Created {sortKey === 'created' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                </button>
              </th>
              <th class="ct-num" aria-sort={sortKey === 'size' ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}>
                <button type="button" class="ct-sort-btn ct-sort-num" onclick={() => toggleSort('size')}>
                  Size {sortKey === 'size' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                </button>
              </th>
              <th class="ct-col-act"><span class="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody>
            {#each paged.items as img (img.id)}
              {@const { repo, tag } = imageDisplayName(img)}
              {@const ref = repo === '<untagged>' ? img.short_id : `${repo}:${tag}`}
              {@const usage = imageUsageState(img)}
              <tr>
                <td class="ct-mono ct-strong" dir="ltr" title={repo}>{repo}</td>
                <td class="ct-mono" dir="ltr" title={tag}>{tag}</td>
                <td>
                  <button
                    type="button"
                    class="ct-id-copy"
                    dir="ltr"
                    title="Copy image ID"
                    onclick={() => void copyWithToast(img.id, 'image ID')}
                  >
                    {img.short_id}
                  </button>
                </td>
                <td>
                  {#if usage === 'in_use'}
                    <Badge tone="ok" label="In use" />
                  {:else if usage === 'unknown'}
                    <Badge tone="warn" label="Usage unknown" />
                  {:else if img.dangling}
                    <Badge tone="warn" label="Dangling" />
                  {:else}
                    <Badge tone="neutral" label="Unused" />
                  {/if}
                </td>
                <td class="ct-dim">{rel(img.created * 1000)}</td>
                <td class="ct-num">{formatBytes(img.size_bytes)}</td>
                <td class="ct-col-act">
                  <div class="ct-row-acts">
                    <button
                      type="button"
                      class="icon-btn"
                      aria-label={`Run ${ref}`}
                      title={`Run ${ref}`}
                      onclick={() => onrunimage(ref)}
                    >
                      <Icon name="play" size={12} />
                    </button>
                    <button
                      type="button"
                      class="icon-btn"
                      aria-label={`Inspect ${ref}`}
                      title={`Inspect ${ref}`}
                      onclick={() => (inspected = img)}
                    >
                      <Icon name="info" size={13} />
                    </button>
                    <button
                      type="button"
                      class="icon-btn ct-danger-icon"
                      disabled={busyId === img.id}
                      aria-label={`Remove ${ref}`}
                      title={`Remove ${ref}`}
                      onclick={() => void removeImage(img)}
                    >
                      <Icon name="trash" size={13} />
                    </button>
                  </div>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="ct-res-foot">
        <span>{plural(visible.length, 'image')}{visible.length !== images.length ? ` of ${images.length}` : ''}</span>
        <span>·</span>
        <span>
          {visible.length !== images.length
            ? `Showing ${formatBytes(visibleBytes)} of ${formatBytes(totalBytes)}`
            : `Total ${formatBytes(totalBytes)}`}
        </span>
        {#if paged.pageCount > 1}
          <span class="ct-pager">
            <span>{paged.start}–{paged.end} of {paged.total}</span>
            <button type="button" class="btn small ghost" disabled={paged.page <= 1} onclick={() => (page = paged.page - 1)}>
              Previous
            </button>
            <button type="button" class="btn small ghost" disabled={paged.page >= paged.pageCount} onclick={() => (page = paged.page + 1)}>
              Next
            </button>
          </span>
        {/if}
      </div>
    {/if}
  </LoadState>
</div>

{#if inspected}
  {@const img = inspected}
  <Modal title="Image details" width={540} onclose={() => (inspected = null)}>
    <dl class="ct-inspect-dl">
      <dt>Image ID</dt>
      <dd class="ct-mono" dir="ltr">{img.id}</dd>
      <dt>Size</dt>
      <dd>{formatBytes(img.size_bytes)}</dd>
      <dt>Created</dt>
      <dd>{rel(img.created * 1000)}</dd>
      <dt>Tags</dt>
      <dd class="ct-mono" dir="ltr">
        {#if img.repo_tags.length > 0}
          {img.repo_tags.join('\n')}
        {:else}
          —
        {/if}
      </dd>
      <dt>Digests</dt>
      <dd class="ct-mono" dir="ltr">
        {#if img.repo_digests.length > 0}
          {img.repo_digests.join('\n')}
        {:else}
          —
        {/if}
      </dd>
    </dl>
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => void copyWithToast(img.id, 'image ID')}>
        <Icon name="copy" size={12} /> Copy ID
      </button>
      <button type="button" class="btn primary" onclick={() => (inspected = null)}>Close</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .ct-res-view {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-inline-size: 0;
  }
  .ct-res-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .ct-res-search {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1 1 220px;
    min-inline-size: 160px;
    max-inline-size: 360px;
    block-size: 28px;
    padding-inline: 8px 4px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .ct-res-search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .ct-res-input {
    flex: 1;
    min-inline-size: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    outline: none;
  }
  .ct-res-input::placeholder {
    color: var(--text-dim);
  }
  .ct-res-actions {
    margin-inline-start: auto;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .ct-table-wrap {
    overflow-x: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ct-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  .ct-table th {
    text-align: start;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding: 8px 10px;
    border-block-end: 1px solid var(--border);
    white-space: nowrap;
  }
  .ct-sort-btn {
    border: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .ct-sort-btn:hover {
    color: var(--text);
  }
  .ct-sort-num {
    margin-inline-start: auto;
  }
  .ct-table td {
    padding: 6px 10px;
    border-block-end: 1px solid var(--border);
    vertical-align: middle;
    max-inline-size: 320px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ct-table tbody tr:last-child td {
    border-block-end: 0;
  }
  .ct-table tbody tr:hover {
    background: var(--hover);
  }
  .ct-num {
    text-align: end;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .ct-col-act {
    inline-size: 88px;
    text-align: end;
  }
  .ct-row-acts {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .ct-id-copy {
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .ct-id-copy:hover {
    color: var(--accent-text);
  }
  .ct-mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .ct-strong {
    font-weight: 500;
  }
  .ct-dim {
    color: var(--text-dim);
    white-space: nowrap;
  }
  .ct-danger-icon:hover {
    color: var(--danger);
    background: var(--danger-soft);
  }
  .ct-res-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .ct-pager {
    margin-inline-start: auto;
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .ct-pull-panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ct-pull-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .ct-pull-summary {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ct-pull-spacer {
    flex: 1;
  }
  .ct-usage-note {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
  }
  .ct-inspect-dl {
    margin: 0;
    display: grid;
    grid-template-columns: 96px minmax(0, 1fr);
    gap: 8px 12px;
    font-size: var(--fs-s);
  }
  .ct-inspect-dl dt {
    color: var(--text-dim);
    font-weight: 500;
  }
  .ct-inspect-dl dd {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .sr-only {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
  }
</style>
