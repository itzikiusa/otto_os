<script lang="ts">
  // Which run the Run panel shows: this window's runs, then the project's other ones
  // (started in another window or on another device, or before a reload). The list follows
  // the daemon; choosing another window's run opens it here, nothing opens by itself.
  import { getContext, untrack } from 'svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { ide, type IdeRunState } from '../ideStore.svelte';
  import { ideServicesLive } from '../services/ideServicesLive.svelte';

  interface Props {
    runs: IdeRunState[];
    shown: IdeRunState | null;
    /** One of `runs` was chosen. */
    onpick: (id: string) => void;
  }
  let { runs, shown, onpick }: Props = $props();

  const isPageActive = usePageActive();
  const dockVisible = getContext<(() => boolean) | undefined>('ide-dock-visible');
  $effect(() => {
    void ide.target.kind; void ide.target.connection_id;
    if (!isPageActive() || !(dockVisible?.() ?? true) || !ide.target.root || ide.collabIsGuest) return;
    return untrack(() => ideServicesLive.follow(ide.targetQuery()));
  });

  const others = $derived(ide.collabIsGuest ? [] : ideServicesLive.runs.filter((r) => !runs.some((own) => own.id === r.id)));

  function pick(id: string): void {
    if (runs.some((r) => r.id === id)) onpick(id);
    else void ide.showRun(id);
  }
</script>

{#if shown ? runs.length + others.length > 1 : others.length > 0}
  <select class="input run-picker" class:alone={!shown} dir="ltr" aria-label="Select run" value={shown?.id ?? ''} onchange={(e) => pick(e.currentTarget.value)} data-testid="ide-run-picker">
    {#if !shown}<option value="" disabled>Runs from other windows…</option>{/if}
    {#each runs as r (r.id)}<option value={r.id}>{r.title} ({r.status})</option>{/each}
    {#if others.length > 0}
      <optgroup label="Other runs of this project">
        {#each others as r (r.id)}<option value={r.id}>{r.title} ({r.status})</option>{/each}
      </optgroup>
    {/if}
  </select>
{:else if shown}
  <span class="run-title ellipsis" title={shown.title}>{shown.title}</span>
{/if}

<style>
  .run-picker { block-size: 22px; font-size: var(--fs-xs); max-inline-size: 220px; flex-shrink: 0; }
  .run-picker.alone { align-self: center; margin-block-start: 8px; }
  .run-title { font-size: var(--fs-s); font-weight: 600; max-inline-size: 220px; flex-shrink: 0; }
</style>
