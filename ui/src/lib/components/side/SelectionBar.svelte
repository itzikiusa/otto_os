<script lang="ts">
  // The list pane's header while multi-selecting (layout.md §4.1: "count,
  // Clear, one action, ⋯"). Render it in ListPane's `selection` snippet:
  //
  //   [☑] 3 selected ·········· [Delete…] [⋯] [Done]
  //
  // The check selects every visible row, or clears them all once they are
  // all selected (it shows "some" as indeterminate). ONE action is on the bar
  // (the destructive one gets `danger`); the rest sit under ⋯. Done (or Esc
  // while focus is in the pane and no sheet is open) leaves select mode.
  // Pair it with lib/listSelection.svelte.ts.
  import Icon, { type IconName } from '../Icon.svelte';
  import { announceEdge } from '../../announce.svelte';
  import { ctxMenu, type MenuItem } from '../../contextmenu.svelte';
  import { plural } from '../../plural';

  interface Props {
    /** Rows selected. */
    count: number;
    /** Rows the check would select (the visible ones). */
    total: number;
    /** What a row is called in the count ("thread" → "3 threads selected"). */
    noun?: string;
    onall: () => void;
    onclear: () => void;
    /** The ONE action on the bar; disabled while nothing is selected. */
    action?: { label: string; icon?: IconName; danger?: boolean; disabled?: boolean; title?: string; testid?: string; onclick: () => void };
    /** Everything else, under ⋯. */
    menu?: () => MenuItem[];
    ondone: () => void;
    testid?: string;
  }
  let { count, total, noun, onall, onclear, action, menu, ondone, testid }: Props = $props();

  const label = $derived(count === 0 ? 'None selected' : `${noun ? plural(count, noun) : count} selected`);
  const allOn = $derived(total > 0 && count >= total);

  // The count is plain text; screen readers hear its changes once.
  const say = announceEdge();
  $effect(() => say(label));

  let root = $state<HTMLElement | null>(null);
  $effect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      const pane = root?.closest('.side-list');
      if (!pane || !(e.target instanceof Node) || !pane.contains(e.target)) return;
      if (document.querySelector('[aria-modal="true"]')) return;
      e.preventDefault();
      ondone();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  function openMenu(e: MouseEvent): void {
    if (menu) ctxMenu.showAt(e.currentTarget as HTMLElement, menu(), { align: 'end' });
  }
</script>

<div class="sel-bar" bind:this={root} data-testid={testid}>
  <label class="sel-count">
    <input
      type="checkbox"
      aria-label={allOn ? 'Clear the selection' : 'Select all'}
      checked={allOn}
      indeterminate={count > 0 && !allOn}
      disabled={total === 0 && count === 0}
      onchange={() => (allOn ? onclear() : onall())}
    />
    <span class="ellipsis num">{label}</span>
  </label>
  {#if action}
    <button
      type="button"
      class="btn small"
      class:danger={action.danger}
      disabled={count === 0 || action.disabled}
      title={action.title}
      data-testid={action.testid}
      onclick={action.onclick}
    >
      {#if action.icon}<Icon name={action.icon} size={12} />{/if}{action.label}
    </button>
  {/if}
  {#if menu}
    <button type="button" class="icon-btn" aria-haspopup="menu" aria-label="More actions for the selection" title="More actions" disabled={count === 0} onclick={openMenu}>
      <Icon name="more" size={16} />
    </button>
  {/if}
  <button type="button" class="btn small ghost" aria-keyshortcuts="Escape" title="Done selecting (Esc)" onclick={ondone}>Done</button>
</div>

<style>
  .sel-bar {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-2);
  }
  .sel-count {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    padding-inline-start: var(--sp-1);
    font-size: var(--fs-s);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .sel-count input {
    flex: none;
    margin: 0;
  }
  .sel-bar > button {
    flex: none;
  }
</style>
