<script lang="ts">
  // The one row of Home's list, whichever view shows it (Now, Catch up,
  // Timeline), in the folds below it and in the column beside it: an icon that says what it is and how
  // urgent, the title, one dim line, and the row's actions at its end. Rows sit
  // straight on the page, split by hairlines. The title half opens the item.
  import type { Snippet } from 'svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';

  interface Props {
    /** 'live' = a dot in place of an icon: it is working now. */
    icon: IconName | 'live';
    tone?: 'warning' | 'danger' | 'success' | '';
    /** What the icon says, for a screen reader ("Failed"). */
    says?: string;
    title: string;
    detail?: string;
    /** Kept whole after a detail that may be cut: a time, a deadline. */
    when?: string;
    /** Tooltip of the title half (the title when not given). */
    tip?: string;
    /** Replaces the dim line. */
    sub?: Snippet;
    /** After the title. */
    marks?: Snippet;
    actions?: Snippet;
    /** No hairline: the row is part of a wider line that draws its own. */
    bare?: boolean;
    testid?: string;
    state?: string;
    onclick?: () => void;
  }
  let {
    icon,
    tone = '',
    says,
    title,
    detail = '',
    when = '',
    tip,
    sub,
    marks,
    actions,
    bare = false,
    testid,
    state,
    onclick,
  }: Props = $props();
  // The comma before the time belongs to the detail: a detail that is cut takes
  // it along instead of leaving "in har… , 12m".
  const mark = $derived(detail && /^[,.]/.test(when) ? when[0] : '');
</script>

{#snippet body()}
  <span class="hr-icon {tone}">{#if icon === 'live'}<span class="hr-live"></span>{:else}<Icon name={icon} size={16} />{/if}{#if says}<span class="sr-only">{says}</span>{/if}</span>
  <span class="hr-text">
    <span class="hr-top">
      <span class="hr-title ellipsis" dir="auto">{title}</span>
      {@render marks?.()}
    </span>
    {#if sub}
      <span class="hr-sub wraps">{@render sub()}</span>
    {:else if detail || when}
      <span class="hr-sub"><span class="ellipsis" dir="auto">{detail}{mark}</span><span class="hr-when">{when.slice(mark.length)}</span></span>
    {/if}
  </span>
{/snippet}

<div class="home-row" class:bare data-state={state}>
  {#if onclick}
    <button type="button" class="hr-main" data-testid={testid} title={tip ?? title} {onclick}>{@render body()}</button>
  {:else}
    <div class="hr-main" data-testid={testid} title={tip ?? title}>{@render body()}</div>
  {/if}
  {#if actions}<div class="hr-act">{@render actions()}</div>{/if}
</div>

<style>
  .home-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2) var(--sp-5);
    min-inline-size: 0;
    padding-block: var(--sp-4);
    border-block-end: 1px solid var(--border);
  }
  .home-row.bare {
    flex: 1;
    padding-block: var(--sp-2);
    border: 0;
  }
  .hr-main {
    display: flex;
    align-items: flex-start;
    flex: 1 1 240px;
    gap: var(--sp-5);
    min-inline-size: 0;
    padding: var(--sp-1) 0;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
  }
  button.hr-main { cursor: pointer; }
  button.hr-main:hover .hr-title { text-decoration: underline; text-underline-offset: 3px; text-decoration-color: var(--border-strong); }
  .hr-icon { display: flex; flex: none; margin-block-start: var(--sp-1); color: var(--text-dim); }
  .hr-live { inline-size: 8px; block-size: 8px; margin-block-start: var(--sp-2); border-radius: 50%; background: var(--status-working); }
  .hr-icon.warning .hr-live { background: var(--warning); }
  .hr-icon.warning { color: var(--warning); }
  .hr-icon.danger { color: var(--danger); }
  .hr-icon.success { color: var(--success); }
  .hr-text { display: flex; flex: 1; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; }
  .hr-top { display: flex; align-items: center; gap: var(--sp-3); min-inline-size: 0; }
  .hr-title { font-weight: 600; }
  .hr-sub { display: flex; min-inline-size: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .hr-sub.wraps { flex-wrap: wrap; align-items: center; gap: var(--sp-1) var(--sp-3); }
  .hr-when { flex: none; white-space: pre; font-variant-numeric: tabular-nums; }
  .hr-act { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); margin-inline-start: auto; }
  @media (max-width: 640px) {
    .hr-title { white-space: normal; overflow-wrap: anywhere; }
    .hr-sub:not(.wraps) { display: block; overflow-wrap: anywhere; }
    .hr-sub:not(.wraps) > .ellipsis { white-space: normal; }
  }
  @media (max-width: 640px), (pointer: coarse) {
    .hr-main { min-block-size: 44px; }
    .hr-act :global(button) { min-block-size: 44px; }
    /* The touch target stays 44px; only 30 of them are painted. */
    .hr-act :global(.btn.primary) {
      border: 0 solid transparent;
      border-block-width: 7px;
      border-radius: var(--radius-s) / calc(var(--radius-s) + 7px);
      background-clip: padding-box;
    }
  }
</style>
