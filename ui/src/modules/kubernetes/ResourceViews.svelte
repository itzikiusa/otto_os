<script lang="ts">
  import Tabs from '../../lib/components/Tabs.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import type { K8sDrawerTab } from '../../lib/stores/k8s.svelte';

  interface Props {
    tabs: { id: K8sDrawerTab; label: string }[];
    activeTab: K8sDrawerTab;
    ontab: (id: K8sDrawerTab) => void;
  }
  let { tabs, activeTab, ontab }: Props = $props();
  let tabWidth = $state(0);
  // Only complete labels fit in the strip. Keep keyboard navigation across
  // every destination and offer the entire list independently of scrolling.
  const tabCount = $derived(Math.min(tabs.length, Math.max(1, Math.floor((tabWidth - 38) / 84))));
  function viewMenu(e: MouseEvent) {
    ctxMenu.show(e, tabs.map(({ id, label }) => ({
      label, checked: id === activeTab, action: () => ontab(id),
    })));
  }
</script>

<div class="resource-views" bind:clientWidth={tabWidth} style:--visible-tabs={tabCount}>
  <Tabs size="s" label="Detail tabs" idBase="k8s" {tabs} value={activeTab} onchange={ontab} />
  {#if tabCount < tabs.length}
    <button type="button" class="icon-btn" aria-label="All detail views" title="All detail views" aria-haspopup="menu" onclick={viewMenu}><Icon name="chevronDown" size={14} /></button>
  {/if}
</div>

<style>
  .resource-views { display: flex; align-items: center; min-inline-size: 0; inline-size: 100%; }
  .resource-views :global(.otabs-next) { display: none; }
  .resource-views :global(.otabs .otabs-row .otabs-list[role="tablist"]) {
    gap: 0;
    scroll-snap-type: x mandatory;
    mask-image: none;
  }
  .resource-views :global(.otabs-list > .otab) {
    flex: 0 0 calc(100% / var(--visible-tabs));
    justify-content: center;
    scroll-snap-align: start;
    min-block-size: 36px;
  }
</style>
