<script lang="ts">
  import { api } from '../../lib/api/client';
  import { toastError } from '../../lib/toastError';
  import type { HandoverDelivery, Session } from '../../lib/api/types';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { handoverStateLabel } from '../../lib/labels';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Notice from '../../lib/components/Notice.svelte';

  let { session, readonly = false }: { session: Session; readonly?: boolean } = $props();
  const delivery = $derived(session.meta?.handover as HandoverDelivery | undefined);
  let busy = $state(false);
  const retry = $derived({ label: busy ? 'Retrying…' : 'Retry delivery', disabled: readonly || busy, onclick: () => void act('retry') });
  const retryGuidance = 'Inspect the target conversation before retrying to avoid sending the context twice.';
  async function act(action: 'retry' | 'acknowledge') {
    if (!delivery || busy || readonly) return;
    const targetId = session.id;
    const deliveryId = delivery.id;
    busy = true;
    try {
      const updated = await api.post<Session>(`/sessions/${encodeURIComponent(targetId)}/handover/${action}`, { delivery_id: deliveryId });
      // A live event can advance the retry before its POST returns.
      // Patch only delivery metadata while the original action still owns it.
      ws.sessions = ws.sessions.map((s) => {
        const current = s.meta?.handover as HandoverDelivery | undefined;
        if (s.id !== targetId || current?.id !== deliveryId) return s;
        return { ...s, meta: { ...s.meta, handover: updated.meta.handover, handover_pending: updated.meta.handover_pending } };
      });
      toasts.success(action === 'retry' ? 'Handover retry started' : 'Receipt confirmed');
    } catch (e) {
      toastError('Couldn’t update the handover', e);
    } finally { busy = false; }
  }
</script>

{#if delivery}
  {@const canRetry = delivery.state !== 'sent' && delivery.state !== 'acknowledged'}
  <details class="handover-delivery">
    <summary>Handover · {handoverStateLabel(delivery.state).toLowerCase()}</summary>
    {#if delivery.focus}<p><strong>Focus:</strong> {delivery.focus}</p>{/if}
    {#if delivery.brief}<pre>{delivery.brief}</pre>{:else}<p>Preparing the saved brief…</p>{/if}
    {#if delivery.state === 'failed' || delivery.error}
      <LoadState what="handover delivery" errorTitle="Couldn’t complete the handover" variant="compact" empty
        error={[delivery.error, canRetry ? retryGuidance : ''].filter(Boolean).join(' ')}>
        {#snippet errorActions()}
          {#if canRetry}<button type="button" class="btn small" disabled={retry.disabled} onclick={retry.onclick}>{retry.label}</button>{/if}
        {/snippet}
      </LoadState>
    {:else if canRetry}
      <Notice tone="warn" action={retry}>If delivery was interrupted, inspect the target conversation before retrying.</Notice>
    {/if}
    {#if delivery.state === 'sent'}
      <p>Inspect the target conversation, then confirm that it received the brief.
        {delivery.archive_source ? 'The source will be archived only after confirmation.' : ''}</p>
      <button class="btn small" disabled={readonly || busy} onclick={() => act('acknowledge')}>Confirm received</button>
    {/if}
  </details>
{/if}

<style>
  .handover-delivery { padding: 6px 12px; border-block-end: 1px solid var(--border); font-size: var(--fs-s); }
  summary { cursor: pointer; }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; max-block-size: 240px; overflow: auto; }
  p { margin: 8px 0; }
</style>
