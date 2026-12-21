<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { SendFailureKind } from '../../../lib/threadDelivery';
  import type { AttachmentReplacementPlan } from './attachmentAudit';
  import { failureView } from './turnFailure';

  let {
    message,
    agent,
    outcome = 'refused',
    checking = false,
    replacementPlan = null,
    onreplaceattachment,
    onremoveattachment,
    onresendplan,
    onrecover,
    onreconcile,
    onretry,
  }: {
    message: string;
    agent: string;
    outcome?: SendFailureKind;
    checking?: boolean;
    replacementPlan?: AttachmentReplacementPlan | null;
    onreplaceattachment?: (originalId: string, file: File) => void;
    onremoveattachment?: (originalId: string) => void;
    onresendplan?: () => void;
    onrecover?: () => void;
    onreconcile?: () => void;
    onretry?: () => void;
  } = $props();
  const failure = $derived(failureView({ class: '', message }, agent));
  const canRecover = $derived(outcome === 'refused' && (failure.cause === 'resume' || failure.cause === 'context_full'));
  const hasReplacementSlots = $derived(
    !!replacementPlan && replacementPlan.slots.some((s) => s.rejected || s.status === 'replaced' || s.status === 'removed'),
  );

  function onFilePicked(originalId: string, e: Event): void {
    const input = e.currentTarget as HTMLInputElement | null;
    const file = input?.files?.[0];
    if (file && onreplaceattachment) onreplaceattachment(originalId, file);
    if (input) input.value = '';
  }
</script>

<div class="rt-banner" class:rt-banner-unknown={outcome === 'unknown'} data-testid="runtime-send-error" data-outcome={outcome} use:announceShown={{ text: message, assertive: true }}>
  <div class="rt-banner-row">
    <Icon name={outcome === 'unknown' ? 'refresh' : 'warning'} size={13} />
    <span class="rt-banner-text" dir="auto">{message}</span>
    {#if canRecover && onrecover}
      <button type="button" class="btn small" onclick={onrecover}>Start fresh…</button>
    {/if}
    {#if onreconcile}
      <button type="button" class="btn small" disabled={checking} data-testid="runtime-send-reconcile" onclick={onreconcile}>{checking ? 'Checking…' : 'Check status'}</button>
    {/if}
    {#if hasReplacementSlots && replacementPlan?.readyToResend && !replacementPlan.resent && onresendplan}
      <button type="button" class="btn small primary" data-testid="runtime-send-resend-replaced" onclick={onresendplan}>Resend corrected</button>
    {:else if onretry}
      <button type="button" class="btn small ghost" data-testid="runtime-send-retry" onclick={onretry}>Resend</button>
    {/if}
  </div>
  {#if hasReplacementSlots && replacementPlan}
    <ul class="rt-att-plan" aria-label="Attachment replacement plan" data-testid="runtime-attachment-replacement-plan">
      {#each replacementPlan.slots as slot (slot.originalId)}
        <li class="rt-att-slot" data-status={slot.status} data-testid="runtime-attachment-slot">
          <span class="rt-att-name ellipsis" dir="auto">{slot.attachment.name}</span>
          {#if slot.status === 'needs_replacement'}
            <span class="rt-att-note">{slot.reason ?? 'Rejected'}</span>
            {#if onreplaceattachment}
              <label class="btn small rt-att-replace">
                Replace…
                <input
                  type="file"
                  class="sr-only"
                  aria-label="Replace {slot.attachment.name}"
                  onchange={(e) => onFilePicked(slot.originalId, e)}
                />
              </label>
            {/if}
            {#if onremoveattachment}
              <button
                type="button"
                class="btn small ghost"
                aria-label="Remove {slot.attachment.name}"
                onclick={() => onremoveattachment(slot.originalId)}
              >
                Remove
              </button>
            {/if}
          {:else if slot.status === 'replaced'}
            <span class="rt-att-ok">Replaced with {slot.replacedWithName}</span>
          {:else if slot.status === 'removed'}
            <span class="rt-att-muted">Removed</span>
          {:else}
            <span class="rt-att-ok">Kept</span>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .rt-banner { display: flex; flex-direction: column; gap: 6px; margin: 0; padding: 6px 10px; border-radius: var(--radius-m); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .rt-banner-row { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; min-inline-size: 0; }
  .rt-banner-unknown { background: var(--warning-soft); color: var(--warning); }
  .rt-banner-text { flex: 1 1 12em; min-inline-size: 0; max-block-size: min(20dvh, 140px); overflow-y: auto; }
  .rt-att-plan { list-style: none; margin: 0; padding: 4px 0 0; border-top: 1px solid color-mix(in srgb, var(--danger) 24%, transparent); display: flex; flex-direction: column; gap: 4px; }
  .rt-att-slot { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--text); }
  .rt-att-name { font-family: var(--font-mono); font-weight: 500; min-inline-size: 0; max-inline-size: 24ch; }
  .rt-att-note { color: var(--danger); flex: 1 1 10em; min-inline-size: 0; }
  .rt-att-ok { color: var(--success); }
  .rt-att-muted { color: var(--text-dim); text-decoration: line-through; }
  .rt-att-replace { cursor: pointer; position: relative; }
</style>
