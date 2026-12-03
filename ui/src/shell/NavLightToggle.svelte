<script lang="ts">
  // Compact 1-tap Full ↔ Light version switch rendered in the Navigator footer
  // on touch/mobile/tablet viewports (the phone drawer, PhoneNavDrawer, carries its own).
  import Icon from '../lib/components/Icon.svelte';
  import { lightMode } from '../lib/lightMode.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { viewport } from '../lib/stores/viewport.svelte';
</script>

{#if lightMode.available && !viewport.navDrawer}
  <button
    type="button"
    class="nav-light-btn"
    aria-pressed={lightMode.active}
    data-testid="nav-light-toggle"
    onclick={() => {
      ui.navDrawerOpen = false;
      void lightMode.set(!lightMode.active);
    }}
    title={lightMode.active ? 'Switch to Full app (show all modules)' : 'Switch to Light version (Threads, Workflows, Connections, Git, API, Usage)'}
  >
    <Icon name={lightMode.active ? 'maximize' : 'minimize'} size={14} />
    <span class="grow">{lightMode.active ? 'Full app' : 'Light version'}</span>
  </button>
{/if}

<style>
  .nav-light-btn {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    inline-size: 100%;
    block-size: 28px;
    padding-block: 0;
    padding-inline: 8px;
    border: none;
    background: transparent;
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-m);
    cursor: pointer;
    text-align: start;
    transition: background var(--dur-fast) ease-out;
  }
  .nav-light-btn:hover {
    background: var(--hover);
  }
  .nav-light-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  @media (pointer: coarse), (max-width: 640px) {
    .nav-light-btn {
      block-size: auto;
      min-block-size: 40px;
    }
  }
</style>
