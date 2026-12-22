<script module lang="ts">
  import type { IconName } from '../../lib/components/Icon.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';

  export type AgentToolbarAction = MenuItem & { id: string; label: string; icon: IconName; action: () => void };
</script>

<script lang="ts">
  import { customizeViewItems, type ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
  import ComputerSelector from '../../lib/components/ComputerSelector.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';

  let { view, controls, showComputer }: { showComputer: boolean; view: ViewCustomization; controls: AgentToolbarAction[] } = $props();
  const pinned = $derived(pagePrefs.pinnedActions(view.pageId, view.defaultActions ?? []));
  const pinnedSet = $derived(new Set(pinned));
  const other = $derived(controls.filter(({ id }) => !pinnedSet.has(id)));

  function mountInSessionBar(node: HTMLElement): () => void {
    // The shell's desktop TabBar owns Agents' top row. Host the module's
    // controls there without moving the tabs or adding another toolbar.
    const bar = node.closest('[data-shell-center]')?.querySelector(':scope > .tabbar');
    if (!bar) return () => {};
    bar.insertBefore(node, bar.querySelector(':scope > .view-toggle'));
    return () => node.remove();
  }

  function openActions(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [...other, { label: 'Customize view', icon: 'sliders', children: customizeViewItems(view) }], { align: 'end' });
  }
</script>

<div class="agents-toolbar" {@attach mountInSessionBar}>
  {#if showComputer}<ComputerSelector mode="sessions" />{/if}
  {#each controls as control (control.id)}
    {#if pinnedSet.has(control.id)}
      <button type="button" class="icon-btn" aria-label={control.label} title={control.label}
        aria-pressed={control.checked} disabled={control.disabled} onclick={control.action}>
        <Icon name={control.icon} size={16} />
      </button>
    {/if}
  {/each}
  <button type="button" class="icon-btn" aria-label="Agents actions" title="Agents actions" aria-haspopup="menu" onclick={openActions}>
    <Icon name="more" size={16} />
  </button>
</div>

<style>
  .agents-toolbar { display: flex; align-items: center; gap: var(--sp-2); margin-inline-end: var(--sp-1); flex: none; }
  .agents-toolbar :global(.icon-btn) { inline-size: var(--chrome-control-h); block-size: var(--chrome-control-h); }
  .agents-toolbar :global(.icon-btn[aria-pressed='true']) { background: var(--sel-fill); color: var(--text); }
  /* The shell owns the session bar and its buttons. These styles apply when
     Agents' toolbar is mounted in it. */
  :global(.tabbar):has(> .agents-toolbar) {
    block-size: var(--chrome-row-h);
    gap: var(--sp-3);
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
  }
  :global(.tabbar):has(> .agents-toolbar) :global(.tab.active) {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    font-weight: 600;
  }
  :global(.tabbar):has(> .agents-toolbar) :global(.view-toggle) {
    border-color: var(--separator);
  }
  :global(.tabbar):has(> .agents-toolbar) :global(.view-toggle button.active) {
    background: var(--accent-soft);
    box-shadow: inset 0 0 0 1px var(--accent-line);
  }
  :global(.tabbar):has(> .agents-toolbar) > :global(.new-tab[aria-keyshortcuts]) {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--sp-2);
    inline-size: auto;
    padding-inline: var(--sp-4);
    font-size: var(--fs-s);
    font-weight: 600;
    white-space: nowrap;
    background: var(--accent-solid);
    color: var(--accent-contrast);
  }
  :global(.tabbar):has(> .agents-toolbar) > :global(.new-tab[aria-keyshortcuts]:hover) {
    background: color-mix(in srgb, var(--accent-solid) 88%, var(--media-letterbox));
  }
  :global(.tabbar):has(> .agents-toolbar) > :global(.new-tab[aria-keyshortcuts])::before { content: 'New'; order: 1; }
</style>
