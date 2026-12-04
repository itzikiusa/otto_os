<script lang="ts">
  // The Containers tab's list pane (the shared ListPane inside ContainersPage's
  // ListDetail): "Containers N · Run · ⋯", the search row, the state filter
  // row, Compose projects as folding sections with their stack Start / Restart
  // / Stop, rows with state word, health, image and ports, and the count in
  // the footer. Rows draw their own three lines with the global .side-row
  // classes (one look, one keyboard walk).
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { plural } from '../../lib/plural';
  import type { ContainerSummary } from '../../lib/api/types/containers';
  import type { ContainerLifecycleAction } from './containersStore.svelte';
  import {
    computeStackStats,
    containerHealthInfo,
    containerStateInfo,
    filterIndexedContainers,
    flattenContainerGroups,
    groupContainersByProject,
    indexContainers,
    type ContainerDetailTab,
    type ContainerStateFilter,
  } from './containers-util';

  interface Props {
    containers: readonly ContainerSummary[];
    truncated?: boolean;
    selectedId: string | null;
    busyIds: ReadonlySet<string>;
    busyStacks: ReadonlySet<string>;
    onselect: (id: string) => void;
    onopentab?: (id: string, tab: ContainerDetailTab) => void;
    onaction: (c: ContainerSummary, action: ContainerLifecycleAction) => void;
    onstackaction: (project: string, action: 'start' | 'stop' | 'restart') => void;
    onopenrun: () => void;
    onrefresh: () => void;
  }

  let {
    containers,
    truncated = false,
    selectedId,
    busyIds,
    busyStacks,
    onselect,
    onopentab,
    onaction,
    onstackaction,
    onopenrun,
    onrefresh,
  }: Props = $props();

  let query = $state('');
  let debouncedQuery = $state('');
  let stateFilter = $state<ContainerStateFilter>('all');
  let collapsed = $state<Record<string, boolean>>({});

  $effect(() => {
    const q = query;
    if (!q) {
      debouncedQuery = '';
      return;
    }
    const timer = setTimeout(() => {
      debouncedQuery = q;
    }, 80);
    return () => clearTimeout(timer);
  });

  // Pre-index searchable text, state buckets, ports, and unfiltered stack counts once per inventory.
  const indexed = $derived(indexContainers(containers));
  const indexById = $derived(new Map(indexed.map((item) => [item.container.id, item])));
  const fullStackStats = $derived(computeStackStats(containers));

  const counts = $derived.by(() => {
    let running = 0;
    let paused = 0;
    let stopped = 0;
    for (const item of indexed) {
      if (item.stateBucket === 'running') running += 1;
      else if (item.stateBucket === 'paused') paused += 1;
      else stopped += 1;
    }
    return { running, paused, stopped };
  });

  const filteredIndexed = $derived(filterIndexedContainers(indexed, debouncedQuery, stateFilter));
  const filtered = $derived(filteredIndexed.map((item) => item.container));
  const groups = $derived(groupContainersByProject(filtered));
  const flatRows = $derived(flattenContainerGroups(groups, collapsed, fullStackStats, indexById));
  const selectedRowIndex = $derived(
    selectedId ? flatRows.findIndex((r) => r.kind === 'container' && r.container.id === selectedId) : -1,
  );

  function toggleGroup(key: string): void {
    collapsed = { ...collapsed, [key]: !collapsed[key] };
  }


  function openRowMenu(e: MouseEvent, c: ContainerSummary): void {
    e.preventDefault();
    const st = c.state.toLowerCase();
    const running = st === 'running';
    const paused = st === 'paused';
    const items: MenuItem[] = [];
    if (paused) {
      items.push({ label: 'Resume', icon: 'play', action: () => onaction(c, 'unpause') });
    } else if (running) {
      items.push(
        { label: 'Restart…', icon: 'refresh', action: () => onaction(c, 'restart') },
        { label: 'Pause', icon: 'pause', action: () => onaction(c, 'pause') },
        { label: 'Stop…', icon: 'stop', action: () => onaction(c, 'stop') },
      );
    } else {
      items.push({ label: 'Start', icon: 'play', action: () => onaction(c, 'start') });
    }
    if (onopentab) {
      items.push(
        { separator: true },
        { label: 'View logs', icon: 'editorLines', action: () => onopentab(c.id, 'logs') },
        { label: 'Open terminal', icon: 'terminal', disabled: !running, action: () => onopentab(c.id, 'terminal') },
      );
    }
    items.push({ separator: true });
    if (running || paused) {
      items.push({ label: 'Kill (SIGKILL)…', icon: 'zap', danger: true, action: () => onaction(c, 'kill') });
    }
    items.push({ label: 'Remove container…', icon: 'trash', danger: true, action: () => onaction(c, 'remove') });
    ctxMenu.show(e, items);
  }

  function dotToneClass(state: string): string {
    const info = containerStateInfo(state);
    if (info.tone === 'ok') return 'ct-dot-ok';
    if (info.tone === 'warn') return 'ct-dot-warn';
    if (info.tone === 'bad') return 'ct-dot-bad';
    if (info.tone === 'info') return 'ct-dot-info';
    return 'ct-dot-idle';
  }
