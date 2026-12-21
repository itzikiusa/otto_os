<script lang="ts">
  import { buildScope, matchPin, pinned, watchBuild } from './buildSnooze.svelte';
  import type { JenkinsPin } from '../../lib/api/types';
  import { ws } from '../../lib/stores/workspace.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  let { id, expires }: { id: string; expires?: string | null } = $props();
  let open = $state(false);
  let openingScope = $state('');
  let loading = $state(false);
  let failure = $state('');
  let pins = $state.raw<JenkinsPin[]>([]);
  async function load() {
    const owner = buildScope();
    if (!owner || !ws.currentId) return;
    openingScope = owner;
    open = loading = true;
    failure = '';
    try {
      const rows = await pinned(ws.currentId);
      if (owner === buildScope()) pins = rows.filter(p => p.last_build?.building && !p.refresh_error &&
        matchPin({ id, controller: p.controller_id, pin: p.created_at, number: p.last_build.number, end: 0 }, rows));
    } catch { failure = 'Couldn’t check pinned builds.'; }
    finally { loading = false; }
  }
</script>

{#if buildScope()}
  <button class="btn small ghost" onclick={() => void load()}>Until build…</button>
  {#if open && openingScope === buildScope()}
    <Modal title="Snooze until a pinned build finishes" onclose={() => open = false}>
      <p>Home checks the selected Jenkins build while open. You can restore the request earlier in Snoozed. Snoozes end after 24 hours at the latest and never extend a deadline.</p>
      {#if loading || failure}
        <LoadState what="pinned builds" variant="compact" {loading} error={failure} empty onretry={() => void load()} />
      {:else if !pins.length}
        <p>No running build found in your Jenkins pins. Refresh your pins in CI and try again.</p>
      {:else}
        {#each pins as pin (pin.job + ':' + pin.controller_id)}
          <button class="btn pick-build" onclick={() => {
            if (watchBuild(id, pin, expires)) open = false;
            else failure = 'Couldn’t snooze this request. Check device storage and the deadline.';
          }}>{pin.controller_name} · {pin.job} #{pin.last_build?.number}</button>
        {/each}
      {/if}
    </Modal>
  {/if}
{/if}

<style>
  .pick-build { overflow-wrap: anywhere; max-inline-size: 100%; white-space: normal; }
</style>
