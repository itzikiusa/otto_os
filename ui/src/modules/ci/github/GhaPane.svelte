<script module lang="ts">
  import { getDateTimeFormat, getNumberFormat } from '../../../lib/intlCache';
  const GHA_INT_FMT = getNumberFormat();
  const GHA_TIME_FMT = getDateTimeFormat([], { hour: '2-digit', minute: '2-digit' });
</script>

<script lang="ts">
  // The GitHub Actions console's pane (DESIGN §3, the jobs pane's family):
  // the filter, then Waiting for approval (runs whose deployment waits for a
  // review), Pinned and Recent (workflows) and All (repositories → their
  // workflows, read when a repository is opened). Each group folds and is
  // kept; one row height, virtualized. A workflow row shows its newest run.
  // The rate limit shows in the footer when it runs low.
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import StatusGlyph from '../../../lib/components/StatusGlyph.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { GhaRate } from '../../../lib/api/types';
  import { ghaGlyph, ghaStatus, refText, type PaneRow } from './ghaModel';
  import { keepScroll } from '../argocd/keepScroll';

  interface Props {
    rows: PaneRow[];
    q: string;
    /** The open workflow (`repo#id`) and run. */
    selWf: string | null;
    selRun: number | null;
    scroll: number;
    error: string;
    /** Nothing was read yet: a failure is then a failed load, not a failed refresh. */
    unread?: boolean;
    rate?: GhaRate;
    menu: () => MenuItem[];
    rowmenu: (r: PaneRow) => MenuItem[];
    onq: (q: string) => void;
    onfold: (id: string) => void;
    onrepo: (repo: string) => void;
    onworkflow: (repo: string, id: number) => void;
    onrun: (r: Extract<PaneRow, { kind: 'run' }>) => void;
    onscroll: (top: number) => void;
    onretry: () => void;
  }
  let { rows, q, selWf, selRun, scroll, error, unread = false, rate, menu, rowmenu, onq, onfold, onrepo, onworkflow, onrun, onscroll, onretry }: Props = $props();

  const rowH = $derived(viewport.navDrawer ? 64 : 48);
  /** One row looks selected: the open waiting run's row, else the open workflow's first row (Pinned/Recent before All). */
  const selKey = $derived(
    (rows.find((r) => r.kind === 'run' && r.run.id === selRun) ?? rows.find((r) => r.kind === 'wf' && selWf === `${r.repo}#${r.id}`))?.key ?? null,
  );
  const resetAt = (iso: string) => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : GHA_TIME_FMT.format(d); };
  function onmenu(e: MouseEvent, r: PaneRow): void {
    const items = rowmenu(r);
    if (!items.length) return;
    e.preventDefault();
    ctxMenu.show(e, items);
  }
</script>