</script>

<ListPane
  count={containers.length}
  primary={{ icon: 'play', label: 'Run container…', onclick: onopenrun, testid: 'containers-run' }}
  menu={() => [{ label: 'Refresh', icon: 'refresh', action: onrefresh }]}
  testid="containers-list"
>
  {#snippet searchRow()}
    <div class="ct-search">
      <Icon name="search" size={14} />
      <input type="search" dir="auto" aria-label="Filter containers" placeholder="Filter containers, images, ports…" bind:value={query} />
      {#if query}
        <button type="button" class="icon-btn" aria-label="Clear filter" title="Clear filter" onclick={() => (query = '')}>
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>
  {/snippet}
  {#snippet filterRow()}
    <div class="segmented ct-state-filter" role="group" aria-label="Filter by state">
      <button type="button" class:active={stateFilter === 'all'} aria-pressed={stateFilter === 'all'} onclick={() => (stateFilter = 'all')}>
        All <span class="ct-seg-count">{containers.length}</span>
      </button>
      <button type="button" class:active={stateFilter === 'running'} aria-pressed={stateFilter === 'running'} onclick={() => (stateFilter = 'running')}>
        Running <span class="ct-seg-count">{counts.running}</span>
      </button>
      {#if counts.paused > 0 || stateFilter === 'paused'}
        <button type="button" class:active={stateFilter === 'paused'} aria-pressed={stateFilter === 'paused'} onclick={() => (stateFilter = 'paused')}>
          Paused <span class="ct-seg-count">{counts.paused}</span>
        </button>
      {/if}
      <button type="button" class:active={stateFilter === 'stopped'} aria-pressed={stateFilter === 'stopped'} onclick={() => (stateFilter = 'stopped')}>
        Stopped <span class="ct-seg-count">{counts.stopped}</span>
      </button>
    </div>
  {/snippet}
  {#snippet footer()}
    <span>
      {plural(filtered.length, 'container')}{filtered.length !== containers.length ? ` of ${containers.length}` : ''}{truncated ? ' (partial)' : ''}
    </span>
  {/snippet}

  {#if truncated}
    <div class="ct-list-warn">
      <Icon name="warning" size={12} />
      <span>Inventory exceeded the 16 MiB cap — showing the first {containers.length} containers.</span>
    </div>
  {/if}

  {#if flatRows.length === 0}
    <EmptyState
      icon="search"
      title="No matching containers"
      body="Try clearing the search or switching the state filter."
      actionLabel="Clear filters"
      actionKind="secondary"
      onaction={() => {
        query = '';
        stateFilter = 'all';
      }}
    />
  {:else}
    <div class="ct-list-wrap">
      <VirtualList
        items={flatRows}
        estimateHeight={54}
        overscan={10}
        pinnedIndex={selectedRowIndex}
        class="ct-list-vlist"
        key={(item) => item.key}
      >
        {#snippet row(item)}
          {#if item.kind === 'group'}
            {@const group = item.group}
            {@const open = !collapsed[group.key]}
            {@const stackBusy = group.project ? busyStacks.has(group.project) : false}
            <div class="side-section-head ct-stack-head" class:folded={!open}>
              <button
                type="button"
                class="ssh-btn"
                data-side-row
                data-side-toggle
                aria-expanded={open}
                onclick={() => toggleGroup(group.key)}
              >
                <span class="ssh-title">{group.label}</span>
                <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
              </button>
              <span
                class="ssh-count"
                title={item.isFiltered
                  ? `Showing ${group.totalCount} of ${item.fullTotal} in stack (${item.fullRunning}/${item.fullTotal} running total)`
                  : `${group.runningCount} of ${group.totalCount} running`}
              >
                {group.runningCount}/{group.totalCount}{#if item.isFiltered} ({item.fullTotal}){/if}
              </span>
              {#if group.project}
                {@const proj = group.project}
                <button
                  type="button"
                  class="icon-btn"
                  disabled={stackBusy || item.fullRunning === item.fullTotal}
                  aria-label="Start stack {proj} ({item.fullTotal} containers)"
                  title="Start all {plural(item.fullTotal, 'container')} in stack {proj}"
                  onclick={() => onstackaction(proj, 'start')}
                >
                  <Icon name="play" size={12} />
                </button>
                <button
                  type="button"
                  class="icon-btn"
                  disabled={stackBusy || item.fullRunning === 0}
                  aria-label="Restart stack {proj} ({item.fullTotal} containers)"
                  title="Restart all {plural(item.fullTotal, 'container')} in stack {proj}…"
                  onclick={() => onstackaction(proj, 'restart')}
                >
                  <Icon name="refresh" size={12} />
                </button>
                <button
                  type="button"
                  class="icon-btn"
                  disabled={stackBusy || item.fullRunning === 0}
                  aria-label="Stop stack {proj} ({item.fullRunning} running)"
                  title="Stop {plural(item.fullRunning, 'running container')} in stack {proj}…"
                  onclick={() => onstackaction(proj, 'stop')}
                >
                  <Icon name="stop" size={12} />
                </button>
              {/if}
            </div>
          {:else}
            {@const c = item.container}
            {@const active = c.id === selectedId}
            {@const st = containerStateInfo(c.state)}
            {@const health = containerHealthInfo(c.health)}
            {@const busy = busyIds.has(c.id)}
            <div class="side-row two-line ct-row" class:selected={active}>
              <button
                type="button"
                class="side-row-main ct-item"
                data-side-row
                aria-current={active ? 'true' : undefined}
                data-testid="container-row"
                data-container-id={c.id}
                onclick={() => onselect(c.id)}
                oncontextmenu={(e) => openRowMenu(e, c)}
                use:rowMenu
              >
                <span class="ct-dot {dotToneClass(c.state)}" class:live={st.live} title={st.label} aria-hidden="true"></span>
                <span class="side-row-text">
                  <span class="ct-item-top">
                    <span class="side-row-title ct-item-name" dir="auto" title={c.name}>{c.name}</span>
                    <span class="ct-item-state" data-testid="container-state">{st.label}</span>
                    {#if health}
                      <span class="ct-health ct-health-{health.tone}" title={`Health: ${health.label}`}>{health.label}</span>
                    {/if}
                  </span>
                  <span class="side-row-meta ct-item-sub">
                    <span class="ct-item-image" dir="ltr" title={c.image}>{c.image}</span>
                    {#if item.service && item.service !== c.name}
                      <span aria-hidden="true">·</span>
                      <span class="ct-item-svc">{item.service}</span>
                    {/if}
                  </span>
                  {#if busy}
                    <span class="ct-item-meta ct-item-busy">Working…</span>
                  {:else if item.portsSummary}
                    <span class="ct-item-meta ct-item-ports" dir="ltr" title={item.portsSummary}>{item.portsSummary}</span>
                  {/if}
                </span>
              </button>
              <button type="button" class="icon-btn side-row-more" tabindex="-1" aria-label="{c.name} actions" title="More" onclick={(e) => openRowMenu(e, c)}>
                <Icon name="more" size={14} />
              </button>
            </div>
          {/if}
        {/snippet}
      </VirtualList>
    </div>
  {/if}
</ListPane>

<style>
  /* One clear button: ours, not WebKit's as well (the Threads search field). */
  .ct-search {
    display: flex;
    align-items: center;
    gap: 6px;
    block-size: 28px;
    padding-inline: 8px 2px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
  }
  .ct-search:focus-within {
    color: var(--text);
    border-color: var(--accent-text);
  }
  .ct-search input::-webkit-search-cancel-button {
    display: none;
  }
  .ct-search input {
    flex: 1;
    min-width: 0;
    block-size: 100%;
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    outline: none;
  }
  @media (pointer: coarse) {
    .ct-search {
      block-size: 36px;
    }
  }
  .ct-state-filter {
    display: flex;
    inline-size: 100%;
  }
  .ct-state-filter > button {
    flex: 1;
    justify-content: center;
    gap: 4px;
  }
  .ct-seg-count {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .ct-list-warn {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    margin-block-end: 6px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
  }
  .ct-list-wrap {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
  }
  .ct-list-wrap :global(.ct-list-vlist) {
    flex: 1;
    min-block-size: 0;
  }
  .ct-stack-head {
    position: static;
  }
  /* Three lines (name · state · health / image · service / ports): the row
     grows past the two-line 44 px and the dot sits on the first line. */
  .ct-item {
    align-items: flex-start;
    padding-block: 6px;
  }
  .ct-item-top {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
  }
  .ct-item-name {
    flex: 1;
  }
  .ct-item-state {
    flex: none;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ct-health {
    flex: none;
    font-size: var(--fs-xs);
  }
  .ct-health-ok {
    color: var(--success);
  }
  .ct-health-bad {
    color: var(--danger);
  }
  .ct-health-warn {
    color: var(--warning);
  }
  .ct-item-sub {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .ct-item-image {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
  }
  .ct-item-svc {
    flex: none;
  }
  .ct-item-meta {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-xs);
  }
  .ct-item-ports {
    font-family: var(--font-mono);
    color: var(--accent-text);
  }
  .ct-item-busy {
    color: var(--warning);
  }
  .ct-dot {
    flex: none;
    inline-size: 8px;
    block-size: 8px;
    margin-block-start: 6px;
    border-radius: 50%;
  }
  .ct-dot-ok {
    background: var(--status-working);
  }
  .ct-dot-warn {
    background: var(--status-warn);
  }
  .ct-dot-bad {
    background: var(--status-exited);
  }
  .ct-dot-info {
    background: var(--info);
  }
  .ct-dot-idle {
    background: var(--status-idle);
  }
  .ct-dot.live {
    animation: otto-pulse 1.8s ease-in-out infinite;
  }
  @media (prefers-reduced-motion: reduce) {
    .ct-dot.live {
      animation: none;
    }
  }
</style>
