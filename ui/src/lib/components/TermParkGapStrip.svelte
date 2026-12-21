<script lang="ts">
  // Slim inline history-gap banner shown above a terminal when tab parking
  // trimmed scrollback under cache budget pressure or new output pushed the
  // inspected line past the local buffer.
  import { announceShown } from '../announce.svelte';
  import Icon from './Icon.svelte';
  import type { ParkHistoryGap } from './termPark';

  let {
    gap,
    belowRo = false,
    connected = false,
    restoring = false,
    onrestore,
    ondismiss,
  }: {
    gap: ParkHistoryGap;
    belowRo?: boolean;
    connected?: boolean;
    restoring?: boolean;
    onrestore: () => void;
    ondismiss: () => void;
  } = $props();

  const message = $derived.by(() => {
    if (gap.exhausted) return 'Earlier lines are outside the daemon’s 4,000-line history buffer.';
    if (gap.lostSelection) return 'Earlier lines trimmed · Selected line outside buffer';
    if (gap.lostViewport) return 'Earlier lines trimmed · Previous scroll position outside buffer';
    if (gap.trimmedLines > 0) return `Earlier lines trimmed (${gap.trimmedLines.toLocaleString()} lines)`;
    return 'Earlier lines trimmed while parked';
  });
</script>

<div
  class="park-gap-strip"
  class:below-ro={belowRo}
  use:announceShown={message}
  data-testid="term-history-gap"
>
  <Icon name={gap.lostSelection || gap.lostViewport ? 'warning' : 'clock'} size={12} />
  <span class="park-gap-text">{message}</span>
  {#if !gap.exhausted && connected}
    <button
      type="button"
      class="btn small ghost park-gap-action"
      disabled={restoring}
      onclick={onrestore}
      data-testid="term-restore-history"
    >{restoring ? 'Restoring…' : 'Restore history'}</button>
  {/if}
  <button
    type="button"
    class="icon-btn park-gap-dismiss"
    onclick={ondismiss}
    title="Dismiss history notice"
    aria-label="Dismiss history notice"
  ><Icon name="x" size={12} /></button>
</div>

<style>
  .park-gap-strip {
    position: absolute;
    inset-block-start: 0;
    inset-inline: 0;
    block-size: 26px;
    z-index: 4;
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    padding-inline: 10px 6px;
    font-size: var(--fs-xs);
    color: var(--text);
    background: var(--warning-soft);
    border-block-end: 1px solid var(--border);
    min-inline-size: 0;
  }
  .park-gap-strip.below-ro {
    inset-block-start: 24px;
  }
  .park-gap-strip :global(svg) {
    color: var(--warning);
    flex-shrink: 0;
  }
  .park-gap-text {
    flex: 1 1 auto;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .park-gap-action {
    flex: none;
    padding-block: var(--sp-1);
    padding-inline: var(--sp-4);
    font-size: var(--fs-xs);
    color: var(--accent-text);
  }
  .park-gap-dismiss {
    flex: none;
  }
</style>
