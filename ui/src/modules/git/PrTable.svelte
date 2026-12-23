<script lang="ts">
  // The pull requests as a table across the page: number and author under the
  // title, Checks, Review, Updated and the row's one action. `stack` is a
  // phone's version of the same rows (a list, under "Needs you" when something
  // does); a narrow page stacks them through the container query.
  import type { PrSummary } from '../../lib/api/types';
  import SideSection from '../../lib/components/side/SideSection.svelte';
  import type { PrGroup } from './pr-query';
  import type { PrStat } from './pr-stats.svelte';
  import type { PrRowAction } from './prTable';
  import PrTableRow from './PrTableRow.svelte';

  interface Props {
    groups: PrGroup[];
    stack: boolean;
    /** The pull request you came back from (marked). */
    activeNumber: number | null;
    openNumbers: ReadonlySet<number>;
    selecting: boolean;
    selected: (pr: PrSummary) => boolean;
    mine: (pr: PrSummary) => boolean;
    stat: (pr: PrSummary) => PrStat | null;
    /** How many of its checks failed, when they were read. */
    failed: (pr: PrSummary) => number;
    observe: (pr: PrSummary) => (el: Element) => () => void;
    ontoggle: (pr: PrSummary, shift: boolean) => void;
    onrowclick: (e: MouseEvent, pr: PrSummary) => void;
    onopen: (pr: PrSummary, background: boolean, ask?: PrRowAction) => void;
  }
  let { groups, stack, activeNumber, openNumbers, selecting, selected, mine, stat, failed, observe, ontoggle, onrowclick, onopen }: Props = $props();
</script>

{#snippet rows(items: PrSummary[])}
  {#each items as pr (pr.number)}
    <PrTableRow
      {pr}
      {stack}
      mine={mine(pr)}
      stat={stat(pr)}
      failed={failed(pr)}
      active={!selecting && activeNumber === pr.number}
      openTab={openNumbers.has(pr.number)}
      {selecting}
      selected={selected(pr)}
      observe={observe(pr)}
      ontoggle={(shift) => ontoggle(pr, shift)}
      onrowclick={(e) => onrowclick(e, pr)}
      onopen={(background, ask) => onopen(pr, background, ask)}
    />
  {/each}
{/snippet}

<div class="prt" role={stack ? 'list' : 'table'} aria-label="Pull requests" data-testid="pr-table">
  {#if !stack}
    <div class="prt-head" role="row">
      <span role="columnheader">Pull request</span>
      <span role="columnheader">Checks</span>
      <span role="columnheader">Review</span>
      <span role="columnheader">Updated</span>
      <span role="columnheader"><span class="sr-only">Next step</span></span>
    </div>
  {/if}
  {#each groups as g (g.id)}
    {#if g.id === 'all'}
      {@render rows(g.items)}
    {:else}
      <SideSection title={g.label} count={g.items.length}>{@render rows(g.items)}</SideSection>
    {/if}
  {/each}
</div>

<style>
  .prt {
    container: pr-table / inline-size;
    min-width: 0;
  }
  .prt-head {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 104px 148px 112px 112px;
    column-gap: 12px;
    padding: 6px 12px;
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  @container pr-table (max-width: 640px) {
    .prt-head { display: none; }
  }
</style>
