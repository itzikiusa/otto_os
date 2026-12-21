<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';

  let { reason, canReanchor, line, busy, onlinechange, onapply }: {
    reason?: string;
    canReanchor: boolean;
    line: string;
    busy: boolean;
    onlinechange: (next: string) => void;
    onapply: () => void;
  } = $props();
</script>

<div class="rp-reanchor-bar" role="note" aria-label="Comment anchor notice">
  <Icon name="warning" size={12} />
  <span class="rp-reanchor-msg">{reason}</span>
  {#if canReanchor}
    <input
      class="input rp-reanchor-input"
      type="number"
      min="1"
      aria-label="New line number for re-anchoring"
      placeholder="Line #"
      value={line}
      oninput={(e) => onlinechange(e.currentTarget.value)}
    />
    <button
      class="btn small ghost"
      disabled={busy}
      onclick={onapply}
    >
      Re-anchor line
    </button>
  {/if}
</div>

<style>
  .rp-reanchor-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    margin-block-start: 6px;
    padding-block: 6px;
    padding-inline: 8px;
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    background: var(--warning-soft);
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .rp-reanchor-msg {
    flex: 1 1 200px;
    min-width: 0;
  }
  .rp-reanchor-input {
    inline-size: 72px;
    font-size: var(--fs-xs);
  }
</style>
