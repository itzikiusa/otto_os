<script lang="ts" module>
  import { getCollator } from '../../lib/intlCache';
  const VOL_COLLATOR = getCollator();
</script>

<script lang="ts">
  // Volumes tab: list local Docker volumes, inspect mountpoint/labels, delete
  // individual volumes, or prune unused volumes. All destructive actions gate
  // through confirmer.ask({ danger: true }).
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
  import type { VolumeSummary } from '../../lib/api/types/containers';
  import {
    RESOURCE_PAGE_SIZE,
    filterVolumes,
    paginateItems,
    volumeSizeLabel,
    volumeUsageState,
  } from './containers-util';

  interface Props {
    volumes: readonly VolumeSummary[];
    loading: boolean;
    error: string | null;
    contextKey?: string;
    contextLabel?: string;
    onrefresh: () => void;
    onreview: () => Promise<void>;
  }

  let {
    volumes,
    loading,
    error,
    contextKey = '',
    contextLabel = 'the local Docker engine',
    onrefresh,
    onreview,
  }: Props = $props();

  type VolumeSortKey = 'name' | 'driver' | 'status' | 'created' | 'size';

  let query = $state('');
  let onlyUnused = $state(false);
  let sortKey = $state<VolumeSortKey>('name');
  let sortDir = $state<'asc' | 'desc'>('asc');
  let page = $state(1);
  let busyName = $state<string | null>(null);
  let pruning = $state(false);
  let references = $state<string[]>([]);
  let referenceError = $state('');
  let reading = $state(false);
  let retry = $state(0);
  let inspected = $state.raw<VolumeSummary | null>(null);

  $effect(() => {
    void contextKey;
    inspected = null;
    page = 1;
  });

  $effect(() => {
    void query;
    void onlyUnused;
    page = 1;
  });

  $effect(() => {
    void retry;
    const volume = inspected;
    if (!volume) return;
    const ac = new AbortController();
    references = [];
    referenceError = '';
    reading = true;
    containersApi.list({ all: true }, ac.signal, contextKey).then((res) => {
      if (ac.signal.aborted) return;
      references = res.containers.filter((c) => c.volume_names?.includes(volume.name))
        .map((c) => `${c.compose_project || 'Standalone'} · ${c.name} (${c.state})`);
      if (res.truncated) referenceError = 'Incomplete container inventory.';
    }, () => { if (!ac.signal.aborted) referenceError = 'Couldn’t read volume references.'; })
      .finally(() => { if (!ac.signal.aborted) reading = false; });
    return () => ac.abort();
  });

  function toggleSort(key: VolumeSortKey): void {
    if (sortKey === key) {
      sortDir = sortDir === 'asc' ? 'desc' : 'asc';
    } else {
      sortKey = key;
      sortDir = key === 'created' || key === 'size' ? 'desc' : 'asc';
    }
  }

  function usageRank(v: VolumeSummary): number {
    const u = volumeUsageState(v);
    if (u === 'in_use') return 0;
    if (u === 'unknown') return 1;
    return 2;
  }

  const visible = $derived.by(() => {
    const list = filterVolumes(volumes, query, onlyUnused);
    const dir = sortDir === 'asc' ? 1 : -1;
    if (sortKey === 'created') {
      const dec = list.map((v) => ({ v, ts: v.created_at ? Date.parse(v.created_at) || 0 : 0 }));
      dec.sort((a, b) => (a.ts - b.ts) * dir);
      return dec.map((d) => d.v);
    }
    return list.sort((a, b) => {
      if (sortKey === 'driver') return VOL_COLLATOR.compare(a.driver, b.driver) * dir;
      if (sortKey === 'status') return (usageRank(a) - usageRank(b)) * dir;
      if (sortKey === 'size') {
        const sa = a.size_bytes != null && a.size_bytes >= 0 ? a.size_bytes : -1;
        const sb = b.size_bytes != null && b.size_bytes >= 0 ? b.size_bytes : -1;
        return (sa - sb) * dir;
      }
      return VOL_COLLATOR.compare(a.name, b.name) * dir;
    });
  });
  const paged = $derived(paginateItems(visible, page, RESOURCE_PAGE_SIZE));

  const totalSize = $derived(volumeSizeLabel(volumes));
  const visibleSize = $derived(visible.length === volumes.length ? totalSize : volumeSizeLabel(visible));

  let destroyed = false;
  let confirming = false;
  $effect(() => () => { destroyed = true; });

  async function removeVolume(vol: VolumeSummary): Promise<void> {
    if (busyName || pruning || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const startContext = contextKey;
    const unknownUsage = volumeUsageState(vol) === 'unknown';
    confirming = true;
    let ok = false;
    try {
      ok = await confirmer.ask(
        unknownUsage
          ? `Delete volume “${vol.name}” on ${contextLabel}? Container references for this volume couldn’t be verified, and all stored data will be permanently lost.`
          : `Delete volume “${vol.name}” on ${contextLabel}? All data stored in this volume will be permanently lost.`,
        {
          title: 'Delete volume',
          confirmLabel: 'Delete volume',
          danger: true,
        },
      );
    } finally {
      confirming = false;
    }
    if (!ok || contextKey !== startContext || (typeof destroyed === 'boolean' && destroyed) || busyName || pruning) return;
    busyName = vol.name;
    try {
      await containersApi.removeVolume(vol.name, {}, startContext);
      if (contextKey !== startContext || (typeof destroyed === 'boolean' && destroyed)) return;
      toasts.success('Volume deleted', vol.name);
      onrefresh();
    } catch (e) {
      if (contextKey === startContext && !(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t delete volume', e);
    } finally {
      busyName = null;
    }
  }

  async function pruneVolumes(): Promise<void> {
    if (busyName || pruning || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    pruning = true;
    try {
      if (!/^[a-f0-9]{64}$/.test(contextKey)) {
        await confirmer.ask('Refresh the Docker context to review ownership safely.', { title: 'Engine identity unavailable', confirmLabel: 'Close', danger: false });
        return;
      }
      await onreview();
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
        aria-label="Filter volumes"
        placeholder="Filter volumes by name, driver, or path…"
        bind:value={query}
      />
      {#if query}
        <button
          type="button"
          class="icon-btn"
          aria-label="Clear volume filter"
          title="Clear volume filter"
          onclick={() => (query = '')}
        >
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>

    <div class="segmented" role="group" aria-label="Volume filter">
      <button
        type="button"
        class:active={!onlyUnused}
        aria-pressed={!onlyUnused}
        onclick={() => (onlyUnused = false)}
      >
        All
      </button>
      <button
        type="button"
        class:active={onlyUnused}
        aria-pressed={onlyUnused}
        onclick={() => (onlyUnused = true)}
      >
        Unused
      </button>
    </div>

    <div class="ct-res-actions">
      <button
        type="button"
        class="btn small"
        disabled={pruning || volumes.length === 0}
        onclick={() => void pruneVolumes()}
      >
        <Icon name="info" size={12} />
        {pruning ? 'Reviewing…' : 'Review usage…'}
      </button>
    </div>
  </div>

  <LoadState
    what="volumes"
    {loading}
    {error}
    empty={volumes.length === 0}
    onretry={onrefresh}
  >
    {#snippet emptyView()}
      <EmptyState
        icon="db"
        title="No volumes yet"
        body="Named and anonymous Docker volumes created by containers will appear here."
      />
    {/snippet}

    {#if visible.length === 0}
      <EmptyState
        icon="search"
        title="No matching volumes"
        body="Clear the search filter to see all volumes."
        actionLabel="Clear filter"
        actionKind="secondary"
        onaction={() => {
          query = '';
          onlyUnused = false;
        }}
      />
    {:else}
      <div class="ct-table-wrap">
        <table class="ct-table">
          <thead>
            <tr>
              <th aria-sort={sortKey === 'name' ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}>
                <button type="button" class="ct-sort-btn" onclick={() => toggleSort('name')}>
                  Name {sortKey === 'name' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                </button>
              </th>
              <th aria-sort={sortKey === 'driver' ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}>
                <button type="button" class="ct-sort-btn" onclick={() => toggleSort('driver')}>
                  Driver {sortKey === 'driver' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                </button>
              </th>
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
            {#each paged.items as vol (vol.name)}
              {@const usage = volumeUsageState(vol)}
              <tr>
                <td class="ct-mono ct-strong" dir="ltr" title={vol.name}>{vol.name}</td>
                <td>{vol.driver}</td>
                <td>
                  {#if usage === 'in_use'}
                    <Badge tone="ok" label="In use" />
                  {:else if usage === 'unknown'}
                    <Badge tone="warn" label="Usage unknown" />
                  {:else}
                    <Badge tone="neutral" label="Unused" />
                  {/if}
                </td>
                <td class="ct-dim">{vol.created_at ? rel(vol.created_at) : '—'}</td>
                <td class="ct-num">
                  {vol.size_bytes != null && vol.size_bytes >= 0 ? formatBytes(vol.size_bytes) : '—'}
                </td>
                <td class="ct-col-act">
                  <div class="ct-row-acts">
                    <button
                      type="button"
                      class="icon-btn"
                      aria-label={`Inspect volume ${vol.name}`}
                      title={`Inspect volume ${vol.name}`}
                      onclick={() => (inspected = vol)}
                    >
                      <Icon name="info" size={13} />
                    </button>
                    <button
                      type="button"
                      class="icon-btn ct-danger-icon"
                      disabled={busyName === vol.name || usage === 'in_use'}
                      aria-label={`Delete volume ${vol.name}`}
                      title={usage === 'in_use'
                        ? 'In use by a container'
                        : usage === 'unknown'
                          ? `Delete volume ${vol.name} (usage unknown)`
                          : `Delete volume ${vol.name}`}
                      onclick={() => void removeVolume(vol)}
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
        <span>{plural(visible.length, 'volume')}{visible.length !== volumes.length ? ` of ${volumes.length}` : ''}</span>
        {#if totalSize}
          <span>·</span>
          {#if visible.length === volumes.length}
            <span>Total {totalSize}</span>
          {:else if visibleSize}
            <span>Showing {visibleSize} of {totalSize}</span>
          {:else}
            <span>Filtered size unknown · Total {totalSize}</span>
          {/if}
        {/if}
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
  {@const vol = inspected}
  {@const labels = Object.entries(vol.labels ?? {})}
  <Modal title="Volume details" width={540} onclose={() => (inspected = null)}>
    <dl class="ct-inspect-dl">
      <dt>Name</dt>
      <dd class="ct-mono" dir="ltr">{vol.name}</dd>
      <dt>Projects</dt>
      <dd>
        {#if vol.labels['com.docker.compose.project']}Owner · {vol.labels['com.docker.compose.project']}{/if}
        <LoadState variant="compact" what="volume references" empty={reading || (!!referenceError && !references.length)} loading={reading} error={referenceError} onretry={() => retry++}>
          {#each references as ref}<div>{ref}</div>{:else}No attached containers found.{/each}
        </LoadState>
      </dd>
      <dt>Driver</dt>
      <dd>{vol.driver} ({vol.scope})</dd>
      <dt>Mountpoint</dt>
      <dd class="ct-mono" dir="ltr">{vol.mountpoint || '—'}</dd>
      {#if vol.created_at}
        <dt>Created</dt>
        <dd>{rel(vol.created_at)}</dd>
      {/if}
      {#if labels.length > 0}
        <dt>Labels</dt>
        <dd class="ct-mono" dir="ltr">{labels.map(([k, v]) => `${k}=${v}`).join('\n')}</dd>
      {/if}
    </dl>
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => void copyWithToast(vol.mountpoint || vol.name, 'volume path')}>
        <Icon name="copy" size={12} /> Copy path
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
    inline-size: 64px;
    text-align: end;
  }
  .ct-row-acts {
    display: inline-flex;
    align-items: center;
    gap: 2px;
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
