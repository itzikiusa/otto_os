<script lang="ts">
  // Explicit user-decision banner shown when a terminal socket drops mid-paste
  // or with unacknowledged outbound input (OT-05.01). Separates confirmed bytes
  // (never replayed) from uncertain and unsent segments.
  import { announceShown } from '../announce.svelte';
  import Badge from './Badge.svelte';
  import Icon from './Icon.svelte';
  import {
    formatSegmentPreview,
    type InputRecoveryAction,
    type InputRecoverySegments,
  } from './termInputRecovery';

  let {
    segments,
    onresolve,
  }: {
    segments: InputRecoverySegments;
    onresolve: (action: InputRecoveryAction) => void;
  } = $props();

  const confirmedPreview = $derived(formatSegmentPreview(segments.confirmedText, 96));
  const uncertainPreview = $derived(formatSegmentPreview(segments.uncertainText, 120));
  const unsentPreview = $derived(formatSegmentPreview(segments.unsentText, 120));

  const announceText = $derived.by(() => {
    const parts = ['Connection dropped with unacknowledged terminal input.'];
    if (segments.confirmedBytes > 0) parts.push(`${segments.confirmedBytes} bytes confirmed.`);
    if (segments.uncertainBytes > 0) parts.push(`${segments.uncertainBytes} bytes uncertain.`);
    if (segments.unsentBytes > 0) parts.push(`${segments.unsentBytes} bytes unsent.`);
    parts.push('Choose how to proceed before resending.');
    return parts.join(' ');
  });

  function formatBytes(n: number): string {
    return n === 1 ? '1 B' : `${n.toLocaleString()} B`;
  }
</script>

<section
  class="recovery-banner"
  aria-label="Unacknowledged terminal input recovery"
  data-testid="term-input-recovery"
  use:announceShown={announceText}
>
  <header class="recovery-head">
    <span class="recovery-title-group">
      <Icon name="warning" size={14} />
      <span class="recovery-title">Connection dropped mid-input — review before resending</span>
    </span>
    {#if !segments.connected}
      <Badge tone="neutral" variant="outline" label="Waiting to reconnect…" />
    {:else}
      <Badge tone="ok" variant="outline" label="Reconnected · paused for your choice" />
    {/if}
  </header>

  <div class="recovery-segments">
    {#if segments.confirmedBytes > 0}
      <div class="recovery-seg confirmed" data-segment="confirmed">
        <div class="seg-meta">
          <Badge tone="ok" label={`Confirmed · ${formatBytes(segments.confirmedBytes)}`} />
          <span class="seg-note">Already received by terminal — won’t be replayed</span>
        </div>
        {#if confirmedPreview}
          <code class="seg-code" dir="ltr">{confirmedPreview}</code>
        {/if}
      </div>
    {/if}

    {#if segments.uncertainBytes > 0}
      <div class="recovery-seg uncertain" data-segment="uncertain">
        <div class="seg-meta">
          <Badge tone="warn" label={`Uncertain · ${formatBytes(segments.uncertainBytes)}`} />
          <span class="seg-note">Sent before drop without confirmation — may have already run</span>
        </div>
        {#if segments.uncertainHasNewlineOrExec}
          <div class="seg-danger-callout" data-testid="term-recovery-exec-warning">
            <Icon name="warning" size={12} />
            <span>Contains Enter/newline or control input — resending may execute a command twice.</span>
          </div>
        {/if}
        {#if uncertainPreview}
          <code class="seg-code" dir="ltr">{uncertainPreview}</code>
        {/if}
      </div>
    {/if}

    {#if segments.unsentBytes > 0}
      <div class="recovery-seg unsent" data-segment="unsent">
        <div class="seg-meta">
          <Badge tone="info" label={`Unsent · ${formatBytes(segments.unsentBytes)}`} />
          <span class="seg-note">Still buffered locally — never written to the socket</span>
        </div>
        {#if unsentPreview}
          <code class="seg-code" dir="ltr">{unsentPreview}</code>
        {/if}
      </div>
    {/if}
  </div>

  <footer class="recovery-actions">
    {#if segments.unsentBytes > 0}
      <button
        type="button"
        class="btn small primary"
        disabled={!segments.connected}
        title={segments.connected ? 'Send only the unsent remainder and skip uncertain bytes' : 'Wait for the terminal to reconnect'}
        onclick={() => onresolve('send_unsent_only')}
        data-testid="term-recovery-send-unsent"
      >Send only unsent remainder</button>
    {/if}
    {#if segments.uncertainBytes > 0}
      <button
        type="button"
        class="btn small"
        disabled={!segments.connected}
        title={segments.connected ? 'Resend both uncertain and unsent bytes (confirmed bytes are never replayed)' : 'Wait for the terminal to reconnect'}
        onclick={() => onresolve('resend_uncertain_and_unsent')}
        data-testid="term-recovery-resend-all"
      >{segments.unsentBytes > 0 ? 'Resend uncertain + unsent' : 'Resend uncertain input'}</button>
    {/if}
    <button
      type="button"
      class="btn small ghost"
      onclick={() => onresolve('discard_all')}
      data-testid="term-recovery-discard"
    >Discard all pending</button>
  </footer>
</section>

<style>
  .recovery-banner {
    position: absolute;
    inset-block-start: var(--sp-4);
    inset-inline: var(--sp-5);
    z-index: 8;
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding-block: var(--sp-5);
    padding-inline: var(--sp-5);
    background: var(--surface-2);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-m);
    box-shadow: var(--shadow-card);
    color: var(--text);
    font-size: var(--fs-s);
    max-block-size: calc(100% - var(--sp-8));
    overflow-y: auto;
  }
  .recovery-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  .recovery-title-group {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .recovery-title-group :global(svg) {
    color: var(--warning);
  }
  .recovery-title {
    font-weight: 600;
    font-size: var(--fs-m);
  }
  .recovery-segments {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .recovery-seg {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    border-radius: var(--radius-s);
    border-inline-start: 2px solid var(--border-strong);
    background: var(--surface);
  }
  .recovery-seg.confirmed {
    border-inline-start-color: var(--success);
  }
  .recovery-seg.uncertain {
    border-inline-start-color: var(--warning);
    background: var(--warning-soft);
  }
  .recovery-seg.unsent {
    border-inline-start-color: var(--info);
  }
  .seg-meta {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  .seg-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .seg-danger-callout {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-xs);
    font-weight: 500;
  }
  .seg-code {
    display: block;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text);
    background: var(--surface-3);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    border-radius: var(--radius-s);
    white-space: pre-wrap;
    word-break: break-all;
    text-align: start;
  }
  .recovery-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
</style>
