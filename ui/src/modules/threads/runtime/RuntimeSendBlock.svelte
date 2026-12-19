<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  let { message, onleave, onhistory }: { message: string; onleave?: () => void; onhistory?: () => void } = $props();
</script>

<div class="send-block" use:announceShown={{ text: message, assertive: true }} data-testid="runtime-send-block">
  <Icon name="warning" size={13} />
  <span dir="auto">{message}</span>
  {#if onhistory}
    <button type="button" class="btn small" onclick={onhistory}>Keep history</button>
  {:else if onleave}
    <button type="button" class="btn small" onclick={onleave}>Leave Plan</button>
  {/if}
</div>

<style>
  .send-block { display: flex; gap: 6px; align-items: center; color: var(--warning); font-size: var(--fs-s); }
  .send-block span { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; }
</style>
