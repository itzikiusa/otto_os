<script lang="ts">
  // Settings → Remote computers, the part about running work on another Mac
  // (docs/features/remote-work.md). For the Otto owner only: the routes refuse
  // everybody else.
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import ComputersSection from './ComputersSection.svelte';
  import DiskSection from './DiskSection.svelte';
  import RunsSection from './RunsSection.svelte';
  import WorkerSection from './WorkerSection.svelte';

  // A paired phone gets no buttons that the daemon would refuse.
  void phoneDevice.ensure();
  let disk = $state<ReturnType<typeof DiskSection>>();
</script>

{#if phoneDevice.known}
  <div class="remote-work">
    <ComputersSection />
    <RunsSection />
    <WorkerSection onremoved={() => disk?.refresh()} />
    <DiskSection bind:this={disk} />
  </div>
{/if}

<style>
  .remote-work { margin-block-start: var(--sp-7); min-inline-size: 0; }
  /* The rows of the groups. */
  .remote-work :global(.rw-row) { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; min-inline-size: 0; }
  .remote-work :global(.rw-main) { display: flex; flex-direction: column; gap: 2px; flex: 1 1 200px; min-inline-size: 0; overflow-wrap: anywhere; }
  .remote-work :global(.rw-name) { display: inline-flex; flex-wrap: wrap; align-items: center; gap: 6px; font-size: var(--fs-m); color: var(--text); }
  .remote-work :global(.rw-dim) { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .remote-work :global(.rw-cmd) { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-s); }
  .remote-work :global(.rw-actions) { display: flex; flex-wrap: wrap; gap: 8px; }
  .remote-work :global(.rw-item + .rw-item) { margin-block-start: var(--sp-5); padding-block-start: var(--sp-5); border-block-start: 1px solid var(--separator); }
  .remote-work :global(.rw-kv) { display: flex; flex-wrap: wrap; gap: 4px 12px; font-size: var(--fs-s); }
  .remote-work :global(.rw-k) { min-inline-size: 96px; color: var(--text-dim); }
  .remote-work :global(.rw-v) { display: flex; flex-direction: column; flex: 1 1 200px; gap: 2px; min-inline-size: 0; }
  .remote-work :global(.rw-copy) { display: inline-flex; align-items: center; gap: 4px; min-inline-size: 0; }
  .remote-work :global(bdi) { overflow-wrap: anywhere; }
  .remote-work :global(select.input) { min-inline-size: 84px; }
</style>
