<script lang="ts">
  // One row of the pull requests table. The title is the row's button and its
  // hit area covers the row (⌘-click / middle-click = background tab,
  // shift-click = select a range); the action button and the checkbox sit
  // above it. "Select" is also in the right-click / long-press menu.
  import type { PrSummary } from '../../lib/api/types';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { rel } from '../../lib/stores/now.svelte';
  import { fmtLocalDateTime } from '../../lib/dateFmt';
  import { plural } from '../../lib/plural';
  import type { PrStat } from './pr-stats.svelte';
  import { checksCell, reviewCell, rowAction, ROW_ACTION_LABEL, type PrRowAction } from './prTable';

  interface Props {
    pr: PrSummary;
    /** A phone: the same facts stacked, as a list item. */
    stack: boolean;
    mine: boolean;
    stat: PrStat | null;
    failed: number;
    active: boolean;
    /** The PR has an open tab behind the table. */
    openTab: boolean;
    selecting: boolean;
    selected: boolean;
    observe: (el: Element) => () => void;
    ontoggle: (shift: boolean) => void;
    onrowclick: (e: MouseEvent) => void;
    onopen: (background: boolean, ask?: PrRowAction) => void;
  }
  let { pr, stack, mine, stat, failed, active, openTab, selecting, selected, observe, ontoggle, onrowclick, onopen }: Props = $props();

  const checks = $derived(checksCell(pr, failed));
  const review = $derived(reviewCell(pr));
  const action = $derived(rowAction(pr, mine));
  const cell = $derived(stack ? undefined : 'cell');
  const tip = $derived(
    `${pr.source_branch} → ${pr.target_branch}${stat ? ` · ${plural(stat.files, 'file')}, +${stat.add} −${stat.del}` : ''} · ⌘-click opens it in a background tab`,
  );
  const ACTION_TIP: Record<PrRowAction, string> = {
    review: 'Open it to review',
    failure: 'Open it at its checks',
    merge: 'Open the merge dialog (it asks before merging)',
  };
  /** Middle-click anywhere on the row: a background tab. */
  function middleClick(el: HTMLElement): () => void {
    const h = (e: MouseEvent): void => { if (e.button === 1) { e.preventDefault(); onopen(true); } };
    el.addEventListener('auxclick', h);
    return () => el.removeEventListener('auxclick', h);
  }
  function menu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Open in a background tab', icon: 'external', action: () => onopen(true) },
      { label: selected ? 'Deselect' : 'Select', icon: 'check', action: () => ontoggle(false) },
    ]);
  }
</script>

<div class="pr-row prt-row reveal-host" role={stack ? 'listitem' : 'row'} data-pr={pr.number} class:stack class:active class:picked={selected} {@attach observe} {@attach middleClick}>
  <div class="prt-title" role={cell}>
    <button type="button" class="tr-main" title={tip} aria-current={active ? 'true' : undefined} aria-pressed={selecting ? selected : undefined}
      onclick={onrowclick} oncontextmenu={menu} use:rowMenu>
      <span class="tr-title" dir="auto">{pr.title}</span>
      <span class="prt-by">#{pr.number} by <bdi>{mine ? 'you' : pr.author}</bdi>{openTab ? ' · open in a tab' : ''}</span>
    </button>
    <input type="checkbox" class="pr-check reveal-on-hover" class:on={selecting} checked={selected} aria-label="Select #{pr.number}"
      title="Select to open several together (shift-click for a range)" onclick={(e) => ontoggle(e.shiftKey)} />
  </div>
  <div class="prt-facts" role={stack ? undefined : 'presentation'}>
    <span role={cell} class="prt-fact prt-checks" data-tone={checks.tone} data-testid="pr-checks" title={checks.title}>{checks.word}</span>
    <span role={cell} class="prt-fact" data-tone={review.tone} data-testid="pr-review-state">{review.word}</span>
    <span role={cell} class="prt-fact" title="Updated {fmtLocalDateTime(pr.updated_at)}">{rel(pr.updated_at)}</span>
  </div>
  <div class="prt-action" role={cell}>
    {#if action}
      <button type="button" class="btn small prt-go" data-testid="pr-row-action" data-action={action} aria-label="{ROW_ACTION_LABEL[action]} #{pr.number}" title={ACTION_TIP[action]}
        disabled={selecting} onclick={() => onopen(false, action)}>{ROW_ACTION_LABEL[action]}</button>
    {/if}
  </div>
</div>

<style>
  .prt-row {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr) 104px 148px 112px 112px;
    align-items: center;
    column-gap: 12px;
    min-block-size: 52px;
    padding: 6px 12px;
    border-block-end: 1px solid var(--separator);
  }
  /* Long lists: rows off screen cost nothing. Not on touch, where WebKit can
     skip a row’s children when scrolling to them. */
  @media (pointer: fine) {
    .prt-row {
      content-visibility: auto;
      contain-intrinsic-size: auto 52px;
    }
  }
  .prt-row:hover { background: var(--hover); }
  .prt-row.active { background: var(--sel-fill); }
  .prt-row.picked { background: var(--accent-soft); }
  .prt-title { display: flex; min-width: 0; }
  .tr-main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  /* The whole row opens the pull request. */
  .tr-main::after { content: ''; position: absolute; inset: 0; }
  .tr-main:focus-visible { outline: none; }
  .tr-main:focus-visible::after { outline: 2px solid var(--accent-text); outline-offset: -2px; border-radius: var(--radius-s); }
  .tr-title { max-inline-size: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-m); font-weight: 600; }
  .prt-by { font-size: var(--fs-xs); color: var(--text-dim); }
  .prt-facts { display: contents; }
  .prt-fact { min-width: 0; font-size: var(--fs-s); color: var(--text-dim); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .prt-fact[data-tone='success'] { color: var(--success); }
  .prt-fact[data-tone='warning'] { color: var(--warning); }
  .prt-fact[data-tone='danger'] { color: var(--danger); }
  .prt-action { display: flex; justify-content: flex-end; }
  .prt-go, .pr-check { position: relative; z-index: 1; }
  .pr-check { flex: none; align-self: center; margin-block: 0; margin-inline: 8px 0; inline-size: 14px; block-size: 14px; cursor: pointer; }
  .pr-check.on { opacity: 1; }

  /* A phone, or a page too narrow for the columns: title, then the facts on
     one line with the action beside them. */
  .prt-row.stack {
    grid-template-columns: minmax(0, 1fr) auto;
    row-gap: 4px;
    padding-block: 10px;
  }
  .stack .prt-title { grid-column: 1 / -1; }
  .stack .tr-title { white-space: normal; overflow-wrap: anywhere; }
  .stack .prt-facts { display: flex; flex-wrap: wrap; gap: 2px 10px; min-width: 0; }
  .stack .prt-checks::before { content: 'Checks: '; }
  .stack .prt-action { grid-column: 2; }
  @container pr-table (max-width: 640px) {
    .prt-row { grid-template-columns: minmax(0, 1fr) auto; row-gap: 4px; padding-block: 10px; }
    .prt-title { grid-column: 1 / -1; }
    .tr-title { white-space: normal; overflow-wrap: anywhere; }
    .prt-facts { display: flex; flex-wrap: wrap; gap: 2px 10px; min-width: 0; }
    .prt-checks::before { content: 'Checks: '; }
  }
  @media (pointer: coarse) {
    .prt-go { min-block-size: 44px; }
  }
  /* A long press selects on touch; the box shows once you are selecting. */
  @media (hover: none) {
    .pr-check:not(.on) { display: none; }
  }
</style>
