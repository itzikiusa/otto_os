<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { tabKeys } from '../../../lib/tabKeys';
  import { ide } from '../ideStore.svelte';
  import { openProjectContextMenu } from './ideProjectContextMenu';
  import { projectTabs, scratchesMenuItems, type ProjectTab } from './ideProjectList';
  import { onScratches, openScratches } from './ideScratches.svelte';

  let { closePopover }: { closePopover: () => void } = $props();

  const tabs = $derived(projectTabs(ide.namedProjects, ide.activeProjectId, onScratches()));
  let stripEl = $state<HTMLDivElement | undefined>(undefined);

  // Keep the active tab in view (a switch from the popover, or a long strip).
  $effect(() => {
    const id = tabs.find((t) => t.active)?.id;
    if (!id || !stripEl) return;
    stripEl.querySelector<HTMLElement>(`[data-tab-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });

  async function pickTab(e: MouseEvent, tab: ProjectTab): Promise<void> {
    if (tab.active) return;
    const btn = e.currentTarget as HTMLButtonElement;
    // Both refuse while unsaved edits are kept (the discard prompt).
    if (tab.id === 'scratches') {
      if (!(await openScratches())) return;
    } else {
      await ide.activateProject(tab.id);
      if (ide.activeProjectId !== tab.id) return;
    }
    btn.focus({ preventScroll: true });
  }

  function tabMenu(e: MouseEvent, tab: ProjectTab): void {
    const proj = ide.namedProjects.find((p) => p.id === tab.id);
    if (proj) openProjectContextMenu(e, proj, closePopover);
    else ctxMenu.show(e, scratchesMenuItems());
  }
</script>

<div bind:this={stripEl} class="ws-tabs-strip segmented" role="tablist" aria-label="IDE projects" tabindex="-1" onkeydown={tabKeys({ activate: 'click' })}>
  {#each tabs as tab (tab.id)}
    <button
      type="button"
      role="tab"
      aria-selected={tab.active}
      tabindex={tab.active || (!tabs.some((t) => t.active) && tab.id === 'scratches') ? 0 : -1}
      title={tab.deletable ? `${tab.label} — right-click for options` : 'Scratches — the default project'}
      onclick={(e) => void pickTab(e, tab)}
      oncontextmenu={(e) => { e.preventDefault(); tabMenu(e, tab); }}
      data-tab-id={tab.id}
      data-testid={tab.deletable ? 'ide-project-tab' : 'ide-project-tab-scratches'}
    >
      {#if !tab.deletable}<Icon name="workbench" size={12} />{/if}
      <span class="ws-tab-name" dir="auto">{tab.label}</span>
    </button>
  {/each}
</div>

<style>
  .ws-tabs-strip { flex: 0 1 auto; min-inline-size: 0; overflow-x: auto; scrollbar-width: none; }
  .ws-tabs-strip::-webkit-scrollbar { display: none; }
  .ws-tabs-strip > button { display: inline-flex; align-items: center; gap: 4px; flex-shrink: 0; white-space: nowrap; }
  .ws-tab-name { max-inline-size: 160px; overflow: hidden; text-overflow: ellipsis; }
</style>
