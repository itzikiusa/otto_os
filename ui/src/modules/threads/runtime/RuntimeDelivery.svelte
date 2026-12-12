<script lang="ts">
  import type { TurnItem } from '../../../lib/api/types';
  type Message = Extract<TurnItem, { type: 'user_message' }>;
  let { item, onedituser }: { item: Message; onedituser?: (message: Message) => void } = $props();
</script>

<div role="status">
{#if item.status === 'pending'}
  <div class="rt-delivery">Waiting for delivery confirmation…</div>
{:else if item.status === 'interrupted'}
  <div class="rt-delivery">Delivery unconfirmed. Check the reply before resending.</div>
{:else if item.status === 'failed'}
  <div class="rt-delivery rejected">
    <span>{item.error ?? 'The agent declined this message.'}</span>
    {#if onedituser}
      <button class="btn small" type="button" onclick={() => onedituser?.(item)}>Restore for retry</button>
    {/if}
  </div>
{/if}
</div>

<style>
  .rt-delivery {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .rt-delivery.rejected { color: var(--danger); }
</style>
