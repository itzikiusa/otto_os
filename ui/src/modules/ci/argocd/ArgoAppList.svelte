<script lang="ts">
  // The Argo CD console's applications pane (DESIGN §8, mockups 6 and phone 9):
  // filter, the All / Out of sync / Unhealthy chips, then the applications
  // grouped by project — each group folds and is remembered — as two-line rows
  // (name; sync, health, version and age). Virtualized: every row has the one
  // height, group rows included. Typing filters in memory, no request.
  import type { ArgoCdApp } from '../../../lib/api/types';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import StatusBadge from '../../../lib/components/StatusBadge.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { radioKey } from '../../../lib/radioKey';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { appRows, appVersion, chipCounts, healthTone, syncTone, type AppChip, type AppRow } from './argoModel';
  import { keepScroll } from './keepScroll';

  interface Props {
    apps: readonly ArgoCdApp[];
    q: string;
    chip: AppChip;
    folded: ReadonlySet<string>;
    selected: string | null;
    scroll: number;
    /** A refresh failed while the list is shown. */
    error: string;
    menu: () => MenuItem[];
    onq: (q: string) => void;
    onchip: (c: AppChip) => void;
    onfold: (project: string) => void;
    onselect: (key: string) => void;
    onscroll: (top: number) => void;
    onretry: () => void;
  }
  let { apps, q, chip, folded, selected, scroll, error, menu, onq, onchip, onfold, onselect, onscroll, onretry }: Props = $props();

  const rows = $derived(appRows(apps, q, chip, folded));
  const counts = $derived(chipCounts(apps));
  const shown = $derived(rows.reduce((n, r) => n + (r.kind === 'group' ? r.count : 0), 0));
  const rowH = $derived(viewport.navDrawer ? 64 : 48);
  const CHIPS: { id: AppChip; label: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'outofsync', label: 'Out of sync' },
    { id: 'unhealthy', label: 'Unhealthy' },
  ];
  const at = (a: ArgoCdApp) => a.operation?.finished_at ?? a.reconciled_at;
</script>

<ListPane count={apps.length} {menu} testid="argo-apps">
  {#snippet searchRow()}
    <input
      class="input"
      dir="auto"
      type="search"
      aria-label="Filter applications"
      placeholder="Filter applications…"
      value={q}
      oninput={(e) => onq(e.currentTarget.value)}
      data-testid="argo-filter"
    />
    {#if q}<span class="of">{shown} of {apps.length}</span>{/if}
  {/snippet}
  {#snippet filterRow()}
    <div class="chips" role="radiogroup" aria-label="Show">
      {#each CHIPS as c (c.id)}
        {@const n = c.id === 'all' ? null : counts[c.id]}
        <button type="button" class="chip-btn" class:on={chip === c.id} role="radio" aria-checked={chip === c.id} tabindex={chip === c.id ? 0 : -1} onkeydown={radioKey} onclick={() => onchip(c.id)}>
          {c.label}{#if n !== null}&nbsp;<span class="n">{n}</span>{/if}
        </button>
      {/each}
    </div>
  {/snippet}
  <div class="wrap" use:keepScroll={{ top: scroll, ready: rows.length > 0, onscroll, inner: '.vlist' }}>
    <LoadState what="the applications" {error} {onretry} variant="compact" />
    {#if rows.length === 0}
      <p class="none">No application matches.{#if q || chip !== 'all'} <button type="button" class="btn link small" onclick={() => { onq(''); onchip('all'); }}>Show all</button>{/if}</p>
    {:else}
      <VirtualList items={rows} estimateHeight={rowH} class="argo-vlist" key={(r: AppRow) => (r.kind === 'group' ? `g:${r.project}` : r.key)}>
        {#snippet row(r: AppRow)}
          {#if r.kind === 'group'}
            <button type="button" class="group" style:block-size="{rowH}px" aria-expanded={r.open} onclick={() => onfold(r.project)} data-side-row>
              <Icon name={r.open ? 'chevronDown' : 'chevronRight'} size={12} />
              <span class="gname">{r.project}</span>
              <span class="gcount">{r.count}</span>
            </button>
          {:else}
            {@const a = r.app}
            <button
              type="button"
              class="app"
              class:sel={r.key === selected}
              style:block-size="{rowH}px"
              aria-current={r.key === selected ? 'true' : undefined}
              title="{a.name} · {a.project} · {a.destination.name ?? a.destination.server ?? ''} {a.destination.namespace ?? ''}{a.revision ? ` · ${a.revision}` : ''}"
              onclick={() => onselect(r.key)}
              data-side-row
              data-testid="argo-app-row"
            >
              <span class="l1">
                <span class="name mono" dir="ltr" title={a.name}>{a.name}</span>
                <RelTime iso={at(a)} class="age" fallback="" />
              </span>
              <span class="l2">
                <StatusBadge tone={syncTone(a.sync)} label={a.sync} dot={false} />
                <StatusBadge tone={healthTone(a.health)} label={a.health} dot={false} title={a.health_message} />
                <span class="ver mono" dir="ltr">{appVersion(a)}</span>
              </span>
            </button>
          {/if}
        {/snippet}
      </VirtualList>
    {/if}
  </div>
</ListPane>

<style>
  .of {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    padding-inline-start: 8px;
  }
  .chips {
    display: flex;
    gap: 6px;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .chip-btn {
    flex: none;
    min-block-size: 26px;
    padding: 0 10px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  @media (pointer: coarse) {
    .chip-btn {
      min-block-size: 44px;
      padding: 0 14px;
    }
  }
  .chip-btn.on {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .n {
    font-variant-numeric: tabular-nums;
  }
  .wrap {
    block-size: 100%;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .wrap :global(.argo-vlist) {
    flex: 1;
    min-block-size: 0;
  }
  .group,
  .app {
    display: flex;
    inline-size: 100%;
    box-sizing: border-box;
    border: 0;
    background: transparent;
    color: var(--text);
    text-align: start;
    cursor: pointer;
    padding: 0 12px;
  }
  .group {
    align-items: flex-end;
    gap: 6px;
    padding-block-end: 6px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .gname {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .app {
    flex-direction: column;
    justify-content: center;
    gap: 2px;
    border-radius: var(--radius-s);
  }
  .app:hover {
    background: var(--hover);
  }
  .app.sel {
    background: var(--accent-soft);
  }
  .l1,
  .l2 {
    display: flex;
    align-items: center;
    gap: 6px;
    inline-size: 100%;
    min-inline-size: 0;
  }
  .name {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-s);
    font-weight: 500;
    text-align: start;
  }
  .l1 :global(.age) {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ver {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .none {
    margin: 0;
    padding: 16px 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
