<script lang="ts">
  import { agentName, uiControl } from '../stores/uiControl.svelte';
  import ProviderIcon from './ProviderIcon.svelte';
  import { now } from '../stores/now.svelte';

  // The activity detail and history menu are needed only during UI control.
  // Keep attribution and Stop usable even while offline or loading the chunk.
  const driving = $derived(uiControl.visible(now()) ? uiControl.driving : null);
  const visible = $derived(!!driving);
  let attempt = $state(0);
  const details = $derived.by(() => {
    void attempt;
    return visible ? import('./ActiveDrivingBar.svelte') : null;
  });
</script>

{#snippet essential(name: string, failed: boolean)}
  <div class="essential" data-testid="agent-driving-bar">
    {#if driving}<ProviderIcon provider={driving.agent.provider} />{/if}
    <span class="ellipsis" title={name}>{name} is driving Otto</span>
    {#if failed}
      <button class="btn small" onclick={() => attempt++}>Retry controls</button>
    {/if}
    <button class="btn small" data-testid="agent-driving-stop" aria-label="Stop {name} driving Otto"
      onclick={() => void uiControl.stop()}>Stop</button>
  </div>
{/snippet}

{#if driving && details}
  {#await details}
    {@render essential(agentName(driving.agent), false)}
  {:then { default: ActiveDrivingBar }}
    <ActiveDrivingBar />
  {:catch}
    {@render essential(agentName(driving.agent), true)}
  {/await}
{/if}

<style>
  .essential { display: flex; align-items: center; gap: 8px; padding: 4px 12px; min-width: 0; }
  .essential span { flex: 1; min-width: 0; }
</style>