<ListPane {menu} testid="gha-pane">
  {#snippet searchRow()}
    <input class="input" dir="auto" type="search" aria-label="Filter workflows and runs" placeholder="Filter workflows, repositories, runs…" value={q} oninput={(e) => onq(e.currentTarget.value)} data-testid="gha-filter" />
  {/snippet}
  <div class="wrap" use:keepScroll={{ top: scroll, ready: rows.length > 0, onscroll, inner: '.vlist' }}>
    <LoadState what="the runs" empty={unread} {error} {onretry} variant="compact" />
    {#if rows.length === 0}
      <p class="none">{q ? 'Nothing matches.' : 'No workflows yet.'}{#if q} <button type="button" class="btn link small" onclick={() => onq('')}>Clear filter</button>{/if}</p>
    {:else}
      <VirtualList items={rows} estimateHeight={rowH} class="gha-vlist" key={(r: PaneRow) => r.key}>
        {#snippet row(r: PaneRow)}
          {#if r.kind === 'group'}
            <button type="button" class="group" style:block-size="{rowH}px" aria-expanded={r.open} onclick={() => onfold(r.id)} data-side-row data-testid="gha-group" data-group={r.id}>
              <Icon name={r.open ? 'chevronDown' : 'chevronRight'} size={12} />
              <span class="gname">{r.label}</span>
              <span class="gcount">{r.count}</span>
            </button>
          {:else if r.kind === 'repo'}
            <button type="button" class="item repo" style:block-size="{rowH}px" aria-expanded={r.open} onclick={() => onrepo(r.repo)} data-side-row data-testid="gha-repo">
              <span class="l1">
                <Icon name={r.open ? 'chevronDown' : 'chevronRight'} size={12} />
                <span class="name mono" dir="ltr">{r.repo}</span>
                {#if r.count !== null}<span class="age">{r.count}</span>{/if}
              </span>
              {#if r.error}<span class="l2 bad" title={r.error}>{r.error}</span>{/if}
            </button>
          {:else if r.kind === 'note'}
            <p class="note nested" class:bad={r.error} style:block-size="{rowH}px">{r.text}</p>
          {:else if r.kind === 'run'}
            {@const st = ghaStatus(r.run)}
            <button
              type="button"
              class="item"
              class:sel={selKey === r.key}
              style:block-size="{rowH}px"
              aria-current={selKey === r.key ? 'true' : undefined}
              title="{r.run.name} #{r.run.run_number} · {r.run.repo} · {st.label}"
              onclick={() => onrun(r)}
              oncontextmenu={(e) => onmenu(e, r)}
              data-side-row
              data-testid="gha-waiting-row"
            >
              <span class="l1"><StatusGlyph status={ghaGlyph(r.run)} size={14} /><span class="name" dir="auto">{r.run.name} #{r.run.run_number}</span><RelTime iso={r.run.created_at} class="age" fallback="" /></span>
              <span class="l2"><span class="mono" dir="ltr">{r.run.repo}</span> · <span class="mono" dir="ltr">{refText(r.run)}</span></span>
            </button>
          {:else}
            {@const st = r.last ? ghaStatus(r.last) : null}
            <button
              type="button"
              class="item"
              class:nested={r.nested}
              class:sel={selKey === r.key}
              style:block-size="{rowH}px"
              aria-current={selKey === r.key ? 'true' : undefined}
              title="{r.name} · {r.repo}{st ? ` · ${st.label}` : ''}"
              onclick={() => onworkflow(r.repo, r.id)}
              oncontextmenu={(e) => onmenu(e, r)}
              data-side-row
              data-testid="gha-workflow-row"
              data-workflow={r.name}
            >
              <span class="l1">
                <StatusGlyph status={r.last ? ghaGlyph(r.last) : 'idle'} size={14} />
                <span class="name" dir="auto">{r.name}</span>
                {#if r.pinned}<Icon name="pin" size={12} />{/if}
                {#if r.last}<RelTime iso={r.last.created_at} class="age" fallback="" />{/if}
              </span>
              <span class="l2">{#if !r.nested}<span class="mono" dir="ltr">{r.repo}</span>{#if r.last}{' · '}{/if}{/if}{#if r.last}{st?.label} · #{r.last.run_number} · <span class="mono" dir="ltr">{refText(r.last)}</span>{:else if r.nested}No recent run{/if}</span>
            </button>
          {/if}
        {/snippet}
      </VirtualList>
    {/if}
  </div>
  {#snippet footer()}
    {#if rate?.low}<p class="rate" data-testid="gha-rate">GitHub rate limit: {GHA_INT_FMT.format(rate.remaining)} of {GHA_INT_FMT.format(rate.limit)} left until {resetAt(rate.reset_at)}</p>{/if}
  {/snippet}
</ListPane>

<style>
  .wrap {
    block-size: 100%;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .wrap :global(.gha-vlist) {
    flex: 1;
    min-block-size: 0;
  }
  .group,
  .item {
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
  .item {
    flex-direction: column;
    justify-content: center;
    gap: 2px;
    border-radius: var(--radius-s);
  }
  .item.nested,
  .note.nested {
    padding-inline-start: 28px;
  }
  .item:hover {
    background: var(--hover);
  }
  .item.sel {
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
  .l2 {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .name {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .l1 :global(.age),
  .age {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .bad {
    color: var(--danger);
  }
  .note {
    display: flex;
    align-items: center;
    margin: 0;
    padding-inline: 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note.bad {
    color: var(--danger);
  }
  .none,
  .rate {
    margin: 0;
    padding: 16px 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .rate {
    padding: 4px 16px;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
