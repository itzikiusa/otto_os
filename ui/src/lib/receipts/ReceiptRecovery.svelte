<script lang="ts">
  import { announceShown } from '../announce.svelte';
  import { recovery } from './send';

  let { error, onclose }: { error: unknown; onclose: () => void } = $props();
  let message = $state('');
  let resolved = $state(false);
  $effect(() => {
    void error;
    resolved = false;
    message = 'Delivery unconfirmed. Check the destination before trying again. Repeat submissions are blocked.';
  });
  async function record() {
    try {
      const value = await recovery(error)?.();
      if (value === 'sent') onclose();
      if (value === 'unsent') { resolved = true; message = 'Receipt updated. You can edit and submit again.'; }
    } catch { message = 'Couldn’t record this result. The request may still be sending. Try again shortly.'; }
  }
</script>

<div class="result">
  {#key message}<span use:announceShown={message}>{message}</span>{/key}
  {#if !resolved}
    <button type="button" class="btn small" onclick={record}>Record result…</button>
  {/if}
</div>

<style>
  .result { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); color: var(--text); font-size: var(--fs-s); }
</style>
