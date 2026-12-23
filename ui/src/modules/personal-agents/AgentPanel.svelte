<script lang="ts">
  // The panel beside an agent's chat: Routines · Runs · Memory · Setup. The
  // tab is part of the route, so a link, a reload and Back keep it, and the
  // conversation stays where it is.
  import { tick } from 'svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { router } from '../../lib/router.svelte';
  import type { PersonalAgent } from '../../lib/api/types';
  import { PANEL_TABS, type PanelTab } from './agentHome';

  // Routines carries the routine templates, the other tabs the agent's whole
  // setup: each loads when first shown.
  const Routines = lazyComponent(() => import('./AgentSidePanel.svelte'));
  const Sections = lazyComponent(() => import('./AgentPage.svelte'));

  interface Props {
    agent: PersonalAgent;
    tab: PanelTab;
  }
  let { agent, tab }: Props = $props();

  const idBase = $props.id();
  let bar = $state<HTMLDivElement>();
  let transition = 0;
  async function goTab(next: PanelTab): Promise<void> {
    const seq = ++transition;
    const accepted = await router.goChecked(`personal-agents/${agent.id}/${next}`);
    // The route is on screen with the hashchange. Focus follows it: a key pressed on
    // the new tab before that would still count from the old one.
    if (accepted && tab !== next) await new Promise((done) => window.addEventListener('hashchange', done, { once: true }));
    await tick();
    if (seq !== transition || !bar?.isConnected || bar.closest('[inert]')) return;
    const target = bar.querySelector<HTMLButtonElement>(`[id="${idBase}-tab-${accepted ? next : tab}"]`);
    target?.focus();
    // After "Discard changes?" the closed dialog sees a new route and, a frame
    // later, focuses the page's title (lib/dialogFocus.ts). The keyboard is on
    // these tabs, so it comes back to them.
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (seq === transition && target?.isConnected && document.activeElement?.tagName === 'H1') target.focus();
    }));
  }
</script>

<div class="bar" bind:this={bar}>
  <Tabs tabs={PANEL_TABS} value={tab} activate="click" {idBase} label="Agent sections" onchange={(id) => void goTab(id)} />
</div>
<div class="panel" role="tabpanel" id="{idBase}-panel-{tab}" aria-labelledby="{idBase}-tab-{tab}">
  {#if tab === 'routines'}
    <LazyMount lazy={Routines} what="routines" variant="panel" props={{ agent }} />
  {:else}
    <LazyMount lazy={Sections} what="this part of the agent" variant="panel" props={{ agentId: agent.id, section: tab }} />
  {/if}
</div>

<style>
  .bar { position: sticky; inset-block-start: 0; z-index: 1; padding: var(--sp-4) 16px 0; background: var(--surface); }
  /* The switch lines up with the agent's name above it. */
  .bar :global(.otabs) { padding-inline: 0; }
  .panel { min-inline-size: 0; }
  @media (max-width: 640px) {
    .bar :global([role='tab']) { min-block-size: 44px; }
  }
</style>
