<script lang="ts">
  // The one dialog for a run on another Mac: the form, then the run itself.
  // Given `runId` it opens that run.
  import type { RemoteRun } from '../api/types';
  import { phoneDevice } from '../stores/phoneDevice.svelte';
  import RunForm, { type RunSeed } from './RunForm.svelte';
  import RunView from './RunView.svelte';

  interface Props {
    runId?: string | null;
    seed?: RunSeed;
    onclose: () => void;
  }
  let { runId = null, seed, onclose }: Props = $props();
  void phoneDevice.ensure();

  // svelte-ignore state_referenced_locally
  let id = $state(runId);
  // svelte-ignore state_referenced_locally
  let form = $state.raw<RunSeed | undefined>(seed);

  function again(run: RemoteRun): void {
    form = { folder: run.folder, command: run.command, results: run.results.join(', '), computer: run.computer_id ?? undefined };
    id = null;
  }
</script>

{#if id}
  {#key id}<RunView {id} {onclose} onagain={again} />{/key}
{:else}
  <RunForm seed={form} {onclose} onstarted={(run) => (id = run.id)} />
{/if}
